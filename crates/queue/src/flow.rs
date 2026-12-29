//! A shuffled queue arranged for AutoMix: the next songs of it, so that each mixes with the one before it on the beat
//! where one of those waiting does (`nori_player::automix::flow`). Only a few songs ahead are arranged, one more as
//! each song starts: what is arranged stays, and an analysis that comes later still counts for the songs after.

use nori_automix::planner::Heard;
use nori_model::ItemKey;
use nori_player::automix::flow::{next, Waiting, LOOK};
use nori_player::playlist::{Hand, Playlist};
use nori_player::transitions::WindowSong;
use nori_player::types::AutoMixSettings;

use crate::queue::window_song_of;
use crate::Session;

/// How many songs after the current one are arranged.
const AHEAD: usize = 10;
/// How often an arrangement is made again when the queue changes under it.
const TRIED: usize = 3;

/// How far a shuffled queue is arranged.
#[derive(Default)]
pub(crate) struct Flow {
    /// The last entry arranged. None where nori did not shuffle the queue itself (a saved queue's order): its next
    /// songs stay as they are.
    arranged: Option<u64>,
    /// The entries other songs went before, and how often.
    passed: Vec<(u64, usize)>,
    /// A plugin ordered the queue.
    theirs: bool,
}

impl Flow {
    /// A queue just shuffled, by a plugin or by nori: all after the song playing may be arranged.
    pub(crate) fn fresh(list: &Playlist, theirs: bool) -> Flow {
        Flow { arranged: list.current().map(|c| list.seqs()[c]), passed: Vec::new(), theirs }
    }

    /// The user moved entry `moved` of `list`, whose entry arranged last was at `last` in the play order: all up to
    /// there stay.
    pub(crate) fn moved(&mut self, list: &Playlist, last: Option<usize>, moved: u64) {
        let at = |seq: u64| list.play_order().position(|i| list.seqs()[i] == seq);
        if let Some(to) = last.max(at(moved)).filter(|_| last.is_some()) {
            self.arranged = list.play_order().nth(to).map(|i| list.seqs()[i]);
        }
    }

    /// Where in `list`'s play order the entry arranged last is.
    pub(crate) fn last(&self, list: &Playlist) -> Option<usize> {
        list.play_order().position(|i| Some(list.seqs()[i]) == self.arranged)
    }
}

/// A song still to come.
struct Coming {
    /// Its list index.
    index: usize,
    seq: u64,
    hand: Hand,
    passed: usize,
    song: WindowSong,
    artist: Option<ItemKey>,
    /// Its analysis, once read.
    heard: Option<Option<Heard>>,
}

impl Coming {
    fn heard(&self) -> Option<&Heard> {
        self.heard.as_ref()?.as_ref()
    }

    fn same_artist(&self, other: &Coming) -> bool {
        self.artist.is_some() && self.artist == other.artist
    }
}

/// The songs still to come as the queue stood.
struct Ahead {
    rev: u64,
    current: usize,
    /// The song playing first.
    songs: Vec<Coming>,
    /// Their places in the play order.
    places: Vec<usize>,
    /// The songs up to this one are arranged.
    arranged: usize,
}

impl Session {
    /// Whether songs ahead wait to be arranged ([`Session::arrange`]), asked as a song starts.
    pub(crate) fn arranges(&self) -> bool {
        self.planner.flows().is_some() && self.ahead().is_some()
    }

    /// The songs of a shuffled queue from the one playing on, while any is left to arrange.
    fn ahead(&self) -> Option<Ahead> {
        let q = self.queue.lock();
        let list = &q.list;
        let (order, current) = (list.shuffle_order()?, list.current()?);
        if q.flow.theirs {
            return None;
        }
        let from = order.iter().position(|&i| i == current)?;
        // Songs the player skips are not heard between their neighbors.
        let places: Vec<usize> = (from..order.len()).filter(|&p| p == from || !self.skips(list, order[p])).take(1 + AHEAD + LOOK).collect();
        let songs: Vec<Coming> = self.store(|store| places.iter().map(|&p| {
            let (index, seq, id) = (order[p], list.seqs()[order[p]], &list.ids()[order[p]]);
            let song = store.song(id).map(|song| &**song);
            Coming {
                index,
                seq,
                hand: list.hand(index),
                passed: q.flow.passed.iter().find(|x| x.0 == seq).map_or(0, |x| x.1),
                song: window_song_of(song, id),
                artist: song.and_then(|x| Some(ItemKey { source: x.source.clone(), id: x.artist_id.clone()? })),
                heard: None,
            }
        }).collect());
        let arranged = songs.iter().position(|s| Some(s.seq) == q.flow.arranged).unwrap_or(AHEAD - 1);
        // One song left is in its place.
        (arranged < AHEAD && arranged + 2 < songs.len()).then_some(Ahead { rev: list.rev(), current, songs, places, arranged })
    }

