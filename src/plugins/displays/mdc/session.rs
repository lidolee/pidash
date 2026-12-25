//! Blocking TCP client: timeouts, target lock and session.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::codec::{encode, parse_reply, Ack};
use super::MdcError;

/// Timeouts of the client (tests can shorten them).
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Connect and read/write timeout per operation.
    pub io: Duration,
    /// Read timeout for the INPUT_SOURCE SET: on the QMC the ACK only came after > 4 s.
    pub source_set: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            io: Duration::from_secs(2),
            source_set: Duration::from_secs(12),
        }
    }
}
/// After this time a session sends no further command, so that a slow display does not hold the
/// target lock for long. It does not cut off a command that is waiting for its answer.
const SESSION_BUDGET: Duration = Duration::from_secs(8);

/// Target of an MDC call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub display_id: u8,
}

/// One lock per target: some MDC devices accept only a single TCP connection, so status
/// polls and commands must not overlap.
static TARGET_LOCKS: LazyLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn target_lock(t: &Target) -> Arc<Mutex<()>> {
    TARGET_LOCKS
        .lock()
        .entry(format!("{}:{}", t.host, t.port))
        .or_default()
        .clone()
}

/// A TCP session with a display (blocking).
pub struct Session {
    stream: TcpStream,
    display_id: u8,
    started: Instant,
}

fn io_err(e: std::io::Error) -> MdcError {
    use std::io::ErrorKind::{TimedOut, UnexpectedEof, WouldBlock};
    // The people in front of the page read this, so no "failed to fill whole buffer".
    match e.kind() {
        TimedOut | WouldBlock => MdcError::Timeout("no answer".into()),
        UnexpectedEof => MdcError::Io("connection closed".into()),
        _ => MdcError::Io(e.to_string()),
    }
}

impl Session {
    /// Connects (`io` per address) and sets read and write timeouts.
    pub fn connect(t: &Target, io: Duration) -> Result<Self, MdcError> {
        Self::open(t, io).map_err(|e| MdcError::NoConnection(Box::new(e)))
    }

    fn open(t: &Target, io: Duration) -> Result<Self, MdcError> {
        let addrs = (t.host.as_str(), t.port)
            .to_socket_addrs()
            .map_err(io_err)?;
        let mut last = MdcError::Io("no address".into());
        for a in addrs {
            match TcpStream::connect_timeout(&a, io) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(io)).map_err(io_err)?;
                    stream.set_write_timeout(Some(io)).map_err(io_err)?;
                    let _ = stream.set_nodelay(true);
                    return Ok(Self {
                        stream,
                        display_id: t.display_id,
                        started: Instant::now(),
                    });
                }
                Err(e) => last = io_err(e),
            }
        }
        Err(last)
    }

    /// Sends a command and reads the reply.
    pub fn call(&mut self, command: u8, data: &[u8]) -> Result<Ack, MdcError> {
        if self.started.elapsed() > SESSION_BUDGET {
            return Err(MdcError::Io("session time budget exceeded".into()));
        }
        self.stream
            .write_all(&encode(command, self.display_id, data))
            .map_err(io_err)?;
        let mut head = [0u8; 4];
        self.stream.read_exact(&mut head).map_err(io_err)?;
        // Greeting `MDCSTART<<TLS>>`, see github.com/vgavro/samsung-mdc (connection.py).
        if &head == b"MDCS" {
            return Err(MdcError::Secured);
        }
        if head[0] != 0xAA {
            return Err(MdcError::Protocol("missing AA header".into()));
        }
        let mut frame = head.to_vec();
        frame.resize(4 + head[3] as usize + 1, 0);
        self.stream.read_exact(&mut frame[4..]).map_err(io_err)?;
        parse_reply(&frame, command, self.display_id)
    }

    /// Changes the read timeout of the session (e.g. for the slow source change).
    pub(super) fn set_read_timeout(&self, d: Duration) -> Result<(), MdcError> {
        self.stream.set_read_timeout(Some(d)).map_err(io_err)
    }

    /// Like [`call`](Self::call), but a NAK yields `Ok(None)` (optional values).
    pub(super) fn call_opt(&mut self, command: u8) -> Result<Option<Vec<u8>>, MdcError> {
        match self.call(command, &[]) {
            Ok(a) => Ok(Some(a.data)),
            Err(MdcError::Nak { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn without_a_connection_nothing_was_sent() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = Target {
            host: "127.0.0.1".into(),
            port: free.local_addr().unwrap().port(),
            display_id: 0,
        };
        drop(free);
        let refused = Session::connect(&target, Duration::from_secs(1));
        let e = refused.err().unwrap();
        assert!(!e.may_have_worked(), "{e:?}");
        assert!(e.to_string().starts_with("display unreachable: "), "{e}");
        assert!(io_err(Error::from_raw_os_error(11)).may_have_worked());
        assert!(!MdcError::Nak {
            cmd: 0x11,
            code: None
        }
        .may_have_worked());
    }

    #[test]
    fn a_silent_display_is_described_for_people() {
        let text = |e: Error| io_err(e).to_string();
        let closed = std::io::Read::read_exact(&mut std::io::empty(), &mut [0]).unwrap_err();
        assert_eq!(text(closed), "display unreachable: connection closed");
        // What reading with a timeout yields on Linux: EAGAIN.
        let late = Error::from_raw_os_error(11);
        assert_eq!(late.kind(), ErrorKind::WouldBlock);
        assert_eq!(text(late), "display unreachable: timed out (no answer)");
    }
}
