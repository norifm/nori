use crate::key::ItemKey;
use crate::types::{AutoMixSettings, MixStyle};

/// A song in the planner's window.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowSong {
    pub id: ItemKey,
    /// For the log only.
    pub title: String,
    pub duration_ms: i64,
    /// The album, as its source tells it apart.
    pub album_id: Option<ItemKey>,
    pub disc: i32,
    pub track: i32,
    /// Server BPM tag, 0 when none.
    pub tag_bpm: f32,
    /// A radio stream: never mixed.
    pub radio: bool,
}

/// The user's transition settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionPrefs {
    pub auto_mix: bool,
    /// Plain crossfade length with AutoMix off; 0 for none.
    pub crossfade_s: i32,
    pub auto_mix_max_s: i32,
    pub beat_match: bool,
    pub max_tempo_change_pct: f32,
    pub bass_swap: bool,
    pub filter_effects: bool,
    pub keep_pitch: bool,
    pub keep_albums: bool,
    /// ReplayGain is on, so AutoMix does not match loudness.
    pub replay_gain: bool,
    pub style: MixStyle,
}

impl TransitionPrefs {
    /// The planner's settings by the user's, for songs of which nothing is known.
    pub fn mix(&self) -> AutoMixSettings {
        let m = self.auto_mix;
        AutoMixSettings {
            max_transition_s: (if m { self.auto_mix_max_s } else { self.crossfade_s }) as f32,
            beat_match: m && self.beat_match,
            max_tempo_change_pct: self.max_tempo_change_pct,
            bass_swap: m && self.bass_swap,
            filter_effects: m && self.filter_effects,
            keep_pitch: self.keep_pitch,
            gapless: false,
            match_loudness: m && !self.replay_gain,
            out_tag_bpm: 0.0,
            in_tag_bpm: 0.0,
            style: self.style,
            previous: None,
            part_singers: false,
        }
    }
}
