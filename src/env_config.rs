//! All environment variables, read once at startup. Defaults and rules live only here. What
//! other modules validate themselves (`RequestPolicy::from_values`,
//! `health::watchdog_interval`, …) is passed on as a raw value.
//!
//! # Variables
//!
//! | Variable | Access | Default / rule |
//! |---|---|---|
//! | `PIDASH_CONFIG` | [`EnvConfig::config_path`] | `/boot/firmware/pidash.toml` |
//! | `PIDASH_ASSETS` | [`EnvConfig::assets_dir`] | `assets`; the user's own sound files, which take precedence over the bundled ones |
//! | `PIDASH_CALENDARS` | [`EnvConfig::calendars_file`] | `calendars.txt` |
//! | `PIDASH_BACKUP_DIR` | [`EnvConfig::backup_dir_override`] | empty/blank = not set (default `DEFAULT_DIR` in `backup.rs`) |
//! | `PIDASH_BACKUP_COPY_DIR` | [`EnvConfig::backup_copy_dir`] | empty = no second backup |
//! | `PIDASH_UPDATE_DIR` | [`EnvConfig::update_dir`] | `/var/lib/pidash-update` (owned by root, only read here) |
//! | `XDG_RUNTIME_DIR` | [`EnvConfig::dirigera_socket`] | `<dir>/dirigera.sock`, `/run/user/1000/dirigera.sock` if not set |
//! | `NOTIFY_SOCKET` | [`EnvConfig::notify_socket`] | empty = not under systemd |
//! | `WATCHDOG_USEC`, `WATCHDOG_PID` | [`EnvConfig::watchdog_usec`], [`EnvConfig::watchdog_pid`] | raw values, evaluated in `health::watchdog_interval` |
//! | `PIDASH_GOOGLE_CLIENT` | [`EnvConfig::google_client`] | Google client file; default `/etc/pidash/google.json` |
//! | `PIDASH_MICROSOFT_CLIENT_ID` | [`EnvConfig::microsoft_client_id`] | Microsoft app id (not secret); without it Outlook only works through a calendar link |
//! | `PIDASH_API_TOKEN` | [`EnvConfig::api_token`] | raw value, evaluated in `RequestPolicy::from_values` |
//! | `PIDASH_EXTENSION_IDS` | [`EnvConfig::extension_ids`] | raw value, evaluated in `RequestPolicy::from_values` |
//! | `PIDASH_ALLOWED_HOSTS` | [`EnvConfig::allowed_hosts`] | raw value, evaluated in `HostAllow::new` |
//! | `PIDASH_DEV_STATIC` | [`EnvConfig::dev_static`] | not set = embedded assets (an empty value counts as set) |
//! | `RUNTIME_DIRECTORY` | [`EnvConfig::livetv_dir`], [`EnvConfig::runtime_dir`] | from systemd (`RuntimeDirectory=pidash`); `<first entry>/livetv`, otherwise `<tmp>/pidash-livetv` |
//! | `PIDASH_SNAPSERVER_CONF` | [`EnvConfig::snapserver_conf`] | `/etc/pidash/snapserver.conf` (Snapcast `buffer` for live TV sync) |
//! | `PORT` | [`EnvConfig::port`] | 80, also if unreadable |
//! | `PIDASH_DB` | [`EnvConfig::db_override`] | `data/broker.db` (`db::db_path`) |
//! | `PIDASH_FONTS` | [`EnvConfig::fonts_dir`] | `web/fonts` |
//! | `PIDASH_MEDIA` | [`EnvConfig::media_dir`] | `web/media` |
//! | `PIDASH_YTDLP` | [`EnvConfig::ytdlp`] | `yt-dlp` from the PATH |
//! | `PIDASH_FFMPEG` | [`EnvConfig::ffmpeg_dir`] | directory with ffmpeg and ffprobe; empty = from the PATH |
//!
//! # Lifetime
//!
//! [`install`] (called by `main`) freezes the process state at startup; otherwise [`global`]
//! initializes lazily from the process environment. Under `cfg(test)` nothing is cached: tests
//! (e.g. `api/system.rs`) set `PIDASH_CONFIG` at runtime with `set_var` and expect it to work.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

