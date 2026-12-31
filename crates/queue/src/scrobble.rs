//! Play counting. Listening time is summed from play/pause edges and judged when the song is left (no
//! timer). The song left is recorded in the local history in the background; the platform is told what
//! to send (nori-core's `Client::scrobble`).

use std::sync::{Arc, Weak};

use nori_db as db;
use nori_model::{ItemKey, Keyed, Listen, Song};
use parking_lot::Mutex;
use rusqlite::Connection;

use crate::{queue, Session};

#[derive(Default)]
pub(crate) struct Scrobbler {
    current: Option<Current>,
    report_skips: bool,
    sequence: u64,
    /// The donor no longer counts this entry. Only its own refused command can reclaim it.
    outgoing: Option<(u64, Current)>,
    incoming: Option<(ItemKey, Listen)>,
}

/// The song playing, kept from its start: the queue may be replaced before it is left.
#[derive(Default)]
struct Current {
    song: Song,
    /// The database of the profile it started in.
    profile: Weak<Mutex<Connection>>,
    /// The rows its play is recorded in: its source's, in that database.
    rows: Weak<Mutex<Connection>>,
    /// Wall clock ms of first playback, possibly on another device.
    started_at: Option<i64>,
    /// A paused handoff has a start time but has not played here yet.
    announced: bool,
    /// Monotonic ms playback last started here, None while paused.
    playing_since: Option<i64>,
    heard_ms: i64,
}

impl Current {
    fn play(&mut self, now_ms: i64, wall_ms: i64) -> Option<Song> {
        self.playing_since.get_or_insert(now_ms);
        self.started_at.get_or_insert(wall_ms);
        if self.announced {
            return None;
        }
        self.announced = true;
        Some(self.song.clone())
    }

    fn pause(&mut self, now_ms: i64) {
        if let Some(since) = self.playing_since.take() {
            self.heard_ms += (now_ms - since).max(0);
        }
    }
}

/// At the end of the queue, Play can restart the last entry without a track change.
/// Moving to an untracked song instead must forget the previous entry.
enum Following {
    Ended,
    Untracked,
    Song(Arc<Song>, Weak<Mutex<Connection>>),
}

impl Scrobbler {
    /// Finishes the previous listen, returning it and any first play here.
    fn switch(
        &mut self, next: Following, profile: Weak<Mutex<Connection>>, playing: bool, now_ms: i64, wall_ms: i64,
    ) -> (Option<Current>, Option<Song>) {
        let mut done = self.current.take();
        if let Some(c) = &mut done {
            c.pause(now_ms);
        }
        // Even a repeat of the same song starts a different listen.
        self.outgoing = None;
        let incoming = self.incoming.take();
        let Following::Song(song, rows) = next else {
            if matches!(next, Following::Ended) {
                self.current = done.as_ref().map(|c| Current {
                    song: c.song.clone(), profile: c.profile.clone(), rows: c.rows.clone(), ..Default::default()
                });
            }
            return (done, None);
        };
        let handed = incoming.and_then(|(key, listen)| song.is(&key).then_some(listen));
        self.current = Some(Current {
            song: Arc::unwrap_or_clone(song), profile, rows,
            started_at: handed.as_ref().map(|l| l.started_ms),
            heard_ms: handed.map_or(0, |l| l.heard_ms.max(0)),
            ..Default::default()
        });
        let started = self.current.as_mut().filter(|_| playing).and_then(|c| c.play(now_ms, wall_ms));
        (done, started)
    }
}

/// Where plays go besides the profile's server (plugins' scrobblers). They count by the same rule,
/// whatever the server's scrobbling switch and the profile's rules: their accounts are their own.
pub trait Scrobbles: Send + Sync {
    fn now_playing(&self, song: &Song);
    /// `song`, started at `at_ms` (wall clock), was heard long enough to count.
    fn scrobble(&self, song: &Song, at_ms: i64);
}

