//! What the player shows: this device's playback, the account's active device while it is another one,
//! or the jam a guest is in; the same for every client. The system's media controls show it too, but for
//! another device's playback ([`Playback::shown_to_system`]).

use std::collections::HashMap;
use std::sync::Arc;

use nori_core::destination::Destination;
use nori_core::playlist::{PlaylistView, SharedView};
use nori_core::settings_model::QueueModes;
use nori_core::stage::QueueRows;
use nori_core::Song;
use nori_engine::{MixMarks, MixSpan, State};
use nori_time::Moment;

use crate::remote::Elsewhere;
use crate::session::Handle;

/// Whose playback the player shows.
#[derive(Clone)]
pub enum Playback {
    /// This device's engine.
    Here,
    /// The account's active device while it is another one; the controls reach it.
    There(Elsewhere),
    /// The jam this guest is in; None until the host's state is in.
    Jam(Option<Elsewhere>),
}

impl Playback {
    /// A second wheel event or a timer tick can precede the remote notification.
    /// Move the cached playhead as part of sending the seek.
    pub fn seek(&mut self, session: &Handle, ms: i64) {
        session.seek(ms);
        if let Playback::There(e) = self {
            e.mirror.position_ms = ms;
            e.mirror.fade_us = 0;
            e.mirror.at_us = nori_remote::clock::now_us();
        }
    }

    /// The device or jam host shown in place of this device's own playback.
    pub fn mirrored(&self) -> Option<&Elsewhere> {
        match self {
            Playback::There(e) | Playback::Jam(Some(e)) => Some(e),
            Playback::Here | Playback::Jam(None) => None,
        }
    }

    /// Whether the music shown plays, so its place moves on: `here` for this device's own, else on the device
    /// or in the jam, also for a guest who hears none of it ([`Now::playing`] is that one's own listening).
    pub fn plays(&self, here: bool) -> bool {
        match self {
            Playback::Here => here,
            _ => self.mirrored().is_some_and(|e| e.mirror.playing),
        }
    }

    /// The settings its queue plays on by, `here` for this device's own; None in a jam, and for a device that
    /// doesn't tell them ([`nori_core::settings_model::queue_settings`]).
    pub fn modes(&self, here: impl FnOnce() -> QueueModes) -> Option<QueueModes> {
        match self {
            Playback::Here => Some(here()),
            Playback::There(e) => e.mirror.modes.clone(),
            Playback::Jam(_) => None,
        }
    }

    /// Whether the system's media controls (MPRIS, Now Playing, the iPhone's lock screen) show it, by the
    /// core's [`Destination::shown_to_system`]: another device's playback is [`Destination::Mirroring`].
    pub fn shown_to_system(&self) -> bool {
        match self {
            Playback::There(e) => Destination::Mirroring { device: e.mirror.name.clone() }.shown_to_system(),
            Playback::Here | Playback::Jam(_) => true,
        }
    }
}

/// Identity of a local mix picture. The song taking over can already have
/// its own next plan, so keep following the outgoing deck through the handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixSource {
    pub index: usize,
    pub seq: Option<u64>,
    pub revision: u64,
    pub live_from: Option<usize>,
    pub span: Option<MixSpan>,
}

/// The small part of a plan the player shows before opening the graph.
pub struct MixSummary {
    pub from: u64,
    pub to: u64,
    pub start_ms: i64,
    pub duration_ms: i64,
}

impl MixSource {
    pub fn read(session: &Handle) -> Option<Self> {
        let revision = session.core.session.rev();
        session.engine.status_with(|st| Self::from_status(st, revision))
    }

    pub fn from_status(st: &nori_engine::Status, revision: u64) -> Option<Self> {
        Some(Self { index: st.index?, seq: st.seq, revision, live_from: st.mix_clock().map(|(i, _)| i), span: st.mix_out })
    }

