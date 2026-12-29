//! A read-only view of the local player's plan. Built on request away from playback,
//! using only the two measurements already in the profile.
use crate::Session;
use nori_model::{ItemKey, Song};
use nori_player::automix::mixer::{crossover_ms, deck_gains, deck_source_ms};
use nori_player::types::{Edge, Sweep, TrackAnalysis, TransitionPlan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MixMove {
    Blend, Roll, Filter, RollFilter, BassSwap, Handoff, Echo, Reverb, Brake, Loop,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixCue {
    pub at_ms: i32,
    pub action: MixMove,
}

/// Equally spaced samples including both endpoints. The two envelopes are
/// the whole sound and the part above the bass, after the planned fader.
/// Control curves use 0..255, except that zero on a filter means inactive.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixLane {
    pub song: Song,
    pub bpm: i32,
    pub wave: Vec<u8>,
    pub upper: Vec<u8>,
    pub volume: Vec<u8>,
    pub bass: Vec<u8>,
    pub filter: Vec<u8>,
}

#[derive(Clone, Debug)]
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

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Use the engine's outgoing index through takeover, even when the new
    /// song already has another mix planned. Never fetch a track for a graph.
    pub fn mix_view(&self, from_index: u32, song: ItemKey, live: bool) -> Option<MixView> {
        let (from_seq, to_seq, a, b) = self.playlist(|list| {
            let from = from_index as usize;
            let a = list.ids().get(from)?;
            let to = list.next_of(from, list.repeat())?;
            let b = list.ids().get(to)?;
            if a != &song && (!live || b != &song) { return None; }
            Some((list.seqs()[from], list.seqs()[to], a.clone(), b.clone()))
        })?;
        let plan = self.planner.mix_between(from_seq, to_seq)?;
        if plan.incoming_id != b || (!live && (plan.awaits_analysis || plan.parted.is_some())) { return None; }
        let p = &plan.mixer;
        if p.duration_ms <= 0 || p.duration_ms > i32::MAX as i64 { return None; }
        let left = self.planner.analysis(&a);
        let right = self.planner.analysis(&b);
        let (outgoing, incoming, beats_ms) = lanes(p, (self.song(&a)?, left.as_ref()), (self.song(&b)?, right.as_ref()));
        Some(MixView {
            outgoing, incoming, from_index, from_seq, to_seq,
            start_ms: p.out_start_ms, duration_ms: p.duration_ms as i32, cues: cues(p), beats_ms,
        })
    }
}

