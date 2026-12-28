use super::*;
use crate::announce::{FRIDAY_MORNING, SALAWAT};
use crate::audio::NowPlaying;
use crate::media::pipeline::Status;
use crate::test_support::{request, test_state, TestApp};
use axum::http::{Method, StatusCode};
use chrono::{NaiveDate, TimeZone};
use chrono_tz::Tz;
use std::time::Instant;

const ZH: Tz = chrono_tz::Europe::Zurich;

fn at(tz: Tz, day: (i32, u32, u32), h: u32, m: u32, s: u32) -> DateTime<Utc> {
    tz.with_ymd_and_hms(day.0, day.1, day.2, h, m, s)
        .unwrap()
        .with_timezone(&Utc)
}
fn fajr(s: &Settings, day: (i32, u32, u32)) -> DateTime<Utc> {
    let d = NaiveDate::from_ymd_opt(day.0, day.1, day.2).unwrap();
    let fajr = every().time_of(s, d, "Fajr").unwrap();
    fajr.with_timezone(&Utc)
}
fn every() -> Plugins {
    let db = crate::db::open_in_memory();
    Plugins::new(crate::plugins::all(), &db, &crate::test_support::tools())
}
fn sec(n: i64) -> chrono::TimeDelta {
    chrono::TimeDelta::seconds(n)
}

const THU: (i32, u32, u32) = (2026, 11, 5);
const FRI: (i32, u32, u32) = (2026, 11, 6);
const SAT: (i32, u32, u32) = (2026, 11, 7);

#[test]
fn friday_from_fajr_until_just_before_16_local_time() {
    let s = Settings::default();
    let on = |t| friday_from_fajr(&every(), &s, t);
    // Winter, summer and the Fridays on both sides of the two clock changes.
    for day in [
        FRI,
        (2026, 7, 3),
        (2026, 3, 27),
        (2026, 4, 3),
        (2026, 10, 23),
        (2026, 10, 30),
    ] {
        let f = fajr(&s, day);
        assert!(!on(f - sec(1)), "{day:?}: before Fajr");
        assert!(on(f), "{day:?}: from Fajr");
        assert!(on(at(ZH, day, 15, 59, 59)), "{day:?}: 15:59");
        assert!(!on(at(ZH, day, 16, 0, 0)), "{day:?}: 16:00");
        assert!(!on(at(ZH, day, 23, 59, 59)), "{day:?}: evening");
    }
    for day in [THU, SAT] {
        for h in [0, 7, 12, 15, 23] {
            assert!(!on(at(ZH, day, h, 0, 0)), "{day:?} {h}:00");
        }
    }
}

#[test]
fn friday_uses_the_configured_time_zone_and_time() {
    let ny = Settings {
        latitude: 40.7,
        longitude: -74.0,
        timezone: "America/New_York".into(),
        mecca_friday_until: "20:30".into(),
        ..Settings::default()
    };
    // 20:29 in New York is already Saturday in Zurich.
    let t = at(chrono_tz::America::New_York, FRI, 20, 29, 0);
    assert!(friday_from_fajr(&every(), &ny, t));
    assert!(!friday_from_fajr(&every(), &ny, t + sec(60)));
    // Invalid time: no window on Fridays, the settings stay valid.
    let bad = Settings {
        mecca_friday_until: "late".into(),
        mecca_url: "file:///etc/passwd".into(),
        ..Settings::default()
    };
    assert!(!friday_from_fajr(&every(), &bad, at(ZH, FRI, 12, 0, 0)));
    assert!(bad.validate().is_ok());
}

