//! Google: read access to the calendar. Optional, and not a way to sign in to PiDash.
//!
//! It is set up only on the device: the client in the file from Google (`google.json`,
//! [`crate::env_config::EnvConfig::google_client`]). Without it, Google is not available on
//! this device.
//!
//! Google sends browsers back only to public https addresses, and PiDash has none. The way
//! there and back therefore leads through a page shared by all devices (`relay/`); its address
//! is the redirect URI in the client file.
//!
//! All Google addresses and the allowed issuer are fixed in the code ([`Endpoints::google`]);
//! what the file says about them does not count. Secrets reach curl only via stdin. The flow in
//! the browser is handled by [`crate::login::flow`], the refresh token is kept by
//! the calendar plugin.

#[cfg(test)]
pub(crate) mod tests;

use std::time::{Duration, Instant};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use crate::process::{self, RunOpts};

/// Where Google sends the browser back to.
pub(crate) const CALLBACK: &str = "/login/google/callback";
/// `openid`: the account's id, nothing else about its owner.
const SCOPE: &str = "openid";
const CALENDAR_SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
    "https://www.googleapis.com/auth/calendar.events.readonly",
];
const ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];
/// How long fetched keys are valid at most.
const KEYS_TTL: Duration = Duration::from_secs(3600);
const MAX_BYTES: usize = 1 << 20;

/// What counts from Google's file.
pub(crate) struct Client {
    pub id: String,
    secret: String,
    /// The page from `relay/`: redirect URI at Google and start of every flow.
    relay: String,
}

struct Endpoints {
    token: String,
    keys: String,
    revoke: String,
    calendar: String,
    scheme: &'static str,
}

impl Client {
    pub(crate) fn relay(&self) -> &str {
        &self.relay
    }
}

impl Endpoints {
    /// From <https://accounts.google.com/.well-known/openid-configuration>.
    fn google() -> Self {
        Self {
            token: "https://oauth2.googleapis.com/token".into(),
            keys: "https://www.googleapis.com/oauth2/v3/certs".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            calendar: "https://www.googleapis.com/calendar/v3/".into(),
            scheme: "https",
        }
    }
}

/// Why there is no new access token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Refused {
    /// Google no longer accepts the consent: reconnect.
    Revoked,
    /// The consent was given to another client than the one this device has now: reconnect. It is
    /// still valid at Google.
    OtherClient,
    /// Google does not know this device's client, or the file is missing.
    Client,
    Offline,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    /// A string, not a list: a token for several audiences is not one for us.
    #[serde(rename = "aud")]
    _aud: String,
    nonce: String,
}

/// Google's response to the one-time code.
#[derive(Deserialize)]
pub(crate) struct Tokens {
    id_token: String,
    refresh_token: Option<String>,
    #[serde(default)]
    scope: String,
}

impl Tokens {
    /// Refresh token, if BOTH calendar permissions were granted (Google lets users deselect
    /// single ones).
    pub(crate) fn calendar(&self) -> Option<String> {
        let granted: Vec<_> = self.scope.split(' ').collect();
        let all = CALENDAR_SCOPES.iter().all(|s| granted.contains(s));
        self.refresh_token.clone().filter(|_| all)
    }
}

pub struct Google {
    client: Option<Client>,
    at: Endpoints,
    keys: AsyncMutex<Option<(Instant, JwkSet)>>,
    /// At most this many code redemptions at once.
    logins: Semaphore,
}