    /// Reject a stale plan after a reorder or replacement, including when a song occurs twice.
    pub fn summary(self, session: &nori_core::queue::Session) -> Option<MixSummary> {
        let index = self.live_from.or_else(|| self.span.map(|_| self.index))?;
        let (from, to) = session.playlist(|list| {
            let current = *list.seqs().get(self.index)?;
            if self.seq.is_some_and(|seq| seq != current) { return None; }
            let from = *list.seqs().get(index)?;
            let to = *list.seqs().get(list.next_of(index, list.repeat())?)?;
            (current == from || current == to).then_some((from, to))
        })?;
        let (start_ms, duration_ms) = session.planner.mix_times(from, to)?;
        Some(MixSummary { from, to, start_ms, duration_ms })
    }

    /// The queue may have changed since the player reported this entry.
    pub fn screen(self, session: &nori_core::queue::Session, selected: Option<nori_core::ItemKey>) -> Option<nori_core::mix_view::MixScreen> {
        session.mix_screen(self.index as u32, selected, self.span.is_some(), self.live_from.map(|i| i as u32))
            .filter(|screen| self.seq.is_none_or(|seq| screen.seq == seq))
    }
}

/// What the player shows playing, read at one moment.
#[derive(Debug, Clone)]
pub struct Now {
    pub state: State,
    /// The play button shows playing: a jam guest's as its controls say (paused here while the jam plays
    /// on), else while the music plays.
    pub playing: bool,
    /// The song; a radio station's as it is on air ([`nori_core::Core::on_air`]).
    pub song: Option<Song>,
    /// The song's list index.
    pub index: Option<usize>,
    /// Where the song was at `at`; it runs on at `pace` while playing and not buffering, and while a
    /// pause's fade is still heard (`fading_until`).
    pub position_ms: i64,
    pub at: Moment,
    pub fading_until: Option<Moment>,
    pub pace: f32,
    pub mixing: bool,
    /// The mixes in and out of the song shown, for its seek bar ([`Now::mix_marks`]).
    pub mix_in_ms: Option<i64>,
    pub mix_out: Option<MixSpan>,
    pub buffering: bool,
    pub shuffle: bool,
    pub repeat: u8,
    /// Songs in the queue.
    pub len: u32,
    /// The volume of the device playing elsewhere, 0 to 1, when it can be set there.
    pub volume: Option<f32>,
    /// The name of the device playing elsewhere.
    pub device: Option<String>,
    /// A jam guest's: the jam's playback.
    pub jam: bool,
}

impl Now {
    /// Where the song is now.
    pub fn position_now(&self) -> i64 {
        let ran = nori_engine::run_ms(self.state, self.buffering, self.at, self.fading_until, Moment::now());
        nori_remote::run_on(self.position_ms, ran, self.pace as f64, self.song.as_ref().map_or(0, |s| s.duration))
    }

    /// Paused while the fade is still heard: how much longer the place runs on from now, ms.
    pub fn fading_ms(&self) -> i64 {
        self.fading_until.map_or(0, |u| u.saturating_duration_since(Moment::now()).as_millis() as i64)
    }

    /// Where the mixes sit on the song's seek bar.
    pub fn mix_marks(&self) -> MixMarks {
        MixMarks::of(self.mix_in_ms, self.mix_out, self.song.as_ref().map_or(0, |s| s.duration as i64 * 1000))
    }

    /// The device or jam host's playback, as this player shows it.
    fn mirrored(e: &Elsewhere, jam: bool, playing: bool) -> Now {
        let m = &e.mirror;
        let row = e.row();
        let now_us = nori_remote::clock::now_us();
        let at = Moment::now();
        let fade_us = m.fading_us(now_us);
        Now {
            state: match (m.playing, row) {
                (true, _) => State::Playing,
                (false, Some(_)) => State::Paused,
                (false, None) => State::Idle,
            },
            playing,
            song: row.map(|r| r.song.clone()),
            index: row.and(m.at).map(|a| a as usize),
            position_ms: m.position_at(now_us),
            at,
            fading_until: (fade_us > 0).then(|| at + std::time::Duration::from_micros(fade_us)),
            pace: m.rate as f32,
            mixing: m.playing && m.mixing,
            mix_in_ms: m.mix_in_ms,
            mix_out: m.mix_out.map(|r| MixSpan { start_ms: r.start_ms, length_ms: r.length_ms }),
            buffering: m.playing && m.buffering,
            shuffle: m.shuffle,
            repeat: m.repeat,
            len: m.len,
            volume: e.volume(),
            device: (!jam).then(|| m.name.clone()),
            jam,
        }
    }

