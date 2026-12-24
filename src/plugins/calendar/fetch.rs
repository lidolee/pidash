//! One HTTP request via curl for the calendars. Address, token and form go in as configuration
//! on stdin, never on the command line (`/proc/<pid>/cmdline` is world-readable) and never into
//! the log.

use std::time::Duration;

use axum::http::StatusCode;

use crate::error::AppError;

use crate::process::{self, ProcError, RunOpts};

/// Why a calendar could not be loaded. Never carries the address or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Error {
    Offline,
    /// Overloaded or disrupted; how long to wait, if the service says so.
    Busy(Option<Duration>),
    TooBig,
    /// The recurrences take too long to compute.
    TooComplex,
    /// PiDash failed on this calendar (panic).
    Unreadable,
    /// The link is not valid (any more).
    Gone,
    /// The link leads to something other than a calendar.
    NoCalendar,
    /// The link leads into the home network.
    Private,
    /// The access token is no longer valid: get a new one next time.
    Unauthorized,
    /// The consent at the provider is no longer valid.
    Reconnect,
    /// The company must approve PiDash first.
    Blocked,
    /// The provider does not know this device's credentials (app id, client file) or rejects
    /// them.
    Setup,
    /// Consent without the necessary permissions.
    Scope,
    /// The Calendar API is not enabled in the Google Cloud project.
    ApiOff,
    /// Only one of an account's calendars.
    Calendar,
}

impl Error {
    /// Code for the web UI; its text is under `server` in the catalogs (docs/i18n.md).
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Offline => "calendar_offline",
            Self::Busy(_) | Self::Unauthorized => "calendar_busy",
            Self::TooBig => "calendar_too_big",
            Self::TooComplex => "calendar_too_complex",
            Self::Unreadable => "calendar_unreadable",
            Self::Gone => "calendar_link_gone",
            Self::NoCalendar => "calendar_no_ical",
            Self::Private => "calendar_private",
            Self::Reconnect => "calendar_reconnect",
            Self::Blocked => "calendar_blocked",
            Self::Setup => "calendar_setup",
            Self::Scope => "calendar_scope",
            Self::ApiOff => "calendar_api_off",
            Self::Calendar => "calendar_failed",
        }
    }

    pub(super) fn answer(self, status: StatusCode) -> AppError {
        AppError::coded(status, self.code(), self.text())
    }

    /// English, for the log and for clients without texts of their own.
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Offline => "The calendar cannot be reached.",
            Self::Busy(_) | Self::Unauthorized => "The calendar service is not answering properly.",
            Self::TooBig => "This calendar is too big (more than 5 MB).",
            Self::TooComplex => "This calendar has too many repeating events.",
            Self::Unreadable => "PiDash cannot read this calendar.",
            Self::Gone => "This link does not work. Copy it again.",
            Self::NoCalendar => {
                "There is no calendar behind this link. Copy the iCal link; it usually ends in .ics."
            }
            Self::Private => "This link leads into your home network. Use a public calendar link.",
            Self::Reconnect => "PiDash may no longer read this calendar. Connect it again.",
            Self::Blocked => {
                "Your company must approve PiDash first. You can use a calendar link instead."
            }
            Self::Setup => "The calendar service does not accept the setup of this PiDash.",
            Self::Scope => {
                "PiDash is missing a permission. Connect it again and allow all permissions."
            }
            Self::ApiOff => {
                "The Google Calendar API is turned off in your Google Cloud project. Turn it on there."
            }
            Self::Calendar => "One of these calendars could not be loaded.",
        }
    }
}

pub(super) struct Reply {
    /// 0 = not HTTP (`file://` in `calendars.txt`).
    pub status: u16,
    pub body: Vec<u8>,
    pub retry_after: Option<Duration>,
    /// Redirect target as a full address. curl never follows it on its own.
    pub location: Option<String>,
}

