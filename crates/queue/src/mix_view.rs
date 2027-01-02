//! A read-only view of the local player's plan. Built on request away from playback,
//! using only the two measurements already in the profile.
use crate::Session;
use nori_model::{ItemKey, Song};
use nori_mix::automix::mixer::{crossover_ms, deck_gains, deck_source_ms};
use nori_mix::automix::plan::KEY_MIN_CONFIDENCE;
use nori_mix::automix::structure::{camelot_name, key_notation, transposed_key};
use nori_audio::types::{Edge, Sweep, TrackAnalysis, TransitionPlan};

#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MixMove {
    Blend, Roll, Filter, RollFilter, BassSwap, Handoff, Echo, Reverb, Brake, Loop,
}

#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixCue {
    pub at_ms: i32,
    pub action: MixMove,
    pub end_ms: i32,
    pub from_hz: Option<i32>,
    pub to_hz: Option<i32>,
}

/// A deck's actual read position through loops, rolls and tempo changes.
/// Silence before a delayed start or after a brake has no source time.
#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixReading {
    pub song_ms: Option<i32>,
    /// Planned fader and trim, before master headroom. None when fully down.
    pub gain_db: Option<i32>,
}

/// Keep the bridge compact. Android flattens the current song and both decks
/// into a single call, which exceeds the DEX argument limit with three Songs.
#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixSong {
    pub id: String,
    pub source: Option<String>,
    pub title: String,
    pub artist: String,
    pub cover_art: Option<String>,
}

impl From<Song> for MixSong {
    fn from(song: Song) -> Self {
        Self { id: song.id, source: song.source, title: song.title, artist: song.artist, cover_art: song.cover_art }
    }
}

#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixKey {
    pub note: String,
    pub camelot: String,
    pub confidence: i32,
    pub tentative: bool,
}

/// Compact facts for the song comparison. Times are in the original recording,
/// independent of the transition clock and any loops or tempo changes.
#[derive(serde::Serialize, Clone, Debug, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixAnalysis {
    pub key: Option<MixKey>,
    pub shifted_key: Option<MixKey>,
    pub bpm: Option<f64>,
    pub tempo_confidence: Option<i32>,
    pub beats_per_bar: Option<i32>,
    pub lufs: Option<f32>,
    pub intro_end_ms: Option<i32>,
    pub drop_ms: Option<i32>,
    pub first_vocal_ms: Option<i32>,
    pub last_vocal_ms: Option<i32>,
    pub outro_start_ms: Option<i32>,
}

fn analysis(track: &TrackAnalysis, shift: Option<i32>) -> Option<MixAnalysis> {
    let percent = |c: f32| (c * 100.).round() as i32;
    let key = |code| Some(MixKey {
        note: key_notation(code)?.into(), camelot: camelot_name(code),
        confidence: percent(track.key_confidence), tentative: track.key_confidence < KEY_MIN_CONFIDENCE,
    });
    let measured = key(track.key).filter(|_| track.key_confidence > 0. && track.key_confidence <= 1.);
    let shifted_key = shift.filter(|_| measured.is_some()).and_then(|steps| key(transposed_key(track.key, steps)));
    let bpm = (track.bpm.is_finite() && track.bpm > 0.).then_some(track.bpm);
    let time = |ms: i64| i32::try_from(ms).ok().filter(|_| ms > 0 && ms < track.duration_ms);
    let singing = track.vocal_start_ms >= 0 && track.vocal_start_ms < track.vocal_end_ms && track.vocal_end_ms <= track.duration_ms;
    let facts = MixAnalysis {
        key: measured, shifted_key, bpm,
        tempo_confidence: bpm.filter(|_| (0.0..=1.0).contains(&track.bpm_confidence)).map(|_| percent(track.bpm_confidence)),
        beats_per_bar: bpm.filter(|_| (2..=4).contains(&track.beats_per_bar)).map(|_| track.beats_per_bar),
        lufs: (track.lufs.is_finite() && track.lufs > -70. && track.lufs != 0.).then_some(track.lufs),
        intro_end_ms: time(track.intro_end_ms).filter(|_| track.intro_end_ms > track.silence_start_ms),
        drop_ms: time(track.drop_ms),
        first_vocal_ms: i32::try_from(track.vocal_start_ms).ok().filter(|_| singing),
        last_vocal_ms: i32::try_from(track.vocal_end_ms).ok().filter(|_| singing),
        outro_start_ms: time(track.outro_start_ms).filter(|_| track.silence_end_ms == 0 || track.outro_start_ms < track.silence_end_ms),
    };
    (facts.key.is_some() || bpm.is_some() || facts.lufs.is_some() || facts.intro_end_ms.is_some() || facts.drop_ms.is_some()
        || facts.first_vocal_ms.is_some() || facts.outro_start_ms.is_some()).then_some(facts)
}

