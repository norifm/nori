pub use nori_audio::types::*;

#[cfg(test)]
mod tests {
    use super::{BassSwap, Bend, InLoop, MixMarks, MixSpan, Rate, Roll, Sweep, TransitionPlan};

    fn overlap() -> TransitionPlan {
        let mut p = crate::automix::plan::plan(None, None, 60_000, 60_000, &Default::default());
        (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (8_000, 4_000, 8_000, 1_000, 3_000);
        p
    }

    #[test]
    fn mixes_on_the_seek_bar() {
        let span = |start_ms, length_ms| Some(MixSpan { start_ms, length_ms });
        let cases = [
            (None, span(30_000, 10_000), 40_000, (0.0, 0.75)),
            (None, span(30_000, 20_000), 40_000, (0.0, 0.75)),
            (None, span(20_000, 5_000), 40_000, (0.0, 0.5)),
            (Some(10_000), None, 40_000, (0.25, 1.0)),
            (Some(10_000), span(30_000, 10_000), 40_000, (0.25, 0.75)),
            (Some(25_000), span(20_000, 5_000), 40_000, (0.5, 0.5)),
            (Some(10_000), span(10_000, 5_000), 0, (0.0, 1.0)),
            (Some(-5), span(50_000, 5_000), 40_000, (0.0, 1.0)),
        ];
        for (mix_in, mix_out, duration_ms, (into, out)) in cases {
            assert_eq!(MixMarks::of(mix_in, mix_out, duration_ms), MixMarks { into, out }, "{mix_in:?} {mix_out:?} of {duration_ms}");
        }
    }

    /// A file a little short moves only the end of the mix: what goes by the beat before that stays where it was, and
    /// nothing outlasts the song.
    #[test]
    fn a_mix_cut_short_draws_in_only_its_end() {
        let mut p = overlap();
        p.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 500, cut_hz: 200.0 });
        p.low_pass = Some(Sweep { start_ms: 7_000, end_ms: 8_000, from_hz: 20_000.0, to_hz: 300.0 });
        // The song plays on after it.
        p.roll = Some(Roll { start_ms: 3_000, end_ms: 3_900, beat_ms: 450.0, incoming: false, solo_finish: false });
        p.in_loop = Some(InLoop { ms: 1_900, repeats: 2 });
        p.bend = Some(Bend { start_ms: 2_000, end_ms: 8_000 });
        p.out_rates = vec![Rate { at_ms: 0.0, speed: 1.0 }, Rate { at_ms: 8_000.0, speed: 1.02 }];
        let mut q = p.clone();
        q.cut_short(7_899.5, 0.0);
        assert_eq!((q.duration_ms, q.out_fade_start_ms, q.out_fade_end_ms, q.in_fade_start_ms, q.in_fade_end_ms), (7_900, 4_000, 7_900, 1_000, 3_000));
        assert_eq!((q.bass_swap, q.roll, q.in_loop, q.bend, &q.out_rates), (p.bass_swap, p.roll, p.in_loop, p.bend, &p.out_rates));
        assert_eq!(q.low_pass.map(|s| (s.start_ms, s.end_ms)), Some((7_000, 7_900)));
        // The bass changes hands on its beat for as long as the song is there, and before the song's end if it is not: a
        // little sooner for a little missing, and never sooner than the faders are drawn in.
        let short = |end: i64| {
            let mut q = TransitionPlan { kind: super::TransitionKind::BeatMatched, ..p.clone() };
            q.cut_short(end as f64, 0.0);
            (q.bass_swap.map(|s| s.at_ms + s.len_ms).unwrap(), q.out_fade_start_ms)
        };
        for (end, at) in [(6_000, 4_500), (4_500, 4_500), (4_400, 4_300), (2_600, 1_463)] {
            assert_eq!(short(end).0, at, "over at {end}");
        }
        // No millisecond of the file makes another mix of it.
        for end in 100..8_000 {
            let (a, b) = (short(end), short(end + 1));
            assert!((a.0 - b.0).abs() <= 3 && (a.1 - b.1).abs() <= 3, "over at {end}: {a:?}, then {b:?}");
        }
        // Three seconds short, there is one round left and no time to roll into the drop.
        p.cut_short(5_000.0, 0.0);
        assert_eq!((p.duration_ms, p.out_fade_end_ms, p.roll, p.in_loop), (5_000, 5_000, None, Some(InLoop { ms: 1_900, repeats: 1 })));
        assert_eq!(p.bend, Some(Bend { start_ms: 2_000, end_ms: 8_000 }));
    }

    /// However early the song ends and whenever the next is due, the faders and the entry are inside the mix, in order,
    /// and the mix is no longer than planned.
    #[test]
    fn a_mix_cut_short_anywhere_holds_together() {
        for delay in (0..=8_000).step_by(400) {
            for (fade_end, tail, sent) in [(8_000, None, None), (5_000, None, None), (5_000, Some(7_000), None), (300, None, None), (5_000, None, Some(4_000))] {
                for end in (0..8_000).step_by(137) {
                    let mut p = overlap();
                    let send = sent.map(|end_ms| super::Window { start_ms: end_ms - 500, end_ms });
                    p.echo = sent.map(|_| super::Echo { delay_ms: 500, feedback: 0.45, wet_db: -5.0, band: None, duck: None, send });
                    (p.in_delay_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (delay, delay, (delay + 2_000).min(8_000));
                    (p.out_fade_start_ms, p.out_fade_end_ms) = (fade_end / 2, fade_end);
                    p.out_tail = tail.map(|end_ms| super::Tail { db: -12.0, end_ms });
                    let room = super::Window { start_ms: 3_000, end_ms: 5_000 };
                    p.reverb = Some(super::Reverb { send: room, decay_s: 3.0, wet_db: -6.0, low_cut_hz: 250.0, freeze_ms: 500, fill_break: false, phrase_db: None, landing_db: None });
                    p.kind = super::TransitionKind::BeatMatched;
                    p.bass_swap = Some(BassSwap { at_ms: 3_500, len_ms: 500, cut_hz: 200.0 });
                    let heard = p.out_heard_until_ms() as i64;
                    p.cut_short(end as f64, 0.0);
                    let what = format!("due at {delay}, heard until {heard}, over at {end}: {p:?}");
                    assert!((0..=8_000).contains(&p.duration_ms) && p.duration_ms >= end.min(heard), "{what}");
                    assert_eq!(p.out_heard_until_ms() as i64, end.min(heard), "{what}");
                    assert!(0 <= p.out_fade_start_ms && p.out_fade_start_ms <= p.out_fade_end_ms, "{what}");
                    assert!(p.in_delay_ms <= p.in_fade_start_ms && p.in_fade_start_ms <= p.in_fade_end_ms && p.in_fade_end_ms <= p.duration_ms, "{what}");
                    assert!(p.in_delay_ms == delay || (delay > end && p.in_delay_ms >= end), "{what}");
                    assert!(p.in_delay_ms - end.min(heard) <= (delay - heard).max(0) + 250, "{what}");
                    let lands = p.bass_swap.map(|s| s.at_ms + s.len_ms).unwrap();
                    assert!(if (delay..heard).contains(&4_000) && end >= 4_000 { lands == 4_000 } else { lands <= p.duration_ms.max(4_000) }, "{what}");
                    // What is sent never moves. It is left out once the file has none of it, and rings as long as planned.
                    assert_eq!(p.echo.map(|e| e.send), send.filter(|w| w.start_ms < end).map(Some), "{what}");
                    assert!(p.echo.is_none() || p.duration_ms - p.in_delay_ms == 8_000 - delay, "{what}");
                }
            }
        }
    }
}
