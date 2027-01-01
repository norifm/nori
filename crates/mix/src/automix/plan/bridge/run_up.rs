use super::balance::{heard, LIFT_CREST_DB, LIFT_FREE_DB, power_of};
use super::entry::{bass_fraction, out_bass};
use super::recorded_fade::SUNK_DB;
use super::singers::{BASS_GONE, together};
use super::super as plan;
use super::{Levels, STEP};
use crate::automix::mixer::deck_gains;
use crate::automix::plan::sings_after;
use crate::types::{DeckEq, Edge, FaderRide, HighsIn, TrackAnalysis, TransitionPlan, Window};

/// Under a song at full level an opening without its bass is a hum, and the mix is heard as a cut where the two change
/// places. A DJ turns it up until it is there, and back down as its own body comes in with the swap, or after it for as
/// long as it stays quiet.
pub(in super::super) fn present(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let up = m.in_fade_end_ms.max(m.in_heard_ms());
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    if !m.kind.beat_matched() || m.opening.is_some() || swap - up < PRESENT_MIN_MS || m.fader_ride.is_some_and(|r| r.outgoing) {
        return;
    }
    let crowd_s = plan::moves::lead_overlap(m, a, b);
    let before = m.fader_ride.take();
    let beat = (plan::bar_ms(b) / f64::from(b.beats_per_bar.max(1)) / m.tempo_ratio) as i64;
    // Held up to the swap: let go any sooner, the new song sinks just before it takes over. A band that comes in there at
    // full level hides the fader going back within a beat; one that stays quiet is let down after it, slowly.
    let song = m.in_start_ms + m.in_song_ms(swap as f64) as i64;
    let lands = b.head.as_ref().and_then(|h| Levels { start: 0, data: &h.levels }.db(song, 10)).is_none_or(|db| db >= b.lufs - LIFT_FREE_DB);
    let (from, end) = if lands { (swap - beat, swap) } else { (swap, before.filter(|r| r.db > 0.0).map_or(m.duration_ms, |r| r.window.end_ms).max(swap + PRESENT_BACK_MS)) };
    let Some(heard) = heard(m, a, b, end) else {
        m.fader_ride = before;
        return;
    };
    let power = |db: f64| 10f64.powf(db / 10.0);
    let (old, new) = heard.iter().filter(|x| (up..swap).contains(&x.0)).fold((0.0, 0.0), |(x, y), &(_, o, n)| (x + power(o), y + power(n)));
    let window = Window { start_ms: from, end_ms: end };
    let held = |t: i64| 1.0 - ((t - window.start_ms) as f64 / (window.end_ms - window.start_ms).max(1) as f64).clamp(0.0, 1.0);
    // As far as its peaks have room all the way.
    let room = heard.iter().filter(|x| held(x.0) > 0.05).map(|&(t, _, n)| (f64::from(-LIFT_CREST_DB + PRESENT_OVER_DB) - n) / held(t)).fold(f64::INFINITY, f64::min);
    // Two singers at one level are a crowd.
    let crowd = (crowd_s * 1000.0 / (swap - up) as f64).min(1.0);
    let under = PRESENT_UNDER_DB + crowd * (PRESENT_CROWD_DB - PRESENT_UNDER_DB);
    // A build climbs: no second of it over the old song, however quiet it began.
    let n = heard.iter().filter(|x| (up..swap).contains(&x.0)).count().max(1) as f64;
    let loudest = heard.windows(5).filter(|w| w[0].0 >= up && w[4].0 < window.start_ms).map(|w| w.iter().map(|x| power(x.2)).sum::<f64>() / 5.0).fold(1e-9, f64::max);
    let climbs = 10.0 * (old / n / loudest).log10();
    // Nor its voices and instruments over the old one's: that is what is heard as too loud, whatever the bass makes of
    // the whole.
    let (mut body_old, mut body_new) = (0.0, 0.0);
    for t in (up..swap).step_by(STEP as usize) {
        let (x, y) = (m.out_start_ms + m.out_heard_ms(t as f64) as i64, m.in_start_ms + m.in_sample_ms(t as f64) as i64);
        let head = b.head.as_ref().and_then(|h| Levels { start: 0, data: &h.levels }.power(y));
        body_old += Levels::outro(a).and_then(|l| l.power(x)).unwrap_or(0.0) * (1.0 - out_bass(a, x));
        body_new += head.unwrap_or(0.0) * (1.0 - bass_fraction(b, y).unwrap_or(0.5).min(BASS_GONE));
    }
    let over = 10.0 * (body_old.max(1e-9) / body_new.max(1e-9)).log10();
    let short = 10.0 * (old / new.max(1e-9)).log10() - under;
    // And no further than what it goes back by at the landing is hidden by what comes in there.
    let db = short.min(climbs).min(over).min(room).min(TURNED_UP_DB) as f32;
    m.fader_ride = if db >= 1.0 && before.is_none_or(|r| db > r.db) { Some(FaderRide { outgoing: false, approach: None, window, db }) } else { before };
    // The rest of the room the old song makes: its mids and highs come down while the new one's come up, its bass stays
    // until it changes hands. Less while it sings, and never so far that the mix sinks.
    let missing = short - m.fader_ride.filter(|r| r.db > 0.0).map_or(0.0, |r| f64::from(r.db));
    if missing < 1.0 || m.out_eq.is_some() {
        return;
    }
    let sung = plan::sings_after(a, m.out_start_ms as f64 + m.out_heard_ms(up as f64));
    let window = Window { start_ms: m.in_heard_ms(), end_ms: up + (swap - up) / 2 };
    // It stays down once the new one has taken over, where that is the louder one: as far, then, as keeps the two side by
    // side for longest.
    let mut best = (together(m, a, b).unwrap_or(0.0), None);
    for db in LET_DOWN_DB.into_iter().take_while(|db| f64::from(-db) <= missing.min(if sung { LET_DOWN_SUNG_DB } else { MIX_SINKS_DB })) {
        let band = Some(crate::types::BandMove { window, db });
        m.out_eq = Some(DeckEq { mid: band, high: band, ..DeckEq::default() });
        let side = together(m, a, b).unwrap_or(0.0);
        if side > best.0 + LET_DOWN_WORTH_S {
            best = (side, m.out_eq);
        }
    }
    m.out_eq = best.1;
}