/// Status, retry delay and redirect target, appended to the body. An old curl does not know
/// `%header`; then only the retry delay is missing.
const TRAILER: &str = "\n%{http_code}|%header{retry-after}|%{redirect_url}";

/// Fetches `url`. `options` are further entries of the curl configuration.
pub(super) async fn request(
    url: &str,
    options: &[(&str, &str)],
    secs: u64,
    max: usize,
) -> Result<Reply, Error> {
    let mut config = curl_config(url).ok_or(Error::Gone)?;
    for (name, value) in options {
        config += &option(name, value).ok_or(Error::Gone)?;
    }
    let mut cmd = tokio::process::Command::new("curl");
    // -q first: ignore any .curlrc. -g: `[1-300]` in an address is not a pattern.
    cmd.args(["-q", "-g", "-s", "--max-time", &secs.to_string()]);
    cmd.args(["--max-filesize", &max.to_string()]);
    cmd.args(["-w", TRAILER, "-K", "-"]);
    let opts = RunOpts::new(Duration::from_secs(secs + 5))
        .max_output(max + 4096)
        .stdin(config);
    match process::run(cmd, opts).await {
        Ok(out) => reply(out.stdout).ok_or(Error::TooBig),
        Err(ProcError::NonZeroExit { code: Some(63), .. }) => Err(Error::TooBig),
        Err(e) => {
            // Only the program name and exit code, never the address.
            tracing::debug!(error = %e, "calendar: fetch failed");
            Err(Error::Offline)
        }
    }
}

/// Splits off [`TRAILER`]. If it is missing, the response was truncated.
fn reply(mut body: Vec<u8>) -> Option<Reply> {
    let at = body.iter().rposition(|b| *b == b'\n')?;
    let trailer = String::from_utf8(body.split_off(at)).ok()?;
    let mut parts = trailer[1..].splitn(3, '|');
    Some(Reply {
        status: parts.next()?.parse().ok()?,
        retry_after: parts.next()?.trim().parse().ok().map(Duration::from_secs),
        location: parts.next().filter(|l| !l.is_empty()).map(String::from),
        body,
    })
}

/// curl configuration for `curl -K -`: only the URL, see [`option`].
pub(super) fn curl_config(url: &str) -> Option<String> {
    option("url", url)
}

/// One line of the curl configuration, quoted with curl's escapes (`\\`, `\"`). Control
/// characters (line breaks above all) would inject further options -> `None`.
fn option(name: &str, value: &str) -> Option<String> {
    if value.chars().any(|c| c.is_control()) {
        return None;
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("{name} = \"{escaped}\"\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_config_escapes_quotes_and_backslash() {
        assert_eq!(
            curl_config("https://calendar.google.com/x/basic.ics").unwrap(),
            "url = \"https://calendar.google.com/x/basic.ics\"\n"
        );
        assert_eq!(
            curl_config("https://h/a\"b\\c").unwrap(),
            "url = \"https://h/a\\\"b\\\\c\"\n"
        );
    }

    #[test]
    fn curl_config_rejects_control_characters() {
        // A line break could inject further curl options.
        assert!(curl_config("https://h/\noutput = \"/etc/passwd\"").is_none());
        assert!(curl_config("https://h/\r").is_none());
        assert!(curl_config("https://h/\0").is_none());
    }

    #[test]
    fn trailer_is_split_off() {
        let r = reply(b"a\nb\n429|30|".to_vec()).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (429, &b"a\nb"[..]));
        assert_eq!(
            (r.retry_after, r.location),
            (Some(Duration::from_secs(30)), None)
        );
        let r = reply(b"\n302|{retry-after}|https://h/a|b".to_vec()).unwrap();
        assert_eq!(
            (r.retry_after, r.location.as_deref()),
            (None, Some("https://h/a|b"))
        );
        assert!(reply(b"BEGIN:VCALENDAR\ntruncated".to_vec()).is_none());
        assert!(reply(Vec::new()).is_none());
    }
}
