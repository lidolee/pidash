//! Looks after the clients of snapserver, so that everything attached plays the same sound once:
//!
//! - **Latency.** The value measured for a client is PiDash's (kv `sync_baseline`, see
//!   [`super::sync`]). Whenever a connected client has another one in snapserver, it is set again:
//!   snapserver was found with all of them at 0.
//! - **Twice on one machine.** A machine with its own snapclient whose browser also plays through
//!   Snapweb is heard twice. The Snapweb client is muted while the native one is connected from the
//!   same address, and unmuted once that one has been gone for [`UNMUTE_AFTER`]. Only what PiDash
//!   muted itself is unmuted: a client somebody else muted is theirs.
//! - **Gone.** A client the owner set up ([`kept`]) that has been away for [`MISSING_AFTER`] is a
//!   problem for the owner ([`problem`]).
//! - **Dead.** A Snapweb client that nobody set up and that has not been seen for [`DEAD_AFTER`]
//!   is deleted: a browser that lost its storage comes back under a new id, and the old ones would
//!   pile up.
//!
//! One round reads `Server.GetStatus` and orders what differs ([`round`]), every [`EVERY`] and at
//! once when snapserver reports a change ([`super::Chain::changed`]). What snapserver has is read
//! anew in every round, so a restart of either side, a power cut and a reconnect are all the same
//! case. The only thing kept between two rounds is for how long this run has seen a client in a
//! state ([`Seen`], [`Gone`]): waiting can only be counted here, and after a restart it starts
//! anew. The methods and their fields are those of Snapcast 0.35.0,
//! `doc/json_rpc_api/control.md`.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::snapctl::{self, ClientSync, BT_ID};
use super::{speakers, sync, Chain};
use crate::db::{self, Db};
use crate::problems::{self, Problem};
use crate::{clock_trust, AppState};

/// Time between two rounds when snapserver reports nothing.
const EVERY: Duration = Duration::from_secs(10);
/// How long a client may be away before the owner is told (start of a screen, Wi-Fi dropout).
const MISSING_AFTER: Duration = Duration::from_secs(5 * 60);
/// A Snapweb client that nobody set up is deleted once snapserver has not seen it for this long
/// (seconds) and this run has seen it away for as long ([`DEAD_FOR`]).
const DEAD_AFTER: i64 = 7 * 86_400;
/// [`DEAD_AFTER`] of this run's own time. The time snapserver gives is not enough: after the
/// device was off for longer, every client that has not come back yet looks that old.
const DEAD_FOR: Duration = Duration::from_secs(DEAD_AFTER as u64);
/// How long the native client of a machine must have been gone, without a break, before its
/// browser is unmuted: a client that drops for a moment is back before that.
const UNMUTE_AFTER: Duration = Duration::from_secs(10);
/// The host name every Snapweb client reports.
const SNAPWEB_HOST: &str = "Snapweb client";
/// kv: ids of the Snapweb clients that PiDash muted, as a JSON list. Only these are unmuted again.
const KV_MUTED: &str = "snapcast_muted_doubles";

/// What a client is to the owner (`state` in `GET /api/v1/audio/sync`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    /// Connected, and the only one that plays on its machine.
    Connected,
    /// A connected Snapweb client next to a native client on the same machine.
    Double,
    /// Not connected, and nothing else plays in its place.
    Missing,
    /// A Snapweb client that is not connected while its machine plays through another client, or
    /// whose machine is not known.
    Stale,
}

fn is_snapweb(c: &ClientSync) -> bool {
    c.host == SNAPWEB_HOST
}

/// The address without the prefix of an IPv4 address written as IPv6.
fn machine(ip: &str) -> &str {
    ip.strip_prefix("::ffff:").unwrap_or(ip)
}

/// Do both addresses name the same machine? An unknown address names none.
fn same_machine(a: &str, b: &str) -> bool {
    !a.is_empty() && machine(a) == machine(b)
}

/// The connected clients on the machine of `c`, without `c` itself.
fn neighbours<'a>(
    c: &'a ClientSync,
    all: &'a [ClientSync],
) -> impl Iterator<Item = &'a ClientSync> {
    let on_it = move |o: &&ClientSync| o.connected && o.id != c.id && same_machine(&c.ip, &o.ip);
    all.iter().filter(on_it)
}

pub(super) fn state_of(c: &ClientSync, all: &[ClientSync]) -> State {
    let native_there = neighbours(c, all).any(|o| !is_snapweb(o));
    let replaced = c.ip.is_empty() || neighbours(c, all).next().is_some();
    match (c.connected, is_snapweb(c)) {
        (true, true) if native_there => State::Double,
        (true, _) => State::Connected,
        (false, true) if replaced => State::Stale,
        (false, _) => State::Missing,
    }
}

/// Seconds since snapserver last saw a client that is not connected.
pub(super) fn gone_s(c: &ClientSync, now: i64) -> Option<i64> {
    (!c.connected && c.last_seen > 0).then(|| (now - c.last_seen).max(0))
}

/// The ids of the clients the owner set up in PiDash: those with a stored latency, and the
/// further speakers of the device.
pub(super) fn set_up_here(db: &Db) -> BTreeSet<String> {
    let speakers = speakers::list(db).into_iter().map(|s| s.id());
    sync::targets(db).into_keys().chain(speakers).collect()
}

/// Did the owner set this client up: in PiDash (`here`, see [`set_up_here`]), or with a name of
/// its own in snapserver? Such a client is expected to play, and nothing of it is thrown away. A
/// phone that once opened Snapweb is none.
fn kept(c: &ClientSync, here: &BTreeSet<String>) -> bool {
    c.named || here.contains(&c.id)
}

/// The latencies to set: for every connected client whose target differs. A target that no
/// longer fits into the buffer of snapserver (`max`) is left alone, as the API would refuse it.
fn latency_fixes(
    clients: &[ClientSync],
    targets: &HashMap<String, i32>,
    max: i64,
) -> Vec<(String, i32)> {
    let due = |c: &&ClientSync| c.connected;
    let fix = |c: &ClientSync| {
        let target = *targets.get(&c.id)?;
        let fits = (0..=max).contains(&i64::from(target));
        (fits && target != c.latency_ms).then(|| (c.id.clone(), target))
    };
    clients.iter().filter(due).filter_map(fix).collect()
}

