//! Refilling the queue past its end. When and from which seed to fetch, and a next pressed while the
//! fetch is in flight, are `nori_player::queue::Refill`'s; the platform mirrors the songs
//! accepted by the queue.
//!
//! [`rank`] rotates candidates: each pick is stored (`autofill_picks`), and candidates neither picked nor
//! played within [`LATELY_MS`] come first (the first drawn from the top few), the rest by least recent use.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nori_library::mixes::Rng;
use nori_model::{ItemKey, Keyed, Song};
use rusqlite::{params, Connection};
use nori_net::transport::NetError;
use nori_player::queue::{refillable, shuffle};

use crate::playlist::{Hand, Queue};
use crate::Session;

/// Songs per fill.
pub const SONGS: usize = 15;
/// Candidate albums tried before settling for a short one.
pub const ALBUM_TRIES: usize = 6;
/// The chosen songs a refill follows on from ([`Session::autofill_seeds`]).
pub const SEEDS: usize = 3;
/// The queue's last songs a refill looks back on: their artists are not wanted again so soon, and a
/// plugin deciding autofill is shown them.
pub const TAIL: usize = 10;
/// Albums shorter than this are singles, taken only as a last resort.
pub const ALBUM_MIN: usize = 3;
/// Whole albums one "shuffle albums" refill adds.
pub const RANDOM_ALBUMS: i32 = 3;

/// A server fetch result.
pub type Got<T> = Result<T, NetError>;

/// The queue's last entry in play order.
fn end_of(p: &nori_player::playlist::Playlist) -> Option<usize> {
    p.play_order().next_back()
}

fn refills(origin: Option<nori_model::OriginKind>, auto_fill: bool) -> bool {
    use nori_model::OriginKind as K;
    // A jam's queue is its host's, which a guest listening along only follows.
    origin != Some(K::Jam) && (auto_fill || matches!(origin, Some(K::ShuffleSongs | K::ShuffleAlbums)))
}

/// What a next press does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FillNext {
    Skip,
    /// Nothing after: fetch; the skip happens in [`Session::append_refill`] if the songs land soon enough.
    Fetch,
    /// A fetch is already in flight, or the queue cannot be refilled.
    Wait,
}

/// Autoplay and plugins answer for this queue and its last entry in play order. A new queue starting
/// on the same song can keep that entry (`Playlist::set`) but not the queue generation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueEnd {
    pub generation: u32,
    pub after: Option<u64>,
    pub last: Option<ItemKey>,
}

/// Which picks were absent from the whole queue, including songs already played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefillCheck {
    list_rev: u64,
    unqueued: HashSet<ItemKey>,
}

impl Queue {
    pub(crate) fn end_entry(&self) -> Option<u64> {
        end_of(&self.list).map(|i| self.list.seqs()[i])
    }

    fn current_entry(&self) -> Option<u64> {
        self.list.current().map(|i| self.list.seqs()[i])
    }

    /// The rest of the page's songs come before any refill.
    fn can_refill(&self, auto_fill: bool) -> bool {
        let cur = self.list.current_id();
        let on = self.follows.is_none() && refills(self.origin.as_ref().map(|o| o.kind), auto_fill);
        refillable(cur.is_some(), cur.is_some_and(|k| !nori_model::song_starrable(&k.id)), self.list.repeat(), on)
    }

    fn start_refill(&mut self, auto_fill: bool) -> bool {
        self.refill.start(self.can_refill(auto_fill), self.list.songs_after(), self.end_entry())
    }
}

impl Session {
    /// The songs a refill follows on from, latest first: the queue's last [`SEEDS`] chosen ones (played
    /// from a page or added by hand, not autofill's own), so that refills stay near them rather than
    /// drifting from refill to refill; the queue's last song when it has none chosen.
    pub fn autofill_seeds(&self) -> Vec<nori_model::ItemKey> {
        self.playlist(|p| {
            let mut seeds = Vec::new();
            for i in p.play_order().rev() {
                if p.hand(i).chosen() && !seeds.contains(&p.ids()[i]) {
                    seeds.push(p.ids()[i].clone());
                    if seeds.len() == SEEDS {
                        break;
                    }
                }
            }
            if seeds.is_empty() {
                seeds.extend(end_of(p).map(|i| p.ids()[i].clone()));
            }
            seeds
        })
    }

