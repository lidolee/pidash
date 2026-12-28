//! Settings, stored in a single file (default /boot/firmware/pidash.toml; the system unit
//! sets `PIDASH_CONFIG=/var/lib/pidash/pidash.toml`).
//!
//! - **Last good copy:** next to the file, `<file>.good` holds the last valid state that
//!   was loaded or saved.
//! - If the file is **missing**, **damaged or invalid**, this copy applies and the file is
//!   restored from it; otherwise the device would calculate prayer times for the wrong
//!   place. The defaults only apply if there is no usable copy. The damaged original is
//!   kept as `<file>.bak`.
//! - **Every entry point validates:** [`Settings::validate`] returns a
//!   [`ValidatedSettings`], and only that can be saved or applied.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::calculation;
use crate::files;
use crate::recovery::{self, Level, Notice};

/// Path of the settings file. Can be changed with the environment variable PIDASH_CONFIG
/// (system unit, tests outside the Pi).
pub fn config_path() -> PathBuf {
    crate::env_config::global().config_path()
}

// ----------------------------- Validation -----------------------------

/// Latitude limits in degrees.
pub const LAT_RANGE: (f64, f64) = (-90.0, 90.0);
/// Longitude limits in degrees.
pub const LON_RANGE: (f64, f64) = (-180.0, 180.0);
/// Fajr and Isha angles in degrees.
pub const ANGLE_RANGE: (f64, f64) = (0.0, 30.0);
/// Maximum length of the displayed place name.
const PLACE_MAX_CHARS: usize = 120;
/// Correction per prayer in minutes (±).
pub const ADJ_MAX_MINUTES: i64 = 180;
/// "Friday: minutes after Dhuhr" (0..=12 h).
pub const FRIDAY_AFTER_RANGE: (i64, i64) = (0, 720);
/// Allowed madhab values (lower case).
pub const MADHABS: &[&str] = &["shafi", "hanafi"];

/// Invalid settings or unreadable file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Time zone is not in the IANA database.
    #[error("Unknown time zone: {0}")]
    Timezone(String),
    /// Value outside the allowed range or not in the allowlist.
    #[error("Invalid value for {field}: {reason}")]
    Invalid { field: &'static str, reason: String },
    /// TOML cannot be parsed.
    #[error("invalid TOML: {0}")]
    Parse(#[from] toml::de::Error),
    /// Empty, or cut off in the middle of the text (power loss while writing).
    #[error("file is empty or truncated")]
    Truncated,
}

fn check_f64(field: &'static str, v: f64, (lo, hi): (f64, f64)) -> Result<(), ConfigError> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(())
    } else {
        Err(ConfigError::Invalid {
            field,
            reason: format!("{v} (allowed {lo} to {hi})"),
        })
    }
}

fn check_i64(field: &'static str, v: i64, (lo, hi): (i64, i64)) -> Result<(), ConfigError> {
    if (lo..=hi).contains(&v) {
        Ok(())
    } else {
        Err(ConfigError::Invalid {
            field,
            reason: format!("{v} (allowed {lo} to {hi})"),
        })
    }
}

/// Settings that have passed [`Settings::validate`]. **Parse, don't validate:** `save` and
/// the swap in `AppState` only take this type, so unchecked values never reach the
/// scheduler or the prayer time calculation.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedSettings(Settings);

impl ValidatedSettings {
    pub fn into_inner(self) -> Settings {
        self.0
    }
}