/// Equally spaced samples including both endpoints. The two envelopes are
/// the whole sound and the part above the bass, after the planned fader.
/// Control curves use 0..255, except that zero on a filter means inactive.
#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixLane {
    pub song: MixSong,
    pub bpm: i32,
    pub analysis: Option<MixAnalysis>,
    /// Lower resolution than the graph, for the two clocks printed beside it.
    pub readings: Vec<MixReading>,
    /// Source before the fader, on the same scale as both decks' faded sound.
    pub source: Vec<u8>,
    pub wave: Vec<u8>,
    pub upper: Vec<u8>,
    pub volume: Vec<u8>,
    pub bass: Vec<u8>,
    pub filter: Vec<u8>,
    /// The portion playing alone before or after the overlap.
    pub solo: Vec<u8>,
}

#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixView {
    pub outgoing: MixLane,
    pub incoming: MixLane,
    pub from_index: u32,
    pub from_seq: u64,
    pub to_seq: u64,
    pub start_ms: i64,
    pub duration_ms: i32,
    pub cues: Vec<MixCue>,
    pub beats_ms: Vec<i32>,
}

/// A position in the local queue, resolved from the pair still on screen.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixSeek {
    pub index: u32,
    pub ms: i64,
}

/// The default page when opening See mix or moving into a new transition.
/// Within one phase the listener can inspect either page.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MixPage {
    Analysis,
    Preview,
    Live,
}

/// The song under the playback cursor can change halfway through the same transition.
#[derive(serde::Serialize, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixScreen {
    pub song: MixSong,
    pub seq: u64,
    pub page: MixPage,
    pub analysis: Option<MixAnalysis>,
    pub waveform: Vec<u8>,
    pub mix: Option<MixView>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// The two outer quarters show the solo sections. The middle half is on
    /// the mix clock. Recheck both entries as a drag can outlive a queue edit.
    pub fn mix_seek(&self, from_seq: u64, to_seq: u64, position: f32) -> Option<MixSeek> {
        if !position.is_finite() { return None; }
        let (from, to, next) = self.playlist(|list| {
            let from = list.index_of(from_seq)?;
            let to = list.next_of(from, list.repeat())?;
            if list.seqs()[to] != to_seq { return None; }
            Some((from, to, list.ids()[to].clone()))
        })?;
        let plan = self.planner.mix_between(from_seq, to_seq)?;
        if plan.incoming_id != next { return None; }
        let duration = self.song(&next)?.duration as i64 * 1000;
        let (incoming, ms) = seek(&plan.mixer, duration, position.clamp(0., 1.) as f64);
        Some(MixSeek { index: if incoming { to } else { from } as u32, ms: ms.max(0) })
    }

    /// Wait only while this entry still lacks its first measurement. A track
    /// without a transition can finish analysis without changing the seek bar.
    pub async fn mix_measured(&self, seq: u64) -> bool {
        let Some(id) = self.playlist(|list| Some(list.ids()[list.index_of(seq)?].clone())) else { return false };
        loop {
            let changed = self.planner.changed.notified();
            if self.planner.analysis(&id).is_some_and(|track| !overview(&track).is_empty()) { return true; }
            if !self.planner.may_measure(&id) || self.need(&id) != Some(crate::measuring::Need::Whole) { return false; }
            changed.await;
        }
    }

    /// Only read cached measurements. An unplanned song still has a seekable
    /// overview. A speculative or superseded plan must never appear as live.
    /// Details is scoped to the selected song. Once open, See mix passes
    /// `None` to follow the audible queue entry beyond the original pair.
    pub fn mix_screen(&self, index: u32, selected: Option<ItemKey>, planned: bool, live_from: Option<u32>) -> Option<MixScreen> {
        let (id, seq) = self.playlist(|list| {
            let i = index as usize;
            Some((list.ids().get(i)?.clone(), list.seqs()[i]))
        })?;
        let song = selected.as_ref().unwrap_or(&id);
        if &id != song && live_from.is_none() { return None; }
        let current = self.song(&id)?;
        let track = self.planner.analysis(&id);
        let mix = if planned || live_from.is_some() {
            self.pair_view(live_from.unwrap_or(index), song, live_from.is_some(), &id, track.as_ref())
                .filter(|m| m.from_seq == seq || m.to_seq == seq)
        } else { None };
        if mix.is_none() && &id != song { return None; }
        let page = match &mix {
            Some(_) if live_from.is_some() => MixPage::Live,
            Some(_) => MixPage::Preview,
            _ => MixPage::Analysis,
        };
        let analysis = track.as_ref().and_then(|a| analysis(a, None));
        let waveform = track.as_ref().map(overview).unwrap_or_default();
        Some(MixScreen { song: current.into(), seq, page, analysis, waveform, mix })
    }
}

