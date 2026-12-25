//! Is the device without any network, and how did its Wi-Fi fail? For the first screen, which would
//! otherwise ask for a phone that cannot reach this device, and for the list of problems.

use serde::Serialize;
use std::path::Path;

use crate::i18n;

/// Belongs to `packaging/libexec/pidash-wifi.sh`. systemd makes it when that helper first runs, so
/// it is missing on a device where nothing reads `wifi.txt`.
const HELPER: &str = "/var/lib/pidash-wifi";

/// The results that say something about being offline; the texts have a sentence for each.
const REASONS: [&str; 10] = [
    "connecting",
    "incomplete",
    "bad_name",
    "bad_password",
    "wrong_password",
    "not_found",
    "no_address",
    "no_device",
    "not_saved",
    "failed",
];

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Offline {
    /// Why the Wi-Fi from `wifi.txt` does not work; `None` if nobody has set one up.
    reason: Option<&'static str>,
    /// The name of that Wi-Fi.
    wifi: String,
    /// Whether this device reads `wifi.txt` at all.
    pub(crate) wifi_file: bool,
}

/// `None`: there is a network.
pub(crate) fn now() -> Option<Offline> {
    // If the kernel does not say, do not claim that there is none.
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    judge(&routes, helper_state(Path::new(HELPER)).as_deref())
}

/// Follows the network while PiDash runs. The helper only writes when it starts with the device: once
/// the Wi-Fi has worked in spite of its result, that is not why the network is gone later.
#[derive(Default)]
pub(crate) struct Watch {
    /// What the helper said while the Wi-Fi worked.
    refuted: Option<String>,
}

impl Watch {
    /// Like [`now`], without a reason that no longer holds.
    pub(crate) fn now(&mut self) -> Option<Offline> {
        let routes = std::fs::read_to_string("/proc/net/route").ok()?;
        self.judge(&routes, helper_state(Path::new(HELPER)))
    }

    fn judge(&mut self, routes: &str, helper: Option<String>) -> Option<Offline> {
        if on_wifi(routes) {
            self.refuted = helper;
            return None;
        }
        let mut offline = judge(routes, helper.as_deref())?;
        if self.refuted == helper {
            offline.reason = None;
        }
        Some(offline)
    }
}

/// Why the network there is does not come from `wifi.txt`, although it was filled in for this start of
/// the device. After the next one nobody has to hear any more why they took a cable.
pub(crate) fn unused_wifi() -> Option<String> {
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    judge_unused(&routes, &helper_state(Path::new(HELPER))?, boot.trim())?.why()
}

impl Offline {
    /// From what [`helper_state`] returns.
    pub(crate) fn of_helper(state: Option<&str>) -> Self {
        let mut lines = state.unwrap_or_default().lines();
        let word = lines.next().unwrap_or_default();
        Self {
            reason: REASONS.into_iter().find(|r| *r == word),
            wifi: lines.next().unwrap_or_default().into(),
            wifi_file: state.is_some(),
        }
    }

    /// The reason as an English sentence of the server.
    pub(crate) fn why(&self) -> Option<String> {
        let text = i18n::server_text("en", &format!("wifi.{}", self.reason?));
        Some(text.replace("{wifi}", &self.wifi))
    }
}

/// One line each: the result of the helper, the name of the network and the start of the device;
/// empty as long as nobody has filled in `wifi.txt`. `None`: the helper does not run here.
fn helper_state(dir: &Path) -> Option<String> {
    let state = || std::fs::read_to_string(dir.join("state")).unwrap_or_default();
    dir.is_dir().then(state)
}

/// The devices with a network. Every address brings a route, also without a way to the internet. The
/// first line names the columns.
fn networks(routes: &str) -> impl Iterator<Item = &str> {
    let lines = routes.lines().skip(1);
    lines.filter_map(|l| l.split_whitespace().next())
}

fn on_wifi(routes: &str) -> bool {
    networks(routes).any(|device| device.starts_with("wl"))
}

fn judge(routes: &str, helper: Option<&str>) -> Option<Offline> {
    networks(routes)
        .next()
        .is_none()
        .then(|| Offline::of_helper(helper))
}

