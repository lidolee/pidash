//! Reads the live state of a display.

use std::time::Duration;

use super::session::{target_lock, Session, Target, Timeouts};
use super::{cmd, es_name, source_name, MdcError};

/// Live state of a display.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    pub power: bool,
    pub volume: u8,
    pub mute: bool,
    /// Known source name (`hdmi1`/`hdmi2`/`dp1`) or `null`.
    pub source: Option<&'static str>,
    pub source_code: u8,
    pub brightness: Option<u8>,
    pub backlight: Option<u8>,
    /// Panel (picture) on? MDC: 0x00 = on, 0x01 = off (inverted).
    pub panel: Option<bool>,
    pub model: Option<String>,
    /// Energy saving level (`off|low|medium|high|picture_off`) or `null`.
    pub energy_saving: Option<&'static str>,
    /// Network standby (needed to switch the display back on over the network).
    pub network_standby: Option<bool>,
    /// Is there a signal on the selected input? (ERROR_STATUS byte[3] == 0.)
    pub signal: Option<bool>,
    /// Is a signal recovery running? (Set by the API from its registry.)
    pub recovering: bool,
}

/// Evaluates the STATUS payload (`power, volume, mute, input, …`).
fn status_from(d: &[u8]) -> Result<Status, MdcError> {
    if d.len() < 4 {
        return Err(MdcError::Protocol("STATUS reply too short".into()));
    }
    Ok(Status {
        power: d[0] == 1,
        volume: d[1],
        mute: d[2] == 1,
        source: source_name(d[3]),
        source_code: d[3],
        brightness: None,
        backlight: None,
        panel: None,
        model: None,
        energy_saving: None,
        network_standby: None,
        signal: None,
        recovering: false,
    })
}

/// Signal from the ERROR_STATUS payload: byte[3] (input source error) 00 = signal, otherwise
/// none; too short = unknown. Measured on a QM55C: `00 00 02 01 2e 02` without a signal,
/// `00 00 02 00 2e 02` with one.
pub fn signal_from(d: &[u8]) -> Option<bool> {
    d.get(3).map(|b| *b == 0x00)
}

/// Model name from the payload (ASCII, null bytes and whitespace trimmed).
pub(super) fn model_from(d: &[u8]) -> Option<String> {
    let s: String = String::from_utf8_lossy(d)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// Reads the status: STATUS is required, the other values are optional (a NAK leaves the
/// field `null`).
pub fn read_status(t: &Target) -> Result<Status, MdcError> {
    let lock = target_lock(t);
    let _g = lock.lock();
    let mut s = Session::connect(t, Timeouts::default().io)?;
    let mut st = status_from(&s.call(cmd::STATUS, &[])?.data)?;
    let first = |v: Option<Vec<u8>>| v.and_then(|d| d.first().copied());
    st.brightness = first(s.call_opt(cmd::BRIGHTNESS)?);
    st.backlight = first(s.call_opt(cmd::MANUAL_LAMP)?);
    st.panel = first(s.call_opt(cmd::PANEL)?).map(|b| b == 0x00);
    st.model = s.call_opt(cmd::MODEL_NAME)?.and_then(|d| model_from(&d));
    st.energy_saving = first(s.call_opt(cmd::ENERGY_SAVING)?).and_then(es_name);
    st.network_standby = first(s.call_opt(cmd::NETWORK_STANDBY)?).map(|b| b == 0x01);
    st.signal = s.call_opt(cmd::ERROR_STATUS)?.and_then(|d| signal_from(&d));
    Ok(st)
}

/// Reads a single value (own session, under the target lock); NAK = `None`.
pub fn read_opt(t: &Target, io: Duration, command: u8) -> Result<Option<Vec<u8>>, MdcError> {
    let lock = target_lock(t);
    let _g = lock.lock();
    Session::connect(t, io)?.call_opt(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_payload_decodes() {
        let s = status_from(&[0x01, 0x14, 0x00, 0x25, 0x10, 0x00, 0x00]).unwrap();
        assert!(s.power);
        assert_eq!(s.volume, 20);
        assert!(!s.mute);
        assert_eq!(s.source, Some("dp1"));
        assert_eq!(s.source_code, 0x25);
        assert!(status_from(&[1, 2]).is_err());
    }

    #[test]
    fn status_reads_energy_saving_and_network_standby() {
        let s = status_from(&[0x00, 0x08, 0x00, 0x25]).unwrap();
        assert_eq!((s.energy_saving, s.network_standby), (None, None));
    }
}