    /// Arranges `a`'s songs by `s`; whether any moved.
    fn arranged(&self, a: &mut Ahead, s: &AutoMixSettings) -> bool {
        let mut moved = false;
        while a.arranged < AHEAD && a.arranged + 2 < a.songs.len() {
            let first = a.arranged + 1;
            let hand = a.songs[first].hand;
            // Songs added by hand play in their turn, and the queue's own only after the list's.
            let near = if matches!(hand, Hand::No | Hand::Auto) { a.songs[first..].iter().take(LOOK).take_while(|c| c.hand == hand).count() } else { 1 };
            for c in &mut a.songs[a.arranged..first + near] {
                c.heard.get_or_insert_with(|| self.planner.heard(&c.song.id));
            }
            let (out, near) = (&a.songs[a.arranged], &a.songs[first..first + near]);
            let pick = out.heard().map_or(0, |o| {
                // Shuffling spreads an artist's songs apart.
                let spread = !near[0].same_artist(out);
                let waiting: Vec<Waiting> = near.iter().map(|c| Waiting { ends: c.heard().map(|h| &h.ends), passed: c.passed, free: !(spread && c.same_artist(out)) }).collect();
                next(&o.ends, &waiting, s, |i| self.planner.flows_into(s, (&out.song, o), (&near[i].song, near[i].heard()?)))
            });
            for c in &mut a.songs[first..first + pick] {
                c.passed += 1;
            }
            a.songs[first..=first + pick].rotate_right(1);
            moved |= pick > 0;
            a.arranged = first;
        }
        moved
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Arranges the next songs of a shuffled queue so that they mix. Reads their analyses and plans a few mixes: not
    /// for a thread that must not wait. True when songs moved, for the player to take the order again.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_arrange"))]
    pub fn arrange(&self) -> bool {
        let Some(s) = self.planner.flows() else { return false };
        for _ in 0..TRIED {
            let Some(mut a) = self.ahead() else { return false };
            let moved = self.arranged(&mut a, &s);
            let mut q = self.queue.lock();
            if q.list.rev() != a.rev || q.list.current() != Some(a.current) {
                continue;
            }
            if moved {
                let mut order = q.list.shuffle_order().unwrap_or_default().to_vec();
                for (&place, c) in a.places.iter().zip(&a.songs) {
                    order[place] = c.index;
                }
                q.list.reorder(order);
            }
            q.flow.arranged = Some(a.songs[a.arranged].seq);
            q.flow.passed = a.songs[a.arranged..].iter().filter(|c| c.passed > 0).map(|c| (c.seq, c.passed)).collect();
            return moved;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::playlist::tests::ids;
    use nori_model::{PageOrigin, Song};
    use nori_player::types::TrackAnalysis;
    use nori_settings::settings::AutoMixMode;

    /// A session with AutoMix `mode` that knows songs `f0`, `f1`... at 120 BPM and `s0`, `s1`... at 90, which never
    /// mix with each other, and `x0`... of which nothing is known.
    fn session(mode: AutoMixMode) -> (nori_testdir::TempDir, Arc<parking_lot::Mutex<rusqlite::Connection>>, Session) {
        let (dir, s) = crate::playlist::tests::opened(|p| p.auto_mix = mode);
        let db = Arc::new(parking_lot::Mutex::new(nori_db::open("", "t").unwrap()));
        s.db.set(&db);
        for i in 0..20 {
            for (kind, bpm) in [("f", Some(120.0)), ("s", Some(90.0)), ("x", None)] {
                let id = format!("{kind}{i}");
                s.register(vec![Song { id: id.clone(), duration: 200, ..Default::default() }]);
                let Some(bpm) = bpm else { continue };
                nori_automix::store::put(&db.lock(), &TrackAnalysis {
                    song_id: id, analysis_version: nori_automix::ANALYSIS_VERSION, duration_ms: 200_000, silence_end_ms: 200_000,
                    bpm, bpm_confidence: 0.9, stability: 0.95, beats_per_bar: 4, lufs: -10.0, ..Default::default()
                }).unwrap();
            }
        }
        // The session keeps only a weak reference to its profile database.
        (dir, db, s)
    }

    /// The songs from the one playing on, in play order.
    fn coming(s: &Session) -> Vec<String> {
        s.playlist(|p| p.upcoming().map(|i| p.ids()[i].id.clone()).collect())
    }

    /// Shuffles `songs` into the order given.
    fn shuffle(s: &Session, songs: &[&str]) {
        s.set_shuffled(ids(songs), (0..songs.len() as u32).collect(), None, None::<PageOrigin>);
    }

    fn kinds(songs: &[String]) -> String {
        songs.iter().map(|s| &s[..1]).collect()
    }

    #[test]
    fn songs_that_mix_follow_each_other() {
        let (_dir, _db, s) = session(AutoMixMode::Smooth);
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        shuffle(&s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(kinds(&coming(&s)[..12]), "fsfsfsfsfsfs");
        assert!(s.arranges() && s.arrange());
        // As many of one tempo as come in reach, then those of the other that waited.
        let arranged = coming(&s);
        assert_eq!(kinds(&arranged[..12]), "ffffffffffss");
        assert_eq!(arranged[..4], ["f0", "f1", "f2", "f3"], "each in its turn");
        let mut all = arranged.clone();
        all.sort();
        assert_eq!(all, { let mut v = songs.clone(); v.sort(); v }, "every song once");
        // Done until the next song starts, which arranges one more and leaves those before it.
        assert!(!s.arranges() && !s.arrange());
        s.moved_to(s.playlist(|p| p.next().unwrap()) as i32);
        assert!(s.arranges());
        s.arrange();
        assert_eq!(coming(&s)[..10], arranged[1..11]);
        assert!(!s.arranges());
    }

    #[test]
    fn an_order_not_drawn_now_keeps_its_next_songs() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        let list: Vec<&str> = songs.iter().map(String::as_str).collect();
        s.set_shuffled(ids(&list), (0..24).collect(), Some(0), None);
        s.arrange();
        assert_eq!(coming(&s)[..10], songs[..10], "a saved queue plays on as it was");
        // In list order nothing moves at all.
        s.set(ids(&list), Some(0), false, None);
        assert!(!s.arranges() && !s.arrange());
        assert_eq!(coming(&s), songs);
        s.shuffle(true);
        assert!(s.arranges());
        // Off, or with an output that must not be touched, neither.
        s.planner.transition_setup(true);
        assert!(!s.arranges() && !s.arrange());
        let (_off, _off_db, off) = session(AutoMixMode::Off);
        shuffle(&off, &list);
        assert!(!off.arranges() && !off.arrange());
        assert_eq!(coming(&off), songs);
    }

    /// A plugin's shuffle is what the user chose to hear.
    #[test]
    fn a_plugins_order_stands() {
        let (_dir, _db, s) = session(AutoMixMode::Smooth);
        let songs = ["f0", "s0", "f1", "s1", "f2", "s2"];
        s.use_deciders(Some(Arc::new(crate::deciders::tests::Fake { on: true, order: Some((0..6).collect()), ..Default::default() })));
        shuffle(&s, &songs);
        assert!(!s.arranges() && !s.arrange());
        assert_eq!(coming(&s), songs);
        s.use_deciders(None);
        shuffle(&s, &songs);
        assert!(s.arrange());
        assert_eq!(kinds(&coming(&s)), "fffsss");
    }

    #[test]
    fn songs_added_by_hand_and_by_the_queue_keep_their_places() {
        let (_dir, _db, s) = session(AutoMixMode::Smooth);
        shuffle(&s, &["f0", "s0", "x0", "f1", "f2"]);
        s.take(1, ids(&["s7"]), vec![Hand::Next]);
        s.take(6, ids(&["f8", "f9"]), vec![Hand::Auto; 2]);
        assert_eq!(coming(&s), ["f0", "s7", "s0", "x0", "f1", "f2", "f8", "f9"]);
        s.arrange();
        // After the song added by hand its like, then as shuffled up to a song that is known.
        assert_eq!(coming(&s), ["f0", "s7", "s0", "x0", "f1", "f2", "f8", "f9"], "the queue's own are no part of the shuffle");
        shuffle(&s, &["f0", "s0", "x0", "f1", "f2"]);
        s.arrange();
        assert_eq!(coming(&s), ["f0", "f1", "f2", "s0", "x0"]);
    }

    #[test]
    fn a_song_moved_by_the_user_stays_where_it_was_put() {
        let (_dir, _db, s) = session(AutoMixMode::Smooth);
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        shuffle(&s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
        s.arrange();
        // The last of the songs arranged goes next: those after it are arranged still.
        let (last, next) = s.playlist(|p| (p.upcoming().nth(AHEAD).unwrap() as u32, p.next().unwrap() as u32));
        s.move_range(last, last + 1, next);
        let put = coming(&s);
        assert!(!s.arranges(), "nothing new to arrange");
        // One goes far down: all before it stay too.
        let (next, far) = s.playlist(|p| (p.next().unwrap() as u32, p.upcoming().nth(15).unwrap() as u32));
        s.move_range(next, next + 1, far);
        let after = coming(&s);
        assert_eq!(after[15], put[1]);
        s.moved_to(s.playlist(|p| p.next().unwrap()) as i32);
        s.arrange();
        assert_eq!(coming(&s)[..15], after[1..16]);
    }
}