    /// A jam guest's player before the host's playback is in.
    fn jam_waiting() -> Now {
        Now {
            state: State::Idle,
            playing: false,
            song: None,
            index: None,
            position_ms: 0,
            at: Moment::now(),
            fading_until: None,
            pace: 1.0,
            mixing: false,
            mix_in_ms: None,
            mix_out: None,
            buffering: false,
            shuffle: false,
            repeat: 0,
            len: 0,
            volume: None,
            device: None,
            jam: true,
        }
    }
}

/// The queue the player shows.
#[derive(Debug, Clone)]
pub struct QueueShown {
    /// The queue: its order, place and switches. Its `songs` are moved to [`QueueShown::songs`].
    pub view: PlaylistView,
    /// Each song at its list index, shared with the queue shown before while they have not changed.
    pub songs: Arc<[Arc<Song>]>,
    /// Entry numbers by list index, for following rows through edits.
    pub seqs: Arc<Vec<u64>>,
    /// Its rows in play order around the song heard: what has played, that song, what plays next
    /// (`Core::queue_rows`).
    pub rows: QueueRows,
    /// Who asked for each entry of the displayed queue, by list index.
    pub by: HashMap<u32, String>,
    /// Another device's queue (or the jam's), read only here but for a tap.
    pub mirrored: bool,
    pub jam: bool,
    /// Another device's rows as numbered there (`Mirror::rows_rev`); 0 for this device's own.
    pub rows_rev: u64,
    /// The queue played before this one on the same device, which [`Handle::restore_previous`] takes back;
    /// None in a jam.
    pub previous: Option<nori_core::PreviousQueue>,
}

impl QueueShown {
    /// The list index of the song heard.
    pub fn heard(&self) -> Option<u32> {
        usize::try_from(self.rows.now).ok().and_then(|n| self.rows.order.get(n).copied())
    }

    /// The songs after the one heard, in play order, with their list indexes.
    pub fn upcoming(&self) -> impl Iterator<Item = (u32, &Song)> {
        self.rows.upcoming().iter().filter_map(|&i| Some((i, &**self.songs.get(i as usize)?)))
    }

    /// How many rows at the start and at the end, in play order, are `before`'s too: the same songs, asked
    /// for by the same people, wherever they stand in the list. The rest is all a reader of `before` lacks.
    pub fn rows_shared(&self, before: &QueueShown) -> (usize, usize) {
        let alike = |a: usize, b: usize| {
            let (song, was) = (self.songs.get(self.rows.order[a] as usize), before.songs.get(before.rows.order[b] as usize));
            match (song, was) {
                (Some(song), Some(was)) => (Arc::ptr_eq(song, was) || song == was) && self.by.get(&self.rows.order[a]) == before.by.get(&before.rows.order[b]),
                (song, was) => song.is_none() && was.is_none(),
            }
        };
        let (now, then) = (self.rows.order.len(), before.rows.order.len());
        let most = now.min(then);
        let start = (0..most).take_while(|&i| alike(i, i)).count();
        let end = (1..=most - start).take_while(|&i| alike(now - i, then - i)).count();
        (start, end)
    }

    /// Where each row, in play order, stood among `before`'s: a shuffle moves every row of a list that stays.
    /// None unless both show this device's own list, the same one, asked for by the same people. A row is known
    /// by its place in the list, as a song can be in it twice.
    pub fn rows_moved(&self, before: &QueueShown) -> Option<Vec<u32>> {
        if self.mirrored || before.mirrored || !Arc::ptr_eq(&self.songs, &before.songs) || self.by != before.by {
            return None;
        }
        let mut stood = vec![None; self.songs.len()];
        for (at, &i) in (0u32..).zip(&before.rows.order) {
            *stood.get_mut(i as usize)? = Some(at);
        }
        self.rows.order.iter().map(|&i| *stood.get(i as usize)?).collect()
    }

