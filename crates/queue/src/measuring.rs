//! Which songs of the queue are measured, and how much of each: only what somebody reads. AutoMix reads all of it, lyrics
//! in sight the vocal curve they are timed by, volume leveling the loudness of songs without tags.

use std::sync::{Arc, Weak};

use nori_model::{analysable, ItemKey};
use nori_player::playlist::{REPEAT_ALL, REPEAT_OFF, REPEAT_ONE};
use nori_player::transitions::{pick, Skip, WindowSong};

use crate::queue::window_song;
use crate::Session;

/// What is read of a song's measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Loudness,
    Whole,
}

/// Who reads vocal curves.
#[derive(Default)]
pub(crate) struct Voices {
    /// A lyrics view is open: the song playing and those ahead are timed.
    view: bool,
    /// The player is in sight, a tap away from the lyrics of the song playing.
    player: bool,
    /// Songs whose lyrics are shown and wait for their curve.
    waiting: Vec<ItemKey>,
    /// Songs come by only once here: nothing keeps their bytes, so one not measured then never is.
    once: bool,
    measurer: Option<Weak<dyn Measures>>,
}

/// Who measures the queue's songs.
pub trait Measures: Send + Sync {
    /// [`Session::measure`] may have changed though the queue did not.
    fn measure(self: Arc<Self>);
}

/// Lyrics shown that wait for their song's vocal curve ([`Session::voice_wanted`]), until dropped.
pub struct VoiceWanted<'a> {
    session: &'a Session,
    id: ItemKey,
}

impl Drop for VoiceWanted<'_> {
    fn drop(&mut self) {
        let mut voices = self.session.voices.lock();
        if let Some(at) = voices.waiting.iter().position(|id| *id == self.id) {
            voices.waiting.swap_remove(at);
        }
    }
}

/// Upcoming songs (current first) looked at.
const UPCOMING: usize = 8;

impl Session {
    /// `measurer` measures the queue's songs from now on.
    pub fn measured_by(&self, measurer: Weak<dyn Measures>) {
        self.voices.lock().measurer = Some(measurer);
    }

    /// What is read of songs' measurements may have changed: the settings, or what the output lets through.
    pub fn needs_changed(&self) {
        let measurer = self.voices.lock().measurer.as_ref().and_then(Weak::upgrade);
        if let Some(m) = measurer {
            m.measure();
        }
    }

    /// A lyrics view opened or closed.
    pub fn lyrics_viewed(&self, open: bool) {
        self.voices.lock().view = open;
        self.needs_changed();
    }

    /// The player came in sight or left it.
    pub fn player_viewed(&self, shown: bool) {
        self.voices.lock().player = shown;
        self.needs_changed();
    }

    /// Whether no song can be measured after it came: each is then, whoever may read it later.
    pub fn songs_come_once(&self, once: bool) {
        self.voices.lock().once = once;
    }

