//! Queue and transport rules the platform asks for (`nori_player::queue`, `nori_player::transport`):
//! prefetch and analysis targets, playback errors, the buttons, the sleep timer and service timings.
//! Settings are read here, not passed in.

use nori_player::queue::{self as q, ErrorRun};
use nori_player::transport as t;

use crate::Session;
use nori_model::ItemKey;

// Public so the uniffi scaffolding can name them.
pub use nori_model::model::PlaybackError;
pub use nori_player::queue::OnError;

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum OnError {
    GiveUpOffload,
    Bridge,
    Wait,
    Skip,
    Stop,
}

/// What the next button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum NextAction {
    Skip,
    /// Nothing next yet: remember the press until the queue refill lands.
    FillThenSkip,
}

/// Playback state the rules keep between calls.
#[derive(Default)]
pub(crate) struct Controls {
    errors: ErrorRun,
    /// The last playback error, until music plays again.
    last_error: Option<PlaybackError>,
    /// A song would not play from its source since the offline index was last checked: the index may name
    /// songs the server no longer has.
    index_doubted: bool,
    pub(crate) sleep: crate::sleep::Sleep,
}

impl Controls {
    fn played(&mut self) {
        self.errors.played();
        self.last_error = None;
    }
}

/// Upcoming songs (current first) the prefetch and analysis look at.
const UPCOMING: usize = 8;

impl Session {
    /// The upcoming ids to prefetch on this network (`nori_player::queue::precache_range`).
    pub fn precache(&self, metered: bool) -> Vec<ItemKey> {
        let (count, mixing) = self.settings.in_effect(|p| {
            (q::precache_count(metered, p.songs_ahead_wifi, p.songs_ahead_mobile), q::mixing(self.planner.transitions_off(), p.crossfade_sec, p.auto_mix.on()))
        });
        self.playlist(|p| {
            let Some((first, last)) = q::precache_range(count, mixing, p.shuffling()) else { return Vec::new() };
            p.upcoming().take(UPCOMING).skip(first).take(last + 1 - first).map(|i| p.ids()[i].clone()).collect()
        })
    }

    /// The prefetchable ids of `ids` ([`Session::precache`]'s output) that are not already being
    /// downloaded; a download would otherwise be cached twice.
    pub fn precache_list(&self, ids: Vec<ItemKey>, downloading: impl Fn(&ItemKey) -> bool) -> Vec<ItemKey> {
        let mut ids = self.fetchable(ids);
        ids.retain(|id| !downloading(id));
        ids
    }

    /// The upcoming analysable ids to analyse, for AutoMix and the lyrics' timing: the song playing and
    /// as many after it as are prepared ahead on either network, including the next for AutoMix;
    /// empty when the profile measures nothing.
    pub fn measure(&self) -> Vec<ItemKey> {
        // AutoMix prepares the next song even at zero (precache_range). This only reads local bytes.
        let (ahead, skip) = self.settings.in_effect(|p| {
            let mixing = p.auto_mix.on() && !self.planner.transitions_off();
            (p.songs_ahead_wifi.max(p.songs_ahead_mobile).max(i32::from(mixing)) as usize, mixing && p.skip_explicit)
        });
        if !self.planner.measures() { return Vec::new(); }
        let n = (1 + ahead).min(UPCOMING);
        self.playlist(|p| {
            let Some(current) = p.current() else { return Vec::new() };
            // Walk at most one lap. Calling next_of for every explicit entry would
            // search the entire shuffle order each time.
            let wrap = skip && p.walk_repeat() == nori_player::playlist::REPEAT_ALL;
            let last = p.play_order().next_back();
            let mut order = p.upcoming().skip(1).chain(p.play_order().take(if wrap { p.len() } else { 0 })).take(p.len() - 1).peekable();
            let first = order.peek().copied();
            let mut songs = Vec::with_capacity(n);
            songs.push(p.ids()[current].clone());
            let playable = order.filter(|&i| !skip || (!wrap && Some(i) == last) || !self.explicit(&p.ids()[i]));
            songs.extend(playable.take(n - 1).map(|i| p.ids()[i].clone()));
            // Like playback, keep the original next entry when every song is skipped.
            if wrap && p.repeat() == nori_player::playlist::REPEAT_ALL && songs.len() == 1 && self.explicit(&songs[0]) {
                if let Some(i) = first {
                    songs.push(p.ids()[i].clone());
                }
            }
            songs.retain(|id| crate::queue::analysable(&id.id));
            songs
        })
    }

