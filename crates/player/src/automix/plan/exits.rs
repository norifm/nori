//! Where the outgoing song can be left: at its end, a gap or a stop, or a phrase sooner.
use super::*;

pub(super) fn music_end(a: &TrackAnalysis, duration: i64) -> i64 {
    if a.silence_end_ms > a.silence_start_ms && a.silence_end_ms <= duration {
        a.silence_end_ms
    } else {
        duration
    }
}

/// A short hidden recording already consumes part of the skip budget.
/// Only trust a marked exit that agrees with the gap and the last word.
pub(super) fn hidden_track(a: &TrackAnalysis, duration: i64) -> Option<(f64, f64)> {
    if a.gap_ms <= 0 || a.exit_ms != a.gap_ms || a.vocal_end_ms > a.gap_ms { return None; }
    let ending = Ending::of(a, duration);
    ending.gap.filter(|&(start, end)| end - start >= super::super::LONG_GAP_MS as f64 && ending.leave(0.0) == start)
}

/// The end of the outgoing song: where its music ends, a long silence inside it, and where a mix may leave.
/// Skipped silence costs nothing against `MAX_SKIP_MS`.
#[derive(Clone, Copy, Debug)]
pub(in crate::automix) struct Ending {
    /// End of the last audible music, ms.
    pub music_end: f64,
    /// The long silence inside the music, when there is one.
    pub gap: Option<(f64, f64)>,
    /// Where to leave: a closing breakdown or the gap before a hidden track; else `music_end`.
    pub exit: f64,
    /// `exit` starts a closing breakdown (music, not a gap).
    pub breakdown: bool,
    /// `exit` is the last word of a line sung into the breakdown, not where the song's music breaks off: no stop.
    pub sung_into: bool,
    /// Where its music stops cold.
    pub stop: Option<f64>,
}

impl Ending {
    pub fn of(a: &TrackAnalysis, duration: i64) -> Ending {
        let music_end = music_end(a, duration) as f64;
        let gap = (a.gap_ms > a.silence_start_ms && a.gap_end_ms > a.gap_ms && a.gap_end_ms as f64 <= music_end)
            .then_some((a.gap_ms as f64, a.gap_end_ms as f64));
        // A drum stop can leave a final word exposed in the ring-out.
        let stop = (a.stop_ms > a.silence_start_ms && a.stop_ms as f64 <= music_end && (a.vocals.is_empty() || a.vocal_end_ms <= a.stop_ms))
            .then_some(a.stop_ms as f64);
        let mut e = Ending { music_end, gap, exit: music_end, breakdown: false, sung_into: false, stop };
        // Without a closing breakdown or a hidden track, a cold stop is where to leave, its ring-out the breakdown.
        let exit = if a.exit_ms > a.silence_start_ms { a.exit_ms as f64 } else { stop.unwrap_or(0.0) };
        // A closing breakdown the song sings a last line into (up to two bars) is left after its last word, not over
        // it; singing found all through it is the breakdown itself. After a cold stop, nothing is sung: what reads as
        // a voice there is its ring.
        let sung = a.vocal_end_ms as f64 - exit;
        let sung_into = a.exit_ms > a.silence_start_ms && a.vocal_end_ms > 0 && sung > 0.0
            && (sung <= SUNG_INTO_EXIT_BARS * bar_ms(a) || !a.vocals.is_empty());
        let x = if sung_into { a.vocal_end_ms as f64 } else { exit };
        if exit > a.silence_start_ms as f64 && x < music_end {
            (e.exit, e.sung_into) = (x, sung_into);
            e.breakdown = gap.is_none_or(|(g0, _)| (g0 - x).abs() > 1.0);
        }
        e
    }

    /// The ring-out after the song's stop, ms: a closing breakdown short enough to be its last hit or chord dying away.
    pub fn ring_out(&self) -> Option<f64> {
        let ring = self.music_end - self.exit;
        (self.breakdown && !self.sung_into && ring <= RING_OUT_MS).then_some(ring)
    }

