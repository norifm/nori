use super::*;
use crate::pcm::Format;
use crate::types::{HeldBack, InLoop};

const RATE: u32 = 44_100;

/// `song` as a file would be read, buffers of 1000 frames, as many as `held` frames of it at hand, those of `hole` lost.
/// `late`: its decoder answers only once it was found not ready.
struct Read {
    song: Vec<i16>,
    rate: u32,
    encoding: Encoding,
    held: usize,
    hole: std::ops::Range<usize>,
    late: Option<bool>,
    next: usize,
    at: usize,
    buf: Vec<u8>,
}

impl Read {
    fn new(song: &[i16], encoding: Encoding) -> Read {
        Read { song: song.to_vec(), rate: RATE, encoding, held: song.len() / 2, hole: 0..0, late: None, next: 0, at: 0, buf: Vec::new() }
    }
}

impl Reading for Read {
    fn format(&self) -> Format {
        Format { rate: self.rate, channels: 2, encoding: self.encoding }
    }
    fn duration_us(&self) -> i64 {
        (self.song.len() / 2) as i64 * 1_000_000 / i64::from(self.rate)
    }
    fn ready(&mut self) -> bool {
        self.late.as_mut().is_none_or(|answers| std::mem::replace(answers, true))
    }
    fn fill(&mut self) -> bool {
        if self.hole.contains(&self.next) {
            self.next = self.hole.end;
        }
        if self.late.as_mut().is_some_and(|answers| std::mem::replace(answers, false)) && self.next.is_multiple_of(2000) && !self.buf.is_empty() {
            self.buf.clear();
            return true;
        }
        (self.at, self.next) = (self.next, (self.next + 1000).min(self.held));
        self.buf = pcm(&self.song[2 * self.at..2 * self.next], self.encoding);
        self.at < self.next
    }
    fn buffer(&self) -> &[u8] {
        &self.buf
    }
    fn at_us(&self) -> i64 {
        self.at as i64 * 1_000_000 / i64::from(self.rate)
    }
}

fn pcm(song: &[i16], encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Pcm16 => song.iter().flat_map(|x| x.to_le_bytes()).collect(),
        Encoding::Float => song.iter().flat_map(|&x| (f32::from(x) / 32_768.0).to_le_bytes()).collect(),
    }
}

fn song(seconds: usize) -> Vec<i16> {
    (0..seconds * RATE as usize).flat_map(|i| {
        let t = i as f64 / f64::from(RATE);
        let v = [196.0, 392.0, 587.0].iter().map(|hz| 0.1 * (std::f64::consts::TAU * hz * t).sin()).sum::<f64>() * (1.0 + (std::f64::consts::TAU * 2.0 * t).sin());
        [v, 0.8 * v].map(|v| (v * 32_768.0) as i16)
    }).collect()
}

fn mix() -> TransitionPlan {
    let mut m = crate::automix::plan::plan(None, None, 60_000, 60_000, &Default::default());
    (m.duration_ms, m.in_start_ms, m.in_delay_ms, m.tempo_ratio) = (6_000, 2_000, 0, 1.0);
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 1_000, at_ms: 3_000, db: -60.0 });
    m
}

fn worked(passage: &Arc<Passage>, reading: Read) {
    let Some(mut work) = Work::new(passage.clone(), || Some(reading)) else { return };
    while work.step() != Step::Done {}
}

/// A passage that is `kept` as it stands for the song without its singer.
fn passage(kept: impl Fn(i64) -> i16) -> Arc<Passage> {
    let p = Passage::new(Spans::of(&mix()).unwrap().passage());
    let frames = |ms: i64| frame_at(ms * 1000, RATE);
    let samples = (frames(p.from_ms)..frames(p.to_ms)).flat_map(|i| [kept(i); 2]).collect();
    p.made.set(Some(Unsung { rate: RATE, channels: 2, from: frames(p.from_ms), samples })).unwrap();
    p
}