    /// A song failed to play: what to do (`nori_player::queue::on_error`). `bridge_ready`: the platform
    /// can hand a network failure to the offline bridge.
    pub fn error(&self, kind: PlaybackError, offload_refused: bool, bridge_ready: bool) -> OnError {
        // An unavailable stream is skipped here alone. Advancing locally would try songs
        // the host hasn't reached or shared yet, or replace the jam with offline playback.
        let (guest, has_next) = {
            let q = self.queue.lock();
            (q.follows_jam(), q.list.next().is_some())
        };
        let bridge = !guest && bridge_ready && self.settings.in_effect(|p| p.bridge_offline);
        let mut c = self.controls.lock();
        c.last_error = Some(kind);
        c.index_doubted |= matches!(kind, PlaybackError::Source | PlaybackError::MissingFile);
        c.errors.failed(kind, offload_refused, bridge, !guest && has_next)
    }

    /// The offline bridge took a network failure over: ends the error run.
    pub fn bridged(&self) {
        self.controls.lock().played();
    }

    /// Whether a song failed from its source since this was last asked, so the index is checked at once.
    pub fn index_doubted(&self) -> bool {
        std::mem::take(&mut self.controls.lock().index_doubted)
    }


}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// The last playback error until music plays again, so a player that stopped after an error run can
    /// say why.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "queue_last_error"))]
    pub fn last_error(&self) -> Option<PlaybackError> {
        self.controls.lock().last_error
    }

    /// The offline bridge could not take a network failure: whether to skip it.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "queue_bridge_failed"))]
    pub fn bridge_failed(&self) -> bool {
        let has_next = {
            let q = self.queue.lock();
            !q.follows_jam() && q.list.next().is_some()
        };
        self.controls.lock().errors.bridge_failed(has_next)
    }

    /// Music is actually playing: ends the error run. A new song alone does not, since an error's skip is one.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "queue_playing"))]
    pub fn playing(&self) {
        self.controls.lock().played();
    }

    /// Everything a new song asks of the platform. Stateful steps (refill fetch, sleep countdown) are
    /// taken here, so ask once per song and never on a repeat-one loop.
    pub fn song_arrived(&self) -> SongSteps {
        let on = self.settings.in_effect(|p| p.bridge_offline);
        let (bridging, parked, left) = self.playlist(|p| (p.bridging(), p.next_is_parked(), p.left_bridge()));
        SongSteps {
            save_after_ms: queue_keep(QueueMoment::Song).save_after_ms,
            fill: self.autofill_start(),
            arrange: self.arranges(),
            bridge: bridge_step(on, bridging, parked, left),
            precache_after_ms: t::PRECACHE_AFTER_MS,
            pause_at_end: self.sleep_song_changed(),
        }
    }


    /// Whether previous restarts the current song.
    pub fn queue_previous_restarts(&self, position_ms: i64, has_previous: bool) -> bool {
        q::previous_restarts(position_ms, has_previous, false)
    }
}

impl Session {
    /// Upcoming queue entries whose lyrics are warmed on this network, as many as the songs prepared
    /// ahead; provider tracks have no work.
    pub fn lyrics_ahead(&self, metered: bool) -> Vec<(u64, ItemKey)> {
        let count = self.settings.in_effect(|p| q::precache_count(metered, p.songs_ahead_wifi, p.songs_ahead_mobile));
        self.playlist(|p| {
            let repeat = p.walk_repeat();
            std::iter::successors(p.next(), |&i| p.next_of(i, repeat))
                .take_while(|&i| Some(i) != p.current())
                .take(count)
                .filter(|&i| !nori_model::model::is_provider_id(&p.ids()[i].id))
                .map(|i| (p.seqs()[i], p.ids()[i].clone()))
                .collect()
        })
    }
}

/// The repeat modes, in media3's numbering.
pub use nori_player::playlist::{REPEAT_ALL, REPEAT_OFF, REPEAT_ONE};

