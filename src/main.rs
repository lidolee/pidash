//! PiDash: hub for a Raspberry Pi in a single program. Embedded web server (axum) and API,
//! ambient audio (rodio -> Snapcast), prayer times and scheduler. Runs as a systemd
//! service on port 80.
//!
//! `main.rs` only holds the startup order. What happens before the plugins load their data stands
//! above `main`; a test in `plugins.rs` goes by that. State in [`state`], router in [`router`],
//! background tasks in [`supervisor`], web files in [`assets`] and [`pages`], HTTP handlers in
//! [`api`].

// A function beyond 100 lines (the default of the lint) does more than one thing. Tests may be
// longer: a table of cases or a sequence of requests is one thing.
#![cfg_attr(not(test), warn(clippy::too_many_lines))]

mod announce;
mod api;
mod appearance;
mod assets;
mod audio;
mod backoff;
mod backup;
#[cfg(test)]
mod behaviour_snapshots;
mod bluetooth;
mod bus;
mod calculation;
mod clock;
mod clock_trust;
mod config;
mod coordinates;
#[cfg(test)]
mod core_alone_tests;
#[cfg(test)]
mod css_guard;
mod db;
mod dl_progress;
mod env_config;
mod error;
mod extract;
mod files;
mod google;
mod health;
mod helper;
mod hhmm;
mod i18n;
mod infra;
mod library;
mod lights;
mod linesock;
mod listener;
mod live;
mod login;
mod media;
mod network;
mod now_playing;
mod offline;
mod output;
mod pages;
mod panics;
mod places;
mod playback;
mod player;
mod plugin;
mod plugins;
mod problems;
mod process;
mod qr;
mod radio;
mod radio_meta;
mod recovery;
mod relay;
mod repair;
mod request;
mod router;
mod setup;
mod sound_check;
mod start;
mod state;
mod storage;
mod supervisor;
#[cfg(test)]
mod test_support;
mod tools;
mod update;
mod wall_language;
mod web;

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};

use config::Settings;

pub(crate) use router::build_router;
// `pub` at the crate root: with `pub(crate)`, a build without the "audio" feature reports
// engine methods reachable through the fields as dead code.
pub use state::{AppState, AudioSnapshot};

/// Logs go to stderr -> journald. The level comes from RUST_LOG (e.g. `RUST_LOG=pidash=debug`);
/// INFO if it is missing or invalid.
fn start_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();
}

/// What the device has stored, and the plugins that are on with it.
struct Stored {
    settings: Settings,
    db: db::Db,
    /// The file could not be opened: `db` is an empty one in memory.
    db_temporary: bool,
    plugins: plugins::Plugins,
}

/// Settings, database and music library, repaired where needed: the start never fails because of
/// them.
fn open_stored() -> Stored {
    let had_settings = config::existed(&config::config_path());
    let mut settings = Settings::load();
    tracing::info!(
        "start: place {},{} ({}), volume {}%",
        settings.latitude,
        settings.longitude,
        settings.timezone,
        settings.volume_percent
    );

    let (db, db_temporary) = repair::open_for_start(&db::db_path(), &backup::backup_dir());
    if db_temporary {
        plugins::recall_switches(&db, &db::db_path());
    }
    let plugins = plugins::Plugins::new(plugins::all(), &db, &tools::Tools::from_env());
    if !plugins.off().is_empty() {
        tracing::info!("plugins switched off: {}", plugins.off());
    }
    if let Some(new) = start::begin(&db, had_settings) {
        tracing::info!("new device: first start");
        // Saved so that it does not get other values after a restart either.
        let saved = new.clone().validate().map(|v| Settings::save(&v));
        if !matches!(saved, Ok(Ok(()))) {
            tracing::error!(?saved, "settings of the new device not saved");
        }
        settings = new;
    }
    // Prepare the audio library before the first plan and the engine (directories, empty
    // `.incoming`, take over existing files by hard link, match DB and disk): the engine then
    // resolves library paths from the start, and no path changes during playback.
    match library::prepare(&db, &audio::media_dir()) {
        Ok(r) => tracing::info!(
            linked = r.linked,
            requeued = r.requeued,
            "audio library ready"
        ),
        Err(e) => tracing::error!(error = %e, "audio library not prepared"),
    }
    Stored {
        settings,
        db,
        db_temporary,
        plugins,
    }
}