#[test]
fn the_singer_goes_before_the_first_word_and_is_back_when_the_mix_says() {
    let mut m = mix();
    assert_eq!(Spans::of(&m), Some(Spans { out: [2_800.0, 3_000.0], back: [4_600.0, 5_000.0] }));
    assert_eq!(Spans::of(&m).unwrap().passage(), (2_300, 5_500));
    // At the song's own time when it plays faster.
    m.tempo_ratio = 1.1;
    let s = Spans::of(&m).unwrap();
    assert!((s.back[1] - 5_300.0).abs() < 1.0 && (s.out[1] - 3_100.0).abs() < 1.0, "{s:?}");
    // The opening goes round without the singer, who is back only once the song goes on.
    m.tempo_ratio = 1.0;
    m.in_loop = Some(InLoop { ms: 1_500, repeats: 2 });
    assert_eq!(Spans::of(&m).unwrap().back, [3_500.0, 3_900.0]);
    // One gone from the start on is not faded out.
    m.in_loop = None;
    m.held_back.as_mut().unwrap().from_ms = 0;
    assert_eq!(Spans::of(&m).unwrap().out, [2_000.0; 2]);
    m.held_back.as_mut().unwrap().part = Part::Drums;
    assert_eq!(Spans::of(&m), None);
}

/// What is worked out is what the network makes of the song, at the song's own place, whatever the samples are.
#[test]
fn a_passage_is_the_song_at_its_place() {
    let song = song(7);
    for encoding in [Encoding::Pcm16, Encoding::Float] {
        let p = Passage::new((2_300, 5_500));
        worked(&p, Read::new(&song, encoding));
        let u = p.unsung().unwrap();
        assert_eq!((u.rate, u.channels, u.from, u.samples.len()), (RATE, 2, 101_430, 2 * 141_120));
        let (mut power, mut off) = (0.0, 0.0);
        for (x, y) in song[2 * u.from as usize..].iter().zip(&u.samples) {
            let (x, y) = (f64::from(*x), 2.0 * f64::from(*y));
            power += x * x;
            off += (x - y).powi(2);
        }
        // Nobody sings in it: moved by a single frame it would be off by a quarter of that.
        let under = 10.0 * (power / off).log10();
        assert!(under > 20.0, "{under:.1} dB under the song");
    }
}

#[test]
fn a_bad_passage_never_opens_a_song() {
    let mut m = mix();
    m.held_back.as_mut().unwrap().at_ms = i64::MAX;
    assert_eq!(Spans::of(&m), None);
    m.out_unsung_from_ms = Some(-1);
    assert_eq!(Spans::ending(&m), None);
    for range in [(0, i64::MAX), (4_000, 1_000), (0, 100_000), (-1, 200)] {
        let passage = Passage::new(range);
        assert!(Work::new(passage.clone(), || -> Option<Read> { panic!("opened {range:?}") }).is_none());
        assert_eq!(passage.done(), Some(false));
    }
}

#[test]
fn a_high_rate_does_not_make_an_unbounded_passage() {
    let p = Passage::new((0, 40_000));
    let hi_res = || Some(Read { rate: 384_000, ..Read::new(&[], Encoding::Float) });
    assert!(Work::new(p.clone(), hi_res).is_none());
    assert_eq!(p.done(), Some(false));
    let short = Passage::new((0, 2_000));
    assert!(Work::new(short.clone(), hi_res).is_some());
}

