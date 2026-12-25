//! Current title of a radio station from the stream's ICY metadata.
//!
//! Measured: SRF 1 and 90s90s send `StreamTitle='Artist - Title';` in the stream (`icy-metaint`
//! 16384 and 8192). ffmpeg reports only the first block. 90s90s sends the station name first,
//! and the first song appeared only after ~92 KB of the stream: a new connection every 5 s
//! would use more data than the stream itself. The task therefore reads along on ONE permanent
//! connection (`curl -i -L` with `Icy-MetaData: 1`) while radio is playing (≈ stream bitrate,
//! 16 KB/s) and reports every title change immediately. When the station changes or the user
//! pauses, curl is ended; after a dropped connection it retries after [`RETRY_SECS`] s. Both are
//! checked every [`CHECK_SECS`] s.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::AppState;

/// Check interval for another source and pause.
pub const CHECK_SECS: u64 = 1;
/// Wait after a dropped connection.
const RETRY_SECS: u64 = 10;
/// Upper limit for a header block or the metadata buffer.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Splits header blocks (including redirects) from the body; `None` while the last header block
/// is still incomplete.
fn split_headers(buf: &[u8]) -> Option<(usize, Option<usize>)> {
    // curl -i -L writes one header block per response; the last one belongs to the stream
    // (status 200 / ICY 200).
    let mut pos = 0;
    loop {
        let rest = &buf[pos..];
        let end = rest.windows(4).position(|w| w == b"\r\n\r\n")?;
        let block = String::from_utf8_lossy(&rest[..end]);
        let first = block.lines().next().unwrap_or("");
        let is_redirect = first
            .split_whitespace()
            .nth(1)
            .is_some_and(|c| c.starts_with('3'));
        let metaint = block.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("icy-metaint")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        });
        pos += end + 4;
        if !is_redirect {
            return Some((pos, metaint));
        }
    }
}