impl std::ops::Deref for ValidatedSettings {
    type Target = Settings;
    fn deref(&self) -> &Settings {
        &self.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    // Language (code from [`crate::i18n::LANGUAGES`])
    /// Of the app; empty = same as the browser.
    pub language: String,
    /// Of the displays.
    pub screen_language: String,

    // Location
    /// Display name (from the place search); empty if the coordinates were entered by hand.
    pub place: String,
    pub latitude: f64,
    pub longitude: f64,
    pub timezone: String,

    // Calculation parameters
    pub fajr_angle: f64,
    pub isha_angle: f64,
    pub madhab: String, // "shafi" | "hanafi"
    /// Method from [`crate::calculation`] that the angles belong to; empty = custom angles
    /// (as in files written before 0.11).
    pub calculation: String,
    /// Fallback rule for the far north and south.
    pub high_latitude: bool,

    // Correction per prayer in minutes
    pub adj_fajr: i64,
    pub adj_sunrise: i64,
    pub adj_dhuhr: i64,
    pub adj_asr: i64,
    pub adj_maghrib: i64,
    pub adj_isha: i64,

    // Events, each on or off
    pub enable_fajr: bool,
    pub enable_dhuhr: bool,
    pub enable_asr: bool,
    pub enable_maghrib: bool,
    pub enable_isha: bool,
    pub enable_friday_morning: bool,
    pub enable_friday_after_dhuhr: bool,
    // Salawat (5 s after each daily adhan) on or off. A track of its own in the prayer list;
    // on by default if salawat.mp3 is provided.
    pub enable_salawat: bool,

    // Special times on Fridays
    pub friday_morning_time: String, // "HH:MM"
    pub friday_after_dhuhr_minutes: i64,
    /// Playlist ID that "Friday after Dhuhr" switches the music to (it stays until someone
    /// switches again). Empty = off.
    pub friday_after_dhuhr_playlist: String,

    // Live picture from Mecca on the displays (muted, see `mecca`)
    pub show_mecca_live: bool,
    /// YouTube URL; that of the channel (`/live`) survives a change of broadcast.
    pub mecca_url: String,
    /// Fridays from Fajr until this local time, "HH:MM".
    pub mecca_friday_until: String,

    // Audio
    pub volume_percent: u8, // 0..=100

    // Turns off browser audio on the dashboard: if true, the dashboard does not load the
    // hidden Snapweb iframe. For clients whose sound comes from a native snapclient, which
    // would otherwise play twice. Default false = the browser plays Snapcast.
    pub native_audio: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: String::new(),
            screen_language: "en".to_string(),

            // Empty: an older file with its own coordinates would otherwise get a wrong name.
            place: String::new(),
            // Fallback location in Switzerland
            latitude: 47.3769,
            longitude: 8.5417,
            timezone: "Europe/Zurich".to_string(),

            // 16.2° is tuned to prayer tables used in Switzerland (every day within ±2 min).
            fajr_angle: 16.2,
            isha_angle: 16.2,
            madhab: "shafi".to_string(),
            calculation: String::new(),
            high_latitude: false,

            adj_fajr: 0,
            adj_sunrise: -1,
            adj_dhuhr: 3,
            adj_asr: 3,
            adj_maghrib: 2,
            adj_isha: 0,

            enable_fajr: true,
            enable_dhuhr: true,
            enable_asr: true,
            enable_maghrib: true,
            enable_isha: true,
            enable_friday_morning: true,
            enable_friday_after_dhuhr: true,
            enable_salawat: true,

            friday_morning_time: "06:00".to_string(),
            friday_after_dhuhr_minutes: 60,
            friday_after_dhuhr_playlist: "nasheed".to_string(),

            show_mecca_live: true,
            // Official channel "KSA Qur'an TV".
            mecca_url: "https://www.youtube.com/@SaudiQuranTv/live".to_string(),
            mecca_friday_until: "16:00".to_string(),

            volume_percent: 100,
            native_audio: false,
        }
    }
}

impl Settings {
    /// State of a new device: no place yet, and the high-latitude rule is on.
    pub fn for_new_device() -> Settings {
        Settings {
            latitude: 0.0,
            longitude: 0.0,
            timezone: "UTC".to_string(),
            high_latitude: true,
            ..Settings::default()
        }
    }

    /// Custom minutes: Fajr, sunrise, Dhuhr, Asr, Maghrib, Isha.
    pub fn corrections(&self) -> [i64; 6] {
        [
            self.adj_fajr,
            self.adj_sunrise,
            self.adj_dhuhr,
            self.adj_asr,
            self.adj_maghrib,
            self.adj_isha,
        ]
    }

    fn set_corrections(&mut self, minutes: [i64; 6]) {
        [
            self.adj_fajr,
            self.adj_sunrise,
            self.adj_dhuhr,
            self.adj_asr,
            self.adj_maghrib,
            self.adj_isha,
        ] = minutes;
    }

    /// Calculation in effect: [`calculation::PIDASH`], one from the table, or empty (custom).
    pub fn method_key(&self) -> &str {
        let ours = Settings::default();
        let angles = |s: &Settings| (s.fajr_angle, s.isha_angle);
        let same = angles(self) == angles(&ours) && self.corrections() == ours.corrections();
        match self.calculation.as_str() {
            "" if same => calculation::PIDASH,
            key => key,
        }
    }

