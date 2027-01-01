//! A shuffled queue arranged for AutoMix: the next songs of it, so that each mixes with the one before it on the beat
//! where one of those waiting does (`nori_player::automix::flow`). Only a few songs ahead are arranged, one more as
//! each song starts: what is arranged stays, and an analysis that comes later still counts for the songs after.

use nori_automix::planner::Heard;
use nori_model::ItemKey;
use nori_player::automix::flow::{next_in_run, Audition, Run, Waiting, LOOK};
use nori_player::automix::plan::Assessment;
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
    run: Run,
    /// The last entry arranged. None where nori did not shuffle the queue itself (a saved queue's order): its next
    /// songs stay as they are.
    arranged: Option<u64>,
    /// The entries other songs went before, and how often.
    passed: Vec<(u64, usize)>,
    /// A plugin ordered the queue.
    theirs: bool,
    /// Whether any entry after the one the shuffle began with was arranged, or moved by the user.
    begun: bool,
    /// The queue (its rev and current song) an arrangement is being planned for.
    planning: Option<(u64, usize)>,
    /// The place in the play order of the entry arranged last, when the user's last removal took it: for the undo.
    taken: Option<usize>,
}

impl Flow {
    /// A queue just shuffled, by a plugin or by nori: all after the song playing may be arranged.
    pub(crate) fn fresh(list: &Playlist, theirs: bool) -> Flow {
        Flow { arranged: list.current().map(|c| list.seqs()[c]), theirs, ..Flow::default() }
    }

    /// A queue saved or handed over, whose order is settled up to list index `last`. Its next songs stay as well, as
    /// in one that does not say.
    pub(crate) fn settled(list: &Playlist, last: u32) -> Flow {
        let to = list.play_order().position(|i| i == last as usize).max(next_songs(list));
        let arranged = to.and_then(|to| list.play_order().nth(to)).map(|i| list.seqs()[i]);
        Flow { arranged, begun: arranged.is_some(), ..Flow::default() }
    }

    /// The list index of the entry `list`'s order is settled up to, to save or hand over with it: what is arranged and
    /// what the user moved. None for an order nobody touched since it was shuffled.
    pub(crate) fn settled_to(&self, list: &Playlist) -> Option<u32> {
        let seq = self.arranged.filter(|_| self.begun && list.shuffling())?;
        list.index_of(seq).map(|i| i as u32)
    }

    /// The user moved entry `moved` of `list`, whose entry arranged last was at `last` in the play order: all up to
    /// there stay.
    pub(crate) fn moved(&mut self, list: &Playlist, last: Option<usize>, moved: u64) {
        if !list.shuffling() {
            return;
        }
        let at = |seq: u64| list.play_order().position(|i| list.seqs()[i] == seq);
        // The last one may have been the one moved, or have made room for it.
        let last = last.max(self.last(list)).or_else(|| {
            // Without one the next songs stay, unless the shuffle's first was removed before anything was arranged.
            next_songs(list).filter(|_| !self.untouched())
        });
        if let Some(to) = last.max(at(moved)) {
            self.arranged = list.play_order().nth(to).map(|i| list.seqs()[i]);
            self.begun = true;
        }
    }

    /// The user is about to remove `gone` (list indexes) from `list`: the songs before the last one arranged stay.
    pub(crate) fn removing(&mut self, list: &Playlist, gone: std::ops::Range<usize>) {
        self.taken = None;
        let Some(last) = self.last(list).filter(|&p| list.play_order().nth(p).is_some_and(|i| gone.contains(&i))) else { return };
        // The first song leaves none before it: `ahead` tells that by its absence.
        if let Some(i) = list.play_order().take(last).filter(|i| !gone.contains(i)).last() {
            self.arranged = Some(list.seqs()[i]);
            self.taken = Some(last);
        }
    }

    /// The user is about to clear all after the song playing.
    pub(crate) fn clearing(&mut self, list: &Playlist) {
        self.taken = self.last(list);
    }

    /// The user put songs back into `list`, as new entries. A clear's may come back one by one.
    pub(crate) fn restored(&mut self, list: &Playlist) {
        let Some(place) = self.taken.max(self.last(list)).filter(|_| self.taken.is_some()) else { return };
        if let Some(i) = list.play_order().nth(place) {
            self.arranged = Some(list.seqs()[i]);
        }
    }

