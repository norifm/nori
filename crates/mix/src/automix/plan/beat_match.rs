//! Beat-matched mixes: finish the best windows, judge how they sound, keep the best.
use super::*;

/// The two songs on one beat, the incoming one counted in half or double time where that brings it nearer. A tempo gap too
/// wide for one of them is shared out.
pub(super) fn beat_matched(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, short: Option<Short>, must_lock: bool, collect: bool) -> Result<Matched, Miss> {
    let (bpm_a, bpm_b) = (bpm_with_tag(a.bpm, s.out_tag_bpm), bpm_with_tag(b.bpm, s.in_tag_bpm));
    let b_bpm = fold(bpm_a, bpm_b);
    let mut ratio = if bpm_a > 0.0 && b_bpm > 0.0 && bpm_a.is_finite() && b_bpm.is_finite() { bpm_a / b_bpm } else { 1.0 };
    let pct = (ratio - 1.0).abs() * 100.0;
    let limit = tempo_limit(s);
    let max_pct = limit * 100.0;
    let prof = profile(s.style);
    // A bend starts with the incoming deck at the old tempo and ends
    // with the outgoing deck at the new one. Check both directions.
    let needs_split = if crosses_tempos(s) {
        ratio.max(1.0 / ratio) > 1.0 + limit + 1e-9
    } else {
        pct > max_pct + 1e-9
    };
    let split = if !needs_split {
        None
    } else if crosses_tempos(s) {
        let next = drift_limit(s).min(NEXT_LIMIT);
        gentle_tempo(ratio, OLD_FASTER, next).or_else(|| {
            let extra = gentle_tempo(ratio, FASTER_INTO_INTRO, next)?;
            (s.filter_effects && room.line.is_none() && instrumental_intro(b)).then_some(extra)
        })
    } else if s.keep_pitch && pct <= (2.0 * max_pct).min(SPLIT_MAX_PCT) + 1e-9 {
        shared_tempo(ratio, limit)
    } else {
        None
    };
    if needs_split && split.is_none() {
        return Err(Miss::Rejected(format!("tempo gap {pct:.1} % over the {max_pct:.1} % limit")));
    }
    // A split moves both songs while each plays alone. Keep it for
    // instrumental openings at a common pulse. A good half-time match
    // already fits the bend without stretching both sides of the mix.
    if split.is_some() && s.style == MixStyle::Dj {
        if bpm_b != b_bpm {
            return Err(Miss::Rejected(format!("tempo gap {pct:.1} % even at half or double time")));
        }
        let opening = b.silence_start_ms as f64 + 4.0 * bar_ms(b);
        if sings_before(b, opening) || moves::first_lead(b).is_some_and(|t| (t as f64) < opening) {
            return Err(Miss::Rejected(format!("tempo gap {pct:.1} % into a sung opening")));
        }
    }
    if (ratio - 1.0).abs() < 0.0005 {
        ratio = 1.0;
    }
    let bpb = bar_beats(a);
    if bar_beats(b) != bpb {
        return Err(Miss::Rejected(format!("metres differ ({}/4 against {}/4)", bpb, bar_beats(b))));
    }
    let beat_a = 60_000.0 / bpm_a;
    let bar = bpb as f64 * beat_a;
    // By Camelot distance: the profile's longest for 0-1, shorter for 2 or a pair gate (two sung ends among them:
    // the windows' score keeps the voices apart), shorter again for 3, a quick swap for keys far apart.
    let dist = camelot_dist(a, b);
    let mild_clash = dist.is_some_and(|d| d > 2);
    let far = dist.is_some_and(|d| d >= KEY_FAR);
    let max_bars = if far && prof.layers {
        // Four bars that leave a hole before the next song's beat are worse than eight in two keys.
        DJ_FAR_BARS
    } else if far {
        FAR_BARS
    } else if mild_clash {
        prof.most_bars[2]
    } else if short.is_some() || dist == Some(2) {
        prof.most_bars[1]
    } else {
        prof.most_bars[0]
    };
    let k = Lock { room, ratio, pct, bpm_a, b_bpm, beat: beat_a, bar, dist, mild_clash, far, max_bars, limit, split, must_lock, separate: s.filter_effects, profile: prof, back: false, beats: warp::Kept::of(a, b), ear: ear::Ear::of(a, b).filter(|_| prof.layers) };
    let back = k.beats.inc.first().is_some_and(|x| b.intro_grid_from_ms > 0 && b.intro_grid_from_ms < x.at_ms && counts_back(b, x.at_ms, 60_000.0 / bpm_b));
    let k = Lock { back, ..k };
    if let Some(plan) = sung_coda(a, b, room, s, &k) {
        return Ok(Matched { worth: SUNG_CODA_WORTH, shared_s: 0.0, cut_s: 0.0, lands: false, needs_intro: false, bars: (plan.duration_ms - plan.in_heard_ms()) as f64 / k.bar, ms: (plan.duration_ms - plan.in_heard_ms()) as f64, plan, waits: None, second: Vec::new(), shortlisted: true, ear: None });
    }
    let windows = drop_aligned(a, b, room, bpm_b, &k);
    if windows.is_empty() {
        return Err(Miss::Rejected("no bar-aligned window fits".into()));
    }
    // The windows best first, each finished and locked to the beats; one that has to follow them beat by beat costs
    // for how far its tempo strays. A window scores no more finished than laid out, so the search stops at the first
    // that cannot beat the best found. One that cuts or covers singing is kept only for want of another.
    let needs_intro = crosses_tempos(s) && split.is_some_and(|(out, _)| out > 1.0 + OLD_FASTER);
    let mut best: Option<(bool, f64, Matched)> = None;
    let mut waits = last_line::Runner::new(a, s);
    let mut second = second::Runner::new(b);
    let mut why = None;
    // Where the beats parted: a window over the same stretch at the same places parts there too.
    let mut parted: Vec<&Window> = Vec::new();
    // What a window may be worth at most, however well it turns out to sound.
    let story = (s.style == MixStyle::Dj && s.filter_effects).then(|| story::Story::of(a, b));
    let most_of = |w: &Window| w.score - w.guess;
    let over = room.over.filter(|_| k.ear.is_some()).map_or(f64::NEG_INFINITY, |x| x - 1e-9);
    // What it costs to be heard. Relaxed and strict passes compete on the same scale.
    let side = |w: &Window, p: &TransitionPlan, cut: f64| {
        let mut sound = if prof.layers { heard_cost((a, b), p, &k, w.dur, cut, s, story.as_ref()) } else { Sound::default() };
        // A long tail after a drop cannot make up for a rushed
        // buildup. Withdraw the drop bonus here so the initial
        // shortlist still includes longer options on that phrase.
        let short = if prof.layers && !k.far && w.landing == Landing::Drop && !w.double
            && (1..3).contains(&w.runup_bars) && w.dur - w.swap >= k.bar {
            let missing = (RUNUP_LEAST_S - w.swap / 1000.0).max(0.0);
            let weight = if k.ear.is_some() { HEARD_LAYOUT } else { 1.0 };
            weight * (DROP_MORE_WORTH + (SHORT_RUNUP_COST - SHORT_DROP_COST) * missing)
        } else { 0.0 };
        sound.story = story.as_ref().map_or(0.0, |story| story.loss(p));
        sound.cost += short + sound.story;
        sound
    };
    let limits = |w: &Window| if room.loose { (loose_both_s(a, b), LOOSE_CUT_S) } else { (shared_s(w.landing, a, b, prof), 0.0) };
    let made = |w: &Window, worth: f64, ear: Option<f64>, plan: TransitionPlan| {
        let ((shared_s, cut_s), lands) = (limits(w), matches!(w.landing, Landing::Drop | Landing::IntroEnd | Landing::Full | Landing::Voice));
        Matched { worth, shared_s, cut_s, needs_intro, lands, bars: w.dur / k.bar, ms: w.dur, plan, waits: None, second: Vec::new(), shortlisted: true, ear }
    };
    for w in windows.iter().take(WINDOWS_TRIED) {
        if most_of(w) <= over {
            why = Some(Miss::Behind);
            continue;
        }
        if best.as_ref().is_some_and(|b| b.0 && b.1 >= most_of(w)) {
            // The rest are sorted by the same.
            if k.ear.is_none() {
                break;
            }
            continue;
        }
        let same = |x: &&Window| {
            let shift = (w.start - x.start) - (w.in_start - x.in_start) / k.ratio;
            x.in_loop == w.in_loop && x.out_loop == w.out_loop && shift.abs() < 1.0 && w.start <= x.start + 1.0 && w.start + w.dur >= x.start + x.dur - 1.0
        };
        if parted.iter().any(same) {
            continue;
        }
        match finish_window(a, b, room, s, &k, w, short) {
            Ok(p) => {
                let (shared, cut_s) = limits(w);
                let (cut, overlap) = ((sung_cut_s(&p, a, s.style) - cut_s).max(0.0), (both_sing_s(&p, a, b, s) - shared).max(0.0));
                let heard = a.vocals.is_empty() && b.vocals.is_empty() && (room.loose || !sung_ending(a));
                let opening = opening_cost(&p, b, s.style);
                let words = if heard { 0.0 } else { word_cost(a, b, &p, cut, overlap, s.style) } + opening;
                // Without the ear the best of the unclean ones is taken. A second of either then costs the same, or a
                // short clash would be traded for a whole line.
                let words = words + if prof.layers && k.ear.is_none() { BOTH_SUNG_COST * (cut + overlap) } else { 0.0 };
                let sunk = (bridge::sag(&p, a, b).unwrap_or(0.0) - SAG_FREE).max(0.0);
                // Heard part by part, what a lost line or two singers cost is known; else one without either comes first.
                let clean = k.ear.is_some() || cut <= 0.0 && overlap <= 0.0;
                let most = w.score - w.guess - WARP_COST_PER_PCT * warp::strain_pct(&p) - if prof.layers { tempo_cost(&p) } else { 0.0 } - words - if room.loose { LOOSE_SAG_COST } else { SAG_COST } * sunk;
                // How it is heard only ever costs: no need to work it out for one that is behind without.
                if overlap <= 0.0 { waits.offer(w, most, cut, &p, |plan| made(w, most, None, plan)); }
                if best.as_ref().is_some_and(|b| (clean, most) <= (b.0, b.1)) {
                    continue;
                }
                if most <= over {
                    why = Some(Miss::Behind);
                    continue;
                }
                let sound = side(w, &p, cut);
                let net = most - sound.cost;
                let ear = sound.heard.map(|h| h.cost());
                let leads = best.as_ref().is_none_or(|b| (clean, net) > (b.0, b.1 + 1e-9));
                if let Some(heard) = sound.heard.filter(|_| collect) {
                    second.heard(w, net, second::Traits { heard, cut, overlap, opening, sway: warp::sway_pct(&p), strain: warp::strain_pct(&p), hole: sound.hole, apart: sound.apart, story: sound.story }, &p, leads);
                }
                if leads {
                    best = Some((clean, net, made(w, net, ear, p)));
                }
            }
            Err(e) => {
                if e.starts_with(warp::DRIFT) {
                    parted.push(w);
                }
                why.get_or_insert(Miss::Rejected(e));
            }
        }
    }
    let mut m = best.map(|b| b.2).ok_or_else(|| why.unwrap_or_else(|| Miss::Rejected("no bar-aligned window fits".into())))?;
    m.waits = waits.beside(&m.plan, |w, p, cut| side(w, p, cut).cost);
    m.second = second.others(a).into_iter().map(|t| Matched { shortlisted: false, ..made(t.w, t.worth, Some(t.is.heard.cost()), t.plan) }).collect();
    if let Some(top) = m.second.iter_mut().max_by(|x, y| x.worth.total_cmp(&y.worth)) { top.shortlisted = true; }
    Ok(m)
}