fn cues(p: &TransitionPlan) -> Vec<MixCue> {
    use MixMove::*;
    let mut list = Vec::new();
    let mut add = |t: i64, action| list.push(MixCue { at_ms: t.clamp(0, p.duration_ms) as i32, action });
    add(p.in_heard_ms(), Blend);
    if let Some(r) = p.roll { add(r.start_ms, Roll); }
    for s in [p.high_pass, p.low_pass, p.in_high_pass, p.in_low_pass].into_iter().flatten() { add(s.start_ms, Filter); }
    if let Some(e) = p.echo { add(e.send.map_or(0, |w| w.start_ms), Echo); }
    if let Some(r) = p.reverb { add(r.send.start_ms, Reverb); }
    if let Some(b) = p.brake { add(b.start_ms, Brake); }
    if let Some(l) = p.out_loop { add(p.wall_of_out_song(l.at_ms as f64) as i64, Loop); }
    if p.in_loop.is_some() { add(p.in_delay_ms, Loop); }
    if let Some(s) = p.bass_swap { add(s.at_ms, BassSwap); } else { add(crossover_ms(p), Handoff); }
    list.sort_by_key(|c| c.at_ms);
    // A roll and a sweep often differ by just a few milliseconds.
    let mut result: Vec<MixCue> = Vec::new();
    for cue in list {
        if let Some(last) = result.last_mut().filter(|l| cue.at_ms - l.at_ms < 80) {
            match (last.action, cue.action) {
                (Roll, Filter) | (Filter, Roll) => last.action = RollFilter,
                (Blend, _) | (_, BassSwap) => *last = cue,
                _ => {}
            }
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

fn lanes(p: &TransitionPlan, out: (Song, Option<&TrackAnalysis>), inc: (Song, Option<&TrackAnalysis>)) -> (MixLane, MixLane, Vec<i32>) {
    let len = p.duration_ms as f64;
    let n = (p.duration_ms as usize / 10).clamp(256, 8192);
    let gains = deck_gains(p);
    let mut beats = Vec::new();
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
        let origin = if incoming { 0 } else { track.zip(edge).map_or(0, |(a, e)| (a.duration_ms - e.levels.len() as i64 * Edge::LEVEL_MS).max(0)) };
        let filters = if incoming { [p.in_high_pass, p.in_low_pass] } else { [p.high_pass, p.low_pass] };
        let mut lane = MixLane { song, bpm: bpm.round() as i32, wave: vec![], upper: vec![], volume: vec![], bass: vec![], filter: vec![] };
        let mut sound = Vec::with_capacity(n + 1);
        let mut peak = 0.01f64;
        for i in 0..=n {
            let t = i as f64 * len / n as f64;
            let (a, b) = gains(t);
            let gain = if incoming { b } else { a };
            lane.volume.push((gain.sqrt() * 200.).round() as u8);
            let bass = if let Some(s) = p.bass_swap {
                let x = ((t - s.at_ms as f64) / s.len_ms.max(1) as f64).clamp(0., 1.);
                let swap = 0.5 - 0.5 * (x * std::f64::consts::PI).cos();
                let share = if incoming { swap } else { 1. - swap };
                lane.bass.push((share * 255.).round() as u8);
                share
            } else { 1. };
            if filters.iter().any(Option::is_some) { lane.filter.push(filter(filters, t)); }
            let Some(edge) = edge else { continue };
            let (amp, low) = deck_source_ms(p, incoming, t).map_or((0., 0.), |ms| envelope(edge, ms - origin as f64));
            let above = amp * (1. - low).sqrt() * gain;
            let whole = above.hypot(amp * low.sqrt() * bass * gain);
            peak = peak.max(whole);
            sound.push((whole, above));
        }
        let scale = |v: f64| (255. * (v / peak).sqrt()).round() as u8;
        for (whole, above) in sound {
            lane.wave.push(scale(whole));
            lane.upper.push(scale(above));
        }
        lane
    };
    (lane(out, false), lane(inc, true), beats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_player::automix::plan::plan;
    use nori_player::types::{BassSwap, Roll};

    #[test]
    fn roll_and_sweep_share_a_marker_but_the_bass_has_its_own_clock() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.duration_ms = 8_000;
        p.roll = Some(Roll { start_ms: 2_000, end_ms: 6_000, beat_ms: 500., triplet_delay_ms: None, incoming: false });
        p.high_pass = Some(Sweep { start_ms: 2_006, end_ms: 6_000, from_hz: 40., to_hz: 300. });
        p.bass_swap = Some(BassSwap { at_ms: 5_879, len_ms: 121, cut_hz: 180. });
        assert_eq!(cues(&p).iter().map(|c| (c.at_ms, c.action)).collect::<Vec<_>>(),
            [(0, MixMove::Blend), (2_000, MixMove::RollFilter), (5_879, MixMove::BassSwap)]);
        let (a, b, _) = lanes(&p, (Song::only_id("a".into()), None), (Song::only_id("b".into()), None));
        assert!(a.wave.is_empty() && b.wave.is_empty(), "no invented waveform for an unmeasured fade");
        assert_eq!((a.bass[587], b.bass[587], a.bass[600], b.bass[600]), (255, 0, 0, 255));
        assert_eq!((a.filter[200], a.filter[201], a.filter[600], a.filter[601]), (0, 1, 255, 0));
        assert_eq!(deck_source_ms(&p, false, 4_300.), Some(p.out_start_ms as f64 + 2_050.));
    }

    #[test]
    fn delayed_entries_and_brakes_use_the_audible_source_time() {
        let mut p = plan(None, None, 200_000, 200_000, &Default::default());
        p.in_delay_ms = 500;
        p.brake = Some(nori_player::types::Brake { start_ms: 1000, len_ms: 2000 });
        assert_eq!(deck_source_ms(&p, true, 499.), None);
        assert_eq!(deck_source_ms(&p, true, 500.), Some(p.in_start_ms as f64));
        assert_eq!(cues(&p)[0].at_ms, 500);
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
    fn a_preview_tracks_both_queue_entries_across_takeover_and_edits() {
        let session = crate::playlist::tests::session(&["a", "b", "a", "b"], 0);
        let a = ItemKey::own("a");
        let b = ItemKey::own("b");
        session.register(vec![Song::only_id("a".into()), Song::only_id("b".into())]);
        session.window();
        let seq = session.playlist(|p| p.seqs()[0]);
        session.planner.handed(&a, &b, &plan(None, None, 200_000, 200_000, &Default::default()));
        session.planner.plan_for(&a, seq).unwrap();
        let preview = session.mix_view(0, a.clone(), false).unwrap();
        assert_eq!(session.mix_view(0, b.clone(), true).unwrap().from_seq, preview.from_seq);
        assert!(session.mix_view(0, b, false).is_none());
        assert!(session.mix_view(2, a.clone(), false).is_none());
        session.move_range(3, 4, 1);
        assert!(session.mix_view(0, a, false).is_none(), "same song, different next entry");
    }
}
