//! Requests to the root helper (`pidash-plugins.path`, `packaging/libexec/pidash-plugins.sh`).
//!
//! PiDash runs unprivileged and starts or stops nothing itself. It puts an empty file into a
//! directory the helper watches; the name stands for one fixed thing, and nothing else can be
//! said. Design: docs/architecture/plugins.md.

use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    /// The markers of the plugins that are off were written: stop and start their units.
    PluginsChanged,
    /// `systemctl restart pidash.service`.
    Restart,
    /// Delete the keys of the lamp hubs, which PiDash itself cannot reach. Only from
    /// `pidash login-reset`, a process of its own next to the service.
    ForgetHubs,
}

impl Request {
    /// File name that `pidash-plugins.path` waits for.
    fn file(self) -> &'static str {
        match self {
            Request::PluginsChanged => "plugins-changed",
            Request::Restart => "restart",
            Request::ForgetHubs => "forget-hubs",
        }
    }
}

/// Places the request in `dir`: the runtime directory of the service, or for
/// [`Request::ForgetHubs`] the directory of the database.
pub(crate) fn ask(dir: &Path, request: Request) -> std::io::Result<()> {
    std::fs::write(dir.join(request.file()), "")
}

/// Takes a request back that nobody has read yet. `false`: the helper has it.
fn withdraw(dir: &Path, request: Request) -> bool {
    std::fs::remove_file(dir.join(request.file())).is_ok()
}

/// The directory of the database that the helper watches ([`Request::ForgetHubs`]).
pub(crate) const STATE: &str = "/var/lib/pidash";

/// Like [`ask`], and waits at most `wait` until the helper has the request. Unanswered it is
/// taken back: lying there it would do its work at some later time, for someone else.
pub(crate) fn ask_and_wait(dir: &Path, request: Request, wait: Duration) -> std::io::Result<()> {
    ask(dir, request)?;
    let end = Instant::now() + wait;
    while dir.join(request.file()).exists() {
        if Instant::now() < end {
            std::thread::sleep(STEP);
        } else if withdraw(dir, request) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the helper did not answer. Start it with `sudo systemctl enable --now \
                 pidash-plugins.path` and repeat this command",
            ));
        }
    }
    Ok(())
}

/// The helper restarts at most every 5 s and may be busy with another request.
const ANSWER: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(200);

/// Ends this process so that systemd starts it again, but never while `busy`. Through the helper
/// where there is one: systemd waits longer after every exit with an error (`RestartSteps=`, up
/// to a minute, and a healthy run does not reset that), but not after `systemctl restart`.
pub(crate) async fn restart(what_for: &str, busy: impl Fn() -> bool) -> ! {
    let dir = crate::env_config::global().runtime_dir();
    tracing::warn!("Restarting to {what_for}");
    unanswered(dir.as_deref(), busy, ANSWER).await;
    tracing::warn!("Restarting to {what_for} (exit 1)");
    std::process::exit(1);
}

