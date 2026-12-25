//! The setup wizard (`/start`): which steps it has and which one it is at, so setup continues there
//! after an interruption or on another phone.
//!
//! A new device (neither database nor settings at the first start) sees all steps. A device that was
//! already in use only sees what is missing once an account is created; without a new account
//! everything stays as it was. The wizard can be started again from the settings ([`again`]).

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::config::Settings;
use crate::db::{self, Db};
use crate::setup::Setup;
use crate::{pages, AppState};

const KV: &str = "first_start";
/// Database just created; [`begin`] decides whether the device is new.
const FRESH: &str = "fresh";
/// The steps of this run, separated by commas. Never set: all of them.
const RUN: &str = "start_run";
/// Instead of the list: [`now`] works out what is missing when first opened.
const MISSING: &str = "missing";
/// "1": closed, `/home` no longer leads here. The wizard can still be continued.
const PAUSED: &str = "start_paused";
/// "1": someone heard the call in the sound check.
const HEARD: &str = "start_heard";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    /// Keys from before there was an account; only if some are waiting for a decision.
    Keys,
    Place,
    Sound,
    Calendar,
    Screens,
    Devices,
    Ready,
    Done,
}

/// The complete path of a new device.
const ALL: [Step; 6] = [
    Step::Place,
    Step::Sound,
    Step::Calendar,
    Step::Screens,
    Step::Devices,
    Step::Ready,
];

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Keys => "keys",
            Step::Place => "place",
            Step::Sound => "sound",
            Step::Calendar => "calendar",
            Step::Screens => "screens",
            Step::Devices => "devices",
            Step::Ready => "ready",
            Step::Done => "done",
        }
    }

    /// The plugin a step belongs to.
    fn plugin(self) -> Option<&'static str> {
        match self {
            Step::Sound => Some("prayer"),
            Step::Calendar => Some("calendar"),
            _ => None,
        }
    }

    fn named(name: &str) -> Option<Step> {
        let mut steps = [Step::Keys].into_iter().chain(ALL);
        steps.find(|s| s.name() == name)
    }
}

/// What is already set up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Have {
    pub place: bool,
    pub sound: bool,
    pub calendar: bool,
    pub screens: bool,
    pub devices: bool,
}

impl Have {
    fn has(self, step: Step) -> bool {
        match step {
            Step::Place => self.place,
            Step::Sound => self.sound,
            Step::Calendar => self.calendar,
            Step::Screens => self.screens,
            Step::Devices => self.devices,
            Step::Keys | Step::Ready | Step::Done => false,
        }
    }
}

/// State for the page.
#[derive(Debug, PartialEq, Serialize)]
pub struct Now {
    pub step: Step,
    /// Without the account, ending with "Ready".
    pub steps: Vec<Step>,
    pub paused: bool,
}

/// Marks the first database of this device (not a replacement database).
pub(crate) fn mark_fresh(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let sql = "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)";
    conn.execute(sql, [KV, FRESH]).map(drop)
}

/// At program start. `had_settings`: settings already existed before loading. Returns the settings of
/// a new device if this is one.
pub fn begin(db: &Db, had_settings: bool) -> Option<Settings> {
    if db::kv_get(db, KV).as_deref() != Some(FRESH) {
        return None;
    }
    let step = if had_settings {
        Step::Done
    } else {
        Step::Place
    };
    db::kv_set(db, KV, step.name());
    (!had_settings).then(Settings::for_new_device)
}

/// Unreadable or never set = done: when in doubt, an existing device.
pub fn step(db: &Db) -> Step {
    let raw = db::kv_get(db, KV);
    raw.as_deref().and_then(Step::named).unwrap_or(Step::Done)
}

/// Is a new device in its first setup right now? Not once it was closed, or started again from the
/// settings.
pub(crate) fn is_first_run(db: &Db) -> bool {
    step(db) != Step::Done && db::kv_get(db, RUN).is_none() && !is_set(db, PAUSED)
}

fn is_set(db: &Db, key: &str) -> bool {
    db::kv_get(db, key).as_deref() == Some("1")
}

fn set(db: &Db, key: &str, on: bool) {
    if is_set(db, key) != on {
        db::kv_set(db, key, if on { "1" } else { "" });
    }
}

