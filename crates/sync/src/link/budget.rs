//! The relay limits each socket's binary frames and bytes. A long catalog read
//! can span several minutes. Leave room for controls and replies while it runs.

use std::collections::VecDeque;

const SECOND: i64 = 1_000_000;

struct Sent {
    second: i64,
    frames: u32,
    bytes: u32,
}

/// Count a rolling minute, in whole seconds. A small allowance for transit
/// avoids needing to guess when the server started its current minute.
pub(super) struct Budget {
    frames: u32,
    bytes: u32,
    sent: VecDeque<Sent>,
}

impl Budget {
    pub(super) fn new(frames: u32, bytes: u32) -> Self {
        Self { frames, bytes, sent: VecDeque::new() }
    }

    pub(super) fn sent(&mut self, now: i64, len: usize) {
        let second = now.div_euclid(SECOND);
        if self.sent.back().is_some_and(|s| second < s.second) { self.sent.clear() }
        while self.sent.front().is_some_and(|s| s.second + 62 <= second) {
            self.sent.pop_front();
        }
        if self.sent.back().is_none_or(|s| s.second != second) {
            self.sent.push_back(Sent { second, frames: 0, bytes: 0 });
        }
        let s = self.sent.back_mut().unwrap();
        s.frames = s.frames.saturating_add(1);
        s.bytes = s.bytes.saturating_add(u32::try_from(len).unwrap_or(u32::MAX));
    }

    /// Delay just the read that would exceed the available budget. No timer
    /// runs on the owner. The reader can cancel the wait by leaving the page.
    pub(super) fn wait_ms(&self, now: i64, frames: usize, bytes: usize) -> Option<u32> {
        let mut left = self.frames.saturating_sub(frames as u32).saturating_sub((self.frames / 10).min(8));
        let mut space = self.bytes.saturating_sub(bytes as u32).saturating_sub((self.bytes / 10).min(16 << 10));
        for s in self.sent.iter().rev() {
            let until = (s.second + 62) * SECOND;
            if until <= now { break }
            if s.frames > left || s.bytes > space {
                return Some(((until - now + 999) / 1000).min(62_000) as u32);
            }
            left -= s.frames;
            space -= s.bytes;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_can_resume_as_soon_as_enough_bytes_expire() {
        let mut b = Budget::new(240, 1_000_000);
        b.sent(100, 600_000);
        b.sent(20 * SECOND, 300_000);
        assert_eq!(b.wait_ms(25 * SECOND, 1, 50_000), None);
        assert_eq!(b.wait_ms(25 * SECOND, 2, 100_000), Some(37_000));
        assert_eq!(b.wait_ms(62 * SECOND, 2, 100_000), None);
        assert_eq!(b.wait_ms(62 * SECOND, 13, 800_000), Some(20_000));
        assert_eq!(b.wait_ms(82 * SECOND, 13, 800_000), None);
    }

    #[test]
    fn even_tiny_pages_have_to_allow_for_control_frames() {
        let mut b = Budget::new(20, 1 << 20);
        for _ in 0..17 { b.sent(1, 200); }
        assert_eq!(b.wait_ms(10 * SECOND, 1, 100), None);
        assert_eq!(b.wait_ms(10 * SECOND, 2, 100), Some(52_000));
        for i in 1..900 { b.sent(i * SECOND, 200); }
        assert_eq!(b.sent.len(), 62);
        assert_eq!(b.wait_ms(990 * SECOND, 2, 100), None);
    }
}
