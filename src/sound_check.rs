//! "I hear nothing": why a sound of the device cannot be heard right now. For someone who stands
//! there waiting, so without the grace periods of [`crate::problems`], which watches in the
//! background and speaks in sentences; here the pages have the words for each cause.

use serde::Serialize;

use crate::announce::sound_there;
use crate::clock_trust::clock_state;
use crate::AppState;

/// Answer to "I hear nothing" ([`run`]).
#[derive(Debug, PartialEq, Serialize)]
pub struct Sound {
    /// Speakers and displays currently receiving the sound.
    speakers: Vec<String>,
    /// Causes PiDash has found, most important first; their texts are under `start.causes`.
    /// Empty: the sound is going out.
    causes: Vec<&'static str>,
}

struct SoundFacts {
    /// Built with audio (not the case on development machines).
    built: bool,
    /// Without the right time nothing with a time plays, not even a test of it.
    clock: bool,
    file: FileCheck,
    output_down: bool,
    /// Who receives the sound; `None` = the output does not answer.
    speakers: Option<Vec<String>>,
    /// Volume of the speaker of the device, if it is connected.
    volume: Option<(u8, bool)>,
}

#[derive(Clone, Copy, PartialEq)]
enum FileCheck {
    Fine,
    Missing,
    Damaged,
}

/// Why the announcement with the sound `file` cannot be heard right now.
pub async fn run(state: &AppState, file: &str) -> Sound {
    let broken = state.infra.audio_status.broken_files();
    let file = if !sound_there(file) {
        FileCheck::Missing
    } else if broken.contains(&file) {
        FileCheck::Damaged
    } else {
        FileCheck::Fine
    };
    check(state, file, clock_state().plays()).await
}

/// Why the test sound, which needs neither a file nor the time, cannot be heard right now.
pub async fn of_chime(state: &AppState) -> Sound {
    check(state, FileCheck::Fine, true).await
}

async fn check(state: &AppState, file: FileCheck, clock: bool) -> Sound {
    let out = &state.output;
    let (speakers, level, there) = tokio::join!(out.listeners(), out.level(), out.connected());
    // Some outputs know the level of a speaker that is switched off; nobody would hear that one
    // even if it were louder.
    let level = level.filter(|_| there == Some(true));
    let status = &state.infra.audio_status;
    judge(SoundFacts {
        built: cfg!(feature = "audio"),
        clock,
        file,
        output_down: status.output_down_for().is_some(),
        speakers,
        volume: level.map(|l| (l.percent, l.muted)),
    })
}

fn judge(f: SoundFacts) -> Sound {
    let mut causes = Vec::new();
    if !f.clock {
        causes.push("clock");
    }
    match f.file {
        FileCheck::Fine => {}
        FileCheck::Missing => causes.push("file_missing"),
        FileCheck::Damaged => causes.push("file_damaged"),
    }
    if !f.built {
        causes.push("no_sound_build");
    } else if f.output_down {
        causes.push("no_output");
    }
    match (&f.speakers, f.volume) {
        (None, _) => causes.push("no_server"),
        (Some(l), _) if l.is_empty() => causes.push("no_speaker"),
        (_, Some((_, true))) => causes.push("muted"),
        (_, Some((0..=9, _))) => causes.push("quiet"),
        _ => {}
    }
    Sound {
        speakers: f.speakers.unwrap_or_default(),
        causes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The speaker is switched off and was muted last; a display plays.
    #[tokio::test]
    async fn the_level_of_an_absent_speaker_is_no_cause() {
        use crate::{output::tests::Fake, test_support::TestApp};
        let speaker = Fake::at(5, true);
        let app = TestApp::with_output(speaker.clone());
        let causes = || async { run(&app.state, "adhan.mp3").await.causes };
        assert!(causes().await.contains(&"muted"));
        speaker
            .away
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!causes().await.contains(&"muted"));
    }

    /// The clock of the tests is never right: the call waits for it, the test sound does not.
    #[tokio::test]
    async fn only_the_call_needs_the_right_time() {
        let app = crate::test_support::TestApp::new();
        assert!(run(&app.state, "adhan.mp3").await.causes.contains(&"clock"));
        assert!(!of_chime(&app.state).await.causes.contains(&"clock"));
    }

    #[test]
    fn no_sound_names_only_detected_causes() {
        let base = || SoundFacts {
            built: true,
            clock: true,
            file: FileCheck::Fine,
            output_down: false,
            speakers: Some(vec!["Kitchen".into()]),
            volume: Some((60, false)),
        };
        let check = |change: fn(&mut SoundFacts)| {
            let mut f = base();
            change(&mut f);
            judge(f).causes
        };
        assert!(check(|_| {}).is_empty());
        assert!(check(|f| f.volume = None).is_empty(), "only displays play");
        assert_eq!(check(|f| f.volume = Some((60, true))), ["muted"]);
        assert_eq!(check(|f| f.volume = Some((3, false))), ["quiet"]);
        assert_eq!(
            check(|f| (f.file, f.output_down) = (FileCheck::Missing, true)),
            ["file_missing", "no_output"]
        );
        assert_eq!(check(|f| f.clock = false), ["clock"]);
        assert_eq!(check(|f| f.speakers = Some(vec![])), ["no_speaker"]);
        assert_eq!(check(|f| f.speakers = None), ["no_server"]);
        assert_eq!(judge(base()).speakers, ["Kitchen"]);
    }
}
