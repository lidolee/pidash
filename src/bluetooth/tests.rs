//! The whole flow against a pretended BlueZ: two scripts in the place of `busctl` and
//! `bluetoothctl`, and a stand-in for the root helper.

use std::path::Path;

use parking_lot::RwLock;

use super::*;
use crate::output::Local;
use crate::test_support::write_script;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const BOX: &str = "AA:BB:CC:DD:EE:FF";
const OLD: &str = "11:22:33:44:55:66";
const QUICK: Pace = Pace {
    search: Duration::from_secs(20),
    left: Duration::from_secs(5),
    step: Duration::from_millis(20),
    again: Duration::from_millis(1500),
    settle: Duration::from_millis(10),
    sound: Duration::from_millis(50),
};

/// Files in the folder decide what the pretended BlueZ does:
/// `adapter` holds true or false (powered), without it there is no adapter; `off` = no service;
/// `known/<address>` is a device, with the words paired and connected in it; `air/<address>` is one
/// that is heard as soon as somebody searches; `mute` = nobody answers; `slow` = pairing takes
/// forever; `keys` = the speaker has lost the keys, so connecting fails until it is paired anew;
/// `once` = the next attempt to connect fails.
struct House {
    dir: tempfile::TempDir,
    chosen: Arc<RwLock<Option<String>>>,
}

