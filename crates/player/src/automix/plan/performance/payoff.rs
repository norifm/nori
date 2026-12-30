//! Follow the new song for 8 to 16 bars after the old one leaves. A hit
//! can land well and still go nowhere once it has to stand by itself.
//! The bars and stems are already measured. Anything they don't cover
//! is unknown, never a collapse. A long breakdown may return later than
//! a mix is rewarded for, so a fall is followed as far as it was measured.

use super::super::{MIN_BPM_CONFIDENCE, MIN_STABILITY, ear, grid_ok, moves};
use super::{Edge, TrackAnalysis, TransitionPlan, db, edge_power};
use crate::automix::mixer::deck_source_ms;

/// The phrase that has to be measured, and the furthest one rewarded.
/// It is also the longest common break: the song returns on the next bar.
const PHRASE: usize = 8;
const REACH: usize = 16;
/// Bars in a row that make a groove, or its absence, a section.
const SECTION: usize = 4;
/// The old deck no longer carries the music below this gain (-12 dB).
const GONE: f64 = 0.25;
/// A bar at full strength, against the whole song.
const FULL_DB: f32 = -6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Payoff {
    /// The groove that arrived still runs through the first solo phrase.
    Sustains,
    /// A lighter opening or a short break leads to a lasting groove.
    PaysOff,
    /// The arrival empties out, and nothing takes its place through the
    /// end of a sixteen-bar break or in any bar measured after it. The
    /// song can still return later than that.
    Collapses,
}

#[derive(Clone, Copy, Default)]
struct Bar {
    level: f32,
    low: f32,
    pulse: f32,
    drums: f64,
    band: f64,
    sung: bool,
}

impl Bar {
    fn holds(&self) -> bool {
        self.level >= FULL_DB && self.low >= FULL_DB && self.pulse >= 0.5
    }

    /// A singer, or an instrument about as strong as the arrival's band,
    /// can carry a passage without the drums.
    fn led(&self, arrival: &Bar) -> bool {
        self.sung || self.band >= (arrival.band - 4.0).max(-12.0)
    }

    /// Both the whole mix and the drum stem have to fall away.
    fn empty(&self, arrival: &Bar) -> bool {
        !self.holds() && !self.led(arrival) && self.level <= arrival.level - 6.0
            && self.low <= arrival.low - 6.0 && self.drums <= arrival.drums - 8.0
    }
}

/// Incoming bars on a grid that can be trusted, with stem levels
/// relative to the recording's loudness.
struct Bars<'a> {
    b: &'a TrackAnalysis,
    parts: [&'a [u8]; 3],
    scale: f64,
}

impl<'a> Bars<'a> {
    fn of(b: &'a TrackAnalysis) -> Option<Self> {
        // The opening's own grid places its bars. Fall back to the
        // grid of the whole song only where there is no local one.
        let steady = if b.intro_bpm > 0.0 {
            b.intro_bpm.is_finite() && b.intro_bpm_confidence >= MIN_BPM_CONFIDENCE && b.intro_stability >= MIN_STABILITY
        } else { grid_ok(b) };
        let head = b.head.as_ref()?;
        if !steady || head.parts.len() != 4 * Edge::LEVELS || !(-60.0..0.0).contains(&b.lufs) { return None; }
        Some(Self { b, parts: [ear::DRUMS, ear::BAND, ear::VOICE].map(|part| head.part(part)), scale: 10f64.powf(-0.1 * f64::from(b.lufs)) })
    }

    fn start(&self, i: usize) -> Option<i64> {
        self.b.intro_bars.get(i).map(|bar| bar.start_ms)
    }

    /// Length of a bar that keeps time with its neighbor.
    fn len(&self, i: usize) -> Option<i64> {
        let gap = |i: usize| Some(self.start(i + 1)? - self.start(i)?);
        let before = i.checked_sub(1).and_then(gap);
        let len = gap(i).or(before)?;
        ((1_000..=4_000).contains(&len) && before.is_none_or(|x| x.abs_diff(len) <= 100)).then_some(len)
    }

