//! Shared value types: equalizer bands, AutoMix track analysis, settings and transition plans
//! (exposed to Kotlin through uniffi `remote` records).

use crate::prelude::*;

/// Audio file facts read from the file or stream actually kept or played.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileQuality {
    pub suffix: String,
    pub content_type: String,
    pub bit_rate: u32,
    pub size: u64,
    pub sampling_rate: u32,
    pub bit_depth: u32,
    pub channel_count: u32,
}

/// Ordinals are the wire format read by `dsp.rs`: only append.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EqKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
    /// Shelves whose `q` is the RBJ slope S (1: steepest without ripple).
    LowShelfSlope,
    HighShelfSlope,
}

impl EqKind {
    /// Whether a band's gain matters for this kind (shelves and peaks; pass filters have none).
    pub fn uses_gain(self) -> bool {
        matches!(self, EqKind::Peaking | EqKind::LowShelf | EqKind::HighShelf | EqKind::LowShelfSlope | EqKind::HighShelfSlope)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EqBand {
    pub kind: EqKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

/// A built-in equalizer curve.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PresetKind {
    #[default]
    Flat,
    BassBoost,
    BassCut,
    TrebleBoost,
    TrebleCut,
    VocalBoost,
    Loudness,
    SmallSpeakers,
}

/// A built-in curve from `dsp::eq_presets`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NamedPreset {
    pub kind: PresetKind,
    pub preamp_db: f32,
    pub bands: Vec<EqBand>,
}

/// One bar at an end of a song. Levels are dB against the whole song's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BarProfile {
    /// Where it starts, ms from the file's start.
    pub start_ms: i64,
    pub level_db: f32,
    /// The lows' level (the kick and bass), against the song's lows.
    pub low_db: f32,
    /// How clearly a beat pulses through it: 0 for none (a pad, a held chord), 1 for drums on every beat.
    pub pulse: f32,
    /// Its share that is sung, 0..1.
    pub voice: f32,
    /// How much the music changes as the bar starts, 0..1: the four bars after it against the four before, in chords,
    /// level, lows, beat and singing. A section starts where it peaks.
    pub change: f32,
    /// How closely the next bar, and the bars 4 and 8 on, sound like this one, beat by beat, 0..1 (LoopMaker's chunk
    /// match: harmony, timbre and level): a loop of 4 or 8 bars from here goes round as the song would go on, and bars
    /// alike from one to the next go round whatever their length. None where there is no such bar at this end.
    pub repeat1: Option<f32>,
    pub repeat4: Option<f32>,
    pub repeat8: Option<f32>,
    /// Stable local harmony. 0 unknown, 1..12 major, 13..24 minor,
    /// 25..36 dominant seventh, each in chromatic order from C.
    pub chord: u8,
    /// A distinctive four-bar phrase here also occurs elsewhere in the song.
    pub reprise: bool,
}

/// The first or last 200 ms of a recording. Level in dBFS, eight bands in dB from 30 Hz
/// to 9.6 kHz and a unit vector of the twelve pitch classes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edge {
    pub db: f32,
    pub bands: Vec<f32>,
    pub chroma: Vec<f32>,
    /// Up to a minute from this end in playback order, half dB below
    /// full scale per 200 ms. Empty on rows measured before version 34.
    pub levels: Vec<u8>,
    /// Bass power as a percentage of the total near each level
    /// measurement. A silent mono window uses u8::MAX.
    /// Empty for older analyses.
    pub bass_percent: Vec<u8>,
    /// AutoMix display envelope, one byte per 20 ms. Empty on older measurements.
    pub waveform: Vec<u8>,
    /// The levels of its middle, where voices and instruments are, and of its highs, each as `levels`: a song sticks out of
    /// another in one of them long before it is the louder one. Empty for older analyses.
    pub mids: Vec<u8>,
    pub highs: Vec<u8>,
    /// The levels of its drums, its bass, its instruments and its singers, one behind the other, each as `levels`. Empty
    /// until the beat model has listened to this end.
    pub parts: Vec<u8>,
    /// How strongly each of the twelve notes sounds over the music's first or last [`Edge::HARMONY_MS`], a unit vector
    /// from C. Empty for older analyses.
    pub harmony: Vec<f32>,
    /// How far the song is tuned off A = 440 Hz, semitones; 0 where its notes do not say, and for older analyses.
    pub tuning: f32,
}

impl Edge {
    pub const LEVEL_MS: i64 = 200;
    pub const WAVE_MS: i64 = 20;
    pub const WAVE_PER_LEVEL: usize = (Self::LEVEL_MS / Self::WAVE_MS) as usize;
    pub const HARMONY_MS: i64 = 24_000;
    pub const LEVELS: usize = (60_000 / Self::LEVEL_MS) as usize;

    /// The levels of one of its [`Edge::parts`]; empty where nobody has listened for them.
    pub fn part(&self, part: usize) -> &[u8] {
        let n = self.parts.len() / 4;
        &self.parts[part * n..(part + 1) * n]
    }
}

/// A lead vocal in song time, with an exclusive end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VocalSpan {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// AutoMix analysis of one track (a `track_analysis` row). Times are ms from the file's start. Beat `n`
/// is at `beat_offset_ms + n * 60000 / bpm`; beats with `n % beats_per_bar == downbeat_phase` start a bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackAnalysis {
    pub song_id: String,
    /// Measurement format. Older compatible rows can lack optional features.
    pub analysis_version: i32,
    /// Analysed length; a different length means a different file under the same id.
    pub duration_ms: i64,
    /// 0 when no tempo was found.
    pub bpm: f64,
    /// 0..1; below ~0.5 the grid is not used for beat matching.
    pub bpm_confidence: f32,
    /// The first beat of the grid, 0 <= offset < one beat.
    pub beat_offset_ms: f64,
    /// 0..1: how well one constant grid fits (the lower of beat spread, 14 ms to pass, and tempo drift
    /// between halves, 1.2 %).
    pub stability: f32,
    /// 0..beats_per_bar-1: which grid beats start a bar.
    pub downbeat_phase: i32,
    pub downbeat_confidence: f32,
    /// Two, three or four beats per bar. Older rows with no meter default to four.
    pub beats_per_bar: i32,
    /// Integrated loudness of the mono downmix, BS.1770 K-weighting and gating. -70 for silence.
    pub lufs: f32,
    /// Camelot code: 1..12 = 1A..12A (minor), 13..24 = 1B..12B (major), 0 = unknown.
    pub key: i32,
    pub key_confidence: f32,
    /// First rise above and last fall below -55 dBFS.
    pub silence_start_ms: i64,
    pub silence_end_ms: i64,
    /// MixRamp points: first rise above and last fall below 17 dB under the track's loudness.
    pub mixramp_start_ms: i64,
    pub mixramp_end_ms: i64,
    /// Phrase-aligned cues (multiples of 8 bars from the first downbeat, preferring energy jumps).
    /// `intro_end_ms == silence_start_ms`: the track starts at full energy.
    pub intro_end_ms: i64,
    pub outro_start_ms: i64,
    /// Spectral centroid (Hz) over the outro and intro; 0 unknown.
    pub outro_centroid: f32,
    pub intro_centroid: f32,
    /// Beat grids of only the last and first `automix::GRID_WINDOW_S` seconds, where mixes happen (live
    /// tempo drifts over a whole song but not over half a minute). 0 unknown.
    pub outro_bpm: f64,
    pub outro_bpm_confidence: f32,
    pub outro_beat_offset_ms: f64,
    pub outro_stability: f32,
    pub outro_downbeat_phase: i32,
    pub intro_bpm: f64,
    pub intro_bpm_confidence: f32,
    pub intro_beat_offset_ms: f64,
    pub intro_stability: f32,
    pub intro_downbeat_phase: i32,
    /// The drop: first four-bar line where level, lows and chords reach the song's body. 0 when the song starts
    /// full or has no grid.
    pub drop_ms: i64,
    /// Where the ending stops being worth playing (a closing breakdown in the last 24 s, or the silence
    /// before a short hidden track). 0: play to the end.
    pub exit_ms: i64,
    /// The last silence of 6 s or more inside the music; 0 when none.
    pub gap_ms: i64,
    pub gap_end_ms: i64,
    /// Where the music stops cold, in its last half minute: its last loud moment before it falls silent at once, a
    /// short ring aside. 0 when it fades out.
    pub stop_ms: i64,
    /// Tonal energy of the drop's run-up (most chordal four bars) relative to the body, dB; a drum
    /// intro reads far below 0.
    pub drop_runup_tonal_db: f32,
    /// Per-end metre when measured separately; 0 means `beats_per_bar`.
    pub intro_beats_per_bar: i32,
    pub outro_beats_per_bar: i32,
    /// Grid source per end: `automix::beats::GRID_CLASSICAL`, `GRID_CHECKED` (classical, kept after the
    /// model was unsure) or `GRID_NEURAL`.
    pub intro_grid_source: i32,
    pub outro_grid_source: i32,
    /// The last drop: the last four-bar line in the closing minute where the song comes back to its body
    /// from bars that lacked it (a last chorus after a breakdown). 0 when there is none, or the song has no grid.
    pub last_drop_ms: i64,
    /// Where the song's singing starts (the first of two sung bars) and where its last sung bar ends, before any
    /// hidden track: 0 when nothing is sung.
    pub vocal_start_ms: i64,
    pub vocal_end_ms: i64,
    /// Disjoint lead phrases from checked lyrics, in time order. Empty on the measured row.
    pub vocals: Vec<VocalSpan>,
    /// How far the opening's bars keep within 3 dB of each other, from the first bar line: a loop of the opening
    /// ends by it. 0 unknown.
    pub steady_intro_ms: i64,
    /// Where each end's grid holds, ms, when it holds over only part of the end (a live band's run of steady bars
    /// between loose ones): a beat-matched mix plays inside it. Both 0: the whole end.
    pub intro_grid_from_ms: i64,
    pub intro_grid_to_ms: i64,
    pub outro_grid_from_ms: i64,
    pub outro_grid_to_ms: i64,
    /// The first and last bars of the music (the end's, its closing breakdown included), as the planner reads them;
    /// on the end's grid, else in two-second blocks.
    pub intro_bars: Vec<BarProfile>,
    pub outro_bars: Vec<BarProfile>,
    /// The beats of each end's first and last minute of music, as heard: a tempo that drifts is followed beat by beat.
    pub intro_beats: Vec<Beat>,
    pub outro_beats: Vec<Beat>,
    /// The file's first and last 200 ms, where it meets the songs before and after it on an album; None unmeasured.
    pub head: Option<Edge>,
    pub tail: Option<Edge>,
    /// Peak envelope over the whole recording, in equal time bins. Empty on older rows.
    pub overview: Vec<u8>,
    /// Analysis time, ms since the epoch.
    pub analysed_ms: i64,
}