/// Default path of the settings file.
const DEFAULT_CONFIG: &str = "/boot/firmware/pidash.toml";
/// Default directory of the adhan files.
const DEFAULT_ASSETS: &str = "assets";
/// Default file with the calendar URLs.
const DEFAULT_CALENDARS: &str = "calendars.txt";
/// Default socket of the IKEA daemon without `XDG_RUNTIME_DIR`.
const DEFAULT_DIRIGERA_SOCKET: &str = "/run/user/1000/dirigera.sock";

/// Default port of the web server; packaging/libexec/pidash-port.sh has the same.
pub(crate) const DEFAULT_PORT: u16 = 80;

/// Raw values of the environment, read once at startup. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvConfig {
    /// `PIDASH_CONFIG` as UTF-8 (`env::var` semantics).
    config: Option<String>,
    assets: Option<String>,
    calendars: Option<String>,
    backup_dir: Option<String>,
    backup_copy_dir: Option<String>,
    update_dir: Option<String>,
    xdg_runtime_dir: Option<String>,
    notify_socket: Option<OsString>,
    watchdog_usec: Option<String>,
    watchdog_pid: Option<String>,
    google_client: Option<String>,
    microsoft_client_id: Option<String>,
    api_token: Option<String>,
    extension_ids: Option<String>,
    allowed_hosts: Option<String>,
    dev_static: Option<OsString>,
    runtime_directory: Option<String>,
    snapserver_conf: Option<String>,
    port: Option<String>,
    db: Option<String>,
    fonts: Option<String>,
    media: Option<String>,
    ytdlp: Option<String>,
    ffmpeg: Option<String>,
}

/// The value unless it is empty or blank.
fn non_blank(v: &Option<String>) -> Option<String> {
    v.clone().filter(|v| !v.trim().is_empty())
}

impl EnvConfig {
    /// Reads the process environment.
    pub fn from_process_env() -> Self {
        Self::from_lookup(|k| std::env::var_os(k))
    }

