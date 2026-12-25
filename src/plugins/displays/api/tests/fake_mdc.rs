//! Fake MDC server for the HTTP tests.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::plugins::displays::mdc::checksum;

/// The fake server's reply to a GET (without data).
#[derive(Clone)]
pub(super) enum FakeReply {
    Ack(Vec<u8>),
    Nak(u8),
}

pub(super) type Frames = Arc<Mutex<Vec<Vec<u8>>>>;

fn reply_frame(id: u8, ack: bool, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![
        0xAA,
        0xFF,
        id,
        (data.len() + 2) as u8,
        if ack { b'A' } else { b'N' },
        cmd,
    ];
    f.extend_from_slice(data);
    f.push(checksum(&f[1..]));
    f
}

/// Starts a fake MDC server. GETs are answered from `gets` (NAK if the command is missing),
/// SETs with ACK and echo unless the command is in `nak_sets`. Returns the port and all
/// request frames received.
pub(super) fn fake_mdc(gets: HashMap<u8, FakeReply>, nak_sets: Vec<u8>) -> (u16, Frames) {
    fake_mdc_hook(gets, nak_sets, |_, _, _| {})
}

/// Mutable state of the fake; tests may change it from outside.
pub(super) struct FakeState {
    pub(super) gets: HashMap<u8, FakeReply>,
    /// "Unreachable" until then: a frame is read and recorded, then the connection is closed
    /// without a reply (like port 1515 right after turning on).
    pub(super) down_until: Option<std::time::Instant>,
    /// The next SET is carried out, but its answer gets lost.
    pub(super) lose_answer: bool,
}

pub(super) type Shared = Arc<Mutex<FakeState>>;

/// Like [`fake_mdc`], but `hook(cmd, data, gets)` sees every SET and may change later GET
/// replies (e.g. a signal after turning on).
pub(super) fn fake_mdc_hook(
    gets: HashMap<u8, FakeReply>,
    nak_sets: Vec<u8>,
    hook: impl Fn(u8, &[u8], &mut HashMap<u8, FakeReply>) + Send + 'static,
) -> (u16, Frames) {
    let (port, frames, _) = fake_mdc_ctl(gets, nak_sets, move |c, d, st| hook(c, d, &mut st.gets));
    (port, frames)
}

/// Fake whose state can be controlled from outside; `hook` sees every SET that is answered.
pub(super) fn fake_mdc_ctl(
    gets: HashMap<u8, FakeReply>,
    nak_sets: Vec<u8>,
    hook: impl Fn(u8, &[u8], &mut FakeState) + Send + 'static,
) -> (u16, Frames, Shared) {
    let state: Shared = Arc::new(Mutex::new(FakeState {
        gets,
        down_until: None,
        lose_answer: false,
    }));
    let st = state.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let frames: Frames = Arc::default();
    let rec = frames.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { return };
            loop {
                let mut head = [0u8; 4];
                if s.read_exact(&mut head).is_err() {
                    break;
                }
                let mut rest = vec![0u8; head[3] as usize + 1];
                if s.read_exact(&mut rest).is_err() {
                    break;
                }
                let mut frame = head.to_vec();
                frame.extend_from_slice(&rest);
                rec.lock().push(frame);
                let mut st = st.lock();
                if st.down_until.is_some_and(|u| std::time::Instant::now() < u) {
                    break; // "unreachable": no reply, connection closed
                }
                let (cmd, id, data) = (head[1], head[2], &rest[..head[3] as usize]);
                let out = if data.is_empty() {
                    match st.gets.get(&cmd) {
                        Some(FakeReply::Ack(d)) => reply_frame(id, true, cmd, d),
                        Some(FakeReply::Nak(c)) => reply_frame(id, false, cmd, &[*c]),
                        None => reply_frame(id, false, cmd, &[0x01]),
                    }
                } else if nak_sets.contains(&cmd) {
                    reply_frame(id, false, cmd, &[0x02])
                } else {
                    hook(cmd, data, &mut st);
                    if std::mem::take(&mut st.lose_answer) {
                        break;
                    }
                    reply_frame(id, true, cmd, data)
                };
                drop(st);
                if s.write_all(&out).is_err() {
                    break;
                }
            }
        }
    });
    (port, frames, state)
}

/// Fake with the values measured on a QM43C.
pub(super) fn qm43c() -> HashMap<u8, FakeReply> {
    HashMap::from([
        (
            0x00,
            FakeReply::Ack(vec![0x01, 0x14, 0x00, 0x25, 0x10, 0x00, 0x00]),
        ),
        (0x25, FakeReply::Ack(vec![70])),
        (0x58, FakeReply::Ack(vec![25])),
        (0xF9, FakeReply::Ack(vec![0x00])),
        (0x8A, FakeReply::Ack(b"QM43C".to_vec())),
        (0x92, FakeReply::Ack(vec![0x00])),
        (0xB5, FakeReply::Ack(vec![0x01])),
        // ERROR_STATUS: [lamp, temp, brightness_sensor, input_source, temperature, fan]
        (0x0D, FakeReply::Ack(SIGNAL_OK.to_vec())),
    ])
}

/// ERROR_STATUS replies as measured on a QM55C (byte[3]: 00 = signal, 01 = none).
pub(super) const SIGNAL_OK: [u8; 6] = [0x00, 0x00, 0x02, 0x00, 0x2E, 0x02];
pub(super) const NO_SIGNAL: [u8; 6] = [0x00, 0x00, 0x02, 0x01, 0x2E, 0x02];