impl TrackAnalysis {
    pub const OVERVIEW_BINS: usize = 1024;
}

/// Internal planning constraints. Only DJ can choose and sequence songs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MixStyle {
    /// A restrained candidate for a crowded exit, also used with effects
    /// disabled for plain crossfades. Never offered as an AutoMix mode.
    #[default]
    #[cfg_attr(feature = "serde", serde(alias = "Smooth"))]
    ShortBlend,
    /// Phrase-long mixes: longer run-ups, looped intros and outros, the tempo gliding between the songs,
    /// and drops landing together.
    Dj,
}

impl MixStyle {
    /// The longest transition, seconds.
    pub fn longest_s(self) -> i32 {
        match self {
            MixStyle::ShortBlend => 12,
            // Sixteen bars at 96 BPM, the length the end grids are measured over.
            MixStyle::Dj => 40,
        }
    }

    /// The preset's starting tempo limit, percent.
    pub fn tempo_pct(self) -> f32 {
        match self {
            MixStyle::ShortBlend => 6.0,
            MixStyle::Dj => 10.0,
        }
    }
}

/// AutoMix settings as the planner sees them.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoMixSettings {
    /// Longest overlap in seconds. A solo tempo glide can start before it.
    pub max_transition_s: f32,
    pub beat_match: bool,
    /// Tempo limit in percent. At the DJ preset with pitch preserved,
    /// the decks can meet between tempos and follow local beat drift.
    pub max_tempo_change_pct: f32,
    pub bass_swap: bool,
    pub filter_effects: bool,
    /// Time-stretch (true) or varispeed (moves pitch, so held to 2 %).
    pub keep_pitch: bool,
    /// The pair plays gapless, no transition: songs of one album running on into each other
    /// ([`crate::transitions::Pick::gapless`]), or as a plugin says.
    pub gapless: bool,
    /// Trim the incoming track to the outgoing one's loudness (off when ReplayGain levels them).
    pub match_loudness: bool,
    /// Tag BPM of the outgoing track (0 unknown), to settle half/double tempo errors.
    pub out_tag_bpm: f32,
    /// Server/tag BPM for the incoming track (0 unknown).
    pub in_tag_bpm: f32,
    pub style: MixStyle,
    /// The kind of the transition before this one: a marked move is not heard twice in a row.
    pub previous: Option<TransitionKind>,
    /// The old song may play on without its singer ([`TransitionPlan::out_unsung_from_ms`]): asked for by
    /// [`crate::transitions::plans`], which has another plan for when it cannot.
    pub part_singers: bool,
}

impl Default for AutoMixSettings {
    fn default() -> Self {
        AutoMixSettings {
            max_transition_s: 16.0,
            beat_match: true,
            max_tempo_change_pct: 6.0,
            bass_swap: true,
            filter_effects: true,
            keep_pitch: true,
            gapless: false,
            match_loudness: false,
            out_tag_bpm: 0.0,
            in_tag_bpm: 0.0,
            style: MixStyle::ShortBlend,
            previous: None,
            part_singers: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TransitionKind {
    /// No overlap: the next track follows sample for sample.
    Gapless,
    /// Fixed cos/sin crossfade; nothing is known about either track.
    EqualPowerFade,
    /// Overlap chosen from loudness ramps and trimmed silence, optionally with a filter sweep.
    MixRampFade,
    /// Tempo-locked, bar-aligned mix, optionally with a bass swap.
    BeatMatched,
    /// The outgoing track exits into a beat-synced echo while the incoming track fades in over its tail.
    EchoOut,
    /// The outgoing track stops on a downbeat and the incoming one comes in at full there, after a riser; an
    /// instrumental ending's last beats echo over it.
    Cut,
    /// Tempos too far apart to lock: the outgoing track darkens through a low-pass while the incoming one rises
    /// through a high-pass, one kick at a time.
    FilterRide,
    /// The outgoing track thins out through a rising high-pass to a downbeat, where the incoming one starts.
    FilterOut,
    /// The outgoing track slows to a stop like a turntable switched off; the incoming one comes in as it stops.
    Brake,
    /// The outgoing track rings out in a reverb into a calmer incoming one.
    ReverbWash,
    /// A long overlap where one side has no beat (a pad, a held chord, a rubato intro), at any tempo.
    BeatlessBlend,
    /// Tempos too far apart to stretch to one another: the outgoing track loops its last clean bars and glides
    /// partway, the incoming one comes in at that tempo, locked, then eases back to its own.
    LoopRamp,
}

impl TransitionKind {
    /// Both tracks on one beat through the overlap.
    pub fn beat_matched(self) -> bool {
        self == TransitionKind::BeatMatched
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FadeCurve {
    /// cos/sin: constant power, for material that does not add coherently.
    EqualPower,
    Linear,
    /// sin²/cos²: constant amplitude, for beat-matched material that adds coherently.
    SineSquared,
}

/// A filter sweep (two Butterworth sections) over `[start_ms, end_ms]` of the transition, exponential in frequency.
/// One that ends open, a low-pass at 18 kHz or more or a high-pass at 25 Hz or less, is switched off after it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Sweep {
    pub start_ms: i64,
    pub end_ms: i64,
    pub from_hz: f32,
    pub to_hz: f32,
}

/// The incoming lows are cut below `cut_hz` until `at_ms`; over `len_ms` they come in and the outgoing lows go.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BassSwap {
    pub at_ms: i64,
    pub len_ms: i64,
    pub cut_hz: f32,
}

/// The incoming highs are held `db` down above `hz` until `at_ms`; over `len_ms` they come in. Two songs' hats
/// together sound busy, so the incoming ones wait, and come in before the bass changes hands.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HighsIn {
    pub at_ms: i64,
    pub len_ms: i64,
    pub db: f32,
    pub hz: f32,
}

/// What of the incoming song is held back until it takes over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Part {
    /// Its hits, `db` down, until the beats change hands.
    #[default]
    Drums,
    /// Its singer, while the outgoing one still sings: the song plays as an instrumental.
    Voice,
}

/// A part of the incoming song held back. The crossfade to all of it ends at `at_ms` on the transition clock, including
/// any incoming delay.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HeldBack {
    pub part: Part,
    /// All of the song is heard until here: a singer who has not begun yet is not looked for, and nothing taken for one.
    #[cfg_attr(feature = "serde", serde(default))]
    pub from_ms: i64,
    pub at_ms: i64,
    pub db: f32,
}

/// Echo on the outgoing deck. The delay follows the outgoing beat, a
/// subdivision before a drop or the incoming rhythm across a tempo gap.
/// Feedback (0..1) sets what each repeat keeps, wet_db the repeats' level.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Echo {
    pub delay_ms: i64,
    pub feedback: f32,
    pub wet_db: f32,
    /// Relative. What is sent into the echo; the whole transition when absent.
    #[cfg_attr(feature = "serde", serde(default))]
    pub send: Option<Window>,
    /// The repeats kept inside this band: a high- and a low-pass in the feedback loop, so each repeat is narrower.
    #[cfg_attr(feature = "serde", serde(default))]
    pub band: Option<Band>,
    /// Relative. The repeats held down as the incoming song lands.
    #[cfg_attr(feature = "serde", serde(default))]
    pub duck: Option<Duck>,
}

impl Echo {
    /// The same repeats under an incoming song that enters `by` ms sooner than planned, at `entry`. It plays over repeats
    /// that had less time to die away, so they are held down by what that comes to: by its first word where they were
    /// planned under its opening, by its first hit where that was to come after one of them had played.
    fn answered_sooner(mut self, by: i64, entry: i64) -> Echo {
        if by <= 0 {
            return self;
        }
        let delay = self.delay_ms.max(1);
        let louder = 20.0 * self.feedback.clamp(0.001, 1.0).log10() * by as f32 / delay as f32;
        let first = Duck { at_ms: entry - delay / 2, len_ms: delay / 2, db: 0.0 };
        let mut duck = self.duck.map_or(first, |d| Duck { at_ms: d.at_ms - by, ..d });
        if self.send.is_some_and(|w| w.end_ms + delay <= entry + by) {
            duck.at_ms = duck.at_ms.min(entry - duck.len_ms);
        }
        self.duck = Some(Duck { at_ms: duck.at_ms.max(0), db: (duck.db + louder).max(-48.0), ..duck });
        self
    }
}

/// Relative. A stretch of a transition, ms.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Window {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// A band of frequencies, Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Band {
    pub low_hz: f32,
    pub high_hz: f32,
}

/// Relative. A level held `db` down from `at_ms`, reached over `len_ms`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Duck {
    pub at_ms: i64,
    pub len_ms: i64,
    pub db: f32,
}

/// Relative. A peaking cut of `db` at `hz` on the decks named, shaped as a half sine over `window`: none at its
/// ends, all of it in its middle. Mids dipped where two songs' bodies would crowd each other.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MidDip {
    pub window: Window,
    pub db: f32,
    pub hz: f32,
    pub outgoing: bool,
    pub incoming: bool,
}

/// Relative. One knob of a deck's equalizer turned between the two times and left there. On the outgoing deck the band
/// goes from untouched to `db`. On the incoming deck it comes back from `db`, which it was held at until then.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BandMove {
    pub window: Window,
    pub db: f32,
}