/// The repeat mode after a press of the button (media3 numbering: off 0, one 1, all 2).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_next_repeat(mode: u8) -> u8 {
    q::next_repeat(mode)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn next_action(has_next: bool) -> NextAction {
    if has_next {
        NextAction::Skip
    } else {
        NextAction::FillThenSkip
    }
}

/// Whether a user skip starts playback (the player's own skips keep it paused).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn skip_plays(play_when_ready: bool) -> bool {
    !play_when_ready
}

/// Delays for the playback service's chores, shared by every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaybackTimings {
    pub precache_after_ms: i64,
    pub measure_after_edit_ms: i64,
    pub measure_after_settings_ms: i64,
    pub save_after_ms: i64,
    pub fade_tick_ms: i64,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playback_timings() -> PlaybackTimings {
    PlaybackTimings {
        precache_after_ms: t::PRECACHE_AFTER_MS,
        measure_after_edit_ms: t::MEASURE_AFTER_EDIT_MS,
        measure_after_settings_ms: t::MEASURE_AFTER_SETTINGS_MS,
        save_after_ms: t::SAVE_AFTER_MS,
        fade_tick_ms: t::FADE_TICK_MS,
    }
}

/// A moment at which the queue is saved or pushed to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum QueueMoment {
    /// A new song (not a repeat-one loop).
    Song,
    Edited,
    /// Paused by the user (not a stall).
    Paused,
    Closing,
}

/// Save the queue after `save_after_ms` (0: now; the timer restarts on the next moment), and whether to
/// push it to the server (`Client::playlist_push`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueKeep {
    pub save_after_ms: i64,
    pub push: bool,
}

/// Songs and edits save later (bursts save once); a pause saves and pushes now; closing saves now.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_keep(moment: QueueMoment) -> QueueKeep {
    match moment {
        QueueMoment::Song | QueueMoment::Edited => QueueKeep { save_after_ms: t::SAVE_AFTER_MS, push: false },
        QueueMoment::Paused => QueueKeep { save_after_ms: 0, push: true },
        QueueMoment::Closing => QueueKeep { save_after_ms: 0, push: false },
    }
}

/// What the offline bridge does as a song arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum BridgeStep {
    /// The bridge setting is off.
    Off,
    /// Not bridging: stop watching the network.
    Idle,
    /// Bridging, with bridge songs left before the parked one: they go if the server is back
    /// (`Client::bridge_ahead`).
    Bridging,
    /// The parked song is next: resume the queue if online, else add downloads (`Core::bridge_parked`).
    Parked,
    /// The user skipped out of the bridge to a song of their own: the bridge's songs go if online
    /// (`Client::bridge_left`).
    Left,
}

fn bridge_step(on: bool, bridging: bool, next_is_parked: bool, left: bool) -> BridgeStep {
    match (on, bridging, next_is_parked, left) {
        (false, ..) => BridgeStep::Off,
        (true, false, ..) => BridgeStep::Idle,
        (true, true, _, true) => BridgeStep::Left,
        (true, true, false, false) => BridgeStep::Bridging,
        (true, true, true, false) => BridgeStep::Parked,
    }
}

/// Everything a new song asks of the platform. Stateful steps (refill fetch, sleep countdown) are taken
/// here, so ask once per song and never on a repeat-one loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SongSteps {
    pub save_after_ms: i64,
    /// Fetch songs for the queue's end now (`Client::autofill`, then `autofill_arrived`).
    pub fill: bool,
    /// Songs ahead in a shuffled queue wait to be arranged (`Session::arrange`), off the platform's own thread.
    pub arrange: bool,
    pub bridge: BridgeStep,
    /// Prefetch upcoming songs after this delay (`Client::precache_targets`); nori-engine clients skip it.
    pub precache_after_ms: i64,
    /// The sleep timer's last song: pause at its end.
    pub pause_at_end: bool,
}

/// The volume step for slider `fraction` on an output with steps 0..=`max`, rounded half to even like
/// Kotlin's `round`; None without steps. Twin of `PlayerViewModel.setVolumeFraction`.
pub fn volume_step(fraction: f32, max: i32) -> Option<i32> {
    (max > 0).then(|| ((fraction.clamp(0.0, 1.0) * max as f32).round_ties_even() as i32).clamp(0, max))
}

