//! Output directly into the snapserver FIFO (`PIDASH_OUTPUT=direct`), without PipeWire.
//!
//! snapserver sets the pace: it reads a chunk every 20 ms, and a full pipe slows us down. If nobody
//! reads (snapserver stopped or restarting), that counts as a missing device; the engine then
//! discards the audio in real time and reopens.

use std::any::Any;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rodio::dynamic_mixer::mixer;
use rustix::fs::OFlags;

use crate::audio::Queues;

/// Must match `sampleformat` in `packaging/config/snapserver.conf`.
const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// 10 ms.
const CHUNK: usize = (RATE as usize / 100) * CHANNELS as usize;
/// 170 ms of buffer: enough for a load spike, while the audio stays close to the clock.
const PIPE_BYTES: usize = 32 << 10;
const FULL_WAIT: Duration = Duration::from_millis(5);

/// Keeps the output open; the thread stops when this is dropped.
struct Fifo(Arc<AtomicBool>);

impl Drop for Fifo {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn open(path: &Path, queues: &Arc<Queues>) -> Result<Box<dyn Any>, String> {
    // Non-blocking: without a reader, opening fails at once.
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .map_err(|e| format!("Snapcast FIFO: {e}"))?;
    let kind = file.metadata().map_err(|e| e.to_string())?.file_type();
    if !kind.is_fifo() {
        return Err("Snapcast FIFO is not a pipe".into());
    }
    let _ = rustix::pipe::fcntl_setpipe_size(&file, PIPE_BYTES);
    let (add, mut sound) = mixer::<f32>(CHANNELS, RATE);
    for tap in queues.taps() {
        add.add(tap);
    }
    let closed = Arc::new(AtomicBool::new(false));
    let stop = closed.clone();
    std::thread::Builder::new()
        .name("audio-fifo".into())
        .spawn(move || {
            let mut bytes = Vec::with_capacity(CHUNK * 2);
            while !stop.load(Ordering::Relaxed) {
                bytes.clear();
                for s in sound.by_ref().take(CHUNK) {
                    let s = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                    bytes.extend(s.to_le_bytes());
                }
                // The audio ends only when this output has been abandoned.
                if bytes.is_empty() || !write(&mut file, &bytes, &stop) {
                    return;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Box::new(Fifo(closed)))
}

/// Writes everything; `false` if nobody reads anymore or the output is closing.
fn write(file: &mut File, mut bytes: &[u8], stop: &AtomicBool) -> bool {
    while !bytes.is_empty() {
        match file.write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if stop.load(Ordering::Relaxed) {
                    return false;
                }
                std::thread::sleep(FULL_WAIT);
            }
            Err(_) => return false,
        }
    }
    true
}