pub fn heard(db: &Db) -> bool {
    is_set(db, HEARD)
}

pub fn note_heard(db: &Db) {
    set(db, HEARD, true);
}

/// Starts a run with these steps at the first of them.
fn run(db: &Db, steps: &[Step]) {
    let names: Vec<_> = steps.iter().map(|s| s.name()).collect();
    db::kv_set(db, RUN, &names.join(","));
    set(db, PAUSED, false);
    db::kv_set(db, KV, steps.first().unwrap_or(&Step::Done).name());
}

fn run_missing(db: &Db) {
    run(db, &[Step::Keys]);
    db::kv_set(db, RUN, MISSING);
}

fn everything(keys: bool) -> Vec<Step> {
    let keys = keys.then_some(Step::Keys);
    keys.into_iter().chain(ALL).collect()
}

/// Forward, back or closed (`pause`); a finished device stays finished.
pub fn go_to(db: &Db, to: Step, pause: bool) {
    if step(db) != Step::Done {
        db::kv_set(db, KV, to.name());
        set(db, PAUSED, pause && to != Step::Done);
    }
}

/// From the beginning, even on a finished device. `keys`: keys are waiting for a decision.
pub fn again(db: &Db, keys: bool) {
    run(db, &everything(keys));
}

/// The account has been created: a device that was already in use catches up on what is missing.
pub(crate) fn account_created(db: &Db, keys: bool) {
    match step(db) {
        Step::Done => run_missing(db),
        Step::Place if keys => run(db, &everything(true)),
        _ => {}
    }
}

/// Signed in while keys are still waiting: this step appears until the owner decides. The first time,
/// the device comes from a version without the wizard.
pub(crate) fn keys_waiting(db: &Db) {
    if step(db) != Step::Done {
        return;
    }
    match db::kv_get(db, RUN) {
        None => run_missing(db),
        Some(_) => run(db, &[Step::Keys]),
    }
}

/// The current state. What an older device is missing is fixed on the first call; otherwise a step
/// would disappear as soon as it is done. `off`: plugins that are off (ids separated by spaces);
/// their steps are left out but stay stored, and so is the one for devices while none can be added.
pub fn now(db: &Db, have: Have, keys: bool, off: &str) -> Now {
    let is_on = |s: &Step| match s.plugin() {
        Some(plugin) => off.split(' ').all(|id| id != plugin),
        None => *s != Step::Devices || Setup::can_add(off),
    };
    let raw = db::kv_get(db, RUN);
    if step(db) != Step::Done && raw.as_deref() == Some(MISSING) {
        let open = |s: &Step| {
            if *s == Step::Keys {
                keys
            } else {
                is_on(s) && !have.has(*s)
            }
        };
        let steps: Vec<_> = everything(true).into_iter().filter(open).collect();
        // Only "Ready" left: nothing is missing.
        run(db, if steps == [Step::Ready] { &[] } else { &steps });
    }
    let listed: Vec<_> = db::kv_get(db, RUN)
        .map(|r| r.split(',').filter_map(Step::named).collect())
        .unwrap_or_default();
    let mut steps = if listed.is_empty() {
        ALL.into()
    } else {
        listed
    };
    steps.retain(is_on);
    let mut step = step(db);
    if !is_on(&step) {
        let after = ALL.into_iter().skip_while(|s| *s != step);
        step = after
            .skip(1)
            .find(|s| steps.contains(s))
            .unwrap_or(Step::Ready);
    }
    Now {
        step,
        steps,
        paused: is_set(db, PAUSED),
    }
}

/// Does the way back from Google lead into the wizard? Otherwise into the settings.
pub fn at_calendar(db: &Db) -> bool {
    step(db) == Step::Calendar && !is_set(db, PAUSED)
}

