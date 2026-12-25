//! A mock Google on 127.0.0.1. Only here can the addresses be replaced.

use axum::extract::{Form, OriginalUri, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use jsonwebtoken::{encode, EncodingKey, Header};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use super::*;

// Throwaway RSA key pair, for tests ONLY (not a real secret).
const TEST_PRIV_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvwIBADANBgkqhkiG9w0BAQEFAASCBKkwggSlAgEAAoIBAQDiK1sQw3N/2L0j
bKGfCrps3j9AF5k3uTNsmRK0ViojdIlkNGSEPEiavIxQCSQcBLOCG4NiZ9dH6F+9
8+TDoi/3naWihqt0ulh0Mz9jzYovWmEm7Cqx50CtwiGP+DLw0cQo43PRtRc26id/
4p6SuZUpXG0AE5Z4Q7JQmUjq3TcuT/+UeBYCmnZsNHhVTKCDvK/wEYBbhpsGwMVz
rpael2Ouo0/JwGuzwGYvfQi0ykitrgIXIgFoMcMwg02GJu46HzlgDhpN0sVAENRy
rTjtNUL8T0/EkIwJJIjMfHN2YqNvQrMinJTFMHP2lfYTmbyS6IDVXjHIXQndG4rg
aZfRnDH3AgMBAAECggEAD2BCMywOhKEQDsH6ZO0eSnt7klhoXrz1DYuElYUMHVf1
ZT4YnVLZ3sc1xNUyQsNhDtXfA0gq/yUBqVDU+yXiG/P4SEneizOGAvRe+WKGY/zB
gRtqNakSoR2DGZ4WnH+uVddMzvOATgfyQoP+ItyCEwtJD8nFH4z+qPMa3XjHoRrH
fcaFVYKZq9OCSnJzfIwsBliybyO0pTYd77RHaHO54USJpo2O4szCU6HEEc5FhOsN
BJHzkAzkHADXgt2fYUmHVuSvY7KtBG/8s1LrzMnHXLgwZ8J80DOSzC/zxZI8VKS6
6ojEWpE/I6PFvE9msfmUVMgXObsUfHrS/P9F0Zvh9QKBgQDy9hQe18n37Dr3IhQT
frwYRfcvYIcKjSKPuFThi86Enp7/4DHe26pOAbdMJ1DeA3fjUIIaCKdZw06LYpQC
wR1Acr8sL/yDiMLaDC089p9wtryt6logdkJ0vSN88NjHo2eBxdRMeQXHEWEnVoOz
aigHrm8KJFSSZqSUdSoDyIcOrQKBgQDuTpT4V+SuDMNJhtX1VTtlRgdPhlLcWhZ1
hPvQ5ecpLrt9cR1kWFJ5fRYqNJGPBjmSQfU/p+kXhxCH5PAhOp1UOxM3S3ubFYFW
OkecmecHP06YjBsYXXRdN3AtkG0bYSeqLfG+fwoHI2FB/iX61K0mbACJAxQIIuAj
u+6LrqmLswKBgQCL3d33Y4KBlxza6GNmVa8yyhRi0c7r5BPhaNx0e2eIMUiXRRlw
kkSYY6SB0qBbLuP1mINNOW4d3rF4zGcorsOINoaXiYh0sGZ74Eaqsc9Xs9sqw57e
0TWwvrGPW5dwVkFgE+MDoygQUZD8dHGc95/TzDdgP0nwfeaBEHH/e5FEgQKBgQDO
A4ElcFZxYPcyiS5OePBwDKolRao8dGUWE3DeluHP6GaNe0w9g11JSanvsqJjUq5S
klLCRRZtEIZp9LDjCRkZyDhEhSzGVUEKmjduWl4vFbuMhRKnbaM7MsH3ofOwx7zS
kgV6+bhhk2Rw+JU80r8diCCuUcrvfbbnLYB7oPNRoQKBgQDB7vaoMa2ELsop6fC5
vZ9iNE0TnAVlA4hJL3bjUF8KF2537xJS1Gyt3nLhZY5qBSL6Y89Q4oEdJQ/Bx8Ru
sCPcoha4f3aoILhPdxiV2YH06SxHbvG2+Uf7STudZqDWq6xOwfM79td7LAMi+D/q
QBB84DbH2W34VUpn8Zq1X1alxA==
-----END PRIVATE KEY-----
";

const TEST_JWKS: &str = r#"{"keys":[{"kty":"RSA","kid":"testkid1","use":"sig","alg":"RS256","n":"4itbEMNzf9i9I2yhnwq6bN4_QBeZN7kzbJkStFYqI3SJZDRkhDxImryMUAkkHASzghuDYmfXR-hfvfPkw6Iv952looardLpYdDM_Y82KL1phJuwqsedArcIhj_gy8NHEKONz0bUXNuonf-KekrmVKVxtABOWeEOyUJlI6t03Lk__lHgWApp2bDR4VUygg7yv8BGAW4abBsDFc66WnpdjrqNPycBrs8BmL30ItMpIra4CFyIBaDHDMINNhibuOh85YA4aTdLFQBDUcq047TVC_E9PxJCMCSSIzHxzdmKjb0KzIpyUxTBz9pX2E5m8kuiA1V4xyF0J3RuK4GmX0Zwx9w","e":"AQAB"}]}"#;

pub(crate) const SUB: &str = "1001";
/// The relay page (`relay/`).
pub(crate) const RELAY: &str = "https://relay.example/pidash/";
pub(crate) const CLIENT_ID: &str = "id-1.apps.googleusercontent.com";
pub(crate) const CLIENT_SECRET: &str = "secret-client";
pub(crate) const REFRESH: &str = "secret-refresh";
pub(crate) const ACCESS: &str = "secret-access";

/// What Google answers next and what it was asked.
pub(crate) struct Script {
    pub claims: Value,
    pub header: Header,
    /// Append the signature of a different token.
    pub forged: bool,
    pub scope: String,
    /// Response to `grant_type=refresh_token`; `None` = 200.
    pub refresh_error: Option<(u16, &'static str)>,
    pub asked: Vec<HashMap<String, String>>,
    /// SHA-256 of the PKCE challenge (hex) that belongs to the next code.
    pub challenge: Option<String>,
    /// Status with which Google answers a revocation.
    pub revoke_status: u16,
    /// Calendar API responses per calendar (`list` = calendar list) and page.
    pub calendars: HashMap<String, Vec<(u16, Value)>>,
    /// Calendars that were requested.
    pub loads: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct Fake {
    pub script: Arc<Mutex<Script>>,
    port: u16,
}

pub(crate) fn claims() -> Value {
    let exp = std::time::SystemTime::now() + Duration::from_secs(600);
    let exp = exp.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    json!({
        "iss": "https://accounts.google.com", "aud": CLIENT_ID, "sub": SUB, "exp": exp,
        "nonce": "n",
    })
}

async fn token(State(f): State<Fake>, Form(q): Form<HashMap<String, String>>) -> Response {
    let mut s = f.script.lock();
    s.asked.push(q.clone());
    if q["grant_type"] == "refresh_token" {
        if let Some((status, code)) = s.refresh_error {
            let status = StatusCode::from_u16(status).unwrap();
            return (status, Json(json!({ "error": code }))).into_response();
        }
        return Json(json!({"access_token": ACCESS, "expires_in": 3600})).into_response();
    }
    let given = ring::digest::digest(&ring::digest::SHA256, q["code_verifier"].as_bytes());
    let given: String = given.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if s.challenge.as_ref().is_some_and(|c| *c != given) {
        let no = Json(json!({ "error": "invalid_grant" }));
        return (StatusCode::BAD_REQUEST, no).into_response();
    }
    let key = EncodingKey::from_rsa_pem(TEST_PRIV_PEM.as_bytes()).unwrap();
    let sign = |claims: &Value| encode(&s.header, claims, &key).unwrap();
    let mut id_token = sign(&s.claims);
    if s.forged {
        let other = sign(&json!({"sub": "someone"}));
        let body = id_token.rsplit_once('.').unwrap().0;
        id_token = format!("{body}.{}", other.rsplit_once('.').unwrap().1);
    }
    Json(json!({
        "access_token": ACCESS, "refresh_token": REFRESH, "scope": s.scope, "id_token": id_token,
    }))
    .into_response()
}

async fn calendar(
    State(f): State<Fake>,
    OriginalUri(uri): OriginalUri,
    h: axum::http::HeaderMap,
) -> Response {
    assert_eq!(h["authorization"], format!("Bearer {ACCESS}"));
    assert!(
        !uri.to_string().contains(ACCESS),
        "never the token in the address"
    );
    let url = url::Url::parse(&format!("http://h{uri}")).unwrap();
    let id = url.path_segments().unwrap().nth(2).unwrap();
    let id = if id == "me" { "list" } else { id };
    let page = url.query_pairs().find(|(k, _)| k == "pageToken");
    let page = page.map_or(0, |(_, v)| v.parse().unwrap());
    let mut s = f.script.lock();
    s.loads.push(id.into());
    let empty = (200, json!({}));
    let pages = s.calendars.get(id).cloned().unwrap_or(vec![empty]);
    let (status, body) = pages[page].clone();
    (StatusCode::from_u16(status).unwrap(), Json(body)).into_response()
}

async fn revoke(State(f): State<Fake>, Form(q): Form<HashMap<String, String>>) -> StatusCode {
    let mut s = f.script.lock();
    s.asked.push(q);
    StatusCode::from_u16(s.revoke_status).unwrap()
}

impl Fake {
    pub(crate) async fn start() -> Self {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("testkid1".into());
        let fake = Fake {
            port: tcp.local_addr().unwrap().port(),
            script: Arc::new(Mutex::new(Script {
                claims: claims(),
                header,
                forged: false,
                scope: format!("{SCOPE} {}", CALENDAR_SCOPES.join(" ")),
                refresh_error: None,
                asked: Vec::new(),
                challenge: None,
                revoke_status: 200,
                calendars: HashMap::new(),
                loads: Vec::new(),
            })),
        };
        let app = Router::new()
            .route("/token", post(token))
            .route("/revoke", post(revoke))
            .route("/calendar/{*rest}", get(calendar))
            .route("/keys", get(|| async { TEST_JWKS }))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(tcp, app).await });
        fake
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }

    /// Connects to this mock Google, otherwise like [`google`].
    pub(crate) fn google(&self) -> Google {
        Google {
            at: Endpoints {
                token: self.url("token"),
                keys: self.url("keys"),
                revoke: self.url("revoke"),
                calendar: self.url("calendar/"),
                scheme: "http",
            },
            ..Google::new(client())
        }
    }
}

/// Set up, without network.
pub(crate) fn google() -> Google {
    Google::new(client())
}

fn client() -> Option<Client> {
    Some(parse_client(&client_file().to_string()).unwrap())
}

/// The file as Google offers it for download; the same on every device.
fn client_file() -> Value {
    json!({"web": {
        "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET, "project_id": "p",
        "auth_uri": "https://evil.example/auth", "token_uri": "https://evil.example/token",
        "auth_provider_x509_cert_url": "https://evil.example/certs",
        "redirect_uris": ["http://localhost:8080/login/google/callback", RELAY],
    }})
}

#[tokio::test]
async fn id_token_is_fully_checked() {
    type Change = fn(&mut Script);
    fn without(s: &mut Script, claim: &str) {
        s.claims.as_object_mut().unwrap().remove(claim);
    }
    let bad: &[(&str, Change)] = &[
        ("signature", |s| s.forged = true),
        ("key", |s| s.header.kid = Some("foreign".into())),
        ("aud", |s| s.claims["aud"] = json!("foreign")),
        ("aud as a list", |s| {
            s.claims["aud"] = json!([CLIENT_ID, "foreign"])
        }),
        ("aud missing", |s| without(s, "aud")),
        ("iss", |s| s.claims["iss"] = json!("https://evil.example")),
        ("iss missing", |s| without(s, "iss")),
        ("nonce", |s| s.claims["nonce"] = json!("m")),
        ("expired", |s| s.claims["exp"] = json!(1_700_000_000)),
    ];
    let fake = Fake::start().await;
    let g = fake.google();
    let client = g.client().unwrap();
    for (what, change) in bad {
        {
            let mut s = fake.script.lock();
            s.claims = claims();
            s.forged = false;
            s.header.kid = Some("testkid1".into());
            change(&mut s);
        }
        assert!(g.redeem(client, "c", "v", "n").await.is_err(), "{what}");
    }
    {
        let mut s = fake.script.lock();
        s.claims = claims();
        s.claims["iss"] = json!("accounts.google.com");
    }
    let (sub, _) = g.redeem(client, "c", "v", "n").await.unwrap();
    assert_eq!(sub, SUB);
}

#[test]
fn google_addresses_are_fixed() {
    let g = google();
    assert_eq!(g.at.token, "https://oauth2.googleapis.com/token");
    assert_eq!(g.at.keys, "https://www.googleapis.com/oauth2/v3/certs");
    assert_eq!(g.calendar_api(), "https://www.googleapis.com/calendar/v3/");
    assert!(g.at.scheme == "https" && !Google::issuer_ok(Some("https://evil.example")));
}

/// Without a usable file, Google is not available on this device.
#[test]
fn client_file_is_fully_checked() {
    let error = |text: &str| parse_client(text).err().unwrap();
    assert!(error("").contains("unreadable"));
    assert!(error(r#"{"installed": {}}"#).contains("unreadable"));
    // Without the relay page, Google does not send a browser back into the home network.
    let mut local = client_file();
    local["web"]["redirect_uris"] = json!(["http://localhost:8080/login/google/callback"]);
    assert!(error(&local.to_string()).contains("relay page"));
    assert_eq!(google().client().unwrap().relay, RELAY);
}

#[tokio::test]
async fn renew_and_revoke_the_access_token() {
    let fake = Fake::start().await;
    let g = fake.google();
    let refresh = || g.refresh(CLIENT_ID, REFRESH);
    assert_eq!(refresh().await, Ok((ACCESS.into(), 3600)));
    for (status, code, want) in [
        (503, "backend_error", Refused::Offline),
        (400, "invalid_grant", Refused::Revoked),
        (401, "invalid_client", Refused::Client),
    ] {
        fake.script.lock().refresh_error = Some((status, code));
        assert_eq!(refresh().await, Err(want));
    }
    // A new client on the device: reconnect, without asking Google.
    let asked = fake.script.lock().asked.len();
    let other = g.refresh("id-2", REFRESH).await;
    assert_eq!(other, Err(Refused::OtherClient));
    let none = Google::new(None).refresh(CLIENT_ID, REFRESH).await;
    assert_eq!(none, Err(Refused::Client));
    assert_eq!(fake.script.lock().asked.len(), asked);
    assert!(g.revoke(REFRESH).await);
    assert_eq!(fake.script.lock().asked.last().unwrap()["token"], REFRESH);
}
