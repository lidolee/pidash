//! Display configuration: model and validation of the list.

use rusqlite::OptionalExtension;

use super::{Target, DEFAULT_PORT};

/// kv key of the display list.
pub const KV_KEY: &str = "displays";
/// Maximum number of configured displays.
pub const MAX_DISPLAYS: usize = 32;

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// A configured display (stored as a JSON list under [`KV_KEY`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayConfig {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub display_id: u8,
    /// Where it is located; for display only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room: String,
}

impl DisplayConfig {
    pub fn target(&self) -> Target {
        Target {
            host: self.host.clone(),
            port: self.port,
            display_id: self.display_id,
        }
    }
}

/// Id: 1–40 characters from `[A-Za-z0-9_-]` (part of the URL path).
pub fn valid_id(id: &str) -> bool {
    // Fixed paths (`/api/v1/displays/alerts`).
    !matches!(id, "alerts" | "search")
        && (1..=40).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Host: IP address or DNS name (RFC 1123 labels, at most 253 characters).
pub fn valid_host(h: &str) -> bool {
    if h.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // Only digits and dots but not a valid IP (e.g. 192.0.2.300): no.
    if h.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    (1..=253).contains(&h.len())
        && h.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Validates the complete list (for `PUT`). The error is the text of the 400 response.
pub fn validate(list: &[DisplayConfig]) -> Result<(), String> {
    if list.len() > MAX_DISPLAYS {
        return Err(format!("at most {MAX_DISPLAYS} displays"));
    }
    let mut seen = std::collections::HashSet::new();
    for d in list {
        if !valid_id(&d.id) {
            return Err(format!("invalid id {:?}: 1–40 of A-Z a-z 0-9 _ -", d.id));
        }
        if !seen.insert(d.id.as_str()) {
            return Err(format!("duplicate id {:?}", d.id));
        }
        let n = d.name.trim();
        if n.is_empty() || n.chars().count() > 80 {
            return Err(format!("{}: name must be 1–80 characters", d.id));
        }
        if d.room.chars().count() > 80 {
            return Err(format!("{}: room must be at most 80 characters", d.id));
        }
        if !valid_host(&d.host) {
            return Err(format!("{}: host must be an IP address or hostname", d.id));
        }
        if d.port == 0 {
            return Err(format!("{}: port must be 1–65535", d.id));
        }
        if d.display_id == 0xFF {
            return Err(format!("{}: display_id must be 0–254", d.id));
        }
    }
    Ok(())
}

/// Removes a list from a backup that [`validate`] would refuse.
pub fn check_restored(copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let raw: Option<String> = copy
        .query_row("SELECT value FROM kv WHERE key=?1", [KV_KEY], |r| r.get(0))
        .optional()?;
    let ok = |raw: String| {
        serde_json::from_str::<Vec<DisplayConfig>>(&raw).is_ok_and(|l| validate(&l).is_ok())
    };
    if raw.is_none_or(ok) {
        return Ok(0);
    }
    copy.execute("DELETE FROM kv WHERE key=?1", [KV_KEY])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(id: &str, host: &str) -> DisplayConfig {
        DisplayConfig {
            id: id.into(),
            name: "Monitor".into(),
            host: host.into(),
            port: DEFAULT_PORT,
            display_id: 0,
            room: String::new(),
        }
    }

    #[test]
    fn id_alerts_is_reserved_for_the_alert_route() {
        assert!(!valid_id("alerts"));
        assert!(!valid_id("search"));
        assert!(valid_id("alerts2"));
    }

    #[test]
    fn host_validation() {
        for h in ["192.0.2.133", "::1", "display-1.lan", "qm55c"] {
            assert!(valid_host(h), "{h}");
        }
        for h in [
            "",
            "192.0.2.300",
            "-bad.lan",
            "a b",
            "x;rm",
            "host:1515",
            "a..b",
        ] {
            assert!(!valid_host(h), "{h}");
        }
    }

    #[test]
    fn list_validation() {
        assert!(validate(&[cfg("left", "192.0.2.133"), cfg("right", "192.0.2.225")]).is_ok());
        assert!(validate(&[cfg("a", "10.0.0.1"), cfg("a", "10.0.0.2")])
            .unwrap_err()
            .contains("duplicate"));
        assert!(validate(&[cfg("a/b", "10.0.0.1")]).is_err());
        assert!(validate(&[cfg("a", "bad host")]).is_err());
        let mut d = cfg("a", "10.0.0.1");
        d.name = "  ".into();
        assert!(validate(&[d]).is_err());
        let mut d = cfg("a", "10.0.0.1");
        d.port = 0;
        assert!(validate(&[d]).is_err());
        let mut d = cfg("a", "10.0.0.1");
        d.display_id = 0xFF;
        assert!(validate(&[d]).is_err());
    }

    #[test]
    fn config_defaults_port_and_display_id() {
        let d: DisplayConfig =
            serde_json::from_value(json!({"id":"a","name":"A","host":"10.0.0.1"})).unwrap();
        assert_eq!((d.port, d.display_id), (1515, 0));
    }
}