    fn at(&self, ms: f64) -> Option<usize> {
        let i = self.b.intro_bars.partition_point(|bar| bar.start_ms as f64 <= ms).checked_sub(1)?;
        (ms < (self.start(i)? + self.len(i)?) as f64).then_some(i)
    }

    fn read(&self, i: usize) -> Option<Bar> {
        let bar = self.b.intro_bars.get(i)?;
        let (start, end) = (bar.start_ms, bar.start_ms + self.len(i)?);
        if self.b.intro_grid_to_ms > 0 && (start < self.b.intro_grid_from_ms || end > self.b.intro_grid_to_ms + 100)
            || ![bar.level_db, bar.low_db, bar.pulse, bar.voice].iter().all(|x| x.is_finite()) { return None; }
        let range = usize::try_from(start / Edge::LEVEL_MS).ok()?..usize::try_from(end / Edge::LEVEL_MS).ok()?;
        let [drums, band, voice] = self.parts.map(|part| part.get(range.clone()));
        let mean = |levels: &[u8]| db(self.scale * levels.iter().map(|&x| edge_power(x)).sum::<f64>() / levels.len() as f64);
        let voice = voice?;
        let up = voice.iter().filter(|&&x| -0.5 * f32::from(x) >= self.b.lufs - moves::LEAD_UNDER_DB).count();
        Some(Bar {
            level: bar.level_db, low: bar.low_db, pulse: bar.pulse, drums: mean(drums?), band: mean(band?),
            sung: bar.voice >= 0.3 || 3 * up >= voice.len(),
        })
    }
}

/// When the incoming song is by itself and reads straight on: the old
/// deck is down for good, and neither a loop nor a roll holds it back.
fn alone_from(p: &TransitionPlan, hand: i64, gains: impl Fn(f64) -> (f64, f64)) -> f64 {
    let hand = hand.max(0) as f64;
    let mut exit = p.out_heard_until_ms().max(hand);
    let step = ((exit - hand) / 300.0).max(Edge::LEVEL_MS as f64);
    while exit - step >= hand && gains(exit - step).0 <= GONE { exit -= step; }
    let looped = p.in_loop.map_or(0, |l| p.in_delay_ms.max(0) + l.ms.max(0) + p.repeats_ms());
    let rolled = p.roll.filter(|r| r.incoming).map_or(0, |r| r.end_ms);
    exit.max(looped.max(rolled) as f64)
}

pub(super) fn after(p: &TransitionPlan, b: &TrackAnalysis, hand: i64, gains: impl Fn(f64) -> (f64, f64)) -> Option<Payoff> {
    let song = Bars::of(b)?;
    // Look in the middle of the bar on the wall clock. A cue can sit a
    // few ms before the downbeat, and a loop can repeat an earlier bar.
    let near = song.at(deck_source_ms(p, true, hand as f64)?)?;
    let half = 0.5 * song.len(near)? as f64 / p.in_ratio_at(hand as f64);
    let arrival = song.read(song.at(deck_source_ms(p, true, hand as f64 + half)?)?)?;

    let solo = deck_source_ms(p, true, alone_from(p, hand, gains))?;
    // Less than a quarter of a bar late still counts as its downbeat.
    let near = song.at(solo)?;
    let late = solo - song.start(near)? as f64;
    let first = near + usize::from(late > 0.25 * song.len(near)? as f64);
    let bars: Vec<Bar> = (first..).map_while(|i| song.read(i)).collect();
    if bars.len() < PHRASE { return None; }
    let last = first + bars.len() - 1;
    let end = song.start(last)? + song.len(last)?;
    // The first drop is looked for beyond the opening minute. One that
    // comes after the last bar here is a return we know about.
    judge(&arrival, &bars).filter(|&next| next != Payoff::Collapses || b.drop_ms < end)
}