/// The three-band equalizer of one deck, each band on its own clock and apart from the other deck's: the lows below
/// [`EQ_LOW_HZ`], the highs above [`EQ_HIGH_HZ`] and what lies between. The incoming song plays on untouched after
/// the overlap, so its bands are back by then.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeckEq {
    #[cfg_attr(feature = "serde", serde(default))]
    pub low: Option<BandMove>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub mid: Option<BandMove>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub high: Option<BandMove>,
}

/// Where a DJ mixer's low and high knobs take over from its mid knob.
pub const EQ_LOW_HZ: f32 = 180.0;
pub const EQ_HIGH_HZ: f32 = 3_000.0;

impl DeckEq {
    pub fn bands(&self) -> [Option<BandMove>; 3] {
        [self.low, self.mid, self.high]
    }

    /// The windows of the bands that move.
    pub fn windows_mut(&mut self) -> impl Iterator<Item = &mut Window> {
        [&mut self.low, &mut self.mid, &mut self.high].into_iter().flatten().map(|b| &mut b.window)
    }
}

/// Relative. A sweep of noise over both decks, rising from `from_hz` to `to_hz` and from nothing to `db` against the
/// music, gone as `window` ends.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NoiseSweep {
    pub window: Window,
    pub from_hz: f32,
    pub to_hz: f32,
    pub db: f32,
}

/// Relative. A reverb on the outgoing deck: what goes through its fader in `send` rings on for `decay_s` (to 60 dB
/// down) at `wet_db`, its lows below `low_cut_hz` taken out.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Reverb {
    pub send: Window,
    pub decay_s: f32,
    pub wet_db: f32,
    pub low_cut_hz: f32,
    /// Once the send closes, sustain just its reflections for this long.
    #[cfg_attr(feature = "serde", serde(default))]
    pub freeze_ms: i64,
    /// Feed the room from both decks and cover a pause in their combined level.
    /// A reverb wash keeps its planned accent over the send window.
    #[cfg_attr(feature = "serde", serde(default))]
    pub fill_break: bool,
    /// Quieter of the two neighboring phrases in dBFS, when measured.
    #[cfg_attr(feature = "serde", serde(default))]
    pub phrase_db: Option<f32>,
    /// Incoming level after the transition. A louder entrance can take
    /// a longer return than the quieter of the two phrases would allow.
    #[cfg_attr(feature = "serde", serde(default))]
    pub landing_db: Option<f32>,
}

/// Relative. The outgoing track's tempo, alone of the two: its speed goes from 1 to `to` linearly over `window`
/// (wall-clock), then holds `to` to the end of the transition. Pitch as `keep_pitch`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Glide {
    pub window: Window,
    pub to: f64,
}

/// Relative. The outgoing fade goes from 1 to `db`, and from its end the outgoing song plays on under the incoming
/// one, falling from that level to silence at `end_ms`: its ending heard faintly.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Tail {
    pub db: f32,
    pub end_ms: i64,
}

/// Relative. A track's speed (its song time per wall time) at `at_ms`, linear between knots, the first one's before and
/// the last one's after: a tempo that follows beats one by one.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Rate {
    pub at_ms: f64,
    pub speed: f64,
}

/// One beat at an end of a song, ms from the file's start: whether a bar starts on it, and whether it sits on an
/// attack heard in the audio (else where a tracker put it).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Beat {
    pub at_ms: i64,
    pub downbeat: bool,
    pub sure: bool,
}

/// Relative. A tape stop on the outgoing track: from `start_ms` its read speed falls as `(1 - t)^1.8` to nothing
/// over `len_ms`, its pitch with it; after it the outgoing deck is silent.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Brake {
    pub start_ms: i64,
    pub len_ms: i64,
}

/// Relative. A beat of one track chopped up into a drop: from `start_ms` its next beat, `beat_ms` long, goes
/// round until `end_ms`, the slice of it that is played halving as the drop comes nearer.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Roll {
    pub start_ms: i64,
    pub end_ms: i64,
    pub beat_ms: f64,
    /// Of the incoming track, the last bar of its own opening; else of the outgoing one.
    pub incoming: bool,
    /// Give an outgoing roll the final two beats alone, then open
    /// the incoming fader in time for the downbeat.
    #[cfg_attr(feature = "serde", serde(default))]
    pub solo_finish: bool,
}

impl Roll {
    /// Fully reopen the incoming fader this far before the grid to preserve the attack.
    pub(crate) const PICKUP_MS: f64 = 5.0;
}

/// A brake's read falls as `(1 - t)^(BRAKE_POWER - 1)`: it reaches `len / BRAKE_POWER` of the song.
pub(crate) const BRAKE_POWER: f64 = 2.8;

impl Brake {
    /// How far its read reaches into the outgoing song, ms from its start.
    pub fn read_ms(&self) -> f64 {
        self.len_ms.max(0) as f64 / BRAKE_POWER
    }
}

/// The incoming track transposed `semitones` into a key that blends with the outgoing one: so through the overlap,
/// then gliding back to its own key over `ramp_ms` after it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyShift {
    pub semitones: f32,
    pub ramp_ms: i64,
}

/// The incoming voice band (centred on `hz`) is held `db` down until `until_ms`, released over the
/// `release_ms` before it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VocalDuck {
    pub until_ms: i64,
    pub release_ms: i64,
    pub db: f32,
    pub hz: f32,
}

/// The incoming track's opening looped: its first `ms` (wall-clock, from `in_start_ms`) play `repeats` more times
/// before it plays on.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InLoop {
    pub ms: i64,
    pub repeats: i32,
}

/// A verified four-bar slice. Keep its original pickup for the last pass.
/// Bind the decision to the cue, length and speed that were checked.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LoopPickup {
    pub cue_ms: i64,
    pub slice_ms: i64,
    pub tempo_ratio: f64,
}

/// The outgoing song's loop, in its own song time past the transition's start: it plays on to `at_ms`, then the `ms`
/// from there round, `rounds` more times before it goes on from the slice's end (None: round until the mix ends).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OutLoop {
    pub at_ms: i64,
    pub ms: i64,
    pub rounds: Option<i32>,
}

impl OutLoop {
    /// The song time heard once `read` ms of it have been read through the loop.
    pub fn heard(&self, read: f64) -> f64 {
        let (at, ms) = (self.at_ms as f64, self.ms.max(1) as f64);
        let looped = self.rounds.map_or(f64::INFINITY, |n| (n.max(0) as f64 + 1.0) * ms);
        if read < at {
            read
        } else if read - at < looped {
            at + (read - at) % ms
        } else {
            read - looped + ms
        }
    }

    /// Where song time `heard` is read: before the slice and in it, the first time; after it, once the rounds are
    /// read (never without an end to them).
    pub fn read_of(&self, heard: f64) -> f64 {
        let end = (self.at_ms + self.ms) as f64;
        match self.rounds {
            _ if heard < end => heard,
            Some(n) => heard + n.max(0) as f64 * self.ms as f64,
            None => f64::INFINITY,
        }
    }

    /// The song time the engine holds for `read` ms read through it: up to the slice's end, and past it what plays
    /// after the rounds.
    pub fn held(&self, read: f64) -> f64 {
        let end = (self.at_ms + self.ms) as f64;
        self.rounds.map_or(end, |_| self.heard(read).max(end))
    }
}

/// Relative. The tempo both decks play at glides from the outgoing song's to the incoming one's between
/// `start_ms` and `end_ms`, linearly in time: the incoming track's speed from `tempo_ratio` to 1, the
/// outgoing one's from 1 to `1 / tempo_ratio`, so their beats stay together.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Bend {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// The part of a song the mix out of it plays over, in the song's own time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MixSpan {
    pub start_ms: i64,
    pub length_ms: i64,
}

/// The mixes on a song's seek bar, 0 to 1 along it: it comes in under one until `into` (0: none) and goes out
/// under one from `out` (1: none).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixMarks {
    pub into: f32,
    pub out: f32,
}

impl MixMarks {
    pub const NONE: MixMarks = MixMarks { into: 0.0, out: 1.0 };

    /// Of a song of `duration_ms` mixed in until `mix_in_ms` and out over `mix_out`. Each runs to its end of the
    /// bar: what a mix cuts off the song counts to it.
    pub fn of(mix_in_ms: Option<i64>, mix_out: Option<MixSpan>, duration_ms: i64) -> MixMarks {
        if duration_ms <= 0 {
            return Self::NONE;
        }
        let on_bar = |ms: i64| (ms as f32 / duration_ms as f32).clamp(0.0, 1.0);
        let out = mix_out.map_or(1.0, |m| on_bar(m.start_ms));
        MixMarks { into: mix_in_ms.map_or(0.0, on_bar).min(out), out }
    }

    /// Both as f32 bits, `into` in the high half, for a call that hands over a long.
    pub fn packed(self) -> i64 {
        (self.into.to_bits() as i64) << 32 | self.out.to_bits() as i64
    }
}

/// One extra move of a deck's fader, in dB. The outgoing deck moves
/// from unity to the cut. The incoming deck releases it back to unity.
/// Above 0 it lifts a quiet opening.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FaderRide {
    pub outgoing: bool,
    /// Lower the incoming deck just before a later entrance. Without
    /// this ramp the incoming deck starts with the cut already applied.
    #[cfg_attr(feature = "serde", serde(default))]
    pub approach: Option<Window>,
    /// A late incoming ride may finish releasing on the solo deck.
    /// This leaves the overlap length and both playback clocks unchanged.
    pub window: Window,
    pub db: f32,
}

/// A departure from the usual incoming fade, measured at the cue.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Opening {
    /// Rise in dB from a quiet ending, with a short attack from silence.
    Ramp { from_db: f32 },
    /// Bring up a quiet count-in. Return to the ordinary fader before
    /// the first loud block, at this time relative to the overlap.
    Pickup { lift_db: f32, end_ms: i64 },
    /// An exposed opening phrase. Ease between two bounded gains,
    /// after the outgoing word and back to the fader before the band.
    Lead { window: Window, from_db: f32, to_db: f32 },
}