    /// A mirrored queue: its rows are its play order already. Its songs are `before`'s while the rows are.
    fn mirrored(e: &Elsewhere, jam: bool, by: HashMap<u32, String>, before: Option<&QueueShown>) -> QueueShown {
        let view = e.view_without_songs();
        let now = e.mirror.at.map_or(-1, |a| a as i32);
        let (songs, seqs) = match before.filter(|q| q.rows_rev != 0 && q.rows_rev == e.mirror.rows_rev) {
            Some(q) => (q.songs.clone(), Some(q.seqs.clone())),
            None => {
                let songs = e.rows.iter().map(|r| Arc::new(r.song.clone())).collect();
                let seqs = e.rows.iter().map(|r| r.sequence).collect::<Option<Vec<_>>>().map(Arc::new);
                (songs, seqs)
            }
        };
        let rows = QueueRows { order: view.order.clone(), reorderable: false, kept: view.order.clone(), now, from: None, next_songs: 0, next_seconds: 0, listable: 0 }.from_songs(|i| songs.get(i as usize).map(|s| &**s));
        let mut queue = QueueShown { view, songs, seqs: Arc::default(), rows, by, mirrored: true, jam, rows_rev: e.mirror.rows_rev, previous: e.mirror.previous_queue.clone().filter(|_| !jam) };
        queue.seqs = seqs.unwrap_or_else(|| queue.legacy_sequences(before));
        queue
    }

    /// Older players send positions alone. Keep the two unchanged ends in play order
    /// and give each row in the changed block its own number for display only.
    fn legacy_sequences(&self, before: Option<&QueueShown>) -> Arc<Vec<u64>> {
        let len = self.songs.len();
        let Some(old) = before else { return Arc::new((0..len as u64).collect()) };
        let (start, end) = self.rows_shared(old);
        if start + end == len && len == old.seqs.len() {
            return old.seqs.clone();
        }
        let fresh = old.seqs.iter().copied().max().unwrap_or_default().wrapping_add(1);
        let mut seqs = Vec::with_capacity(len);
        seqs.extend_from_slice(&old.seqs[..start]);
        seqs.extend((0..len - start - end).map(|i| fresh.wrapping_add(i as u64)));
        seqs.extend_from_slice(&old.seqs[old.seqs.len() - end..]);
        Arc::new(seqs)
    }
}

impl Handle {
    /// Revalidate the displayed pair at release. A drag can outlive a queue
    /// edit or a switch to another device. Preserve the current pause state.
    pub fn seek_mix(&self, from: u64, to: u64, position: f32) -> Option<nori_core::mix_view::MixSeek> {
        if self.guest || self.elsewhere().is_some() { return None; }
        let plan = MixSource::read(self)?.summary(&self.core.session)?;
        if (from, to) != (plan.from, plan.to) { return None; }
        let target = self.core.session.mix_seek(from, to, position)?;
        let index = target.index as usize;
        if self.engine.status_with(|st| st.index == Some(index)) {
            self.seek(target.ms);
        } else {
            self.engine.go_to(index, target.ms);
        }
        Some(target)
    }

    /// Whose playback the player shows.
    pub fn playback(&self) -> Playback {
        if self.guest {
            return Playback::Jam(self.jam_playing());
        }
        self.elsewhere().map_or(Playback::Here, Playback::There)
    }

    /// What the player shows playing.
    pub fn now(&self) -> Now {
        self.now_of(&self.playback())
    }

    /// What the player shows playing of `playback`.
    fn now_of(&self, playback: &Playback) -> Now {
        match playback {
            Playback::There(e) => Now::mirrored(e, false, e.mirror.playing),
            Playback::Jam(Some(e)) => {
                let controls = self.remote().and_then(|r| r.jam_controls());
                Now::mirrored(e, true, controls.map_or(e.mirror.playing, |c| c.playing))
            }
            Playback::Jam(None) => Now::jam_waiting(),
            Playback::Here => self.now_here(),
        }
    }