    /// Music (not silence) after `heard_end`, ms.
    pub fn skipped(&self, heard_end: f64) -> f64 {
        let total = (self.music_end - heard_end).max(0.0);
        let silent = self.gap.map_or(0.0, |(g0, g1)| (g1 - g0.max(heard_end)).max(0.0));
        (total - silent).max(0.0)
    }

    /// The exit when the music after it fits the cap plus `slack` (a mix tail heard after the swap), else the
    /// end of the music.
    pub fn leave(&self, slack: f64) -> f64 {
        if self.skipped(self.exit) <= MAX_SKIP_MS as f64 + slack {
            self.exit
        } else {
            self.music_end
        }
    }

    /// Silence (the gap, or after the music) inside `[t0, t1)`, ms.
    pub fn silence(&self, t0: f64, t1: f64) -> f64 {
        let over = |a: f64, b: f64| (t1.min(b) - t0.max(a)).max(0.0);
        self.gap.map_or(0.0, |(g0, g1)| over(g0, g1)) + over(self.music_end, f64::MAX)
    }

    /// The closing breakdown inside `[t0, t1)`, ms.
    pub fn coda(&self, t0: f64, t1: f64) -> f64 {
        if !self.breakdown {
            return 0.0;
        }
        let end = self.gap.map_or(self.music_end, |(g0, _)| if g0 > self.exit { g0 } else { self.music_end });
        (t1.min(end) - t0.max(self.exit)).max(0.0)
    }
}

/// Bars of a closing breakdown a last line may run into.
pub(super) const SUNG_INTO_EXIT_BARS: f64 = 2.0;

/// The longest closing breakdown that is a song's stop ringing out rather than a coda, ms.
pub(super) const RING_OUT_MS: f64 = 6_000.0;

/// A song that stops cold ends on its stop when the pair cannot blend: the next song starts there at once, under the
/// ring-out, rather than over a fade of the bars before it.
pub(super) fn on_its_stop(a: &TrackAnalysis, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, why_not: &str) -> Option<TransitionPlan> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let ending = Ending::of(a, out_dur);
    let ring = ending.ring_out()?;
    let dur = (ring.round() as i64).min(max_len);
    if dur < MIN_FADE_MS {
        return None;
    }
    let in_start = moves::music_start(b, in_dur);
    let mut p = blank(TransitionKind::MixRampFade, ending.exit.round() as i64, in_start, dur, String::new());
    p.in_fade_end_ms = MIN_FADE_MS;
    p.in_gain_db = loudness_trim(Some(a), b, s);
    let tail = if why_not.is_empty() { String::new() } else { format!(" ({why_not})") };
    p.reason = format!("on its stop, the next song under the ring-out{tail}");
    Some(p)
}

/// Where `p`'s fade of the outgoing song ends: in the mix, and in the song, ms.
pub(super) fn faded_out(p: &TransitionPlan) -> (i64, f64) {
    let dur = p.duration_ms;
    let end = if p.out_fade_start_ms < 0 || p.out_fade_end_ms < p.out_fade_start_ms { dur } else { p.out_fade_end_ms.min(dur) };
    (end, p.out_start_ms as f64 + p.out_heard_ms(end as f64))
}