/// Why there is no mix.
#[derive(Debug)]
pub(super) enum Miss {
    /// Another one is better than any here could be ([`Room::over`]).
    Behind,
    /// What is wrong with it, for the log.
    Rejected(String),
}

/// What a DJ's mix `p` costs for how the next song's tempo moves.
pub(super) fn tempo_cost(p: &TransitionPlan) -> f64 {
    SWAY_COST * (warp::sway_pct(p) - SWAY_FREE_PCT).max(0.0)
}

/// Count the bars the incoming singer would spend under a deep fader cut.
/// Only score long instrumental pickups where a different phrase can
/// bring in the voice. A late fade can skip a repeated call on purpose.
pub(super) fn buried_bars(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let (Some(ride), Some(swap)) = (p.fader_ride, p.bass_swap) else { return 0.0 };
    if ride.outgoing || ride.approach.is_some() || ride.db > -6.0 || b.vocal_end_ms <= b.vocal_start_ms { return 0.0; }
    let bar = bar_ms(b);
    let bars = |t: i64| (p.in_song_ms(t as f64) + (p.in_start_ms - b.vocal_start_ms) as f64) / bar;
    if ((b.vocal_start_ms - b.silence_start_ms) as f64) < 5.0 * bar || bars(p.in_fade_start_ms) > 2.0 { return 0.0; }

    // A quick handoff can keep a moderate ride into the drop. When
    // both decks continue, leave a long build on its settled tempo.
    let tail = bars(p.out_fade_end_ms) - bars(swap.at_ms + swap.len_ms);
    let long_build = (b.drop_ms - b.vocal_start_ms) as f64 > 12.0 * bar && p.out_glide.is_some() && p.vocal_duck.is_none();
    // A pickup already delayed under a gradual tempo change can
    // be moved as a unit unless the long overlap calls for a new cue.
    if p.out_glide.is_some() && p.vocal_duck.is_some() && tail < 6.0
        && p.in_fade_start_ms > p.in_delay_ms + bar as i64 { return 0.0; }
    if tail < 2.0 && ride.db >= -6.0 || tail >= 2.0 && long_build { return 0.0; }
    let buried = (bars(swap.at_ms.min(ride.window.end_ms)) - 4.0).max(0.0);
    // A prepared riser may open the verse fully over the closing
    // drums. Score the entrance that the final pass will actually use.
    if buried > 0.0 && p.noise.is_some() && p.out_glide.is_some() {
        let mut opening = p.clone();
        bridge::open_verse(&mut opening, a, b, a.duration_ms);
        if opening.in_fade_end_ms != p.in_fade_end_ms && opening.noise.is_none() { return 0.0; }
    }
    buried
}