/// What to tell the server and the scrobbling accounts when a song starts or is left.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ScrobbleSend {
    /// The song left, if heard long enough to count.
    pub counted: Option<Song>,
    /// When it started, wall clock ms.
    pub counted_at: i64,
    /// The song now playing.
    pub playing: Option<Song>,
    /// A reported song left before it counted. Only requested by sources with playback sessions.
    pub skipped: Option<ItemKey>,
    /// Time actually heard of the song left, excluding pauses.
    pub heard_ms: u64,
    /// Incremented at every track change, including repeat one. The listen left was the preceding one.
    pub sequence: u64,
}

/// Listening needed for a play to count, Last.fm's rule: half of `duration_s` or 4 minutes, whichever
/// comes first, and at least 10 s.
pub(crate) fn needed_ms(duration_s: i64) -> i64 {
    (duration_s * 500).clamp(10_000, 240_000)
}

/// Why the player's song changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TrackChange {
    /// Onto another song, or none.
    Moved,
    /// The same song again under repeat one: a separate play.
    Looped,
    Ended,
}

/// The new song to follow, if any. A radio stream is followed only when it loops. A song played
/// from a public link has no library to count it in.
fn followed(id: Option<ItemKey>, why: TrackChange) -> Option<ItemKey> {
    let id = id.filter(|i| !nori_model::is_shared(&i.id));
    match why {
        TrackChange::Ended => None,
        TrackChange::Looped => id,
        TrackChange::Moved => id.filter(|i| !queue::is_radio(&i.id)),
    }
}

#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct AnnouncedListen {
    pub key: ItemKey,
    pub sequence: u64,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Only report positions for a listen that actually started on this device.
    pub fn announced_listen(&self) -> Option<AnnouncedListen> {
        let s = self.scrobbler.lock();
        let c = s.current.as_ref()?;
        (c.announced && Weak::ptr_eq(&c.profile, &self.db.weak())).then(|| AnnouncedListen { key: c.song.key(), sequence: s.sequence })
    }

    /// Returning to the opening seconds after a counted listen starts a separate play.
    /// A short rewind or a seek over unheard music must not earn an extra play.
    pub fn scrobble_seek(&self, ms: i64, playing: bool, now_ms: i64, wall_ms: i64, tz_offset_ms: i32) -> Option<ScrobbleSend> {
        if ms > 3_000 {
            return None;
        }
        let key = {
            let s = self.scrobbler.lock();
            let c = s.current.as_ref()?;
            let heard = c.heard_ms + c.playing_since.map_or(0, |since| now_ms - since);
            if !c.announced || heard < needed_ms(c.song.duration as i64) || !Weak::ptr_eq(&c.profile, &self.db.weak()) {
                return None;
            }
            c.song.key()
        };
        Some(self.scrobble_track(Some(key), TrackChange::Looped, playing, now_ms, wall_ms, tz_offset_ms))
    }
}

impl Session {
    /// Relinquishes this listen before the old player is paused.
    pub fn hand_listen(&self, command: u64, key: &ItemKey, now_ms: i64) -> Option<Listen> {
        let mut s = self.scrobbler.lock();
        let started_ms = s.current.as_ref().filter(|c| c.song.is(key))?.started_at?;
        let mut c = s.current.take()?;
        c.pause(now_ms);
        let listen = Listen { song_id: c.song.id.clone(), started_ms, heard_ms: c.heard_ms };
        s.outgoing = Some((command, c));
        Some(listen)
    }

    /// The pause remains in effect until the player reports playback again.
    pub fn reclaim_listen(&self, command: u64) {
        let mut s = self.scrobbler.lock();
        if let Some((_, current)) = s.outgoing.take_if(|(id, _)| *id == command) {
            s.current = Some(current);
        }
    }

    /// The replacement's indexed song already names the source as this device knows it.
    pub fn receive_listen(&self, listen: Option<Listen>, song: Option<&Song>) {
        self.scrobbler.lock().incoming = listen.zip(song)
            .filter(|(listen, song)| listen.song_id == song.id)
            .map(|(listen, song)| (song.key(), listen));
    }

