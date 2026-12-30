//! The queue: songs in list order, play order under shuffle, hand-added marks, current song, repeat,
//! and the offline bridge. Every change is made here first and mirrored to the platform's player.

use std::sync::Arc;

use crate::key::ItemKey;
use crate::queue::{is_permutation, place, shuffle, shuffle_around, shuffle_in};

/// How a song came into the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hand {
    /// Part of the list it was played from.
    #[default]
    No,
    /// Play next.
    Next,
    /// Add to queue.
    Last,
    /// A download played by the offline bridge while the server is unreachable.
    Bridge,
    /// Added by the queue itself: autofill past the end, or what plays when the queue ended.
    Auto,
}

impl Hand {
    /// Added by the user (Play next, Add to queue).
    pub fn by_user(self) -> bool {
        matches!(self, Hand::Next | Hand::Last)
    }

    /// Chosen by the user: added by hand, or part of what they played.
    pub fn chosen(self) -> bool {
        matches!(self, Hand::No | Hand::Next | Hand::Last)
    }
}

/// A list change for the platform's player: remove the ranges (last first), insert `count` at `at`,
/// then seek to `seek` if set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    pub remove: Vec<(usize, usize)>,
    pub at: usize,
    pub count: usize,
    pub seek: Option<usize>,
}

/// A removed song with what is needed to restore it (undo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub id: ItemKey,
    /// List index.
    pub at: usize,
    pub hand: Hand,
    /// Play order position while shuffling.
    pub turn: Option<usize>,
}

impl Taken {
    /// If shuffle started after removal, the list index was also the song's turn.
    fn restore_turn(&self, len: usize) -> usize {
        self.turn.unwrap_or(self.at).min(len)
    }
}

/// media3's repeat modes, same numbers.
pub const REPEAT_OFF: u8 = 0;
pub const REPEAT_ONE: u8 = 1;
pub const REPEAT_ALL: u8 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Playlist {
    /// Shared with the copies the player and its engine read, until one of them is edited: a long queue is
    /// held once, and handing it over copies no song.
    ids: Arc<Vec<ItemKey>>,
    /// Each entry's sequence number: who it is across edits, whatever song it holds. Shared as `ids`.
    seqs: Arc<Vec<u64>>,
    last_seq: u64,
    /// Entries queued into an empty list. They shuffle as list songs but can still carry Jam requests.
    first_batch: std::ops::Range<u64>,
    hand: Vec<Hand>,
    /// The play order while shuffling (list indexes, each once); `None`: list order.
    order: Option<Vec<usize>>,
    /// Shuffle shown as on: shuffling, or a list pre-shuffled before queueing (weighted shuffle).
    /// [`Self::show_shuffle`] changes it before `order` follows, so until then the two can differ.
    lit: bool,
    cur: Option<usize>,
    /// While bridging: the song to resume when the server is back.
    parked: Option<usize>,
    repeat: u8,
    /// Bumped on every change.
    rev: u64,
    /// Bumped only when the list's songs change.
    list_rev: u64,
    records: u64,
    /// What the user's last removal took out, for undo, in the order taken: one song, or what a clear
    /// took. Forgotten with a new list.
    taken: Vec<Taken>,
    /// The parked entry's original list index in this undo, while its bridge is still active.
    taken_parked: Option<usize>,
}

/// Moves `v[from..to]` to start at `at` (an index once they are taken out).
fn move_within<T>(v: &mut [T], from: usize, to: usize, at: usize) {
    if at < from {
        v[at..to].rotate_right(to - from);
    } else {
        v[from..at + to - from].rotate_left(to - from);
    }
}

/// How many of a row of places are counted, up to any of them (a Fenwick tree): each question and change
/// takes the logarithm of the row's length.
struct Tally(Vec<i32>);

impl Tally {
    fn new(n: usize) -> Tally {
        Tally(vec![0; n + 1])
    }

    fn add(&mut self, at: usize, n: i32) {
        let mut i = at + 1;
        while i < self.0.len() {
            self.0[i] += n;
            i += i.isolate_lowest_one();
        }
    }

    /// The counted places before `at`.
    fn before(&self, at: usize) -> usize {
        let (mut i, mut n) = (at, 0);
        while i > 0 {
            n += self.0[i];
            i &= i - 1;
        }
        n as usize
    }

    /// The counted place with `n` counted before it.
    fn nth(&self, n: usize) -> usize {
        let (mut at, mut left) = (0, n as i32);
        let mut step = self.0.len().next_power_of_two();
        while step > 0 {
            if at + step < self.0.len() && self.0[at + step] <= left {
                at += step;
                left -= self.0[at];
            }
            step >>= 1;
        }
        at
    }
}

impl Playlist {
    /// The queue as another thread plays it: the same but for what an undo would put back.
    pub fn to_play(&self) -> Playlist {
        Playlist {
            ids: self.ids.clone(),
            seqs: self.seqs.clone(),
            first_batch: self.first_batch.clone(),
            hand: self.hand.clone(),
            order: self.order.clone(),
            taken: Vec::new(),
            taken_parked: None,
            ..*self
        }
    }

    pub fn ids(&self) -> &[ItemKey] {
        &self.ids
    }
    /// [`Playlist::ids`], to keep: an edit copies them only while someone does.
    pub fn shared_ids(&self) -> &Arc<Vec<ItemKey>> {
        &self.ids
    }
    /// The entries' sequence numbers, in list order.
    pub fn seqs(&self) -> &Arc<Vec<u64>> {
        &self.seqs
    }
    /// The last number issued, including entries since removed.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }
    /// Where the entry numbered `seq` is now.
    pub fn index_of(&self, seq: u64) -> Option<usize> {
        self.seqs.iter().position(|&s| s == seq)
    }
    /// `n` new sequence numbers.
    fn fresh(&mut self, n: usize) -> std::ops::Range<u64> {
        self.last_seq += n as u64;
        self.last_seq - n as u64 + 1..self.last_seq + 1
    }
    pub fn len(&self) -> usize {
        self.ids.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
    pub fn current(&self) -> Option<usize> {
        self.cur
    }
    pub fn current_id(&self) -> Option<&ItemKey> {
        self.cur.and_then(|i| self.ids.get(i))
    }
    pub fn shuffling(&self) -> bool {
        self.order.is_some()
    }
    pub fn lit(&self) -> bool {
        self.lit
    }
    pub fn repeat(&self) -> u8 {
        self.repeat
    }
    pub fn rev(&self) -> u64 {
        self.rev
    }
    pub fn list_rev(&self) -> u64 {
        self.list_rev
    }
    pub fn hand(&self, i: usize) -> Hand {
        self.hand.get(i).copied().unwrap_or_default()
    }
    pub fn parked_id(&self) -> Option<&ItemKey> {
        self.parked.and_then(|i| self.ids.get(i))
    }
    pub fn by_hand(&self) -> impl Iterator<Item = usize> + '_ {
        self.hand.iter().enumerate().filter(|(_, h)| h.by_user()).map(|(i, _)| i)
    }