    /// Reads from any source (tests without changing the environment).
    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        // `env::var` semantics: non-UTF-8 counts as "not set".
        let var = |k: &str| get(k).and_then(|v| v.into_string().ok());
        Self {
            config: var("PIDASH_CONFIG"),
            assets: var("PIDASH_ASSETS"),
            calendars: var("PIDASH_CALENDARS"),
            backup_dir: var("PIDASH_BACKUP_DIR"),
            backup_copy_dir: var("PIDASH_BACKUP_COPY_DIR"),
            update_dir: var("PIDASH_UPDATE_DIR"),
            xdg_runtime_dir: var("XDG_RUNTIME_DIR"),
            notify_socket: get("NOTIFY_SOCKET").filter(|p| !p.is_empty()),
            watchdog_usec: var("WATCHDOG_USEC"),
            watchdog_pid: var("WATCHDOG_PID"),
            google_client: var("PIDASH_GOOGLE_CLIENT"),
            microsoft_client_id: var("PIDASH_MICROSOFT_CLIENT_ID"),
            api_token: var("PIDASH_API_TOKEN"),
            extension_ids: var("PIDASH_EXTENSION_IDS"),
            allowed_hosts: var("PIDASH_ALLOWED_HOSTS"),
            dev_static: get("PIDASH_DEV_STATIC"),
            runtime_directory: var("RUNTIME_DIRECTORY"),
            snapserver_conf: var("PIDASH_SNAPSERVER_CONF"),
            port: var("PORT"),
            db: var("PIDASH_DB"),
            fonts: var("PIDASH_FONTS"),
            media: var("PIDASH_MEDIA"),
            ytdlp: var("PIDASH_YTDLP"),
            ffmpeg: var("PIDASH_FFMPEG"),
        }
    }

    /// Path of the settings file (`PIDASH_CONFIG` or the default).
    pub fn config_path(&self) -> PathBuf {
        self.config
            .as_deref()
            .map_or_else(|| PathBuf::from(DEFAULT_CONFIG), PathBuf::from)
    }

    /// Directory of the user's own sound files.
    pub fn assets_dir(&self) -> PathBuf {
        self.assets
            .as_deref()
            .map_or_else(|| PathBuf::from(DEFAULT_ASSETS), PathBuf::from)
    }

    /// File with the iCal URLs.
    pub fn calendars_file(&self) -> &str {
        self.calendars.as_deref().unwrap_or(DEFAULT_CALENDARS)
    }

    /// Backup directory, if set and not empty.
    pub fn backup_dir_override(&self) -> Option<PathBuf> {
        non_blank(&self.backup_dir).map(PathBuf::from)
    }

    /// Second backup target (USB stick, network drive); `None` = off.
    pub fn backup_copy_dir(&self) -> Option<PathBuf> {
        non_blank(&self.backup_copy_dir).map(PathBuf::from)
    }

    /// State directory of the root service `pidash-update` (read-only).
    pub fn update_dir(&self) -> PathBuf {
        non_blank(&self.update_dir)
            .map_or_else(|| PathBuf::from("/var/lib/pidash-update"), PathBuf::from)
    }

    /// systemd RuntimeDirectory (`/run/pidash`), `None` outside systemd.
    pub fn runtime_dir(&self) -> Option<PathBuf> {
        non_blank(&self.runtime_directory).and_then(|v| v.split(':').next().map(PathBuf::from))
    }

    /// Socket path of the dirigera daemon.
    pub fn dirigera_socket(&self) -> String {
        self.xdg_runtime_dir.as_deref().map_or_else(
            || DEFAULT_DIRIGERA_SOCKET.to_string(),
            |d| format!("{d}/dirigera.sock"),
        )
    }

    /// `NOTIFY_SOCKET`, `None` if missing or empty.
    pub fn notify_socket(&self) -> Option<&OsString> {
        self.notify_socket.as_ref()
    }

    /// Raw `WATCHDOG_USEC` value.
    pub fn watchdog_usec(&self) -> Option<&str> {
        self.watchdog_usec.as_deref()
    }

    /// Raw `WATCHDOG_PID` value.
    pub fn watchdog_pid(&self) -> Option<&str> {
        self.watchdog_pid.as_deref()
    }

    /// `PIDASH_GOOGLE_CLIENT`; default `/etc/pidash/google.json`.
    pub fn google_client(&self) -> std::path::PathBuf {
        let set = non_blank(&self.google_client);
        set.unwrap_or("/etc/pidash/google.json".into()).into()
    }

    /// `PIDASH_MICROSOFT_CLIENT_ID` (empty = `None`).
    pub fn microsoft_client_id(&self) -> Option<String> {
        non_blank(&self.microsoft_client_id).map(|v| v.trim().into())
    }

    /// Raw `PIDASH_API_TOKEN` value.
    pub fn api_token(&self) -> Option<&str> {
        self.api_token.as_deref()
    }

    /// Raw `PIDASH_EXTENSION_IDS` value.
    pub fn extension_ids(&self) -> Option<&str> {
        self.extension_ids.as_deref()
    }

    /// Raw `PIDASH_ALLOWED_HOSTS` value.
    pub fn allowed_hosts(&self) -> Option<&str> {
        self.allowed_hosts.as_deref()
    }

    /// HLS directory for live TV: below the systemd RuntimeDirectory (tmpfs, emptied when the
    /// service stops), otherwise in the temp directory.
    pub fn livetv_dir(&self) -> PathBuf {
        self.runtime_dir().map_or_else(
            || std::env::temp_dir().join("pidash-livetv"),
            |d| d.join("livetv"),
        )
    }

    /// snapserver configuration (for the Snapcast buffer).
    pub fn snapserver_conf(&self) -> PathBuf {
        non_blank(&self.snapserver_conf).map_or_else(
            || PathBuf::from("/etc/pidash/snapserver.conf"),
            PathBuf::from,
        )
    }

    /// Port of the web server.
    pub fn port(&self) -> u16 {
        self.port_set().unwrap_or(DEFAULT_PORT)
    }

    /// `PORT`, if set and readable.
    pub fn port_set(&self) -> Option<u16> {
        self.port.as_deref()?.parse().ok()
    }

    /// `PIDASH_DB`, if set. `db::db_path` knows the default.
    pub fn db_override(&self) -> Option<PathBuf> {
        self.db.as_ref().map(PathBuf::from)
    }

    /// Directory of the fonts (`/fonts`).
    pub fn fonts_dir(&self) -> &str {
        self.fonts.as_deref().unwrap_or("web/fonts")
    }

    /// Directory of music and videos (`/media`).
    pub fn media_dir(&self) -> &str {
        self.media.as_deref().unwrap_or("web/media")
    }

    /// The `yt-dlp` program.
    pub fn ytdlp(&self) -> &str {
        self.ytdlp.as_deref().unwrap_or("yt-dlp")
    }

    /// Directory with ffmpeg and ffprobe; `None` = from the PATH.
    pub fn ffmpeg_dir(&self) -> Option<PathBuf> {
        let set = self.ffmpeg.as_ref().filter(|d| !d.is_empty());
        set.map(PathBuf::from)
    }

    /// Directory for dev mode (`PIDASH_DEV_STATIC`).
    pub fn dev_static(&self) -> Option<PathBuf> {
        self.dev_static.as_ref().map(PathBuf::from)
    }
}

