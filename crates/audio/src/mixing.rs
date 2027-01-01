//! The transition and analysis data a plugin can inspect or replace.

use crate::key::ItemKey;
use crate::types::{TrackAnalysis, TransitionKind, TransitionPlan};

/// The kinds of transition a plugin may plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proposed {
    Gapless,
    Crossfade,
    BeatMatched,
    EchoOut,
    /// A short fade at the planned point.
    Cut,
}

/// A transition a plugin plans, as the plugin API has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Proposal {
    pub kind: Proposed,
    pub out_start_ms: i64,
    pub duration_ms: i64,
    pub in_start_ms: i64,
    pub tempo_ratio: f64,
    pub bass_swap: bool,
    /// A low-pass sweep over the outgoing song.
    pub filter: bool,
}

/// A plugin's view of a song's analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct Refined {
    pub bpm: f64,
    pub bpm_confidence: f32,
    /// Camelot code, 0 unknown.
    pub key: i32,
    pub intro_end_ms: i64,
    pub outro_start_ms: i64,
    /// Beat times, ms.
    pub beats: Vec<i64>,
    pub lufs: f32,
}

/// Where plugins answer for AutoMix. None everywhere keeps nori's answers.
pub trait Mixing: Send + Sync {
    /// Whether a plugin can change which songs mix.
    fn decides_mixes(&self) -> bool { true }
    /// Whether a plugin can refine a song's measured loudness.
    fn refines_analysis(&self) -> bool { true }
    /// Whether songs `outgoing` and `incoming` mix at all; nori's answer is `nori` (its same-album rule).
    fn mixes(&self, outgoing: &ItemKey, incoming: &ItemKey, nori: bool) -> Option<bool>;
    /// The transition out of `outgoing` into `incoming`, given their analyses and nori's plan.
    fn plan(&self, outgoing: &ItemKey, incoming: &ItemKey, out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, nori: &TransitionPlan) -> Option<Proposal>;
    /// Song `song`'s analysis as a plugin refines it.
    fn refine(&self, song: &ItemKey, analysis: &TrackAnalysis) -> Option<Refined>;
}

/// What a planned transition kind is to a plugin.
pub fn proposed_kind(kind: TransitionKind) -> Proposed {
    match kind {
        TransitionKind::Gapless => Proposed::Gapless,
        TransitionKind::EqualPowerFade
        | TransitionKind::MixRampFade
        | TransitionKind::FilterRide
        | TransitionKind::FilterOut
        | TransitionKind::Brake
        | TransitionKind::ReverbWash
        | TransitionKind::BeatlessBlend => Proposed::Crossfade,
        TransitionKind::BeatMatched | TransitionKind::LoopRamp => Proposed::BeatMatched,
        TransitionKind::EchoOut => Proposed::EchoOut,
        TransitionKind::Cut => Proposed::Cut,
    }
}

/// `a`'s beat times, ms, from its grid.
pub fn beat_times(a: &TrackAnalysis) -> Vec<i64> {
    if a.bpm <= 0.0 || !a.bpm.is_finite() {
        return Vec::new();
    }
    let period = 60_000.0 / a.bpm;
    (0..).map(|n| a.beat_offset_ms + n as f64 * period).take_while(|ms| *ms < a.duration_ms as f64).map(|ms| ms.round() as i64).collect()
}