    /// The queue moved. Start at most one fetch for this queue's end.
    pub(crate) fn autofill_start(&self) -> bool {
        let auto = self.settings.in_effect(|p| p.auto_fill.is_some());
        self.queue.lock().start_refill(auto)
    }

    /// A pause cancels the press without waiting for the queue or stopping its fetch.
    pub fn next_cancelled(&self) -> Arc<AtomicBool> {
        self.next_cancelled.clone()
    }

    fn autofill_next_at(&self, now_ms: i64) -> FillNext {
        let auto = self.settings.in_effect(|p| p.auto_fill.is_some());
        let mut q = self.queue.lock();
        let (has_next, can_refill, current) = (q.list.next().is_some(), q.can_refill(auto), q.current_entry());
        self.next_cancelled.store(false, Ordering::Relaxed);
        if q.refill.next(has_next, can_refill, current, now_ms) {
            FillNext::Skip
        } else if q.start_refill(auto) {
            FillNext::Fetch
        } else {
            FillNext::Wait
        }
    }

    /// Scan the shared list outside the lock, normally on the fetch task. A Play Next can
    /// already be behind us. Keep the set only as large as the refill.
    pub fn check_refill(&self, songs: &[Song]) -> RefillCheck {
        let mut unqueued: HashSet<_> = songs.iter().map(Keyed::key).collect();
        let (list_rev, queued) = self.playlist(|p| (p.list_rev(), p.shared_ids().clone()));
        for id in queued.iter() {
            unqueued.remove(id);
            if unqueued.is_empty() {
                break;
            }
        }
        RefillCheck { list_rev, unqueued }
    }

    /// Check the answer, append and consume the waiting Next in the same queue edit.
    /// No old response can clear a newer request, even on a new queue with the same last entry.
    pub fn append_refill(&self, end: &QueueEnd, songs: &mut Vec<Song>, checked: Option<RefillCheck>) -> Option<(u32, bool)> {
        self.append_refill_at(end, songs, checked, || nori_time::monotonic().as_millis() as i64)
    }

