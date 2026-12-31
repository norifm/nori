//! A live PCM stream. Keep playing if the reader falls behind or restarts.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Arc;

use nori_engine::{AudioOutput, OutputFormat, WavOutput};
use nori_output_cpal::Volume;

const FORMAT: OutputFormat = OutputFormat { rate: 48_000, channels: 2, bits: 0 };
// A nonblocking write up to PIPE_BUF succeeds whole or leaves no partial stereo frame.
const ATOMIC: usize = if cfg!(target_os = "linux") { 4096 } else { 512 };

/// Keep the writer open across pauses and session changes. Snapserver can otherwise
/// see EOF and close its read end before a nonblocking writer gets to open it.
#[derive(Clone, Debug)]
pub struct Fifo(Arc<File>);

impl PartialEq for Fifo {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Fifo {
    pub fn open(path: &Path) -> io::Result<Self> {
        let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
        let writer = || OpenOptions::new().write(true).custom_flags(flags).open(path);
        let file = match writer() {
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                // No listener yet. Drop this reader immediately so disconnected writes
                // fail with EPIPE instead of buffering stale music for the next listener.
                let _reader = OpenOptions::new().read(true).custom_flags(flags).open(path)?;
                writer()?
            }
            result => result?,
        };
        if !file.metadata()?.file_type().is_fifo() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a FIFO"));
        }
        Ok(Self(Arc::new(file)))
    }

    pub(super) fn output(&self, volume: Volume) -> Box<dyn AudioOutput> {
        let fifo = self.clone();
        Box::new(WavOutput::pcm(FORMAT, move |samples| fifo.send(samples, volume.get())))
    }

    fn send(&self, samples: &[i16], gain: f32) {
        let mut bytes = [0; ATOMIC];
        for chunk in samples.chunks(ATOMIC / 2) {
            for (pair, &sample) in bytes.chunks_exact_mut(2).zip(chunk) {
                pair.copy_from_slice(&((sample as f32 * gain).round() as i16).to_le_bytes());
            }
            // No reader or no room. Drop the rest of this period, never wait on the device thread.
            if (&*self.0).write(&bytes[..chunk.len() * 2]).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_late_or_restarted_reader_gets_only_live_stereo_samples() {
        let dir = nori_testdir::TempDir::new("pcm-fifo");
        let path = dir.join("audio");
        assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
        let fifo = Fifo::open(&path).unwrap();
        for _ in 0..2 {
            fifo.send(&[1, 2], 1.0);
            let mut reader = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path).unwrap();
            let mut bytes = [0; 4];
            assert_eq!(reader.read(&mut bytes).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            fifo.send(&[0x1234, -4], 0.5);
            reader.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, [0x1a, 0x09, 0xfe, 0xff]);
        }
    }
}