    /// Switches to the calculation `key`; `false` if it does not exist. The minutes of
    /// [`calculation::PIDASH`] belong to it and leave with it; custom ones stay.
    pub fn choose_method(&mut self, key: &str) -> bool {
        if key == calculation::PIDASH {
            let ours = Settings::default();
            self.set_corrections(ours.corrections());
            self.calculation.clear();
            (self.fajr_angle, self.isha_angle) = (ours.fajr_angle, ours.isha_angle);
            self.madhab = ours.madhab;
            return true;
        }
        let Some(m) = calculation::method(key) else {
            return false;
        };
        if self.method_key() == calculation::PIDASH {
            self.set_corrections([0; 6]);
        }
        self.calculation = m.key.to_string();
        (self.fajr_angle, self.isha_angle) = (m.fajr_angle, m.isha_angle);
        self.madhab = m.madhab.to_string();
        true
    }

    pub fn tz(&self) -> chrono_tz::Tz {
        self.timezone.parse().unwrap_or(chrono_tz::Europe::Zurich)
    }

    /// 0/0 is in the open sea and means that no place has been chosen yet.
    pub fn has_place(&self) -> bool {
        (self.latitude, self.longitude) != (0.0, 0.0)
    }

    /// Checks all fields (limits: see the constants above) and normalizes harmless deviations:
    /// the volume is capped at 100 and `madhab` is lowercased. Any other invalid value is
    /// rejected rather than silently "corrected". An invalid `friday_morning_time` only causes
    /// a warning: saving works, but the event is skipped.
    pub fn validate(mut self) -> Result<ValidatedSettings, ConfigError> {
        check_f64("latitude", self.latitude, LAT_RANGE)?;
        check_f64("longitude", self.longitude, LON_RANGE)?;
        self.place = self.place.trim().chars().take(PLACE_MAX_CHARS).collect();
        if self.timezone.parse::<chrono_tz::Tz>().is_err() {
            return Err(ConfigError::Timezone(self.timezone));
        }
        check_f64("fajr_angle", self.fajr_angle, ANGLE_RANGE)?;
        check_f64("isha_angle", self.isha_angle, ANGLE_RANGE)?;

        self.madhab = self.madhab.trim().to_ascii_lowercase();
        if !MADHABS.contains(&self.madhab.as_str()) {
            return Err(ConfigError::Invalid {
                field: "madhab",
                reason: format!("{:?} (allowed {MADHABS:?})", self.madhab),
            });
        }

        // Angles changed by hand are custom ones; an unknown method (from a newer version) must
        // not discard the place and times.
        let same = |m: &calculation::Method| {
            (m.fajr_angle, m.isha_angle) == (self.fajr_angle, self.isha_angle)
        };
        if !calculation::method(&self.calculation).is_some_and(same) {
            self.calculation.clear();
        }

        let adj = (-ADJ_MAX_MINUTES, ADJ_MAX_MINUTES);
        check_i64("adj_fajr", self.adj_fajr, adj)?;
        check_i64("adj_sunrise", self.adj_sunrise, adj)?;
        check_i64("adj_dhuhr", self.adj_dhuhr, adj)?;
        check_i64("adj_asr", self.adj_asr, adj)?;
        check_i64("adj_maghrib", self.adj_maghrib, adj)?;
        check_i64("adj_isha", self.adj_isha, adj)?;
        check_i64(
            "friday_after_dhuhr_minutes",
            self.friday_after_dhuhr_minutes,
            FRIDAY_AFTER_RANGE,
        )?;

        self.volume_percent = self.volume_percent.min(100);

        // A language unknown to this version must not cause anything else to be discarded.
        let known = |l: &str| crate::i18n::LANGUAGES.contains(&l);
        if !known(&self.language) {
            self.language.clear();
        }
        if !known(&self.screen_language) {
            self.screen_language = Settings::default().screen_language;
        }

        if self.enable_friday_morning && !crate::hhmm::hhmm_valid(&self.friday_morning_time) {
            tracing::warn!(
                "settings: invalid friday_morning_time (expected HH:MM): {:?} - skipping the Friday morning adhan",
                self.friday_morning_time
            );
        }
        Ok(ValidatedSettings(self))
    }

