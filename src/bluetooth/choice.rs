//! Which speaker belongs to this device, and changing that. The answer comes from files of root
//! ([`crate::audio::first_speaker`]); a choice goes to the root helper
//! (`packaging/libexec/pidash-speaker.sh`), which writes it and starts the audio chain again.

use std::path::PathBuf;
use std::time::Duration;

use tokio::time::{sleep, Instant};

/// Name of the request that `pidash-speaker.path` waits for.
const REQUEST: &str = "speaker";
/// The helper pauses for 2 s after each run.
const ANSWER: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(200);

pub(super) struct Choice {
    /// Runtime directory of the service. `None`: not under systemd, so nobody would answer.
    pub requests: Option<PathBuf>,
    /// The address in audio.conf. The owner wrote it, so nothing here replaces it.
    pub by_hand: Option<String>,
    /// The speaker that counts now.
    pub current: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

impl Choice {
    #[cfg(not(test))]
    pub(super) fn of_this_device() -> Self {
        Self {
            requests: crate::env_config::global().runtime_dir(),
            by_hand: crate::audio::conf().bt_mac.clone(),
            current: Box::new(crate::audio::first_speaker),
        }
    }

    /// Returns whether `address` (`None` = no speaker) is the one that counts from now on.
    pub(super) async fn store(&self, address: Option<&str>) -> bool {
        let is_it = || (self.current)().as_deref() == address;
        if is_it() {
            return true;
        }
        let Some(dir) = &self.requests else {
            return false;
        };
        let (draft, request) = (dir.join("speaker.new"), dir.join(REQUEST));
        // The helper starts as soon as the file is there, so it has to be complete by then.
        let asked = std::fs::write(&draft, address.unwrap_or_default())
            .and_then(|()| std::fs::rename(&draft, &request));
        if let Err(e) = asked {
            tracing::warn!(error = %e, "Bluetooth speaker not handed to the helper");
            return false;
        }
        let end = Instant::now() + ANSWER;
        while !is_it() {
            if Instant::now() >= end {
                // Lying there it would do its work at some later time.
                let _ = std::fs::remove_file(&request);
                tracing::warn!("the helper (pidash-speaker.path) did not answer");
                return false;
            }
            sleep(STEP).await;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    /// The module, the path unit and the script name the same file.
    #[test]
    fn the_helper_waits_for_this_request() {
        let unit = include_str!("../../packaging/systemd/system/pidash-speaker.path");
        let script = include_str!("../../packaging/libexec/pidash-speaker.sh");
        let path = format!("/run/pidash/{}", super::REQUEST);
        assert!(unit.contains(&format!("\nPathExists={path}\n")));
        assert!(script.contains(&format!("\nREQ={path}\n")));
    }
}