    /// Song `id`'s lyrics wait for its vocal curve while the answer lives.
    pub fn voice_wanted(&self, id: &ItemKey) -> VoiceWanted<'_> {
        self.voices.lock().waiting.push(id.clone());
        self.needs_changed();
        VoiceWanted { session: self, id: id.clone() }
    }

    /// Whether songs are mixed by their analyses now.
    pub fn automixes(&self) -> bool {
        !self.planner.transitions_off() && self.settings.with_effective(|p| p.auto_mix.on()).unwrap_or(false)
    }

    /// How much of song `id`'s measurement is read as things are; None for nothing, or a song that is not measured.
    pub fn need(&self, id: &ItemKey) -> Option<Need> {
        if !self.planner.measures() || !analysable(&id.id) {
            return None;
        }
        if self.automixes() || self.voice_read(id) {
            return Some(Need::Whole);
        }
        // What a plugin refines the loudness from is the whole analysis.
        self.levels_by_ear(id).then(|| if self.planner.plugins_refine_analysis() { Need::Whole } else { Need::Loudness })
    }

    fn voice_read(&self, id: &ItemKey) -> bool {
        let voices = self.voices.lock();
        if voices.view || voices.once || voices.waiting.contains(id) {
            return true;
        }
        let player = voices.player;
        drop(voices);
        player && self.playlist(|p| p.current().is_some_and(|i| p.ids()[i] == *id))
    }

    /// Whether lyrics on the screen wait for the vocal curve of song `id`.
    pub fn voice_awaited(&self, id: &ItemKey) -> bool {
        let voices = self.voices.lock();
        voices.view || voices.waiting.contains(id)
    }

    /// Whether song `id` is leveled by its measured loudness, or a plugin's sound stage is told it.
    fn levels_by_ear(&self, id: &ItemKey) -> bool {
        // Bit-perfect output plays every song as it is.
        if self.planner.transitions_off() {
            return false;
        }
        if !self.settings.layer().stages.is_empty() {
            return true;
        }
        self.settings.in_effect(|p| p.gain_prefs().mode) != nori_player::gain::GainMode::Off && self.store(|s| crate::queue::untagged(s.song(id).map(|song| &**song)))
    }

    /// Whether `song_id` should be measured as it plays, and its length in ms (0 unknown).
    pub fn wants_analysis(&self, id: &ItemKey) -> Option<u64> {
        let need = self.need(id)?;
        let ms = self.planner.wants_analysis(id)?;
        if need == Need::Loudness {
            let db = self.db.rows(&id.source)?;
            let missing = nori_automix::store::loudness_missing(&db.lock(), &[(&id.id, ms as i64)]);
            return missing.is_ok_and(|m| m == [true]).then_some(ms);
        }
        Some(ms)
    }

    /// The upcoming ids to measure ([`Session::need`]): of the song playing and as many after it as are prepared ahead on
    /// either network, including the next for AutoMix.
    pub fn measure(&self) -> Vec<ItemKey> {
        if !self.planner.measures() {
            return Vec::new();
        }
        let mut songs = self.coming(self.measured_ahead());
        songs.retain(|id| self.need(id).is_some());
        songs
    }

    /// Those of [`Session::measure`] that only their loudness is read of.
    pub fn measure_loudness(&self) -> Vec<ItemKey> {
        let mut songs = self.measure();
        songs.retain(|id| self.need(id) == Some(Need::Loudness));
        songs
    }

    fn measured_ahead(&self) -> usize {
        // AutoMix prepares the next song even at zero (precache_range). This only reads local bytes.
        let mixing = self.automixes();
        let ahead = self.settings.in_effect(|p| p.songs_ahead_wifi.max(p.songs_ahead_mobile).max(i32::from(mixing)) as usize);
        (1 + ahead).min(UPCOMING)
    }

    /// The song playing and the `n - 1` after it.
    fn coming(&self, n: usize) -> Vec<ItemKey> {
        let skip = self.automixes() && self.settings.in_effect(|p| p.skip_explicit);
        self.playlist(|p| {
            let Some(current) = p.current() else { return Vec::new() };
            // Walk at most one lap. Calling next_of for every explicit entry would
            // search the entire shuffle order each time.
            let wrap = skip && p.walk_repeat() == REPEAT_ALL;
            let last = p.play_order().next_back();
            let mut order = p.upcoming().skip(1).chain(p.play_order().take(if wrap { p.len() } else { 0 })).take(p.len() - 1).peekable();
            let first = order.peek().copied();
            let mut songs = Vec::with_capacity(n);
            songs.push(p.ids()[current].clone());
            let playable = order.filter(|&i| !skip || (!wrap && Some(i) == last) || !self.explicit(&p.ids()[i]));
            songs.extend(playable.take(n - 1).map(|i| p.ids()[i].clone()));
            // Like playback, keep the original next entry when every song is skipped.
            if wrap && p.repeat() == REPEAT_ALL && songs.len() == 1 && self.explicit(&songs[0]) {
                if let Some(i) = first {
                    songs.push(p.ids()[i].clone());
                }
            }
            songs
        })
    }

    /// The songs of [`Session::measure`] no mix is made of as the queue stands: played gapless with those around them, or
    /// with nothing after them. AutoMix's beat model has no use for their ends. A song mixed at one end only is not
    /// among them: its tempo and bars are told from both.
    pub fn unmixed(&self) -> Vec<ItemKey> {
        let Some(prefs) = self.settings.transition_prefs() else { return Vec::new() };
        // A plugin may mix any two songs.
        if self.planner.plugins_decide_mixes() {
            return Vec::new();
        }
        let n = self.measured_ahead();
        // One more: whether the last of them mixes into it.
        let songs = self.coming(n + 1);
        let (repeat, shuffling) = self.playlist(|p| (p.repeat(), p.shuffling()));
        // Around the end or into itself, a song meets one that is not among these.
        if repeat == REPEAT_ONE || songs.len() <= n && repeat != REPEAT_OFF {
            return Vec::new();
        }
        let window: Vec<WindowSong> = self.store(|s| songs.iter().map(|id| window_song(s, id)).collect());
        let seqs: Vec<u64> = (0..window.len() as u64).collect();
        let mixes: Vec<bool> = seqs.iter().map(|&at| match pick(&prefs, false, &window, &seqs, at, shuffling) {
            Ok(pick) => !pick.settings.gapless,
            // Known once it is measured.
            Err(skip) => matches!(skip, Skip::Durations(..)),
        }).collect();
        let mixed = |i: usize| mixes[i] || (i > 0 && mixes[i - 1]);
        let mut out: Vec<ItemKey> = (0..songs.len().min(n)).filter(|&i| !mixed(i)).map(|i| songs[i].clone()).collect();
        // The same song may come again and mix there.
        out.retain(|id| !(0..songs.len()).any(|i| songs[i] == *id && mixed(i)));
        out
    }
}

