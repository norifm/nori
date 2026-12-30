//! The bytes of a song its loader holds without a gap: all of them in memory while they are in no file, and once they are
//! in one ([`crate::arriving::Written`]) only the last to come and a window around each reader. The rest is read back
//! from the file, by a thread of the loader's (`source::Loaded::read_back`).

use std::collections::VecDeque;
use std::fs::File;
use std::sync::Arc;

use crate::source::CHUNK;

/// Kept behind a reader: a demuxer steps back a little.
const BEHIND: u64 = 128 * 1024;
/// Read back ahead of a reader, and again once less than half of it is left (more than `source::READY`).
pub(crate) const AHEAD: u64 = 768 * 1024;
pub(crate) const LOW: u64 = AHEAD / 2;
/// Bytes read back at a time.
pub(crate) const BACK: usize = 128 * 1024;
/// The most bytes in one window.
pub(crate) const WINDOW: usize = (BEHIND + AHEAD) as usize + CHUNK;
/// The most of the last bytes to come that stay in memory with no reader among them.
pub(crate) const LAST: usize = 2 * CHUNK;

/// Bytes `base..end()` of a song.
#[derive(Default)]
pub(crate) struct Span {
    pub base: u64,
    /// The bytes that came last, from `tail_at` on. All of them while nothing was left to the files.
    tail_at: u64,
    tail: VecDeque<u8>,
    windows: Vec<Near>,
    files: Vec<Filed>,
}

/// Bytes in memory before the tail.
struct Near {
    at: u64,
    data: VecDeque<u8>,
    /// In no file.
    only_here: bool,
}

/// Bytes `from..to` of the song in a file that begins with byte `from`. Open: it may be moved or evicted meanwhile.
struct Filed {
    from: u64,
    to: u64,
    file: Arc<File>,
}

/// Bytes to read back: `len` from song byte `at`, in a file that begins with byte `from`.
pub(crate) struct Missing {
    pub at: u64,
    pub len: usize,
    pub from: u64,
    pub file: Arc<File>,
}

impl Near {
    fn end(&self) -> u64 {
        self.at + self.data.len() as u64
    }
}

impl Span {
    /// Nothing yet, to go on from `base`; keeps the memory of the last bytes for the next.
    pub fn restart(&mut self, base: u64) {
        let mut tail = std::mem::take(&mut self.tail);
        tail.clear();
        *self = Span { base, tail_at: base, tail, ..Span::default() };
    }

    /// Lets every byte go, from memory and of the files.
    pub fn let_go(&mut self) {
        *self = Span { base: self.base, tail_at: self.base, ..Span::default() };
    }

    pub fn end(&self) -> u64 {
        self.tail_at + self.tail.len() as u64
    }

    pub fn is_empty(&self) -> bool {
        self.end() == self.base
    }

    pub fn holds(&self, at: u64) -> bool {
        at >= self.base && at < self.end()
    }

    /// Some of the bytes may be in a file alone.
    pub fn spilled(&self) -> bool {
        !self.files.is_empty() && self.tail_at > self.base
    }

    /// Bytes in memory, and allocated for them.
    pub fn in_memory(&self) -> usize {
        self.tail.len() + self.windows.iter().map(|w| w.data.len()).sum::<usize>()
    }

    pub fn allocated(&self) -> usize {
        self.tail.capacity() + self.windows.iter().map(|w| w.data.capacity()).sum::<usize>()
    }

    /// Bytes in memory from `at` on, without a gap.
    pub fn run(&self, at: u64) -> u64 {
        let mut end = at;
        while end < self.tail_at {
            match self.window(end) {
                Some(w) => end = w.end(),
                None => return end - at,
            }
        }
        self.end().max(end) - at
    }

    fn window(&self, at: u64) -> Option<&Near> {
        self.windows.iter().find(|w| at >= w.at && at < w.end())
    }

    /// Copies bytes from `at` on into `buf`: how many; None where they are not in memory.
    pub fn copy(&self, at: u64, buf: &mut [u8]) -> Option<usize> {
        let (from, data) = match at >= self.tail_at {
            true => (self.tail_at, &self.tail),
            false => self.window(at).map(|w| (w.at, &w.data))?,
        };
        let from = (at - from) as usize;
        if from >= data.len() {
            return None;
        }
        let n = buf.len().min(data.len() - from);
        let (front, back) = data.as_slices();
        let a = front.len().saturating_sub(from).min(n);
        buf[..a].copy_from_slice(&front[from.min(front.len())..][..a]);
        let b = (from + a).saturating_sub(front.len());
        buf[a..n].copy_from_slice(&back[b..b + n - a]);
        Some(n)
    }

    /// Room in the tail for `n` more bytes with nothing allocated.
    pub fn has_room(&self, n: usize) -> bool {
        self.tail.capacity() - self.tail.len() >= n
    }

    /// Bytes in the tail, and the byte it begins with.
    pub fn tail(&self) -> (u64, usize) {
        (self.tail_at, self.tail.len())
    }

    /// Room for `len` bytes in the tail, reserved exactly: doubling copied the bytes and held up to twice them.
    pub fn reserve(&mut self, len: usize) {
        self.tail.reserve_exact(len.saturating_sub(self.tail.len()));
    }

