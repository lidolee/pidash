//! The Bluetooth service of the system (BlueZ), as far as connecting a speaker needs it. Asked
//! through `busctl`, whose JSON keeps a name that a stranger has chosen apart from everything
//! else; only the search runs in `bluetoothctl`, because BlueZ ends a search together with the
//! program that asked for it. The unprivileged service may do all of this: BlueZ serves every
//! user of the device.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::audio::mac;
use crate::output::pipewire::Programs;
use crate::process::{run, ProcError, RunOpts};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
/// Profile "Audio Sink": plays what it is sent.
const AUDIO_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";
const SHORT: Duration = Duration::from_secs(5);
/// BlueZ itself gives up on a device that does not answer after about 20 s.
const PATIENT: Duration = Duration::from_secs(40);
/// The names of a house full of devices.
const MAX_ANSWER: usize = 1 << 20;
const MAX_NAME: usize = 60;

pub(super) struct Bluez(Programs);

#[derive(Debug, Default, PartialEq)]
pub(super) struct Adapter {
    path: String,
    pub powered: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Device {
    path: String,
    /// In upper case.
    pub address: String,
    /// `None` until the device has told it.
    pub name: Option<String>,
    pub speaker: bool,
    pub paired: bool,
    pub connected: bool,
    /// Heard in the running search, or connected (then it no longer answers a search).
    pub here: bool,
}

/// What BlueZ knows at this moment.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Known {
    pub adapter: Option<Adapter>,
    pub devices: Vec<Device>,
}

impl Known {
    pub(super) fn device(&self, address: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.address == address)
    }
}

impl Bluez {
    pub(super) fn new(programs: Programs) -> Self {
        Self(programs)
    }

    /// `None`: there is no Bluetooth service, or it does not answer.
    pub(super) async fn known(&self) -> Option<Known> {
        let args = [
            "--json=short",
            "call",
            SERVICE,
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
        ];
        match self.busctl(&args, SHORT).await {
            Ok(json) => parse(&json),
            Err(e) => {
                tracing::debug!(error = %e, "Bluetooth service does not answer");
                None
            }
        }
    }

    pub(super) async fn switch_on(&self, adapter: &Adapter) -> bool {
        self.set(&adapter.path, ADAPTER, "Powered").await
    }

    /// Searches until `limit` or until this future is dropped.
    pub(super) async fn search(&self, limit: Duration) {
        let secs = limit.as_secs().to_string();
        let cmd = self
            .0
            .command("bluetoothctl", &["--timeout", &secs, "scan", "bredr"]);
        let opts = RunOpts::new(limit + SHORT).max_output(4096);
        if let Err(e) = run(cmd, opts).await {
            tracing::warn!(error = %e, "Bluetooth search ended");
        }
    }

    /// Without an agent BlueZ pairs like a device without screen and keys, which is how speakers
    /// pair: nobody has to confirm anything.
    pub(super) async fn pair(&self, d: &Device) -> bool {
        self.order(&[&d.path, DEVICE, "Pair"], PATIENT).await
    }

    /// From now on the speaker may also connect by itself, for example when it is switched on.
    pub(super) async fn trust(&self, d: &Device) -> bool {
        self.set(&d.path, DEVICE, "Trusted").await
    }

    pub(super) async fn connect(&self, d: &Device) -> bool {
        self.order(&[&d.path, DEVICE, "Connect"], PATIENT).await
    }

    /// The device stays paired.
    pub(super) async fn disconnect(&self, d: &Device) -> bool {
        self.order(&[&d.path, DEVICE, "Disconnect"], SHORT).await
    }

    /// Disconnects the device and forgets its keys.
    pub(super) async fn forget(&self, d: &Device) -> bool {
        // The adapter is the parent in the tree of BlueZ.
        let adapter = d.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        self.order(&[adapter, ADAPTER, "RemoveDevice", "o", &d.path], SHORT)
            .await
    }

    async fn set(&self, path: &str, interface: &str, property: &str) -> bool {
        let args = [
            "set-property",
            SERVICE,
            path,
            interface,
            property,
            "b",
            "true",
        ];
        said(property, self.busctl(&args, SHORT).await)
    }

    /// `what`: object, interface, method and its arguments.
    async fn order(&self, what: &[&str], limit: Duration) -> bool {
        // Without this busctl waits 25 s for the answer, less than a slow speaker takes.
        let timeout = format!("--timeout={}", limit.as_secs());
        let args = [&[timeout.as_str(), "call", SERVICE], what].concat();
        said(what[2], self.busctl(&args, limit + SHORT).await)
    }

    async fn busctl(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>, ProcError> {
        let cmd = self.0.command("busctl", &[&["--system"], args].concat());
        let opts = RunOpts::new(limit).max_output(MAX_ANSWER);
        run(cmd, opts).await.map(|out| out.stdout)
    }
}

/// The reason of a refusal goes to the journal: BlueZ names it for technicians only.
fn said(what: &str, answer: Result<Vec<u8>, ProcError>) -> bool {
    if let Err(e) = &answer {
        tracing::warn!(error = %e, "Bluetooth: {what} failed");
    }
    answer.is_ok()
}

/// A value in the JSON of `busctl`: `{"type": "s", "data": …}`.
#[derive(Deserialize)]
struct Typed {
    data: Value,
}

type Properties = BTreeMap<String, Typed>;

#[derive(Deserialize)]
struct Answer {
    /// The one return value: object → interface → property.
    data: (BTreeMap<String, BTreeMap<String, Properties>>,),
}

fn parse(json: &[u8]) -> Option<Known> {
    let answer: Answer = serde_json::from_slice(json).ok()?;
    let mut known = Known::default();
    for (path, interfaces) in answer.data.0 {
        if let (None, Some(p)) = (&known.adapter, interfaces.get(ADAPTER)) {
            let powered = yes(p, "Powered");
            let path = path.clone();
            known.adapter = Some(Adapter { path, powered });
        }
        let device = interfaces.get(DEVICE).and_then(|p| device(path, p));
        known.devices.extend(device);
    }
    Some(known)
}

fn yes(p: &Properties, key: &str) -> bool {
    p.get(key).is_some_and(|v| v.data == true)
}

fn text<'a>(p: &'a Properties, key: &str) -> Option<&'a str> {
    p.get(key)?.data.as_str()
}

