//! A second mix that lets the old singer finish. The window search compares hundreds of cues by one score, and only the
//! best one goes on. Where that one takes a line away, the best finished window that keeps it goes on beside it. It is
//! never searched for: on saved songs neither more candidates nor more windows found another mix worth having.

use super::{Found, HOLE_FREE, Matched, Room, TransitionPlan, Window, bar_beats, bar_ms, ear, moves, opening_cost, story, sung_cut_s, warp};
use crate::automix::loudness::SILENCE_DB;
use crate::types::{AutoMixSettings, Edge, MixStyle, TrackAnalysis};

/// A mix, and what the window search found of it.
pub(super) type Mix = (TransitionPlan, Option<Found>);

/// The least singing a second mix has to spare, seconds: a short line.
/// Less can be one block of a loud synth.
const SPARED_S: f64 = 1.0;
/// What may be lost for it: a tenth of the groove, a dB as the new song takes over, and one block of 200 ms in the cost of
/// what is heard.
const GROOVE: f64 = 0.1;
const LEVEL_DB: f64 = 1.0;
const BLOCK_COST: f64 = 1.0;
/// Up to here a gap in the bass, a lull and a fall in level are part of any mix, seconds and dB.
const NO_BASS_S: f64 = 3.0;
const LULL_S: f64 = 3.0;
const FALL_DB: f64 = 1.5;
/// Twice the power of the other song is in front of it. Up to half of it stands beside it, and less is a part of its sound.
const FRONT_DB: f64 = 3.0;

fn keeps(p: &TransitionPlan, a: &TrackAnalysis) -> bool {
    a.vocal_end_ms > 0 && p.out_unsung_from_ms.is_none() && sung_cut_s(p, a, MixStyle::Dj) <= 0.0
}

/// The best window of one search that lets the old singer finish.
pub(super) struct Runner<'a> {
    a: &'a TrackAnalysis,
    dj: bool,
    /// What it should be worth once heard, its window, and how much of a word it may cut.
    best: Option<(f64, &'a Window, f64, Matched)>,
}

impl<'a> Runner<'a> {
    pub(super) fn new(a: &'a TrackAnalysis, s: &AutoMixSettings) -> Self { Self { a, dj: s.style == MixStyle::Dj, best: None } }

    /// A finished window `p`, worth `most` before it is heard.
    pub(super) fn offer(&mut self, w: &'a Window, most: f64, cut: f64, p: &TransitionPlan, made: impl Fn(TransitionPlan) -> Matched) {
        let worth = most + w.guess;
        if self.dj && self.best.as_ref().is_none_or(|b| worth > b.0) && keeps(p, self.a) {
            self.best = Some((worth, w, cut, made(p.clone())));
        }
    }

    /// The one to go on beside `first`, heard like it was.
    pub(super) fn beside(self, first: &TransitionPlan, heard: impl Fn(&Window, &TransitionPlan, f64) -> f64) -> Option<Box<Matched>> {
        let (_, w, cut, mut m) = self.best.filter(|_| sung_cut_s(first, self.a, MixStyle::Dj) >= SPARED_S)?;
        m.worth -= heard(w, &m.plan, cut);
        Some(Box::new(m))
    }
}

/// The best such mix of all the searches of a pair. One from the strict rules is finished only if it is needed.
pub(super) struct Waits<'a> {
    a: &'a TrackAnalysis,
    best: Option<(bool, Matched)>,
}

