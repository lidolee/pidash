//! Slugs and validated id newtypes ([`PlaylistId`], [`YtId`]).

use serde::{Deserialize, Serialize};

use super::now;

/// Maximum length of a newly created slug. With the number that keeps ids apart (`-2`, see
/// [`super::try_create_playlist`]) every new playlist id stays well below 64 characters.
pub const MAX_SLUG_LEN: usize = 48;

/// Turns a name into a stable slug of `[a-z0-9-]` that is safe as a file name (at most
/// [`MAX_SLUG_LEN`] characters). The result is always a valid [`PlaylistId`].
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    let mut last_dash = false;
    for c in name.chars().flat_map(|c| c.to_lowercase()) {
        if s.len() >= MAX_SLUG_LEN {
            break;
        }
        if c.is_ascii_alphanumeric() {
            s.push(c);
            last_dash = false;
        } else if !last_dash && !s.is_empty() {
            s.push('-');
            last_dash = true;
        }
    }
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        format!("pl-{}", now())
    } else {
        s
    }
}

// ---------- Id newtypes ----------

/// Why an id was rejected (the text goes to the client as a 400 message).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("invalid playlist id")]
    Playlist,
    #[error("invalid video id")]
    Video,
}

/// Maximum length of a [`PlaylistId`]. New ids have at most 64 characters thanks to
/// [`MAX_SLUG_LEN`]; the limit is higher on purpose so that older playlists with an uncapped
/// slug stay addressable. Well below the file system's NAME_MAX (255).
pub const PLAYLIST_ID_MAX_LEN: usize = 128;

/// Maximum length of a [`YtId`] (YouTube uses 11 characters; the rest is slack for old data).
pub const YT_ID_MAX_LEN: usize = 64;

/// Validated playlist id: only `[a-z0-9-]`, 1..=[`PLAYLIST_ID_MAX_LEN`] characters, exactly
/// the alphabet of [`slug`]. Without `/` and `.` it can never escape a directory (`..`,
/// absolute path); only this type may enter cache paths. Deserializing validates, so it can be
/// used directly as a path or JSON parameter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PlaylistId(String);

impl PlaylistId {
    pub fn parse(raw: &str) -> Result<Self, IdError> {
        let ok = (1..=PLAYLIST_ID_MAX_LEN).contains(&raw.len())
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(Self(raw.to_string()))
        } else {
            Err(IdError::Playlist)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PlaylistId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<PlaylistId> for String {
    fn from(id: PlaylistId) -> String {
        id.0
    }
}

impl std::fmt::Display for PlaylistId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated YouTube video id: only `[A-Za-z0-9_-]`, 1..=[`YT_ID_MAX_LEN`] characters (the
/// alphabet of YouTube ids). Used in file names (`<id>.mp3`) and watch URLs, hence the same
/// guarantee as [`PlaylistId`]: no `/`, no `.`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct YtId(String);

impl YtId {
    pub fn parse(raw: &str) -> Result<Self, IdError> {
        let ok = (1..=YT_ID_MAX_LEN).contains(&raw.len())
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if ok {
            Ok(Self(raw.to_string()))
        } else {
            Err(IdError::Video)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// File name of the cached mp3 (`<id>.mp3`).
    pub fn mp3_name(&self) -> String {
        format!("{}.mp3", self.0)
    }
}

impl TryFrom<String> for YtId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<YtId> for String {
    fn from(id: YtId) -> String {
        id.0
    }
}

impl std::fmt::Display for YtId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_id_allows_only_the_slug_alphabet() {
        for ok in ["lofi", "lofi-beats", "pl-1730000000", "a", "x-1-2"] {
            assert!(PlaylistId::parse(ok).is_ok(), "{ok}");
        }
        let long = "a".repeat(PLAYLIST_ID_MAX_LEN + 1);
        for bad in [
            "",
            "..",
            ".",
            "../etc",
            "/etc",
            "a/b",
            "a\\b",
            "Lofi",
            "ä",
            "a b",
            "a.b",
            "a\0b",
            long.as_str(),
        ] {
            assert_eq!(PlaylistId::parse(bad), Err(IdError::Playlist), "{bad:?}");
        }
    }

    #[test]
    fn yt_id_allows_only_the_youtube_alphabet() {
        for ok in ["dQw4w9WgXcQ", "-abc_DEF-12", "x"] {
            assert!(YtId::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["", "..", "a/b", "a.mp3", "ä", "a b", "%2F"] {
            assert_eq!(YtId::parse(bad), Err(IdError::Video), "{bad:?}");
        }
        assert_eq!(YtId::parse("abc").unwrap().mp3_name(), "abc.mp3");
    }

    #[test]
    fn ids_are_validated_when_deserialized() {
        let ok: PlaylistId = serde_json::from_str("\"lofi\"").unwrap();
        assert_eq!(ok.as_str(), "lofi");
        assert!(serde_json::from_str::<PlaylistId>("\"../x\"").is_err());
        assert!(serde_json::from_str::<YtId>("\"a/b\"").is_err());
    }

    #[test]
    fn slug_is_always_a_valid_capped_playlist_id() {
        for name in ["Lofi Beats", "###", "ÄÖÜ ß", &"Very long name ".repeat(20)] {
            let s = slug(name);
            assert!(PlaylistId::parse(&s).is_ok(), "{s}");
            assert!(s.len() <= MAX_SLUG_LEN.max(13), "{s}");
        }
        // With the collision suffix a new id stays <= 64.
        let with_suffix = format!("{}-{}", slug(&"x".repeat(200)), now());
        assert!(with_suffix.len() <= 64, "{with_suffix}");
    }

    #[test]
    fn slug_basics() {
        assert_eq!(slug("Lofi Beats"), "lofi-beats");
        assert_eq!(slug("A!!B"), "a-b");
        assert_eq!(slug("  Trim  Me  "), "trim-me");
        assert!(slug("###").starts_with("pl-")); // only special characters -> fallback
    }
}
