//! Switches of the plugins (Settings → Features). A switch applies from the next start, so the
//! service restarts by itself afterwards, like after a restore, unless the plugin is off either
//! way.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[cfg(test)]
use super::shared::before_exit;
use super::shared::{restart, JsonBody, BUSY};
use crate::error::AppError;
use crate::{backup, update, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/plugins", get(api_list))
        .route("/api/v1/plugins/{id}", post(api_switch))
}

/// The restart waits until nothing has been switched for this long: several switches in a row
/// need only one.
const QUIET: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
struct Wanted {
    on: bool,
}

/// `restarting`: a switch has been changed and the restart is still to come. Never waits: while
/// a switch is being stored or the restart waits for a plugin to finish, the lock is taken, and
/// that means the same.
async fn api_list(State(state): State<Arc<AppState>>) -> Result<Json<Value>, AppError> {
    let restarting = match state.plugins.switched.try_lock() {
        Ok(switched) => switched.is_some(),
        Err(_) => true,
    };
    let list = state.plugins.switches(&state.db)?;
    Ok(Json(json!({ "plugins": list, "restarting": restarting })))
}

async fn api_switch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    JsonBody(want): JsonBody<Wanted>,
) -> Result<Json<Value>, AppError> {
    // What would be stored there is gone after the restart.
    if backup::in_memory(&state.db) {
        return Err(AppError::Unavailable(
            "The database is not available right now, so features cannot be switched.".into(),
        ));
    }
    // One switch after the other, and none during the exit: what was answered is stored.
    let mut switched = state.plugins.switched.lock().await;
    let list = state.plugins.switches(&state.db)?;
    let now = list.iter().find(|s| s.id == id);
    let now = now.ok_or_else(|| AppError::NotFound("unknown feature".into()))?;
    if want.on && now.missing {
        return Err(AppError::Conflict(
            "This feature is not installed on this device.".into(),
        ));
    }
    // Only what changes this run needs a restart, unless one is on its way: it then waits for
    // this switch like for any other.
    let restarts = switched.is_some() || state.plugins.changes(&state.db, now.id, want.on)?;
    if now.on != want.on && !restarts {
        state.plugins.switch(&state, now.id, want.on)?;
        tracing::info!(
            plugin = now.id,
            on = want.on,
            "plugin switched, off either way"
        );
    } else if now.on != want.on {
        // The first switch waits for a running backup; the later ones share its restart.
        let busy = match *switched {
            None => Some(BUSY.lock().await),
            Some(_) => None,
        };
        if let Some(why) = state.plugins.busy_until(&state, update::RESTART_MARGIN) {
            return Err(AppError::Conflict(why));
        }
        state.plugins.switch(&state, now.id, want.on)?;
        tracing::info!(plugin = now.id, on = want.on, "plugin switched");
        *switched = Some(Instant::now());
        if let Some(busy) = busy {
            restart(&state, busy, "switch plugins", quiet(state.clone()));
        }
    }
    Ok(Json(json!({ "restarting": switched.is_some() })))
}