/// A full-strength bass line can bury a closing refrain. Favor the
/// measured exit when a drop can land there, or when several bars
/// of instrumental intro give the old singer room to finish.
pub(super) fn bars_under_drop(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let Some(swap) = p.bass_swap else { return 0.0 };
    if p.out_unsung_from_ms.is_some() || a.vocal_end_ms <= p.out_start_ms || a.exit_ms < a.vocal_end_ms {
        return 0.0;
    }
    let at = (swap.at_ms + swap.len_ms) as f64;
    let left = (a.vocal_end_ms as f64 - p.out_start_ms as f64 - p.out_heard_ms(at)) / bar_ms(a);
    if left <= 1.0 { return 0.0; }
    let hit = p.in_start_ms as f64 + p.in_song_ms(at);
    if b.vocal_end_ms > 0 {
        // A steady groove can sit under a few sung bars. Only defer
        // it if two full bars still fit and the last word is timed.
        // On a recorded fade the grid can end mid-phrase.
        if a.vocals.is_empty() || left <= 3.0 || b.intro_end_ms as f64 - hit < 2.0 * bar_ms(b)
            || sings_before(b, p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64)) {
            return 0.0;
        }
        let full = |t| moves::bar_at(&b.intro_bars, t).is_some_and(|x| x.level_db >= -1.0 && x.low_db >= -3.0);
        return if full(hit) && full(hit + bar_ms(b)) { (left - 3.0).min(5.0) } else { 0.0 };
    }
    if b.drop_ms <= p.in_start_ms || (hit - b.drop_ms as f64).abs() > 0.25 * bar_ms(b) { return 0.0; }
    let jump = b.intro_bars.windows(2).any(|w| {
        let hit = w[1];
        hit.start_ms.abs_diff(b.drop_ms) <= 500 && hit.level_db >= -1.0 && hit.low_db >= -3.0
            && hit.level_db - w[0].level_db > 7.5
    });
    if jump { (left - 1.0).min(5.0) } else { 0.0 }
}

