//! Announcements: sounds that interrupt everything else at a fixed time. Plugins say what plays and
//! when ([`crate::plugins::Plugin::announcements`]); the audio engine pauses the music, plays the
//! sound and resumes, without knowing why.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use crate::config::Settings;
use crate::plugins::Plugins;
use crate::AppState;

/// Names that the plugin which announces the prayers and those that follow it agree on.
/// The time of the day that [`crate::plugins::Plugin::time_of`] knows: the first prayer.
pub const FAJR: &str = "Fajr";
/// Label of what plays after a call to prayer.
pub const SALAWAT: &str = "Salawat";
/// Labels of the Friday morning sound, scheduled and as a test: not a call to prayer.
pub const FRIDAY_MORNING: [&str; 2] = ["Friday morning", "friday_morning"];

/// Is this the label of a call to prayer or of what follows it? The engine lets nothing else
/// interrupt those.
pub fn is_call(label: &str) -> bool {
    !FRIDAY_MORNING.contains(&label)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Announcement {
    /// UTC, in seconds.
    pub epoch: i64,
    /// One of the [`Sound`]s of its plugin.
    pub file: &'static str,
    pub label: String,
    /// Plays after it, once a few seconds of silence have passed; skipped if its file is not
    /// playable.
    pub then: Option<Follower>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Follower {
    pub file: &'static str,
    pub label: &'static str,
}

/// A sound file. The engine checks all of them in advance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    pub file: &'static str,
    /// Plays instead if this one is missing or damaged.
    pub substitute: Option<&'static str>,
}

/// Files that may be played for `file`, best first; none if no plugin announced it.
pub fn playable<'a>(sounds: &'a [Sound], file: &str) -> impl Iterator<Item = &'static str> + 'a {
    let sound = sounds.iter().find(|s| s.file == file);
    let files = sound.map(|s| [Some(s.file), s.substitute]);
    files.into_iter().flatten().flatten()
}

/// Bundled sound files (package pidash-sounds).
const SUPPLIED_SOUNDS: &str = "/usr/share/pidash/assets";

/// Folders with sound files: first the user's own (`PIDASH_ASSETS`), then the bundled ones.
pub fn sound_dirs() -> [PathBuf; 2] {
    [
        crate::env_config::global().assets_dir(),
        SUPPLIED_SOUNDS.into(),
    ]
}

/// Does the sound file exist, either the user's own or the supplied one?
pub fn sound_there(file: &str) -> bool {
    let dirs = sound_dirs();
    dirs.iter().any(|d| readable(&d.join(file)))
}

/// Readable and not empty (the engine reports whether it can be decoded).
fn readable(path: &Path) -> bool {
    use std::io::Read;
    std::fs::File::open(path).is_ok_and(|mut f| f.read_exact(&mut [0u8; 4]).is_ok())
}

/// Does an announcement start within `secs` (or right now)?
pub fn starts_within(plugins: &Plugins, s: &Settings, now: DateTime<Utc>, secs: i64) -> bool {
    let t = now.timestamp();
    let list = plugins.announcements(s, now);
    list.iter().any(|a| (t..=t + secs).contains(&a.epoch))
}

/// Is one in progress, or does one start within `secs`?
pub fn due(state: &AppState, secs: i64) -> bool {
    state.now_playing.read().announcing()
        || starts_within(&state.plugins, &state.settings.read(), Utc::now(), secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_missing_file_is_not_readable() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.mp3");
        assert!(!readable(&p));
        std::fs::write(&p, "").unwrap();
        assert!(!readable(&p));
        std::fs::write(&p, "ID3x").unwrap();
        assert!(readable(&p));
    }

    #[test]
    fn a_substitute_replaces_only_its_own_sound() {
        let sound = |file, substitute| Sound { file, substitute };
        let sounds = [sound("a.mp3", None), sound("b.mp3", Some("a.mp3"))];
        let files = |f| playable(&sounds, f).collect::<Vec<_>>();
        assert_eq!(files("a.mp3"), ["a.mp3"]);
        assert_eq!(files("b.mp3"), ["b.mp3", "a.mp3"]);
        assert!(files("c.mp3").is_empty());
    }

    /// In the silence between a call and what follows it nothing else may begin either.
    #[test]
    fn the_pause_within_an_announcement_belongs_to_it() {
        let (state, _rx) = crate::test_support::test_state();
        // No call near, whenever the test runs.
        state.settings.write().latitude = 0.0;
        state.settings.write().longitude = 0.0;
        assert!(!due(&state, 0));
        state.now_playing.write().event_next = Some(SALAWAT.into());
        assert!(due(&state, 0));
    }
}
