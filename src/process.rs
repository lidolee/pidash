//! Runs external programs (`yt-dlp`, `ffmpeg`, `curl`, …), all by the same rules:
//!
//! - **A timeout is mandatory** ([`RunOpts::new`] requires it, there is no `Default`). When it
//!   expires, the child process is killed and reaped (no zombie).
//! - **Cancellation:** if the caller gives up (e.g. the 20 s `TimeoutLayer` drops the handler
//!   future), the tool ends too.
//! - **Process group:** the whole group is always ended, first with SIGTERM, after
//!   [`TERM_WAIT`] with SIGKILL. yt-dlp starts itself a second time and only cleans up its
//!   directory in /tmp on an orderly exit.
//! - **Output cap** ([`RunOpts::max_output`]): at most this many bytes are kept per stream; the
//!   rest is read and discarded, so the child does not block on a full pipe.
//! - **Logging** through `tracing` (program, duration, exit code). Arguments are not logged by
//!   default, because they can contain secrets such as a private iCal URL; only after an
//!   explicit [`RunOpts::log_args`].

use std::io;
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{kill_process_group, Pid, Signal};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// How many bytes from the end of stderr go into [`ProcError::NonZeroExit`]: enough for a
/// typical error message, small enough for a journal kept in RAM.
const STDERR_TAIL_BYTES: usize = 512;

/// Time to clean up after SIGTERM.
const TERM_WAIT: Duration = Duration::from_secs(2);

/// The process group of a running child. On drop (caller gone) it is ended in the background;
/// tokio then reaps the child.
struct Group(Option<Pid>);

impl Group {
    fn of(child: &tokio::process::Child) -> Self {
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        Self(id.and_then(Pid::from_raw))
    }

    fn signal(&self, s: Signal) {
        if let Some(id) = self.0 {
            let _ = kill_process_group(id, s);
        }
    }

    /// Ends the group and reaps the child.
    async fn end(&mut self, child: &mut tokio::process::Child) {
        self.signal(Signal::TERM);
        let _ = tokio::time::timeout(TERM_WAIT, child.wait()).await;
        self.signal(Signal::KILL);
        let _ = child.wait().await;
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let Some(id) = self.0 else { return };
        self.signal(Signal::TERM);
        std::thread::spawn(move || {
            std::thread::sleep(TERM_WAIT);
            let _ = kill_process_group(id, Signal::KILL);
        });
    }
}

/// Error while running an external process. `program` is always the program name without
/// arguments (see the module documentation on secrets).
#[derive(Debug, thiserror::Error)]
pub enum ProcError {
    /// The process could not be started (binary missing, no permission, …).
    #[error("{program}: could not start: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    /// Time limit reached; the process was killed and reaped.
    #[error("{program}: timed out after {after:?}, process killed")]
    Timeout { program: String, after: Duration },
    /// The process ended with an exit code != 0 (`code` is `None` if killed by a signal).
    /// `stderr_tail` = the last bytes of stderr (read as UTF-8, lossily).
    #[error("{program}: exit code {code:?}: {stderr_tail}")]
    NonZeroExit {
        program: String,
        code: Option<i32>,
        stderr_tail: String,
    },
    /// I/O error while running (reading or writing a pipe, waiting).
    #[error("{program}: I/O error: {source}")]
    Io {
        program: String,
        #[source]
        source: io::Error,
    },
}

impl ProcError {
    /// Program name of the failed call (for logs and error messages).
    pub fn program(&self) -> &str {
        match self {
            ProcError::Spawn { program, .. }
            | ProcError::Timeout { program, .. }
            | ProcError::NonZeroExit { program, .. }
            | ProcError::Io { program, .. } => program,
        }
    }
}

/// Options for [`run`], set with a builder:
///
/// ```ignore
/// let opts = RunOpts::new(Duration::from_secs(60)).max_output(1 << 20);
/// ```
#[derive(Debug, Clone)]
pub struct RunOpts {
    timeout: Duration,
    max_output: Option<usize>,
    stdin: Option<Vec<u8>>,
    require_success: bool,
    redact_args: bool,
}

