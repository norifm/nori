//! Recent handoffs on the arranged part of a shuffle. Preserve a groove
//! across tracks. Break a pattern only when there is a good way out.

use super::super::plan::PlaybackCheck;
use crate::types::{TransitionKind, TransitionPlan};

/// Handoffs remembered. With the one being chosen, an arc of six.
const ARC: usize = 5;
/// The latest handoffs in which a familiar sound counts as a repeat.
const FAMILIAR: usize = 3;
/// A change in the drums that is heard as a lift or a release, dB. Also
/// beyond the difference between two passages of one settled song.
const STEP_DB: f32 = 3.0;
/// A singer above this level fills the handoff, dB.
const SUNG_DB: f32 = -18.0;

/// Signed change in the drums and the presence of the next singer
/// around the actual transfer, both relative to the recordings' levels.
#[derive(Clone, Copy, Default, Debug)]
pub(in crate::automix) struct Shape {
    drums_db: f32,
    voice_db: f32,
    overlap_s: f32,
    accent: Option<Accent>,
    /// The drums of the next song once it plays in full. None if they
    /// were not measured or don't settle.
    groove_db: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Accent { Roll, Loop, Brake, Echo, Rise }

impl Shape {
    pub(in crate::automix) fn of(p: &TransitionPlan, drums_db: f64, voice_db: f64) -> Self {
        let accent = if p.brake.is_some() { Some(Accent::Brake) }
            else if p.roll.is_some() { Some(Accent::Roll) }
            else if p.in_loop.is_some() || p.out_loop.is_some() { Some(Accent::Loop) }
            else if p.echo.is_some() { Some(Accent::Echo) }
            else if p.noise.is_some() { Some(Accent::Rise) }
            else { None };
        let overlap_s = (p.out_heard_until_ms() - p.in_heard_ms() as f64).max(0.0) / 1000.0;
        Self { drums_db: drums_db as f32, voice_db: voice_db as f32, overlap_s: overlap_s as f32, accent, groove_db: None }
    }

    pub(in crate::automix) fn settling(self, groove_db: Option<f64>) -> Self {
        Self { groove_db: groove_db.map(|db| db as f32), ..self }
    }

    fn resembles(self, other: Self) -> bool {
        // Repeating a conspicuous effect stands out even at a different
        // tempo. For ordinary blends compare the musical results instead.
        if self.accent.is_some() || other.accent.is_some() { return self.accent == other.accent; }
        (self.drums_db - other.drums_db).abs() <= 5.0
            && (self.voice_db - other.voice_db).abs() <= 8.0
            && (self.overlap_s - other.overlap_s).abs() <= 4.0 + self.overlap_s.min(other.overlap_s) * 0.35
    }

    /// The old song stops dead instead of handing its groove on.
    fn stops(self) -> bool {
        matches!(self.accent, Some(Accent::Brake | Accent::Echo))
    }
}

#[derive(Clone, Copy)]
struct Link {
    from: u64,
    to: u64,
    kind: TransitionKind,
    shape: Option<Shape>,
}

/// A prediction for the current queue, most recent first. Each link
/// describes the exact two entries, including repeated recordings.
#[derive(Clone, Copy, Default)]
pub struct Run {
    recent: [Option<Link>; ARC],
}

impl Run {
    pub fn record(&mut self, from: u64, to: u64, check: Option<PlaybackCheck>) {
        let Some(check) = check else { *self = Self::default(); return };
        if self.recent[0].is_some_and(|last| last.to != from) { *self = Self::default(); }
        self.recent.rotate_right(1);
        self.recent[0] = Some(Link { from, to, kind: check.kind, shape: check.performance.map(|p| p.shape) });
    }

    /// Keep only the contiguous suffix still present in play order.
    /// A skip or manual edit can invalidate a forecast without moving
    /// the last arranged song itself.
    pub fn resume(&mut self, mut backwards: impl Iterator<Item = u64>, actual: Option<TransitionKind>) -> Option<TransitionKind> {
        let mut to = backwards.next();
        for i in 0..self.recent.len() {
            let from = backwards.next();
            let valid = self.recent[i].is_some_and(|link| from == Some(link.from) && to == Some(link.to)
                && (i > 0 || actual.is_none_or(|kind| kind == link.kind)));
            if !valid { self.recent[i..].fill(None); break; }
            to = from;
        }
        actual.or_else(|| self.recent[0].map(|link| link.kind))
    }