/// `/home`: continues in the wizard until it is finished or closed.
pub(crate) async fn page_home(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if step(&state.db) == Step::Done || is_set(&state.db, PAUSED) {
        return pages::page_app(State(state), headers).await;
    }
    Redirect::temporary("/start").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::plugins::compute_for_settings;
    use crate::repair;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    /// Program start with a real database file, as in `main`.
    fn boot(dir: &std::path::Path) -> (Db, Settings) {
        let toml = dir.join("pidash.toml");
        let had = config::existed(&toml);
        let loaded = config::load_from(&toml);
        let (db, temporary) = repair::open_for_start(&dir.join("broker.db"), &dir.join("backups"));
        assert!(!temporary);
        let settings = begin(&db, had).unwrap_or(loaded);
        (db, settings)
    }

    #[test]
    fn new_device_starts_at_the_place_and_continues_there() {
        let dir = tempfile::tempdir().unwrap();
        let (db, s) = boot(dir.path());
        assert_eq!(step(&db), Step::Place);
        assert!(!s.has_place());
        let day = "2026-12-24".parse().unwrap();
        assert!(
            compute_for_settings(day, &s).is_none(),
            "no call without a place"
        );
        s.clone().validate().unwrap();

        go_to(&db, Step::Sound, false);
        config::save_to(&dir.path().join("pidash.toml"), &s.validate().unwrap()).unwrap();
        drop(db);
        let (db, _) = boot(dir.path());
        assert_eq!(step(&db), Step::Sound, "restart continues");
        go_to(&db, Step::Done, false);
        go_to(&db, Step::Place, false);
        assert_eq!(step(&db), Step::Done, "done stays done");
    }

    /// The same times as 0.10.1, to the minute: the 1st and 15th of each month over two years and the
    /// days around the clock changes (calculated with 0.10.1 for 47.3769/8.5417).
    #[test]
    fn new_device_calls_to_the_minute_like_0_10_1() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = boot(dir.path());
        let s = Settings {
            latitude: 47.3769,
            longitude: 8.5417,
            timezone: "Europe/Zurich".into(),
            ..s
        };
        let lines: Vec<_> = include_str!("start/times_0_10_1.txt").lines().collect();
        assert!(lines.len() >= 50);
        for line in lines {
            let (day, want) = line.split_once(' ').unwrap();
            let c = compute_for_settings(day.parse().unwrap(), &s).unwrap();
            let got = [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha];
            let got = got.map(|t| t.format("%H:%M").to_string());
            assert_eq!(got.join(" "), want, "{day}");
        }
    }

    /// Settings as 0.10.1 wrote them for Zurich, with corrections.
    const ZURICH_0_10_1: &str = r#"place = "Zürich, Schweiz"