fn device(path: String, p: &Properties) -> Option<Device> {
    let connected = yes(p, "Connected");
    Some(Device {
        path,
        address: mac(text(p, "Address")?)?,
        name: text(p, "Name").and_then(readable),
        speaker: plays(p),
        paired: yes(p, "Paired"),
        connected,
        here: connected || p.contains_key("RSSI"),
    })
}

/// Is it something that plays sound? Before pairing only the kind of the device is known
/// (`Icon`, from its class), afterwards also its profiles.
fn plays(p: &Properties) -> bool {
    let kind = text(p, "Icon").unwrap_or_default();
    let profiles = p.get("UUIDs").and_then(|v| v.data.as_array());
    ["audio-card", "audio-headset", "audio-headphones"].contains(&kind)
        || profiles.is_some_and(|all| all.iter().any(|u| u == AUDIO_SINK))
}

/// A name as anyone nearby can choose it: without control characters and marks that reverse the
/// text around it, and not endless.
fn readable(name: &str) -> Option<String> {
    let turns = |c: char| matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let kept = name.chars().filter(|c| !c.is_control() && !turns(*c));
    let kept: String = kept.take(MAX_NAME).collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn typed(p: Value) -> Value {
        let p = p.as_object().unwrap().iter();
        p.map(|(k, v)| (k.clone(), json!({"type": "x", "data": v})))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    fn known(objects: &[(&str, &str, Value)]) -> Known {
        let all: serde_json::Map<_, _> = objects
            .iter()
            .map(|(path, interface, p)| (path.to_string(), json!({*interface: typed(p.clone())})))
            .collect();
        let json = json!({"type": "a{oa{sa{sv}}}", "data": [all]});
        parse(json.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn devices_and_the_adapter_are_read() {
        let k = known(&[
            ("/org/bluez", "org.bluez.AgentManager1", json!({})),
            ("/org/bluez/hci0", ADAPTER, json!({"Powered": true})),
            ("/org/bluez/hci1", ADAPTER, json!({"Powered": false})),
            (
                "/org/bluez/hci0/dev_1",
                DEVICE,
                json!({"Address": "aa:bb:cc:dd:ee:ff", "Name": "Box", "Icon": "audio-card",
                       "Paired": false, "Connected": false, "RSSI": -50}),
            ),
            (
                "/org/bluez/hci0/dev_2",
                DEVICE,
                json!({"Address": "11:22:33:44:55:66", "Alias": "11-22-33-44-55-66",
                       "UUIDs": ["x", AUDIO_SINK], "Paired": true, "Connected": true}),
            ),
        ]);
        let adapter = k.adapter.as_ref().unwrap();
        assert_eq!(
            (adapter.path.as_str(), adapter.powered),
            ("/org/bluez/hci0", true)
        );
        let seen = k.device("AA:BB:CC:DD:EE:FF").unwrap();
        assert!(seen.speaker && seen.here && !seen.paired && !seen.connected);
        assert_eq!(seen.name.as_deref(), Some("Box"));
        let old = k.device("11:22:33:44:55:66").unwrap();
        assert!(old.speaker && old.here && old.paired && old.connected);
        assert_eq!(old.name, None, "the alias is only the address again");
    }

    #[test]
    fn only_what_plays_sound_is_a_speaker_and_a_strange_address_is_no_device() {
        for (kind, want) in [
            ("audio-card", true),
            ("audio-headset", true),
            ("audio-headphones", true),
            ("phone", false),
            ("input-keyboard", false),
            ("audio-input-microphone", false),
        ] {
            let p = json!({"Address": "11:22:33:44:55:66", "Icon": kind});
            let k = known(&[("/a/b", DEVICE, p)]);
            assert_eq!(k.devices[0].speaker, want, "{kind}");
            assert!(!k.devices[0].here, "remembered, but not heard");
        }
        for address in [json!("11:22:33:44:55:66 --x"), json!(7), json!("")] {
            let p = json!({"Address": address});
            assert!(known(&[("/a/b", DEVICE, p)]).devices.is_empty());
        }
    }

    /// Anyone in the street can give a device any name.
    #[test]
    fn a_name_is_only_text() {
        for (name, want) in [
            ("  Kitchen \n", Some("Kitchen")),
            ("a\u{0}b\u{1b}[31m\nPaired: yes", Some("ab[31mPaired: yes")),
            ("\u{202e}xob\u{2066}", Some("xob")),
            ("<b>&\"'", Some("<b>&\"'")),
            ("مكبر", Some("مكبر")),
            ("\t\n", None),
        ] {
            assert_eq!(readable(name).as_deref(), want, "{name:?}");
        }
        assert_eq!(
            readable(&"ü".repeat(300)).unwrap().chars().count(),
            MAX_NAME
        );
    }

    #[test]
    fn an_answer_that_is_none_is_no_bluetooth() {
        for text in ["", "{}", "[]", r#"{"type":"s","data":["x"]}"#] {
            assert_eq!(parse(text.as_bytes()), None, "{text}");
        }
        let empty = parse(br#"{"type":"a{oa{sa{sv}}}","data":[{}]}"#);
        assert_eq!(empty, Some(Known::default()));
    }
}
