//! One speaker, step by step: find it, pair it, connect it, and put things back if that fails.

use tokio::time::sleep;

use super::bluez::{Bluez, Device, Known};
use super::{Failure, Pace};

pub(super) struct Pairing<'a> {
    pub bluez: &'a Bluez,
    pub pace: &'a Pace,
}

impl Pairing<'_> {
    /// Bluetooth is there and switched on.
    pub(super) async fn ready(&self) -> Result<Known, Failure> {
        let known = self.bluez.known().await.ok_or(Failure::NoBluetooth)?;
        let adapter = known.adapter.as_ref().ok_or(Failure::NoBluetooth)?;
        if !adapter.powered && !self.bluez.switch_on(adapter).await {
            return Err(Failure::NoBluetooth);
        }
        Ok(known)
    }

    /// Paired, trusted and connected.
    pub(super) async fn join(&self, address: &str) -> Result<(), Failure> {
        let mut device = self.hear(address).await?;
        if device.paired {
            if device.connected || self.connect(&device).await {
                self.bluez.trust(&device).await;
                return Ok(());
            }
            // The speaker no longer knows this device, for example after a reset. The old keys
            // would be refused forever, so begin anew. But only if it can be heard, which means
            // that it waits to be paired: one that is switched off or plays for a phone keeps
            // its keys.
            let heard = self.search(address).await?;
            self.bluez.forget(&heard).await;
            device = self.search(address).await?;
        }
        if !self.bluez.pair(&device).await {
            return Err(Failure::NoAnswer);
        }
        self.bluez.trust(&device).await;
        match self.connect(&device).await {
            true => Ok(()),
            false => Err(Failure::NoAnswer),
        }
    }

    /// In two attempts: directly after pairing, or with a fault on the radio, the first may fail.
    async fn connect(&self, device: &Device) -> bool {
        if self.bluez.connect(device).await {
            return true;
        }
        sleep(self.pace.settle).await;
        self.bluez.connect(device).await
    }

    /// The speaker as BlueZ knows it. BlueZ forgets a device that is not paired half a minute
    /// after the search, so search for it again if needed.
    async fn hear(&self, address: &str) -> Result<Device, Failure> {
        let known = self.bluez.known().await.unwrap_or_default();
        match known.device(address) {
            Some(d) => Ok(d.clone()),
            None => self.search(address).await,
        }
    }

    async fn search(&self, address: &str) -> Result<Device, Failure> {
        let heard = async {
            loop {
                sleep(self.pace.step).await;
                let known = self.bluez.known().await.unwrap_or_default();
                if let Some(d) = known.device(address).filter(|d| d.here) {
                    return d.clone();
                }
            }
        };
        tokio::select! {
            () = self.bluez.search(self.pace.again) => Err(Failure::NoAnswer),
            device = heard => Ok(device),
        }
    }

    /// Back to what it `was` before [`Self::join`]. `needed`: it plays for this device anyway, so
    /// a connection is welcome.
    pub(super) async fn undo(&self, address: &str, was: &Device, needed: bool) {
        if !was.paired {
            self.forget(address).await;
        } else if !was.connected && !needed {
            let known = self.bluez.known().await.unwrap_or_default();
            if let Some(d) = known.device(address).filter(|d| d.connected) {
                self.bluez.disconnect(d).await;
            }
        }
    }

    pub(super) async fn forget(&self, address: &str) {
        let known = self.bluez.known().await.unwrap_or_default();
        if let Some(d) = known.device(address) {
            self.bluez.forget(d).await;
        }
    }
}