    /// The entries of `list` up to the one arranged last, in play order.
    pub(crate) fn up_to_last(&self, list: &Playlist) -> Vec<u64> {
        self.last(list).map_or_else(Vec::new, |last| list.play_order().take(last + 1).map(|i| list.seqs()[i]).collect())
    }

    /// Songs left `list` by themselves, maybe the one arranged last: those `before` it ([`Flow::up_to_last`]) stay.
    pub(crate) fn dropped(&mut self, list: &Playlist, before: &[u64]) {
        if let Some(&last) = before.iter().rev().find(|seq| list.seqs().contains(seq)) {
            self.arranged = Some(last);
        }
    }

    /// nori shuffled the queue and nothing of it is arranged or moved yet.
    fn untouched(&self) -> bool {
        self.arranged.is_some() && !self.begun
    }

    /// Where in `list`'s play order the entry arranged last is.
    pub(crate) fn last(&self, list: &Playlist) -> Option<usize> {
        let seq = self.arranged?;
        list.play_order().position(|i| list.seqs()[i] == seq)
    }
}

/// The place in `list`'s play order of the last of its next songs, which stay where nothing says how far the order is
/// settled.
fn next_songs(list: &Playlist) -> Option<usize> {
    let current = list.current()?;
    Some((list.play_order().position(|i| i == current)? + AHEAD - 1).min(list.len() - 1))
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
    heard: std::cell::OnceCell<Option<Heard>>,
}

impl Coming {
    fn heard(&self, session: &Session) -> Option<&Heard> {
        self.heard.get_or_init(|| session.planner.heard(&self.song.id)).as_ref()
    }

    fn same_artist(&self, other: &Coming) -> bool {
        self.artist.is_some() && self.artist == other.artist
    }
}

/// The songs still to come as the queue stood.
struct Ahead {
    run: Run,
    rev: u64,
    current: usize,
    /// The song playing first.
    songs: Vec<Coming>,
    /// Their places in the play order.
    places: Vec<usize>,
    /// The songs up to this one are arranged.
    arranged: usize,
}

impl Ahead {
    fn still_current(&self, list: &Playlist) -> bool {
        list.rev() == self.rev && list.current() == Some(self.current)
    }
}

impl Session {
    /// Whether songs ahead wait to be arranged ([`Session::arrange`]), asked as a song starts.
    pub(crate) fn arranges(&self) -> bool {
        self.planner.flows().is_some() && self.places(&self.queue.lock()).is_some()
    }

    /// The places in the play order of the songs from the one playing on, and which of them is the last one
    /// arranged, while any is left to arrange.
    fn places(&self, q: &crate::playlist::Queue) -> Option<(Vec<usize>, usize)> {
        let list = &q.list;
        let (order, current) = (list.shuffle_order()?, list.current()?);
        if q.flow.theirs {
            return None;
        }
        let from = order.iter().position(|&i| i == current)?;
        // Songs the player skips are not heard between their neighbors.
        let places: Vec<usize> = (from..order.len()).filter(|&p| p == from || !self.skips(list, order[p])).take(1 + AHEAD + LOOK).collect();
        let arranged = match q.flow.last(list) {
            // Also one out of reach: dragged far ahead, or left there by going back or by the queue starting over.
            // None ahead is arranged after a skip or jump past it.
            Some(last) => places.iter().rposition(|&p| p <= last).unwrap_or(0),
            None if q.flow.untouched() => 0,
            // The next songs of a saved queue stay.
            None => AHEAD - 1,
        };
        // One song left is in its place.
        (arranged < AHEAD && arranged + 2 < places.len()).then_some((places, arranged))
    }

    fn ahead(&self) -> Option<Ahead> {
        let q = self.queue.lock();
        let (places, arranged) = self.places(&q)?;
        let list = &q.list;
        let (order, current) = (list.shuffle_order()?, list.current()?);
        let songs = self.store(|store| places.iter().map(|&p| {
            let (index, seq, id) = (order[p], list.seqs()[order[p]], &list.ids()[order[p]]);
            let song = store.song(id).map(|song| &**song);
            Coming {
                index,
                seq,
                hand: list.hand(index),
                passed: q.flow.passed.iter().find(|x| x.0 == seq).map_or(0, |x| x.1),
                song: window_song_of(song, id),
                artist: song.and_then(|x| Some(ItemKey { source: x.source.clone(), id: x.artist_id.clone()? })),
                heard: Default::default(),
            }
        }).collect());
        Some(Ahead { run: q.flow.run, rev: list.rev(), current, songs, places, arranged })
    }

