//! Control commands: validate, translate into MDC bytes and run.

use super::session::{target_lock, Session, Target, Timeouts};
use super::{cmd, es_name, MdcError, ES_DEFAULT_LEVEL, SOURCES};

/// A validated control command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Power(bool),
    Volume(u8),
    Mute(bool),
    Source(u8),
    Brightness(u8),
    Backlight(u8),
    Panel(bool),
    /// Energy saving with a specific level (0x00 = off).
    EnergySaving(u8),
    /// "Energy saving on", level still open, see [`Command::with_es_level`].
    EnergySavingOn,
}

impl Command {
    /// Builds a command from `{action, value}`. The error is the text for the 400 response.
    pub fn parse(action: &str, value: &serde_json::Value) -> Result<Self, String> {
        let flag = || {
            value
                .as_bool()
                .ok_or_else(|| format!("{action}: value must be true or false"))
        };
        let pct = || {
            value
                .as_u64()
                .filter(|v| *v <= 100)
                .map(|v| v as u8)
                .ok_or_else(|| format!("{action}: value must be an integer 0–100"))
        };
        Ok(match action {
            "power" => Command::Power(flag()?),
            "mute" => Command::Mute(flag()?),
            "panel" => Command::Panel(flag()?),
            "volume" => Command::Volume(pct()?),
            "brightness" => Command::Brightness(pct()?),
            "backlight" => Command::Backlight(pct()?),
            "energy_saving" => {
                if flag()? {
                    Command::EnergySavingOn
                } else {
                    Command::EnergySaving(0x00)
                }
            }
            "source" => {
                let name = value.as_str().unwrap_or_default();
                let code = SOURCES
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, c)| *c)
                    .ok_or_else(|| {
                        let names: Vec<&str> = SOURCES.iter().map(|(n, _)| *n).collect();
                        format!("source: value must be one of {}", names.join(", "))
                    })?;
                Command::Source(code)
            }
            _ => return Err(
                "action must be one of power, volume, mute, source, brightness, backlight, panel, energy_saving"
                    .into(),
            ),
        })
    }

    /// Resolves "energy saving on" with the last active level other than off.
    pub fn with_es_level(self, last: Option<u8>) -> Self {
        match self {
            Command::EnergySavingOn => Command::EnergySaving(
                last.filter(|l| *l != 0x00 && es_name(*l).is_some())
                    .unwrap_or(ES_DEFAULT_LEVEL),
            ),
            c => c,
        }
    }

    /// MDC command and data byte.
    pub fn frame_parts(self) -> (u8, u8) {
        match self {
            Command::Power(on) => (cmd::POWER, on as u8),
            Command::Volume(v) => (cmd::VOLUME, v),
            Command::Mute(on) => (cmd::MUTE, on as u8),
            Command::Source(c) => (cmd::INPUT_SOURCE, c),
            Command::Brightness(v) => (cmd::BRIGHTNESS, v),
            Command::Backlight(v) => (cmd::MANUAL_LAMP, v),
            // Panel is inverted: 0x00 = picture on, 0x01 = off.
            Command::Panel(on) => (cmd::PANEL, if on { 0x00 } else { 0x01 }),
            Command::EnergySaving(l) => (cmd::ENERGY_SAVING, l),
            Command::EnergySavingOn => (cmd::ENERGY_SAVING, ES_DEFAULT_LEVEL),
        }
    }
}

/// Side effects of a command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Energy saving level after the command, if known.
    pub energy_saving: Option<u8>,
    /// Level that had to be switched off first for brightness or backlight.
    pub es_overridden: Option<u8>,
}

/// Runs a command with the default timeouts.
pub fn apply(t: &Target, c: Command) -> Result<Outcome, MdcError> {
    apply_with(t, c, &Timeouts::default())
}