impl Google {
    /// Client file from the environment.
    pub(crate) fn from_env() -> Self {
        let file = crate::env_config::global().google_client();
        let text = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            r => r
                .inspect_err(
                    |e| tracing::error!(error = %e, file = %file.display(), "not readable"),
                )
                .ok(),
        };
        let client = text.and_then(|t| {
            parse_client(&t)
                .inspect_err(|e| tracing::error!("Google Calendar is not available: {e}"))
                .ok()
        });
        Self::new(client)
    }

    pub(crate) fn new(client: Option<Client>) -> Self {
        Self {
            client,
            at: Endpoints::google(),
            keys: AsyncMutex::default(),
            logins: Semaphore::new(4),
        }
    }

    pub(crate) fn client(&self) -> Option<&Client> {
        self.client.as_ref()
    }

    // ------------------------------ Consent ------------------------------

    /// Address where the consent starts. The parameters are behind `#` so that the page's
    /// server does not see them. The page adds the fixed ones and the PKCE challenge.
    pub(crate) fn start_url(client: &Client, state: &str, nonce: &str, seed: &str) -> String {
        let scopes = format!("{SCOPE} {}", CALENDAR_SCOPES.join(" "));
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([
            ("client_id", client.id.as_str()),
            ("scope", &scopes),
            ("state", state),
            ("nonce", nonce),
            ("seed", seed),
        ]);
        format!("{}#{}", client.relay, q.finish())
    }

    /// Did the response come from Google (RFC 9207)? Google always sends `iss`.
    pub(crate) fn issuer_ok(iss: Option<&str>) -> bool {
        iss.is_none_or(|i| ISSUERS.contains(&i))
    }

    /// Redeems the one-time code and checks the ID token; returns the account id and the
    /// tokens. `Err` is only for the log.
    pub(crate) async fn redeem(
        &self,
        client: &Client,
        code: &str,
        verifier: &str,
        nonce: &str,
    ) -> Result<(String, Tokens), String> {
        let wait = tokio::time::timeout(Duration::from_secs(3), self.logins.acquire()).await;
        let Ok(Ok(_permit)) = wait else {
            return Err("too many at once".into());
        };
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
            ("redirect_uri", &client.relay),
            ("code_verifier", verifier),
        ];
        let got = self.fetch(&self.at.token, Some(&form)).await;
        let (status, body) = got.ok_or("Google is unreachable")?;
        if status != 200 {
            return Err(format!("code rejected: {status} {}", error_code(&body)));
        }
        let tokens: Tokens =
            serde_json::from_slice(&body).map_err(|_| "unreadable response from Google")?;
        let who = self.verify(&tokens.id_token, &client.id, nonce).await?;
        Ok((who, tokens))
    }

    async fn verify(&self, token: &str, aud: &str, nonce: &str) -> Result<String, String> {
        let kid = decode_header(token).ok().and_then(|h| h.kid);
        let key = self.key(&kid.ok_or("ID token without kid")?).await?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_audience(&[aud]);
        v.set_issuer(&ISSUERS);
        // Without this list, a token missing `aud` or `iss` altogether would be valid.
        v.set_required_spec_claims(&["exp", "aud", "iss", "sub"]);
        let c = decode::<Claims>(token, &key, &v)
            .map_err(|e| format!("invalid ID token: {e}"))?
            .claims;
        if !crate::request::ct_eq(c.nonce.as_bytes(), nonce.as_bytes()) {
            return Err("ID token: nonce does not match".into());
        }
        if c.sub.is_empty() {
            return Err("ID token without an account id".into());
        }
        Ok(c.sub)
    }

    /// Key `kid`; if it is unknown or the list is old, the list is fetched again. Outsiders
    /// cannot trigger that: the token always comes directly from Google.
    async fn key(&self, kid: &str) -> Result<DecodingKey, String> {
        let mut keys = self.keys.lock().await;
        let known = |k: &Option<(Instant, JwkSet)>| {
            let (at, set) = k.as_ref()?;
            let jwk = set.find(kid).filter(|_| at.elapsed() < KEYS_TTL)?;
            DecodingKey::from_jwk(jwk).ok()
        };
        if let Some(k) = known(&keys) {
            return Ok(k);
        }
        let got = self.fetch(&self.at.keys, None).await;
        let set = got
            .filter(|(status, _)| *status == 200)
            .and_then(|(_, body)| serde_json::from_slice(&body).ok())
            .ok_or("could not fetch Google's keys")?;
        *keys = Some((Instant::now(), set));
        known(&keys).ok_or_else(|| "ID token: unknown key".into())
    }

    // ------------------------------ Calendar ------------------------------

    /// Prefix of all Calendar API addresses.
    pub(crate) fn calendar_api(&self) -> &str {
        &self.at.calendar
    }

    /// A new access token and how many seconds it is valid. `client_id`: the client the consent
    /// was given to; the device may have a different one by now.
    pub(crate) async fn refresh(
        &self,
        client_id: &str,
        refresh_token: &str,
    ) -> Result<(String, u64), Refused> {
        let client = self.client().ok_or(Refused::Client)?;
        if client.id != client_id {
            return Err(Refused::OtherClient);
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
        ];
        let got = self.fetch(&self.at.token, Some(&form)).await;
        let (status, body) = got.ok_or(Refused::Offline)?;
        if status != 200 {
            let code = error_code(&body);
            tracing::warn!(status, code, "google: access token not renewed");
            return Err(match code.as_str() {
                "invalid_grant" => Refused::Revoked,
                "invalid_client" | "unauthorized_client" => Refused::Client,
                _ => Refused::Offline,
            });
        }
        #[derive(Deserialize)]
        struct Fresh {
            access_token: String,
            expires_in: u64,
        }
        let f: Fresh = serde_json::from_slice(&body).map_err(|_| Refused::Offline)?;
        Ok((f.access_token, f.expires_in))
    }

    /// Revokes the consent at Google. `false`: Google has not confirmed it.
    pub(crate) async fn revoke(&self, refresh_token: &str) -> bool {
        let form = [("token", refresh_token)];
        let done = self.fetch(&self.at.revoke, Some(&form)).await;
        done.is_some_and(|(status, _)| status == 200)
    }

    // ------------------------------ HTTP ------------------------------

    /// GET, or POST with `form`. Status and body; `None` = unreachable.
    async fn fetch(&self, url: &str, form: Option<&[(&str, &str)]>) -> Option<(u16, Vec<u8>)> {
        // A quote or line break would be another option to curl. The form is percent-encoded.
        if url.contains(|c: char| c.is_control() || c == '"' || c == '\\') {
            return None;
        }
        let mut config = format!("url = \"{url}\"\n");
        if let Some(form) = form {
            let mut body = url::form_urlencoded::Serializer::new(String::new());
            config += &format!("data = \"{}\"\n", body.extend_pairs(form).finish());
        }
        let mut cmd = tokio::process::Command::new("curl");
        // -q first: ignore any .curlrc.
        cmd.args(["-q", "-s", "--proto", &format!("={}", self.at.scheme)]);
        cmd.args(["--max-time", "7", "--max-filesize", &MAX_BYTES.to_string()]);
        cmd.args(["-w", "\\n%{http_code}", "-K", "-"]);
        let opts = RunOpts::new(Duration::from_secs(8))
            .max_output(MAX_BYTES + 8)
            .stdin(config);
        let mut out = match process::run(cmd, opts).await {
            Ok(out) => out.stdout,
            Err(e) => {
                tracing::warn!(error = %e, "Google is unreachable");
                return None;
            }
        };
        let end = out.iter().rposition(|b| *b == b'\n')?;
        let status = std::str::from_utf8(&out[end + 1..]).ok()?.parse().ok()?;
        out.truncate(end);
        Some((status, out))
    }
}