/// The next song comes in from under the old one and only surfaces as it takes over: its fader opens over the first part of
/// the run-up, it is held down for as long as its middle or its highs would stick out of the old song's, and so are its
/// highs alone, as a DJ keeps the hats of a new record down until it lands. A brass section over a quiet ending is "too
/// loud" within a second of its entry, long before it is the louder song.
pub(in super::super) fn come_under(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let enters = m.in_heard_ms();
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms);
    let run = swap - enters;
    if !m.kind.beat_matched() || m.opening.is_some() || run < UNDER_LEAST_MS || m.fader_ride.is_some_and(|r| r.outgoing) {
        return;
    }
    m.in_fade_end_ms = m.in_fade_end_ms.max(enters + (run * 3 / 4).min(UNDER_RISE_MS));
    let Some(mids) = RunUp::of(m, a, b, false) else { return };
    if let Some(r) = m.fader_ride.as_mut().filter(|r| r.db > 0.0) {
        r.db = r.db.min(TURNED_UP_DB as f32);
    }
    // Less of what it was turned up by, then down, and up again later.
    while !mids.fits(m) {
        match m.fader_ride.as_mut() {
            Some(r) if r.db > 1.0 => r.db -= 1.0,
            Some(r) if r.db > 0.0 => m.fader_ride = None,
            Some(r) if r.db <= UNDER_MOST_DB => {
                r.window.start_ms = r.window.start_ms.max(swap - (run / 4).min(UNDER_LAND_MS));
                break;
            }
            Some(r) => r.db -= 1.0,
            None => m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: enters + run / 2, end_ms: swap }, db: -1.0 }),
        }
    }
    let open = m.highs_in.is_none_or(|h| h.db == 0.0);
    if let Some(highs) = open.then(|| RunUp::of(m, a, b, true)).flatten() {
        let mut db = 0.0;
        while db > HIGHS_MOST_DB && !highs.fits(m) {
            db -= 2.0;
            m.highs_in = Some(HighsIn { at_ms: swap - (run / 4).min(UNDER_LAND_MS), len_ms: (run / 4).min(UNDER_LAND_MS), db, hz: HIGHS_HZ });
        }
    }
    verse_over_beat(m, a, b);
}