impl RunOpts {
    /// Mandatory timeout; all other options have safe defaults: unlimited output, no stdin
    /// (`/dev/null`), exit != 0 is an error, arguments are not logged.
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            max_output: None,
            stdin: None,
            require_success: true,
            redact_args: true,
        }
    }

    /// Keeps at most `bytes` bytes per stream (stdout, stderr). The rest is read and discarded
    /// (the child never blocks on a full pipe).
    pub fn max_output(mut self, bytes: usize) -> Self {
        self.max_output = Some(bytes);
        self
    }

    /// Writes these bytes to stdin, then closes it. The safe way to pass secrets (e.g.
    /// `curl --config -`), because every user can read `/proc/<pid>/cmdline`.
    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    /// Does not treat exit != 0 as an error; the caller checks `Output::status` itself (e.g. if
    /// the exit code is an answer).
    pub fn allow_failure(mut self) -> Self {
        self.require_success = false;
        self
    }

    /// Logs the arguments at DEBUG level. Only for command lines that certainly contain no
    /// secrets (tokens, private URLs, passwords).
    pub fn log_args(mut self) -> Self {
        self.redact_args = false;
        self
    }
}

/// Runs `cmd` asynchronously (tokio) and collects stdout and stderr.
///
/// stdout and stderr are always `piped`; stdin is `/dev/null` unless [`RunOpts::stdin`] is
/// set. When the time limit is reached, the process is killed and reaped, and the result is
/// [`ProcError::Timeout`].
pub async fn run(mut cmd: tokio::process::Command, opts: RunOpts) -> Result<Output, ProcError> {
    let program = program_name(cmd.as_std());
    log_start(cmd.as_std(), &program, &opts);
    cmd.process_group(0)
        .stdin(if opts.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|source| {
        tracing::debug!(program = %program, error = %source, "process: failed to start");
        ProcError::Spawn {
            program: program.clone(),
            source,
        }
    })?;

    let mut group = Group::of(&child);
    let cap = opts.max_output.unwrap_or(usize::MAX);
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let input = opts.stdin.clone();

    let io = async {
        let feed = async {
            if let (Some(mut w), Some(data)) = (stdin, input) {
                write_ignoring_broken_pipe(w.write_all(&data).await)?;
                // Close explicitly: `cat`, for example, only ends on EOF.
                drop(w);
            }
            Ok::<(), io::Error>(())
        };
        let (fed, out, err, status) = tokio::join!(
            feed,
            read_capped_async(stdout, cap),
            read_capped_async(stderr, cap),
            child.wait()
        );
        fed?;
        let (stdout, out_cut) = out?;
        let (stderr, err_cut) = err?;
        Ok::<_, io::Error>((status?, stdout, stderr, out_cut || err_cut))
    };

    // Bind the result first: this ends the I/O future (which holds `&mut child`) before the
    // arms below need `child` again.
    let res = tokio::time::timeout(opts.timeout, io).await;
    match res {
        Ok(Ok((status, stdout, stderr, truncated))) => {
            group.0 = None;
            finish(
                &program,
                &opts,
                started,
                truncated,
                Output {
                    status,
                    stdout,
                    stderr,
                },
            )
        }
        Ok(Err(source)) => {
            group.end(&mut child).await;
            Err(ProcError::Io { program, source })
        }
        Err(_elapsed) => {
            group.end(&mut child).await;
            tracing::warn!(
                program = %program,
                timeout_ms = opts.timeout.as_millis() as u64,
                "process: timed out, terminated"
            );
            Err(ProcError::Timeout {
                program,
                after: opts.timeout,
            })
        }
    }
}