    /// This device's playback.
    fn now_here(&self) -> Now {
        let (repeat, shuffle, len) = self.core.session.playlist(|p| (p.repeat(), p.lit(), p.len() as u32));
        let held = self.remote().is_some_and(|r| r.play_held());
        let (mut now, seq, id, file_quality, announced) = self.engine.status_with(|st| {
            let now = Now {
                state: if held { State::Playing } else { st.state },
                playing: held || st.state == State::Playing,
                song: None,
                index: st.index,
                position_ms: st.position_ms,
                at: st.at,
                fading_until: st.fading_until,
                pace: st.pace,
                mixing: st.mixing,
                mix_in_ms: st.mix_in_ms,
                mix_out: st.mix_out,
                buffering: held || st.buffering,
                shuffle,
                repeat,
                len,
                volume: None,
                device: None,
                jam: false,
            };
            (now, st.seq, st.id.clone(), st.file_quality.clone(), st.announced.clone())
        });
        now.index = self.entry_at((now.index, seq));
        let song = id.and_then(|id| self.core.session.song(&id)).map(|s| {
            if let Some(on_air) = announced.and_then(|a| self.core.on_air(nori_core::Keyed::key(&s), Some(a.title), a.picture)) {
                on_air
            } else if nori_core::is_radio(&s.id) {
                s
            } else {
                self.analyses.song_now(s, file_quality)
            }
        });
        Now { song, ..now }
    }

    /// The queue the player shows. `before`, the one read last, shares its songs when they have not
    /// changed since.
    pub fn queue_shown(&self, before: Option<&QueueShown>) -> QueueShown {
        let by = self.remote().map(|r| r.jam_added()).unwrap_or_default();
        let there = before.filter(|q| q.mirrored);
        // The revision of another device's list says nothing of this one's.
        let before = before.filter(|q| !q.mirrored);
        match self.playback() {
            Playback::There(e) => QueueShown::mirrored(&e, false, by, there),
            Playback::Jam(Some(e)) => QueueShown::mirrored(&e, true, by, there),
            Playback::Jam(None) => {
                let view = PlaylistView { songs: Vec::new(), held_start: 0, held_end: 0, len: 0, list_rev: 0, order: Vec::new(), queued: Vec::new(), index: -1, shuffle: false, repeat: 0, bridging: false, rev: 0 };
                QueueShown { view, songs: Arc::default(), seqs: Arc::default(), rows: nori_core::stage::mirrored_queue_rows(Vec::new(), -1), by, mirrored: true, jam: true, rows_rev: 0, previous: None }
            }
            Playback::Here => {
                let SharedView { view, songs, seqs } = self.core.session.view_shared(before.map_or(u64::MAX, |q| q.view.list_rev));
                let songs = songs.map(Arc::from).or(before.map(|q| q.songs.clone())).unwrap_or_default();
                let rows = nori_core::stage::rows_of_view(&view, &songs, self.heard_index(view.index));
                QueueShown { view, songs, seqs, rows, by, mirrored: false, jam: false, rows_rev: 0, previous: self.core.previous_queue() }
            }
        }
    }

    /// Whether `shown` is behind the queue: the jam's always may be, another device's or this one's once
    /// the queue or the song heard moved on.
    pub fn queue_stale(&self, shown: Option<&QueueShown>) -> bool {
        let Some(q) = shown else { return true };
        match self.playback() {
            Playback::There(e) => {
                let m = &e.mirror;
                return q.rows_rev == 0 || q.rows_rev != m.rows_rev || (q.view.rev, q.view.repeat, q.view.shuffle) != (m.rev, m.repeat, m.shuffle) || q.rows.now != m.at.map_or(-1, |a| a as i32) || q.previous != m.previous_queue;
            }
            Playback::Jam(_) => return true,
            Playback::Here if q.mirrored => return true,
            Playback::Here => {}
        }
        let (rev, repeat, index) = self.core.session.playlist(|p| (p.rev(), p.repeat(), p.current().map_or(-1, |c| c as i32)));
        q.view.rev != rev || q.view.repeat != repeat || q.view.index != index || q.heard().map_or(-1, |i| i as i32) != self.heard_index(index) || q.previous.as_ref().map(|p| (p.id, p.songs)) != self.core.previous_summary()
    }