#[cfg(test)]
mod tests {
    use nori_model::Song;
    use nori_settings::settings::{AutoMixMode, StoredPrefs};

    use super::*;
    use crate::playlist::tests::{ids, opened, plain};

    fn tagged(id: &str) -> Song {
        let gain = nori_model::ReplayGain { track_gain: Some(-3.0), ..Default::default() };
        Song { id: id.into(), duration: 200, replay_gain: Some(gain), ..Default::default() }
    }

    /// `prefs`, playing a song without tags, then one with them, then another without.
    fn session(prefs: impl FnOnce(&mut StoredPrefs)) -> (nori_testdir::TempDir, Session) {
        let (dir, s) = opened(|p| {
            (p.auto_mix, p.replay_gain, p.songs_ahead_wifi) = (AutoMixMode::Off, nori_settings::settings::GainMode::Off, 2);
            prefs(p);
        });
        s.register(vec![Song { replay_gain: None, ..tagged("bare") }, tagged("tagged"), Song { replay_gain: None, ..tagged("bare2") }]);
        s.set(ids(&["bare", "tagged", "bare2"]), Some(0), false, None);
        (dir, s)
    }

    fn needs(s: &Session) -> [Option<Need>; 3] {
        ["bare", "tagged", "bare2"].map(|id| s.need(&ItemKey::own(id)))
    }

    const ALL: [Option<Need>; 3] = [Some(Need::Whole); 3];

    #[test]
    fn songs_are_measured_for_whoever_reads_it() {
        use nori_settings::settings::GainMode;
        let (_dir, s) = session(|_| ());
        assert_eq!(needs(&s), [None; 3], "nobody reads anything");
        assert!(s.measure().is_empty());

        // Lyrics: in sight, about to be, or shown elsewhere and waiting.
        s.lyrics_viewed(true);
        assert_eq!((needs(&s), plain(s.measure())), (ALL, vec!["bare".into(), "tagged".into(), "bare2".into()]));
        s.lyrics_viewed(false);
        s.player_viewed(true);
        assert_eq!(needs(&s), [Some(Need::Whole), None, None], "the song playing, for lyrics a tap away");
        s.player_viewed(false);
        let twice = [s.voice_wanted(&ItemKey::own("tagged")), s.voice_wanted(&ItemKey::own("tagged"))];
        assert_eq!(needs(&s), [None, Some(Need::Whole), None]);
        let [first, second] = twice;
        drop(first);
        assert_eq!(needs(&s), [None, Some(Need::Whole), None], "the other still waits");
        drop(second);
        assert_eq!(needs(&s), [None; 3]);

        let level = |mode| s.settings.change(|p| StoredPrefs { replay_gain: mode, ..p.clone() });
        level(GainMode::Auto);
        assert_eq!(needs(&s), [Some(Need::Loudness), None, Some(Need::Loudness)], "leveling reads how loud songs without tags are");
        assert_eq!(plain(s.measure()), ["bare", "bare2"]);
        assert_eq!(s.measure(), s.measure_loudness());
        s.planner.transition_setup(true);
        assert_eq!(needs(&s), [None; 3], "bit-perfect output levels nothing");

        s.settings.change(|p| StoredPrefs { auto_mix: AutoMixMode::Dj, ..p.clone() });
        assert_eq!(needs(&s), [None; 3], "nor does it mix");
        s.planner.transition_setup(false);
        assert_eq!(needs(&s), ALL);
        assert!(s.measure_loudness().is_empty());
        level(GainMode::Off);
        assert_eq!(needs(&s), ALL, "AutoMix alone reads all of every song");
        s.planner.set_measures(false);
        assert_eq!(needs(&s), [None; 3], "a profile that measures nothing");
    }