impl<'a> Waits<'a> {
    pub(super) fn new(a: &'a TrackAnalysis) -> Self { Self { a, best: None } }

    fn takes(&self, m: &Matched) -> bool {
        !m.short() && self.best.as_ref().is_none_or(|b| m.worth > b.1.worth) && keeps(&m.plan, self.a)
    }

    pub(super) fn strict(&mut self, m: Matched) {
        if self.takes(&m) { self.best = Some((false, m)); }
    }

    pub(super) fn loose(&mut self, m: Matched, finish: impl FnOnce(Matched) -> Option<Matched>) {
        if !self.takes(&m) { return; }
        if let Some(m) = finish(m).filter(|m| self.takes(m)) { self.best = Some((true, m)); }
    }

    /// The one to go on beside `first`, if that takes a line away.
    pub(super) fn beside(self, first: &TransitionPlan, finish: impl FnOnce(&Matched) -> TransitionPlan) -> Option<(TransitionPlan, Found)> {
        let (loose, m) = self.best.filter(|_| sung_cut_s(first, self.a, MixStyle::Dj) >= SPARED_S)?;
        let found = m.found(loose);
        let plan = if loose { m.plan } else { finish(&m) };
        keeps(&plan, self.a).then_some((plan, found))
    }
}

/// Seconds `p` takes from the old singer's last lines. Without timed words the end of the singing is a guess that a synth can
/// make too, so only blocks with a lead in the separated voice count.
pub(super) fn lost_s(p: &TransitionPlan, a: &TrackAnalysis) -> f64 { dropped_s(p, a, |heard| heard == Some(true)) }

fn heard_voice(end: &Option<Edge>) -> bool { end.as_ref().is_some_and(|end| !end.part(ear::VOICE).is_empty()) }

/// Whether `next` drops more words than it spares in two leads at once, beside `now`. Only for songs with an end nobody has
/// listened to: the ear answers it for the others. A marked voice counts unless it was heard to rest.
pub(super) fn trades_words(next: &TransitionPlan, now: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let tail = heard_voice(&a.tail);
    if tail && heard_voice(&b.head) { return false; }
    let lost = |p: &TransitionPlan| dropped_s(p, a, |heard| heard != Some(false));
    let (after, before) = (lost(next), lost(now));
    let (clash, prior) = (moves::lead_overlap(next, a, b), moves::lead_overlap(now, a, b));
    // When only the old singer was measured, don't give up a shorter cut for a clash
    // guessed from bars if even the bar timings favor the shorter cut.
    if tail && a.vocals.is_empty() && b.vocals.is_empty() && after < before
        && sung_cut_s(next, a, MixStyle::Dj) + clash <= sung_cut_s(now, a, MixStyle::Dj) + prior { return false; }
    after + clash > before + prior + 0.05
}

/// A short cut can save a whole opening. Compare places in the incoming recording
/// when it takes over, since even identical cues can give very different run-ups.
pub(super) fn saves_opening(next: &TransitionPlan, now: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let tail = heard_voice(&a.tail);
    if tail && heard_voice(&b.head) || !a.vocals.is_empty() || !b.vocals.is_empty() || a.vocal_end_ms <= 0
        || next.in_start_ms > now.in_start_ms.saturating_add(Edge::LEVEL_MS) { return false; }

    let lost = |p: &TransitionPlan| if tail { dropped_s(p, a, |heard| heard != Some(false)) } else { sung_cut_s(p, a, MixStyle::Dj) };
    let (after, before) = (lost(next), lost(now));
    let extra = (after - before).max(0.0) * 1000.0;
    // At most two bars of singing. Without separated parts, charge the full
    // marked loss, but allow up to four bars if none carries a lead.
    if extra > 2.0 * bar_ms(a) {
        if tail || extra > 4.0 * bar_ms(a) { return false; }
        let from = a.vocal_end_ms as f64 - after * 1000.0;
        if (0..extra.ceil() as i64).step_by(Edge::LEVEL_MS as usize).any(|t| {
            let at = from + t as f64;
            moves::bar_at(&a.outro_bars, at).is_none() || moves::lead_voice(&a.outro_bars, at)
        }) { return false; }
    }

    let entry = |p: &TransitionPlan| {
        let t = super::bridge::takeover(p, a, b)?;
        Some(p.in_start_ms as f64 + p.in_sample_ms(t as f64))
    };
    let (Some(early), Some(late)) = (entry(next), entry(now)) else { return false };
    let (bar, drop, voice) = (bar_ms(b), b.drop_ms as f64, b.vocal_start_ms as f64);
    if late - early < 2.0 * bar { return false; }
    // A handover near a drop can move when the mix is finished. Require the
    // cue itself to have left at most a block of run-up to the hit.
    let block = Edge::LEVEL_MS as f64;
    let saves_drop = drop > 0.0 && early <= drop && drop < late
        && next.in_start_ms as f64 + block < drop && now.in_start_ms as f64 + block >= drop;
    let saves_line = voice > 0.0 && early <= voice && late - voice >= bar
        && moves::sings_over(b, b.head.as_ref(), false, voice + block, moves::LEAD_UNDER_DB)
            .unwrap_or_else(|| moves::lead_voice(&b.intro_bars, voice + block));
    // A cue alone is enough only when the ending was measured.
    let saves_cue = tail && now.in_start_ms as f64 - next.in_start_ms as f64 >= 2.0 * bar;
    if !saves_drop && !saves_line && !saves_cue { return false; }
    let clash = (moves::lead_overlap(next, a, b) - moves::lead_overlap(now, a, b)).max(0.0) * 1000.0;
    clash <= 2.0 * bar && late - early > extra + clash
}

fn dropped_s(p: &TransitionPlan, a: &TrackAnalysis, sings: impl Fn(Option<bool>) -> bool) -> f64 {
    let cut = sung_cut_s(p, a, MixStyle::Dj);
    if !a.vocals.is_empty() { return cut; }
    // The separated voice covers the last minute.
    let blocks = (cut * 1000.0 / Edge::LEVEL_MS as f64).ceil().min(Edge::LEVELS as f64) as i64;
    let sung = (1..=blocks).filter(|i| {
        let at = a.vocal_end_ms.saturating_sub(i * Edge::LEVEL_MS) as f64;
        sings(moves::sings_over(a, a.tail.as_ref(), true, at, moves::LEAD_UNDER_DB))
    }).count();
    (sung as i64 * Edge::LEVEL_MS) as f64 / 1000.0
}

/// A voice stands bare with ten times the power of everything else in the old song, and stops where it falls 8 dB in two blocks.
/// Applause and a ringing chord sink slower. Three blocks are the least that is a voice and not a hit.
const BARE: f64 = 10.0;
const STOPS: f64 = 6.3;
const VOICE_BLOCKS: usize = 3;

/// Once the band has gone, a last fade set on the beat can pass half inside a phrase that everybody hears. The same fade then
/// waits until that voice pauses, a bar at most. Nothing else moves. The voice may well come back later: that is not waited for.
/// Asked of the mix that plays, once it has been chosen, so it makes no place better than another.
pub(super) fn let_phrase_end(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> bool {
    let Some(left) = phrase_left(p, a) else { return false };
    let (from, end) = (p.out_fade_start_ms + left, p.out_fade_end_ms + left);
    let next = p.in_start_ms as f64 + p.in_song_ms(end as f64);
    if end - p.in_delay_ms > room.max_len || p.out_start_ms + end > a.silence_end_ms.min(room.out_dur)
        // A ride of the new song alone may follow, never one under way.
        || p.fader_ride.is_some_and(|r| r.outgoing || r.approach.unwrap_or(r.window).start_ms < end)
        || super::sings_before(b, next) || moves::first_lead(b).is_some_and(|t| (t as f64) < next) { return false; }
    // Room made in the new song for this voice lasts as long as it does.
    if let Some(duck) = p.vocal_duck.as_mut().filter(|d| d.until_ms == p.out_fade_start_ms) { duck.until_ms = from; }
    (p.out_fade_start_ms, p.out_fade_end_ms) = (from, end);
    p.out_tail = p.out_tail.filter(|tail| tail.end_ms > end);
    p.lengthen(end);
    p.takeover_ms = super::bridge::takeover(p, a, b);
    p.reason += ", held until the bare voice pauses";
    true
}

/// From where the old fader passes half to where the bare voice under way there stops, ms.
fn phrase_left(p: &TransitionPlan, a: &TrackAnalysis) -> Option<i64> {
    const STEP: i64 = Edge::LEVEL_MS;
    // Timed words are kept elsewhere. An effect lets go in its own way, and a bent song keeps to its beats.
    let plain = p.tempo_ratio == 1.0 && p.out_glide.is_none() && p.out_rates.is_empty() && p.bend.is_none() && p.out_loop.is_none()
        && p.roll.is_none() && p.brake.is_none() && p.echo.is_none() && p.reverb.is_none() && p.low_pass.is_none() && p.high_pass.is_none()
        && p.out_eq.is_none() && p.out_unsung_from_ms.is_none() && p.out_fade_start_ms >= 0;
    let tail = a.tail.as_ref().filter(|t| plain && a.vocals.is_empty() && t.parts.len() == 4 * t.levels.len())?;
    let start = a.duration_ms - tail.levels.len() as i64 * STEP;
    let power = |part: usize, i: usize| tail.part(part).get(i).map(|&x| super::edge_power(x));
    let up = |i: usize| power(ear::VOICE, i).is_some_and(|v| 10.0 * v.log10() >= f64::from(a.lufs - moves::LEAD_UNDER_DB));
    let bare = |i: usize| Some(power(ear::VOICE, i)? >= BARE * (power(ear::DRUMS, i)? + power(ear::BASS, i)? + power(ear::BAND, i)?));

    let at = usize::try_from((p.out_start_ms + p.out_fade_start_ms - start).div_euclid(STEP)).ok()?;
    // Up to 600 ms of rest is inside a phrase.
    let near = |i: usize| (i + 1..=i + 4).find(|&i| up(i));
    let first = (at.saturating_sub(2)..=at).rev().find(|&i| up(i))?;
    let mut last = first;
    while let Some(i) = near(last) { last = i; }
    // What comes after silence is another one. Ending this one there instead would let in what goes on for too long.
    if tail.levels[first..=last].iter().any(|&l| -0.5 * f64::from(l) <= SILENCE_DB) { return None; }
    let half = super::protection::heard_to(p);
    let heard = usize::try_from((half as i64 - start).div_euclid(STEP)).ok()?;
    let sung = (at.saturating_sub(4)..heard).filter(|&i| up(i)).count();
    if sung < VOICE_BLOCKS || !(at..=last).filter(|&i| up(i)).all(|i| bare(i) == Some(true)) { return None; }
    let floor = power(ear::VOICE, last)? / STOPS;
    let stop = (last + 1..=last + 2).find(|&i| power(ear::VOICE, i).is_some_and(|v| v < floor))?;
    let left = (start + stop as i64 * STEP) as f64 - half;
    (STEP as f64..=bar_ms(a)).contains(&left).then_some(left.round() as i64)
}

/// The new song before its own singer as `p` plays it, in blocks: the place in it, ms, and how far it is over the old song, dB.
/// None where the parts or the first line are not known.
fn before_singer(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Option<Vec<(f64, f64)>> {
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let measured = |e: &Edge| e.part(ear::VOICE).len() as i64 * Edge::LEVEL_MS;
    let (from, known) = ((a.duration_ms - measured(tail)).max(0), measured(head));
    if measured(tail) == 0 || !(1..=known).contains(&b.vocal_start_ms) || b.vocal_end_ms <= b.vocal_start_ms { return None; }
    let play = ear::faders(p, if s.match_loudness { 1.0 } else { 10f64.powf(f64::from(a.lufs - b.lufs) / 20.0) });
    let power = |e: &Edge, ms: f64, [low, mid, high]: [f64; 3]| {
        let gains = [(ear::DRUMS, mid.max(high)), (ear::BASS, low), (ear::BAND, mid), (ear::VOICE, mid)];
        gains.iter().map(|&(part, gain)| {
            let levels = e.part(part);
            super::edge_power(levels[((ms.max(0.0) as i64 / Edge::LEVEL_MS) as usize).min(levels.len() - 1)]) * gain * gain
        }).sum::<f64>()
    };
    let dur = p.duration_ms as f64;
    let blocks = (p.in_heard_ms()..p.duration_ms.saturating_add(known)).step_by(Edge::LEVEL_MS as usize).map(|t| (t + Edge::LEVEL_MS / 2) as f64);
    Some(blocks.map(|t| {
        // Past the mix both go on at their own speed.
        let place = |f: &dyn Fn(f64) -> f64| f(t.min(dur)) + (t - dur).max(0.0);
        (t, p.in_start_ms as f64 + place(&|t| p.in_sample_ms(t)))
    }).take_while(|&(_, new)| new < b.vocal_start_ms as f64).map(|(t, new)| {
        let [x, y] = play(t);
        let old = if t >= dur { 0.0 } else { power(tail, p.out_start_ms as f64 + p.out_heard_ms(t) - from as f64, x) };
        (new, 10.0 * ((power(head, new, y) + 1e-12) / (old + 1e-12)).log10())
    }).collect())
}

/// The one of `mixes` that lets the old singer finish, spares singing `first` cuts off or covers, and is as good in everything
/// else measured. Two bands side by side are worth keeping too: it is shorter by no more than it spares, and of those that
/// arrive as strongly as `first` the longest goes. It may be shorter still, with less of a groove, and cue the new song later
/// where that makes room for its singer: a bar more of the opening in front of the old song before the first line, no more than
/// a bar gone that `first` lets stand beside the old song, and as good a window with the singing it spares.
pub(super) fn spare(
    first: &Mix, mixes: impl Iterator<Item = Mix>,
    a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings,
) -> Option<Mix> {
    let mut mixes = mixes.peekable();
    mixes.peek()?;
    let (p, Found { lands, worth: fits, .. }) = (&first.0, first.1?);
    let ear = ear::Ear::of(a, b)?;
    let hear = |p: &TransitionPlan| ear.for_shuffle(p, !s.match_loudness);
    // Singing taken away, and singing under another singer.
    let lost = |p: &TransitionPlan, h: &ear::Heard| lost_s(p, a) + moves::lead_overlap(p, a, b).max(h.voices_s);
    let was = hear(p);
    let most = lost(p, &was) - SPARED_S;
    if most < 0.0 { return None; }
    let lift = |p: &TransitionPlan| super::audition::landing(p, a, b, s.match_loudness).map(|x| x.lift);
    let together = |p: &TransitionPlan| (p.out_heard_until_ms() - p.in_heard_ms() as f64) / 1000.0;
    let heard_to = |p: &TransitionPlan| p.out_start_ms as f64 + p.out_held_ms();
    let story = story::Story::of(a, b);
    let (worth, rose, length) = (super::grade(p, first.1, a, b, s)?, lift(p)?, together(p));
    // The marks name what a window lands on. A new song that sinks as it takes over has not arrived there, and the grade
    // counts how far it sinks. A measured drop is an arrival whatever the levels say.
    let hit = p.bass_swap.map(|x| p.in_start_ms as f64 + p.in_song_ms((x.at_ms + x.len_ms) as f64));
    let arrives = rose > 0.0 || b.drop_ms > 0 && hit.is_some_and(|t| (t - b.drop_ms as f64).abs() <= bar_ms(b) / bar_beats(b) as f64);
    let as_strong = |p: &TransitionPlan, found: &Option<Found>| (found.is_some_and(|f| f.lands) || !lands) && lift(p).is_some_and(|x| x >= rose - LEVEL_DB);
    let (told, opening) = (story.loss(p), opening_cost(p, b, s.style));
    let (apart, hole) = (warp::apart_s(p, a, b).max(0.2), ear.hole(p).max(HOLE_FREE));
    // Under a closed fader the new song's opening goes by unheard.
    let enters = |p: &TransitionPlan| p.in_start_ms as f64 + p.in_song_ms(p.in_heard_ms() as f64);
    let (cue, end) = (enters(p) + bar_ms(b), heard_to(p).min(a.silence_end_ms as f64));
    // Let go over a beat at least, or on the old song's own cold ending.
    let beat = bar_ms(a) / bar_beats(a) as f64;
    let leaves = |p: &TransitionPlan| (p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= beat
        || a.stop_ms > 0 && (heard_to(p) - a.stop_ms as f64).abs() <= beat;
    let block = Edge::LEVEL_MS as f64;
    let makes_room = |p: &TransitionPlan, found: &Option<Found>, spared: f64| {
        let Some((was, is)) = before_singer(&first.0, a, b, s).zip(before_singer(p, a, b, s)) else { return false };
        let skips = was.iter().filter(|x| x.1 > -FRONT_DB && (enters(&first.0)..enters(p)).contains(&x.0)).count() as f64 * block;
        let in_front = |x: &[(f64, f64)]| x.iter().filter(|x| x.1 >= FRONT_DB).count() as f64 * block;
        skips <= bar_ms(b) && in_front(&is) - in_front(&was) >= bar_ms(a)
            && found.is_some_and(|f| f.worth + super::BOTH_SUNG_COST * spared >= fits)
    };
    let thin = |h: &ear::Heard| h.no_bass_s.max(NO_BASS_S) + h.lull_s.max(LULL_S);
    let (_, mut mix) = mixes.filter(|(p, found)| {
        p.kind.beat_matched() && p.out_unsung_from_ms.is_none() && found.is_some() && (!arrives || as_strong(p, found))
            // The old line whole, and no line or bar of the new song given for it.
            && lost_s(p, a) == 0.0 && heard_to(p) >= end && leaves(p)
            && !moves::enters_mid_line(b, p.in_start_ms as f64) && opening_cost(p, b, s.style) <= opening
            && warp::apart_s(p, a, b) <= apart && story.loss(p) <= told && ear.hole(p) <= hole
    }).filter_map(|(p, found)| {
        let is = hear(&p);
        let left = lost(&p, &is);
        let spared = most + SPARED_S - left;
        let as_long = enters(&p) <= cue && together(&p) >= length - spared && is.drive >= was.drive - GROOVE;
        (left <= most && (as_long || makes_room(&p, &found, spared)) && is.cost() <= was.cost() + BLOCK_COST && thin(&is) <= thin(&was)
            && is.falls_db <= was.falls_db.max(FALL_DB) + LEVEL_DB
            && super::grade(&p, found, a, b, s).is_some_and(|x| x >= worth)).then_some((as_long, (p, found)))
    }).max_by(|(long_x, x), (long_y, y)| long_x.cmp(long_y).then(as_strong(&x.0, &x.1).cmp(&as_strong(&y.0, &y.1))).then(together(&x.0).total_cmp(&together(&y.0))))?;
    mix.0.reason += ", waiting for the last line";
    Some(mix)
}

#[cfg(test)]
pub(super) mod tests {
    use std::slice;

    use super::super::{Beside, arrange_two, blank, plan, protection};
    use super::*;
    use crate::types::{BarProfile, BassSwap, TransitionKind, VocalSpan};

    const END: i64 = 240_000;
    const BAR: i64 = 2_000;
    const N: usize = Edge::LEVELS;

    pub(in super::super) fn dj() -> AutoMixSettings {
        let style = MixStyle::Dj;
        AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() }
    }

    /// Two made-up songs, all lengths in bars: how long the old one's last part is, played without drums and with its bass and
    /// band at `band` half dB, how long before the end its singer stops, and the rest between its lines of three bars. The new
    /// one's drop, where it starts to sing, and its tempo.
    pub(in super::super) struct Pair { pub thin: i64, pub band: u8, pub sung: i64, pub stops: bool, pub last_drop_ms: i64, pub rest: i64, pub drop: i64, pub voice: i64, pub bpm: f64 }

    impl Pair {
        pub(in super::super) fn songs(&self) -> (TrackAnalysis, TrackAnalysis) {
            let song = |bpm: f64| TrackAnalysis {
                duration_ms: END, silence_end_ms: END - 400, mixramp_start_ms: 400, mixramp_end_ms: END - 2_000, lufs: -14.0,
                bpm, bpm_confidence: 0.9, stability: 0.9, downbeat_confidence: 0.8, beats_per_bar: 4, key_confidence: 0.8,
                outro_bpm: bpm, outro_bpm_confidence: 0.9, outro_stability: 0.9, intro_bpm: bpm, intro_bpm_confidence: 0.9, intro_stability: 0.9,
                outro_centroid: 1200.0, intro_centroid: 1200.0, ..Default::default()
            };
            let edge = |parts: Vec<u8>| {
                let whole = |i: usize| (-20.0 * (0..4).map(|k| 10f64.powf(-0.05 * f64::from(parts[k * N + i]))).sum::<f64>().log10()).clamp(0.0, 255.0) as u8;
                Some(Edge { levels: (0..N).map(whole).collect(), mids: vec![34; N], highs: vec![40; N], bass_percent: vec![30; N], parts, ..Default::default() })
            };
            let bars = |from: i64, bar: f64, quiet: &dyn Fn(i64) -> Option<(f32, f32)>, sung: &dyn Fn(i64) -> bool| (0..32).map(|i| {
                let start_ms = from + (i as f64 * bar).round() as i64;
                let (level_db, low_db) = quiet(start_ms).unwrap_or_default();
                BarProfile { start_ms, level_db, low_db, pulse: 1.0, voice: f32::from(sung(start_ms)), change: 0.1, repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default() }
            }).collect();
            let block = |ms: i64| (ms / Edge::LEVEL_MS).clamp(0, N as i64) as usize;
            let tail = |ms: i64| block(ms - (END - 60_000));
            let full = || { let mut parts = vec![30; 4 * N]; parts[ear::VOICE * N..].fill(200); parts };

            let (thin, sung) = (END - self.thin * BAR, END - 400 - self.sung * BAR);
            let mut parts = full();
            let mut line = sung;
            while line > END - 60_000 {
                parts[ear::VOICE * N + tail(line - 3 * BAR)..ear::VOICE * N + tail(line)].fill(32);
                line -= (3 + self.rest) * BAR;
            }
            for (part, level) in [(ear::DRUMS, 120), (ear::BASS, self.band), (ear::BAND, self.band)] { parts[part * N + tail(thin)..(part + 1) * N].fill(level); }
            let mut a = TrackAnalysis {
                vocal_start_ms: 20_000, vocal_end_ms: sung, stop_ms: if self.stops { END - 400 } else { 0 }, last_drop_ms: self.last_drop_ms, tail: edge(parts),
                outro_bars: bars(END - 32 * BAR, BAR as f64, &|t| (t >= thin).then_some((-3.0, -8.0)), &|t| t < sung), ..song(120.0)
            };
            a.outro_bars.iter_mut().filter(|x| x.start_ms == thin).for_each(|x| x.change = 1.0);

            let bar = 240_000.0 / self.bpm;
            let at = |bars: i64| (bars as f64 * bar).round() as i64;
            let (drop, voice) = (at(self.drop), at(self.voice));
            let mut parts = full();
            for (part, level) in [(ear::BASS, 60), (ear::BAND, 50)] { parts[part * N..part * N + block(drop)].fill(level); }
            parts[ear::VOICE * N + block(voice)..].fill(32);
            let b = TrackAnalysis {
                vocal_start_ms: voice, vocal_end_ms: 200_000, intro_end_ms: drop, drop_ms: drop, key: 7, head: edge(parts),
                intro_bars: bars(0, bar, &|t| (t < drop).then_some((-4.0, -9.0)), &|t| t >= voice), ..song(self.bpm)
            };
            (a, b)
        }
    }

    /// The best window lets go of the old song a bar before its singer has finished. A slightly lower one had been
    /// finished as well, and used to be forgotten.
    #[test]
    fn a_window_that_was_passed_over_can_let_the_old_singer_finish() {
        let (a, b) = Pair { thin: 16, band: 30, sung: 2, stops: false, last_drop_ms: 156_000, rest: 2, drop: 24, voice: 24, bpm: 120.0 }.songs();
        let s = dj();
        let mut beside = Beside { playback: true, ..Default::default() };
        let first = arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut beside));
        let (waits, found) = beside.waits.expect("a finished window keeps the line");
        assert!(lost_s(&first.0, &a) >= SPARED_S && sung_cut_s(&waits, &a, s.style) == 0.0, "{:?}\n{waits:?}", first.0);
        let p = plan(Some(&a), Some(&b), END, END, &s);
        assert!(p.sounds_same(&waits) && found.is_some(), "{p:?}");
        // Played like any other mix: finished on its own clocks, inside both songs and the longest overlap.
        assert!(p.takeover_ms.is_some() && p.duration_ms - p.in_delay_ms <= 40_000);
        assert!(p.in_delay_ms <= p.in_fade_start_ms.max(p.in_delay_ms) && p.in_fade_end_ms <= p.duration_ms && p.out_fade_end_ms <= p.duration_ms);
        assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.duration_ms as f64 && warp::apart_s(&p, &a, &b) <= 0.2);
        // Shuffle looks at hundreds of pairs and does not ask for it.
        let mut shuffle = Beside::default();
        assert_eq!(arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut shuffle)).0, first.0);
        assert!(shuffle.waits.is_none());
    }

    /// The early exit would hide the last drop. It must not be played, and the search still says that it was the better one.
    #[test]
    fn a_refused_early_exit_is_told_but_never_played() {
        let (a, b) = Pair { thin: 12, band: 116, sung: 4, stops: true, last_drop_ms: 204_000, rest: 4, drop: 16, voice: 24, bpm: 134.0 }.songs();
        let s = dj();
        let mut beside = Beside::default();
        let (first, found) = arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut beside));
        let (refused, worth) = beside.refused.expect("a phrase sooner fits better");
        assert!(worth > found.unwrap().worth && super::super::audition::density::steep_bend(&first), "{first:?}");
        assert!(!protection::keeps_ending(&refused, &a, &b, END, None) && protection::keeps_ending(&first, &a, &b, END, None));
        assert!(!plan(Some(&a), Some(&b), END, END, &s).sounds_same(&refused));
    }

    #[test]
    fn a_refused_line_still_allows_the_recorded_tempos() {
        let (mut a, mut b) = Pair { thin: 16, band: 116, sung: 2, stops: false, last_drop_ms: 0, rest: 4, drop: 16, voice: 24, bpm: 106.0 }.songs();
        // Three quiet bars invite an exit, then the old singer comes back.
        for bar in &mut a.outro_bars[16..19] { bar.voice = 0.0; }
        b.head.as_mut().unwrap().parts.clear();
        let s = dj();
        let mut beside = Beside { playback: true, ..Default::default() };
        let (first, found) = arrange_two(Some(&a), Some(&b), END, END, &s, Some(&mut beside));
        let (refused, worth) = beside.refused.expect("the better bend cuts the returning line");
        assert!(worth > found.unwrap().worth && protection::keeps_ending(&refused, &a, &b, END, None));
        assert!(lost_s(&refused, &a) > lost_s(&first, &a));
        let played = plan(Some(&a), Some(&b), END, END, &s);
        assert_eq!(played.kind, TransitionKind::ReverbWash);
        assert_eq!(lost_s(&played, &a), 0.0);
    }

    #[test]
    fn timed_lines_say_what_is_lost_and_a_synth_is_no_line() {
        let mut parts = vec![200; 4 * N];
        let song = |parts: &Vec<u8>, vocals| TrackAnalysis { duration_ms: END, silence_end_ms: END, bpm: 120.0, lufs: -14.0, vocal_end_ms: 230_000, vocals,
            tail: Some(Edge { parts: parts.clone(), ..Default::default() }), ..Default::default() };
        // Half gone at 220 s.
        let mut p = blank(TransitionKind::BeatMatched, 208_000, 0, 14_000, String::new());
        (p.out_fade_start_ms, p.out_fade_end_ms) = (10_000, 14_000);
        assert_eq!(sung_cut_s(&p, &song(&parts, vec![]), MixStyle::Dj), 10.0);
        // The marks say it sings on. Only the four seconds with a lead in the separated voice are a line.
        assert_eq!(lost_s(&p, &song(&parts, vec![])), 0.0);
        parts[ear::VOICE * N + 210..ear::VOICE * N + 230].fill(32);
        assert!((lost_s(&p, &song(&parts, vec![])) - 4.4).abs() < 0.5);
        // Known words decide by themselves, with the rests between them left out.
        let words = |from, to| VocalSpan { start_ms: from, end_ms: to };
        assert_eq!(lost_s(&p, &song(&parts, vec![words(200_000, 219_000)])), 0.0);
        assert_eq!(lost_s(&p, &song(&parts, vec![words(200_000, 219_000), words(223_000, 224_000), words(228_000, 230_000)])), 3.0);
        // Marks read from a damaged row.
        for vocal_end_ms in [i64::MIN, i64::MAX, 0] { assert!(lost_s(&p, &TrackAnalysis { vocal_end_ms, ..song(&parts, vec![]) }) <= 60.0); }
    }

    #[test]
    fn a_short_exit_must_recover_a_cue_or_a_line() {
        let edge = Edge { levels: vec![28; N], ..Default::default() };
        let a = TrackAnalysis {
            duration_ms: END, bpm: 120.0, lufs: -14.0, vocal_end_ms: 230_000,
            tail: Some(Edge { parts: vec![28; 4 * N], ..edge.clone() }), ..Default::default()
        };
        let mut b = TrackAnalysis { duration_ms: END, bpm: 120.0, lufs: -14.0, head: Some(edge), drop_ms: 3_000, ..Default::default() };
        let mix = |out, cue, at| {
            let mut p = blank(TransitionKind::BeatMatched, out, cue, 10_000, String::new());
            (p.in_fade_end_ms, p.out_fade_start_ms) = (1_000, 9_000);
            p.bass_swap = Some(BassSwap { at_ms: at, len_ms: 1_000, cut_hz: 180.0 });
            p
        };
        let next = mix(219_500, 0, 1_500);
        let now = mix(220_500, 3_000, 7_500);
        assert!(trades_words(&next, &now, &a, &b));
        assert!(saves_opening(&next, &now, &a, &b), "a second of voice for the run-up to a drop");
        assert!(!saves_opening(&mix(214_500, 0, 1_500), &now, &a, &b), "more than two bars lost");
        let later = mix(220_500, 0, 7_500);
        assert!(!saves_opening(&next, &later, &a, &b), "the same cue already has room before the drop");
        b.drop_ms = 0;
        assert!(saves_opening(&next, &mix(220_500, 6_000, 7_500), &a, &b), "several bars skipped");
        b.vocal_start_ms = 4_000;
        b.vocal_end_ms = 9_000;
        b.intro_bars = [4_000, 6_000].into_iter().map(|start_ms| BarProfile { start_ms, voice: 1.0, ..Default::default() }).collect();
        assert!(saves_opening(&next, &later, &a, &b), "the same cue can still bury a first line");
        b.head.as_mut().unwrap().parts = vec![28; 4 * N];
        assert!(!saves_opening(&next, &later, &a, &b), "the ear judges two measured songs");

        let mut old = a;
        old.tail.as_mut().unwrap().parts.clear();
        let short = mix(214_500, 0, 1_500);
        b.drop_ms = 3_000;
        b.vocal_start_ms = 0;
        assert!(!saves_opening(&short, &now, &old, &b), "missing bars cannot establish a quiet ending");
        old.outro_bars = (0..6).map(|i| BarProfile { start_ms: 220_000 + i * BAR, ..Default::default() }).collect();
        for measured in [true, false] {
            if !measured { b.head.as_mut().unwrap().parts.clear(); }
            b.drop_ms = 3_000;
            b.vocal_start_ms = 0;
            assert!(saves_opening(&short, &now, &old, &b), "the drop was cued without a run-up");
            assert!(!saves_opening(&next, &later, &old, &b), "a handover alone cannot prove a missed drop");
            assert!(!saves_opening(&mix(212_000, 0, 1_500), &now, &old, &b), "more than four quiet bars");
            old.outro_bars[3].voice = 1.0;
            assert!(!saves_opening(&short, &now, &old, &b), "a lead in the lost bars");
            old.outro_bars[3].voice = 0.0;
            b.drop_ms = 0;
            assert!(!saves_opening(&next, &mix(220_500, 6_000, 7_500), &old, &b), "no marked entrance");
            b.vocal_start_ms = 4_000;
            assert!(saves_opening(&next, &later, &old, &b), "the incoming lead supports the mark");
            if measured {
                b.head.as_mut().unwrap().parts.fill(200);
                assert!(!saves_opening(&next, &later, &old, &b), "a measured rest supersedes bars");
            }
        }
    }

    /// One window of each search is kept, whatever the number tried, and nothing is done for it unless the played mix cuts a line.
    #[test]
    fn an_early_exit_may_not_drop_more_words_than_it_spares() {
        // Eight seconds, the last two a fade.
        let mix = |out: i64, cue: i64| { let mut p = blank(TransitionKind::BeatMatched, out, cue, 8_000, String::new()); p.out_fade_start_ms = 6_000; p };
        let heard = |level| Some(Edge { parts: vec![level; 4 * N], ..Edge::default() });
        let bars = |from: i64| (0..30).map(|i| BarProfile { start_ms: from + i * 2_000, voice: 1.0, ..Default::default() }).collect::<Vec<_>>();
        let old = |to: i64, tail| TrackAnalysis {
            duration_ms: END, lufs: -14.0, bpm: 120.0, vocal_start_ms: 2_000, vocal_end_ms: to, tail, outro_bars: bars(END - 60_000), ..Default::default()
        };
        let new = |from: i64, head| TrackAnalysis { duration_ms: END, lufs: -14.0, bpm: 120.0, vocal_start_ms: from, vocal_end_ms: 200_000, head, intro_bars: bars(0), ..Default::default() };
        let (now, next) = (mix(222_000, 0), mix(214_000, 0));
        // The line ends with the later mix, before anybody else sings. Leaving eight seconds sooner drops eight and spares none.
        for (tail, head) in [(None, None), (heard(32), None), (None, heard(200))] {
            assert!(trades_words(&next, &now, &old(229_000, tail), &new(20_000, head)));
        }
        let quiet = new(20_000, None);
        assert!(!trades_words(&next, &now, &old(229_000, heard(200)), &quiet), "the old singer was heard to rest");
        assert!(!trades_words(&next, &now, &old(229_000, heard(32)), &new(20_000, heard(200))), "the ear judges two songs that were heard");
        assert!(!trades_words(&next, &now, &old(220_500, None), &quiet), "it drops nothing");
        assert!(!trades_words(&now, &next, &old(229_000, None), &quiet), "it drops less");
        // Only a short word in the six seconds the retry restores. The opening is known by bars alone.
        let mut tail = heard(200).unwrap();
        let word = N - ((END - 224_000) / Edge::LEVEL_MS) as usize;
        tail.parts[ear::VOICE * N + word] = 32;
        let old_line = old(229_000, Some(tail));
        let opening = new(8_000, None);
        let earlier = mix(214_000, 0);
        let later = mix(220_000, 4_000);
        assert!(lost_s(&earlier, &old_line) > lost_s(&later, &old_line));
        assert_eq!(moves::lead_overlap(&later, &old_line, &opening), 4.0);
        assert!(!trades_words(&later, &earlier, &old_line, &opening));
        assert!(trades_words(&mix(220_000, 8_000), &earlier, &old_line, &opening), "the clash exceeds even the marked saving");
        // Timed words are counted as they are.
        let timed = TrackAnalysis { vocals: vec![VocalSpan { start_ms: 200_000, end_ms: 218_000 }], ..old(218_000, None) };
        assert!(!trades_words(&next, &now, &timed, &quiet));
        // A new singer six seconds in. The sooner mix puts them over a line the later one starts after.
        assert!(trades_words(&next, &now, &old(221_500, None), &new(6_000, None)));
        // One second of the line is a fair price for three seconds less of two singers.
        assert!(!trades_words(&mix(221_000, 0), &mix(222_000, 4_000), &old(229_000, None), &new(6_000, None)));
    }

    #[test]
    fn a_search_keeps_its_best_window_with_the_whole_line() {
        let ((a, _), s) = (plain(), dj());
        let window = |guess| Window { start: 0.0, dur: 16_000.0, swap: 11_000.0, in_start: 0.0, runup_bars: 0, landing: super::super::Landing::Drop, on_phrase: true, after_line: false,
            out_loop: 0.0, out_loop_at: 0.0, out_loop_rounds: None, in_loop: None, double: false, runup_sung: false, after_sung: false, voice_at: 0.0, guess, score: 0.0 };
        let (w, heard) = (window(0.0), std::cell::Cell::new(0));
        let mut unsung = mix(239_000, 14_000, false).0;
        unsung.out_unsung_from_ms = Some(225_000);
        let search = || {
            let mut r = Runner::new(&a, &s);
            for (most, p) in [(9.0, mix(228_000, 16_000, false).0), (8.0, unsung.clone()), (5.0, mix(238_000, 16_000, false).0), (6.0, mix(239_000, 16_000, false).0), (4.0, mix(237_000, 16_000, false).0)] {
                r.offer(&w, most, 0.0, &p, |plan| Matched { worth: most, shared_s: 0.0, cut_s: 0.0, lands: true, needs_intro: false, bars: 8.0, ms: 16_000.0, plan, waits: None, second: Vec::new(), shortlisted: true, ear: None });
            }
            r
        };
        let cost = |_: &Window, _: &TransitionPlan, _: f64| { heard.set(heard.get() + 1); 1.5 };
        let m = search().beside(&mix(228_000, 16_000, false).0, cost).unwrap();
        assert_eq!((m.worth, m.plan.out_start_ms, heard.get()), (4.5, 223_000, 1));
        assert!(search().beside(&mix(239_000, 16_000, false).0, cost).is_none() && heard.get() == 1);

        // Of all the searches of the pair again one, finished only for a mix that needs it.
        let done = |m: &Matched| { heard.set(heard.get() + 1); m.plan.clone() };
        let pair = || { let mut all = Waits::new(&a); all.strict(*search().beside(&mix(228_000, 16_000, false).0, |_, _, _| 1.5).unwrap()); all };
        let (p, found) = pair().beside(&mix(228_000, 16_000, false).0, done).unwrap();
        assert!(p.out_start_ms == 223_000 && !found.loose && found.lands && heard.get() == 2);
        assert!(pair().beside(&mix(239_000, 16_000, false).0, done).is_none() && heard.get() == 2);
        // A finish that moves the exit back into the line is not taken.
        assert!(pair().beside(&mix(228_000, 16_000, false).0, |_| mix(230_000, 16_000, false).0).is_none());
    }

    /// Two steady songs with a singer up to 234 s in the old one.
    fn plain() -> (TrackAnalysis, TrackAnalysis) {
        let mut parts = vec![32; 4 * N];
        parts[ear::VOICE * N..].fill(200);
        let new = Edge { levels: vec![28; N], bass_percent: vec![30; N], mids: vec![34; N], highs: vec![40; N], parts, ..Default::default() };
        let mut old = new.clone();
        old.parts[ear::VOICE * N..][..N - 30].fill(32);
        let song = TrackAnalysis { duration_ms: END, silence_end_ms: END, bpm: 120.0, beats_per_bar: 4, lufs: -14.0, ..Default::default() };
        (TrackAnalysis { tail: Some(old), vocal_start_ms: 20_000, vocal_end_ms: 234_000, ..song.clone() },
            TrackAnalysis { head: Some(new), ..song })
    }

    /// The old song let go over four seconds to `end`, after `long` ms together.
    fn mix(end: i64, long: i64, lands: bool) -> Mix {
        let mut p = blank(TransitionKind::BeatMatched, end - long, 0, long, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms) = (2_000, long - 4_000);
        p.bass_swap = Some(BassSwap { at_ms: long - 5_000, len_ms: 500, cut_hz: 180.0 });
        (p, Some(Found { loose: false, worth: 0.0, lands, ear: None }))
    }

    #[test]
    fn a_line_is_worth_no_groove_intro_arrival_or_abrupt_exit() {
        let ((a, b), s) = (plain(), dj());
        let takes = |a: &TrackAnalysis, first: &Mix, next: &Mix| spare(first, [next.clone()].into_iter(), a, &b, &s).is_some();
        let (first, waits) = (mix(228_000, 16_000, false), mix(239_000, 16_000, false));
        assert_eq!(lost_s(&first.0, &a), 8.0);
        assert!(takes(&a, &first, &waits));
        // Shorter by the line at most. A blend of half a minute does not end in seven seconds for it.
        assert!(takes(&a, &first, &mix(239_000, 12_000, false)));
        assert!(!takes(&a, &mix(228_000, 30_000, false), &mix(239_000, 12_000, false)));
        // Three seconds more of a line that is cut anyway are no reason to change the mix.
        assert!(!takes(&a, &first, &mix(231_000, 16_000, false)));
        // An arrival on the drop is not given up.
        let drop = TrackAnalysis { drop_ms: 11_500, ..b.clone() };
        assert!(spare(&mix(228_000, 16_000, true), [waits.clone()].into_iter(), &a, &drop, &s).is_none());
        assert!(spare(&mix(228_000, 16_000, true), [mix(239_000, 16_000, true)].into_iter(), &a, &drop, &s).is_some());
        // The new song loses a bar at most, whether it is cued later or let through under a closed fader.
        let changed = |f: &dyn Fn(&mut TransitionPlan)| { let mut m = waits.clone(); f(&mut m.0); m };
        assert!(!takes(&a, &first, &changed(&|p| p.in_start_ms = 4_000)));
        assert!(!takes(&a, &first, &changed(&|p| (p.in_fade_start_ms, p.in_fade_end_ms) = (4_000, 6_000))));
        // Cut within a tenth of a second, unless the song stops there by itself.
        let cut = changed(&|p| p.out_fade_start_ms = p.out_fade_end_ms - 100);
        assert!(!takes(&a, &first, &cut));
        assert!(takes(&TrackAnalysis { stop_ms: 239_000, ..a.clone() }, &first, &cut));
        // A mix with the singer taken out keeps no line.
        assert!(!takes(&a, &first, &changed(&|p| p.out_unsung_from_ms = Some(225_000))));
        // Changing over four seconds sooner in the new song, before its drums play, loses the groove they share.
        let (mut late, sooner) = (b.clone(), mix(239_000, 12_000, false));
        late.head.as_mut().unwrap().parts[..50].fill(200);
        assert!(spare(&first, [waits.clone()].into_iter(), &a, &late, &s).is_some());
        assert!(spare(&first, [sooner].into_iter(), &a, &late, &s).is_none());
        // The stems can stop before a cue. The lyrics then say whether it cuts into a line.
        let deep = |m: &Mix| { let mut m = m.clone(); m.0.in_start_ms = 20_000; m };
        let opens = |start_ms| {
            let mut b = TrackAnalysis { vocal_start_ms: 4_000, vocal_end_ms: 60_000, vocals: vec![VocalSpan { start_ms, end_ms: 40_000 }], ..b.clone() };
            let head = b.head.as_mut().unwrap();
            head.parts = head.parts.chunks(N).flat_map(|part| part[..90].to_vec()).collect();
            spare(&deep(&first), [deep(&waits)].into_iter(), &a, &b, &s).is_some()
        };
        assert!(opens(20_000) && !opens(8_000));
        // Of two that keep the line the longer blend goes on.
        let best = spare(&first, [mix(239_000, 12_000, false), waits.clone()].into_iter(), &a, &b, &s).unwrap();
        assert!(best.0.sounds_same(&waits.0));
    }

    /// The old song louder to the end, and the new one's opening under it or not. A mix of half a minute gives the new song nothing of its
    /// own before it sings. One of twelve seconds that cues it later does, and is only taken for that.
    #[test]
    fn a_shorter_mix_can_make_room_for_the_next_singer() {
        let ((a, plain), s) = (plain(), dj());
        // The opening so many half dB under the song for twelve seconds, and where the first line comes.
        let song = |under: i8, sings: i64| {
            let mut b = TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, ..plain.clone() };
            for part in b.head.as_mut().unwrap().parts[..3 * N].chunks_mut(N) { part[..60].fill(32u8.saturating_add_signed(under)); }
            b
        };
        let worth = |mut m: Mix, worth: f64| { m.1.as_mut().unwrap().worth = worth; m };
        let (first, mut next) = (mix(228_000, 30_000, false), mix(239_000, 12_000, false));
        next.0.in_start_ms = 12_000;
        let takes = |b: &TrackAnalysis, fits: f64| spare(&first, [worth(next.clone(), fits)].into_iter(), &a, b, &s).is_some();
        let front = |m: &Mix, b: &TrackAnalysis| before_singer(&m.0, &a, b, &s).unwrap().iter().filter(|x| x.1 >= FRONT_DB).count();
        let buried = song(20, 28_000);
        assert!(front(&first, &buried) < 5 && front(&next, &buried) >= 20);
        assert!(takes(&buried, 0.0));
        // An opening that stands beside the old song is the new song's own, and is not given up.
        assert!(!takes(&song(-6, 28_000), 0.0));
        // Nor is a long blend where the singer comes in as soon as before.
        assert!(!takes(&song(20, 22_500), 0.0));
        // A window worse than the eight seconds of singing it spares.
        assert!(takes(&buried, -7.9) && !takes(&buried, -8.1));
        // Nothing is known of an instrumental, or of a first line past what was measured.
        for (from, to) in [(0, 0), (i64::MAX, i64::MAX), (70_000, 200_000), (-5, 10)] {
            let b = TrackAnalysis { vocal_start_ms: from, vocal_end_ms: to, ..buried.clone() };
            assert!(before_singer(&first.0, &a, &b, &s).is_none() && !takes(&b, 0.0));
        }
        // A mix as long as before goes first where there is one.
        // Not even where only the shorter one lands the way `first` does.
        let (lands, same) = (|mut m: Mix, x: bool| { m.1.as_mut().unwrap().lands = x; m }, mix(239_000, 29_000, false));
        let (first, short) = (lands(first.clone(), true), lands(next.clone(), true));
        assert!(spare(&first, [short, same.clone()].into_iter(), &a, &buried, &s).unwrap().0.sounds_same(&same.0));
    }

    /// The search names what a window lands on by the marks. A new song that sinks as it takes over has not arrived there,
    /// and nothing is lost by a mix that keeps the line and lands on a plain bar.
    #[test]
    fn only_an_arrival_that_is_heard_is_worth_a_line() {
        let ((a, b), s) = (plain(), dj());
        let rose = |p: &TransitionPlan, b: &TrackAnalysis| super::super::audition::landing(p, &a, b, s.match_loudness).unwrap().lift;
        let spares = |b: &TrackAnalysis, first: &Mix, mixes: &[Mix]| spare(first, mixes.iter().cloned(), &a, b, &s).map(|m| m.0);
        // The new song quieter by so many half dB over some blocks of 200 ms.
        let level = |song: &TrackAnalysis, at: std::ops::Range<usize>, db: i8| {
            let mut song = song.clone();
            let head = song.head.as_mut().unwrap();
            for v in [&mut head.levels, &mut head.mids, &mut head.highs] { v[at.clone()].iter_mut().for_each(|x| *x = x.saturating_add_signed(db)); }
            head.parts[..3 * N].chunks_mut(N).for_each(|v| v[at.clone()].iter_mut().for_each(|x| *x = x.saturating_add_signed(db)));
            song
        };
        let (named, waits) = (mix(228_000, 16_000, true), mix(239_000, 16_000, false));
        // It gets no louder at the bass change of the first mix, 11.5 s into the new song.
        assert!(rose(&named.0, &b) <= 0.0);
        assert!(spares(&b, &named, slice::from_ref(&waits)).is_some_and(|p| p.sounds_same(&waits.0)));
        // It does where the new song comes in louder there, and on a measured drop whatever the levels say.
        let builds = level(&b, 57..N, -16);
        assert!(rose(&named.0, &builds) > 0.0 && spares(&builds, &named, slice::from_ref(&waits)).is_none());
        assert!(spares(&TrackAnalysis { drop_ms: 11_500, ..b.clone() }, &named, slice::from_ref(&waits)).is_none());

        // Nor is it held against the other mix that it sinks a little more, if it is the better one with that counted.
        // It comes in 1 dB lower there, and 2 dB lower still for the three seconds after the earlier change of the other one.
        let rests = level(&level(&b, 47..N, 2), 47..63, 4);
        let sooner = mix(239_000, 12_000, false);
        assert!(rose(&named.0, &rests) <= 0.0 && rose(&sooner.0, &rests) < rose(&named.0, &rests) - LEVEL_DB);
        assert!(spares(&rests, &named, slice::from_ref(&sooner)).is_some_and(|p| p.sounds_same(&sooner.0)));
        // One that sinks no more goes first, even if it is the shorter one.
        let kept = mix(239_000, 12_000, true);
        assert!(spares(&b, &named, &[waits.clone(), kept.clone()]).is_some_and(|p| p.sounds_same(&kept.0)));
        // Everything else has to be as good as ever: no long blend for a short one, and no later cue.
        assert!(spares(&b, &mix(228_000, 30_000, true), slice::from_ref(&sooner)).is_none());
        let mut late = waits.clone();
        late.0.in_start_ms = 4_000;
        assert!(spares(&b, &named, &[late]).is_none());
    }

    /// The old song's band stops at 210 s of 240. The voice goes on by itself at -14 dB, over `sung` in seconds, and only the room is heard between, at -40 dB.
    fn bare_voice(sung: &[(f64, f64)]) -> TrackAnalysis {
        let mut a = TrackAnalysis { duration_ms: END, silence_end_ms: END, vocal_end_ms: 205_000, bpm: 120.0, lufs: -10.0, ..Default::default() };
        let mut tail = Edge { levels: vec![80; N], parts: vec![120; 4 * N], ..Default::default() };
        tail.parts[3 * N..].fill(80);
        for part in 0..3 { tail.parts[part * N..part * N + 150].fill(28); }
        tail.levels[..150].fill(28);
        for &(from, to) in sung {
            let block = |s: f64| ((s - 180.0) * 5.0).round() as usize;
            tail.parts[3 * N + block(from)..3 * N + block(to)].fill(28);
            tail.levels[block(from)..block(to)].fill(28);
        }
        a.tail = Some(tail);
        a
    }

    /// A new song without a singer.
    fn instrumental() -> TrackAnalysis { TrackAnalysis { vocal_end_ms: 0, ..bare_voice(&[]) } }

    /// A rise that lets go over two beats from 220 s on and is half down 0.67 s into that, on -12 dB to 224 s.
    fn rise_off() -> TransitionPlan {
        let mut p = blank(TransitionKind::FilterRide, 210_000, 0, 14_000, "rise".into());
        (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (4_000, 10_000, 11_000);
        p.out_tail = Some(crate::types::Tail { db: -12.0, end_ms: 14_000 });
        p
    }

    fn ends_phrase(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
        let mut q = p.clone();
        let moved = let_phrase_end(&mut q, a, b, Room::new(Some(a), Some(b), END, END, &dj()));
        assert!(moved || q == *p, "refused and changed all the same");
        moved.then_some(q)
    }

    #[test]
    fn a_fade_waits_for_a_bare_voice_to_end_its_phrase() {
        let b = instrumental();
        let (a, p) = (bare_voice(&[(212.0, 220.4), (220.8, 221.4)]), rise_off());
        let q = ends_phrase(&p, &a, &b).unwrap();
        // The same fade, half down where the voice pauses. Nothing else moves.
        assert!((protection::heard_to(&q) - 221_400.0).abs() <= 15.0, "{}", protection::heard_to(&q));
        assert_eq!(q.out_fade_end_ms - q.out_fade_start_ms, 1_000);
        let back = TransitionPlan { out_fade_start_ms: p.out_fade_start_ms, out_fade_end_ms: p.out_fade_end_ms, takeover_ms: p.takeover_ms, reason: p.reason.clone(), ..q };
        assert_eq!(back, p);
        // Room made for this voice in the new song stays as long as it does.
        let duck = crate::types::VocalDuck { until_ms: 10_000, release_ms: 500, db: -6.0, hz: 1_000.0 };
        let q = ends_phrase(&TransitionPlan { vocal_duck: Some(duck), ..p.clone() }, &a, &b).unwrap();
        assert_eq!(q.vocal_duck.unwrap().until_ms, q.out_fade_start_ms);
        // A plan the phrase outlasts gets longer, and its tail goes where the fade has passed it.
        let short = TransitionPlan { duration_ms: 11_200, out_tail: p.out_tail.map(|t| crate::types::Tail { end_ms: 11_200, ..t }), ..p };
        let q = ends_phrase(&short, &a, &b).unwrap();
        assert!(q.duration_ms == q.out_fade_end_ms && q.out_tail.is_none());
    }

    #[test]
    fn only_a_bare_voice_that_stops_within_a_bar_is_waited_for() {
        let (b, p) = (instrumental(), rise_off());
        let phrase = [(212.0, 221.4)];
        assert!(ends_phrase(&p, &bare_voice(&phrase), &b).is_some());
        let none = |a: &TrackAnalysis, why: &str| assert!(ends_phrase(&p, a, &b).is_none(), "{why}");
        none(&bare_voice(&[(212.0, 220.6)]), "over before the fader is half down");
        none(&bare_voice(&[(212.0, 219.0), (220.8, 221.4)]), "a rest as the fade starts, and another line after it");
        none(&bare_voice(&[(212.0, 223.4)]), "a line that goes on for more than a bar");
        none(&bare_voice(&[(220.0, 220.4), (220.8, 221.4)]), "a hit or two and no voice");
        // Applause or a chord that rings out sinks by 3 dB a block and never stops.
        let mut rings = bare_voice(&phrase);
        rings.tail.as_mut().unwrap().parts[3 * N + 207..].iter_mut().enumerate().for_each(|(i, x)| *x = (34 + 6 * i).min(120) as u8);
        none(&rings, "a tail that fades by itself");
        // The band under the last block, 9 dB down.
        let mut band = bare_voice(&phrase);
        band.tail.as_mut().unwrap().parts[2 * N + 206] = 46;
        none(&band, "the band still plays");
        band.tail.as_mut().unwrap().parts[2 * N + 206] = 50;
        assert!(ends_phrase(&p, &band, &b).is_some(), "11 dB under the voice is bleed");
        let mut other = bare_voice(&phrase);
        other.vocals = vec![VocalSpan { start_ms: 212_000, end_ms: 221_400 }];
        none(&other, "timed words are kept elsewhere");
        other = bare_voice(&phrase);
        other.tail.as_mut().unwrap().parts.clear();
        none(&other, "nobody has listened for the voice");
        none(&TrackAnalysis { silence_end_ms: 221_600, ..bare_voice(&phrase) }, "the recording ends before the fade could");
    }

    #[test]
    fn a_voice_that_comes_in_under_the_fade_is_not_waited_for() {
        // Nobody sings in the 600 ms up to the block the fade starts in, so what comes in 200 ms later is another line.
        let (b, p) = (instrumental(), rise_off());
        assert!(ends_phrase(&p, &bare_voice(&[(212.0, 219.6), (220.2, 221.4)]), &b).is_none());
        // A block less of rest, and it is still the same one.
        assert!(ends_phrase(&p, &bare_voice(&[(212.0, 219.8), (220.2, 221.4)]), &b).is_some());
    }

    #[test]
    fn a_silent_rest_ends_the_phrase() {
        // The voice stops just as the fade starts, and a burst comes in 400 ms later, still before the fader is half down.
        let (b, p) = (instrumental(), rise_off());
        let mut a = bare_voice(&[(212.0, 220.2), (220.6, 221.4)]);
        assert!(ends_phrase(&p, &a, &b).is_some(), "the room is heard between");
        // One block of silence, as between two cuts of speech.
        let tail = a.tail.as_mut().unwrap();
        (tail.levels[202], tail.parts[3 * N + 202]) = (240, 240);
        assert!(ends_phrase(&p, &a, &b).is_none());
        // Nor does silence make a phrase out of the start of a line that goes on for more than a bar.
        let mut a = bare_voice(&[(212.0, 221.2), (221.6, 223.4)]);
        a.tail.as_mut().unwrap().levels[206..208].fill(240);
        assert!(ends_phrase(&p, &a, &b).is_none());
        // Silence after the pause takes nothing from a phrase under way.
        let mut a = bare_voice(&[(212.0, 221.4)]);
        a.tail.as_mut().unwrap().levels[207..].fill(240);
        assert!(ends_phrase(&p, &a, &b).is_some());
    }

    #[test]
    fn no_phrase_is_waited_for_over_another_singer_or_an_effect() {
        let (a, b, p) = (bare_voice(&[(212.0, 221.4)]), instrumental(), rise_off());
        // The next line of the new song is marked, or only measured, at 11.3 s of it.
        assert!(ends_phrase(&p, &a, &TrackAnalysis { vocal_start_ms: 11_300, vocal_end_ms: 60_000, ..b.clone() }).is_none());
        let mut sings = b.clone();
        let mut head = Edge { levels: vec![120; N], parts: vec![120; 4 * N], ..Default::default() };
        head.parts[3 * N + 56..3 * N + 70].fill(20);
        sings.head = Some(head);
        assert!(ends_phrase(&p, &a, &sings).is_none());
        sings.head.as_mut().unwrap().parts[3 * N + 56..3 * N + 64].fill(120);
        assert!(ends_phrase(&p, &a, &sings).is_some(), "sings once the old voice is gone");
        let not = |edit: &dyn Fn(&mut TransitionPlan)| { let mut p = p.clone(); edit(&mut p); assert!(ends_phrase(&p, &a, &b).is_none()); };
        not(&|p| p.tempo_ratio = 1.05);
        not(&|p| p.out_unsung_from_ms = Some(215_000));
        not(&|p| p.low_pass = Some(super::super::low_pass(8_000, 11_000, 800.0)));
        let ride = |start_ms| Some(crate::types::FaderRide { outgoing: false, approach: None, window: crate::types::Window { start_ms, end_ms: 20_000 }, db: 1.0 });
        not(&|p| p.fader_ride = ride(11_200));
        assert!(ends_phrase(&TransitionPlan { fader_ride: ride(14_000), ..p.clone() }, &a, &b).is_some());
        // Nor past the longest mix.
        let mut q = p.clone();
        let room = Room { max_len: 11_500, ..Room::new(Some(&a), Some(&b), END, END, &dj()) };
        assert!(!let_phrase_end(&mut q, &a, &b, room) && q == p);
    }
}