/// A transition between two tracks. "Relative" fields count from the transition's start.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TransitionPlan {
    pub kind: TransitionKind,
    /// Position in the outgoing track where the transition starts. It is heard up to [`TransitionPlan::out_heard_until_ms`];
    /// the transition may run on past the song's end.
    pub out_start_ms: i64,
    /// Position in the incoming track that plays at the start of the transition.
    pub in_start_ms: i64,
    /// Length of the overlap, wall-clock.
    pub duration_ms: i64,
    /// Playback speed of the incoming track during the overlap (1 = native).
    pub tempo_ratio: f64,
    /// After the overlap the incoming track ramps back to native speed over this many of its beats,
    pub tempo_ramp_beats: i32,
    /// which takes this long, wall-clock. 0 when there is no tempo change.
    pub tempo_ramp_ms: i64,
    /// Time-stretch (true) or varispeed.
    pub keep_pitch: bool,
    pub fade_curve: FadeCurve,
    /// Relative. The outgoing gain goes 1 -> 0 between these.
    pub out_fade_start_ms: i64,
    pub out_fade_end_ms: i64,
    /// Relative. The incoming gain goes 0 -> 1 between these.
    pub in_fade_start_ms: i64,
    pub in_fade_end_ms: i64,
    #[cfg_attr(feature = "serde", serde(default))]
    pub opening: Option<Opening>,
    /// The outgoing song's ending played on under the incoming one after its fade.
    #[cfg_attr(feature = "serde", serde(default))]
    pub out_tail: Option<Tail>,
    /// Constant trim on the outgoing deck during the overlap.
    pub out_gain_db: f32,
    /// Trim on the incoming deck; the mixer glides it back to 0 dB by the end of the overlap.
    pub in_gain_db: f32,
    /// Local to the handoff, independent of track loudness matching.
    #[cfg_attr(feature = "serde", serde(default))]
    pub fader_ride: Option<FaderRide>,
    /// Let the room decay through a rest just after the handoff.
    /// The send closes on time. No more of the outgoing song plays.
    #[cfg_attr(feature = "serde", serde(default))]
    pub room_tail_ms: i64,
    /// Relative.
    pub bass_swap: Option<BassSwap>,
    /// Relative.
    #[cfg_attr(feature = "serde", serde(default))]
    pub highs_in: Option<HighsIn>,
    /// Relative.
    #[cfg_attr(feature = "serde", serde(default))]
    pub held_back: Option<HeldBack>,
    /// Relative. Low-pass sweep on the outgoing track.
    pub low_pass: Option<Sweep>,
    /// Relative. High-pass sweep on the outgoing track (DJ "filter open").
    pub high_pass: Option<Sweep>,
    pub echo: Option<Echo>,
    /// Outro loop: the engine holds the outgoing track to the end of its slice and reads the slice round.
    #[cfg_attr(feature = "serde", serde(default))]
    pub out_loop: Option<OutLoop>,
    /// Relative.
    pub vocal_duck: Option<VocalDuck>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_loop: Option<InLoop>,
    /// Borrow the last half beat from one bar earlier on wraps only.
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub loop_pickup: Option<LoopPickup>,
    /// With a bend there is no ramp after the overlap (`tempo_ramp_ms` is 0).
    #[cfg_attr(feature = "serde", serde(default))]
    pub bend: Option<Bend>,
    /// Relative. Low-pass and high-pass sweeps on the incoming track. The incoming track plays dry after the
    /// transition, so these end open before it ends.
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_low_pass: Option<Sweep>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_high_pass: Option<Sweep>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub mid_dip: Option<MidDip>,
    /// The outgoing deck's bands taken out one by one, and the incoming deck's brought in.
    #[cfg_attr(feature = "serde", serde(default))]
    pub out_eq: Option<DeckEq>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_eq: Option<DeckEq>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub noise: Option<NoiseSweep>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub reverb: Option<Reverb>,
    /// The incoming track starts this far into the transition, ms; silence on its deck before.
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_delay_ms: i64,
    /// Never with a `bend`.
    #[cfg_attr(feature = "serde", serde(default))]
    pub out_glide: Option<Glide>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub brake: Option<Brake>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub roll: Option<Roll>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_key: Option<KeyShift>,
    /// When present, the incoming tempo over the transition and after it, the ease back to its own included (the
    /// last knot at 1): `tempo_ratio` is its first speed, and the ramp after the overlap is not used.
    #[cfg_attr(feature = "serde", serde(default))]
    pub in_rates: Vec<Rate>,
    /// When present, the outgoing tempo over the transition, from 1: both songs then follow one beat clock. Never with
    /// a `bend`, `out_glide` or `out_loop`.
    #[cfg_attr(feature = "serde", serde(default))]
    pub out_rates: Vec<Rate>,
    /// Where the incoming song takes the foreground, in overlap time. Older
    /// plans and unmeasured tracks use the crossing of the two faders.
    // The positional wire plan needs a slot here even when only the reason follows.
    #[cfg_attr(feature = "serde", serde(default))]
    pub takeover_ms: Option<i64>,
    /// The outgoing song plays on without its singer from here, ms of the song, between two lines: the incoming one sings.
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub out_unsung_from_ms: Option<i64>,
    /// Why this plan, for logs.
    pub reason: String,
}

impl TransitionPlan {
    /// Where the incoming track is first heard, ms into the transition: the loudness match glides from here.
    pub fn in_heard_ms(&self) -> i64 {
        let start = if self.in_fade_start_ms < 0 || self.in_fade_end_ms < self.in_fade_start_ms { 0 } else { self.in_fade_start_ms };
        start.max(self.in_delay_ms).clamp(0, self.duration_ms.max(0))
    }

    /// Whether the outgoing song has its singer `t_ms` into the transition.
    #[cfg(feature = "std")]
    pub(crate) fn out_sung(&self, t_ms: f64) -> bool {
        self.out_unsung_from_ms.is_none_or(|from| self.out_start_ms as f64 + self.out_heard_ms(t_ms) < from as f64)
    }

    /// The same transition over `duration_ms`: every relative time scaled to it. An incoming loop is
    /// whole bars, so it is not kept, and a bend becomes a ramp after it.
    pub fn squeeze(&mut self, duration_ms: i64) {
        if duration_ms != self.duration_ms {
            // The new handoff no longer lands at the measured rest.
            self.room_tail_ms = 0;
            self.opening = None;
            self.takeover_ms = None;
        }
        let k = duration_ms as f64 / self.duration_ms.max(1) as f64;
        let at = |ms: i64| (ms as f64 * k).round() as i64;
        self.duration_ms = duration_ms;
        for ms in [&mut self.out_fade_start_ms, &mut self.out_fade_end_ms, &mut self.in_fade_start_ms, &mut self.in_fade_end_ms, &mut self.in_delay_ms] {
            *ms = at(*ms);
        }
        self.retime(at, |_, ms| at(ms));
        if let Some(g) = self.out_glide.as_mut() {
            (g.window.start_ms, g.window.end_ms) = (at(g.window.start_ms), at(g.window.end_ms));
        }
        // Its beat no longer falls where the music's does.
        self.roll = None;
        self.unbend();
        self.in_loop = None;
        self.loop_pickup = None;
        // Beat-locked rates hold only at the planned length.
        self.in_rates.clear();
        self.out_rates.clear();
    }

    /// Moves the effects: `at` gives the new place of a moment, `span` the new length of what starts at one and lasts so
    /// long. The faders, the clocks and what goes by the beat are the caller's.
    fn retime(&mut self, at: impl Fn(i64) -> i64, span: impl Fn(i64, i64) -> i64) {
        let from = |start: &mut i64, len: &mut i64| (*start, *len) = (at(*start), span(*start, *len));
        if let Some(tail) = self.out_tail.as_mut() {
            tail.end_ms = at(tail.end_ms);
        }
        if let Some(r) = self.reverb.as_mut() {
            r.freeze_ms = span(r.send.end_ms, r.freeze_ms);
        }
        if let Some(s) = self.bass_swap.as_mut() {
            from(&mut s.at_ms, &mut s.len_ms);
        }
        if let Some(h) = self.highs_in.as_mut() {
            from(&mut h.at_ms, &mut h.len_ms);
        }
        if let Some(d) = self.held_back.as_mut() {
            (d.from_ms, d.at_ms) = (at(d.from_ms), at(d.at_ms));
        }
        for s in [self.low_pass.as_mut(), self.high_pass.as_mut(), self.in_low_pass.as_mut(), self.in_high_pass.as_mut()].into_iter().flatten() {
            (s.start_ms, s.end_ms) = (at(s.start_ms), at(s.end_ms));
        }
        if let Some(d) = self.vocal_duck.as_mut() {
            (d.until_ms, d.release_ms) = (at(d.until_ms), span(d.until_ms - d.release_ms, d.release_ms));
        }
        let (ride, approach) = self.fader_ride.as_mut().map_or((None, None), |g| (Some(&mut g.window), g.approach.as_mut()));
        let windows = [
            ride,
            approach,
            self.mid_dip.as_mut().map(|d| &mut d.window),
            self.reverb.as_mut().map(|r| &mut r.send),
            self.noise.as_mut().map(|n| &mut n.window),
            self.echo.as_mut().and_then(|e| e.send.as_mut()),
        ];
        let bands = [self.out_eq.as_mut(), self.in_eq.as_mut()].into_iter().flatten().flat_map(DeckEq::windows_mut);
        for w in windows.into_iter().flatten().chain(bands) {
            (w.start_ms, w.end_ms) = (at(w.start_ms), at(w.end_ms));
        }
        if let Some(d) = self.echo.as_mut().and_then(|e| e.duck.as_mut()) {
            from(&mut d.at_ms, &mut d.len_ms);
        }
        if let Some(b) = self.brake.as_mut() {
            from(&mut b.start_ms, &mut b.len_ms);
        }
    }