    /// Plans the mix of `from` into `to`; None while either is not analyzed.
    fn assess(&self, s: &AutoMixSettings, from: &Coming, to: &Coming) -> Option<Assessment> {
        let (a, b) = (from.heard(self)?, to.heard(self)?);
        #[cfg(test)]
        tests::PLANS.set(tests::PLANS.get() + 1);
        Some(self.planner.assess(s, (&from.song, a), (&to.song, b)))
    }

    /// Whether any songs moved, or None when the snapshot went stale.
    fn arranged(&self, a: &mut Ahead, s: &AutoMixSettings) -> Option<bool> {
        let mut moved = false;
        let mut settings = s.clone();
        let actual = self.planner.previous_move(a.songs[a.arranged].seq);
        settings.previous = a.run.resume(a.songs[..=a.arranged].iter().rev().map(|song| song.seq), actual);
        // The analyzed tracks and settings stay fixed within this
        // snapshot. Never carry a cached score into a later refill.
        let mut prepared: Option<(u64, u64, Assessment)> = None;
        while a.arranged < AHEAD && a.arranged + 2 < a.songs.len() {
            // A skip or queue edit can invalidate several slots of expensive planning.
            // Release the queue lock before reading analyses or auditioning any pair.
            if !self.playlist(|list| a.still_current(list)) { return None; }
            let first = a.arranged + 1;
            let hand = a.songs[first].hand;
            // Songs added by hand play in their turn, and the queue's own only after the list's.
            let near = if matches!(hand, Hand::No | Hand::Auto) { a.songs[first..].iter().take(LOOK).take_while(|c| c.hand == hand).count() } else { 1 };
            let (out, near) = (&a.songs[a.arranged], &a.songs[first..first + near]);
            let s = &settings;
            let playback = [const { std::cell::Cell::new(None) }; LOOK];
            let exits = [const { std::cell::Cell::<Option<(u64, Assessment)>>::new(None) }; LOOK];
            let ready = prepared.and_then(|(from, to, result)| {
                if from != out.seq { return None; }
                let i = near.iter().position(|c| c.seq == to)?;
                playback[i].set(result.playback);
                Some((i, result))
            });
            let pick = out.heard(self).map_or(0, |o| {
                // Shuffling spreads an artist's songs apart.
                let spread = !near[0].same_artist(out);
                let waiting: Vec<Waiting> = near.iter().map(|c| Waiting { ends: c.heard(self).map(|h| &h.ends), passed: c.passed, free: !(spread && c.same_artist(out)) }).collect();
                next_in_run(&o.ends, &waiting, s, ready.map(|(i, _)| i),
                    |i| {
                        if let Some((_, result)) = ready.filter(|(at, _)| *at == i) { return result.score(); }
                        let trial = self.assess(s, out, &near[i])?;
                        playback[i].set(trial.playback);
                        trial.score()
                    },
                    |prior, i, j| {
                        let (from, to) = (&near[i], &near[j]);
                        if from.same_artist(to) { return None; }
                        let previous = match prior {
                            None => playback[i].get().map(|p| p.kind),
                            Some(k) => exits[k].get().and_then(|(_, step)| step.playback.map(|p| p.kind)),
                        };
                        let path = AutoMixSettings { previous, ..s.clone() };
                        let trial = self.assess(&path, from, to)?;
                        if prior.is_none() { exits[i].set(Some((to.seq, trial))); }
                        trial.score()
                    },
                    |i, check| {
                        // Keep the plan of an entry not opened before. If it is
                        // picked, the run goes on from its handoff.
                        let performance = |j: usize| {
                            if playback[j].get().is_none() {
                                playback[j].set(self.assess(s, out, &near[j])?.playback);
                            }
                            playback[j].get()?.performance
                        };
                        match check {
                            Audition::Contrast { current } => a.run.contrasts(playback[current].get(), playback[i].get()),
                            Audition::Pickup => match playback[i].get() {
                                Some(check) => check.clear_pickup,
                                None => near[i].heard(self).is_some_and(|h|
                                    self.planner.clear_pickup(s, (&out.song, o), (&near[i].song, h))),
                            },
                            Audition::Compare { current, texture_gain } => performance(i)
                                .is_some_and(|trial| trial.preferred(texture_gain, || performance(current))),
                        }
                    },
                )
            });
            // Only the selected branch can supply the next opening.
            prepared = exits[pick].get().map(|(to, trial)| (near[pick].seq, to, trial));
            // A forced or unanalysed choice has no known predecessor.
            a.run.record(out.seq, near[pick].seq, playback[pick].get());
            settings.previous = playback[pick].get().map(|p| p.kind);
            for c in &mut a.songs[first..first + pick] {
                c.passed += 1;
            }
            a.songs[first..=first + pick].rotate_right(1);
            moved |= pick > 0;
            a.arranged = first;
        }
        Some(moved)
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
            // The shuffle and the song it starts both ask, and so does a skip while the retry for it runs. One plans.
            let snapshot = Some((a.rev, a.current));
            if std::mem::replace(&mut self.queue.lock().flow.planning, snapshot) == snapshot {
                return false;
            }
            let moved = self.arranged(&mut a, &s);
            let mut q = self.queue.lock();
            if q.flow.planning == snapshot {
                q.flow.planning = None;
            }
            let Some(moved) = moved.filter(|_| a.still_current(&q.list)) else { continue };
            if moved {
                let mut order = q.list.shuffle_order().unwrap_or_default().to_vec();
                for (&place, c) in a.places.iter().zip(&a.songs) {
                    order[place] = c.index;
                }
                q.list.reorder(order);
            }
            q.flow.run = a.run;
            q.flow.begun = true;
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

    thread_local! {
        /// Mixes planned by this thread.
        pub(super) static PLANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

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
    fn a_skip_or_replaced_queue_stops_planning_the_old_order() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        let settings = s.planner.flows().unwrap();
        let songs = ["f0", "s0", "f1", "f2", "s1", "s2"];
        shuffle(&s, &songs);
        let mut old = s.ahead().unwrap();
        s.moved_to(s.playlist(|p| p.next().unwrap()) as i32);
        assert_eq!(s.arranged(&mut old, &settings), None);
        assert!(old.songs.iter().all(|c| c.heard.get().is_none()));
        shuffle(&s, &["f0", "f1", "s0", "s1"]);
        assert_eq!(s.arranged(&mut old, &settings), None);
        assert_eq!(coming(&s), ["f0", "f1", "s0", "s1"]);
    }

    #[test]
    fn songs_that_mix_follow_each_other() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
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
        let (_dir, _db, s) = session(AutoMixMode::Dj);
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
        let (_dir, _db, s) = session(AutoMixMode::Dj);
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
        let (_dir, _db, s) = session(AutoMixMode::Dj);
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

    /// Twelve songs of each tempo in turn, shuffled into that order.
    fn alternating(s: &Session) {
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        shuffle(s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
    }

    fn skip(s: &Session) {
        s.moved_to(s.playlist(|p| p.next().unwrap()) as i32);
    }

    /// A skip can come before the shuffle's own arrangement ran. Another copy of the first song is no sign that the
    /// songs up to it are arranged.
    #[test]
    fn a_skip_before_the_first_arrangement_still_gets_one() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{}", i % 3), format!("s{i}")]).collect();
        shuffle(&s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
        skip(&s);
        assert!(s.arranges() && s.arrange());
        assert_eq!(kinds(&coming(&s)[..10]), "ssssssssss");
        assert!(!s.arranges() && !s.arrange());
    }

    #[test]
    fn a_skip_while_songs_are_arranged_starts_over_once() {
        let (_dir, db, s) = session(AutoMixMode::Dj);
        alternating(&s);
        let whole = {
            let (_dir, _db, s) = session(AutoMixMode::Dj);
            alternating(&s);
            skip(&s);
            PLANS.set(0);
            s.arrange();
            PLANS.get()
        };
        // Reading an analysis waits for the database, so the first arrangement stops in its first draw.
        let held = db.lock();
        let (moved, plans) = std::thread::scope(|threads| {
            let held = held;
            let first = threads.spawn(|| (s.arrange(), PLANS.get()));
            while s.queue.lock().flow.planning.is_none() {
                std::thread::yield_now();
            }
            // The song that starts asks as well. It must not plan the same again, nor wait.
            let (tell, told) = std::sync::mpsc::channel();
            let again = &s;
            threads.spawn(move || tell.send(again.arrange()));
            assert_eq!(told.recv_timeout(std::time::Duration::from_secs(10)), Ok(false));
            skip(&s);
            drop(held);
            first.join().unwrap()
        });
        assert!(moved);
        assert_eq!(kinds(&coming(&s)[..10]), "ssssssssss");
        assert!(plans <= whole + LOOK, "{plans} plans, {whole} without the skip");
        assert!(s.queue.lock().flow.planning.is_none() && !s.arranges());
    }

    #[test]
    fn a_jump_past_every_arranged_song_arranges_the_ones_after_it() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        let songs: Vec<String> = (0..12).map(|i| format!("f{i}")).chain((12..18).flat_map(|i| [format!("f{i}"), format!("s{i}")])).collect();
        shuffle(&s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
        s.arrange();
        s.moved_to(12);
        s.arrange();
        assert_eq!(kinds(&coming(&s)), "ffffffssssss");
    }

    #[test]
    fn removing_the_song_playing_leaves_the_rest_to_arrange() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        alternating(&s);
        s.remove(0, 1);
        s.arrange();
        assert_eq!(kinds(&coming(&s)[..10]), "ssssssssss");
        // The last one arranged removed instead: those before it stay.
        let before = coming(&s);
        let last = s.playlist(|p| p.upcoming().nth(AHEAD).unwrap() as u32);
        s.remove(last, last + 1);
        s.arrange();
        assert_eq!(coming(&s)[..AHEAD], before[..AHEAD]);
    }

    /// What the user chose stays, also before anything was arranged.
    #[test]
    fn a_skip_or_removal_leaves_the_users_next_songs() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        for removed in [false, true] {
            alternating(&s);
            if removed { s.remove(0, 1); } else { skip(&s); }
            // One of the other tempo dragged to third, and one added to play next.
            let (from, to) = s.playlist(|p| (p.upcoming().nth(9).unwrap() as u32, p.upcoming().nth(3).unwrap() as u32));
            s.move_range(from, from + 1, to);
            let next = s.playlist(|p| p.next().unwrap() as u32);
            s.take(next, ids(&["x7"]), vec![Hand::Next]);
            let put = coming(&s);
            assert_eq!((&put[1][..], &put[4][..]), ("x7", "f5"));
            s.arrange();
            assert_eq!(coming(&s)[..5], put[..5], "removed {removed}");
        }
        // Nor does a skip open up an order nori did not draw now.
        let songs: Vec<String> = (0..12).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        s.set_shuffled(ids(&songs.iter().map(String::as_str).collect::<Vec<_>>()), (0..24).collect(), Some(0), None);
        skip(&s);
        s.arrange();
        assert_eq!(coming(&s)[..10], songs[1..11]);
    }