    /// Records `origin` as last listened at `at_ms` when it is a playlist and local history is on.
    pub(crate) fn record_playlist_play(&self, origin: Option<&nori_model::PageOrigin>, at_ms: i64) {
        let Some(origin) = origin.filter(|o| o.kind == nori_model::OriginKind::Playlist && !o.id.is_empty()) else { return };
        if !self.settings.in_effect(|p| p.taste_model) {
            return;
        }
        let Some(db) = self.db.rows_weak(&origin.source).upgrade() else { return };
        let id = origin.id.clone();
        self.settings.writer.run(move || {
            let _ = db.lock().execute(
                "INSERT INTO playlist_played(server, id, last_played_ms) VALUES(sid(), ?1, ?2)
                 ON CONFLICT(server, id) DO UPDATE SET last_played_ms=max(last_played_ms, excluded.last_played_ms)",
                rusqlite::params![id, at_ms],
            );
        });
    }

    /// Plays go to `to` too from now on; None stops it.
    pub fn scrobble_to(&self, to: Option<Arc<dyn Scrobbles>>) {
        *self.scrobbles.lock() = to;
    }

    /// Also tell the server when a song is left too early to scrobble.
    pub fn report_skips(&self, on: bool) {
        self.scrobbler.lock().report_skips = on;
    }