/// What the old song still sings and plays past a mix on the beat laid out: its last line and its ending under the next song.
pub(super) fn end_lines(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) {
    finish_line(p, a, b, room);
    play_out(p, a, Some(b), room, s);
    voice_faders(p, a, b, s);
}

/// What a mix costs to be heard, and what was heard.
#[derive(Default)]
pub(super) struct Sound {
    pub(super) cost: f64,
    pub(super) heard: Option<ear::Heard>,
    /// [`ear::Ear::hole`].
    pub(super) hole: f64,
    /// Seconds the beats are apart.
    pub(super) apart: f64,
    pub(super) story: f64,
}

/// What it costs a DJ's mix `p` of a window `dur` ms long, `cut` seconds of singing lost, to be heard as less than one:
/// the songs not side by side for as long as they could be, two voices at once, the old song run out or gone with its bass.
pub(super) fn heard_cost((a, b): (&TrackAnalysis, &TrackAnalysis), window: &TransitionPlan, k: &Lock, dur: f64, cut: f64, s: &AutoMixSettings, story: Option<&story::Story>) -> Sound {
    let mut p = window.clone();
    // As it is played in the end, not as it was laid out.
    end_lines(&mut p, a, b, k.room, s);
    let unheard = finish_matched(&mut p, a, b, k.room, s, Known { beats: &k.beats, ear: k.ear.as_ref() });
    warp::settle(&mut p, a, b, drift_limit(s));
    let apart_s = warp::apart_s(&p, a, b);
    let apart = APART_COST * (apart_s - APART_FREE_S).max(0.0);
    let rises = RISES_COST * bridge::rises_db(&p, a, b);
    let separation = bridge::separation_cost(&p, a, b);
    let leaves = if cut > LINE_LOST_S { 0.0 } else { bridge::leaves_playing(&p, a, b).unwrap_or(1.0) };
    // Their parts, where they are known, say it better than their whole sound.
    let heard = k.ear.as_ref().map(|ear| ear.hear(&p));
    let hole = k.ear.as_ref().map_or(0.0, |ear| ear.hole(&p));
    let sound = match heard {
        Some(heard) => heard.cost() + HOLE_MATCHED_COST * (hole - HOLE_MATCHED_FREE).max(0.0),
        None => {
            let apart = (dur / 1000.0).min(TOGETHER_S) - bridge::together(&p, a, b).unwrap_or(0.0).min(TOGETHER_S);
            k.together_worth() * apart.max(0.0) + CLASH_COST * (bridge::voices_clash(&p, a, b) - CLASH_FREE_S).max(0.0)
        }
    };
    // A loop or a long fade under the outgoing singer can leave the
    // incoming bass cut for bars past its drop.
    let late = p.bass_swap.filter(|_| b.drop_ms > p.in_start_ms).map_or(0.0, |swap| {
        let masked = p.vocal_duck.is_some() && p.out_glide.is_some() && sings_before(b, b.drop_ms as f64)
            && p.in_start_ms as f64 + p.in_song_ms(p.in_fade_end_ms as f64) > b.drop_ms as f64;
        if p.out_loop.is_none() && !masked { return 0.0; }
        let at = p.in_start_ms as f64 + p.in_song_ms((swap.at_ms + swap.len_ms) as f64);
        ((at - b.drop_ms as f64) / bar_ms(b) - 1.0).clamp(0.0, 2.0)
    });
    let band = if s.filter_effects { bridge::late_band(&p, a, b) } else { 0.0 };
    let buried = if s.filter_effects {
        2.25 * buried_bars(&p, a, b) + 4.0 * bars_under_drop(&p, a, b)
    } else { 0.0 };
    let first_line = ear::first_line_cost(&p, a, b);
    let cost = sound + DROP_SKIP_COST * late + apart + rises + unheard_cost(unheard) + LEAVES_WORTH * (1.0 - leaves + band) + separation + buried + first_line;
    // Keep this in the window score when a second arrangement replaces
    // the ear estimate. The phrase veto still compares the original cues.
    let hidden = story.map_or(0.0, |story| {
        let lost = story.hidden_pickup(window, &p);
        if lost == 0.0 { return 0.0; }
        // A later opening-line repair in closed() can give the pickup
        // back. Check only the affected windows, without changing the mix.
        let Some(ear) = &k.ear else { return lost };
        bridge::finish_response(&mut p, a, b, k.room);
        let pickup = bridge::opening_line(&p, a, b, ear, drift_limit(s));
        lost.min(story.hidden_pickup(window, pickup.as_ref().unwrap_or(&p)))
    });
    Sound { cost: cost + hidden, heard, hole, apart: apart_s, story: 0.0 }
}