    /// Entries added with Play next or Add to queue, including the batch that started the list.
    pub fn queued_by_user(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len()).filter(|&i| self.hand[i].by_user() || (self.hand[i] == Hand::No && self.first_batch.contains(&self.seqs[i])))
    }

    /// Whether songs added by hand to an empty queue started it, some of them still in it.
    pub fn started_by_hand(&self) -> bool {
        self.seqs.iter().zip(&self.hand).any(|(s, h)| *h == Hand::No && self.first_batch.contains(s))
    }

    /// The list just set was started by hand before it was saved ([`Playlist::started_by_hand`]).
    pub fn start_by_hand(&mut self) {
        if let (Some(&first), Some(&last)) = (self.seqs.iter().min(), self.seqs.iter().max()) {
            self.first_batch = first..last + 1;
        }
    }

    /// The play order when shuffling.
    pub fn shuffle_order(&self) -> Option<&[usize]> {
        self.order.as_deref()
    }

    /// The list indexes in the order they play.
    pub fn play_order(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        let n = self.order.as_ref().map_or(self.ids.len(), Vec::len);
        (0..n).map(move |k| self.order.as_ref().map_or(k, |o| o[k]))
    }

    fn position(&self, i: usize) -> Option<usize> {
        match &self.order {
            Some(order) => order.iter().position(|&o| o == i),
            None => (i < self.ids.len()).then_some(i),
        }
    }

    fn at_position(&self, p: usize) -> Option<usize> {
        match &self.order {
            Some(order) => order.get(p).copied(),
            None => (p < self.ids.len()).then_some(p),
        }
    }

    /// The first playable entry starting at `i`. Both a provider lookup and the
    /// player must walk past the same skipped entries, including during shuffle.
    pub fn playable_from(&self, i: usize, skips: impl Fn(usize) -> bool) -> usize {
        let mut at = i;
        for _ in 0..self.len() {
            if !skips(at) {
                return at;
            }
            match self.next_of(at, self.walk_repeat()) {
                Some(n) if n != i => at = n,
                Some(_) => return i, // All skipped. Keep Repeat One on the original entry.
                None => return at,
            }
        }
        at
    }

    /// The song after `i` in play order, repeat as given (media3's `getNextWindowIndex`).
    pub fn next_of(&self, i: usize, repeat: u8) -> Option<usize> {
        if repeat == REPEAT_ONE {
            return Some(i);
        }
        let p = self.position(i)?;
        match self.at_position(p + 1) {
            Some(n) => Some(n),
            None if repeat == REPEAT_ALL => self.at_position(0),
            None => None,
        }
    }

    /// The song before `i` in play order.
    pub fn previous_of(&self, i: usize, repeat: u8) -> Option<usize> {
        if repeat == REPEAT_ONE {
            return Some(i);
        }
        let p = self.position(i)?;
        match p.checked_sub(1).and_then(|q| self.at_position(q)) {
            Some(n) => Some(n),
            None if repeat == REPEAT_ALL => self.at_position(self.ids.len().checked_sub(1)?),
            None => None,
        }
    }

    /// Manual skips and neighboring entries wrap even when this song repeats.
    pub fn walk_repeat(&self) -> u8 {
        if self.repeat == REPEAT_ONE { REPEAT_ALL } else { self.repeat }
    }

    pub fn next(&self) -> Option<usize> {
        self.next_of(self.cur?, self.walk_repeat())
    }
    pub fn previous(&self) -> Option<usize> {
        self.previous_of(self.cur?, self.walk_repeat())
    }

    /// Songs after the current one in play order, ignoring repeat.
    pub fn songs_after(&self) -> usize {
        match self.cur.and_then(|c| self.position(c)) {
            Some(p) => self.len() - 1 - p,
            None => 0,
        }
    }

    /// The current song and those after it in play order, ignoring repeat.
    pub fn upcoming(&self) -> impl Iterator<Item = usize> + '_ {
        let from = self.cur.and_then(|c| self.position(c)).unwrap_or(self.len());
        (from..self.len()).filter_map(move |p| self.at_position(p))
    }

    /// Clears the queue by the user: the songs after the current one in play order go, remembered for
    /// [`Playlist::restore_all_taken`]. Returns their list indexes in the order removed, highest first, so
    /// each still names its song while those after it in the list go one by one.
    pub fn clear_upcoming(&mut self) -> Vec<usize> {
        let mut after: Vec<usize> = self.upcoming().skip(1).collect();
        after.sort_unstable_by(|a, b| b.cmp(a));
        let Some(cur) = self.cur.filter(|_| !after.is_empty()) else {
            self.taken.clear();
            self.taken_parked = None;
            return after;
        };
        // Each song's turn as it goes, those after it in the list gone already.
        let turns: Option<Vec<usize>> = self.order.as_ref().map(|order| {
            let mut place = vec![0; order.len()];
            order.iter().enumerate().for_each(|(p, &i)| place[i] = p);
            let mut gone = Tally::new(order.len());
            after
                .iter()
                .map(|&i| {
                    let turn = place[i] - gone.before(place[i]);
                    gone.add(place[i], 1);
                    turn
                })
                .collect()
        });
        self.taken = after.iter().enumerate().map(|(k, &at)| Taken { id: self.ids[at].clone(), at, hand: self.hand(at), turn: turns.as_ref().map(|t| t[k]) }).collect();
        // Where each song left is now.
        let mut stays = vec![true; self.ids.len()];
        after.iter().for_each(|&i| stays[i] = false);
        let mut left = 0;
        let now: Vec<usize> = stays
            .iter()
            .map(|&s| {
                left += s as usize;
                left - s as usize
            })
            .collect();
        fn only<T>(v: &mut Vec<T>, stays: &[bool]) {
            let mut stays = stays.iter();
            v.retain(|_| *stays.next().expect("one each"));
        }
        only(Arc::make_mut(&mut self.ids), &stays);
        only(Arc::make_mut(&mut self.seqs), &stays);
        only(&mut self.hand, &stays);
        if let Some(order) = self.order.as_mut() {
            order.retain(|&i| stays[i]);
            order.iter_mut().for_each(|i| *i = now[*i]);
        }
        self.cur = Some(now[cur]);
        // A cleared parked song has no successor left in play order.
        let parked = self.parked.filter(|_| self.bridging());
        self.taken_parked = parked.filter(|&h| !stays[h]);
        self.parked = parked.filter(|&h| stays[h]).map(|h| now[h]);
        self.list_rev += 1;
        self.rev += 1;
        after
    }

    /// Replaces the queue, starting at `start` (`None`: a random song when shuffling, else 0). Returns
    /// the start. A start on the current song keeps its entry: the list is made around it.
    pub fn set(&mut self, ids: Vec<ItemKey>, start: Option<usize>, shuffling: bool, seed: u64) -> Option<usize> {
        let n = ids.len();
        let kept = start.zip(self.cur).filter(|&(s, c)| ids.get(s).is_some_and(|id| *id == self.ids[c])).map(|(s, c)| (s, self.seqs[c]));
        self.ids = Arc::new(ids);
        let mut seqs: Vec<u64> = self.fresh(n).collect();
        if let Some((s, seq)) = kept {
            seqs[s] = seq;
        }
        self.seqs = Arc::new(seqs);
        self.list_rev += 1;
        self.taken.clear();
        self.taken_parked = None;
        // The entry that plays on is part of the new list now.
        self.first_batch = 0..0;
        self.hand = vec![Hand::No; n];
        self.parked = None;
        self.lit = shuffling;
        self.cur = match (n, start) {
            (0, _) => None,
            (_, Some(s)) => Some(s.min(n - 1)),
            (_, None) if shuffling => {
                let mut all: Vec<usize> = (0..n).collect();
                shuffle(&mut all, seed);
                Some(all[0])
            }
            (_, None) => Some(0),
        };
        self.order = self.cur.filter(|_| shuffling).map(|c| shuffle_around(n, c, 0, |_| Hand::No, seed));
        self.rev += 1;
        self.cur
    }

    /// Replaces the queue, shuffled into `order` (list indexes, each once) and starting at `start`: the
    /// play order a queue had on another device. An order that does not fit the list is shuffled here.
    pub fn set_in_order(&mut self, ids: Vec<ItemKey>, start: usize, order: Vec<usize>, seed: u64) -> Option<usize> {
        let n = ids.len();
        let at = self.set(ids, Some(start), true, seed);
        if let Some(o) = self.order.as_mut().filter(|_| is_permutation(&order, n)) {
            *o = order;
        }
        at
    }

    /// Play next / Add to queue; returns the list index. An empty queue takes them as its list.
    pub fn add(&mut self, ids: Vec<ItemKey>, hand: Hand) -> usize {
        let count = ids.len();
        let Some(cur) = self.cur.filter(|_| !self.ids.is_empty()) else {
            let at = self.ids.len();
            // The first batch is the list. A second pick can arrive before the engine reports track one.
            self.insert(at, ids, if at == 0 { Hand::No } else { hand });
            if at == 0 && hand.by_user() && count > 0 {
                self.first_batch = self.seqs[0]..self.last_seq + 1;
            }
            self.moved_to(0);
            return at;
        };
        let p = place(self.ids.len(), cur, |i| self.hand[i].by_user(), self.order.as_deref(), hand == Hand::Last, count);
        self.splice(p.at, ids, hand);
        if let Some(o) = p.order {
            self.order = Some(o);
        }
        self.rev += 1;
        p.at
    }

    /// Songs about to be added by hand (`hands`, as for [`Playlist::take`]): autofill's own copies of them
    /// still to play go, so a song picked plays once. Returns their list indexes in the order removed,
    /// highest first. What the user or the list put in stays, and so does the song playing.
    pub fn drop_auto(&mut self, ids: &[ItemKey], hands: &[Hand]) -> Vec<usize> {
        if hands.is_empty() || !hands.iter().all(|h| h.by_user()) {
            return Vec::new();
        }
        let mut gone: Vec<usize> = self.upcoming().skip(1).filter(|&i| self.hand(i) == Hand::Auto && ids.contains(&self.ids[i])).collect();
        gone.sort_unstable_by(|a, b| b.cmp(a));
        gone.iter().for_each(|&i| self.remove(i, i + 1));
        gone
    }

    /// Songs from a controller, with a mark per song. In an empty queue the first hand-added batch
    /// becomes the list so it can be shuffled. Later picks go where [`Playlist::add`] puts them
    /// (the first mark decides). Other batches go at `at`, marked [`Hand::Auto`] if all are the queue's own.
    pub fn take(&mut self, at: usize, ids: Vec<ItemKey>, hands: &[Hand]) -> usize {
        if !hands.is_empty() && hands.iter().all(|h| h.by_user()) {
            return self.add(ids, hands[0]);
        }
        let at = at.min(self.ids.len());
        // A controller's insert of the queue's own songs stays the queue's; anything else is the list's.
        let hand = if !hands.is_empty() && hands.iter().all(|&h| h == Hand::Auto) { Hand::Auto } else { Hand::No };
        self.insert(at, ids, hand);
        at
    }

    /// Marks each song with how it came into the queue (`hands`, one per song, in list order); a list of
    /// another length leaves the marks as they were.
    pub fn mark(&mut self, hands: Vec<Hand>) {
        if hands.len() == self.ids.len() {
            self.hand = hands;
            self.rev += 1;
        }
    }

    /// Shows shuffle on/off at once, before the change itself arrives.
    pub fn show_shuffle(&mut self, on: bool) {
        self.lit = on;
    }

    /// The rest of the list's own songs, joining its end: in list order after the others, or, shuffling,
    /// each at a random place among the songs not played yet ([`shuffle_in`]). Returns where they went in
    /// the list.
    pub fn extend(&mut self, ids: Vec<ItemKey>, seed: u64) -> usize {
        let (at, count) = (self.ids.len(), ids.len());
        self.splice(at, ids, Hand::No);
        if let Some(mut order) = self.order.take() {
            shuffle_in(&mut order, self.cur, at, count, |i| self.hand[i], seed);
            self.order = Some(order);
        }
        self.rev += 1;
        at
    }

    /// A plain insert at `at`; under shuffle the songs play after the rest.
    pub fn insert(&mut self, at: usize, ids: Vec<ItemKey>, hand: Hand) {
        let at = at.min(self.ids.len());
        let count = ids.len();
        self.splice(at, ids, hand);
        if let Some(order) = self.order.as_mut() {
            for o in order.iter_mut() {
                if *o >= at {
                    *o += count;
                }
            }
            order.extend(at..at + count);
        }
        self.rev += 1;
    }

    fn splice(&mut self, at: usize, ids: Vec<ItemKey>, hand: Hand) {
        let count = ids.len();
        Arc::make_mut(&mut self.ids).splice(at..at, ids);
        let seqs = self.fresh(count);
        Arc::make_mut(&mut self.seqs).splice(at..at, seqs);
        self.list_rev += 1;
        self.hand.splice(at..at, std::iter::repeat_n(hand, count));
        for i in [self.cur.as_mut(), self.parked.as_mut()].into_iter().flatten() {
            if *i >= at {
                *i += count;
            }
        }
    }

    /// Removes `from..to`. If the current song goes, the next remaining in play order becomes current
    /// (else the previous), as media3 does.
    pub fn remove(&mut self, from: usize, to: usize) {
        let to = to.min(self.ids.len());
        if from >= to {
            return;
        }
        let gone = |i: usize| (from..to).contains(&i);
        let shift = |i: usize| if i >= to { i - (to - from) } else { i };
        if let Some(c) = self.cur {
            if gone(c) {
                let order: Vec<usize> = self.play_order().collect();
                let p = order.iter().position(|&o| o == c).unwrap_or(0);
                let after = order[p..].iter().find(|&&o| !gone(o)).or_else(|| order[..p].iter().rev().find(|&&o| !gone(o)));
                self.cur = after.map(|&i| shift(i));
            } else {
                self.cur = Some(shift(c));
            }
        }
        // If the parked song goes, resume at the next surviving entry in play order.
        self.parked = self.parked.and_then(|h| {
            if !gone(h) {
                return Some(shift(h));
            }
            self.play_order().skip(self.position(h)? + 1).find(|&i| !gone(i) && self.hand[i] != Hand::Bridge).map(shift)
        });
        Arc::make_mut(&mut self.ids).drain(from..to);
        Arc::make_mut(&mut self.seqs).drain(from..to);
        self.list_rev += 1;
        self.hand.drain(from..to);
        if let Some(order) = self.order.as_mut() {
            order.retain(|&o| !gone(o));
            for o in order.iter_mut() {
                *o = shift(*o);
            }
        }
        // Parked only while the bridge's songs are in.
        if (self.parked.is_some() || self.taken_parked.is_some()) && !self.bridging() {
            self.parked = None;
            self.taken_parked = None;
        }
        if self.ids.is_empty() {
            self.cur = None;
            self.order = None;
        }
        self.rev += 1;
    }

    /// [`Playlist::remove`] by the user; a single song is remembered for [`Playlist::restore_taken`].
    pub fn remove_undoably(&mut self, from: usize, to: usize) {
        self.taken = if to == from + 1 { self.taken(from).into_iter().collect() } else { Vec::new() };
        self.taken_parked = self.parked.filter(|&h| h == from && !self.taken.is_empty());
        self.remove(from, to);
    }

    /// The songs an undo would put back, in the order they were taken out.
    pub fn undoable(&self) -> impl DoubleEndedIterator<Item = &ItemKey> {
        self.taken.iter().map(|t| &t.id)
    }

    /// Puts back `id`, if the last removal took it out; returns the list index. Songs a clear took go
    /// back exactly where they were when put back last taken first, as another device's undo sends them.
    pub fn restore_taken(&mut self, id: &ItemKey) -> Option<usize> {
        let t = self.taken.remove(self.taken.iter().rposition(|t| t.id == *id)?);
        Some(self.restore(&t))
    }

    /// Puts back everything the last removal took out, last taken first; returns the list index of
    /// each as it went back.
    pub fn restore_all_taken(&mut self) -> Vec<usize> {
        let mut back = std::mem::take(&mut self.taken);
        back.reverse();
        // A clear's go back in list order, each after the one before it: put in at once, as one by one takes
        // the square of their number.
        if self.cur.is_none() || !back.windows(2).all(|w| w[0].at < w[1].at) {
            return back.iter().map(|t| self.restore(t)).collect();
        }
        let (had, count) = (self.ids.len(), back.len());
        let at: Vec<usize> = back.iter().enumerate().map(|(k, t)| t.at.min(had + k)).collect();
        let parked = self.taken_parked.take().and_then(|h| back.iter().position(|t| t.at == h)).map(|k| at[k]);
        // Their turns, each counted with those before it back and those after it not.
        let turns: Option<Vec<usize>> = self.order.is_some().then(|| {
            let mut free = Tally::new(had + count);
            (0..had + count).for_each(|p| free.add(p, 1));
            let mut turns = vec![0; count];
            for (k, t) in back.iter().enumerate().rev() {
                let p = free.nth(t.restore_turn(had + k));
                free.add(p, -1);
                turns[k] = p;
            }
            turns
        });
        // Where each song that stayed goes.
        let mut now = Vec::with_capacity(had);
        let mut ahead = 0;
        for i in 0..had {
            while ahead < count && at[ahead] <= i + ahead {
                ahead += 1;
            }
            now.push(i + ahead);
        }
        fn with<T>(v: &mut Vec<T>, at: &[usize], back: impl Iterator<Item = T>) {
            let n = v.len() + at.len();
            let (mut stayed, mut back, mut next) = (std::mem::take(v).into_iter(), back, at.iter().peekable());
            v.reserve(n);
            v.extend((0..n).filter_map(|i| if next.next_if(|&&a| a == i).is_some() { back.next() } else { stayed.next() }));
        }
        let hands: Vec<Hand> = back.iter().map(|t| t.hand).collect();
        with(&mut self.hand, &at, hands.into_iter());
        with(Arc::make_mut(&mut self.ids), &at, back.into_iter().map(|t| t.id));
        let seqs = self.fresh(count);
        with(Arc::make_mut(&mut self.seqs), &at, seqs);
        if let (Some(order), Some(turns)) = (self.order.as_mut(), turns) {
            let mut whole = vec![usize::MAX; had + count];
            turns.iter().zip(&at).for_each(|(&p, &i)| whole[p] = i);
            let mut stayed = order.iter().map(|&i| now[i]);
            whole.iter_mut().filter(|i| **i == usize::MAX).for_each(|i| *i = stayed.next().expect("one each"));
            *order = whole;
        }
        self.cur = self.cur.map(|c| now[c]);
        self.parked = parked.or_else(|| self.parked.map(|h| now[h]));
        self.list_rev += 1;
        self.rev += 1;
        at
    }

    /// Snapshot of the song at `at` for [`Playlist::restore`].
    pub fn taken(&self, at: usize) -> Option<Taken> {
        let id = self.ids.get(at)?.clone();
        Some(Taken { id, at, hand: self.hand(at), turn: self.order.as_ref().and_then(|_| self.position(at)) })
    }

    /// Puts a removed song back at its list index (clamped) and play order position, with its marks. The
    /// current song stays current. Returns the list index.
    pub fn restore(&mut self, t: &Taken) -> usize {
        let at = t.at.min(self.ids.len());
        let was_empty = self.ids.is_empty();
        self.splice(at, vec![t.id.clone()], t.hand);
        if self.taken_parked == Some(t.at) {
            self.parked = Some(at);
            self.taken_parked = None;
        }
        if let Some(order) = self.order.as_mut() {
            for o in order.iter_mut() {
                if *o >= at {
                    *o += 1;
                }
            }
            order.insert(t.restore_turn(order.len()), at);
        }
        if was_empty {
            self.cur = Some(0);
        }
        self.rev += 1;
        at
    }

    /// A single song moves between the two list indexes in play order. Under shuffle this leaves
    /// the original list intact. A media3 range move edits the underlying list.
    pub fn move_range(&mut self, from: usize, to: usize, new_index: usize) {
        let n = self.ids.len();
        let to = to.min(n);
        if from >= to || from == new_index {
            return;
        }
        let new_index = new_index.min(n - (to - from));
        if to == from + 1 {
            if let Some(order) = &mut self.order {
                let (Some(start), Some(end)) = (order.iter().position(|&i| i == from), order.iter().position(|&i| i == new_index)) else { return };
                move_within(order, start, start + 1, end);
                self.rev += 1;
                return;
            }
        }
        move_within(Arc::make_mut(&mut self.ids).as_mut_slice(), from, to, new_index);
        move_within(&mut self.hand, from, to, new_index);
        move_within(Arc::make_mut(&mut self.seqs).as_mut_slice(), from, to, new_index);
        // Outside the moved range, account for its removal, then its insertion.
        let count = to - from;
        let remap = |i: usize| {
            if (from..to).contains(&i) {
                return new_index + (i - from);
            }
            let remaining = if i >= to { i - count } else { i };
            if remaining >= new_index { remaining + count } else { remaining }
        };
        self.list_rev += 1;
        self.cur = self.cur.map(remap);
        self.parked = self.parked.map(remap);
        for o in self.order.iter_mut().flatten() {
            *o = remap(*o);
        }
        self.rev += 1;
    }

    /// Turns shuffle on ([`shuffle_around`]) or off (list order).
    pub fn set_shuffle(&mut self, on: bool, seed: u64) {
        self.lit = on;
        if on == self.shuffling() {
            return;
        }
        self.order = match (on && !self.ids.is_empty(), self.cur) {
            (true, Some(c)) => Some(shuffle_around(self.ids.len(), c, c, |i| self.hand[i], seed)),
            (true, None) => {
                let mut all: Vec<usize> = (0..self.ids.len()).collect();
                shuffle(&mut all, seed);
                Some(all)
            }
            (false, _) => None,
        };
        self.rev += 1;
    }

    /// Replaces the play order while shuffling with `order` (list indexes, each once); false, and the
    /// order kept, when it does not fit the list.
    pub fn reorder(&mut self, order: Vec<usize>) -> bool {
        let n = self.ids.len();
        let Some(o) = self.order.as_mut().filter(|_| is_permutation(&order, n)) else {
            return false;
        };
        *o = order;
        self.rev += 1;
        true
    }

    /// The offline bridge's downloads are in the queue.
    pub fn bridging(&self) -> bool {
        self.hand.contains(&Hand::Bridge)
    }

    /// The next song is the parked one (the bridge ran out of downloads).
    pub fn next_is_parked(&self) -> bool {
        self.parked.is_some() && self.cur.and_then(|c| self.next_of(c, REPEAT_OFF)) == self.parked
    }

    /// Inserts downloads to play while offline: the first time before the current (failed) song, which is
    /// parked, and playing the first; later just before the parked song. Given order, even under shuffle.
    pub fn bridge(&mut self, ids: Vec<ItemKey>) -> Option<Splice> {
        if ids.is_empty() {
            return None;
        }
        let (before, starting) = match (self.parked, self.cur) {
            (Some(h), _) => (h, false),
            (None, Some(c)) => (c, true),
            (None, None) => return None,
        };
        let count = ids.len();
        let pos = self.position(before);
        self.splice(before, ids, Hand::Bridge);
        if let Some(order) = self.order.as_mut() {
            for o in order.iter_mut() {
                if *o >= before {
                    *o += count;
                }
            }
            let pos = pos.unwrap_or(order.len());
            order.splice(pos..pos, before..before + count);
        }
        if starting {
            self.taken_parked = None;
            self.parked = Some(before + count);
            self.cur = Some(before);
        }
        self.rev += 1;
        Some(Splice { remove: Vec::new(), at: before, count, seek: starting.then_some(before) })
    }

    /// The song playing is the user's, not one of the bridge's: they skipped out of the bridge.
    pub fn left_bridge(&self) -> bool {
        self.bridging() && self.cur.is_some_and(|c| self.hand[c] != Hand::Bridge)
    }

    /// Server back: removes the bridge's songs and plays the parked song.
    pub fn unbridge(&mut self) -> Option<Splice> {
        // With no successor, removing the current download would select a song from history.
        // Let it finish just as when the server answers during a bridge song.
        if self.parked.is_none() && !self.left_bridge() {
            return self.shorten_bridge();
        }
        self.end_bridge(self.parked.is_some())
    }

    /// Server back after the user left the bridge: removes the bridge's songs; the song playing goes on.
    pub fn leave_bridge(&mut self) -> Option<Splice> {
        self.end_bridge(false)
    }

    /// Server back while a bridge song plays: the bridge's other songs go, so the parked song is next.
    /// That one ends the bridge as a song of the user's does ([`Playlist::left_bridge`]).
    pub fn shorten_bridge(&mut self) -> Option<Splice> {
        let c = self.cur.filter(|&c| self.hand[c] == Hand::Bridge)?;
        let runs = self.bridge_runs(Some(c));
        if runs.is_empty() {
            return None;
        }
        for &(from, to) in &runs {
            self.remove(from, to);
        }
        self.rev += 1;
        Some(Splice { remove: runs, at: 0, count: 0, seek: None })
    }

    /// The runs of the bridge's songs but `except`, last first, for removing in turn.
    fn bridge_runs(&self, except: Option<usize>) -> Vec<(usize, usize)> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (i, h) in self.hand.iter().enumerate() {
            if *h == Hand::Bridge && Some(i) != except {
                match runs.last_mut() {
                    Some((_, to)) if *to == i => *to = i + 1,
                    _ => runs.push((i, i + 1)),
                }
            }
        }
        runs.reverse();
        runs
    }

    fn end_bridge(&mut self, resume_parked: bool) -> Option<Splice> {
        if !self.bridging() {
            return None;
        }
        let runs = self.bridge_runs(None);
        // Make the parked song current first so removing the bridge does not move it.
        if let Some(h) = self.parked.filter(|_| resume_parked) {
            self.cur = Some(h);
        }
        for &(from, to) in &runs {
            self.remove(from, to);
        }
        let parked = self.parked.take();
        let seek = if resume_parked { parked.or(self.cur) } else { None };
        if seek.is_some() {
            self.cur = seek;
        }
        self.rev += 1;
        Some(Splice { remove: runs, at: 0, count: 0, seek })
    }

    pub fn set_repeat(&mut self, mode: u8) {
        self.repeat = mode;
    }

    /// Its songs' records changed (a seal corrected): readers holding them read them again.
    pub fn records_changed(&mut self) {
        self.rev += 1;
        self.list_rev += 1;
        self.records += 1;
    }

    /// How many times [`Playlist::records_changed`]: while it stays, an entry's song is as it was read.
    pub fn records(&self) -> u64 {
        self.records
    }

    /// The player moved to `index` by itself.
    pub fn moved_to(&mut self, index: usize) {
        if index < self.ids.len() && self.cur != Some(index) {
            self.cur = Some(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<ItemKey> {
        v.iter().map(|s| ItemKey::own(*s)).collect()
    }

    fn list(p: &Playlist) -> Vec<&str> {
        p.ids().iter().map(|k| k.id.as_str()).collect()
    }

    fn played(p: &Playlist) -> Vec<&str> {
        p.play_order().map(|i| p.ids()[i].id.as_str()).collect()
    }

    fn current(p: &Playlist) -> Option<&str> {
        p.current_id().map(|k| k.id.as_str())
    }

    fn parked(p: &Playlist) -> Option<&str> {
        p.parked_id().map(|k| k.id.as_str())
    }

    #[test]
    fn the_rest_of_a_list_joins_its_end() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b"]), Some(1), false, 0);
        assert_eq!(p.extend(ids(&["c", "d"]), 3), 2);
        assert_eq!(list(&p), ["a", "b", "c", "d"]);
        assert_eq!((p.current(), p.next()), (Some(1), Some(2)), "they play after the song playing, in order");
        assert_eq!(p.by_hand().count(), 0, "the list's own songs");

        p.set(ids(&["a", "b", "c"]), None, true, 5);
        let cur = p.current().unwrap();
        p.extend(ids(&["d", "e"]), 9);
        assert_eq!(p.play_order().next(), Some(cur), "the song playing stays first");
        let mut order: Vec<usize> = p.play_order().collect();
        order.sort();
        assert_eq!(order, [0, 1, 2, 3, 4], "each song once in the play order");
    }

    #[test]
    fn a_handed_order_is_kept() {
        let mut p = Playlist::default();
        assert_eq!(p.set_in_order(ids(&["a", "b", "c", "d"]), 2, vec![3, 2, 0, 1], 7), Some(2));
        assert_eq!(p.play_order().collect::<Vec<_>>(), [3, 2, 0, 1]);
        assert_eq!(p.next(), Some(0));
        assert!(p.lit());

        // Not a whole order of the list: shuffled here, around the start.
        p.set_in_order(ids(&["a", "b", "c"]), 1, vec![1, 1, 0], 7);
        let mut order: Vec<usize> = p.play_order().collect();
        assert_eq!(order[0], 1);
        order.sort();
        assert_eq!(order, [0, 1, 2]);
    }

    #[test]
    fn restore_puts_song_back() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(0), false, 0);
        p.add(ids(&["x"]), Hand::Next);
        assert_eq!(list(&p), ["a", "x", "b", "c", "d"]);
        let t = p.taken(1).unwrap();
        assert_eq!(t, Taken { id: ItemKey::own("x"), at: 1, hand: Hand::Next, turn: None });
        p.remove(1, 2);
        assert_eq!(list(&p), ["a", "b", "c", "d"]);
        assert_eq!(p.restore(&t), 1);
        assert_eq!(list(&p), ["a", "x", "b", "c", "d"]);
        assert_eq!(p.by_hand().collect::<Vec<_>>(), [1], "still one added by hand");
        assert_eq!(p.current(), Some(0));
        assert_eq!(p.next(), Some(1), "and it plays next again");

        // Current song after the removed one moves with the list.
        p.moved_to(3);
        let t = p.taken(1).unwrap();
        p.remove(1, 2);
        assert_eq!(current(&p), Some("c"));
        p.restore(&t);
        assert_eq!((p.current(), current(&p)), (Some(3), Some("c")));
        assert!(p.taken(9).is_none());

        // Restore under shuffle keeps turn.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d", "e", "f"]), Some(2), true, 11);
        let before: Vec<String> = played(&p).iter().map(|s| s.to_string()).collect();
        let at = p.play_order().nth(3).unwrap();
        let t = p.taken(at).unwrap();
        assert_eq!(t.turn, Some(3));
        p.remove(at, at + 1);
        assert_eq!(p.len(), 5);
        assert_eq!(p.restore(&t), at);
        assert_eq!(played(&p), before, "the same play order as before it went");
        assert_eq!(current(&p), Some("c"));

        // Restored current song does not play.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(1), false, 0);
        let t = p.taken(1).unwrap();
        p.remove(1, 2);
        assert_eq!(current(&p), Some("c"), "the next one plays");
        p.restore(&t);
        assert_eq!(list(&p), ["a", "b", "c"]);
        assert_eq!(current(&p), Some("c"), "the music does not go back to it");

        let mut p = Playlist::default();
        p.set(ids(&["only"]), Some(0), false, 0);
        let t = p.taken(0).unwrap();
        p.remove(0, 1);
        assert!(p.is_empty() && p.current().is_none());
        p.restore(&t);
        assert_eq!((list(&p), p.current()), (vec!["only"], Some(0)));

        // Clamped to a shrunken queue.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(0), false, 0);
        let t = p.taken(3).unwrap();
        p.remove(1, 4);
        assert_eq!(p.restore(&t), 1);
        assert_eq!(list(&p), ["a", "d"]);
    }

    #[test]
    fn undo_after_enabling_shuffle_keeps_history_and_manual_picks_in_place() {
        for all in [false, true] {
            // The first copy of a has played. The second was picked to play next.
            for at in [0, 2] {
                let mut p = Playlist::default();
                p.set(ids(&["a", "b", "c", "d", "e"]), Some(1), false, 0);
                p.add(ids(&["x"]), Hand::Last);
                p.add(ids(&["a"]), Hand::Next);
                p.remove_undoably(at, at + 1);
                p.set_shuffle(true, 7);
                if all {
                    assert_eq!(p.restore_all_taken(), [at]);
                } else {
                    assert_eq!(p.restore_taken(&ItemKey::own("a")), Some(at));
                }
                assert_eq!((p.previous(), p.current(), p.next()), (Some(0), Some(1), Some(2)));
                p.add(ids(&["y"]), Hand::Last);
                assert_eq!(&played(&p)[..5], ["a", "b", "a", "x", "y"]);
            }
        }
    }

    #[test]
    fn clearing_a_shuffled_queue_takes_what_plays_after() {
        let mut p = Playlist::default();
        // The copy of a at index 4 has played. The one at index 0 is still to come, before d.
        p.set_in_order(ids(&["a", "b", "c", "d", "a"]), 2, vec![4, 1, 2, 0, 3], 7);
        let before = p.seqs().clone();
        assert_eq!(p.clear_upcoming(), [3, 0]);
        assert_eq!(p.seqs().as_slice(), [before[1], before[2], before[4]]);
        assert_eq!(played(&p), ["a", "b", "c"]);
        assert_eq!(p.current(), Some(1));
    }

    #[test]
    fn a_clear_comes_back_in_place() {
        for shuffling in [false, true] {
            let mut p = Playlist::default();
            p.set(ids(&["a", "b", "c", "d", "e", "f"]), Some(2), shuffling, 7);
            let was = p.clone();
            let gone = p.clear_upcoming();
            assert_eq!(p.play_order().next_back(), p.current(), "the song playing ends the queue");
            assert_eq!(p.current().map(|c| &p.ids()[c]), was.current().map(|c| &was.ids()[c]));
            assert_eq!(p.undoable().count(), gone.len());
            let back = p.restore_all_taken();
            assert_eq!(back, gone.iter().rev().copied().collect::<Vec<_>>(), "each at its own index");
            assert_eq!((p.ids(), p.play_order().collect::<Vec<_>>(), p.current()), (was.ids(), was.play_order().collect(), was.current()), "shuffling {shuffling}");
            assert!(p.restore_all_taken().is_empty(), "once");
        }
    }

    /// A clear and its undo, made in one pass, leave the queue as taking out and putting back one song at a
    /// time does: shuffled or not, offline, and after edits in between.
    #[test]
    fn a_clear_is_its_songs_removed_one_by_one() {
        let mut s = 0x9e37_79b9_u64;
        let mut draw = |n: usize| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % n as u64) as usize
        };
        let same = |a: &Playlist, b: &Playlist, what: &str| {
            let of = |p: &Playlist| (p.ids.clone(), p.hand.clone(), p.order.clone(), p.cur, p.parked, p.taken.clone(), p.taken_parked);
            assert_eq!(of(a), of(b), "{what}");
            assert_eq!(a.seqs.len(), a.ids.len());
        };
        for round in 0..400 {
            let n = 1 + draw(40);
            let mut p = Playlist::default();
            p.set((0..n).map(|i| ItemKey::own(i.to_string())).collect(), Some(draw(n)), round % 2 == 0, round as u64);
            if round % 3 == 0 {
                p.add(ids(&["x", "y"]), if round % 4 == 0 { Hand::Next } else { Hand::Last });
            }
            if round % 5 == 0 {
                p.bridge(ids(&["b1", "b2", "b3"]));
                p.moved_to(draw(p.len()));
            }
            let mut slow = p.clone();
            let current = slow.current().unwrap();
            let mut gone: Vec<_> = slow.play_order().skip_while(|&i| i != current).skip(1).collect();
            gone.sort_unstable_by(|a, b| b.cmp(a));
            assert_eq!(p.clear_upcoming(), gone, "round {round}");
            // Remember the original parked entry before individual removals advance it.
            slow.taken_parked = slow.parked.filter(|h| gone.contains(h));
            let taken: Vec<Taken> = gone
                .iter()
                .map(|&i| {
                    let t = slow.taken(i).unwrap();
                    slow.remove(i, i + 1);
                    t
                })
                .collect();
            slow.taken = taken;
            same(&p, &slow, "cleared");
            assert_eq!(p.seqs(), slow.seqs(), "surviving entries in round {round}");
            let entry = p.seqs[p.cur.unwrap()];
            // The queue may change before the undo.
            match round % 7 {
                0 => [&mut p, &mut slow].into_iter().for_each(|p| _ = p.add(ids(&["later"]), Hand::Last)),
                1 if p.len() > 1 => [&mut p, &mut slow].into_iter().for_each(|p| p.remove(0, 1)),
                _ => {}
            }
            let back = p.restore_all_taken();
            let one_by_one: Vec<usize> = std::mem::take(&mut slow.taken).iter().rev().map(|t| slow.restore(t)).collect();
            assert_eq!(back, one_by_one);
            same(&p, &slow, "put back");
            assert!(round % 7 == 1 || p.seqs[p.cur.unwrap()] == entry, "the song playing keeps its entry");
        }
    }

    #[test]
    fn a_copy_to_play_shares_the_songs() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(0), false, 0);
        let played = p.to_play();
        p.moved_to(1);
        p.set_shuffle(true, 5);
        assert!(Arc::ptr_eq(&played.ids, &p.ids) && Arc::ptr_eq(&played.seqs, &p.seqs), "until the list itself changes");
        p.remove(2, 3);
        assert_eq!((played.len(), p.len()), (3, 2));
    }

    #[test]
    fn a_clear_comes_back_song_by_song_last_taken_first() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(0), true, 3);
        let was = p.clone();
        let gone: Vec<ItemKey> = p.clear_upcoming().iter().map(|&i| was.ids()[i].clone()).collect();
        for id in gone.iter().rev() {
            assert!(p.restore_taken(id).is_some(), "{id}");
        }
        assert_eq!((p.ids(), p.play_order().collect::<Vec<_>>()), (was.ids(), was.play_order().collect()));
    }

    #[test]
    fn plain_queue_order_and_repeat() {
        let mut p = Playlist::default();
        assert_eq!(p.set(ids(&["a", "b", "c"]), Some(1), false, 0), Some(1));
        assert_eq!((p.next(), p.previous(), p.songs_after()), (Some(2), Some(0), 1));
        assert_eq!(p.upcoming().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(p.clone().clear_upcoming(), [2], "clearing keeps the song playing");
        p.set_repeat(REPEAT_ALL);
        p.moved_to(2);
        assert_eq!(p.next(), Some(0));
        p.set_repeat(REPEAT_ONE);
        assert_eq!(p.next_of(2, REPEAT_ONE), Some(2), "a song ending under repeat-one plays again");
        assert_eq!(p.next(), Some(0), "but next still skips");
    }

    #[test]
    fn every_edit_is_counted() {
        let mut p = Playlist::default();
        type Edit = (&'static str, bool, fn(&mut Playlist));
        let edits: [Edit; 8] = [
            ("set", true, |p| _ = p.set(ids(&["a", "b", "c", "d"]), Some(1), false, 0)),
            ("add", true, |p| _ = p.add(ids(&["e"]), Hand::Next)),
            ("insert", true, |p| p.insert(0, ids(&["f"]), Hand::No)),
            ("remove", true, |p| p.remove(0, 1)),
            ("restore", true, |p| _ = p.restore(&Taken { id: ItemKey::own("f"), at: 0, hand: Hand::No, turn: None })),
            ("move", true, |p| p.move_range(0, 1, 2)),
            ("shuffle", false, |p| p.set_shuffle(true, 3)),
            ("records", true, |p| p.records_changed()),
        ];
        for (what, list, edit) in edits {
            let (rev, list_rev) = (p.rev(), p.list_rev());
            edit(&mut p);
            assert!(p.rev() > rev, "{what} changes the queue");
            assert_eq!(p.list_rev() > list_rev, list, "{what} changes the list");
        }
    }

    #[test]
    fn one_song_removed_by_hand_comes_back() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(0), false, 0);
        p.moved_to(2);
        p.remove_undoably(1, 2);
        assert_eq!((list(&p), p.current()), (vec!["a", "c"], Some(1)));
        assert_eq!(p.restore_taken(&ItemKey::own("x")), None, "only the song removed");
        assert_eq!(p.restore_taken(&ItemKey::own("b")), Some(1));
        assert_eq!((list(&p), p.current()), (vec!["a", "b", "c"], Some(2)));
        assert_eq!(p.restore_taken(&ItemKey::own("b")), None, "once");
        p.remove_undoably(0, 2);
        assert_eq!(p.restore_taken(&ItemKey::own("a")), None, "two songs at once are not remembered");
    }

    #[test]
    fn ends_of_the_queue_by_repeat() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(0), false, 0);
        // (repeat, from, next_of, previous_of, next, previous) at each end.
        let cases = [
            (REPEAT_OFF, 0, Some(1), None, Some(1), None),
            (REPEAT_OFF, 2, None, Some(1), None, Some(1)),
            (REPEAT_ALL, 0, Some(1), Some(2), Some(1), Some(2)),
            (REPEAT_ALL, 2, Some(0), Some(1), Some(0), Some(1)),
            (REPEAT_ONE, 0, Some(0), Some(0), Some(1), Some(2)),
            (REPEAT_ONE, 2, Some(2), Some(2), Some(0), Some(1)),
        ];
        for (repeat, at, next_of, previous_of, next, previous) in cases {
            p.set_repeat(repeat);
            p.moved_to(at);
            assert_eq!(p.repeat(), repeat);
            let got = (p.next_of(at, repeat), p.previous_of(at, repeat), p.next(), p.previous());
            assert_eq!(got, (next_of, previous_of, next, previous), "repeat {repeat} at {at}");
        }
        assert_eq!(p.next_of(3, REPEAT_ALL), None, "past the end is no song");
    }

    #[test]
    fn shuffle_only_reorders_upcoming_songs() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d", "e"]), Some(2), false, 0);
        p.set_shuffle(true, 7);
        assert_eq!(played(&p)[..3], ["a", "b", "c"]);
        assert_eq!(p.songs_after(), 2);
        assert_eq!(p.previous_of(2, REPEAT_OFF), Some(1));
        p.set_shuffle(false, 0);
        assert_eq!(played(&p), ["a", "b", "c", "d", "e"]);
        assert!(!p.lit());

        p.set(ids(&["a", "b", "a"]), Some(2), false, 0);
        p.set_shuffle(true, 7);
        assert_eq!(p.play_order().collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(p.next(), None, "shuffle at the end must not replay history");

        // Shuffled start picks first song.
        let mut p = Playlist::default();
        let start = p.set(ids(&["a", "b", "c", "d"]), None, true, 99).unwrap();
        assert_eq!(p.play_order().next(), Some(start));
        assert!(p.lit() && p.shuffling());
    }

    #[test]
    fn edits_under_shuffle() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(1), true, 3);
        assert_eq!(played(&p)[0], "b");
        p.add(ids(&["x"]), Hand::Last);
        p.add(ids(&["y"]), Hand::Last);
        p.add(ids(&["z"]), Hand::Next);
        assert_eq!(&played(&p)[..4], ["b", "z", "x", "y"]);
        assert_eq!(list(&p), ["a", "b", "z", "x", "y", "c", "d"]);
        assert_eq!(p.by_hand().collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(current(&p), Some("b"));

        // Insert under shuffle plays last.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(0), true, 5);
        p.insert(1, ids(&["x"]), Hand::No);
        assert_eq!(list(&p), ["a", "x", "b", "c"]);
        assert_eq!(*played(&p).last().unwrap(), "x");
        assert_eq!(current(&p), Some("a"));
    }

    #[test]
    fn take_places_by_mark() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(0), false, 0);
        assert_eq!(p.take(99, ids(&["x", "y"]), &[Hand::Last, Hand::Last]), 1, "the first batch comes before the rest of the album");
        assert_eq!(p.take(99, ids(&["n"]), &[Hand::Next]), 1, "play next: right after the playing song");
        assert_eq!(p.take(99, ids(&["l"]), &[Hand::Last]), 4, "add to queue: after the ones added before");
        assert_eq!(list(&p), ["a", "n", "x", "y", "l", "b", "c"]);
        assert_eq!(p.take(1, ids(&["m"]), &[Hand::Next, Hand::No]), 1, "not all by hand: the controller's own insert");
        assert_eq!(p.take(99, ids(&["e"]), &[Hand::No]), 8, "an insert past the end lands at the end");

        // Empty queue takes added songs.
        let mut p = Playlist::default();
        assert_eq!(p.add(ids(&["a", "b"]), Hand::Last), 0);
        assert_eq!((list(&p), p.current()), (vec!["a", "b"], Some(0)));
    }

    #[test]
    fn an_album_queued_from_idle_can_shuffle_around_later_picks() {
        for hand in [Hand::Next, Hand::Last] {
            let mut p = Playlist::default();
            let album = ["a", "b", "c", "d", "e", "f"];
            assert_eq!(p.take(5, ids(&album), &[hand; 6]), 0);
            assert_eq!(p.hand(0), Hand::No);
            assert_eq!(p.take(6, ids(&["x"]), &[Hand::Last]), 1, "before the engine reports the first song");
            p.set_shuffle(true, 7);
            assert_ne!(played(&p), list(&p));
            p.take(7, ids(&["y"]), &[Hand::Last]);
            assert_eq!(&played(&p)[..3], ["a", "x", "y"]);
            p.set_shuffle(false, 0);
            assert_eq!(played(&p), ["a", "x", "y", "b", "c", "d", "e", "f"]);
        }
    }

    #[test]
    fn add_to_queue_keeps_picks_in_order_before_the_album_and_autofill() {
        let album: Vec<ItemKey> = (1..=11).map(|n| ItemKey::own(format!("t{n}"))).collect();
        let mut p = Playlist::default();
        p.set(album, Some(9), false, 0);
        assert_eq!(p.take(11, ids(&["f1", "f2"]), &[Hand::Auto, Hand::Auto]), 11, "autofill past the end");
        assert_eq!(p.add(ids(&["mine"]), Hand::Last), 10);
        assert_eq!(p.add(ids(&["more"]), Hand::Last), 11);
        assert_eq!(list(&p)[10..], ["mine", "more", "t11", "f1", "f2"]);
        assert_eq!(p.hand(13), Hand::Auto);

        p.moved_to(10);
        p.add(ids(&["mine"]), Hand::Last);
        assert_eq!(list(&p)[10..], ["mine", "more", "mine", "t11", "f1", "f2"]);
        assert_ne!(p.seqs()[10], p.seqs()[12]);
    }

    #[test]
    fn a_song_added_by_hand_replaces_autofills_copy() {
        for hand in [Hand::Next, Hand::Last] {
            let mut p = Playlist::default();
            p.set(ids(&["f1", "a", "b"]), Some(1), false, 0);
            p.take(3, ids(&["f1", "f2", "a", "f3"]), &[Hand::Auto; 4]);
            assert_eq!(p.drop_auto(&ids(&["f3", "f1", "b"]), &[hand; 3]), [6, 3], "autofill's copies still to play");
            assert_eq!((list(&p), p.current()), (vec!["f1", "a", "b", "f2", "a"], Some(1)));
            assert!(p.drop_auto(&ids(&["f2"]), &[Hand::Auto]).is_empty(), "only for a pick by hand");
            p.moved_to(3);
            assert!(p.drop_auto(&ids(&["f2"]), &[hand]).is_empty(), "the song playing stays");
        }
        // Under shuffle, what is still to play is by play order.
        let mut p = Playlist::default();
        p.set_in_order(ids(&["a", "b"]), 0, vec![0, 1], 0);
        p.take(2, ids(&["f1", "f2"]), &[Hand::Auto; 2]);
        assert_eq!(p.drop_auto(&ids(&["f1"]), &[Hand::Next]), [2]);
        assert_eq!(played(&p), ["a", "b", "f2"]);
    }

    #[test]
    fn shuffle_keeps_autofill_after_the_list() {
        let list_songs: Vec<ItemKey> = (0..10).map(|n| ItemKey::own(format!("t{n}"))).collect();
        for seed in 1..50 {
            let mut p = Playlist::default();
            p.set(list_songs.clone(), Some(8), false, 0);
            p.take(10, ids(&["f1", "f2", "f3"]), &[Hand::Auto; 3]);
            p.set_shuffle(true, seed);
            let order = played(&p);
            assert_eq!(order[8], "t8");
            assert!(order[..10].iter().all(|id| id.starts_with('t')), "seed {seed}: {order:?}");
        }
    }

    #[test]
    fn shuffle_shown_state() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b"]), Some(0), false, 0);
        p.show_shuffle(true);
        assert!(p.lit() && !p.shuffling(), "asked for before the queue changed");
        p.set_in_order(ids(&["a", "b"]), 1, vec![1, 0], 0);
        assert!(p.lit() && p.shuffling(), "a weighted shuffle");
        p.add(ids(&["c"]), Hand::Next);
        assert!(p.lit(), "editing the queue keeps it lit");
        p.show_shuffle(false);
        assert!(!p.lit() && p.shuffling(), "turned off before the queue changed");
        p.set_shuffle(false, 0);
        assert!(!p.lit(), "turned off");
        p.set(ids(&["a"]), Some(0), false, 0);
        assert!(!p.lit(), "a plain play");
    }

    #[test]
    fn removing_moves_on() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(1), false, 0);
        p.remove(1, 2);
        assert_eq!((list(&p), current(&p)), (vec!["a", "c"], Some("c")));
        p.remove(1, 2);
        assert_eq!(current(&p), Some("a"), "the last one gone: the one before");
        p.remove(0, 1);
        assert_eq!((p.current(), p.shuffling()), (None, false));

        // Removing under shuffle keeps order.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d", "e"]), Some(0), true, 11);
        let before: Vec<String> = played(&p).iter().map(|s| s.to_string()).collect();
        p.remove(2, 3);
        let expect: Vec<&str> = before.iter().map(String::as_str).filter(|s| *s != "c").collect();
        assert_eq!(played(&p), expect);
    }

    #[test]
    fn move_range_like_media3() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(0), false, 0);
        p.move_range(0, 1, 2);
        assert_eq!((list(&p), current(&p)), (vec!["b", "c", "a", "d"], Some("a")));
        p.move_range(3, 4, 0);
        assert_eq!(list(&p), ["d", "b", "c", "a"]);
        assert_eq!(p.current(), Some(3));
        p.move_range(0, 2, 1);
        assert_eq!((list(&p), p.current()), (vec!["c", "d", "b", "a"], Some(3)));
        p.move_range(2, 4, 0);
        assert_eq!((list(&p), p.current()), (vec!["b", "a", "c", "d"], Some(1)));

        p.set_in_order(ids(&["a", "b", "a", "c", "d"]), 2, vec![2, 4, 0, 3, 1], 0);
        let turns = |p: &Playlist| p.play_order().map(|i| p.seqs()[i]).collect::<Vec<_>>();
        let before = turns(&p);
        p.move_range(1, 3, 3);
        assert_eq!(p.current(), Some(4));
        assert_eq!(turns(&p), before);
        p.move_range(2, 5, 0);
        assert_eq!(p.current(), Some(2));
        assert_eq!(turns(&p), before);
    }

    #[test]
    fn removing_the_bridge_unparks() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(1), false, 0);
        p.bridge(ids(&["x"]));
        p.remove(1, 2);
        assert_eq!((parked(&p), current(&p)), (None, Some("b")));
        assert_eq!(p.bridge(ids(&["y"])).and_then(|s| s.seek), Some(1), "a later failure bridges from the song playing");
        assert_eq!((list(&p), current(&p), parked(&p)), (vec!["a", "y", "b", "c"], Some("y"), Some("b")));
    }

    #[test]
    fn removing_the_parked_song_follows_shuffle_order() {
        let mut p = Playlist::default();
        p.set_in_order(ids(&["failed", "a", "a", "b"]), 0, vec![1, 0, 2, 3], 0);
        let next = p.seqs()[2];
        p.bridge(ids(&["download"]));

        let mut cleared = p.clone();
        cleared.clear_upcoming();
        assert_eq!(parked(&cleared), None, "only history and the download remain");
        cleared.restore_all_taken();
        assert_eq!(parked(&cleared), Some("failed"));
        assert!(cleared.next_is_parked());
        assert_eq!(cleared.unbridge().and_then(|s| s.seek), Some(0), "undo resumes the failed song");

        p.remove_undoably(1, 2);
        assert!(p.next_is_parked());
        assert_eq!(p.unbridge().and_then(|s| s.seek), Some(1));
        assert_eq!(p.current(), p.index_of(next), "the second copy of a");
    }

    #[test]
    fn undo_parks_the_restored_song_only_for_the_same_bridge() {
        let mut p = Playlist::default();
        p.set_in_order(ids(&["a", "failed"]), 1, vec![1, 0], 0);
        p.bridge(ids(&["download"]));
        p.remove_undoably(2, 3);
        assert_eq!(parked(&p), Some("a"));

        for all in [false, true] {
            let mut undo = p.clone();
            if all {
                assert_eq!(undo.restore_all_taken(), [2]);
            } else {
                assert_eq!(undo.restore_taken(&ItemKey::own("failed")), Some(2));
            }
            assert_eq!(parked(&undo), Some("failed"));
            assert!(undo.next_is_parked());
            assert_eq!(undo.unbridge().and_then(|s| s.seek), Some(1));
        }

        p.unbridge();
        p.bridge(ids(&["other"]));
        p.restore_all_taken();
        assert_eq!(parked(&p), Some("a"), "an old undo cannot redirect a new bridge");
    }

    #[test]
    fn reconnect_after_clearing_upcoming_keeps_the_download_playing() {
        let mut p = Playlist::default();
        p.set_in_order(ids(&["failed", "history"]), 0, vec![1, 0], 0);
        p.bridge(ids(&["download"]));
        p.clear_upcoming();
        assert_eq!(p.unbridge(), None, "no parked song to seek to");
        assert_eq!(current(&p), Some("download"));
    }

    #[test]
    fn removing_a_moved_parked_song_skips_temporary_downloads() {
        let mut p = Playlist::default();
        p.set_in_order(ids(&["failed", "a"]), 0, vec![0, 1], 0);
        p.bridge(ids(&["x", "y", "z"]));
        p.move_range(3, 4, 2);
        p.remove_undoably(3, 4);
        assert_eq!(parked(&p), Some("a"));
        p.moved_to(1);
        assert!(!p.next_is_parked(), "z is another download");
        p.unbridge();
        assert_eq!(current(&p), Some("a"));
    }

    #[test]
    fn bridge_parks_and_restores() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(1), false, 0);
        // "b" failed: two downloads play before it.
        assert_eq!(p.bridge(ids(&["x", "y"])), Some(Splice { remove: vec![], at: 1, count: 2, seek: Some(1) }));
        assert_eq!((list(&p), current(&p)), (vec!["a", "x", "y", "b", "c", "d"], Some("x")));
        assert!(p.bridging() && !p.next_is_parked());
        assert!(p.by_hand().next().is_none(), "bridge songs are not the user's");
        p.moved_to(2);
        assert!(p.next_is_parked());
        assert_eq!(p.bridge(ids(&["z"])), Some(Splice { remove: vec![], at: 3, count: 1, seek: None }));
        assert_eq!((list(&p), current(&p)), (vec!["a", "x", "y", "z", "b", "c", "d"], Some("y")));
        assert_eq!(p.unbridge(), Some(Splice { remove: vec![(1, 4)], at: 0, count: 0, seek: Some(1) }));
        assert_eq!((list(&p), current(&p), p.bridging()), (vec!["a", "b", "c", "d"], Some("b"), false));
        assert_eq!(p.unbridge(), None);

        // Skipped out of the bridge to a song of the parked queue: that one goes on.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(1), false, 0);
        p.bridge(ids(&["x", "y"]));
        assert!(!p.left_bridge());
        p.moved_to(4);
        assert!(p.left_bridge());
        assert_eq!(p.leave_bridge(), Some(Splice { remove: vec![(1, 3)], at: 0, count: 0, seek: None }));
        assert_eq!((list(&p), current(&p), p.bridging(), p.left_bridge()), (vec!["a", "b", "c", "d"], Some("c"), false, false));

        // Server back during the bridge: the song playing ends into the parked one, which ends the bridge.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c"]), Some(1), false, 0);
        p.bridge(ids(&["x", "y", "z"]));
        p.moved_to(2);
        assert_eq!(p.shorten_bridge(), Some(Splice { remove: vec![(3, 4), (1, 2)], at: 0, count: 0, seek: None }));
        assert_eq!((list(&p), current(&p), p.next_is_parked()), (vec!["a", "y", "b", "c"], Some("y"), true));
        assert_eq!(p.shorten_bridge(), None, "nothing more to drop");
        p.moved_to(2);
        assert!(p.left_bridge());
        assert_eq!(p.leave_bridge(), Some(Splice { remove: vec![(1, 2)], at: 0, count: 0, seek: None }));
        assert_eq!((list(&p), current(&p), p.bridging()), (vec!["a", "b", "c"], Some("b"), false));

        // Removed parked song resumes at the next.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(1), false, 0);
        p.bridge(ids(&["x"]));
        p.remove(2, 3);
        assert_eq!(p.unbridge().and_then(|s| s.seek), Some(1));
        assert_eq!((list(&p), current(&p)), (vec!["a", "c", "d"], Some("c")), "not back to the start");

        // Bridge under shuffle.
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "c", "d"]), Some(2), true, 9);
        let parked = played(&p).iter().map(|s| s.to_string()).collect::<Vec<_>>();
        p.bridge(ids(&["x", "y"]));
        let now = played(&p);
        assert_eq!(&now[..3], ["x", "y", "c"], "the bridge, then the parked song, then the rest as before");
        assert_eq!(now[3..].iter().map(|s| s.to_string()).collect::<Vec<_>>(), parked[1..]);
    }

    #[test]
    fn entries_keep_their_seq() {
        let mut p = Playlist::default();
        p.set(ids(&["a", "b", "a"]), Some(0), false, 0);
        let s = p.seqs().to_vec();
        assert!(s[0] != s[1] && s[0] != s[2] && s[1] != s[2], "the same song twice is two entries");
        p.remove(0, 1);
        assert_eq!((p.index_of(s[0]), p.index_of(s[2])), (None, Some(1)), "the removed a is gone, the other stays");
        p.insert(0, ids(&["b"]), Hand::No);
        assert_eq!(p.index_of(s[1]), Some(1));
        assert!(!s.contains(&p.seqs()[0]), "a new entry gets a new number");
        p.move_range(2, 3, 0);
        assert_eq!(p.index_of(s[2]), Some(0));
        p.set(ids(&["a", "b", "a"]), Some(0), false, 0);
        assert!(s.iter().all(|&q| p.index_of(q).is_none()), "a new queue is new entries");
    }

}
