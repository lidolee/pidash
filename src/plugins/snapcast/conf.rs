//! What PiDash reads from snapserver's configuration.

/// Snapcast's default buffer in ms, used when the configuration sets no `buffer`. Source:
/// comments in /etc/snapserver.conf (snapserver 0.35.0): "Buffer [ms] – The end-to-end latency,
/// from capturing a sample on the server until the sample is played-out on the client",
/// `#buffer = 1000`.
pub(super) const DEFAULT_BUFFER_MS: i64 = 1000;

/// `buffer` from the `[stream]` section of a snapserver.conf (ms); if missing,
/// [`DEFAULT_BUFFER_MS`] applies.
pub(super) fn buffer_ms(conf: &str) -> i64 {
    let mut in_stream = false;
    for line in conf.lines().map(str::trim) {
        if line.starts_with('[') {
            in_stream = line == "[stream]";
            continue;
        }
        if !in_stream || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "buffer" {
                if let Ok(n) = v.trim().parse::<i64>() {
                    return n;
                }
            }
        }
    }
    DEFAULT_BUFFER_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_from_the_stream_section_or_the_default() {
        // A configuration without `buffer` -> default 1000.
        let pi = "[http]\ndoc_root = /run/pidash-snapweb\n[tcp-control]\nbind_to_address = 127.0.0.1\n[stream]\nsource = pipe:///run/pidash-snap/fifo?name=default&sampleformat=48000:16:2\n";
        assert_eq!(buffer_ms(pi), 1000);
        assert_eq!(buffer_ms(&format!("{pi}buffer = 1500\n")), 1500);
        assert_eq!(
            buffer_ms("[stream]\n#buffer = 400\n"),
            1000,
            "commented out"
        );
        assert_eq!(
            buffer_ms("[http]\nbuffer = 5\n[stream]\n"),
            1000,
            "wrong section"
        );
    }
}
