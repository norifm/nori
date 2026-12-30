//! Whether a song's ending gets a transition, with which next song and settings, and converting the
//! planner's answer (`automix::plan`) into the engine's [`Plan`].

use crate::automix::plan;
use crate::engine::Plan;
use crate::key::ItemKey;
use crate::played::Offers;
use crate::types::{AutoMixSettings, MixStyle, TrackAnalysis, TransitionKind, TransitionPlan};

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

/// `b` plays right after `a` on their album however they were queued: same album, not shuffled, and not
/// going back ([`goes_back`]). Such songs are never mixed.
///
/// Track and disc numbers need not be consecutive (real tags skip and omit them); only a known lower
/// disc or a lower track on the same disc means the album is not playing on.
pub(crate) fn follows_on_album(a: &WindowSong, b: &WindowSong, shuffling: bool) -> bool {
    if shuffling || a.album_id.is_none() || a.album_id != b.album_id {
        return false;
    }
    !goes_back(a, b)
}

/// `b` comes before `a` on their album, as far as both numbers are known. A song without a disc number
/// is not comparable with one that has it (Navidrome lists it first).
fn goes_back(a: &WindowSong, b: &WindowSong) -> bool {
    match (a.disc > 0, b.disc > 0) {
        (true, true) if b.disc != a.disc => b.disc < a.disc,
        (true, false) | (false, true) => false,
        _ => a.track > 0 && b.track > 0 && b.track < a.track,
    }
}

/// `current` is inside an album played in order ([`follows_on_album`] with a neighbour), for album gain
/// and gapless offload.
pub fn in_album_order(before: Option<&WindowSong>, current: &WindowSong, after: Option<&WindowSong>, shuffling: bool) -> bool {
    after.is_some_and(|n| follows_on_album(current, n, shuffling)) || before.is_some_and(|p| follows_on_album(p, current, shuffling))
}

/// The pair a transition would join, and the planner's settings for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub out: usize,
    pub next: usize,
    pub settings: AutoMixSettings,
    /// The two follow on their album in order ([`follows_on_album`]).
    pub on_album: bool,
}

impl Pick {
    /// Keep a whole album gapless when requested. Otherwise AutoMix can still recognize a continuous recording.
    pub fn gapless(&self, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64) -> bool {
        self.settings.gapless || (self.on_album && plan::runs_on(a, b, out_duration_ms, in_duration_ms))
    }
}

/// Why there is no transition; logged when it changes. Data rather than text since it is re-asked often.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Off { transitions_off: bool, auto_mix: bool, crossfade_s: i32 },
    NotInWindow,
    NothingAfter,
    Radio,
    Durations(i64, i64),
}

impl Skip {
    pub fn describe(&self, outgoing_id: &ItemKey) -> String {
        match *self {
            Skip::Off { transitions_off, auto_mix, crossfade_s } => format!("off (transitionsOff={transitions_off} autoMix={auto_mix} crossfadeSec={crossfade_s})"),
            Skip::NotInWindow => format!("{outgoing_id} not in the upcoming window"),
            Skip::NothingAfter => format!("nothing after {outgoing_id}"),
            Skip::Radio => "radio".into(),
            Skip::Durations(a, b) => format!("durations {a}/{b}"),
        }
    }
}

/// The pair and planner settings for mixing out of queue entry `outgoing`, given the play-order `window`
/// (previous song first) and its entries' sequence numbers `seqs`.
pub fn pick(prefs: &TransitionPrefs, transitions_off: bool, window: &[WindowSong], seqs: &[u64], outgoing: u64, shuffling: bool) -> Result<Pick, Skip> {
    if transitions_off || (!prefs.auto_mix && prefs.crossfade_s == 0) {
        return Err(Skip::Off { transitions_off, auto_mix: prefs.auto_mix, crossfade_s: prefs.crossfade_s });
    }
    // The previous song is in the window because decoding runs ahead: its ending may still be flowing.
    let out = seqs.iter().position(|&s| s == outgoing).ok_or(Skip::NotInWindow)?;
    let next = out + 1;
    let (o, n) = (window.get(out).ok_or(Skip::NotInWindow)?, window.get(next).ok_or(Skip::NothingAfter)?);
    if seqs.get(next).is_none() {
        return Err(Skip::NothingAfter);
    }
    if o.radio || n.radio {
        return Err(Skip::Radio);
    }
    if o.duration_ms <= 0 || n.duration_ms <= 0 {
        return Err(Skip::Durations(o.duration_ms, n.duration_ms));
    }
    let on_album = follows_on_album(o, n, shuffling);
    let settings = AutoMixSettings { gapless: prefs.keep_albums && on_album, out_tag_bpm: o.tag_bpm, in_tag_bpm: n.tag_bpm, ..prefs.mix() };
    Ok(Pick { out, next, settings, on_album })
}