    /// The transition once the outgoing song's file turns out to end `ended_ms` into it, before the mix stops hearing it.
    /// Unlike [`TransitionPlan::squeeze`] it leaves both songs' clocks alone: the speeds, the bend, the ride and the
    /// incoming song's entry keep their times, so what is left of the overlap stays on the beat. Only faders and effects
    /// are drawn in, over the last of it. Allocates nothing.
    ///
    /// An echo is no such effect: its send picks a sound of the outgoing song and its duck a place in the incoming one, so
    /// each stays with its song, and the mix is as long as planned for the repeats to ring in. One whose sound the file no
    /// longer has is left out; nothing else is repeated for it.
    ///
    /// An incoming song due once the outgoing one is gone still keeps its beat if that adds at most a short rest; else it
    /// comes in as the outgoing one ends, from the same place in it. Either way it is there from its first hit.
    ///
    /// A roll or a brake plays on after the audio it has taken: a roll whose beat the file still had goes round to its drop
    /// as planned. `from_ms` is where the mix is come into: a roll begun by then is not played.
    pub(crate) fn cut_short(&mut self, ended_ms: f64, from_ms: f64) {
        /// The most silence added to keep an entry on the beat: about half of one.
        const REST_MS: i64 = 250;
        /// How long the faders and effects of an entry with nothing left to mix over take.
        const ALONE_MS: i64 = 500;
        /// The shortest fade over music that stops short, against a click.
        const FADE_MS: i64 = 20;
        /// The longest fade of an entry with nothing left to mix over, against a click.
        const ALONE_FADE_MS: i64 = 5;
        let (len, end) = (self.duration_ms.max(0), ended_ms.max(0.0).ceil() as i64);
        let heard = self.out_heard_until_ms().ceil() as i64;
        if end >= heard || self.rolled_out_ms(from_ms).is_some_and(|t| t <= ended_ms) {
            return;
        }
        self.echo = self.echo.filter(|e| e.send.is_none_or(|w| w.start_ms < end));
        let delay = self.in_delay_ms.clamp(0, len);
        let overlaps = delay < end;
        // The planned moment that is now the outgoing song's end, when the incoming one comes in, and the mix's end.
        let (gone, entry, to) = if overlaps {
            (heard, delay, if self.echo.is_some() { len } else { len - (heard - end) })
        } else {
            let rest = (delay - heard).max(0);
            let entry = if delay - end - rest <= REST_MS { delay } else { end + rest };
            // Planned to come in alone, it does so as planned. Repeats need their time too.
            let alone = if delay >= heard || self.echo.is_some() { len - delay } else { (len - delay).min(ALONE_MS) };
            (heard.min(delay), entry, entry + alone)
        };
        let line = |t: i64, (x0, y0): (i64, i64), (x1, y1): (i64, i64)| y0 + ((t - x0) as f64 * (y1 - y0) as f64 / (x1 - x0).max(1) as f64).round() as i64;
        // Up to here nothing moves: twice the missing time before the end where there is room for it.
        let knee = (end - 2 * (gone - end)).max(if overlaps { delay } else { 0 });
        // The beat the bass changes hands on, and when it does now. It stays there if the outgoing song does: drawn in with
        // the faders, the handoff would come before it. Missed by a little it comes only a little sooner, leaving the
        // outgoing song as long to fade as is missing up to the beat. One in the middle of a plain crossfade is on no beat.
        let landing = self.bass_swap.map(|s| s.at_ms + s.len_ms).filter(|&t| {
            overlaps && (delay..gone).contains(&t) && (self.kind.beat_matched() || self.out_fade_start_ms >= t)
        });
        let landing = landing.map(|t| (t, if t <= end { t } else { (2 * end - t).max(line(t, (knee, knee), (gone, end))) }));
        let knee = landing.map_or(knee, |(t, lands)| knee.max(lands - 2 * (t - lands)));
        let bend = landing.unwrap_or((knee, knee));
        let at = |t: i64| match t {
            t if t <= knee => t,
            t if t < bend.0 => line(t, (knee, knee), bend),
            t if t < gone => line(t, bend.max((knee, knee)), (gone, end)),
            t if t >= len => t - (len - to),
            t if overlaps => line(t, (gone, end), (len, to)),
            t if t < delay => line(t, (gone, end), (delay, entry)),
            t => line(t, (delay, entry), (len, to)),
        };
        let whole = |a: i64, b: i64| if a < 0 || b < a { (0, len) } else { (a.min(len), b.min(len)) };
        let fade = |a: i64, b: i64, last: i64, first: i64| {
            let until = at(b).min(last);
            let from = if until == b { a } else { at(a).min((until - FADE_MS).max(first)) };
            (from, until)
        };
        let (a, b) = whole(self.out_fade_start_ms, self.out_fade_end_ms);
        let planned_out = (a, b);
        (self.out_fade_start_ms, self.out_fade_end_ms) = fade(a, b, end, 0);
        // A handoff during its fade comes at the level it was planned at: under a lower one the bass would pass sooner.
        if let Some((t, lands)) = landing.filter(|(t, _)| (a + 1..b).contains(t)) {
            let (until, share) = (self.out_fade_end_ms as f64, (t - a) as f64 / (b - a) as f64);
            let from = ((lands as f64 - share * until) / (1.0 - share)).round() as i64;
            self.out_fade_start_ms = self.out_fade_start_ms.max(from.min(self.out_fade_end_ms - FADE_MS));
        }
        // What is sent is sent as loud as planned, as far as the file goes.
        if let Some(sent) = self.echo.and_then(|e| e.send) {
            self.out_fade_start_ms = self.out_fade_start_ms.max(a.min(sent.end_ms).min(self.out_fade_end_ms - FADE_MS));
        }
        let (a, b) = whole(self.in_fade_start_ms, self.in_fade_end_ms);
        (self.in_fade_start_ms, self.in_fade_end_ms) = fade(a, b, to, if a < delay { 0 } else { entry });
        // Nothing is left to come up under: a slow fade would only take its first hit away.
        if !overlaps && delay < heard && self.in_fade_start_ms >= entry {
            (self.in_fade_start_ms, self.in_fade_end_ms) = (entry, self.in_fade_end_ms.min(entry + ALONE_FADE_MS));
        }
        self.opening = self.opening.filter(|o| {
            b <= knee
                && match o {
                    Opening::Ramp { .. } => true,
                    Opening::Pickup { end_ms, .. } => *end_ms <= knee,
                    Opening::Lead { window, .. } => window.end_ms <= knee,
                }
        });
        self.takeover_ms = self.takeover_ms.filter(|&t| t <= knee);
        // The handoff no longer lands at the measured rest.
        self.room_tail_ms = 0;
        // Its beat goes round to a drop that has to stay where it was. One of the incoming song's own has all its audio and
        // its drop: it only needs the outgoing song there until then.
        self.roll = self.roll.filter(|r| r.end_ms <= if r.incoming && overlaps { end } else { knee });
        let echo = self.echo;
        // A room that has some of its sound rings as long as planned over an incoming song that comes in alone, too.
        let ring = self.reverb.filter(|r| !overlaps && !r.fill_break && r.send.start_ms < end).map(|r| r.freeze_ms);
        self.retime(at, |start, len| at(start + len) - at(start));
        self.echo = echo.map(|e| e.answered_sooner(delay - entry, entry));
        if let (Some(r), Some(freeze_ms)) = (self.reverb.as_mut(), ring) {
            r.freeze_ms = freeze_ms;
        }
        if let Some(t) = self.out_tail.as_mut() {
            t.end_ms = t.end_ms.min(end);
        }
        if let Some(b) = self.brake.as_mut().filter(|b| b.len_ms > 0) {
            b.len_ms = b.len_ms.min(((end - b.start_ms - 1).max(0) as f64 * BRAKE_POWER) as i64);
            // It slows down for longer than it reads: heard to its stop, not to the file's end.
            (self.out_fade_start_ms, self.out_fade_end_ms) = fade(planned_out.0, planned_out.1, b.start_ms + b.len_ms, 0);
        }
        // Whole rounds, so the song goes on from its slice on the beat. Speeds that follow its beats from there on come as
        // much sooner as it does. Under a bend, or with speeds of the outgoing song's own, they go by the mix's clock.
        if let Some(l) = self.in_loop {
            let repeats = (((to - entry) / l.ms.max(1)) as i32 - 1).clamp(0, l.repeats.max(0));
            let (over, sooner) = ((entry + l.ms * (repeats as i64 + 1)) as f64, (l.ms * (l.repeats.max(0) - repeats) as i64) as f64);
            if self.out_rates.is_empty() {
                for k in self.in_rates.iter_mut().filter(|k| k.at_ms > over) {
                    k.at_ms = (k.at_ms - sooner).max(over);
                }
            }
            if repeats == 0 { self.loop_pickup = None; }
            self.in_loop = (repeats > 0).then_some(InLoop { repeats, ..l });
        }
        (self.in_delay_ms, self.duration_ms) = (entry, if ring.is_some() { entry + len - delay } else { to });
    }

    /// When the outgoing song has nothing left to give to a mix come into at `from_ms`: a roll of it plays the one beat it
    /// takes first, up to a drop the song is gone by. None without such a roll, or where the mixer does not play it.
    fn rolled_out_ms(&self, from_ms: f64) -> Option<f64> {
        /// A mix come into late can start this much past where it was told to, for its stretcher to cross in.
        const LANDED_MS: f64 = 20.0;
        let r = self.roll.filter(|r| !r.incoming && r.end_ms == self.out_fade_start_ms && self.out_tail.is_none())?;
        let (start, span) = (r.start_ms as f64, (r.end_ms - r.start_ms) as f64);
        let played = (1.0..=2_000.0).contains(&r.beat_ms) && r.start_ms >= 0 && r.end_ms <= self.duration_ms && span >= 2.0 * r.beat_ms;
        // Whole beats fill it, and a millisecond is rounded up in the sample rate.
        (played && (from_ms <= 0.0 || from_ms + LANDED_MS <= start)).then(|| start + span / (span / r.beat_ms).round() + 1.0)
    }

