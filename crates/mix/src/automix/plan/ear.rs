//! How a mix is heard: what plays of both songs at each moment of it, part by part, and what is wrong with that. Every
//! fault counted here was named by listeners in mixes they did not like: two singers at once, a line cut off, a song that
//! sinks or loses its bass, a band full of holes where its singer was taken out.

use super::forecast::RELEASE;
use crate::automix::{mixer, trust};
use crate::types::{Edge, InLoop, Part, TrackAnalysis, TransitionPlan};

const STEP: i64 = Edge::LEVEL_MS;
/// How long before the bass changes hands, and after it, a mix is listened to, ms.
const BEFORE_MS: i64 = 18_000;
const AFTER_MS: i64 = 14_000;
/// How far under the mix a part is still heard, and how near two of a kind are to be heard as two, dB.
const HEARD_DB: f64 = 22.0;
const NEAR_DB: f64 = 10.0;
const NEAR_VOICES_DB: f64 = 12.0;
/// A voice further under the mix than this is a shout in the back, not somebody singing.
const SUNG_DB: f64 = 22.0;
/// A song is little but its singer where the rest of it is this far under the whole, dB.
const HOLLOW_DB: f64 = 1.5;
/// An old line further under the mix than this is let go without being missed, dB.
const LINE_DB: f64 = 16.0;

/// How far under the songs around it a mix may go, dB; the steps they are measured over, the old one before it and the next
/// one after it, and how many of them a hole may already have begun before it. And where a song's lows and the rest of it
/// are for a filter.
const HOLE_DB: f64 = 4.0;
const BEFORE_STEPS: i64 = 100;
const AFTER_STEPS: i64 = 40;
const EARLY_STEPS: i64 = 15;
const LOW_MID_HZ: [f64; 2] = [80.0, 600.0];
/// How far back a level can still hold a pad down: 4 s, by then 9 dB less of it.
const RELEASE_STEPS: i64 = 20;

/// Drums, bass, instruments and singers, as [`Edge::parts`].
pub(super) const DRUMS: usize = 0;
pub(super) const BASS: usize = 1;
pub(super) const BAND: usize = 2;
pub(super) const VOICE: usize = 3;

/// One song's end: each part's power, as it was recorded.
struct End {
    from_ms: i64,
    /// Where the song stops.
    until_ms: i64,
    power: Vec<[f32; 4]>,
}

impl End {
    fn of(edge: &Edge, from_ms: i64, until_ms: i64) -> Option<Self> {
        let levels: [&[u8]; 4] = core::array::from_fn(|k| edge.part(k));
        let n = levels[0].len();
        if n == 0 {
            return None;
        }
        let raw = |i: usize| levels.map(|l| super::edge_power(l[i]) as f32);
        // Over three steps: a rest between two notes is no gap.
        let power = (0..n).map(|i| {
            let around = i.saturating_sub(1)..(i + 2).min(n);
            let k = around.len() as f32;
            around.map(raw).fold([0.0; 4], |s, v| core::array::from_fn(|j| s[j] + v[j] / k))
        }).collect();
        Some(Self { from_ms, until_ms, power })
    }

    fn power(&self, ms: f64) -> [f32; 4] {
        if ms < 0.0 || ms >= self.until_ms as f64 { return [0.0; 4]; }
        // Past what was measured of it the song goes on about as it was.
        let i = ((ms - self.from_ms as f64) / STEP as f64).max(0.0) as usize;
        self.power[i.min(self.power.len() - 1)]
    }
}

/// Both songs, listened to.
pub(super) struct Ear {
    old: End,
    new: End,
    /// Two bars at the handoff. Limit the horizon for slow and uncertain grids.
    two_bars_ms: f64,
    /// What brings the new song to the loudness of the old one, a gain.
    level: f64,
}

/// What is heard in a mix.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Heard {
    /// The instruments of both songs side by side, seconds.
    pub blend_s: f64,
    /// A melodic figure audible on consecutive passes of a pickup, seconds.
    pub repeated_s: f64,
    /// Two singers about as loud as each other, seconds.
    pub voices_s: f64,
    /// The first and the last moment of that, ms into the mix.
    pub clash_ms: Option<(i64, i64)>,
    /// No bass at all around where it changes hands, seconds.
    pub no_bass_s: f64,
    /// How far everything sinks for a second, dB (0 or less).
    pub dip_db: f64,
    /// The next song little but holes with its singer taken out, seconds.
    pub holes_s: f64,
    /// The old singer at full voice while their song is taken away, seconds.
    pub cut_s: f64,
    /// How much quieter it is after the change than before it, dB (0 or more).
    pub falls_db: f64,
    /// The longest it stays down around the change, seconds past the two it is averaged over: the end of one song and the
    /// quiet opening of the other.
    pub lull_s: f64,
    /// How much of a moment to change over it is (the end of [`Ear::listen`]).
    pub moment: f64,
    /// How well a pulse leads into a sustained new groove, 0 to 1.
    pub drive: f64,
}

impl Heard {
    /// What its faults cost, against [`Landing::worth`](super::Landing::worth) and the rest of a window's score.
    pub fn cost(&self) -> f64 {
        VOICES_COST * (self.voices_s - VOICES_FREE_S).max(0.0)
            + REPEAT_COST * (self.repeated_s - REPEAT_FREE_S).max(0.0)
            + NO_BASS_COST * (self.no_bass_s - NO_BASS_FREE_S).max(0.0)
            + SUNK_COST * (-DIP_FREE_DB - self.dip_db).max(0.0)
            + HOLES_COST * (self.holes_s - HOLES_FREE_S).max(0.0)
            + CUT_COST * (self.cut_s - CUT_FREE_S).max(0.0)
            + FALLS_COST * (self.falls_db - FALLS_FREE_DB).max(0.0)
            + LULL_COST * (self.lull_s - LULL_FREE_S).max(0.0)
            + MOMENT_WORTH * (MOMENT_BEST - self.moment).max(0.0)
    }
}

const VOICES_COST: f64 = 5.0;
const VOICES_FREE_S: f64 = 0.4;
const REPEAT_COST: f64 = 0.5;
const REPEAT_FREE_S: f64 = 2.0;
const NO_BASS_COST: f64 = 1.0;
const NO_BASS_FREE_S: f64 = 3.0;
const SUNK_COST: f64 = 1.0;
const DIP_FREE_DB: f64 = 4.0;
const HOLES_COST: f64 = 2.0;
const HOLES_FREE_S: f64 = 0.6;
const CUT_COST: f64 = 3.0;
const CUT_FREE_S: f64 = 0.4;
const FALLS_COST: f64 = 2.0;
const FALLS_FREE_DB: f64 = 1.5;
/// Down by this much, dB. Up to about five seconds of it, the two they are averaged over among them, are a breath before
/// the drop.
const LULL_DB: f64 = 5.0;
const LULL_COST: f64 = 2.0;
const LULL_FREE_S: f64 = 3.0;
/// Of 118 rated mixes 17, 38, 45 and 60 % were good from the quarter that changed over at the worst moments to the one at the
/// best, and most that failed were in the first. Few pairs of songs have one better than the best.
const MOMENT_BEST: f64 = 4.5;
/// Under the mix a part still adds to a crowd, dB.
const CROWD_DB: f32 = 14.0;
const MOMENT_WORTH: f64 = 6.0;
/// The steps of two seconds.
const LULL_STEPS: usize = 10;
/// The least of a part that counts, as a share of the loud moments of the mix.
const MOMENT_FLOOR: f32 = 0.03;

/// When things happen in a mix, ms: the bass changes hands, the next song comes in, the old one fades from and to, the next
/// singer is held from and to.
struct Times {
    swap: i64,
    enters: i64,
    leaves: i64,
    fade: (f64, f64),
    held: (i64, i64),
    /// The recorder starts at the cue, even if the fader opens later.
    repeat: Option<(i64, InLoop)>,
    /// Where in the old song its singer has had the last word, ms.
    unsung: f64,
}

impl Times {
    fn of(m: &TransitionPlan) -> Self {
        let enters = m.in_heard_ms();
        Self {
            swap: m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms).max(enters),
            enters,
            leaves: m.out_heard_until_ms() as i64,
            fade: (m.out_fade_start_ms as f64, m.out_fade_end_ms as f64),
            held: m.held_back.filter(|h| h.part == Part::Voice).map_or((0, 0), |h| (h.from_ms, h.at_ms)),
            repeat: m.in_loop.map(|l| (m.in_delay_ms.max(0), l)),
            unsung: m.out_unsung_from_ms.map_or(f64::INFINITY, |x| x as f64),
        }
    }

    // A drum loop can carry a whole phrase. Count the tune only where
    // a listener could recognize it from the previous pass. The loop
    // need not be a multiple of the analysis block.
    fn repeated_s(&self, exposure: impl Fn(f64) -> f32) -> f64 {
        let Some((start, l)) = self.repeat.filter(|(_, l)| l.ms > 0 && l.repeats > 0) else { return 0.0 };
        let second = start.saturating_add(l.ms);
        let end = second.saturating_add(l.ms.saturating_mul(i64::from(l.repeats))).min(self.leaves);
        let from = second.max(self.enters.saturating_add(l.ms));
        let mut heard = 0.0;
        for t in (from..end).step_by(STEP as usize) {
            let len = (end - t).min(STEP) as f64;
            let mid = t as f64 + len * 0.5;
            heard += len * f64::from(exposure(mid).min(exposure(mid - l.ms as f64)));
        }
        heard / 1000.0
    }

    // Both the vocal overlap and the energy between decks depend on
    // the same residual voice. Only the outgoing cue is in song time.
    fn apply_separation(&self, t: f64, out_ms: f64, old: &mut [f32; 4], new: &mut [f32; 4]) {
        if (self.held.0 as f64..self.held.1 as f64).contains(&t) {
            new[VOICE] *= 10f32.powf(-0.1 * trust::OPENING_DB as f32);
        }
        if out_ms >= self.unsung {
            old[VOICE] *= 10f32.powf(-0.1 * trust::ENDING_DB as f32);
        }
    }
}

/// The faders of both songs at a moment: how loud their lows, their middle and their highs are, as shares of a gain.
type Faders = [[f64; 3]; 2];

/// Where both songs are at a moment, and the power of each part of the old one and the new one.
type Played = ((f64, f64), [f32; 4], [f32; 4]);

