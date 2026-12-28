//! Background tasks: starts all long-lived tasks, restarts edge tasks with backoff
//! ([`run_restarting`]) and watches the core tasks ([`supervise_core_tasks`]). The process ends
//! with the audio engine, however that ends, and with a panic while lowering the speaker. The
//! health check at start-up ends by itself; a panic there is only logged.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

use crate::backoff::Backoff;
use crate::{
    audio, backup, clock_trust, db, files, health, now_playing, output, playback, player, problems,
    radio_meta, repair, update, AppState,
};

/// Handles of the core tasks started in [`spawn_background_tasks`].
pub(crate) struct CoreTasks {
    btduck_h: JoinHandle<()>,
    health_h: JoinHandle<()>,
}

/// Starts all background tasks in a fixed order. The handles of the core tasks go to
/// [`supervise_core_tasks`].
pub(crate) fn spawn_background_tasks(
    state: &Arc<AppState>,
    duck_rx: UnboundedReceiver<bool>,
) -> CoreTasks {
    // Reports the level of the speaker live to all open settings pages. Sound does not depend
    // on it, so its end restarts only this task.
    tokio::spawn(run_restarting("output-watch", edge_backoff(), {
        let st = state.clone();
        move || st.output.clone().watch(st.clone())
    }));

    // Lowering the speaker: follows the signals of the engine (adhan/salawat -> 70 %, then
    // back). At startup it restores the volume after an interrupted announcement once the
    // speaker is reachable, and it has an emergency stop.
    let duck = output::duck::run(state.db.clone(), duck_rx, state.output.clone());
    let btduck_h = tokio::spawn(duck);

    // Before anything else: the call to prayer asks whether the clock is right.
    tokio::spawn(run_restarting("clock", edge_backoff(), clock_trust::run));

    // Before a restart: which announcement was stopped by hand.
    tokio::spawn(run_restarting("stopped-announcement", edge_backoff(), {
        let st = state.clone();
        move || audio::stopped::run(st.db.clone(), st.infra.audio_status.clone())
    }));

    // Whatever works with dates waits until the clock is right.
    let clock_ok: fn() -> bool = || clock_trust::clock_state().plays();

    // Delete old entries, give back free space, shorten the WAL.
    tokio::spawn(run_restarting("db-tidy", edge_backoff(), {
        let db = state.db.clone();
        move || db::run_tidy(db.clone(), clock_ok)
    }));

    // Daily database backup; errors are only logged.
    tokio::spawn(run_restarting("db-backup", edge_backoff(), {
        let db = state.db.clone();
        move || backup::run(db.clone(), clock_ok)
    }));
    tokio::spawn(run_restarting("backup-copy", edge_backoff(), {
        let st = state.clone();
        move || backup::run_copy(st.clone(), clock_ok)
    }));

    // Player: remember history and playback position, measure loudness.
    tokio::spawn(run_restarting("player-state", edge_backoff(), {
        let st = state.clone();
        move || player::run_player_state(st.clone())
    }));
    // A station or live TV that fails for good gives way to what played before.
    tokio::spawn(run_restarting("source-fallback", edge_backoff(), {
        let st = state.clone();
        move || playback::fallback::run(st.clone())
    }));
    tokio::spawn(run_restarting("loudness", edge_backoff(), {
        let st = state.clone();
        move || player::loudness_worker(st.clone())
    }));

    for task in state.plugins.tasks(state) {
        tokio::spawn(run_restarting(task.name, edge_backoff(), task.start));
    }
    tokio::spawn(run_restarting("radio-meta", edge_backoff(), {
        let st = state.clone();
        move || radio_meta::run(st.clone())
    }));
    tokio::spawn(run_restarting("problems", edge_backoff(), {
        let st = state.clone();
        move || problems::run(st.clone())
    }));
    // Check daily for an update (never installed automatically).
    tokio::spawn(run_restarting("update-check", edge_backoff(), update::run));
    // Security updates of the system: asked for at night, when nothing plays.
    tokio::spawn(run_restarting("update-night", edge_backoff(), {
        let st = state.clone();
        move || update::run_night(st.clone())
    }));
    // Live push: changes of now_playing as the SSE event `nowplaying`.
    tokio::spawn(run_restarting("nowplaying-watcher", edge_backoff(), {
        let st = state.clone();
        move || now_playing::watch(st.clone())
    }));

    // Startup health check: logs when the clock is synchronized (or the time window ends), which
    // shows after a reboot that network and NTP came up.
    let health_h = tokio::spawn(health::run());

    CoreTasks { btduck_h, health_h }
}

