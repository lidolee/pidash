//! A new device shows its wall in the language in which its owner sets it up: that is the one
//! language it knows of them.

use std::path::Path;

use crate::config::{self, Settings};
use crate::{db, start, AppState};

/// The language the setup gave to the wall. While the setting still says the same, nobody has
/// chosen another one.
const GIVEN: &str = "wall_language";

/// Only during the first setup, and only while nobody has chosen the language of the wall. If the
/// file cannot be written, the wall stays as it is: going on with the setup matters more. Blocks: not
/// for async code.
pub(crate) fn adopt(state: &AppState, lang: &str) {
    if let Err(e) = adopt_in(state, lang, &config::config_path()) {
        tracing::warn!(error = %e, "Could not save the language of the wall display");
    }
}

fn adopt_in(state: &AppState, lang: &str, path: &Path) -> std::io::Result<()> {
    if !start::is_first_run(&state.db) {
        return Ok(());
    }
    let _turn = state.infra.settings_change.blocking_lock();
    let now = state.settings.read().clone();
    // A language this version lacks was replaced by the default when the settings were loaded.
    let given = db::kv_get(&state.db, GIVEN)
        .filter(|l| crate::i18n::LANGUAGES.contains(&l.as_str()))
        .unwrap_or(Settings::default().screen_language);
    if now.screen_language != given || lang == given {
        return Ok(());
    }
    let new = Settings {
        screen_language: lang.into(),
        ..now
    };
    let new = new.validate().map_err(std::io::Error::other)?;
    config::save_to(path, &new)?;
    state.settings.write().screen_language = new.into_inner().screen_language;
    db::kv_set(&state.db, GIVEN, lang);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::Step;
    use crate::test_support::test_state;

    #[test]
    fn the_wall_follows_the_first_setup_until_someone_chooses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pidash.toml");
        let (state, _audio) = test_state();
        let shown = || state.settings.read().screen_language.clone();
        let adopt = |lang: &str| adopt_in(&state, lang, &path).map(|()| shown()).unwrap();

        assert_eq!(adopt("de"), "en", "a device in use keeps its language");
        assert!(!path.exists());

        db::kv_set(&state.db, "first_start", "place");
        adopt_in(&state, "de", &dir.path().join("missing\0/x")).unwrap_err();
        assert_eq!(shown(), "en", "not saved, not shown");
        assert_eq!(adopt("de"), "de");
        assert_eq!(adopt("en"), "en", "changed during the setup");
        assert_eq!(adopt("de"), "de");
        assert_eq!(config::load_from(&path).screen_language, "de");

        state.settings.write().screen_language = "en".into();
        assert_eq!(adopt("de"), "en", "chosen by the owner");
    }

    /// An update in the middle of the setup: the noted language is gone, the wall is back at the
    /// default, and the setup still decides.
    #[test]
    fn a_noted_language_that_is_gone_does_not_count_as_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _audio) = test_state();
        db::kv_set(&state.db, "first_start", "place");
        db::kv_set(&state.db, GIVEN, "it");
        adopt_in(&state, "de", &dir.path().join("pidash.toml")).unwrap();
        assert_eq!(state.settings.read().screen_language, "de");
    }

    #[test]
    fn a_closed_finished_or_repeated_setup_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pidash.toml");
        for end in ["closed", "finished", "repeated"] {
            let (state, _audio) = test_state();
            db::kv_set(&state.db, "first_start", "place");
            match end {
                "closed" => start::go_to(&state.db, Step::Sound, true),
                "finished" => start::go_to(&state.db, Step::Done, false),
                _ => start::again(&state.db, false),
            }
            adopt_in(&state, "de", &path).unwrap();
            assert_eq!(state.settings.read().screen_language, "en", "{end}");
        }
    }
}