    /// The transition run on to `to_ms`, each deck at the speed it had at the old end through the added time: the
    /// incoming song's ease back to its own tempo (the ramp after the overlap, or its rates' later knots) comes after.
    pub fn lengthen(&mut self, to_ms: i64) {
        let (end, by) = (self.duration_ms as f64, (to_ms - self.duration_ms) as f64);
        if by <= 0.0 {
            return;
        }
        if let Some(speed) = speed_at(&self.in_rates, end) {
            let i = self.in_rates.partition_point(|k| k.at_ms < end);
            self.in_rates.iter_mut().skip(i).for_each(|k| k.at_ms += by);
            self.in_rates.insert(i, Rate { at_ms: end, speed });
        }
        self.room_tail_ms = 0;
        self.duration_ms = to_ms;
    }

    /// Only log text, display timing and the beat count of a ramp are
    /// incidental. The kind also selects processing such as pickup
    /// balancing, and the ramp runs for `tempo_ramp_ms`.
    pub fn sounds_same(&self, o: &TransitionPlan) -> bool {
        let TransitionPlan {
            kind,
            reason: _,
            tempo_ramp_beats: _,
            takeover_ms: _,
            out_start_ms,
            in_start_ms,
            duration_ms,
            tempo_ratio,
            tempo_ramp_ms,
            keep_pitch,
            fade_curve,
            out_fade_start_ms,
            out_fade_end_ms,
            in_fade_start_ms,
            in_fade_end_ms,
            opening,
            out_tail,
            out_gain_db,
            in_gain_db,
            fader_ride,
            room_tail_ms,
            bass_swap,
            highs_in,
            held_back,
            low_pass,
            high_pass,
            echo,
            out_loop,
            vocal_duck,
            in_loop,
            loop_pickup,
            bend,
            in_low_pass,
            in_high_pass,
            mid_dip,
            out_eq,
            in_eq,
            noise,
            reverb,
            in_delay_ms,
            out_glide,
            brake,
            roll,
            in_key,
            in_rates,
            out_rates,
            out_unsung_from_ms,
        } = self;
        (*out_start_ms, *in_start_ms, *duration_ms, *tempo_ramp_ms, *out_fade_start_ms, *out_fade_end_ms, *in_fade_start_ms, *in_fade_end_ms, *out_loop)
            == (o.out_start_ms, o.in_start_ms, o.duration_ms, o.tempo_ramp_ms, o.out_fade_start_ms, o.out_fade_end_ms, o.in_fade_start_ms, o.in_fade_end_ms, o.out_loop)
            && *kind == o.kind
            && (*tempo_ratio, *keep_pitch, *fade_curve, *out_gain_db, *in_gain_db) == (o.tempo_ratio, o.keep_pitch, o.fade_curve, o.out_gain_db, o.in_gain_db)
            && *opening == o.opening
            && *fader_ride == o.fader_ride && *room_tail_ms == o.room_tail_ms
            && (*bass_swap, *low_pass, *high_pass, *echo, *vocal_duck) == (o.bass_swap, o.low_pass, o.high_pass, o.echo, o.vocal_duck)
            && *loop_pickup == o.loop_pickup
            && (*in_loop, *bend, *highs_in, *held_back) == (o.in_loop, o.bend, o.highs_in, o.held_back)
            && (*in_low_pass, *in_high_pass, *mid_dip, *reverb) == (o.in_low_pass, o.in_high_pass, o.mid_dip, o.reverb)
            && (*out_eq, *in_eq, *noise) == (o.out_eq, o.in_eq, o.noise)
            && (*in_delay_ms, *out_glide, *brake, *roll, *in_key) == (o.in_delay_ms, o.out_glide, o.brake, o.roll, o.in_key)
            && (in_rates, out_rates, out_tail, out_unsung_from_ms) == (&o.in_rates, &o.out_rates, &o.out_tail, &o.out_unsung_from_ms)
    }

    /// Where the tempo changes: from `tempo_ratio` to 1 over (start, length) ms of the transition, the bend or
    /// the ramp after the overlap.
    fn glide(&self) -> (f64, f64) {
        match self.bend {
            Some(b) => (b.start_ms as f64, (b.end_ms - b.start_ms).max(0) as f64),
            None => (self.duration_ms as f64, self.tempo_ramp_ms.max(0) as f64),
        }
    }

    /// The incoming track's speed `t_ms` into the transition (past its end too: the bend, or the ramp after
    /// the overlap).
    pub fn in_ratio_at(&self, t_ms: f64) -> f64 {
        if let Some(r) = self.rate_at(t_ms) {
            return r;
        }
        let (r, (from, len)) = (self.tempo_ratio, self.glide());
        if t_ms <= from {
            r
        } else if len <= 0.0 || t_ms >= from + len {
            1.0
        } else {
            r + (1.0 - r) * (t_ms - from) / len
        }
    }

    /// Incoming song time the deck plays in the first `t_ms` of the transition, the loop's repeats counted
    /// as played; none before `in_delay_ms`.
    pub fn in_played_ms(&self, t_ms: f64) -> f64 {
        let delay = self.in_delay_ms.max(0) as f64;
        (self.tempo_played_ms(t_ms.max(delay)) - self.tempo_played_ms(delay)).max(0.0)
    }

    /// Integrate the tempo from the start of the mix. Under a bend the
    /// outgoing deck follows it even while the incoming deck waits.
    fn tempo_played_ms(&self, t: f64) -> f64 {
        if !self.in_rates.is_empty() {
            return self.rates_played(t);
        }
        let (r, (from, len)) = (self.tempo_ratio, self.glide());
        if t <= from {
            return t * r;
        }
        let ramp = (t - from).min(len);
        from * r + ramp * (r + self.in_ratio_at(from + ramp)) / 2.0 + (t - from - ramp)
    }

    /// The speed `in_rates` give `t_ms` into the transition; None without them.
    fn rate_at(&self, t_ms: f64) -> Option<f64> {
        speed_at(&self.in_rates, t_ms)
    }

    /// Song time the `in_rates` play in the first `t_ms`.
    fn rates_played(&self, t_ms: f64) -> f64 {
        played(&self.in_rates, t_ms)
    }

    /// Only a plan carrying a pickup must describe the checked four-bar
    /// arrangement. Other loops can be shorter, longer or repeat more often.
    #[cfg(feature = "std")]
    pub(crate) fn valid_pickup(&self) -> bool {
        if self.loop_pickup.is_none() { return true; }
        let Some(l) = self.in_loop else { return false };
        self.pickup_bar_ms().is_some() && (1..=60_000).contains(&self.duration_ms)
            && (0..=self.duration_ms).contains(&self.in_delay_ms) && (0..=360_000_000).contains(&self.in_start_ms)
            && self.in_delay_ms + l.ms * (1 + i64::from(l.repeats)) <= self.duration_ms + 4
    }

    #[cfg(feature = "std")]
    pub(crate) fn pickup_bar_ms(&self) -> Option<i64> {
        let pickup = self.loop_pickup?;
        let l = self.in_loop?;
        if pickup.cue_ms != self.in_start_ms || pickup.slice_ms != l.ms || pickup.tempo_ratio != self.tempo_ratio
            || !(1_600..=16_000).contains(&l.ms) || !(1..=3).contains(&l.repeats)
            || !(0.5..=2.0).contains(&self.tempo_ratio) || !self.kind.beat_matched()
            || self.out_loop.is_some() || self.roll.is_some() || self.bend.is_some() || !self.in_rates.is_empty() {
            return None;
        }
        Some((l.ms + 2) / 4)
    }

    /// The loop's repeats, wall-clock ms.
    pub fn repeats_ms(&self) -> i64 {
        self.in_loop.map_or(0, |l| l.ms.max(0) * l.repeats.max(0) as i64)
    }

    /// Where the incoming song is `t_ms` into the transition, ms past `in_start_ms`: what it played, less the
    /// loop's repeats (it stands at the loop's end while they play).
    pub fn in_song_ms(&self, t_ms: f64) -> f64 {
        self.in_played_ms(t_ms) - self.looped_ms(t_ms) * self.tempo_ratio
    }

    /// What the output's clock reads of the incoming song `t_ms` into the transition, ms past `in_start_ms`: a loop's
    /// repeats are taken off from the start, so it runs evenly and reads the song's own time from the last round on.
    pub(crate) fn in_clock_ms(&self, t_ms: f64) -> f64 {
        self.in_played_ms(t_ms) - self.repeats_ms() as f64 * self.tempo_ratio
    }

    /// From when on [`TransitionPlan::in_clock_ms`] is within the incoming song, ms into the transition.
    pub(crate) fn in_clocked_ms(&self) -> i64 {
        let before = self.repeats_ms() as f64 * self.tempo_ratio - self.in_start_ms as f64;
        if before <= 0.0 { 0 } else { self.wall_of_tempo(before, self.in_delay_ms.max(0) as f64).ceil() as i64 + 1 }
    }

    /// Source of the sound at `t_ms`, relative to the incoming cue. The
    /// player repeats the first pass after stretching it. Song progress
    /// stays put during each replay, but the sound starts over.
    #[cfg(feature = "std")]
    pub(crate) fn in_sample_ms(&self, t_ms: f64) -> f64 {
        self.sampled(t_ms, |t| self.in_played_ms(t))
    }

    /// [`Self::in_sample_ms`], with `in_played_ms` given.
    #[cfg(feature = "std")]
    fn sampled(&self, t_ms: f64, in_played_ms: impl Fn(f64) -> f64) -> f64 {
        let Some(l) = self.in_loop else { return in_played_ms(t_ms) };
        let delay = self.in_delay_ms.max(0) as f64;
        let (elapsed, span) = (t_ms - delay, l.ms as f64);
        // Follow the donor in the last half beat, leaving song and display clocks continuous.
        if let Some(bar) = self.pickup_bar_ms().filter(|_| elapsed >= 0.0 && elapsed < self.repeats_ms() as f64) {
            let at = elapsed % span;
            if at >= span - (bar / 8) as f64 { return self.in_played_ms(delay + at - bar as f64); }
        }
        if span > 0.0 && elapsed >= span && elapsed < span * (l.repeats as f64 + 1.0) {
            return in_played_ms(delay + elapsed % span);
        }
        in_played_ms(t_ms) - self.looped_ms(t_ms) * self.tempo_ratio
    }

