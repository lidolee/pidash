//! Controls Samsung MDC displays (e.g. QM43C/QM55C) over the network.
//!
//! Protocol (measured on real displays): plain TCP on port 1515 (no TLS, so "Secured
//! Protocol" must be off). Request `AA cmd id len data… chk`, reply
//! `AA FF id len 'A'|'N' rcmd data… chk`, `chk = sum of the bytes after 0xAA mod 256`.
//! A SET is the same command with data.
//!
//! Structure: a pure codec ([`encode`]/[`parse_reply`]), a **blocking** client with 2 s
//! timeouts ([`Session`]) and, on top, [`read_status`] / [`apply`]. Callers in async code
//! go through `spawn_blocking`.
//!
//! [`encode`]: codec::encode
//! [`parse_reply`]: codec::parse_reply
//! [`Session`]: session::Session

mod codec;
mod command;
mod config;
mod find;
mod session;
mod status;

#[cfg(test)]
pub use codec::checksum;
pub use command::{apply, apply_with, Command, Outcome};
pub use config::{check_restored, valid_host, valid_id, validate, DisplayConfig, KV_KEY};
pub use find::{check, search, Found};
pub use session::{Target, Timeouts};
pub use status::{read_opt, read_status, signal_from, Status};

/// Default port of the MDC protocol.
pub const DEFAULT_PORT: u16 = 1515;

/// MDC command codes (selection).
pub mod cmd {
    pub const STATUS: u8 = 0x00;
    /// `[lamp, temp, brightness_sensor, input_source, temperature, fan]`.
    pub const ERROR_STATUS: u8 = 0x0D;
    pub const POWER: u8 = 0x11;
    pub const VOLUME: u8 = 0x12;
    pub const MUTE: u8 = 0x13;
    pub const INPUT_SOURCE: u8 = 0x14;
    pub const BRIGHTNESS: u8 = 0x25;
    pub const MANUAL_LAMP: u8 = 0x58;
    pub const MODEL_NAME: u8 = 0x8A;
    pub const ENERGY_SAVING: u8 = 0x92;
    pub const NETWORK_STANDBY: u8 = 0xB5;
    pub const PANEL: u8 = 0xF9;
}

/// Energy saving levels (name, MDC code). At any level other than off, the QMC locks the
/// backlight and answers a BRIGHTNESS SET with NAK (measured on the device).
pub const ES_LEVELS: &[(&str, u8)] = &[
    ("off", 0x00),
    ("low", 0x01),
    ("medium", 0x02),
    ("high", 0x03),
    ("picture_off", 0x04),
];
/// Level for "energy saving on" if no earlier level is known.
pub const ES_DEFAULT_LEVEL: u8 = 0x02;

pub fn es_name(code: u8) -> Option<&'static str> {
    ES_LEVELS.iter().find(|(_, c)| *c == code).map(|(n, _)| *n)
}

pub fn es_code(name: &str) -> Option<u8> {
    ES_LEVELS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Allowed input sources (name, MDC code). Deliberately few: which inputs the QMC series
/// really supports has not been verified.
pub const SOURCES: &[(&str, u8)] = &[("hdmi1", 0x21), ("hdmi2", 0x23), ("dp1", 0x25)];

/// Name of the source for an MDC code (known ones only).
pub fn source_name(code: u8) -> Option<&'static str> {
    SOURCES.iter().find(|(_, c)| *c == code).map(|(n, _)| *n)
}

/// Error of an MDC transaction.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MdcError {
    /// Connection dropped.
    #[error("display unreachable: {0}")]
    Io(String),
    /// Timeout while reading. A separate case, because a slow source change is
    /// then confirmed by reading it back.
    #[error("display unreachable: timed out ({0})")]
    Timeout(String),
    /// The display refused the command (NAK, optionally with an error code).
    #[error("display refused command 0x{cmd:02X} (NAK{})", .code.map(|c| format!(" code 0x{c:02X}")).unwrap_or_default())]
    Nak { cmd: u8, code: Option<u8> },
    /// The display only speaks TLS with a PIN (Secured Protocol is on), which PiDash does
    /// not support.
    #[error("display only accepts encrypted connections (Secured Protocol is on)")]
    Secured,
    /// The reply does not match the protocol (checksum, header, wrong command).
    #[error("bad reply: {0}")]
    Protocol(String),
    /// No connection: nothing was sent.
    #[error("{0}")]
    NoConnection(Box<MdcError>),
}

impl MdcError {
    /// Can the display have carried out the command all the same, with only its answer lost?
    pub fn may_have_worked(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Timeout(_) | Self::Protocol(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_saving_level_names() {
        assert_eq!(es_name(0x00), Some("off"));
        assert_eq!(es_name(0x01), Some("low"));
        assert_eq!(es_name(0x02), Some("medium"));
        assert_eq!(es_name(0x03), Some("high"));
        assert_eq!(es_name(0x04), Some("picture_off"));
        assert_eq!(es_name(0x05), None);
        assert_eq!(es_code("medium"), Some(0x02));
        assert_eq!(es_code("nope"), None);
    }
}
