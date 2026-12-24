//! Cache of the yt-dlp resolution per video id.
//!
//! yt-dlp takes a good 2.5 s on the Pi, but the googlevideo URLs stay valid for hours
//! (`expire`). Switching back or restarting the pipeline therefore starts without yt-dlp.
//! Nothing is ever resolved in advance (YouTube protection): only the user pressing play calls
//! yt-dlp. Pure and testable (time as a parameter); the supervisor keeps it behind a mutex.

use std::collections::HashMap;

use super::ytdlp::{refresh_deadline, Resolved};

/// Without an expiry time in the URLs (e.g. local sources), an entry is valid this long (s).
const NO_EXPIRY_TTL_SECS: i64 = 30 * 60;

/// Minimum time (s) an entry must have left until the planned re-resolution. With less it is
/// not worth using: the pipeline would have to resolve again shortly after starting (a visible
/// restart).
pub const MIN_LEFT_SECS: i64 = 15 * 60;

#[derive(Debug, Clone)]
struct Entry {
    resolved: Resolved,
    /// Do not use from this point on (Unix s).
    fresh_until: i64,
}

#[derive(Debug, Default)]
pub struct ResolveCache {
    entries: HashMap<String, Entry>,
}

impl ResolveCache {
    /// Stores a result. Valid until the pipeline's planned re-resolution (earliest expiry minus
    /// `margin_secs`).
    pub fn put(&mut self, id: &str, resolved: Resolved, now: i64, margin_secs: i64) {
        let fresh_until =
            refresh_deadline(&resolved, margin_secs).unwrap_or(now + NO_EXPIRY_TTL_SECS);
        if fresh_until <= now {
            self.entries.remove(id);
            return;
        }
        self.entries.insert(
            id.to_string(),
            Entry {
                resolved,
                fresh_until,
            },
        );
    }

    /// A usable entry (valid for at least another [`MIN_LEFT_SECS`]).
    pub fn get(&self, id: &str, now: i64) -> Option<Resolved> {
        self.entries
            .get(id)
            .filter(|e| e.fresh_until - now >= MIN_LEFT_SECS)
            .map(|e| e.resolved.clone())
    }

    /// Drops an entry (the pipeline failed with it).
    pub fn invalidate(&mut self, id: &str) {
        self.entries.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testdata::resolved;
    use super::*;

    // The test data expires at 1794891448 (video) and …450 (audio).
    const EXP: i64 = 1_794_891_448;

    #[test]
    fn entry_is_valid_until_re_resolution_with_time_left() {
        let mut c = ResolveCache::default();
        let now = EXP - 6 * 3600;
        c.put("a", resolved(), now, 300);
        assert_eq!(c.get("a", now), Some(resolved()));
        assert_eq!(c.get("b", now), None);
        // Just before the planned re-resolution, the entry is no longer worth using.
        let edge = EXP - 300 - MIN_LEFT_SECS;
        assert!(c.get("a", edge).is_some());
        assert!(c.get("a", edge + 1).is_none());
        c.invalidate("a");
        assert_eq!(c.get("a", now), None);
    }

    #[test]
    fn expired_entries_are_not_stored_and_ttl_applies_without_expiry() {
        let mut c = ResolveCache::default();
        c.put("a", resolved(), EXP, 300);
        assert_eq!(c.get("a", EXP - 3600), None, "already past the deadline");
        let mut local = resolved();
        local.video_url = "http://127.0.0.1/v.m3u8".into();
        local.audio_url = "http://127.0.0.1/a.m3u8".into();
        c.put("l", local.clone(), 1000, 300);
        assert_eq!(c.get("l", 1000), Some(local));
        assert!(c
            .get("l", 1000 + NO_EXPIRY_TTL_SECS - MIN_LEFT_SECS + 1)
            .is_none());
    }
}