    fn repeated(&self, shape: Shape) -> bool {
        let mut matches = self.recent.iter().take(FAMILIAR).map(|link| link.and_then(|l| l.shape).is_some_and(|old| shape.resembles(old)));
        // A second roll in quick succession is conspicuous. Ordinary
        // crossovers need two similar recent arrivals to establish a pattern.
        if shape.accent.is_some() { return matches.take(2).any(|same| same); }
        matches.next() == Some(true) && matches.any(|same| same)
    }

    /// Repeated tension can outlast changes in the transition itself.
    /// Two successive rises (or retreats) followed by another one call
    /// for a chance to level out. Preserve deliberately steady passages.
    fn resolves(&self, current: Shape, alternate: Shape) -> bool {
        let [Some(a), Some(b), ..] = self.recent.map(|link| link.and_then(|l| l.shape)) else { return false };
        let direction = current.drums_db.signum();
        let same_slope = [a, b, current].iter().all(|s| s.drums_db * direction >= STEP_DB);
        let dense = [a, b, current].iter().all(|s| s.voice_db > SUNG_DB);
        (same_slope && alternate.drums_db * direction <= 1.) || (dense && alternate.voice_db < -26.)
    }

    /// The level a build has reached, if it still waits for its release.
    /// Compare the songs themselves. An old song that fades out makes any
    /// next one a lift, and a quiet intro makes it a release, while the
    /// set stays where it was. The build may pause or climb slowly, but
    /// has to gain two steps over at least three songs. An unknown song
    /// could have been the release, so nothing before it counts.
    fn built_to(&self) -> Option<f32> {
        let songs = self.recent.map(|link| { let shape = link?.shape?; Some((shape.stops(), shape.groove_db?)) });
        let known = songs.iter().position(Option::is_none).unwrap_or(ARC);
        // Oldest first. `step` is the last level counted as a lift.
        let (mut lifts, mut step, mut peak) = (0, f32::INFINITY, f32::NEG_INFINITY);
        for &(stopped, level) in songs[..known].iter().rev().flatten() {
            if stopped || level <= peak - STEP_DB { (lifts, step, peak) = (0, level, level); }
            if level >= step + STEP_DB { (lifts, step) = (lifts + 1, level); }
            else if lifts == 0 { step = step.min(level); }
            peak = peak.max(level);
        }
        songs[0].filter(|_| lifts >= 2).map(|(_, level)| level)
    }

    /// Only a song with clearly lighter drums throughout answers a build.
    /// An effect does not, and neither does a quiet intro, a singer in
    /// place of the drums or an entry that sounds like another lift.
    fn completes(&self, current: Shape, alternate: Shape) -> bool {
        let (Some(level), Some(on), Some(release)) = (self.built_to(), current.groove_db, alternate.groove_db) else { return false };
        !current.stops() && on > level - STEP_DB
            && alternate.accent.is_none() && alternate.drums_db < STEP_DB
            && release <= level - STEP_DB && on - release > 5.0
            && alternate.voice_db <= current.voice_db.max(SUNG_DB)
    }

    /// Whether `alternate` suits the run better than `current`, by sound
    /// alone. A sound heard repeatedly is never the answer.
    fn invites(&self, current: Shape, alternate: Shape) -> bool {
        !self.repeated(alternate) && (self.resolves(current, alternate) || self.completes(current, alternate)
            || self.repeated(current) && !current.resembles(alternate))
    }

