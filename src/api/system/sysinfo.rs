//! `GET /api/v1/system`: a snapshot of the system resources, with caches, parsing and thin I/O.

use std::future::Future;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::{response::IntoResponse, Json};
use parking_lot::Mutex;

use crate::error::AppError;
use crate::process::{run, RunOpts};
use crate::storage;

// All sources are /proc, /sys and the standard tools `ip`, `hostname` and `rpm`. Each one has its
// own fallback: a failing source must NOT break the response (temp=null, ip="unknown"). Only an
// entirely unreadable /proc yields a 503. Parsing and arithmetic are in functions without I/O.
// Nothing is logged per request, because the page polls every 5 s and the journal is in RAM.

/// System resources (fields in alphabetical order).
#[derive(serde::Serialize)]
struct SystemDto {
    arch: &'static str,
    cores: Option<u32>,
    cpu_model: Option<String>,
    cpu_percent: Option<f64>,
    deployed_at: Option<i64>,
    disk_percent: Option<f64>,
    disk_total_gb: Option<f64>,
    disk_used_gb: Option<f64>,
    hostname: Option<String>,
    ip: String,
    kernel: Option<String>,
    mem_percent: Option<f64>,
    mem_total_mb: Option<f64>,
    mem_used_mb: Option<f64>,
    os: Option<String>,
    temp_celsius: Option<f64>,
    uptime_s: Option<f64>,
    version: &'static str,
}

// ------------------------------ Caches ------------------------------

// The page polls every 5 s, so the response must not wait for processes or measurements:
// - **Static** values (host name, kernel, OS, CPU model, cores) are read ONCE. The install time
//   as well, but its query can fail (rpm is slow right after the start) and is then repeated.
// - **Slowly changing** values (disk space, IP) are cached for [`SLOW_TTL`].
// - **CPU** uses the snapshot of the previous poll as the start of the measurement (see
//   [`CpuSampler`]); only the very first request has to sleep.

/// How long disk space, IP and a failed query stay valid.
const SLOW_TTL: Duration = Duration::from_secs(30);
/// Time limit per external tool (ip/hostname/rpm).
const TOOL_TIMEOUT: Duration = Duration::from_millis(1500);
/// Output limit for the tools; their answers are tiny.
const TOOL_MAX_OUTPUT: usize = 16 * 1024;
/// Minimum distance between two /proc/stat snapshots for a meaningful CPU rate.
const CPU_MIN_GAP: Duration = Duration::from_secs(1);
/// Older snapshots would average over too long a time -> measure again.
const CPU_MAX_AGE: Duration = Duration::from_secs(120);
/// Sampling distance for the very first request (no previous snapshot).
const CPU_FIRST_SAMPLE_GAP: Duration = Duration::from_millis(150);

/// System information that does not change, read once.
struct StaticInfo {
    hostname: Option<String>,
    kernel: Option<String>,
    os: Option<String>,
    cpu_model: Option<String>,
    cores: Option<u32>,
}

/// The static information, read on the first call.
fn static_info() -> &'static StaticInfo {
    static STATIC_INFO: OnceLock<StaticInfo> = OnceLock::new();
    STATIC_INFO.get_or_init(load_static_info)
}

fn load_static_info() -> StaticInfo {
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .as_deref()
        .and_then(parse_os_release);
    let cpu_model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .as_deref()
        .and_then(parse_cpu_model);
    StaticInfo {
        hostname: read_trim_opt("/proc/sys/kernel/hostname"),
        kernel: read_trim_opt("/proc/sys/kernel/osrelease"),
        os,
        cpu_model,
        cores: std::thread::available_parallelism()
            .ok()
            .map(|n| n.get() as u32),
    }
}

/// Last deployment = install time of the pidash RPM (epoch). NOT the mtime, which is
/// SOURCE_DATE_EPOCH because the build is reproducible.
async fn deployed_at() -> Option<i64> {
    static DEPLOYED: Settled<i64> = Settled::new();
    let query = async {
        let time = tool_stdout("rpm", &["-q", "--qf", "%{INSTALLTIME}", "pidash"]).await?;
        time.parse().ok()
    };
    DEPLOYED.get(Instant::now(), query).await
}

/// A value with a timestamp; `get` only returns it while it is younger than `ttl`.
struct TtlCell<T>(Mutex<Option<(Instant, T)>>);

