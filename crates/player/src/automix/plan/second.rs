//! A second arrangement of the same pair. The window search hears dozens of cues and only its best one goes on, so every
//! later step can only repair or revoice that one. Every other window that is a different mix and keeps what the first one
//! keeps goes on beside it. They have been finished and heard already: nothing is searched for.

use super::{HOLE_FREE, Found, Matched, SWAY_FREE_PCT, TransitionPlan, Window, bar_ms, ear, last_line, moves, opening_cost, protection, story, warp};
use crate::played::Veto;
use crate::types::{AutoMixSettings, Edge, TrackAnalysis};

/// Another phrase of the old song, another cue in the new one, in bars, or another length, seconds and share. Less is the
/// same mix nudged.
const PHRASE_BARS: f64 = 4.0;
const CUE_BARS: f64 = 2.0;
const LENGTH_MORE_S: f64 = 8.0;
const LENGTH_MORE: f64 = 1.5;
/// Two places closer than this are one, ms.
const SAME_MS: f64 = 200.0;
/// What the total of the second one has to be better by: one block of 200 ms in what is heard costs as much.
const GAIN: f64 = 1.0;
/// Beats this long out of time pass unheard, seconds, and so much more strain on the tempo, percent.
const APART_S: f64 = 0.2;
const STRAIN_PCT: f64 = 1.0;
/// Both counts come in blocks of 200 ms, so a bar is as near as they get to one, seconds.
const HALF_BLOCK_S: f64 = Edge::LEVEL_MS as f64 / 2_000.0;
/// Under its own loudness an opening is still heard, dB.
const AUDIBLE_DB: f32 = 10.0;

/// Where a mix leaves the old song, comes into the new one and changes over in it, and how long both are heard, ms.
struct Shape { exit: f64, cue: f64, hit: f64, long: f64, loops: [bool; 2] }

impl Shape {
    fn of(p: &TransitionPlan) -> Self {
        let hit = p.bass_swap.map_or(p.in_fade_end_ms, |s| s.at_ms + s.len_ms);
        Self {
            exit: protection::heard_to(p), cue: p.in_start_ms as f64, hit: p.in_start_ms as f64 + p.in_song_ms(hit as f64),
            long: p.out_heard_until_ms() - p.in_heard_ms() as f64, loops: [p.in_loop.is_some(), p.out_loop.is_some()],
        }
    }

    fn of_window(w: &Window) -> Self {
        Self { exit: w.out_at(w.dur), cue: w.in_start, hit: w.in_start + w.swap, long: w.dur, loops: [w.in_loop.is_some(), w.out_loop > 0.0] }
    }

    fn differs(&self, o: &Self, (a, b): (f64, f64)) -> bool {
        let apart = |x: f64, y: f64, least: f64| (x - y).abs() >= least - SAME_MS;
        let (short, long) = (self.long.min(o.long), self.long.max(o.long));
        apart(self.exit, o.exit, PHRASE_BARS * a) || apart(self.cue, o.cue, CUE_BARS * b) || apart(self.hit, o.hit, CUE_BARS * b)
            || long - short >= LENGTH_MORE_S * 1000.0 && long >= LENGTH_MORE * short || self.loops != o.loops
    }
}

/// Whether a listener would call `p` and `q` two arrangements.
pub(super) fn differs(p: &TransitionPlan, q: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    Shape::of(p).differs(&Shape::of(q), (bar_ms(a), bar_ms(b)))
}

/// Seconds of the new song before `cue` that can be heard on the recording.
fn opening_s(b: &TrackAnalysis, cue: f64) -> f64 {
    let blocks = (cue / Edge::LEVEL_MS as f64).max(0.0) as usize;
    b.head.as_ref().map_or(0, |h| h.levels.iter().take(blocks).filter(|&&v| -0.5 * f32::from(v) >= b.lufs - AUDIBLE_DB).count()) as f64 * Edge::LEVEL_MS as f64 / 1000.0
}

/// What the window search measured of a finished mix, all of it costs. Kept for each one, so it is a few numbers.
#[derive(Clone, Copy)]
pub(super) struct Traits { pub heard: ear::Heard, pub cut: f64, pub overlap: f64, pub opening: f64, pub sway: f64, pub strain: f64, pub hole: f64, pub apart: f64, pub story: f64 }

impl Traits {
    /// Whether `next` loses nothing of either song, its beat or its tempo that this one keeps.
    fn allows(&self, next: &Self) -> bool {
        let (h, n) = (&self.heard, &next.heard);
        next.cut <= self.cut && next.overlap <= self.overlap && n.voices_s <= h.voices_s && n.cut_s <= h.cut_s && n.holes_s <= h.holes_s
            && -n.dip_db <= (-h.dip_db).max(4.0) + 1.0 && next.opening <= self.opening && next.story <= self.story
            && next.sway <= self.sway.max(SWAY_FREE_PCT) && next.strain <= self.strain + STRAIN_PCT && next.apart <= self.apart.max(APART_S)
            && next.hole <= self.hole.max(HOLE_FREE)
    }
}