/// Fetches a URL with curl: at most `secs` seconds and `max` bytes. HTTP errors only count as
/// failures with `-f` in `args`. Secrets (URL, token) belong in `secret`, which is passed as a
/// curl config over stdin, never on the command line or in the log. Without `secret`,
/// everything is public and may go to the debug log.
pub async fn curl(
    program: impl AsRef<std::ffi::OsStr>,
    args: &[&str],
    secret: Option<String>,
    secs: u64,
    max: usize,
) -> Result<Vec<u8>, ProcError> {
    let mut cmd = tokio::process::Command::new(program);
    // -q first: ignore any .curlrc.
    cmd.args(["-q", "-s", "--max-time", &secs.to_string()])
        .args(["--max-filesize", &max.to_string()]);
    // Some leeway: curl itself reports the time limit and size; `-w` appends a little more.
    let opts = RunOpts::new(Duration::from_secs(secs + 5)).max_output(max + 64);
    let opts = match secret {
        Some(config) => {
            cmd.args(["-K", "-"]);
            opts.stdin(config)
        }
        None => {
            cmd.arg("-S");
            opts.log_args()
        }
    };
    cmd.args(args);
    run(cmd, opts).await.map(|out| out.stdout)
}

/// Maximum length of a line that [`run_streaming`] passes to the caller. Longer lines are cut
/// (the rest up to the end of the line is discarded), so a tool without line breaks does not
/// fill up the memory.
pub const MAX_LINE_BYTES: usize = 4 << 10;

/// Splits a byte stream into lines. Both `\n` and `\r` are separators, because progress
/// output (yt-dlp without `--newline`, ffmpeg statistics) overwrites the line with `\r`.
/// Empty lines are skipped. Every line is at most [`MAX_LINE_BYTES`] long.
#[derive(Default)]
pub struct LineSplitter {
    buf: Vec<u8>,
    overflow: bool,
}

impl LineSplitter {
    /// Takes in `chunk` and calls `emit` for each complete line.
    pub fn feed(&mut self, chunk: &[u8], emit: &mut impl FnMut(&str)) {
        for &b in chunk {
            if b == b'\n' || b == b'\r' {
                self.flush(emit);
            } else if self.buf.len() < MAX_LINE_BYTES {
                self.buf.push(b);
            } else {
                self.overflow = true;
            }
        }
    }

    /// Emits an unfinished last line (no separator at the end of the stream).
    pub fn finish(&mut self, emit: &mut impl FnMut(&str)) {
        self.flush(emit);
    }

    fn flush(&mut self, emit: &mut impl FnMut(&str)) {
        if !self.buf.is_empty() {
            emit(&String::from_utf8_lossy(&self.buf));
        }
        if self.overflow {
            tracing::debug!(max = MAX_LINE_BYTES, "process: overlong line truncated");
        }
        self.buf.clear();
        self.overflow = false;
    }
}

/// Like [`run`], but passes stdout to `on_line` **live, line by line** (progress of yt-dlp and
/// ffmpeg) instead of collecting it. The same rules apply for the timeout, cancellation and
/// exit code; stderr is capped by [`RunOpts::max_output`]. The returned [`Output`] contains
/// stderr; stdout is empty. `on_line` must be fast because it runs in the read path; expensive
/// work belongs behind a channel.
pub async fn run_streaming(
    mut cmd: tokio::process::Command,
    opts: RunOpts,
    mut on_line: impl FnMut(&str),
) -> Result<Output, ProcError> {
    let program = program_name(cmd.as_std());
    log_start(cmd.as_std(), &program, &opts);
    cmd.process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|source| {
        tracing::debug!(program = %program, error = %source, "process: failed to start");
        ProcError::Spawn {
            program: program.clone(),
            source,
        }
    })?;
    let mut group = Group::of(&child);
    let cap = opts.max_output.unwrap_or(usize::MAX);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let io = async {
        let lines = async {
            let Some(mut r) = stdout else {
                return Ok::<(), io::Error>(());
            };
            let mut split = LineSplitter::default();
            let mut chunk = [0u8; 8192];
            loop {
                let n = r.read(&mut chunk).await?;
                if n == 0 {
                    split.finish(&mut on_line);
                    return Ok(());
                }
                split.feed(&chunk[..n], &mut on_line);
            }
        };
        let (read, err, status) = tokio::join!(lines, read_capped_async(stderr, cap), child.wait());
        read?;
        let (stderr, err_cut) = err?;
        Ok::<_, io::Error>((status?, stderr, err_cut))
    };

    let res = tokio::time::timeout(opts.timeout, io).await;
    match res {
        Ok(Ok((status, stderr, truncated))) => {
            group.0 = None;
            finish(
                &program,
                &opts,
                started,
                truncated,
                Output {
                    status,
                    stdout: Vec::new(),
                    stderr,
                },
            )
        }
        Ok(Err(source)) => {
            group.end(&mut child).await;
            Err(ProcError::Io { program, source })
        }
        Err(_elapsed) => {
            group.end(&mut child).await;
            tracing::warn!(
                program = %program,
                timeout_ms = opts.timeout.as_millis() as u64,
                "process: timed out, terminated"
            );
            Err(ProcError::Timeout {
                program,
                after: opts.timeout,
            })
        }
    }
}