/// What each second is worth in which both songs are heard side by side ([`bridge::together`]), up to this many: that is
/// what makes it a mix. Less where their keys rub.
pub(super) const TOGETHER_WORTH: [f64; 3] = [0.5, 0.5, 0.4];
pub(super) const TOGETHER_S: f64 = 16.0;
/// What an old song taken out while it still plays is worth over one that runs out ([`bridge::leaves_playing`]), as long
/// as nothing it sings goes with it.
pub(super) const LEAVES_WORTH: f64 = 2.5;
/// How long a DJ's mix is at best, seconds, and what each second off that costs: of five mixes made short and long by the
/// same planner the long one was liked better twice, and never less.
pub(super) const LENGTH_S: (f64, f64) = (26.0, 40.0);
pub(super) const LENGTH_COST: f64 = 0.5;
/// What each percent of a song hurrying and dragging under the other costs ([`warp::sway_pct`]), past what nobody hears:
/// of 21 mixes rated by ear only one of the thirteen whose tempo kept moving was liked, and seven of the eight steady ones.
pub(super) const SWAY_COST: f64 = 3.0;
pub(super) const SWAY_FREE_PCT: f64 = 2.0;
/// What each dB costs by which a mix gets louder than the old song was before the new one takes over ([`bridge::rises_db`]).
pub(super) const RISES_COST: f64 = 1.0;
/// What each second costs in which the beats of the two songs are heard apart ([`warp::apart_s`]), past a loose one.
pub(super) const APART_COST: f64 = 4.0;
pub(super) const APART_FREE_S: f64 = 1.0;
/// What each second of two voices about as loud as each other costs ([`bridge::voices_clash`]), past the end of one line
/// over the start of the other.
pub(super) const CLASH_COST: f64 = 3.0;
pub(super) const CLASH_FREE_S: f64 = 1.5;
/// Whether the mixer can play the next song without its singer ([`Part::Voice`](crate::types::Part)).
pub(in crate::automix) fn can_hold_singers() -> bool {
    #[cfg(any(test, feature = "voice-mute"))]
    return super::super::solo::ready();
    #[cfg(not(any(test, feature = "voice-mute")))]
    return false;
}
pub(super) fn holds_singers(s: &AutoMixSettings) -> bool {
    s.filter_effects && can_hold_singers()
}
/// What each second of the next song's singing costs that is not heard for the old one.
pub(super) const UNHEARD_COST: f64 = 1.0;
/// The share of [`BOTH_SUNG_COST`] a window is told by where one of the singers can wait: what that costs is known once
/// the mix is laid out.
pub(super) const HELD_SUNG_SHARE: f64 = 0.15;
/// A line or two not heard under the last ones of the old song is not missed; from here on, seconds, a verse is.
pub(super) const MISSED_S: f64 = 5.0;
pub(super) const MISSED_COST: f64 = 2.0;
/// Seconds with little backing left under a held singer. Even a short
/// line leaves a hole when the voice carried the whole opening.
pub(super) const HOLLOW_S: f64 = 2.0;
/// More of its singing than this lost, seconds, is a line cut off, not the end of its last word.
pub(super) const LINE_LOST_S: f64 = 0.5;

/// What a mix over a sung coda ([`sung_coda`]) is worth among the windows'.
pub(super) const SUNG_CODA_WORTH: f64 = 2.0;
/// Windows tried in turn when the best does not lock: many differ only in a loop or a bar of tail.
pub(super) const WINDOWS_TRIED: usize = 60;
/// Per percent the incoming tempo strays to follow the beats one by one: a third of a bar of run-up per percent.
pub(super) const WARP_COST_PER_PCT: f64 = 0.03;

/// Window `w` under `k`, finished: locked, met halfway when `k` says so.
pub(super) fn finish_window(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, k: &Lock, w: &Window, short: Option<Short>) -> Result<TransitionPlan, String> {
    let (pct, out_dur) = (k.pct, room.out_dur);
    let ending = Ending::of(a, out_dur);
    let left = ending.exit < ending.music_end && (w.out_at(w.swap) - ending.exit).abs() <= 0.5 * k.beat;
    let leaving = match (left, ending.breakdown) {
        (true, true) => "leaving on the closing breakdown",
        (true, false) => "leaving before the hidden track",
        _ => "",
    };
    let neutral = k.held_bars(w.dur) > k.max_bars as f64 + 0.3;
    let seam = w.out_loop().and_then(|l| moves::seam(&a.outro_bars, w.start + l.at_ms as f64, (l.ms as f64 / k.bar).round() as usize, k.bar));
    let looped = match (w.out_loop > 0.0, w.out_loop_rounds) {
        (false, _) => String::new(),
        (true, rounds) => format!("intro/outro remix{}{}", if rounds.is_some() { ", released" } else { "" }, seam.map_or(String::new(), |s| format!(", seam {s:.2}"))),
    };
    let bits = [
        w.landing.words(),
        if w.double { "a double drop" } else { "" },
        if w.on_phrase { "on the outro phrase" } else if w.after_line { "after its last line" } else { "" },
        leaving,
        &looped,
        if neutral { "run-up without chords" } else { "" },
    ];
    let mut p = finish_beat_matched(a, b, s, k, w, short, &bits)?;
    let cued = p.in_start_ms - b.silence_start_ms > MAX_SKIP_MS && cues_past(b, p.in_start_ms as f64);
    if !cued && sings_before(b, p.in_start_ms as f64) && p.in_start_ms > b.silence_start_ms {
        return Err("the beat lock cuts the first line".into());
    }
    if let Some(speeds) = k.split {
        if !meet_halfway(&mut p, a, b, k, speeds) {
            let max_pct = k.limit * 100.0;
            return Err(format!("tempo gap {pct:.1} % over the {max_pct:.1} % limit, and no room to meet it halfway"));
        }
        let swap = p.out_fade_start_ms as f64;
        match warp::check(&p, &k.beats, swap) {
            Ok(false) if k.must_lock && !before_beats(k, w) => return Err(UNCHECKED.into()),
            Ok(_) => {}
            Err(why) => {
                warp::follow_met(&mut p, b, &k.beats, swap, drift_limit(s)).map_err(|_| why)?;
                p.reason += ", locked beat by beat";
            }
        }
    }
    // The window was measured at the outgoing tempo. A slower bend or
    // a shared tempo can make it too long. Try the next whole phrase
    // instead of squeezing the beats. The solo glide costs no overlap.
    if p.duration_ms - p.in_delay_ms > room.max_len {
        return Err("tempo change exceeds the overlap limit".into());
    }
    if let Some(pct) = stretched_singing(&p, a, room) {
        return Err(format!("its singing would be stretched {pct:.1} %"));
    }
    if w.landing == Landing::Drop && !w.double && !w.runup_sung && s.style == MixStyle::Dj && s.filter_effects {
        moves::roll(&mut p, a, b, k.beat, s.previous == Some(TransitionKind::BeatMatched));
    }
    if k.profile.layers {
        ease_back(&mut p, b);
    }
    // A DJ leaves the old song on without its bass for a while: gone at once, the new one was only cut to.
    if k.profile.layers && p.roll.is_none_or(|r| r.incoming) && p.brake.is_none() {
        // Over a bar at least, or it is cut off.
        let len = (p.out_fade_end_ms - p.out_fade_start_ms).max(0) as f64;
        p.out_fade_start_ms += (len * OLD_STAYS).min(len - DJ_FALL_BARS * k.bar).max(0.0) as i64;
        // Its last line at full level to the last word.
        let sung = p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64).round() as i64 + LAST_WORD_MS;
        if a.vocal_end_ms > 0 && sings_after(a, p.out_start_ms as f64 + p.out_heard_ms(p.out_fade_start_ms as f64)) {
            p.out_fade_start_ms = sung.min(p.out_fade_end_ms - MIN_FADE_MS).max(p.out_fade_start_ms);
        }
    }
    Ok(p)
}