impl Ear {
    pub fn of(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<Self> {
        let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
        let from = (a.duration_ms - tail.part(VOICE).len() as i64 * STEP).max(0);
        let two_bars_ms = (2.0 * super::bar_ms(a)).clamp(2_000.0, 5_000.0);
        let mut old = End::of(tail, from, a.duration_ms)?;
        // A faint copy of the instruments sometimes leaks into the vocal
        // channel. Past the last line, require the bar to be unsung too
        // before treating that sound as backing. Keep its power in the mix.
        let clear = a.vocal_end_ms + STEP;
        if a.vocal_end_ms > 0 && clear < a.duration_ms && super::moves::opens_on_voice(b) {
            for (i, p) in old.power.iter_mut().enumerate() {
                let t = from + i as i64 * STEP;
                if t >= clear && p[VOICE] * 4.0 < p[BAND] && super::moves::bar_at(&a.outro_bars, t as f64).is_some_and(|x| x.voice < 0.1) {
                    p[BAND] += p[VOICE];
                    p[VOICE] = 0.0;
                }
            }
        }
        Some(Self { old, new: End::of(head, 0, b.duration_ms)?, two_bars_ms, level: 10f64.powf(f64::from(a.lufs - b.lufs) / 20.0) })
    }

    /// Two leads can trade places independently of the bass. Leave
    /// existing EQ, loops and separated parts as they were planned.
    fn lead_timing(&self, m: &TransitionPlan, a: &TrackAnalysis) -> Option<(crate::types::BassSwap, i64)> {
        let swap = m.bass_swap?;
        if m.out_eq.is_some() || m.in_eq.is_some() || m.out_loop.is_some() || m.in_loop.is_some()
            || m.held_back.is_some() || m.out_unsung_from_ms.is_some() || m.vocal_duck.is_some()
            || super::bar_beats(a) != 4 || a.lufs <= -60.0 {
            return None;
        }
        let at = swap.at_ms + swap.len_ms;
        let beat = (self.two_bars_ms / 8.0 / m.out_ratio_at(at as f64)).round().clamp(250.0, 625.0) as i64;
        Some((swap, beat))
    }

    /// The new deck already had drums, but the outgoing phrase would
    /// leave during a breakdown. Look for the first two full bars back.
    fn drum_return(&self, m: &TransitionPlan, b: &TrackAnalysis) -> Option<(f64, f64)> {
        use super::moves;
        let bars = &b.intro_bars;
        if bars.len() < 8 || b.lufs <= -60.0 || b.vocal_end_ms > 0 || !b.vocals.is_empty() {
            return None;
        }
        // The profiles retain the recorded bar length in a double-time mix.
        let first = bars[0].start_ms as f64;
        let bar = (bars.last()?.start_ms as f64 - first) / (bars.len() - 1) as f64;
        let stop = m.in_start_ms as f64 + m.in_song_ms(m.out_fade_end_ms as f64);
        if bar < 4.0 * STEP as f64 || stop > (self.new.power.len() as i64 * STEP) as f64 || stop < 8.0 * bar {
            return None;
        }
        let drums = |from: f64, to: f64| {
            let from = (from / STEP as f64) as usize;
            let to = ((to / STEP as f64) as usize).min(self.new.power.len());
            let blocks = &self.new.power[from..to];
            blocks.iter().map(|p| p[DRUMS]).sum::<f32>() / blocks.len() as f32
        };
        let full = 10.0f32.powf(b.lufs * 0.1);
        // Drums below -20 dB at the exit after playing above -15 dB.
        if drums(stop - bar, stop + bar) > 0.01 * full || drums(stop - 8.0 * bar, stop - bar) < 0.032 * full
            || moves::first_lead(b).is_some() {
            return None;
        }
        // Bar profiles can extend beyond the last separated samples.
        // Don't extrapolate the drum level or trust a single accent.
        let (i, pair) = bars.windows(2).enumerate().find(|(_, r)| r[0].start_ms as f64 > stop + bar
            && r.iter().all(|v| v.level_db >= 0.0 && v.low_db >= 0.0 && moves::kick(v)))?;
        if pair.iter().enumerate().any(|(j, x)| (x.start_ms as f64 - first - (i + j) as f64 * bar).abs() > bar / 8.0) {
            return None;
        }
        Some((pair[0].start_ms as f64, bar))
    }

    /// Keep the old band in front through the new breakdown. The bass
    /// can change hands on schedule while the two riffs take turns.
    pub(super) fn end_break(&self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, whole: (&TrackAnalysis, &TrackAnalysis), in_dur: i64, max_change: f64) -> bool {
        use super::warp;
        use crate::types::{BandMove, DeckEq, MixStyle, TransitionKind, Window};
        let Some((swap, beat)) = self.lead_timing(m, a) else { return false };
        if m.kind != TransitionKind::BeatMatched || m.out_fade_end_ms - swap.at_ms < 4_000
            || m.in_heard_ms() + super::MIN_FADE_MS > swap.at_ms
            || m.roll.is_some() || m.opening.is_some() || m.brake.is_some() || m.mid_dip.is_some()
            || m.in_low_pass.is_some() || whole.1.stability < super::MACHINE_STABILITY {
            return false;
        }
        let Some((drop, bar)) = self.drum_return(m, b) else { return false };
        let mut next = m.clone();
        let last = super::held_word(a).unwrap_or(a.vocal_end_ms);
        let voice = m.wall_of_out_heard((last - m.out_start_ms) as f64).round() as i64;
        if voice > swap.at_ms && voice <= m.out_fade_end_ms + beat {
            Self::finish_vocal(&mut next, voice.min(m.out_fade_end_ms), beat);
        }
        let fade = next.out_fade_start_ms;
        if fade >= swap.at_ms + 8 * beat {
            // Bring the layers up through the swap, then let the riff
            // open as the outgoing fader starts down.
            next.in_fade_end_ms = swap.at_ms;
            next.in_fade_start_ms = m.in_heard_ms().max(swap.at_ms - 12 * beat);
            let mid = if (fade - beat..=m.out_fade_end_ms + beat).contains(&voice) {
                Self::under_line(voice.min(m.out_fade_end_ms), m.duration_ms, beat)
            } else {
                let window = Window { start_ms: fade - 6 * beat, end_ms: (fade + 4 * beat).min(m.out_fade_end_ms) };
                BandMove { window, db: -9.0 }
            };
            let window = Window { start_ms: (swap.at_ms - 4 * beat).max(0), end_ms: swap.at_ms + 8 * beat };
            let high = BandMove { window, db: -5.0 };
            next.in_eq = Some(DeckEq { low: None, mid: Some(mid), high: Some(high) });
        }
        // A gain measured on the original phrase need not fit the new one.
        next.fader_ride = next.fader_ride.filter(|f| f.outgoing);
        let hand = m.in_start_ms as f64 + m.in_song_ms((fade + m.out_fade_end_ms) as f64 * 0.5);
        let count = ((drop - hand) / bar).round();
        if !(2.0..=12.0).contains(&count) { return false; }
        let (left, right) = super::in_one_metre(whole.0, whole.1, true);
        for n in [count, count - 1.0] {
            // Test the same correction that playback applies in plan().
            // Commit the uncorrected cue so it is only applied once.
            next.in_start_ms = m.in_start_ms + (n * bar).round() as i64;
            let mut placed = next.clone();
            warp::settle(&mut placed, &left, &right, max_change);
            let start = placed.in_start_ms as f64;
            let heard = start + placed.in_song_ms(placed.in_heard_ms() as f64);
            let stop = start + placed.in_song_ms(placed.out_fade_end_ms as f64);
            if start + placed.in_song_ms(placed.duration_ms as f64) >= in_dur as f64 || !super::cues_past(b, start)
                || !super::cues_past(b, heard)
                || !super::in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), start, stop, bar / 4.0)
                || placed.in_key.is_some_and(|k| super::key_returns(&placed, f64::from(k.semitones), b, in_dur, MixStyle::Dj).is_none())
                || warp::sway_pct(&placed) > super::SWAY_FREE_PCT || warp::apart_s(&placed, &left, &right) > super::APART_FREE_S
                || self.hole(&placed) > self.hole(m) {
                continue;
            }
            next.reason += ", drums back at the exit";
            *m = next;
            return true;
        }
        false
    }

    /// Once the new kick is in, an old riff can still drown out the
    /// new lead. Listen through two bars so a single hit won't do it.
    pub(super) fn clear_lead(&self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) -> bool {
        use crate::types::{BandMove, DeckEq, Window};
        let Some((swap, beat)) = self.lead_timing(m, a) else { return false };
        let at = swap.at_ms + swap.len_ms;
        if m.in_fade_end_ms > at || at < 2 * beat || m.out_fade_start_ms < at + 2 * beat || m.out_fade_end_ms < at + 8 * beat {
            return false;
        }

        // About 2 dB ahead, both over the phrase and for at least half
        // its duration. Count voices and instruments together on entry.
        const AHEAD: f32 = 1.6;
        let level = 10.0f32.powf(a.lufs * 0.1);
        let (mut old, mut new) = ([0.0; 4], [0.0; 4]);
        let (mut buried, mut steps) = (0, 0);
        {
            let gains = super::super::mixer::deck_gains(m);
            for ms in (at..at + 8 * beat).step_by(STEP as usize) {
                let t = ms as f64;
                let (x, y) = gains(t);
                let left = m.out_start_ms as f64 + m.out_heard_ms(t);
                let right = m.in_start_ms as f64 + m.in_sample_ms(t);
                if left < self.old.from_ms as f64 || right >= (self.new.power.len() as i64 * STEP) as f64 {
                    return false;
                }
                let out = self.old.power(left).map(|p| p * (x * x) as f32);
                let inc = self.new.power(right).map(|p| p * (y * y) as f32);
                // Leave the old chord to answer a stop in the new riff.
                if inc.iter().sum::<f32>() < 0.1 * level {
                    return false;
                }
                for k in 0..4 {
                    old[k] += out[k];
                    new[k] += inc[k];
                }
                if out[BAND] > AHEAD * (inc[BAND] + inc[VOICE]) {
                    buried += 1;
                }
                steps += 1;
            }
        }
        let full = steps as f32 * level;
        let lead = new[BAND] + new[VOICE];
        let incoming = new.iter().sum::<f32>();
        if 2 * buried < steps || old[BAND] < AHEAD * lead || old[BAND] < 0.1 * full || old[VOICE] > 0.4 * old[BAND]
            || new[DRUMS] < 0.1 * full || incoming < 0.45 * full || lead < 0.015 * full {
            return false;
        }

        // Let a ringing chord resolve. If the groove or another line
        // still needs to play, leave the fader up and tuck the riff
        // behind the new lead over the beat going into the swap.
        let (start_ms, end_ms) = (at - 2 * beat, at + 6 * beat);
        let song = |ms: i64| m.out_start_ms as f64 + m.out_heard_ms(ms as f64);
        let sung = super::sings_after(a, song(start_ms));
        // A singer can answer after several instrumental bars. Keep
        // the outgoing mids up for a strong line in the first phrase.
        let phrase_end = (at + 16 * beat).min(m.out_fade_end_ms);
        if sung && (at..phrase_end).step_by(STEP as usize).map(song)
            .take_while(|&t| super::sings_after(a, t)).any(|t| self.old.power(t)[VOICE] >= 0.2 * level) {
            return false;
        }
        // A recorded fade may bring the singer back for one more
        // phrase after the riff. Keep the mids up for the response,
        // then fade over two bars before the next repetition starts.
        if let Some(tail) = m.out_tail.filter(|_| sung && a.vocals.is_empty() && a.exit_ms > 0) {
            let end = tail.end_ms - 4 * beat;
            let next = m.in_start_ms as f64 + m.in_song_ms(end as f64);
            if end >= phrase_end + 8 * beat && end <= m.out_fade_end_ms && m.low_pass.is_none() && m.high_pass.is_none()
                && (song(tail.end_ms) - a.exit_ms as f64).abs() <= STEP as f64
                && !super::sings_before(b, next) && super::moves::first_lead(b).is_none_or(|t| t as f64 >= next)
                && super::Ending::of(a, out_dur).skipped(song(end)) <= super::MAX_SKIP_MS as f64
                && (phrase_end..end).step_by(STEP as usize).map(song)
                    .filter(|&t| self.old.power(t)[VOICE] >= 0.05 * level).count() as i64 * STEP >= 4 * beat {
                m.out_fade_start_ms = end - 8 * beat;
                m.out_fade_end_ms = end;
                m.out_tail = None;
                m.reason += ", one last response over the new drums";
                return true;
            }
        }

        if old[DRUMS] < 0.1 * old[BAND] && !sung && m.out_tail.is_none()
            && super::Ending::of(a, out_dur).skipped(song(end_ms)) <= super::MAX_SKIP_MS as f64 {
            (m.out_fade_start_ms, m.out_fade_end_ms) = (start_ms, end_ms);
            for sweep in [&mut m.low_pass, &mut m.high_pass] {
                *sweep = sweep.filter(|s| s.start_ms < end_ms).map(|s| crate::types::Sweep { end_ms: s.end_ms.min(end_ms), ..s });
            }
            super::soften(m);
        } else {
            // A sustained word under a louder guitar can sit below the
            // strong-line threshold. Let it resolve over the new drums
            // unless the next singer needs that space.
            let mut window = Window { start_ms: at - beat, end_ms: at };
            if old[VOICE] >= 0.04 * full && a.vocals.last().is_some_and(|s| s.end_ms >= a.vocal_end_ms
                && s.start_ms as f64 <= song(at + beat) && song(at) < a.vocal_end_ms as f64) {
                let last = super::held_word(a).unwrap_or(a.vocal_end_ms);
                let end = m.wall_of_out_heard((last - m.out_start_ms) as f64).round() as i64;
                let next = m.in_start_ms as f64 + m.in_song_ms((end + beat) as f64);
                if (at + beat..=at + 12 * beat).contains(&end) && end + beat <= m.out_fade_end_ms
                    && !super::sings_before(b, next) && super::moves::first_lead(b).is_none_or(|t| t as f64 >= next) {
                    window = Window { start_ms: end - beat, end_ms: end + beat };
                }
            }
            // Pulling a dominant riff, its bass and the pickup lift all
            // at once leaves only the new drums. Clear the mids around
            // the swap for a voice, later for an instrumental opening.
            if !sung && old[BAND] > 4.0 * lead && new[VOICE] < 0.1 * full {
                self.trade_riff(m, a, b, at, beat, incoming / full);
            } else {
                let mid = BandMove { window, db: if sung { -8.0 } else { -12.0 } };
                let high = BandMove { window, db: -6.0 };
                m.out_eq = Some(DeckEq { low: None, mid: Some(mid), high: Some(high) });
            }
        }
        m.reason += ", clearing the lead at the drop";
        true
    }

    fn trade_riff(&self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, beat: i64, incoming: f32) {
        use crate::types::{BandMove, DeckEq, Window};
        let next = |ms| m.in_start_ms as f64 + m.in_song_ms(ms as f64);
        let through = next(at + 8 * beat);
        let voice = super::sings_before(b, through) || super::moves::lead_from(b, m.in_start_ms).is_some_and(|t| (t as f64) < through);
        let power = 10.0f32.powf(0.1 * b.lufs);
        let window = |from: i64, to: i64| Window { start_ms: (at + from * beat).max(m.in_delay_ms), end_ms: (at + to * beat).min(m.out_fade_end_ms) };
        let cut = |from, to, db| Some(BandMove { window: window(from, to), db });
        let lifts = m.fader_ride.is_some_and(|r| !r.outgoing && r.db > 0.0 && r.approach.is_none()
            && r.window.end_ms == at && r.window.start_ms >= at - 2 * beat);
        // A quiet chant leading into full drums needs space before the
        // kick. Compensate the lows and highs for the lift, so the kick
        // doesn't inherit the extra gain intended for the singer.
        if voice && lifts && m.highs_in.is_none() && m.in_fade_end_ms <= at - 3 * beat && m.duration_ms >= at + 10 * beat {
            let mut pickup = [0.0; 4];
            let mut n = 0;
            // End::power includes the following block. Leave another
            // block between this window and the first kick.
            for t in (at - 3 * beat..at - 2 * STEP).step_by(STEP as usize) {
                let part = self.new.power(next(t));
                for k in 0..4 { pickup[k] += part[k]; }
                n += 1;
            }
            let vocal = pickup[VOICE] / (power * n as f32);
            if (0.03..0.18).contains(&vocal) && pickup[VOICE] > pickup[DRUMS] + pickup[BASS] + pickup[BAND] {
                let db = (10.0 * (0.2 / vocal).log10()).clamp(2.0, 6.0);
                let release = window(-1, 10);
                let compensate = |db| Some(BandMove { window: release, db });
                m.out_eq = Some(DeckEq { low: None, mid: cut(-6, 2, -12.0), high: cut(-2, 4, -6.0) });
                m.in_eq = Some(DeckEq { low: compensate(-db), mid: None, high: compensate(-0.75 * db) });
                if let Some(ride) = &mut m.fader_ride { ride.db = db; ride.window = release; }
                return;
            }
        }
        // Where the band answers its own drums, follow the first
        // sustained phrase. A single loud stroke isn't the answer.
        let band = |i: i64| self.new.power(next(at + i * beat))[BAND];
        let answer = (!voice).then(|| (4..=10).find(|&i| i * beat + at < m.out_fade_end_ms
            && band(i).min(band(i + 1)) >= 0.2 * power && band(i) > 2.0 * band(i - 3))).flatten();
        let (from, to, release) = if voice { (-2, 2, 2) } else if let Some(i) = answer { (i - 4, i + 1, i) } else { (2, 9, 6) };
        let high = if answer.is_some() { cut(-1, from.max(3), -6.0) } else { cut(from, to, -4.0) };
        m.out_eq = Some(DeckEq { low: None, mid: cut(from, to, -10.0), high });
        // A loud kick already fills the space. Only carry as much lift
        // as the next two bars are below full level.
        let missing = -10.0 * incoming.log10();
        if let Some(ride) = m.fader_ride.as_mut().filter(|_| lifts && missing >= 0.5) {
            ride.window = window(if answer.is_some() { 2 } else { 0 }, release);
            ride.db = ride.db.min(missing).min(2.5);
            // If carrying the lift would stack two full riffs, ease
            // both controls down across the swap instead of waiting.
            if !voice && answer.is_none() && super::forecast::swells(m, a, b, at) {
                m.out_eq = Some(DeckEq { low: None, mid: cut(-2, 8, -10.0), high: cut(-2, 8, -4.0) });
                if let Some(ride) = &mut m.fader_ride {
                    ride.window = window(-2, 3);
                    ride.db = ride.db.min(1.3);
                }
            }
        }
    }

    /// The old singer can have another line over the new drums. When
    /// the incoming riff competes with it, let the drums and highs in
    /// as usual and open the middle as the singer finishes.
    pub(super) fn after_line(&self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
        use crate::types::DeckEq;
        let Some((swap, beat)) = self.lead_timing(m, a) else { return false };
        let Some(head) = &b.head else { return false };
        if !m.kind.beat_matched() || m.in_low_pass.is_some() || m.mid_dip.is_some() || m.brake.is_some() || m.roll.is_some()
            || a.vocal_end_ms <= m.out_start_ms {
            return false;
        }
        let from = m.in_fade_end_ms.max(swap.at_ms - 4 * beat);
        let last = super::held_word(a).unwrap_or(a.vocal_end_ms);
        let end = (m.wall_of_out_heard((last - m.out_start_ms) as f64).round() as i64).min(m.out_fade_end_ms);
        let until = (end + 2 * beat).min(m.duration_ms);
        let next = m.in_start_ms as f64 + m.in_song_ms(until as f64);
        if end < swap.at_ms + swap.len_ms + 2 * beat || end - from < 8 * beat
            || super::sings_before(b, next) || super::moves::first_lead(b).is_some_and(|t| (t as f64) < next)
            || next > (self.new.power.len() as i64 * STEP) as f64 {
            return false;
        }

        // Count only a present voice with a riff within 9 dB of it.
        // A drum intro can be just as loud in this band. Keep its attack.
        let level = 10.0f32.powf(a.lufs * 0.1);
        let (mut steps, mut competing, mut backing, mut drums) = (0, 0, 0.0, 0.0);
        let mut last_voice = from;
        {
            let gains = super::super::mixer::deck_gains(m);
            for ms in (from..end).step_by(STEP as usize) {
                let t = ms as f64;
                let left = m.out_start_ms as f64 + m.out_heard_ms(t);
                let right = m.in_start_ms as f64 + m.in_sample_ms(t);
                if left < self.old.from_ms as f64 { return false; }
                let Some(&mid) = head.mids.get((right as i64 / STEP) as usize) else { return false };
                let (x, y) = gains(t);
                let raw = self.old.power(left)[VOICE];
                if raw >= 0.05 * level { last_voice = ms + STEP; }
                let voice = raw * (x * x) as f32;
                let riff = super::edge_power(mid) as f32 * (y * y) as f32;
                let inc = self.new.power(right);
                backing += inc[BAND] + inc[BASS];
                drums += inc[DRUMS];
                if voice >= 0.1 * level && riff >= (0.125 * voice).max(0.04 * level) {
                    competing += 1;
                }
                steps += 1;
            }
        }
        if 2 * competing < steps || competing * STEP < 8 * beat || drums > 4.0 * backing {
            return false;
        }

        // A lyric timestamp can include a long silence. Give the
        // instruments that space as soon as the voice drops away.
        let end = if end - last_voice > 2 * beat { last_voice } else { end };
        let mid = Self::under_line(end, until, beat);
        m.in_eq = Some(DeckEq { low: None, mid: Some(mid), high: None });
        Self::finish_vocal(m, end, beat);
        m.reason += ", bringing the riff in after the last line";
        true
    }

    fn under_line(end: i64, limit: i64, beat: i64) -> crate::types::BandMove {
        let until = limit.min(end + 2 * beat);
        let window = crate::types::Window { start_ms: (end - beat).min(until - 2 * beat), end_ms: until };
        crate::types::BandMove { window, db: -10.0 }
    }

    fn finish_vocal(m: &mut TransitionPlan, end: i64, beat: i64) {
        if m.out_tail.is_some() && end > m.out_fade_start_ms {
            // A long fade can take the last syllable with it. Keep the
            // same exit and give the old fader at least three beats.
            m.out_fade_start_ms = m.out_fade_start_ms.max((end - beat).min(m.out_fade_end_ms - 3 * beat));
            if let Some(lp) = &mut m.low_pass {
                // Sliding the sweep up to the last word can put its
                // start past the old end. Give it a beat of the fade.
                if lp.start_ms < m.out_fade_start_ms {
                    lp.start_ms = m.out_fade_start_ms;
                    lp.end_ms = lp.end_ms.max((lp.start_ms + beat).min(m.out_fade_end_ms));
                }
            }
            super::soften(m);
        }
    }

    /// Outside the measured stems, End::power repeats the nearest block. Another cue
    /// may need the same estimate, but must not depend on more of it on either deck.
    pub(super) fn extends_unmeasured(&self, now: &TransitionPlan, next: &TransitionPlan) -> bool {
        let end = |p: &TransitionPlan| p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64);
        let measured = (self.new.power.len() as i64 * STEP) as f64;
        let (was, is) = (end(now), end(next));
        if next.out_start_ms.max(0) < self.old.from_ms.min(now.out_start_ms)
            || is.min(self.new.until_ms as f64) > measured.max(was) {
            return true;
        }

        // Count only sampled blocks inside the file. Silence off either end is known.
        // Compare each flank separately: the hole's reference and the score around
        // the swap can use very different parts of the same song.
        let gaps = |p: &TransitionPlan, end: f64| {
            let samples = |first: i64, steps: i64, from: f64, until: f64| {
                let before = |ms: f64| ((ms - first as f64) / STEP as f64).ceil().clamp(0.0, steps as f64) as i64;
                (before(until) - before(from)).max(0)
            };
            let old = |first, steps| samples(first, steps, 0.0, self.old.from_ms.min(p.out_start_ms) as f64);
            let new = |first, steps, at: f64| samples(first, steps, (measured - at).max(0.0), self.new.until_ms as f64 - at);
            // listen samples midpoints. Outside the mix, positions continues at
            // native speed from the last sample, which can still be in a loop.
            let first = Times::of(p).swap - BEFORE_MS + STEP / 2;
            let steps = (BEFORE_MS + AFTER_MS) / STEP;
            let last = p.in_start_ms as f64 + p.in_sample_ms(p.duration_ms as f64);
            [
                old(p.out_start_ms + first, steps),
                new(first - p.duration_ms, steps, last),
                old(p.out_start_ms - BEFORE_STEPS * STEP, BEFORE_STEPS),
                new(0, AFTER_STEPS, end),
                old(p.out_start_ms - EARLY_STEPS * STEP + STEP / 2, EARLY_STEPS),
            ]
        };
        gaps(next, is).into_iter().zip(gaps(now, was)).any(|(next, now)| next > now)
    }

    /// `m` as its faders and equalizers play it.
    pub fn hear(&self, m: &TransitionPlan) -> Heard {
        self.played(m, 1.0, false)
    }

    /// The player may already have turned both decks to the same
    /// loudness. Apply that gain once, without copying either analysis.
    pub(super) fn for_shuffle(&self, m: &TransitionPlan, leveled: bool) -> Heard {
        self.played(m, if leveled { self.level } else { 1.0 }, true)
    }

    fn positions(m: &TransitionPlan) -> impl Fn(f64) -> (f64, f64) + '_ {
        let dur = m.duration_ms as f64;
        let clocks = m.clocks();
        let past = move |t: f64, f: &dyn Fn(f64) -> f64| if t < 0.0 { t } else if t > dur { f(dur) + t - dur } else { f(t) };
        move |t: f64| (m.out_start_ms as f64 + past(t, &|t| clocks.out_heard_ms(t)), m.in_start_ms as f64 + past(t, &|t| clocks.in_sample_ms(t)))
    }

    /// Estimate the mixer's fallback duck at a given effective depth, including
    /// its lead-in and release. A held singer is still present in the song.
    pub(super) fn audible(&self, m: &TransitionPlan, depth: f64) -> Heard {
        let incoming = self.level;
        let Some((from, d)) = mixer::duck(m) else { return self.played(m, incoming, false) };
        let envelope = |t: f64, end: i64, len: f64| {
            let phase = ((end as f64 - t) / len.max(1.0)).clamp(0.0, 1.0);
            0.5 + 0.5 * (phase * std::f64::consts::PI).cos()
        };
        let faders = faders(m, incoming);
        let mut times = Times::of(m);
        times.held = (0, 0);
        let depth = depth * f64::from(d.db / super::SECOND_VOICE_DB);
        let down = 1.0 - 10f64.powf(-depth / 20.0);
        let places = Self::positions(m);
        self.listen(times, places, |t| {
            let start = if from == 0 { 1.0 } else { envelope(t, from, crate::automix::mixer::OUT_MS) };
            let mut g = faders(t);
            g[1][1] *= 1.0 - down * start * (1.0 - envelope(t, d.until_ms.min(m.duration_ms), d.release_ms as f64));
            g
        }, false)
    }

    fn played(&self, m: &TransitionPlan, incoming: f64, rank: bool) -> Heard {
        let faders = faders(m, incoming);
        let places = Self::positions(m);
        if !mixer::balance_pad(m) { return self.listen(Times::of(m), places, faders, rank); }
        let hold = self.hold(m, &places, incoming);
        self.listen(Times::of(m), &places, |t| { let held = hold(t); faders(t).map(|deck| deck.map(|g| g * held)) }, rank)
    }

    /// The gain the mixer holds a pad and the ending over it down by ([`mixer::songs_up`]), by how loud each is here. Each
    /// time looks back over the mixer's release by itself, so the moments may be asked for in any order.
    fn hold<'a>(&'a self, m: &'a TransitionPlan, places: impl Fn(f64) -> (f64, f64) + 'a, incoming: f64) -> impl Fn(f64) -> f64 + 'a {
        let (gains, outgoing, times) = (mixer::deck_gains(m), mixer::outgoing_fader(m), Times::of(m));
        let up = (m.in_fade_end_ms - m.in_fade_start_ms).max(1) as f64;
        move |t| {
            if t < 0.0 || t >= m.duration_ms as f64 { return 1.0; }
            let (mut loud, mut counts) = ([0f64; 2], 1.0);
            for back in 0..RELEASE_STEPS {
                let then = t - (back * STEP) as f64;
                if then < 0.0 { break; }
                let place = places(then);
                let (mut old, mut new) = (self.old.power(place.0), self.new.power(place.1));
                times.apply_separation(then, place.0, &mut old, &mut new);
                for (loud, song) in loud.iter_mut().zip([old, new]) { *loud = loud.max(counts * f64::from(song.iter().sum::<f32>())); }
                counts *= RELEASE;
            }
            let (x, y) = gains(t);
            let (out, inc) = (outgoing(t), mixer::fade(m.fade_curve, ((t - m.in_fade_start_ms as f64) / up).clamp(0.0, 1.0), false));
            let turned = |gain: f64, fader: f64| (gain / fader.max(1e-6)).powi(2);
            let (l, r) = mixer::loud_shares(loud[0] * turned(x, out), loud[1] * turned(y * incoming, inc), false);
            mixer::songs_up((out * out, l), (inc * inc, r)).sqrt().recip()
        }
    }

    /// How far and how long everything together sinks in `m` under both songs around it, dB times seconds: with the filters,
    /// the room and what the songs themselves do there.
    pub fn hole(&self, m: &TransitionPlan) -> f64 {
        self.hole_from(m, -EARLY_STEPS * STEP)
    }

    /// Once the solo line is up, its own pauses are part of the song.
    /// Don't charge a longer transition for including more of them.
    pub(super) fn hole_at_entry(&self, m: &TransitionPlan) -> f64 {
        self.hole_between(m, -EARLY_STEPS * STEP, (m.in_fade_end_ms + 1_000).min(m.duration_ms))
    }

    pub(super) fn hole_from(&self, m: &TransitionPlan, from: i64) -> f64 {
        self.hole_between(m, from, m.duration_ms)
    }

    fn hole_between(&self, m: &TransitionPlan, from: i64, until: i64) -> f64 {
        let (gains, clocks) = (super::super::mixer::deck_gains(m), m.clocks());
        let (dur, last) = (m.duration_ms as f64, gains(m.duration_ms as f64).1);
        let square = |x: f64| x * x;
        let sum = |p: [f32; 4]| p.iter().map(|&x| f64::from(x)).sum::<f64>();
        let mean = |song: &End, from: f64, steps: i64, gain: f64| (0..steps).map(|i| sum(song.power(from + (i * STEP) as f64))).sum::<f64>() / steps as f64 * square(gain);
        let around = mean(&self.old, (m.out_start_ms - BEFORE_STEPS * STEP) as f64, BEFORE_STEPS, gains(0.0).0).min(mean(&self.new, m.in_start_ms as f64 + m.in_song_ms(dur), AFTER_STEPS, last));
        let floor = around * 10f64.powf(-0.1 * HOLE_DB);
        let swapped = |t: f64| m.bass_swap.map_or(1.0, |s| ((t - s.at_ms as f64) / s.len_ms.max(1) as f64).clamp(0.0, 1.0));
        // The room, in the share it loses a step.
        let ring = m.reverb.map_or(0.0, |r| 10f64.powf(-6.0 * STEP as f64 / 1000.0 / f64::from(r.decay_s).max(0.1)));
        let times = Times::of(m);
        let (mut room, mut sunk, mut run) = (0.0, 0.0, [around; 3]);
        for i in from / STEP..until / STEP {
            let t = (i * STEP + STEP / 2) as f64;
            let (x, y) = gains(t.max(0.0));
            let heard = |p: [f32; 4], [low, high]: [f64; 2]| f64::from(p[BASS]) * low + f64::from(p[DRUMS] + p[BAND] + p[VOICE]) * high;
            let at = m.out_start_ms as f64 + if t < 0.0 { t } else { clocks.out_heard_ms(t) };
            let mut out = self.old.power(at);
            let mut inc = if t < times.enters as f64 { [0.0; 4] } else { self.new.power(m.in_start_ms as f64 + clocks.in_sample_ms(t)) };
            times.apply_separation(t, at, &mut out, &mut inc);
            let [low, high] = swept(m.high_pass, m.low_pass, t);
            let bass = if m.bass_swap.is_some() { low * square(1.0 - swapped(t)) } else { low };
            let old = square(x) * heard(out, [bass, high]);
            let new = if t < times.enters as f64 { 0.0 } else {
                let [low, high] = swept(m.in_high_pass, m.in_low_pass, t);
                square(y) * heard(inc, [low * square(swapped(t)), high])
            };
            if let Some(r) = m.reverb {
                let sent = if (r.send.start_ms as f64..r.send.end_ms as f64).contains(&t) { 0.8 * old } else { 0.0 };
                // While feedback sustains the room the send is closed.
                // Count its existing energy, without assuming a boost.
                let until = r.send.end_ms.saturating_add(r.freeze_ms.clamp(0, 3_000));
                if r.fill_break || until >= m.duration_ms || !(r.send.end_ms as f64..until as f64).contains(&t) {
                    room = room * ring + sent * (1.0 - ring) * 10f64.powf(0.1 * f64::from(r.wet_db));
                }
            }
            run = [run[1], run[2], old + new + 0.6 * room];
            let level = run.iter().sum::<f64>() / 3.0;
            sunk += (10.0 * ((floor + 1e-12) / (level + 1e-12)).log10()).clamp(0.0, 20.0) * STEP as f64 / 1000.0;
        }
        sunk
    }

    /// Seconds with the instruments of both songs up, before the bass changes hands as well as after it. Drums on one beat
    /// add to each other, two riffs compete.
    pub(super) fn crowded_s(&self, m: &TransitionPlan, leveled: bool) -> f64 {
        let gains = faders(m, if leveled { self.level } else { 1.0 });
        let blocks: Vec<_> = (m.in_heard_ms()..m.out_heard_until_ms() as i64).step_by(STEP as usize).map(|t| {
            let t = (t + STEP / 2) as f64;
            let [x, y] = gains(t);
            let heard = |p: [f32; 4], g: [f64; 3]| {
                let [low, mid, high] = g.map(|g| (g * g) as f32);
                [p[DRUMS] * mid.max(high), p[BASS] * low, p[BAND] * mid, p[VOICE] * mid]
            };
            let (old, new) = (heard(self.old.power(m.out_start_ms as f64 + m.out_heard_ms(t)), x), heard(self.new.power(m.in_start_ms as f64 + m.in_sample_ms(t)), y));
            (old.iter().chain(&new).sum::<f32>(), old[BAND].min(new[BAND]))
        }).collect();
        if blocks.is_empty() { return 0.0; }
        let mut levels: Vec<_> = blocks.iter().map(|x| x.0).collect();
        let at = levels.len() * 4 / 5;
        let loud = levels.select_nth_unstable_by(at, f32::total_cmp).1.max(1e-9) * 10f32.powf(-0.1 * CROWD_DB);
        blocks.iter().filter(|x| x.1 > loud).count() as f64 * STEP as f64 / 1000.0
    }

    /// Seconds after the bass has changed hands in which the old song's instruments are still heard as a second band: over the
    /// new lead, or no further under it than two of a kind are heard as two. A new lead far under them counts, because it is
    /// buried and not alone. Where it rests or its beat plays without one, the old song may go on.
    pub(super) fn lingers_s(&self, m: &TransitionPlan, leveled: bool) -> f64 {
        let gains = faders(m, if leveled { self.level } else { 1.0 });
        let times = Times::of(m);
        let from = m.bass_swap.map_or(times.swap, |s| s.at_ms + s.len_ms).max(times.enters);
        let blocks: Vec<_> = (from..m.out_heard_until_ms() as i64).step_by(STEP as usize).map(|t| {
            let t = (t + STEP / 2) as f64;
            let at = m.out_start_ms as f64 + m.out_heard_ms(t);
            let (mut old, mut new) = (self.old.power(at), self.new.power(m.in_start_ms as f64 + m.in_sample_ms(t)));
            times.apply_separation(t, at, &mut old, &mut new);
            let [x, y] = gains(t).map(|[_, mid, _]| (mid * mid) as f32);
            let passed = swept(m.high_pass, m.low_pass, t)[1] as f32;
            (old[BAND] * x * passed, (new[BAND] + new[VOICE]) * y, new.iter().sum::<f32>() * y)
        }).collect();
        if blocks.is_empty() { return 0.0; }
        let mut levels: Vec<_> = blocks.iter().map(|x| x.2).collect();
        let at = levels.len() * 4 / 5;
        let share = |db: f64| 10f32.powf(-0.1 * db as f32);
        let up = levels.select_nth_unstable_by(at, f32::total_cmp).1.max(1e-9) * share(HEARD_DB);
        blocks.iter().filter(|(old, lead, _)| *old > up && *lead > up && *old > share(NEAR_DB) * lead).count() as f64 * STEP as f64 / 1000.0
    }

    /// The same before any fader is laid, for a mix that lands on `out` of the one song and `inc` of the other (ms),
    /// `before` ms after it starts and `after` ms before it ends, the incoming song at `ratio` of its speed.
    pub fn guess(&self, (out, inc): (f64, f64), (before, after): (f64, f64), ratio: f64) -> Heard {
        let faders = |t: f64| -> Faders {
            let old = if t < 0.5 * after { 1.0 } else { ((after - t) / (0.5 * after).max(1.0)).clamp(0.0, 1.0) };
            let new = self.level * ((t + before) / before.clamp(1.0, 3_000.0)).clamp(0.0, 1.0);
            [[if t < 0.0 { old } else { 0.0 }, old, old], [if t < 0.0 { 0.0 } else { new }, new, new]]
        };
        let times = Times { swap: 0, enters: -before as i64, leaves: after as i64, fade: (0.5 * after, after), held: (0, 0), repeat: None, unsung: f64::INFINITY };
        self.listen(times, |t| (out + t, inc + t * ratio), faders, false)
    }

    fn listen(&self, times: Times, places: impl Fn(f64) -> (f64, f64), faders: impl Fn(f64) -> Faders, rank: bool) -> Heard {
        self.judge(&times, &|t| {
            let (place, [x, y]) = (places(t), faders(t));
            let heard = |p: [f32; 4], g: [f64; 3]| {
                let [low, mid, high] = g.map(|g| (g * g) as f32);
                [p[DRUMS] * mid.max(high), p[BASS] * low, p[BAND] * mid, p[VOICE] * mid]
            };
            let mut new = if t >= times.enters as f64 { heard(self.new.power(place.1), y) } else { [0.0; 4] };
            let mut old = heard(self.old.power(place.0), x);
            times.apply_separation(t, place.0, &mut old, &mut new);
            (place, old, new)
        }, rank)
    }

    /// Share one scoring loop across fader and position functions. Each sample gives the position in
    /// both songs and the power of each of their parts.
    fn judge(&self, times: &Times, play: &dyn Fn(f64) -> Played, rank: bool) -> Heard {
        let &Times { swap, enters, leaves, fade, held, unsung, .. } = times;
        const MOST: usize = ((BEFORE_MS + AFTER_MS) / STEP) as usize;
        let (n, from) = (MOST, swap - BEFORE_MS);
        let time = |i: usize| (from + i as i64 * STEP + STEP / 2) as f64;
        let mut old = [[0f32; 4]; MOST];
        let mut new = [[0f32; 4]; MOST];
        let mut at = [(0f64, 0f64); MOST];
        for i in 0..n { (at[i], old[i], new[i]) = play(time(i)); }
        let (old, new) = (&old[..n], &new[..n]);
        let share = |db: f64| 10f32.powf(-0.1 * db as f32);
        let totals: [f32; MOST] = core::array::from_fn(|i| old[i].iter().sum::<f32>() + new[i].iter().sum::<f32>());
        let total = |i: usize| totals[i];
        let mut levels = totals;
        let top = *levels.select_nth_unstable_by(n * 4 / 5, f32::total_cmp).1;
        let two = |up: f64, near: f64| {
            let (up, near) = (top * share(up), share(near));
            move |x: f32, y: f32| x > up && y > up && x.min(y) > near * x.max(y)
        };
        let level = |part: usize, up: f64, near: f64| {
            let two = two(up, near);
            move |i: &usize| two(old[*i][part], new[*i][part])
        };
        let both = |part: usize, up: f64, near: f64| (0..n).filter(level(part, up, near)).count() as f64 * STEP as f64 / 1000.0;
        let second = |of: &dyn Fn(usize) -> f32, i: usize| {
            let around = i.saturating_sub(2)..(i + 3).min(n);
            let k = around.len() as f32;
            around.map(of).sum::<f32>() / k
        };
        let near = |from_ms: f64, to_ms: f64| {
            let at = |ms: f64| (((ms - from as f64) / STEP as f64).max(0.0) as usize).min(n);
            at(from_ms)..at(to_ms)
        };
        let seconds = |k: usize| k as f64 * STEP as f64 / 1000.0;
        let bass = |i: usize| old[i][BASS] + new[i][BASS];
        let mut basses = [0f32; MOST];
        for (i, b) in basses[..n].iter_mut().enumerate() { *b = second(&bass, i); }
        levels = basses;
        let usual = *levels.select_nth_unstable_by(n * 7 / 10, f32::total_cmp).1;
        let no_bass_s = seconds(near(swap as f64 - 4_000.0, swap as f64 + 8_000.0).filter(|&i| basses[i] < usual * share(15.0)).count());
        let least = near(enters as f64 - 3_000.0, fade.1 + 4_000.0).map(|i| second(&total, i)).fold(f32::INFINITY, f32::min);
        let dip_db = if top > 0.0 && least.is_finite() { (10.0 * f64::from((least + 1e-9) / (top + 1e-9)).log10()).clamp(-60.0, 0.0) } else { 0.0 };
        let hollow = |i: usize| {
            let p = self.new.power(at[i].1);
            let band = p[DRUMS] + p[BAND];
            band < share(HOLLOW_DB) * (band + p[VOICE])
        };
        let holes_s = if held.1 > held.0 { seconds(near(held.0.max(enters) as f64, held.1 as f64).filter(|&i| hollow(i)).count()) } else { 0.0 };
        // Down a third of the fade a line is on its way out, and what is sung just past it was the same line.
        let cut_s = seconds(near(fade.0 + 0.35 * (fade.1 - fade.0), fade.1 + 2_000.0).filter(|&i| at[i].0 < unsung && self.old.power(at[i].0)[VOICE] > top * share(LINE_DB)).count());
        // A held singer can come back after the window around the bass swap, while
        // the outgoing chorus is still up. Check both ends of a long mix.
        let clash = two(SUNG_DB, NEAR_VOICES_DB);
        let outside = |range: std::ops::Range<i64>| range.step_by(STEP as usize).map(|t| t + STEP / 2).filter(|&t| {
            let (_, x, y) = play(t as f64);
            clash(x[VOICE], y[VOICE])
        });
        let inside = (0..n).filter(level(VOICE, SUNG_DB, NEAR_VOICES_DB)).map(|i| time(i) as i64);
        let mut both_sing = 0;
        let clash_ms = outside(enters..from).chain(inside).chain(outside(swap + AFTER_MS..leaves))
            .inspect(|_| both_sing += 1).fold(None, |c: Option<(i64, i64)>, t| Some((c.map_or(t, |c| c.0), t)));
        // DJs change over on the drums: the old song's tune and singer gone quiet, and the next one's beat there at once.
        let around = |song: &[[f32; 4]], part: usize, from_ms: f64, to_ms: f64| {
            let at = near(swap as f64 + from_ms, swap as f64 + to_ms);
            let k = at.len().max(1) as f32;
            f64::from((at.map(|i| (song[i][part] / top.max(1e-9)).min(1.0)).sum::<f32>() / k + MOMENT_FLOOR).log10())
        };
        let drums = around(new, DRUMS, 200.0, 8_200.0) + 0.5 * around(old, DRUMS, -8_000.0, 0.0);
        let tune = around(old, BAND, -4_000.0, 0.0) + 0.5 * around(new, BAND, 200.0, 12_200.0);
        let voice = around(old, VOICE, -8_000.0, 0.0) + around(old, VOICE, 200.0, 4_200.0);
        // A long fader over silence still sounds like a cut. In paired listening, keeping
        // some of the old instruments past the bass change usually won. Stop rewarding
        // them once they're clearly audible, so they needn't drown out the new song.
        let after = |bars: f64| near(swap as f64 + 200.0, swap as f64 + 200.0 + bars * self.two_bars_ms / 2.0);
        let first = after(2.0);
        let len = first.len().max(1) as f32;
        let carry = first.map(|i| {
            let old = old[i][BAND] + old[i][DRUMS];
            let new = new[i][BAND] + new[i][DRUMS] + new[i][VOICE];
            (3.0 * old / (old + new).max(0.2 * top).max(1e-9)).min(1.0)
        }).sum::<f32>() / len;
        // A shared fill works. Two full bands with two sets of drums staying up
        // together for bars mask each other's accents, even on a common grid.
        let loud = top.max(1e-9) * share(f64::from(CROWD_DB));
        let crowded = after(4.0).filter(|&i| old[i][DRUMS].min(old[i][BAND]).min(new[i][DRUMS]).min(new[i][BAND]) > loud).count();
        let crowd = (crowded as f64 * STEP as f64 / self.two_bars_ms - 1.0).clamp(0.0, 1.0);
        let moment = drums - tune - voice - 0.4 * (1.0 - f64::from(carry)) - crowd;
        let mean = |from_ms: f64, to_ms: f64| {
            let at = near(swap as f64 + from_ms, swap as f64 + to_ms);
            let k = at.len().max(1) as f32;
            at.map(total).sum::<f32>() / k
        };
        // A drop can be much louder than a steady build. Count a lull only
        // below a level already heard, over two seconds to include rests.
        let ceiling = top * LULL_STEPS as f32;
        let mut high = 0.0f32;
        let low = share(LULL_DB);
        let (mut sum, mut run, mut longest) = (0.0, 0, 0);
        for i in 0..n {
            sum += totals[i];
            if i >= LULL_STEPS { sum -= totals[i - LULL_STEPS]; }
            high = high.max(sum).min(ceiling);
            run = if i + 1 >= LULL_STEPS && sum < high * low { run + 1 } else { 0 };
            longest = longest.max(run);
        }
        let lull_s = seconds(longest);
        let falls_db = (10.0 * f64::from((mean(-6_200.0, -200.0) + 1e-9) / (mean(200.0, 6_200.0) + 1e-9)).log10()).clamp(0.0, 20.0);
        let repeated_s = times.repeated_s(|t| {
            let (_, a, b) = play(t);
            let incoming = b.iter().sum::<f32>();
            let whole = (a.iter().sum::<f32>() + incoming).max(0.25 * top).max(1e-9);
            let figure = b[BAND] + b[VOICE];
            // Fade in the cost between about 22 and 14 dB under the mix.
            // A mostly percussive pickup may be exposed for much longer.
            let audible = ((figure / whole - 0.006) * 32.0).clamp(0.0, 1.0);
            let melodic = (1.5 * (figure / incoming.max(1e-9) - 0.2)).clamp(0.0, 1.0);
            audible * melodic
        });
        // A single loud kick and two bars of danceable bass can
        // have the same energy. Cap the contribution of each block
        // before averaging. A fill can come from either drummer,
        // but the new deck has to carry the groove after the swap.
        let drive = if rank && top > 1e-6 {
            let present = |power: f32| (power / (0.1 * top)).min(1.0);
            let approach = near(swap as f64 - self.two_bars_ms, swap as f64);
            let landing = after(2.0);
            let before = approach.len().max(1) as f32;
            let after = landing.len().max(1) as f32;
            let pulse = approach.map(|i| present(old[i][DRUMS] + new[i][DRUMS])).sum::<f32>() / before;
            let groove = landing.map(|i| present(new[i][DRUMS]).min(present(new[i][BASS]))).sum::<f32>() / after;
            f64::from(pulse.min(groove))
        } else { 0.0 };
        Heard { drive, falls_db, lull_s, moment, repeated_s, blend_s: both(BAND, HEARD_DB, NEAR_DB), voices_s: seconds(both_sing), clash_ms, no_bass_s, dip_db, holes_s, cut_s }
    }
}