latitude = 47.36667
longitude = 8.55
timezone = "Europe/Zurich"
fajr_angle = 16.2
isha_angle = 16.2
madhab = "shafi"
adj_fajr = 0
adj_sunrise = -1
adj_dhuhr = 3
adj_asr = 3
adj_maghrib = 2
adj_isha = 0
enable_fajr = true
enable_dhuhr = true
enable_asr = true
enable_maghrib = true
enable_isha = false
enable_friday_morning = true
enable_friday_after_dhuhr = true
enable_salawat = true
friday_morning_time = "06:00"
friday_after_dhuhr_minutes = 60
friday_after_dhuhr_playlist = "nasheed"
show_mecca_live = true
mecca_url = "https://www.youtube.com/@SaudiQuranTv/live"
mecca_friday_until = "16:00"
volume_percent = 72
native_audio = false
"#;

    /// Calculated with 0.10.1 for the same file.
    const ZURICH_TIMES: &[(&str, [&str; 6])] = &[
        (
            "2026-01-01",
            ["06:32", "08:12", "12:32", "14:32", "16:48", "18:27"],
        ),
        (
            "2026-03-28",
            ["04:39", "06:12", "12:34", "16:05", "18:52", "20:24"],
        ),
        (
            "2026-03-29",
            ["05:37", "07:10", "13:34", "17:05", "19:53", "21:26"],
        ),
        (
            "2026-06-21",
            ["03:00", "05:28", "13:31", "17:45", "21:28", "23:55"],
        ),
        (
            "2026-08-15",
            ["04:34", "06:21", "13:33", "17:28", "20:40", "22:25"],
        ),
        (
            "2026-10-25",
            ["05:26", "06:58", "12:13", "14:54", "17:22", "18:52"],
        ),
        (
            "2026-12-24",
            ["06:30", "08:10", "12:28", "14:25", "16:41", "18:21"],
        ),
    ];

    #[test]
    fn existing_device_keeps_settings_and_times() {
        // With a database (update) and without (it came later or was lost).
        for with_db in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let toml = dir.path().join("pidash.toml");
            std::fs::write(&toml, ZURICH_0_10_1).unwrap();
            if with_db {
                drop(db::open_fresh(&dir.path().join("broker.db")).unwrap());
            }
            let (db, s) = boot(dir.path());
            assert_eq!(step(&db), Step::Done, "no further steps");
            assert_eq!(std::fs::read_to_string(&toml).unwrap(), ZURICH_0_10_1);

            let old: toml::Table = ZURICH_0_10_1.parse().unwrap();
            let new = toml::Table::try_from(&s).unwrap();
            for (key, value) in &old {
                assert_eq!(new.get(key), Some(value), "{key}");
            }
            assert_eq!((s.calculation.as_str(), s.high_latitude), ("", false));

            for (day, want) in ZURICH_TIMES {
                let c = compute_for_settings(day.parse().unwrap(), &s).unwrap();
                let got = [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha];
                assert_eq!(got.map(|t| t.format("%H:%M").to_string()), *want, "{day}");
            }
        }
    }

    /// Even if nothing was ever saved with 0.10.1, it is not a new device.
    #[test]
    fn database_without_settings_file_counts_as_existing() {
        let dir = tempfile::tempdir().unwrap();
        drop(db::open_fresh(&dir.path().join("broker.db")).unwrap());
        let (db, s) = boot(dir.path());
        assert_eq!((step(&db), s), (Step::Done, Settings::default()));
    }

    /// An older device only sees what is missing, and that does not change along the way.
    #[test]
    fn older_device_only_catches_up_on_what_is_missing() {
        let db = db::open_in_memory();
        let have = Have {
            place: true,
            sound: true,
            ..Have::default()
        };
        assert_eq!(
            now(&db, have, true, "").step,
            Step::Done,
            "without a new account"
        );
        account_created(&db, true);
        let first = now(&db, have, true, "");
        let want = [Step::Keys, Step::Calendar, Step::Screens, Step::Devices];
        assert_eq!(first.steps, [&want[..], &[Step::Ready]].concat());
        assert_eq!((first.step, first.paused), (Step::Keys, false));
        // Done: the number of steps stays.
        go_to(&db, Step::Calendar, false);
        let later = Have {
            calendar: true,
            ..have
        };
        assert_eq!(now(&db, later, false, "").steps, first.steps);
        go_to(&db, Step::Done, false);
        assert_eq!(now(&db, have, false, "").step, Step::Done);

        // Nothing is missing: no wizard.
        let db = db::open_in_memory();
        account_created(&db, false);
        let all = Have {
            screens: true,
            devices: true,
            ..later
        };
        assert_eq!(now(&db, all, false, "").step, Step::Done);
    }

    #[test]
    fn waiting_keys_appear_after_every_sign_in() {
        let db = db::open_in_memory();
        let have = Have::default();
        keys_waiting(&db);
        assert_eq!(
            now(&db, have, true, "").steps.len(),
            7,
            "first time: everything"
        );
        go_to(&db, Step::Done, false);
        keys_waiting(&db);
        let n = now(&db, have, true, "");
        assert_eq!((n.step, n.steps), (Step::Keys, vec![Step::Keys]));

        // New device whose owner created a key before the account.
        let db = db::open_in_memory();
        mark_fresh(&db.lock()).unwrap();
        begin(&db, false);
        account_created(&db, true);
        assert_eq!(now(&db, have, true, "").steps, everything(true));
    }

    #[test]
    fn steps_of_plugins_that_are_off_are_left_out() {
        let have = Have::default();
        let db = db::open_in_memory();
        mark_fresh(&db.lock()).unwrap();
        begin(&db, false);
        go_to(&db, Step::Calendar, false);
        let off = now(&db, have, false, "weather calendar");
        let want = [
            Step::Place,
            Step::Sound,
            Step::Screens,
            Step::Devices,
            Step::Ready,
        ];
        assert_eq!((off.step, &off.steps[..]), (Step::Screens, &want[..]));
        let on = now(&db, have, false, "");
        assert_eq!((on.step, on.steps), (Step::Calendar, ALL.into()), "back");
        go_to(&db, Step::Sound, false);
        let off = now(&db, have, false, "weather prayer");
        assert_eq!(off.step, Step::Calendar);
        let rest: Vec<_> = ALL.into_iter().filter(|s| *s != Step::Sound).collect();
        assert_eq!(off.steps, rest);
        let on = now(&db, have, false, "");
        assert_eq!((on.step, on.steps), (Step::Sound, ALL.into()), "back");

        // Nothing else is missing: no wizard.
        let db = db::open_in_memory();
        account_created(&db, false);
        let have = Have {
            place: true,
            sound: true,
            calendar: false,
            screens: true,
            devices: true,
        };
        assert_eq!(now(&db, have, false, "calendar").step, Step::Done);
        let have = Have {
            sound: false,
            calendar: true,
            ..have
        };
        assert_eq!(now(&db, have, false, "prayer").step, Step::Done);
    }

    /// "Your devices" is a step only while one can be added by hand: with the plugins of the
    /// lamps, the displays and Sunrise TV off it is left out, and it is back with any of them.
    #[test]
    fn the_step_for_devices_needs_a_plugin_that_offers_one() {
        let have = Have::default();
        let db = db::open_in_memory();
        mark_fresh(&db.lock()).unwrap();
        begin(&db, false);
        go_to(&db, Step::Devices, false);
        let rest: Vec<_> = ALL.into_iter().filter(|s| *s != Step::Devices).collect();
        for off in [
            "displays hue ikea sunrise",
            "desk displays hue ikea sunrise",
        ] {
            let n = now(&db, have, false, off);
            assert_eq!((n.step, &n.steps), (Step::Ready, &rest), "{off}");
        }
        for off in [
            "",
            "displays hue ikea",
            "desk hue ikea sunrise",
            "hue sunrise",
        ] {
            let n = now(&db, have, false, off);
            assert_eq!((n.step, n.steps), (Step::Devices, ALL.into()), "{off}");
        }

        // A device that was in use: nothing but this step would be missing, so no wizard.
        let db = db::open_in_memory();
        account_created(&db, false);
        let have = Have {
            place: true,
            sound: true,
            calendar: true,
            screens: true,
            devices: false,
        };
        let off = "displays hue ikea sunrise";
        assert_eq!(now(&db, have, false, off).step, Step::Done);
    }

    #[test]
    fn unreadable_state_is_done() {
        let db = db::open_in_memory();
        db::kv_set(&db, KV, "???");
        db::kv_set(&db, RUN, "x,,sound,y");
        let n = now(&db, Have::default(), false, "");
        assert_eq!((n.step, n.steps), (Step::Done, vec![Step::Sound]));
    }

    #[tokio::test]
    async fn home_leads_to_the_wizard_until_done_or_closed() {
        let app = TestApp::new();
        let home = || request(&app.router, Method::GET, "/home", None);
        let post = |path: &'static str, body| request(&app.router, Method::POST, path, Some(body));
        let step_to = |to: &str| post("/api/v1/start", json!({ "step": to }));
        assert_eq!(home().await.0, StatusCode::OK);
        assert_eq!(step_to("place").await.1["step"], "done");

        mark_fresh(&app.state.db.lock()).unwrap();
        db::kv_set(&app.state.db, RUN, "");
        assert!(begin(&app.state.db, false).is_some());
        assert_eq!(home().await.0, StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(step_to("devices").await.1["step"], "devices");
        assert_eq!(step_to("x").await.0, StatusCode::BAD_REQUEST);

        let close = json!({ "step": "calendar", "paused": true });
        assert_eq!(post("/api/v1/start", close).await.1["paused"], true);
        assert_eq!(home().await.0, StatusCode::OK, "closed");
        assert!(!at_calendar(&app.state.db));
        step_to("calendar").await;
        assert!(at_calendar(&app.state.db), "open again");
        assert_eq!(home().await.0, StatusCode::TEMPORARY_REDIRECT);
        step_to("done").await;
        assert_eq!(home().await.0, StatusCode::OK);

        let r = post("/api/v1/start/again", json!({})).await.1;
        assert_eq!(
            (&r["step"], &r["steps"][5]),
            (&json!("place"), &json!("ready"))
        );
        assert_eq!(r["have"]["sound"], false);
        let heard = json!({ "step": "calendar", "heard": true });
        assert_eq!(post("/api/v1/start", heard).await.1["have"]["sound"], true);
    }
}