    /// The song heard, which during a mix is not yet the queue's current one (`current`).
    fn heard_index(&self, current: i32) -> i32 {
        self.heard_at().map_or(current, |i| i as i32)
    }

    /// Where the song heard is in the queue as it is now. The engine takes an edit a moment later, and
    /// until then its own index is the song's place before it.
    pub(crate) fn heard_at(&self) -> Option<usize> {
        self.entry_at(self.engine.status_with(|s| (s.index, s.seq)))
    }

    /// Where the entry the engine gave as `(index, seq)` is now; its index if it is gone or was only asked for.
    fn entry_at(&self, (index, seq): (Option<usize>, Option<u64>)) -> Option<usize> {
        let (Some(i), Some(seq)) = (index, seq) else { return index };
        self.core.session.playlist(|p| if p.seqs().get(i) == Some(&seq) { Some(i) } else { p.index_of(seq).or(index) })
    }
}

/// A key of the system's media controls (a headset, the lock screen, MPRIS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

impl Handle {
    /// Media key `key` pressed: the session's own controls, so it reaches what the player shows; a toggle
    /// or a skip does what the core says (`Session::media_button`, a plugin's word).
    pub fn media_key(&self, key: MediaKey) {
        use nori_core::deciders::Press;
        #[cfg(feature = "plugins")]
        self.heard_press(match key {
            MediaKey::Play => nori_plugins::Press::Play,
            MediaKey::Pause => nori_plugins::Press::Pause,
            MediaKey::Toggle => nori_plugins::Press::PlayPause,
            MediaKey::Next => nori_plugins::Press::Next,
            MediaKey::Previous => nori_plugins::Press::Previous,
        });
        match key {
            MediaKey::Play => self.resume(),
            MediaKey::Pause => self.halt(),
            MediaKey::Toggle => self.pressed(Press::PlayPause),
            MediaKey::Next => self.pressed(Press::Next),
            MediaKey::Previous => self.pressed(Press::Previous),
        }
    }
}

