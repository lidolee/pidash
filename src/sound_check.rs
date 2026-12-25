//! "I hear nothing": why a sound of the device cannot be heard right now. For someone who stands
//! there waiting, so without the grace periods of [`crate::problems`], which watches in the
//! background and speaks in sentences; here the pages have the words for each cause.

use serde::Serialize;

use crate::announce::sound_there;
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
    file: FileCheck,
    output_down: bool,
    /// Who receives the sound; `None` = the output does not answer.
    speakers: Option<Vec<String>>,
    /// Volume of the Bluetooth speaker, if there is one.
    volume: Option<(u8, bool)>,
}

#[derive(Clone, Copy, PartialEq)]
enum FileCheck {
    Fine,
    Missing,
    Damaged,
}

/// Why the sound `file` cannot be heard right now.
pub async fn run(state: &AppState, file: &str) -> Sound {
    let (speakers, level) = tokio::join!(state.output.listeners(), state.output.level());
    let status = &state.infra.audio_status;
    judge(SoundFacts {
        built: cfg!(feature = "audio"),
        file: if !sound_there(file) {
            FileCheck::Missing
        } else if status.broken_files().contains(&file) {
            FileCheck::Damaged
        } else {
            FileCheck::Fine
        },
        output_down: status.output_down_for().is_some(),
        speakers,
        volume: level.map(|l| (l.percent, l.muted)),
    })
}

fn judge(f: SoundFacts) -> Sound {
    let mut causes = Vec::new();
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

    #[test]
    fn no_sound_names_only_detected_causes() {
        let base = || SoundFacts {
            built: true,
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
        assert_eq!(check(|f| f.speakers = Some(vec![])), ["no_speaker"]);
        assert_eq!(check(|f| f.speakers = None), ["no_server"]);
        assert_eq!(judge(base()).speakers, ["Kitchen"]);
    }
}