pub(super) const UNCHECKED: &str = "the beats it is gridded by could not be checked";

/// Whether `w` is over before the incoming beats start: there are none to check it by.
pub(super) fn before_beats(k: &Lock, w: &Window) -> bool {
    k.back && k.beats.inc.first().is_some_and(|x| (w.in_start + w.swap * k.ratio) <= x.at_ms as f64 + 2.0 * k.bar * k.ratio)
}

/// How long the bass takes to change hands: a sixteenth as the drop hits, which brings its own; elsewhere the two
/// basses blend over the profile's bars, the longer the better their keys go together.
pub(super) fn swap_len(k: &Lock, landing: Landing) -> f64 {
    match landing {
        Landing::Drop if k.profile.quick_drop_swap => (k.beat / 4.0).clamp(40.0, 150.0),
        // Its bass comes with the landing: taken from the old song any sooner, nobody has it.
        Landing::IntroEnd | Landing::Full if k.profile.layers => k.beat,
        _ => k.bar,
    }
}

/// The most a song is sped up or slowed down while it sings, percent: more is heard as the voice itself changing.
pub(super) const SUNG_STRETCH_PCT: f64 = 8.5;

/// How far `p` moves the outgoing song off its own tempo while it sings, percent, when that is over
/// [`SUNG_STRETCH_PCT`]: through its glide to the meeting tempo or its bend to the incoming one. The voice in front
/// is heard changing; the incoming song, under the mix and easing back after it, is not.
pub(super) fn stretched_singing(p: &TransitionPlan, a: &TrackAnalysis, room: Room) -> Option<f64> {
    let pct = |speed: f64| (speed - 1.0).abs() * 100.0;
    let out_from = |wall: i64| p.out_start_ms as f64 + p.out_heard_ms(wall as f64);
    let stretched = [
        p.out_glide.filter(|g| sings_after(a, out_from(g.window.start_ms))).map(|g| pct(g.to)),
        p.bend.filter(|bd| sings_after(a, out_from(bd.start_ms))).map(|_| pct(1.0 / p.tempo_ratio)),
    ];
    stretched.into_iter().flatten().filter(|x| *x > if room.loose { LOOSE_STRETCH_PCT } else { SUNG_STRETCH_PCT }).reduce(f64::max)
}