/// Earlier exits can multiply the grid searches, especially on malformed bar
/// lists. Limit only the extra comparisons, never the main search or last line.
const SEARCHES: usize = 64;
const ARRANGEMENTS: usize = 512;

/// Bound the variable parts of a retained plan, including dense tempo curves.
pub(super) fn fits(p: &TransitionPlan) -> bool {
    p.in_rates.capacity() <= 512 && p.out_rates.capacity() <= 512 && p.reason.capacity() <= 1024
}

pub(super) struct Tried<'a> { pub w: &'a Window, pub worth: f64, pub is: Traits, pub plan: TransitionPlan }

/// The windows one search has heard, and which of them is ahead.
pub(super) struct Runner<'a> { b: &'a TrackAnalysis, tried: Vec<Tried<'a>>, first: Option<(&'a Window, Traits)> }

impl<'a> Runner<'a> {
    pub(super) fn new(b: &'a TrackAnalysis) -> Self { Self { b, tried: Vec::new(), first: None } }

    pub(super) fn heard(&mut self, w: &'a Window, worth: f64, is: Traits, plan: &TransitionPlan, leads: bool) {
        if leads { self.first = Some((w, is)); }
        if fits(plan) { self.tried.push(Tried { w, worth, is, plan: plan.clone() }); }
    }

    /// All that are other arrangements than the search's own and as safe. Two of them may be nudges of each other: the
    /// finished one can keep to a limit by a beat where a better placed neighbor does not.
    pub(super) fn others(self, a: &TrackAnalysis) -> Vec<Tried<'a>> {
        let Some((first, limits)) = self.first else { return Vec::new() };
        let (shape, bars) = (Shape::of_window(first), (bar_ms(a), bar_ms(self.b)));
        let lost = opening_s(self.b, first.in_start) + bars.1 / 1000.0;
        self.tried.into_iter().filter(|t| limits.allows(&t.is) && Shape::of_window(t.w).differs(&shape, bars) && opening_s(self.b, t.w.in_start) <= lost).collect()
    }
}

/// What all the searches of a pair passed over.
pub(super) struct Passed<'a> {
    pub(super) waits: last_line::Waits<'a>,
    /// Each with whether it is finished: one from the strict rules is not.
    others: Vec<(bool, Matched)>,
    searches: usize,
    remaining: usize,
}