/// For how long this run has seen each client in a state, without a break. In memory: after a
/// restart of PiDash every wait starts anew, so nothing happens earlier than it would have.
#[derive(Default)]
pub(super) struct Seen {
    /// Not connected, since.
    away: HashMap<String, Instant>,
    /// Muted by PiDash and connected without a native client on its machine, since.
    alone: HashMap<String, Instant>,
}

/// Keeps the time of those in `now_in` that were in `since` already, and starts it for the others.
fn keep_since(since: &mut HashMap<String, Instant>, now_in: Vec<&ClientSync>, now: Instant) {
    since.retain(|id, _| now_in.iter().any(|c| c.id == *id));
    for c in now_in {
        since.entry(c.id.clone()).or_insert(now);
    }
}

fn lasted(since: &HashMap<String, Instant>, id: &str, now: Instant, at_least: Duration) -> bool {
    let since = since.get(id);
    since.is_some_and(|since| now.duration_since(*since) >= at_least)
}

impl Seen {
    /// Notes what a round finds at `now`. `ours`: the clients PiDash has muted.
    fn look(&mut self, clients: &[ClientSync], ours: &BTreeSet<String>, now: Instant) {
        let away = clients.iter().filter(|c| !c.connected).collect();
        keep_since(&mut self.away, away, now);
        let alone = |c: &&ClientSync| {
            let muted_by_us = c.muted && ours.contains(&c.id);
            muted_by_us && c.connected && state_of(c, clients) != State::Double
        };
        keep_since(&mut self.alone, clients.iter().filter(alone).collect(), now);
    }

    /// Has the native client next to this one been gone long enough to unmute it?
    fn may_unmute(&self, id: &str, now: Instant) -> bool {
        lasted(&self.alone, id, now, UNMUTE_AFTER)
    }

    /// Has this run itself seen the client away for [`DEAD_FOR`]?
    fn away_long(&self, id: &str, now: Instant) -> bool {
        lasted(&self.away, id, now, DEAD_FOR)
    }
}

/// What to do about the Snapweb clients, see [`mutes`]. Ids with the percent to keep.
#[derive(Debug, Default, PartialEq)]
struct Mutes {
    mute: Vec<(String, u8)>,
    unmute: Vec<(String, u8)>,
    /// No longer ours: audible again without us, or deleted.
    forget: Vec<String>,
}

/// `ours`: the clients PiDash has muted. A double that is audible is muted; one of ours that is
/// connected alone on its machine is unmuted once `may_unmute` says that it has been alone for
/// long enough. One of ours that is not connected is decided when it comes back. A client that
/// somebody else muted is never touched, whatever plays next to it.
fn mutes(
    clients: &[ClientSync],
    ours: &BTreeSet<String>,
    may_unmute: impl Fn(&str) -> bool,
) -> Mutes {
    let mut plan = Mutes::default();
    for c in clients {
        let (double, mine) = (state_of(c, clients) == State::Double, ours.contains(&c.id));
        let entry = (c.id.clone(), c.percent);
        match (double, c.muted, mine) {
            (true, false, _) => plan.mute.push(entry),
            (false, true, true) if c.connected && may_unmute(&c.id) => plan.unmute.push(entry),
            (false, false, true) => plan.forget.push(entry.0),
            _ => {}
        }
    }
    let known = |id: &&String| !clients.iter().any(|c| c.id == **id);
    plan.forget.extend(ours.iter().filter(known).cloned());
    plan
}

/// Snapweb clients to delete: nobody set them up ([`kept`]), snapserver has not seen them for
/// [`DEAD_AFTER`] and this run has itself seen them away for as long (`away_long`). One without
/// a time stays, because its age is not known.
fn dead(
    clients: &[ClientSync],
    here: &BTreeSet<String>,
    now: i64,
    away_long: impl Fn(&str) -> bool,
) -> Vec<String> {
    let old = |c: &&ClientSync| {
        let nobodys = is_snapweb(c) && !kept(c, here);
        let old = gone_s(c, now).is_some_and(|gone| gone > DEAD_AFTER);
        nobodys && old && away_long(&c.id)
    };
    clients.iter().filter(old).map(|c| c.id.clone()).collect()
}

/// Since when each missing client has been seen missing. In memory: after a restart of PiDash the
/// owner hears about it [`MISSING_AFTER`] later, never earlier than the client had time to come.
#[derive(Default)]
struct Gone(HashMap<String, Instant>);

impl Gone {
    /// Names of the clients the owner set up ([`kept`]) that have been missing for
    /// [`MISSING_AFTER`], sorted. Not `geb-bt`: the problem check reports the speaker of the
    /// device itself (`speaker`).
    fn overdue(
        &mut self,
        clients: &[ClientSync],
        here: &BTreeSet<String>,
        now: Instant,
    ) -> Vec<String> {
        let missing = |c: &&ClientSync| {
            c.id != BT_ID && kept(c, here) && state_of(c, clients) == State::Missing
        };
        let missing: Vec<&ClientSync> = clients.iter().filter(missing).collect();
        let mut names: Vec<String> = Vec::new();
        for c in &missing {
            let since = *self.0.entry(c.id.clone()).or_insert(now);
            if now.duration_since(since) >= MISSING_AFTER {
                names.push(c.name.clone());
            }
        }
        self.0.retain(|id, _| missing.iter().any(|c| c.id == *id));
        names.sort();
        names
    }

    /// [`Self::overdue`] after a round. Without an answer from snapserver nobody is known to be
    /// missing, and the problem check reports snapserver itself; the times go on.
    fn report(
        &mut self,
        clients: Option<&[ClientSync]>,
        here: &BTreeSet<String>,
        now: Instant,
    ) -> Vec<String> {
        clients.map_or_else(Vec::new, |clients| self.overdue(clients, here, now))
    }
}