/// Over once the last switch is [`QUIET`] ago. Returns the lock, so that no other one follows.
async fn quiet(state: Arc<AppState>) -> impl Send {
    loop {
        let switched = state.plugins.switched.clone().lock_owned().await;
        let age = switched.map_or(QUIET, |at| at.elapsed());
        if age >= QUIET {
            return switched;
        }
        drop(switched);
        tokio::time::sleep(QUIET - age).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::test_support::{far_from_busy, request, TestApp};
    use axum::http::{Method, StatusCode};

    const LIST: &str = "/api/v1/plugins";

    fn app(dir: &std::path::Path) -> TestApp {
        let conn = db::open_fresh(&dir.join("broker.db")).unwrap();
        let app = TestApp::with_db(Arc::new(parking_lot::Mutex::new(conn)));
        far_from_busy(&app.state);
        app
    }

    async fn switch(app: &TestApp, id: &str, on: bool) -> (StatusCode, Value) {
        let body = Some(json!({ "on": on }));
        request(&app.router, Method::POST, &format!("{LIST}/{id}"), body).await
    }

    async fn list(app: &TestApp) -> Value {
        let (s, b) = request(&app.router, Method::GET, LIST, None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    /// What is off after the restart.
    fn next_start(app: &TestApp) -> String {
        let next = crate::plugins::Plugins::new(
            crate::plugins::all(),
            &app.state.db,
            &crate::test_support::tools(),
        );
        next.off().into()
    }

    /// The ids whose stored switch is off.
    fn next_off(app: &TestApp) -> Vec<String> {
        let stored = db::kv_get(&app.state.db, "plugins").unwrap_or_else(|| "{}".into());
        let stored: std::collections::BTreeMap<String, bool> =
            serde_json::from_str(&stored).unwrap();
        stored
            .into_iter()
            .filter(|(_, on)| !on)
            .map(|s| s.0)
            .collect()
    }

    fn off(list: &Value) -> Vec<&str> {
        let all = list["plugins"].as_array().unwrap().iter();
        let off = all.filter(|p| p["on"] == false);
        off.map(|p| p["id"].as_str().unwrap()).collect()
    }

    /// A plugin without its package cannot be switched on, but it can be switched off, and
    /// one that only needs another can be switched as always.
    #[tokio::test]
    async fn a_plugin_without_its_package_cannot_be_switched_on() {
        use crate::test_support::parts;
        use crate::tools::Tools;
        let dir = tempfile::tempdir().unwrap();
        let none = Tools::for_test(dir.path().join("yt-dlp"), dir.path().to_path_buf());
        let conn = db::open_fresh(&dir.path().join("broker.db")).unwrap();
        let db = Arc::new(parking_lot::Mutex::new(conn));
        db::kv_set(&db, "plugins", r#"{"packaged":false}"#);
        let plugins = crate::plugins::Plugins::new(parts(), &db, &none);
        let app = TestApp::with_plugins(db, plugins);
        far_from_busy(&app.state);

        let all = list(&app).await;
        let one = json!({"id": "packaged", "on": false, "needs": null, "missing": true});
        assert!(all["plugins"].as_array().unwrap().contains(&one), "{all}");
        let (status, body) = switch(&app, "packaged", true).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let said = "This feature is not installed on this device.";
        assert_eq!(body["error"]["message"], said, "{body}");
        assert_eq!(list(&app).await, all, "nothing stored, no restart");
        // Off stays possible, and so does everything else. `on-top` needs the missing one and is
        // off either way, so nothing restarts for it.
        let same = (StatusCode::OK, json!({"restarting": false}));
        assert_eq!(switch(&app, "packaged", false).await, same);
        assert_eq!(switch(&app, "on-top", false).await, same);
        assert_eq!(next_off(&app), ["on-top", "packaged"]);
        let (status, body) = switch(&app, "child", false).await;
        assert_eq!(
            (status, &body["restarting"]),
            (StatusCode::OK, &json!(true))
        );
    }

    /// The restart is for what runs. A switch of a plugin that is off anyway, because its package
    /// or the plugin it needs is missing, is stored and nothing restarts.
    #[tokio::test]
    async fn a_switch_that_changes_nothing_that_runs_needs_no_restart() {
        use crate::test_support::parts;
        use crate::tools::Tools;
        let dir = tempfile::tempdir().unwrap();
        let none = Tools::for_test(dir.path().join("yt-dlp"), dir.path().to_path_buf());
        let device = |stored: &str, name: &str| {
            let conn = db::open_fresh(&dir.path().join(name)).unwrap();
            let db = Arc::new(parking_lot::Mutex::new(conn));
            db::kv_set(&db, "plugins", stored);
            let plugins = crate::plugins::Plugins::new(parts(), &db, &none);
            let app = TestApp::with_plugins(db, plugins);
            far_from_busy(&app.state);
            app
        };
        let stored = |app: &TestApp| db::kv_get(&app.state.db, "plugins").unwrap();
        let quiet = (StatusCode::OK, json!({"restarting": false}));
        let restart = (StatusCode::OK, json!({"restarting": true}));

        // `packaged` has no package, `on-top` needs it: both are off whatever their switches say.
        let app = device("{}", "a.db");
        assert_eq!(app.state.plugins.off(), "packaged on-top");
        assert_eq!(switch(&app, "on-top", false).await, quiet);
        assert_eq!(switch(&app, "packaged", false).await, quiet);
        assert_eq!(stored(&app), r#"{"on-top":false,"packaged":false}"#);
        assert_eq!(list(&app).await["restarting"], false);
        assert!(app.state.plugins.switched.lock().await.is_none());
        // On again where that is allowed: still off, still no restart.
        assert_eq!(switch(&app, "on-top", true).await, quiet);
        assert_eq!(stored(&app), r#"{"on-top":true,"packaged":false}"#);
        // One that runs restarts, and what follows shares that restart.
        assert_eq!(switch(&app, "child", false).await, restart);
        assert_eq!(switch(&app, "on-top", false).await, restart);

        // `child` needs `base`, which is switched off.
        let app = device(r#"{"base":false}"#, "b.db");
        assert_eq!(app.state.plugins.off(), "base child packaged on-top");
        assert_eq!(switch(&app, "child", false).await, quiet);
        assert_eq!(switch(&app, "child", true).await, quiet);
        // `base` comes on at the next start, and `child` with it.
        assert_eq!(switch(&app, "base", true).await, restart);
    }

    #[tokio::test]
    async fn a_switch_is_stored_and_applies_from_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let all = list(&app).await;
        assert_eq!(off(&all), [""; 0]);
        assert_eq!(all["restarting"], false);
        let one = json!({"id": "weather", "on": true, "needs": null, "missing": false});
        assert!(all["plugins"].as_array().unwrap().contains(&one), "{all}");

        // No change, no restart.
        let same = (StatusCode::OK, json!({"restarting": false}));
        assert_eq!(switch(&app, "weather", true).await, same);

        let done = (StatusCode::OK, json!({"restarting": true}));
        assert_eq!(switch(&app, "weather", false).await, done);
        let now = list(&app).await;
        assert_eq!(
            (off(&now), &now["restarting"]),
            (vec!["weather"], &json!(true))
        );
        assert_eq!(app.state.plugins.off(), "", "this run stays as it is");
        assert_eq!(next_start(&app), "weather");
        assert_eq!(switch(&app, "weather", true).await, done);
        assert_eq!(next_start(&app), "");
    }

    #[tokio::test]
    async fn quick_switches_do_not_lose_one_another() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        db::kv_set(&app.state.db, "plugins", r#"{"from-later":false}"#);
        let (a, b) = tokio::join!(
            switch(&app, "weather", false),
            switch(&app, "sunrise", false)
        );
        assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK));
        let mut now = list(&app).await;
        assert_eq!(off(&now).len(), 2, "{now}");
        // A switch of a plugin this version does not know stays.
        let stored = db::kv_get(&app.state.db, "plugins").unwrap();
        assert!(stored.contains(r#""from-later":false"#), "{stored}");
        // Changed one's mind before the restart.
        switch(&app, "weather", true).await;
        now = list(&app).await;
        assert_eq!(off(&now), ["sunrise"]);
    }

    #[tokio::test]
    async fn the_restart_waits_for_the_last_switch() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        *app.state.plugins.switched.lock().await = Some(Instant::now());
        let began = Instant::now();
        let held = quiet(app.state.clone()).await;
        assert!(began.elapsed() >= QUIET);
        assert!(app.state.plugins.switched.try_lock().is_err());
        drop(held);
    }

    /// Busy while its flag says so; `panics` when asked instead.
    struct Slow {
        busy: Arc<std::sync::atomic::AtomicBool>,
        panics: bool,
    }

    impl crate::plugins::Plugin for Slow {
        fn id(&self) -> &'static str {
            "slow"
        }
        fn busy_until(
            &self,
            _: &AppState,
            _: chrono::DateTime<chrono::Utc>,
            _: i64,
        ) -> Option<String> {
            assert!(!self.panics, "simulated");
            let busy = self.busy.load(std::sync::atomic::Ordering::SeqCst);
            busy.then(|| "slow is in the middle of something".into())
        }
    }

    /// The restart after a switch, up to the exit: returns the flag of the plugin and what tells
    /// that the service would have exited.
    async fn restarting(
        panics: bool,
    ) -> (
        TestApp,
        Arc<std::sync::atomic::AtomicBool>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slow = Arc::new(Slow {
            busy: busy.clone(),
            panics,
        });
        let db = db::open_in_memory();
        let plugins =
            crate::plugins::Plugins::new(vec![slow], &db, &crate::tools::Tools::default());
        let app = TestApp::with_plugins(db, plugins);
        *app.state.plugins.switched.lock().await = Some(Instant::now());
        let (exited, exit) = tokio::sync::oneshot::channel();
        let held = BUSY.lock().await;
        let state = app.state.clone();
        tokio::spawn(before_exit(
            state.clone(),
            held,
            quiet(state),
            || async move {
                let _ = exited.send(());
            },
        ));
        (app, busy, exit)
    }

    #[tokio::test]
    async fn the_restart_waits_for_a_busy_plugin_and_the_list_still_answers() {
        use std::sync::atomic::Ordering::SeqCst;
        let (app, busy, mut exit) = restarting(false).await;
        // Something begins in the quiet time after the switch.
        busy.store(true, SeqCst);
        tokio::time::sleep(QUIET + Duration::from_millis(700)).await;
        assert!(exit.try_recv().is_err(), "exited in the middle of it");
        // The page keeps asking meanwhile and must get its answer at once.
        let asked = tokio::time::timeout(Duration::from_secs(2), list(&app)).await;
        assert_eq!(asked.expect("the list waited")["restarting"], true);
        busy.store(false, SeqCst);
        let done = tokio::time::timeout(Duration::from_secs(2), &mut exit).await;
        assert!(done.is_ok_and(|sent| sent.is_ok()), "never exited");
    }

    #[tokio::test]
    async fn a_plugin_that_panics_does_not_hold_the_restart_off() {
        let (_app, _busy, exit) = restarting(true).await;
        let done = tokio::time::timeout(QUIET + Duration::from_secs(2), exit).await;
        assert!(done.is_ok_and(|sent| sent.is_ok()), "never exited");
    }

    #[tokio::test]
    async fn off_ends_what_the_plugin_shows() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        crate::plugins::sunrise_open(&crate::plugins::sunrise_of(&app.state)).unwrap();
        assert!(app.state.plugins.showing(&app.state));
        switch(&app, "weather", false).await;
        assert!(app.state.plugins.showing(&app.state), "only its own plugin");
        switch(&app, "sunrise", false).await;
        assert!(!app.state.plugins.showing(&app.state));
    }

    #[tokio::test]
    async fn refused_switches_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        assert_eq!(switch(&app, "nope", false).await.0, StatusCode::NOT_FOUND);
        app.state.now_playing.write().event = Some("Fajr".into());
        let (s, b) = switch(&app, "weather", false).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let why = b["error"]["message"].as_str().unwrap();
        assert!(why.contains("call to prayer is playing"), "{why}");
        assert_eq!(db::kv_get(&app.state.db, "plugins"), None);
        assert_eq!(list(&app).await["restarting"], false);

        // The temporary database is forgotten with the restart.
        let app = TestApp::new();
        let (s, _) = switch(&app, "weather", false).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(db::kv_get(&app.state.db, "plugins"), None);
    }

    /// The page can only show a plugin that has a name.
    #[test]
    fn every_plugin_has_a_name_in_every_language() {
        for lang in crate::i18n::LANGUAGES {
            let file = std::fs::read_to_string(format!("web/settings/js/i18n/{lang}.js")).unwrap();
            let texts = crate::i18n::parse(&file);
            for p in crate::plugins::all() {
                let name = &texts["features"]["list"][p.id()]["name"];
                assert!(name.is_string(), "{lang}: {}", p.id());
            }
        }
    }
}