/// The speaker: a plugin's way out, otherwise the device's own. That one gets its level before
/// the engine plays the first sound, unless PipeWire hangs: no call to prayer waits for that.
async fn choose_output(plugins: &plugins::Plugins, db: &db::Db) -> Arc<dyn output::Output> {
    let mark_units = {
        let (plugins, db) = (plugins.clone(), db.clone());
        move || plugins.mark_units(&db, env_config::global().runtime_dir().as_deref())
    };
    match plugins.output() {
        Some(output) => {
            mark_units();
            output
        }
        None => {
            let local = output::Local::new(db.clone());
            let local = Arc::new(local);
            // Only then: when the units of Snapcast stop, the speaker already has its level.
            let wait = output::local::START_WAIT;
            local.clone().prepare_within(wait, mark_units).await;
            local
        }
    }
}

/// The state with the running audio engine.
struct Running {
    state: Arc<AppState>,
    /// Lowering the speaker for an announcement: the engine reports here when one
    /// (adhan/salawat/Friday) begins or ends; `output::duck` then sets the speaker to 70 % and
    /// back afterwards.
    duck_rx: mpsc::UnboundedReceiver<bool>,
    audio_join: Option<std::thread::JoinHandle<()>>,
}

/// Starts the audio engine and builds the state around it.
async fn start_engine(settings: Settings, db: db::Db, plugins: plugins::Plugins) -> Running {
    // Shared by the web server and the audio engine.
    let settings = Arc::new(RwLock::new(settings));
    // YouTube protection: a stored block (bot check) stays in force after a restart.
    tools::YtGate::global().attach(&db, &settings);

    // One-off test event: a click on "Test" sets it, the engine and /api/audio read it, so the
    // test adhan plays in sync on Bluetooth and in all browsers.
    let test_event = Arc::new(RwLock::new(None));

    // Hand-over from the pipelines of plugins to the engine (sound on the ambient sink).
    let feeds = plugins.feeds();
    let plan = Arc::new(RwLock::new(audio::AmbientPlan {
        feeds: feeds.iter().map(|(prefix, _)| *prefix).collect(),
        ..Default::default()
    }));
    audio::rebuild_plan(&db, &plan);

    let (duck_tx, duck_rx) = mpsc::unbounded_channel::<bool>();
    // Now playing: the engine writes the current ambient track and the pause, the player reads
    // them (ambient only, never the adhan).
    let paused = playback::starts_paused(&db, &plugins);
    let now_playing: audio::NowShared = Arc::new(RwLock::new(audio::NowPlaying {
        paused,
        user_paused: paused,
        ..Default::default()
    }));
    // Engine heartbeat: beaten by the engine once per loop iteration, evaluated by /healthz and
    // the systemd watchdog. The same Arc goes into AppState.
    let engine_beat = Arc::new(health::Heartbeat::new());
    let audio_status = Arc::new(audio::AudioStatus::default());
    // An announcement that was stopped by hand stays silent after a restart too.
    audio::stopped::restore(&db, &audio_status);
    // When the clock was last known to be right (adhan even without internet).
    clock_trust::start(&db);
    let output = choose_output(&plugins, &db).await;
    let opener = output.opener();
    tracing::info!("audio: the engine plays into the {}", opener.name());
    let (audio, audio_join) = audio::spawn_with_heartbeat(
        plugins.clone(),
        settings.clone(),
        test_event.clone(),
        plan.clone(),
        duck_tx,
        now_playing.clone(),
        engine_beat.clone(),
        // After a restart or update, continue at the saved position or stay paused.
        player::resume_command(&db, &plan)
            .into_iter()
            .chain(paused.then_some(audio::AudioCmd::AmbientPause(true)))
            .collect(),
        feeds,
        opener,
        audio_status.clone(),
    );
    // Tell the engine the stored repeat state: it always starts with loop on, even if kv
    // `ambient_loop` is off.
    audio.ambient_loop(
        db::kv_get(&db, "ambient_loop")
            .map(|v| v != "0")
            .unwrap_or(true),
    );

    // Live volume broadcast: starts with the master from the settings; Bluetooth is unknown
    // (bt_ok=false) until the snapserver watcher reports the real level.
    let (audio_tx, _) = broadcast::channel::<AudioSnapshot>(16);
    let audio_state0 = AudioSnapshot {
        master: settings.read().volume_percent.min(100),
        bt_percent: 0,
        bt_muted: false,
        bt_ok: false,
    };

    let state = Arc::new(AppState {
        plugins,
        output,
        settings,
        audio,
        test_event,
        db,
        plan,
        now_playing,
        blinking: Default::default(),
        audio_state: RwLock::new(audio_state0),
        audio_tx,
        last_vol_cmd: Mutex::new(None),
        infra: infra::Infra {
            engine_beat,
            audio_status,
            ..infra::Infra::from_env()
        },
    });
    Running {
        state,
        duck_rx,
        audio_join,
    }
}

