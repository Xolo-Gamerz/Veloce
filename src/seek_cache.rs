//! Per-track compressed replay, not a PCM cache. No new heap buffer.
use crate::queue::MediaInput;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

const LIMIT: u64 = 64 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) struct DiskReplay {
    input: Box<dyn MediaInput>,
    file: File,
    pos: u64,
    frontier: u64,
    cached: u64,
    indexed: Arc<AtomicBool>,
}

impl DiskReplay {
    pub(super) fn new(input: Box<dyn MediaInput>) -> io::Result<Self> {
        // CREATE_NEW avoids collisions; Windows deletes the file on handle close.
        let file = loop {
            let path = std::env::temp_dir().join(format!(
                "veloce-audio-{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .custom_flags(0x04000000) // FILE_FLAG_DELETE_ON_CLOSE
                .open(path)
            {
                Ok(file) => break file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        Ok(Self {
            input,
            file,
            pos: 0,
            frontier: 0,
            cached: 0,
            indexed: Arc::new(AtomicBool::new(false)),
        })
    }
}

impl DiskReplay {
    pub(super) fn index_switch(&self) -> Arc<AtomicBool> {
        self.indexed.clone()
    }
}

impl symphonia::core::io::MediaSource for DiskReplay {
    fn is_seekable(&self) -> bool {
        self.indexed.load(Ordering::Acquire) && self.frontier <= self.cached
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

impl Read for DiskReplay {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.frontier {
            if self.pos >= self.cached {
                return Err(io::Error::other("uncached audio offset"));
            }
            let len = out.len().min((self.cached - self.pos) as usize);
            self.file.seek(SeekFrom::Start(self.pos))?;
            let n = self.file.read(&mut out[..len])?;
            self.pos += n as u64;
            return Ok(n);
        }
        let n = self.input.read(out)?;
        // After the budget is exhausted, normal forward playback still works.
        let keep = (n as u64).min(LIMIT.saturating_sub(self.cached)) as usize;
        if keep != 0 {
            self.file.seek(SeekFrom::Start(self.cached))?;
            self.file.write_all(&out[..keep])?;
            self.cached += keep as u64;
        }
        self.frontier += n as u64;
        self.pos = self.frontier;
        Ok(n)
    }
}

impl Seek for DiskReplay {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(_) => None,
        }
        .ok_or_else(|| io::Error::other("unknown replay offset"))?;
        // The demuxer may skip compressed data to the next MP4 fragment.
        // Advance the live pipe in bounded chunks, preserving the bytes.
        if target > self.frontier && self.indexed.load(Ordering::Acquire) {
            self.pos = self.frontier;
            let mut scratch = [0; 32 * 1024];
            while self.pos < target {
                let n = (target - self.pos).min(scratch.len() as u64) as usize;
                self.read_exact(&mut scratch[..n])?;
            }
            return Ok(target);
        }
        if target != self.pos && (self.frontier > self.cached || target > self.cached) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "offset outside retained audio",
            ));
        }
        self.pos = target;
        Ok(target)
    }
}

/// Exactly one decoder consumes this cursor at a time. Reopening a decoder
/// does not reopen the network connection or spawn another resolver.
#[derive(Clone)]
pub(super) struct SharedInput(Arc<Mutex<Box<dyn MediaInput>>>);

impl SharedInput {
    pub(super) fn new(input: Box<dyn MediaInput>, replay: bool) -> io::Result<Self> {
        let input = if replay {
            Box::new(DiskReplay::new(input)?) as Box<dyn MediaInput>
        } else {
            input
        };
        Ok(Self(Arc::new(Mutex::new(input))))
    }
}

impl Read for SharedInput {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.0.lock().unwrap().read(out)
    }
}

impl Seek for SharedInput {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.0.lock().unwrap().seek(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_reuses_exact_prefix_and_continues_live_input() {
        let mut input = DiskReplay::new(Box::new(io::Cursor::new(b"abcdefgh"))).unwrap();
        let mut first = [0; 5];
        input.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"abcde");
        assert_eq!(input.cached, 5);
        assert!(input.seek(SeekFrom::Start(6)).is_err());
        input.seek(SeekFrom::Start(1)).unwrap();
        let mut tail = Vec::new();
        input.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, b"bcdefgh");
        assert_eq!(input.cached, 8);
        assert_eq!(input.frontier, 8);
    }
}