#[test]
fn a_tempo_bend_can_end_a_fraction_of_a_millisecond_past_the_last_frame() {
    let song = song(7);
    let mut m = mix();
    m.out_start_ms = 1_000;
    m.out_unsung_from_ms = Some(5_800);
    m.duration_ms = 5_800;
    m.out_fade_start_ms = 4_000;
    m.out_fade_end_ms = m.duration_ms;
    m.bend = Some(crate::types::Bend { start_ms: 0, end_ms: m.duration_ms });
    m.tempo_ratio = 2_900.0 / 3_100.4;
    let s = Spans::ending(&m).unwrap();
    assert_eq!(s.passage().1, 7_001 + SPARE_MS);
    let make = |song: &[i16], held| {
        let p = Passage::new(s.passage());
        worked(&p, Read { held, ..Read::new(song, Encoding::Pcm16) });
        p.done()
    };
    let frames = song.len() / 2;
    assert_eq!(make(&song, frames), Some(true));
    assert_eq!(make(&song[..song.len() - 2], frames - 1), Some(true), "duration rounded to 7000 ms");
    assert_eq!(make(&song, frames - 1), Some(false), "missing bytes before EOF");
    let beyond = Passage::new((5_300, 7_002 + SPARE_MS));
    worked(&beyond, Read::new(&song, Encoding::Pcm16));
    assert_eq!(beyond.done(), Some(false));
}

#[test]
fn a_passage_nobody_wants_or_without_its_bytes_is_given_up() {
    let song = song(7);
    // The bytes at hand end inside it.
    let p = Passage::new((2_300, 5_500));
    worked(&p, Read { held: 4 * RATE as usize, ..Read::new(&song, Encoding::Pcm16) });
    assert!(matches!(p.made.get(), Some(None)));
    // The song ends a moment behind its last word.
    let p = Passage::new((3_900, 7_100));
    worked(&p, Read::new(&song, Encoding::Pcm16));
    assert!(p.unsung().is_some());
    let p = Passage::new((2_300, 5_500));
    let mut work = Work::new(p.clone(), || Some(Read::new(&song, Encoding::Pcm16))).unwrap();
    assert_eq!(work.step(), Step::More);
    p.drop_it();
    assert!(work.step() == Step::Done && matches!(p.made.get(), Some(None)));
    // The player let go of it, before and after it was begun.
    let p = Passage::new((2_300, 5_500));
    let mut work = Work::new(p.clone(), || Some(Read::new(&song, Encoding::Pcm16))).unwrap();
    drop(p);
    assert_eq!(work.step(), Step::Done);
    assert!(Work::new(Passage::new((2_300, 5_500)), || -> Option<Read> { panic!("nobody wants it") }).is_none());
    let p = Passage::new((2_300, 5_500));
    assert!(Work::new(p.clone(), || None::<Read>).is_none() && matches!(p.made.get(), Some(None)));
}

/// The song goes over to itself without the singer and back with no step in it, to the sample where it should, and is
/// itself everywhere else.
#[test]
fn the_singer_goes_and_comes_without_a_click() {
    // Eight thousandths of the song are left without its singer.
    let q = Quiet::new(passage(|_| 4_000), Spans::of(&mix()), RATE, 2).unwrap();
    let at = |ms: i64| (ms * i64::from(RATE) / 1000) as usize;
    for (encoding, gain) in [(Encoding::Pcm16, 1.0), (Encoding::Float, 1.0), (Encoding::Float, 0.5)] {
        let full = [32_768.0, 1.0][usize::from(encoding == Encoding::Float)];
        let mut heard = Vec::new();
        for first in (0..at(7_000)).step_by(777) {
            let us = first as i64 * 1_000_000 / i64::from(RATE);
            let mut buf = pcm(&[16_000; 2 * 777], encoding);
            crate::pcm::scale(&mut buf, encoding, gain);
            assert!(q.touches(us, 777, RATE) || first + 777 <= at(2_800) || first >= at(5_000));
            q.apply(&mut buf, us, gain, encoding);
            heard.extend(match encoding {
                Encoding::Pcm16 => buf.as_chunks::<2>().0.iter().step_by(2).map(|b| f64::from(i16::from_le_bytes(*b)) / full).collect::<Vec<_>>(),
                Encoding::Float => buf.as_chunks::<4>().0.iter().step_by(2).map(|b| f64::from(f32::from_le_bytes(*b))).collect(),
            });
        }
        let (whole, unsung) = (16_000.0 / 32_768.0 * f64::from(gain), 8_000.0 / 32_768.0 * f64::from(gain));
        let is = |ms: i64, v: f64| assert!((heard[at(ms)] - v).abs() < 1e-3, "{encoding:?}: {} at {ms} ms, not {v}", heard[at(ms)]);
        for (ms, v) in [(0, whole), (2_799, whole), (2_900, 0.5 * (whole + unsung)), (3_001, unsung), (4_599, unsung), (4_800, 0.5 * (whole + unsung)), (5_001, whole), (6_900, whole)] {
            is(ms, v);
        }
        let step = heard.windows(2).map(|w| (w[0] - w[1]).abs()).fold(0.0, f64::max);
        assert!(step < 2.0 * (whole - unsung) / at(200) as f64 + 1.0 / 32_768.0, "a step of {step}");
    }
}