impl Session {
    /// Keep the outgoing index through takeover, even if the new song already
    /// has another plan. Reuse the current song's measurement for its lane.
    fn pair_view(&self, from_index: u32, song: &ItemKey, live: bool, current: &ItemKey, track: Option<&TrackAnalysis>) -> Option<MixView> {
        let (from_seq, to_seq, a, b) = self.playlist(|list| {
            let from = from_index as usize;
            let a = list.ids().get(from)?;
            let to = list.next_of(from, list.repeat())?;
            let b = list.ids().get(to)?;
            if a != song && (!live || b != song) { return None; }
            Some((list.seqs()[from], list.seqs()[to], a.clone(), b.clone()))
        })?;
        let plan = self.planner.mix_between(from_seq, to_seq)?;
        // The player only marks an ending it will play. That can be a fallback made before its analyses.
        if plan.incoming_id != b { return None; }
        let p = &plan.mixer;
        if p.duration_ms <= 0 || p.duration_ms > i32::MAX as i64 { return None; }
        let other = if &a == current { &b } else { &a };
        let second = if other == current { None } else { self.planner.analysis(other) };
        let read = |id: &ItemKey| if id == current { track } else { second.as_ref() };
        let (outgoing, incoming, beats_ms) = lanes(p, (self.song(&a)?, read(&a)), (self.song(&b)?, read(&b)));
        Some(MixView {
            outgoing, incoming, from_index, from_seq, to_seq,
            start_ms: p.out_start_ms, duration_ms: p.duration_ms as i32, cues: cues(p), beats_ms,
        })
    }
}

fn incoming_at(p: &TransitionPlan, at: f64) -> i64 {
    p.in_start_ms + p.in_song_ms(at).round() as i64
}

fn seek(p: &TransitionPlan, duration: i64, position: f64) -> (bool, i64) {
    let len = p.duration_ms as f64;
    if position < 0.25 {
        return (false, (position * 4. * p.out_start_ms as f64).round() as i64);
    }
    if position >= 0.75 {
        let start = incoming_at(p, len);
        return (true, start + ((position * 4. - 3.) * (duration - start).max(0) as f64).round() as i64);
    }
    // Seeking the outgoing deck reconstructs the overlap, including after
    // takeover. Once it is silent only the incoming clock is meaningful.
    let at = (position * 2. - 0.5) * len;
    if at >= p.out_heard_until_ms() {
        (true, incoming_at(p, at))
    } else {
        (false, p.out_start_ms + p.out_heard_ms(at).round() as i64)
    }
}

/// Older analyses cover only the ends. Bin their measured peaks at their actual
/// positions, leaving a gap in the middle rather than stretching either end.
fn overview(track: &TrackAnalysis) -> Vec<u8> {
    if !track.overview.is_empty() { return normalize(track.overview.clone()); }
    if track.duration_ms <= 0 { return vec![]; }
    let mut peaks = Vec::new();
    for (edge, tail) in [(track.head.as_ref(), false), (track.tail.as_ref(), true)] {
        let Some(edge) = edge.filter(|e| !e.levels.is_empty()) else { continue };
        let step = if edge.waveform.is_empty() { Edge::LEVEL_MS } else { Edge::WAVE_MS };
        let span = edge.levels.len() as i64 * Edge::LEVEL_MS;
        let start = if tail { (track.duration_ms - span).max(0) } else { 0 };
        let n = TrackAnalysis::OVERVIEW_BINS;
        peaks.resize(n, 0);
        let bin = |ms: i64| ((ms as f64 / track.duration_ms as f64 * n as f64) as usize).min(n);
        for ms in (0..span).step_by(step as usize) {
            let v = (255. * envelope(edge, ms as f64).0.sqrt()).round() as u8;
            let lo = bin(start + ms);
            let hi = bin(start + ms + step).max(lo + 1).min(n);
            for peak in &mut peaks[lo..hi] { *peak = (*peak).max(v); }
        }
    }
    normalize(peaks)
}