/// The service runs temporarily with an in-memory database (`repair::open_for_start`): restart
/// cleanly once the file is usable again, but never around a prayer.
pub(crate) async fn restart_when_db_usable(state: Arc<AppState>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let path = db::db_path();
        let avail = crate::storage::measure(files::dir_of(&path))
            .await
            .map(|d| d.avail_bytes);
        let usable = tokio::task::spawn_blocking(move || {
            repair::usable_again(&path, &backup::backup_dir(), avail)
        })
        .await
        .unwrap_or(false);
        if usable {
            let margin = update::RESTART_MARGIN;
            let busy = || state.plugins.busy_until(&state, margin).is_some();
            crate::helper::restart("use the broker database again", busy).await;
        }
    }
}

/// Starts the supervisor for the core tasks and the audio engine.
pub(crate) fn supervise_core_tasks(
    core: CoreTasks,
    audio_join: Option<std::thread::JoinHandle<()>>,
) {
    let CoreTasks { btduck_h, health_h } = core;
    // A panic only ends its own task (panic=unwind, deliberately not abort in Cargo.toml), so
    // the feature would silently stop while the process carries on and systemd notices nothing.
    // Where that matters, the supervisor therefore exits (exit 1); systemd (Restart=on-failure)
    // starts the service again, and the duck restores the volume at startup.
    //
    // Edge tasks (plugins, output watch, nowplaying watcher) are not listed here: a panic restarts only them
    // (`run_restarting`), without taking down audio and dashboard.
    tokio::spawn(async move {
        tokio::select! {
            // Audio engine (a std::thread, not a tokio task): if it died silently, the process would
            // carry on without sound, so any end is fatal. Without the "audio" feature, audio_join
            // is None and this arm never fires.
            _ = supervise_audio("audio-engine", audio_join) => {}
            // A clean end is legitimate (channel closed = shutdown); only a panic is fatal.
            _ = supervise_panic_only("btduck", btduck_h) => {}
            // health ends on purpose (all good or time window over); a panic is logged but never
            // fatal.
            _ = supervise_log_only("health", health_h) => {}
        }
        tracing::error!("critical background task ended -> restarting the process (exit 1)");
        std::process::exit(1);
    });
}

/// Delays for restarting edge tasks: 1 s -> 60 s.
fn edge_backoff() -> Backoff {
    Backoff::new(Duration::from_secs(1), Duration::from_secs(60))
}

/// How long an edge task has to run without interruption before its backoff is reset (a rare
/// panic after days would otherwise still restart with the maximum delay).
const EDGE_STABLE_AFTER: Duration = Duration::from_secs(60);

/// Keeps an edge task alive: every end, whether a panic or the return of an endless loop, is
/// logged, and the task is built again from `make` after a backoff pause. Only returns if the
/// task was cancelled (runtime shutdown). A panic (`panic = unwind`, Cargo.toml) stays inside
/// the task and does not reach the process.
async fn run_restarting<F, Fut>(name: &'static str, mut backoff: Backoff, make: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    loop {
        let started = Instant::now();
        match tokio::spawn(make()).await {
            Ok(()) => tracing::error!(task = name, "edge task ended unexpectedly"),
            Err(e) if e.is_panic() => tracing::error!(task = name, "edge task panicked"),
            Err(_) => return, // cancelled: runtime is shutting down
        }
        if started.elapsed() >= EDGE_STABLE_AFTER {
            backoff.reset();
        }
        let wait = backoff.next_delay();
        tracing::warn!(
            task = name,
            wait_s = wait.as_secs_f32(),
            "restarting edge task"
        );
        tokio::time::sleep(wait).await;
    }
}