    fn append_refill_at(&self, end: &QueueEnd, songs: &mut Vec<Song>, mut checked: Option<RefillCheck>, now_ms: impl FnOnce() -> i64) -> Option<(u32, bool)> {
        let (mut q, last) = loop {
            let auto = self.settings.in_effect(|p| p.auto_fill.is_some());
            let q = self.queue.lock();
            if q.origin_gen != end.generation {
                return None;
            }
            let last = q.end_entry();
            if songs.is_empty() || end.after != last || !q.can_refill(auto) {
                songs.clear();
                break (q, last);
            }
            if let Some(check) = checked.as_ref().filter(|c| c.list_rev == q.list.list_rev()) {
                songs.retain(|s| check.unqueued.contains(&s.key()));
                break (q, last);
            }
            // An edit raced the check. Reconsider all picks, even one just removed.
            drop(q);
            checked = Some(self.check_refill(songs));
        };
        if !q.refill.arrived(songs.len(), end.after, last) {
            return None;
        }
        let at = q.list.len();
        self.register(songs.clone());
        q.list.insert(at, songs.iter().map(Keyed::key).collect(), Hand::Auto);
        let current = q.current_entry();
        let skip = q.refill.landed(current, true, now_ms()) && !self.next_cancelled.load(Ordering::Relaxed);
        Some((at as u32, skip))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Captured before asking autoplay or a plugin what plays next.
    pub fn queue_end(&self) -> QueueEnd {
        let queue = self.queue.lock();
        let last = end_of(&queue.list);
        QueueEnd { generation: queue.origin_gen, after: last.map(|at| queue.list.seqs()[at]), last: last.map(|at| queue.list.ids()[at].clone()) }
    }

    /// The platform failed to get an answer. Let this queue try again.
    pub fn autofill_failed(&self, end: QueueEnd) {
        self.append_refill(&end, &mut Vec::new(), None);
    }

    /// Appends a plugin's picks only if the same queue still ends there and repeat is off. Returns the insertion index.
    pub fn append_after_end(&self, end: QueueEnd, ids: Vec<ItemKey>) -> Option<u32> {
        let mut queue = self.queue.lock();
        let list = &queue.list;
        if ids.is_empty() || list.repeat() != nori_player::playlist::REPEAT_OFF
            || queue.origin_gen != end.generation || queue.end_entry() != end.after
        {
            return None;
        }
        let at = list.len();
        queue.list.insert(at, ids, Hand::Auto);
        Some(at as u32)
    }

    /// The device can reach the network again: whether to fetch songs for the queue's end now, as a new
    /// song would (a fetch that failed while it could not is tried again).
    pub fn network_back(&self) -> bool {
        self.autofill_start()
    }

    /// Next pressed near the queue's end.
    pub fn autofill_next(&self) -> FillNext {
        self.autofill_next_at(nori_time::monotonic().as_millis() as i64)
    }
}

/// A random seed from the wall clock mixed with a monotonic counter via splitmix64, so rapid or
/// coarse-clock calls never reuse or correlate seeds.
pub fn seed_now() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SALT: AtomicU64 = AtomicU64::new(0);
    let n = SALT.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut z = (nori_time::since_epoch().as_nanos() as u64).wrapping_add(n).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)).max(1)
}

/// `v` shuffled with a clock seed.
pub fn shuffled<T>(mut v: Vec<T>) -> Vec<T> {
    shuffle(&mut v, seed_now());
    v
}

/// The decade of `seed`'s year; None without a year.
pub fn era(seed: &Song) -> Option<(u32, u32)> {
    (seed.year > 0).then(|| (seed.year / 10 * 10, seed.year / 10 * 10 + 9))
}

/// Kind of autofill pick (stored as its number).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Picked {
    Album = 0,
    Songs = 1,
}

/// Used within this long counts as recent.
pub(crate) const LATELY_MS: i64 = 14 * 86_400_000;
/// The first pick is drawn from this many top fresh candidates.
const TOP_DRAW: usize = 3;
/// Picks older than this are deleted.
pub(crate) const FORGET_MS: i64 = 90 * 86_400_000;

/// Ranks `candidates` (best first, deduplicated); `used` is each one's last pick or play time.
pub fn rank(candidates: Vec<String>, used: &HashMap<String, i64>, now_ms: i64, seed: u64) -> Vec<String> {
    let mut seen = HashSet::new();
    let (mut fresh, mut stale): (Vec<String>, Vec<String>) =
        candidates.into_iter().filter(|c| seen.insert(c.clone())).partition(|c| used.get(c).is_none_or(|&t| now_ms - t >= LATELY_MS));
    if !fresh.is_empty() {
        let first = (Rng::new(seed).next_u64() % fresh.len().min(TOP_DRAW) as u64) as usize;
        fresh[..=first].rotate_right(1);
    }
    // Stable: equal times keep the list's order.
    stale.sort_by_key(|c| used[c]);
    fresh.extend(stale);
    fresh
}

/// Records `at` for `id` if later than the stored time.
fn latest(used: &mut HashMap<String, i64>, id: String, at: i64) {
    let t = used.entry(id).or_insert(at);
    *t = (*t).max(at);
}

/// Adds the (id, time) rows `sql` reads to `used`.
fn add_uses(c: &Connection, sql: &str, args: impl rusqlite::Params, used: &mut HashMap<String, i64>) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map(args, |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for (id, at) in nori_db::decoded(rows, "autofill picks")? {
        latest(used, id, at);
    }
    Ok(())
}