/// The slider fraction for `step` of 0..=`max`; 0 without steps. Twin of `PlayerViewModel.volumeFraction`.
pub fn volume_fraction(step: i32, max: i32) -> f32 {
    if max > 0 { step as f32 / max as f32 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playlist::tests::{ids, plain, session};

    #[test]
    fn a_song_failing_from_its_source_puts_the_index_in_doubt() {
        let s = session(&["d1", "d2"], 0);
        for (kind, doubted) in [(PlaybackError::Network, false), (PlaybackError::Audio, false), (PlaybackError::Source, true), (PlaybackError::MissingFile, true)] {
            s.error(kind, false, false);
            assert_eq!(s.index_doubted(), doubted, "{kind:?}");
            assert!(!s.index_doubted(), "asked once: {kind:?}");
        }
    }

    #[test]
    fn precache_choice() {
        let s = session(&["pc1", "pc2", "pc3", "pc4", "ext-5"], 0);
        // Three ahead on Wi-Fi, one on metered; the player buffers the next song itself.
        assert_eq!(plain(s.precache(false)), ["pc3", "pc4"], "never a provider's");
        assert!(s.precache(true).is_empty());
        assert_eq!(plain(s.measure()), ["pc1", "pc2", "pc3", "pc4"], "AutoMix off too: the current song and the songs prepared ahead");
        s.planner.set_measures(false);
        assert!(s.measure().is_empty(), "a profile that measures nothing");

        // Precache list skips downloads and providers.
        let s = Session::default();
        assert_eq!(plain(s.precache_list(ids(&["1", "2", "ext-3", "4"]), |id| id.id == "2")), ["1", "4"]);
        assert_eq!(plain(s.precache_list(ids(&["1", "2"]), |_| false)), ["1", "2"]);
    }

    #[test]
    fn automix_measures_the_next_song_even_without_extra_prefetch() {
        let (_dir, s) = crate::playlist::tests::opened(|p| {
            p.songs_ahead_wifi = 0;
            p.songs_ahead_mobile = 0;
            p.auto_mix = nori_settings::settings::AutoMixMode::Smooth;
        });
        s.set(ids(&["playing", "ext-next", "ext-later"]), Some(0), false, None);
        assert_eq!(plain(s.measure()), ["playing", "ext-next"]);
    }

    #[test]
    fn automix_measures_past_skipped_entries() {
        use nori_model::{ExplicitStatus, Song};
        let (_dir, s) = crate::playlist::tests::opened(|p| {
            p.auto_mix = nori_settings::settings::AutoMixMode::Dj;
            p.skip_explicit = true;
            p.songs_ahead_wifi = 2;
            p.songs_ahead_mobile = 0;
        });
        let explicit = |id: &str| Song { explicit_status: ExplicitStatus::Explicit, ..Song::only_id(id.into()) };
        s.register(vec![explicit("playing"), explicit("skipped"), explicit("last")]);
        s.set(ids(&["playing", "next", "last"]), Some(0), false, None);
        let before = s.measure();
        s.set(ids(&["playing", "skipped", "next", "last"]), Some(0), false, None);
        assert_eq!(s.measure(), before, "the current song stays and the last explicit song has no successor");
        assert_eq!(plain(before), ["playing", "next", "last"]);

        s.repeat(nori_player::playlist::REPEAT_ONE);
        assert_eq!(plain(s.measure()), ["playing", "next"], "manual skips under repeat one can pass the last explicit entry");
        s.repeat(nori_player::playlist::REPEAT_ALL);
        assert_eq!(plain(s.measure()), ["playing", "next"], "an explicit final entry can now be skipped");
        s.set_shuffled(ids(&["playing", "next", "skipped"]), vec![1, 0, 2], Some(0), None);
        assert_eq!(plain(s.measure()), ["playing", "next"], "the playable song is across the wrap");
        s.set(ids(&["playing", "skipped"]), Some(0), false, None);
        assert_eq!(plain(s.measure()), ["playing", "skipped"], "playback falls back to the original next entry when all are explicit");
    }

    #[test]
    fn songs_ahead_follow_the_network_setting() {
        let queue = ["sa1", "sa2", "sa3", "ext-sa4", "sa5", "sa6", "sa7"];
        // (Wi-Fi, mobile data, metered): audio fetched past the next song, lyrics warmed.
        for (wifi, mobile, metered, audio, lyrics) in [
            (3, 1, false, &["sa3", "ext-sa4"][..], &["sa2", "sa3"][..]),
            (3, 1, true, &[], &["sa2"]),
            (5, 2, false, &["sa3", "ext-sa4", "sa5", "sa6"], &["sa2", "sa3", "sa5", "sa6"]),
            (5, 2, true, &["sa3"], &["sa2", "sa3"]),
        ] {
            let (_dir, s) = crate::playlist::tests::opened(|p| (p.songs_ahead_wifi, p.songs_ahead_mobile) = (wifi, mobile));
            s.set(ids(&queue), Some(0), false, None);
            assert_eq!(plain(s.precache(metered)), audio, "{wifi}/{mobile} metered {metered}");
            let warmed: Vec<String> = s.lyrics_ahead(metered).into_iter().map(|(_, id)| id.id).collect();
            assert_eq!(warmed, lyrics, "{wifi}/{mobile} metered {metered}");
        }
        // Repeat-all wraps to the start but never warms the playing song.
        let (_dir, s) = crate::playlist::tests::opened(|p| p.songs_ahead_wifi = 5);
        s.set(vec![ItemKey::own("r1"), ItemKey::own("r2"), ItemKey::own("r3")], Some(1), false, None);
        s.repeat(REPEAT_ALL);
        assert_eq!(s.lyrics_ahead(false).into_iter().map(|(_, id)| id.id).collect::<Vec<_>>(), ["r3", "r1"]);
    }

    #[test]
    fn only_the_host_advances_a_jam_when_a_stream_fails() {
        use nori_model::{OriginKind, PageOrigin};
        let (_dir, s) = crate::playlist::tests::opened(|p| p.bridge_offline = true);
        let songs = ids(&["one", "two", "two", "ext-three"]);
        s.set(songs.clone(), Some(0), false, Some(PageOrigin::new(OriginKind::Jam, "")));
        assert_eq!(s.error(PlaybackError::Source, false, true), OnError::Stop);
        assert_eq!(s.error(PlaybackError::Network, false, true), OnError::Wait);
        assert!(!s.bridge_failed());
        // The same songs in a personal queue still follow the listener's error and offline settings.
        s.set(songs, Some(0), false, None);
        assert_eq!(s.error(PlaybackError::Source, false, true), OnError::Skip);
        assert_eq!(s.error(PlaybackError::Network, false, true), OnError::Bridge);
        assert!(s.bridge_failed());
    }

    #[test]
    fn counting() {
        // The skip an error makes is no success: an unplayable queue stops.
        for skips_move in [true, false] {
            let s = session(&["er1", "er2", "er3", "er4", "er5"], 0);
            s.playing();
            for i in 1..=3 {
                assert_eq!(s.error(PlaybackError::Other, false, true), OnError::Skip, "skips move: {skips_move}");
                if skips_move {
                    s.moved_to(i);
                }
            }
            assert_eq!(s.error(PlaybackError::Other, false, true), OnError::Stop, "skips move: {skips_move}");
            assert_eq!(s.last_error(), Some(PlaybackError::Other));
            s.playing();
            assert_eq!(s.last_error(), None);
        }
        let s = session(&["er1", "er2"], 0);
        s.playing();
        assert_eq!(s.error(PlaybackError::Network, false, true), OnError::Wait, "bridge off by default: waits on the song");
        s.moved_to(1);
        assert_eq!(s.error(PlaybackError::Other, false, true), OnError::Stop, "nothing after the last song");
        assert!(!s.bridge_failed());
        s.playing();

        // The sleep timer counts songs as they arrive.
        let s = session(&["sa1", "sa2"], 0);
        s.sleep_pick(nori_library::menus::SleepChoice { minutes: 0, end_of_track: false, songs: 3 }, 0);
        let steps = s.song_arrived();
        assert_eq!((steps.save_after_ms, steps.bridge, steps.pause_at_end), (t::SAVE_AFTER_MS, BridgeStep::Off, false));
        assert!(s.song_arrived().pause_at_end, "the third song is the last");
        assert!(!s.song_arrived().pause_at_end);
    }

}