    pub fn contrasts(&self, current: Option<PlaybackCheck>, alternate: Option<PlaybackCheck>) -> bool {
        let Some(old) = current.and_then(|c| c.performance) else { return false };
        let Some(next) = alternate.filter(|c| c.clear_pickup).and_then(|c| c.performance) else { return false };
        next.safe_change_from(old) && self.invites(old.shape, next.shape)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TransitionKind::{BeatMatched, EchoOut, FilterRide};

    fn check(kind: TransitionKind) -> Option<PlaybackCheck> {
        Some(PlaybackCheck { kind, performance: None, clear_pickup: true })
    }

    #[test]
    fn only_a_contiguous_suffix_of_the_forecast_survives_queue_edits() {
        let mut run = Run::default();
        run.record(20, 21, check(BeatMatched));
        run.record(21, 22, check(FilterRide));
        run.record(22, 23, check(EchoOut));
        assert_eq!(run.resume([23, 22, 21, 20].into_iter(), None), Some(EchoOut));
        assert!(run.recent[2].is_some());
        // A duplicate of the same recording with a different sequence
        // number is a different predecessor.
        assert_eq!(run.resume([23, 22, 24, 20].into_iter(), None), Some(EchoOut));
        assert!(run.recent[1].is_none());
        assert_eq!(run.resume([23, 24].into_iter(), None), None);
        run.record(24, 25, check(EchoOut));
        assert_eq!(run.resume([25, 24].into_iter(), Some(FilterRide)), Some(FilterRide));
        assert!(run.recent[0].is_none());
        run.record(25, 26, check(BeatMatched));
        run.record(26, 27, None);
        assert!(run.recent.iter().all(Option::is_none));
    }

    #[test]
    fn similar_sounding_arrivals_count_across_techniques() {
        let quiet = Shape { voice_db: -34., overlap_s: 15., ..Default::default() };
        let vocal = Shape { voice_db: -10., ..quiet };
        let lift = Shape { drums_db: 8., ..quiet };
        let roll = Shape { accent: Some(Accent::Roll), ..quiet };
        let mut run = Run::default();
        let link = |shape, kind| Some(Link { from: 0, to: 1, shape: Some(shape), kind });
        run.recent[0] = link(quiet, BeatMatched);
        assert!(!run.repeated(quiet));
        run.recent[1] = link(roll, BeatMatched);
        run.recent[2] = link(quiet, FilterRide);
        assert!(run.repeated(quiet));
        assert!(run.repeated(Shape { accent: Some(Accent::Roll), ..vocal }));
        assert!(!run.repeated(vocal));
        assert!(!run.repeated(lift));
        assert!(!run.repeated(Shape { overlap_s: 3., ..quiet }));
    }

    fn drums(drums_db: f32) -> Shape {
        Shape { drums_db, voice_db: -30., overlap_s: 15., ..Default::default() }
    }

    /// A handoff into a song that keeps its drums at `groove_db`.
    fn settled(drums_db: f32, groove_db: f32) -> Shape {
        Shape { groove_db: Some(groove_db), ..drums(drums_db) }
    }

    /// A run of `shapes`, oldest first, between entries 0, 1, 2...
    fn heard(shapes: &[Option<Shape>]) -> Run {
        let mut run = Run::default();
        for (i, &shape) in shapes.iter().enumerate() {
            run.recent.rotate_right(1);
            run.recent[0] = Some(Link { from: i as u64, to: i as u64 + 1, kind: BeatMatched, shape });
        }
        run
    }

    /// A run of songs at these levels, oldest first, each entered without a change in the drums.
    fn set(levels: &[f32]) -> Run {
        heard(&levels.iter().map(|&db| Some(settled(0., db))).collect::<Vec<_>>())
    }

    #[test]
    fn a_build_across_songs_awaits_its_release() {
        let (hold, release) = (settled(0., -4.), settled(-6., -11.));
        // Steps, a pause in any place, and a climb too slow to notice at any one handoff.
        for levels in [&[-12., -8., -4.][..], &[-12., -12., -8., -4.], &[-12., -8., -9., -4., -5.], &[-13., -11., -9., -7., -5.]] {
            assert!(set(levels).invites(hold, release), "{levels:?}");
        }
        // The queue may just as well go on building.
        assert!(set(&[-12., -8., -4.]).invites(settled(4., -1.), release));
        for levels in [
            &[][..], &[-4.], &[-12., -4.], // one lift
            &[-5., -4., -6., -4., -5.], // a steady groove
            &[-10., -5., -10., -5., -4.], // lifts taken back
            &[-12., -8., -4., -11., -10.], // already released
            &[-12., -8., -4., -11., -4.], // the next build has only begun
        ] {
            assert_eq!(set(levels).built_to(), None, "{levels:?}");
        }
    }

    #[test]
    fn faded_outros_do_not_add_up_to_a_build() {
        // Every old song fades, so every handoff lifts the drums. The songs themselves stay level.
        let faded = heard(&[Some(settled(9., -5.)); ARC]);
        assert!(!faded.completes(settled(9., -5.), settled(-6., -12.)));
        // The other way around, a build shows even if fades and quiet intros hide it at the handoffs.
        let hidden = heard(&[settled(-4., -12.), settled(0., -8.), settled(-5., -4.)].map(Some));
        assert!(hidden.completes(settled(0., -4.), settled(-6., -12.)));
    }

    #[test]
    fn only_a_lighter_song_completes_an_arc() {
        let run = set(&[-12., -8., -4.]);
        let (hold, release) = (settled(0., -4.), settled(-6., -11.));
        assert!(run.completes(hold, release));
        // A quiet intro before the same groove, or before something that doesn't settle.
        assert!(!run.completes(hold, settled(-20., -4.)));
        assert!(!run.completes(hold, drums(-20.)));
        // Neither a small dip, a trick, another lift nor a singer in place of the drums.
        assert!(!run.completes(hold, settled(-6., -6.)));
        assert!(!run.completes(hold, settled(6., -11.)));
        for accent in [Accent::Roll, Accent::Loop, Accent::Brake, Accent::Echo, Accent::Rise] {
            assert!(!run.completes(hold, Shape { accent: Some(accent), ..release }));
        }
        assert!(!run.completes(hold, Shape { voice_db: -10., ..release }));
        assert!(run.completes(Shape { voice_db: -10., ..hold }, Shape { voice_db: -10., ..release }));
        // The current choice releases by itself, or nobody knows where it goes.
        assert!(!run.completes(settled(0., -8.), settled(-6., -15.)));
        assert!(!run.completes(Shape { accent: Some(Accent::Echo), ..hold }, release));
        assert!(!run.completes(drums(0.), release));
        // A fall at the handoff itself still has to sound new.
        let near = settled(-4.5, -11.);
        let level = set(&[-12., -8., -4.]);
        assert!(level.completes(hold, near) && !level.invites(hold, near));
    }

    #[test]
    fn an_unknown_song_or_a_queue_edit_breaks_the_arc() {
        let [low, mid, high] = [-12., -8., -4.].map(|db| Some(settled(0., db)));
        assert!(heard(&[None, low, mid, high]).built_to().is_some());
        // Neither an unmeasured handoff nor a song that never settles is a step or a release.
        for unknown in [None, Some(drums(5.))] {
            assert!(heard(&[low, mid, unknown, high]).built_to().is_none());
            assert!(heard(&[low, mid, high, unknown]).built_to().is_none());
        }
        // The old song stopped dead in the middle.
        let echo = Some(Shape { accent: Some(Accent::Echo), ..settled(0., -8.) });
        assert!(heard(&[low, echo, high]).built_to().is_none());

        let run = heard(&[low, low, mid, mid, high]);
        let mut same = run;
        same.resume((0..=5).rev(), None);
        assert_eq!(same.built_to(), Some(-4.));
        // The songs at the bottom no longer come before the rest.
        let mut edited = run;
        edited.resume([5, 4, 3, 2, 9, 0].into_iter(), None);
        assert!(edited.built_to().is_none());
        let mut skipped = run;
        skipped.record(7, 8, check(BeatMatched));
        assert!(skipped.built_to().is_none());
        skipped = run;
        skipped.record(5, 6, None);
        assert!(skipped.built_to().is_none());
    }

    #[test]
    fn a_longer_memory_does_not_make_old_sounds_familiar() {
        let (quiet, lift) = (Some(drums(0.)), Some(drums(8.)));
        assert!(heard(&[quiet, lift, quiet]).repeated(drums(0.)));
        assert!(!heard(&[quiet, quiet, lift, lift, quiet]).repeated(drums(0.)));
    }

    /// A handoff the real planner calls safe, with the given change in the drums.
    fn safe(shape: Shape) -> Option<PlaybackCheck> {
        use crate::types::{BarProfile, Edge, TrackAnalysis};
        let mut parts = vec![44; Edge::LEVELS * 4];
        parts[3 * Edge::LEVELS..].fill(120); // Nobody sings.
        let edge = Edge {
            levels: vec![30; Edge::LEVELS], mids: vec![30; Edge::LEVELS], highs: vec![52; Edge::LEVELS], parts,
            bass_percent: (0..Edge::LEVELS).map(|i| 30 + 8 * (i % 2) as u8).collect(), ..Default::default()
        };
        let song = TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, mixramp_end_ms: 200_000, lufs: -14., beats_per_bar: 4,
            bpm: 120., bpm_confidence: 0.9, stability: 0.9, intro_bpm: 120., outro_bpm: 120., intro_bpm_confidence: 0.9,
            outro_bpm_confidence: 0.9, intro_stability: 0.8, outro_stability: 0.9, head: Some(edge.clone()), tail: Some(edge),
            intro_bars: vec![BarProfile { repeat8: Some(0.9), ..Default::default() }], ..Default::default()
        };
        let mut check = crate::automix::plan::assess(&song, &song, song.duration_ms, song.duration_ms, &dj(None)).playback.unwrap();
        let performance = check.performance.as_mut().unwrap();
        assert!(performance.safe_change_from(*performance));
        performance.shape = shape;
        Some(check)
    }