    /// The song's next bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        self.tail.extend(bytes);
    }

    /// Lets the bytes before `at` go for good.
    pub fn drop_before(&mut self, at: u64) {
        let at = at.clamp(self.base, self.end());
        self.base = at;
        self.windows.retain(|w| w.end() > at);
        self.files.retain(|f| f.to > at);
        self.drop_tail(at);
    }

    fn drop_tail(&mut self, to: u64) {
        let n = to.saturating_sub(self.tail_at).min(self.tail.len() as u64);
        self.tail.drain(..n as usize);
        self.tail_at += n;
    }

    // ---- files ----

    /// The song is written to a file that begins with byte `from` and holds `len` bytes, all but the `late` last to come
    /// among them. `file`: when it is not the one named last, which came to hold `before` bytes.
    pub fn filed(&mut self, from: u64, len: u64, late: u64, file: Option<Arc<File>>, before: u64) {
        let end = self.end();
        if let Some(file) = file {
            if let Some(last) = self.files.last_mut() {
                last.to = last.to.max((last.from + before).min(from).min(end));
            }
            // What came before it and is in no file (read from the client's cache, say) is only here.
            if from > self.covered(self.tail_at) {
                self.split(from.min(end), true);
            }
            self.files.push(Filed { from, to: from, file });
        }
        if let Some(last) = self.files.last_mut() {
            last.to = last.to.max((from + len).min(end.saturating_sub(late)));
        }
    }

    fn file(&self, at: u64) -> Option<&Filed> {
        self.files.iter().rev().find(|f| at >= f.from && at < f.to)
    }

    /// Where the bytes from `at` on that are in files stop.
    fn covered(&self, mut at: u64) -> u64 {
        while let Some(f) = self.file(at) {
            at = f.to;
        }
        at
    }

    /// The bytes from `at` on, `len` at most, where a file has them.
    pub fn in_file(&self, at: u64, len: usize) -> Option<Missing> {
        self.file(at).map(|f| Missing { at, len: len.min((f.to - at) as usize), from: f.from, file: f.file.clone() })
    }

    /// Whether byte `at` can be read back.
    pub fn is_filed(&self, at: u64) -> bool {
        self.file(at).is_some()
    }

    /// `file` does not hold what it was said to from `at` on.
    pub fn lost(&mut self, file: &Arc<File>, at: u64) {
        self.files.iter_mut().filter(|f| Arc::ptr_eq(&f.file, file)).for_each(|f| f.to = f.to.min(at.max(f.from)));
    }

    // ---- what stays in memory ----

    /// The tail before `at` becomes a window.
    fn split(&mut self, at: u64, only_here: bool) {
        let n = at.saturating_sub(self.tail_at) as usize;
        if n == 0 {
            return;
        }
        let rest = self.tail.split_off(n);
        let data = std::mem::replace(&mut self.tail, rest);
        self.windows.push(Near { at: self.tail_at, data, only_here });
        self.tail_at = at;
    }

    fn reader_in_tail(&self, readers: &[u64]) -> Option<u64> {
        readers.iter().copied().filter(|p| (self.tail_at..=self.end()).contains(p)).min()
    }

    /// Whether the tail holds more than it should with another chunk to come, and the files have some of it.
    pub fn overflows(&self, readers: &[u64]) -> bool {
        let most = if self.reader_in_tail(readers).is_some() { WINDOW } else { LAST };
        self.tail.len() + CHUNK > most && self.is_filed(self.tail_at)
    }

    /// Leaves what the files have of the tail to them, but for what is near a reader.
    pub fn spill(&mut self, readers: &[u64]) {
        let filed = self.covered(self.tail_at);
        let Some(p) = self.reader_in_tail(readers) else { return self.drop_tail(filed) };
        self.drop_tail(filed.min(p.saturating_sub(BEHIND)));
        if filed > p && self.overflows(readers) {
            let window = self.windows.len();
            self.split(filed, false);
            if let Some(w) = self.windows.get_mut(window) {
                w.data.truncate((p + AHEAD).saturating_sub(w.at) as usize);
                w.data.shrink_to(WINDOW);
            }
        }
    }

    /// Lets go of what was read back and is near no reader any more.
    pub fn trim(&mut self, readers: &[u64]) {
        self.windows.retain_mut(|w| {
            if w.only_here {
                return true;
            }
            let near = readers.iter().filter(|p| w.at < **p + AHEAD && p.saturating_sub(BEHIND) < w.end());
            let Some(p) = near.min() else { return false };
            let behind = p.saturating_sub(BEHIND).saturating_sub(w.at);
            w.data.drain(..behind as usize);
            w.at += behind;
            true
        });
    }

    /// What to read back for a reader at `at` with less than `want` bytes in memory ahead of it.
    pub fn missing(&self, at: u64, want: u64) -> Option<Missing> {
        let gap = at + self.run(at);
        if gap >= self.end() || gap - at >= want {
            return None;
        }
        let next = self.windows.iter().map(|w| w.at).filter(|a| *a > gap).fold(self.tail_at, u64::min);
        self.in_file(gap, BACK.min((next - gap) as usize))
    }

    /// Takes in what was read back for `m`; not when it is no longer missing here.
    pub fn put(&mut self, m: &Missing, bytes: &[u8]) {
        if !self.holds(m.at) || self.run(m.at) > 0 || !self.file(m.at).is_some_and(|f| Arc::ptr_eq(&f.file, &m.file)) {
            return;
        }
        match self.windows.iter_mut().find(|w| !w.only_here && w.end() == m.at && w.data.len() + bytes.len() <= WINDOW) {
            Some(w) => {
                w.data.reserve_exact(if w.data.capacity() - w.data.len() < bytes.len() { WINDOW - w.data.len() } else { 0 });
                w.data.extend(bytes);
            }
            None => {
                let mut data = VecDeque::with_capacity(WINDOW);
                data.extend(bytes);
                self.windows.push(Near { at: m.at, data, only_here: false });
            }
        }
    }
}

#[cfg(test)]
impl From<Vec<u8>> for Span {
    fn from(bytes: Vec<u8>) -> Span {
        Span { tail: bytes.into(), ..Span::default() }
    }
}