/// Whether an ending can be played on without its singer: the player's word for the plan out of a queue entry
/// ([`crate::engine::Host::parting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parting {
    /// Not known yet: a plan that needs it is offered beside one that does not.
    #[default]
    Open,
    /// It is at hand.
    Ready,
    /// It will not be.
    Refused,
}

/// The plan between two songs, and the one to take instead once the old song's ending is at hand without its singer, where
/// that one is better.
pub fn plans(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings, parting: Parting) -> (TransitionPlan, Option<Box<TransitionPlan>>) {
    plans_telling(a, b, out_ms, in_ms, s, parting, None)
}

/// [`plans`], telling what the first of the two was chosen from.
pub fn plans_telling(
    a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings, parting: Parting, mut told: Option<&mut Offers>,
) -> (TransitionPlan, Option<Box<TransitionPlan>>) {
    let mut plan = |part_singers| {
        if let Some(told) = &mut told {
            **told = Offers::default();
        }
        plan::plan_telling(a, b, out_ms, in_ms, &AutoMixSettings { part_singers, ..s.clone() }, told.as_deref_mut())
    };
    if parting == Parting::Refused {
        return (plan(false), None);
    }
    let best = plan(true);
    if parting == Parting::Ready || best.out_unsung_from_ms.is_none() {
        return (best, None);
    }
    (plan(false), Some(Box::new(best)))
}

/// The engine plan for a planner answer; `None` for gapless.
pub fn engine_plan(p: &TransitionPlan, incoming_id: &ItemKey) -> Option<Plan> {
    if p.kind == TransitionKind::Gapless || !p.valid_pickup() {
        return None;
    }
    Some(Plan { incoming_id: incoming_id.clone(), mixer: p.clone(), awaits_analysis: false, parted: None })
}

/// An analysis of `heard_ms` covers the whole `expected_ms` song (0: unknown). A cut-short analysis must
/// not be stored.
pub fn whole_song(heard_ms: i64, expected_ms: i64) -> bool {
    expected_ms <= 0 || (heard_ms - expected_ms).abs() <= WHOLE_SLACK_MS
}

