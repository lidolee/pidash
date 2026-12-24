//! Tick of the engine loop, and waiting for the next command.

use std::time::Duration;

use super::command::AudioCmd;

/// Tick of the engine loop. The loop does NOT sleep this long; it waits at most this long on the
/// command channel ([`wait_for_cmd`]), so commands are handled at once rather than at the end of
/// the tick.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const ENGINE_TICK: Duration = Duration::from_millis(100);

/// Wait while the system clock is not synchronized yet.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const UNSYNCED_TICK: Duration = Duration::from_millis(500);

/// Result of [`wait_for_cmd`].
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum CmdWait {
    /// A command arrived (at once, without waiting for the rest of the tick).
    Cmd(AudioCmd),
    /// Timed out, no command.
    Timeout,
    /// All senders are gone. `timeout` has already been slept, so that the loop does not spin.
    Closed,
}

/// Waits up to `timeout` for the next command.
///
/// **Why:** the engine thread is a std thread, but the channel is a tokio `UnboundedReceiver`
/// (which has no `recv_timeout`). A small current-thread runtime per thread (`rt`) allows
/// `timeout(recv())`: the thread sleeps in the kernel until a command or the timeout arrives (no
/// busy loop), and a click reaches the engine at once instead of after the rest of the tick
/// (measured before: 95 to 119 ms). Without a runtime (it failed to build) this falls back to
/// sleeping.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn wait_for_cmd(
    rt: Option<&tokio::runtime::Runtime>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<AudioCmd>,
    timeout: Duration,
) -> CmdWait {
    let Some(rt) = rt else {
        std::thread::sleep(timeout);
        return CmdWait::Timeout;
    };
    let waited = rt.block_on(async { tokio::time::timeout(timeout, rx.recv()).await });
    match waited {
        Ok(Some(cmd)) => CmdWait::Cmd(cmd),
        Ok(None) => {
            std::thread::sleep(timeout);
            CmdWait::Closed
        }
        Err(_) => CmdWait::Timeout,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::command::detached_handle;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("rt")
    }

    #[test]
    fn command_ends_the_wait_at_once() {
        let (h, mut rx) = detached_handle();
        let rt = rt();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            h.ambient_pause(true);
        });
        let t0 = std::time::Instant::now();
        let r = wait_for_cmd(Some(&rt), &mut rx, Duration::from_secs(5));
        assert!(matches!(r, CmdWait::Cmd(AudioCmd::AmbientPause(true))));
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "does not wait for the rest of the tick"
        );
    }

    #[test]
    fn without_a_command_the_timeout_expires() {
        let (_h, mut rx) = detached_handle();
        let rt = rt();
        let t0 = std::time::Instant::now();
        let r = wait_for_cmd(Some(&rt), &mut rx, Duration::from_millis(60));
        assert!(matches!(r, CmdWait::Timeout));
        assert!(t0.elapsed() >= Duration::from_millis(55), "no busy return");
    }

    #[test]
    fn closed_channel_does_not_spin() {
        let (h, mut rx) = detached_handle();
        drop(h);
        let rt = rt();
        let t0 = std::time::Instant::now();
        let r = wait_for_cmd(Some(&rt), &mut rx, Duration::from_millis(40));
        assert!(matches!(r, CmdWait::Closed));
        assert!(t0.elapsed() >= Duration::from_millis(35));
    }
}
