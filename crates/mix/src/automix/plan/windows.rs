//! Every place two gridded songs can meet, scored bar by bar.
use super::*;

/// What a transition must fit in, ms: both songs' lengths and the longest overlap.
#[derive(Clone, Copy)]
pub(super) struct Room {
    pub(super) out_dur: i64,
    pub(super) in_dur: i64,
    pub(super) max_len: i64,
    /// Where the outgoing song starts slowing to its end (a ritardando), ms: two grooves locked together part there.
    pub(super) slows: Option<f64>,
    /// A DJ's second try: four bars on one beat over both voices and a far tempo rather than none ([`LOOSE_STRETCH_PCT`],
    /// [`LOOSE_BOTH_S`]).
    pub(super) loose: bool,
    /// Where the outgoing song hands over, ms, when it is left at a phrase before its end ([`left_sooner`]).
    pub(super) line: Option<i64>,
    /// What a mix that was found already is worth: one that cannot be better need not be worked out.
    pub(super) over: Option<f64>,
}

impl Room {
    pub(super) fn new(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings) -> Self {
        let out_dur = if out_ms > 0 { out_ms } else { out.map_or(0, |a| a.duration_ms) };
        let in_dur = if in_ms > 0 { in_ms } else { inc.map_or(0, |a| a.duration_ms) };
        let limit = if s.max_transition_s.is_finite() { (s.max_transition_s.clamp(0.0, 60.0) * 1000.0) as i64 } else { 0 };
        // The last fader moves must fit the same limit as the chosen window.
        // A file can go on long after its music, and an overlap takes a third of the music at most.
        let in_music = usable(inc, in_dur).map(|b| music_end(b, in_dur) - b.silence_start_ms.max(0)).filter(|&ms| ms > 0).unwrap_or(in_dur);
        let max_len = limit.min(out_dur / 3).min(in_dur.min(in_music) / 3);
        Room { out_dur, in_dur, max_len, slows: None, loose: false, line: None, over: None }
    }
}

/// How far either song is moved off its tempo while it sings, percent, and how long both may, seconds, for a mix of four
/// bars where nothing cleaner gives one: listeners put the shared beat over both.
pub(super) const LOOSE_STRETCH_PCT: f64 = 22.0;
pub(super) const LOOSE_BOTH_S: f64 = 14.0;
/// The same where the words of both are known.
pub(super) const LOOSE_WORDS_S: f64 = 2.0;
pub(super) const LOOSE_BOTH_COST: f64 = 0.15;
/// A line or two over each other is part of a mix; from here on, seconds, it is a crowd, and what each more of it costs.
pub(super) const LOOSE_CROWD_S: f64 = 8.0;
pub(super) const LOOSE_CROWD_COST: f64 = 0.6;
/// Per dB and second it sinks: a hole is what listeners mind most in it.
pub(super) const LOOSE_SAG_COST: f64 = 0.3;
/// How far under its song an opening is sung for another song's beat to go on under it, dB.
pub(super) const HUSHED_OPENING_DB: f32 = 5.0;
/// The end of a last word let go under the next song, seconds.
pub(super) const LOOSE_CUT_S: f64 = 0.3;

pub(super) fn loose_both_s(a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    if a.vocals.is_empty() || b.vocals.is_empty() { LOOSE_BOTH_S } else { LOOSE_WORDS_S }
}

/// Two grids locked together.
pub(super) struct Lock {
    /// What it has to fit in.
    pub(super) room: Room,
    pub(super) ratio: f64,
    pub(super) pct: f64,
    pub(super) bpm_a: f64,
    /// The incoming tempo folded to the outgoing octave.
    pub(super) b_bpm: f64,
    /// Outgoing beat and bar, ms (the incoming ones too once stretched).
    pub(super) beat: f64,
    pub(super) bar: f64,
    pub(super) dist: Option<i32>,
    pub(super) mild_clash: bool,
    /// Keys at least [`KEY_FAR`] apart.
    pub(super) far: bool,
    pub(super) max_bars: i64,
    /// Largest change from native speed on either deck, as a fraction.
    pub(super) limit: f64,
    /// Outgoing and incoming speeds when the gap is met halfway.
    pub(super) split: Option<(f64, f64)>,
    /// An end is gridded by its beats ([`Gridded::Beats`]): a window must be found locked by them.
    pub(super) must_lock: bool,
    /// Filters are on, so two voices can be kept apart.
    pub(super) separate: bool,
    pub(super) profile: &'static Profile,
    pub(super) beats: warp::Kept,
    /// The incoming beat counts back through an opening without one ([`counts_back`]).
    pub(super) back: bool,
    /// Both ends, where their parts are known.
    pub(super) ear: Option<ear::Ear>,
}