pub(super) fn finish_beat_matched(a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings, k: &Lock, w: &Window, short: Option<Short>, notes: &[&str]) -> Result<TransitionPlan, String> {
    let dur_ms = w.dur.round() as i64;
    let met = (w.swap.round() as i64).clamp(0, dur_ms);
    // Straight in on a quiet opening there is nothing yet to hand over to: the old song keeps its body until the new one
    // has one, or for most of the mix.
    let bars = (w.dur / k.bar).round();
    let quiet = |i: f64| moves::bar_at(&b.intro_bars, w.in_start + (i + 0.5) * k.bar * k.ratio).is_none_or(|x| x.level_db <= -QUIET_START_DB);
    let eased = k.profile.layers && w.runup_bars == 0 && bars >= FAR_TEMPO_BARS && w.out_loop == 0.0 && !b.intro_bars.is_empty();
    let swap = if eased && quiet(0.0) && quiet(1.0) {
        let fills = (2..=bars as i64).map(|i| i as f64).find(|&i| !quiet(i)).unwrap_or((0.75 * bars).floor());
        (met + (fills * k.bar).round() as i64).min(dur_ms - k.beat.round() as i64)
    } else if eased {
        // Loud from its first beat it still comes in under the old one: both at once is a flip, not a mix.
        met + ((0.5 * bars).floor() * k.bar).round() as i64
    } else {
        met
    };
    let beat_ms = k.beat.round() as i64;
    let mut p = blank(TransitionKind::BeatMatched, w.start.round() as i64, w.in_start.round().max(0.0) as i64, dur_ms, String::new());
    set_matched_tempo(&mut p, k, s);
    p.fade_curve = FadeCurve::SineSquared;
    // Incoming: over an instrumental run-up a DJ has its fader up within a bar and lets the EQ bring it in; a sung
    // run-up, and the short blend, rise over it. Without a run-up, over its first bar. Outgoing falls over the tail after the
    // swap.
    let bar_len = k.bar.round() as i64;
    let rise = if k.profile.layers { (swap / 4).clamp(bar_len.min(swap), DJ_RISE_BARS * bar_len) } else { swap };
    (p.in_fade_start_ms, p.in_fade_end_ms) = (0, if swap > 0 { rise.max(1) } else { bar_len.min(dur_ms / 2).max(1) });
    (p.out_fade_start_ms, p.out_fade_end_ms) = (swap.min(dur_ms - 1).max(0), dur_ms);
    if s.bass_swap {
        let len = swap_len(k, w.landing).round() as i64;
        let len = if w.runup_bars == 0 && met > 0 { len.min(met) } else { len };
        p.bass_swap = Some(BassSwap { at_ms: (swap - len).max(0), len_ms: len, cut_hz: BASS_CUT_HZ });
    }
    // Same key: no filter. Neighbours: soft low-pass. Distance 2: high-pass "filter open". Else: low-pass after
    // the swap.
    if s.filter_effects {
        match k.dist {
            Some(0) => {}
            Some(1) => {
                p.low_pass = Some(low_pass(((swap + dur_ms) / 2).max(swap), dur_ms, SWEEP_TO_HZ_SOFT));
            }
            Some(2) if !k.profile.layers => {
                // Over the last bars before the swap: longer, and the mix has no body for as long.
                let end_ms = swap.max(beat_ms * 4).min(dur_ms);
                p.high_pass = Some(Sweep { start_ms: (end_ms - (OPEN_BARS * k.bar).round() as i64).max(0), end_ms, from_hz: 40.0, to_hz: 1_200.0 });
            }
            _ => {
                p.low_pass = Some(low_pass(swap, dur_ms, SWEEP_TO_HZ_MATCHED));
            }
        }
    }
    // Two singers: duck the incoming voice band until the swap, then thin the outgoing voice with a high-pass.
    let mut apart = false;
    if k.separate {
        if swap > 0 && w.runup_sung && sings_after(a, w.start) {
            // Sung only from a pickup into the landing, the rest of the run-up is played: its mids are let down as such.
            let pickup = b.vocals.is_empty() && w.swap - w.voice_at <= PICKUP_MS;
            p.vocal_duck = Some(VocalDuck { until_ms: swap, release_ms: beat_ms.max(VOCAL_RELEASE_MS).min(swap), db: if pickup { MIDS_DOWN_DB } else if k.profile.layers { SECOND_VOICE_DB } else { VOCAL_DUCK_DB }, hz: VOCAL_DUCK_HZ });
            apart = true;
        }
        if w.after_sung && sings_after(a, w.out_at(w.swap)) && dur_ms - swap >= beat_ms {
            // A DJ lets the old singer finish: turned down on the swap with its bass, it is only cut off.
            if !k.profile.layers {
                p.high_pass = Some(Sweep { start_ms: swap, end_ms: dur_ms, from_hz: VOCAL_HP_FROM_HZ, to_hz: VOCAL_HP_TO_HZ });
                apart = true;
            }
        }
    }
    // The build into the drop: the outgoing song thins out over the bars before it.
    // Not over a voice: it would thin the singer.
    let builds = s.filter_effects && k.profile.riser && p.high_pass.is_none() && matches!(w.landing, Landing::Drop | Landing::IntroEnd) && w.runup_bars >= 2 * RISER_BARS;
    let before = |bars: i64| swap - (bars as f64 * k.bar).round() as i64;
    let riser_bars = ((RISER_MS / k.bar).round() as i64).clamp(1, (w.runup_bars / 2).max(1));
    // After its last word where that leaves a bar or more of them.
    let after_words = (1..riser_bars).rev().find(|&n| k.profile.layers && !sings_after(a, w.out_at(before(n) as f64)));
    let riser_bars = if sings_after(a, w.out_at(before(riser_bars) as f64)) { after_words.unwrap_or(riser_bars) } else { riser_bars };
    let sung = sings_after(a, w.out_at(before(riser_bars) as f64));
    let riser = builds && !sung;
    if riser {
        p.high_pass = Some(Sweep { start_ms: before(riser_bars).max(0), end_ms: swap, from_hz: RISER_FROM_HZ, to_hz: RISER_TO_HZ });
    }
    p.out_loop = w.out_loop();
    p.in_loop = w.in_loop.map(|(l, n)| InLoop { ms: (l as f64 * k.bar).round() as i64, repeats: n as i32 });
    p.in_gain_db = loudness_trim(Some(a), Some(b), s);
    let loop_end = w.in_loop.map_or(0.0, |(l, n)| (l * (n + 1)) as f64 * k.bar);
    // Locked beat by beat where both ends' beats are known: the incoming tempo then follows them, and eases back to
    // its own after the mix, so it needs no bend.
    let locked = if k.split.is_some() { warp::Locked::Unchecked } else { warp::lock(&mut p, a, b, k, w.swap)? };
    // Met halfway, they are checked once the tempos are ([`finish_window`]).
    if k.must_lock && k.split.is_none() && locked == warp::Locked::Unchecked && !before_beats(k, w) {
        return Err(UNCHECKED.into());
    }
    let warped = locked == warp::Locked::Warped;
    // No bend that would stretch the outgoing voice past [`SUNG_STRETCH_PCT`]: the incoming song then eases back
    // after the mix instead, and the mix keeps its length.
    let span = (BEND_BARS * k.bar).min(w.dur - loop_end);
    let bend_from = w.out_at(w.dur - span);
    let sung_bend = (1.0 / k.ratio - 1.0).abs() * 100.0 > SUNG_STRETCH_PCT && sings_after(a, bend_from);
    if k.profile.bend && k.split.is_none() && !warped && !sung_bend && (1.0 / k.ratio - 1.0).abs() <= k.limit + 1e-9 {
        // A loop may leave only a bar or two for the change. Try another
        // window before moving the old song on its own or braking abruptly.
        let change = (k.ratio.max(1.0 / k.ratio) - 1.0) * 100.0;
        if change > moves::RAMP_PCT_PER_BAR && change * k.bar > moves::RAMP_PCT_PER_BAR * (span + 1.0) {
            return Err("too few bars for the tempo change".into());
        }
        bend(&mut p, k, loop_end);
        if p.bend.is_some() {
            warp::check(&p, &k.beats, p.out_fade_start_ms as f64)?;
        }
    }
    let mut bits: Vec<String> = notes.iter().filter(|n| !n.is_empty()).map(|n| n.to_string()).collect();
    if apart {
        bits.push(VOCALS_OVERLAP.to_string());
    }
    if riser && p.high_pass.is_some_and(|h| {
        let at = h.end_ms as f64;
        !arrival::bright_finish(&p, a, b, h.end_ms)
            && !moves::shared_groove(&p, a, b, at, k.beat / p.out_ratio_at(at))
    }) {
        // With the sweep, wherever locking the beats has moved it.
        p.noise = p.high_pass.map(|h| {
            let window = crate::types::Window { start_ms: h.start_ms, end_ms: h.end_ms };
            crate::types::NoiseSweep { window, from_hz: NOISE_FROM_HZ, to_hz: NOISE_TO_HZ, db: NOISE_DB }
        });
        bits.push("a riser into it".to_string());
    }
    if w.runup_bars > 0 && p.out_loop.is_none() {
        bits.push(format!("{}-bar run-up", w.runup_bars));
    }
    if let Some((l, n)) = w.in_loop {
        let seam = moves::seam(&b.intro_bars, w.in_start, l as usize, k.bar * k.ratio).map_or(String::new(), |s| format!(", seam {s:.2}"));
        bits.push(format!("its first {l} bars looped {n}x{seam}"));
    }
    if let Some(b) = p.bend {
        bits.push(format!("tempo bending over the last {:.0} bars", k.profile_bars(b)));
    }
    if !p.out_rates.is_empty() {
        bits.push("both on one beat clock".to_string());
    } else if warped {
        bits.push("locked beat by beat".to_string());
    }
    if k.far {
        bits.push(if k.profile.layers { KEYS_FAR.to_string() } else { format!("{KEYS_FAR}: quick") });
    } else if k.mild_clash {
        bits.push("keys clash: short".to_string());
    } else if k.dist == Some(2) {
        bits.push("keys stretch: filter-open".to_string());
    } else if let Some(short) = short {
        bits.push(format!("short ({})", short.cause()));
    } else if k.dist == Some(0) {
        bits.push("same key".to_string());
    } else if k.dist == Some(1) {
        bits.push("harmonic".to_string());
    }
    let bars = w.dur / k.bar;
    let bars = if (bars - bars.round()).abs() < 0.01 { format!("{:.0}", bars) } else { format!("{bars:.2}") };
    p.reason = format!(
        "beat-matched {bars} bars, {:.1} -> {:.1} BPM ({:+.1} %), {}",
        k.b_bpm,
        k.bpm_a,
        (k.ratio - 1.0) * 100.0,
        bits.join(", ")
    );
    Ok(p)
}