    /// The entries from the one playing on, in play order. Songs can repeat, entries cannot.
    fn entries(s: &Session) -> Vec<u64> {
        s.playlist(|p| p.upcoming().map(|i| p.seqs()[i]).collect())
    }

    /// Forty songs of two tempos in turn, each song twice, shuffled into that order.
    fn long(s: &Session) {
        let songs: Vec<String> = (0..20).flat_map(|i| [format!("f{}", i % 10), format!("s{}", i % 10)]).collect();
        shuffle(s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
    }

    /// The user drags the song `from` places after the one playing to `to` places after it.
    fn drag(s: &Session, from: usize, to: usize) {
        let (from, to) = s.playlist(|p| (p.upcoming().nth(from).unwrap() as u32, p.upcoming().nth(to).unwrap() as u32));
        s.move_range(from, from + 1, to);
    }

    /// Plays on `songs` songs, each arranging what it may.
    fn play_on(s: &Session, songs: usize) {
        for _ in 0..songs {
            skip(s);
            s.arrange();
        }
    }

    #[test]
    fn a_song_dragged_far_ahead_keeps_its_place_and_those_before_it() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        // Before the first arrangement and after it, and past what one looks through.
        for (arranged, to) in [(false, 15), (true, 15), (false, 21), (true, 21), (false, 30), (true, 30)] {
            long(&s);
            if arranged { s.arrange(); }
            drag(&s, 1, to);
            let put = entries(&s);
            PLANS.set(0);
            assert!(!s.arranges() && !s.arrange(), "{to} places, arranged {arranged}");
            for played in 1..to {
                play_on(&s, 1);
                assert_eq!(entries(&s)[..=to - played], put[played..=to], "{to} places, arranged {arranged}, {played} played");
            }
            assert!(PLANS.get() > 0 && entries(&s) != put[to - 1..], "the songs after it are arranged");
        }
    }