/// The media keys and the system's media controls: the session's own controls, so they reach what the
/// player shows.
#[cfg(feature = "desktop")]
impl nori_mpris::Controls for Handle {
    fn play(&self) {
        self.media_key(MediaKey::Play);
    }
    fn pause(&self) {
        self.media_key(MediaKey::Pause);
    }
    fn toggle(&self) {
        self.media_key(MediaKey::Toggle);
    }
    fn next(&self) {
        self.media_key(MediaKey::Next);
    }
    fn previous(&self) {
        self.media_key(MediaKey::Previous);
    }
    fn seek(&self, ms: i64) {
        Handle::seek(self, ms);
    }
    fn park_next(&self, shown: &nori_mpris::Now) {
        if !matches!(self.playback(), Playback::Here) {
            return;
        }
        if let Some(next) = self.core.session.next_after(shown.index, shown.queue) {
            self.engine.skip_to(next, 0);
        }
    }
    fn like(&self) {
        let playback = self.playback();
        let there = playback.mirrored();
        let Some(song) = there.map_or_else(|| self.now_here().song, |e| e.song().cloned()) else { return };
        let on = !self.starred(&song, there);
        self.star_song(nori_core::Keyed::key(&song), on, there);
    }
    fn now(&self) -> nori_mpris::Now {
        let playback = self.playback();
        if !playback.shown_to_system() {
            if let Some(m) = &self.media {
                m.cover.of(None);
            }
            return nori_mpris::Now::default();
        }
        let now = self.now_of(&playback);
        let song = now.song.clone().unwrap_or_default();
        let lines = now.song.as_ref().filter(|s| !nori_core::is_radio(&s.id)).and_then(|s| self.core.session.now_playing(nori_core::Keyed::key(s))).unwrap_or_else(|| nori_core::deciders::Shown::of(&song));
        let mut shown = nori_mpris::Now {
            playing: now.state == State::Playing,
            loaded: now.state == State::Paused,
            index: now.index,
            queue: playback.mirrored().map_or_else(|| self.core.session.playlist(|p| p.list_rev()), |e| e.mirror.rev),
            title: lines.title,
            artist: lines.artist,
            album: lines.album,
            length_ms: song.duration as i64 * 1000,
            position_ms: now.position_now(),
            starred: now.song.as_ref().is_some_and(|s| self.starred(s, playback.mirrored())),
            art: None,
            art_file: None,
        };
        let cover = self.media.as_ref().and_then(|m| m.cover.of(song.cover_art.as_deref()));
        if let Some(cover) = cover {
            (shown.art, shown.art_file) = (cover.bytes, cover.path);
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mirrored queue runs in its play order around the song playing there, takes no edits, and keeps
    /// each song's list index there; with nothing playing, all of it is to come.
    #[test]
    fn a_mirrored_queue_is_shown_in_its_play_order() {
        let mut e = crate::remote::tests::desk();
        let q = QueueShown::mirrored(&e, false, HashMap::new(), None);
        let upcoming: Vec<(u32, &str)> = q.upcoming().map(|(i, s)| (i, s.id.as_str())).collect();
        assert_eq!(q.seqs.as_slice(), &[12, 10, 11]);
        assert_eq!((q.heard(), upcoming), (Some(1), vec![(2, "c")]));
        assert_eq!((q.rows.order.clone(), q.rows.kept.clone(), q.rows.reorderable), (vec![0, 1, 2], vec![0, 1, 2], false));
        e.mirror.at = None;
        let q = QueueShown::mirrored(&e, false, HashMap::new(), None);
        assert_eq!((q.heard(), q.upcoming().count()), (None, 3));
    }

    #[test]
    fn a_mirrored_removal_preserves_the_surviving_rows_on_old_and_new_players() {
        for legacy in [false, true] {
            let mut e = crate::remote::tests::desk();
            let mut rows = e.rows.to_vec();
            if legacy {
                rows.iter_mut().for_each(|r| r.sequence = None);
            } else {
                rows[2].song = rows[1].song.clone();
            }
            e.rows = rows.clone().into();
            let before = QueueShown::mirrored(&e, false, HashMap::new(), None);
            let removed = rows.remove(1);
            rows.iter_mut().for_each(|r| r.index -= 1);
            e.rows = rows.clone().into();
            e.mirror.rows_rev += 1;
            let after = QueueShown::mirrored(&e, false, HashMap::new(), Some(&before));
            assert_eq!(after.seqs.as_slice(), &[before.seqs[0], before.seqs[2]]);
            rows.iter_mut().for_each(|r| r.index += 1);
            rows.insert(1, removed);
            e.rows = rows.into();
            e.mirror.rows_rev += 1;
            let undo = QueueShown::mirrored(&e, false, HashMap::new(), Some(&after));
            assert_eq!([undo.seqs[0], undo.seqs[2]], [before.seqs[0], before.seqs[2]]);
            assert!(!after.seqs.contains(&undo.seqs[1]));
        }
    }

    /// Only the rows that changed are new to a reader: around a song put in or taken out, whatever that did
    /// to the others' list indexes, and the row of a song someone else is said to have asked for.
    #[test]
    fn a_changed_queue_shares_the_rows_around_the_change() {
        let songs: Vec<Arc<Song>> = ["a", "b", "c", "a", "d"].iter().map(|id| Arc::new(Song { id: id.to_string(), ..Default::default() })).collect();
        let of = |list: &[usize], order: Vec<u32>, by: &[(u32, &str)]| {
            let mut q = QueueShown::mirrored(&crate::remote::tests::desk(), false, by.iter().map(|&(i, who)| (i, who.to_string())).collect(), None);
            q.songs = list.iter().map(|&i| songs[i].clone()).collect();
            q.rows.order = order;
            q
        };
        let all = of(&[0, 1, 2, 3], vec![0, 1, 2, 3], &[]);
        assert_eq!(all.rows_shared(&all), (4, 0));
        assert_eq!(of(&[0, 4, 1, 2, 3], vec![0, 1, 2, 3, 4], &[]).rows_shared(&all), (1, 3), "one put in");
        assert_eq!(of(&[0, 1, 3], vec![0, 1, 2], &[]).rows_shared(&all), (2, 1), "one taken out");
        assert_eq!(of(&[0, 1, 2, 3], vec![0, 2, 1, 3], &[]).rows_shared(&all), (1, 1), "two swapped");
        assert_eq!(of(&[0, 1, 2, 3], vec![0, 1, 2, 3], &[(1, "Guest")]).rows_shared(&all), (1, 2), "asked for");
        assert_eq!(of(&[], vec![], &[]).rows_shared(&all), (0, 0), "cleared");
        assert_eq!(of(&[0, 0, 0], vec![0, 1, 2], &[]).rows_shared(&of(&[0, 0], vec![0, 1], &[])), (2, 0), "a row is shared once");
    }

    /// A new play order of the same list is told by where its rows stood, each by its place in the list: the
    /// two copies of a song are two rows. Anything else that changed is not.
    #[test]
    fn a_new_play_order_is_told_by_where_its_rows_stood() {
        let songs: Arc<[Arc<Song>]> = ["a", "b", "a", "c"].iter().map(|id| Arc::new(Song { id: id.to_string(), ..Default::default() })).collect();
        let of = |songs: &Arc<[Arc<Song>]>, order: Vec<u32>, by: &[(u32, &str)]| {
            let mut q = QueueShown::mirrored(&crate::remote::tests::desk(), false, by.iter().map(|&(i, who)| (i, who.to_string())).collect(), None);
            q.songs = songs.clone();
            q.rows.order = order;
            q.mirrored = false;
            q
        };
        let before = of(&songs, vec![2, 0, 3, 1], &[]);
        for order in [vec![0, 1, 2, 3], vec![3, 2, 1, 0], vec![2, 0, 3, 1], vec![1, 3], vec![]] {
            let places = of(&songs, order.clone(), &[]).rows_moved(&before).expect("the same list");
            assert_eq!(places.iter().map(|&at| before.rows.order[at as usize]).collect::<Vec<_>>(), order);
        }
        assert_eq!(of(&songs, vec![0, 1, 2, 3], &[(2, "Guest")]).rows_moved(&before), None, "asked for");
        assert_eq!(of(&songs.iter().cloned().collect(), vec![0, 1, 2, 3], &[]).rows_moved(&before), None, "another list");
        assert_eq!(of(&songs, vec![0, 1, 2, 3], &[]).rows_moved(&of(&songs, vec![0, 1, 2], &[])), None, "a row not held");
        assert_eq!(of(&songs, vec![0, 4], &[]).rows_moved(&before), None, "a row past the list");
        let there = QueueShown { mirrored: true, ..before.clone() };
        assert_eq!((there.rows_moved(&before), before.rows_moved(&there), there.rows_moved(&there)), (None, None, None), "another device's");
    }

    /// The device's playback as the player shows it: its song, place and volume, paused once it pauses.
    #[test]
    fn a_mirrored_device_plays_as_shown() {
        let mut e = crate::remote::tests::desk();
        let now = Now::mirrored(&e, false, true);
        assert_eq!((now.state, now.index, now.song.as_ref().map(|s| s.id.as_str()), now.volume, now.device.as_deref()), (State::Playing, Some(1), Some("b"), Some(0.4), Some("Desk")));
        e.mirror.playing = false;
        let now = Now::mirrored(&e, true, false);
        assert_eq!((now.state, now.device.as_deref(), now.jam, now.position_now()), (State::Paused, None, true, now.position_ms));
        assert!(!Playback::Jam(Some(e)).plays(true), "paused in the jam");
    }

    /// A guest who joined muted hears nothing here, and still sees the jam's song move.
    #[test]
    fn a_muted_guests_song_moves_with_the_jam() {
        let e = crate::remote::tests::desk();
        assert!(!Now::mirrored(&e, true, false).playing, "its play button shows its own listening");
        assert!(Playback::Jam(Some(e.clone())).plays(false) && Playback::There(e).plays(false));
        assert!(!Playback::Jam(None).plays(true) && !Playback::Here.plays(false) && Playback::Here.plays(true));
    }
}
