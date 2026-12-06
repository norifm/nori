//! What the player shows: this device's playback, or the account's active device while it is another
//! one; the same for every client. The system's media controls show it too, but for
//! another device's playback ([`Playback::shown_to_system`]).

use std::sync::Arc;

use nori_core::destination::Destination;
use nori_core::playlist::PlaylistView;
use nori_core::stage::QueueRows;
use nori_core::Song;
use nori_engine::{MixSpan, State};
use nori_time::Instant;

use crate::remote::Elsewhere;
use crate::session::Handle;

/// Whose playback the player shows.
#[derive(Clone)]
pub enum Playback {
    /// This device's engine.
    Here,
    /// The account's active device while it is another one; the controls reach it.
    There(Elsewhere),
}

impl Playback {
    /// The device shown in place of this device's own playback.
    pub fn mirrored(&self) -> Option<&Elsewhere> {
        match self {
            Playback::There(e) => Some(e),
            Playback::Here => None,
        }
    }

    /// Whether the system's media controls (MPRIS, Now Playing) show it, by the
    /// core's [`Destination::shown_to_system`]: another device's playback is [`Destination::Mirroring`].
    pub fn shown_to_system(&self) -> bool {
        match self {
            Playback::There(e) => Destination::Mirroring { device: e.mirror.name.clone() }.shown_to_system(),
            Playback::Here => true,
        }
    }
}

/// What the player shows playing, read at one moment.
#[derive(Debug, Clone)]
pub struct Now {
    pub state: State,
    /// The play button shows playing: while the music plays.
    pub playing: bool,
    pub song: Option<Song>,
    /// The song's list index.
    pub index: Option<usize>,
    /// Where the song was at `at`; it runs on at `pace` while playing and not buffering, and while a
    /// pause's fade is still heard (`fading_until`).
    pub position_ms: i64,
    pub at: Instant,
    pub fading_until: Option<Instant>,
    pub pace: f32,
    pub mixing: bool,
    /// The mix planned out of this device's song, for its seek bar.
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
}

impl Now {
    /// Where the song is now.
    pub fn position_now(&self) -> i64 {
        let ran = nori_engine::run_ms(self.state, self.buffering, self.at, self.fading_until, Instant::now());
        nori_remote::run_on(self.position_ms, ran, self.pace as f64, self.song.as_ref().map_or(0, |s| s.duration))
    }

    /// Where the mix out sits on the song's seek bar: its start and end, 0 to 1.
    pub fn mix_on_bar(&self) -> Option<(f32, f32)> {
        self.mix_out?.on_bar(self.song.as_ref().map_or(0, |s| s.duration as i64 * 1000))
    }

    /// The device's playback, as this player shows it.
    fn mirrored(e: &Elsewhere) -> Now {
        let m = &e.mirror;
        let row = e.row();
        Now {
            state: match (m.playing, row) {
                (true, _) => State::Playing,
                (false, Some(_)) => State::Paused,
                (false, None) => State::Idle,
            },
            playing: m.playing,
            song: row.map(|r| r.song.clone()),
            index: row.and(m.at).map(|a| a as usize),
            position_ms: e.position_ms(),
            at: Instant::now(),
            fading_until: None,
            pace: m.rate as f32,
            mixing: m.playing && m.mixing,
            mix_out: None,
            buffering: m.playing && m.buffering,
            shuffle: m.shuffle,
            repeat: m.repeat,
            len: m.len,
            volume: e.volume(),
            device: Some(m.name.clone()),
        }
    }

}

/// The queue the player shows.
#[derive(Debug, Clone)]
pub struct QueueShown {
    /// The queue: its order, place and switches. Its `songs` are moved to [`QueueShown::songs`].
    pub view: PlaylistView,
    /// Each song at its list index, shared with the queue shown before while they have not changed.
    pub songs: Arc<[Song]>,
    /// Its rows in play order around the song heard: what has played, that song, what plays next
    /// (`Core::queue_rows`).
    pub rows: QueueRows,
    /// Another device's queue, read only here but for a tap.
    pub mirrored: bool,
}

impl QueueShown {
    /// The list index of the song heard.
    pub fn heard(&self) -> Option<u32> {
        usize::try_from(self.rows.now).ok().and_then(|n| self.rows.order.get(n).copied())
    }

    /// The songs after the one heard, in play order, with their list indexes.
    pub fn upcoming(&self) -> impl Iterator<Item = (u32, &Song)> {
        self.rows.upcoming().iter().filter_map(|&i| Some((i, self.songs.get(i as usize)?)))
    }

    /// A mirrored queue: its rows are its play order already.
    fn mirrored(e: &Elsewhere) -> QueueShown {
        let mut view = e.view();
        let now = e.mirror.at.map_or(-1, |a| a as i32);
        let rows = QueueRows { order: view.order.clone(), reorderable: false, kept: view.order.clone(), now, from: None }.from_songs(|i| view.songs.get(i as usize));
        let songs = std::mem::take(&mut view.songs).into();
        QueueShown { view, songs, rows, mirrored: true }
    }
}