    fn dj(previous: Option<TransitionKind>) -> crate::types::AutoMixSettings {
        let style = crate::types::MixStyle::Dj;
        crate::types::AutoMixSettings { style, previous, max_tempo_change_pct: style.tempo_pct(), ..Default::default() }
    }

    /// Handoff `i` of an arc, unlike any other in length: only the build can invite a change.
    fn distinct(i: usize, groove_db: f32) -> Shape {
        Shape { overlap_s: 15. + 12. * (i + 1) as f32, ..settled(0., groove_db) }
    }

    /// The song picked of a level handoff, a slightly weaker release and a poor mix, their exits graded `exits`.
    fn picked(run: &Run, release: Option<PlaybackCheck>, exits: [Option<f64>; 2]) -> usize {
        use crate::automix::flow::{next_in_run, Audition, Ends, Waiting};
        let song = Ends::of(&crate::types::TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, bpm: 120., bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4, ..Default::default()
        });
        let near = [Waiting { ends: Some(&song), passed: 0, free: true }; 3];
        let checks = [safe(settled(0., -4.)), release, None];
        next_in_run(&song, &near, &dj(Some(BeatMatched)), None, |i| Some([1.5, 1.45, 0.3][i]), |_, i, _| exits[i], |i, ask| match ask {
            Audition::Contrast { current } => run.contrasts(checks[current], checks[i]),
            _ => false,
        })
    }

