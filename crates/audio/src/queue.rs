//! Queue movement rules: placing hand-added songs, shuffle, prefetch and measure-ahead ranges, error
//! handling, refilling past the end, and previous/repeat. Works on indexes; the platform holds the list.

use crate::playlist::Hand;

/// Where added songs go and, when shuffling, the new play order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// List index to insert at.
    pub at: usize,
    /// The play order afterwards (list indexes, new songs included), when shuffling.
    pub order: Option<Vec<usize>>,
}

/// Play next inserts right after `cur`. Add to queue (`last`) inserts after the run of hand-added
/// songs following `cur`, before the list resumes. Both rules apply in list and shuffled play order.
pub fn place(n: usize, cur: usize, by_hand: impl Fn(usize) -> bool, order: Option<&[usize]>, last: bool, count: usize) -> Placement {
    let follows = |i: &usize| last && by_hand(*i);
    let at = cur + 1 + (cur + 1..n).take_while(follows).count();
    let Some(order) = order else { return Placement { at, order: None } };
    let from = order.iter().position(|&o| o == cur).map_or(order.len(), |p| p + 1);
    let after = from + order[from..].iter().copied().take_while(follows).count();
    let shift = |&i: &usize| if i >= at { i + count } else { i };
    let mut next = Vec::with_capacity(order.len() + count);
    next.extend(order[..after].iter().map(shift));
    next.extend(at..at + count);
    next.extend(order[after..].iter().map(shift));
    Placement { at, order: Some(next) }
}

/// Keep history and the hand-added run around the current song. A new queue has no history,
/// even if its first song was picked from the middle of the list.
pub(crate) fn shuffle_around(n: usize, cur: usize, history: usize, hand: impl Fn(usize) -> Hand, seed: u64) -> Vec<usize> {
    let run = (cur + 1..n).find(|&i| !hand(i).by_user()).unwrap_or(n);
    let mut order = Vec::with_capacity(n);
    order.extend((0..history).chain(cur..run));
    let first = order.len();
    let mut own = Vec::new();
    for i in (history..cur).chain(run..n) {
        if hand(i) == Hand::Auto {
            own.push(i);
        } else {
            order.push(i);
        }
    }
    shuffle(&mut order[first..], seed);
    shuffle(&mut own, seed);
    order.extend(own);
    order
}

/// `order` with list indexes `n..n + count`, songs that joined the list's end, each at a random place
/// among the songs not played yet: after `cur` and the hand-added run that follows it, ahead of the queue's
/// own songs (autofill). Each place is drawn among all the places left, so the late songs mix evenly with
/// the waiting ones and keep no order of their own.
pub(crate) fn shuffle_in(order: &mut Vec<usize>, cur: Option<usize>, n: usize, count: usize, hand: impl Fn(usize) -> Hand, seed: u64) {
    let from = cur.and_then(|c| order.iter().position(|&o| o == c)).map_or(0, |p| p + 1);
    let from = from + order[from..].iter().take_while(|&&i| hand(i).by_user()).count();
    let waiting = order[from..].iter().take_while(|&&i| hand(i) != Hand::Auto).count();
    let mut joined: Vec<usize> = (n..n + count).collect();
    shuffle(&mut joined, seed);
    // Each place goes to a joined song as often as they are among the songs left to place.
    let mut s = (seed ^ 0x9e37_79b9_7f4a_7c15) | 1;
    // Make room in front so writing the mixed order never overtakes unread entries.
    order.splice(from..from, std::iter::repeat_n(0, count));
    let end = from + waiting + count;
    let mut read = from + count;
    let mut joined = joined.into_iter();
    for at in from..end {
        if at == read {
            break; // All joined songs are placed. The rest are already in order.
        }
        if draw(&mut s, end - at) < end - read {
            order[at] = order[read];
            read += 1;
        } else {
            order[at] = joined.next().expect("a joined song remains");
        }
    }
}

/// `order` holds each index below `n` exactly once.
pub(crate) fn is_permutation(order: &[usize], n: usize) -> bool {
    if order.len() != n {
        return false;
    }
    let mut seen = vec![0u64; n.div_ceil(64)];
    order.iter().all(|&i| {
        let (word, bit) = (i / 64, 1u64 << (i % 64));
        let first = i < n && seen[word] & bit == 0;
        if first {
            seen[word] |= bit;
        }
        first
    })
}

fn draw(s: &mut u64, n: usize) -> usize {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    (*s % n as u64) as usize
}