impl Handle {
    /// Whose playback the player shows.
    pub fn playback(&self) -> Playback {
        self.elsewhere().map_or(Playback::Here, Playback::There)
    }

    /// What the player shows playing.
    pub fn now(&self) -> Now {
        self.now_of(&self.playback())
    }

    /// What the player shows playing of `playback`.
    fn now_of(&self, playback: &Playback) -> Now {
        match playback {
            Playback::There(e) => Now::mirrored(e),
            Playback::Here => self.now_here(),
        }
    }

    /// This device's playback.
    fn now_here(&self) -> Now {
        let (repeat, shuffle, len) = self.core.session.playlist(|p| (p.repeat(), p.lit(), p.len() as u32));
        let held = self.remote().is_some_and(|r| r.play_held());
        let (now, id) = self.engine.status_with(|st| {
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
                mix_out: st.mix_out,
                buffering: held || st.buffering,
                shuffle,
                repeat,
                len,
                volume: None,
                device: None,
            };
            (now, st.id.clone())
        });
        Now { song: id.and_then(|id| self.core.session.song(&id)), ..now }
    }

    /// The queue the player shows. `before`, the one read last, shares its songs when they have not
    /// changed since.
    pub fn queue_shown(&self, before: Option<&QueueShown>) -> QueueShown {
        match self.playback() {
            Playback::There(e) => QueueShown::mirrored(&e),
            Playback::Here => {
                let mut view = self.core.session.view(before.map_or(u64::MAX, |q| q.view.list_rev));
                let songs = match before {
                    Some(b) if view.songs.is_empty() && view.len > 0 => b.songs.clone(),
                    _ => std::mem::take(&mut view.songs).into(),
                };
                let rows = self.core.queue_rows(view.len, view.shuffle, self.heard_index(view.index));
                QueueShown { view, songs, rows, mirrored: false }
            }
        }
    }

    /// Whether `shown` is behind the queue: another device's always may be; this device's
    /// once the queue or the song heard moved on.
    pub fn queue_stale(&self, shown: Option<&QueueShown>) -> bool {
        let Some(q) = shown.filter(|q| !q.mirrored && matches!(self.playback(), Playback::Here)) else { return true };
        let (rev, repeat, index) = self.core.session.playlist(|p| (p.rev(), p.repeat(), p.current().map_or(-1, |c| c as i32)));
        q.view.rev != rev || q.view.repeat != repeat || q.view.index != index || q.heard().map_or(-1, |i| i as i32) != self.heard_index(index)
    }

    /// The song heard, which during a mix is not yet the queue's current one (`current`).
    fn heard_index(&self, current: i32) -> i32 {
        self.engine.status_with(|s| s.index).map_or(current, |i| i as i32)
    }
}

/// A key of the system's media controls (a headset, the lock screen, MPRIS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaKey {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

impl Handle {
    /// Media key `key` pressed: the session's own controls, so it reaches what the player shows; a toggle
    /// or a skip does what the core says (`Session::media_button`, a plugin's word).
    fn media_key(&self, key: MediaKey) {
        use nori_core::deciders::Press;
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
        let lines = now.song.as_ref().and_then(|s| self.core.session.now_playing(nori_core::Keyed::key(s))).unwrap_or_else(|| nori_core::deciders::Shown::of(&song));
        let mut shown = nori_mpris::Now {
            playing: now.state == State::Playing,
            loaded: now.state == State::Paused,
            index: now.index,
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
        let q = QueueShown::mirrored(&e);
        let upcoming: Vec<(u32, &str)> = q.upcoming().map(|(i, s)| (i, s.id.as_str())).collect();
        assert_eq!((q.heard(), upcoming), (Some(1), vec![(2, "c")]));
        assert_eq!((q.rows.order.clone(), q.rows.kept.clone(), q.rows.reorderable), (vec![0, 1, 2], vec![0, 1, 2], false));
        e.mirror.at = None;
        let q = QueueShown::mirrored(&e);
        assert_eq!((q.heard(), q.upcoming().count()), (None, 3));
    }

    /// The device's playback as the player shows it: its song, place and volume, paused once it pauses.
    #[test]
    fn a_mirrored_device_plays_as_shown() {
        let mut e = crate::remote::tests::desk();
        let now = Now::mirrored(&e);
        assert_eq!((now.state, now.index, now.song.as_ref().map(|s| s.id.as_str()), now.volume, now.device.as_deref()), (State::Playing, Some(1), Some("b"), Some(0.4), Some("Desk")));
        e.mirror.playing = false;
        let now = Now::mirrored(&e);
        assert_eq!((now.state, now.playing, now.position_now()), (State::Paused, false, now.position_ms));
    }
}
