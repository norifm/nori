//! Generate complete performances of the same pair. Each proposal starts
//! from the recordings or the same seed. No proposal edits another's clocks.

use super::{Beside, Found, MIN_FADE_MS, Room, arrange, arrange_two, audition, ear, forecast, last_line, moves, phrases, protection, second, story, sung_cut_s, usable};
use crate::played::{Offer, Offers, Source, Veto};
use crate::types::{AutoMixSettings, Edge, MixStyle, TrackAnalysis, TransitionKind, TransitionPlan};

type Arrangement = (TransitionPlan, Option<Found>);

pub(super) enum Search { Playback, Shuffle, Spent }

pub(super) struct Alternatives<'a> {
    pub(super) a: &'a TrackAnalysis,
    pub(super) b: &'a TrackAnalysis,
    pub(super) room: Room,
    pub(super) search: Search,
    trials: Vec<(AutoMixSettings, Arrangement)>,
}

impl<'a> Alternatives<'a> {
    pub(super) fn new(a: &'a TrackAnalysis, b: &'a TrackAnalysis, room: Room, search: Search) -> Self {
        Self { a, b, room, search, trials: Vec::new() }
    }

    /// The same shorter phrase or native-tempo arrangement can solve
    /// several conflicts. Each proposer gets its own editable copy.
    pub(super) fn try_mix(&mut self, s: &AutoMixSettings) -> Option<Arrangement> {
        match self.search {
            Search::Spent => return None,
            Search::Shuffle => self.search = Search::Spent,
            Search::Playback => {
                if let Some((_, plan)) = self.trials.iter().find(|(settings, _)| settings == s) {
                    return Some(plan.clone());
                }
            }
        }
        let mix = arrange(Some(self.a), Some(self.b), self.room.out_dur, self.room.in_dur, s);
        if matches!(self.search, Search::Playback) { self.trials.push((s.clone(), mix.clone())); }
        Some(mix)
    }

    fn repairs(&mut self, first: &TransitionPlan, found: Found, s: &AutoMixSettings, choices: &mut Vec<Arrangement>) {
        use audition::verse;
        if let Some(plan) = verse::resolve(first, self.a, self.b, self.room, s.match_loudness) {
            choices.push((plan, Some(found)));
        }
        choices.extend(audition::density::compare(first, self, s, found.loose));
        choices.extend(verse::separate_parts(first, self, s, found));
        choices.extend(audition::try_phrase(first, self, s).map(|(p, f)| (p, Some(f))));
        choices.extend(verse::trade_phrases(first, self, s));
        choices.extend(verse::natural_exit(first, self, s, found));
    }

    /// [`audition::density`] weighs a loose match that bends both songs against leaving them at their recorded tempos. A better
    /// mix that was `refused` for the ending it skips would have been weighed. The strict match left in its place still bends.
    fn instead_of_bending(&mut self, first: &TransitionPlan, found: Found, refused: Option<(TransitionPlan, f64)>, s: &AutoMixSettings) -> Option<Arrangement> {
        let (sooner, _) = refused.filter(|&(_, worth)| worth > found.worth && audition::density::steep_bend(first))?;
        // What it skips must not come back with its replacement.
        audition::density::compare(&sooner, self, s, true).filter(|(p, _)| !p.kind.beat_matched()
            && protection::keeps_ending(p, self.a, self.b, self.room.out_dur, self.room.slows) && protection::keeps_opening(p, self.b, self.room.in_dur))
    }

    /// A repair plans a shorter mix for one conflict and drops it when
    /// that conflict stays, as the window search drops all but its best
    /// one (`waits`). Either may be the mix that lets the old singer finish.
    fn spare(self, first: &Arrangement, waits: Option<Arrangement>, s: &AutoMixSettings) -> Option<Arrangement> {
        last_line::spare(first, self.trials.into_iter().map(|(_, mix)| mix).chain(waits), self.a, self.b, s)
    }
}

pub(super) struct Selection {
    pub(super) plan: TransitionPlan,
    found: Option<Found>,
    composed: bool,
}

impl Selection {
    fn original((plan, found): Arrangement) -> Self {
        Self { plan, found, composed: false }
    }

    /// One nothing else was offered beside.
    fn only(mix: Arrangement, source: Source, told: Option<&mut Offers>) -> Self {
        if let Some(told) = told { told.list = vec![Offer { chosen: true, ..offer(&mix.0, source) }]; }
        Self::original(mix)
    }