/// One check, as the task does it.
fn step(state: &Arc<AppState>, now: DateTime<Utc>, trusted: impl Fn() -> bool) {
    super::step(&of(state), now, trusted);
}
fn dto(state: &Arc<AppState>) -> Option<MeccaDto> {
    of(state).mecca.dto(state)
}
fn playing(state: &Arc<AppState>) {
    of(state).mecca.tv.set_status(Some(Status {
        id: ID.into(),
        generation: 3,
        height: Some(1080),
        video_format: "270".into(),
        audio_format: "234".into(),
        is_live: true,
        ready: true,
        p0_ms: None,
        restarts: 0,
        last_error: None,
        retry_at_ms: None,
        halted: false,
        cached: false,
    }));
}
fn event(state: &AppState, label: Option<&str>) {
    let mut n = state.now_playing.write();
    *n = NowPlaying {
        event: label.map(Into::into),
        ..Default::default()
    };
}
fn wants(state: &Arc<AppState>) -> bool {
    of(state).mecca.now.lock().want.is_some()
}
fn shows(state: &Arc<AppState>) -> Option<bool> {
    dto(state).map(|d| d.show)
}
#[test]
fn preloaded_shown_during_the_call_and_gone_afterwards() {
    let (state, _rx) = test_state();
    let f = fajr(&state.settings.read(), THU);
    let tick = |t| step(&state, t, || true);
    tick(f - sec(LEAD + 1));
    assert!(!wants(&state), "not yet: spare YouTube");
    tick(f - sec(LEAD));
    assert!(wants(&state), "in good time");
    assert_eq!(dto(&state), None, "nothing without a picture");
    playing(&state);
    assert_eq!(shows(&state), Some(false), "load first, do not show yet");

    event(&state, Some("Fajr"));
    assert_eq!(shows(&state), Some(true), "with the first sound");
    tick(f + sec(60));
    event(&state, None);
    state.now_playing.write().event_next = Some("Salawat".into());
    tick(f + sec(200));
    assert!(wants(&state));
    assert_eq!(shows(&state), Some(true), "gap before salawat");
    event(&state, Some("Salawat"));
    tick(f + sec(206));
    assert_eq!(shows(&state), Some(true));
    event(&state, None);
    assert_eq!(shows(&state), Some(false), "gone right after salawat");
    tick(f + sec(260));
    assert!(!wants(&state), "pipeline ends");
}

#[test]
fn without_salawat_it_ends_with_the_adhan() {
    let (state, _rx) = test_state();
    state.settings.write().enable_salawat = false;
    playing(&state);
    event(&state, Some("Asr"));
    let t = at(ZH, THU, 20, 0, 0);
    step(&state, t, || true);
    event(&state, None);
    step(&state, t, || true);
    assert!(!wants(&state));
    assert_eq!(shows(&state), Some(false));
}

#[test]
fn friday_morning_is_not_a_call_to_prayer() {
    let (state, _rx) = test_state();
    playing(&state);
    for label in ["Friday morning", "friday_morning"] {
        event(&state, Some(label));
        step(&state, at(ZH, THU, 20, 0, 0), || true);
        assert!(!wants(&state), "{label}");
        assert_eq!(shows(&state), Some(false), "{label}");
    }
}

#[test]
fn own_picture_takes_precedence_on_fridays_and_mecca_returns() {
    let (state, _rx) = test_state();
    playing(&state);
    let noon = at(ZH, FRI, 10, 0, 0);
    let check = |want: bool, what: &str| {
        step(&state, noon, || true);
        assert_eq!((wants(&state), shows(&state)), (want, Some(want)), "{what}");
    };
    check(true, "by itself");
    // Music does not interfere.
    state.plan.write().source = "nasheed".into();
    check(true, "playlist");
    state.plan.write().source = "livetv:gCNeDWCI0vo".into();
    check(false, "live TV/YouTube");
    event(&state, Some("Dhuhr"));
    check(
        true,
        "the call to prayer also takes precedence over live TV",
    );
    event(&state, None);
    check(false, "live TV again afterwards");
    state.plan.write().source = "nasheed".into();
    check(true, "live TV ended");
    // Not on Thursday at the same time.
    step(&state, at(ZH, THU, 10, 0, 0), || true);
    assert!(!wants(&state));
    assert_eq!(shows(&state), Some(false));
}

#[test]
fn sunrise_tv_takes_precedence_on_fridays() {
    let (state, _rx) = test_state();
    // `open` asks the real clock: no prayer nearby, whenever the test runs.
    *state.settings.write() = Settings {
        enable_fajr: false,
        enable_dhuhr: false,
        enable_asr: false,
        enable_maghrib: false,
        enable_isha: false,
        enable_friday_morning: false,
        ..Settings::default()
    };
    playing(&state);
    let noon = at(ZH, FRI, 10, 0, 0);
    let sunrise = crate::plugins::sunrise_of(&state);
    crate::plugins::sunrise_open(&sunrise).unwrap();
    step(&state, noon, || true);
    assert_eq!((wants(&state), shows(&state)), (false, Some(false)));
    state.plugins.stop(&state);
    step(&state, noon, || true);
    assert_eq!((wants(&state), shows(&state)), (true, Some(true)));
}

