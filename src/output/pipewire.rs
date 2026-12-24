//! The command line tools of PipeWire and WirePlumber, as far as the sound output needs them:
//! `pw-cli ls Node` lists the outputs, `wpctl` reads and sets their level. `wpctl` takes the number
//! of a node, never its name.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;

use tokio::process::Command;

use super::Level;
use crate::process::{run, RunOpts};

/// WirePlumber's name for the default output.
pub(crate) const DEFAULT_SINK: &str = "@DEFAULT_AUDIO_SINK@";
/// The stand-in WirePlumber creates while there is no output at all.
const NO_SINK: &str = "auto_null";

/// Where the programs come from; `Some` only in tests: scripts in this folder.
#[derive(Clone, Default)]
pub(crate) struct Programs(Option<PathBuf>);

impl Programs {
    #[cfg(test)]
    pub(crate) fn fake(dir: &std::path::Path) -> Self {
        Self(Some(dir.into()))
    }

    pub(crate) fn command(&self, name: &str, args: &[&str]) -> Command {
        let mut cmd = match &self.0 {
            None => Command::new(name),
            Some(dir) => {
                let mut cmd = Command::new("sh");
                cmd.arg(dir.join(name));
                cmd
            }
        };
        cmd.args(args.iter().map(OsStr::new));
        cmd
    }

    /// Output of a short call; `None` if it fails.
    pub(crate) async fn ask(&self, name: &str, args: &[&str]) -> Option<String> {
        let opts = RunOpts::new(Duration::from_secs(5)).max_output(1 << 20);
        let out = run(self.command(name, args), opts).await.ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Every node; `None` = PipeWire does not answer.
    pub(crate) async fn nodes(&self) -> Option<Vec<Node>> {
        Some(nodes(&self.ask("pw-cli", &["ls", "Node"]).await?))
    }

    /// The output WirePlumber plays on by default. `Some(None)` = there is none.
    pub(crate) async fn default_sink(&self) -> Option<Option<Node>> {
        let text = self.ask("wpctl", &["inspect", DEFAULT_SINK]).await?;
        let node = nodes(&text).into_iter().next();
        Some(node.filter(|n| n.name != NO_SINK))
    }

    pub(crate) async fn level(&self, node: &Node) -> Option<Level> {
        level(&self.ask("wpctl", &["get-volume", &node.id]).await?)
    }

    /// Never louder than asked on the way: muting comes first, unmuting last.
    pub(crate) async fn set_level(&self, node: &Node, level: Level) -> bool {
        let volume = format!("{:.2}", f64::from(level.percent.min(100)) / 100.0);
        let volume = ["set-volume", &node.id, &volume];
        let mute = ["set-mute", &node.id, if level.muted { "1" } else { "0" }];
        let steps = match level.muted {
            true => [mute, volume],
            false => [volume, mute],
        };
        for step in steps {
            if self.ask("wpctl", &step).await.is_none() {
                return false;
            }
        }
        true
    }
}

/// A PipeWire node: number (for `wpctl`), name, the serial that no later node gets again, and the
/// name for people.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Node {
    pub id: String,
    pub name: String,
    pub serial: String,
    pub label: String,
}

/// The nodes in the output of `pw-cli ls Node` or `wpctl inspect`.
pub(crate) fn nodes(text: &str) -> Vec<Node> {
    let mut found: Vec<Node> = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches("* ");
        if let Some(rest) = line.strip_prefix("id ") {
            let id = rest.split(',').next().unwrap_or_default().into();
            found.push(Node {
                id,
                ..Node::default()
            });
            continue;
        }
        let (Some(node), Some((key, value))) = (found.last_mut(), line.split_once(" = ")) else {
            continue;
        };
        let value = value.trim_matches('"').to_string();
        match key {
            "node.name" => node.name = value,
            "object.serial" => node.serial = value,
            "node.description" => node.label = value,
            _ => {}
        }
    }
    found.retain(|n| !n.name.is_empty());
    found
}

/// `Volume: 0.43 [MUTED]` from `wpctl get-volume`. For a node that does not exist `wpctl` prints
/// something else and still reports success.
fn level(text: &str) -> Option<Level> {
    let mut words = text.trim().strip_prefix("Volume: ")?.split_whitespace();
    let volume: f64 = words.next()?.parse().ok()?;
    Some(Level {
        percent: (volume * 100.0).round().clamp(0.0, 100.0) as u8,
        muted: words.next() == Some("[MUTED]"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As PipeWire 1.4 and WirePlumber 0.5 print them.
    #[test]
    fn nodes_from_both_tools() {
        let listed = "\tid 29, type PipeWire:Interface:Node/3\n \t\tobject.serial = \"29\"\n \
             \t\tnode.name = \"Dummy-Driver\"\n\
             \tid 42, type PipeWire:Interface:Node/3\n \t\tobject.serial = \"58\"\n \
             \t\tpriority.session = \"1010\"\n \t\tnode.description = \"Blue Box\"\n \
             \t\tnode.name = \"bluez_output.AA_BB_CC_DD_EE_FF.1\"\n \t\tmedia.class = \"Audio/Sink\"\n\
             \tid 52, type PipeWire:Interface:Node/3\n";
        let box_ = Node {
            id: "42".into(),
            name: "bluez_output.AA_BB_CC_DD_EE_FF.1".into(),
            serial: "58".into(),
            label: "Blue Box".into(),
        };
        let all = nodes(listed);
        assert_eq!(all.len(), 2, "a node without a name is none");
        assert_eq!(all[1], box_);
        let inspected = "id 42, type PipeWire:Interface:Node\n    audio.position = \"[FL,FR]\"\n  \
             * node.description = \"Blue Box\"\n  * node.name = \"bluez_output.AA_BB_CC_DD_EE_FF.1\"\n  \
             * object.serial = \"58\"\n";
        assert_eq!(nodes(inspected), [box_]);
    }

    #[test]
    fn levels_as_wpctl_prints_them() {
        let l = |percent, muted| Some(Level { percent, muted });
        assert_eq!(level("Volume: 0.43\n"), l(43, false));
        assert_eq!(level("Volume: 0.43 [MUTED]\n"), l(43, true));
        assert_eq!(level("Volume: 0.00\n"), l(0, false));
        assert_eq!(level("Volume: 1.20\n"), l(100, false), "never above 100");
        assert_eq!(level("Node '9999' not found\n"), None);
        assert_eq!(level(""), None);
    }
}