    /// Loads the settings (order: see the module documentation). If they had to be repaired,
    /// [`recovery::notices`] says so afterwards.
    pub fn load() -> Settings {
        load_from(&config_path())
    }

    /// Writes the file as safely as possible (temporary file with fsync, then rename). Creates
    /// the target directory if needed.
    pub fn save(settings: &ValidatedSettings) -> std::io::Result<()> {
        save_to(&config_path(), settings)?;
        recovery::clear(NOTICE_ID);
        Ok(())
    }

    /// Level of the audio engine. It no longer has a control of its own (only the speaker
    /// volume does): a stored value below 10 would make the adhan inaudible too and therefore
    /// counts as the default, full level.
    pub fn volume(&self) -> f32 {
        let p = match self.volume_percent {
            0..=9 => 100,
            p => p.min(100),
        };
        f32::from(p) / 100.0
    }
}

pub(crate) fn load_from(path: &Path) -> Settings {
    let (settings, notice) = load_with_notice(path);
    if let Some(n) = notice {
        recovery::report(n);
    }
    settings
}

/// ID of the notice about repaired settings.
const NOTICE_ID: &str = "settings-recovered";

/// TOML -> validated settings (single entry point for the file, backups and tests).
/// `good` = last good state: keys it has but the file lacks are filled in from it. Text cut
/// off at the end of a line is valid TOML and would otherwise silently fall back to the
/// default location.
pub(crate) fn parse_validated(
    text: &str,
    good: Option<&Settings>,
) -> Result<ValidatedSettings, ConfigError> {
    if text.trim().is_empty() {
        return Err(ConfigError::Truncated);
    }
    let mut table: toml::Table = toml::from_str(text)?;
    if let Some(Ok(good)) = good.map(toml::Table::try_from) {
        let missing: Vec<_> = good
            .into_iter()
            .filter(|(k, _)| !table.contains_key(k))
            .collect();
        if !missing.is_empty() {
            // Cut off in the middle of a line ("latitude = 4"): the last value is wrong.
            if !text.ends_with('\n') {
                return Err(ConfigError::Truncated);
            }
            let keys: Vec<_> = missing.iter().map(|(k, _)| k.as_str()).collect();
            tracing::warn!(
                ?keys,
                "config: missing entries taken from the last good copy"
            );
            table.extend(missing);
        }
    }
    table.try_into::<Settings>()?.validate()
}

/// Has this device ever had settings? (Ask before [`Settings::load`].)
pub fn existed(path: &Path) -> bool {
    [path, &good_path(path), &path.with_extension("toml.bak")]
        .iter()
        .any(|p| p.try_exists().unwrap_or(true))
}

fn good_path(path: &Path) -> PathBuf {
    files::sibling(path, ".good")
}

/// Keeps an unusable file as `<file>.bak`, so the next save does not silently overwrite it.
/// Errors are logged but do not prevent startup.
fn quarantine(path: &Path) {
    let bak = path.with_extension("toml.bak");
    match std::fs::copy(path, &bak) {
        Ok(_) => tracing::error!("config: original kept as {}", bak.display()),
        Err(e) => tracing::error!(
            "config: copying {} -> {} failed: {e}",
            path.display(),
            bak.display()
        ),
    }
}

/// Reads `path`, otherwise its last good copy, otherwise the defaults. Repairs the file
/// from the copy. Touches nothing but the file system, so it can be tested with temporary
/// directories.
fn load_with_notice(path: &Path) -> (Settings, Option<Notice>) {
    let good = std::fs::read_to_string(good_path(path))
        .ok()
        .and_then(|t| parse_validated(&t, None).ok());

    let read = match std::fs::read_to_string(path) {
        Ok(text) => parse_validated(&text, good.as_deref()).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let Some(good) = &good else {
                return (Settings::default(), None);
            };
            tracing::error!(
                "config: {} is missing, using the last good copy",
                path.display()
            );
            return (good.0.clone(), Some(restore(path, good)));
        }
        Err(e) => Err(format!("not readable: {e}")),
    };
    match read {
        Ok(s) => {
            if good.as_ref() != Some(&s) {
                save_good(path, &s);
            }
            (s.into_inner(), None)
        }
        Err(e) => {
            tracing::error!("config: {} is damaged or invalid ({e})", path.display());
            quarantine(path);
            if let Some(good) = &good {
                return (good.0.clone(), Some(restore(path, good)));
            }
            tracing::error!("config: no good copy; starting with defaults");
            let n = Notice::new(
                NOTICE_ID,
                Level::Error,
                "The settings were damaged and could not be repaired. \
                 PiDash is using its built-in settings, so prayer times may be for the wrong place.",
                Some("Open Settings > Prayer Times, check location and prayer times, and save."),
            );
            (Settings::default(), Some(n))
        }
    }
}