#[test]
fn nothing_is_fetched_when_off_with_a_foreign_address_or_a_wrong_clock() {
    let noon = at(ZH, FRI, 10, 0, 0);
    let (state, _rx) = test_state();
    step(&state, noon, || false);
    assert!(!wants(&state), "clock unknown");
    step(&state, noon, || true);
    assert!(wants(&state));
    state.settings.write().show_mecca_live = false;
    event(&state, Some("Dhuhr"));
    step(&state, noon, || true);
    assert!(!wants(&state), "switched off");
    *state.settings.write() = Settings {
        mecca_url: "https://example.org/live.m3u8".into(),
        ..Settings::default()
    };
    step(&state, noon, || true);
    assert!(!wants(&state), "YouTube only");
}

/// A device whose pipeline runs without yt-dlp: every attempt fails, the fast ones within
/// milliseconds.
struct Failing {
    state: Arc<AppState>,
    /// Time of the Dhuhr on [`FRI`].
    dhuhr: i64,
    run: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Failing {
    fn start() -> Self {
        let none = PathBuf::from("/does/not/exist");
        let dir = tempfile::tempdir().unwrap();
        let timing = Timing {
            backoff_min: Duration::from_millis(1),
            poll: Duration::from_millis(20),
            slow_retry: SLOW_RETRY,
            ..Timing::default()
        };
        let own = Pipeline::new(
            Arc::new(Feed::new()),
            dir.path().into(),
            Tools::for_test(none.clone(), none),
            false,
            timing,
        );
        let own = Mecca::over(own, Duration::from_millis(200));
        let state = TestApp::with_plugin(Arc::new(own)).state;
        let morning = at(ZH, FRI, 10, 0, 0);
        let dhuhr = state
            .plugins
            .announcements(&state.settings.read(), morning)
            .into_iter()
            .find(|e| e.label == "Dhuhr" && e.epoch > morning.timestamp())
            .unwrap()
            .epoch;
        let (tv, st) = (of(&state).mecca.tv.clone(), state.clone());
        let want = move || of(&st).mecca.now.lock().want.clone();
        Self {
            state,
            dhuhr,
            run: tokio::spawn(tv.run(want, |_| {})),
            _dir: dir,
        }
    }
    /// One check, `secs` after the Dhuhr.
    fn step(&self, secs: i64) {
        let t = DateTime::from_timestamp(self.dhuhr + secs, 0).unwrap();
        step(&self.state, t, || true);
    }
    fn attempts(&self) -> u32 {
        let status = of(&self.state).mecca.tv.status();
        status.map_or(0, |s| s.restarts)
    }
    async fn wait(&self, n: u32) {
        let t0 = Instant::now();
        while self.attempts() < n {
            assert!(t0.elapsed() < Duration::from_secs(10), "{n} attempts");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    /// No further attempt follows soon.
    async fn rests(&self, what: &str) {
        let n = self.attempts();
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(self.attempts(), n, "{what}");
    }
}

impl Drop for Failing {
    fn drop(&mut self) {
        self.run.abort();
    }
}

/// No success since Fajr on a Friday: the next call to prayer does not wait for the slow
/// interval.
#[tokio::test]
async fn a_new_series_of_attempts_starts_before_the_call_to_prayer() {
    let f = Failing::start();
    f.step(-3600);
    f.wait(5).await;
    f.step(-1800);
    f.rests("slow interval").await;
    f.step(-LEAD);
    f.wait(6).await;
}

/// The fast attempts before a call are used up: more follow until the call is over, and only
/// then the slow interval of the Friday is back.
#[tokio::test]
async fn attempts_go_on_until_the_call_to_prayer_is_over() {
    let f = Failing::start();
    f.step(-LEAD);
    f.wait(5 + 2).await;
    event(&f.state, Some("Dhuhr"));
    f.step(LATE + 1);
    f.wait(f.attempts() + 2).await;
    event(&f.state, None);
    f.step(400);
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.rests("slow interval again").await;
}

/// One attempt per minute lets several follow the fast ones even in the shortest call, and leaves
/// live TV most of the calls per hour.
#[test]
fn the_interval_around_a_call_suits_its_length_and_the_hourly_cap() {
    let mecca = Mecca::new(PathBuf::new(), Tools::default());
    assert_eq!(mecca.call_retry, CALL_RETRY);
    // From the lead to the end: the shipped adhans take 183 s and 225 s (Fajr), the salawat 26 s.
    let fast = 2 + 4 + 8 + 16;
    let slow = |adhan: i64| (LEAD + adhan + 5 + 26 - fast) / CALL_RETRY.as_secs() as i64;
    assert_eq!((slow(183), slow(225)), (5, 5));
    let cap = crate::tools::ytgate::MAX_PER_HOUR as i64;
    assert!(5 + slow(225) <= cap / 4);
}

/// A call that nobody saw coming (a test on a Friday) does not wait for the slow interval either.
#[tokio::test]
async fn a_call_without_notice_ends_the_slow_interval() {
    let f = Failing::start();
    f.step(-3600);
    f.wait(5).await;
    f.rests("slow interval").await;
    event(&f.state, Some("Dhuhr"));
    f.step(-3500);
    f.wait(6).await;
}

/// Failure (no yt-dlp, no network, blocked): nothing reported, the call to prayer unaffected.
#[tokio::test]
async fn without_a_picture_everything_stays_as_without_this_feature() {
    let app = TestApp::new();
    let mecca = of(&app.state).mecca;
    event(&app.state, Some("Dhuhr"));
    step(&app.state, Utc::now(), || true);
    let want = mecca.now.lock().want.clone();
    assert!(want.is_some());
    let none = std::path::PathBuf::from("/does/not/exist");
    let dir = tempfile::tempdir().unwrap();
    let broken = Mecca::new(dir.path().into(), Tools::for_test(none.clone(), none));
    let run = tokio::spawn(broken.tv.clone().run(move || want.clone(), |_| {}));
    let t0 = Instant::now();
    while broken.tv.status().is_none_or(|s| s.last_error.is_none()) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    mecca.tv.set_status(broken.tv.status());
    run.abort();
    let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
    assert!(np["mecca"].is_null());
    assert_eq!(np["event"], "Dhuhr");
}

#[tokio::test]
async fn address_and_files_are_separate_from_live_tv() {
    let app = TestApp::new();
    playing(&app.state);
    let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
    assert_eq!(np["mecca"]["hls_url"], "/livetv/mecca/live.m3u8?g=3");
    assert_eq!(np["mecca"]["show"], false);
    assert!(np["livetv"].is_null());
    // A directory of its own: nobody else writes or cleans up there.
    let dir = of(&app.state).mecca.tv.dir().to_path_buf();
    assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("mecca"));
    for bad in ["foreign.txt", "..%2Flive.m3u8", "seg1.mp4"] {
        let uri = format!("/livetv/mecca/{bad}");
        let (status, _) = request(&app.router, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }
}

/// What this plugin takes for a call, for what follows it and for the start of the Friday is what
/// the plugin of the prayer times really announces and answers.
#[tokio::test]
async fn the_names_are_those_the_prayer_times_use() {
    let app = TestApp::new();
    let s = Settings::default();
    assert!(s.enable_friday_morning && s.enable_salawat);
    let day = NaiveDate::from_ymd_opt(FRI.0, FRI.1, FRI.2).unwrap();
    assert!(every().time_of(&s, day, FAJR).is_some());
    assert!(every().time_of(&s, day, "fajr").is_none(), "only this name");
    let list = every().announcements(&s, at(ZH, FRI, 12, 0, 0));
    let friday: Vec<_> = list.iter().filter(|a| !is_call(&a.label)).collect();
    assert_eq!(friday.len(), 1, "the Friday morning sound, once");
    assert_eq!(friday[0].file, "friday_morning.mp3");
    assert_eq!(friday[0].then, None);
    let calls: Vec<_> = list.iter().filter(|a| is_call(&a.label)).collect();
    assert_eq!(calls.len(), 15, "five calls on each of three days");
    for call in calls {
        assert_eq!(call.then.map(|t| t.label), Some(SALAWAT), "{}", call.label);
    }
    // As a test, the Friday morning sound carries its other label. Without a place no call is near,
    // which would refuse the test.
    app.state.settings.write().latitude = 0.0;
    app.state.settings.write().longitude = 0.0;
    let uri = format!("/api/test/{}", FRIDAY_MORNING[1]);
    let (status, _) = request(&app.router, Method::POST, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    let test = app.state.test_event.read().clone().expect("a test");
    assert_eq!(test.label, FRIDAY_MORNING[1]);
}

/// A device on which the picture is ready and a call to prayer plays. `switches`: kv `plugins`;
/// `tools`: what is installed.
fn device(root: &std::path::Path, switches: &str, tools: Tools) -> TestApp {
    let db = crate::db::open_in_memory();
    crate::db::kv_set(&db, "plugins", switches);
    let dir = root.join("mecca");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(PLAYLIST), "#EXTM3U\n").unwrap();
    let own = Arc::new(Mecca::new(dir, tools.clone()));
    // Not through the registry: while the plugin is off nobody else reaches it.
    own.tv.set_status(Some(Status {
        id: ID.into(),
        generation: 3,
        height: Some(1080),
        video_format: "270".into(),
        audio_format: "234".into(),
        is_live: true,
        ready: true,
        p0_ms: None,
        restarts: 0,
        last_error: None,
        retry_at_ms: None,
        halted: false,
        cached: false,
    }));
    let plugins = Plugins::new(crate::plugins::all_with(own), &db, &tools);
    let app = TestApp::with_plugins(db, plugins);
    event(&app.state, Some("Dhuhr"));
    app
}

const FILE: &str = "/livetv/mecca/live.m3u8";

/// Switched on, the same device serves the picture, shows it and fetches it: the proof that the
/// test below can tell.
#[tokio::test]
async fn on_means_a_route_a_part_a_task_and_a_process() {
    use crate::test_support::{calls, noting_tools, run_tasks};
    let tmp = tempfile::tempdir().unwrap();
    let app = device(tmp.path(), "{}", noting_tools(tmp.path()));
    assert_eq!(app.state.plugins.off(), "");
    let (status, _) = request(&app.router, Method::GET, FILE, None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
    assert_eq!(np["mecca"]["show"], true);
    let at_most = Duration::from_secs(10);
    let names = run_tasks(&app, "mecca", at_most, || calls(tmp.path()) > 0).await;
    assert!(names.contains(&"mecca"));
    assert!(calls(tmp.path()) > 0, "the pipeline asked yt-dlp");
}

/// Off by its switch, because the prayer times are off, or because yt-dlp is not installed: no
/// route, `null` in the now-playing answer, no task and no tool started, although a call plays.
/// The settings say why, and the setting of the picture stays.
#[tokio::test]
async fn off_means_no_route_no_part_no_task_and_no_process() {
    use crate::test_support::{calls, noting_tools, run_tasks};
    type Why = (bool, Option<&'static str>, bool);
    let cases: [(&str, bool, &str, Why); 4] = [
        (r#"{"mecca":false}"#, true, "mecca", (false, None, false)),
        (
            r#"{"prayer":false}"#,
            true,
            "mecca prayer",
            (true, Some("prayer"), false),
        ),
        ("{}", false, "mecca", (true, None, true)),
        (
            r#"{"prayer":false}"#,
            false,
            "mecca prayer",
            (true, Some("prayer"), true),
        ),
    ];
    for (switches, installed, off, why) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let mut tools = noting_tools(tmp.path());
        if !installed {
            let none = tmp.path().join("not-installed");
            tools = Tools::for_test_with(none, tmp.path().into(), tmp.path().join("curl"));
        }
        let app = device(tmp.path(), switches, tools);
        let plugins = &app.state.plugins;
        // Of these two: without yt-dlp others are off as well.
        let all_off = plugins.off();
        let of_these = all_off
            .split(' ')
            .filter(|id| ["mecca", "prayer"].contains(id));
        assert_eq!(of_these.collect::<Vec<_>>().join(" "), off, "{switches}");
        let list = plugins.switches(&app.state.db).unwrap();
        let switch = list.iter().find(|s| s.id == "mecca").unwrap();
        assert_eq!((switch.on, switch.needs, switch.missing), why, "{switches}");

        let (status, _) = request(&app.router, Method::GET, FILE, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{switches}");
        let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
        assert!(
            np.as_object().unwrap().contains_key("mecca"),
            "the key stays"
        );
        assert!(np["mecca"].is_null(), "{switches}");
        assert_eq!(np["event"], "Dhuhr", "the call is none of its business");
        let names = run_tasks(&app, "mecca", Duration::from_millis(300), || false).await;
        assert!(!names.contains(&"mecca"), "{switches}: {names:?}");
        assert_eq!(calls(tmp.path()), 0, "{switches}: no tool was started");
        assert!(app.state.settings.read().show_mecca_live);
    }
}