/// `boot`: the start of the device that is running.
fn judge_unused(routes: &str, helper: &str, boot: &str) -> Option<Offline> {
    networks(routes).next()?;
    if helper.lines().nth(2) != Some(boot) {
        return None;
    }
    let told = Offline::of_helper(Some(helper));
    let counts = match told.reason? {
        // Refused before it was tried: a Wi-Fi from before goes on working.
        "incomplete" | "bad_name" | "bad_password" | "not_saved" => true,
        "connecting" | "no_device" => false,
        // NetworkManager goes on trying, so it may have worked since.
        _ => !on_wifi(routes),
    };
    counts.then_some(told)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n";

    #[test]
    fn any_route_is_a_network_even_without_a_router() {
        let lan = format!("{HEAD}eth0\t0000A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n");
        assert_eq!(judge(&lan, Some("wrong_password\nHome\n")), None);
        assert!(judge(HEAD, Some("")).is_some());
    }

    #[test]
    fn the_reason_is_the_one_of_the_wifi_helper() {
        let offline = |wifi| judge(HEAD, Some(wifi)).map(|o| (o.reason, o.wifi)).unwrap();
        assert_eq!(offline(""), (None, String::new()));
        assert_eq!(
            offline("wrong_password\nCafé Müller\n"),
            (Some("wrong_password"), "Café Müller".into())
        );
        // It worked once; that does not explain why there is no network now.
        assert_eq!(offline("connected\nHome\n"), (None, "Home".into()));
        assert_eq!(offline("<b>\n"), (None, String::new()));
    }

    /// The app can be reached, so it says why it is not over the Wi-Fi of `wifi.txt`.
    #[test]
    fn a_wifi_that_is_not_used_is_named_until_the_next_start() {
        let route = |device: &str| format!("{HEAD}{device}\t0000A8C0\t00000000\t0001\n");
        let (cable, wifi) = (route("eth0"), route("wlan0"));
        let why = |routes: &str, state: &str| {
            let state = format!("{state}\nHome\nthis-boot\n");
            judge_unused(routes, &state, "this-boot").and_then(|o| o.reason)
        };
        assert_eq!(why(&cable, "wrong_password"), Some("wrong_password"));
        assert_eq!(why(&wifi, "not_found"), None, "it worked later");
        let refused = Some("bad_password");
        assert_eq!(why(&wifi, "bad_password"), refused, "still the old one");
        assert_eq!(why(&wifi, "not_saved"), Some("not_saved"));
        for fine in ["connected", "connecting", "no_device"] {
            assert_eq!(why(&cable, fine), None, "{fine}");
        }
        assert_eq!(why(HEAD, "wrong_password"), None, "no network at all");
        for earlier in [
            "wrong_password\nHome\nother-boot\n",
            "wrong_password\nHome\n",
            "",
        ] {
            assert_eq!(judge_unused(&cable, earlier, "this-boot"), None);
        }
    }

    /// The router was still off when the device started, or the new password was too short and the old
    /// Wi-Fi went on. Months later the router breaks.
    #[test]
    fn a_wifi_that_worked_since_refutes_the_reason() {
        let wifi = format!("{HEAD}wlan0\t0000A8C0\t00000000\t0001\n");
        let cable = format!("{HEAD}eth0\t0000A8C0\t00000000\t0001\n");
        let state = |word: &str| Some(format!("{word}\nHome\nthis-boot\n"));
        let mut watch = Watch::default();
        let mut reason = |routes: &str, word| watch.judge(routes, state(word)).map(|o| o.reason);
        assert_eq!(reason(HEAD, "not_found"), Some(Some("not_found")));
        assert_eq!(reason(&cable, "not_found"), None);
        assert_eq!(reason(HEAD, "not_found"), Some(Some("not_found")));
        assert_eq!(reason(&wifi, "not_found"), None);
        assert_eq!(reason(HEAD, "not_found"), Some(None));
        // The former Wi-Fi still worked while the helper tried the new one.
        assert_eq!(reason(&wifi, "connecting"), None);
        let wrong = Some(Some("wrong_password"));
        assert_eq!(reason(HEAD, "wrong_password"), wrong);
    }

    /// Where nothing reads `wifi.txt`, the screen must not send the owner to it.
    #[test]
    fn the_file_is_only_offered_where_the_helper_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let offered = |dir: &Path| judge(HEAD, helper_state(dir).as_deref()).unwrap();
        assert!(!offered(&dir.join("missing")).wifi_file);
        assert!(offered(dir).wifi_file, "nothing filled in yet");
        std::fs::write(dir.join("state"), "not_found\nHome\n").unwrap();
        assert_eq!(offered(dir).reason, Some("not_found"));
        assert!(offered(dir).wifi_file);
    }

    #[test]
    fn every_reason_is_a_sentence_that_can_be_translated() {
        for reason in REASONS {
            let state = format!("{reason}\nCafé Müller\n");
            let why = judge(HEAD, Some(&state)).unwrap().why().unwrap();
            let found = i18n::find(&why).unwrap();
            assert_eq!(found["code"], format!("wifi.{reason}"), "{why}");
        }
        assert_eq!(judge(HEAD, Some("")).unwrap().why(), None);
    }

    /// Both sides must use the same words, and the texts need a sentence for each.
    #[test]
    fn helper_and_texts_know_every_reason() {
        let helper = include_str!("../packaging/libexec/pidash-wifi.sh");
        assert!(helper.contains(&format!("\nSTATE={HELPER}/state\n")));
        let unit = include_str!("../packaging/systemd/system/pidash-wifi.service");
        let name = HELPER.strip_prefix("/var/lib/").unwrap();
        assert!(unit.contains(&format!("\nStateDirectory={name}\n")));
        let texts = [
            include_str!("../web/settings/js/i18n/en.js"),
            include_str!("../web/settings/js/i18n/de.js"),
            include_str!("../web/settings/js/i18n/it.js"),
        ];
        for text in texts.map(i18n::parse) {
            let known = text["server"]["wifi"].as_object().unwrap();
            assert_eq!(known.len(), REASONS.len());
            for reason in REASONS {
                assert!(known.contains_key(reason), "{reason}");
                assert!(helper.contains(reason), "{reason}");
            }
        }
    }
}