    #[test]
    fn a_waiting_release_changes_the_queue_only_with_a_way_out() {
        let arc = |levels: [f32; 4]| heard(&std::array::from_fn::<_, 4, _>(|i| Some(distinct(i, levels[i]))));
        let (built, release, good) = (arc([-12., -8., -4., -5.]), safe(settled(-6., -11.)), [Some(1.4); 2]);
        assert_eq!(picked(&built, release, good), 1);
        assert_eq!(picked(&arc([-5., -4., -6., -5.]), release, good), 0, "nothing was built");
        // A song that falls quiet and leads nowhere is no release.
        assert_eq!(picked(&built, release, [Some(1.4), Some(0.6)]), 0);
        assert_eq!(picked(&built, release, [Some(1.4), None]), 0);
        assert_eq!(picked(&built, release.map(|c| PlaybackCheck { clear_pickup: false, ..c }), good), 0);
        assert_eq!(picked(&built, safe(settled(-2., -6.)), good), 0);
        assert_eq!(picked(&built, safe(settled(-20., -4.)), good), 0, "a quiet intro");
    }

    #[test]
    fn an_arc_lasts_across_refills_of_one_song_each() {
        // The queue arranges the tenth song ahead as each song starts, and tells the run the entries
        // from the one playing on.
        let release = safe(settled(-6., -11.));
        let mut run = Run::default();
        for (from, db) in [-12., -8., -4., -5.].into_iter().enumerate() {
            let last = from as u64 + 20;
            assert_eq!(run.resume((last - 9..=last).rev(), None).is_some(), from > 0);
            run.record(last, last + 1, safe(distinct(from, db)));
        }
        let resumed = |queue: &[u64]| { let mut run = run; run.resume(queue.iter().rev().copied(), None); run };
        assert_eq!(picked(&resumed(&[15, 16, 17, 18, 19, 20, 21, 22, 23, 24]), release, [Some(1.4); 2]), 1);
        // A song added by hand in the middle of the build.
        assert_eq!(picked(&resumed(&[16, 17, 18, 19, 20, 21, 90, 22, 23, 24]), release, [Some(1.4); 2]), 0);
    }
}