fn judge(arrival: &Bar, bars: &[Bar]) -> Option<Payoff> {
    let promised = arrival.holds();
    let empty = |bar: &Bar| bar.empty(arrival);
    if promised && !empty(&bars[0]) && bars[..PHRASE].iter().filter(|bar| bar.holds()).count() >= 6
        && !bars[..PHRASE].windows(2).any(|pair| pair.iter().all(empty)) { return Some(Payoff::Sustains); }

    let groove = bars[..bars.len().min(REACH)].windows(SECTION).position(|run| run.iter().all(Bar::holds));
    if let Some(at) = groove.filter(|&at| at > 0) {
        // The approach has to be music as well. The return must bring
        // back the bass, as one louder drum fill resolves nothing.
        let approach = &bars[..at];
        let low = approach[at.saturating_sub(2)..].iter().map(|bar| bar.low).fold(f32::MIN, f32::max);
        let alive = |bar: &Bar| bar.level >= -16.0 && (bar.pulse >= 0.5 || bar.led(arrival));
        let pause = approach.iter().filter(|bar| !alive(bar)).count();
        let lifts = bars[at..at + 2].iter().all(|bar| bar.low - low >= 6.0);
        return (lifts && pause <= if promised { SECTION } else { 0 }).then_some(Payoff::PaysOff);
    }

    // Only rule out a return after following a sixteen-bar break to the
    // bar where it would end. A new lead establishes the song just as
    // well as a new groove.
    let fall = bars.windows(SECTION).take(SECTION).position(|run| run.iter().all(empty)).filter(|_| promised)?;
    if bars.len() <= fall + REACH { return None; }
    let stands = |bar: &Bar| bar.holds() || bar.led(arrival);
    // One strong bar can be a stray hit, except at the end, where it
    // may be the first of a return we can't follow.
    let recovers = bars[fall + SECTION..].windows(2).any(|pair| pair.iter().all(stands)) || bars.last().is_some_and(stands);
    (!recovers).then_some(Payoff::Collapses)
}

#[cfg(test)]
mod tests {
    use super::super::super::blank;
    use super::super::{Performance, deck_gains};
    use super::*;
    use crate::types::{AutoMixSettings, BarProfile, BassSwap, InLoop, MixStyle, TransitionKind};

    const BAR: i64 = 2_000;

    /// One character per bar. F: full groove, l: light drums, .: empty,
    /// v: singer alone, g: guitar alone.
    fn song(form: &str) -> TrackAnalysis {
        let n = Edge::LEVELS;
        let mut parts = vec![120; 4 * n];
        let mut bars = Vec::new();
        for (i, c) in form.chars().enumerate() {
            let (level_db, low_db, pulse, [drums, band, voice]) = match c {
                'F' => (0.0, 0.0, 1.0, [32, 40, 120]),
                'l' => (-7.0, -14.0, 0.75, [48, 48, 120]),
                'v' => (-9.0, -20.0, 0.0, [100, 100, 36]),
                'g' => (-9.0, -20.0, 0.0, [100, 42, 120]),
                _ => (-14.0, -20.0, 0.0, [100, 76, 120]),
            };
            bars.push(BarProfile { start_ms: i as i64 * BAR, level_db, low_db, pulse, repeat8: Some(0.8), ..Default::default() });
            for (part, level) in [(ear::DRUMS, drums), (ear::BASS, drums), (ear::BAND, band), (ear::VOICE, voice)] {
                for x in parts[part * n..(part + 1) * n].iter_mut().skip(10 * i).take(10) { *x = level; }
            }
        }
        TrackAnalysis {
            duration_ms: 180_000, silence_end_ms: 180_000, lufs: -14.0, bpm: 120.0, bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4,
            intro_bpm: 120.0, intro_bpm_confidence: 0.9, intro_stability: 0.9, intro_bars: bars,
            head: Some(Edge { levels: vec![30; n], highs: vec![52; n], mids: vec![40; n], bass_percent: vec![30; n], parts, ..Default::default() }),
            ..Default::default()
        }
    }