/// How the outgoing song lets go of its ending. A fade it stops cold under ends on the stop: a stop heard under the
/// next song is a cut. Then, for DJ, it plays out its ending under the incoming one ([`TransitionPlan::out_tail`]),
/// as a DJ leaves it on low: where a mix lets it go before its music ends, its fade ends at [`TAIL_DB`] and it plays
/// on, drawn down to nothing, to the end of its music (of the music before a hidden track, where it turns quiet or
/// stops, and for two locked grooves no further than where it slows), [`TAIL_MAX_MS`] at most and within the longest
/// mix. Not where it stops before then anyway: after a brake, under a loop of its bars, or where an echo or a reverb
/// rings on for it. Nor, unlocked, where it would set its groove against the incoming one's (`b`) for more than
/// [`TAIL_GROOVES_S`]: an opening held back is no louder than an ending left on low. Nor where the incoming song,
/// in a matched key until the mix ends, could then not glide back to its own in time.
pub(super) fn play_out(p: &mut TransitionPlan, a: &TrackAnalysis, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings) {
    // A loop round to the mix's end leaves nothing of the song to play out; one released goes on to it.
    if p.brake.is_some() || p.roll.is_some_and(|r| !r.incoming) || p.out_loop.is_some_and(|l| l.rounds.is_none()) || p.duration_ms <= 0 {
        return;
    }
    let ending = Ending::of(a, room.out_dur);
    let stop = ending.stop.map(|t| outro_in_mix(p, t));
    if let Some(at) = stop.filter(|&at| (0..at).contains(&p.out_fade_start_ms) && at < p.out_fade_end_ms) {
        // The last hit can fall away just before the singer releases a word.
        // If the music is still up, allow the existing fade to cover that release.
        // A held syllable can continue into the ring-out. Limit the
        // allowance to one short fade even if the estimate runs long.
        let near_word = a.vocals.is_empty() && a.vocal_end_ms > 0
            && (a.stop_ms - MIN_FADE_MS..=a.stop_ms + bar_ms(a) as i64).contains(&a.vocal_end_ms);
        let release = if near_word && a.mixramp_end_ms > a.stop_ms { MIN_FADE_MS } else { 0 };
        p.out_fade_end_ms = p.out_fade_end_ms.min(at + release);
    }
    if !profile(s.style).play_out || (p.echo.is_some() && !p.kind.beat_matched()) || p.reverb.is_some() {
        return;
    }
    let (fade_end, gone) = faded_out(p);
    if ending.stop.is_some_and(|t| t <= gone + 1.0) {
        return;
    }
    let mut end = ending.gap.map_or(ending.music_end, |(g0, _)| if g0 >= gone { g0 } else { ending.music_end });
    if a.mixramp_end_ms as f64 > gone {
        end = end.min(a.mixramp_end_ms as f64);
    }
    end = ending.stop.map_or(end, |t| t.min(end));
    if p.kind.beat_matched() {
        end = room.slows.filter(|&t| t > gone && t < ending.exit).map_or(end, |t| t.min(end));
    }
    let heard = outro_in_mix(p, end);
    let tail_end = heard.min(fade_end + TAIL_MAX_MS).min(room.max_len);
    if tail_end - fade_end < TAIL_MIN_MS {
        return;
    }
    let mut tailed = p.clone();
    tailed.out_fade_end_ms = fade_end;
    tailed.out_tail = Some(Tail { db: TAIL_DB, end_ms: tail_end });
    tailed.lengthen(tail_end);
    if let Some(b) = b.filter(|_| !p.kind.beat_matched()) {
        if moves::grooves_together(&tailed, a, b) - moves::grooves_together(p, a, b) > TAIL_GROOVES_S {
            return;
        }
        // A song in a matched key stays in it to the end of the mix: not past where it can still glide back in time.
        if p.in_key.is_some_and(|k| key_returns(&tailed, f64::from(k.semitones), b, room.in_dur, s.style).is_none()) {
            return;
        }
    }
    tailed.reason += ", its ending played out under the next song";
    *p = tailed;
}

/// Seconds of two grooves heard together an ending played out may add ([`moves::grooves_together`]).
pub(super) const TAIL_GROOVES_S: f64 = 1.0;

/// The level an outgoing song's ending plays out at under the incoming one, against its own, dB: heard, not
/// competing.
pub(super) const TAIL_DB: f32 = -12.0;
/// The longest and shortest ending played out, ms.
pub(super) const TAIL_MAX_MS: i64 = 16_000;
pub(super) const TAIL_MIN_MS: i64 = 1_000;