/// Repeating the pickup should make room for the first line. Charge up
/// to one point if the old band still covers it at the bass change, or
/// a full point if the mix mutes its opening beat, even without a loop.
pub(super) fn first_line_cost(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let hold = p.held_back.filter(|h| h.part == Part::Voice);
    if hold.is_none() && p.in_loop.is_none() || b.vocal_start_ms <= p.in_start_ms || b.vocal_end_ms <= b.vocal_start_ms {
        return 0.0;
    }
    let from = (b.vocal_start_ms - p.in_start_ms) as f64;
    if p.in_loop.is_some_and(|l| from <= p.in_played_ms((p.in_delay_ms + l.ms) as f64)) { return 0.0; }
    let at = p.wall_of_in_song(from).round() as i64;
    let bar = p.wall_of_in_song(from + super::bar_ms(b)).round() as i64 - at;
    if !(750..=5_000).contains(&bar) || at >= p.duration_ms { return 0.0; }

    // A single shout can light up two blocks. Count the measured voice
    // without extending it over breaths as we do for overlapping lines.
    let Some(head) = &b.head else { return 0.0 };
    let n = (super::bar_ms(b) / STEP as f64).round() as usize;
    let voice = head.part(VOICE).iter().skip((b.vocal_start_ms / STEP) as usize).take(n)
        .filter(|&&v| -0.5 * f32::from(v) >= b.lufs - super::moves::LEAD_UNDER_DB).count();
    if voice < 3 { return 0.0; }
    if let Some(h) = hold {
        return if h.from_ms <= at + STEP && h.at_ms - at >= bar / super::bar_beats(b) { 1.0 } else { 0.0 };
    }

    let Some(swap) = p.bass_swap else { return 0.0 };
    let lead = at - (swap.at_ms + swap.len_ms);
    if lead.abs() >= bar || p.out_fade_start_ms < at - bar / 2 || voice * 2 < n { return 0.0; }
    let Some(tail) = &a.tail else { return 0.0 };
    let band = tail.part(BAND);
    let origin = (a.duration_ms - band.len() as i64 * STEP).max(0);
    let busy = (at - bar / 2..at + bar / 2).step_by(STEP as usize).filter(|&t| {
        let x = p.out_start_ms + p.out_heard_ms(t as f64) as i64 - origin;
        x >= 0 && band.get((x / STEP) as usize).is_some_and(|&v| -0.5 * f32::from(v) >= a.lufs - 9.0)
    }).count();
    if busy as i64 * STEP < bar / 2 { return 0.0; }
    (1.0 - lead as f64 / bar as f64).min(1.0)
}