/// The entry for the list of problems.
pub(super) fn problem(names: &[String]) -> Option<Problem> {
    (!names.is_empty()).then(|| Problem {
        id: "listeners",
        level: problems::Level::Warn,
        text: format!("Not playing along: {}.", names.join(", ")),
        hint: Some("Switch the device on and check that it is in the same network. If it is gone for good, remove it under Settings → Speakers."),
    })
}

fn muted_by_us(db: &Db) -> BTreeSet<String> {
    let raw = db::kv_get(db, KV_MUTED);
    raw.and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default()
}

fn remember_muted(db: &Db, ours: &BTreeSet<String>) {
    db::kv_set(db, KV_MUTED, &json!(ours).to_string());
}

/// What a round needs besides snapserver.
pub(super) struct Round<'a> {
    pub db: &'a Db,
    /// Epoch seconds.
    pub now: i64,
    /// The same moment on the clock that only runs forward, for what [`Seen`] counts.
    pub at: Instant,
    /// Is the time of day known? Without it no age is.
    pub clock_ok: bool,
    /// Largest latency snapserver's buffer allows.
    pub max_latency: i64,
}

/// Did snapserver do it? An error has no `result`.
async fn ordered<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    method: &'static str,
    params: Value,
) -> bool {
    let answer = call(method, Some(params)).await;
    answer.is_some_and(|v| v.get("result").is_some())
}

/// Into the history, as done by PiDash itself.
fn note(db: &Db, action: &str, id: &str, result: &str) {
    tracing::info!(client = id, result, "snapcast: {action}");
    db::log_event(
        db,
        "automatic",
        "audio",
        action,
        Some(id),
        Some(result),
        "intern",
    );
}

async fn fix_latencies<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    r: &Round<'_>,
    clients: &[ClientSync],
) {
    for (id, ms) in latency_fixes(clients, &sync::targets(r.db), r.max_latency) {
        let params = json!({ "id": id, "latency": ms });
        if ordered(call, "Client.SetLatency", params).await {
            note(r.db, "restore-latency", &id, &format!("{ms} ms"));
        }
    }
}

/// Mutes and unmutes as [`mutes`] plans it. `before`: the clients PiDash had muted.
async fn fix_mutes<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    r: &Round<'_>,
    clients: &[ClientSync],
    (before, seen): (&BTreeSet<String>, &Seen),
) {
    let plan = mutes(clients, before, |id| seen.may_unmute(id, r.at));
    let mut ours = before.clone();
    let volume = |id: &str, percent: u8, muted: bool| {
        let volume = json!({ "muted": muted, "percent": percent });
        ordered(
            call,
            "Client.SetVolume",
            json!({ "id": id, "volume": volume }),
        )
    };
    for (id, percent) in plan.mute {
        if volume(&id, percent, true).await {
            note(r.db, "mute-double", &id, "ok");
            ours.insert(id);
        }
    }
    for (id, percent) in plan.unmute {
        if volume(&id, percent, false).await {
            note(r.db, "unmute-double", &id, "ok");
            ours.remove(&id);
        }
    }
    plan.forget.iter().for_each(|id| {
        ours.remove(id);
    });
    if ours != *before {
        remember_muted(r.db, &ours);
    }
}

/// Deletes the dead clients and returns their ids. Only the client goes: what PiDash stored for
/// it stays.
async fn bury<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    r: &Round<'_>,
    clients: &[ClientSync],
    seen: &Seen,
) -> Vec<String> {
    let mut gone = Vec::new();
    let away_long = |id: &str| seen.away_long(id, r.at);
    for id in dead(clients, &set_up_here(r.db), r.now, away_long) {
        if ordered(call, "Server.DeleteClient", json!({ "id": id })).await {
            note(r.db, "delete-client", &id, "ok");
            gone.push(id);
        }
    }
    gone
}