/// Adds recent picks of `kind` to `used`.
fn picked(c: &Connection, kind: Picked, now_ms: i64, used: &mut HashMap<String, i64>) -> rusqlite::Result<()> {
    add_uses(c, "SELECT id, picked_ms FROM autofill_picks WHERE server=sid() AND kind=?1 AND picked_ms>=?2", params![kind as i64, now_ms - LATELY_MS], used)
}

/// Adds what `sql` reads of the plays, (source, id, time), to `used`, each named with its source as the picks
/// name it ([`nori_model::ItemKey::text`]): a group's plays are in its members' rows.
fn played(c: &Connection, sql: &str, now_ms: i64, used: &mut HashMap<String, i64>) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map(params![now_ms - LATELY_MS], |r| Ok((nori_model::ItemKey { source: r.get(0)?, id: r.get(1)? }, r.get::<_, i64>(2)?)))?;
    for (key, at) in nori_db::decoded(rows, "plays")? {
        latest(used, key.text().into_owned(), at);
    }
    Ok(())
}

/// Recent use of each album: picked, or one of its songs played.
pub fn album_use(c: &Connection, now_ms: i64) -> rusqlite::Result<HashMap<String, i64>> {
    let mut used = HashMap::new();
    picked(c, Picked::Album, now_ms, &mut used)?;
    let plays = concat!("SELECT nullif(p.server, sid()), i.album_id, max(p.started_ms) FROM plays p JOIN items i ON i.server=p.server AND i.kind=2 AND i.id=p.song_id
         WHERE p.server ", nori_db::in_profile!(), " AND p.started_ms>=?1 AND i.album_id IS NOT NULL GROUP BY 1, 2");
    played(c, plays, now_ms, &mut used)?;
    Ok(used)
}

/// Recent use of each song: picked or played.
pub fn song_use(c: &Connection, now_ms: i64) -> rusqlite::Result<HashMap<String, i64>> {
    let mut used = HashMap::new();
    picked(c, Picked::Songs, now_ms, &mut used)?;
    let plays = concat!("SELECT nullif(server, sid()), song_id, max(started_ms) FROM plays WHERE server ", nori_db::in_profile!(), " AND started_ms>=?1 GROUP BY 1, 2");
    played(c, plays, now_ms, &mut used)?;
    Ok(used)
}

/// Stores `ids` as just picked and deletes picks older than [`FORGET_MS`].
pub fn note(c: &Connection, kind: Picked, ids: &[String], now_ms: i64) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached(
        "INSERT INTO autofill_picks(server, kind, id, picked_ms) VALUES(sid(), ?1, ?2, ?3) ON CONFLICT(server, kind, id) DO UPDATE SET picked_ms=excluded.picked_ms",
    )?;
    for id in ids.iter().filter(|id| !id.is_empty()) {
        st.execute(params![kind as i64, id, now_ms])?;
    }
    c.prepare_cached("DELETE FROM autofill_picks WHERE server=sid() AND picked_ms<?1")?.execute(params![now_ms - FORGET_MS])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::ItemKey;

    const NOW: i64 = 1_788_000_000_000;
    const DAY: i64 = 86_400_000;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ranking() {
        let list = ids(&["a", "b", "c", "d", "e"]);
        for seed in 0..50 {
            let r = rank(list.clone(), &HashMap::new(), NOW, seed);
            assert_eq!(r.len(), 5);
            assert!(["a", "b", "c"].contains(&r[0].as_str()), "{r:?}");
            let rest: Vec<&String> = list.iter().filter(|x| **x != r[0]).collect();
            assert_eq!(r[1..].iter().collect::<Vec<_>>(), rest);
        }
        let leads: HashSet<String> = (0..50).map(|s| rank(list.clone(), &HashMap::new(), NOW, s)[0].clone()).collect();
        assert_eq!(leads.len(), 3);

        // Rank recent last oldest first.
        let used = HashMap::from([("a".to_string(), NOW - DAY), ("b".to_string(), NOW - 5 * DAY), ("c".to_string(), NOW - 20 * DAY)]);
        // c is older than LATELY_MS: fresh again.
        let r = rank(ids(&["a", "b", "c", "d"]), &used, NOW, 1);
        assert!(["c", "d"].contains(&r[0].as_str()));
        assert_eq!(r[2..], ids(&["b", "a"]));
        let all = HashMap::from([("a".to_string(), NOW - DAY), ("b".to_string(), NOW - 3 * DAY)]);
        assert_eq!(rank(ids(&["a", "b"]), &all, NOW, 7), ids(&["b", "a"]));

        // Rank dedups.
        assert!(rank(Vec::new(), &HashMap::new(), NOW, 3).is_empty());
        let r = rank(ids(&["a", "a", "b"]), &HashMap::from([("a".to_string(), NOW)]), NOW, 3);
        assert_eq!(r, ids(&["b", "a"]));
    }

    #[test]
    fn eras() {
        let year = |year| Song { year, ..Default::default() };
        assert_eq!(era(&year(1987)), Some((1980, 1989)));
        assert_eq!(era(&year(2000)), Some((2000, 2009)));
        assert_eq!(era(&year(0)), None, "no year");
    }

    #[test]
    fn picks() {
        let c = nori_db::open("", "t").unwrap();
        let records = ids(&["al-1", "al-2", "al-3"]);
        let mut order = Vec::new();
        for _ in 0..3 {
            let first = rank(records.clone(), &album_use(&c, NOW).unwrap(), NOW, 0)[0].clone();
            note(&c, Picked::Album, std::slice::from_ref(&first), NOW).unwrap();
            order.push(first);
        }
        let distinct: HashSet<&String> = order.iter().collect();
        assert_eq!(distinct.len(), 3, "{order:?}");
        c.execute("UPDATE autofill_picks SET picked_ms=picked_ms-?1 WHERE id=?2", params![DAY, order[1]]).unwrap();
        assert_eq!(rank(records, &album_use(&c, NOW).unwrap(), NOW, 0)[0], order[1]);

        // Plays count as use.
        let mut c = nori_db::open("", "t").unwrap();
        let s = Song { id: "s1".into(), title: "One".into(), artist: "Artist".into(), album: "Heard".into(), album_id: Some("al-heard".into()), duration: 200, ..Default::default() };
        assert!(nori_library::history::record(&mut c, &s, NOW - DAY, 200_000, 0, NOW).unwrap());
        assert_eq!(rank(ids(&["al-heard", "al-other"]), &album_use(&c, NOW).unwrap(), NOW, 0), ids(&["al-other", "al-heard"]));
        assert_eq!(rank(ids(&["s1", "s2"]), &song_use(&c, NOW).unwrap(), NOW, 0), ids(&["s2", "s1"]));
        assert_eq!(song_use(&c, NOW).unwrap(), HashMap::from([("s1".to_string(), NOW - DAY)]), "the play's start");
        assert_eq!(album_use(&c, NOW + LATELY_MS + DAY).unwrap().get("al-heard"), None);

        // A group's plays are in its members' rows, and named with their member as the picks are.
        c.execute("INSERT INTO temp.sources(server, mixes) SELECT 'm', 1", []).unwrap();
        c.execute("UPDATE plays SET server='m'", []).unwrap();
        c.execute("UPDATE items SET server='m'", []).unwrap();
        let of = |id: &str| ItemKey { source: Some("m".into()), id: id.into() }.text().into_owned();
        let _ = nori_db::index(&mut c, &[], &[], &[]);
        c.execute("INSERT OR IGNORE INTO items(server, kind, id, album_id) VALUES('m', 2, 's1', 'al-heard')", []).unwrap();
        assert_eq!(song_use(&c, NOW).unwrap().keys().collect::<Vec<_>>(), [&of("s1")]);
        assert_eq!(album_use(&c, NOW).unwrap().keys().collect::<Vec<_>>(), [&of("al-heard")]);

        // Picks expire and are per server.
        let c = nori_db::open("", "t").unwrap();
        c.execute("INSERT INTO autofill_picks(server, kind, id, picked_ms) VALUES('t', 0, 'old', ?1)", params![NOW - FORGET_MS - DAY]).unwrap();
        c.execute("INSERT INTO autofill_picks(server, kind, id, picked_ms) VALUES('other', 0, 'theirs', ?1)", params![NOW]).unwrap();
        note(&c, Picked::Album, &ids(&["new"]), NOW).unwrap();
        let left: Vec<String> = c.prepare("SELECT id FROM autofill_picks WHERE server='t'").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(left, ids(&["new"]));
        assert!(!album_use(&c, NOW).unwrap().contains_key("theirs"));
    }

    #[test]
    fn seeds_are_the_last_chosen_songs() {
        let s = crate::playlist::tests::session(&["sd1", "sd2", "sd3", "sd4"], 0);
        let keys = |v: Vec<ItemKey>| v.into_iter().map(|k| k.id).collect::<Vec<_>>();
        assert_eq!(keys(s.autofill_seeds()), ["sd4", "sd3", "sd2"]);
        s.take(4, vec![ItemKey::own("sd-auto1"), ItemKey::own("sd-auto2")], vec![Hand::Auto; 2]);
        assert_eq!(keys(s.autofill_seeds()), ["sd4", "sd3", "sd2"], "never autofill's own");
        s.moved_to(2);
        s.take(6, vec![ItemKey::own("sd-mine")], vec![Hand::Last]);
        assert_eq!(keys(s.autofill_seeds()), ["sd4", "sd-mine", "sd3"], "added by hand");
    }

    #[test]
    fn plugin_picks_follow_the_last_entry_in_play_order() {
        let session = Session::default();
        session.set_shuffled(vec![ItemKey::own("last"), ItemKey::own("first")], vec![1, 0], Some(0), None);
        let end = session.queue_end();
        assert_eq!(end.last, Some(ItemKey::own("last")));
        assert_eq!(session.append_after_end(end.clone(), vec![ItemKey::own("last")]), Some(2));
        assert_eq!(session.append_after_end(end, vec![ItemKey::own("late")]), None, "same song, different last entry");
        session.playlist(|list| {
            assert_eq!(list.shuffle_order(), Some([1, 0, 2].as_slice()));
            assert_eq!(list.hand(2), Hand::Auto);
        });
    }

    fn append(s: &Session, end: &QueueEnd, ids: &[&str], now_ms: i64) -> Option<bool> {
        let mut songs = ids.iter().map(|id| Song::only_key(ItemKey::own(*id))).collect();
        s.append_refill_at(end, &mut songs, None, || now_ms).map(|(_, skip)| skip)
    }

    #[test]
    fn refill_rechecks_the_source_of_a_song_added_with_play_next() {
        for replace in [false, true] {
            let s = crate::playlist::tests::session(&["seed", "end"], 0);
            assert!(s.autofill_start());
            let end = s.queue_end();
            let own = ItemKey::own("song");
            let other = ItemKey { source: Some("other".into()), ..own.clone() };
            let mut songs = vec![Song::only_key(own.clone()), Song::only_key(other.clone())];
            s.take(1, vec![own.clone()], vec![Hand::Next]);
            let checked = s.check_refill(&songs);
            if replace {
                // Same queue and end, but the pick we excluded is available again.
                s.remove(1, 2);
                s.take(1, vec![other.clone()], vec![Hand::Next]);
            }
            s.moved_to(2);
            assert_eq!(s.append_refill(&end, &mut songs, Some(checked)), Some((3, false)));
            assert_eq!(songs.len(), 1, "only the other source remains");
            assert_eq!(s.queue_end().last, Some(if replace { own } else { other }));
        }
    }

    #[test]
    fn a_refill_cannot_follow_a_new_copy_of_the_same_song() {
        let s = crate::playlist::tests::session(&["a", "b"], 0);
        assert!(s.autofill_start());
        let end = s.queue_end();
        s.take(2, vec![ItemKey::own("b")], vec![Hand::No]);
        assert_eq!(append(&s, &end, &["stale"], 0), None);
        assert!(!s.queue.lock().refill.in_flight());
        assert!(s.autofill_start());
        assert_eq!(append(&s, &s.queue_end(), &["fresh"], 0), Some(false));
        assert_eq!(s.playlist(|p| (p.len(), p.hand(3))), (4, Hand::Auto));
    }

    #[test]
    fn refill_timing() {
        use nori_model::OriginKind as K;
        assert!(refills(Some(K::ShuffleAlbums), false) && refills(Some(K::ShuffleSongs), false));
        assert!(!refills(Some(K::Album), false) && !refills(None, false));
        assert!(refills(None, true));
        assert!(!refills(Some(K::Jam), true), "a jam's queue is its host's to fill");

        // Refill timing follows queue.
        let s = crate::playlist::tests::session(&["rf1", "rf2", "rf3", "rf4"], 0);
        assert!(!s.autofill_start(), "three songs still follow");
        assert_eq!(s.autofill_next(), FillNext::Skip);
        s.moved_to(1);
        assert_eq!(s.queue_end().last.map(|k| k.id).as_deref(), Some("rf4"), "seeded with the queue's end, wherever the user is");
        assert!(s.autofill_start(), "two left: the fetch starts ahead of a fast run of nexts");
        let after = s.queue_end();
        assert!(!s.autofill_start(), "one fetch at a time");
        s.moved_to(3);
        assert_eq!(s.autofill_next_at(1_000), FillNext::Wait, "the last song: the press waits for the fetch out");
        assert_eq!(append(&s, &after, &["rf5", "rf6"], 1_500), Some(true), "still on the same entry half a second later");
        s.repeat(2);
        s.moved_to(5);
        assert!(!s.autofill_start(), "a repeating queue has no end");
        s.repeat(0);
        s.set(vec![ItemKey::own("radio:1")], Some(0), false, None);
        assert!(!s.autofill_start(), "a radio stream is not refilled");
    }

    /// Presses next on the last song at `presses`, lands the fetch at `arrive` (after moving to `on`):
    /// whether the skip is taken.
    fn end_of_queue(tag: &str, presses: &[i64], arrive: i64, on: Option<u32>) -> bool {
        let ids: Vec<String> = (0..3).map(|k| format!("{tag}{k}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let s = crate::playlist::tests::session(&refs, 2);
        let after = s.queue_end();
        let mut fetches = 0;
        for &t in presses {
            match s.autofill_next_at(t) {
                FillNext::Fetch => fetches += 1,
                FillNext::Wait => {}
                FillNext::Skip => panic!("nothing after the last song"),
            }
        }
        assert_eq!(fetches, 1, "one fetch however many presses");
        if let Some(i) = on {
            s.moved_to(i as i32);
        }
        append(&s, &after, &[&format!("{tag}-a"), &format!("{tag}-b")], arrive).expect("the songs go in either way")
    }

    #[test]
    fn next_at_end() {
        assert!(end_of_queue("ea", &[10_000], 10_800, None), "a press, then a fast arrival: the skip is taken");
        assert!(!end_of_queue("eb", &[10_000], 14_600, None), "a press, then a slow arrival: the songs join, no skip");
        // Six fast presses: one fetch, timed from the last press.
        let mash = [10_000, 10_130, 10_350, 10_460, 10_580, 10_750];
        assert!(end_of_queue("ec", &mash, 12_700, None));
        assert!(!end_of_queue("ed", &mash, 14_600, None));
        assert!(!end_of_queue("ee", &[10_000], 10_500, Some(0)), "moved elsewhere meanwhile");

        // Waiting next follows its entry not its song.
        let s = crate::playlist::tests::session(&["se0", "se1", "se0"], 2);
        assert_eq!(s.autofill_next_at(10_000), FillNext::Fetch);
        let after = s.queue_end();
        // The same song, another entry of it.
        s.moved_to(0);
        assert_eq!(append(&s, &after, &["se2"], 10_300), Some(false), "the press was made on the last entry, not here");

        // Fetch for moved end is dropped.
        let s = crate::playlist::tests::session(&["em0", "em1", "em2"], 1);
        assert!(s.autofill_start());
        let after = s.queue_end();
        // Play next inserts after the current song, so the end is still em2.
        s.take(2, vec![ItemKey::own("mine")], vec![nori_player::playlist::Hand::Next]);
        assert_eq!(s.queue_end().last.map(|k| k.id).as_deref(), Some("em2"));
        assert_eq!(append(&s, &after, &["em3"], 0), Some(false), "no next was waiting");
        // Songs appended elsewhere move the end: the fill is dropped.
        s.moved_to(3);
        assert!(s.autofill_start());
        let after = s.queue_end();
        s.take(5, vec![ItemKey::own("em4")], vec![nori_player::playlist::Hand::No]);
        assert_eq!(append(&s, &after, &["late"], 0), None);
        assert!(s.autofill_start());
        let after = s.queue_end();
        s.set(vec![ItemKey::own("n0"), ItemKey::own("n1")], Some(0), false, None);
        assert_eq!(append(&s, &after, &["late"], 0), None);

        // A queue played while the restored one's fetch is out fills for itself.
        let s = crate::playlist::tests::session(&["ro0"], 0);
        assert!(s.autofill_start());
        let restored = s.queue_end();
        s.set(vec![ItemKey::own("pa0")], Some(0), false, None);
        assert!(s.autofill_start(), "its own fetch, though the restored queue's is out");
        let played = s.queue_end();
        assert_eq!(append(&s, &restored, &["old"], 0), None, "the restored queue's songs stay out");
        assert_eq!(append(&s, &played, &["new"], 0), Some(false));
    }

    #[test]
    fn a_pause_cancels_only_the_next_already_waiting() {
        for press_again in [false, true] {
            let s = crate::playlist::tests::session(&["last"], 0);
            assert_eq!(s.autofill_next_at(1_000), FillNext::Fetch);
            let end = s.queue_end();
            s.next_cancelled().store(true, Ordering::Relaxed);
            if press_again {
                assert_eq!(s.autofill_next_at(1_200), FillNext::Wait, "reuse the request");
            }
            assert_eq!(append(&s, &end, &["new"], 1_500), Some(press_again));
        }
    }

    #[test]
    fn repeat_drops_a_pending_refill_and_its_next() {
        use nori_player::playlist::{REPEAT_ALL, REPEAT_OFF};
        let s = crate::playlist::tests::session(&["last"], 0);
        let after = s.queue_end();
        assert_eq!(s.autofill_next_at(1_000), FillNext::Fetch);
        s.repeat(REPEAT_ALL);
        assert_eq!(append(&s, &after, &["late"], 1_100), None);

        s.repeat(REPEAT_OFF);
        assert!(s.autofill_start(), "the same end can fetch again");
        assert_eq!(append(&s, &after, &["new"], 1_500), Some(false), "the previous next was canceled");
    }

    #[test]
    fn a_fetch_failed_offline_is_asked_again_when_the_network_is_back() {
        let s = crate::playlist::tests::session(&["nb0", "nb1", "nb2", "nb3"], 0);
        assert!(!s.network_back(), "the end is not in sight");
        s.moved_to(3);
        assert!(s.autofill_start());
        assert!(!s.network_back(), "a fetch is out");
        assert_eq!(append(&s, &s.queue_end(), &[], 0), None, "it failed: no network");
        assert!(s.network_back());
    }

}