/// Restores the file from the good copy (errors are only logged: the service runs with the
/// right values anyway).
fn restore(path: &Path, good: &ValidatedSettings) -> Notice {
    if let Err(e) = save_to(path, good) {
        tracing::error!("config: {} not restored: {e}", path.display());
    }
    Notice::new(
        NOTICE_ID,
        Level::Warn,
        "The settings file was damaged. PiDash restored your last saved settings.",
        Some("Please check once that location and prayer times are right."),
    )
}

/// Writes atomically to `path`, then stores the same values as the good copy.
pub(crate) fn save_to(path: &Path, settings: &ValidatedSettings) -> std::io::Result<()> {
    let body = toml::to_string_pretty(&settings.0).map_err(std::io::Error::other)?;
    files::write_atomic(path, body.as_bytes(), 0o640)?;
    save_good(path, settings);
    Ok(())
}

fn save_good(path: &Path, settings: &ValidatedSettings) {
    let good = good_path(path);
    let res = toml::to_string_pretty(&settings.0)
        .map_err(std::io::Error::other)
        .and_then(|body| files::write_atomic(&good, body.as_bytes(), 0o640));
    if let Err(e) = res {
        tracing::warn!("config: good copy {} not written: {e}", good.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_from(path: &Path) -> Settings {
        load_with_notice(path).0
    }

    /// Saved by a version that had more languages: the device starts, with the defaults for both.
    #[test]
    fn a_stored_language_that_is_gone_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let (p, _, text) = saved(dir.path());
        let old = text
            .replace("language = \"\"", "language = \"it\"")
            .replace("screen_language = \"en\"", "screen_language = \"it\"");
        assert_eq!(old.matches("\"it\"").count(), 2, "{old}");
        std::fs::write(&p, old).unwrap();
        let (got, notice) = load_with_notice(&p);
        assert_eq!(
            (got.language.as_str(), got.screen_language.as_str()),
            ("", "en")
        );
        assert_eq!((got.latitude, notice), (52.52, None));
    }

    // ---------------- Last good copy ----------------

    /// Saved state with a place far away from the default.
    fn saved(dir: &Path) -> (PathBuf, Settings, String) {
        let p = dir.join("pidash.toml");
        let s = Settings {
            latitude: 52.52,
            longitude: 13.405,
            timezone: "Europe/Berlin".into(),
            ..Settings::default()
        };
        save_to(&p, &s.clone().validate().unwrap()).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        (p, s, text)
    }

    #[test]
    fn damaged_file_is_repaired_from_the_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (p, want, text) = saved(dir.path());
        let invalid = text.replace("52.52", "952.52");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("only whitespace", b" \n\n".to_vec()),
            ("null bytes", vec![0; 512]),
            ("binary", vec![0xff, 0xfe, 0x00, 0x9f, 0x92]),
            ("invalid value", invalid.into_bytes()),
            ("wrong type", b"latitude = \"x\"\n".to_vec()),
        ];
        for (name, bytes) in cases {
            std::fs::write(&p, &bytes).unwrap();
            let (got, notice) = load_with_notice(&p);
            assert_eq!(got, want, "{name}");
            assert_eq!(notice.expect(name).level, Level::Warn, "{name}");
            assert_eq!(
                std::fs::read_to_string(&p).unwrap(),
                text,
                "{name}: repaired"
            );
            assert_eq!(
                std::fs::read(dir.path().join("pidash.toml.bak")).unwrap(),
                bytes,
                "{name}: original kept"
            );
            assert_eq!(load_with_notice(&p), (want.clone(), None), "{name}");
        }
    }

    /// Every possible cut-off point yields the right place.
    #[test]
    fn state_survives_truncation_at_any_point() {
        let dir = tempfile::tempdir().unwrap();
        let (p, want, text) = saved(dir.path());
        for n in 0..text.len() {
            std::fs::write(&p, &text.as_bytes()[..n]).unwrap();
            assert_eq!(load_from(&p), want, "cut off after {n} bytes");
        }
    }

    #[test]
    fn missing_file_comes_from_the_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (p, want, _) = saved(dir.path());
        std::fs::remove_file(&p).unwrap();
        let (got, notice) = load_with_notice(&p);
        assert_eq!(got, want);
        assert!(notice.is_some() && p.exists());
        recovery::assert_plain(notice.unwrap());
    }

    #[test]
    fn without_a_usable_copy_defaults_apply_with_an_error_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (p, ..) = saved(dir.path());
        std::fs::write(&p, "").unwrap();
        std::fs::write(good_path(&p), "latitude = [").unwrap();
        let (got, notice) = load_with_notice(&p);
        assert_eq!(got, Settings::default());
        let notice = notice.unwrap();
        assert_eq!(notice.level, Level::Error);
        recovery::assert_plain(notice);
    }

    /// Edited by hand: a valid file wins and becomes the new good copy.
    #[test]
    fn valid_manual_edit_wins_over_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (p, want, _) = saved(dir.path());
        std::fs::write(&p, "volume_percent = 33\n").unwrap();
        let want = Settings {
            volume_percent: 33,
            ..want
        };
        assert_eq!(load_with_notice(&p), (want.clone(), None));
        std::fs::write(&p, "").unwrap();
        assert_eq!(load_from(&p), want);
    }

    #[test]
    fn almost_muted_master_counts_as_default() {
        for (stored, want) in [(0, 1.0), (9, 1.0), (10, 0.1), (55, 0.55), (250, 1.0)] {
            let s = Settings {
                volume_percent: stored,
                ..Settings::default()
            };
            assert_eq!(s.volume(), want, "{stored}");
        }
    }

    #[test]
    fn missing_enable_salawat_defaults_to_true() {
        // Excerpt from a pidash.toml, deliberately without enable_salawat.
        let toml = r#"
            latitude = 47.3769
            longitude = 8.5417
            timezone = "Europe/Zurich"
            fajr_angle = 16.2
            isha_angle = 16.2
            madhab = "shafi"
            enable_fajr = true
            enable_dhuhr = true
            enable_isha = false
            volume_percent = 80
        "#;
        let s: Settings = toml::from_str(toml).expect("toml without enable_salawat must parse");
        assert!(s.enable_salawat, "missing key -> serde default true");
        // Existing keys are kept (the default does not overwrite them).
        assert!(!s.enable_isha, "explicit false stays false");
        assert_eq!(s.volume_percent, 80);
    }

    /// Files from older versions contain keys that no longer exist (`bt_latency_ms`,
    /// `audio_output`): the rest still loads, whatever their value, and the next save drops
    /// them.
    #[test]
    fn removed_keys_do_not_break_loading() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        let (_, want, text) = saved(dir.path());
        for value in ["\"default\"", "\"hdmi1\"", "\"usb\"", "7"] {
            let old = format!("{text}audio_output = {value}\nbt_latency_ms = 140\n");
            for file in [p.clone(), good_path(&p)] {
                std::fs::write(file, &old).unwrap();
            }
            assert_eq!(load_with_notice(&p), (want.clone(), None), "{value}");
            std::fs::remove_file(good_path(&p)).unwrap();
            assert_eq!(
                load_with_notice(&p),
                (want.clone(), None),
                "{value} without copy"
            );
        }
        save_to(&p, &want.validate().unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }

    // ---------------- Validation ----------------

    fn invalid_field(s: Settings) -> &'static str {
        match s.validate() {
            Err(ConfigError::Invalid { field, .. }) => field,
            Err(ConfigError::Timezone(_)) => "timezone",
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn defaults_are_valid() {
        let v = Settings::default().validate().expect("valid defaults");
        assert_eq!(*v, Settings::default());
    }

    #[test]
    fn limit_values_are_valid() {
        let s = Settings {
            latitude: -90.0,
            longitude: 180.0,
            fajr_angle: 0.0,
            isha_angle: 30.0,
            adj_fajr: -180,
            adj_isha: 180,
            friday_after_dhuhr_minutes: 720,
            ..Settings::default()
        };
        assert!(s.validate().is_ok());
    }

    #[test]
    fn values_outside_the_limits_are_rejected() {
        let d = Settings::default;
        assert_eq!(
            invalid_field(Settings {
                latitude: 90.1,
                ..d()
            }),
            "latitude"
        );
        assert_eq!(
            invalid_field(Settings {
                latitude: f64::NAN,
                ..d()
            }),
            "latitude"
        );
        assert_eq!(
            invalid_field(Settings {
                longitude: -180.5,
                ..d()
            }),
            "longitude"
        );
        assert_eq!(
            invalid_field(Settings {
                fajr_angle: 30.1,
                ..d()
            }),
            "fajr_angle"
        );
        assert_eq!(
            invalid_field(Settings {
                isha_angle: -0.1,
                ..d()
            }),
            "isha_angle"
        );
        assert_eq!(
            invalid_field(Settings {
                isha_angle: f64::INFINITY,
                ..d()
            }),
            "isha_angle"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_fajr: 181,
                ..d()
            }),
            "adj_fajr"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_sunrise: -181,
                ..d()
            }),
            "adj_sunrise"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_dhuhr: i64::MAX,
                ..d()
            }),
            "adj_dhuhr"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_asr: i64::MIN,
                ..d()
            }),
            "adj_asr"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_maghrib: 1000,
                ..d()
            }),
            "adj_maghrib"
        );
        assert_eq!(
            invalid_field(Settings {
                adj_isha: -1000,
                ..d()
            }),
            "adj_isha"
        );
        assert_eq!(
            invalid_field(Settings {
                friday_after_dhuhr_minutes: i64::MAX,
                ..d()
            }),
            "friday_after_dhuhr_minutes"
        );
        assert_eq!(
            invalid_field(Settings {
                friday_after_dhuhr_minutes: -1,
                ..d()
            }),
            "friday_after_dhuhr_minutes"
        );
        assert_eq!(
            invalid_field(Settings {
                madhab: "x".into(),
                ..d()
            }),
            "madhab"
        );
        assert_eq!(
            invalid_field(Settings {
                timezone: "Mars/Olympus".into(),
                ..d()
            }),
            "timezone"
        );
    }

    #[test]
    fn unknown_time_zone_names_the_zone() {
        let e = Settings {
            timezone: "Nope/Zone".into(),
            ..Settings::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(e.to_string(), "Unknown time zone: Nope/Zone");
    }

    #[test]
    fn volume_is_capped_and_madhab_normalized() {
        let v = Settings {
            volume_percent: 250,
            madhab: " Hanafi ".into(),
            ..Settings::default()
        }
        .validate()
        .unwrap();
        assert_eq!(v.volume_percent, 100);
        assert_eq!(v.madhab, "hanafi");
    }

    // ---------------- Loading and saving ----------------

    #[test]
    fn load_missing_file_gives_defaults_without_bak() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        assert_eq!(load_from(&p), Settings::default());
        assert!(!dir.path().join("pidash.toml.bak").exists());
    }

    #[test]
    fn load_keeps_damaged_file_as_bak() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        std::fs::write(&p, "latitude = [broken").unwrap();
        assert_eq!(load_from(&p), Settings::default());
        let bak = dir.path().join("pidash.toml.bak");
        assert_eq!(std::fs::read_to_string(bak).unwrap(), "latitude = [broken");
        // The original stays untouched until the next save.
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "latitude = [broken");
    }

    #[test]
    fn load_treats_invalid_values_like_a_damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        let body = "friday_after_dhuhr_minutes = 9000000000000000000\n";
        std::fs::write(&p, body).unwrap();
        assert_eq!(load_from(&p), Settings::default());
        let bak = dir.path().join("pidash.toml.bak");
        assert_eq!(std::fs::read_to_string(bak).unwrap(), body);
    }

    #[test]
    fn load_reads_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        std::fs::write(&p, "volume_percent = 42\nmadhab = \"hanafi\"\n").unwrap();
        let s = load_from(&p);
        assert_eq!(s.volume_percent, 42);
        assert_eq!(s.madhab, "hanafi");
        assert!(!dir.path().join("pidash.toml.bak").exists());
    }

    #[test]
    fn save_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pidash.toml");
        let v = Settings {
            volume_percent: 55,
            ..Settings::default()
        }
        .validate()
        .unwrap();
        save_to(&p, &v).unwrap();
        assert_eq!(load_from(&p), v.into_inner());
    }
}