/// Asks the helper for the restart and gives it `wait`. Returns only if it did not come (not
/// under systemd, or a package without the helper) and nothing is `busy`.
async fn unanswered(dir: Option<&Path>, busy: impl Fn() -> bool, wait: Duration) {
    let mut waited = Duration::ZERO;
    loop {
        while busy() {
            tokio::time::sleep(STEP).await;
        }
        let Some(dir) = dir.filter(|_| waited < wait) else {
            return;
        };
        if let Err(e) = ask(dir, Request::Restart) {
            tracing::warn!(error = %e, "restart not requested from the helper");
            return;
        }
        // The helper takes the request only when it restarts, so until then something that begins
        // now still holds it off.
        while !busy() && waited < wait {
            tokio::time::sleep(STEP).await;
            waited += STEP;
        }
        if !withdraw(dir, Request::Restart) {
            // Taken: systemd ends this process any moment. Exiting too would be a second restart.
            tokio::time::sleep(wait).await;
            waited = wait;
        }
        if waited >= wait {
            tracing::warn!("the helper (pidash-plugins.path) did not restart PiDash");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_request_is_just_an_empty_file_and_may_be_repeated() {
        let dir = tempfile::tempdir().unwrap();
        for r in [
            Request::PluginsChanged,
            Request::Restart,
            Request::ForgetHubs,
            Request::ForgetHubs,
        ] {
            ask(dir.path(), r).unwrap();
            assert_eq!(std::fs::read(dir.path().join(r.file())).unwrap(), b"");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        assert!(ask(&dir.path().join("missing"), Request::Restart).is_err());
    }

    /// The three parts name the same files: this module, the path unit and the script.
    #[test]
    fn the_helper_waits_for_exactly_these_requests() {
        let unit = include_str!("../packaging/systemd/system/pidash-plugins.path");
        let script = include_str!("../packaging/libexec/pidash-plugins.sh");
        // The keys of the lamp hubs only next to the database, for `pidash login-reset`.
        let all = [
            (Request::PluginsChanged, "/run/pidash", "$REQ"),
            (Request::Restart, "/run/pidash", "$REQ"),
            (Request::ForgetHubs, STATE, "$STATE"),
        ];
        for (r, dir, var) in all {
            let file = r.file();
            let watched = format!("\nPathExists={dir}/{file}\n");
            assert!(unit.contains(&watched), "{file}");
            assert!(script.contains(&format!("take \"{var}/{file}\"")), "{file}");
        }
        assert!(script.contains(&format!("\nSTATE={STATE}\n")));
        assert_eq!(unit.matches("\nPathExists=").count(), all.len());
        assert_eq!(script.matches("take \"$").count(), all.len());
    }

    /// Returning means: exit as before the helper existed.
    #[tokio::test(start_paused = true)]
    async fn the_restart_falls_back_when_the_helper_does_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let began = tokio::time::Instant::now();
        unanswered(Some(dir.path()), || false, ANSWER).await;
        assert_eq!(began.elapsed(), ANSWER);
        // Taken back: otherwise the helper restarts once more after the exit.
        assert!(!dir.path().join("restart").exists());
    }

    /// The helper has the request, so its restart is on the way: no exit next to it.
    #[tokio::test(start_paused = true)]
    async fn the_restart_leaves_a_helper_that_answered_time() {
        let dir = tempfile::tempdir().unwrap();
        let began = tokio::time::Instant::now();
        let taken = async {
            tokio::time::sleep(ANSWER / 2).await;
            assert!(withdraw(dir.path(), Request::Restart), "asked");
        };
        tokio::join!(unanswered(Some(dir.path()), || false, ANSWER), taken);
        assert_eq!(began.elapsed(), ANSWER * 2);
    }

    /// A display goes dark for its power cycle while the helper waits for its turn.
    #[tokio::test(start_paused = true)]
    async fn nothing_that_begins_meanwhile_is_cut_off() {
        let dir = tempfile::tempdir().unwrap();
        let asked = || dir.path().join("restart").exists();
        let busy = Cell::new(true);
        let began = tokio::time::Instant::now();
        let story = async {
            let pause = || tokio::time::sleep(Duration::from_secs(3));
            pause().await;
            assert!(!asked(), "busy: not asked yet");
            busy.set(false);
            pause().await;
            assert!(asked());
            busy.set(true);
            pause().await;
            assert!(!asked(), "taken back");
            busy.set(false);
            pause().await;
            assert!(asked(), "and asked again");
            // Also at the end of the wait.
            busy.set(true);
            tokio::time::sleep(ANSWER * 3).await;
            busy.set(false);
        };
        tokio::join!(unanswered(Some(dir.path()), || busy.get(), ANSWER), story);
        assert!(began.elapsed() > ANSWER * 4);
        assert!(!asked());
    }

    #[test]
    fn a_request_nobody_reads_does_not_stay() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("forget-hubs");
        let e = ask_and_wait(dir.path(), Request::ForgetHubs, STEP).unwrap_err();
        assert!(e.to_string().contains("pidash-plugins.path"), "{e}");
        assert!(!file.exists());

        std::thread::scope(|s| {
            s.spawn(|| {
                while std::fs::remove_file(&file).is_err() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            ask_and_wait(dir.path(), Request::ForgetHubs, ANSWER).unwrap();
        });
    }

    #[tokio::test]
    async fn without_a_place_for_requests_the_restart_does_not_wait() {
        let dir = tempfile::tempdir().unwrap();
        let began = Instant::now();
        // Not under systemd.
        unanswered(None, || false, ANSWER).await;
        // The directory is gone or read-only.
        unanswered(Some(&dir.path().join("missing")), || false, ANSWER).await;
        assert!(began.elapsed() < ANSWER / 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
