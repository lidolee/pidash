//! Pure codec: checksum, building request frames, parsing reply frames.

use super::MdcError;

/// Checksum: sum of the bytes (after 0xAA) mod 256.
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}

/// Builds a request frame: `AA cmd id len data… chk`.
pub fn encode(command: u8, display_id: u8, data: &[u8]) -> Vec<u8> {
    let len = u8::try_from(data.len()).expect("MDC data > 255 bytes");
    let mut f = Vec::with_capacity(data.len() + 5);
    f.extend_from_slice(&[0xAA, command, display_id, len]);
    f.extend_from_slice(data);
    f.push(checksum(&f[1..]));
    f
}

/// Positive reply: payload after `'A' rcmd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    pub cmd: u8,
    pub data: Vec<u8>,
}

/// Checks and parses a complete reply frame. `Ok(Ack)` for `'A'`, `Err(Nak)` for `'N'`,
/// otherwise `Err(Protocol)`.
pub fn parse_reply(frame: &[u8], expect_cmd: u8, expect_id: u8) -> Result<Ack, MdcError> {
    let bad = |m: &str| Err(MdcError::Protocol(m.to_string()));
    if frame.len() < 7 {
        return bad("frame too short");
    }
    if frame[0] != 0xAA || frame[1] != 0xFF {
        return bad("missing AA FF header");
    }
    let len = frame[3] as usize;
    if frame.len() != 4 + len + 1 || len < 2 {
        return bad("length mismatch");
    }
    let (body, chk) = frame.split_at(frame.len() - 1);
    if checksum(&body[1..]) != chk[0] {
        return bad("checksum mismatch");
    }
    if frame[2] != expect_id {
        return bad("reply from another display id");
    }
    let rcmd = frame[5];
    if rcmd != expect_cmd {
        return Err(MdcError::Protocol(format!(
            "reply for command 0x{rcmd:02X}, expected 0x{expect_cmd:02X}"
        )));
    }
    let data = &frame[6..4 + len];
    match frame[4] {
        b'A' => Ok(Ack {
            cmd: rcmd,
            data: data.to_vec(),
        }),
        b'N' => Err(MdcError::Nak {
            cmd: rcmd,
            code: data.first().copied(),
        }),
        _ => bad("neither ACK nor NAK"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{cmd, status::model_from};
    use super::*;

    #[test]
    fn encode_model_name_request() {
        assert_eq!(
            encode(cmd::MODEL_NAME, 0, &[]),
            [0xAA, 0x8A, 0x00, 0x00, 0x8A]
        );
    }

    #[test]
    fn encode_power_on_set() {
        assert_eq!(
            encode(cmd::POWER, 0, &[1]),
            [0xAA, 0x11, 0x00, 0x01, 0x01, 0x13]
        );
    }

    #[test]
    fn checksum_wraps_mod_256() {
        assert_eq!(checksum(&[0xFF, 0x02]), 0x01);
        assert_eq!(checksum(&[]), 0);
    }

    const QM43C_REPLY: [u8; 12] = [
        0xAA, 0xFF, 0x00, 0x07, 0x41, 0x8A, 0x51, 0x4D, 0x34, 0x33, 0x43, 0x19,
    ];

    #[test]
    fn parse_model_name_ack() {
        let a = parse_reply(&QM43C_REPLY, cmd::MODEL_NAME, 0).unwrap();
        assert_eq!(a.cmd, 0x8A);
        assert_eq!(model_from(&a.data).as_deref(), Some("QM43C"));
    }

    #[test]
    fn parse_rejects_bad_checksum() {
        let mut f = QM43C_REPLY;
        f[11] = 0x18;
        assert!(matches!(
            parse_reply(&f, cmd::MODEL_NAME, 0),
            Err(MdcError::Protocol(m)) if m.contains("checksum")
        ));
    }

    #[test]
    fn parse_rejects_wrong_command_and_id() {
        assert!(matches!(
            parse_reply(&QM43C_REPLY, cmd::POWER, 0),
            Err(MdcError::Protocol(_))
        ));
        assert!(matches!(
            parse_reply(&QM43C_REPLY, cmd::MODEL_NAME, 1),
            Err(MdcError::Protocol(_))
        ));
    }

    #[test]
    fn parse_rejects_truncated_and_bad_header() {
        assert!(parse_reply(&QM43C_REPLY[..8], cmd::MODEL_NAME, 0).is_err());
        let mut f = QM43C_REPLY;
        f[1] = 0x00;
        assert!(parse_reply(&f, cmd::MODEL_NAME, 0).is_err());
    }

    #[test]
    fn parse_nak_with_code() {
        let mut f = vec![0xAA, 0xFF, 0x00, 0x03, 0x4E, 0x71, 0x01];
        f.push(checksum(&f[1..]));
        assert_eq!(
            parse_reply(&f, 0x71, 0),
            Err(MdcError::Nak {
                cmd: 0x71,
                code: Some(0x01)
            })
        );
    }
}
