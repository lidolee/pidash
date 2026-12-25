//! "Connect speaker": search for a Bluetooth speaker, pair it and make it the speaker of this
//! device, so that nobody needs a terminal for it.
//!
//! One thing at a time, for everyone who has the page open: [`Bluetooth::now`] says how far it
//! is. A search costs the radio that also plays the music, so it ends after a minute, and
//! sooner if nobody asks for its state any more: a phone that goes dark or loses its
//! network cannot say that it leaves. Connecting goes on by itself. It can be cancelled, and gives
//! way to the call to prayer, until the speaker is chosen; both leave everything as it was.
//!
//! Only a speaker that this search has heard, or that is connected already, can be connected; an
//! address from the network by itself does nothing.

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, Instant};

use crate::output::pipewire::Programs;
use crate::output::Output;

mod bluez;
mod choice;
mod pairing;
#[cfg(test)]
mod tests;

use bluez::{Bluez, Device, Known};
use choice::Choice;
use pairing::Pairing;

/// How long a search lasts: enough to find the button on the speaker.
pub(crate) const SEARCH: Duration = Duration::from_secs(60);

/// How long each part may take.
struct Pace {
    search: Duration,
    /// A page asks every second.
    left: Duration,
    step: Duration,
    /// How long a speaker that was just in the list may take to be heard again.
    again: Duration,
    /// Directly after pairing some speakers are not ready for a connection yet.
    settle: Duration,
    /// Until the sound of the device arrives at the new speaker.
    sound: Duration,
}

const PACE: Pace = Pace {
    search: SEARCH,
    left: Duration::from_secs(10),
    step: Duration::from_secs(1),
    again: Duration::from_secs(20),
    settle: Duration::from_secs(3),
    sound: Duration::from_secs(20),
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    #[default]
    Idle,
    Searching,
    /// The search is over; what it found can still be connected.
    Searched,
    Connecting,
    /// The speaker is chosen and its sound is on the way, or it is being removed: too late to
    /// cancel.
    Saving,
    Connected,
    Failed,
}