    /// How much of the loop's repeats has played `t_ms` into the transition, wall-clock ms.
    fn looped_ms(&self, t_ms: f64) -> f64 {
        match self.in_loop {
            Some(l) => (t_ms - self.in_delay_ms.max(0) as f64 - l.ms as f64).clamp(0.0, self.repeats_ms() as f64),
            None => 0.0,
        }
    }

    /// Both songs' clocks for as long as the plan stays as it is, to be read at many moments.
    #[cfg(feature = "std")]
    pub(crate) fn clocks(&self) -> Clocks<'_> {
        let tempo = Sums::of(&self.in_rates);
        let delay = self.in_delay_ms.max(0) as f64;
        Clocks { plan: self, before: self.tempo_played_ms(delay), delay, tempo, out: Sums::of(&self.out_rates) }
    }

    /// The transition time at which the incoming song's `song_ms` past `in_start_ms` is heard; a moment of the
    /// loop, the first time ([`TransitionPlan::in_song_ms`] inverted).
    pub fn wall_of_in_song(&self, song_ms: f64) -> f64 {
        let looped = self.in_loop.filter(|l| song_ms >= l.ms as f64 * self.tempo_ratio).map_or(0.0, |_| self.repeats_ms() as f64 * self.tempo_ratio);
        self.wall_of_tempo(song_ms + looped, self.in_delay_ms.max(0) as f64)
    }

    /// When the tempo curve has played `played_ms` since this deck started.
    fn wall_of_tempo(&self, played_ms: f64, delay_ms: f64) -> f64 {
        if played_ms <= 0.0 {
            return 0.0;
        }
        let (from, len) = self.glide();
        let glide = [Rate { at_ms: from, speed: self.tempo_ratio }, Rate { at_ms: from + len, speed: 1.0 }];
        let rates = if self.in_rates.is_empty() { &glide[..] } else { &self.in_rates[..] };
        time_played(rates, played_ms + played(rates, delay_ms))
    }

    /// The transition time at which the outgoing song's `song_ms` past `out_start_ms` is heard
    /// ([`TransitionPlan::out_song_ms`] inverted).
    pub fn wall_of_out_song(&self, song_ms: f64) -> f64 {
        // Before the transition it plays at its own speed.
        if song_ms <= 0.0 {
            return song_ms;
        }
        if !self.out_rates.is_empty() {
            return time_played(&self.out_rates, song_ms);
        }
        match (self.bend, self.out_glide) {
            (Some(_), _) if self.tempo_ratio > 0.0 => self.wall_of_tempo(song_ms * self.tempo_ratio, 0.0),
            (None, Some(g)) => {
                let (a, b) = (g.window.start_ms as f64, g.window.end_ms.max(g.window.start_ms) as f64);
                time_played(&[Rate { at_ms: a, speed: 1.0 }, Rate { at_ms: b, speed: g.to }], song_ms)
            }
            _ => song_ms,
        }
    }

    /// Outgoing song time heard `t_ms` into the transition, past its start: what [`Self::out_song_ms`] reads, through
    /// the loop.
    pub fn out_heard_ms(&self, t_ms: f64) -> f64 {
        let read = self.out_song_ms(t_ms);
        self.out_loop.map_or(read, |l| l.heard(read))
    }

    /// Where outgoing song time `song_ms` past the transition's start is heard, ms into it: through the loop, the first
    /// time it is.
    pub fn wall_of_out_heard(&self, song_ms: f64) -> f64 {
        self.wall_of_out_song(self.out_loop.map_or(song_ms, |l| l.read_of(song_ms)))
    }

    /// Where the outgoing song stops being heard, ms into the transition: where its fader is down (its fade's end, or
    /// its tail's) or its brake's read ends, the transition's end at the latest. Its deck is silent after it.
    pub fn out_heard_until_ms(&self) -> f64 {
        let len = self.duration_ms.max(0) as f64;
        let fade_end = if self.out_fade_start_ms < 0 || self.out_fade_end_ms < self.out_fade_start_ms { len } else { (self.out_fade_end_ms.max(0) as f64).min(len) };
        let fader = self.out_tail.map_or(fade_end, |t| fade_end.max((t.end_ms as f64).min(len)));
        // Its read between frames takes the one after where it stands too.
        let brake = self.brake.filter(|b| b.len_ms > 0).map_or(len, |b| b.start_ms.max(0) as f64 + b.read_ms() + 1.0);
        fader.min(brake)
    }

    /// Outgoing song time the engine holds for the transition, past its start: what it hears of it.
    pub fn out_held_ms(&self) -> f64 {
        let read = self.out_song_ms(self.out_heard_until_ms());
        self.out_loop.map_or(read, |l| l.held(read))
    }

    /// Outgoing song time read in the first `t_ms` of the transition (a loop's rounds counted as read on): its
    /// `out_rates` integrated; under a bend its speed is the incoming one over `tempo_ratio`.
    pub fn out_song_ms(&self, t_ms: f64) -> f64 {
        let t = t_ms.max(0.0);
        if !self.out_rates.is_empty() {
            return played(&self.out_rates, t);
        }
        match (self.bend, self.out_glide) {
            (Some(_), _) if self.tempo_ratio > 0.0 => self.tempo_played_ms(t) / self.tempo_ratio,
            (None, Some(g)) => {
                let (a, b) = (g.window.start_ms as f64, g.window.end_ms.max(g.window.start_ms) as f64);
                let ramp = (t.clamp(a, b) - a).max(0.0);
                let speed = |x: f64| if b > a { 1.0 + (g.to - 1.0) * x / (b - a) } else { g.to };
                t.min(a) + ramp * (1.0 + speed(ramp)) / 2.0 + (t - b).max(0.0) * g.to
            }
            _ => t,
        }
    }

    /// The outgoing speed `t_ms` into the transition.
    pub fn out_ratio_at(&self, t_ms: f64) -> f64 {
        if let Some(r) = speed_at(&self.out_rates, t_ms) {
            return r;
        }
        match (self.bend, self.out_glide) {
            (Some(_), _) if self.tempo_ratio > 0.0 => self.in_ratio_at(t_ms) / self.tempo_ratio,
            (None, Some(g)) => {
                let (a, b) = (g.window.start_ms as f64, g.window.end_ms as f64);
                if t_ms <= a {
                    1.0
                } else if t_ms >= b {
                    g.to
                } else {
                    1.0 + (g.to - 1.0) * (t_ms - a) / (b - a)
                }
            }
            _ => 1.0,
        }
    }

    /// The bend becomes a tempo ramp after the overlap, as long, both decks at their own speed until then: for a
    /// transition played other than whole from its start.
    pub fn unbend(&mut self) {
        if let Some(b) = self.bend.take() {
            self.tempo_ramp_ms = (b.end_ms - b.start_ms).max(0);
        }
    }
}

/// The speed `rates` give `t_ms` into the transition; None without them.
fn speed_at(rates: &[Rate], t_ms: f64) -> Option<f64> {
    let (first, last) = (rates.first()?, rates.last()?);
    if t_ms <= first.at_ms {
        return Some(first.speed);
    }
    if t_ms >= last.at_ms {
        return Some(last.speed);
    }
    let i = rates.partition_point(|k| k.at_ms <= t_ms);
    let (a, b) = (rates[i - 1], rates[i]);
    Some(a.speed + (b.speed - a.speed) * (t_ms - a.at_ms) / (b.at_ms - a.at_ms).max(1e-9))
}

/// Song time `rates` (not empty) play in the first `t_ms`: their speed integrated, piece by piece.
fn played(rates: &[Rate], t_ms: f64) -> f64 {
    let t = t_ms.max(0.0);
    let first = rates[0];
    let mut played = t.min(first.at_ms.max(0.0)) * first.speed;
    for w in rates.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= a.at_ms {
            break;
        }
        played += piece(a, b, t.min(b.at_ms));
    }
    let last = rates[rates.len() - 1];
    played + (t - last.at_ms.max(0.0)).max(0.0) * last.speed
}

/// [`TransitionPlan::in_sample_ms`] and [`TransitionPlan::out_heard_ms`], to the last bit, of a plan asked for hundreds of
/// moments: the beats its speeds follow are summed once.
#[cfg(feature = "std")]
pub(crate) struct Clocks<'a> {
    plan: &'a TransitionPlan,
    /// What the tempo has played as the incoming deck starts, and when that is.
    before: f64,
    delay: f64,
    tempo: Sums<'a>,
    out: Sums<'a>,
}

#[cfg(feature = "std")]
impl Clocks<'_> {
    pub(crate) fn in_sample_ms(&self, t_ms: f64) -> f64 {
        self.plan.sampled(t_ms, |t| {
            let t = t.max(self.delay);
            (self.tempo.played(t).unwrap_or_else(|| self.plan.tempo_played_ms(t)) - self.before).max(0.0)
        })
    }

    pub(crate) fn out_heard_ms(&self, t_ms: f64) -> f64 {
        let read = self.out.played(t_ms).unwrap_or_else(|| self.plan.out_song_ms(t_ms));
        self.plan.out_loop.map_or(read, |l| l.heard(read))
    }
}

/// [`played`] with the whole pieces summed ahead, in the same order.
#[cfg(feature = "std")]
struct Sums<'a> {
    rates: &'a [Rate],
    /// What has played by each knot. Empty without rates, or with knots out of order.
    by: Vec<f64>,
}