/// The previous lead may finish during the run-up. Before lifting a
/// duck, check the bars centered under the new line. A shout in the
/// final bar before the drop needn't bury the rest of the verse.
pub(super) fn room_for_verse(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, first: f64, until: f64) -> bool {
    let old = |t| m.out_start_ms as f64 + m.out_heard_ms(t);
    if !m.out_sung(first) {
        return true;
    }
    if sings_after(a, old(first)) {
        return false;
    }
    if m.vocal_duck.is_none() && a.vocal_end_ms <= m.out_start_ms {
        return true;
    }
    if a.vocal_end_ms == 0 || m.out_loop.is_some() || !plan::moves::opens_on_voice(b) {
        return false;
    }
    let under = old(first)..old(until);
    let half = 0.5 * plan::bar_ms(a);
    let bars = a.outro_bars.iter().filter(|x| under.contains(&(x.start_ms as f64 + half)));
    bars.map(|x| x.voice).reduce(f32::max).is_some_and(|v| v < 0.1)
}

/// Bring a verse over a beat up front, even if a long rise or a cut
/// to the highs would suit the rest of the opening.
pub(super) fn verse_over_beat(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap else { return };
    let Some(tail) = a.tail.as_ref() else { return };
    let at = swap.at_ms + swap.len_ms;
    let bar = plan::bar_ms(b) / m.tempo_ratio;
    let down = m.fader_ride.is_some_and(|r| !r.outgoing && r.db < -3.0);
    if m.held_back.is_some() || m.in_loop.is_some() || !down && m.vocal_duck.is_none() && m.highs_in.is_none()
        || b.head.as_ref().is_none_or(|h| h.parts.is_empty())
    {
        return;
    }
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    let from = m.in_heard_ms();
    if b.vocal_end_ms > b.vocal_start_ms && (from as f64..from as f64 + bar).contains(&first)
        && at as f64 - first >= 3.0 * bar && room_for_verse(m, a, b, first, at as f64 - bar)
        && plan::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64 + plan::bar_ms(b))
        && plan::moves::next_leads(m, b, first + STEP as f64)
    {
        m.in_fade_end_ms = m.in_fade_end_ms.min((first.round() as i64).max(from + plan::MIN_FADE_MS));
        m.vocal_duck = None;
        m.highs_in = None;
        if a.vocal_end_ms > m.out_start_ms && m.out_eq.is_none() {
            let window = Window { start_ms: from, end_ms: (m.in_fade_end_ms + bar as i64 / 2).min(at) };
            let band = |db| Some(crate::types::BandMove { window, db });
            m.out_eq = Some(DeckEq { mid: band(-3.0), high: band(-1.0), ..DeckEq::default() });
        }
        if let Some(ride) = &mut m.fader_ride {
            ride.db = ride.db.max(-3.0);
        }
        return;
    }
    if !down || m.out_tail.is_some() || m.out_loop.is_some() || ((at - m.in_fade_end_ms) as f64) < 3.0 * bar {
        return;
    }
    let data = tail.part(plan::ear::BAND);
    let start = (a.duration_ms - data.len() as i64 * STEP).max(0);
    let band = Levels { start, data };
    let voice = Levels { start, data: tail.part(plan::ear::VOICE) };
    let drums = Levels { start, data: tail.part(plan::ear::DRUMS) };
    let mut alone = 0;
    for t in (m.in_fade_end_ms..at - bar as i64).step_by(STEP as usize) {
        let x = m.out_start_ms + m.out_heard_ms(t as f64) as i64;
        if voice.db(x, 1).is_none_or(|v| v >= a.lufs - SUNK_DB) {
            return;
        }
        if plan::moves::next_leads(m, b, t as f64)
            && band.db(x, 1).is_some_and(|db| db < a.lufs - SUNK_DB)
            && drums.db(x, 1).is_some_and(|db| db >= a.lufs - SUNK_DB)
        {
            alone += STEP;
        }
    }
    if (alone as f64) < 2.0 * bar {
        return;
    }
    if m.vocal_duck.is_some() {
        let beat = (bar / plan::bar_beats(b) as f64).round() as i64;
        if m.out_fade_end_ms > at + beat {
            return;
        }
        m.out_fade_start_ms = m.out_fade_start_ms.min(at - 2 * beat);
        m.out_fade_end_ms = m.out_fade_end_ms.min(at);
        m.vocal_duck = None;
    }
    if let Some(ride) = &mut m.fader_ride {
        ride.db = -3.0;
    }
}