    fn scrobble_send(&self, counted: Option<(Song, i64)>, playing: Option<Song>) -> ScrobbleSend {
        if let Some(to) = self.scrobbles.lock().clone() {
            if let Some((song, at)) = &counted {
                to.scrobble(song, *at);
            }
            if let Some(song) = &playing {
                to.now_playing(song);
            }
        }
        let counted_at = counted.as_ref().map_or(0, |(_, at)| *at);
        ScrobbleSend { counted: counted.map(|(song, _)| song), counted_at, playing, ..Default::default() }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Playback started or stopped at `now_ms` (monotonic). Announce only the first play here.
    pub fn scrobble_playing(&self, playing: bool, now_ms: i64, wall_ms: i64) -> Option<ScrobbleSend> {
        let (started, sequence) = {
            let mut s = self.scrobbler.lock();
            let c = s.current.as_mut()?;
            if !playing {
                c.pause(now_ms);
                return None;
            }
            if !Weak::ptr_eq(&c.profile, &self.db.weak()) {
                return None;
            }
            (c.play(now_ms, wall_ms), s.sequence)
        };
        self.record_playlist_play(self.origin().as_ref(), wall_ms);
        started.map(|song| ScrobbleSend { sequence, ..self.scrobble_send(None, Some(song)) })
    }

    /// The player's song changed to `id`. Records the song left in the history when the taste model is
    /// on, and returns what to scrobble.
    pub fn scrobble_track(&self, id: Option<ItemKey>, why: TrackChange, playing: bool, now_ms: i64, wall_ms: i64, tz_offset_ms: i32) -> ScrobbleSend {
        let taste_model = self.settings.in_effect(|p| p.taste_model);
        let next = followed(id, why);
        let song = next.as_ref().and_then(|id| self.store(|s| s.song(id).cloned()));
        let open = self.db.weak();
        let otherwise = if why == TrackChange::Ended { Following::Ended } else { Following::Untracked };
        let song = song.map_or(otherwise, |s| {
            let rows = self.db.rows_weak(&s.source);
            Following::Song(s, rows)
        });
        let mut scrobbler = self.scrobbler.lock();
        let report_skips = scrobbler.report_skips;
        scrobbler.sequence = scrobbler.sequence.wrapping_add(1);
        let sequence = scrobbler.sequence;
        let (done, started) = scrobbler.switch(song, open.clone(), playing, now_ms, wall_ms);
        drop(scrobbler);
        // The profile the song started in, not one opened since or while the write waits.
        if taste_model {
            if let Some((c, at, db)) = done.as_ref().and_then(|c| Some((c, c.started_at?, c.rows.upgrade()?))) {
                let (song, heard) = (c.song.clone(), c.heard_ms);
                self.settings.writer.run(move || {
                    let _ = nori_library::history::record(&mut db.lock(), &song, at, heard, tz_offset_ms, db::now_ms());
                });
            }
            if playing && next.is_some() {
                self.record_playlist_play(self.origin().as_ref(), wall_ms);
            }
        }
        let done = done.filter(|c| Weak::ptr_eq(&c.profile, &open));
        let heard_ms = done.as_ref().map_or(0, |c| c.heard_ms.max(0) as u64);
        let mut skipped = None;
        let counted = done.and_then(|c| {
            if c.heard_ms >= needed_ms(c.song.duration as i64) {
                return Some((c.song, c.started_at?));
            }
            if report_skips && c.announced {
                skipped = Some(ItemKey { source: c.song.source, id: c.song.id });
            }
            None
        });
        ScrobbleSend { skipped, heard_ms, sequence, ..self.scrobble_send(counted, started) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrobble_rules() {
        assert_eq!(needed_ms(200), 100_000, "half");
        assert_eq!(needed_ms(600), 240_000, "four minutes");
        assert_eq!(needed_ms(10), 10_000);

        // Followed ids.
        let id = |s: &str| Some(ItemKey::own(s));
        assert_eq!(followed(id("s1"), TrackChange::Moved), id("s1"));
        assert_eq!(followed(id("radio:4"), TrackChange::Moved), None);
        assert_eq!(followed(id("radio:4"), TrackChange::Looped), id("radio:4"));
        assert_eq!(followed(id("s1"), TrackChange::Ended), None);

        // Heard time sums play edges only.
        let mut s = Scrobbler::default();
        let song = Song::only_id("a".into());
        s.switch(Following::Song(Arc::new(song.clone()), Weak::new()), Weak::new(), true, 1_000, 50);
        let c = s.current.as_mut().unwrap();
        assert_eq!(c.play(2_000, 51), None);
        c.pause(5_000);
        c.pause(9_000);
        assert_eq!(c.play(10_000, 59), None);
        let done = s.switch(Following::Ended, Weak::new(), false, 12_000, 60).0.unwrap();
        assert_eq!((done.song, done.heard_ms, done.started_at), (song, 6_000, Some(50)));
        assert!(s.current.is_some(), "Play can restart the last song");
        s.switch(Following::Untracked, Weak::new(), true, 13_000, 61);
        assert!(s.current.is_none(), "a radio station must not count as another play of that song");
    }

    /// Notes what it is told: "now <id>" and "play <id> <at>".
    #[derive(Default)]
    struct Told(Mutex<Vec<String>>);

    impl Scrobbles for Told {
        fn now_playing(&self, song: &Song) {
            self.0.lock().push(format!("now {}", song.id));
        }
        fn scrobble(&self, song: &Song, at_ms: i64) {
            self.0.lock().push(format!("play {} {at_ms}", song.id));
        }
    }

    #[test]
    fn plays_go_to_a_sink_by_the_same_rule() {
        let (_dir, session) = crate::playlist::tests::opened(|_| {});
        let song = |id: &str| Song { id: id.into(), duration: 100, ..Default::default() };
        session.register(vec![song("a"), song("b"), song("c")]);
        let told = Arc::new(Told::default());
        session.scrobble_to(Some(told.clone()));
        session.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 1_000, 0);
        // Heard 20 s of 100: not half.
        session.scrobble_track(Some(ItemKey::own("b")), TrackChange::Moved, true, 20_000, 21_000, 0);
        // Heard 60 s: counts, with its start.
        let sent = session.scrobble_track(Some(ItemKey::own("c")), TrackChange::Moved, true, 80_000, 81_000, 0);
        assert_eq!((sent.counted.map(|s| s.id), sent.counted_at, sent.playing.map(|s| s.id)), (Some("b".into()), 21_000, Some("c".into())));
        assert_eq!(*told.0.lock(), ["now a", "now b", "play b 21000", "now c"]);
        session.scrobble_to(None);
        session.scrobble_track(None, TrackChange::Ended, false, 200_000, 201_000, 0);
        assert_eq!(told.0.lock().len(), 4, "stopped");
    }

    #[test]
    fn rewinding_a_qualified_listen_starts_a_new_one() {
        let session = Session::default();
        let song = Song { id: "a".into(), duration: 100, ..Default::default() };
        session.register(vec![song.clone()]);
        session.scrobble_track(Some(song.key()), TrackChange::Moved, true, 0, 1_000, 0);
        assert!(session.scrobble_seek(0, true, 5_000, 6_000, 0).is_none());
        assert!(session.scrobble_seek(40_000, true, 60_000, 61_000, 0).is_none());
        let first = session.scrobble_seek(0, true, 90_000, 91_000, 0).unwrap();
        assert_eq!((first.counted_at, first.heard_ms, first.playing), (1_000, 90_000, Some(song.clone())));
        session.scrobble_playing(false, 180_000, 181_000);
        let second = session.scrobble_seek(500, false, 210_000, 211_000, 0).unwrap();
        assert_eq!((second.counted_at, second.heard_ms, second.playing), (91_000, 90_000, None));
        assert!(session.announced_listen().is_none());
        assert_eq!(session.scrobble_playing(true, 220_000, 221_000).unwrap().playing, Some(song));
        assert!(session.scrobble_track(None, TrackChange::Ended, false, 225_000, 226_000, 0).counted.is_none());
    }

    #[test]
    fn replay_after_the_queue_ends_counts_as_a_new_listen() {
        let session = Session::default();
        let song = Song { id: "a".into(), duration: 100, ..Default::default() };
        session.register(vec![song.clone()]);
        let told = Arc::new(Told::default());
        session.scrobble_to(Some(told.clone()));
        session.scrobble_track(Some(song.key()), TrackChange::Moved, true, 0, 1_000, 0);
        session.scrobble_track(None, TrackChange::Ended, false, 100_000, 101_000, 0);
        assert!(session.hand_listen(7, &song.key(), 110_000).is_none());

        // Seek back to the last 20 seconds, then play again from halfway. Neither changes entry.
        session.scrobble_playing(true, 120_000, 121_000);
        session.scrobble_track(None, TrackChange::Ended, false, 140_000, 141_000, 0);
        session.scrobble_playing(true, 160_000, 161_000);
        session.scrobble_track(None, TrackChange::Ended, false, 210_000, 211_000, 0);
        assert_eq!(*told.0.lock(), ["now a", "play a 1000", "now a", "now a", "play a 161000"]);
    }

    #[test]
    fn a_paused_handoff_announces_only_when_it_plays_here() {
        let session = Session::default();
        let song = Song { id: "a".into(), duration: 100, ..Default::default() };
        session.register(vec![song.clone()]);
        let told = Arc::new(Told::default());
        session.scrobble_to(Some(told.clone()));
        session.receive_listen(Some(Listen { song_id: song.id.clone(), started_ms: 500, heard_ms: 30_000 }), Some(&song));
        let send = session.scrobble_track(Some(song.key()), TrackChange::Moved, false, 0, 40_000, 0);
        assert!(send.playing.is_none());
        assert!(told.0.lock().is_empty());
        assert_eq!(session.scrobble_playing(true, 60_000, 100_000).unwrap().playing, Some(song));
        session.scrobble_track(None, TrackChange::Ended, false, 80_000, 120_000, 0);
        assert_eq!(*told.0.lock(), ["now a", "play a 500"]);
    }

    #[test]
    fn playlist_play_is_recorded_when_playing() {
        let (_dir, session) = crate::playlist::tests::opened(|_| {});
        let db = Arc::new(Mutex::new(db::open("", "s").unwrap()));
        session.db.set(&db);
        let song = |id: &str| Song { id: id.into(), duration: 100, ..Default::default() };
        session.register(vec![song("a"), song("b")]);
        let origin = nori_model::PageOrigin::new(nori_model::OriginKind::Playlist, "pl-1");
        // Setting a queue (e.g., restoring a saved queue) does not record a listen by itself.
        session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, Some(origin));
        session.settings.writer.flush();
        let read = || -> Option<i64> {
            let c = db.lock();
            c.query_row("SELECT last_played_ms FROM playlist_played WHERE server=sid() AND id='pl-1'", [], |r| r.get(0)).ok()
        };
        assert_eq!(read(), None);

        // Starting playback records the playlist's listen timestamp.
        session.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 5_000, 0);
        session.settings.writer.flush();
        assert_eq!(read(), Some(5_000));

        // An older timestamp does not rewind last_played_ms; a newer one advances it.
        session.scrobble_track(Some(ItemKey::own("b")), TrackChange::Moved, true, 1_000, 3_000, 0);
        session.settings.writer.flush();
        assert_eq!(read(), Some(5_000));
        session.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 2_000, 9_000, 0);
        session.settings.writer.flush();
        assert_eq!(read(), Some(9_000));
    }
}