// ------------------------------ Helpers ------------------------------------

fn program_name(cmd: &std::process::Command) -> String {
    cmd.get_program().to_string_lossy().into_owned()
}

fn log_start(cmd: &std::process::Command, program: &str, opts: &RunOpts) {
    if !opts.redact_args {
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        tracing::debug!(program = %program, args = ?args, "process: started");
    }
}

/// Common ending: log and evaluate the exit code.
fn finish(
    program: &str,
    opts: &RunOpts,
    started: Instant,
    truncated: bool,
    output: Output,
) -> Result<Output, ProcError> {
    let ms = started.elapsed().as_millis() as u64;
    let code = output.status.code();
    tracing::debug!(program = %program, ms, code = ?code, truncated, "process: finished");
    if opts.require_success && !output.status.success() {
        return Err(ProcError::NonZeroExit {
            program: program.to_string(),
            code,
            stderr_tail: stderr_tail(&output.stderr),
        });
    }
    Ok(output)
}

/// The last [`STDERR_TAIL_BYTES`] of stderr as a trimmed string.
fn stderr_tail(stderr: &[u8]) -> String {
    let start = stderr.len().saturating_sub(STDERR_TAIL_BYTES);
    String::from_utf8_lossy(&stderr[start..]).trim().to_string()
}