// The overview stands alone. Use its available height even for quiet recordings.
// In the transition, both decks instead share one reference.
fn normalize(mut peaks: Vec<u8>) -> Vec<u8> {
    if let Some(peak) = peaks.iter().copied().max().filter(|&v| v > 0) {
        for v in &mut peaks { *v = (u16::from(*v) * 255 / u16::from(peak)) as u8; }
    }
    peaks
}

fn cues(p: &TransitionPlan) -> Vec<MixCue> {
    use MixMove::*;
    let mut list = Vec::new();
    let time = |t: i64| t.clamp(0, p.duration_ms) as i32;
    let mut add = |t: i64, end: i64, action, hz: Option<(f32, f32)>| list.push(MixCue {
        at_ms: time(t), end_ms: time(end.max(t)), action,
        from_hz: hz.map(|(a, _)| a.round() as i32), to_hz: hz.map(|(_, b)| b.round() as i32),
    });
    let fade_end = if p.in_fade_start_ms < 0 || p.in_fade_end_ms < p.in_fade_start_ms { p.duration_ms } else { p.in_fade_end_ms };
    add(p.in_heard_ms(), fade_end, Blend, None);
    if let Some(r) = p.roll { add(r.start_ms, r.end_ms, Roll, None); }
    for s in [p.high_pass, p.low_pass, p.in_high_pass, p.in_low_pass].into_iter().flatten() {
        add(s.start_ms, s.end_ms, Filter, Some((s.from_hz, s.to_hz)));
    }
    if let Some(e) = p.echo { add(e.send.map_or(0, |w| w.start_ms), e.send.map_or(p.duration_ms, |w| w.end_ms), Echo, None); }
    if let Some(r) = p.reverb { add(r.send.start_ms, r.send.end_ms, Reverb, None); }
    if let Some(b) = p.brake { add(b.start_ms, b.start_ms + b.len_ms, Brake, None); }
    if let Some(l) = p.out_loop { add(p.wall_of_out_song(l.at_ms as f64) as i64, 0, Loop, None); }
    if p.in_loop.is_some() { add(p.in_delay_ms, 0, Loop, None); }
    if let Some(s) = p.bass_swap { add(s.at_ms, s.at_ms + s.len_ms, BassSwap, Some((s.cut_hz, s.cut_hz))); }
    let handoff = crossover_ms(p);
    add(handoff, handoff, Handoff, None);
    list.sort_by_key(|c| c.at_ms);
    // A roll and sweep often start together. Keep independent actions, including
    // a simultaneous bass swap and handoff, on their own clocks.
    let mut result: Vec<MixCue> = Vec::new();
    for cue in list {
        if let Some(last) = result.iter_mut().rev().take_while(|l| cue.at_ms - l.at_ms < 80)
            .find(|l| matches!((l.action, cue.action), (Roll, Filter) | (Filter, Roll))) {
            last.action = RollFilter;
            last.end_ms = last.end_ms.max(cue.end_ms);
            if cue.action == Filter { last.from_hz = cue.from_hz; last.to_hz = cue.to_hz; }
        } else {
            result.push(cue);
        }
    }
    result
}

fn envelope(edge: &Edge, ms: f64) -> (f64, f64) {
    if ms < 0.0 { return (0., 0.); }
    let i = ms as usize / Edge::WAVE_MS as usize;
    if let Some(&v) = edge.waveform.get(i) {
        let level = v >> 3;
        let amplitude = if level == 0 { 0. } else { 10f64.powf((level as f64 - 31.) / 10.) };
        return (amplitude, (v & 7) as f64 / 7.);
    }
    // Older rows have 200 ms levels. Never invent individual hits between them.
    let i = i / Edge::WAVE_PER_LEVEL;
    let Some(&v) = edge.levels.get(i) else { return (0., 0.) };
    let bass = edge.bass_percent.get(i).filter(|&&b| b <= 100).map_or(0., |&b| b as f64 / 100.);
    (10f64.powf(-(v as f64) / 40.), bass)
}