impl<T: Clone> TtlCell<T> {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn get(&self, now: Instant, ttl: Duration) -> Option<T> {
        match &*self.0.lock() {
            Some((at, v)) if now.saturating_duration_since(*at) < ttl => Some(v.clone()),
            _ => None,
        }
    }

    fn put(&self, now: Instant, v: T) {
        *self.0.lock() = Some((now, v));
    }
}

/// A value that stays once it is known. A query without a result is repeated after [`SLOW_TTL`].
struct Settled<T> {
    known: OnceLock<T>,
    failed: TtlCell<()>,
}

impl<T: Clone> Settled<T> {
    const fn new() -> Self {
        Self {
            known: OnceLock::new(),
            failed: TtlCell::new(),
        }
    }

    async fn get(&self, now: Instant, query: impl Future<Output = Option<T>>) -> Option<T> {
        if let Some(v) = self.known.get() {
            return Some(v.clone());
        }
        if self.failed.get(now, SLOW_TTL).is_some() {
            return None;
        }
        let Some(v) = query.await else {
            self.failed.put(now, ());
            return None;
        };
        Some(self.known.get_or_init(|| v).clone())
    }
}

static DISK_CACHE: TtlCell<Option<(f64, f64, f64)>> = TtlCell::new();
static IP_CACHE: TtlCell<String> = TtlCell::new();

/// What the [`CpuSampler`] decides for the current request.
#[derive(Debug, PartialEq)]
enum CpuPlan {
    /// The last value is younger than [`CPU_MIN_GAP`] (e.g. several clients at once): reuse
    /// it, do not measure.
    Reuse(f64),
    /// Use the snapshot of the previous request as the start of the measurement.
    Delta(String),
    /// No usable predecessor: sleep briefly and measure twice.
    Sleep,
}

/// Remembers the /proc/stat snapshot of the last request. The CPU rate is then the average over the
/// poll interval (about 5 s): steadier than a short sample, and without waiting in the request.
#[derive(Default)]
struct CpuSampler {
    prev: Option<(Instant, String)>,
    last: Option<(Instant, f64)>,
}

impl CpuSampler {
    fn plan(&self, now: Instant) -> CpuPlan {
        if let Some((at, v)) = self.last {
            if now.saturating_duration_since(at) < CPU_MIN_GAP {
                return CpuPlan::Reuse(v);
            }
        }
        match &self.prev {
            Some((at, stat)) if now.saturating_duration_since(*at) <= CPU_MAX_AGE => {
                CpuPlan::Delta(stat.clone())
            }
            _ => CpuPlan::Sleep,
        }
    }

    fn record(&mut self, now: Instant, stat: String, cpu: f64) {
        self.prev = Some((now, stat));
        self.last = Some((now, cpu));
    }
}

static CPU_SAMPLER: Mutex<Option<CpuSampler>> = Mutex::new(None);

/// CPU usage in % (`None` if /proc/stat is unreadable).
async fn cpu_percent() -> Option<f64> {
    let stat_now = std::fs::read_to_string("/proc/stat").ok()?;
    let now = Instant::now();
    let plan = CPU_SAMPLER
        .lock()
        .get_or_insert_with(CpuSampler::default)
        .plan(now);
    let (cpu, stat, at) = match plan {
        CpuPlan::Reuse(v) => return Some(v),
        CpuPlan::Delta(prev) => (cpu_from_two(&prev, &stat_now), stat_now, now),
        CpuPlan::Sleep => {
            tokio::time::sleep(CPU_FIRST_SAMPLE_GAP).await;
            let second = std::fs::read_to_string("/proc/stat").ok()?;
            (cpu_from_two(&stat_now, &second), second, Instant::now())
        }
    };
    CPU_SAMPLER
        .lock()
        .get_or_insert_with(CpuSampler::default)
        .record(at, stat, cpu);
    Some(cpu)
}

