//! `/etc/pidash/audio.conf`, read by the same rules as `packaging/libexec/pidash-audio-conf.sh`:
//! the file belongs to root and only root may write it. If the two sides read it differently,
//! nobody or two writers at once might write to the Snapcast FIFO.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::LazyLock;

const PATH: &str = "/etc/pidash/audio.conf";
/// The speaker chosen in the web interface, in the same format. Written by
/// `packaging/libexec/pidash-speaker.sh`.
const CHOSEN: &str = "/var/lib/pidash-speaker/speaker.conf";

#[derive(Debug, Default, PartialEq)]
pub struct AudioConf {
    /// First Bluetooth speaker (`geb-snapclient`) as set by hand, in upper case. Ask
    /// [`first_speaker`] for the one that counts.
    pub bt_mac: Option<String>,
    /// `PIDASH_OUTPUT=direct`: the engine writes to the Snapcast FIFO itself.
    pub direct: bool,
}

/// The state at startup: a change takes effect only after everything involved has restarted.
pub fn conf() -> &'static AudioConf {
    static CONF: LazyLock<AudioConf> = LazyLock::new(|| load(Path::new(PATH), 0));
    &CONF
}

/// The Bluetooth speaker of this device: the one set by hand, else the one chosen in the web
/// interface. Read anew each time, because a choice applies at once.
pub fn first_speaker() -> Option<String> {
    conf()
        .bt_mac
        .clone()
        .or_else(|| chosen(Path::new(CHOSEN), 0))
}

fn chosen(path: &Path, owner: u32) -> Option<String> {
    load(path, owner).bt_mac
}

/// Bluetooth address `AA:BB:CC:DD:EE:FF` in upper case.
pub fn mac(s: &str) -> Option<String> {
    let mut parts = s.split(':');
    let pair = |p: &str| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit());
    ((&mut parts).take(6).filter(|p| pair(p)).count() == 6 && parts.next().is_none())
        .then(|| s.to_ascii_uppercase())
}

fn load(path: &Path, owner: u32) -> AudioConf {
    let trusted = std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.uid() == owner && m.mode() & 0o022 == 0);
    let text = match trusted {
        true => std::fs::read_to_string(path).unwrap_or_default(),
        false => String::new(),
    };
    let mut conf = AudioConf::default();
    // As in the script, the last valid line wins.
    for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
        match (key, value) {
            ("PIDASH_BT_MAC", v) => conf.bt_mac = mac(v).or(conf.bt_mac),
            ("PIDASH_OUTPUT", "direct") => conf.direct = true,
            ("PIDASH_OUTPUT", "pipewire") => conf.direct = false,
            _ => {}
        }
    }
    conf
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    /// The script and the program must read every file the same way.
    #[test]
    fn reads_like_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audio.conf");
        let lib = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/packaging/libexec/pidash-audio-conf.sh"
        );
        let uid = std::fs::metadata(dir.path()).unwrap().uid();
        let (a, b) = ("11:22:33:44:55:66", "aa:bb:cc:dd:ee:ff");
        for (text, mode, want) in [
            (String::new(), 0o644, (None, false)),
            (format!("PIDASH_BT_MAC={a}\n"), 0o644, (Some(a), false)),
            (
                format!("# x\nPIDASH_BT_MAC={a}\nPIDASH_BT_MAC={b}\nPIDASH_OUTPUT=direct"),
                0o644,
                (Some("AA:BB:CC:DD:EE:FF"), true),
            ),
            (
                "PIDASH_OUTPUT=direct\nPIDASH_OUTPUT=pipewire\n".into(),
                0o644,
                (None, false),
            ),
            (
                "PIDASH_OUTPUT=direct\nPIDASH_OUTPUT=\nPIDASH_OUTPUT=Direct\nPIDASH_OUTPUT=x\n"
                    .into(),
                0o644,
                (None, true),
            ),
            (
                "PIDASH_OUTPUT = direct\n PIDASH_OUTPUT=direct\nPIDASH_OUTPUT=\"direct\"\n".into(),
                0o644,
                (None, false),
            ),
            (
                format!("PIDASH_BT_MAC={a}\nPIDASH_BT_MAC={a}:77\nPIDASH_OUTPUT=direct"),
                0o644,
                (Some(a), true),
            ),
            (
                format!("PIDASH_BT_MAC={a}\nPIDASH_OUTPUT=direct"),
                0o664,
                (None, false),
            ),
        ] {
            std::fs::write(&file, &text).unwrap();
            std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
            let c = load(&file, uid);
            assert_eq!((c.bt_mac.as_deref(), c.direct), want, "{text:?}");
            let script = format!(
                ". {lib}; pidash_load_audio_conf {} {uid} 2>/dev/null; \
                 echo \"$PIDASH_BT_MAC|$PIDASH_OUTPUT\"",
                file.display()
            );
            let out = Command::new("sh").args(["-c", &script]).output().unwrap();
            let out = String::from_utf8(out.stdout).unwrap().to_ascii_uppercase();
            let mode = if want.1 { "DIRECT" } else { "PIPEWIRE" };
            let want = format!("{}|{mode}", want.0.unwrap_or(""));
            assert_eq!(out.trim(), want, "script: {text:?}");
        }
        assert_eq!(
            load(&file, uid + 1),
            AudioConf::default(),
            "file of another user"
        );
        assert_eq!(load(&dir.path().join("missing"), uid), AudioConf::default());
    }

    #[test]
    fn addresses() {
        assert_eq!(mac("aa:bb:cc:dd:ee:0f").unwrap(), "AA:BB:CC:DD:EE:0F");
        for bad in [
            "",
            "aa:bb:cc:dd:ee",
            "aa:bb:cc:dd:ee:0f:11",
            "aa:bb:cc:dd:ee:0g",
            "a:abb:cc:dd:ee:0f",
            "aa-bb-cc-dd-ee-0f",
            "aa:bb:cc:dd:ee:0f ",
            "--help",
        ] {
            assert_eq!(mac(bad), None, "{bad:?}");
        }
    }
}