/// A child that never reads stdin and has already exited causes `BrokenPipe` on writing. That
/// is not an error of the call.
fn write_ignoring_broken_pipe(res: io::Result<()>) -> io::Result<()> {
    match res {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

async fn read_capped_async<R: AsyncRead + Unpin>(
    r: Option<R>,
    cap: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let Some(mut r) = r else {
        return Ok((Vec::new(), false));
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = r.read(&mut chunk).await?;
        if n == 0 {
            return Ok((buf, truncated));
        }
        truncated |= keep_capped(&mut buf, &chunk[..n], cap);
    }
}

/// Appends as much of `data` as fits under the cap; `true` = truncated.
fn keep_capped(buf: &mut Vec<u8>, data: &[u8], cap: usize) -> bool {
    let room = cap.saturating_sub(buf.len());
    buf.extend_from_slice(&data[..data.len().min(room)]);
    data.len() > room
}

/// Upper limit for a JSON response (real ones are a few KB).
const MAX_JSON_BYTES: usize = 1 << 20;

/// Fetches JSON with `curl`; `None` = unreachable or not JSON.
pub async fn curl_json(args: &[&str]) -> Option<serde_json::Value> {
    let args = [&["-f"], args].concat();
    match curl("curl", &args, None, 15, MAX_JSON_BYTES).await {
        Ok(out) => serde_json::from_slice(&out).ok(),
        Err(e) => {
            tracing::warn!(error = %e, "fetch failed");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", script]);
        c
    }

    /// Checks in `/proc` that the process with this PID no longer exists, not even as a zombie
    /// (which would still have an entry).
    fn pid_gone(pidfile: &std::path::Path) -> bool {
        let pid = std::fs::read_to_string(pidfile).unwrap();
        !std::path::Path::new(&format!("/proc/{}", pid.trim())).exists()
    }

    #[tokio::test]
    async fn true_is_ok() {
        let out = run(
            tokio::process::Command::new("true"),
            RunOpts::new(Duration::from_secs(5)),
        )
        .await
        .unwrap();
        assert!(out.status.success());
    }

    #[tokio::test]
    async fn false_is_non_zero_exit() {
        let err = run(
            tokio::process::Command::new("false"),
            RunOpts::new(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ProcError::NonZeroExit { code: Some(1), .. }),
            "{err:?}"
        );
        assert_eq!(err.program(), "false");
    }

    #[tokio::test]
    async fn allow_failure_returns_output() {
        let out = run(
            sh("echo hi; exit 3"),
            RunOpts::new(Duration::from_secs(5)).allow_failure(),
        )
        .await
        .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stdout, b"hi\n");
    }

    #[tokio::test]
    async fn error_contains_stderr_tail() {
        let err = run(
            sh("echo boom >&2; exit 4"),
            RunOpts::new(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
        match err {
            ProcError::NonZeroExit {
                code, stderr_tail, ..
            } => {
                assert_eq!(code, Some(4));
                assert_eq!(stderr_tail, "boom");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test]
    async fn missing_program_is_spawn() {
        let err = run(
            tokio::process::Command::new("/nonexistent/pidash-does-not-exist"),
            RunOpts::new(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ProcError::Spawn { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn timeout_kills_and_reaps() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        // `exec`: sleep takes over the PID of the shell, so exactly this process must be gone.
        let script = format!("echo $$ > '{}'; exec sleep 5", pidfile.display());
        let t0 = Instant::now();
        let err = run(sh(&script), RunOpts::new(Duration::from_millis(300)))
            .await
            .unwrap_err();
        let took = t0.elapsed();
        assert!(matches!(err, ProcError::Timeout { .. }), "{err:?}");
        assert!(took < Duration::from_millis(1300), "too slow: {took:?}");
        assert!(pid_gone(&pidfile), "process still alive or zombie");
    }

    /// yt-dlp starts itself a second time: on cancellation both end, and the outer one cleans up
    /// first.
    #[tokio::test]
    async fn cancellation_ends_the_whole_group_in_order() {
        for by_timeout in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (pid, left) = (dir.path().join("pid"), dir.path().join("left"));
            let script = format!(
                "touch '{l}'; trap \"rm '{l}'; exit 1\" TERM; sleep 20 & echo $! > '{p}'; wait",
                l = left.display(),
                p = pid.display()
            );
            let limit = if by_timeout { 300 } else { 20_000 };
            let fut = run(sh(&script), RunOpts::new(Duration::from_millis(limit)));
            // Otherwise the caller drops the future.
            let _ = tokio::time::timeout(Duration::from_millis(600), fut).await;
            // TERM_WAIT plus some leeway: busy machines take longer.
            for _ in 0..80 {
                if pid_gone(&pid) && !left.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(
                pid_gone(&pid),
                "inner process still alive (timeout: {by_timeout})"
            );
            assert!(!left.exists(), "not cleaned up (timeout: {by_timeout})");
        }
    }

    #[tokio::test]
    async fn output_cap_truncates_and_runs_to_the_end() {
        // Produce 100 kB, keep only 1000. The child may still end normally (the rest is read and
        // discarded), so the result is Ok and not a timeout.
        let out = run(
            sh("head -c 100000 /dev/zero"),
            RunOpts::new(Duration::from_secs(5)).max_output(1000),
        )
        .await
        .unwrap();
        assert_eq!(out.stdout.len(), 1000);
        assert!(out.status.success());
    }

    #[tokio::test]
    async fn log_args_does_not_change_the_result() {
        let opts = RunOpts::new(Duration::from_secs(5)).log_args();
        let out = run(sh("echo ok"), opts).await.unwrap();
        assert_eq!(out.stdout, b"ok\n");
    }

    #[tokio::test]
    async fn stdin_is_passed_through() {
        let out = run(
            tokio::process::Command::new("cat"),
            RunOpts::new(Duration::from_secs(5)).stdin("secret"),
        )
        .await
        .unwrap();
        assert_eq!(out.stdout, b"secret");
    }

    #[test]
    fn keep_capped_limits() {
        let mut b = Vec::new();
        assert!(!keep_capped(&mut b, b"abc", 5));
        assert!(keep_capped(&mut b, b"defg", 5));
        assert_eq!(b, b"abcde");
        assert!(keep_capped(&mut b, b"x", 5));
        assert_eq!(b, b"abcde");
    }

    #[test]
    fn stderr_tail_cuts_from_the_front() {
        let long = vec![b'a'; STDERR_TAIL_BYTES + 100];
        assert_eq!(stderr_tail(&long).len(), STDERR_TAIL_BYTES);
        assert_eq!(stderr_tail(b"  error \n"), "error");
    }

    // ----------------- run_streaming / LineSplitter -----------------

    fn split_all(chunks: &[&[u8]]) -> Vec<String> {
        let mut out = Vec::new();
        let mut sp = LineSplitter::default();
        for c in chunks {
            sp.feed(c, &mut |l| out.push(l.to_string()));
        }
        sp.finish(&mut |l| out.push(l.to_string()));
        out
    }

    #[test]
    fn splitter_splits_at_newline_and_carriage_return() {
        assert_eq!(
            split_all(&[b"a\nb\r\nc\rd"]),
            ["a", "b", "c", "d"],
            "\\r\\n yields no empty line, a rest without separator comes at the end"
        );
    }

    #[test]
    fn splitter_joins_lines_across_chunks() {
        assert_eq!(
            split_all(&[b"PROG 1", b"0 20\nPROG 2", b"0\n"]),
            ["PROG 10 20", "PROG 20"]
        );
    }

    #[test]
    fn splitter_truncates_overlong_lines() {
        let long = vec![b'x'; MAX_LINE_BYTES + 100];
        let mut input = long.clone();
        input.extend_from_slice(b"\nok\n");
        let lines = split_all(&[&input]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), MAX_LINE_BYTES);
        assert_eq!(lines[1], "ok");
    }

    #[tokio::test]
    async fn streaming_delivers_lines_live_and_stderr_for_errors() {
        let mut seen = Vec::new();
        let out = run_streaming(
            sh("printf 'p 1\\rp 2\\n'; echo broken >&2; exit 3"),
            RunOpts::new(Duration::from_secs(5)).allow_failure(),
            |l| seen.push(l.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(seen, ["p 1", "p 2"]);
        assert_eq!(out.status.code(), Some(3));
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), "broken");
    }

    #[tokio::test]
    async fn streaming_without_allow_failure_reports_stderr_tail() {
        let err = run_streaming(
            sh("echo 'ERROR: Video unavailable' >&2; exit 1"),
            RunOpts::new(Duration::from_secs(5)),
            |_| {},
        )
        .await
        .unwrap_err();
        match err {
            ProcError::NonZeroExit { stderr_tail, .. } => {
                assert!(stderr_tail.contains("Video unavailable"), "{stderr_tail}")
            }
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn streaming_timeout_kills_and_reaps() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let script = format!(
            "echo $$ > '{}'; echo start; exec sleep 5",
            pidfile.display()
        );
        let mut seen = Vec::new();
        let t0 = Instant::now();
        let err = run_streaming(sh(&script), RunOpts::new(Duration::from_millis(300)), |l| {
            seen.push(l.to_string())
        })
        .await
        .unwrap_err();
        assert!(matches!(err, ProcError::Timeout { .. }), "{err:?}");
        assert!(t0.elapsed() < Duration::from_millis(1300));
        assert_eq!(seen, ["start"], "lines before the timeout arrived live");
        assert!(pid_gone(&pidfile), "process still alive or zombie");
    }

    #[tokio::test]
    async fn streaming_start_error_is_spawn() {
        let err = run_streaming(
            tokio::process::Command::new("/nonexistent/pidash-tool"),
            RunOpts::new(Duration::from_secs(1)),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ProcError::Spawn { .. }), "{err:?}");
    }
}