/// Supervises a task whose clean end is legitimate (shutdown or disabled feature): the future
/// then stays pending and the select arm never fires. Only a panic is fatal: the caller then
/// exits (exit 1), so systemd restarts the service.
async fn supervise_panic_only(name: &str, h: tokio::task::JoinHandle<()>) {
    match h.await {
        Ok(()) => std::future::pending::<()>().await,
        Err(e) if e.is_panic() => tracing::error!("background task '{name}' panicked"),
        Err(_) => tracing::error!("background task '{name}' cancelled"),
    }
}

/// Supervision for logging only: a panic is logged but never fatal (the future always stays
/// pending). For the health task, which ends on purpose.
async fn supervise_log_only(name: &str, h: tokio::task::JoinHandle<()>) {
    if let Err(e) = h.await {
        if e.is_panic() {
            tracing::error!("background task '{name}' panicked");
        }
    }
    std::future::pending::<()>().await
}

/// Supervises the audio engine, which runs on its own `std::thread`. `JoinHandle::join()` blocks
/// until the thread ends and returns a panic as a value, so it runs on the blocking pool
/// (`spawn_blocking`). Any end is fatal: without sound the device is pointless. The caller then
/// exits (exit 1) and systemd restarts the service. `None` (built without the "audio" feature)
/// means nothing to supervise, and the future stays pending.
async fn supervise_audio(name: &str, h: Option<std::thread::JoinHandle<()>>) {
    match h {
        None => std::future::pending::<()>().await,
        Some(h) => match tokio::task::spawn_blocking(move || h.join()).await {
            Ok(tr) => tracing::error!("background task '{name}': {}", audio_exit_reason(tr)),
            Err(_) => tracing::error!("background task '{name}': join monitor cancelled"),
        },
    }
}

/// Why the audio thread ended. Both are fatal; only the log text tells a panic from a regular
/// end (which an endless loop should never reach).
fn audio_exit_reason(r: std::thread::Result<()>) -> &'static str {
    match r {
        Ok(()) => "ended unexpectedly (left the loop)",
        Err(_) => "panicked",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_exit_reason_distinguishes_panic_and_end() {
        // A real panic in a child thread makes join() return Err. It does not end the test process;
        // the panic line on stderr is expected.
        let panicked = std::thread::spawn(|| panic!("simulated engine panic")).join();
        assert_eq!(audio_exit_reason(panicked), "panicked");

        let returned = std::thread::spawn(|| {}).join();
        assert_eq!(
            audio_exit_reason(returned),
            "ended unexpectedly (left the loop)"
        );
    }

    // ---------------- Edge tasks restart after a panic ----------------

    #[tokio::test]
    async fn edge_task_is_restarted_after_a_panic() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        let sup = tokio::spawn(run_restarting(
            "test",
            Backoff::new(Duration::from_millis(5), Duration::from_millis(20)),
            move || {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        panic!("simulated panic #{n}");
                    }
                    // From the 3rd run on: normal end (an endless loop that returns).
                }
            },
        ));
        // The supervisor survives panics and returns, and keeps restarting.
        tokio::time::timeout(Duration::from_secs(3), async {
            while runs.load(Ordering::SeqCst) < 5 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("at least 5 runs (2 panics + 3 returns)");
        assert!(!sup.is_finished(), "supervisor must not end");
        sup.abort();
    }

    #[test]
    fn edge_backoff_grows_to_60s() {
        let mut b = edge_backoff();
        let w: Vec<u64> = (0..8).map(|_| b.next_delay().as_secs()).collect();
        assert_eq!(w, vec![1, 2, 4, 8, 16, 32, 60, 60]);
    }
}