/// Allowed decoded-vs-server length difference (encoder padding, rounding).
const WHOLE_SLACK_MS: i64 = 3_000;

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs() -> TransitionPrefs {
        TransitionPrefs {
            auto_mix: true,
            crossfade_s: 0,
            auto_mix_max_s: 12,
            beat_match: true,
            max_tempo_change_pct: 6.0,
            bass_swap: true,
            filter_effects: true,
            keep_pitch: true,
            keep_albums: true,
            replay_gain: false,
            style: MixStyle::ShortBlend,
        }
    }

    fn song(id: &str, album: Option<&str>, track: i32) -> WindowSong {
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: 200_000, album_id: album.map(ItemKey::own), disc: 1, track, tag_bpm: 0.0, radio: false }
    }

    #[test]
    fn what_is_not_mixed() {
        let w = [song("a", None, 1), song("b", None, 2)];
        assert!(pick(&TransitionPrefs { auto_mix: false, ..prefs() }, false, &w, &[1, 2], 1, false).is_err());
        assert!(pick(&prefs(), true, &w, &[1, 2], 1, false).is_err(), "the output forbids touching samples");
        assert!(pick(&TransitionPrefs { auto_mix: false, crossfade_s: 4, ..prefs() }, false, &w, &[1, 2], 1, false).is_ok());

        // Radio and unknown lengths not mixed.
        let mut w = [song("a", None, 1), song("b", None, 2)];
        w[1].radio = true;
        assert_eq!(pick(&prefs(), false, &w, &[1, 2], 1, false).unwrap_err(), Skip::Radio);
        w[1].radio = false;
        w[0].duration_ms = 0;
        assert_eq!(pick(&prefs(), false, &w, &[1, 2], 1, false).unwrap_err(), Skip::Durations(0, 200_000));
    }

    #[test]
    fn pair_is_outgoing_and_next() {
        let w = [song("before", None, 1), song("a", None, 1), song("b", None, 1)];
        let seqs = [7, 8, 9];
        let p = pick(&prefs(), false, &w, &seqs, 8, false).unwrap();
        assert_eq!((p.out, p.next), (1, 2));
        let p = pick(&prefs(), false, &w, &seqs, 7, false).unwrap();
        assert_eq!((p.out, p.next), (0, 1));
        assert_eq!(pick(&prefs(), false, &w, &seqs, 9, false).unwrap_err(), Skip::NothingAfter);
        assert_eq!(pick(&prefs(), false, &w, &seqs, 4, false).unwrap_err(), Skip::NotInWindow);
        // The same song queued twice: each entry ends into what follows it.
        let w = [song("a", None, 1), song("a", None, 1), song("b", None, 1)];
        assert_eq!(pick(&prefs(), false, &w, &seqs, 8, false).map(|p| (p.out, p.next)), Ok((1, 2)));
        assert_eq!(pick(&prefs(), false, &w, &seqs, 7, false).map(|p| (p.out, p.next)), Ok((0, 1)));
    }

    #[test]
    fn album_order() {
        let w = [song("a", Some("x"), 3), song("b", Some("x"), 4)];
        assert!(!pick(&TransitionPrefs { keep_albums: false, ..prefs() }, false, &w, &[1, 2], 1, false).unwrap().settings.gapless);
        assert!(in_album_order(None, &w[0], Some(&w[1]), false) && in_album_order(Some(&w[0]), &w[1], None, false));
        assert!(!in_album_order(None, &song("c", None, 1), None, false));
        let in_order = |a: WindowSong, b: WindowSong| pick(&prefs(), false, &[a, b], &[1, 2], 1, false).unwrap().settings.gapless;
        let tagged = |id: &str, disc: i32, track: i32| WindowSong { disc, ..song(id, Some("x"), track) };
        assert!(in_order(tagged("a", 1, 3), tagged("b", 1, 4)));
        assert!(in_order(tagged("a", 1, 2), tagged("b", 1, 4)), "a track left out");
        assert!(in_order(tagged("a", 1, 12), tagged("b", 2, 1)), "on to the next disc");
        assert!(in_order(tagged("a", 1, 12), tagged("b", 2, 2)), "the next disc's first track left out");
        assert!(in_order(tagged("a", 1, 10), tagged("b", 2, 11)), "numbered on across the discs");
        assert!(!in_order(tagged("a", 2, 1), tagged("b", 1, 2)), "back to the disc before");
        assert!(in_order(tagged("a", 1, 0), tagged("b", 1, 0)), "no track numbers at all");
        assert!(in_order(tagged("a", 1, 3), tagged("b", 1, 0)), "the next one's track number left out");
        assert!(in_order(tagged("a", 1, 0), tagged("b", 1, 7)), "this one's track number left out");
        assert!(in_order(tagged("a", 1, 3), tagged("b", 0, 4)), "the next one's disc left out");
        assert!(in_order(tagged("a", 0, 3), tagged("b", 0, 4)), "no disc numbers at all");
        assert!(in_order(tagged("a", 1, 0), tagged("b", 2, 0)), "on to the next disc, no track numbers");
        assert!(in_order(tagged("a", 1, 0), tagged("b", 3, 0)), "a disc left out");
        assert!(in_order(tagged("a", 1, 9), tagged("b", 0, 2)), "a lower track, one disc not known: nothing to compare");
        assert!(in_order(tagged("a", 0, 2), tagged("b", 1, 1)), "the song with no disc listed first, as Navidrome lists it");
        // Going back, where both numbers say so, still counts.
        assert!(!in_order(tagged("a", 2, 0), tagged("b", 1, 0)), "back to the disc before");
        assert!(!in_order(tagged("a", 1, 7), tagged("b", 1, 3)), "back to an earlier track");
        assert!(!in_order(tagged("a", 0, 7), tagged("b", 0, 3)), "back to an earlier track, no discs");
        assert!(in_order(tagged("a", 1, 7), tagged("b", 1, 7)), "the same number twice is not going back");
        assert!(!in_order(tagged("a", 1, 0), WindowSong { album_id: Some(ItemKey::own("y")), ..tagged("b", 1, 0) }), "another album");
        let elsewhere = Some(ItemKey { source: Some("nd2".into()), id: "x".into() });
        assert!(!in_order(tagged("a", 1, 3), WindowSong { album_id: elsewhere, ..tagged("b", 1, 4) }), "the same album id in another source");
        assert!(!pick(&prefs(), false, &[tagged("a", 1, 0), tagged("b", 1, 0)], &[1, 2], 1, true).unwrap().settings.gapless, "shuffled");
        assert!(!in_order(tagged("a", 1, 12), tagged("b", 1, 1)), "the album queued twice: its end and its start again");
        assert!(!in_album_order(Some(&tagged("p", 1, 5)), &tagged("c", 1, 2), Some(&tagged("n", 1, 1)), false), "ReplayGain's album gain likewise");
        assert!(in_album_order(Some(&tagged("p", 1, 1)), &tagged("c", 1, 2), None, false));
    }

    #[test]
    fn plain_crossfade() {
        let w = [song("a", None, 1), song("b", None, 2)];
        let s = pick(&TransitionPrefs { auto_mix: false, crossfade_s: 5, ..prefs() }, false, &w, &[1, 2], 1, false).unwrap().settings;
        assert_eq!(s.max_transition_s, 5.0);
        assert!(!s.beat_match && !s.bass_swap && !s.filter_effects && !s.match_loudness);
        let s = pick(&TransitionPrefs { replay_gain: true, ..prefs() }, false, &w, &[1, 2], 1, false).unwrap().settings;
        assert!(!s.match_loudness, "replaygain already levels them");

    }

    #[test]
    fn whole_song_tolerance() {
        assert!(whole_song(241_000, 240_000) && whole_song(10_000, 0));
        assert!(!whole_song(90_000, 240_000));
    }
}