/// What a high pass and a low pass leave of a song's lows and of the rest of it at a wall time.
fn swept(high: Option<crate::types::Sweep>, low: Option<crate::types::Sweep>, t: f64) -> [f64; 2] {
    let left = |s: Option<crate::types::Sweep>, high: bool| s.map_or([1.0; 2], |s| {
        let x = ((t - s.start_ms as f64) / (s.end_ms - s.start_ms).max(1) as f64).clamp(0.0, 1.0);
        let hz = f64::from(s.from_hz) * f64::from(s.to_hz / s.from_hz).powf(x);
        LOW_MID_HZ.map(|at| 1.0 / (1.0 + if high { hz / at } else { at / hz }.powi(4)))
    });
    let ([a, b], [c, d]) = (left(high, true), left(low, false));
    [a * c, b * d]
}

/// The settled deck gains in bass, midrange and treble at a wall time in ms.
pub(super) fn faders(m: &TransitionPlan, incoming: f64) -> impl Fn(f64) -> Faders + '_ {
    let gains = super::super::mixer::deck_gains(m);
    let dur = m.duration_ms as f64;
    let last = gains(dur).1;
    let part = |t: f64, from: i64, to: i64| ((t - from as f64) / (to - from).max(1) as f64).clamp(0.0, 1.0);
    let gain = |db: f64| 10f64.powf(db / 20.0);
    move |t: f64| -> Faders {
        // A mix that is over leaves the new song as it is.
        let (x, y) = if t < 0.0 { (1.0, 0.0) } else if t >= dur { (0.0, last) } else { gains(t) };
        let (mut old, mut new) = ([x; 3], [y * incoming; 3]);
        for (k, e) in m.out_eq.iter().flat_map(|e| e.bands().into_iter().enumerate()) {
            if let Some(e) = e { old[k] *= gain(f64::from(e.db) * part(t, e.window.start_ms, e.window.end_ms)); }
        }
        for (k, e) in m.in_eq.iter().flat_map(|e| e.bands().into_iter().enumerate()) {
            if let Some(e) = e { new[k] *= gain(f64::from(e.db) * (1.0 - part(t, e.window.start_ms, e.window.end_ms))); }
        }
        if let Some(s) = m.bass_swap {
            let x = part(t, s.at_ms, s.at_ms + s.len_ms);
            old[0] *= 1.0 - x;
            new[0] *= x;
        }
        if let Some(h) = m.highs_in { new[2] *= gain(f64::from(h.db) * (1.0 - part(t, h.at_ms, h.at_ms + h.len_ms))); }
        [old, new]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, HeldBack, TransitionKind};

    const N: usize = Edge::LEVELS;

    /// An end whose drums, bass, instruments and singers are at these levels, half dB under full scale, `sung` where they
    /// sing (steps of 200 ms).
    fn end(parts: [u8; 4], sung: std::ops::Range<usize>) -> Option<Edge> {
        let row = |k: usize| (0..N).map(move |i| if k != VOICE || sung.contains(&i) { parts[k] } else { 200 }).collect::<Vec<u8>>();
        let parts = [row.clone()(0), row.clone()(1), row.clone()(2), row(3)].concat();
        Some(Edge { parts, ..Edge::default() })
    }

    fn songs(old: Option<Edge>, new: Option<Edge>) -> (TrackAnalysis, TrackAnalysis) {
        let song = |head, tail| TrackAnalysis { duration_ms: 60_000, lufs: -14.0, head, tail, ..TrackAnalysis::default() };
        (song(None, old), song(new, None))
    }

    /// 20 s from the old song's 40th second and the next one's start, the bass changing hands at 10 s, the old song let go
    /// from 12 s to 20 s.
    fn mix() -> TransitionPlan {
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (4_000, 12_000, 20_000);
        m.bass_swap = Some(BassSwap { at_ms: 10_000, len_ms: 500, cut_hz: 180.0 });
        m
    }

    const FULL: [u8; 4] = [30, 30, 34, 34];

    #[test]
    fn another_cue_may_share_but_not_extend_an_unmeasured_passage() {
        let (mut a, mut b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        a.duration_ms = 100_000;
        b.duration_ms = 100_000;
        // The tail starts at 40 s, but the shorter head runs only to 30 s.
        b.head.as_mut().unwrap().parts.truncate(4 * N / 2);
        let ear = Ear::of(&a, &b).unwrap();
        let now = TransitionPlan { in_start_ms: 10_000, ..mix() };
        let early = TransitionPlan { out_start_ms: 39_800, ..now.clone() };
        let late = TransitionPlan { in_start_ms: 10_200, ..now.clone() };
        assert!(ear.extends_unmeasured(&now, &early));
        assert!(ear.extends_unmeasured(&now, &late));
        assert!(ear.extends_unmeasured(&early, &late));
        assert!(ear.extends_unmeasured(&late, &early));
        assert!(!ear.extends_unmeasured(&early, &TransitionPlan { in_start_ms: 0, ..early.clone() }));
        assert!(!ear.extends_unmeasured(&late, &now));
        assert!(!ear.extends_unmeasured(&now, &TransitionPlan { in_delay_ms: 200, ..late }));
        assert!(ear.extends_unmeasured(&now, &TransitionPlan { tempo_ratio: 1.05, ..now.clone() }));
    }

    #[test]
    fn the_swap_and_the_hole_have_separate_lead_ins() {
        let (mut a, b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        a.duration_ms = 100_000;
        let ear = Ear::of(&a, &b).unwrap();
        // Both mixes start eight seconds into the measured tail. Moving only
        // the swap puts the first midpoint at 39.9 instead of 40.1 s.
        let now = TransitionPlan { out_start_ms: 48_000, ..mix() };
        let mut next = now.clone();
        next.bass_swap.as_mut().unwrap().at_ms -= STEP;
        assert!(ear.extends_unmeasured(&now, &next));
        assert!(!ear.extends_unmeasured(&next, &now));

        // Farther in, only the 20 s reference reaches back that far.
        let covered = TransitionPlan { out_start_ms: 60_000, ..now };
        let one = TransitionPlan { out_start_ms: 59_999, ..covered.clone() };
        assert!(ear.extends_unmeasured(&covered, &one));
        assert!(!ear.extends_unmeasured(&one, &TransitionPlan { out_start_ms: 59_800, ..one.clone() }));
    }

    #[test]
    fn the_last_scored_sample_follows_the_loop_and_bend_then_runs_at_native_speed() {
        use crate::types::Rate;
        let (a, mut b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        b.duration_ms = 100_000;
        let ear = Ear::of(&a, &b).unwrap();
        let mut p = mix();
        p.bass_swap.as_mut().unwrap().at_ms = 18_000;
        p.in_delay_ms = 2_000;
        p.in_loop = Some(InLoop { ms: 2_000, repeats: 2 });
        p.in_rates = vec![Rate { at_ms: 8_000.0, speed: 1.0 }, Rate { at_ms: 20_000.0, speed: 1.1 }];
        // 14.6 s of song by the end, then 11.9 s to the last midpoint.
        p.in_start_ms = 33_499;
        let next = TransitionPlan { in_start_ms: 33_500, ..p.clone() };
        assert_eq!(Ear::positions(&next)(31_900.0).1, 60_000.0);
        assert!(ear.extends_unmeasured(&p, &next));
    }

    #[test]
    fn silence_outside_the_file_is_known_when_measuring_a_hole() {
        let (a, mut b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        // The last sample around the swap is at 56.1 s. The last sample
        // in the following reference lands exactly at 60 s, off the file.
        let now = TransitionPlan { in_start_ms: 32_199, ..mix() };
        let next = TransitionPlan { out_start_ms: 0, in_start_ms: 32_200, ..mix() };
        assert!(!Ear::of(&a, &b).unwrap().extends_unmeasured(&now, &next));
        b.duration_ms += 1;
        assert!(Ear::of(&a, &b).unwrap().extends_unmeasured(&now, &next));
    }

    #[test]
    fn both_ends_need_stem_evidence_to_compare_cues() {
        let (mut a, mut b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        for edge in [a.tail.as_mut().unwrap(), b.head.as_mut().unwrap()] {
            edge.levels = vec![30; N];
        }
        let tail = a.tail.as_mut().unwrap();
        let parts = std::mem::take(&mut tail.parts);
        assert!(Ear::of(&a, &b).is_none());
        a.tail.as_mut().unwrap().parts = parts;
        b.head.as_mut().unwrap().parts.clear();
        assert!(Ear::of(&a, &b).is_none());
    }

    #[test]
    fn bring_the_drums_back_as_the_last_riff_fades() {
        use crate::types::BarProfile;
        let (a, mut b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        b.stability = 1.0;
        b.bpm = 120.0;
        b.intro_bars = (0..24).map(|i| {
            let level = if i < 13 { -9.0 } else { 1.0 };
            BarProfile { start_ms: i * 2_000, low_db: level, level_db: level, pulse: 1.0, ..Default::default() }
        }).collect();
        let run = |a: &TrackAnalysis, b: &TrackAnalysis, mut m: TransitionPlan| {
            let ear = Ear::of(a, b).unwrap();
            ear.end_break(&mut m, a, b, (a, b), b.duration_ms, super::super::DJ_DRIFT_LIMIT).then_some(m)
        };
        let play = |b: &TrackAnalysis, m: TransitionPlan| run(&a, b, m);
        assert!(play(&b, mix()).is_none(), "the beat is already there");
        b.head.as_mut().unwrap().parts[80..130].fill(120);
        let p = play(&b, mix()).unwrap();
        assert_eq!(p.in_start_ms + (p.out_fade_start_ms + p.out_fade_end_ms) / 2, 26_000);
        assert_eq!(p.out_start_ms, mix().out_start_ms);
        assert_eq!(p.bass_swap, mix().bass_swap);
        let mut long = mix();
        long.out_fade_start_ms = 16_000;
        let line = TrackAnalysis { vocal_end_ms: 56_500, ..a.clone() };
        let sung = run(&line, &b, long.clone()).unwrap();
        let riff = sung.in_eq.unwrap().mid.unwrap().window;
        assert!(riff.start_ms >= 16_000 && riff.end_ms > 16_500, "keep the riff under the last syllable: {riff:?}");
        assert_eq!(sung.in_fade_end_ms, sung.bass_swap.unwrap().at_ms);
        long.in_delay_ms = 9_900;
        assert!(play(&b, long).is_none(), "no room for the incoming fade");
        assert!(play(&TrackAnalysis { vocal_start_ms: 4_000, vocal_end_ms: 42_000, ..b.clone() }, mix()).is_none());
        assert!(play(&TrackAnalysis { intro_grid_to_ms: 23_000, ..b.clone() }, mix()).is_none());
        assert!(play(&TrackAnalysis { stability: 0.6, ..b.clone() }, mix()).is_none());
        assert!(play(&TrackAnalysis { head: end([120, 30, 34, 34], 0..0), ..b.clone() }, mix()).is_none(), "drumless throughout");
        let mut shifted = mix();
        shifted.in_key = Some(crate::types::KeyShift { semitones: 2.0, ramp_ms: 32_000 });
        assert!(play(&b, shifted.clone()).is_none(), "the pitch must recover before the next mix");
        let longer = TrackAnalysis { duration_ms: 180_000, silence_end_ms: 180_000, ..b.clone() };
        assert!(play(&longer, shifted).is_some());
        let mut lone = b.clone();
        for bar in &mut lone.intro_bars[14..] { bar.pulse = 0.0; }
        assert!(play(&lone, mix()).is_none(), "one loud hit is not a return");
        let mut uneven = b.clone();
        uneven.intro_bars[13].start_ms -= 800;
        assert!(play(&uneven, mix()).is_none(), "the return is off the grid");
        b.head.as_mut().unwrap().parts[3 * N + 10..][..6].fill(28);
        assert!(play(&b, mix()).is_none(), "a voice absent from the lyrics");
    }

    #[test]
    fn make_room_for_a_buried_hook_only_when_its_beat_can_carry_it() {
        let (a, b) = songs(end(FULL, 0..0), end([30, 30, 50, 50], 50..90));
        let mut m = mix();
        let ear = Ear::of(&a, &b).unwrap();
        assert!(ear.clear_lead(&mut m, &a, &b, a.duration_ms));
        assert_eq!(m.out_fade_start_ms, mix().out_fade_start_ms);
        let eq = m.out_eq.unwrap();
        assert_eq!(eq.mid.unwrap().window, crate::types::Window { start_ms: 10_000, end_ms: 10_500 });
        assert!(eq.mid.unwrap().db < eq.high.unwrap().db && eq.high.unwrap().db < 0.0 && eq.low.is_none());
        assert!(!ear.clear_lead(&mut m, &a, &b, a.duration_ms), "keep existing EQ");
        for parts in [FULL, [70, 30, 50, 50], [30, 30, 100, 100]] {
            let (_, b) = songs(None, end(parts, 50..90));
            assert!(!Ear::of(&a, &b).unwrap().clear_lead(&mut mix(), &a, &b, a.duration_ms), "{parts:?}");
        }
        let mut b = b;
        for part in b.head.as_mut().unwrap().parts.chunks_mut(N) {
            part[60..64].fill(200);
        }
        assert!(!Ear::of(&a, &b).unwrap().clear_lead(&mut mix(), &a, &b, a.duration_ms), "the opening riff leaves a rest");
    }

    #[test]
    fn a_sparse_hook_keeps_the_riff_through_the_bass_swap_but_makes_room_for_a_voice() {
        use crate::types::{FaderRide, Window};
        let (a, mut b) = songs(end(FULL, 0..0), end([36, 36, 50, 80], 0..0));
        let swap = Window { start_ms: 10_000, end_ms: 10_500 };
        let play = |b: &TrackAnalysis, db| {
            let mut m = mix();
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: swap, db });
            assert!(Ear::of(&a, b).unwrap().clear_lead(&mut m, &a, b, a.duration_ms));
            assert_eq!(m.bass_swap, mix().bass_swap);
            let eq = m.out_eq.unwrap();
            assert_eq!(eq.mid.unwrap().window, eq.high.unwrap().window);
            (eq.mid.unwrap().window, m.fader_ride.unwrap())
        };
        let (riff, lift) = play(&b, 4.0);
        assert!(riff.start_ms >= swap.end_ms && riff.end_ms - riff.start_ms >= 2_000);
        assert!(lift.window.start_ms >= swap.end_ms && lift.window.end_ms < riff.end_ms);
        assert!(lift.db > 0.0 && lift.db < 4.0);
        assert_eq!(play(&b, -4.0).1.window, swap, "a cut already brings the next deck up");
        let loud = TrackAnalysis { head: end([30, 30, 50, 80], 0..0), ..b.clone() };
        assert_eq!(play(&loud, 4.0).1.window, swap, "no extra gain on a loud beat");
        b.vocal_start_ms = 9_500;
        b.vocal_end_ms = 15_000;
        let (line, _) = play(&b, 1.0);
        assert!(line.start_ms < swap.start_ms && (swap.end_ms + 500..=swap.end_ms + 1_500).contains(&line.end_ms));
        b.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[3 * N + 48..][..3].fill(42);
        assert_eq!(play(&b, 1.0).0, line, "the recorded voice counts without timed lyrics");
    }

    #[test]
    fn a_quiet_vocal_pickup_gets_room_without_turning_up_the_next_kick() {
        use crate::types::{FaderRide, Window};
        let (a, mut b) = songs(end(FULL, 0..0), end([36, 36, 50, 50], 44..51));
        b.vocal_start_ms = 9_000;
        b.vocal_end_ms = 10_000;
        let swap = Window { start_ms: 10_000, end_ms: 10_500 };
        let play = |b: &TrackAnalysis| {
            let mut m = mix();
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: swap, db: 1.0 });
            assert!(Ear::of(&a, b).unwrap().clear_lead(&mut m, &a, b, a.duration_ms));
            assert_eq!(m.bass_swap, mix().bass_swap);
            m
        };
        assert!(play(&b).in_eq.is_none(), "full drums already under the pickup");
        for part in b.head.as_mut().unwrap().parts.chunks_mut(N).take(3) {
            part[44..52].fill(100);
        }
        let m = play(&b);
        let lift = m.fader_ride.unwrap();
        let lows = m.in_eq.unwrap().low.unwrap();
        assert_eq!((lows.window, lows.db), (lift.window, -lift.db));
        assert!(lift.db > 2.0 && lift.db <= 6.0 && lift.window.end_ms > swap.end_ms + 4_000);
        assert!(m.out_eq.unwrap().mid.unwrap().window.start_ms < b.vocal_start_ms);
        assert!(m.in_eq.unwrap().mid.is_none());
    }

    #[test]
    fn wait_for_the_answering_riff_but_ignore_one_isolated_stroke() {
        use crate::types::{FaderRide, Window};
        let (a, mut b) = songs(end(FULL, 0..0), end([36, 36, 50, 80], 0..0));
        let play = |b: &TrackAnalysis| {
            let mut m = mix();
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 10_000, end_ms: 10_500 }, db: 4.0 });
            assert!(Ear::of(&a, b).unwrap().clear_lead(&mut m, &a, b, a.duration_ms));
            (m.out_eq.unwrap().mid.unwrap().window, m.fader_ride.unwrap().window)
        };
        let drums = play(&b);
        b.head.as_mut().unwrap().parts[BAND * N + 75] = 28;
        assert_eq!(drums, play(&b));
        b.head.as_mut().unwrap().parts[BAND * N + 75..][..8].fill(28);
        let (eq, release) = play(&b);
        assert!(eq.start_ms > drums.0.start_ms && eq.start_ms < 15_000 && eq.end_ms > 15_000);
        assert_eq!(release.end_ms, 15_000);
    }

    #[test]
    fn make_room_for_a_hook_after_the_sustained_word_unless_a_new_voice_comes_in() {
        use crate::types::{VocalSpan, Window};
        let (mut a, mut b) = songs(end([30, 30, 34, 48], 245..270), end([30, 30, 46, 30], 0..0));
        a.vocal_end_ms = 54_000;
        a.vocals.push(VocalSpan { start_ms: 49_000, end_ms: 54_000 });
        let clear = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = mix();
            let ear = Ear::of(a, b).unwrap();
            assert!(ear.clear_lead(&mut m, a, b, a.duration_ms));
            assert_eq!(m.bass_swap, mix().bass_swap);
            assert_eq!(m.out_fade_start_ms, mix().out_fade_start_ms);
            let eq = m.out_eq.unwrap();
            assert_eq!(eq.mid.unwrap().window, eq.high.unwrap().window);
            eq.mid.unwrap().window
        };
        let swap = Window { start_ms: 10_000, end_ms: 10_500 };
        assert_eq!(clear(&a, &b), Window { start_ms: 13_500, end_ms: 14_500 });
        a.vocal_end_ms = 53_000;
        assert_eq!(clear(&a, &b), Window { start_ms: 12_500, end_ms: 13_500 }, "the band fades before the lyric ends");
        a.vocal_end_ms = 54_000;
        b.vocal_start_ms = 13_000;
        b.vocal_end_ms = 23_000;
        assert_eq!(clear(&a, &b), swap, "the next singer has the lead");
        b.vocal_start_ms = 20_000;
        b.head.as_mut().unwrap().parts[3 * N + 65..][..6].fill(48);
        assert_eq!(clear(&a, &b), swap, "the voice starts before its lyrics");
        b.head.as_mut().unwrap().parts[3 * N + 65..][..6].fill(32);
        assert!(!Ear::of(&a, &b).unwrap().clear_lead(&mut mix(), &a, &b, a.duration_ms), "the lead already cuts through");
        b.head.as_mut().unwrap().parts[3 * N..].fill(200);
        a.tail.as_mut().unwrap().parts[3 * N..].fill(200);
        assert_eq!(clear(&a, &b), swap, "the lyric timestamp covers a rest");
    }

    #[test]
    fn a_riff_waits_for_the_last_line_while_its_kick_takes_over() {
        use crate::automix::mixer::deck_gains;
        let (mut a, mut b) = songs(end(FULL, 230..280), end(FULL, 0..0));
        a.vocal_end_ms = 56_000;
        b.head.as_mut().unwrap().mids = vec![30; N];
        let mut m = mix();
        m.out_tail = Some(crate::types::Tail { db: -7.0, end_ms: 20_000 });
        m.out_fade_end_ms = 19_700;
        m.low_pass = Some(crate::types::Sweep { start_ms: 12_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 500.0 });
        let before = deck_gains(&m)(16_000.0);
        let ear = Ear::of(&a, &b).unwrap();
        assert!(ear.after_line(&mut m, &a, &b));
        let after = deck_gains(&m)(16_000.0);
        assert!(after.0 > before.0 && after.1 == before.1);
        assert_eq!(m.bass_swap, mix().bass_swap);
        assert_eq!(m.low_pass.unwrap().start_ms, m.out_fade_start_ms);
        let eq = m.in_eq.unwrap();
        let mid = eq.mid.unwrap();
        assert!(eq.low.is_none() && eq.high.is_none() && mid.db < 0.0);
        assert_eq!(mid.window, crate::types::Window { start_ms: 15_500, end_ms: 17_000 });
        assert!(!ear.after_line(&mut m, &a, &b), "preserve existing EQ");

        // A sweep tied to the old fade can end before the last
        // syllable. It should still move smoothly once the line ends.
        let mut early = mix();
        early.out_tail = m.out_tail;
        early.out_fade_end_ms = m.out_fade_end_ms;
        early.low_pass = Some(crate::types::Sweep { start_ms: 12_000, end_ms: 15_000, from_hz: 18_000.0, to_hz: 500.0 });
        assert!(ear.after_line(&mut early, &a, &b));
        let lp = early.low_pass.unwrap();
        assert_eq!(lp.start_ms, early.out_fade_start_ms);
        assert!(lp.end_ms - lp.start_ms >= 500 && lp.end_ms <= early.out_fade_end_ms);

        a.vocal_end_ms = 59_000;
        let mut late = mix();
        assert!(ear.after_line(&mut late, &a, &b));
        assert!(late.in_eq.unwrap().mid.unwrap().window.end_ms <= 17_400, "open in the recorded rest");
    }

    #[test]
    fn leave_a_drum_break_and_an_early_pickup_alone() {
        let (mut a, mut b) = songs(end(FULL, 230..280), end(FULL, 0..0));
        a.vocal_end_ms = 56_000;
        let waits = |b: &TrackAnalysis| Ear::of(&a, b).unwrap().after_line(&mut mix(), &a, b);
        assert!(!waits(&b), "no midrange measurements");
        b.head.as_mut().unwrap().mids = vec![30; N];
        assert!(waits(&b));
        b.vocal_start_ms = 16_400;
        b.vocal_end_ms = 45_000;
        assert!(!waits(&b), "a pickup during the release");
        b.vocal_start_ms = 24_000;
        b.head.as_mut().unwrap().parts = end(FULL, 16..22).unwrap().parts;
        assert!(!waits(&b), "earlier words under the opening fade");
        b.head.as_mut().unwrap().parts = end([30, 80, 80, 80], 0..0).unwrap().parts;
        assert!(!waits(&b), "drums alone");
        b.head.as_mut().unwrap().parts = end(FULL, 0..0).unwrap().parts;
        b.head.as_mut().unwrap().mids[..70].fill(90);
        assert!(!waits(&b), "one loud accent");
    }

    #[test]
    fn let_the_last_response_finish_before_a_recorded_fade_repeats() {
        let (mut a, mut b) = songs(end(FULL, 250..275), end([30, 30, 48, 80], 0..0));
        a.vocal_end_ms = 57_000;
        a.exit_ms = 60_000;
        let play = |b: &TrackAnalysis| {
            let mut m = TransitionPlan {
                out_start_ms: 30_000, duration_ms: 30_000, out_fade_start_ms: 21_000, out_fade_end_ms: 29_700,
                out_tail: Some(crate::types::Tail { db: -7.0, end_ms: 30_000 }), ..mix()
            };
            assert!(Ear::of(&a, b).unwrap().clear_lead(&mut m, &a, b, a.duration_ms));
            m
        };
        let m = play(&b);
        assert!(m.out_eq.is_none() && m.out_tail.is_none());
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (24_000, 28_000));
        b.vocal_start_ms = 22_000;
        b.vocal_end_ms = 40_000;
        assert!(play(&b).out_tail.is_some(), "leave space for a new singer");
    }

    #[test]
    fn let_a_sustained_chord_go_but_keep_the_last_word_and_the_skip_limit() {
        let (mut a, b) = songs(end([80, 60, 30, 80], 0..0), end([30, 30, 48, 80], 0..0));
        let ear = Ear::of(&a, &b).unwrap();
        let mut m = mix();
        assert!(ear.clear_lead(&mut m, &a, &b, a.duration_ms));
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (9_500, 13_500));
        assert!(m.out_eq.is_none());
        let mut early = TransitionPlan { out_start_ms: 30_000, ..mix() };
        assert!(ear.clear_lead(&mut early, &a, &b, a.duration_ms));
        assert_eq!(early.out_fade_end_ms, mix().out_fade_end_ms);
        a.vocal_end_ms = 49_800;
        let mut sung = mix();
        assert!(ear.clear_lead(&mut sung, &a, &b, a.duration_ms));
        assert_eq!(sung.out_fade_start_ms, mix().out_fade_start_ms);
        assert!(sung.out_eq.unwrap().mid.unwrap().db > early.out_eq.unwrap().mid.unwrap().db);
        let (mut a, _) = songs(end(FULL, 280..290), None);
        a.vocal_end_ms = 58_000;
        assert!(!Ear::of(&a, &b).unwrap().clear_lead(&mut mix(), &a, &b, a.duration_ms), "the singer comes back after two bars");
    }

    /// The ear and the player have to agree on how far a pad sinks. Both songs as sines at the levels the ear is told,
    /// through the real mixer, measured as [`Heard::dip_db`] is.
    #[test]
    fn a_pad_sinks_as_far_as_the_mixer_plays_it() {
        use crate::automix::mixer::Mixer;
        const RATE: usize = 8_000;
        const BLOCK: usize = RATE / 5;
        let block = |x: &[f32]| x.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / x.len() as f64;
        let level = |half_db: u8| (2.0 * super::super::edge_power(half_db)).sqrt();
        // The ending from the 40th second of its last minute, and 26 s of the next song, whose drums start at 20 s.
        for (ending, rest, pad) in [(44, 44, 64), (44, 64, 64), (44, 76, 64), (44, 60, 44), (50, 64, 40), (90, 90, 60)] {
            // One song's level, half dB under full scale, all of it in the band, by step.
            let old = |i: usize| match i { 0..200 => 30, 245..257 => rest, _ => ending };
            let new = |i: usize| if i < 100 { pad } else { 30 };
            let edge = |level: &dyn Fn(usize) -> u8| Edge { parts: (0..4 * N).map(|k| if k / N == BAND { level(k % N) } else { 200 }).collect(), ..Edge::default() };
            let mut m = super::super::blank(TransitionKind::BeatlessBlend, 40_000, 0, 20_000, String::new());
            (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (12_000, 12_000, 19_000);
            let (a, b) = songs(Some(edge(&old)), Some(edge(&new)));
            let ear = Ear::of(&a, &b).unwrap().hear(&m).dip_db;
            let song = |level_at: &dyn Fn(usize) -> u8, tone: f64, from: usize, n: usize| -> Vec<f32> {
                (0..n).map(|i| (level(level_at(from + i / BLOCK)) * (std::f64::consts::TAU * tone * i as f64 / RATE as f64).sin()) as f32).collect()
            };
            let mut played = song(&old, 440.0, 170, 30 * BLOCK);
            let mut mixed = song(&old, 440.0, 200, 100 * BLOCK);
            let mut mixer = Mixer::new(RATE as u32, 1);
            mixer.configure(&m);
            mixer.process(&mut mixed, &song(&new, 620.0, 0, 100 * BLOCK));
            played.extend(mixed);
            played.extend(song(&new, 620.0, 100, 30 * BLOCK));
            let power: Vec<f64> = played.chunks(BLOCK).map(block).collect();
            // From 6 s before the mix, the loudest fifth against the quietest second.
            let mut top = power.clone();
            top.sort_unstable_by(f64::total_cmp);
            let least = power[15..(30 + 95 + 20).min(power.len())].windows(5).map(|w| w.iter().sum::<f64>() / 5.0).fold(f64::INFINITY, f64::min);
            let real = 10.0 * (least / top[top.len() * 4 / 5]).log10();
            // The ear reads a level over three steps, which softens the first second of a rest.
            assert!((ear - real).abs() < 0.8, "ending {ending}, rest {rest}, pad {pad}: the ear says {ear:.2} dB, the mixer {real:.2}");
        }
    }

    /// What the ear takes off a pad and the ending over it: nothing where one of them is silent, the faders' own 3 dB
    /// where they are alike or neither is there to weigh, and never more or less than that.
    #[test]
    fn a_pad_is_held_by_what_was_measured_of_both_songs() {
        let mut m = super::super::blank(TransitionKind::BeatlessBlend, 40_000, 0, 20_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (8_000, 12_000, 19_000);
        let held = |old: [u8; 4], new: [u8; 4], at: f64| {
            let (a, b) = songs(end(old, 0..N), end(new, 0..N));
            let ear = Ear::of(&a, &b).unwrap();
            let places = |t: f64| (40_000.0 + t, t);
            let db = |t: f64| 20.0 * ear.hold(&m, places, 1.0)(t).log10();
            assert!((-1_000..21_000).step_by(100).all(|t| (-3.02..=0.0).contains(&db(t as f64))));
            assert_eq!([db(-1.0), db(0.0), db(19_000.0), db(20_000.0)], [0.0; 4], "whole before, after and at both ends");
            db(at)
        };
        const SILENT: [u8; 4] = [255; 4];
        let quieter = FULL.map(|x| x + 20);
        for (old, new, want) in [(FULL, FULL, -3.01), (FULL, SILENT, 0.0), (SILENT, FULL, 0.0), (SILENT, SILENT, -3.01), (FULL, quieter, -0.41), (quieter, FULL, -0.41)] {
            let got = held(old, new, 10_000.0);
            assert!((got - want).abs() < 0.02, "{old:?} and {new:?}: {got:.2} dB, not {want}");
        }
        // Only this kind of blend. A mix with the bass changing hands is heard as it was.
        assert!(!mixer::balance_pad(&mix()));
    }

    fn hear(old: Option<Edge>, new: Option<Edge>, m: &TransitionPlan) -> Heard {
        let (a, b) = songs(old, new);
        Ear::of(&a, &b).expect("both were listened to").hear(m)
    }

    /// The bass changes hands 35 s into a mix: both sing at its start, long before that.
    #[test]
    fn two_singers_early_in_a_long_mix_are_heard() {
        let mut m = super::super::blank(TransitionKind::BeatMatched, 15_000, 0, 45_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (1_000, 37_000, 45_000);
        m.bass_swap = Some(BassSwap { at_ms: 35_000, len_ms: 500, cut_hz: 180.0 });
        let h = hear(end(FULL, 0..120), end(FULL, 15..45), &m);
        assert!(h.voices_s > 5.0 && h.clash_ms.is_some_and(|(first, last)| first < 4_000 && (8_000..10_000).contains(&last)), "{h:?}");
        assert_eq!(hear(end(FULL, 0..80), end(FULL, 60..80), &m).voices_s, 0.0);
    }

    #[test]
    fn repeating_the_pickup_needs_to_make_room_for_the_first_line() {
        let (mut a, mut b) = songs(end(FULL, 0..0), end(FULL, 30..40));
        b.bpm = 120.0;
        (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 45_000);
        let mut m = mix();
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);

        // Two more trips around the pickup carry the sixth second
        // of the new song to the tenth second of the mix.
        m.in_loop = Some(InLoop { ms: 2_000, repeats: 2 });
        assert_eq!(first_line_cost(&m, &a, &b), 1.0);
        m.bass_swap.as_mut().unwrap().at_ms = 8_500;
        assert_eq!(first_line_cost(&m, &a, &b), 0.5);
        m.bass_swap.as_mut().unwrap().at_ms = 7_500;
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);
        m.bass_swap = mix().bass_swap;
        a.tail = with(a.tail, BAND, 245..255, 200);
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);
    }

    #[test]
    fn holding_back_a_singers_first_beat_needs_a_measured_phrase() {
        let (a, mut b) = songs(None, end(FULL, 30..40));
        b.bpm = 120.0;
        (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 45_000);
        let mut m = mix();
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 5_500, at_ms: 6_600, db: -60.0 });
        assert_eq!(first_line_cost(&m, &a, &b), 1.0);
        m.in_loop = Some(InLoop { ms: 2_000, repeats: 2 });
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);
        m.held_back.as_mut().unwrap().at_ms = 10_400;
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);
        m.held_back.as_mut().unwrap().at_ms = 10_600;
        assert_eq!(first_line_cost(&m, &a, &b), 1.0);
        b.head = end(FULL, 30..32);
        assert_eq!(first_line_cost(&m, &a, &b), 0.0);
    }

    #[test]
    fn a_repeated_pickup_is_heard_again_at_the_tempo_of_its_first_pass() {
        let mut m = mix();
        m.in_delay_ms = 400;
        m.in_fade_start_ms = 400;
        m.in_fade_end_ms = 800;
        m.tempo_ratio = 1.05;
        m.in_loop = Some(crate::types::InLoop { ms: 2_000, repeats: 2 });
        for t in [2_400.0, 4_400.0] {
            assert_eq!(m.in_sample_ms(t), 0.0);
            assert_eq!(m.in_sample_ms(t + 700.0), m.in_played_ms(1_100.0));
            assert!((m.in_song_ms(t + 700.0) - 2_100.0).abs() < 0.01);
        }
        assert!((m.in_sample_ms(6_400.0) - 2_100.0).abs() < 0.01);
        // The old singer is there only on the last pass of the pickup.
        // Its first line plays three times. Its next line must wait.
        let old = end(FULL, 224..230);
        let h = hear(old.clone(), end(FULL, 2..9), &m);
        assert!(h.voices_s >= 1.0, "{h:?}");
        assert_eq!(hear(old, end(FULL, 10..20), &m).voices_s, 0.0);
    }

    #[test]
    fn a_pickup_only_repeats_a_tune_audible_on_both_passes() {
        let mut m = mix();
        m.in_loop = Some(InLoop { ms: 3_720, repeats: 1 });
        m.in_delay_ms = 480;
        m.in_fade_start_ms = 480;
        m.in_fade_end_ms = 580;
        let tune = |p: &TransitionPlan| hear(end(FULL, 0..0), end([80, 80, 30, 80], 0..0), p).repeated_s;
        assert!((tune(&m) - 3.72).abs() < 0.01);
        assert_eq!(hear(end(FULL, 0..0), end([30, 30, 80, 80], 0..0), &m).repeated_s, 0.0);
        assert_eq!(hear(end(FULL, 0..0), end([100, 100, 88, 100], 0..0), &m).repeated_s, 0.0);
        m.in_fade_start_ms = 4_200;
        m.in_fade_end_ms = 4_300;
        assert_eq!(tune(&m), 0.0, "the first pass was behind a closed fader");
        m.in_loop.as_mut().unwrap().repeats = 2;
        assert!((tune(&m) - 3.72).abs() < 0.01);
    }

    #[test]
    fn a_singer_returning_after_the_swap_window_still_needs_space() {
        let mut m = super::super::blank(TransitionKind::BeatMatched, 20_000, 0, 40_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (2_000, 32_000, 40_000);
        m.bass_swap = Some(BassSwap { at_ms: 8_000, len_ms: 200, cut_hz: 180.0 });
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 24_000, db: -60.0 });
        let old = end(FULL, 100..250);
        let h = hear(old.clone(), end(FULL, 50..N), &m);
        assert!(h.voices_s >= 6.0 && h.clash_ms.is_some_and(|(first, last)| first >= 24_000 && last >= 29_900), "{h:?}");
        m.held_back.as_mut().unwrap().at_ms = 31_000;
        assert_eq!(hear(old, end(FULL, 50..N), &m).voices_s, 0.0);
    }

    #[test]
    fn a_clean_mix_has_no_faults_and_songs_nobody_listened_to_no_ear() {
        let h = hear(end(FULL, 0..200), end(FULL, 60..N), &mix());
        assert!(h.voices_s < 0.3 && h.no_bass_s == 0.0 && h.dip_db > -4.0 && h.holes_s == 0.0 && h.cut_s == 0.0, "{h:?}");
        assert!((h.cost() - MOMENT_WORTH * (MOMENT_BEST - h.moment)).abs() < 1e-9, "all it could do better is change over at a better moment: {h:?}");
        assert!(h.blend_s > 6.0, "{h:?}");
        let (a, b) = songs(end(FULL, 0..N), Some(Edge::default()));
        assert!(Ear::of(&a, &b).is_none());
    }

    /// A loud next song is turned down for the old one ([`TransitionPlan::in_gain_db`]), once; and past the minute that was
    /// measured of it the song goes on.
    #[test]
    fn a_louder_next_song_and_one_met_late_are_heard_as_they_are_played() {
        let (a, mut b) = songs(end(FULL, 0..N), end([18, 18, 22, 22], 0..N));
        b.lufs = -8.0;
        let mut m = mix();
        m.in_gain_db = a.lufs - b.lufs;
        let same = hear(end(FULL, 0..N), end(FULL, 0..N), &mix());
        let ear = Ear::of(&a, &b).unwrap();
        assert!((ear.hear(&m).voices_s - same.voices_s).abs() < 0.5, "{:?} {same:?}", ear.hear(&m));
        let (at, runs) = ((50_000.0, 50_000.0), (16_000.0, 8_000.0));
        assert!(ear.guess(at, runs, 1.0).dip_db < -30.0, "a song of a minute is over by then");
        b.duration_ms = 240_000;
        let long = Ear::of(&a, &b).unwrap().guess(at, runs, 1.0);
        assert!(long.dip_db > -4.0, "{long:?}");
    }

    #[test]
    fn two_singers_are_a_fault_until_one_of_them_waits() {
        let (old, new) = (end(FULL, 0..250), end(FULL, 0..N));
        let mut m = mix();
        let both = hear(old.clone(), new.clone(), &m);
        assert!(both.voices_s > 5.0, "{both:?}");
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 10_000, db: -60.0 });
        let waits = hear(old, new, &m);
        assert!(waits.voices_s < 1.0 && waits.cost() < both.cost(), "{waits:?}");
        assert_eq!(waits.holes_s, 0.0, "its band goes on without them");
        // A verse that is little but its voice leaves nothing.
        let bare = hear(end(FULL, 0..250), end([90, 90, 90, 30], 0..N), &m);
        assert!(bare.holes_s > 5.0, "{bare:?}");
    }

    #[test]
    fn a_removed_singer_cannot_fill_a_gap_between_decks() {
        let voice = || end([180, 180, 180, 30], 0..N);
        let (a, b) = songs(voice(), voice());
        let ear = Ear::of(&a, &b).unwrap();
        let mut m = mix();
        assert!(ear.hole(&m) < 0.1);
        m.out_unsung_from_ms = Some(m.out_start_ms);
        assert!(ear.hole(&m) > 1.0, "the new voice is still fading in");
        m.out_unsung_from_ms = None;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: m.duration_ms, db: -60.0 });
        assert!(ear.hole(&m) > 1.0, "the old voice fades before the new one arrives");
        m.held_back.as_mut().unwrap().at_ms = m.out_fade_start_ms;
        assert!(ear.hole(&m) < 0.1, "the old singer covers the whole wait");
    }

    /// `edge` with one part at another level over some of its steps.
    fn with(edge: Option<Edge>, part: usize, at: std::ops::Range<usize>, level: u8) -> Option<Edge> {
        edge.map(|mut e| {
            e.parts[part * N..(part + 1) * N][at].fill(level);
            e
        })
    }

    #[test]
    fn shuffle_hears_the_players_gain_once() {
        let (a, mut b) = songs(end(FULL, 0..N), end([18, 18, 22, 22], 0..N));
        b.lufs = -8.0;
        let ear = Ear::of(&a, &b).unwrap();
        let same = Ear::of(&a, &TrackAnalysis { lufs: a.lufs, head: end(FULL, 0..N), ..b.clone() }).unwrap();
        let score = |m: &TransitionPlan, b: &TrackAnalysis, matched| super::super::liking(m, &a, b, false, matched).0;
        let mut m = mix();
        let reference = same.for_shuffle(&m, false);
        assert!((ear.for_shuffle(&m, true).moment - reference.moment).abs() < 0.001);
        assert!((score(&m, &b, false) - score(&m, &b, true)).abs() > 0.01);
        m.in_gain_db = a.lufs - b.lufs;
        let with_trim = ear.for_shuffle(&m, false);
        assert!((with_trim.moment - ear.hear(&m).moment).abs() < 0.001);
        assert!((score(&m, &b, true) - score(&m, &b, false)).abs() > 0.01);
    }

    #[test]
    fn one_loud_hit_does_not_make_a_landing() {
        let drive = |old, new| {
            let (a, b) = songs(old, new);
            Ear::of(&a, &b).unwrap().for_shuffle(&mix(), false).drive
        };
        let measure = |new| drive(end(FULL, 0..0), new);
        let groove = measure(end(FULL, 0..0));
        let one = measure(with(end([30, 180, 34, 34], 0..0), BASS, 52..53, 8));
        assert!(groove > 0.7 && one < 0.25, "{groove} {one}");
        assert!(measure(end([160; 4], 0..0)) < 0.01);
        assert_eq!(drive(end([160; 4], 0..0), end([160; 4], 0..0)), 0.0);
    }

    #[test]
    fn changing_over_on_the_drums_is_the_better_moment() {
        let busy = hear(end(FULL, 0..N), end(FULL, 0..0), &mix());
        let drums = hear(with(end(FULL, 0..200), BAND, 220..N, 90), end(FULL, 0..0), &mix());
        assert!(drums.moment > busy.moment + 1.0 && drums.cost() < busy.cost(), "{drums:?} {busy:?}");
        let no_beat = hear(with(end(FULL, 0..200), BAND, 220..N, 90), end([120, 30, 34, 34], 0..0), &mix());
        assert!(no_beat.moment < drums.moment - 0.5, "the next song's beat is what one changes over to: {no_beat:?}");
    }

    #[test]
    fn carry_the_old_band_through_the_change_then_clear_the_new_one() {
        let score = |start, end_ms| {
            let mut m = mix();
            (m.out_fade_start_ms, m.out_fade_end_ms) = (start, end_ms);
            hear(end(FULL, 0..0), end(FULL, 0..0), &m).moment
        };
        let cut = score(10_000, 10_500);
        let handoff = score(12_000, 16_000);
        let crowded = score(19_000, 20_000);
        assert!(handoff > cut && handoff > crowded, "{cut} {handoff} {crowded}");
    }

    #[test]
    fn a_loud_drop_does_not_make_the_steady_build_before_it_a_lull() {
        let mut m = mix();
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (10_000, 10_000, 11_000);
        let build = end([52, 52, 56, 56], 0..0);
        let drop = hear(build, end(FULL, 0..0), &m);
        assert!(drop.lull_s <= LULL_FREE_S, "{drop:?}");
    }

    #[test]
    fn a_quiet_copy_of_the_band_after_the_last_word_is_not_a_second_singer() {
        let (mut a, mut b) = songs(end([32, 32, 26, 42], 0..N), end([90, 90, 40, 32], 0..N));
        a.vocal_end_ms = 35_000;
        a.outro_bars = (0..30).map(|i| crate::types::BarProfile { start_ms: i * 2_000, ..Default::default() }).collect();
        b.vocal_end_ms = 50_000;
        let hear = |a: &TrackAnalysis| Ear::of(a, &b).unwrap().hear(&mix()).voices_s;
        assert_eq!(hear(&a), 0.0);
        a.outro_bars.iter_mut().for_each(|bar| bar.voice = 0.8);
        assert!(hear(&a) > 3.0, "backing vocals still audible");
        a.outro_bars.iter_mut().for_each(|bar| bar.voice = 0.0);
        a.tail = end([32, 32, 26, 28], 0..N);
        assert!(hear(&a) > 3.0, "a loud singer overrides the annotation");
    }

    #[test]
    fn a_next_song_that_leaves_the_floor_down_is_heard() {
        let mut m = mix();
        (m.out_fade_start_ms, m.out_fade_end_ms) = (9_000, 11_000);
        let falls = hear(end(FULL, 0..0), end([50, 50, 54, 54], 0..0), &m);
        assert!(falls.falls_db > 6.0 && falls.dip_db < -DIP_FREE_DB, "{falls:?}");
        assert_eq!(hear(end([50, 50, 54, 54], 0..0), end(FULL, 0..0), &m).falls_db, 0.0, "coming up is no fault");
    }

    #[test]
    fn a_pause_after_the_first_word_is_different_from_a_gap_before_it() {
        let mut m = mix();
        m.bass_swap = None;
        m.in_fade_end_ms = 20;
        m.out_fade_start_ms = 0;
        m.out_fade_end_ms = 100;
        let score = |rest| {
            let solo = with(end([180, 180, 180, 30], 0..N), VOICE, rest, 180);
            let (a, b) = songs(end(FULL, 0..0), solo);
            let ear = Ear::of(&a, &b).unwrap();
            (ear.hole_at_entry(&m), ear.hole(&m))
        };
        let (entry, whole) = score(10..20);
        assert!(entry < 0.1 && whole > 8.0, "{entry} {whole}");
        assert!(score(0..10).0 > 8.0);
    }

    #[test]
    fn a_sustained_room_bridges_only_the_pause_after_the_send() {
        use crate::types::{Reverb, Window};
        let (a, b) = songs(end(FULL, 0..0), end(FULL, 0..0));
        let ear = Ear::of(&a, &b).unwrap();
        let mut m = mix();
        m.bass_swap = None;
        (m.out_fade_start_ms, m.out_fade_end_ms) = (2_000, 2_100);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (4_000, 4_100);
        let pause = |freeze_ms, fill_break| {
            let mut p = m.clone();
            p.reverb = Some(Reverb {
                send: Window { start_ms: 500, end_ms: 2_000 }, decay_s: 2.0, wet_db: -4.0, low_cut_hz: 370.0,
                phrase_db: None, landing_db: None, freeze_ms, fill_break,
            });
            ear.hole(&p)
        };
        let plain = pause(0, false);
        assert!(pause(2_000, false) < pause(500, false) && pause(500, false) < plain);
        assert_eq!(pause(2_000, true), plain, "a break fill never freezes the room");
    }

    /// The old song's last bars gone quiet and a next one that opens as quietly.
    #[test]
    fn a_long_lull_is_heard_and_a_breath_before_the_drop_is_none() {
        // Steps of 200 ms: the bass changes hands at the old song's 250th and the next one's 50th.
        let down = |edge: Option<Edge>, at: std::ops::Range<usize>| (0..4).fold(edge, |e, k| with(e, k, at.clone(), 70));
        let lull = |quiet_from: usize, up_at: usize| hear(down(end(FULL, 0..0), quiet_from..N), down(end(FULL, 0..0), 0..up_at), &mix());
        let (long, breath) = (lull(230, 90), lull(240, 50));
        assert!(long.lull_s > 8.0 && breath.lull_s <= LULL_FREE_S && long.cost() > breath.cost() + 5.0, "{long:?} {breath:?}");
    }

    /// Below the band, but plainly there.
    #[test]
    fn a_soft_last_line_is_missed_and_a_murmur_is_not() {
        let line = |level: u8| hear(end([30, 30, 34, level], 0..N), end(FULL, 0..0), &mix()).cut_s;
        assert!(line(44) > 3.0 && line(75) == 0.0, "{} {}", line(44), line(75));
    }

    #[test]
    fn a_line_cut_off_a_lost_bass_and_a_sinking_mix_are_heard() {
        let cut = hear(end(FULL, 0..N), end(FULL, 0..0), &mix());
        assert!(cut.cut_s > 3.0, "sung to the end of the fade and past it: {cut:?}");
        let no_bass = hear(end(FULL, 0..0), end([30, 200, 34, 34], 0..0), &mix());
        assert!(no_bass.no_bass_s > 6.0, "{no_bass:?}");
        let sinks = hear(end(FULL, 0..0), end([80, 80, 84, 84], 0..0), &mix());
        assert!(sinks.dip_db < -15.0, "{sinks:?}");
    }
}