/// How far a beat-matched mix goes, by [`MixStyle`].
pub(super) struct Profile {
    /// Run-ups tried, bars, longest first.
    pub(super) runups: &'static [i64],
    /// Run-up bars that add to a window's worth.
    pub(super) runup_worth_bars: i64,
    /// What each of them is worth.
    pub(super) runup_worth: f64,
    /// A phrase, bars: a run-up of whole phrases is worth more.
    pub(super) phrase: i64,
    /// A quiet opening may be cued past for the drop ([`cues_past`]).
    pub(super) cues_in: bool,
    /// Per dB the music sinks as the incoming song takes over ([`level_from`]).
    pub(super) energy_cost: f64,
    /// A swap on a line of the outgoing sections, or after its last words.
    pub(super) phrase_worth: f64,
    /// The mix may land where the incoming song starts to sing ([`Landing::Voice`]).
    pub(super) lands_on_voice: bool,
    /// The longest mix, bars: keys the same or neighbours, two apart or a pair gate, clashing.
    pub(super) most_bars: [i64; 3],
    /// An instrumental incoming opening may loop to make a run-up longer than it.
    pub(super) in_loop: bool,
    /// The tempo glides between the songs over the mix's last bars, not after it.
    pub(super) bend: bool,
    /// The incoming drop may land on the outgoing song's last one.
    pub(super) double_drop: bool,
    /// The bass changes hands within a sixteenth on a drop, else over a bar.
    pub(super) quick_drop_swap: bool,
    /// A plain fade hands the bass over ([`hand_over_bass_in_fade`]): the short blend keeps both, as its fades hold their level
    /// exactly.
    pub(super) fade_swap: bool,
    /// The outgoing song thins out (a rising high-pass) over the bars before the incoming drop.
    pub(super) riser: bool,
    /// The outgoing song fades over a bar at least after the swap, unless its music ends sooner.
    pub(super) bar_tail: bool,
    /// A DJ's blend: both songs up at once for bars, the next one brought up to the old one's level under it
    /// ([`bridge::present`]), the bass changing hands on the landing and the old song left on after it.
    pub(super) layers: bool,
    /// A plain fade's lengths when two songs cannot be locked, bars, tried in turn; the second when the pair gates
    /// shorten it.
    pub(super) fade_bars: [&'static [i64]; 2],
    /// The outgoing song plays out its ending under the incoming one ([`play_out`]).
    pub(super) play_out: bool,
    /// Per bar of looped outgoing slice heard again.
    pub(super) loop_cost: f64,
    /// Per second of either song's singing under the run-up: a mix waits for the outgoing voice to end, or loops
    /// the bars after it, and swaps before the incoming voice starts.
    pub(super) sung_under_cost: f64,
}

pub(super) const SHORT_BLEND: Profile = Profile {
    runups: &[16, 12, 8, 6, 4, 2, 0],
    runup_worth_bars: 8,
    runup_worth: RUNUP_WORTH,
    phrase: 4,
    cues_in: false,
    energy_cost: 0.15,
    phrase_worth: PHRASE_WORTH,
    lands_on_voice: false,
    most_bars: [16, 8, 8],
    in_loop: false,
    bend: false,
    double_drop: false,
    quick_drop_swap: false,
    fade_swap: false,
    riser: false,
    bar_tail: false,
    layers: false,
    fade_bars: [&[8, 4], &[4]],
    play_out: false,
    loop_cost: 0.1,
    sung_under_cost: 0.0,
};

pub(super) const DJ: Profile = Profile {
    runups: &[32, 24, 16, 12, 8, 6, 4, 2, 0],
    runup_worth_bars: 16,
    runup_worth: 1.6 * RUNUP_WORTH,
    phrase: 8,
    cues_in: true,
    energy_cost: 0.3,
    phrase_worth: 2.0 * PHRASE_WORTH,
    lands_on_voice: true,
    most_bars: [32, 24, 16],
    in_loop: true,
    bend: true,
    double_drop: true,
    quick_drop_swap: true,
    fade_swap: true,
    riser: true,
    bar_tail: true,
    layers: true,
    fade_bars: [&[8, 4], &[4]],
    play_out: true,
    loop_cost: 0.04,
    sung_under_cost: 0.03,
};

pub(super) fn profile(style: MixStyle) -> &'static Profile {
    match style {
        MixStyle::ShortBlend => &SHORT_BLEND,
        MixStyle::Dj => &DJ,
    }
}

/// Keys far apart: the longest mix, bars (a run-up without chords aside).
pub(super) const FAR_BARS: i64 = 4;
pub(super) const DJ_FAR_BARS: i64 = 16;

/// Where in the incoming song the swap lands, best first.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Landing {
    /// `drop_ms`.
    Drop,
    /// The end of the intro, when it is not the drop.
    IntroEnd,
    /// Where the opening first plays at the song's full level for bars ([`fills_out`]), when neither of them says so.
    Full,
    /// The bar its singing starts in, after an instrumental opening: the new voice comes as the old song goes.
    Voice,
    /// Where a phrase of the opening starts ([`super::super::phrase`]), past its first bar and before its singing.
    Section,
    /// A four-bar line from the first downbeat.
    Phrase,
    /// The first downbeat: no run-up.
    Start,
}

impl Landing {
    pub(super) fn worth(self) -> f64 {
        match self {
            Landing::Drop => 4.0,
            Landing::IntroEnd | Landing::Full => 3.0,
            Landing::Voice => 2.5,
            Landing::Section => 2.0,
            Landing::Phrase => 1.0,
            Landing::Start => 0.0,
        }
    }

    pub(super) fn words(self) -> &'static str {
        match self {
            Landing::Drop => "in on the drop",
            Landing::IntroEnd => "in at the end of the intro",
            Landing::Full => "in as it fills out",
            Landing::Voice => "in where it starts to sing",
            Landing::Section => "in on a new section",
            Landing::Phrase => "on a phrase line",
            Landing::Start => "straight in",
        }
    }
}

/// A candidate beat-matched window, ms: the outgoing song from `start` for `dur`, the incoming from `in_start`,
/// the bass swapping `swap` into it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    pub(super) start: f64,
    pub(super) dur: f64,
    pub(super) swap: f64,
    pub(super) in_start: f64,
    pub(super) runup_bars: i64,
    pub(super) landing: Landing,
    pub(super) on_phrase: bool,
    /// The swap is on the bar where the outgoing singing ends.
    pub(super) after_line: bool,
    /// Length of the looped outgoing slice, ms (0 for no loop), the song's own time played before it, and the rounds
    /// it plays again before the song goes on (None: until the mix ends).
    pub(super) out_loop: f64,
    pub(super) out_loop_at: f64,
    pub(super) out_loop_rounds: Option<i64>,
    /// The incoming opening looped: bars, and the times it plays again.
    pub(super) in_loop: Option<(i64, i64)>,
    /// The incoming drop lands on the outgoing song's last drop.
    pub(super) double: bool,
    /// The incoming song sings in the run-up, and before the mix ends.
    pub(super) runup_sung: bool,
    pub(super) after_sung: bool,
    /// Where the incoming song starts to sing, ms into the mix.
    pub(super) voice_at: f64,
    /// How much of its score is how it should sound ([`ear::Ear::guess`]).
    pub(super) guess: f64,
    pub(super) score: f64,
}