/// Runs a command (own session, under the target lock).
///
/// - Brightness/backlight: read energy saving first; if it is on, set 0x92 = 00 before
///   anything else (otherwise the QMC locks the backlight or refuses BRIGHTNESS).
/// - Source: read timeout `source_set`; if it expires, reconnect once and read the source
///   back. If it matches, the change counts as successful.
pub fn apply_with(t: &Target, c: Command, to: &Timeouts) -> Result<Outcome, MdcError> {
    let lock = target_lock(t);
    let _g = lock.lock();
    let (command, data) = c.frame_parts();
    let mut s = Session::connect(t, to.io)?;
    let mut out = Outcome::default();
    match c {
        Command::Brightness(_) | Command::Backlight(_) => {
            let es = s
                .call_opt(cmd::ENERGY_SAVING)?
                .and_then(|d| d.first().copied());
            if let Some(level) = es.filter(|l| *l != 0x00) {
                s.call(cmd::ENERGY_SAVING, &[0x00])?;
                out.es_overridden = Some(level);
            }
            out.energy_saving = es.map(|_| 0x00);
            s.call(command, &[data])?;
        }
        Command::Source(code) => {
            s.set_read_timeout(to.source_set)?;
            match s.call(command, &[data]) {
                Ok(_) => {}
                Err(MdcError::Timeout(m)) => {
                    drop(s);
                    let mut s2 = Session::connect(t, to.io)?;
                    let now = s2.call(cmd::INPUT_SOURCE, &[])?.data.first().copied();
                    if now != Some(code) {
                        return Err(MdcError::Timeout(format!(
                            "{m}; source reads back as {}",
                            now.map(|c| format!("0x{c:02X}"))
                                .unwrap_or_else(|| "nothing".into())
                        )));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Command::EnergySaving(l) => {
            s.call(command, &[data])?;
            out.energy_saving = Some(l);
        }
        _ => {
            s.call(command, &[data])?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    use parking_lot::Mutex;
    use serde_json::json;

    use super::super::checksum;
    use super::*;

    #[test]
    fn command_parse_and_frame_bytes() {
        let c = |a: &str, v| Command::parse(a, &v).map(Command::frame_parts);
        assert_eq!(c("power", json!(true)), Ok((0x11, 1)));
        assert_eq!(c("power", json!(false)), Ok((0x11, 0)));
        assert_eq!(c("mute", json!(true)), Ok((0x13, 1)));
        assert_eq!(c("volume", json!(100)), Ok((0x12, 100)));
        assert_eq!(c("brightness", json!(0)), Ok((0x25, 0)));
        assert_eq!(c("backlight", json!(42)), Ok((0x58, 42)));
        assert_eq!(c("source", json!("hdmi2")), Ok((0x14, 0x23)));
        // Panel is inverted.
        assert_eq!(c("panel", json!(true)), Ok((0xF9, 0x00)));
        assert_eq!(c("panel", json!(false)), Ok((0xF9, 0x01)));
    }

    #[test]
    fn command_parse_rejects_out_of_range_and_unknown() {
        for (a, v) in [
            ("volume", json!(101)),
            ("volume", json!(-1)),
            ("volume", json!(50.5)),
            ("brightness", json!("50")),
            ("power", json!("on")),
            ("power", json!(1)),
            ("source", json!("magicinfo")),
            ("source", json!(0x21)),
            ("reboot", json!(true)),
            ("", json!(null)),
        ] {
            assert!(Command::parse(a, &v).is_err(), "{a} {v}");
        }
    }

    #[test]
    fn energy_saving_command_restores_last_level() {
        let on = Command::parse("energy_saving", &json!(true)).unwrap();
        assert_eq!(on, Command::EnergySavingOn);
        assert_eq!(on.with_es_level(None).frame_parts(), (0x92, 0x02));
        assert_eq!(on.with_es_level(Some(0x03)).frame_parts(), (0x92, 0x03));
        // A remembered level "off" is not a level -> default medium.
        assert_eq!(on.with_es_level(Some(0x00)).frame_parts(), (0x92, 0x02));
        let off = Command::parse("energy_saving", &json!(false)).unwrap();
        assert_eq!(off.with_es_level(Some(0x03)).frame_parts(), (0x92, 0x00));
        assert!(Command::parse("energy_saving", &json!(2)).is_err());
    }

    fn short_timeouts() -> Timeouts {
        Timeouts {
            io: Duration::from_millis(500),
            source_set: Duration::from_millis(150),
        }
    }

    /// Fake for the slow source change: the 1st connection never answers the SET (read
    /// timeout), the 2nd answers GET INPUT_SOURCE with `now`.
    fn slow_source_fake(now: u8) -> (u16, std::sync::Arc<Mutex<Vec<Vec<u8>>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let frames: std::sync::Arc<Mutex<Vec<Vec<u8>>>> = Default::default();
        let rec = frames.clone();
        std::thread::spawn(move || {
            let read_frame = |s: &mut std::net::TcpStream| {
                let mut h = [0u8; 4];
                s.read_exact(&mut h).ok()?;
                let mut rest = vec![0u8; h[3] as usize + 1];
                s.read_exact(&mut rest).ok()?;
                let mut f = h.to_vec();
                f.extend(rest);
                Some(f)
            };
            let (mut a, _) = l.accept().unwrap();
            if let Some(f) = read_frame(&mut a) {
                rec.lock().push(f);
            }
            std::thread::sleep(Duration::from_millis(400));
            drop(a);
            let (mut b, _) = l.accept().unwrap();
            if let Some(f) = read_frame(&mut b) {
                rec.lock().push(f);
                let mut r = vec![0xAA, 0xFF, 0x00, 0x03, b'A', cmd::INPUT_SOURCE, now];
                r.push(checksum(&r[1..]));
                let _ = b.write_all(&r);
            }
        });
        (port, frames)
    }

    fn local(port: u16) -> Target {
        Target {
            host: "127.0.0.1".into(),
            port,
            display_id: 0,
        }
    }

    #[test]
    fn slow_source_switch_is_confirmed_by_readback() {
        let (port, frames) = slow_source_fake(0x21);
        let out = apply_with(&local(port), Command::Source(0x21), &short_timeouts());
        assert_eq!(out, Ok(Outcome::default()));
        assert_eq!(
            *frames.lock(),
            vec![
                vec![0xAA, 0x14, 0x00, 0x01, 0x21, 0x36],
                vec![0xAA, 0x14, 0x00, 0x00, 0x14],
            ]
        );
    }

    #[test]
    fn slow_source_switch_with_wrong_readback_is_a_timeout() {
        let (port, _) = slow_source_fake(0x25);
        let out = apply_with(&local(port), Command::Source(0x21), &short_timeouts());
        assert!(matches!(out, Err(MdcError::Timeout(_))), "{out:?}");
    }
}