/// Reads the file from Google. Its first https redirect URI is the page from `relay/`.
fn parse_client(text: &str) -> Result<Client, &'static str> {
    let file: Value = serde_json::from_str(text).unwrap_or_default();
    let web = &file["web"];
    let plain = |v: &Value| {
        let ok = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic());
        v.as_str().filter(ok).map(String::from)
    };
    let (Some(id), Some(secret)) = (plain(&web["client_id"]), plain(&web["client_secret"])) else {
        return Err("Google client file is unreadable or not for a web application");
    };
    let page = |uri: &String| {
        let bare = |u: url::Url| u.scheme() == "https" && u.query().or(u.fragment()).is_none();
        url::Url::parse(uri).is_ok_and(bare)
    };
    let mut uris = web["redirect_uris"].as_array().into_iter().flatten();
    let relay = uris.find_map(|u| plain(u).filter(page));
    let relay = relay.ok_or("the Google client file lacks the https address of the relay page (relay/) as a redirect URI")?;
    Ok(Client { id, secret, relay })
}

/// Google's error code, only in its fixed spelling (the rest does not belong in the log).
fn error_code(body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let code = v["error"].as_str().unwrap_or("");
    let known = |c: &char| c.is_ascii_lowercase() || *c == '_';
    code.chars().filter(known).take(40).collect()
}