/// How the next song comes in, until the bass changes hands, in the middle or the highs.
pub(super) struct Entry {
    /// Nowhere for long nearer to the old song than it should be by then.
    pub(super) under: bool,
    /// How much louder both songs together are than the old one was before.
    rises_db: f64,
}

/// The fader and the shelf can move many times while the cues and
/// tempo curves stay fixed. Locate the music under them just once.
pub(super) struct RunUp {
    enters: i64,
    run: i64,
    high: bool,
    usual: f64,
    levels: Vec<(f64, f64)>,
}

impl RunUp {
    pub(super) fn of(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, high: bool) -> Option<Self> {
        let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
        let (old, new) = if high { (&tail.highs, &head.highs) } else { (&tail.mids, &head.mids) };
        let (enters, swap) = (m.in_heard_ms(), m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms));
        let run = swap - enters;
        if old.is_empty() || new.is_empty() || !(UNDER_LEAST_MS..=Edge::LEVELS as i64 * STEP).contains(&run) {
            return None;
        }
        let old = Levels { start: (a.duration_ms - old.len() as i64 * STEP).max(0), data: old };
        let new = Levels { start: 0, data: new };
        let clocks = m.clocks();
        let song = |t: i64| m.out_start_ms + clocks.out_heard_ms(t as f64) as i64;
        let start = song(enters);
        let mut before = [0.0; (UNDER_BEFORE_MS / STEP) as usize];
        let mut n = 0;
        for i in 0..UNDER_BEFORE_MS / STEP {
            if let Some(power) = old.power(start - i * STEP) {
                before[n] = power;
                n += 1;
            }
        }
        if n == 0 {
            return None;
        }
        let usual = before[..n].select_nth_unstable_by(n * 3 / 5, f64::total_cmp).1.max(1e-9);
        let levels = (enters..swap).step_by(STEP as usize).map(|t| {
            let incoming = m.in_start_ms + clocks.in_sample_ms(t as f64) as i64;
            (old.power(song(t)).unwrap_or(0.0), new.power(incoming).unwrap_or(0.0))
        }).collect();
        Some(Self { enters, run, high, usual, levels })
    }

    fn fits(&self, m: &TransitionPlan) -> bool {
        let e = self.hear(m);
        e.under && e.rises_db <= UNDER_RISES_DB
    }

    pub(super) fn hear(&self, m: &TransitionPlan) -> Entry {
        let n = self.levels.len();
        let gains = deck_gains(m);
        let held = m.highs_in.filter(|_| self.high).map_or(1.0, |h| power_of(h.db));
        let mut row = [(0.0, 0.0); Edge::LEVELS];
        for (i, &(old, new)) in self.levels.iter().enumerate() {
            let t = self.enters + i as i64 * STEP;
            let (x, y) = gains(t as f64);
            let shelf = m.highs_in.map_or(1.0, |h| held + (1.0 - held) * ((t - h.at_ms) as f64 / h.len_ms.max(1) as f64).clamp(0.0, 1.0));
            row[i] = (old * x * x, new * y * y * shelf);
        }
        // Between two hits of the old song there is no room to be heard in.
        let floor = self.usual * power_of(-UNDER_GAP_DB);
        let (mut alone, mut both) = ([0.0; Edge::LEVELS], [0.0; Edge::LEVELS]);
        let mut over = 0;
        for i in 0..n {
            let near = &row[i.saturating_sub(2)..(i + 3).min(n)];
            let sum = near.iter().fold((0.0, 0.0), |s, v| (s.0 + v.0, s.1 + v.1));
            let (old, new) = (sum.0 / near.len() as f64, sum.1 / near.len() as f64);
            alone[i] = old;
            both[i] = new + old;
            // Low for the first seconds and level as it takes over.
            let at = (i as i64 * STEP) as f64;
            let come = (at / UNDER_RISE_MS as f64).min(1.0);
            let land = ((at - self.run as f64 + UNDER_LAND_MS as f64) / UNDER_LAND_MS as f64).max(0.0);
            let most = (UNDER_DB.0 + (UNDER_DB.1 - UNDER_DB.0) * come).max(UNDER_DB.1 * (1.0 - land));
            if 10.0 * ((new + 1e-9) / old.max(floor)).log10() > most {
                over += 1;
            }
        }
        // What the old song does by itself is not the next one's fault.
        let loud = |v: &mut [f64]| *v[..n].select_nth_unstable_by(n * 4 / 5, f64::total_cmp).1;
        Entry { under: over * 10 <= n, rises_db: 10.0 * (loud(&mut both) / self.usual.max(loud(&mut alone))).log10() }
    }
}

