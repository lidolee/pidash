//! The external tools that the core and several features share: ffmpeg, ffprobe, curl and yt-dlp.
//! The only way to get a yt-dlp command is [`Tools::ytdlp`], which asks the gate first
//! ([`ytgate`]: protection against YouTube's bot check).

pub mod ytgate;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::process::Command;

pub use self::ytgate::{Purpose, Refusal, YtGate};

/// Time limit for a tool that a request waits for. Shorter than the limit of the request itself
/// ([`crate::router::REQUEST_LIMIT`]), so that the user learns what did not answer.
pub const IN_REQUEST: Duration = Duration::from_secs(15);

/// Paths of the external tools. Injectable so that tests can use a fake yt-dlp without changing
/// the process environment.
#[derive(Clone, Debug)]
pub struct Tools {
    ytdlp: PathBuf,
    ffmpeg_dir: Option<PathBuf>,
    curl: PathBuf,
    /// Node.js for yt-dlp, if the device has it ([`NODE`]).
    node: Option<PathBuf>,
    /// Gate in front of every yt-dlp start: in production the process-wide [`YtGate::global`],
    /// in tests one per instance.
    gate: Arc<YtGate>,
}

/// Where the system's Node.js is. yt-dlp needs a JavaScript runtime for YouTube and looks only
/// for deno by itself; without one it warns that formats may be missing (measured on the device
/// with yt-dlp 2026.10.26: "JS runtimes: none", with this option "node-22.24.0").
const NODE: &str = "/usr/bin/node";

/// The value of yt-dlp's `--js-runtimes` for Node.js at `node`.
fn js_runtime(node: &std::path::Path) -> String {
    format!("node:{}", node.display())
}

/// Process-wide gate; tests get one per `Tools`, otherwise a test with a fake bot check would
/// block all others.
fn process_gate() -> Arc<YtGate> {
    if cfg!(test) {
        Arc::new(YtGate::new())
    } else {
        YtGate::global()
    }
}

impl Default for Tools {
    /// Tools from the PATH (`yt-dlp`, `ffmpeg`, `curl`), without reading the environment.
    fn default() -> Self {
        Self {
            ytdlp: PathBuf::from("yt-dlp"),
            ffmpeg_dir: None,
            curl: PathBuf::from("curl"),
            node: None,
            gate: process_gate(),
        }
    }
}

impl Tools {
    /// From the environment: `PIDASH_YTDLP` (default: `yt-dlp` from the PATH) and
    /// `PIDASH_FFMPEG` (directory with ffmpeg and ffprobe). In the packages, yt-dlp and ffprobe
    /// come from `pidash-ytdlp` and ffmpeg from `pidash-ffmpeg`, which the radio needs too.
    pub fn from_env() -> Self {
        let env = crate::env_config::global();
        Self {
            ytdlp: env.ytdlp().into(),
            ffmpeg_dir: env.ffmpeg_dir(),
            curl: PathBuf::from("curl"),
            node: Some(PathBuf::from(NODE)).filter(|node| node.is_file()),
            gate: process_gate(),
        }
    }

    /// `yt-dlp` command, including `--ffmpeg-location <dir>` if an ffmpeg directory is set
    /// (EL10 has no ffmpeg package).
    fn ytdlp_cmd(&self) -> Command {
        let mut c = Command::new(&self.ytdlp);
        if let Some(dir) = &self.ffmpeg_dir {
            c.arg("--ffmpeg-location").arg(dir);
        }
        if let Some(node) = &self.node {
            c.arg("--js-runtimes").arg(js_runtime(node));
        }
        c
    }

    fn tool(&self, name: &str) -> PathBuf {
        match &self.ffmpeg_dir {
            Some(d) => d.join(name),
            None => PathBuf::from(name),
        }
    }

    /// ffmpeg: from the directory in `PIDASH_FFMPEG`, otherwise the one on the PATH.
    pub fn ffmpeg(&self) -> PathBuf {
        self.tool("ffmpeg")
    }

    /// ffprobe, next to [`Tools::ffmpeg`].
    pub fn ffprobe(&self) -> PathBuf {
        self.tool("ffprobe")
    }

    pub fn curl(&self) -> &Path {
        &self.curl
    }

    /// `yt-dlp` command if the gate allows the start (which it then counts). Refused = no
    /// process.
    pub fn ytdlp(&self, purpose: Purpose) -> Result<Command, Refusal> {
        self.gate.admit(purpose)?;
        Ok(self.ytdlp_cmd())
    }

    /// The gate (report results, show its state).
    pub fn gate(&self) -> &Arc<YtGate> {
        &self.gate
    }