impl State {
    fn connecting(self) -> bool {
        matches!(self, State::Connecting | State::Saving)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Failure {
    NoBluetooth,
    NoAnswer,
    /// Connected, but the root helper did not remember it.
    NotSaved,
    /// The call to prayer came near before the speaker was chosen.
    Busy,
}

/// Why something cannot be done now.
#[derive(Debug, PartialEq)]
pub(crate) enum Refused {
    Connecting,
    ByHand,
    NotFound,
    NotSaved,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Found {
    address: String,
    /// Chosen by whoever owns the device: untrusted text.
    name: String,
}

/// What connecting has to know about the rest of the device.
pub(crate) trait Surroundings: Send + Sync + 'static {
    /// The call to prayer plays or is near, so the sound is left alone.
    fn busy(&self) -> bool;
    /// Is it also an additional speaker of the device? Then it stays paired.
    fn also_plays(&self, address: &str) -> bool;
    /// Where the sound goes, to notice when it has arrived at the speaker.
    fn output(&self) -> &dyn Output;
}

/// The speaker of this device; `name` is `None` while the Bluetooth service does not know it.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Speaker {
    address: String,
    connected: bool,
    name: Option<String>,
    /// `false`: the keys are gone, so it cannot come back by itself.
    paired: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Now {
    /// The speaker is set in audio.conf and can only be changed there.
    by_hand: bool,
    error: Option<Failure>,
    found: Vec<Found>,
    /// Nothing is chosen, but this one is connected: paired outside of PiDash.
    other: Option<Found>,
    speaker: Option<Speaker>,
    state: State,
}

#[derive(Default)]
struct Progress {
    state: State,
    error: Option<Failure>,
    found: Vec<Found>,
    /// As last told to a page, so that it can be chosen without a search.
    other: Option<Found>,
    /// Cancels the connection that is being made. Whoever takes it out decides: the page that
    /// leaves, or the job once it is too late for that.
    cancel: Option<oneshot::Sender<()>>,
    /// When a page last asked.
    asked: Option<Instant>,
    /// Number of the job: an old one that is being ended says nothing more.
    job: u64,
    running: Option<JoinHandle<()>>,
}

pub(crate) struct Bluetooth {
    bluez: Bluez,
    choice: Choice,
    pace: Pace,
    progress: Mutex<Progress>,
}

impl Default for Bluetooth {
    #[cfg(not(test))]
    fn default() -> Self {
        Self::with(Programs::default(), Choice::of_this_device(), PACE)
    }

    /// Tests never reach the Bluetooth of the machine they run on.
    #[cfg(test)]
    fn default() -> Self {
        let nowhere = std::path::Path::new("/nonexistent");
        let current = Box::new(|| None);
        let choice = Choice {
            requests: None,
            by_hand: None,
            current,
        };
        Self::with(Programs::fake(nowhere), choice, PACE)
    }
}

impl Bluetooth {
    fn with(programs: Programs, choice: Choice, pace: Pace) -> Self {
        Self {
            bluez: Bluez::new(programs),
            choice,
            pace,
            progress: Mutex::default(),
        }
    }

    /// How far it is. Whoever asks keeps the search running.
    pub(crate) async fn now(&self, around: &dyn Surroundings) -> Now {
        self.progress.lock().asked = Some(Instant::now());
        // Without an adapter BlueZ knows no device, which says nothing about the pairing.
        let known = self.bluez.known().await.filter(|k| k.adapter.is_some());
        let speaker = (self.choice.current)().map(|a| speaker(a, known.as_ref()));
        let mut p = self.progress.lock();
        p.other = match &speaker {
            None if !p.state.connecting() => known.and_then(|k| unchosen(&k, around)),
            _ => None,
        };
        Now {
            by_hand: self.choice.by_hand.is_some(),
            error: p.error,
            found: p.found.clone(),
            other: p.other.clone(),
            speaker,
            state: p.state,
        }
    }

    pub(crate) fn search(self: &Arc<Self>) -> Result<(), Refused> {
        let mut p = self.may_change()?;
        p.found.clear();
        p.asked = Some(Instant::now());
        let own = self.clone();
        begin(&mut p, State::Searching, |job| async move {
            let ended = own.look_around(job).await;
            own.finish(job, ended);
        });
        Ok(())
    }

    /// The page was left. A connection that is being made is cancelled unless the speaker is
    /// already chosen; `Connecting` lasts until everything is as it was.
    pub(crate) fn leave(&self) {
        let mut p = self.progress.lock();
        if let Some(cancel) = p.cancel.take() {
            let _ = cancel.send(());
            p.found.clear();
        } else if !p.state.connecting() {
            end(&mut p);
            p.state = State::Idle;
            p.error = None;
            p.found.clear();
        }
    }

    /// Makes `address` the speaker of this device. `ended` hears whether that worked, but nothing
    /// if it was cancelled.
    pub(crate) fn connect(
        self: &Arc<Self>,
        address: &str,
        around: Arc<dyn Surroundings>,
        ended: impl FnOnce(bool) + Send + 'static,
    ) -> Result<(), Refused> {
        let mut p = self.may_change()?;
        let mut seen = p.found.iter().chain(&p.other);
        let address = seen.find(|f| f.address == address);
        let address = address.ok_or(Refused::NotFound)?.address.clone();
        let (cancel, cancelled) = oneshot::channel();
        let own = self.clone();
        begin(&mut p, State::Connecting, |job| async move {
            let done = own.take(&address, around.as_ref(), cancelled).await;
            if done != Ok(State::Idle) {
                ended(done.is_ok());
            }
            own.finish(job, done);
        });
        p.cancel = Some(cancel);
        Ok(())
    }

    /// The device has no speaker of its own choice any more.
    pub(crate) async fn remove(&self, around: &dyn Surroundings) -> Result<(), Refused> {
        let (address, job) = {
            let mut p = self.may_change()?;
            let Some(address) = (self.choice.current)() else {
                return Ok(());
            };
            // Nobody else begins something until this is over.
            end(&mut p);
            p.state = State::Saving;
            p.error = None;
            p.found.clear();
            (address, p.job)
        };
        // First the choice, otherwise the reconnect of the root timer could bring it back.
        let removed = self.choice.store(None).await;
        if removed {
            self.dismiss(&address, around).await;
        }
        self.finish(job, Ok(State::Idle));
        removed.then_some(()).ok_or(Refused::NotSaved)
    }

    fn may_change(&self) -> Result<parking_lot::MutexGuard<'_, Progress>, Refused> {
        if self.choice.by_hand.is_some() {
            return Err(Refused::ByHand);
        }
        let p = self.progress.lock();
        match p.state {
            state if state.connecting() => Err(Refused::Connecting),
            _ => Ok(p),
        }
    }

    fn finish(&self, job: u64, done: Result<State, Failure>) {
        let mut p = self.progress.lock();
        if p.job == job {
            p.state = done.unwrap_or(State::Failed);
            p.error = done.err();
            p.cancel = None;
        }
    }

    fn pairing(&self) -> Pairing<'_> {
        Pairing {
            bluez: &self.bluez,
            pace: &self.pace,
        }
    }

    /// Searches and notes what it hears, until time is up or nobody looks any more.
    async fn look_around(&self, job: u64) -> Result<State, Failure> {
        self.pairing().ready().await?;
        let collect = async {
            loop {
                sleep(self.pace.step).await;
                let known = self.bluez.known().await.unwrap_or_default();
                let mut p = self.progress.lock();
                if p.job != job || p.asked.is_none_or(|at| at.elapsed() > self.pace.left) {
                    return;
                }
                add_heard(&mut p.found, &known);
            }
        };
        tokio::select! {
            () = self.bluez.search(self.pace.search) => {}
            () = collect => {}
        }
        Ok(State::Searched)
    }