/// Deterministic Fisher-Yates over xorshift.
pub fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut s = seed | 1;
    for i in (1..items.len()).rev() {
        items.swap(i, draw(&mut s, i + 1));
    }
}

/// The upcoming songs to prefetch (0 = playing), inclusive. The player buffers the next song itself,
/// except that a mix needs it early. Under shuffle only the next song. `None`: nothing.
pub fn precache_range(count: usize, mixing: bool, shuffling: bool) -> Option<(usize, usize)> {
    let first = if mixing { 1 } else { 2 };
    let last = (if shuffling { 0 } else { count }).max(if mixing { 1 } else { 0 });
    (last >= first).then_some((first, last))
}

/// Whether transitions will mix songs, for [`precache_range`].
pub fn mixing(transitions_off: bool, crossfade_s: i32, auto_mix: bool) -> bool {
    !transitions_off && (crossfade_s > 0 || auto_mix)
}

/// Songs prepared ahead on the current network, from the settings for Wi-Fi and mobile data.
pub fn precache_count(metered: bool, wifi: i32, mobile: i32) -> usize {
    (if metered { mobile } else { wifi }).max(0) as usize
}

/// Upcoming songs (0 = playing) measured ahead for AutoMix.
pub(crate) const MEASURE_AHEAD: usize = 3;

/// Songs to measure ahead: none when nothing is measured.
pub fn measure_ahead(measures: bool) -> usize {
    if measures {
        MEASURE_AHEAD
    } else {
        0
    }
}

/// A song would not play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackError {
    /// The output refused the stream (typically offloaded).
    Output,
    /// The server could not be reached.
    Network,
    /// A source refused the request or could not be read.
    Source,
    /// The audio format is unsupported or the data could not be decoded.
    Audio,
    /// The local file or remote resource is missing.
    MissingFile,
    /// The server refuses the profile's login: every song of it fails alike until it is signed in again.
    SignIn,
    /// The music service refuses to play it to this listener, though they are signed in where that is possible.
    Blocked,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    /// Disable offload, rebuild on the CPU path and retry the song.
    GiveUpOffload,
    /// Hand over to the offline bridge.
    Bridge,
    /// The network is gone and nothing stands in for it: keep the song and try it again later.
    Wait,
    Skip,
    Stop,
}

/// What to do when a song will not play: an offload refusal drops offload, a network error goes to the
/// bridge if enabled and otherwise waits on the song (the songs ahead need the same network), a refused
/// login stops on the song, anything else skips (at most three in a row), else stop.
pub fn on_error(kind: PlaybackError, offload_refused: bool, bridge: bool, has_next: bool, errors_in_a_row: u32) -> OnError {
    match kind {
        PlaybackError::Output if !offload_refused => OnError::GiveUpOffload,
        PlaybackError::Network if bridge => OnError::Bridge,
        PlaybackError::Network => OnError::Wait,
        PlaybackError::SignIn => OnError::Stop,
        _ if has_next && errors_in_a_row < 3 => OnError::Skip,
        _ => OnError::Stop,
    }
}

/// Consecutive skips for errors; reset when a song plays or the bridge takes over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErrorRun {
    in_a_row: u32,
}

impl ErrorRun {
    pub const fn new() -> Self {
        ErrorRun { in_a_row: 0 }
    }

    /// [`on_error`] with the run so far; skips are counted.
    pub fn failed(&mut self, kind: PlaybackError, offload_refused: bool, bridge: bool, has_next: bool) -> OnError {
        let d = on_error(kind, offload_refused, bridge, has_next, self.in_a_row);
        if d == OnError::Skip {
            self.in_a_row += 1;
        }
        d
    }

    /// The bridge could not take over: skip under the same limit.
    pub fn bridge_failed(&mut self, has_next: bool) -> bool {
        let skip = on_error(PlaybackError::Other, true, false, has_next, self.in_a_row) == OnError::Skip;
        if skip {
            self.in_a_row += 1;
        }
        skip
    }

    /// A song played or the bridge took over.
    pub fn played(&mut self) {
        self.in_a_row = 0;
    }
}