impl<'a> Passed<'a> {
    pub(super) fn new(a: &'a TrackAnalysis) -> Self { Self { waits: last_line::Waits::new(a), others: Vec::new(), searches: SEARCHES, remaining: ARRANGEMENTS } }

    pub(super) fn search(&mut self) -> bool {
        if self.searches == 0 || self.remaining == 0 { return false; }
        self.searches -= 1;
        true
    }

    pub(super) fn earlier(&self, a: &'a TrackAnalysis) -> Self {
        Self { searches: self.searches, remaining: self.remaining, ..Self::new(a) }
    }

    pub(super) fn other(&mut self, done: bool, m: Matched) {
        if self.remaining > 0 && !m.short() && fits(&m.plan) {
            self.remaining -= 1;
            self.others.push((done, m));
        }
    }

    /// The best mix of a search, behind that of another one.
    pub(super) fn beaten(&mut self, done: bool, m: Matched) {
        if done { self.waits.loose(m.clone(), Some); } else { self.waits.strict(m.clone()); }
        self.other(done, m);
    }

    /// The other arrangements that leave at an earlier phrase, which costs this much, where the whole song allows it.
    pub(super) fn sooner(&mut self, left: Self, cost: f64, keeps_ending: impl Fn(&TransitionPlan) -> bool) {
        (self.searches, self.remaining) = (left.searches, left.remaining);
        self.others.extend(left.others.into_iter().filter(|(_, m)| keeps_ending(&m.plan)).map(|(done, m)| (done, Matched { worth: m.worth - cost, ..m })));
    }

    /// Keep the original shortlist first. Its first eligible mix is the fallback
    /// when a new cue lacks evidence. Stable ordering breaks equal grades.
    pub(super) fn beside(&mut self, first: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, finish: impl Fn(&Matched) -> TransitionPlan) -> Vec<(bool, (TransitionPlan, Found))> {
        let mut others = std::mem::take(&mut self.others);
        others.sort_by(|x, y| y.1.worth.total_cmp(&x.1.worth));
        others.retain(|(_, m)| m.ear.is_some() && differs(&m.plan, first, a, b));
        // One per grid search, then the best two overall, as before.
        for i in 0..2 {
            let Some(j) = others[i..].iter().position(|(_, m)| m.shortlisted) else { break };
            others[i..=i + j].rotate_right(1);
        }
        others.into_iter().enumerate().map(|(i, (done, m))| {
            let found = m.found(done);
            (i < 2 && m.shortlisted, (if done { m.plan } else { finish(&m) }, found))
        }).collect()
    }
}

/// A fader can cross a line well after its cue, even before the first marked lyric.
/// Follow the separated lead through breaths of up to three blocks. A pickup
/// within two blocks of the fader, or a note already ending, isn't a late entry.
fn late_ms(b: &TrackAnalysis, at: f64) -> Option<f64> {
    let head = b.head.as_ref()?;
    if head.parts.len() != 4 * head.levels.len() { return None; }
    let voice = head.part(ear::VOICE);
    let step = Edge::LEVEL_MS as f64;
    if voice.len() > Edge::LEVELS || !(0.0..voice.len() as f64 * step - step).contains(&at) { return None; }
    let mut start = 0;
    let mut end = 0;
    for (i, &v) in voice.iter().enumerate() {
        if -0.5 * f32::from(v) < b.lufs - 14.0 { continue; }
        if end == 0 || i > end + 3 { start = i; }
        end = i + 1;
        if end as f64 * step > at + step {
            let late = at - start as f64 * step;
            return Some(if late > 2.0 * step { late } else { 0.0 });
        }
    }
    Some(0.0)
}

/// The handoff can be level while an earlier or later stretch swells.
/// Compare the dry faders over the whole mix to the quieter four seconds
/// beside it. Use both deck clocks, including their loops and tempo changes.
#[derive(Debug)]
pub(super) struct Passage { drowns: bool, late_ms: f64, peak_db: f64, dip_db: f64 }

impl Passage {
    pub(super) fn of(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Option<Self> {
        use super::bridge::Levels;
        use crate::automix::mixer::{deck_gains, deck_source_ms};
        const STEP: i64 = Edge::WAVE_MS;
        const HALF_GAIN: f64 = 0.501; // -6 dB
        const BLOCK: i64 = Edge::LEVEL_MS;
        if p.out_unsung_from_ms.is_some() || !(1_000..=60_000).contains(&p.duration_ms) || a.lufs <= -60.0 || b.lufs <= -60.0 { return None; }
        let (old, new) = (Levels::outro(a)?, Levels::intro(b)?);
        let incoming = if s.match_loudness { 1.0 } else { 10f64.powf(f64::from(a.lufs - b.lufs) / 10.0) };
        let gains = deck_gains(p);
        let mut entry = None;
        let mut block = |start: i64| {
            let mut power = 0.0;
            for ms in (start + STEP / 2..start + BLOCK).step_by(STEP as usize) {
                let t = ms as f64;
                let (x, y) = if ms < 0 { (1.0, 0.0) } else if ms >= p.duration_ms { (0.0, 1.0) } else { gains(t) };
                if x > 0.0 {
                    let at = if ms < 0 { p.out_start_ms as f64 + t } else { deck_source_ms(p, false, t)? };
                    if at < a.duration_ms as f64 { power += x * x * old.power(at.floor() as i64)?; }
                }
                if y > 0.0 && ms >= p.in_delay_ms {
                    let at = deck_source_ms(p, true, t)?;
                    if y >= HALF_GAIN { entry.get_or_insert(at); }
                    if at < b.duration_ms as f64 { power += y * y * incoming * new.power(at.floor() as i64)?; }
                }
            }
            Some(power)
        };
        let before = (-20..0).map(|i| block(i * BLOCK)).sum::<Option<f64>>()?;
        let (mut peak, mut low) = (0.0_f64, f64::INFINITY);
        let mut recent = [0.0; 5];
        for i in 0..p.duration_ms / BLOCK {
            let power = block(i * BLOCK)?;
            peak = peak.max(power);
            recent[i as usize % 5] = power;
            if i >= 4 { low = low.min(recent.iter().sum::<f64>() / 5.0); }
        }
        let after = (0..20).map(|i| block(p.duration_ms + i * BLOCK)).sum::<Option<f64>>()?;
        let floor = before.min(after) / 20.0;
        if floor <= 0.0 || !floor.is_finite() { return None; }
        Some(Self { drowns: drowns_drop(p, b), late_ms: late_ms(b, entry?)?, peak_db: 10.0 * (peak / floor).log10(), dip_db: 10.0 * (floor / low).log10() })
    }

    pub(super) fn veto(&self, next: &Self) -> Option<Veto> {
        if next.drowns && !self.drowns { return Some(Veto::Drop); }
        if next.late_ms > self.late_ms { return Some(Veto::Opening); }
        if next.peak_db >= 6.0 && next.peak_db > self.peak_db { return Some(Veto::Peak); }
        if next.dip_db >= 6.0 && next.dip_db > self.dip_db { return Some(Veto::Dip); }
        None
    }
}

/// Whether the new song's drop comes before that song has the bass, or is skipped. Under the old song it is no drop.
fn drowns_drop(p: &TransitionPlan, b: &TrackAnalysis) -> bool { b.drop_ms > 0 && Shape::of(p).hit > b.drop_ms as f64 + bar_ms(b) }

/// Whether `next` keeps what `now` keeps, beyond the limits every arrangement of one cue is held to. Another cue can also skip
/// more of the opening, leave before a hook comes back, bend further or put the instruments of both songs side by side for longer. The
/// selector listens for a crowd only in the four bars after the bass has changed hands, and only where both bands are up: an old
/// one that buries the new lead is counted on its own.
pub(super) fn keeps(now: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, s: &AutoMixSettings) -> bool {
    let bent = |p: &TransitionPlan| { let mid = 0.5 * (p.in_heard_ms() as f64 + p.out_heard_until_ms()); (p.tempo_ratio - 1.0).abs().max((p.out_ratio_at(mid) - 1.0).abs()) * 100.0 };
    let enters = |p: &TransitionPlan| p.in_start_ms as f64 + p.in_song_ms(p.in_heard_ms() as f64);
    let story = story::Story::of(a, b);
    // A singer taken out on the way is what the mix was chosen for: neither starts nor stops here.
    next.out_unsung_from_ms.is_some() == now.out_unsung_from_ms.is_some() && next.held_back.is_some() <= now.held_back.is_some()
        && bent(next) <= bent(now) + STRAIN_PCT && warp::sway_pct(next) <= warp::sway_pct(now).max(SWAY_FREE_PCT)
        && warp::strain_pct(next) <= warp::strain_pct(now) + STRAIN_PCT
        && opening_s(b, enters(next)) <= opening_s(b, enters(now)) + bar_ms(b) / 1000.0
        && opening_cost(next, b, s.style) <= opening_cost(now, b, s.style) && !moves::enters_mid_line(b, next.in_start_ms as f64)
        && (!drowns_drop(next, b) || drowns_drop(now, b))
        && !protection::hook_between(a, next, now) && story.loss(next) <= story.loss(now)
        && last_line::lost_s(next, a) <= last_line::lost_s(now, a)
        && warp::apart_s(next, a, b) <= warp::apart_s(now, a, b).max(APART_S) && ear.hole(next) <= ear.hole(now).max(HOLE_FREE)
        && ear.crowded_s(next, !s.match_loudness) <= ear.crowded_s(now, !s.match_loudness) + bar_ms(a) / 1000.0
        && ear.lingers_s(next, !s.match_loudness) <= ear.lingers_s(now, !s.match_loudness) + bar_ms(a) / 1000.0 + HALF_BLOCK_S
}

/// Whether `next` is better than `now` by enough to hear. The window's score already charges what it heard, so that part is
/// taken out and the finished mix's put in. `shown` is what only the finished mix can show.
pub(super) fn gains((now, was): (Found, f64), (next, is): (Found, f64)) -> bool {
    let total = |f: Found, shown: f64| f.ear.map(|ear| f.worth + ear + shown);
    total(now, was).zip(total(next, is)).is_some_and(|(x, y)| y >= x + GAIN)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::ear::{BAND, DRUMS, VOICE};
    use super::super::last_line::tests::{Pair, dj};
    use super::super::{Beside, Landing, arrange_two, blank, plan};
    use super::*;
    use crate::types::{BandMove, BassSwap, DeckEq, HeldBack, Part, TransitionKind, Window as Span};

    const END: i64 = 240_000;
    const N: usize = Edge::LEVELS;

    /// The old singer goes on to 24 s before the end, and the new one starts four seconds in, eight bars before the drop.
    pub(in super::super) fn songs() -> (TrackAnalysis, TrackAnalysis) {
        Pair { thin: 2, band: 50, sung: 12, stops: false, last_drop_ms: 0, rest: 2, drop: 12, voice: 2, bpm: 120.0 }.songs()
    }

    /// Both heard for all of `len`, the bass changing hands at `swap`.
    fn mix(out: i64, cue: i64, len: i64, swap: i64) -> TransitionPlan {
        let mut p = blank(TransitionKind::BeatMatched, out, cue, len, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms) = (2_000, len - 2_000);
        p.bass_swap = Some(BassSwap { at_ms: swap - 500, len_ms: 500, cut_hz: 180.0 });
        p
    }

    #[test]
    fn a_nudge_is_no_second_arrangement() {
        let (a, b) = songs();
        let first = mix(200_000, 8_000, 16_000, 12_000);
        let other = |p: TransitionPlan| { assert_eq!(differs(&p, &first, &a, &b), differs(&first, &p, &a, &b)); differs(&p, &first, &a, &b) };
        // Bars of two seconds. The same mix, two bars on, a bar later in the new song, both a bar longer.
        for p in [first.clone(), mix(204_000, 8_000, 16_000, 12_000), mix(200_000, 10_000, 16_000, 12_000), mix(200_000, 8_000, 18_000, 12_000), mix(198_000, 6_000, 18_000, 14_000)] { assert!(!other(p.clone()), "{p:?}"); }
        // Other fades, another bass filter and a mute are the work of the voicings.
        let mut voiced = TransitionPlan { out_fade_start_ms: 9_000, ..first.clone() };
        voiced.bass_swap.as_mut().unwrap().cut_hz = 250.0;
        assert!(!other(voiced));
        // Another phrase of the old song, another cue, another landing from one cue, half as long again.
        for p in [mix(208_000, 8_000, 16_000, 12_000), mix(200_000, 4_000, 16_000, 12_000), mix(200_000, 8_000, 16_000, 8_000), mix(196_000, 4_000, 24_000, 16_000)] { assert!(other(p.clone()), "{p:?}"); }
    }

    fn window(start: f64, dur: f64, swap: f64, in_start: f64) -> Window {
        Window { start, dur, swap, in_start, runup_bars: 0, landing: Landing::Drop, on_phrase: true, after_line: false, out_loop: 0.0, out_loop_at: 0.0, out_loop_rounds: None, in_loop: None,
            double: false, runup_sung: false, after_sung: false, voice_at: 0.0, guess: 0.0, score: 0.0 }
    }

    /// All that are no nudge of its own go on, and only within every limit of it.
    #[test]
    fn a_search_keeps_its_other_windows_that_lose_nothing() {
        let (a, b) = songs();
        let clean = Traits { heard: ear::Heard { voices_s: 0.4, dip_db: -2.0, ..Default::default() }, cut: 0.0, overlap: 0.4, opening: 1.0, sway: 0.0, strain: 1.0, hole: 0.0, apart: 0.1, story: 1.0 };
        let (first, nudge, near, far) = (window(200_000.0, 16_000.0, 12_000.0, 8_000.0), window(202_000.0, 16_000.0, 12_000.0, 8_000.0),
            window(208_000.0, 16_000.0, 12_000.0, 8_000.0), window(192_000.0, 16_000.0, 12_000.0, 8_000.0));
        let laid = |w: &Window| mix(w.start as i64, w.in_start as i64, w.dur as i64, w.swap as i64);
        let kept = |best: Traits| {
            let mut r = Runner::new(&b);
            r.heard(&far, 3.0, clean, &laid(&far), true);
            r.heard(&first, 9.0, clean, &laid(&first), true);
            r.heard(&nudge, 8.0, clean, &laid(&nudge), false);
            r.heard(&near, 7.0, best, &laid(&near), false);
            let others = r.others(&a);
            assert!(others.iter().all(|t| t.plan == laid(t.w)), "each with its own finished mix");
            others.iter().map(|t| t.w.start).collect::<Vec<_>>()
        };
        assert_eq!(kept(clean), [192_000.0, 208_000.0]);
        type Fault = fn(&mut Traits);
        let limits: [(&str, Fault); 12] = [
            ("two singers", |t| t.heard.voices_s = 0.6), ("a line cut", |t| t.heard.cut_s = 0.2), ("holes", |t| t.heard.holes_s = 0.2), ("a dip", |t| t.heard.dip_db = -5.1),
            ("words lost", |t| t.cut = 0.1), ("words covered", |t| t.overlap = 0.5), ("a worse opening", |t| t.opening = 1.1), ("a swaying tempo", |t| t.sway = SWAY_FREE_PCT + 0.1),
            ("a strained tempo", |t| t.strain = 2.1), ("a gap", |t| t.hole = HOLE_FREE + 0.1), ("off the beat", |t| t.apart = 0.3), ("a broken section", |t| t.story = 1.1),
        ];
        for (what, fault) in limits {
            let mut worse = clean;
            fault(&mut worse);
            assert_eq!(kept(worse), [192_000.0], "{what}");
        }
        // Nothing but nudges, or nothing heard.
        assert!(Runner::new(&b).others(&a).is_empty());
        let mut r = Runner::new(&b);
        r.heard(&first, 9.0, clean, &laid(&first), true);
        r.heard(&nudge, 8.0, clean, &laid(&nudge), false);
        assert!(r.others(&a).is_empty());
    }

    /// Grids find mixes from the same places. One on another clock or handed over another way is its own mix, and none of them
    /// takes the place of a safe one that comes later.
    #[test]
    fn one_place_on_two_clocks_is_two_mixes() {
        let (a, b) = songs();
        let first = mix(200_000, 8_000, 16_000, 12_000);
        let found = |worth, plan: &TransitionPlan| Matched { worth, shared_s: 0.0, cut_s: 0.0, lands: true, needs_intro: false, bars: 8.0, ms: 16_000.0, plan: plan.clone(), waits: None, second: Vec::new(), shortlisted: true, ear: Some(0.0) };
        let one = mix(208_000, 8_000, 16_000, 12_000);
        let (clock, mut hands) = (TransitionPlan { tempo_ratio: 1.01, ..one.clone() }, one.clone());
        hands.bass_swap.as_mut().unwrap().at_ms -= 1_000;
        assert!([&clock, &hands].iter().all(|p| !differs(p, &one, &a, &b) && !p.sounds_same(&one)));
        let later = mix(192_000, 8_000, 16_000, 12_000);
        let mut passed = Passed::new(&a);
        // As good as each other, they stay as they came. A nudge of the first mix and one nobody heard do not go on.
        for (worth, p) in [(4.0, &later), (9.0, &one), (9.0, &clock), (9.5, &first), (9.0, &hands)] { passed.other(true, found(worth, p)); }
        passed.other(true, Matched { ear: None, ..found(9.9, &one) });
        let offered: Vec<_> = passed.beside(&first, &a, &b, |m| m.plan.clone()).into_iter().map(|(_, (p, _))| p).collect();
        assert_eq!(offered, [one, clock, hands, later]);
    }

    #[test]
    fn earlier_exits_share_the_pair_limits() {
        let (a, _) = songs();
        let mut passed = Passed::new(&a);
        for _ in 0..SEARCHES {
            let mut left = passed.earlier(&a);
            assert!(left.search());
            passed.sooner(left, 0.0, |_| true);
        }
        assert!(!passed.search());
        let mut passed = Passed::new(&a);
        let mut p = mix(200_000, 8_000, 16_000, 12_000);
        let found = |plan| Matched { worth: 1.0, shared_s: 0.0, cut_s: 0.0, lands: true, needs_intro: false, bars: 8.0, ms: 16_000.0, plan, waits: None, second: Vec::new(), shortlisted: true, ear: Some(0.0) };
        let mut left = passed.earlier(&a);
        for _ in 0..=ARRANGEMENTS { left.other(true, found(p.clone())); }
        passed.sooner(left, 0.0, |_| true);
        passed.other(true, found(p.clone()));
        assert_eq!(passed.others.len(), ARRANGEMENTS);
        assert!(!passed.search());
        p.in_rates.reserve(513);
        assert!(!fits(&p));
    }

    /// The new song's drop comes with its bass. Another cue may not leave it under the old song's, nor skip it.
    #[test]
    fn a_second_arrangement_does_not_drown_the_drop() {
        let ((a, mut b), s) = (songs(), dj());
        b.drop_ms = 12_000;
        let ear = ear::Ear::of(&a, &b).unwrap();
        let kept = |now: &TransitionPlan, next: &TransitionPlan, b: &TrackAnalysis| keeps(now, next, &a, b, &ear, &s);
        // From the top. The drop is heard 12 s in.
        let (on, bar, late) = (mix(216_000, 0, 20_000, 12_000), mix(216_000, 0, 20_000, 14_000), mix(216_000, 0, 20_000, 16_000));
        assert_eq!([&on, &bar, &late].map(|p| drowns_drop(p, &b)), [false, false, true]);
        assert!(kept(&on, &bar, &b) && !kept(&on, &late, &b));
        // Where the first mix drowns it too nothing is lost, nor where there is no drop.
        assert!(kept(&late, &late, &b) && kept(&on, &late, &TrackAnalysis { drop_ms: 0, ..b.clone() }));
        assert!(drowns_drop(&mix(216_000, 16_000, 20_000, 4_000), &b), "skipped");
    }

    /// The window's score already holds what was heard while it was laid out.
    #[test]
    fn what_is_heard_counts_once() {
        let found = |worth, ear| Found { loose: true, worth, lands: true, ear };
        // Twice the cost at layout, all of it in the score. Finished, both cost the same: the layouts decide.
        let (now, next) = (found(-4.0, Some(6.0)), found(-10.0, Some(12.0)));
        assert!(!gains((now, -6.0), (next, -6.0)) && !gains((next, -6.0), (now, -6.0)));
        assert!(gains((now, -6.0), (next, -5.0)) && !gains((now, -6.0), (next, -5.1)));
        assert!(gains((now, -6.0), (found(-3.0, Some(6.0)), -6.0)));
        // One that was never heard cannot be compared.
        assert!(!gains((found(-4.0, None), -6.0), (found(50.0, Some(6.0)), -6.0)) && !gains((now, -6.0), (found(50.0, None), -6.0)));
    }

    #[test]
    fn a_second_arrangement_keeps_what_the_first_one_keeps() {
        let ((a, b), s) = (songs(), dj());
        let kept = |now: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| keeps(now, next, a, b, &ear::Ear::of(a, b).unwrap(), &s);
        let (now, next) = (mix(216_000, 4_000, 20_000, 16_000), mix(216_000, 0, 20_000, 16_000));
        assert!(kept(&now, &now, &a, &b) && kept(&now, &next, &a, &b), "{now:?}");
        // Two bars of an opening that is heard, not of silence. Nor may it come in on half a line.
        assert!(!kept(&next, &now, &a, &b));
        let mut silent = b.clone();
        silent.head.as_mut().unwrap().levels[..45].fill(200);
        assert_eq!((opening_s(&b, 4_000.0), opening_s(&silent, 4_000.0)), (4.0, 0.0));
        assert!(kept(&next, &now, &a, &silent) && !kept(&next, &TransitionPlan { in_start_ms: 8_000, ..now.clone() }, &a, &silent));
        let half = TransitionPlan { in_start_ms: 8_000, ..now.clone() };
        assert!(!kept(&half, &half, &a, &b), "nor where the first one does");
        // The old singer is let finish, and stays if they stayed.
        let sooner = TransitionPlan { out_start_ms: 188_000, ..next.clone() };
        assert!(last_line::lost_s(&sooner, &a) > 0.0 && !kept(&now, &sooner, &a, &b));
        let unsung = |p: &TransitionPlan| TransitionPlan { out_unsung_from_ms: Some(1_000), ..p.clone() };
        assert!(!kept(&now, &unsung(&next), &a, &b) && !kept(&unsung(&now), &next, &a, &b));
        assert!(!kept(&now, &TransitionPlan { held_back: Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 8_000, db: 0.0 }), ..next.clone() }, &a, &b));
        // Nor is either song bent further.
        assert!(!kept(&now, &TransitionPlan { tempo_ratio: 1.03, ..next.clone() }, &a, &b));
        // A hook that comes back after the earlier exit.
        let (mut hook, mut quiet) = (a.clone(), next.clone());
        (hook.vocal_end_ms, quiet.out_start_ms) = (0, 200_000);
        hook.tail.as_mut().unwrap().parts[VOICE * N..].fill(200);
        assert!(!protection::hook_between(&hook, &quiet, &now));
        hook.outro_bars.iter_mut().filter(|x| x.start_ms >= 224_000).for_each(|x| x.reprise = true);
        assert!(protection::hook_between(&hook, &quiet, &now) && !kept(&now, &quiet, &hook, &b));
    }