/// How much louder the mix gets than the old song was, before the new one takes over, past what goes unnoticed, dB.
pub(in super::super) fn rises_db(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    [false, true].into_iter().filter_map(|high| RunUp::of(m, a, b, high)).map(|band| band.hear(m).rises_db - UNDER_RISES_DB).fold(0.0, f64::max)
}

/// The run-up this is worth, how long the fader takes at most, and the last stretch in which the next song comes level, ms;
/// where it may be against the old one as it comes in and once it is there, how quiet the old one may be in between, and
/// the most it is held down, dB.
const UNDER_LEAST_MS: i64 = 4_000;
const UNDER_RISE_MS: i64 = 6_000;
const UNDER_LAND_MS: i64 = 3_000;
const UNDER_DB: (f64, f64) = (-12.0, -4.0);
const UNDER_GAP_DB: f32 = 12.0;
pub(super) const UNDER_MOST_DB: f32 = -9.0;
/// How much louder than the old song by itself, over the seconds before the next one is heard, both may be before the new
/// one takes over, dB. The one measure that all ratings by ear agree on, in the highs: +3.3 dB in the bad mixes, +1.5 in
/// the passable ones, +1.2 in the good ones and +0.1 in the best.
const UNDER_RISES_DB: f64 = 1.0;
const UNDER_BEFORE_MS: i64 = 8_000;
/// The most the next song's highs are held down for that, dB, and from where, Hz.
const HIGHS_MOST_DB: f32 = -10.0;
const HIGHS_HZ: f32 = 2_500.0;

/// How far under the old song the new one is to be before the swap, and under one still singing while it sings itself,
/// what of its peaks the mixer's guard may take, dB, how
/// long a run-up is worth it and the least the gain takes back after the swap, ms.
const PRESENT_UNDER_DB: f64 = 5.0;
const PRESENT_CROWD_DB: f64 = 6.0;
pub(super) const PRESENT_OVER_DB: f32 = 3.0;
/// The most it is turned up, dB: further, a flute that plays on after the landing is heard sinking there.
const TURNED_UP_DB: f64 = 4.0;
/// Over how much of the old song before the mix its level is taken, ms.
pub(super) const LANDED_MS: i64 = 8_000;
/// How far the old song's mids and highs may be let down for the new one, dB, at most, while it sings at most, and for how
/// many seconds more side by side.
const LET_DOWN_DB: [f32; 4] = [-1.5, -3.0, -4.5, -6.0];
const MIX_SINKS_DB: f64 = 6.0;
const LET_DOWN_SUNG_DB: f64 = 3.0;
const LET_DOWN_WORTH_S: f64 = 0.4;
/// Seconds two singers may be heard over each other before one gives way.
pub(super) const CROWD_S: f64 = 1.0;
const PRESENT_MIN_MS: i64 = 1_000;
const PRESENT_BACK_MS: i64 = 3_000;