const BUSCTL: &str = r#"cd AT || exit 1
shift
case "$*" in *"--json"*) ;; *) echo "$*" | sed 's/--timeout=[0-9]* //' >> log ;; esac
[ ! -e off ] || exit 1
list() {
  printf '{"type":"x","data":[{"/org/bluez":{}'
  [ ! -e adapter ] || printf ',"/hci0":{"org.bluez.Adapter1":{"Powered":{"type":"b","data":%s}}}' $(cat adapter)
  for f in known/*; do
    [ -e "$f" ] || continue
    a=${f#known/}; paired=false; connected=false
    rssi=; [ ! -e air/$a ] || rssi='"RSSI":{"type":"n","data":-50},'
    ! grep -q paired $f || paired=true; ! grep -q connected $f || connected=true
    printf ',"/hci0/%s":{"org.bluez.Device1":{"Address":{"type":"s","data":"%s"},"Name":{"type":"s","data":"Box %s"},"Icon":{"type":"s","data":"audio-card"},%s"Paired":{"type":"b","data":%s},"Connected":{"type":"b","data":%s}}}' $a $a ${a%%:*} "$rssi" $paired $connected
  done
  printf '}]}'
}
device=known/$(echo "$*" | grep -o '..:..:..:..:..:..' | head -n 1)
case "$*" in
  *GetManagedObjects*) list ;;
  *Powered*) echo true > adapter ;;
  *RemoveDevice*) rm -f $device keys ;;
  *Trusted*) ;;
  *Disconnect*) echo paired > $device ;;
  *Pair*) [ ! -e slow ] || exec sleep 30; [ ! -e mute ] && echo paired >> $device ;;
  *Connect*) ! rm once 2>/dev/null && [ ! -e mute ] && [ ! -e keys ] && grep -q paired $device && echo connected >> $device ;;
esac
"#;

const BLUETOOTHCTL: &str = r#"cd AT || exit 1
echo "search $*" >> log
[ ! -d air ] || cp -n air/* known/
exec sleep 30
"#;

impl House {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display().to_string();
        write_script(&dir.path().join("busctl"), &BUSCTL.replace("AT", &at));
        let search = BLUETOOTHCTL.replace("AT", &at);
        write_script(&dir.path().join("bluetoothctl"), &search);
        for sub in ["known", "air", "run"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        let house = Self {
            dir,
            chosen: Arc::default(),
        };
        house.put("adapter", "true");
        house.put(&format!("air/{BOX}"), "");
        house
    }

    fn at(&self) -> &Path {
        self.dir.path()
    }

    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.at().join(name), text).unwrap();
    }

    /// What was ordered since the last call, without questions.
    fn log(&self) -> Vec<String> {
        let path = self.at().join("log");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        let short = |l: &str| {
            let l = l.replace("org.bluez.Device1 ", "");
            let l = l.replace("org.bluez.Adapter1 ", "");
            l.replace("call org.bluez ", "").replace("/hci0", "")
        };
        text.lines().map(short).collect()
    }

    fn knows(&self, address: &str) -> bool {
        self.at().join("known").join(address).exists()
    }

    /// Waits until this was ordered.
    async fn ordered(&self, what: &str) {
        for _ in 0..500 {
            let log = std::fs::read_to_string(self.at().join("log")).unwrap_or_default();
            if log.contains(what) {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("never ordered: {what}");
    }

    fn bluetooth(&self, by_hand: Option<&str>) -> Arc<Bluetooth> {
        self.with(self.choice(by_hand))
    }

    fn with(&self, choice: Choice) -> Arc<Bluetooth> {
        Arc::new(Bluetooth::with(Programs::fake(self.at()), choice, QUICK))
    }

    fn choice(&self, by_hand: Option<&str>) -> Choice {
        let chosen = self.chosen.clone();
        let by_hand = by_hand.map(String::from);
        let hand = by_hand.clone();
        Choice {
            requests: Some(self.at().join("run")),
            by_hand,
            current: Box::new(move || hand.clone().or_else(|| chosen.read().clone())),
        }
    }

    /// Does what `pidash-speaker.sh` does, as long as the result is held.
    fn helper(&self) -> tokio::task::JoinHandle<()> {
        let (request, chosen) = (self.at().join("run/speaker"), self.chosen.clone());
        tokio::spawn(async move {
            loop {
                if let Ok(text) = std::fs::read_to_string(&request) {
                    std::fs::remove_file(&request).unwrap();
                    *chosen.write() = (!text.is_empty()).then_some(text);
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
    }
}

/// The rest of the device: nothing is due, and there are no additional speakers.
struct Rest {
    busy: AtomicBool,
    also: Option<&'static str>,
    output: Local,
}

impl Surroundings for Rest {
    fn busy(&self) -> bool {
        self.busy.load(Relaxed)
    }
    fn also_plays(&self, address: &str) -> bool {
        self.also == Some(address)
    }
    fn output(&self) -> &dyn Output {
        &self.output
    }
}

fn rest_with(also: Option<&'static str>) -> Arc<Rest> {
    Arc::new(Rest {
        busy: AtomicBool::new(false),
        also,
        output: Local::nowhere(crate::db::open_in_memory()),
    })
}

fn rest() -> Arc<Rest> {
    rest_with(None)
}

async fn look(b: &Bluetooth) -> Now {
    b.now(rest().as_ref()).await
}

/// Asks like the page does until `done`.
async fn until(b: &Bluetooth, done: impl Fn(&Now) -> bool) -> Now {
    for _ in 0..500 {
        let now = look(b).await;
        if done(&now) {
            return now;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("still waiting: {:?}", look(b).await);
}

async fn found(b: &Arc<Bluetooth>) -> Now {
    b.search().unwrap();
    until(b, |n| !n.found.is_empty() || n.error.is_some()).await
}

async fn connected(b: &Arc<Bluetooth>) -> Now {
    connected_with(b, rest()).await
}

async fn connected_with(b: &Arc<Bluetooth>, rest: Arc<Rest>) -> Now {
    b.connect(BOX, rest, |_| {}).unwrap();
    until(b, |n| !n.state.connecting()).await
}

#[tokio::test]
async fn search_tap_done() {
    let house = House::new();
    house.put("adapter", "false");
    let (b, _helper) = (house.bluetooth(None), house.helper());
    assert_eq!(look(&b).await.state, State::Idle);
    let now = found(&b).await;
    assert_eq!(now.state, State::Searching);
    let want = Found {
        address: BOX.into(),
        name: "Box AA".into(),
    };
    assert_eq!((now.found, now.speaker), (vec![want], None));

    let now = connected(&b).await;
    assert_eq!((now.state, now.error), (State::Connected, None));
    let speaker = now.speaker.unwrap();
    assert!(speaker.connected);
    assert_eq!(speaker.address, BOX);
    let log = house.log();
    assert_eq!(
        log[1..],
        [
            "search --timeout 20 scan bredr",
            &format!("/{BOX} Pair"),
            &format!("set-property org.bluez /{BOX} Trusted b true"),
            &format!("/{BOX} Connect"),
        ],
    );
    assert!(log[0].contains("Powered b true"), "{log:?}");

    // Connected once more: nothing has to be paired.
    assert_eq!(connected(&b).await.state, State::Connected);
    assert!(house.log().iter().all(|l| l.contains("Trusted")));

    b.remove(rest().as_ref()).await.unwrap();
    let now = look(&b).await;
    assert_eq!((now.state, now.speaker), (State::Idle, None));
    let forgot = format!(" RemoveDevice o /{BOX}");
    assert_eq!(house.log(), [forgot]);
    b.remove(rest().as_ref()).await.unwrap();
}

/// Only what this search has heard can be connected, and one after the other.
#[tokio::test]
async fn an_address_alone_does_nothing_and_there_is_one_connection_at_a_time() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{BOX}"), "");
    assert_eq!(b.connect(BOX, rest(), |_| {}), Err(Refused::NotFound));
    found(&b).await;
    assert_eq!(b.connect(OLD, rest(), |_| {}), Err(Refused::NotFound));
    b.connect(BOX, rest(), |_| {}).unwrap();
    assert_eq!(b.connect(BOX, rest(), |_| {}), Err(Refused::Connecting));
    assert_eq!(b.search(), Err(Refused::Connecting));
    assert_eq!(b.remove(rest().as_ref()).await, Err(Refused::Connecting));
    let now = until(&b, |n| !n.state.connecting()).await;
    assert_eq!(now.state, State::Connected);
}

#[tokio::test]
async fn leaving_ends_the_search_and_so_does_silence() {
    let house = House::new();
    let b = house.bluetooth(None);
    found(&b).await;
    b.leave();
    let now = look(&b).await;
    assert_eq!((now.state, now.found.len()), (State::Idle, 0));

    let mut quick = house.bluetooth(None);
    Arc::get_mut(&mut quick).unwrap().pace.left = Duration::from_secs(1);
    found(&quick).await;
    // Not through `now`: that would count as somebody looking.
    for _ in 0..200 {
        if quick.progress.lock().state == State::Searched {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(look(&quick).await.state, State::Searched);
    // What it found stays, also when the phone wakes up later.
    let _helper = house.helper();
    assert_eq!(connected(&quick).await.state, State::Connected);
}

#[tokio::test]
async fn the_reasons_for_a_failure() {
    let house = House::new();
    let b = house.bluetooth(None);
    house.put("off", "");
    assert_eq!(found(&b).await.error, Some(Failure::NoBluetooth));
    std::fs::remove_file(house.at().join("off")).unwrap();
    std::fs::remove_file(house.at().join("adapter")).unwrap();
    let now = found(&b).await;
    assert_eq!(now.error, Some(Failure::NoBluetooth));
    assert_eq!(now.state, State::Failed);
    house.put("adapter", "true");

    // Not in pairing mode any more.
    house.put("mute", "");
    found(&b).await;
    let now = connected(&b).await;
    assert_eq!(now.error, Some(Failure::NoAnswer));
    assert_eq!(now.speaker, None);
    std::fs::remove_file(house.at().join("mute")).unwrap();

    // Switched off after it was found.
    assert!(!house.knows(BOX), "nothing half done stays");
    std::fs::remove_file(house.at().join("air").join(BOX)).unwrap();
    let now = connected(&b).await;
    assert_eq!(now.error, Some(Failure::NoAnswer));
}

/// Without the root helper the speaker is not remembered, and no request stays behind.
#[tokio::test(start_paused = true)]
async fn a_helper_that_does_not_answer_is_no_success() {
    let house = House::new();
    let b = house.bluetooth(None);
    assert!(!b.choice.store(Some(BOX)).await);
    assert_eq!(
        std::fs::read_dir(house.at().join("run")).unwrap().count(),
        0
    );
    *house.chosen.write() = Some(OLD.into());
    assert_eq!(b.remove(rest().as_ref()).await, Err(Refused::NotSaved));
    assert_eq!(
        b.progress.lock().state,
        State::Idle,
        "it can be tried again"
    );
    assert_eq!(house.log(), Vec::<String>::new(), "it stays paired");
}

/// A device that keeps connecting by itself although PiDash could not remember it would take the
/// sound away from the real speaker.
#[tokio::test]
async fn what_could_not_be_remembered_does_not_stay_paired() {
    let house = House::new();
    let mut choice = house.choice(None);
    choice.requests = None;
    let b = house.with(choice);
    found(&b).await;
    assert_eq!(connected(&b).await.error, Some(Failure::NotSaved));
    assert!(!house.knows(BOX));

    // One that was paired before stays so; only the new connection ends.
    house.put(&format!("known/{BOX}"), "paired\n");
    found(&b).await;
    assert_eq!(connected(&b).await.error, Some(Failure::NotSaved));
    assert!(house.log().last().unwrap().ends_with("Disconnect"));
    assert!(house.knows(BOX));
}

/// The wrong device was tapped: the speaker in use stays the speaker.
#[tokio::test]
async fn cancelling_leaves_everything_as_it_was() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    *house.chosen.write() = Some(OLD.into());
    house.put("slow", "");
    b.search().unwrap();
    until(&b, |n| n.found.len() == 2).await;
    b.connect(BOX, rest(), |_| panic!("not worth a line in the history"))
        .unwrap();
    house.ordered("Pair").await;
    b.leave();
    b.leave();
    let now = until(&b, |n| !n.state.connecting()).await;
    assert_eq!((now.state, now.error), (State::Idle, None));
    assert_eq!(now.speaker.unwrap().address, OLD);
    assert!(house.knows(OLD) && !house.knows(BOX));
    assert!(!house.log().iter().any(|l| l.ends_with(OLD)));
    // Free for the right one.
    std::fs::remove_file(house.at().join("slow")).unwrap();
    found(&b).await;
    assert_eq!(connected(&b).await.state, State::Connected);
}

/// As soon as the helper has been asked there is no way back.
#[tokio::test]
async fn a_speaker_that_is_already_chosen_is_not_cancelled() {
    let house = House::new();
    let b = house.bluetooth(None);
    found(&b).await;
    let worked = Arc::new(AtomicBool::new(false));
    let told = worked.clone();
    b.connect(BOX, rest(), move |ok| told.store(ok, Relaxed))
        .unwrap();
    until(&b, |n| n.state == State::Saving).await;
    b.leave();
    assert_eq!(b.search(), Err(Refused::Connecting));
    let _helper = house.helper();
    let now = until(&b, |n| !n.state.connecting()).await;
    assert_eq!(now.state, State::Connected);
    assert!(worked.load(Relaxed));
}

/// The job began in time, but pairing took too long.
#[tokio::test]
async fn a_call_to_prayer_that_comes_near_meanwhile_ends_it() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    *house.chosen.write() = Some(OLD.into());
    house.put("slow", "");
    b.search().unwrap();
    until(&b, |n| n.found.len() == 2).await;
    let rest = rest();
    b.connect(BOX, rest.clone(), |ok| assert!(!ok)).unwrap();
    house.ordered("Pair").await;
    rest.busy.store(true, Relaxed);
    let now = until(&b, |n| !n.state.connecting()).await;
    assert_eq!((now.state, now.error), (State::Failed, Some(Failure::Busy)));
    assert_eq!(now.speaker.unwrap().address, OLD);
    assert!(house.knows(OLD) && !house.knows(BOX));
}

/// A speaker that was reset refuses the old keys.
#[tokio::test]
async fn a_speaker_that_forgot_this_device_is_paired_anew() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{BOX}"), "paired\n");
    house.put("keys", "");
    found(&b).await;
    assert_eq!(connected(&b).await.state, State::Connected);
    let log = house.log();
    let at = |what: &str| log.iter().position(|l| l.contains(what)).unwrap();
    assert!(at("RemoveDevice") < at("Pair"), "{log:?}");
}

/// Switched off, or held by a phone: it does not wait to be paired, so its keys stay.
#[tokio::test]
async fn a_paired_speaker_that_does_not_answer_keeps_its_keys() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{BOX}"), "paired\n");
    found(&b).await;
    // One fault on the radio is no reason to pair anew.
    house.put("once", "");
    assert_eq!(connected(&b).await.state, State::Connected);
    assert!(!house.log().iter().any(|l| l.contains("RemoveDevice")));

    house.put(&format!("known/{BOX}"), "paired\n");
    std::fs::remove_file(house.at().join("air").join(BOX)).unwrap();
    house.put("mute", "");
    let now = connected(&b).await;
    assert_eq!(now.error, Some(Failure::NoAnswer));
    let speaker = now.speaker.unwrap();
    assert!(speaker.paired && !speaker.connected);

    // Without keys it cannot come back by itself, and the page has to say so.
    std::fs::remove_file(house.at().join("known").join(BOX)).unwrap();
    assert!(!now_speaker(&b).await.paired);
    // Bluetooth that does not answer says nothing about the keys.
    house.put("off", "");
    assert!(now_speaker(&b).await.paired);
}

async fn now_speaker(b: &Bluetooth) -> Speaker {
    look(b).await.speaker.unwrap()
}

/// Paired in a terminal, before there was this page.
#[tokio::test]
async fn a_connected_speaker_nobody_has_chosen_is_offered() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    assert_eq!(look(&b).await.other, None);
    house.put(&format!("known/{BOX}"), "paired\nconnected\n");
    assert_eq!(b.now(rest_with(Some(BOX)).as_ref()).await.other, None);
    assert_eq!(b.connect(BOX, rest(), |_| {}), Err(Refused::NotFound));
    let other = look(&b).await.other.unwrap();
    assert_eq!((&*other.address, &*other.name), (BOX, "Box AA"));
    let now = connected(&b).await;
    assert_eq!((now.state, now.other), (State::Connected, None));
    assert_eq!(now.speaker.unwrap().address, BOX);
    let trust = |l: &String| l.contains("Trusted");
    assert!(house.log().iter().all(trust), "the connection stays");
}

/// It still plays, only in another place of the list.
#[tokio::test]
async fn an_additional_speaker_stays_paired() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    *house.chosen.write() = Some(OLD.into());
    b.search().unwrap();
    until(&b, |n| n.found.len() == 2).await;
    let now = connected_with(&b, rest_with(Some(OLD))).await;
    assert_eq!(now.speaker.unwrap().address, BOX);
    b.remove(rest_with(Some(BOX)).as_ref()).await.unwrap();
    assert!(house.knows(OLD) && house.knows(BOX));
    assert_eq!(
        house.log().iter().filter(|l| l.contains("Remove")).count(),
        0
    );
}

/// Another phone still shows a speaker found before. Connecting it would get into the way of the
/// removal, and the end of the removal would cancel it.
#[tokio::test]
async fn nothing_else_begins_while_the_speaker_is_removed() {
    let house = House::new();
    let b = house.bluetooth(None);
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    *house.chosen.write() = Some(OLD.into());
    found(&b).await;
    let own = b.clone();
    let removal = tokio::spawn(async move { own.remove(rest().as_ref()).await });
    until(&b, |n| n.state == State::Saving).await;
    assert_eq!(b.connect(BOX, rest(), |_| {}), Err(Refused::Connecting));
    assert_eq!(b.search(), Err(Refused::Connecting));
    b.leave();
    let _helper = house.helper();
    assert_eq!(removal.await.unwrap(), Ok(()));
    let now = look(&b).await;
    assert_eq!((now.state, now.speaker), (State::Idle, None));
    assert!(!house.knows(OLD));
    found(&b).await;
    assert_eq!(connected(&b).await.state, State::Connected);
}

/// The former speaker would otherwise keep connecting by itself.
#[tokio::test]
async fn a_new_speaker_takes_the_place_of_the_old_one() {
    let house = House::new();
    let (b, _helper) = (house.bluetooth(None), house.helper());
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    *house.chosen.write() = Some(OLD.into());
    b.search().unwrap();
    until(&b, |n| n.found.len() == 2).await;
    let now = connected(&b).await;
    assert_eq!(now.speaker.unwrap().address, BOX);
    let forgot = format!("RemoveDevice o /{OLD}");
    assert!(house.log().last().unwrap().ends_with(&forgot));
}

/// The owner of the device wrote it into audio.conf: shown, never touched.
#[tokio::test]
async fn a_speaker_set_by_hand_is_only_shown() {
    let house = House::new();
    house.put(&format!("known/{OLD}"), "paired\nconnected\n");
    let b = house.bluetooth(Some(OLD));
    let now = look(&b).await;
    assert!(now.by_hand && now.speaker.unwrap().connected);
    assert_eq!(b.search(), Err(Refused::ByHand));
    assert_eq!(b.connect(BOX, rest(), |_| {}), Err(Refused::ByHand));
    assert_eq!(b.remove(rest().as_ref()).await, Err(Refused::ByHand));
    assert_eq!(house.log(), Vec::<String>::new());
}