pub(super) async fn api_system() -> Result<impl IntoResponse, AppError> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok();
    let cpu_percent = cpu_percent().await;

    // 503 only if /proc is entirely unreadable (very unlikely on Linux).
    if cpu_percent.is_none() && meminfo.is_none() {
        return Err(AppError::Unavailable("/proc not readable".into()));
    }

    // None if /proc/meminfo is missing or cannot be parsed.
    let mem = meminfo.as_deref().and_then(mem_from_meminfo);
    let mem_percent = mem.map(|(p, _, _)| p);
    let mem_used_mb = mem.map(|(_, u, _)| u);
    let mem_total_mb = mem.map(|(_, _, t)| t);

    // None if it could not be measured (cached).
    let disk = read_disk().await;
    let disk_percent = disk.map(|(p, _, _)| p);
    let disk_total_gb = disk.map(|(_, t, _)| t);
    let disk_used_gb = disk.map(|(_, _, u)| u);

    let temp_celsius = read_temp();
    let ip = read_ip().await;
    let uptime_s = std::fs::read_to_string("/proc/uptime")
        .ok()
        .as_deref()
        .and_then(parse_uptime)
        .map(round1);
    let st = static_info();

    Ok(Json(SystemDto {
        arch: std::env::consts::ARCH,
        cores: st.cores,
        cpu_model: st.cpu_model.clone(),
        cpu_percent: cpu_percent.map(round1),
        deployed_at: deployed_at().await,
        disk_percent: disk_percent.map(round1),
        disk_total_gb: disk_total_gb.map(round1),
        disk_used_gb: disk_used_gb.map(round1),
        hostname: st.hostname.clone(),
        ip,
        kernel: st.kernel.clone(),
        mem_percent: mem_percent.map(round1),
        mem_total_mb: mem_total_mb.map(round1),
        mem_used_mb: mem_used_mb.map(round1),
        os: st.os.clone(),
        temp_celsius: temp_celsius.map(round1),
        uptime_s,
        version: env!("CARGO_PKG_VERSION"),
    }))
}

/// Runs `program` directly (no shell) through the common runner, with a time and output limit.
/// `None` on error, exit != 0, timeout or empty output; otherwise the trimmed stdout.
async fn tool_stdout(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args);
    let out = run(
        cmd,
        RunOpts::new(TOOL_TIMEOUT)
            .max_output(TOOL_MAX_OUTPUT)
            .log_args(),
    )
    .await
    .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Rounds to one decimal, which is what the page shows.
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Reads and trims a file; None on error or if empty.
fn read_trim_opt(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// PRETTY_NAME from /etc/os-release (e.g. "Debian GNU/Linux 12 (bookworm)").
fn parse_os_release(s: &str) -> Option<String> {
    s.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
}

/// First field of /proc/uptime = uptime in seconds.
fn parse_uptime(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse::<f64>().ok()
}

/// CPU model from /proc/cpuinfo ("model name" on x86, "Model"/"Hardware" on a Raspberry Pi).
fn parse_cpu_model(s: &str) -> Option<String> {
    let find = |keys: &[&str]| {
        s.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            let key = k.trim().to_ascii_lowercase();
            if keys.contains(&key.as_str()) {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
            None
        })
    };
    // "model name" (x86) STRICTLY before the numeric "model", which comes first in
    // /proc/cpuinfo; then "Model" on the Pi; "Hardware" (just the chip) last.
    find(&["model name"])
        .or_else(|| find(&["model"]))
        .or_else(|| find(&["hardware"]))
}

// ------------------------------ Parsing ------------------------------

/// Parses the aggregate line "cpu …" of /proc/stat into (total, idle+iowait). `None` if there is
/// no such line or it has too few fields.
fn parse_cpu_agg(content: &str) -> Option<(f64, f64)> {
    let line = content.lines().find(|l| l.starts_with("cpu "))?;
    let nums: Vec<f64> = line
        .split_whitespace()
        .skip(1) // the leading "cpu"
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    // At least user, nice, system, idle, iowait.
    if nums.len() < 5 {
        return None;
    }
    let total: f64 = nums.iter().sum();
    let idle = nums[3] + nums[4]; // idle + iowait
    Some((total, idle))
}

/// CPU usage in % from two /proc/stat snapshots: busy% = (1 − idle_delta/total_delta)·100, limited
/// to 0..100. Unparsable or no progress -> 0.0 (never a panic, never NaN).
fn cpu_from_two(a: &str, b: &str) -> f64 {
    match (parse_cpu_agg(a), parse_cpu_agg(b)) {
        (Some((ta, ia)), Some((tb, ib))) => {
            let dt = tb - ta;
            let di = ib - ia;
            if dt <= 0.0 {
                return 0.0;
            }
            ((1.0 - di / dt) * 100.0).clamp(0.0, 100.0)
        }
        _ => 0.0,
    }
}