/// Refilling past the end of the queue. One fetch per end starts once at most [`FILL_AHEAD`] songs remain;
/// its songs go in only if they follow the queue's end still. A new end (another queue) fetches anew, even
/// while the old end's fetch is out.
///
/// A next pressed with nothing after is taken when the songs land, unless the user moved on or the last
/// press is older than [`NEXT_KEPT_MS`] (a late skip would surprise).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refill {
    /// The fetch out: the queue's last entry (play order, `Playlist::seqs`) when it started.
    fetching: Option<Fetch>,
    /// The entry a next was pressed on with nothing after, and the latest press time, ms.
    next_from: Option<(u64, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fetch {
    end: Option<u64>,
}

/// Songs remaining after the current one when refilling starts.
pub(crate) const FILL_AHEAD: usize = 2;
/// How long a next pressed at the end waits for songs.
pub const NEXT_KEPT_MS: i64 = 2_000;

/// A queue can be refilled: a non-radio song playing, repeat off, setting on.
pub fn refillable(song: bool, radio: bool, repeat: u8, setting: bool) -> bool {
    song && !radio && repeat == crate::playlist::REPEAT_OFF && setting
}

impl Refill {
    pub const fn new() -> Self {
        Refill { fetching: None, next_from: None }
    }

    /// Whether to start a fetch now (`after` songs follow, `end` is last); true until [`Refill::arrived`].
    pub fn start(&mut self, refillable: bool, after: usize, end: Option<u64>) -> bool {
        if !refillable || after > FILL_AHEAD || self.fetching == Some(Fetch { end }) {
            return false;
        }
        self.fetching = Some(Fetch { end });
        true
    }

    /// Next pressed: true to skip now; with nothing after, remembers the press if refillable.
    pub fn next(&mut self, has_next: bool, can_refill: bool, current: Option<u64>, now_ms: i64) -> bool {
        if has_next {
            self.next_from = None;
            return true;
        }
        if can_refill {
            self.next_from = current.map(|c| (c, now_ms));
        }
        false
    }

    /// The fetch for the songs after entry `after` returned `count`: whether to insert them (they follow
    /// the queue's end, `end`). An answer for an older end is dropped and the newer fetch still awaited;
    /// any other drop ends the fetch and a waiting next.
    pub fn arrived(&mut self, count: usize, after: Option<u64>, end: Option<u64>) -> bool {
        if after.is_some() && after != self.fetching.and_then(|f| f.end) {
            return false;
        }
        let keep = count > 0 && end.is_some() && after == end;
        if !keep {
            self.next_from = None;
            self.fetching = None;
        }
        keep
    }

    /// The songs are in: whether to take the waiting next now.
    pub fn landed(&mut self, current: Option<u64>, has_next: bool, now_ms: i64) -> bool {
        let waiting = self.skip_waiting(current, now_ms);
        self.fetching = None;
        self.next_from = None;
        waiting && has_next
    }

    /// A next is waiting and would be taken now (shown as a busy next button).
    pub fn skip_waiting(&self, current: Option<u64>, now_ms: i64) -> bool {
        self.fetching.is_some() && self.next_from.is_some_and(|(from, at_ms)| Some(from) == current && now_ms - at_ms <= NEXT_KEPT_MS)
    }

    pub fn in_flight(&self) -> bool {
        self.fetching.is_some()
    }
}

/// What arriving on a song means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Onto {
    /// Explicit with the skip setting on and somewhere to go.
    Skip,
    /// The same song again under repeat.
    Loop,
    Song,
}

/// Classifies an arrival (`song` false: onto nothing; `looped`: the player's repeat).
pub fn arrival(song: bool, skip_explicit: bool, explicit: bool, has_next: bool, looped: bool) -> Onto {
    if song && skip_explicit && explicit && has_next {
        Onto::Skip
    } else if song && looped {
        Onto::Loop
    } else {
        Onto::Song
    }
}

/// Past this, previous restarts the song (media3's rule) unless set to always skip.
pub(crate) const PREVIOUS_REWINDS_AFTER_MS: i64 = 3_000;

/// Whether previous restarts the current song.
pub fn previous_restarts(position_ms: i64, has_previous: bool, always_skips: bool) -> bool {
    !(always_skips && has_previous) && position_ms > PREVIOUS_REWINDS_AFTER_MS
}