    /// The stems can end before a late cue. The lyrics or bars still say that somebody sings across it.
    #[test]
    fn a_second_arrangement_does_not_cut_in_past_what_was_heard() {
        let ((a, mut b), s) = (songs(), dj());
        let mut head = b.head.take().unwrap();
        head.parts = head.parts.chunks(N).flat_map(|part| part[..35].to_vec()).collect();
        b.head = Some(head);
        let kept = |b: &TrackAnalysis| { let p = mix(216_000, 8_000, 20_000, 16_000); keeps(&p, &p, &a, b, &ear::Ear::of(&a, b).unwrap(), &s) };
        let line = |start_ms, end_ms| TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms, end_ms }], ..b.clone() };
        assert!(!kept(&b), "sung bars");
        assert!(!kept(&line(4_000, 30_000)));
        assert!(kept(&line(8_000, 30_000)), "a line that starts there");
    }

    /// Two riffs side by side count from where the new one is heard, not only once the bass has changed hands.
    #[test]
    fn a_crowd_before_the_bass_changes_hands_counts() {
        let ((a, b), s) = (songs(), dj());
        let full = |mut x: TrackAnalysis, head: bool| {
            let edge = if head { x.head.as_mut() } else { x.tail.as_mut() }.unwrap();
            for part in [DRUMS, BAND] { edge.parts[part * N..][..N].fill(30); }
            x
        };
        let (a, loud) = (full(a, false), full(b.clone(), true));
        let mut soft = loud.clone();
        soft.head.as_mut().unwrap().parts[BAND * N..][..80].fill(120);
        // The new song's riff starts with the bass at 16 s, or plays from the first bar.
        let p = mix(216_000, 0, 20_000, 16_000);
        let crowd = |b: &TrackAnalysis| ear::Ear::of(&a, b).unwrap().crowded_s(&p, true);
        assert!(crowd(&soft) <= 4.0 && crowd(&loud) >= 14.0, "{} {}", crowd(&soft), crowd(&loud));
        // The same mix from two bars on, where that riff is up already.
        let mut late = soft.clone();
        late.head.as_mut().unwrap().parts[BAND * N + 20..][..60].fill(30);
        let ear = ear::Ear::of(&a, &late).unwrap();
        let short = mix(228_000, 12_000, 8_000, 4_000);
        assert!(ear.crowded_s(&p, true) > ear.crowded_s(&short, true) + 2.0 && !keeps(&short, &p, &a, &late, &ear, &s));
    }

    /// The new song has the bass and the beat, and its riff starts low. The old riff has to let go of it, however long both play.
    #[test]
    fn an_old_riff_that_plays_on_over_the_new_lead_is_no_better_mix() {
        let ((a, b), s) = (songs(), dj());
        // Bars of two seconds, drums and bass up in both songs, nobody singing from here on. The rest at `band` half dB.
        let song = |mut x: TrackAnalysis, band: u8| {
            for edge in [&mut x.head, &mut x.tail].into_iter().flatten() {
                edge.parts[..2 * N].fill(30);
                edge.parts[BAND * N..][..N].fill(band);
                edge.parts[VOICE * N..].fill(200);
            }
            (x.vocal_start_ms, x.vocal_end_ms) = (0, 0);
            x.intro_bars.iter_mut().chain(&mut x.outro_bars).for_each(|bar| bar.voice = 0.0);
            x
        };
        let clean = TransitionPlan { out_fade_start_ms: 12_000, out_fade_end_ms: 14_000, ..mix(216_000, 0, 20_000, 12_000) };
        let on = TransitionPlan { out_fade_start_ms: 16_000, out_fade_end_ms: 20_000, ..clean.clone() };
        // How long the old riff stays, how long both bands are up, and whether playing on is let through.
        let heard = |on: &TransitionPlan, old: u8, new: u8| {
            let (a, b) = (song(a.clone(), old), song(b.clone(), new));
            let ear = ear::Ear::of(&a, &b).unwrap();
            assert!(keeps(on, &clean, &a, &b, &ear, &s), "letting go sooner is never held against a mix");
            let more = |of: &dyn Fn(&TransitionPlan) -> f64| of(on) - of(&clean);
            (more(&|p| ear.lingers_s(p, true)), more(&|p| ear.crowded_s(p, true)), keeps(&clean, on, &a, &b, &ear, &s))
        };
        // 13 dB over the new riff: that one is not up enough to make a crowd, it is buried.
        let (lingers, crowd, kept) = heard(&on, 30, 56);
        assert!(lingers >= 4.0 && crowd < 0.5 && !kept, "{lingers} {crowd}");
        // A bar more is how a phrase ends. Two are another phrase.
        let until = |end: i64| TransitionPlan { out_fade_start_ms: end - 2_000, out_fade_end_ms: end, ..clean.clone() };
        let ((bar, _, kept), (two, _, no)) = (heard(&until(16_000), 30, 56), heard(&until(18_000), 30, 56));
        assert!((bar - 2.0).abs() < 0.3 && kept && (two - 4.0).abs() < 0.3 && !no, "{bar} {two}");
        // As long a mix whose layers don't compete is as good as before: an old pad far under the new lead, the new beat
        // alone under the old riff, and one the filters or the EQ have taken the middle of.
        let tucked = |db: f32| TransitionPlan { out_eq: Some(DeckEq { low: None, mid: Some(BandMove { window: Span { start_ms: 11_500, end_ms: 12_000 }, db }), high: None }), ..on.clone() };
        for (what, (lingers, _, kept)) in [("a pad", heard(&on, 60, 30)), ("a beat", heard(&on, 30, 200)), ("tucked under", heard(&tucked(-26.0), 30, 56))] {
            assert!(lingers < 0.5 && kept, "{what}: {lingers}");
        }
        assert!(!heard(&tucked(-6.0), 30, 56).2, "tucked, but still the louder one");
        // Before the bass changes hands the old song leads. A longer run-up under it is a mix, not a riff that won't go.
        let early = TransitionPlan { out_start_ms: 212_000, out_fade_start_ms: 16_000, out_fade_end_ms: 18_000, ..mix(212_000, 0, 24_000, 16_000) };
        let (a, b) = (song(a, 30), song(b, 56));
        let ear = ear::Ear::of(&a, &b).unwrap();
        assert_eq!(ear.lingers_s(&early, true), ear.lingers_s(&clean, true));
    }

    /// The best window comes in on a line with both riffs up. One from another cue had been finished as well, and used to be
    /// forgotten with all the others.
    #[test]
    fn another_arrangement_already_finished_can_win() {
        let ((a, b), s) = (songs(), dj());
        let mut beside = Beside { playback: true, ..Default::default() };
        let (first, found) = arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut beside));
        assert!(!beside.others.is_empty() && beside.others.iter().all(|(_, (p, _))| differs(p, &first, &a, &b)), "{first:?}");
        let p = plan(Some(&a), Some(&b), END, END, &s);
        assert!(p.reason.ends_with(", the second arrangement") && differs(&p, &first, &a, &b), "{first:?}\n{p:?}");
        assert!(beside.others.iter().all(|(_, (_, f))| found.unwrap().worth > f.unwrap().worth), "the search liked the first one better");
        // As safe as the first one, inside both songs and the longest overlap.
        assert!(keeps(&first, &p, &a, &b, &ear::Ear::of(&a, &b).unwrap(), &s));
        assert!(p.takeover_ms.is_some() && p.duration_ms - p.in_delay_ms <= 40_000 && p.in_fade_end_ms <= p.duration_ms && p.out_fade_end_ms <= p.duration_ms);
        assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.duration_ms as f64);
        // A quick look does not ask for it, and finds the same first mix.
        let mut shuffle = Beside::default();
        assert_eq!(arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut shuffle)).0, first);
        assert!(shuffle.others.is_empty());
        // Nothing is known of songs nobody has listened to, and no second one is played there.
        let deaf = TrackAnalysis { tail: a.tail.clone().map(|t| Edge { parts: vec![], ..t }), ..a.clone() };
        assert!(!plan(Some(&deaf), Some(&b), END, END, &s).reason.contains("second arrangement"));
        // The old file ends sooner than it says: what is left stays on both clocks.
        for ended in [p.duration_ms - 6_000, p.duration_ms / 2, 1_000] {
            let mut cut = p.clone();
            cut.cut_short(ended as f64, 0.0);
            assert!(cut.out_fade_end_ms <= ended.max(1_000) && cut.in_start_ms == p.in_start_ms && cut.tempo_ratio == p.tempo_ratio && cut.in_fade_end_ms <= cut.duration_ms, "{ended}: {cut:?}");
        }
    }
}