/// How much of the mix after the swap the old song stays up for, and how far a second voice is let down under the first:
/// both are to be heard.
pub(super) const OLD_STAYS: f64 = 0.4;
/// Bars a DJ's next song comes up over at most, and the old one goes down over at least: nobody is to hear the moment
/// either does.
pub(super) const DJ_RISE_BARS: i64 = 4;
pub(super) const DJ_RISE_LEAST: f64 = 2.0;
pub(super) const DJ_FALL_BARS: f64 = 4.0;
/// Bars more an old song with music left is let go over: both singing, and else.
pub(super) const LET_GO_BARS: (f64, f64) = (2.0, 4.0);
/// How long after where its singing is heard to end a last word may ring, ms.
pub(super) const LAST_WORD_MS: i64 = 400;
/// How far down it is by its last words where it sings to its last bar, dB.
pub(super) const LAST_WORDS_DB: f32 = -7.0;
pub(in crate::automix) const SECOND_VOICE_DB: f32 = -7.0;
/// How far down for good an ending has sunk, dB.
pub(super) const SINKS_DB: f32 = 5.0;
/// An opening this far under its song has no body to hand over to, dB.
pub(super) const QUIET_START_DB: f32 = 4.0;
/// How far before the file its first beat may be counted.
pub(super) const FILE_EDGE_MS: f64 = 40.0;

/// Bars over which the outgoing song thins out where the two keys only just go together.
pub(super) const OPEN_BARS: f64 = 4.0;

/// Bars of rising high-pass on the outgoing song before the incoming drop, more where they are short, and its sweep, Hz.
pub(super) const RISER_BARS: i64 = 2;
pub(super) const RISER_MS: f64 = 3_500.0;
pub(super) const RISER_FROM_HZ: f32 = 40.0;
pub(super) const RISER_TO_HZ: f32 = 300.0;
/// The noise that rises under a build, filling in where the song thins out: soft, and gone on the landing.
pub(super) const NOISE_FROM_HZ: f32 = 500.0;
pub(super) const NOISE_TO_HZ: f32 = 9_000.0;
pub(super) const NOISE_DB: f32 = -18.0;
