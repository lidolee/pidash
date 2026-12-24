//! Validates and parses YouTube addresses. Pure text: nothing here contacts YouTube.

use crate::db::YtId;

/// Allowed YouTube hosts (strict allowlist).
const YT_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

/// **Strictly** validates a playlist or video URL supplied by the user: real URL parsing,
/// `https` scheme and a host from the allowlist. This keeps a value like `--exec=… youtube.com`
/// from passing a `contains` check and being interpreted by yt-dlp as an option (argument
/// injection → file write/RCE, SSRF). In addition, the call puts a `--` separator before the
/// URL.
pub fn validate_youtube_url(raw: &str) -> Result<(), String> {
    let u = url::Url::parse(raw.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if u.scheme() != "https" {
        return Err("only https URLs are allowed".into());
    }
    match u.host_str() {
        Some(h) if YT_HOSTS.contains(&h.to_ascii_lowercase().as_str()) => Ok(()),
        Some(h) => Err(format!("only YouTube hosts are allowed (not {h})")),
        None => Err("URL has no host".into()),
    }
}

/// Watch URL of a video (the id is checked, so the URL is always valid).
pub(crate) fn watch_url(id: &YtId) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

/// Extracts the YouTube video id from an (already validated) URL.
pub(crate) fn extract_yt_id(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" {
        return u
            .path_segments()
            .and_then(|mut s| s.next().map(|s| s.to_string()))
            .filter(|s| !s.is_empty());
    }
    if let Some(v) = u
        .query_pairs()
        .find(|(k, _)| k == "v")
        .map(|(_, v)| v.into_owned())
    {
        if !v.is_empty() {
            return Some(v);
        }
    }
    let mut segs = u.path_segments()?;
    match segs.next() {
        Some("shorts") | Some("embed") | Some("live") => {
            segs.next().map(|s| s.to_string()).filter(|s| !s.is_empty())
        }
        _ => None,
    }
}

/// What is behind a YouTube address.
#[derive(Debug, PartialEq)]
pub enum Link {
    Video(YtId),
    /// Address of a YouTube playlist, see [`list_url`].
    List(String),
}

/// Reads a link from a file; `None` if it does not belong to a YouTube video or playlist. A
/// video shared from within a list (`watch?v=…&list=…`) counts as that one video.
pub fn parse_link(raw: &str) -> Option<Link> {
    validate_youtube_url(raw).ok()?;
    if let Some(id) = extract_yt_id(raw.trim()) {
        return YtId::parse(&id).ok().map(Link::Video);
    }
    list_url(raw).map(Link::List)
}

/// Canonical address of the YouTube playlist named by `raw`. Automatic mixes (`RD…`) exist only
/// together with a video; they have no address of their own.
pub fn list_url(raw: &str) -> Option<String> {
    validate_youtube_url(raw).ok()?;
    let u = url::Url::parse(raw.trim()).ok()?;
    let (_, list) = u.query_pairs().find(|(k, _)| k == "list")?;
    // Same alphabet as for videos.
    let ok = YtId::parse(&list).is_ok() && !list.starts_with("RD");
    ok.then(|| format!("https://www.youtube.com/playlist?list={list}"))
}

#[cfg(test)]
mod tests {
    use super::validate_youtube_url as v;
    use super::{list_url, parse_link, Link};

    #[test]
    fn links_are_recognized_or_rejected() {
        let video = |id: &str| Some(Link::Video(super::YtId::parse(id).unwrap()));
        for ok in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com/watch?v=dQw4w9WgXcQ&list=PLx&index=2",
            " https://youtu.be/dQw4w9WgXcQ?si=abc ",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
        ] {
            assert_eq!(parse_link(ok), video("dQw4w9WgXcQ"), "{ok}");
        }
        let list = "https://www.youtube.com/playlist?list=PLx_1-a".to_string();
        assert_eq!(
            parse_link("https://music.youtube.com/playlist?list=PLx_1-a&si=q"),
            Some(Link::List(list))
        );
        for bad in [
            "https://vimeo.com/123",
            "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "https://youtube.com@evil.example/watch?v=dQw4w9WgXcQ",
            "http://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "--exec=x https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/..%2Fetc",
            "https://www.youtube.com/watch?v=a%20b",
            "https://www.youtube.com/playlist?list=PL%20x",
            "https://www.youtube.com/@channel",
        ] {
            assert_eq!(parse_link(bad), None, "{bad}");
        }
        assert_eq!(list_url("https://www.youtube.com/watch?v=a&list=RDa"), None);
        assert_eq!(list_url(""), None);
    }

    #[test]
    fn accepts_valid_youtube() {
        assert!(v("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_ok());
        assert!(v("https://youtu.be/dQw4w9WgXcQ").is_ok());
        assert!(v("https://music.youtube.com/playlist?list=PLxyz").is_ok());
        assert!(v("https://youtube.com/playlist?list=PLxyz").is_ok());
        assert!(v("  https://www.youtube.com/watch?v=x  ").is_ok()); // trimmed
    }

    #[test]
    fn rejects_option_injection() {
        assert!(v("--config-location=/tmp/evil.conf youtube.com").is_err());
        assert!(v("--exec=touch /tmp/pwned https://youtube.com/").is_err());
        assert!(v("-o/tmp/x youtube.com").is_err());
    }

    #[test]
    fn rejects_non_https() {
        assert!(v("http://youtube.com/watch?v=x").is_err());
        assert!(v("file:///etc/passwd").is_err());
    }

    #[test]
    fn rejects_foreign_or_lookalike_host() {
        assert!(v("https://evil.com/?x=youtube.com").is_err());
        assert!(v("https://youtube.com.evil.com/x").is_err());
        assert!(v("https://notyoutube.com/x").is_err());
    }

    #[test]
    fn rejects_garbage() {
        assert!(v("").is_err());
        assert!(v("not a url").is_err());
    }
}