    #[test]
    fn a_change_of_readers_is_told_to_the_measurer() {
        #[derive(Default)]
        struct Told(std::sync::atomic::AtomicU32);
        impl Measures for Told {
            fn measure(self: Arc<Self>) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let (_dir, s) = session(|_| ());
        let told = Arc::new(Told::default());
        let weak: Weak<dyn Measures> = Arc::downgrade(&(told.clone() as Arc<dyn Measures>));
        s.measured_by(weak);
        s.lyrics_viewed(true);
        s.player_viewed(true);
        let _waits = s.voice_wanted(&ItemKey::own("bare"));
        s.needs_changed();
        assert_eq!(told.0.load(std::sync::atomic::Ordering::Relaxed), 4);
    }

    #[test]
    fn where_songs_come_once_each_is_measured() {
        let (_dir, s) = session(|_| ());
        s.songs_come_once(true);
        assert_eq!(needs(&s), ALL);
    }

    /// Songs a mix has no part in are told apart, as the queue, its order and the settings are.
    #[test]
    fn songs_no_mix_is_made_of() {
        let (_dir, s) = session(|p| (p.auto_mix, p.crossfade_keep_albums, p.songs_ahead_wifi) = (AutoMixMode::Dj, true, 1));
        let on = |id: &str, album: &str, track| Song { album_id: Some(album.into()), track, ..tagged(id) };
        s.register(vec![on("a1", "a", 1), on("a2", "a", 2), on("a3", "a", 3), on("a4", "a", 4), on("b1", "b", 1)]);
        let play = |songs: &[&str], at, shuffle| s.set(ids(songs), Some(at), shuffle, None);
        let unmixed = || plain(s.unmixed());

        play(&["a1", "a2", "a3", "a4", "b1"], 0, false);
        assert_eq!(unmixed(), ["a1", "a2"], "an album played gapless");
        play(&["a1", "a2", "b1"], 0, false);
        assert_eq!(unmixed(), ["a1"], "the second mixes into another album");
        play(&["b1", "a1", "a2", "a3"], 0, false);
        assert!(unmixed().is_empty(), "the first mixes into the second");
        play(&["a2", "a1", "b1"], 0, false);
        assert!(unmixed().is_empty(), "back on the album is no album order");
        play(&["b1", "a1"], 1, false);
        assert_eq!(unmixed(), ["a1"], "nothing follows the last song");

        // What is changed later makes them wanted.
        s.repeat(REPEAT_ALL);
        assert!(unmixed().is_empty(), "around to the first");
        s.repeat(REPEAT_ONE);
        assert!(unmixed().is_empty(), "into itself");
        s.repeat(REPEAT_OFF);
        assert_eq!(unmixed(), ["a1"]);
        play(&["a1", "a2", "a3", "a4", "b1"], 0, true);
        assert!(unmixed().is_empty(), "shuffled, an album is mixed too");
        play(&["a1", "a2", "a3", "a4", "b1"], 0, false);
        s.move_range(4, 5, 1);
        assert!(unmixed().is_empty(), "another album's song moved between");
        play(&["a1", "a2", "a3", "a4", "b1"], 0, false);
        s.settings.change(|p| StoredPrefs { crossfade_keep_albums: false, ..p.clone() });
        assert!(unmixed().is_empty(), "albums are not kept gapless");
    }
}