#[cfg(feature = "std")]
impl<'a> Sums<'a> {
    fn of(rates: &'a [Rate]) -> Self {
        let mut by = Vec::new();
        if let Some(first) = rates.first().filter(|_| rates.is_sorted_by(|a, b| a.at_ms <= b.at_ms)) {
            by.reserve_exact(rates.len());
            let mut sum = first.at_ms.max(0.0) * first.speed;
            by.push(sum);
            for w in rates.windows(2) {
                sum += piece(w[0], w[1], w[1].at_ms);
                by.push(sum);
            }
        }
        Self { rates, by }
    }

    fn played(&self, t_ms: f64) -> Option<f64> {
        let (first, last) = (self.rates.first()?, self.rates.last()?);
        let t = t_ms.max(0.0);
        // The knots passed: every piece between two of them is whole.
        let passed = self.rates.partition_point(|k| k.at_ms < t);
        let played = match passed {
            _ if self.by.is_empty() => return None,
            0 => t.min(first.at_ms.max(0.0)) * first.speed,
            n if n == self.rates.len() => self.by[n - 1],
            n => self.by[n - 1] + piece(self.rates[n - 1], self.rates[n], t),
        };
        Some(played + (t - last.at_ms.max(0.0)).max(0.0) * last.speed)
    }
}

/// Song time played from `a` to `end`, at `b` at the latest, the speed going evenly from one to the other.
fn piece(a: Rate, b: Rate, end: f64) -> f64 {
    let at_end = a.speed + (b.speed - a.speed) * (end - a.at_ms) / (b.at_ms - a.at_ms).max(1e-9);
    (end - a.at_ms) * (a.speed + at_end) / 2.0
}

/// When `rates` have played `song_ms`: [`played`] inverted, each piece solved for its moment. Beats are looked up this way
/// by the hundred for every mix that is weighed.
fn time_played(rates: &[Rate], song_ms: f64) -> f64 {
    let still = |speed: f64| speed.max(1e-6);
    let before = rates[0].at_ms.max(0.0) * rates[0].speed;
    if song_ms <= before {
        return song_ms / still(rates[0].speed);
    }
    let mut left = song_ms - before;
    for w in rates.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = (b.at_ms - a.at_ms).max(0.0);
        let piece = len * (a.speed + b.speed) / 2.0;
        if left <= piece && len > 0.0 {
            let gains = (b.speed - a.speed) / len;
            return a.at_ms + 2.0 * left / still(a.speed + (a.speed * a.speed + 2.0 * gains * left).max(0.0).sqrt());
        }
        left -= piece;
    }
    let last = rates[rates.len() - 1];
    last.at_ms.max(0.0) + left / still(last.speed)
}

#[cfg(test)]
mod tests {
    use super::{BassSwap, Bend, InLoop, MixMarks, MixSpan, Rate, Roll, Sweep, TransitionPlan};

    fn overlap() -> TransitionPlan {
        let mut p = crate::automix::plan::plan(None, None, 60_000, 60_000, &Default::default());
        (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (8_000, 4_000, 8_000, 1_000, 3_000);
        p
    }

    #[test]
    fn mixes_on_the_seek_bar() {
        let span = |start_ms, length_ms| Some(MixSpan { start_ms, length_ms });
        let cases = [
            (None, span(30_000, 10_000), 40_000, (0.0, 0.75)),
            (None, span(30_000, 20_000), 40_000, (0.0, 0.75)),
            (None, span(20_000, 5_000), 40_000, (0.0, 0.5)),
            (Some(10_000), None, 40_000, (0.25, 1.0)),
            (Some(10_000), span(30_000, 10_000), 40_000, (0.25, 0.75)),
            (Some(25_000), span(20_000, 5_000), 40_000, (0.5, 0.5)),
            (Some(10_000), span(10_000, 5_000), 0, (0.0, 1.0)),
            (Some(-5), span(50_000, 5_000), 40_000, (0.0, 1.0)),
        ];
        for (mix_in, mix_out, duration_ms, (into, out)) in cases {
            assert_eq!(MixMarks::of(mix_in, mix_out, duration_ms), MixMarks { into, out }, "{mix_in:?} {mix_out:?} of {duration_ms}");
        }
    }

    /// A file a little short moves only the end of the mix: what goes by the beat before that stays where it was, and
    /// nothing outlasts the song.
    #[test]
    fn a_mix_cut_short_draws_in_only_its_end() {
        let mut p = overlap();
        p.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 500, cut_hz: 200.0 });
        p.low_pass = Some(Sweep { start_ms: 7_000, end_ms: 8_000, from_hz: 20_000.0, to_hz: 300.0 });
        // The song plays on after it.
        p.roll = Some(Roll { start_ms: 3_000, end_ms: 3_900, beat_ms: 450.0, incoming: false, solo_finish: false });
        p.in_loop = Some(InLoop { ms: 1_900, repeats: 2 });
        p.bend = Some(Bend { start_ms: 2_000, end_ms: 8_000 });
        p.out_rates = vec![Rate { at_ms: 0.0, speed: 1.0 }, Rate { at_ms: 8_000.0, speed: 1.02 }];
        let mut q = p.clone();
        q.cut_short(7_899.5, 0.0);
        assert_eq!((q.duration_ms, q.out_fade_start_ms, q.out_fade_end_ms, q.in_fade_start_ms, q.in_fade_end_ms), (7_900, 4_000, 7_900, 1_000, 3_000));
        assert_eq!((q.bass_swap, q.roll, q.in_loop, q.bend, &q.out_rates), (p.bass_swap, p.roll, p.in_loop, p.bend, &p.out_rates));
        assert_eq!(q.low_pass.map(|s| (s.start_ms, s.end_ms)), Some((7_000, 7_900)));
        // The bass changes hands on its beat for as long as the song is there, and before the song's end if it is not: a
        // little sooner for a little missing, and never sooner than the faders are drawn in.
        let short = |end: i64| {
            let mut q = TransitionPlan { kind: super::TransitionKind::BeatMatched, ..p.clone() };
            q.cut_short(end as f64, 0.0);
            (q.bass_swap.map(|s| s.at_ms + s.len_ms).unwrap(), q.out_fade_start_ms)
        };
        for (end, at) in [(6_000, 4_500), (4_500, 4_500), (4_400, 4_300), (2_600, 1_463)] {
            assert_eq!(short(end).0, at, "over at {end}");
        }
        // No millisecond of the file makes another mix of it.
        for end in 100..8_000 {
            let (a, b) = (short(end), short(end + 1));
            assert!((a.0 - b.0).abs() <= 3 && (a.1 - b.1).abs() <= 3, "over at {end}: {a:?}, then {b:?}");
        }
        // Three seconds short, there is one round left and no time to roll into the drop.
        p.cut_short(5_000.0, 0.0);
        assert_eq!((p.duration_ms, p.out_fade_end_ms, p.roll, p.in_loop), (5_000, 5_000, None, Some(InLoop { ms: 1_900, repeats: 1 })));
        assert_eq!(p.bend, Some(Bend { start_ms: 2_000, end_ms: 8_000 }));
    }

    /// However early the song ends and whenever the next is due, the faders and the entry are inside the mix, in order,
    /// and the mix is no longer than planned.
    #[test]
    fn a_mix_cut_short_anywhere_holds_together() {
        for delay in (0..=8_000).step_by(400) {
            for (fade_end, tail, sent) in [(8_000, None, None), (5_000, None, None), (5_000, Some(7_000), None), (300, None, None), (5_000, None, Some(4_000))] {
                for end in (0..8_000).step_by(137) {
                    let mut p = overlap();
                    let send = sent.map(|end_ms| super::Window { start_ms: end_ms - 500, end_ms });
                    p.echo = sent.map(|_| super::Echo { delay_ms: 500, feedback: 0.45, wet_db: -5.0, band: None, duck: None, send });
                    (p.in_delay_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (delay, delay, (delay + 2_000).min(8_000));
                    (p.out_fade_start_ms, p.out_fade_end_ms) = (fade_end / 2, fade_end);
                    p.out_tail = tail.map(|end_ms| super::Tail { db: -12.0, end_ms });
                    let room = super::Window { start_ms: 3_000, end_ms: 5_000 };
                    p.reverb = Some(super::Reverb { send: room, decay_s: 3.0, wet_db: -6.0, low_cut_hz: 250.0, freeze_ms: 500, fill_break: false, phrase_db: None, landing_db: None });
                    p.kind = super::TransitionKind::BeatMatched;
                    p.bass_swap = Some(BassSwap { at_ms: 3_500, len_ms: 500, cut_hz: 200.0 });
                    let heard = p.out_heard_until_ms() as i64;
                    p.cut_short(end as f64, 0.0);
                    let what = format!("due at {delay}, heard until {heard}, over at {end}: {p:?}");
                    assert!((0..=8_000).contains(&p.duration_ms) && p.duration_ms >= end.min(heard), "{what}");
                    assert_eq!(p.out_heard_until_ms() as i64, end.min(heard), "{what}");
                    assert!(0 <= p.out_fade_start_ms && p.out_fade_start_ms <= p.out_fade_end_ms, "{what}");
                    assert!(p.in_delay_ms <= p.in_fade_start_ms && p.in_fade_start_ms <= p.in_fade_end_ms && p.in_fade_end_ms <= p.duration_ms, "{what}");
                    assert!(p.in_delay_ms == delay || (delay > end && p.in_delay_ms >= end), "{what}");
                    assert!(p.in_delay_ms - end.min(heard) <= (delay - heard).max(0) + 250, "{what}");
                    let lands = p.bass_swap.map(|s| s.at_ms + s.len_ms).unwrap();
                    assert!(if (delay..heard).contains(&4_000) && end >= 4_000 { lands == 4_000 } else { lands <= p.duration_ms.max(4_000) }, "{what}");
                    // What is sent never moves. It is left out once the file has none of it, and rings as long as planned.
                    assert_eq!(p.echo.map(|e| e.send), send.filter(|w| w.start_ms < end).map(Some), "{what}");
                    assert!(p.echo.is_none() || p.duration_ms - p.in_delay_ms == 8_000 - delay, "{what}");
                }
            }
        }
    }
}