    /// Is yt-dlp installed? Starts nothing.
    pub fn has_ytdlp(&self) -> bool {
        self.has(&self.ytdlp)
    }

    /// Is `program` installed? A bare name is looked up on the PATH. Starts nothing.
    pub fn has(&self, program: &Path) -> bool {
        let runs = |p: &Path| {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if program.components().count() > 1 {
            return runs(program);
        }
        let dirs = crate::env_config::path_dirs();
        dirs.iter().any(|dir| runs(&dir.join(program)))
    }

    /// Fake tools for tests of other modules (e.g. live TV): own yt-dlp, ffmpeg from
    /// `ffmpeg_dir`.
    #[cfg(test)]
    pub(crate) fn for_test(ytdlp: PathBuf, ffmpeg_dir: PathBuf) -> Self {
        Self::for_test_with(ytdlp, ffmpeg_dir, PathBuf::from("no-curl"))
    }

    #[cfg(test)]
    pub(crate) fn for_test_with(ytdlp: PathBuf, ffmpeg_dir: PathBuf, curl: PathBuf) -> Self {
        Self {
            ytdlp,
            ffmpeg_dir: Some(ffmpeg_dir),
            curl,
            node: None,
            gate: Arc::new(YtGate::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default is the PATH name `yt-dlp`; `PIDASH_YTDLP` redirects to an absolute binary
    /// (this is how the pidash-ytdlp subpackage points to the yt-dlp it ships).
    #[test]
    fn ytdlp_default_and_env_override() {
        std::env::remove_var("PIDASH_YTDLP");
        std::env::remove_var("PIDASH_FFMPEG");
        let c = Tools::from_env().ytdlp_cmd();
        assert_eq!(c.as_std().get_program().to_str().unwrap(), "yt-dlp");
        // Without PIDASH_FFMPEG: no --ffmpeg-location.
        assert!(!c
            .as_std()
            .get_args()
            .any(|a| a.to_str() == Some("--ffmpeg-location")));

        std::env::set_var("PIDASH_YTDLP", "/usr/libexec/pidash/yt-dlp");
        std::env::set_var("PIDASH_FFMPEG", "/usr/libexec/pidash");
        let t = Tools::from_env();
        std::env::remove_var("PIDASH_YTDLP");
        std::env::remove_var("PIDASH_FFMPEG");
        let c2 = t.ytdlp_cmd();
        assert_eq!(
            c2.as_std().get_program().to_str().unwrap(),
            "/usr/libexec/pidash/yt-dlp"
        );
        let args: Vec<String> = c2
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let pos = args
            .iter()
            .position(|a| a == "--ffmpeg-location")
            .expect("--ffmpeg-location is missing");
        assert_eq!(args[pos + 1], "/usr/libexec/pidash");
        // Node.js only where the device has it, and then by its path.
        let has = args.iter().any(|a| a == "--js-runtimes");
        assert_eq!(has, std::path::Path::new(NODE).is_file());
        assert_eq!(js_runtime(std::path::Path::new(NODE)), "node:/usr/bin/node");
        assert_eq!(t.ffprobe(), PathBuf::from("/usr/libexec/pidash/ffprobe"));
    }

    /// Program and arguments of every tool, with the tools on the PATH and with a directory.
    #[test]
    fn programs_and_arguments() {
        let line = |c: Command| {
            let c = c.as_std();
            let args = c.get_args().map(|a| a.to_string_lossy().into_owned());
            let all = std::iter::once(c.get_program().to_string_lossy().into_owned()).chain(args);
            all.collect::<Vec<_>>().join(" ")
        };
        let path = Tools::default();
        assert_eq!(line(path.ytdlp(Purpose::Other).unwrap()), "yt-dlp");
        assert_eq!(path.ffmpeg(), PathBuf::from("ffmpeg"));
        assert_eq!(path.ffprobe(), PathBuf::from("ffprobe"));
        assert_eq!(path.curl(), Path::new("curl"));

        let own = Tools::for_test("/x/yt-dlp".into(), "/x/bin".into());
        assert_eq!(
            line(own.ytdlp(Purpose::LiveTv).unwrap()),
            "/x/yt-dlp --ffmpeg-location /x/bin"
        );
        assert_eq!(own.ffmpeg(), PathBuf::from("/x/bin/ffmpeg"));
        assert_eq!(own.ffprobe(), PathBuf::from("/x/bin/ffprobe"));
        // Each start counts at the gate of these tools, and a refusal starts nothing.
        own.gate().trip_now();
        assert!(own.ytdlp(Purpose::Download).is_err());
        assert!(own.ytdlp(Purpose::LiveTv).is_ok());
    }
}