/// Value of `StreamTitle='…';` from a metadata block, empty if the station plays no song right now.
/// `None` = the block says nothing about the title.
pub fn parse_stream_title(meta: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(meta);
    let start = s.find("StreamTitle='")? + "StreamTitle='".len();
    let rest = &s[start..];
    let end = rest.find("';").unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

/// All titles from header + body (in order); test oracle for [`IcyReader`].
#[cfg(test)]
pub fn titles(buf: &[u8]) -> Vec<String> {
    let Some((body, Some(metaint))) = split_headers(buf) else {
        return Vec::new();
    };
    if metaint == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut p = body;
    loop {
        p += metaint;
        let Some(&len) = buf.get(p) else { break };
        let n = len as usize * 16;
        p += 1;
        let Some(meta) = buf.get(p..p + n) else { break };
        if n > 0 {
            if let Some(t) = parse_stream_title(meta) {
                out.push(t);
            }
        }
        p += n;
    }
    out
}

/// Is `title` just the station name (90s90s sends it first)?
pub fn is_station_name(title: &str, station: &str) -> bool {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    let (t, st) = (norm(title), norm(station));
    t.is_empty()
        || t == st
        || (st.len() >= 4 && (st.contains(&t) || t.contains(&st)))
        || t.starts_with("90s90s")
}

/// First real song title in `buf` (not a station name).
#[cfg(test)]
pub fn song(buf: &[u8], station: &str) -> Option<String> {
    titles(buf)
        .into_iter()
        .find(|t| !is_station_name(t, station))
}

/// Incremental ICY reader: takes bytes in pieces of any size and returns every complete
/// `StreamTitle`.
#[derive(Default)]
pub struct IcyReader {
    head: Vec<u8>,
    metaint: Option<usize>,
    /// Audio bytes left until the next length byte.
    audio_left: usize,
    /// Expected length of the current metadata block (Some = reading metadata).
    meta_len: Option<usize>,
    meta: Vec<u8>,
    /// Not a metadata stream (`icy-metaint` missing) or header too large.
    pub dead: bool,
}

impl IcyReader {
    pub fn feed(&mut self, mut data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        if self.dead {
            return out;
        }
        if self.metaint.is_none() {
            self.head.extend_from_slice(data);
            match split_headers(&self.head) {
                Some((body, Some(mi))) if mi > 0 => {
                    self.metaint = Some(mi);
                    self.audio_left = mi;
                    let rest = self.head.split_off(body);
                    self.head.clear();
                    return self.feed(&rest);
                }
                Some(_) => {
                    self.dead = true;
                    return out;
                }
                None if self.head.len() > MAX_HEADER_BYTES => {
                    self.dead = true;
                    return out;
                }
                None => return out,
            }
        }
        let mi = self.metaint.unwrap_or(0);
        while !data.is_empty() {
            match self.meta_len {
                None if self.audio_left > 0 => {
                    let n = self.audio_left.min(data.len());
                    self.audio_left -= n;
                    data = &data[n..];
                }
                None => {
                    self.meta_len = Some(data[0] as usize * 16);
                    self.meta.clear();
                    data = &data[1..];
                }
                Some(len) => {
                    let need = len - self.meta.len();
                    let n = need.min(data.len());
                    self.meta.extend_from_slice(&data[..n]);
                    data = &data[n..];
                    if self.meta.len() == len {
                        if len > 0 {
                            if let Some(t) = parse_stream_title(&self.meta) {
                                out.push(t);
                            }
                        }
                        self.meta_len = None;
                        self.audio_left = mi;
                    }
                }
            }
        }
        out
    }
}

/// Reads the stream of `url` until `keep()` returns false or the connection ends; every song
/// title (not a station name) goes to `on_title`.
async fn follow(
    url: &str,
    station: &str,
    keep: impl Fn() -> bool,
    mut on_title: impl FnMut(Option<String>),
) {
    let mut cmd = tokio::process::Command::new("curl");
    cmd.args([
        "-s",
        "-i",
        "-L",
        // Silent line (network gone): reconnect instead of leaving the old title in place.
        "--connect-timeout",
        "10",
        "--speed-limit",
        "1",
        "--speed-time",
        "30",
        "-H",
        "Icy-MetaData: 1",
        "-A",
        "pidash",
        url,
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let Some(mut out) = child.stdout.take() else {
        return;
    };
    let mut reader = IcyReader::default();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if !keep() {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_secs(CHECK_SECS), out.read(&mut chunk))
            .await
        {
            Err(_) => continue, // only the check interval, keep reading
            Ok(Ok(0)) | Ok(Err(_)) => break,
            Ok(Ok(n)) => n,
        };
        for t in reader.feed(&chunk[..n]) {
            on_title((!is_station_name(&t, station)).then_some(t));
        }
        if reader.dead {
            break;
        }
    }
    let _ = child.kill().await;
}

/// The station that plays. None while the user has paused: the engine has hung up then as well, and
/// reading on would cost over a gigabyte a day.
fn on_air(state: &AppState) -> Option<&'static crate::radio::Station> {
    let n = state.now_playing.read();
    let source = (!n.user_paused).then_some(&n.source);
    source.and_then(|s| crate::radio::station(s))
}

/// Background task: while a radio station is playing, reads its titles and stores them in
/// `now_playing.stream_title` (+ `stream_title_for`).
pub async fn run(state: Arc<AppState>) {
    loop {
        let Some(st) = on_air(&state) else {
            {
                let mut n = state.now_playing.write();
                if n.stream_title.is_some() {
                    n.stream_title = None;
                    n.stream_title_for.clear();
                }
            }
            tokio::time::sleep(Duration::from_secs(CHECK_SECS)).await;
            continue;
        };
        let st_state = state.clone();
        let keep = move || on_air(&st_state).is_some_and(|now| now.id == st.id);
        let set_state = state.clone();
        follow(st.url, st.name, keep, move |t| {
            // A station name block means "no song known"; the old title does not stay.
            let mut n = set_state.now_playing.write();
            if n.source == st.id && (n.stream_title != t || n.stream_title_for != st.id) {
                n.stream_title = t;
                n.stream_title_for = st.id.into();
            }
        })
        .await;
        // Dropped connection: wait briefly. Otherwise another station or a pause.
        if on_air(&state).is_some_and(|now| now.id == st.id) {
            tokio::time::sleep(Duration::from_secs(RETRY_SECS)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(headers: &str, metaint: usize, blocks: &[&str]) -> Vec<u8> {
        let mut v = headers.replace('\n', "\r\n").into_bytes();
        for b in blocks {
            v.extend(std::iter::repeat_n(0xAAu8, metaint));
            let mut meta = b.as_bytes().to_vec();
            let n = meta.len().div_ceil(16);
            meta.resize(n * 16, 0);
            v.push(n as u8);
            v.extend(meta);
        }
        v
    }

    const SRF_HDR: &str = "HTTP/1.1 200 OK\nicy-name: SRF 1\nicy-metaint: 32\n\n";

    #[test]
    fn parses_srf1_title_after_first_block() {
        let buf = stream(SRF_HDR, 32, &["StreamTitle='SCORPIONS - WIND OF CHANGE';"]);
        assert_eq!(
            song(&buf, "SRF 1").as_deref(),
            Some("SCORPIONS - WIND OF CHANGE")
        );
    }

    #[test]
    fn skips_station_name_and_follows_redirects() {
        let hdr =
            "HTTP/1.1 302 Found\nLocation: https://x/y\n\nHTTP/1.1 200 OK\nicy-metaint: 16\n\n";
        let buf = stream(
            hdr,
            16,
            &[
                "StreamTitle='90s90s - Radio DAB Simulcast';",
                "",
                "StreamTitle='Bloodhound Gang - Along Comes Mary';",
            ],
        );
        assert_eq!(
            song(&buf, "90s90s · DAB Simulcast").as_deref(),
            Some("Bloodhound Gang - Along Comes Mary")
        );
    }

    #[test]
    fn incomplete_or_missing_metadata_gives_none() {
        assert_eq!(
            song(b"HTTP/1.1 200 OK\r\nicy-metaint: 16\r\n", "SRF 1"),
            None
        );
        assert_eq!(song(b"HTTP/1.1 200 OK\r\n\r\nabc", "SRF 1"), None);
        let buf = stream(SRF_HDR, 32, &["StreamTitle='';"]);
        assert_eq!(song(&buf, "SRF 1"), None);
    }

    /// For the news a station sends an empty title: the song before it is over. A block about
    /// something else says nothing.
    #[test]
    fn an_empty_title_ends_the_song() {
        let song = "StreamTitle='SCORPIONS - WIND OF CHANGE';";
        let buf = stream(SRF_HDR, 32, &[song, "StreamUrl='x';", "StreamTitle='';"]);
        assert_eq!(titles(&buf), ["SCORPIONS - WIND OF CHANGE", ""]);
        assert!(is_station_name("", "SRF 1"), "reported as no song known");
    }

    #[tokio::test]
    async fn a_paused_station_is_not_read() {
        let app = crate::test_support::TestApp::new();
        let on_air = || on_air(&app.state).map(|s| s.id);
        assert_eq!(on_air(), None);
        app.state.now_playing.write().source = "radio:srf1".into();
        assert_eq!(on_air(), Some("radio:srf1"));
        app.state.now_playing.write().user_paused = true;
        assert_eq!(on_air(), None);
    }

    #[test]
    fn incremental_reader_matches_whole_buffer_for_any_chunking() {
        let hdr = "HTTP/2 302 \nlocation: x\n\nHTTP/1.1 200 OK\nicy-metaint: 16\n\n";
        let buf = stream(
            hdr,
            16,
            &[
                "StreamTitle='90s90s - Radio DAB Simulcast';",
                "",
                "StreamTitle='Fastball - The Way';",
            ],
        );
        for size in [1, 2, 3, 7, 16, 17, 64, buf.len()] {
            let mut r = IcyReader::default();
            let got: Vec<String> = buf.chunks(size).flat_map(|c| r.feed(c)).collect();
            assert_eq!(got, titles(&buf), "chunk size {size}");
        }
    }

    #[test]
    fn reader_without_metaint_gives_up() {
        let mut r = IcyReader::default();
        assert!(r
            .feed(b"HTTP/1.1 200 OK\r\ncontent-type: audio/mpeg\r\n\r\nxxxx")
            .is_empty());
        assert!(r.dead);
    }

    /// Real streams (needs network): `cargo test -- --ignored radio_meta`.
    #[tokio::test]
    #[ignore]
    async fn live_streams_deliver_a_song() {
        for id in ["radio:srf1", "radio:90s90s-dab-national"] {
            let st = crate::radio::station(id).unwrap();
            let got = std::sync::Arc::new(parking_lot::Mutex::new(None::<String>));
            let g2 = got.clone();
            let start = std::time::Instant::now();
            let g3 = got.clone();
            follow(
                st.url,
                st.name,
                move || g3.lock().is_none() && start.elapsed() < Duration::from_secs(20),
                move |t| {
                    if t.is_some() {
                        *g2.lock() = t;
                    }
                },
            )
            .await;
            let t = got.lock().clone();
            println!("{id}: {t:?} after {:?}", start.elapsed());
            assert!(t.is_some(), "{id}: no title");
        }
    }

    #[test]
    fn station_name_detection() {
        assert!(is_station_name("SRF 1", "SRF 1"));
        assert!(is_station_name(
            "90s90s - Radio DAB Simulcast",
            "90s90s · DAB Simulcast"
        ));
        assert!(!is_station_name(
            "Real McCoy - Another Night",
            "90s90s · DAB Simulcast"
        ));
        assert!(!is_station_name("SCORPIONS - WIND OF CHANGE", "SRF 1"));
    }
}
