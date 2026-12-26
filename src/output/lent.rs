//! An output that plays for a while at a level that is not its own, and gets its own back.
//!
//! While the Bluetooth speaker of the device is away, another output stands in for it and follows
//! the volume of PiDash (`src/plugins/snapcast/standin.rs`). Nobody else sets the level of that
//! output, so what it had before is remembered here, in the database, and given back by whoever
//! notices first that it no longer stands in: the plugin, or the local speaker at the start after
//! the plugin was switched off. Without that it could stay muted for good.

use super::pipewire::{Node, Programs};
use super::Level;
use crate::db::{self, Db};

/// kv: `<percent> <0|1> <name of the node>`, empty = nothing is lent.
const KV: &str = "output_lent";

/// The output whose own level is remembered, by the name of its node, and that level.
fn stored(db: &Db) -> Option<(String, Level)> {
    let text = db::kv_get(db, KV)?;
    let mut parts = text.splitn(3, ' ');
    let percent = parts.next()?.parse::<u8>().ok()?.min(100);
    let muted = parts.next()? == "1";
    let name = parts.next().filter(|n| !n.is_empty())?;
    Some((name.to_string(), Level { percent, muted }))
}

/// Name of the node whose own level is remembered.
pub(crate) fn output(db: &Db) -> Option<String> {
    stored(db).map(|(name, _)| name)
}

/// Before `node` gets a level that is not its own: remembers the one it has, unless that is
/// remembered already. `false`: its level cannot be read, so it must not be changed.
pub(crate) async fn remember(programs: &Programs, db: &Db, node: &Node) -> bool {
    if stored(db).is_some_and(|(name, _)| name == node.name) {
        return true;
    }
    let Some(own) = programs.level(node).await else {
        return false;
    };
    let text = format!("{} {} {}", own.percent, u8::from(own.muted), node.name);
    db::try_kv_set(db, KV, &text).is_ok()
}

/// Gives the remembered output its own level back. `false`: it is still owed, because the output
/// is not there or does not take it.
pub(crate) async fn give_back(programs: &Programs, db: &Db) -> bool {
    let Some((name, own)) = stored(db) else {
        return true;
    };
    let nodes = programs.nodes().await.unwrap_or_default();
    let Some(node) = nodes.into_iter().find(|n| n.name == name) else {
        return false;
    };
    if !programs.set_level(&node, own).await {
        return false;
    }
    tracing::info!(output = %node.label, level = ?own, "output: its own level again");
    db::kv_set(db, KV, "");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::local::tests::Fake;

    const TV: &str = "alsa_output.hdmi";

    async fn node(fake: &Fake, name: &str) -> Node {
        let nodes = fake.programs().nodes().await.unwrap();
        nodes.into_iter().find(|n| n.name == name).unwrap()
    }

    fn kept(db: &Db) -> String {
        db::kv_get(db, KV).unwrap_or_default()
    }

    /// The level from before the first change is kept, however often it is asked for, and given
    /// back once.
    #[tokio::test]
    async fn the_own_level_is_remembered_once_and_given_back() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        let programs = fake.programs();
        assert!(give_back(&programs, &db).await, "nothing is lent");
        fake.nodes(&[(48, 51, TV, "Volume: 0.90 [MUTED]")]);
        let tv = node(&fake, TV).await;
        assert!(remember(&programs, &db, &tv).await);
        assert_eq!(kept(&db), "90 1 alsa_output.hdmi");
        // It plays at another level meanwhile: that one is not its own.
        fake.nodes(&[(48, 51, TV, "Volume: 0.41")]);
        assert!(remember(&programs, &db, &tv).await);
        assert_eq!(kept(&db), "90 1 alsa_output.hdmi");
        assert!(give_back(&programs, &db).await);
        assert_eq!(fake.log(), "mute 48 1, volume 48 0.90");
        assert_eq!(kept(&db), "");
        assert!(give_back(&programs, &db).await);
        assert_eq!(fake.log(), "", "only once");
    }

    /// Another output takes the place of the remembered one: its level is the one kept now.
    #[tokio::test]
    async fn another_output_replaces_the_remembered_one() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        let programs = fake.programs();
        fake.nodes(&[
            (48, 51, TV, "Volume: 0.90"),
            (50, 60, "alsa_output.usb", "Volume: 0.30"),
        ]);
        assert!(remember(&programs, &db, &node(&fake, TV).await).await);
        assert!(remember(&programs, &db, &node(&fake, "alsa_output.usb").await).await);
        assert_eq!(kept(&db), "30 0 alsa_output.usb");
    }

    /// An output whose level cannot be read is not remembered, and so not changed either.
    #[tokio::test]
    async fn without_its_level_nothing_is_remembered() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(48, 51, TV, "Volume: 0.90")]);
        let tv = node(&fake, TV).await;
        fake.silent();
        assert!(!remember(&fake.programs(), &db, &tv).await);
        assert_eq!(kept(&db), "");
    }

    /// The level stays owed while the output is away, PipeWire is silent or the output does not
    /// take it, and is given back after that.
    #[tokio::test]
    async fn a_level_that_cannot_be_given_back_stays_owed() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        let programs = fake.programs();
        db::kv_set(&db, KV, "90 0 alsa_output.hdmi");
        fake.silent();
        assert!(!give_back(&programs, &db).await, "PipeWire is silent");
        fake.nodes(&[(50, 60, "alsa_output.usb", "Volume: 0.30")]);
        assert!(!give_back(&programs, &db).await, "the output is away");
        fake.nodes(&[(48, 51, TV, "Volume: 0.41 [MUTED]")]);
        fake.stuck(true);
        assert!(
            !give_back(&programs, &db).await,
            "it does not take the level"
        );
        assert_eq!(kept(&db), "90 0 alsa_output.hdmi");
        fake.stuck(false);
        assert!(give_back(&programs, &db).await);
        assert_eq!(fake.log(), "volume 48 0.90, mute 48 0");
    }

    /// What is stored is read strictly: anything else counts as nothing lent.
    #[test]
    fn a_broken_note_is_nothing() {
        let db = db::open_in_memory();
        for text in ["", "90", "90 1", "90 1 ", "x 1 tv", "300 0 tv"] {
            db::kv_set(&db, KV, text);
            assert_eq!(stored(&db), None, "{text:?}");
        }
        // Never above the full volume, and a name may contain spaces.
        db::kv_set(&db, KV, "200 1 my tv");
        let level = Level {
            percent: 100,
            muted: true,
        };
        assert_eq!(stored(&db), Some(("my tv".to_string(), level)));
        assert_eq!(output(&db).as_deref(), Some("my tv"));
    }
}