/// Parses the first token of a /proc/meminfo value as kB.
fn parse_kb(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse::<f64>().ok()
}

/// (mem_percent, used_mb, total_mb) from MemTotal and MemAvailable (kB) in /proc/meminfo. `None` if
/// one is missing or MemTotal<=0.
fn mem_from_meminfo(s: &str) -> Option<(f64, f64, f64)> {
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = parse_kb(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = parse_kb(rest);
        }
    }
    let total_kb = total_kb?;
    let avail_kb = avail_kb?;
    if total_kb <= 0.0 {
        return None;
    }
    let used_kb = (total_kb - avail_kb).max(0.0);
    let percent = (used_kb / total_kb * 100.0).clamp(0.0, 100.0);
    Some((percent, used_kb / 1024.0, total_kb / 1024.0))
}

/// (disk_percent, total_gb, used_gb) of a measurement.
fn disk_numbers(d: storage::DiskUsage) -> (f64, f64, f64) {
    const GB: f64 = 1e9; // like media_disk in the app
    let used = d.total_bytes.saturating_sub(d.avail_bytes) as f64;
    (
        100.0 - d.free_percent(),
        d.total_bytes as f64 / GB,
        used / GB,
    )
}

/// Picks the best of the thermal zones (name, type, temp_milli) and returns it in °C. Prefers a zone
/// whose `type` contains "cpu", "soc" or "x86_pkg", then "thermal_zone0", then the first one. Empty
/// list -> `None`.
fn temp_select(zones: &[(String, String, f64)]) -> Option<f64> {
    let chosen = zones
        .iter()
        .find(|(_, ty, _)| {
            let t = ty.to_ascii_lowercase();
            t.contains("cpu") || t.contains("soc") || t.contains("x86_pkg")
        })
        .or_else(|| zones.iter().find(|(name, _, _)| name == "thermal_zone0"))
        .or_else(|| zones.first())?;
    Some(chosen.2 / 1000.0)
}

/// Rough check whether `s` is an IPv4 address (four octets of 0..255).
fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.parse::<u8>().is_ok())
}

/// The source IP from the output of `ip -4 route get …` (the token after `src`).
fn ip_from_route(s: &str) -> Option<String> {
    let mut it = s.split_whitespace();
    while let Some(tok) = it.next() {
        if tok == "src" {
            if let Some(ip) = it.next() {
                if is_ipv4(ip) {
                    return Some(ip.to_string());
                }
            }
        }
    }
    None
}

/// The first IPv4 token in the output of `hostname -I`.
fn ip_from_hostname(s: &str) -> Option<String> {
    s.split_whitespace()
        .find(|t| is_ipv4(t))
        .map(|t| t.to_string())
}

// ------------------------------ I/O ------------------------------

/// Usage of `/` (cached for 30 s); `None` if it cannot be measured.
async fn read_disk() -> Option<(f64, f64, f64)> {
    let now = Instant::now();
    if let Some(cached) = DISK_CACHE.get(now, SLOW_TTL) {
        return cached;
    }
    let disk = storage::measure(Path::new("/")).await.map(disk_numbers);
    DISK_CACHE.put(Instant::now(), disk);
    disk
}