    /// The groove changes hands on bar 6 and the old song is out by bar 8.
    fn mix() -> TransitionPlan {
        let mut p = blank(TransitionKind::BeatMatched, 164_000, 8_000, 8_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 3_900, len_ms: 100, cut_hz: 180.0 });
        p
    }

    fn heard(p: &TransitionPlan, b: &TrackAnalysis) -> Option<Payoff> {
        after(p, b, 4_000, deck_gains(p))
    }

    fn form(solo: &str) -> Option<Payoff> {
        heard(&mix(), &song(&format!("llllllFF{solo}")))
    }

    #[test]
    fn an_arrival_has_to_last_or_lead_somewhere() {
        assert_eq!(form("FFFFFFFFFFFFFFFF"), Some(Payoff::Sustains));
        assert_eq!(form("FFF.FFFFFFFFFFFF"), Some(Payoff::Sustains), "one bar of rest is a fill");
        assert_eq!(form("................."), Some(Payoff::Collapses));
        assert_eq!(form("FF................."), Some(Payoff::Collapses), "a two-bar crest");
        assert_eq!(form(".....F..........."), Some(Payoff::Collapses), "one hit is no return");
        assert_eq!(form("................F....."), Some(Payoff::Collapses), "nor is one after the break");
        assert_eq!(heard(&mix(), &song("llllllllllllFFFFFFFFFFFF")), Some(Payoff::PaysOff));
        assert_eq!(heard(&mix(), &song("llllllllllllllllllllllll")), None, "nothing was promised");
        assert_eq!(heard(&mix(), &song("........................")), None);
    }

    #[test]
    fn a_break_or_a_lead_is_part_of_the_song() {
        assert_eq!(form("....FFFFFFFFFFFF"), Some(Payoff::PaysOff));
        // A long breakdown may be right for the song. It earns nothing
        // here, but an audible return rules out a collapse.
        assert_eq!(form("........FFFFFFFF"), None);
        assert_eq!(form("............FFFF"), None);
        assert_eq!(form("...............F"), None, "a return on the last bar we follow");
        for lead in ["vvvvvvvvvvvvvvvv", "gggggggggggggggg", "....vvvvvvvv....", "..gg..gg..gg..gg"] {
            assert_eq!(form(lead), None, "{lead}");
        }
        // Later in the song a breakdown belongs to the arrangement.
        assert_eq!(form("FFFFF..........."), None);
    }

    #[test]
    fn a_long_break_is_followed_to_its_return() {
        // Back on bar 16, on bar 17, and after a crest of three bars.
        for solo in ["...............FFFF", "................FFFF", "FFF................FFF", "................vvvv", "....................FF"] {
            assert_eq!(form(solo), None, "{solo}");
        }
        assert_eq!(form("................F"), None, "a return on the last bar measured");
        // The break is as long, but the opening ends before it does.
        assert_eq!(form("................"), None);
        assert_eq!(form("FFF................"), None);

        // Nothing in the opening minute shows the end of a 32-bar break.
        let mut b = song("llllllFF......................");
        assert_eq!(heard(&mix(), &b), Some(Payoff::Collapses));
        b.drop_ms = 12_000;
        assert_eq!(heard(&mix(), &b), Some(Payoff::Collapses), "the song has already dropped");
        b.drop_ms = 40_000;
        assert_eq!(heard(&mix(), &b), Some(Payoff::Collapses), "the bars show no such drop");
        b.drop_ms = 72_000;
        assert_eq!(heard(&mix(), &b), None, "it returns after 28 bars");
    }

    #[test]
    fn the_break_is_as_long_on_every_deck_clock() {
        // The loop leaves the song on bar 7, the slower deck on bar 8 and
        // the plain mix on bar 9. The break starts on bar 10 for all.
        let mut looped = mix();
        looped.in_loop = Some(InLoop { ms: 4_000, repeats: 1 });
        let mut slow = mix();
        slow.tempo_ratio = 0.8;
        let [short, back, gone] = ["", "FF", ".."].map(|end| song(&format!("FFFFFFFFF................{end}")));
        for p in [mix(), slow, looped] {
            assert_eq!(heard(&p, &short), None);
            assert_eq!(heard(&p, &back), None);
            assert_eq!(heard(&p, &gone), Some(Payoff::Collapses));
        }
    }

    #[test]
    fn what_was_not_measured_is_unknown() {
        assert_eq!(form("..............."), None, "bar 16 could still bring it back");
        assert_eq!(form("FFFFFFFF"), Some(Payoff::Sustains));
        assert_eq!(form("FFFFFFF"), None);
        for tail in ["FFFFFFFFFFFFFFFF", "................."] {
            let whole = song(&format!("llllllFF{tail}"));
            assert!(heard(&mix(), &whole).is_some());
            let unknown = |change: &dyn Fn(&mut TrackAnalysis)| {
                let mut b = whole.clone();
                change(&mut b);
                assert_eq!(heard(&mix(), &b), None);
            };
            unknown(&|b| b.intro_stability = 0.3);
            unknown(&|b| b.intro_bpm_confidence = 0.2);
            unknown(&|b| (b.intro_bpm, b.bpm) = (0.0, 0.0));
            unknown(&|b| b.intro_grid_to_ms = 24_000);
            unknown(&|b| b.intro_bars[10].start_ms += 300);
            unknown(&|b| b.intro_bars[10].level_db = f32::NAN);
            unknown(&|b| b.intro_bars.clear());
            unknown(&|b| b.head.as_mut().unwrap().parts.clear());
            unknown(&|b| b.head = None);
            unknown(&|b| b.lufs = 0.0);
        }
    }

    #[test]
    fn the_profile_and_the_drums_must_agree_on_a_collapse() {
        let mut b = song("llllllFF.................");
        assert_eq!(heard(&mix(), &b), Some(Payoff::Collapses));
        let drums = ear::DRUMS * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[drums + 80..drums + 250].fill(32);
        assert_eq!(heard(&mix(), &b), None);
    }

    #[test]
    fn follow_the_bars_the_listener_hears() {
        // The fall is three bars after the exit at native speed.
        let b = song("FFFFFFFFFFF.................");
        assert_eq!(heard(&mix(), &b), Some(Payoff::Collapses));
        // A repeated phrase or a slower deck reaches it later. Neither
        // may be judged on the bars of a plain read.
        let mut p = mix();
        p.in_loop = Some(InLoop { ms: 4_000, repeats: 1 });
        assert_eq!(heard(&p, &b), None);
        p = mix();
        p.tempo_ratio = 0.8;
        assert_eq!(heard(&p, &b), None);
        p = mix();
        p.in_delay_ms = 4_000;
        assert_eq!(heard(&p, &b), None);

        // Two empty bars under the old song are over before it leaves.
        let b = song("FFFFFFF.FFFFFFFFFFFFFFFF");
        assert_eq!(heard(&mix(), &b), Some(Payoff::Sustains));
        // A tail too faint to hold up the mix doesn't delay the exit.
        let b = song("FFFFFFFFF...................");
        p = mix();
        p.duration_ms = 16_000;
        p.out_tail = Some(crate::types::Tail { db: -24.0, end_ms: 16_000 });
        assert!(alone_from(&p, 4_000, deck_gains(&p)) <= 8_000.0);
        assert_eq!(heard(&p, &b), Some(Payoff::Collapses));
        p.out_tail = None;
        p.out_fade_start_ms = 14_000;
        p.out_fade_end_ms = 16_000;
        assert!(alone_from(&p, 4_000, deck_gains(&p)) > 14_000.0);
    }

    #[test]
    fn shuffle_scores_the_payoff_and_never_promotes_a_collapse() {
        let mut a = song("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFF");
        a.tail = a.head.clone();
        let score = |form: &str| Performance::scored(&a, &song(form), &mix(), Some(1.0)).unwrap();
        // The learned model hears four seconds on either side of the
        // handoff and eight in all. Those are identical in each song.
        let sustained = score("llllllFFFFFFFFFFFFFFFFFF");
        let long_break = score("llllllFFFF............FF");
        let returns_late = score("llllllFFFF................FF");
        let collapsed = score("llllllFFFF..................");
        assert_eq!(sustained.payoff, Some(Payoff::Sustains));
        assert_eq!((long_break.payoff, returns_late.payoff), (None, None));
        assert_eq!(returns_late.adjustment(), long_break.adjustment());
        assert_eq!(collapsed.payoff, Some(Payoff::Collapses));
        assert_eq!((sustained.score, long_break.score), (long_break.score, collapsed.score));
        assert_eq!(long_break.adjustment(), long_break.adjustment);
        assert!(collapsed.adjustment() <= long_break.adjustment() - 0.25);
        assert!(sustained.can_replace && long_break.can_replace && !collapsed.can_replace);
        assert!(!collapsed.preferred(10.0, || unreachable!()));
        assert!(!collapsed.safe_change_from(long_break));
        // The extra evidence cannot widen the range of the adjustment.
        let extreme = |adjustment, payoff| Performance { adjustment, payoff: Some(payoff), ..sustained }.adjustment();
        assert_eq!((extreme(0.1, Payoff::Sustains), extreme(0.1, Payoff::PaysOff)), (0.18, 0.18));
        assert_eq!(extreme(0.75, Payoff::PaysOff), 0.75);
        assert_eq!(extreme(-0.80, Payoff::Collapses), -0.80);
    }

    #[test]
    fn a_lasting_groove_does_not_make_a_weak_match_usable() {
        use super::super::USABLE;
        let mut a = song("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFF");
        a.tail = a.head.clone();
        let score = |form: &str, fit| Performance::scored(&a, &song(form), &mix(), Some(fit)).unwrap();
        let [lasts, falls] = ["llllllFFFFFFFFFFFFFFFFFF", "llllllFFFF.................."];
        // The learned part depends on the fit. Step to where the two meet.
        let total = |fit: f64| fit + score(lasts, fit).adjustment;
        let edge = (-200..200).map(|i| f64::from(i) * 0.01).find(|&fit| total(fit) >= USABLE).unwrap();
        let (weak, usable) = (score(lasts, edge - 0.01), score(lasts, edge));
        assert_eq!((weak.payoff, usable.payoff), (None, Some(Payoff::Sustains)));
        assert!(edge - 0.01 + weak.adjustment() < USABLE);
        assert_eq!(usable.adjustment(), usable.adjustment + 0.08);
        // A collapse still counts against either.
        for fit in [edge - 0.01, edge] { assert_eq!(score(falls, fit).payoff, Some(Payoff::Collapses)); }
        // Without a grade there is nothing to lift.
        assert_eq!(Performance::measure(&a, &song(lasts), &mix()).unwrap().payoff, Some(Payoff::Sustains));
    }

    #[test]
    fn a_collapse_loses_the_next_turn_only_in_the_full_dj_assessment() {
        use super::super::super::{assess, plan};
        use crate::automix::flow::{Ends, Waiting, next};
        let mut a = song("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFF");
        a.tail = a.head.clone();
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let check = |b: &TrackAnalysis, s: &AutoMixSettings| assess(&a, b, a.duration_ms, b.duration_ms, s);
        let cue = |b: &TrackAnalysis| plan(Some(&a), Some(b), a.duration_ms, b.duration_ms, &s);
        // Both open alike and break down. Only one ever comes back.
        let [falls, returns] = ["......", "FFFFFF"].map(|end| song(&format!("FFFFFFFFFFFF............{end}")));
        let payoff = |b: &TrackAnalysis| check(b, &s).playback.unwrap().performance.unwrap().payoff;
        assert!(cue(&falls).sounds_same(&cue(&returns)));
        assert_eq!((payoff(&falls), payoff(&returns)), (Some(Payoff::Collapses), None));
        assert_eq!(check(&falls, &s).musical_fit, check(&returns, &s).musical_fit);
        let songs = [&falls, &returns];
        let ends = songs.map(Ends::of);
        let near = ends.each_ref().map(|ends| Waiting { ends: Some(ends), passed: 0, free: true });
        let end = Ends::of(&a);
        assert_eq!(next(&end, &near, &s, |i| check(songs[i], &s).score()), 1);
        // The fit alone is a tie, which leaves the queue as it was.
        assert_eq!(next(&end, &near, &s, |i| check(songs[i], &s).musical_fit), 0);
        for other in [AutoMixSettings { style: MixStyle::ShortBlend, ..s.clone() }, AutoMixSettings { filter_effects: false, ..s.clone() }] {
            assert!(check(&falls, &other).playback.is_none());
            assert_eq!(check(&falls, &other).score(), check(&returns, &other).score());
        }
    }
}