#[tokio::main]
async fn main() {
    // Administration on the device: `pidash setup-code`, `login-reset`, `key …`.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = login::cli::run(&args) {
        std::process::exit(code);
    }

    start_logging();
    panics::report_known_ones_once();

    // Read the environment once and freeze it: from here on all modules get their PIDASH_*
    // values from `env_config::global()`.
    env_config::install(env_config::EnvConfig::from_process_env());

    // Apply a released restore before anything reads the settings or the DB.
    backup::bundle::apply_pending(&backup::bundle::Places::from_env(), chrono::Utc::now());

    let Stored {
        settings,
        db,
        db_temporary,
        plugins,
    } = open_stored();
    let Running {
        state,
        duck_rx,
        audio_join,
    } = start_engine(settings, db, plugins).await;

    // Nothing is fetched at startup: a stored video is ended, not resolved (only a click starts
    // it again). The engine has been paused for it from its first plan.
    playback::stop_feed_at_start(&state);
    // Before the sleep timer, which may stop them again.
    state.plugins.start(&state);
    player::sleep_restore(&state);

    let core_tasks = supervisor::spawn_background_tasks(&state, duck_rx);
    if db_temporary {
        tokio::spawn(supervisor::restart_when_db_usable(state.clone()));
    }

    supervisor::supervise_core_tasks(core_tasks, audio_join);

    // Host header allowlist (protection against DNS rebinding). It comes only from the
    // environment, never from pidash.toml, so that the settings page cannot move this
    // security boundary.
    let host_allow = web::HostAllow::from_env();

    // Pings the systemd watchdog only while DB and engine heartbeat are healthy.
    tokio::spawn(health::watchdog_loop(state.clone()));

    serve(build_router(state.clone(), host_allow), &state).await;
}

/// Listens until the shutdown and then ends the process.
async fn serve(app: axum::Router, state: &AppState) {
    let addr = format!("0.0.0.0:{}", env_config::global().port());
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            // Not a panic: that would wait for the audio thread, which never ends (see the exit
            // below), and the service would hang instead of being started again.
            tracing::error!("cannot listen on {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("listening on http://{addr}");
    // Only now is the service reachable: READY for systemd's `Type=notify`.
    health::notify_ready();

    let serving = axum::serve(
        listener::Limited::new(listener),
        app.layer(axum::middleware::from_fn(listener::track))
            .into_make_service_with_connect_info::<listener::Peer>(),
    )
    .with_graceful_shutdown(shutdown_signal());
    // The event stream of an open page never ends by itself, so waiting has a limit.
    let overdue = async {
        shutdown_signal().await;
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };
    tokio::select! {
        done = std::future::IntoFuture::into_future(serving) => done.expect("server error"),
        () = overdue => tracing::info!("open connections cut"),
    }

    // Exit at once after the graceful shutdown (SIGINT, or SIGTERM from systemd). Otherwise the
    // runtime drop of #[tokio::main] waits for the spawn_blocking(join) of the endless audio
    // thread (supervise_audio), and Ctrl-C hangs. Only the player has something to store: where
    // the song is. TOML writes are atomic per change, and the SQLite DB runs in WAL mode.
    let _ = health::sd_notify("STOPPING=1");
    player::save_at_shutdown(state);
    std::process::exit(0);
}

/// How long requests may still take after the signal.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Ctrl-C, or the SIGTERM with which systemd stops and restarts the service.
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let terminated = async {
        match signal(SignalKind::terminate()) {
            Ok(mut term) => term.recv().await,
            Err(e) => {
                tracing::warn!(error = %e, "no SIGTERM handler, the position is not stored on stop");
                std::future::pending().await
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminated => {}
    }
}