/// Scans /sys/class/thermal/thermal_zone*/ (type and temp) and picks the best zone. `None` without
/// a readable zone.
fn read_temp() -> Option<f64> {
    let mut zones: Vec<(String, String, f64)> = Vec::new();
    let dir = std::fs::read_dir("/sys/class/thermal").ok()?;
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("thermal_zone") {
            continue;
        }
        let path = entry.path();
        let ty = std::fs::read_to_string(path.join("type"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let milli = match std::fs::read_to_string(path.join("temp")) {
            Ok(s) => match s.trim().parse::<f64>() {
                Ok(v) => v,
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        zones.push((name, ty, milli));
    }
    temp_select(&zones)
}

/// The primary LAN IPv4: `ip -4 route get 1.1.1.1` (field `src`), then `hostname -I` (first IPv4
/// token), otherwise "unknown". Cached for 30 s, so a DHCP change shows up after 30 s at most.
async fn read_ip() -> String {
    let now = Instant::now();
    if let Some(ip) = IP_CACHE.get(now, SLOW_TTL) {
        return ip;
    }
    let ip = lookup_ip().await;
    IP_CACHE.put(Instant::now(), ip.clone());
    ip
}

async fn lookup_ip() -> String {
    if let Some(ip) = tool_stdout("ip", &["-4", "route", "get", "1.1.1.1"])
        .await
        .as_deref()
        .and_then(ip_from_route)
    {
        return ip;
    }
    if let Some(ip) = tool_stdout("hostname", &["-I"])
        .await
        .as_deref()
        .and_then(ip_from_hostname)
    {
        return ip;
    }
    "unknown".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    /// The first query can fail; the answer then comes with a later one and stays.
    #[tokio::test]
    async fn a_failed_query_is_repeated_and_an_answer_kept() {
        let value = Settled::new();
        let start = Instant::now();
        let later = start + SLOW_TTL;
        for (at, answer, want) in [
            (start, None, None),
            (start, Some(1), None),
            (later, Some(2), Some(2)),
            (later + SLOW_TTL, Some(3), Some(2)),
        ] {
            assert_eq!(value.get(at, async { answer }).await, want);
        }
    }

    #[test]
    fn cpu_from_two_computes_busy_percent() {
        // a: total=1000, idle+iowait=700+100=800
        // b: total=1200, idle+iowait=750+150=900
        // dt=200, di=100 -> busy=(1-100/200)*100 = 50.0
        // (the "cpu0" line is ignored: parse_cpu_agg only takes the aggregate "cpu ")
        let a = "cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 50 0 50 350 50 0 0 0 0 0\n";
        let b = "cpu  150 0 150 750 150 0 0 0 0 0\ncpu0 75 0 75 375 75 0 0 0 0 0\n";
        assert!((cpu_from_two(a, b) - 50.0).abs() < 1e-9);
    }

    #[test]
    fn cpu_from_two_edge_cases() {
        // No progress (identical) -> 0.0, not NaN.
        let s = "cpu  1 2 3 4 5 0 0 0\n";
        assert_eq!(cpu_from_two(s, s), 0.0);
        // Unparsable -> 0.0.
        assert_eq!(cpu_from_two("nonsense", "cpu  1 2 3 4 5"), 0.0);
        // Counter running backwards (dt<=0) -> 0.0.
        let later = "cpu  1 1 1 1 1\n";
        let earlier = "cpu  2 2 2 2 2\n";
        assert_eq!(cpu_from_two(earlier, later), 0.0);
    }

    #[test]
    fn mem_from_meminfo_computes_used() {
        // Total=4_000_000 kB, Avail=1_000_000 kB -> used=3_000_000 kB = 75%.
        let s = "MemTotal:        4000000 kB\n\
                 MemFree:         500000 kB\n\
                 MemAvailable:    1000000 kB\n\
                 Buffers:         100000 kB\n";
        let (pct, used_mb, total_mb) = mem_from_meminfo(s).unwrap();
        assert!((pct - 75.0).abs() < 1e-9);
        assert!((used_mb - 3_000_000.0 / 1024.0).abs() < 1e-6);
        assert!((total_mb - 4_000_000.0 / 1024.0).abs() < 1e-6);
    }

    #[test]
    fn mem_from_meminfo_missing_fields() {
        assert!(mem_from_meminfo("MemTotal: 4000000 kB\n").is_none());
        assert!(mem_from_meminfo("MemAvailable: 1000000 kB\n").is_none());
        assert!(mem_from_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n").is_none());
    }

    #[test]
    fn used_is_everything_that_is_not_free() {
        let (pct, total, used) = disk_numbers(storage::DiskUsage {
            total_bytes: 100_000_000_000,
            avail_bytes: 25_000_000_000,
        });
        assert_eq!((pct, total, used), (75.0, 100.0, 75.0));
    }

    #[test]
    fn temp_select_prefers_the_cpu_zone() {
        let zones = vec![
            (
                "thermal_zone0".to_string(),
                "gpu-thermal".to_string(),
                50000.0,
            ),
            (
                "thermal_zone1".to_string(),
                "cpu-thermal".to_string(),
                47523.0,
            ),
        ];
        assert!((temp_select(&zones).unwrap() - 47.523).abs() < 1e-9);
    }

    #[test]
    fn temp_select_falls_back_to_zone0_and_none() {
        // No preferred type -> thermal_zone0.
        let zones = vec![
            ("thermal_zone1".to_string(), "pmic".to_string(), 44000.0),
            ("thermal_zone0".to_string(), "unknown".to_string(), 41000.0),
        ];
        assert!((temp_select(&zones).unwrap() - 41.0).abs() < 1e-9);
        // Empty -> None.
        assert!(temp_select(&[]).is_none());
    }

    #[test]
    fn ip_from_route_extracts_src() {
        let s = "1.1.1.1 via 192.168.1.1 dev eth0 src 192.168.1.42 uid 1000 \n    cache \n";
        assert_eq!(ip_from_route(s).as_deref(), Some("192.168.1.42"));
        // No src -> None.
        assert!(ip_from_route("1.1.1.1 dev eth0 \n").is_none());
    }

    #[test]
    fn ip_from_hostname_takes_the_first_ipv4() {
        // IPv6 first, IPv4 after it -> the IPv4 token.
        assert_eq!(
            ip_from_hostname("fe80::1 10.0.0.5 \n").as_deref(),
            Some("10.0.0.5")
        );
        assert_eq!(
            ip_from_hostname("192.168.1.42 2001:db8::1\n").as_deref(),
            Some("192.168.1.42")
        );
        assert!(ip_from_hostname("\n").is_none());
    }

    #[test]
    fn is_ipv4_edge_cases() {
        assert!(is_ipv4("0.0.0.0"));
        assert!(is_ipv4("255.255.255.255"));
        assert!(!is_ipv4("256.0.0.1"));
        assert!(!is_ipv4("1.2.3"));
        assert!(!is_ipv4("1.2.3.4.5"));
        assert!(!is_ipv4("a.b.c.d"));
    }

    #[test]
    fn system_dto_fields_are_in_alphabetical_order() {
        let json = serde_json::to_string(&SystemDto {
            arch: "aarch64",
            cores: Some(4),
            cpu_model: Some("Cortex-A72".into()),
            cpu_percent: Some(12.3),
            deployed_at: Some(1731304564),
            disk_percent: Some(17.0),
            disk_total_gb: Some(116.9),
            disk_used_gb: Some(18.1),
            hostname: Some("pidash".into()),
            ip: "192.168.1.42".into(),
            kernel: Some("6.1.0".into()),
            mem_percent: Some(75.0),
            mem_total_mb: Some(3906.2),
            mem_used_mb: Some(2929.7),
            os: Some("Debian".into()),
            temp_celsius: Some(47.5),
            uptime_s: Some(3600.0),
            version: "0.0.0",
        })
        .unwrap();
        assert_eq!(
            json,
            r#"{"arch":"aarch64","cores":4,"cpu_model":"Cortex-A72","cpu_percent":12.3,"deployed_at":1731304564,"disk_percent":17.0,"disk_total_gb":116.9,"disk_used_gb":18.1,"hostname":"pidash","ip":"192.168.1.42","kernel":"6.1.0","mem_percent":75.0,"mem_total_mb":3906.2,"mem_used_mb":2929.7,"os":"Debian","temp_celsius":47.5,"uptime_s":3600.0,"version":"0.0.0"}"#
        );
        // Missing sources are serialized as `null` (not "0.0"); the IP remains a string.
        let j2 = serde_json::to_string(&SystemDto {
            arch: "aarch64",
            cores: None,
            cpu_model: None,
            cpu_percent: None,
            deployed_at: None,
            disk_percent: None,
            disk_total_gb: None,
            disk_used_gb: None,
            hostname: None,
            ip: "unknown".into(),
            kernel: None,
            mem_percent: None,
            mem_total_mb: None,
            mem_used_mb: None,
            os: None,
            temp_celsius: None,
            uptime_s: None,
            version: "0.0.0",
        })
        .unwrap();
        assert_eq!(
            j2,
            r#"{"arch":"aarch64","cores":null,"cpu_model":null,"cpu_percent":null,"deployed_at":null,"disk_percent":null,"disk_total_gb":null,"disk_used_gb":null,"hostname":null,"ip":"unknown","kernel":null,"mem_percent":null,"mem_total_mb":null,"mem_used_mb":null,"os":null,"temp_celsius":null,"uptime_s":null,"version":"0.0.0"}"#
        );
    }

    #[test]
    fn parse_os_release_pretty_name() {
        let s = "NAME=\"Debian\"\nPRETTY_NAME=\"Debian GNU/Linux 12 (bookworm)\"\nID=debian\n";
        assert_eq!(
            parse_os_release(s).as_deref(),
            Some("Debian GNU/Linux 12 (bookworm)")
        );
        assert!(parse_os_release("ID=debian\n").is_none());
    }

    #[test]
    fn parse_uptime_first_field() {
        assert_eq!(parse_uptime("12345.67 98765.43\n"), Some(12345.67));
        assert!(parse_uptime("\n").is_none());
    }

    #[test]
    fn parse_cpu_model_prefers_model_over_hardware() {
        // x86 has the numeric "model" BEFORE "model name"; the name must win.
        let x86 =
            "processor\t: 0\nmodel\t: 142\nmodel name\t: Intel(R) Core(TM) i5\nflags\t: fpu\n";
        assert_eq!(
            parse_cpu_model(x86).as_deref(),
            Some("Intel(R) Core(TM) i5")
        );
        // On the Pi "Hardware" comes before "Model"; the more useful "Model" must still win.
        let pi = "processor\t: 0\nHardware\t: BCM2835\nModel\t: Raspberry Pi 4 Model B\n";
        assert_eq!(
            parse_cpu_model(pi).as_deref(),
            Some("Raspberry Pi 4 Model B")
        );
        assert!(parse_cpu_model("processor\t: 0\n").is_none());
    }

    // ---------------- Caches ----------------

    #[test]
    fn ttl_cell_returns_only_within_the_ttl() {
        let cell: TtlCell<String> = TtlCell::new();
        let t0 = Instant::now();
        let ttl = Duration::from_secs(30);
        assert_eq!(cell.get(t0, ttl), None);
        cell.put(t0, "10.0.0.5".into());
        assert_eq!(
            cell.get(t0 + Duration::from_secs(29), ttl).as_deref(),
            Some("10.0.0.5")
        );
        assert_eq!(cell.get(t0 + Duration::from_secs(30), ttl), None);
    }

    #[test]
    fn ttl_cell_caches_none_too() {
        // A failed measurement (None) must not be retried on every poll.
        let cell: TtlCell<Option<u8>> = TtlCell::new();
        let t0 = Instant::now();
        cell.put(t0, None);
        assert_eq!(cell.get(t0, Duration::from_secs(30)), Some(None));
    }

    #[test]
    fn cpu_sampler_sleeps_first_then_uses_the_delta() {
        let mut s = CpuSampler::default();
        let t0 = Instant::now();
        assert_eq!(s.plan(t0), CpuPlan::Sleep);
        s.record(t0, "stat0".into(), 12.5);
        // A second client at the same time: reuse the value.
        assert_eq!(
            s.plan(t0 + Duration::from_millis(500)),
            CpuPlan::Reuse(12.5)
        );
        // The next poll after 5 s: delta to the previous snapshot, no sleep.
        assert_eq!(
            s.plan(t0 + Duration::from_secs(5)),
            CpuPlan::Delta("stat0".into())
        );
        // A very old snapshot (the client was away for long): measure again.
        assert_eq!(s.plan(t0 + Duration::from_secs(600)), CpuPlan::Sleep);
    }

    #[tokio::test]
    async fn api_system_second_request_uses_the_caches() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let app = TestApp::new();
        let (status, a) = request(&app.router, Method::GET, "/api/v1/system", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(a["version"].is_string());
        assert!(a["ip"].is_string());
        // The second request gets the static fields from the cache.
        let (status, b) = request(&app.router, Method::GET, "/api/v1/system", None).await;
        assert_eq!(status, StatusCode::OK);
        for k in ["hostname", "kernel", "os", "cpu_model", "cores", "ip"] {
            assert_eq!(a[k], b[k], "{k}");
        }
        assert!(std::ptr::eq(static_info(), static_info()), "read once");
    }

    #[tokio::test]
    async fn system_endpoint_reports_the_version() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let app = TestApp::new();
        let (s, b) = request(&app.router, Method::GET, "/api/v1/system", None).await;
        // /proc is readable on Linux -> 200.
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["version"], env!("CARGO_PKG_VERSION"));
    }
}
