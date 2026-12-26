//! Where the sound goes after the audio engine: the speaker, its level, and how far behind the
//! engine the ear is. The core talks to an [`Output`]: the speaker of the device ([`Local`]) unless
//! a plugin brings another way.

pub(crate) mod duck;
pub(crate) mod lent;
pub(crate) mod local;
pub(crate) mod pipewire;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub(crate) use self::local::Local;
use crate::audio::Opener;
use crate::db::Db;
use crate::error::AppError;
use crate::problems::Problem;
use crate::AppState;

/// Level of a speaker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub percent: u8,
    pub muted: bool,
}

pub(crate) type Ask<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) trait Output: Send + Sync + 'static {
    /// How the engine opens its device.
    fn opener(&self) -> Opener;
    fn level(&self) -> Ask<'_, Option<Level>>;
    /// For an announcement: must not wait behind a hanging poll.
    fn level_now(&self) -> Ask<'_, Option<Level>>;
    fn set_level(&self, level: Level) -> Ask<'_, bool>;
    /// `None` = the service that controls the speakers does not answer.
    fn connected(&self) -> Ask<'_, Option<bool>>;
    /// Who receives sound now, for "I hear nothing". `None` = nobody answers.
    fn listeners(&self) -> Ask<'_, Option<Vec<String>>>;
    /// Milliseconds between the engine's write and the ear. Video follows it.
    fn delay_ms(&self) -> i64;
    /// Further speakers that are lowered together with the first, each with the id under which
    /// its level is remembered meanwhile.
    fn more(&self, _db: &Db) -> Vec<(String, Arc<dyn Output>)> {
        Vec::new()
    }
    /// A level the speaker still has to get, from the output that was in use before. An
    /// announcement that begins before returns to it and not to the level it found.
    fn owed(&self) -> Option<Level> {
        None
    }
    /// What the owner is told when `connected` has had no answer for a while: the text without
    /// what it means for the next announcement.
    fn unreachable(&self) -> Option<Problem> {
        None
    }
    /// Endless: reports level changes made elsewhere through [`AppState::set_bt`].
    fn watch(self: Arc<Self>, state: Arc<AppState>) -> Ask<'static, ()>;
}

/// What a volume route takes: either field may be missing.
#[derive(serde::Deserialize)]
pub(crate) struct LevelRequest {
    pub percent: Option<u8>,
    pub muted: Option<bool>,
}

impl LevelRequest {
    /// Does the answer depend on the level the speaker has now?
    pub(crate) fn needs_current(&self) -> bool {
        self.percent.is_none() || self.muted.is_none()
    }

    /// The level asked for. Missing fields come from `current`; if one is needed but the speaker
    /// does not answer, there is no result instead of an invented volume.
    pub(crate) fn onto(&self, current: Option<Level>) -> Option<Level> {
        let (percent, muted) = match (self.percent, self.muted) {
            (Some(p), Some(m)) => (p, m),
            _ => {
                let now = current?;
                (
                    self.percent.unwrap_or(now.percent),
                    self.muted.unwrap_or(now.muted),
                )
            }
        };
        Some(Level {
            percent: percent.min(100),
            muted,
        })
    }
}

/// Volume response (fields in alphabetical order).
#[derive(serde::Serialize)]
pub(crate) struct LevelDto {
    pub muted: bool,
    pub percent: u8,
}

impl From<Level> for LevelDto {
    fn from(l: Level) -> Self {
        Self {
            muted: l.muted,
            percent: l.percent,
        }
    }
}

/// The answer while the speaker cannot be reached.
pub(crate) fn offline() -> AppError {
    AppError::Unavailable("The speakers are offline".into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A speaker in memory that notes what it is asked.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub level: parking_lot::Mutex<Option<Level>>,
        pub asked: parking_lot::Mutex<Vec<String>>,
        /// Not connected, although its level is known.
        pub away: std::sync::atomic::AtomicBool,
    }

    impl Fake {
        pub(crate) fn at(percent: u8, muted: bool) -> Arc<Self> {
            let fake = Self::default();
            *fake.level.lock() = Some(Level { percent, muted });
            Arc::new(fake)
        }
        fn note(&self, what: &str) {
            self.asked.lock().push(what.to_string());
        }
    }

    impl Output for Fake {
        fn opener(&self) -> Opener {
            crate::audio::device_opener()
        }
        fn level(&self) -> Ask<'_, Option<Level>> {
            self.note("level");
            Box::pin(async {
                let level = *self.level.lock();
                // A real speaker takes a moment, in which other requests go on.
                tokio::task::yield_now().await;
                level
            })
        }
        fn level_now(&self) -> Ask<'_, Option<Level>> {
            self.note("level_now");
            Box::pin(async { *self.level.lock() })
        }
        fn set_level(&self, l: Level) -> Ask<'_, bool> {
            self.note(&format!("set {} {}", l.percent, l.muted));
            Box::pin(async move { self.level.lock().replace(l).is_some() })
        }
        fn connected(&self) -> Ask<'_, Option<bool>> {
            self.note("connected");
            let away = self.away.load(std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move { self.level.lock().map(|_| !away) })
        }
        fn listeners(&self) -> Ask<'_, Option<Vec<String>>> {
            self.note("listeners");
            Box::pin(async { self.level.lock().map(|_| vec!["Fake".to_string()]) })
        }
        fn delay_ms(&self) -> i64 {
            0
        }
        fn watch(self: Arc<Self>, _state: Arc<AppState>) -> Ask<'static, ()> {
            Box::pin(std::future::pending())
        }
    }

    #[test]
    fn a_level_request_invents_nothing() {
        let ask = |percent, muted| LevelRequest { percent, muted };
        let l = |percent, muted| Some(Level { percent, muted });
        // Both fields given: the current state is not needed.
        assert!(!ask(Some(120), Some(true)).needs_current());
        assert_eq!(ask(Some(120), Some(true)).onto(None), l(100, true));
        // One field missing, state known: fill it in.
        assert!(ask(Some(30), None).needs_current() && ask(None, Some(false)).needs_current());
        assert_eq!(ask(Some(30), None).onto(l(70, true)), l(30, true));
        assert_eq!(ask(None, Some(false)).onto(l(70, true)), l(70, false));
        // One field missing, state UNKNOWN: no result.
        assert_eq!(ask(Some(30), None).onto(None), None);
        assert_eq!(ask(None, None).onto(None), None);
    }
}