    pub(super) fn grade(&self, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Option<f64> {
        if !self.composed {
            let score = super::grade(&self.plan, self.found, a, b, s)?;
            if s.style != MixStyle::Dj || !s.filter_effects || !self.plan.kind.beat_matched() { return Some(score); }
            let phrasing = story::resolution(&self.plan, a, b) - story::Story::of(a, b).loss(&self.plan);
            return Some(score + 0.25 * phrasing.clamp(-1.0, 1.0));
        }
        // Both generators require a measured downbeat and a sustained
        // new groove. Score that landing without inventing a grid fit.
        let (base, heard) = super::liking(&self.plan, a, b, true, s.match_loudness);
        let h = heard?;
        (base.is_finite() && h.cut_s == 0.0 && h.voices_s == 0.0 && h.holes_s == 0.0 && h.cost() <= 20.0).then_some(base)
    }
}

pub(super) fn planned(
    out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings, search: Search,
    mut told: Option<&mut Offers>,
) -> Selection {
    let playback = matches!(search, Search::Playback);
    let mut beside = Beside { playback, ..Beside::default() };
    let seed = arrange_two(out, inc, out_ms, in_ms, s, Some(&mut beside));
    if s.style != MixStyle::Dj || !s.filter_effects || seed.0.kind == TransitionKind::Gapless { return Selection::only(seed, Source::First, told); }
    let room = Room::new(out, inc, out_ms, in_ms, s);
    let (Some(a), Some(b)) = (usable(out, room.out_dur), usable(inc, room.in_dur)) else { return Selection::only(seed, Source::First, told) };
    let mut choices = Vec::new();
    let mut spare = None;
    if let Some(found) = seed.1.filter(|_| s.bass_swap && s.max_transition_s > 13.0) {
        let mut trials = Alternatives::new(a, b, room, search);
        trials.repairs(&seed.0, found, s, &mut choices);
        if choices.is_empty() { choices.extend(trials.instead_of_bending(&seed.0, found, beside.refused, s)); }
        if choices.is_empty() { spare = trials.spare(&seed, beside.waits, s); }
    }
    // A verified repair disqualifies its original conflict. Keep that
    // guarantee even when there are no measurements to rank two repairs.
    let first = if choices.is_empty() { Source::First } else { Source::Repair };
    if choices.is_empty() { choices.push(seed); }
    if playback { wait_for_drop(&mut choices, a, b, room, s); }
    for (p, _) in &mut choices {
        if p.kind == TransitionKind::ReverbWash {
            if let Some(next) = audition::transfer(p, a, b, room, s.match_loudness) { *p = next; }
        }
    }
    let story = story::Story::of(a, b);
    let first_voiced = choices.len();
    voice(&mut choices, &story, a, b, s);
    // After the first mix, so it never sets the limits. Where that one
    // has already given way to its last drop, there is nothing to save.
    let first_spare = choices.len();
    if choices[0].1.is_some() { choices.extend(spare); }
    let first_pickup = choices.len();
    if playback && first == Source::First { choices.extend(pickup(&choices, &story, a, b, room, s)); }
    let first_composed = choices.len();
    phrases::compose(a, b, room, s, |plan| choices.push((plan, None)));
    if let Some(told) = &mut told {
        let source = |i| match i {
            i if i < first_voiced => first,
            i if i < first_spare => Source::Voicing,
            i if i < first_pickup => Source::LastLine,
            i if i < first_composed => Source::Repair,
            _ => Source::Phrases,
        };
        told.list = choices.iter().enumerate().map(|(i, (p, _))| offer(p, source(i))).collect();
    }
    let winner = if choices.len() > 1 { select(&choices, a, b, room, s, told.as_deref_mut()) } else {
        if let Some(told) = &mut told { told.list[0].chosen = true; }
        0
    };
    if let Some(told) = &mut told { told.runner_up = told.second().map(|i| Box::new(choices[i].0.clone())); }
    let second = if winner < first_composed {
        second_arrangement(&choices, winner, beside.others, (a, b), room, s, told.as_deref_mut())
    } else { None };
    let chosen = second.unwrap_or_else(|| choices.swap_remove(winner));
    let (mut plan, found) = ease_band(chosen, a, b, room, s, told.as_deref_mut());
    // Keep the original limits and ranking for every other arrangement.
    if playback && winner == 0 && first == Source::First && plan.kind == TransitionKind::ReverbWash {
        if let Some(next) = lead_in(&plan, a, b, room, s) {
            plan = next;
            if let Some(told) = told {
                let chosen = &mut told.list[winner];
                (chosen.out_start_ms, chosen.in_start_ms, chosen.duration_ms) = (plan.out_start_ms, plan.in_start_ms, plan.duration_ms);
            }
        }
    }
    Selection { plan, found, composed: winner >= first_composed }
}

fn offer(p: &TransitionPlan, source: Source) -> Offer {
    Offer { source, kind: p.kind, out_start_ms: p.out_start_ms, in_start_ms: p.in_start_ms, duration_ms: p.duration_ms, rank: None, vetoes: Vec::new(), chosen: false }
}

/// Compare with the winning arrangement after the cue search. Clearing
/// the middle must never change which phrase of either song gets played.
fn ease_band(chosen: Arrangement, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, told: Option<&mut Offers>) -> Arrangement {
    // History records the kind, so leave adjacent beat matches alone.
    if s.previous == Some(chosen.0.kind) { return chosen; }
    let Some(next) = super::voicing::ease_band(&chosen.0, a, b) else { return chosen };
    let found = chosen.1;
    let pair = [chosen, (next, found)];
    let mut report = told.as_ref().map(|_| Offers {
        list: pair.iter().map(|(p, _)| offer(p, Source::Voicing)).collect(), runner_up: None,
    });
    let best = select(&pair, a, b, room, s, report.as_mut());
    if let (Some(told), Some(mut report)) = (told, report) {
        let next = report.list.pop().unwrap();
        if let Some(old) = told.list.iter_mut().find(|o| o.chosen) {
            old.rank = report.list[0].rank;
            old.chosen = best == 0;
        }
        told.list.push(next);
        if best == 1 || told.second() == Some(told.list.len() - 1) {
            told.runner_up = Some(Box::new(pair[1 - best].0.clone()));
        }
    }
    let [original, eased] = pair;
    if best == 1 { eased } else { original }
}

/// Every mix again with its parts handed over in another order.
fn voice(choices: &mut Vec<Arrangement>, story: &story::Story, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    let mut voiced = Vec::new();
    for (p, found) in choices.iter() {
        super::voicing::variations(p, a, b, |mix| voiced.push((mix, *found)));
        if s.bass_swap { voiced.extend(story.breath(p, a, b).map(|mix| (mix, *found))); }
    }
    choices.extend(voiced);
}

/// No loop, held singer or speed of its own, so each moment of either song is heard once and its time is known.
fn runs_through(p: &TransitionPlan) -> bool {
    p.kind == TransitionKind::BeatMatched && p.in_loop.is_none() && p.out_loop.is_none() && p.roll.is_none() && p.held_back.is_none()
        && p.out_unsung_from_ms.is_none() && p.out_glide.is_none() && p.out_rates.is_empty() && p.in_rates.is_empty()
}

/// Whether the new song's fader is up a `bar` before its attack at `hit`, song ms, and it has the bass as that lands.
fn lands(p: &TransitionPlan, hit: i64, bar: i64) -> bool {
    let Some(swap) = p.bass_swap else { return false };
    let at = |ms: i64| p.wall_of_in_song((ms - p.in_start_ms) as f64);
    let (attack, end) = (at(hit), (swap.at_ms + swap.len_ms) as f64);
    let fader = story::incoming_fader(p);
    p.in_start_ms <= hit - bar && attack < p.duration_ms as f64 && (attack - end).abs() <= story::TOGETHER_MS as f64
        && attack >= end - 0.1 * swap.len_ms as f64 && fader(attack) >= 0.9 && fader(at(hit - bar)) >= 0.5
}

/// A long blend can skip the attack the new song builds up to and still leave the old riff over its first line. When every
/// other offer leaves both, try one shorter phrase that plays the two bars before that attack and hands over the bass on it.
/// It answers a measured fault like any repair, so it is ranked like one: the total a second arrangement has to win by
/// ([`second::gains`]) is for mixes that repair nothing. All the other limits of those hold, with the tempo bending inside
/// the mix and, for a late start, after it.
fn pickup(choices: &[Arrangement], story: &story::Story, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<Arrangement> {
    let buried = |p: &TransitionPlan| audition::verse::competition(p, a, b, s.match_loudness) > 0.0;
    let (from, hit) = story.missing(&choices[0].0)?;
    // Sure beats alone can carry a blend. To move a whole mix, the song has to be sure of its bars as well.
    let sure = b.intro_bpm_confidence.min(b.downbeat_confidence) >= super::MIN_BPM_CONFIDENCE;
    if !s.bass_swap || !s.beat_match || !sure || !buried(&choices[0].0) { return None; }
    let now = &choices[select(choices, a, b, room, s, None)];
    // The two bars are measured, so they set the length even where the grid counts this song in half time.
    let bar = (hit - from) / 2;
    let longest = 8 * bar;
    if now.1.is_none() || !runs_through(&now.0) || longest >= now.0.duration_ms.min(room.max_len)
        || super::sings_before(b, (hit + bar) as f64) || moves::first_lead(b).is_some_and(|t| t < hit + bar) { return None; }

    let (mut next, found) = arrange(Some(a), Some(b), room.out_dur, room.in_dur, &AutoMixSettings { max_transition_s: longest as f32 / 1000.0, ..s.clone() });
    if !found?.lands || !runs_through(&next) || next.in_start_ms > from || next.opening.is_some()
        || next.in_low_pass.is_some() || next.in_high_pass.is_some() || next.in_eq.is_some() { return None; }
    // A longer fade leaves a hole wherever the old riff pauses before the attack.
    next.in_fade_end_ms = next.in_fade_end_ms.min(next.in_heard_ms() + bar);
    next.takeover_ms = super::bridge::takeover(&next, a, b);

    let ear = ear::Ear::of(a, b)?;
    let listen = |p: &TransitionPlan| Hearing::measure(p, a, b, s, &ear);
    let passage = |p: &TransitionPlan| second::Passage::of(p, a, b, s);
    let held = |p: &TransitionPlan| p.out_start_ms as f64 + p.out_held_ms();
    let unbent = |p: &TransitionPlan| { let mut p = p.clone(); p.unbend(); p };
    for (was, is) in [(now.0.clone(), next.clone()), (unbent(&now.0), unbent(&next))] {
        let (limit, heard) = (listen(&was)?, listen(&is)?);
        if story.missing(&was).is_none() || !buried(&was) || !lands(&is, hit, bar) || heard.risk > 0.0 || !limit.allows(&heard)
            || !Kept::of(&was, a, b, room).allows(Kept::of(&is, a, b, room))
            || held(&is) < held(&was) || protection::heard_to(&is) < protection::heard_to(&was)
            || !second::keeps(&was, &is, a, b, &ear, s) || ear.extends_unmeasured(&was, &is)
            || passage(&was)?.veto(&passage(&is)?).is_some() { return None; }
    }
    if super::grade(&next, found, a, b, s)? < super::grade(&now.0, now.1, a, b, s)? { return None; }
    next.reason += ", keeping the pickup and clearing the first line";
    Some((next, found))
}

/// A sustained voice into the drop, after two quiet blocks. A single loud
/// block can be drum bleed. Allow one quiet block for a breath.
fn line_into(b: &TrackAnalysis, hit: i64) -> Option<i64> {
    let block = Edge::LEVEL_MS;
    let voice = b.head.as_ref()?.part(ear::VOICE);
    let over = |i: usize, db: f32| -0.5 * f32::from(voice[i]) >= b.lufs - moves::LEAD_UNDER_DB - db;
    let sings = |i: usize| over(i, 3.0);
    let last = usize::try_from(hit / block).ok()?;
    if last < 3 || last + 3 > voice.len() || (last - 1..last + 2).any(|i| !sings(i) && !sings(i + 1)) { return None; }
    let rest = (2..last).rev().find(|&i| !sings(i - 1) && !sings(i - 2))?;
    let from = (rest..last).find(|&i| sings(i))?;
    let at = from as i64 * block;
    let bar = super::bar_ms(b) as i64;
    if !(2 * block..=bar + block / 2).contains(&(hit - at)) || !(from..last).any(|i| over(i, 0.0) && over(i + 1, 0.0)) { return None; }
    Some((at - block / 2).max(b.silence_start_ms).max(hit - bar))
}

/// Milliseconds of the new singer masked by the old band before and after the
/// drop. Use the same power thresholds as verse::band_mask, on the dry clocks.
/// Competition in the ranking is capped and cannot tell how long this lasts.
fn masked_line(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<[i64; 2]> {
    use super::bridge::Levels;
    let riff = Levels::ending(a, a.tail.as_ref()?.part(ear::BAND));
    let voice = Levels::starting(b.head.as_ref()?.part(ear::VOICE));
    let incoming = if glide { 1.0 } else { 10f64.powf(f64::from(a.lufs - b.lufs) / 20.0) };
    let gains = ear::faders(p, incoming);
    let floor = 10f64.powf(f64::from(a.lufs - 12.0) / 10.0);
    let mut time = [0, 0];
    for (i, range) in [p.in_delay_ms..p.out_fade_start_ms, p.out_fade_start_ms..p.out_fade_end_ms].into_iter().enumerate() {
        let end = range.end;
        for t in range.step_by(Edge::WAVE_MS as usize) {
            let dt = Edge::WAVE_MS.min(end - t);
            let wall = t + dt / 2;
            let [old, new] = gains(wall as f64);
            let band = riff.power(p.out_start_ms + wall)? * old[1].powi(2);
            let sung = voice.power(p.in_start_ms + wall - p.in_delay_ms)? * new[1].powi(2);
            if sung > floor && band >= 0.4 * sung { time[i] += dt; }
        }
    }
    Some(time)
}

/// Only a dry switch whose outgoing fade and bass handoff meet on
/// the incoming drop. Moving that clock must move every effect on it.
fn lead_in(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    use crate::types::{BandMove, DeckEq, Window};
    let at = p.in_fade_end_ms;
    let swap = p.bass_swap?;
    let rise = at - p.in_delay_ms;
    let hit = p.in_start_ms + rise;
    if !s.bass_swap || !s.filter_effects || !(1..=2 * super::DECLICK_MS as i64).contains(&rise)
        || b.drop_ms <= 0 || hit.abs_diff(b.drop_ms) > story::TOGETHER_MS || !super::grid_ok(b)
        || swap.at_ms < 0 || swap.len_ms <= 0 || swap.at_ms + swap.len_ms != at
        || p.high_pass.is_some_and(|h| h.start_ms != at || h.end_ms != p.duration_ms) { return None; }
    let mut dry = super::blank(TransitionKind::ReverbWash, p.out_start_ms, p.in_start_ms, p.duration_ms, String::new());
    (dry.fade_curve, dry.in_delay_ms, dry.bass_swap, dry.high_pass) = (p.fade_curve, p.in_delay_ms, p.bass_swap, p.high_pass);
    (dry.out_fade_start_ms, dry.in_fade_start_ms, dry.in_fade_end_ms) = (at, p.in_delay_ms, at);
    (dry.out_gain_db, dry.in_gain_db) = (p.out_gain_db, p.in_gain_db);
    if !p.sounds_same(&dry) { return None; }

    let block = Edge::LEVEL_MS;
    let cue = line_into(b, hit)?;
    let lead = hit - cue;
    let measured = |edge: &Edge| edge.parts.len() == 4 * edge.levels.len() && edge.levels.len() <= Edge::LEVELS;
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    if !measured(tail) || !measured(head) || lead < 2 * block
        || b.vocal_end_ms > 0 && b.vocal_start_ms < cue + block || b.vocals.iter().any(|v| v.start_ms < cue + block) { return None; }

    // Only wait for a singer. Count the bar at the outgoing tempo.
    // Extend by whole level blocks so the hit keeps its measurement window.
    let more = ((lead - at).max(0) + block - 1) / block * block;
    let mut next = p.clone();
    next.out_start_ms -= more;
    next.in_start_ms = cue;
    next.in_delay_ms = at + more - lead;
    next.in_fade_start_ms = next.in_delay_ms;
    next.in_fade_end_ms = next.in_delay_ms + block;
    next.out_fade_start_ms = at + more;
    next.bass_swap = Some(crate::types::BassSwap { at_ms: swap.at_ms + more, ..swap });
    let last = a.vocals.iter().map(|v| v.end_ms).fold(a.vocal_end_ms, i64::max);
    let clear = |start: i64, end: i64| {
        let from = start + next.in_delay_ms;
        from >= last && (from..end).step_by(block as usize).all(|ms|
            moves::sings_over(a, Some(tail), true, ms as f64, 14.0) == Some(false))
    };
    if !clear(next.out_start_ms, next.out_start_ms + next.out_fade_start_ms) {
        if a.outro_bpm < 1.0 || a.outro_bpm_confidence < super::MIN_BPM_CONFIDENCE || a.outro_stability < super::MIN_STABILITY { return None; }
        let beats = super::super::end_meter(a, a.outro_beats_per_bar);
        next.out_start_ms += (60_000.0 * f64::from(beats) / a.outro_bpm).round() as i64;
    }
    next.duration_ms = (p.duration_ms + more).min(room.out_dur.min(a.duration_ms) - next.out_start_ms);
    next.out_fade_end_ms = next.duration_ms;
    if let Some(h) = &mut next.high_pass { (h.start_ms, h.end_ms) = (next.out_fade_start_ms, next.out_fade_end_ms); }
    let from = next.out_start_ms + next.in_delay_ms;
    let lands = next.out_start_ms + next.out_fade_start_ms;
    let end = next.out_start_ms + next.duration_ms;
    let incoming = next.duration_ms - next.in_delay_ms;
    if !protection::keeps_opening(&next, b, room.in_dur) || next.out_start_ms < a.silence_start_ms.max(0) || next.duration_ms > room.max_len
        || next.duration_ms - next.out_fade_start_ms < 5 * MIN_FADE_MS || lands > a.silence_end_ms
        || 2 * incoming > room.in_dur.min(b.duration_ms) - cue || cue + incoming > head.levels.len() as i64 * block
        || !clear(next.out_start_ms, end) || moves::drums_on(a, from as f64, lands as f64) && !moves::no_drums(b, cue as f64, hit as f64) { return None; }

    let [_, after] = masked_line(p, a, b, s.match_loudness)?;
    // Keep at least half the recovered time clear, with no extra masking after the hit.
    let clear_line = |m: &TransitionPlan| masked_line(m, a, b, s.match_loudness)
        .is_some_and(|[before, rest]| 2 * before <= p.in_start_ms - cue && rest <= after);
    if !clear_line(&next) {
        // With the old singer finished, yield the mids over the first half of the line.
        let window = Window { start_ms: next.in_delay_ms, end_ms: next.in_delay_ms + lead / 2 };
        next.out_eq = Some(DeckEq { mid: Some(BandMove { window, db: super::MIDS_DOWN_DB }), ..Default::default() });
        if !clear_line(&next) { return None; }
    }
    let ear = ear::Ear::of(a, b)?;
    let heard = Hearing::measure(&next, a, b, s, &ear)?;
    let passage = |m| second::Passage::of(m, a, b, s);
    if heard.overlap > 0.0 || !Hearing::measure(p, a, b, s, &ear)?.allows(&heard)
        || !Kept::of(p, a, b, room).allows(Kept::of(&next, a, b, room)) || ear.extends_unmeasured(p, &next)
        || !second::keeps(p, &next, a, b, &ear, s) || passage(p)?.veto(&passage(&next)?).is_some() { return None; }
    next.takeover_ms = super::bridge::takeover(&next, a, b);
    next.reason = "switch on the drop with the line that leads into it".into();
    Some(next)
}

/// The best different arrangement the window search had finished ([`second`]), if it is better than the `winner` of the choices.
/// Each is voiced like the first one and held to the same limits. Its cue is another one, so what a cue decides counts as well.
/// Of those that pass the one with the best grade is played: the window's score, by which they come, is from before they were finished.
fn second_arrangement(choices: &[Arrangement], winner: usize, others: Vec<(bool, Arrangement)>, (a, b): (&TrackAnalysis, &TrackAnalysis), room: Room, s: &AutoMixSettings, mut told: Option<&mut Offers>) -> Option<Arrangement> {
    // A repair that left the beat or a line that was rescued has no score to hold another cue against.
    let (first, now) = (&choices[0], &choices[winner]);
    let was = now.1.filter(|f| f.ear.is_some() && first.1.is_some())?;
    if others.is_empty() { return None; }
    let ear = ear::Ear::of(a, b)?;
    let listen = |p: &TransitionPlan| Hearing::measure(p, a, b, s, &ear);
    let (reference, heard, worth) = (listen(&first.0)?, listen(&now.0)?, super::grade(&now.0, now.1, a, b, s)?);
    let story = story::Story::of(a, b);
    let passage = |p: &TransitionPlan| second::Passage::of(p, a, b, s);
    let mut original = None;
    let mut won: Option<(f64, usize, Arrangement)> = None;
    for (shortlisted, other) in others {
        let mut mixes = vec![other];
        voice(&mut mixes, &story, a, b, s);
        let best = if mixes.len() == 1 { 0 } else { select(&mixes, a, b, room, s, None) };
        let next = mixes.swap_remove(best);
        let Some(found) = next.1 else { continue };
        let mut refuse = |why: Veto| { if let Some(told) = &mut told { told.list.push(Offer { vetoes: vec![why], ..offer(&next.0, Source::Second) }); } };
        if !next.0.kind.beat_matched() || !second::differs(&next.0, &now.0, a, b) { refuse(Veto::NoBetter); continue; }
        if audition::density::steep_bend(&next.0) && !audition::density::steep_bend(&first.0) { refuse(Veto::Bends); continue; }
        let Some(is) = listen(&next.0) else { refuse(Veto::Unmeasured); continue };
        let kept = Kept::of(&next.0, a, b, room);
        let safe = is.risk <= heard.risk && reference.allows(&is) && heard.allows(&is) && second::gains((was, heard.shown), (found, is.shown))
            && Kept::of(&first.0, a, b, room).allows(kept) && Kept::of(&now.0, a, b, room).allows(kept)
            && second::keeps(&now.0, &next.0, a, b, &ear, s);
        let grade = if safe { super::grade(&next.0, next.1, a, b, s).filter(|&x| x >= worth) } else { None };
        let wins = grade.is_some();
        if wins && ear.extends_unmeasured(&now.0, &next.0) { refuse(Veto::Unmeasured); continue; }
        // The first eligible mix on the shortlist is what would play without
        // widening the search. Hold every challenger to that same reference.
        if wins {
            if shortlisted && won.is_none() {
                original = Some(passage(&next.0));
            } else {
                let Some(before) = original.get_or_insert_with(|| passage(&now.0)) else { refuse(Veto::Unmeasured); continue };
                let Some(after) = passage(&next.0) else { refuse(Veto::Unmeasured); continue };
                if let Some(veto) = before.veto(&after) { refuse(veto); continue; }
            }
        }
        if let Some(told) = &mut told {
            let mut vetoes = Vec::new();
            // The winner can be cleaner than the first mix, and this one has to be as good as either.
            for (p, limit) in [(&first.0, &reference), (&now.0, &heard)] {
                let faults = Kept::of(p, a, b, room).faults(kept).into_iter().chain(limit.faults(&is));
                for veto in faults { if !vetoes.contains(&veto) { vetoes.push(veto); } }
            }
            if vetoes.is_empty() && !wins { vetoes.push(Veto::NoBetter); }
            told.list.push(Offer { rank: Some(is.rank()), vetoes, ..offer(&next.0, Source::Second) });
        }
        if let Some(grade) = grade.filter(|&x| won.as_ref().is_none_or(|w| x > w.0)) {
            won = Some((grade, told.as_ref().map_or(0, |told| told.list.len() - 1), next));
        }
    }
    let (_, at, (mut p, found)) = won?;
    if let Some(told) = told {
        for (i, o) in told.list.iter_mut().enumerate() { o.chosen = i == at; }
        told.runner_up = Some(Box::new(now.0.clone()));
    }
    p.reason += ", the second arrangement";
    Some((p, found))
}

/// The beat of an ending can give out a bar or two into its last chorus. Every mix on the beat then covers that chorus.
/// Let it play, and hand over at the songs' own speeds as if there were no shared beat, when that sounds as clean.
fn wait_for_drop(choices: &mut Vec<Arrangement>, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) {
    let covers = |p: &TransitionPlan| p.kind.beat_matched() && protection::covers_drop(p, a, b, room.out_dur);
    if !choices.iter().any(|(p, _)| covers(p)) { return; }
    if choices.iter().any(|(p, _)| !covers(p)) {
        choices.retain(|(p, _)| !covers(p));
        return;
    }
    let (mut later, _) = arrange(Some(a), Some(b), room.out_dur, room.in_dur, &AutoMixSettings { beat_match: false, ..s.clone() });
    if protection::worth_waiting(&choices[0].0, &later, a, b, room, s) {
        later.reason = later.reason.replace("beat matching off", "the beat gives out under the last chorus");
        *choices = vec![(later, None)];
    }
}

/// All techniques are judged on what reaches the two faders, including
/// the return to solo playback. A cue's internal grid score has no common
/// units with the worth of an echo or a drum loop.
struct Hearing {
    cut: f64,
    overlap: f64,
    holes: f64,
    dip: f64,
    peak: f64,
    risk: f64,
    reward: f64,
    lost: f64,
    /// What only the finished mix shows, against its costs. The moment is one of those.
    shown: f64,
}

impl Hearing {
    fn measure(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings, ear: &ear::Ear) -> Option<Self> {
        let h = ear.for_shuffle(p, !s.match_loudness);
        let hit = p.bass_swap.map_or(p.takeover_ms.unwrap_or(p.in_fade_end_ms), |swap| swap.at_ms + swap.len_ms);
        let gain = if s.match_loudness { 1.0 } else { 10f64.powf(f64::from(a.lufs - b.lufs) / 10.0) };
        let shape = forecast::at_gain(p, a, b, hit, gain)?;
        let lift = audition::landing(p, a, b, s.match_loudness)?.lift;
        let cut = sung_cut_s(p, a, s.style).max(h.cut_s);
        let overlap = moves::lead_overlap(p, a, b).max(h.voices_s);
        let masking = audition::verse::competition(p, a, b, s.match_loudness);
        let risk = cut + overlap + h.holes_s + masking;
        let dip = (-h.dip_db).max(shape.dip);
        let peak = shape.peak;
        // A drop earns credit only when its approach is audible and
        // the groove survives it. A loud transient alone buys nothing.
        let release = shape.preview * h.drive * lift.clamp(0.0, 3.0);
        let story = story::Story::of(a, b);
        let lost = story.broken(p);
        let shown = h.drive + release + story::resolution(p, a, b) - h.cost() - shape.cost();
        let reward = h.moment + shown - lost;
        (risk.is_finite() && reward.is_finite()).then_some(Self { cut, overlap, holes: h.holes_s, dip, peak, risk, reward, lost, shown })
    }

    /// Whether `next` stays within the faults of this mix, the first one
    /// proposed. No reward makes up for one that does not.
    fn allows(&self, next: &Self) -> bool {
        next.lost <= self.lost && next.cut <= self.cut && next.overlap <= self.overlap && next.holes <= self.holes
            && next.dip <= self.dip.max(4.0) + 1.0 && next.peak <= self.peak.max(1.0) + 1.0
    }

    /// Each limit of [`Hearing::allows`] that `next` breaks.
    fn faults(&self, next: &Self) -> Vec<Veto> {
        let within = [
            (Veto::Story, next.lost <= self.lost), (Veto::Cut, next.cut <= self.cut), (Veto::Overlap, next.overlap <= self.overlap),
            (Veto::Holes, next.holes <= self.holes), (Veto::Dip, next.dip <= self.dip.max(4.0) + 1.0), (Veto::Peak, next.peak <= self.peak.max(1.0) + 1.0),
        ];
        within.into_iter().filter(|(_, ok)| !ok).map(|(veto, _)| veto).collect()
    }

    /// Lowest first. Risk has no margin on purpose. It is counted in
    /// blocks of 200 ms and usually ties exactly. On saved songs every
    /// margin that changed a pick only let more singing collide.
    fn rank(&self) -> (f64, f64) {
        (self.risk, -self.reward)
    }
}

/// What each song keeps in a mix. They are held one by one, so a mix
/// that already skips too much of an intro can't be traded for one that
/// covers the last drop as well.
#[derive(Clone, Copy)]
struct Kept { ending: bool, opening: bool, drop: bool }

impl Kept {
    fn of(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Self {
        Self {
            ending: protection::keeps_ending(p, a, b, room.out_dur, None),
            opening: protection::keeps_opening(p, b, room.in_dur),
            drop: !protection::covers_drop(p, a, b, room.out_dur),
        }
    }

    fn allows(self, next: Self) -> bool {
        self.ending <= next.ending && self.opening <= next.opening && self.drop <= next.drop
    }

    fn faults(self, next: Self) -> Vec<Veto> {
        [(Veto::Ending, self.ending && !next.ending), (Veto::Opening, self.opening && !next.opening), (Veto::Drop, self.drop && !next.drop)]
            .into_iter().filter(|(_, lost)| *lost).map(|(veto, _)| veto).collect()
    }
}

/// The one to play. `told` lists `choices` and hears what became of each.
fn select(choices: &[Arrangement], a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, mut told: Option<&mut Offers>) -> usize {
    let mut tell = |i: usize, rank: Option<(f64, f64)>, vetoes: &dyn Fn() -> Vec<Veto>| {
        if let Some(o) = told.as_mut().and_then(|told| told.list.get_mut(i)) { (o.rank, o.vetoes) = (rank, vetoes()); }
    };
    let ear = ear::Ear::of(a, b);
    let listen = |p| Hearing::measure(p, a, b, s, ear.as_ref()?);
    let Some(reference) = listen(&choices[0].0) else {
        for i in 1..choices.len() { tell(i, None, &|| vec![Veto::Unmeasured]); }
        if let Some(o) = told.and_then(|told| told.list.first_mut()) { o.chosen = true; }
        return 0;
    };
    tell(0, Some(reference.rank()), &Vec::new);
    let kept = Kept::of(&choices[0].0, a, b, room);
    let mut best = reference.rank();
    let mut winner = 0;
    for (i, (p, _)) in choices.iter().enumerate().skip(1) {
        if choices[..i].iter().any(|(prior, _)| prior.sounds_same(p)) { tell(i, None, &|| vec![Veto::Same]); continue; }
        // An arrangement at native speed that already kept both lines
        // rules out reintroducing a forced bend through a different repair.
        if audition::density::steep_bend(p) && !audition::density::steep_bend(&choices[0].0) { tell(i, None, &|| vec![Veto::Bends]); continue; }
        let keeps = Kept::of(p, a, b, room);
        if !kept.allows(keeps) { tell(i, None, &|| kept.faults(keeps)); continue; }
        let Some(next) = listen(p) else { tell(i, None, &|| vec![Veto::Unmeasured]); continue };
        tell(i, Some(next.rank()), &|| reference.faults(&next));
        // Apply the same limits against a fixed reference for every
        // contender. Several small concessions must not accumulate.
        if reference.allows(&next) && next.rank() < best {
            winner = i;
            best = next.rank();
        }
    }
    if let Some(o) = told.and_then(|told| told.list.get_mut(winner)) { o.chosen = true; }
    winner
}

#[cfg(test)]
mod tests {
    use super::super::blank;
    use super::*;
    use crate::types::{BassSwap, Edge};

    const LENGTH: i64 = 240_000;

    #[test]
    fn ease_the_old_band_only_after_the_singer_finishes() {
        use super::super::last_line::tests::{Pair, dj};
        use crate::automix::mixer::Mixer;
        let (mut a, b) = Pair { thin: 0, band: 30, sung: 8, stops: false, last_drop_ms: 0, rest: 2, drop: 2, voice: 12, bpm: 120.0 }.songs();
        let mut p = blank(TransitionKind::BeatMatched, 224_000, 0, 16_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 9_500, len_ms: 500, cut_hz: 180.0 });
        (p.in_fade_end_ms, p.out_fade_start_ms) = (4_000, 12_000);
        let s = dj();
        let room = Room::new(Some(&a), Some(&b), LENGTH, LENGTH, &s);
        let choose = |a: &TrackAnalysis, s: &AutoMixSettings| ease_band((p.clone(), None), a, &b, room, s, None).0;
        let next = choose(&a, &s);
        let mid = next.out_eq.unwrap().mid.unwrap();
        assert_eq!((mid.window.start_ms, mid.window.end_ms, mid.db), (8_000, 10_000, -6.0));
        assert!(next.in_eq.is_none());
        assert_eq!(next.bass_swap, p.bass_swap);
        let render = |plan: &TransitionPlan| {
            let mut mixer = Mixer::new(16_000, 1);
            mixer.prepare(plan);
            mixer.configure(plan);
            let mut tone: Vec<f32> = (0..16_000 * 12).map(|i| 0.1 * (std::f32::consts::TAU * 750.0 * i as f32 / 16_000.0).sin()).collect();
            mixer.process(&mut tone, &vec![0.0; 16_000 * 12]);
            tone
        };
        let (dry, wet) = (render(&p), render(&next));
        let change = |second: usize| {
            let power = |samples: &[f32]| samples[second * 16_000..second * 16_000 + 8_000].iter().map(|x| x * x).sum::<f32>();
            10.0 * (power(&wet) / power(&dry)).log10()
        };
        assert!(change(7).abs() < 0.1 && (change(11) + 6.0).abs() < 1.0);
        assert_eq!(choose(&a, &AutoMixSettings { previous: Some(p.kind), ..s.clone() }), p);
        let mut told = Offers { list: vec![Offer { chosen: true, ..offer(&p, Source::First) }], runner_up: None };
        assert_eq!(ease_band((p.clone(), None), &a, &b, room, &s, Some(&mut told)).0, next);
        assert!(told.list[1].chosen && !told.list[0].chosen);
        assert_eq!(told.runner_up.as_deref(), Some(&p));
        a.vocal_end_ms = 233_000;
        assert_eq!(choose(&a, &s), p);
        a.vocal_end_ms = 220_000;
        p.out_fade_end_ms = 14_000;
        p.out_tail = Some(crate::types::Tail { db: -9.0, end_ms: 16_000 });
        assert!(super::super::voicing::ease_band(&p, &a, &b).is_some());
        a.tail.as_mut().unwrap().parts[ear::VOICE * Edge::LEVELS + Edge::LEVELS - 5] = 32;
        assert!(super::super::voicing::ease_band(&p, &a, &b).is_none());
    }

    fn heard(overlap: f64, reward: f64) -> Hearing {
        Hearing { cut: 0.0, overlap, holes: 0.0, dip: 5.0, peak: 1.0, risk: overlap, reward, lost: 0.0, shown: 0.0 }
    }

    /// Four quiet bars, the attack at 8 s and a line from 20 s. The long blend comes in just past the attack and brings its
    /// riff along under that line.
    fn a_skipped_attack() -> (TrackAnalysis, TrackAnalysis, Arrangement) {
        use super::super::last_line::tests::Pair;
        use crate::types::Beat;
        let (mut a, mut b) = Pair { thin: 0, band: 30, sung: 6, stops: false, last_drop_ms: 0, rest: 2, drop: 4, voice: 10, bpm: 120.0 }.songs();
        let beats = |from: i64| (0..128).map(|i| Beat { at_ms: from + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        (a.outro_beats, b.intro_beats) = (beats(176_000), beats(0));
        // Nothing in the run-up can go round.
        for bar in &mut b.intro_bars { (bar.repeat1, bar.repeat4, bar.repeat8) = (None, None, None); }
        for bar in &mut b.intro_bars[..4] { (bar.level_db, bar.low_db) = (-10.0, -13.0); }
        let head = b.head.as_mut().unwrap();
        head.levels[..40].fill(48);
        head.mids[..40].fill(50);
        head.highs[..40].fill(60);
        let mut p = blank(TransitionKind::BeatMatched, 200_000, 8_006, 40_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 30_000, len_ms: 500, cut_hz: 180.0 });
        (p.in_fade_end_ms, p.out_fade_start_ms) = (6_000, 30_000);
        (a, b, (p, Some(Found { loose: false, worth: 0.0, lands: true, ear: Some(0.0) })))
    }

    fn repaired(choices: &[Arrangement], a: &TrackAnalysis, b: &TrackAnalysis) -> Option<Arrangement> {
        let s = super::super::last_line::tests::dj();
        pickup(choices, &story::Story::of(a, b), a, b, Room::new(Some(a), Some(b), LENGTH, LENGTH, &s), &s)
    }

    #[test]
    fn a_shorter_phrase_plays_the_skipped_attack_and_clears_the_line() {
        let (a, b, first) = a_skipped_attack();
        let s = super::super::last_line::tests::dj();
        let next = repaired(std::slice::from_ref(&first), &a, &b).expect("a full run-up before the singer");
        let p = &next.0;
        assert!(p.in_start_ms <= 4_000 && p.duration_ms <= 16_000 && protection::heard_to(p) >= protection::heard_to(&first.0));
        assert!(lands(p, b.drop_ms, 2_000) && crate::automix::mixer::deck_gains(p)(p.wall_of_in_song((b.drop_ms - p.in_start_ms) as f64)).1 >= 0.9);
        // It wins like any repair, and once it is there nothing is left to repair.
        let both = [first.clone(), next];
        assert_eq!(select(&both, &a, &b, Room::new(Some(&a), Some(&b), LENGTH, LENGTH, &s), &s, None), 1);
        assert!(repaired(&both, &a, &b).is_none());
        // Without a line to clear, or with the attack played, the longer blend is a choice and not a fault.
        let mut quiet = a.clone();
        let parts = &mut quiet.tail.as_mut().unwrap().parts;
        parts[ear::BAND * Edge::LEVELS..(ear::BAND + 1) * Edge::LEVELS].fill(200);
        assert!(repaired(std::slice::from_ref(&first), &quiet, &b).is_none());
        let mut plays = first;
        (plays.0.in_start_ms, plays.0.in_fade_end_ms) = (4_000, 2_000);
        assert!(repaired(&[plays], &a, &b).is_none());
    }

    #[test]
    fn a_doubtful_attack_is_left_alone() {
        let (a, b, first) = a_skipped_attack();
        for (why, change) in [
            ("no sure downbeat", (|b| b.intro_beats[16].sure = false) as fn(&mut TrackAnalysis)),
            ("the sure beat is no downbeat", |b| b.intro_beats[16].downbeat = false),
            ("the mark is beside the bar", |b| b.drop_ms += 160),
            ("no mark", |b| b.drop_ms = 0),
            ("a rest before it", |b| b.intro_bars[3].level_db = -20.0),
            ("a pad before it", |b| for bar in &mut b.intro_bars[2..4] { bar.pulse = 0.0; bar.low_db = -40.0; }),
            ("one loud bar", |b| (b.intro_bars[5].level_db, b.intro_bars[5].low_db) = (-10.0, -13.0)),
            ("a missing bar line", |b| { b.intro_bars.remove(3); }),
            ("a tempo nobody is sure of", |b| b.intro_bpm_confidence = 0.4),
            ("bars nobody is sure of", |b| b.downbeat_confidence = 0.4),
            ("a run-up that is sung", |b| b.vocal_start_ms = 6_000),
            ("a voice before the first word", |b| b.head.as_mut().unwrap().parts[ear::VOICE * Edge::LEVELS + 32..][..5].fill(32)),
            ("nothing measured", |b| b.head = None),
        ] {
            let mut b = b.clone();
            change(&mut b);
            assert!(repaired(std::slice::from_ref(&first), &a, &b).is_none(), "{why}");
        }
    }

    /// The old song without its drummer from 228 s, its singer done by 227.6 s. The new one hits at 16 s, sung into from 14.6 s,
    /// with its first word timed at 20 s. The switch opens on the hit, at 230 s of the old song.
    fn a_hit_sung_into() -> (TrackAnalysis, TrackAnalysis, TransitionPlan) {
        use super::super::last_line::tests::Pair;
        let (a, mut b) = Pair { thin: 6, band: 50, sung: 6, stops: false, last_drop_ms: 0, rest: 2, drop: 8, voice: 10, bpm: 120.0 }.songs();
        sing(b.head.as_mut().unwrap(), 14_600..17_400, 32);
        let mut p = blank(TransitionKind::ReverbWash, 228_000, 15_980, 6_000, String::new());
        p.fade_curve = crate::types::FadeCurve::SineSquared;
        (p.in_delay_ms, p.in_fade_start_ms, p.in_fade_end_ms, p.out_fade_start_ms) = (1_980, 1_980, 2_000, 2_000);
        p.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        (a, b, p)
    }

    /// Sets the voice over `ms` of a stored end, in half dB down.
    fn sing(edge: &mut Edge, ms: std::ops::Range<usize>, level: u8) {
        edge.parts[ear::VOICE * Edge::LEVELS..][ms.start / 200..ms.end / 200].fill(level);
    }

    fn led_in(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
        let s = super::super::last_line::tests::dj();
        lead_in(p, a, b, Room::new(Some(a), Some(b), LENGTH, LENGTH, &s), &s)
    }

    /// Where the new song's hit falls in the old one.
    fn hit_at(p: &TransitionPlan) -> i64 { p.out_start_ms + p.in_delay_ms + 16_000 - p.in_start_ms }

    #[test]
    fn a_switch_on_a_hit_brings_in_the_line_that_leads_to_it() {
        let (a, b, p) = a_hit_sung_into();
        let next = led_in(&p, &a, &b).expect("the old singer is done and nobody drums");
        assert!((14_400..=14_600).contains(&next.in_start_ms) && hit_at(&next) == 230_000 && next.in_fade_end_ms - next.in_delay_ms <= 200, "{next:?}");
        let swap = next.bass_swap.unwrap();
        assert_eq!(next.out_start_ms + swap.at_ms + swap.len_ms, 230_000, "the bass still changes hands on the hit");
        assert!(led_in(&next, &a, &b).is_none(), "nothing is left to bring in");
        // A plan that began right before the hit gets room for the line.
        let mut short = p.clone();
        (short.out_start_ms, short.duration_ms, short.in_delay_ms, short.in_fade_start_ms, short.in_fade_end_ms) = (229_000, 5_000, 980, 980, 1_000);
        (short.out_fade_start_ms, short.out_fade_end_ms, short.bass_swap.as_mut().unwrap().at_ms) = (1_000, 5_000, 875);
        short.high_pass = Some(crate::types::Sweep { start_ms: 1_000, end_ms: 5_000, from_hz: 20.0, to_hz: 300.0 });
        let longer = led_in(&short, &a, &b).unwrap();
        let h = longer.high_pass.unwrap();
        assert_eq!((h.start_ms, h.end_ms), (1_600, 5_600));
        assert!(longer.in_delay_ms == 100 && hit_at(&longer) == 230_000 && longer.out_start_ms + longer.out_fade_end_ms == 234_000, "{longer:?}");
        // The last word runs into the line, so the hit waits a bar.
        let mut sung = a.clone();
        sung.vocal_end_ms = 229_200;
        sing(sung.tail.as_mut().unwrap(), 47_000..49_200, 32);
        assert!(led_in(&p, &sung, &b).is_none(), "waiting over too quiet an ending leaves a dip");
        let (mut sung, _) = super::super::last_line::tests::Pair { thin: 6, band: 36, sung: 6, stops: false, last_drop_ms: 0, rest: 2, drop: 8, voice: 10, bpm: 120.0 }.songs();
        sung.vocal_end_ms = 229_200;
        sing(sung.tail.as_mut().unwrap(), 47_000..49_200, 32);
        let later = led_in(&p, &sung, &b).expect("a bar later both have finished");
        assert!(hit_at(&later) == 232_000 && moves::lead_overlap(&later, &sung, &b) == 0.0, "{later:?}");
    }

    #[test]
    fn count_masking_time_before_and_after_the_drop() {
        let (mut a, b, p) = a_hit_sung_into();
        let band = |a: &mut TrackAnalysis, db| a.tail.as_mut().unwrap().parts[ear::BAND * Edge::LEVELS..ear::VOICE * Edge::LEVELS].fill(db);
        let plain = led_in(&p, &a, &b).unwrap();
        assert!(plain.out_eq.is_none());
        band(&mut a, 32);
        assert!(masked_line(&plain, &a, &b, false).unwrap()[0] > 1_000);
        let eased = led_in(&p, &a, &b).unwrap();
        assert!(eased.out_eq.unwrap().mid.is_some());
        assert!(masked_line(&eased, &a, &b, false).unwrap()[0] < 700);
        band(&mut a, 12);
        assert!(led_in(&p, &a, &b).is_none());
    }

    #[test]
    fn waiting_moves_the_whole_switch_and_still_leaves_a_release() {
        let (mut a, b, mut p) = a_hit_sung_into();
        p.high_pass = Some(crate::types::Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
        p.out_start_ms = 234_000;
        a.vocal_end_ms = 235_000;
        let next = led_in(&p, &a, &b).unwrap();
        assert_eq!(hit_at(&next), 238_000);
        assert_eq!(next.out_start_ms + next.duration_ms, LENGTH);
        let h = next.high_pass.unwrap();
        assert_eq!((h.start_ms, h.end_ms), (next.out_fade_start_ms, next.out_fade_end_ms));
        assert_eq!(next.bass_swap.unwrap().at_ms + 125, h.start_ms);
        a.outro_bpm = 90.0;
        assert!(led_in(&p, &a, &b).is_none(), "not enough time for the fade");
        a.outro_bpm = 120.0;
        a.outro_bpm_confidence = 0.0;
        assert!(led_in(&p, &a, &b).is_none(), "no measured bar to wait");
    }

    #[test]
    fn a_line_that_does_not_lead_into_the_hit_is_left_alone() {
        let (a, b, p) = a_hit_sung_into();
        for (why, change) in [
            ("it starts on the hit", (|_, b, _| sing(b.head.as_mut().unwrap(), 14_600..15_800, 200)) as fn(&mut TrackAnalysis, &mut TrackAnalysis, &mut TransitionPlan)),
            ("it is over before the hit", |_, b, _| sing(b.head.as_mut().unwrap(), 15_400..17_400, 200)),
            ("it began long before", |_, b, _| sing(b.head.as_mut().unwrap(), 10_000..14_600, 32)),
            ("nobody has listened to it", |_, b, _| b.head = None),
            ("nobody has listened to the old song", |a, _, _| a.tail = None),
            ("the old singer goes on", |a, _, _| { a.vocal_end_ms = 238_000; sing(a.tail.as_mut().unwrap(), 47_000..58_000, 32); }),
            ("an unmarked voice returns", |a, _, _| sing(a.tail.as_mut().unwrap(), 52_000..52_200, 32)),
            ("a late word in a quiet tail", |a, _, _| a.vocals.push(crate::types::VocalSpan { start_ms: 233_100, end_ms: 233_120 })),
            ("a word under the rise", |_, b, _| b.vocals.push(crate::types::VocalSpan { start_ms: 14_620, end_ms: 14_640 })),
            ("no drop", |_, b, _| b.drop_ms = 0),
            ("an independent sweep", |_, _, p| p.high_pass = Some(crate::types::Sweep { start_ms: 5_800, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 })),
            ("a late swap", |_, _, p| p.bass_swap.as_mut().unwrap().at_ms += 1),
            ("a broken stem", |a, _, _| { a.tail.as_mut().unwrap().parts.pop(); }),
            ("the measured head ends during the fade", |_, b, _| {
                let h = b.head.as_mut().unwrap();
                h.parts = h.parts.as_chunks::<{ Edge::LEVELS }>().0.iter().flat_map(|p| p[..90].iter().copied()).collect();
                h.levels.truncate(90);
            }),
            ("too little incoming music", |_, b, _| b.silence_end_ms = 24_000),
            ("two drummers", |a, b, _| {
                a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
                b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
            }),
            ("the old song leaves through a filter", |_, _, p| p.low_pass = Some(crate::types::Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20_000.0, to_hz: 1_000.0 })),
        ] {
            let (mut a, mut b, mut p) = (a.clone(), b.clone(), p.clone());
            change(&mut a, &mut b, &mut p);
            assert!(led_in(&p, &a, &b).is_none(), "{why}");
        }
    }

    #[test]
    fn an_attack_lands_only_with_its_bass_and_after_an_audible_bar() {
        let mut p = mix(232_000, 0, 7_500).0;
        assert!(lands(&p, 8_000, 2_000));
        // Heard as two.
        for hit in [7_940, 8_040] { assert!(!lands(&p, hit, 2_000), "{hit}"); }
        // The song comes up with the attack, or after the bar before it.
        p.in_fade_end_ms = 11_500;
        assert!(!lands(&p, 8_000, 2_000));
        p.in_fade_end_ms = 2_000;
        (p.in_start_ms, p.bass_swap.as_mut().unwrap().at_ms) = (7_000, 500);
        assert!(!lands(&p, 8_000, 2_000));
        p.bass_swap = None;
        assert!(!lands(&p, 8_000, 2_000));
    }

    #[test]
    fn a_loudness_glide_neither_opens_nor_closes_the_fader_on_an_attack() {
        use crate::types::{FaderRide, Window};
        // The widest gap a glide carries, either way.
        for in_gain_db in [-9.0, 0.0, 9.0] {
            let open = TransitionPlan { in_gain_db, ..mix(232_000, 0, 7_500).0 };
            assert!(lands(&open, 8_000, 2_000), "{in_gain_db}");
            let opening = TransitionPlan { in_fade_end_ms: 12_000, ..open.clone() };
            assert!(!lands(&opening, 8_000, 2_000), "still coming up, {in_gain_db}");
            // A ride moves the fader, so it counts.
            let window = Window { start_ms: 8_000, end_ms: 10_000 };
            let ridden = TransitionPlan { fader_ride: Some(FaderRide { outgoing: false, approach: None, window, db: -2.0 }), ..open };
            assert!(!lands(&ridden, 8_000, 2_000), "held down, {in_gain_db}");
        }
    }

    #[test]
    fn no_reward_buys_a_fault() {
        // One block of two singers against the best landing there is.
        assert!(heard(0.4, -40.0).rank() < heard(0.6, 10.0).rank());
        // The usual case is a tie, where the better landing wins.
        assert!(heard(0.4, -9.9).rank() < heard(0.4, -10.0).rank());
        let first = heard(0.4, -40.0);
        assert!(first.allows(&heard(0.4, 10.0)) && first.allows(&heard(0.0, 10.0)));
        for fault in [
            |h: &mut Hearing| h.cut = 0.2, |h: &mut Hearing| h.overlap = 0.6, |h: &mut Hearing| h.holes = 0.2,
            |h: &mut Hearing| h.dip = 6.1, |h: &mut Hearing| h.peak = 2.1, |h: &mut Hearing| h.lost = 2.0,
        ] {
            // Even where another fault went away and the total is lower.
            let mut next = Hearing { risk: 0.0, ..heard(0.0, 10.0) };
            fault(&mut next);
            assert!(!first.allows(&next));
        }
    }

    /// Both songs at one level throughout, nobody singing. The last drop is half a minute before the end.
    fn songs() -> (TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let mut parts = vec![32; 4 * n];
        parts[ear::VOICE * n..].fill(200);
        let edge = Edge { levels: vec![28; n], bass_percent: vec![30; n], mids: vec![34; n], highs: vec![40; n], parts, ..Default::default() };
        let song = TrackAnalysis { duration_ms: LENGTH, silence_end_ms: LENGTH, bpm: 120.0, beats_per_bar: 4, lufs: -14.0, ..Default::default() };
        (TrackAnalysis { tail: Some(edge.clone()), last_drop_ms: 210_000, ..song.clone() },
            TrackAnalysis { head: Some(edge), duration_ms: 60_000, silence_end_ms: 60_000, ..song })
    }

    /// The old song is let go over the four seconds before `end`, the bass changing hands at `swap`.
    fn mix(end: i64, cue: i64, swap: i64) -> Arrangement {
        let mut p = blank(TransitionKind::BeatMatched, end - 12_000, cue, 12_000, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms) = (2_000, 8_000);
        p.bass_swap = Some(BassSwap { at_ms: swap, len_ms: 500, cut_hz: 180.0 });
        (p, None)
    }

    #[test]
    fn the_new_lead_can_be_under_way_before_its_first_marker() {
        let ((a, mut b), s) = (songs(), super::super::last_line::tests::dj());
        b.vocal_start_ms = 20_000;
        let voice = &mut b.head.as_mut().unwrap().parts[ear::VOICE * Edge::LEVELS..];
        voice[..25].fill(40);
        voice[5..8].fill(200); // a breath
        let mut p = mix(232_000, 0, 9_000).0;
        let hear = |p: &TransitionPlan| second::Passage::of(p, &a, &b, &s).unwrap();
        p.in_fade_end_ms = 200;
        let on_time = hear(&p);
        p.in_fade_end_ms = 6_000;
        assert_eq!(on_time.veto(&hear(&p)), Some(Veto::Opening));
        assert_eq!(hear(&p).veto(&on_time), None);
        b.head.as_mut().unwrap().parts.clear();
        assert!(second::Passage::of(&p, &a, &b, &s).is_none());
    }

    #[test]
    fn check_the_whole_overlap_for_a_peak_or_a_sustained_dip() {
        let ((mut a, mut b), s) = (songs(), super::super::last_line::tests::dj());
        let p = mix(232_000, 0, 9_000).0;
        let hear = |a: &TrackAnalysis, b: &TrackAnalysis| second::Passage::of(&p, a, b, &s).unwrap();
        let flat = hear(&a, &b);
        // Well before the handoff, one hot block on the old deck.
        a.tail.as_mut().unwrap().levels[202] = 2;
        let peak = hear(&a, &b);
        assert_eq!(flat.veto(&peak), Some(Veto::Peak));
        assert_eq!(peak.veto(&peak), None);
        a.tail.as_mut().unwrap().levels[200..210].fill(100);
        b.head.as_mut().unwrap().levels[..10].fill(100);
        assert_eq!(flat.veto(&hear(&a, &b)), Some(Veto::Dip));
        // A missing flank cannot establish the reference level.
        assert!(second::Passage::of(&mix(194_000, 0, 9_000).0, &a, &b, &s).is_none());
    }

    #[test]
    fn one_hit_past_the_mix_cannot_win_a_second_arrangement() {
        let ((a, mut b), s) = (songs(), super::super::last_line::tests::dj());
        b.duration_ms = LENGTH;
        b.silence_end_ms = LENGTH;
        let room = Room::new(Some(&a), Some(&b), LENGTH, LENGTH, &s);
        let compare = |cue| {
            let found = Found { loose: false, worth: 0.0, lands: true, ear: Some(0.0) };
            let first = (mix(232_000, cue, 10_000).0, Some(found));
            let mut next = mix(232_000, cue, 26_000).0;
            next.out_start_ms -= 16_000;
            next.duration_ms += 16_000;
            next.out_fade_start_ms += 16_000;
            next.out_fade_end_ms += 16_000;
            // A bass passage with one kick 3.8 s after the longer mix ends.
            let mut b = b.clone();
            let head = b.head.as_mut().unwrap();
            head.parts[..Edge::LEVELS].fill(80);
            head.parts[ear::BAND * Edge::LEVELS..ear::VOICE * Edge::LEVELS].fill(80);
            head.parts[((cue + 31_800) / Edge::LEVEL_MS) as usize] = 34;
            let ear = ear::Ear::of(&a, &b).unwrap();
            let shown = |p| Hearing::measure(p, &a, &b, &s, &ear).unwrap().shown;
            let gains = second::gains((found, shown(&first.0)), (found, shown(&next)));
            let mut told = Offers::default();
            let chosen = second_arrangement(&[first], 0, vec![(false, (next, Some(found)))], (&a, &b), room, &s, Some(&mut told));
            assert!(chosen.is_none());
            (gains, told.list[0].vetoes.clone())
        };
        assert_eq!(compare(16_000), (false, vec![Veto::NoBetter]));
        // Shift the same passage until the kick is the last measured block.
        // Repeating it past 60 s would win. The first mix needs no estimate.
        assert_eq!(compare(28_000), (true, vec![Veto::Unmeasured]));
    }

    /// The last word on a second arrangement: it is played only where nothing is worse and the total is better.
    #[test]
    fn a_second_arrangement_has_to_win_without_a_loss() {
        let ((a, b), s) = (second::tests::songs(), super::super::last_line::tests::dj());
        let mut beside = Beside { playback: true, ..Default::default() };
        let first = arrange_two(Some(&a), Some(&b), LENGTH, LENGTH, &s, Some(&mut beside));
        let room = Room::new(Some(&a), Some(&b), LENGTH, LENGTH, &s);
        let played = |first: &Arrangement, other: Arrangement| second_arrangement(std::slice::from_ref(first), 0, vec![(false, other)], (&a, &b), room, &s, None);
        let better = beside.others.into_iter().map(|(_, m)| m).find(|x| played(&first, x.clone()).is_some()).expect("one that is better");
        let with = |f: fn(&mut TransitionPlan, &mut Found)| { let (mut p, mut found) = (better.0.clone(), better.1.unwrap()); f(&mut p, &mut found); (p, Some(found)) };
        // Not the same mix again, one that left the beat, or one that was never heard or scored.
        let same = Some(Found { worth: 90.0, ..first.1.unwrap() });
        assert!(played(&first, (first.0.clone(), same)).is_none());
        assert!(played(&first, with(|p, found| { p.kind = TransitionKind::ReverbWash; found.worth += 90.0; })).is_none());
        assert!(played(&first, with(|_, found| found.ear = None)).is_none() && played(&first, (better.0.clone(), None)).is_none());
        assert!(played(&(first.0.clone(), None), better.clone()).is_none());
        // Not a worse layout, a last line lost, a tempo further off or a new singer who comes in on half a line.
        assert!(played(&first, with(|_, found| found.worth -= 30.0)).is_none());
        assert!(played(&first, with(|p, found| { p.out_start_ms -= 24_000; found.worth += 90.0; })).is_none());
        assert!(played(&first, with(|p, found| { p.tempo_ratio = 1.05; found.worth += 90.0; })).is_none());
        assert!(played(&first, with(|p, found| { p.in_start_ms += 8_000; found.worth += 90.0; })).is_none());
        // Told of, the answer is the same, and the one it beat is what it could fall back to.
        let told = |other: Arrangement| {
            let mut told = Offers { list: vec![Offer { chosen: true, ..offer(&first.0, Source::First) }], runner_up: None };
            let won = second_arrangement(std::slice::from_ref(&first), 0, vec![(false, other)], (&a, &b), room, &s, Some(&mut told)).is_some();
            (won, told.list.iter().map(|o| o.chosen).collect::<Vec<_>>(), told.list[1].vetoes.clone(), told.runner_up.map(|p| *p))
        };
        assert_eq!(told(better.clone()), (true, vec![false, true], vec![], Some(first.0.clone())));
        assert_eq!(told(with(|_, found| found.worth -= 30.0)), (false, vec![true, false], vec![Veto::NoBetter], None));
        // Of several the best grade is played, wherever it comes, and the first of two alike. The rest stay in the trace.
        let grade = |x: &Arrangement| super::super::grade(&x.0, x.1, &a, &b, &s).unwrap();
        let (no, more) = (with(|_, found| found.worth -= 30.0), with(|_, found| found.worth += 6.0));
        assert!(grade(&more) > grade(&better));
        for (others, at) in [(vec![no.clone(), better.clone()], 1), (vec![better.clone(), no, more.clone()], 2), (vec![more.clone(), better.clone()], 0), (vec![more.clone(), more], 0)] {
            let mut told = Offers { list: vec![Offer { chosen: true, ..offer(&first.0, Source::First) }], ..Default::default() };
            let (_, found) = second_arrangement(std::slice::from_ref(&first), 0, others.iter().cloned().map(|m| (false, m)).collect(), (&a, &b), room, &s, Some(&mut told)).unwrap();
            assert_eq!(found.unwrap().worth, others[at].1.unwrap().worth);
            assert_eq!(told.list.iter().map(|o| o.chosen).collect::<Vec<_>>(), (0..=others.len()).map(|i| i == at + 1).collect::<Vec<_>>());
            assert_eq!(told.runner_up, Some(Box::new(first.0.clone())));
        }
        // Turned down before it is weighed, or for what only the winner keeps, it says so as well.
        let vetoes = |choices: &[Arrangement], other: Arrangement| {
            let mut told = Offers::default();
            assert!(second_arrangement(choices, choices.len() - 1, vec![(false, other)], (&a, &b), room, &s, Some(&mut told)).is_none() && told.runner_up.is_none());
            assert!(told.list.len() == 1 && !told.list[0].chosen && told.list[0].source == Source::Second, "{told:?}");
            told.list[0].vetoes.clone()
        };
        assert_eq!(vetoes(std::slice::from_ref(&first), (first.0.clone(), same)), [Veto::NoBetter]);
        let sooner = with(|p, found| { p.out_start_ms -= 24_000; found.worth -= 30.0; });
        let mut cuts = first.clone();
        cuts.0.out_start_ms -= 24_000;
        assert_eq!(vetoes(std::slice::from_ref(&cuts), sooner.clone()), [Veto::NoBetter], "it cuts no more than that one");
        assert!(vetoes(&[cuts, first.clone()], sooner).contains(&Veto::Cut));
        // Won once, it does not lose to the one it beat.
        assert!(played(&better, first.clone()).is_none());
    }

    /// The old singer goes on to 234 s. The first mix leaves at 200 s, a repair had tried one that waits.
    #[test]
    fn a_shorter_mix_already_planned_can_save_the_last_line() {
        let (mut a, b) = songs();
        (a.last_drop_ms, a.vocal_start_ms, a.vocal_end_ms) = (0, 20_000, 234_000);
        let n = Edge::LEVELS;
        // Its tail starts 60 s before the end.
        a.tail.as_mut().unwrap().parts[ear::VOICE * n..][..n - 30].fill(32);
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), LENGTH, b.duration_ms, &s);
        let found = Some(Found { loose: false, worth: 0.0, lands: false, ear: None });
        let on_beat = |end| (mix(end, 0, 7_000).0, found);
        let spare = |a: &TrackAnalysis, b: &TrackAnalysis, first: &Arrangement, trial: &Arrangement| {
            let mut tried = Alternatives::new(a, b, room, Search::Playback);
            tried.trials.push((s.clone(), trial.clone()));
            tried.spare(first, None, &s)
        };
        let (cuts, waits) = (on_beat(200_000), on_beat(239_000));
        let saved = spare(&a, &b, &cuts, &waits).unwrap();
        assert!(sung_cut_s(&cuts.0, &a, s.style) > 1.0 && sung_cut_s(&saved.0, &a, s.style) == 0.0);
        assert!(saved.0.sounds_same(&waits.0));
        assert_eq!(select(&[cuts.clone(), saved], &a, &b, room, &s, None), 1);
        // Never the other way round, and not for the last half second of a word.
        assert!(spare(&a, &b, &waits, &cuts).is_none());
        assert!(spare(&a, &b, &on_beat(236_000), &waits).is_none());
        // Only on a shared beat, and not into the middle of a line.
        assert!(spare(&a, &b, &cuts, &(waits.0.clone(), None)).is_none());
        let mut apart = waits.clone();
        apart.0.kind = TransitionKind::ReverbWash;
        assert!(spare(&a, &b, &cuts, &apart).is_none());
        // Without the parts of both songs nothing is known to be saved.
        assert!(spare(&TrackAnalysis { tail: None, ..a.clone() }, &b, &cuts, &waits).is_none());
        // Nor where the new song is still silent: that hole is worse.
        let mut late = b.clone();
        let edge = late.head.as_mut().unwrap();
        edge.levels[..100].fill(200);
        for part in edge.parts.chunks_mut(n) { part[..100].fill(200); }
        let past = (TransitionPlan { in_start_ms: 24_000, ..cuts.0.clone() }, found);
        assert!(spare(&a, &b, &past, &waits).is_some());
        assert!(spare(&a, &late, &past, &waits).is_none());
        // Nor may it take the old song away sooner than before. Here both
        // sing, and an earlier entry in the new song keeps them apart.
        let mut talks = b.clone();
        (talks.vocal_start_ms, talks.vocal_end_ms) = (20_000, 50_000);
        talks.head.as_mut().unwrap().parts[ear::VOICE * n..][100..250].fill(32);
        let clash = (TransitionPlan { in_start_ms: 20_000, ..waits.0.clone() }, found);
        assert!(spare(&a, &talks, &clash, &waits).is_some());
        assert!(spare(&a, &talks, &clash, &on_beat(237_500)).is_none());
    }

    /// A better mix was refused because it hides the last drop. The strict one left in its place bends both songs by a tenth.
    #[test]
    fn a_refused_exit_still_asks_for_the_recorded_tempos() {
        use crate::types::{Glide, Window};
        let (mut a, b) = songs();
        a.vocal_end_ms = 200_000;
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
        let room = Room::new(Some(&a), Some(&b), LENGTH, b.duration_ms, &s);
        let bent = |end| {
            let mut p = mix(end, 0, 7_000).0;
            p.tempo_ratio = 1.1;
            p.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 12_000 }, to: 1.05 });
            p
        };
        let apart = |end: i64, cue: i64| {
            let mut p = blank(TransitionKind::ReverbWash, end - 4_000, cue, 4_000, String::new());
            (p.in_fade_end_ms, p.out_fade_start_ms) = (500, 1_000);
            p
        };
        let found = Found { loose: false, worth: 1.0, lands: false, ear: None };
        let (first, hides) = (bent(238_000), bent(208_000));
        assert!(protection::keeps_ending(&first, &a, &b, LENGTH, None) && !protection::keeps_ending(&hides, &a, &b, LENGTH, None));
        let ask = |first: &TransitionPlan, refused: Option<(TransitionPlan, f64)>, natural_mix: TransitionPlan| {
            let mut tried = Alternatives::new(&a, &b, room, Search::Playback);
            tried.trials.push((natural.clone(), (natural_mix, None)));
            tried.instead_of_bending(first, found, refused, &s).map(|m| m.0)
        };
        let refused = |worth| Some((hides.clone(), worth));
        let next = ask(&first, refused(2.0), apart(239_000, 0)).expect("both songs at their own tempos");
        assert!(next.sounds_same(&apart(239_000, 0)) && !next.sounds_same(&hides));
        // Nothing refused, or nothing better than what is played: the match stays, as it does for every other strict bend.
        assert!(ask(&first, None, apart(239_000, 0)).is_none());
        assert!(ask(&first, refused(1.0), apart(239_000, 0)).is_none());
        // Nothing to avoid without the bend.
        assert!(ask(&mix(238_000, 0, 7_000).0, refused(2.0), apart(239_000, 0)).is_none());
        // The replacement has to let the drop play itself, and may not be another match.
        assert!(ask(&first, refused(2.0), apart(209_000, 0)).is_none());
        assert!(ask(&first, refused(2.0), mix(239_000, 0, 7_000).0).is_none());
    }

    /// Both songs bent to one beat, the new one ten seconds in. At their own tempos it is heard from the start, for not much less time.
    #[test]
    fn a_bend_that_carries_no_groove_gives_way_to_the_whole_opening() {
        use crate::types::{Glide, Window};
        let (a, mut b) = songs();
        let n = Edge::LEVELS;
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
        let room = Room::new(Some(&a), Some(&b), LENGTH, b.duration_ms, &s);
        let mut bent = mix(LENGTH, 10_000, 7_000).0;
        bent.tempo_ratio = 1.1;
        bent.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 12_000 }, to: 0.97 });
        let ride = |cue: i64, len: i64| {
            let mut p = blank(TransitionKind::FilterRide, LENGTH - len, cue, len, String::new());
            (p.in_fade_end_ms, p.out_fade_start_ms, p.bass_swap) = (2_000, len - 1_000, Some(BassSwap { at_ms: 3_000, len_ms: 500, cut_hz: 180.0 }));
            p
        };
        let ask = |b: &TrackAnalysis, next: TransitionPlan| {
            let mut tried = Alternatives::new(&a, b, room, Search::Playback);
            tried.trials.push((natural.clone(), (next, None)));
            audition::density::compare(&bent, &mut tried, &s, true).is_some()
        };
        // The new drums carry the beat on: the match stays, unless the other mix is over much sooner. Only they decide it: a break
        // some bars after the bent one lands makes that the worse mix.
        let mut busy = b.clone();
        for part in busy.head.as_mut().unwrap().parts.chunks_mut(n) { part[110..200].fill(200); }
        assert!(!ask(&busy, ride(0, 9_000)) && ask(&busy, ride(0, 6_000)));
        for b in [&mut busy, &mut b] { b.head.as_mut().unwrap().parts[ear::DRUMS * n..][..n].fill(120); }
        assert!(ask(&busy, ride(0, 9_000)) && ask(&b, ride(0, 9_000)));
        // It may not play the two side by side for longer, nor give up on the opening itself.
        assert!(!ask(&b, ride(0, 12_500)) && !ask(&b, ride(8_000, 9_000)));
        // An opening nobody hears is no loss.
        let mut quiet = b.clone();
        quiet.head.as_mut().unwrap().levels[..50].fill(80);
        assert!(!ask(&quiet, ride(0, 9_000)));
        // Nor is a mix taken that sounds worse than the match.
        let mut thin = ride(0, 9_000);
        thin.out_gain_db = -30.0;
        thin.in_gain_db = -30.0;
        assert!(!ask(&b, thin));
        // Nothing is known without the parts.
        b.head.as_mut().unwrap().parts.clear();
        assert!(!ask(&b, ride(0, 9_000)));
    }

    #[test]
    fn a_mix_that_skips_an_intro_is_not_traded_for_one_that_hides_the_drop() {
        let (a, b) = songs();
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), LENGTH, b.duration_ms, &s);
        // A bass change in the middle of the blend is the better one.
        let [first, hides, whole] = [mix(236_000, 16_000, 500), mix(208_000, 0, 7_000), mix(236_000, 0, 7_000)];
        let kept = |m: &Arrangement| { let k = Kept::of(&m.0, &a, &b, room); (k.ending, k.opening, k.drop) };
        assert_eq!([kept(&first), kept(&hides), kept(&whole)], [(true, false, true), (false, true, false), (true, true, true)]);
        let pick = |choices: &[Arrangement]| {
            let mut told = Offers { list: choices.iter().map(|(p, _)| offer(p, Source::First)).collect(), runner_up: None };
            let winner = select(choices, &a, &b, room, &s, Some(&mut told));
            // Being told changes nothing.
            assert_eq!(winner, select(choices, &a, &b, room, &s, None));
            assert_eq!(told.list.iter().position(|o| o.chosen), Some(winner));
            (winner, told.second(), told.list.into_iter().map(|o| o.vetoes).collect::<Vec<_>>())
        };
        assert_eq!(pick(&[first.clone(), hides.clone()]), (0, None, vec![vec![], vec![Veto::Ending, Veto::Drop]]));
        // The same change that lets the drop play is taken, wherever it was proposed.
        assert_eq!(pick(&[first.clone(), hides.clone(), whole.clone()]), (2, Some(0), vec![vec![], vec![Veto::Ending, Veto::Drop], vec![]]));
        let (winner, second, vetoes) = pick(&[first, whole.clone(), hides.clone(), whole.clone()]);
        assert_eq!((winner, second, &vetoes[3]), (1, Some(0), &vec![Veto::Same]));
        assert_eq!(pick(&[whole, hides]).0, 0);
    }
}