impl Window {
    /// The outgoing loop, as the plan carries it.
    pub(super) fn out_loop(&self) -> Option<OutLoop> {
        (self.out_loop > 0.0).then(|| OutLoop { at_ms: self.out_loop_at.round() as i64, ms: self.out_loop.round() as i64, rounds: self.out_loop_rounds.map(|n| n as i32) })
    }

    /// The outgoing song's time heard `t` ms into the window, through its loop.
    pub(super) fn out_at(&self, t: f64) -> f64 {
        self.start + self.out_loop().map_or(t, |l| l.heard(t))
    }
}

/// Score weights. Per second skipped of instrumental and of sung music, and per second of incoming intro heard
/// alone after the mix.
pub(super) const SKIP_COST: f64 = 0.06;
pub(super) const SKIP_SUNG_COST: f64 = 0.15;
pub(super) const DIP_COST: f64 = 0.1;
/// Per bar of run-up (up to eight), and per bar of mix.
pub(super) const RUNUP_WORTH: f64 = 0.1;
/// A DJ's next song needs this long to come up from under the old one, seconds, and what each second less costs: of the
/// rated mixes with four bars for it one in four was liked, of those with six and more every other one.
pub(super) const RUNUP_LEAST_S: f64 = 11.0;
pub(super) const SHORT_RUNUP_COST: f64 = 0.8;
/// Into a drop a short one does as well, and a DJ goes out of their way for one: of 48 rated mixes that landed on it 21
/// were liked, and the best; of 31 on a plain line or straight in, nine and none.
pub(super) const SHORT_DROP_COST: f64 = 0.2;
pub(super) const DROP_MORE_WORTH: f64 = 3.0;
/// An opening this many bars long ends where its singing starts.
pub(super) const VOICE_OPENING_BARS: f64 = 4.0;
pub(super) const LENGTH_WORTH: f64 = 0.1;
/// Swap on a four-bar line of the outgoing sections.
pub(super) const PHRASE_WORTH: f64 = 0.5;
/// Per second of both songs singing at once.
pub(super) const BOTH_SUNG_COST: f64 = 1.0;
/// Per second of outgoing singing faded under the incoming song after the swap.
pub(super) const SUNG_FADE_COST: f64 = 0.1;
/// Skipping the incoming drop.
pub(super) const DROP_SKIP_COST: f64 = 2.0;
/// Most bars of incoming opening played again.
pub(super) const MAX_IN_LOOPED_BARS: i64 = 12;
/// Most times it goes round again: two bars heard more often become a stuck record.
pub(super) const MAX_IN_REPEATS: i64 = 3;
/// The longest run-up made of them.
pub(super) const LOOPED_RUNUP_BARS: i64 = 20;
/// The incoming song coming in already singing, past an instrumental opening.
pub(super) const ENTER_SUNG_COST: f64 = 2.0;
/// Both drops together.
pub(super) const DOUBLE_DROP_WORTH: f64 = 3.0;
/// Per second of outgoing silence under the run-up or before the mix.
pub(super) const DEAD_AIR_COST: f64 = 0.2;
/// Swap on the outgoing exit.
pub(super) const EXIT_WORTH: f64 = 0.5;
/// Run-up of whole four-bar phrases.
pub(super) const PHRASE_START_WORTH: f64 = 0.3;
/// A run-up this far below the song's chord energy, dB, has no chords to clash.
pub(super) const CHORDLESS_DB: f32 = 3.0;

pub(super) fn set_matched_tempo(p: &mut TransitionPlan, k: &Lock, s: &AutoMixSettings) {
    p.tempo_ratio = k.ratio;
    p.keep_pitch = s.keep_pitch;
    if k.ratio != 1.0 {
        p.tempo_ramp_beats = if k.pct <= 2.0 { 16 } else { 32 };
        p.tempo_ramp_ms = (p.tempo_ramp_beats as f64 * (60_000.0 / k.b_bpm) / ((1.0 + k.ratio) / 2.0)).round() as i64;
    }
}

/// When the drums drop away under the last line, let the next song supply
/// them. The instrumental pickup must fill the coda, with its drop on the
/// release. Neither deck loops and the singer stays at the recorded tempo.
pub(super) fn sung_coda(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, k: &Lock) -> Option<TransitionPlan> {
    let end = music_end(a, room.out_dur);
    let start = a.exit_ms;
    let len = end - start;
    if k.split.is_some() || room.slows.is_some_and(|t| t < end as f64) || start <= a.silence_start_ms || a.gap_ms > 0 || len > room.max_len
        || len <= 0 || (a.vocal_end_ms as f64) < end as f64 - k.bar
        || b.drop_ms <= 0 || b.drop_runup_tonal_db > -CHORDLESS_DB || sings_before(b, b.drop_ms as f64)
    {
        return None;
    }
    let bars = (len as f64 / k.bar).round() as usize;
    let bar_in = k.bar * k.ratio;
    let first = b.drop_ms as f64 - bars as f64 * bar_in;
    let near = |x: f64, y: f64| (x - y).abs() <= 0.25 * k.beat;
    let drop = b.drop_ms as f64;
    if bars < 2 || !near(bars as f64 * k.bar, len as f64) || (first - b.silence_start_ms as f64).abs() > 0.5 * k.beat
        || b.drop_ms + len > room.in_dur || !in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), start as f64, end as f64, k.beat)
        || !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), first, drop, k.beat * k.ratio)
        || !measured_or_beatless(&a.outro_bars, &a.outro_beats, &k.beats.out, start as f64, end as f64, k.bar, |_, _| false)
        || !measured_or_beatless(&b.intro_bars, &b.intro_beats, &k.beats.inc, first, drop, bar_in, |_, _| false)
        || !moves::unsung(b, &b.intro_bars, first, bars, bar_in)
        || !(0..bars).all(|i| moves::bar_at(&b.intro_bars, first + (i as f64 + 0.5) * bar_in).is_some_and(moves::kick))
    {
        return None;
    }
    // Open the fader just ahead of the downbeat to keep the attack of the first kick.
    let lead = ((first / k.ratio).floor() as i64).clamp(0, 50).min(room.max_len - len).min(start - a.silence_start_ms);
    let len = len + lead;
    let entry = (first - lead as f64 * k.ratio).round().max(0.0) as i64;
    let mut p = blank(TransitionKind::BeatMatched, start - lead, entry, len, "drums under the final line, drop at its end".into());
    set_matched_tempo(&mut p, k, s);
    p.in_gain_db = loudness_trim(Some(a), Some(b), s);
    p.in_fade_end_ms = lead.max(10);
    p.out_fade_start_ms = len - MIN_FADE_MS;
    // Transfer the low end across the phrase while leaving the voice open.
    if s.bass_swap {
        p.bass_swap = Some(BassSwap { at_ms: lead, len_ms: len - lead, cut_hz: BASS_CUT_HZ });
    }
    let lock = warp::lock(&mut p, a, b, k, lead as f64).ok()?;
    let drop = p.in_start_ms as f64 + p.in_song_ms(len as f64);
    (lock != warp::Locked::Unchecked && p.out_rates.is_empty() && near(drop, b.drop_ms as f64) && !sings_before(b, drop)).then_some(p)
}