#[test]
fn a_passage_of_another_mix_or_format_is_not_played() {
    let p = passage(|_| 0);
    assert!(Quiet::new(p.clone(), Spans::of(&mix()), RATE, 2).is_some());
    assert!(Quiet::new(p.clone(), Spans::of(&mix()), 48_000, 2).is_none() && Quiet::new(p.clone(), Spans::of(&mix()), RATE, 1).is_none());
    // Made again to wait half a second longer it is still there, two seconds longer not.
    let mut m = mix();
    m.held_back.as_mut().unwrap().at_ms += 500;
    assert!(Quiet::new(p.clone(), Spans::of(&m), RATE, 2).is_some());
    m.held_back.as_mut().unwrap().at_ms += 1_500;
    assert!(Quiet::new(p, Spans::of(&m), RATE, 2).is_none());
    assert!(Quiet::new(Passage::new((0, 9_000)), Spans::of(&mix()), RATE, 2).is_none(), "not worked out yet");
}

impl Passage {
    /// One worked out to be silence.
    pub(crate) fn silent(spans: Option<Spans>, rate: u32, channels: usize) -> Arc<Passage> {
        let p = Passage::new(spans.unwrap().passage());
        let frames = |ms: i64| frame_at(ms * 1000, rate);
        let samples = vec![0; (frames(p.to_ms) - frames(p.from_ms)) as usize * channels];
        p.made.set(Some(Unsung { rate, channels, from: frames(p.from_ms), samples })).unwrap();
        p
    }
}

/// A decoder that has yet to answer is waited for, and what a damaged packet left out moves nothing behind it.
#[test]
fn a_passage_keeps_its_place_over_a_wait_and_a_hole() {
    let song = song(7);
    let made = |change: fn(&mut Read)| {
        let mut read = Read::new(&song, Encoding::Pcm16);
        change(&mut read);
        let p = Passage::new((2_300, 5_500));
        worked(&p, read);
        p
    };
    let whole = made(|_| {});
    let late = made(|r| r.late = Some(true));
    assert!(whole.unsung().unwrap().samples == late.unsung().unwrap().samples);
    // Beyond the hole and what the network hears around it, the same again.
    let holed = made(|r| r.hole = 110_000..111_024);
    let behind = 2 * (180_000 - 101_430);
    let (a, b) = (&whole.unsung().unwrap().samples[behind..], &holed.unsung().unwrap().samples[behind..]);
    let off = a.iter().zip(b).map(|(a, b)| (a - b).abs()).max().unwrap();
    assert!(off < 300, "off by {off}");
    assert_eq!(made(|r| r.hole = 110_000..130_000).done(), Some(false));
}

/// The old song's passage runs from its rest to where the mix stops hearing it.
#[test]
fn an_ending_goes_without_its_singer_until_it_is_over() {
    let mut m = mix();
    assert_eq!(Spans::ending(&m), None);
    (m.out_start_ms, m.out_unsung_from_ms) = (50_000, Some(52_000));
    (m.out_fade_start_ms, m.out_fade_end_ms) = (3_000, 6_000);
    let s = Spans::ending(&m).unwrap();
    assert_eq!((s.out, s.passage()), ([52_000.0, 52_200.0], (51_500, 56_500)));
    // Nothing of it is heard any more.
    m.out_unsung_from_ms = Some(56_000);
    assert_eq!(Spans::ending(&m), None);
}
