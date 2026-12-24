//! Location of the phone through the relay page (`relay/`). Browsers only give it to pages served
//! over https, which PiDash is not on a home network. The page asks for it and sends the
//! coordinates to the device after `#`, so no server sees them. This is only offered once the
//! published page supports it; this module checks that and sends no data along.

use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::process;

/// Used unless a Google client file names a page of its own.
const PAGE: &str = "https://pidash-connect.pages.dev/";
/// Present in `relay/index.html` since it can provide the location.
const MARK: &str = r#"<meta name="pidash-relay" content="locate">"#;
const MAX_BYTES: usize = 128 * 1024;
const SECS: u64 = 5;

/// Last check: page, result, time.
static LAST: Mutex<Option<(String, bool, Instant)>> = Mutex::const_new(None);

/// A yes holds for long; a no only briefly, as perhaps just the internet was down.
fn keep(ready: bool) -> Duration {
    Duration::from_secs(if ready { 6 * 3600 } else { 300 })
}

/// Address of the page if it can ask for the location. `own`: the one from the client file.
pub(crate) async fn locate(own: Option<String>) -> Option<String> {
    let page = own.unwrap_or_else(|| PAGE.into());
    let mut last = LAST.lock().await;
    if let Some((of, ready, at)) = &*last {
        if *of == page && at.elapsed() < keep(*ready) {
            return ready.then_some(page);
        }
    }
    let html = process::curl("curl", &["-f", &page], None, SECS, MAX_BYTES).await;
    let ready = html.is_ok_and(|b| can_locate(&String::from_utf8_lossy(&b)));
    *last = Some((page.clone(), ready, Instant::now()));
    ready.then_some(page)
}

fn can_locate(html: &str) -> bool {
    html.contains(MARK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_that_supports_it_counts() {
        assert!(can_locate(include_str!("../relay/index.html")));
        assert!(!can_locate("<title>Google – PiDash</title>"));
    }
}