fn filter(sweeps: [Option<Sweep>; 2], t: f64) -> u8 {
    for s in sweeps.into_iter().flatten() {
        if t < s.start_ms as f64 || t > s.end_ms as f64 || s.end_ms <= s.start_ms { continue; }
        let x = (t - s.start_ms as f64) / (s.end_ms - s.start_ms) as f64;
        let y = x * x * (3. - 2. * x);
        return 1 + (254. * if s.to_hz > s.from_hz { y } else { 1. - y }) as u8;
    }
    0
}

/// The planner can add fine tuning to a key change. Even an 80-cent
/// adjustment can be tuning alone, so rounding the total would mislabel it.
fn key_change(p: &TransitionPlan, out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>) -> Option<i32> {
    let mut shift = p.in_key?.semitones;
    if shift.fract() != 0. {
        shift -= out?.tail.as_ref()?.tuning - inc?.head.as_ref()?.tuning;
    }
    let steps = shift.round();
    (steps != 0. && (shift - steps).abs() < 0.001).then_some(steps as i32)
}

fn lanes(p: &TransitionPlan, out: (Song, Option<&TrackAnalysis>), inc: (Song, Option<&TrackAnalysis>)) -> (MixLane, MixLane, Vec<i32>) {
    let len = p.duration_ms as f64;
    let n = (p.duration_ms as usize / 10).clamp(256, 8192);
    let gains = deck_gains(p);
    let shares = nori_mix::automix::mixer::deck_bass(p);
    let shift = key_change(p, out.1, inc.1);
    let mut beats = Vec::new();
    let mut peak = 0.01f64;
    let mut lane = |(song, track): (Song, Option<&TrackAnalysis>), incoming: bool| {
        let bpm = track.map_or(0., |a| {
            let end = if incoming { a.intro_bpm } else { a.outro_bpm };
            if end > 0. { end } else { a.bpm }
        });
        if let Some(a) = track.filter(|_| beats.is_empty()) {
            let grid = if incoming { &a.intro_beats } else { &a.outro_beats };
            for b in grid {
                let t = if incoming { p.wall_of_in_song((b.at_ms - p.in_start_ms) as f64) } else { p.wall_of_out_heard((b.at_ms - p.out_start_ms) as f64) };
                if t > 0. && t < len { beats.push(t as i32); }
            }
        }
        let edge = track.and_then(|a| if incoming { a.head.as_ref() } else { a.tail.as_ref() });
        let span = edge.map_or(0, |e| e.levels.len() as i64 * Edge::LEVEL_MS);
        let duration = track.map_or(0, |a| a.duration_ms);
        let origin = if incoming { 0 } else { (duration - span).max(0) };
        let peaks = track.map_or(&[][..], |a| a.overview.as_slice());
        let measured = |ms: f64| {
            if let Some(e) = edge.filter(|_| (origin as f64..(origin + span) as f64).contains(&ms)) {
                return envelope(e, ms - origin as f64);
            }
            // Long blends can leave the detailed first or last minute. The
            // overview has level there but no information about the bass.
            if !(0.0..duration as f64).contains(&ms) { return (0., 0.); }
            let bin = (ms * peaks.len() as f64 / duration as f64) as usize;
            peaks.get(bin).map_or((0., 0.), |&v| ((v as f64 / 255.).powi(2), 0.))
        };
        let filters = if incoming { [p.in_high_pass, p.in_low_pass] } else { [p.high_pass, p.low_pass] };
        let steps = (p.duration_ms as usize).div_ceil(100).clamp(1, 1024);
        let readings = (0..=steps).map(|i| {
            let t = i as f64 * len / steps as f64;
            let song_ms = deck_source_ms(p, incoming, t).map(|ms| ms.round() as i32);
            let (a, b) = gains(t);
            let gain = if incoming { b } else { a };
            let gain_db = (song_ms.is_some() && gain > 0.00001).then(|| (20. * gain.log10()).round() as i32);
            MixReading { song_ms, gain_db }
        }).collect();
        let analysis = track.and_then(|a| analysis(a, if incoming { shift } else { None }));
        let mut solo = track.map(overview).unwrap_or_default();
        if duration > 0 {
            let cut = if incoming { incoming_at(p, len) } else { p.out_start_ms };
            let bin = (cut.clamp(0, duration) as f64 / duration as f64 * solo.len() as f64).round() as usize;
            if incoming { solo.drain(..bin); } else { solo.truncate(bin); }
        }
        let mut lane = MixLane { solo, song: song.into(), analysis, readings, source: vec![], bpm: bpm.round() as i32, wave: vec![], upper: vec![], volume: vec![], bass: vec![], filter: vec![] };
        let mut sound = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let t = i as f64 * len / n as f64;
            let (a, b) = gains(t);
            let gain = if incoming { b } else { a };
            lane.volume.push((gain.sqrt() * 200.).round() as u8);
            let bass = if let Some((a, b)) = shares(t) {
                let share = if incoming { b } else { a };
                lane.bass.push((share * 255.).round() as u8);
                share
            } else { 1. };
            if filters.iter().any(Option::is_some) { lane.filter.push(filter(filters, t)); }
            if span == 0 && peaks.is_empty() { continue; }
            let (amp, low) = deck_source_ms(p, incoming, t).map_or((0., 0.), measured);
            let above = amp * (1. - low).sqrt() * gain;
            let whole = above.hypot(amp * low.sqrt() * bass * gain);
            peak = peak.max(amp).max(whole);
            sound.push((amp, whole, above));
        }
        (lane, sound)
    };
    let out = lane(out, false);
    let inc = lane(inc, true);
    let finish = |(mut lane, sound): (MixLane, Vec<(f64, f64, f64)>)| {
        let scale = |v: f64| (255. * (v / peak).sqrt()).round() as u8;
        for (amp, whole, above) in sound {
            lane.source.push(scale(amp));
            lane.wave.push(scale(whole));
            lane.upper.push(scale(above));
        }
        lane
    };
    (finish(out), finish(inc), beats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_mix::automix::plan::plan;
    use nori_audio::types::{BassSwap, KeyShift, Roll};

    #[test]
    fn tuning_between_recordings_does_not_change_the_key_name() {
        let a = TrackAnalysis { tail: Some(Edge { tuning: 0.4, ..Default::default() }), ..Default::default() };
        let b = TrackAnalysis { head: Some(Edge { tuning: -0.4, ..Default::default() }), ..Default::default() };
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.in_key = Some(KeyShift { semitones: 0.8, ramp_ms: 2_000 });
        assert_eq!(key_change(&p, Some(&a), Some(&b)), None);
        p.in_key = Some(KeyShift { semitones: -0.2, ramp_ms: 2_000 });
        assert_eq!(key_change(&p, Some(&a), Some(&b)), Some(-1));
        assert_eq!(key_change(&p, None, Some(&b)), None);
    }

    #[test]
    fn only_the_incoming_deck_uses_the_planned_key_shift() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.in_key = Some(KeyShift { semitones: 2., ramp_ms: 2_000 });
        let a = TrackAnalysis {
            duration_ms: 200_000, key: 8, key_confidence: 0.87, bpm: 121.7, intro_bpm: 120.,
            bpm_confidence: 0.96, beats_per_bar: 4, lufs: -11.2, intro_end_ms: 15_000, drop_ms: 32_000,
            vocal_start_ms: 0, vocal_end_ms: 190_000, outro_start_ms: 184_000, ..Default::default()
        };
        let (left, right, _) = lanes(&p, (Song::default(), Some(&a)), (Song::default(), Some(&a)));
        assert!(left.analysis.unwrap().shifted_key.is_none());
        let facts = right.analysis.unwrap();
        let k = facts.key.unwrap();
        assert_eq!((k.note.as_str(), k.camelot.as_str(), k.confidence, k.tentative), ("Am", "8A", 87, false));
        let shifted = facts.shifted_key.unwrap();
        assert_eq!((shifted.note.as_str(), shifted.camelot.as_str()), ("Bm", "10A"));
        assert_eq!((right.bpm, facts.bpm, facts.tempo_confidence), (120, Some(121.7), Some(96)));
        assert_eq!((facts.beats_per_bar, facts.lufs), (Some(4), Some(-11.2)));
        assert_eq!((facts.first_vocal_ms, facts.last_vocal_ms), (Some(0), Some(190_000)));
        assert_eq!((facts.intro_end_ms, facts.drop_ms, facts.outro_start_ms), (Some(15_000), Some(32_000), Some(184_000)));
    }

    #[test]
    fn missing_measurements_are_omitted_and_uncertain_keys_are_marked() {
        let mut a = TrackAnalysis {
            duration_ms: 60_000, bpm: f64::NAN, key: 42, key_confidence: 1., lufs: -70.,
            silence_start_ms: 100, intro_end_ms: 100, drop_ms: 80_000, vocal_start_ms: 45_000,
            vocal_end_ms: 20_000, outro_start_ms: 60_000, ..Default::default()
        };
        assert!(analysis(&a, None).is_none());
        a.key = 20;
        a.key_confidence = 0.2;
        assert!(analysis(&a, None).unwrap().key.unwrap().tentative);
        a.key_confidence = 0.;
        assert!(analysis(&a, None).is_none());
    }

    #[test]
    fn roll_and_sweep_share_a_marker_but_the_bass_has_its_own_clock() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.duration_ms = 8_000;
        p.roll = Some(Roll { start_ms: 2_000, end_ms: 6_000, beat_ms: 500., incoming: false, solo_finish: false });
        p.high_pass = Some(Sweep { start_ms: 2_006, end_ms: 6_000, from_hz: 40., to_hz: 300. });
        p.bass_swap = Some(BassSwap { at_ms: 5_879, len_ms: 121, cut_hz: 180. });
        p.takeover_ms = Some(5_880);
        let points = cues(&p);
        assert_eq!((points[1].from_hz, points[1].to_hz, points[1].end_ms), (Some(40), Some(300), 6_000));
        assert_eq!(points.iter().map(|c| (c.at_ms, c.action)).collect::<Vec<_>>(),
            [(0, MixMove::Blend), (2_000, MixMove::RollFilter), (5_879, MixMove::BassSwap), (5_880, MixMove::Handoff)]);
        let (a, b, _) = lanes(&p, (Song::only_id("a".into()), None), (Song::only_id("b".into()), None));
        assert!(a.wave.is_empty() && b.wave.is_empty(), "no invented waveform for an unmeasured fade");
        assert_eq!((a.bass[587], b.bass[587], a.bass[600], b.bass[600]), (255, 0, 0, 255));
        assert_eq!(a.readings[43].song_ms, Some(p.out_start_ms as i32 + 2_050));
        assert_eq!((a.filter[200], a.filter[201], a.filter[600], a.filter[601]), (0, 1, 255, 0));
        assert_eq!(deck_source_ms(&p, false, 4_300.), Some(p.out_start_ms as f64 + 2_050.));
    }

    #[test]
    fn delayed_entries_and_brakes_use_the_audible_source_time() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.in_delay_ms = 500;
        p.brake = Some(nori_audio::types::Brake { start_ms: 1000, len_ms: 2000 });
        assert_eq!(deck_source_ms(&p, true, 499.), None);
        assert_eq!(deck_source_ms(&p, true, 500.), Some(p.in_start_ms as f64));
        assert_eq!(cues(&p)[0].at_ms, 500);
        let (out, inc, _) = lanes(&p, (Song::default(), None), (Song::default(), None));
        assert_eq!(inc.readings[0].song_ms, None);
        assert!(out.readings.last().unwrap().song_ms.is_none());
        let stopped = deck_source_ms(&p, false, 2999.).unwrap();
        assert!((stopped - p.out_start_ms as f64 - 1000. - p.brake.unwrap().read_ms()).abs() < 1.);
        assert_eq!(deck_source_ms(&p, false, 3000.), None);
    }

    #[test]
    fn a_legacy_measurement_keeps_its_bass_and_level_without_inventing_peaks() {
        let edge = Edge { levels: vec![40, 0], bass_percent: vec![75, 255], ..Default::default() };
        assert_eq!(envelope(&edge, 199.), (0.1, 0.75));
        assert_eq!(envelope(&edge, 200.), (1., 0.));
        assert_eq!(envelope(&edge, 400.), (0., 0.));
    }

    #[test]
    fn the_whole_song_covers_blends_outside_the_detailed_ends() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.out_start_ms = 134_000;
        p.duration_ms = 12_000;
        let edge = Edge { levels: vec![0; Edge::LEVELS], ..Default::default() };
        let a = TrackAnalysis { duration_ms: 200_000, tail: Some(edge), overview: vec![90; TrackAnalysis::OVERVIEW_BINS], ..Default::default() };
        let (out, _, _) = lanes(&p, (Song::default(), Some(&a)), (Song::default(), None));
        assert_eq!((out.source[0], out.source[599], out.source[600]), (90, 90, 255));
    }

    #[test]
    fn both_decks_keep_the_same_level_reference_and_the_unfaded_source() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.out_start_ms = 196_000;
        p.duration_ms = 4_000;
        let edge = |level| Some(Edge { levels: vec![level; 20], ..Default::default() });
        let a = TrackAnalysis { duration_ms: 200_000, tail: edge(0), ..Default::default() };
        let b = TrackAnalysis { duration_ms: 200_000, head: edge(40), ..Default::default() };
        let (out, inc, _) = lanes(&p, (Song::only_id("a".into()), Some(&a)), (Song::only_id("b".into()), Some(&b)));
        assert_eq!((out.source[0], inc.source[0], inc.wave[0]), (255, 81, 0));
        assert!(inc.wave.iter().all(|&v| v <= 81), "a quiet entrance must stay quiet");
        assert_eq!(overview(&TrackAnalysis { overview: vec![0, 12, 24], ..Default::default() }), [0, 127, 255]);
        let old = overview(&TrackAnalysis { duration_ms: 200_000, head: edge(40), tail: edge(0), ..Default::default() });
        assert_eq!((old[0], old[512], old[1023]), (81, 0, 255));
    }

    #[test]
    fn a_preview_tracks_both_queue_entries_across_takeover_and_edits() {
        let session = crate::playlist::tests::session(&["a", "b", "a", "b"], 0);
        let a = ItemKey::own("a");
        let b = ItemKey::own("b");
        session.register(["a", "b"].map(|id| Song { duration: 200, ..Song::only_id(id.into()) }).to_vec());
        session.window();
        let seq = session.playlist(|p| p.seqs()[0]);
        session.planner.handed(&a, &b, &plan(None, None, 200_000, 200_000, &Default::default()));
        session.planner.plan_for(&a, seq).unwrap();
        let solo = session.mix_screen(0, Some(a.clone()), false, None).unwrap();
        assert_eq!(solo.seq, seq);
        assert!(solo.mix.is_none() && solo.waveform.is_empty());
        assert!(session.mix_screen(1, Some(a.clone()), false, None).is_none());
        let next = session.mix_screen(1, Some(a.clone()), false, Some(0)).unwrap();
        assert_eq!(next.mix.unwrap().to_seq, next.seq);
        assert!(session.mix_screen(3, Some(a.clone()), false, Some(0)).is_none());
        let preview = session.mix_screen(0, Some(a.clone()), true, None).unwrap().mix.unwrap();
        let times = || session.planner.mix_times(preview.from_seq, preview.to_seq);
        assert_eq!(times(), Some((preview.start_ms, i64::from(preview.duration_ms))));
        let other = session.playlist(|list| list.seqs()[3]);
        assert_eq!(session.planner.mix_times(preview.from_seq, other), None);
        let waiting = session.mix_screen(0, None, true, None).unwrap();
        assert_eq!(waiting.page, MixPage::Preview, "a plan arriving while open is shown immediately");
        let target = |x| session.mix_seek(preview.from_seq, preview.to_seq, x).unwrap();
        assert_eq!(target(0.), MixSeek { index: 0, ms: 0 });
        assert_eq!(target(0.125).ms, preview.start_ms / 2);
        assert_eq!(target(0.25).ms, preview.start_ms);
        assert_eq!(target(0.5).ms, preview.start_ms + preview.duration_ms as i64 / 2);
        assert_eq!(target(0.75).index, 1);
        assert_eq!(target(1.), MixSeek { index: 1, ms: 200_000 });
        assert_eq!(waiting.mix.unwrap().to_seq, preview.to_seq);
        assert_eq!(session.mix_screen(0, Some(b.clone()), false, Some(0)).unwrap().mix.unwrap().from_seq, preview.from_seq);
        assert!(session.mix_screen(0, Some(b), true, None).is_none());
        assert!(session.mix_screen(2, Some(a.clone()), true, None).unwrap().mix.is_none());
        session.move_range(3, 4, 1);
        assert!(session.mix_seek(preview.from_seq, preview.to_seq, 0.9).is_none());
        assert!(session.mix_screen(0, Some(a), true, None).unwrap().mix.is_none(), "same song, different next entry");
    }
}