    #[test]
    fn a_second_drag_leaves_the_first_where_it_was_put() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        long(&s);
        s.arrange();
        drag(&s, 1, 12);
        // From after it to before it, which puts it one place on.
        drag(&s, 20, 3);
        let put = entries(&s);
        play_on(&s, 5);
        assert_eq!(entries(&s)[..=8], put[5..=13]);
    }

    #[test]
    fn a_song_dragged_in_a_saved_queue_stays() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        let songs: Vec<String> = (0..20).flat_map(|i| [format!("f{i}"), format!("s{i}")]).collect();
        let list: Vec<&str> = songs.iter().map(String::as_str).collect();
        for to in [3, 15, 30] {
            s.set_shuffled(ids(&list), (0..40).collect(), Some(0), None);
            drag(&s, 2, to);
            let put = entries(&s);
            let stays = to.max(AHEAD - 1);
            s.arrange();
            assert_eq!(entries(&s)[..=stays], put[..=stays], "{to} places");
            play_on(&s, 4);
            assert_eq!(entries(&s)[..=stays - 4], put[4..=stays], "{to} places, played on");
        }
    }

    #[test]
    fn removing_the_last_dragged_song_leaves_the_others() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        long(&s);
        s.arrange();
        drag(&s, 1, 13);
        drag(&s, 1, 16);
        let last = s.playlist(|p| p.upcoming().nth(16).unwrap() as u32);
        s.remove(last, last + 1);
        let put = entries(&s);
        s.arrange();
        play_on(&s, 5);
        assert_eq!(entries(&s)[..=10], put[5..=15]);
    }

    #[test]
    fn undoing_a_removal_puts_a_dragged_song_back_for_good() {
        for clear in [false, true] {
            let (_dir, _db, s) = session(AutoMixMode::Dj);
            long(&s);
            s.arrange();
            drag(&s, 1, 13);
            let put = coming(&s);
            if clear {
                s.clear_upcoming();
            } else {
                let last = s.playlist(|p| p.upcoming().nth(13).unwrap() as u32);
                s.remove(last, last + 1);
            }
            s.restore_all();
            assert_eq!(coming(&s), put);
            s.arrange();
            play_on(&s, 5);
            assert_eq!(coming(&s)[..=8], put[5..=13], "cleared {clear}");
        }
    }

    #[test]
    fn a_repeated_queue_plays_in_the_order_it_had() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        long(&s);
        s.repeat(nori_player::playlist::REPEAT_ALL);
        s.arrange();
        play_on(&s, 5);
        // One of the other tempo among those that follow each other.
        let odd = coming(&s).iter().enumerate().skip(AHEAD + 1).find(|(_, id)| id.starts_with('f')).unwrap().0;
        assert_eq!(kinds(&coming(&s)[7..9]), "ss");
        drag(&s, odd, 8);
        play_on(&s, 34);
        assert_eq!(entries(&s).len(), 1, "the last song");
        let order: Vec<u64> = s.playlist(|p| p.play_order().map(|i| p.seqs()[i]).collect());
        PLANS.set(0);
        play_on(&s, 40);
        assert_eq!(s.playlist(|p| p.play_order().map(|i| p.seqs()[i]).collect::<Vec<_>>()), order);
        assert_eq!(PLANS.get(), 0, "arranged already");
    }

    #[test]
    fn going_far_back_keeps_the_order() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        long(&s);
        s.arrange();
        let first = s.playlist(|p| p.current().unwrap() as i32);
        play_on(&s, 12);
        drag(&s, 1, 13);
        let put = entries(&s);
        s.moved_to(first);
        s.arrange();
        play_on(&s, 12);
        assert_eq!(entries(&s)[..=13], put[..=13]);
    }

    #[test]
    fn a_drop_that_changes_no_turn_leaves_the_rest_to_arrange() {
        let (_dir, _db, s) = session(AutoMixMode::Dj);
        long(&s);
        drag(&s, 30, 30);
        // Several songs at once move in the list only.
        s.move_range(28, 31, 2);
        assert!(s.arranges() && s.arrange());
        assert_eq!(kinds(&coming(&s)[..10]), "ffffffffff");
    }

    /// Songs that differ in how they open only: `t0` ends like `t7` begins, and the drums of the others are far below.
    fn textured(s: &Session, db: &parking_lot::Mutex<rusqlite::Connection>) {
        use nori_player::types::{BarProfile, Edge};
        for i in 0..11 {
            let id = format!("t{i}");
            let mut parts = vec![44; Edge::LEVELS * 4];
            parts[3 * Edge::LEVELS..].fill(120); // Nobody sings.
            if !matches!(i, 0 | 7) { parts[..Edge::LEVELS].fill(90); }
            let kick = if i == 7 { 8 } else { 0 };
            let edge = Edge {
                bands: vec![0.3; 8], chroma: vec![0.3; 12], harmony: vec![0.29; 12], levels: vec![30; Edge::LEVELS],
                mids: vec![30; Edge::LEVELS], highs: vec![52; Edge::LEVELS], parts,
                bass_percent: (0..Edge::LEVELS).map(|i| 30 + kick * (i % 2) as u8).collect(), ..Default::default()
            };
            s.register(vec![Song { id: id.clone(), duration: 200, ..Default::default() }]);
            nori_automix::store::put(&db.lock(), &TrackAnalysis {
                song_id: id, analysis_version: nori_automix::ANALYSIS_VERSION, duration_ms: 200_000, silence_end_ms: 200_000,
                mixramp_end_ms: 200_000, lufs: -14.0, beats_per_bar: 4, intro_stability: 0.8, outro_stability: 0.9,
                bpm: if i == 0 { 90.0 } else { 0.0 }, bpm_confidence: 0.2, stability: 0.2,
                intro_bars: vec![BarProfile { repeat8: Some(if i == 7 { 0.9 } else { 0.5 }), ..Default::default() }],
                head: Some(edge.clone()), tail: Some(edge), ..Default::default()
            }).unwrap();
        }
    }

    #[test]
    fn a_song_first_planned_for_its_sound_keeps_its_plan() {
        let (_dir, db, s) = session(AutoMixMode::Dj);
        textured(&s, &db);
        let songs: Vec<String> = (0..9).map(|i| format!("x{i}")).chain((0..11).map(|i| format!("t{i}"))).collect();
        shuffle(&s, &songs.iter().map(String::as_str).collect::<Vec<_>>());
        // A refill of one song: `t0` is the last one arranged.
        { let mut q = s.queue.lock(); q.flow.arranged = Some(q.list.seqs()[9]); }
        PLANS.set(0);
        assert!(s.arrange());
        assert_eq!(coming(&s)[9..12], ["t0", "t7", "t1"]);
        assert_eq!(PLANS.get(), 2, "the usual pick and the song that sounds closer, once each");
        let previous = || {
            let q = s.queue.lock();
            let list = &q.list;
            let mut run = q.flow.run;
            let mut before: Vec<u64> = list.upcoming().map(|i| list.seqs()[i]).take_while(|&x| Some(x) != q.flow.arranged).collect();
            before.push(q.flow.arranged.unwrap());
            run.resume(before.into_iter().rev(), None)
        };
        assert_eq!(previous(), Some(nori_player::types::TransitionKind::ReverbWash));
        // Another entry between the two ends it.
        let (from, to) = s.playlist(|p| (p.next().unwrap() as u32, p.upcoming().nth(9).unwrap() as u32));
        s.move_range(from, from + 1, to);
        assert_eq!(coming(&s)[8..11], ["t0", "x1", "t7"]);
        assert_eq!(previous(), None);
    }
}
