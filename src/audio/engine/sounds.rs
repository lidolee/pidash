//! The sound files of the announcements: which one plays, whether it can be decoded, and how long
//! it really is.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::SystemTime;

use rodio::Source;

use super::{decode, AudioFile};
use crate::announce::{playable, Sound};

/// Assumed duration of a file that states none, until it has been measured (or if it is missing).
const DEFAULT_SECS: f64 = 180.0;
/// If a file is this much shorter than it states, it is damaged and not just stated inexactly:
/// rodio loses the fraction of a second and adds up to four seconds to a whole number of them.
const TRUNCATED: f64 = 5.0;

/// One version of a file: path, size and modification time.
#[derive(Clone, Debug, PartialEq)]
struct Version {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

/// A version of a file and its measured duration.
type Length = (Version, f64);

/// Result of the last check of a sound file.
struct Checked {
    version: Version,
    /// Duration: as the file states it, if it does, and later as measured.
    secs: Option<f64>,
}

/// The sound files. Files uploaded or replaced after startup take effect without a restart. A
/// custom file takes precedence over the bundled one.
pub(super) struct SoundFiles {
    pub(super) sounds: Vec<Sound>,
    pub(super) dirs: [PathBuf; 2],
    /// Decodable files only.
    good: HashMap<&'static str, Checked>,
    pub(super) checked_at: f64,
    /// Measured durations, from the threads of [`SoundFiles::measure`].
    measured: (Sender<Length>, Receiver<Length>),
}

impl SoundFiles {
    pub(super) fn new(sounds: Vec<Sound>, dirs: [PathBuf; 2]) -> Self {
        Self {
            sounds,
            dirs,
            good: HashMap::new(),
            checked_at: f64::NEG_INFINITY,
            measured: channel(),
        }
    }

    /// Checks all files. Returns those that cannot be played, and the damaged custom files the
    /// bundled ones stand in for.
    pub(super) fn check(&mut self, mono: f64) -> (Vec<&'static str>, Vec<&'static str>) {
        self.checked_at = mono;
        let (mut broken, mut damaged, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for name in self.sounds.iter().map(|s| s.file) {
            let old = self.good.remove(name);
            let found = self.dirs.iter().find_map(|d| checked(d.join(name), &old));
            let Some(c) = found else {
                broken.push(name);
                continue;
            };
            let own = self.dirs[0].join(name);
            if c.version.path != own && own.symlink_metadata().is_ok() {
                damaged.push(name);
            }
            if old.is_none_or(|old| old.version != c.version) {
                new.push(c.version.clone());
            }
            self.good.insert(name, c);
        }
        self.measure(new);
        (broken, damaged)
    }

    /// Decodes the files to learn their exact duration. That takes seconds on the device, so it
    /// happens in a thread of its own.
    fn measure(&self, files: Vec<Version>) {
        if files.is_empty() {
            return;
        }
        let done = self.measured.0.clone();
        let work = move || {
            for file in files {
                if let Some(secs) = decode(&file.path).map(length) {
                    // Without the engine nobody waits for it any more.
                    let _ = done.send((file, secs));
                }
            }
        };
        let thread = std::thread::Builder::new().name("sound-length".to_string());
        if let Err(e) = thread.spawn(work) {
            tracing::warn!(error = %e, "Sound files: length not measured");
        }
    }

    /// Takes over what has been measured since the last call; `true` if a duration has changed.
    pub(super) fn take_measured(&mut self) -> bool {
        let mut changed = false;
        for (version, secs) in self.measured.1.try_iter() {
            for c in self.good.values_mut().filter(|c| c.version == version) {
                let truncated = c.secs.is_some_and(|stated| stated - secs > TRUNCATED);
                if !truncated && c.secs != Some(secs) {
                    c.secs = Some(secs);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Can `file` itself be played, without a substitute?
    pub(super) fn is_good(&self, file: &str) -> bool {
        self.good.contains_key(file)
    }

    /// Duration of what is actually played for `file`.
    pub(super) fn known_secs(&self, file: &str) -> Option<f64> {
        playable(&self.sounds, file)
            .find_map(|f| self.good.get(f))
            .and_then(|c| c.secs)
    }

    pub(super) fn secs(&self, file: &str) -> f64 {
        self.known_secs(file).unwrap_or(DEFAULT_SECS)
    }

    /// Opens `file` or the best substitute.
    pub(super) fn open(&self, file: &str) -> Option<(&'static str, AudioFile)> {
        playable(&self.sounds, file)
            .flat_map(|f| self.dirs.iter().map(move |d| (f, d.join(f))))
            .find_map(|(f, path)| Some((f, decode(&path)?)))
    }
}

/// The file, if it can be played; not decoded again if unchanged since `old`.
fn checked(path: PathBuf, old: &Option<Checked>) -> Option<Checked> {
    let meta = std::fs::metadata(&path).ok()?;
    let version = Version {
        len: meta.len(),
        modified: meta.modified().ok()?,
        path,
    };
    let secs = match old.as_ref().filter(|c| c.version == version) {
        Some(c) => c.secs,
        None => decode(&version.path)?
            .total_duration()
            .map(|d| d.as_secs_f64()),
    };
    Some(Checked { version, secs })
}

/// Exact duration in seconds, from the decoded samples.
fn length(sound: AudioFile) -> f64 {
    let per_second = f64::from(sound.sample_rate()) * f64::from(sound.channels());
    sound.count() as f64 / per_second
}