/// One round through `call`, the way to snapserver (seam for tests). Returns the clients that are
/// left, as they were before the round; `None`: snapserver did not answer.
pub(super) async fn round<F: Future<Output = Option<Value>>>(
    call: impl Fn(&'static str, Option<Value>) -> F,
    r: &Round<'_>,
    seen: &mut Seen,
) -> Option<Vec<ClientSync>> {
    let status = call("Server.GetStatus", None).await?;
    let mut clients = snapctl::parse_clients(&status);
    let ours = muted_by_us(r.db);
    seen.look(&clients, &ours, r.at);
    fix_latencies(&call, r, &clients).await;
    fix_mutes(&call, r, &clients, (&ours, seen)).await;
    if r.clock_ok {
        let buried = bury(&call, r, &clients, seen).await;
        clients.retain(|c| !buried.contains(&c.id));
    }
    Some(clients)
}

/// Endless task: a round every [`EVERY`], and at once when snapserver reports a change.
pub(super) async fn run(state: Arc<AppState>, chain: Arc<Chain>) {
    let (mut seen, mut gone) = (Seen::default(), Gone::default());
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = chain.changed.notified() => {}
        }
        let r = Round {
            db: &state.db,
            now: db::now(),
            at: Instant::now(),
            clock_ok: clock_trust::clock_state().plays(),
            max_latency: sync::max_latency(chain.buffer_ms),
        };
        let mut clients = round(snapctl::rpc, &r, &mut seen).await;
        if let Some(clients) = &mut clients {
            sync::name_speakers(&state.db, clients);
        }
        let here = set_up_here(&state.db);
        *chain.missing.lock() = gone.report(clients.as_deref(), &here, r.at);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use parking_lot::Mutex;

    pub(in super::super) const NOW: i64 = 1_800_000_000;

    /// A client as snapserver lists it: connected, latency 0, 100 % and audible.
    pub(in super::super) fn client(id: &str, host: &str, ip: &str) -> Value {
        json!({"id": id, "connected": true, "host": {"name": host, "ip": ip},
               "lastSeen": {"sec": NOW, "usec": 0},
               "config": {"latency": 0, "name": "", "volume": {"muted": false, "percent": 100}}})
    }

    fn snapweb(id: &str, ip: &str) -> Value {
        client(id, SNAPWEB_HOST, ip)
    }

    /// Not connected, last seen `ago` seconds before [`NOW`].
    pub(in super::super) fn away(mut c: Value, ago: i64) -> Value {
        c["connected"] = json!(false);
        c["lastSeen"]["sec"] = json!(NOW - ago);
        c
    }

    fn with(mut c: Value, pointer: &str, value: Value) -> Value {
        *c.pointer_mut(pointer).unwrap() = value;
        c
    }

    /// snapserver for a round: keeps its clients and does what it is told, as 0.35.0 answers.
    pub(in super::super) struct Fake {
        pub clients: Mutex<Vec<Value>>,
        /// Every order but `Server.GetStatus`.
        pub sent: Mutex<Vec<String>>,
        /// A method that fails.
        pub refuses: Mutex<&'static str>,
    }

    impl Fake {
        pub fn new(clients: Vec<Value>) -> Self {
            Self {
                clients: Mutex::new(clients),
                sent: Mutex::new(Vec::new()),
                refuses: Mutex::new(""),
            }
        }

        fn status(&self) -> Value {
            let group = json!({"id": "g", "muted": false, "clients": *self.clients.lock()});
            json!({"groups": [group]})
        }

        fn answer(&self, method: &str, p: &Value) -> Option<Value> {
            let mut clients = self.clients.lock();
            let at = clients.iter().position(|c| c["id"] == p["id"]);
            let result = match (method, at) {
                ("Server.GetStatus", _) => {
                    drop(clients);
                    json!({"server": self.status()})
                }
                ("Client.SetLatency", Some(i)) => {
                    clients[i]["config"]["latency"] = p["latency"].clone();
                    json!({"latency": p["latency"]})
                }
                ("Client.SetVolume", Some(i)) => {
                    clients[i]["config"]["volume"] = p["volume"].clone();
                    json!({"volume": p["volume"]})
                }
                ("Server.DeleteClient", Some(i)) => {
                    clients.remove(i);
                    drop(clients);
                    json!({"server": self.status()})
                }
                _ => {
                    return Some(json!({"error": {"code": -32603, "message": "Client not found"}}))
                }
            };
            Some(json!({"jsonrpc": "2.0", "result": result}))
        }

        pub fn call(
            &self,
            method: &'static str,
            params: Option<Value>,
        ) -> std::future::Ready<Option<Value>> {
            let p = params.unwrap_or_default();
            if method != "Server.GetStatus" {
                self.sent.lock().push(format!("{method} {p}"));
            }
            let refused = *self.refuses.lock() == method;
            std::future::ready((!refused).then(|| self.answer(method, &p)).flatten())
        }

        /// What was ordered since the last look.
        pub fn orders(&self) -> Vec<String> {
            std::mem::take(&mut *self.sent.lock())
        }

        fn of(&self, id: &str) -> ClientSync {
            let status = json!({"result": {"server": self.status()}});
            let all = snapctl::parse_clients(&status);
            all.into_iter().find(|c| c.id == id).unwrap()
        }

        fn change(&self, id: &str, pointer: &str, value: Value) {
            let mut clients = self.clients.lock();
            let c = clients.iter_mut().find(|c| c["id"] == id).unwrap();
            *c.pointer_mut(pointer).unwrap() = value;
        }
    }

    fn parsed(clients: Vec<Value>) -> Vec<ClientSync> {
        let server = json!({"groups": [{"clients": clients}]});
        snapctl::parse_clients(&json!({"result": {"server": server}}))
    }

    /// The care over several rounds: what it has seen itself, and how far its clock is.
    struct Care {
        seen: Seen,
        start: Instant,
        after: Duration,
        clock_ok: bool,
    }

    impl Care {
        fn new() -> Self {
            Self {
                seen: Seen::default(),
                start: Instant::now(),
                after: Duration::ZERO,
                clock_ok: true,
            }
        }

        /// Time passes, here and at snapserver alike.
        fn wait(&mut self, secs: u64) {
            self.after += Duration::from_secs(secs);
        }

        async fn round(&mut self, fake: &Fake, db: &Db) -> Option<Vec<ClientSync>> {
            let r = Round {
                db,
                now: NOW + self.after.as_secs() as i64,
                at: self.start + self.after,
                clock_ok: self.clock_ok,
                max_latency: 800,
            };
            round(|m, p| fake.call(m, p), &r, &mut self.seen).await
        }
    }

    /// One round of a care that has just started.
    async fn a_round(fake: &Fake, db: &Db) -> Option<Vec<ClientSync>> {
        Care::new().round(fake, db).await
    }

    const UNMUTE_SECS: u64 = UNMUTE_AFTER.as_secs();

    fn latency(id: &str, ms: i32) -> String {
        format!("Client.SetLatency {}", json!({"id": id, "latency": ms}))
    }

    fn volume(id: &str, percent: u8, muted: bool) -> String {
        let volume = json!({"muted": muted, "percent": percent});
        format!("Client.SetVolume {}", json!({"id": id, "volume": volume}))
    }

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn the_same_machine_also_as_an_ipv4_address_in_ipv6() {
        assert!(same_machine("10.0.0.5", "10.0.0.5"));
        assert!(same_machine("::ffff:10.0.0.5", "10.0.0.5"));
        assert!(same_machine("10.0.0.5", "::ffff:10.0.0.5"));
        assert!(!same_machine("10.0.0.5", "10.0.0.6"));
        assert!(!same_machine("", ""), "unknown is nobody's machine");
        assert_eq!(machine("fe80::1"), "fe80::1");
    }

    #[test]
    fn what_a_client_is_to_the_owner() {
        let all = parsed(vec![
            client("tv", "tv", "10.0.0.5"),
            snapweb("tv-web", "10.0.0.5"),
            away(snapweb("tv-old", "10.0.0.5"), 60),
            snapweb("phone", "10.0.0.9"),
            away(client("hall", "hall", "10.0.0.6"), 60),
            away(snapweb("hall-web", "10.0.0.6"), 60),
            away(snapweb("nowhere", ""), 60),
            // Two speakers of the device: one being there does not excuse the other.
            client("geb-bt", "pi", "127.0.0.1"),
            away(client("geb-bt-aa", "pi", "127.0.0.1"), 60),
        ]);
        let state = |id: &str| state_of(all.iter().find(|c| c.id == id).unwrap(), &all);
        assert_eq!(state("tv"), State::Connected);
        assert_eq!(state("tv-web"), State::Double);
        assert_eq!(state("tv-old"), State::Stale);
        assert_eq!(state("phone"), State::Connected, "Snapweb alone plays");
        assert_eq!(state("hall"), State::Missing);
        assert_eq!(state("hall-web"), State::Missing, "nothing plays there");
        assert_eq!(state("nowhere"), State::Stale);
        assert_eq!(state("geb-bt"), State::Connected);
        assert_eq!(state("geb-bt-aa"), State::Missing);
        assert_eq!(serde_json::to_string(&State::Double).unwrap(), "\"double\"");
    }

    #[test]
    fn gone_is_counted_from_when_snapserver_last_saw_the_client() {
        let all = parsed(vec![
            client("here", "a", "1"),
            away(client("gone", "b", "2"), 90),
            away(client("ahead", "c", "3"), -5),
            with(
                away(client("unknown", "d", "4"), 0),
                "/lastSeen/sec",
                json!(0),
            ),
        ]);
        let gone: Vec<_> = all.iter().map(|c| gone_s(c, NOW)).collect();
        assert_eq!(gone, [None, Some(90), Some(0), None]);
    }

    #[test]
    fn only_a_connected_client_with_another_target_gets_its_latency() {
        let all = parsed(vec![
            with(client("right", "a", "1"), "/config/latency", json!(120)),
            client("wrong", "b", "2"),
            client("free", "c", "3"),
            away(client("away", "d", "4"), 60),
            client("too-much", "e", "5"),
            client("negative", "f", "6"),
        ]);
        let targets = [
            ("right", 120),
            ("wrong", 140),
            ("away", 100),
            ("too-much", 801),
            ("negative", -1),
            ("nobody", 50),
        ];
        let targets = targets.into_iter().map(|(id, ms)| (id.to_string(), ms));
        let fixes = latency_fixes(&all, &targets.collect(), 800);
        assert_eq!(fixes, [("wrong".to_string(), 140)]);
    }

    #[test]
    fn the_plan_for_the_snapweb_clients() {
        let all = parsed(vec![
            client("tv", "tv", "10.0.0.5"),
            snapweb("loud", "10.0.0.5"),
            // Muted by somebody else next to a native client: theirs, and it stays so.
            with(
                snapweb("silent", "10.0.0.5"),
                "/config/volume",
                json!({"muted": true, "percent": 40}),
            ),
            with(
                snapweb("known", "10.0.0.5"),
                "/config/volume/muted",
                json!(true),
            ),
            // Their snapclient is gone.
            away(client("hall", "hall", "10.0.0.6"), 60),
            with(
                snapweb("alone", "10.0.0.6"),
                "/config/volume",
                json!({"muted": true, "percent": 70}),
            ),
            with(
                snapweb("just-alone", "10.0.0.6"),
                "/config/volume/muted",
                json!(true),
            ),
            snapweb("audible", "10.0.0.6"),
            with(
                away(snapweb("later", "10.0.0.6"), 60),
                "/config/volume/muted",
                json!(true),
            ),
            // Muted by somebody else: theirs.
            with(
                snapweb("theirs", "10.0.0.7"),
                "/config/volume/muted",
                json!(true),
            ),
        ]);
        let ours = set(&[
            "known",
            "alone",
            "just-alone",
            "audible",
            "later",
            "deleted",
        ]);
        let waited = |id: &str| id != "just-alone";
        let plan = mutes(&all, &ours, waited);
        assert_eq!(plan.mute, [("loud".to_string(), 100)]);
        assert_eq!(plan.unmute, [("alone".to_string(), 70)]);
        assert_eq!(plan.forget, ["audible", "deleted"]);
        let nobodys = mutes(&all, &set(&[]), |_| true);
        assert_eq!(nobodys.unmute, [], "never one that is not ours");
        assert_eq!(nobodys.mute, [("loud".to_string(), 100)]);
        assert_eq!(nobodys.forget, [] as [&str; 0], "and none becomes ours");
    }

    #[test]
    fn the_care_counts_only_what_it_has_seen_without_a_break() {
        let muted = |c: Value| with(c, "/config/volume/muted", json!(true));
        let tv = client("tv", "tv", "10.0.0.5");
        let (web, theirs) = (snapweb("web", "10.0.0.5"), snapweb("theirs", "10.0.0.5"));
        let gone = parsed(vec![
            away(tv.clone(), 5),
            muted(web.clone()),
            muted(theirs.clone()),
        ]);
        let back = parsed(vec![tv, muted(web), muted(theirs)]);
        let ours = set(&["web"]);
        let (mut seen, t0) = (Seen::default(), Instant::now());
        let at = |secs| t0 + Duration::from_secs(secs);
        assert!(!seen.may_unmute("web", at(0)), "never seen alone");
        seen.look(&gone, &ours, at(0));
        assert!(!seen.may_unmute("web", at(UNMUTE_SECS - 1)));
        assert!(seen.may_unmute("web", at(UNMUTE_SECS)));
        assert!(!seen.may_unmute("theirs", at(999)), "not ours: not counted");
        assert!(!seen.away_long("tv", at(DEAD_FOR.as_secs() - 1)));
        assert!(seen.away_long("tv", at(DEAD_FOR.as_secs())));
        // Back for one look: both times start anew.
        seen.look(&back, &ours, at(3));
        assert!(!seen.may_unmute("web", at(999)) && !seen.away_long("tv", at(999)));
        seen.look(&gone, &ours, at(6));
        assert!(!seen.may_unmute("web", at(UNMUTE_SECS + 5)));
        assert!(seen.may_unmute("web", at(UNMUTE_SECS + 6)));
        assert!(!seen.away_long("tv", at(DEAD_FOR.as_secs() + 5)));
    }

    #[test]
    fn whom_the_owner_set_up() {
        let db = db::open_in_memory();
        sync::update_baseline(&db, "tv", 120).unwrap();
        let speaker = speakers::add(&db, "AA:BB:CC:DD:EE:FF", "Bathroom").unwrap();
        let here = set_up_here(&db);
        assert_eq!(here, set(&["tv", &speaker.id()]));
        let named = with(snapweb("wall", "10.0.0.7"), "/config/name", json!("Wall"));
        let all = parsed(vec![
            client("tv", "tv", "10.0.0.5"),
            named,
            snapweb("phone", "10.0.0.9"),
            client(&speaker.id(), "pi", "127.0.0.1"),
        ]);
        let kept: Vec<_> = all.iter().map(|c| kept(c, &here)).collect();
        assert_eq!(kept, [true, true, false, true]);
    }

    #[test]
    fn only_old_snapweb_clients_that_nobody_set_up_are_dead() {
        let old = |id: &str| away(snapweb(id, "1"), DEAD_AFTER + 1);
        let all = parsed(vec![
            old("old"),
            away(snapweb("recent", "1"), DEAD_AFTER),
            away(client("native", "tv", "2"), DEAD_AFTER + 1),
            with(snapweb("connected", "3"), "/lastSeen/sec", json!(1)),
            with(away(snapweb("undated", "4"), 0), "/lastSeen/sec", json!(0)),
            with(old("named"), "/config/name", json!("Wall")),
            old("measured"),
            old("not-seen-away"),
        ]);
        let here = set(&["measured"]);
        let seen_away = |id: &str| id != "not-seen-away";
        assert_eq!(dead(&all, &here, NOW, seen_away), ["old"]);
        assert_eq!(dead(&all, &here, NOW, |_| false), [] as [&str; 0]);
    }

    #[test]
    fn a_client_is_reported_after_five_minutes_and_no_longer_once_it_is_back() {
        let mut gone = Gone::default();
        let t0 = Instant::now();
        let here = set(&["hall", "attic", "geb-bt"]);
        let hall = |there: bool| {
            let hall = client("hall", "Hall", "10.0.0.6");
            let bt = away(client("geb-bt", "pi", "127.0.0.1"), 9999);
            let attic = away(client("attic", "Attic", "10.0.0.8"), 9999);
            let stale = away(snapweb("old", ""), 9999);
            // A phone that once opened Snapweb, and a machine nobody set up: not expected.
            let phone = away(snapweb("phone", "10.0.0.9"), 9999);
            let guest = away(client("guest", "Guest", "10.0.0.10"), 9999);
            parsed(vec![
                if there { hall } else { away(hall, 9999) },
                bt,
                attic,
                stale,
                phone,
                guest,
            ])
        };
        let just_before = MISSING_AFTER - Duration::from_secs(1);
        assert_eq!(
            gone.overdue(&hall(false), &here, t0),
            [] as [&str; 0],
            "however long ago"
        );
        assert_eq!(
            gone.overdue(&hall(false), &here, t0 + just_before),
            [] as [&str; 0]
        );
        assert_eq!(
            gone.overdue(&hall(false), &here, t0 + MISSING_AFTER),
            ["Attic", "Hall"]
        );
        assert_eq!(
            gone.overdue(&hall(true), &here, t0 + MISSING_AFTER),
            ["Attic"]
        );
        // Gone again: the time starts anew.
        let t1 = t0 + MISSING_AFTER + Duration::from_secs(1);
        assert_eq!(gone.overdue(&hall(false), &here, t1), ["Attic"]);
        assert_eq!(
            gone.overdue(&hall(false), &here, t1 + MISSING_AFTER),
            ["Attic", "Hall"]
        );
        assert_eq!(gone.0.len(), 2, "nothing is kept about the others");
        // snapserver is down: nothing is claimed, and nothing is forgotten.
        let t2 = t1 + MISSING_AFTER + Duration::from_secs(1);
        assert_eq!(gone.report(None, &here, t2), [] as [&str; 0]);
        assert_eq!(
            gone.report(Some(&hall(false)), &here, t2),
            ["Attic", "Hall"]
        );
    }

    /// A screen with a name of its own in snapserver is expected like one with a stored latency;
    /// a phone that looked in once is not, however long it stays away.
    #[test]
    fn only_a_client_somebody_set_up_is_missed() {
        let wall = with(snapweb("wall", "10.0.0.7"), "/config/name", json!("Wall"));
        let all = parsed(vec![
            away(wall, 9999),
            away(snapweb("phone", "10.0.0.9"), 9999),
            away(client("tv", "TV", "10.0.0.5"), 9999),
        ]);
        let (mut gone, t0) = (Gone::default(), Instant::now());
        let later = t0 + MISSING_AFTER;
        assert_eq!(gone.overdue(&all, &set(&[]), t0), [] as [&str; 0]);
        assert_eq!(gone.overdue(&all, &set(&[]), later), ["Wall"]);
        let (mut gone, here) = (Gone::default(), set(&["tv"]));
        gone.overdue(&all, &here, t0);
        assert_eq!(gone.overdue(&all, &here, later), ["TV", "Wall"]);
    }

    #[test]
    fn the_problem_names_who_is_missing() {
        assert_eq!(problem(&[]), None);
        let p = problem(&["Hall".into(), "Kitchen".into()]).unwrap();
        assert_eq!((p.id, p.level), ("listeners", problems::Level::Warn));
        assert_eq!(p.text, "Not playing along: Hall, Kitchen.");
        // The app can say both in its language.
        let found = crate::i18n::find(&p.text).unwrap();
        let values = json!({"names": "Hall, Kitchen"});
        assert_eq!(found, json!({"code": "listeners", "values": values}));
        let hint = crate::i18n::find(p.hint.unwrap()).unwrap();
        assert_eq!(hint["code"], "listeners_hint");
    }

    /// As found on the device: snapserver had every latency at 0.
    #[tokio::test]
    async fn the_stored_latency_is_set_again_whenever_snapserver_has_another() {
        let db = db::open_in_memory();
        sync::update_baseline(&db, "geb-bt", 140).unwrap();
        sync::update_baseline(&db, "tv", 120).unwrap();
        sync::update_baseline(&db, "hall", 120).unwrap();
        let fake = Fake::new(vec![
            client("geb-bt", "pi", "127.0.0.1"),
            client("tv", "tv", "10.0.0.5"),
            away(client("hall", "hall", "10.0.0.6"), 60),
            with(
                client("free", "x", "10.0.0.7"),
                "/config/latency",
                json!(33),
            ),
        ]);
        a_round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [latency("geb-bt", 140), latency("tv", 120)]);
        a_round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0], "nothing left to do");
        assert_eq!(fake.of("free").latency_ms, 33, "no target: left alone");
        // The screen in the hall comes back, with what snapserver has for it.
        fake.change("hall", "/connected", json!(true));
        a_round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [latency("hall", 120)]);
        // snapserver lost its state.
        fake.change("tv", "/config/latency", json!(0));
        a_round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [latency("tv", 120)]);
        // It does not take the value: tried again in the next round.
        fake.change("tv", "/config/latency", json!(0));
        *fake.refuses.lock() = "Client.SetLatency";
        a_round(&fake, &db).await.unwrap();
        *fake.refuses.lock() = "";
        a_round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [latency("tv", 120), latency("tv", 120)]);
        let events = db::list_events(&db, 50, Some("audio"), Some("automatic"));
        let restored = events.iter().filter(|e| e.action == "restore-latency");
        assert_eq!(
            restored.count(),
            5,
            "every one that was set, and only those"
        );
    }

    #[tokio::test]
    async fn a_browser_next_to_a_snapclient_is_muted_and_unmuted_when_that_one_is_gone() {
        let db = db::open_in_memory();
        let web = with(
            snapweb("web", "10.0.0.5"),
            "/config/volume/percent",
            json!(60),
        );
        let fake = Fake::new(vec![
            client("tv", "tv", "10.0.0.5"),
            web,
            snapweb("phone", "10.0.0.9"),
        ]);
        let mut care = Care::new();
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 60, true)]);
        assert_eq!(muted_by_us(&db), set(&["web"]));
        assert!(!fake.of("tv").muted && !fake.of("phone").muted);
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0]);

        // The snapclient goes and stays away: the browser is all that plays there.
        fake.change("tv", "/connected", json!(false));
        care.round(&fake, &db).await.unwrap();
        care.wait(UNMUTE_SECS - 1);
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0], "not yet");
        care.wait(1);
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 60, false)]);
        assert_eq!(muted_by_us(&db), set(&[]));
        // And comes back: muted at once.
        fake.change("tv", "/connected", json!(true));
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 60, true)]);

        // The browser leaves while muted and returns after the snapclient has gone.
        fake.change("web", "/connected", json!(false));
        fake.change("tv", "/connected", json!(false));
        care.wait(3600);
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0]);
        assert_eq!(muted_by_us(&db), set(&["web"]), "still ours");
        fake.change("web", "/connected", json!(true));
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0], "seen alone only now");
        care.wait(UNMUTE_SECS);
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 60, false)]);

        let mut events = db::list_events(&db, 50, Some("audio"), Some("automatic"));
        events.sort_by_key(|e| e.id);
        let actions: Vec<_> = events.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(
            actions,
            [
                "mute-double",
                "unmute-double",
                "mute-double",
                "unmute-double"
            ]
        );
    }

    /// The snapclient of a machine drops for a moment (a restart, a gap in the Wi-Fi): its browser
    /// stays silent, or the machine would be heard twice as soon as the snapclient is back.
    #[tokio::test]
    async fn a_snapclient_that_drops_for_a_moment_does_not_unmute_its_browser() {
        let db = db::open_in_memory();
        let fake = Fake::new(vec![
            client("tv", "tv", "10.0.0.5"),
            snapweb("web", "10.0.0.5"),
        ]);
        let mut care = Care::new();
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 100, true)]);
        for _ in 0..3 {
            // Gone at one look, back at the next, again and again.
            fake.change("tv", "/connected", json!(false));
            care.round(&fake, &db).await.unwrap();
            care.wait(UNMUTE_SECS - 1);
            fake.change("tv", "/connected", json!(true));
            care.round(&fake, &db).await.unwrap();
            care.wait(UNMUTE_SECS - 1);
        }
        assert_eq!(fake.orders(), [] as [&str; 0]);
        assert!(fake.of("web").muted);
        assert_eq!(muted_by_us(&db), set(&["web"]));
        // A restart of PiDash while the snapclient is away: the wait starts anew.
        fake.change("tv", "/connected", json!(false));
        care.round(&fake, &db).await.unwrap();
        care.wait(UNMUTE_SECS);
        let mut restarted = Care::new();
        restarted.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0]);
        restarted.wait(UNMUTE_SECS);
        restarted.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 100, false)]);
    }

    /// As found on the device on 28.12.2026: two browsers had been muted by hand next to their
    /// snapclients. They are not PiDash's: they stay muted, with the snapclient and without it.
    #[tokio::test]
    async fn a_browser_muted_by_hand_stays_muted() {
        let db = db::open_in_memory();
        let web = with(
            snapweb("web", "10.0.0.5"),
            "/config/volume/muted",
            json!(true),
        );
        let fake = Fake::new(vec![client("tv", "tv", "10.0.0.5"), web]);
        let mut care = Care::new();
        care.round(&fake, &db).await.unwrap();
        assert_eq!(muted_by_us(&db), set(&[]), "not taken over");
        fake.change("tv", "/connected", json!(false));
        care.round(&fake, &db).await.unwrap();
        care.wait(UNMUTE_SECS * 100);
        care.round(&fake, &db).await.unwrap();
        fake.change("tv", "/connected", json!(true));
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0]);
        assert!(fake.of("web").muted);
        assert_eq!(muted_by_us(&db), set(&[]));
        // Unmuted by hand next to the snapclient: now PiDash mutes it, and it is PiDash's.
        fake.change("web", "/config/volume/muted", json!(false));
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("web", 100, true)]);
        assert_eq!(muted_by_us(&db), set(&["web"]));
    }

    #[tokio::test]
    async fn an_order_that_snapserver_refuses_is_tried_again() {
        let db = db::open_in_memory();
        let fake = Fake::new(vec![
            client("tv", "tv", "10.0.0.5"),
            snapweb("web", "10.0.0.5"),
        ]);
        let mut care = Care::new();
        // A mute that snapserver refuses is not ours.
        *fake.refuses.lock() = "Client.SetVolume";
        care.round(&fake, &db).await.unwrap();
        assert_eq!(muted_by_us(&db), set(&[]));
        *fake.refuses.lock() = "";
        care.round(&fake, &db).await.unwrap();
        assert_eq!(muted_by_us(&db), set(&["web"]));
        fake.orders();
        // An unmute that it refuses leaves the client ours.
        fake.change("tv", "/connected", json!(false));
        care.round(&fake, &db).await.unwrap();
        care.wait(UNMUTE_SECS);
        *fake.refuses.lock() = "Client.SetVolume";
        care.round(&fake, &db).await.unwrap();
        assert_eq!(muted_by_us(&db), set(&["web"]), "not done yet");
        *fake.refuses.lock() = "";
        care.round(&fake, &db).await.unwrap();
        assert_eq!(
            fake.orders(),
            [volume("web", 100, false), volume("web", 100, false)]
        );
        assert!(!fake.of("web").muted);
    }

    /// The clients of a snapserver whose device was off for more than a week: all of them look
    /// dead by the time snapserver gives.
    fn after_a_week_off() -> Vec<Value> {
        let old = |id: &str| away(snapweb(id, "10.0.0.5"), DEAD_AFTER + 60);
        vec![
            client("tv", "tv", "10.0.0.5"),
            old("old"),
            away(snapweb("yesterday", "10.0.0.5"), 86_400),
            away(client("attic", "attic", "10.0.0.8"), DEAD_AFTER + 60),
            with(old("wall"), "/config/name", json!("Wall")),
            old("measured"),
        ]
    }

    #[tokio::test]
    async fn dead_snapweb_clients_are_deleted_after_a_week_of_this_run() {
        let db = db::open_in_memory();
        remember_muted(&db, &set(&["old"]));
        sync::update_baseline(&db, "measured", 90).unwrap();
        let fake = Fake::new(after_a_week_off());
        let mut care = Care::new();
        // The device comes back after a week without power: nobody is deleted at the first look,
        // nor a day later.
        assert_eq!(care.round(&fake, &db).await.unwrap().len(), 6);
        care.wait(86_400);
        assert_eq!(care.round(&fake, &db).await.unwrap().len(), 6);
        assert_eq!(fake.orders(), [] as [&str; 0]);
        // A week of this run, without the time of day: no age is known.
        care.wait(DEAD_FOR.as_secs());
        care.clock_ok = false;
        assert_eq!(care.round(&fake, &db).await.unwrap().len(), 6);
        assert_eq!(fake.orders(), [] as [&str; 0], "no age without the time");
        care.clock_ok = true;

        let left = care.round(&fake, &db).await.unwrap();
        let delete = |id: &str| format!("Server.DeleteClient {}", json!({ "id": id }));
        assert_eq!(fake.orders(), [delete("old"), delete("yesterday")]);
        let ids: Vec<_> = left.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["tv", "attic", "wall", "measured"],
            "a name or a latency keeps it"
        );
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [] as [&str; 0]);
        assert_eq!(muted_by_us(&db), set(&[]), "forgotten with it");
        assert_eq!(sync::targets(&db)["measured"], 90);
    }

    #[tokio::test]
    async fn a_client_that_came_back_in_between_is_not_dead_and_a_refusal_is_tried_again() {
        let db = db::open_in_memory();
        sync::update_baseline(&db, "measured", 90).unwrap();
        let fake = Fake::new(after_a_week_off());
        let mut care = Care::new();
        care.round(&fake, &db).await.unwrap();
        // It plays for a moment in the middle of the week, as snapserver notes too.
        care.wait(DEAD_FOR.as_secs() / 2);
        fake.change("old", "/connected", json!(true));
        care.round(&fake, &db).await.unwrap();
        assert_eq!(fake.orders(), [volume("old", 100, true)], "next to the tv");
        fake.change("old", "/connected", json!(false));
        let seen = NOW + care.after.as_secs() as i64;
        fake.change("old", "/lastSeen/sec", json!(seen));
        care.wait(DEAD_FOR.as_secs() / 2);
        *fake.refuses.lock() = "Server.DeleteClient";
        assert_eq!(care.round(&fake, &db).await.unwrap().len(), 6);
        let delete = format!("Server.DeleteClient {}", json!({"id": "yesterday"}));
        assert_eq!(fake.orders(), std::slice::from_ref(&delete), "not `old`");
        // Refused: it stays in the list and is tried again.
        *fake.refuses.lock() = "";
        assert_eq!(care.round(&fake, &db).await.unwrap().len(), 5);
        assert_eq!(fake.orders(), [delete]);
    }

    #[tokio::test]
    async fn without_an_answer_from_snapserver_nothing_is_done() {
        let db = db::open_in_memory();
        let fake = Fake::new(vec![
            client("tv", "tv", "10.0.0.5"),
            snapweb("web", "10.0.0.5"),
        ]);
        *fake.refuses.lock() = "Server.GetStatus";
        assert_eq!(a_round(&fake, &db).await, None);
        assert_eq!(fake.orders(), [] as [&str; 0]);
    }

    /// What the task leaves for the problem check reaches it through the plugin.
    #[tokio::test]
    async fn the_list_of_the_missing_is_what_the_plugin_reports() {
        use crate::plugins::Plugin;
        let app = crate::test_support::TestApp::new();
        let plugin = app.state.plugins.find::<super::super::Snapcast>();
        assert_eq!(plugin.problem(&app.state), None);
        *plugin.first.chain.missing.lock() = vec!["Hall".into()];
        let p = plugin.problem(&app.state).unwrap();
        assert_eq!(p.text, "Not playing along: Hall.");
    }
}