/// Where a mix is heard part by part, that tells most of what is wrong with it: how it is laid out counts for less than its
/// share of a window's score, and what it lands on for more.
pub(super) const HEARD_LAYOUT: f64 = 0.5;
pub(super) const HEARD_LANDING: f64 = 1.4;

/// The beat-matched windows, best first: every incoming landing (drop, intro end, phrase lines, first downbeat)
/// against every downbeat of the outgoing song's last sixteen bars (and those before its exit, and its last drop for
/// a double drop), with the profile's run-ups down to none and tails of a beat to four bars. Windows over the skip
/// cap or that do not fit are dropped; the rest are scored.
pub(super) fn drop_aligned(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, bpm_b: f64, k: &Lock) -> Vec<Window> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let (beat, bar, ratio) = (k.beat, k.bar, k.ratio);
    let ending = Ending::of(a, out_dur);
    let slows = room.slows.filter(|t| *t < ending.exit);
    let out_bars = Bars::leaving(a, beat);
    let downbeat_at = |t: f64| out_bars.before(t + 0.5 * beat);
    let exit = ending.leave(4.0 * bar);
    let prof = k.profile;
    let full = a.outro_bars.iter().rposition(|x| x.level_db >= -SINKS_DB).filter(|_| prof.layers);
    let sinks = full.map(|i| a.outro_bars.get(i + 1).map_or(ending.music_end, |x| x.start_ms as f64)).filter(|&t| ending.skipped(t) <= MAX_SKIP_MS as f64);
    // (where the swap lands, a double drop)
    let mut anchors: Vec<(f64, bool)> = Vec::new();
    for end in [Some(ending.music_end), Some(exit), slows].into_iter().flatten() {
        let last = downbeat_at(end);
        for back in 0..=16usize {
            let at = out_bars.back(last, back as i64);
            if anchors.iter().all(|(t, ..)| (t - at).abs() > 0.5 * beat) {
                anchors.push((at, false));
            }
        }
    }
    // Both drops at once: keys that blend, and not two voices over them.
    let both_sung = sings_after(a, a.last_drop_ms as f64) && sings_before(b, b.drop_ms as f64 + SUNG_BARS * bar_ms(b));
    if prof.double_drop && a.last_drop_ms > 0 && b.drop_ms > 0 && matches!(k.dist, Some(0 | 1)) && !both_sung {
        let at = downbeat_at(a.last_drop_ms as f64);
        anchors.retain(|(t, ..)| (t - at).abs() > 0.5 * beat);
        anchors.push((at, true));
    }
    // Where the outgoing song's phrases start ([`super::super::phrase`]): a swap there sounds like the song moving on.
    let a_phrases: Vec<f64> = phrase::starts(&a.outro_bars, false).into_iter().map(|i| a.outro_bars[i].start_ms as f64).collect();
    let on_line = |t: f64, from: f64| {
        let x = (t - from) / (4.0 * bar);
        (x - x.round()).abs() * 4.0 < 0.05
    };
    // The incoming song on its native grid.
    let beat_n = 60_000.0 / bpm_b;
    let bar_in = k.bar * ratio;
    let in_bars = Bars::entering(b, beat_n);
    let first = in_bars.from(b.silence_start_ms as f64);
    // Whether the incoming song's bars from the one at `t0` to the one at `t1` are whole.
    let in_whole_bars = |t0: f64, t1: f64| {
        let n = (in_bars.near(t1) - in_bars.near(t0)) / bar_in;
        (n - n.round()).abs() < 0.1
    };
    // An analysis cue snapped to the nearest incoming downbeat. An intro's end is where the music fills out, often on a
    // pickup a beat or two off the bar: landing on it would hold the two songs' bars apart through the whole mix. Where
    // no bar starts are known around it, a cue off the counted ones stays.
    let snap = |t: f64| -> f64 {
        let d = in_bars.near(t);
        if in_bars.heard_phase(t).is_some() || (d - t).abs() <= 0.5 * beat_n { d } else { t }
    };
    let drop = (b.drop_ms > 0).then(|| snap(b.drop_ms as f64));
    let intro_end = (b.intro_end_ms as f64 > first + 0.5 * bar_in).then(|| snap(b.intro_end_ms as f64));
    let arrival = drop.or(intro_end);
    let mut landings: Vec<(f64, Landing)> = Vec::new();
    if let Some(d) = drop {
        landings.push((d, Landing::Drop));
    }
    // Where the opening ends in a hit, it is one, whatever the analysis calls it.
    let lands = |d: f64, otherwise: Landing| if prof.riser && drop.is_none() && moves::hits(b, d) { Landing::Drop } else { otherwise };
    if let Some(d) = intro_end.filter(|i| drop.is_none_or(|d| (d - i).abs() > 0.5 * bar_in)) {
        landings.push((d, lands(d, Landing::IntroEnd)));
    }
    if let Some(d) = fills_out(b).map(snap).filter(|d| prof.lands_on_voice && *d > first + 0.5 * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in)) {
        landings.push((d, lands(d, Landing::Full)));
    }
    if prof.lands_on_voice && b.vocal_end_ms > 0 {
        let d = in_bars.near(b.vocal_start_ms as f64);
        if d >= first + (VOICE_OPENING_BARS - 0.5) * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Voice));
        }
    }
    // A new section of the opening, before its singing starts: one where it starts brings two voices together.
    for i in phrase::sections(&b.intro_bars, true) {
        let d = snap(b.intro_bars[i].start_ms as f64);
        let unsung = b.vocal_end_ms == 0 || d <= b.vocal_start_ms as f64 - 0.5 * beat_n;
        if unsung && d > first + 0.5 * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Section));
        }
    }
    for m in 1..=prof.most_bars[0] / 4 {
        let d = in_bars.near(first + (4 * m) as f64 * bar_in);
        if landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Phrase));
        }
    }
    landings.push((first, Landing::Start));
    // Where the outgoing singing ends and the incoming starts; a skip of singing costs the sung rate.
    let vocal_end = (a.vocal_end_ms > 0).then_some(a.vocal_end_ms as f64);
    let release = vocal_release(a) as f64;
    // Silence after the next song's music is no time left to play.
    let in_end_ms = music_end(b, in_dur) as f64;
    let separate = k.separate && !sung_ending(a);
    let vocal_start = (b.vocal_end_ms > 0).then_some(b.vocal_start_ms as f64);
    // A voice in a faint opening is no second one yet.
    let loud_start = vocal_start.map(|v| bridge::rises_at(b).map_or(v, |t| v.max(t as f64)));
    // An instrumental opening to come in on.
    let opening = vocal_start.is_some_and(|v| v > first + 0.5 * beat_n);

    let sung_start = vocal_start.is_some_and(|v| v < first + beat_n)
        && (!b.vocals.is_empty() || moves::lead_voice(&b.intro_bars, first + 0.5 * bar_in));
    let (out_beats, in_beats) = (&k.beats.out[..], &k.beats.inc[..]);
    // A fade-out past where the outgoing beats were measured: the band playing on, quieter, its grid with it.
    let fade_end = (if a.outro_grid_to_ms > 0 { Some(a.outro_grid_to_ms as f64) } else { out_beats.last().map(|x| x.at_ms as f64) }).and_then(|t| fades_out(a, t));
    let out_span = (a.outro_grid_from_ms, if a.outro_grid_to_ms > 0 { fade_end.map_or(a.outro_grid_to_ms, |f| a.outro_grid_to_ms.max(f.round() as i64)) } else { 0 });
    let drums_end = prof.layers.then(|| moves::drums_end(a)).flatten();
    let mut windows: Vec<Window> = Vec::new();
    for &(d, landing) in &landings {
        let after = level_from(&b.intro_bars, d, bar_in).unwrap_or(0.0);
        let runup_sung = sings_before(b, d - 0.5 * beat_n);
        for &(at, double) in &anchors {
            if double && landing != Landing::Drop {
                continue;
            }
            let on_phrase = (a.outro_start_ms > 0 && at >= a.outro_start_ms as f64 - 0.5 * beat && on_line(at, a.outro_start_ms as f64))
                || a_phrases.iter().any(|t| (t - at).abs() <= 0.5 * beat);
            let after_line = vocal_end.is_some_and(|v| (downbeat_at(v) - at).abs() <= 0.5 * beat);
            // An opening of an odd length goes round whole loops of its own.
            let lead = ((d - first) / bar_in).round() as i64;
            let odd: Vec<i64> = [4, 8, 12].map(|bars| lead + bars).into_iter().filter(|r| prof.in_loop && landing != Landing::Start && lead >= 4 && *r <= LOOPED_RUNUP_BARS && !prof.runups.contains(r)).collect();
            for &runup in prof.runups.iter().chain(&odd) {
                // Only the song's first bar comes in without a run-up: anywhere else that skips its opening.
                if (landing == Landing::Start) != (runup == 0) {
                    continue;
                }
                // A lead from the first beat needs the fader up there. A long run-up hides its first line: a DJ holds that
                // singer back and lands on the hit after it, and quiet singing before the band comes in is what the old
                // song's beat goes on under.
                let hushed = || matches!(landing, Landing::Drop | Landing::IntroEnd | Landing::Full)
                    && (prof.layers && can_hold_singers()
                        || room.loose && moves::mean_over(&b.intro_bars, first, d - 0.5 * bar_in, |x| x.level_db).is_some_and(|db| db <= -HUSHED_OPENING_DB));
                if sung_start && runup > 0 && !hushed() {
                    continue;
                }
                let mut in_start = d - runup as f64 * bar_in;
                // A song cut on its first beat has it at the file's first sample, give or take what a beat is measured by.
                if (-FILE_EDGE_MS..0.0).contains(&in_start) {
                    in_start = 0.0;
                }
                let mut in_loop = None;
                if in_start < (first - 0.5 * beat_n).max(0.0) {
                    // Too short an opening: loop its first bars to make up the rest, unless they are sung. Not to land on a
                    // line where nothing begins, the rest of a long quiet opening still to come.
                    let begins = landing != Landing::Phrase || vocal_start.is_some_and(|v| (v - d).abs() <= bar_in);
                    if !prof.in_loop || !begins {
                        continue;
                    }
                    let steady = |l: i64| b.steady_intro_ms == 0 || first + l as f64 * bar_in <= b.steady_intro_ms as f64 + 0.5 * beat_n;
                    // Where it sings is known; in a song that never does, its bars tell of a shout or a backing voice.
                    let unsung = |l: i64| if b.vocal_end_ms > 0 { !sings_before(b, first + l as f64 * bar_in - 0.5 * beat_n) } else { moves::unsung(b, &b.intro_bars, first, l as usize, bar_in) };
                    let fits = |l: i64| l <= lead && runup > lead && (runup - lead) % l == 0 && runup - lead <= MAX_IN_LOOPED_BARS.min(MAX_IN_REPEATS * l) && steady(l) && unsung(l) && moves::seamless(&b.intro_bars, first, l as usize, bar_in)
                        && (l >= 4 || moves::seam(&b.intro_bars, first, l as usize, bar_in).is_some()) && in_whole_bars(first, first + l as f64 * bar_in) && in_whole_bars(first, d);
                    match [8i64, 4, 2].into_iter().find(|&l| fits(l)) {
                        Some(l) => (in_start, in_loop) = (first.max(0.0), Some((l, (runup - lead) / l))),
                        None => continue,
                    }
                }
                if in_loop.is_none() && runup > 0 && !in_whole_bars(in_start, d) {
                    continue;
                }
                // Where the incoming song's `x` is heard, from the start of the mix.
                let (loop_song, loop_wall) = in_loop.map_or((0.0, 0.0), |(l, n)| (l as f64 * bar_in, (l * n) as f64 * bar));
                let heard_at = |x: f64| (x - in_start) / ratio + if x >= in_start + loop_song { loop_wall } else { 0.0 };
                let skip_in = (in_start - b.silence_start_ms as f64).max(0.0);
                let cued = skip_in > MAX_SKIP_MS as f64;
                if cued && !(prof.cues_in && matches!(landing, Landing::Drop | Landing::Full | Landing::IntroEnd) && cues_past(b, in_start)) {
                    continue;
                }
                // Keep a sung pickup before the first downbeat. Both decks start earlier by the
                // same wall time so every beat and the landing stay together.
                let pickup = if !cued && sings_before(b, in_start.round()) {
                    // Counted at twice its tempo to meet the other song, its own bar is two of these.
                    let whole = if room.loose { bar_in.max(bar_ms(b)) } else { bar_in };
                    if in_loop.is_some() || in_start > first + 0.5 * beat_n || in_start - b.vocal_start_ms as f64 > whole {
                        continue;
                    }
                    let lead = (in_start - b.silence_start_ms as f64).max(0.0);
                    if lead > whole {
                        continue;
                    }
                    lead / ratio
                } else {
                    0.0
                };
                // The outgoing song under the run-up: its own bars, or the four or eight before the swap looped (what
                // follows them skipped) from the run-up's start, or after its own bars round two or three times to land
                // on the swap at the slice's end, when they are not sung (a looped sung line sounds like a broken
                // record), keep their level (or the loop jumps each time round) and play at most
                // [`moves::MAX_LOOP_PLAYS`] times up to the swap: when its own bars are too few, or would lay the run-up
                // over its singing.
                let plain = at - runup as f64 * bar;
                let fits = plain - pickup >= a.silence_start_ms as f64;
                let over_singing = vocal_end.is_some_and(|v| plain < v) && prof.sung_under_cost > 0.0;
                // Played round to the mix's end only with nothing sung after it; landing on the swap at its end, it may
                // be released after its rounds instead, the song going on from there under the next one.
                let plays = |lb: i64, own: i64| (runup - own) as f64 / lb as f64;
                let looped = [8i64, 4]
                    .into_iter()
                    .flat_map(|lb| core::iter::once(0).chain((2..=moves::MAX_LOOP_PLAYS as i64).map(move |n| runup - n * lb).filter(|&own| own > 0)).map(move |own| (lb, own)))
                    .filter(|&(lb, own)| own >= 0 && runup - own > lb && plays(lb, own) <= moves::MAX_LOOP_PLAYS)
                    // Keep one deck moving instead of repeating the same
                    // two riffs. A drumless bed can trade one pass with
                    // the opening if their repeats never overlap.
                    .filter(|&(lb, own)| match in_loop {
                        Some((intro, n)) => n == 1 && lb == intro && own >= intro && runup - own <= 2 * lb
                            && a.tail.as_ref().is_some_and(|t| !t.part(ear::DRUMS).is_empty())
                            && !moves::drums_on(a, at - lb as f64 * bar, at),
                        // A loop under the first line should give way
                        // before it covers the whole verse.
                        None => !prof.layers || !runup_sung || d <= b.vocal_start_ms as f64 + 2.0 * bar_in,
                    })
                    .flat_map(|(lb, own)| {
                        let from = at - lb as f64 * bar;
                        let start = from - own as f64 * bar;
                        let clean = start >= a.silence_start_ms as f64
                            && moves::loopable(a, from, lb as usize, bar, |_| true)
                            && moves::seamless(&a.outro_bars, from, lb as usize, bar);
                        let to_end = clean && !sings_after(a, from);
                        let lands = (runup - own) % lb == 0;
                        let released = (clean && lands).then(|| Some((runup - own) / lb - 1));
                        [to_end.then_some(None), released].into_iter().flatten().map(move |rounds| (start, lb as f64 * bar, own as f64 * bar, rounds))
                    });
                // Met halfway, the outgoing song glides through the bars before the mix: not a loop of them.
                let looped = looped.filter(|_| (!fits || over_singing) && k.split.is_none() && pickup == 0.0);
                for (start, out_loop, out_loop_at, out_loop_rounds) in fits.then_some((plain, 0.0, 0.0, None)).into_iter().chain(looped) {
                // Looped to the mix's end, the song is left at the slice's end.
                let held_to_end = out_loop > 0.0 && out_loop_rounds.is_none();
                // A run-up without chords cannot clash: the pair's length cap then applies only after the swap.
                let neutral = landing == Landing::Drop && b.drop_runup_tonal_db <= -CHORDLESS_DB && !runup_sung;
                    for tail in [beat, bar, 2.0 * bar, 4.0 * bar, 8.0 * bar] {
                        if tail > 4.0 * bar && !prof.layers {
                            continue;
                        }
                        // A beat only where the song's music ends within the bar anyway, never under a loop.
                        if prof.bar_tail && tail < bar && (held_to_end || at + bar <= ending.music_end) {
                            continue;
                        }
                        // One last bar is enough for a direct exchange of leads. The last beat can
                        // ring out a little short of the next bar line at the end of the file.
                        let exchange = !room.loose && sung_start && after_line && tail == bar;
                        let tail = if exchange { tail.min(ending.music_end - at) } else { tail };
                        let dur = runup as f64 * bar + tail;
                        let bars = dur / bar;
                        let held = k.held_bars(dur);
                        let capped = if neutral { tail / bar } else { held };
                        let min_bars = if exchange { 1.0 - beat / bar } else if room.loose { FAR_TEMPO_BARS } else { 2.0 };
                        if bars < min_bars - 1e-6 || capped > k.max_bars as f64 + 0.3 || held > prof.most_bars[0] as f64 + 0.3 || dur + pickup > max_len as f64 {
                            continue;
                        }
                        let heard_end = if held_to_end { at } else { at + tail };
                        if slows.is_some_and(|t| heard_end > t + 0.5 * beat) {
                            continue;
                        }
                        let skip_out = ending.skipped(heard_end);
                        let cap = if double { DOUBLE_DROP_MAX_SKIP_MS } else { MAX_SKIP_MS };
                        if heard_end > out_dur as f64 || skip_out > cap as f64 {
                            continue;
                        }
                        // A DJ's next song has the floor before the old one sinks, a recorded fade or a breakdown.
                        // Straight in, it has it halfway.
                        let floor = if runup == 0 && bars >= FAR_TEMPO_BARS { at + 0.5 * dur } else { at };
                        if sinks.is_some_and(|t| floor > t + 0.5 * beat) {
                            continue;
                        }
                        // Left at a phrase's end, it hands over there and has bars to go down in.
                        if let Some(line) = room.line {
                            let over = if runup == 0 { (0.5 * bars).floor() * bar } else { 0.0 };
                            if (at + over - line as f64).abs() > 0.5 * beat || tail - over < SOONER_CLEAR_BARS * bar - 0.5 * beat {
                                continue;
                            }
                        }
                        // Not over music that is not there any more.
                        if room.loose && heard_end > ending.music_end + 0.5 * bar {
                            continue;
                        }
                        if (in_end_ms - in_start) < 2.0 * dur * ratio {
                            continue;
                        }
                        // Past a bar cut short its bars would fall between the other song's.
                        if tail >= bar && !in_whole_bars(d, d + tail * ratio) {
                            continue;
                        }
                        // Where an end's grid holds over a run of it only, the mix plays inside the run.
                        let in_end = in_start + (dur - loop_wall) * ratio;
                        // The handoff itself must be on the measured grid. A chord left after
                        // the last fill can play out over the new drums without extending it.
                        let lock_to = drums_end.map_or(heard_end, |end| heard_end.min(at.max(end as f64)));
                        if !in_grid(out_span, start, lock_to, beat) || !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), in_start, in_end, beat_n) {
                            continue;
                        }
                        // And where both ends' beats were measured, within a bar (an ending's last beat comes up to a bar
                        // before its music ends), or over bars with no beat: a grid carried over beats not measured drifts.
                        let out_silent = |g0: f64, g1: f64| ending.silence(g0, g1) >= g1 - g0 - 1.0 || fade_end.is_some_and(|f| g1 <= f);
                        let in_silent = |g0: f64, g1: f64| g1 <= b.silence_start_ms as f64 || (k.back && g0 >= b.intro_grid_from_ms as f64 - 0.5 * beat_n);
                        // Into its closing breakdown the old song is let go, its beats with it: the last fill before it is
                        // no beat to lock to.
                        let beats_to = if room.loose && ending.breakdown { lock_to.min((ending.exit - 0.75 * bar).max(at - bar)) } else { lock_to };
                        if !(room.loose && counts_on(a, &a.outro_beats, out_beats, start, beats_to)) && !measured_or_beatless(&a.outro_bars, &a.outro_beats, out_beats, start, beats_to, bar, out_silent)
                            || !(room.loose && counts_on(b, &b.intro_beats, in_beats, in_start, in_end)) && !measured_or_beatless(&b.intro_bars, &b.intro_beats, in_beats, if room.loose && in_start < first + bar_in { in_start.max(first + bar_in) } else { in_start }, in_end, bar_in, in_silent) {
                            continue;
                        }
                        // A quiet opening left out is missed less than music.
                        let mut score = landing.worth() - FAR_TEMPO_COST * (k.pct - 100.0 * k.limit).max(0.0) - SKIP_COST * (skip_out + if cued { 0.5 } else { 1.0 } * skip_in) / 1000.0;
                        // The energy: how far the next song is under the old one as it takes over.
                        let before = level_from(&a.outro_bars, start - FULL_BARS as f64 * bar, bar).unwrap_or(0.0);
                        score -= prof.energy_cost * f64::from(before.min(0.0) - after - ENERGY_FREE_DB).clamp(0.0, 10.0);
                        if let Some(arr) = arrival {
                            let lands = heard_at(arr);
                            if lands > dur {
                                score -= DIP_COST * (lands - dur) / 1000.0;
                            } else if lands < -0.5 * beat {
                                score -= DROP_SKIP_COST;
                            }
                        }
                        score += prof.runup_worth * runup.min(prof.runup_worth_bars) as f64 + LENGTH_WORTH * bars;
                        if prof.layers && runup > 0 {
                            let drops = landing == Landing::Drop;
                            score += if drops { DROP_MORE_WORTH } else { 0.0 };
                            score -= if drops { SHORT_DROP_COST } else { SHORT_RUNUP_COST } * (RUNUP_LEAST_S - runup as f64 * bar / 1000.0).max(0.0);
                        }
                        if runup > 0 && runup % prof.phrase == 0 {
                            score += PHRASE_START_WORTH;
                        }
                        if let Some((l, _)) = in_loop {
                            score += moves::SEAM_WORTH * moves::seam(&b.intro_bars, first, l as usize, bar_in).map_or(0.0, |s| (s - moves::SEAM_TYPICAL) as f64);
                        }
                        if double {
                            score += DOUBLE_DROP_WORTH;
                        }
                        if on_phrase || after_line {
                            score += prof.phrase_worth;
                        }
                        // A long instrumental blend can catch two phrase starts.
                        // Enter on the last drop, then trade bass on the next section.
                        if prof.layers && on_phrase && runup > 0 && runup % prof.phrase == 0
                            && a.last_drop_ms > 0 && (start - a.last_drop_ms as f64).abs() <= 0.5 * beat
                            && !sings_after(a, start) && !sings_before(b, in_end) {
                            score += prof.phrase_worth;
                        }
                        // The fill itself is a cue. Put the new kick on its last hit
                        // before the strings, so the two rhythms needn't compete.
                        if drums_end.is_some_and(|end| (at - end as f64).abs() <= 0.5 * beat) {
                            score += PHRASE_WORTH;
                        }
                        // Both songs singing at once, heard from the start of the mix: the outgoing song until its
                        // singing ends (none under a loop of unsung bars), the incoming from where it starts. A filtered
                        // voice still stands out against a cold stop.
                        // Under a loop its own bars before the slice are heard at once, what follows it after the swap.
                        let out_sung = vocal_end.map_or(0.0, |v| match out_loop > 0.0 {
                            true if v <= start + out_loop_at => (v - start).max(0.0),
                            true if out_loop_rounds.is_some() => (runup as f64 * bar + v - at).min(dur),
                            true => out_loop_at,
                            false => (release - start).clamp(0.0, dur),
                        });
                        let in_sung = loud_start.map_or(dur, |v| heard_at(v).clamp(0.0, dur));
                        let both_sung = (out_sung - in_sung - 1000.0 * shared_s(landing, a, b, prof)).max(0.0);
                        let held = k.separate && prof.layers && can_hold_singers();
                        score -= BOTH_SUNG_COST * both_sung / 1000.0 * if held { HELD_SUNG_SHARE } else if room.loose { LOOSE_BOTH_COST } else if separate { 0.5 } else { 1.0 };
                        if room.loose && !held {
                            score -= LOOSE_CROWD_COST * (both_sung / 1000.0 - LOOSE_CROWD_S).max(0.0);
                        }
                        // The incoming song comes in on its instrumental opening, when it has one: not already
                        // singing, and its voice, like the outgoing one, not under the run-up.
                        if opening {
                            if vocal_start.is_some_and(|v| in_start > v - 0.5 * beat_n) {
                                score -= ENTER_SUNG_COST;
                            }
                            score -= prof.sung_under_cost * (runup as f64 * bar - in_sung).max(0.0) / 1000.0;
                        }
                        if out_loop > 0.0 {
                            let again = out_loop_rounds.map_or(dur - out_loop_at - out_loop, |n| n as f64 * out_loop);
                            score -= prof.loop_cost * again / bar;
                            let from = start + out_loop_at;
                            score += moves::SEAM_WORTH * moves::seam(&a.outro_bars, from, (out_loop / bar).round() as usize, bar).map_or(0.0, |s| (s - moves::SEAM_TYPICAL) as f64);
                        }
                        // The outgoing singing: under the run-up, faded after the swap, and skipped (over the plain rate).
                        // Under a loop, its own bars before the slice under the run-up; released, what follows it faded
                        // after the swap, and skipped.
                        if let Some(v) = vocal_end.filter(|_| out_loop > 0.0) {
                            score -= prof.sung_under_cost * (v - start).clamp(0.0, out_loop_at) / 1000.0;
                            if out_loop_rounds.is_some() {
                                score -= SUNG_FADE_COST * (v.min(heard_end) - at).max(0.0) / 1000.0;
                                score -= (SKIP_SUNG_COST - SKIP_COST) * (v - heard_end).max(0.0) / 1000.0;
                            }
                        }
                        if let Some(v) = vocal_end.filter(|_| out_loop == 0.0) {
                            let swap_at = start + runup as f64 * bar;
                            // Prefer a tail long enough for the final reply over an earlier drop.
                            score -= BOTH_SUNG_COST * (release - (start + max_len as f64)).max(0.0) / 1000.0;
                            score -= BOTH_SUNG_COST * (release - heard_end).max(0.0) / 1000.0;
                            score -= prof.sung_under_cost * (v.min(swap_at) - start).max(0.0) / 1000.0;
                            score -= SUNG_FADE_COST * (v.min(heard_end) - swap_at).max(0.0) / 1000.0;
                            score -= (SKIP_SUNG_COST - SKIP_COST) * (v - heard_end).max(0.0) / 1000.0;
                        }
                        // Outgoing silence and closing breakdown under the run-up or before the mix.
                        let dead = ending.silence(start, at) + ending.silence(0.0, start).min(ending.gap.map_or(0.0, |(g0, g1)| g1 - g0));
                        score -= DEAD_AIR_COST * dead / 1000.0 + DIP_COST * (ending.coda(start, at) + ending.coda(0.0, start)) / 1000.0;
                        if exit < ending.music_end && (at - exit).abs() <= 0.5 * beat {
                            score += EXIT_WORTH;
                        }
                        // As near as can be told before the faders are laid.
                        let guess = k.ear.as_ref().map_or(0.0, |ear| -ear.guess((at, d), (runup as f64 * bar, tail), ratio).cost());
                        score += guess;
                        if prof.layers {
                            score -= LENGTH_COST * ((dur / 1000.0 - LENGTH_S.1).max(0.0) + (LENGTH_S.0 - dur / 1000.0).max(0.0));
                        }
                        if k.ear.is_some() {
                            let laid_out = score - guess - landing.worth();
                            score = HEARD_LANDING * landing.worth() + HEARD_LAYOUT * laid_out + guess;
                        }
                        {
                            windows.push(Window {
                                start: start - pickup,
                                dur: dur + pickup,
                                swap: runup as f64 * bar + pickup,
                                in_start: in_start - pickup * ratio,
                                runup_bars: runup,
                                landing,
                                on_phrase,
                                after_line,
                                out_loop,
                                out_loop_at,
                                out_loop_rounds,
                                in_loop,
                                double,
                                runup_sung,
                                after_sung: vocal_start.is_some_and(|v| heard_at(v) < dur),
                                voice_at: pickup + vocal_start.map_or(f64::MAX, heard_at),
                                guess,
                                score,
                            });
                        }
                    }
                }
            }
        }
    }
    if prof.layers && k.ear.is_none() {
        // No mix is heard for longer than it is.
        for w in &mut windows {
            w.score -= k.together_worth() * (TOGETHER_S - w.dur / 1000.0).max(0.0);
        }
    }
    // Stable, so of two equal scores the one found first stays ahead.
    windows.sort_by(|x, y| y.score.total_cmp(&x.score));
    windows
}