/// Cycles repeat off -> all -> one -> off.
pub fn next_repeat(mode: u8) -> u8 {
    use crate::playlist::{REPEAT_ALL, REPEAT_OFF, REPEAT_ONE};
    match mode {
        REPEAT_OFF => REPEAT_ALL,
        REPEAT_ALL => REPEAT_ONE,
        _ => REPEAT_OFF,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_songs_shuffle_in_among_those_waiting() {
        // 0..6 listed, 2 playing after 4 and 0; 5 added by hand next; 6 and 7 the queue's own.
        let hands = [Hand::No, Hand::No, Hand::No, Hand::No, Hand::No, Hand::Next, Hand::Auto, Hand::Auto];
        let hand = |i: usize| hands.get(i).copied().unwrap_or(Hand::No);
        let mut seen = std::collections::HashSet::new();
        for seed in 1..200 {
            let mut order = vec![4, 0, 2, 5, 1, 3, 6, 7];
            shuffle_in(&mut order, Some(2), 8, 3, hand, seed);
            assert!(is_permutation(&order, 11), "{order:?}");
            assert_eq!(order[..4], [4, 0, 2, 5], "played, playing and the hand-added next stay: {order:?}");
            assert_eq!(order[order.len() - 2..], [6, 7], "the queue's own stay last: {order:?}");
            seen.insert(order[4..9].to_vec());
        }
        assert!(seen.len() > 20, "the late songs mix with the waiting ones in many ways: {}", seen.len());
    }

    #[test]
    fn hand_added_placement() {
        let hand = |i| i == 2;
        assert_eq!(place(5, 1, hand, None, false, 2), Placement { at: 2, order: None });

        // Add to queue after hand added run.
        let hand = |i| i == 2 || i == 3;
        assert_eq!(place(5, 1, hand, None, true, 1).at, 4);
    }

    #[test]
    fn shuffled_placement() {
        // Order 3, 0, 4, 1, 2; two songs inserted at 4 shift the rest and follow 3 in the order.
        let order = [3, 0, 4, 1, 2];
        let p = place(5, 3, |_| false, Some(&order), false, 2);
        assert_eq!(p.at, 4);
        assert_eq!(p.order, Some(vec![3, 4, 5, 0, 6, 1, 2]));

        // Add to queue under shuffle: after the hand-added run that follows 3 in the order.
        let p = place(5, 3, |i| i == 0 || i == 4, Some(&order), true, 1);
        assert_eq!(p.at, 5);
        assert_eq!(p.order, Some(vec![3, 0, 4, 5, 1, 2]));

        // Shuffle keeps current and hand added first.
        let o = shuffle_around(7, 1, 0, |i| if i == 2 || i == 3 { Hand::Next } else { Hand::No }, 42);
        assert_eq!(&o[..3], &[1, 2, 3]);
        let mut rest = o[3..].to_vec();
        rest.sort();
        assert_eq!(rest, vec![0, 4, 5, 6]);
    }

    #[test]
    fn permutation_check() {
        for (order, n, ok) in [
            (&[2, 0, 1][..], 3, true),
            (&[], 0, true),
            (&[0, 0, 1], 3, false),
            (&[0, 1, 3], 3, false),
            (&[0, 1], 3, false),
            (&[64, 1, 0], 65, false),
        ] {
            assert_eq!(is_permutation(order, n), ok, "{order:?} of {n}");
        }
        let big: Vec<usize> = (0..200).rev().collect();
        assert!(is_permutation(&big, 200));
    }

    #[test]
    fn precache_range_cases() {
        assert_eq!(precache_range(3, false, false), Some((2, 3)));
        assert_eq!(precache_range(3, true, false), Some((1, 3)), "a mix needs the next song early");
        assert_eq!(precache_range(3, false, true), None, "shuffle: nothing deep");
        assert_eq!(precache_range(3, true, true), Some((1, 1)), "but the next song is the next song");
    }

    #[test]
    fn error_handling() {
        assert_eq!(on_error(PlaybackError::Output, false, false, true, 0), OnError::GiveUpOffload);
        assert_eq!(on_error(PlaybackError::Output, true, false, true, 0), OnError::Skip, "already off offload");
        assert_eq!(on_error(PlaybackError::Network, false, true, true, 0), OnError::Bridge);
        // Every song ahead needs the same network: a skip would only fail again, ten seconds a song.
        assert_eq!(on_error(PlaybackError::Network, false, false, true, 0), OnError::Wait, "no bridge: waits on the song");
        assert_eq!(on_error(PlaybackError::SignIn, false, true, true, 0), OnError::Stop, "the songs after it need the same login");
        assert_eq!(on_error(PlaybackError::Other, false, true, true, 2), OnError::Skip);
        assert_eq!(on_error(PlaybackError::Other, false, true, true, 3), OnError::Stop);
        assert_eq!(on_error(PlaybackError::Other, false, false, false, 0), OnError::Stop, "nothing after it");

        // Error run counts skips.
        let mut r = ErrorRun::new();
        for _ in 0..3 {
            assert_eq!(r.failed(PlaybackError::Other, false, false, true), OnError::Skip);
        }
        assert_eq!(r.failed(PlaybackError::Other, false, false, true), OnError::Stop, "three in a row, then it stops");
        r.played();
        assert_eq!(r.failed(PlaybackError::Network, false, true, true), OnError::Bridge, "handing to the bridge is not a skip");
        assert!(r.bridge_failed(true));
        assert!(!r.bridge_failed(false), "nothing after");
        assert!(r.bridge_failed(true) && r.bridge_failed(true));
        assert!(!r.bridge_failed(true), "the bridge's skips count toward the same three");
        assert_eq!(r.failed(PlaybackError::Output, false, false, true), OnError::GiveUpOffload);
        assert_eq!(r.failed(PlaybackError::Other, false, false, true), OnError::Stop, "giving up offload is not a skip");
    }

    #[test]
    fn fetch_and_measure_counts() {
        assert!(mixing(false, 4, false) && mixing(false, 0, true));
        assert!(!mixing(false, 0, false), "no transition");
        assert!(!mixing(true, 4, true), "the output forbids it");
        assert_eq!((measure_ahead(true), measure_ahead(false)), (3, 0));
    }

    #[test]
    fn explicit_skipped_only_with_next() {
        assert_eq!(arrival(true, true, true, true, false), Onto::Skip);
        assert_eq!(arrival(true, true, true, true, true), Onto::Skip, "even looping: the setting wins");
        assert_eq!(arrival(true, true, true, false, false), Onto::Song, "the last song plays");
        assert_eq!(arrival(true, false, true, true, false), Onto::Song, "setting off");
        assert_eq!(arrival(true, true, false, true, false), Onto::Song);
        assert_eq!(arrival(true, false, false, true, true), Onto::Loop);
        assert_eq!(arrival(false, true, true, true, true), Onto::Song, "onto nothing");
    }

    #[test]
    fn refill_starts_once_near_end() {
        assert!(refillable(true, false, 0, true));
        assert!(!refillable(false, false, 0, true), "nothing playing");
        assert!(!refillable(true, true, 0, true), "a radio stream");
        assert!(!refillable(true, false, 2, true), "repeat all");
        assert!(!refillable(true, false, 1, true), "repeat one");
        assert!(!refillable(true, false, 0, false), "setting off");
        let mut f = Refill::new();
        assert!(!f.start(true, FILL_AHEAD + 1, Some(1)), "plenty left");
        assert!(!f.start(false, 0, Some(1)), "not refillable");
        assert!(f.start(true, FILL_AHEAD, Some(1)), "the end in sight: fetch now");
        assert!(!f.start(true, 0, Some(1)), "already on the wire");
        assert!(f.arrived(5, Some(1), Some(1)), "the end is where it was, however far the user is from it");
        assert!(!f.landed(Some(2), true, 0), "no next was waiting");
        assert!(!f.in_flight());
        assert!(f.start(true, 0, Some(1)));
        assert!(!f.arrived(0, Some(1), Some(1)), "nothing came");
        assert!(f.start(true, 0, Some(1)), "and the next move may try again");
        assert!(!f.arrived(3, Some(1), Some(3)), "the queue was given songs meanwhile");
        assert!(f.start(true, 1, Some(1)));
        assert!(!f.arrived(3, Some(1), None), "the queue was emptied");
        // Another queue while the old one's fetch is out (a restored queue, then a song played at once).
        assert!(f.start(true, 0, Some(1)));
        assert!(f.start(true, 0, Some(9)), "the new end fetches for itself");
        assert!(!f.arrived(15, Some(1), Some(9)), "the old end's songs stay out");
        assert!(f.in_flight(), "and the new end's fetch is still awaited");
        assert!(f.arrived(15, Some(9), Some(9)));
    }

    #[test]
    fn waiting_next() {
        let mut f = Refill::new();
        assert!(!f.next(false, true, Some(4), 0));
        assert!(f.start(true, 0, Some(4)));
        assert!(f.skip_waiting(Some(4), 10), "a screen may show the skip on its way");
        assert!(f.arrived(3, Some(4), Some(4)));
        assert!(f.landed(Some(4), true, 800));
        // Moved on meanwhile (previous, a jump): the press is dropped.
        assert!(!f.next(false, true, Some(4), 1_000));
        assert!(f.start(true, 0, Some(4)));
        assert!(!f.skip_waiting(Some(5), 1_010));
        assert!(f.arrived(3, Some(4), Some(4)));
        assert!(!f.landed(Some(5), true, 1_200));
        // A press while a fetch is out waits for it; a press with a song after clears the waiting one.
        assert!(f.start(true, 1, Some(6)));
        assert!(!f.next(false, true, Some(7), 2_000));
        assert!(!f.start(true, 0, Some(6)), "one on the wire");
        assert!(f.next(true, true, Some(7), 2_100), "there is a next now");
        assert!(f.arrived(2, Some(6), Some(6)));
        assert!(!f.landed(Some(7), true, 2_200), "that press was already taken");
        // A queue that cannot be refilled remembers nothing.
        assert!(!f.next(false, false, Some(8), 3_000));
        assert!(!f.skip_waiting(Some(8), 3_000));
        assert!(f.start(true, 0, Some(8)));
        assert!(f.arrived(1, Some(8), Some(8)));
        assert!(!f.landed(Some(8), true, 3_100));
        // Nothing came: the waiting next goes with the fetch.
        assert!(!f.next(false, true, Some(6), 4_000));
        assert!(f.start(true, 0, Some(6)));
        assert!(!f.arrived(0, Some(6), Some(6)));
        assert!(f.start(true, 0, Some(6)));
        assert!(f.arrived(1, Some(6), Some(6)));
        assert!(!f.landed(Some(6), true, 4_100));
        // Landed with nowhere to go (the songs went in but the player cannot step): no skip.
        assert!(!f.next(false, true, Some(9), 5_000));
        assert!(f.start(true, 0, Some(9)));
        assert!(f.arrived(1, Some(9), Some(9)));
        assert!(!f.landed(Some(9), false, 5_100));

        // Waiting next expires and counts once.
        // Songs took 4.6 s: they go in, no skip.
        let mut f = Refill::new();
        assert!(!f.next(false, true, Some(10), 10_000));
        assert!(f.start(true, 0, Some(10)));
        assert!(f.skip_waiting(Some(10), 10_000 + NEXT_KEPT_MS));
        assert!(!f.skip_waiting(Some(10), 10_001 + NEXT_KEPT_MS), "the wait shows no longer than it holds");
        assert!(f.arrived(15, Some(10), Some(10)), "the songs still go in");
        assert!(!f.landed(Some(10), true, 14_600), "a press 4.6 s old is not taken");
        // A fast answer: taken.
        assert!(!f.next(false, true, Some(2), 20_000));
        assert!(f.start(true, 0, Some(2)));
        assert!(f.arrived(15, Some(2), Some(2)));
        assert!(f.landed(Some(2), true, 20_000 + NEXT_KEPT_MS), "at the edge of the window still");
        // Mashed: six presses, one skip, the window counted from the last of them.
        assert!(!f.next(false, true, Some(11), 30_000));
        assert!(f.start(true, 0, Some(11)));
        for k in 1..6 {
            assert!(!f.next(false, true, Some(11), 30_000 + k * 150));
            assert!(!f.start(true, 0, Some(11)), "one fetch for all of them");
        }
        assert!(f.arrived(15, Some(11), Some(11)));
        assert!(f.landed(Some(11), true, 30_750 + NEXT_KEPT_MS - 1), "within the window of the last press");
        assert!(!f.landed(Some(11), true, 30_750 + NEXT_KEPT_MS - 1), "and only once");
        // Mashed and then the answer was slow: nothing.
        assert!(!f.next(false, true, Some(12), 40_000));
        assert!(f.start(true, 0, Some(12)));
        assert!(!f.next(false, true, Some(12), 40_300));
        assert!(f.arrived(15, Some(12), Some(12)));
        assert!(!f.landed(Some(12), true, 40_301 + NEXT_KEPT_MS));
    }

    #[test]
    fn previous_and_repeat() {
        assert!(previous_restarts(5_000, true, false));
        assert!(!previous_restarts(1_000, true, false));
        assert!(!previous_restarts(5_000, true, true), "always skips");
        assert!(previous_restarts(5_000, false, true), "nothing before to skip to: restart");
        assert_eq!((next_repeat(0), next_repeat(2), next_repeat(1)), (2, 1, 0));
    }
}