#[cfg(not(test))]
static GLOBAL: std::sync::OnceLock<Arc<EnvConfig>> = std::sync::OnceLock::new();

/// Freezes the environment at startup; `main` calls this first after setting up logging. A
/// second call (or one after the first [`global`]) changes nothing: the first state counts.
pub fn install(cfg: EnvConfig) {
    #[cfg(not(test))]
    {
        let _ = GLOBAL.set(Arc::new(cfg));
    }
    #[cfg(test)]
    let _ = cfg; // Tests always read afresh, see the module docs.
}

/// The directories in which the system looks for programs (`PATH`), read at the time of the call.
pub fn path_dirs() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).collect()
}

/// The loaded configuration. Without a prior [`install`] it is read lazily from the process
/// environment, so callers do not depend on the startup order.
pub fn global() -> Arc<EnvConfig> {
    #[cfg(not(test))]
    {
        GLOBAL
            .get_or_init(|| Arc::new(EnvConfig::from_process_env()))
            .clone()
    }
    #[cfg(test)]
    {
        Arc::new(EnvConfig::from_process_env())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> EnvConfig {
        let m: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        EnvConfig::from_lookup(|k| m.get(k).cloned())
    }

    #[test]
    fn livetv_dir_from_runtime_directory_and_snapserver_conf() {
        let c = cfg(&[]);
        assert_eq!(c.livetv_dir(), std::env::temp_dir().join("pidash-livetv"));
        assert_eq!(
            c.snapserver_conf(),
            PathBuf::from("/etc/pidash/snapserver.conf")
        );
        // systemd's RuntimeDirectory=pidash sets RUNTIME_DIRECTORY=/run/pidash
        // (several entries are separated by ':'; the first one counts).
        let c = cfg(&[
            ("RUNTIME_DIRECTORY", "/run/pidash:/run/other"),
            ("PIDASH_SNAPSERVER_CONF", "/x/snap.conf"),
        ]);
        assert_eq!(c.livetv_dir(), PathBuf::from("/run/pidash/livetv"));
        assert_eq!(c.snapserver_conf(), PathBuf::from("/x/snap.conf"));
        assert_eq!(
            cfg(&[("RUNTIME_DIRECTORY", " ")]).livetv_dir(),
            std::env::temp_dir().join("pidash-livetv")
        );
    }

    #[test]
    fn defaults() {
        let c = cfg(&[]);
        assert_eq!(c.config_path(), PathBuf::from("/boot/firmware/pidash.toml"));
        assert_eq!(c.assets_dir(), PathBuf::from("assets"));
        assert_eq!(c.calendars_file(), "calendars.txt");
        assert_eq!(c.backup_dir_override(), None);
        assert_eq!(c.backup_copy_dir(), None);
        assert_eq!(c.update_dir(), PathBuf::from("/var/lib/pidash-update"));
        assert_eq!(c.dirigera_socket(), "/run/user/1000/dirigera.sock");
        assert!(c.notify_socket().is_none());
        assert!(c.dev_static().is_none());
        assert!(c.api_token().is_none() && c.extension_ids().is_none());
    }

    #[test]
    fn set_values_are_used() {
        let c = cfg(&[
            ("PIDASH_CONFIG", "/tmp/p.toml"),
            ("PIDASH_ASSETS", "/a"),
            ("PIDASH_CALENDARS", "/c.txt"),
            ("PIDASH_BACKUP_DIR", "/b"),
            ("XDG_RUNTIME_DIR", "/run/user/7"),
            ("NOTIFY_SOCKET", "/run/notify"),
            ("PIDASH_DEV_STATIC", "/s"),
        ]);
        assert_eq!(c.config_path(), PathBuf::from("/tmp/p.toml"));
        assert_eq!(c.assets_dir(), PathBuf::from("/a"));
        assert_eq!(c.calendars_file(), "/c.txt");
        assert_eq!(c.backup_dir_override(), Some(PathBuf::from("/b")));
        assert_eq!(c.dirigera_socket(), "/run/user/7/dirigera.sock");
        assert_eq!(c.notify_socket(), Some(&OsString::from("/run/notify")));
        assert_eq!(c.dev_static(), Some(PathBuf::from("/s")));
    }

    #[test]
    fn port_paths_and_tools() {
        let c = cfg(&[]);
        assert_eq!((c.port(), c.db_override()), (80, None));
        assert_eq!(c.fonts_dir(), "web/fonts");
        assert_eq!(c.media_dir(), "web/media");
        assert_eq!((c.ytdlp(), c.ffmpeg_dir()), ("yt-dlp", None));
        let c = cfg(&[("PORT", "x"), ("PIDASH_FFMPEG", "")]);
        assert_eq!((c.port(), c.ffmpeg_dir()), (80, None));
        let c = cfg(&[
            ("PORT", "8080"),
            ("PIDASH_DB", "/d.db"),
            ("PIDASH_FONTS", "/f"),
            ("PIDASH_MEDIA", "/m"),
            ("PIDASH_YTDLP", "/y"),
            ("PIDASH_FFMPEG", "/ff"),
        ]);
        assert_eq!((c.port(), c.db_override()), (8080, Some("/d.db".into())));
        assert_eq!((c.fonts_dir(), c.media_dir()), ("/f", "/m"));
        assert_eq!((c.ytdlp(), c.ffmpeg_dir()), ("/y", Some("/ff".into())));
    }

    #[test]
    fn empty_values() {
        let c = cfg(&[
            ("PIDASH_CONFIG", ""),
            ("PIDASH_BACKUP_DIR", "  "),
            ("NOTIFY_SOCKET", ""),
            ("PIDASH_DEV_STATIC", ""),
        ]);
        assert_eq!(c.config_path(), PathBuf::from(""));
        assert_eq!(c.backup_dir_override(), None);
        assert!(c.notify_socket().is_none());
        assert_eq!(c.dev_static(), Some(PathBuf::from("")));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_config_counts_as_not_set() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        let c = EnvConfig::from_lookup(|k| (k == "PIDASH_CONFIG").then(|| bad.clone()));
        assert_eq!(c.config_path(), PathBuf::from("/boot/firmware/pidash.toml"));
    }

    #[test]
    fn raw_values_stay_unchanged() {
        let c = cfg(&[("PIDASH_ALLOWED_HOSTS", "a, b")]);
        assert_eq!(c.allowed_hosts(), Some("a, b"));
    }
}