    /// The whole job of [`Self::connect`]. `Idle`: cancelled.
    async fn take(
        &self,
        address: &str,
        around: &dyn Surroundings,
        cancelled: oneshot::Receiver<()>,
    ) -> Result<State, Failure> {
        let pairing = self.pairing();
        let known = pairing.ready().await?;
        let was = known.device(address).cloned().unwrap_or_default();
        let former = (self.choice.current)();
        let done = self.choose(address, around, cancelled).await;
        if done != Ok(State::Connected) {
            // Nothing half done stays behind: such a speaker would keep connecting by itself.
            let needed = former.as_deref() == Some(address) || around.also_plays(address);
            pairing.undo(address, &was, needed).await;
            return done;
        }
        // Otherwise the former speaker keeps connecting by itself.
        if let Some(former) = former.filter(|f| f != address) {
            self.dismiss(&former, around).await;
        }
        self.await_sound(around.output()).await;
        done
    }

    /// Connects the speaker and has it remembered. That starts the audio chain again, so it is the
    /// last moment to give way.
    async fn choose(
        &self,
        address: &str,
        around: &dyn Surroundings,
        cancelled: oneshot::Receiver<()>,
    ) -> Result<State, Failure> {
        let pairing = self.pairing();
        let busy = async {
            while !around.busy() {
                sleep(self.pace.step).await;
            }
        };
        tokio::select! {
            joined = pairing.join(address) => joined?,
            _ = cancelled => return Ok(State::Idle),
            // Pairing keeps the radio busy that also plays the call to prayer.
            () = busy => return Err(Failure::Busy),
        }
        if around.busy() {
            return Err(Failure::Busy);
        }
        if !self.too_late_to_cancel() {
            return Ok(State::Idle);
        }
        match self.choice.store(Some(address)).await {
            true => Ok(State::Connected),
            false => Err(Failure::NotSaved),
        }
    }

    /// From here on the job runs to its end. `false`: it was cancelled just before.
    fn too_late_to_cancel(&self) -> bool {
        let mut p = self.progress.lock();
        let in_time = p.cancel.take().is_some();
        if in_time {
            p.state = State::Saving;
        }
        in_time
    }

    /// The parts of the audio chain start again and look for the speaker.
    async fn await_sound(&self, output: &dyn Output) {
        sleep(self.pace.settle).await;
        let arrives = async {
            while output.connected().await != Some(true) {
                sleep(self.pace.step).await;
            }
        };
        let arrived = tokio::time::timeout(self.pace.sound, arrives).await;
        if arrived.is_err() {
            tracing::warn!("Bluetooth speaker connected, but no sound arrives there yet");
        }
    }

    /// `address` is no longer the speaker of this device.
    async fn dismiss(&self, address: &str, around: &dyn Surroundings) {
        if !around.also_plays(address) {
            self.pairing().forget(address).await;
        }
    }
}

fn speaker(address: String, known: Option<&Known>) -> Speaker {
    let device = known.and_then(|k| k.device(&address));
    Speaker {
        connected: device.is_some_and(|d| d.connected),
        name: device.and_then(|d| d.name.clone()),
        paired: known.is_none() || device.is_some_and(|d| d.paired),
        address,
    }
}

/// A connected speaker that nobody has chosen in PiDash.
fn unchosen(known: &Known, around: &dyn Surroundings) -> Option<Found> {
    let stray = |d: &&Device| d.speaker && d.connected && !around.also_plays(&d.address);
    known.devices.iter().find(stray).map(|d| Found {
        address: d.address.clone(),
        name: d.name.clone().unwrap_or_else(|| d.address.clone()),
    })
}

/// Speakers in the order in which they were heard, so that no row moves under a finger. One that
/// has not told its name yet comes later.
fn add_heard(found: &mut Vec<Found>, known: &Known) {
    for d in known.devices.iter().filter(|d| d.speaker && d.here) {
        let is_new = !found.iter().any(|f| f.address == d.address);
        if let (true, Some(name)) = (is_new, &d.name) {
            found.push(Found {
                address: d.address.clone(),
                name: name.clone(),
            });
        }
    }
}

/// Starts a job in the place of the one before.
fn begin<F>(p: &mut Progress, state: State, work: impl FnOnce(u64) -> F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    end(p);
    p.state = state;
    p.error = None;
    p.running = Some(tokio::spawn(work(p.job)));
}

/// Ends the running job; with it the search of BlueZ ends.
fn end(p: &mut Progress) {
    p.job += 1;
    p.cancel = None;
    if let Some(running) = p.running.take() {
        running.abort();
    }
}