/// The song made to end where one of its last phrases does, that place, ms, and what it costs to leave it there: a DJ whose next song
/// finds nothing to go on in the last bars is out a phrase before them, between two lines and off a full bar. `sung`: also
/// where the next line begins under the next song.
pub(super) fn left_sooner(a: &TrackAnalysis, duration: i64, sung: bool) -> Vec<(TrackAnalysis, i64, f64)> {
    if !grid_ok(a) {
        return Vec::new();
    }
    let (end, bar) = (music_end(a, duration), bar_ms(a));
    let bars = &a.outro_bars;
    let starts = phrase::starts(bars, false);
    // A long phrase has a line in its middle.
    let halves = starts.windows(2).filter(|w| w[1] - w[0] >= LONG_PHRASE).map(|w| w[0] + LONG_PHRASE / 2);
    starts.iter().copied().chain(halves).filter_map(|i| {
        let at = bars[i].start_ms;
        let sooner = end - at;
        if i < FULL_BARS || !(SOONER_MS.0..=SOONER_MS.1).contains(&sooner) {
            return None;
        }
        // The bars after it are the old song's under the next one: nobody is to sing there, or a line is cut off.
        let sings = if sung { None } else if a.vocals.is_empty() { bars[i..].iter().find(|x| x.voice >= SOONER_VOICE).map(|x| x.start_ms) } else { a.vocals.iter().find(|v| v.end_ms > at + 50).map(|v| v.start_ms) };
        let stays = sings.map_or(SOONER_STAYS_MS, |t| (t - at).min(SOONER_STAYS_MS));
        if (stays as f64) < SOONER_CLEAR_BARS * bar - 50.0 || level_from(bars, at as f64 - FULL_BARS as f64 * bar, bar)? < -SOONER_FULL_DB {
            return None;
        }
        let sung_to = bars[..i].iter().rposition(|x| x.voice >= SOONER_VOICE).map_or(at, |j| bars[j + 1].start_ms);
        let mut x = a.clone();
        x.silence_end_ms = at + stays;
        x.mixramp_end_ms = x.mixramp_end_ms.min(at);
        (x.stop_ms, x.exit_ms, x.gap_ms, x.gap_end_ms) = (0, 0, 0, 0);
        x.vocals.retain(|v| v.start_ms < at - 50);
        if x.vocal_end_ms > at {
            x.vocal_end_ms = x.vocals.last().map_or(sung_to.min(at), |v| v.end_ms);
        }
        x.outro_bars.iter_mut().filter(|b| b.start_ms >= at).for_each(|b| b.voice = 0.0);
        if x.outro_start_ms > at {
            x.outro_start_ms = 0;
        }
        if x.last_drop_ms > at {
            x.last_drop_ms = 0;
        }
        Some((x, at, SOONER_COST * sooner as f64 / 1000.0))
    }).collect()
}

/// Bars of a phrase with a line halfway.
pub(super) const LONG_PHRASE: usize = 16;
/// The most measured singing such an exit may leave unheard, seconds: about two lines.
pub(super) const SOONER_LOST_S: f64 = 8.0;
/// How far before its end such a phrase is, ms, how full the bars before it are, dB, and what each second of the song
/// left unplayed costs.
pub(crate) const SOONER_MS: (i64, i64) = (8_000, 45_000);
pub(super) const SOONER_FULL_DB: f32 = 4.0;
/// How long it goes on under the next one after that place at most, where nobody sings, ms.
pub(super) const SOONER_STAYS_MS: i64 = 16_000;
pub(super) const SOONER_COST: f64 = 0.05;
/// Bars without a voice there have to be after it, and how much of one is a line.
pub(super) const SOONER_CLEAR_BARS: f64 = 2.0;
pub(super) const SOONER_VOICE: f32 = 0.3;
