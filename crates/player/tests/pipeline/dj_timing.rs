//! Where the two decks of a mix are heard, against the times the plan gives them: clicks on the left channel for the
//! old song and on the right for the new one, found in what the simulated card played. The expected times are
//! integrated here from the speeds a plan states, never asked of the plan's own clocks.

use nori_player::automix::analysis::Analyzer;
use nori_player::automix::plan::plan;
use nori_player::engine::{Host, Plan};
use nori_player::key::ItemKey;
use nori_player::pipeline::{self, Player, Songs};
use nori_player::played::{PickupFallback, PickupRender, Reached, Step, Trace};
use nori_player::playlist::Playlist;
use nori_player::sim::{Audio, AudioTrack, Track, Tracks, STEP_MS};
use nori_player::types::{
    AutoMixSettings, BarProfile, BassSwap, Beat, Bend, Brake, Duck, Echo, FadeCurve, Glide, HeldBack, InLoop, MixStyle, OutLoop, Part, Rate, Reverb, Roll, TrackAnalysis, TransitionKind,
    TransitionPlan, Window,
};

use crate::common::*;

/// The old song's length, where its mix starts and where in the new song it starts, s.
const A_S: f64 = 34.0;
const OUT_START_S: f64 = 20.0;
const IN_START_S: f64 = 2.0;
/// The mix's length, s.
const MIX_S: f64 = 8.0;
/// Between two clicks, s: no divisor of the stretcher's hop or block.
const EVERY_S: f64 = 0.437;
/// The level a click is told from the stretcher's smear by, 16-bit.
const HEARD: i32 = 1_000;
/// The stretcher's crossing ([`nori_player::automix::stretch::Stretcher::entry_frames`]), rounded up, s.
const CROSSING_S: f64 = 0.17;
/// How far a click may be from its time, ms: what the vocoder's own rounding leaves of one. Varispeed has none.
const VOCODER_MS: f64 = 0.2;
const VARISPEED_MS: f64 = 0.03;

/// Hands out one plan from song `a` into `b`.
struct Planned {
    plan: Option<TransitionPlan>,
    now_ms: i64,
    log: Vec<String>,
    trace: Option<Trace>,
}

impl Host for Planned {
    fn mix_step(&mut self, from: u64, step: Step) {
        if let Some(trace) = &mut self.trace {
            trace.step(from, step);
        }
    }
    fn plan_for(&mut self, outgoing: &ItemKey, _: u64) -> Option<Plan> {
        let mixer = self.plan.clone().filter(|_| outgoing.id == "a")?;
        Some(Plan { incoming_id: ItemKey::own("b"), mixer, awaits_analysis: false, parted: None })
    }
    fn wants_analysis(&mut self, _: &ItemKey) -> Option<u64> {
        None
    }
    fn analysed(&mut self, _: &ItemKey, _: Analyzer, _: usize, _: u64, _: u32) {}
    fn log(&mut self, message: &str) {
        self.log.push(message.to_string());
    }
    fn now_ms(&self) -> i64 {
        self.now_ms
    }
}

impl pipeline::App for Planned {
    fn clock(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }
    fn auto_mix(&self) -> bool {
        true
    }
    fn window<S: Songs>(&mut self, _: &S, _: &[ItemKey], _: &[u64], _: bool) {}
}

type Rig = Player<Tracks, AudioTrack, Planned, Playlist>;

/// A deck's speed over the mix: (s into the mix, song s per s), linear between them, flat outside.
#[derive(Clone)]
struct Speed(Vec<(f64, f64)>);

impl Speed {
    fn flat(speed: f64) -> Speed {
        Speed(vec![(0.0, speed)])
    }

    /// Song time played `t` s into the mix.
    fn song(&self, t: f64) -> f64 {
        let k = &self.0;
        let mut song = t.min(k[0].0) * k[0].1;
        for w in k.windows(2) {
            let ((t0, v0), (t1, v1)) = (w[0], w[1]);
            if t > t0 && t1 > t0 {
                let d = t.min(t1) - t0;
                song += d * v0 + 0.5 * d * d * (v1 - v0) / (t1 - t0);
            }
        }
        let last = k[k.len() - 1];
        song + (t - last.0).max(0.0) * last.1
    }

    /// When `song` s have been played: [`Speed::song`] halved down to.
    fn wall(&self, song: f64) -> f64 {
        let (mut lo, mut hi) = (0.0, 200.0);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if self.song(mid) < song { lo = mid } else { hi = mid }
        }
        lo
    }
}

/// How the mix is come to.
#[derive(Clone)]
enum Come {
    /// Played from the song's start with the plan known.
    Through,
    /// A seek of the old song to this place, s.
    Seek(f64),
    /// Another plan (or none) until this many s were heard.
    Replan(Option<Box<TransitionPlan>>, f64),
    /// The plan known from the start, and another asked for once this many s were heard: too late to change anything.
    Kept(Box<TransitionPlan>, f64),
}

#[derive(Clone)]
struct Case {
    name: String,
    plan: TransitionPlan,
    out: Speed,
    inc: Speed,
    come: Come,
    a_secs: f64,
    /// The old song's sample rate, so the output's.
    rate: u32,
    b_rate: u32,
    /// Both songs as float samples, and so the output.
    float: bool,
    /// Where the new song's clicks are, s of it: every [`EVERY_S`] unless given.
    b_clicks: Option<Vec<f64>>,
}

fn blank() -> TransitionPlan {
    let mut p = blind_plan((A_S * 1000.0) as i64, 30_000, 8.0);
    let ms = |s: f64| (s * 1000.0) as i64;
    p.kind = TransitionKind::BeatMatched;
    (p.out_start_ms, p.in_start_ms, p.duration_ms) = (ms(OUT_START_S), ms(IN_START_S), ms(MIX_S));
    p.fade_curve = FadeCurve::Linear;
    // Both decks up nearly throughout, so the clicks of both are there to be found.
    (p.out_fade_start_ms, p.out_fade_end_ms) = (ms(MIX_S) - 60, ms(MIX_S));
    (p.in_fade_start_ms, p.in_fade_end_ms) = (0, 60);
    p
}

fn case(name: &str, plan: TransitionPlan, out: Speed, inc: Speed) -> Case {
    Case { name: name.into(), plan, out, inc, come: Come::Through, a_secs: A_S, rate: RATE, b_rate: RATE, float: false, b_clicks: None }
}

fn rates(knots: &[(f64, f64)]) -> Vec<Rate> {
    knots.iter().map(|&(t, speed)| Rate { at_ms: t * 1000.0, speed }).collect()
}

/// The new song at one speed over the mix, eased back over `ramp` s after it.
fn fixed(ratio: f64, ramp: f64) -> Case {
    let mut p = blank();
    (p.tempo_ratio, p.tempo_ramp_ms) = (ratio, (ramp * 1000.0) as i64);
    case("fixed", p, Speed::flat(1.0), Speed(vec![(MIX_S, ratio), (MIX_S + ramp, 1.0)]))
}

/// Both songs bent together to the new one's tempo between `from` and `to`.
fn bend(ratio: f64, from: f64, to: f64) -> Case {
    let mut p = blank();
    p.tempo_ratio = ratio;
    p.bend = Some(Bend { start_ms: (from * 1000.0) as i64, end_ms: (to * 1000.0) as i64 });
    case("bend", p, Speed(vec![(from, 1.0), (to, 1.0 / ratio)]), Speed(vec![(from, ratio), (to, 1.0)]))
}

/// Both songs on knots of their own, as a mix locked beat by beat has them.
fn knots(out: &[(f64, f64)], inc: &[(f64, f64)]) -> Case {
    let mut p = blank();
    p.tempo_ratio = inc[0].1;
    (p.out_rates, p.in_rates) = (rates(out), rates(inc));
    case("knots", p, Speed(out.to_vec()), Speed(inc.to_vec()))
}

/// The old song alone ridden to `to` by `until`, the new one coming in then.
fn glide(to: f64, until: f64, ratio: f64) -> Case {
    let mut c = fixed(ratio, 2.0);
    c.plan.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: (until * 1000.0) as i64 }, to });
    c.plan.in_delay_ms = (until * 1000.0) as i64;
    c.out = Speed(vec![(0.0, 1.0), (until, to)]);
    c.name = "glide".into();
    c
}

impl Case {
    fn named(mut self, name: &str) -> Case {
        self.name = name.into();
        self
    }

    fn with(mut self, f: impl FnOnce(&mut Case)) -> Case {
        f(&mut self);
        self
    }
}

/// A click every [`EVERY_S`] from `first_s` on, s.
fn every(first_s: f64) -> Vec<f64> {
    (0..100).map(|k| first_s + k as f64 * EVERY_S).collect()
}

/// Clicks `at` these s on one channel of `secs` of silence, and where the samples put them.
fn clicks(secs: f64, rate: u32, at: &[f64], channel: usize) -> (Vec<i16>, Vec<f64>) {
    let frames = (secs * rate as f64) as usize;
    let mut x = vec![0i16; frames * 2];
    let at: Vec<usize> = at.iter().map(|s| (s * rate as f64).round() as usize).take_while(|&f| f < frames).collect();
    for &f in &at {
        x[f * 2 + channel] = 16_000;
    }
    (x, at.into_iter().map(|f| f as f64 / rate as f64).collect())
}

/// How far clicks were heard from where they belong: (s into the mix, ms late).
type Late = Vec<(f64, f64)>;

struct Measured {
    out: Late,
    /// The new song within the mix, and after it to where it plays as it is.
    inc: Late,
    after: Late,
}

fn spread(x: &Late) -> (f64, f64) {
    x.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, e)| (lo.min(e), hi.max(e)))
}

fn worst(x: &Late) -> f64 {
    x.iter().map(|&(_, e)| e.abs()).fold(0.0, f64::max)
}

impl Measured {
    /// How late the new song is against the old one, wherever both are heard: what a listener hears as a flam, whatever
    /// the output's own latency.
    fn slip(&self) -> Late {
        let old = |t: f64| self.out.iter().min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs())).expect("the old song is heard").1;
        self.inc.iter().map(|&(t, e)| (t, e - old(t))).collect()
    }

    fn say(&self, name: &str) -> String {
        let of = |x: &Late| if x.is_empty() { "none".into() } else { let (lo, hi) = spread(x); format!("{lo:+.3}..{hi:+.3} ({})", x.len()) };
        format!("{name}: old {}, new {}, after {}, new against old {}", of(&self.out), of(&self.inc), of(&self.after), of(&self.slip()))
    }
}

/// What the card played of `c`, and where in it things are.
struct Played {
    heard: Vec<i16>,
    rate: u32,
    /// Where the clicks are in each song, s.
    clicks: [Vec<f64>; 2],
    /// When the mix would have started, had it been played whole, s of the recording.
    zero: f64,
    /// When the last seek landed, s of the recording and of the old song.
    landed: (f64, f64),
    /// From when on a mix come into late is in step, s of the recording: its stretcher crosses in at the old song's own
    /// speed first, a sixth of a second.
    settled: f64,
    log: Vec<String>,
}

fn play(c: &Case) -> Played {
    let (a, a_at) = clicks(c.a_secs, c.rate, &every(0.113), 0);
    let (b, b_at) = clicks(20.0, c.b_rate, &c.b_clicks.clone().unwrap_or_else(|| every(0.229)), 1);
    play_songs(c, [&a, &b], [a_at, b_at])
}

/// Plays these samples as the case's two songs.
fn play_songs(c: &Case, songs: [&[i16]; 2], clicks: [Vec<f64>; 2]) -> Played {
    let song = |id: &str, rate: u32, x: &[i16]| {
        let floats = || x.iter().map(|&v| v as f32 / 32768.0).collect::<Vec<_>>();
        Track::new(id, if c.float { Audio::pcm_float(rate, 2, &floats()) } else { Audio::pcm(rate, 2, x) })
    };
    let tracks = Tracks { list: vec![song("a", c.rate, songs[0]), song("b", c.b_rate, songs[1])], ..Tracks::default() };
    let mut queue = Playlist::default();
    queue.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let first = if let Come::Replan(p, _) = &c.come { p.as_deref().cloned() } else { Some(c.plan.clone()) };
    let mut p: Rig = Player::build(tracks, queue, Planned { plan: first, now_ms: 0, log: Vec::new(), trace: None }, AudioTrack::new());
    p.play_from(0);
    let run = |p: &mut Rig, secs: f64| {
        for _ in 0..(secs * 1000.0) as i64 / STEP_MS {
            p.sink.advance(STEP_MS * 1000);
            p.turn(p.now_ms + STEP_MS);
            if p.ended() {
                break;
            }
        }
    };
    let (mut zero, mut landed) = (OUT_START_S, (0.0, 0.0));
    match &c.come {
        Come::Through => {}
        Come::Seek(to) => {
            run(&mut p, 2.0);
            landed = (p.sink.heard_frames as f64 / c.rate as f64, *to);
            p.seek((to * 1000.0) as i64);
            let s = to - OUT_START_S;
            zero = landed.0 - if s <= 0.0 { s } else { c.out.wall(s) };
        }
        Come::Replan(_, at) => {
            run(&mut p, *at);
            p.app.plan = Some(c.plan.clone());
            p.replan_ending();
        }
        Come::Kept(other, at) => {
            run(&mut p, *at);
            p.app.plan = Some((**other).clone());
            p.replan_ending();
        }
    }
    run(&mut p, 70.0);
    assert!(p.ended() && p.sink.gaps.is_empty(), "{}: {:?}", c.name, p.sink.gaps);
    let log = p.app.log.clone();
    let late_ms = log.iter().find_map(|l| l.strip_prefix("transition: late hold, ")?.split(' ').next()?.parse::<f64>().ok());
    let settled = match (&c.come, late_ms) {
        (_, None) => 0.0,
        (Come::Seek(_), Some(_)) => landed.0 + CROSSING_S,
        (_, Some(ms)) => OUT_START_S + c.out.song(ms / 1000.0) + CROSSING_S,
    };
    let heard = if c.float { p.sink.heard_floats().iter().map(|v| (v * 32768.0).round() as i16).collect() } else { p.sink.heard_samples() };
    // Read at another rate or format, none of the times below would hold.
    assert_eq!(heard.len() as u64, p.sink.heard_frames * 2, "{}", c.name);
    Played { heard, rate: c.rate, clicks, zero, landed, settled, log }
}

/// Plays `c` and finds its clicks where the plan has them.
fn measure(c: &Case) -> Measured {
    let p = play(c);
    assert!(p.log.iter().any(|l| l.contains("mixing: the next track arrived")), "{}: {:?}", c.name, p.log);
    let after = c.inc.0.last().unwrap().0.max(MIX_S) + 3.0;
    let find = |channel: usize, wall: f64| -> Option<f64> {
        let (at, near) = ((p.zero + wall) * p.rate as f64, (0.06 * p.rate as f64) as i64);
        let level = |f: i64| p.heard.get((f * 2) as usize + channel).map_or(0, |v| (*v as i32).abs());
        let peak = (at as i64 - near..at as i64 + near).max_by_key(|&f| (level(f), std::cmp::Reverse(f)))?;
        (level(peak) > HEARD).then_some((peak as f64 - at) / p.rate as f64 * 1000.0)
    };
    let entered = if let Come::Seek(to) = c.come { c.out.wall((to - OUT_START_S).max(0.0)) } else { 0.0 };
    let late = |channel: usize, walls: &[f64], from: f64, to: f64| -> Late {
        walls
            .iter()
            .filter(|&&t| t > from && t < to)
            .map(|&t| (t, find(channel, t).unwrap_or_else(|| panic!("{}: no click on channel {channel} at {t:.3} s: {:?}", c.name, p.log))))
            .collect()
    };
    let (delay, dur) = (c.plan.in_delay_ms as f64 / 1000.0, c.plan.duration_ms as f64 / 1000.0);
    let out_walls: Vec<f64> = p.clicks[0].iter().flat_map(|s| c.out_walls(s - OUT_START_S)).collect();
    let in_walls: Vec<f64> = p.clicks[1].iter().flat_map(|s| c.in_walls(s - IN_START_S)).collect();
    // Its clicks right after it comes in are still under its fade.
    let edge = 0.08;
    // A file that ends before the mix does takes the mix's end with it.
    let ends = c.out.wall(c.a_secs - OUT_START_S);
    let old_to = dur.min(ends) - edge;
    // Speeds of their own run on past that as planned; a fixed one eases back sooner.
    let after = if ends >= dur || c.plan.bend.is_some() || !c.plan.in_rates.is_empty() { after } else { 0.0 };
    Measured {
        out: late(0, &out_walls, entered + edge, old_to),
        inc: late(1, &in_walls, entered.max(delay) + edge, old_to),
        after: late(1, &in_walls, dur, after),
    }
}

impl Played {
    /// Every click on `channel` from `from` s of the recording on, s.
    fn hits(&self, channel: usize, from: f64) -> Vec<f64> {
        let (rate, frames) = (self.rate as f64, self.heard.len() / 2);
        let level = |f: usize| (self.heard[f * 2 + channel] as i32).abs();
        let (mut f, mut at, near) = ((from * rate) as usize, Vec::new(), (0.1 * rate) as usize);
        while f < frames {
            if level(f) <= HEARD {
                f += 1;
                continue;
            }
            let end = (f + near).min(frames);
            at.push((f..end).max_by_key(|&k| (level(k), std::cmp::Reverse(k))).unwrap() as f64 / rate);
            f = end + near;
        }
        at
    }
}

/// Beat against beat: how late (ms) each click of the new song comes against the place in the old one the plan pairs it
/// with, whatever became of the speeds and the length of the mix. (s of the recording, ms)
fn paired(c: &Case) -> (Late, Played) {
    let p = play(c);
    // The old song's clicks run on from the start or the seek, the new one's to its end.
    let old: Vec<(f64, f64)> = p.hits(0, p.landed.0).into_iter().zip(p.clicks[0].iter().copied().filter(|&s| s >= p.landed.1)).collect();
    let new = p.hits(1, 0.0);
    let first = p.clicks[1].len() - new.len();
    let slips = new
        .iter()
        .zip(&p.clicks[1][first..])
        .filter_map(|(&t, &s)| {
            let i = old.partition_point(|o| o.0 <= t);
            let (o0, o1) = (old.get(i.checked_sub(1)?)?, old.get(i)?);
            let place = o0.1 + (o1.1 - o0.1) * (t - o0.0) / (o1.0 - o0.0);
            let meant = OUT_START_S + c.out.song(c.in_walls(s - IN_START_S)[0]);
            Some((t, (place - meant) * 1000.0))
        })
        .collect();
    (slips, p)
}

impl Case {
    /// Where song s `s` past the mix's start in the old song is heard, s into the mix, each time it is.
    fn out_walls(&self, s: f64) -> Vec<f64> {
        if s < 0.0 {
            return Vec::new();
        }
        match self.plan.out_loop {
            Some(l) => {
                let (at, len) = (l.at_ms as f64 / 1000.0, l.ms as f64 / 1000.0);
                match s {
                    s if s < at => vec![s],
                    s if s < at + len => (0..=l.rounds.unwrap()).map(|k| s + k as f64 * len).collect(),
                    s => vec![s + l.rounds.unwrap() as f64 * len],
                }
            }
            None => vec![self.out.wall(s)],
        }
    }

    /// The same of the new song, past where it starts.
    fn in_walls(&self, s: f64) -> Vec<f64> {
        if s < 0.0 {
            return Vec::new();
        }
        let delay = self.plan.in_delay_ms as f64 / 1000.0;
        let wall = |s: f64| self.inc.wall(s + self.inc.song(delay));
        match self.plan.in_loop {
            Some(l) => {
                let len = l.ms as f64 / 1000.0;
                let slice = self.plan.tempo_ratio * len;
                match s {
                    s if s < slice => (0..=l.repeats).map(|k| delay + s / self.plan.tempo_ratio + k as f64 * len).collect(),
                    s => vec![wall(s + l.repeats as f64 * slice)],
                }
            }
            None => vec![wall(s)],
        }
    }
}

/// Plays every case and holds each to `within` ms, saying them all when one is off.
fn hold_to(within: f64, cases: &[Case], off: impl Fn(&Case) -> (f64, String) + Sync) {
    let lines = par_map(cases, off);
    let said: Vec<String> = lines.iter().map(|(off, l)| format!("{} {l}", if *off <= within { "  " } else { "!!" })).collect();
    // Seen with --success-output immediate.
    println!("within {within} ms (ms late, clicks):\n{}", said.join("\n"));
    assert!(lines.iter().all(|(off, _)| *off <= within), "off by more than {within} ms:\n{}", said.join("\n"));
}

/// Old and new against the plan's clock from its first frame on, and against one another.
fn on_the_clock(within: f64, cases: &[Case]) {
    hold_to(within, cases, |c| {
        let m = measure(c);
        assert!(m.out.len() >= 3 && m.inc.len() >= 3, "{}", m.say(&c.name));
        (worst(&m.out).max(worst(&m.inc)).max(worst(&m.after)).max(worst(&m.slip())), m.say(&c.name))
    });
}

/// The two songs against one another. `logged`: what the player says when the case went the way it is here for.
fn on_the_beat(within: f64, logged: Option<&str>, cases: &[Case]) {
    hold_to(within, cases, |c| {
        let (mut slip, p) = paired(c);
        // Whether the beat before one was heard in step.
        slip.retain(|&(t, _)| t >= p.settled + EVERY_S);
        let log = p.log;
        assert!(slip.len() >= 2, "{}: {slip:?} {log:?}", c.name);
        assert!(logged.is_none_or(|w| log.iter().any(|l| l.contains(w))), "{}: {log:?}", c.name);
        let (lo, hi) = spread(&slip);
        (worst(&slip), format!("{}: {lo:+.3}..{hi:+.3} ({})", c.name, slip.len()))
    });
}

fn varispeed(c: &Case) -> Case {
    c.clone().with(|c| c.plan.keep_pitch = false)
}

/// Paired knots as the planner's beat lock makes them, a few thousandths a beat, the first change `from` s in.
fn locked(from: f64) -> Case {
    let (out, inc) = (
        [(0.0, 1.0), (0.5, 1.004), (3.0, 1.02), (5.5, 1.03), (7.0, 1.025)],
        [(0.0, 0.96), (0.5, 0.964), (3.0, 0.98), (5.5, 0.99), (7.0, 0.985), (11.0, 1.0)],
    );
    knots(&out.map(|(t, v)| (t + from, v)), &inc.map(|(t, v)| (t + from, v))).named("locked beat by beat")
}

fn delayed() -> Case {
    fixed(0.95, 2.0).named("delayed").with(|c| c.plan.in_delay_ms = 1_337)
}

/// A mix each way the tempos can go, each stretcher crossed in before its speed changes.
fn each_way() -> Vec<Case> {
    vec![fixed(0.95, 2.0), delayed(), locked(0.5), glide(1.04, 3.0, 0.97), bend(0.95, 2.0, 8.0)]
}

#[test]
fn whole_mixes_play_on_the_planned_clock() {
    let mut cases = vec![
        fixed(1.0, 0.0).named("own speed"),
        fixed(0.95, 2.0).named("slowed"),
        fixed(1.06, 2.0).named("sped up"),
        bend(0.95, 2.0, 8.0).named("bend down"),
        bend(1.06, 2.0, 8.0).named("bend up"),
        locked(0.5),
        delayed(),
        fixed(1.0, 0.0).named("own speed, 48 kHz").with(|c| c.b_rate = 48_000),
        fixed(0.96, 2.0).named("slowed, 48 kHz").with(|c| c.b_rate = 48_000),
        fixed(0.97, 2.0).named("drums held back").with(|c| c.plan.held_back = Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: 100, db: -6.0 })),
        fixed(0.97, 2.0).named("new song looped").with(|c| c.plan.in_loop = Some(InLoop { ms: 1_900, repeats: 2 })),
        fixed(0.97, 2.0).named("old song looped").with(|c| c.plan.out_loop = Some(OutLoop { at_ms: 1_000, ms: 1_900, rounds: Some(2) })),
    ];
    on_the_clock(VOCODER_MS, &cases);
    cases.truncate(7);
    on_the_clock(VARISPEED_MS, &cases.iter().map(varispeed).collect::<Vec<_>>());
}

/// The old song's bar against the card, to where the new song takes over: (most ms ahead, most behind, furthest
/// step back). Past the mix's start only the steps count under a bend, whose place the bar interpolates.
fn bar_off(name: &str, plan: Option<TransitionPlan>, a_ms: i64, rate: u32, capacity_us: i64) -> (i64, i64, i64) {
    let (a, _) = clicks(a_ms as f64 / 1000.0, rate, &every(0.113), 0);
    let (b, _) = clicks(12.0, rate, &every(0.229), 1);
    let tracks = Tracks { list: vec![Track::new("a", Audio::pcm(rate, 2, &a)), Track::new("b", Audio::pcm(rate, 2, &b))], ..Tracks::default() };
    let mut queue = Playlist::default();
    queue.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let bent = plan.as_ref().is_some_and(|p| p.bend.is_some());
    let mixes = plan.is_some();
    let start_ms = plan.as_ref().map_or(a_ms, |p| p.out_start_ms);
    let mut p: Rig = Player::build(tracks, queue, Planned { plan, now_ms: 0, log: Vec::new(), trace: None }, AudioTrack::new());
    p.sink.capacity_us = capacity_us;
    p.play_from(0);
    let (mut ahead, mut behind, mut back, mut last) = (0, 0, 0, 0);
    while !p.ended() {
        p.sink.advance(STEP_MS * 1000);
        p.turn(p.now_ms + STEP_MS);
        let bar = p.bar();
        if bar.index.or(p.current()) != Some(0) {
            break;
        }
        // Silence past its end leaves it there.
        let card = ((p.sink.heard_frames * 1000 / rate as u64) as i64).min(a_ms);
        if !bent || card < start_ms {
            (ahead, behind) = (ahead.max(bar.ms - card), behind.max(card - bar.ms));
        }
        (back, last) = (back.max(last - bar.ms), bar.ms);
    }
    assert!(!p.ended() && p.sink.gaps.is_empty(), "{name}: {:?}", p.sink.gaps);
    assert_eq!(mixes, p.app.log.iter().any(|l| l.contains("mixing: the next track arrived")), "{name}: {:?}", p.app.log);
    (ahead, behind, back)
}

/// Regression: a next song coming in just as the old one ends moves the output's clock by a few ms only. The old
/// song's bar followed it at once, seconds before it was heard, and stepped back as the mix began. Where the old song
/// was sped up it could step back at the takeover too.
#[test]
fn the_bar_stays_with_the_card_into_a_mix() {
    // Comes in after 4 s, `jump` ms short of (or past) where the clock would have gone on.
    let mix = |jump: i64| {
        let mut p = blank();
        (p.in_start_ms, p.in_delay_ms) = (jump.max(0), 4_000 + (-jump).max(0));
        (p.out_fade_start_ms, p.out_fade_end_ms) = (3_900, 4_000);
        (p.in_fade_start_ms, p.in_fade_end_ms) = (p.in_delay_ms, p.in_delay_ms + 5);
        p
    };
    let mut cases = vec![("gapless".to_string(), None, 0), ("ordinary".into(), Some(blank()), 10_000)];
    cases.extend([-90, -49, -20, -5, 0, 1, 5, 20, 21, 37, 49, 50, 51, 90].map(|j| (format!("jump {j}"), Some(mix(j)), 0)));
    for jump in [20, 37, 90, 500] {
        let mut p = mix(jump);
        p.tempo_ratio = 0.95;
        p.bend = Some(Bend { start_ms: 1_000, end_ms: 3_900 });
        cases.push((format!("bend, jump {jump}"), Some(p), 0));
    }
    let mut wrong = false;
    for (rate, buffer_s) in [(44_100, 10), (48_000, 10), (44_100, 24), (48_000, 24)] {
        for (name, plan, more_ms) in &cases {
            let (ahead, behind, back) = bar_off(name, plan.clone(), 24_000 + more_ms, rate, buffer_s * 1_000_000);
            let off = ahead > 1 || behind > 1 || back > 0;
            println!("{} {rate} {buffer_s} s {name}: ahead {ahead} ms, behind {behind} ms, back {back} ms", if off { "!!" } else { "  " });
            wrong |= off;
        }
    }
    assert!(!wrong, "the bar left the card");
}

/// The old song is ridden from the mix's first frame, where the stretcher is still crossing in: it makes up for that
/// before the new one enters.
#[test]
fn a_ridden_song_is_in_step_when_the_next_enters() {
    on_the_beat(VOCODER_MS, None, &[glide(1.04, 3.0, 0.97), glide(0.95, 1.5, 1.02)]);
}

#[test]
fn a_seek_into_a_mix_joins_it_on_the_beat() {
    let from = |to: f64| each_way().into_iter().map(move |c| c.with(|c| (c.name, c.come) = (format!("{} from {to}", c.name), Come::Seek(to))));
    on_the_beat(VOCODER_MS, None, &from(19.0).collect::<Vec<_>>());
    on_the_beat(VOCODER_MS, Some("late hold"), &[20.013, 21.5, 24.013].into_iter().flat_map(from).collect::<Vec<_>>());
}

#[test]
fn a_changed_plan_plays_on_the_beat() {
    let other = bend(1.04, 1.0, 7.0).plan;
    let earlier = TransitionPlan { out_start_ms: other.out_start_ms - 1_500, ..other.clone() };
    let cases = |at: f64, old: &[Option<TransitionPlan>]| -> Vec<Case> {
        old.iter().flat_map(|old| each_way().into_iter().map(move |c| c.with(|c| (c.name, c.come) = (format!("{} at {at}", c.name), Come::Replan(old.clone().map(Box::new), at))))).collect()
    };
    on_the_beat(VOCODER_MS, None, &cases(12.0, &[None, Some(other.clone()), Some(earlier.clone())]));
    // The ending already made is dropped from the output and made anew, up to the last moment.
    on_the_beat(VOCODER_MS, Some("is made again from"), &cases(18.0, &[None, Some(other.clone()), Some(earlier)]));
    on_the_beat(VOCODER_MS, Some("is made again from"), &cases(19.95, &[None, Some(other.clone())]));
    // Past its start already: what is left of it is come into.
    on_the_beat(VOCODER_MS, Some("late hold"), &cases(20.5, &[None]));
    // A mix being heard plays out as it began.
    let kept: Vec<Case> = each_way().into_iter().map(|c| c.with(|c| c.come = Come::Kept(Box::new(other.clone()), 21.0))).collect();
    on_the_beat(VOCODER_MS, None, &kept);
}

/// Each case with the old song's file over 0.1, 1 and 3 s before its mix is.
fn cut_short(cases: Vec<Case>) -> Vec<Case> {
    cases.iter().flat_map(|c| [27.9, 27.0, 25.0].map(|end| c.clone().with(|c| (c.name, c.a_secs) = (format!("{} ending at {end}", c.name), end)))).collect()
}

#[test]
fn a_mix_cut_short_by_the_file_keeps_the_beat() {
    on_the_beat(VOCODER_MS, Some("made to fit"), &cut_short(vec![fixed(0.95, 2.0), bend(0.95, 2.0, 8.0)]));
}

/// The entry, the ride and the speeds keep their places, however late in the file they were paired.
#[test]
fn a_cut_short_mix_keeps_a_delayed_or_followed_beat() {
    let cases = cut_short(vec![delayed(), glide(1.04, 3.0, 0.97), locked(0.5)]);
    on_the_beat(VOCODER_MS, Some("made to fit"), &cases);
    // One come into late, too.
    let sought = |c: Case| c.with(|c| (c.name, c.come) = (format!("{} from 21.5", c.name), Come::Seek(21.5)));
    on_the_beat(VOCODER_MS, Some("made to fit"), &cases.into_iter().map(sought).collect::<Vec<_>>());
}

/// And each click comes when the whole mix would have had it, past the old song's end where the speeds are the plan's.
#[test]
fn a_cut_short_mix_plays_on_the_planned_clock() {
    let mut cases = cut_short(vec![delayed(), glide(1.04, 3.0, 0.97), locked(0.5), locked(0.0), bend(0.95, 2.0, 8.0), bend(1.06, 0.0, 8.0)]);
    let looped = fixed(0.97, 2.0).named("new song looped").with(|c| c.plan.in_loop = Some(InLoop { ms: 1_900, repeats: 2 }));
    cases.extend(cut_short(vec![looped]).into_iter().filter(|c| c.a_secs > 26.0));
    on_the_clock(VOCODER_MS, &cases);
    on_the_clock(VARISPEED_MS, &cases.iter().map(varispeed).collect::<Vec<_>>());
}

/// The old song is over before the new one is due: it waits for its beat where that is a short rest, else it comes in as
/// the old one ends. Either way it starts where the plan has it start and nothing of it is left out.
#[test]
fn a_song_due_after_the_old_one_is_over_still_starts_from_its_place() {
    for (due, comes) in [(5.2, 5.2), (6.0, 5.0), (7.5, 5.0)] {
        for keep in [true, false] {
            let c = fixed(0.95, 2.0).with(|c| (c.a_secs, c.plan.in_delay_ms, c.plan.keep_pitch) = (25.0, (due * 1000.0) as i64, keep));
            let p = play(&c);
            assert!(p.log.iter().any(|l| l.contains("made to fit")), "{:?}", p.log);
            let (heard, meant) = (p.hits(1, 0.0), p.clicks[1].iter().filter(|&&s| s >= IN_START_S).collect::<Vec<_>>());
            assert_eq!(heard.len(), meant.len(), "due at {due}: clicks heard twice or not at all");
            let first = OUT_START_S + comes + (meant[0] - IN_START_S) / 0.95;
            assert!((heard[0] - first).abs() * 1000.0 < VOCODER_MS, "due at {due}: heard at {}, not {first}", heard[0]);
            let gaps = heard.windows(2).map(|w| w[1] - w[0]);
            assert!(gaps.clone().all(|g| g > EVERY_S - 0.001 && g < EVERY_S / 0.95 + 0.001), "due at {due}: {:?}", gaps.collect::<Vec<_>>());
        }
    }
}

/// The old song's stretcher crosses in at its own speed first; what that costs is made up for.
#[test]
fn a_tempo_change_from_the_first_frame_keeps_the_beat() {
    let early = |from: f64| {
        [
            bend(0.95, from, 8.0),
            bend(1.06, from, 8.0),
            // An eighth of the length, eight times as steep.
            bend(0.95, from, from + 1.0),
            knots(&[(from, 1.0), (8.0, 1.0 / 0.95)], &[(from, 0.95), (8.0, 1.0)]).named("the bend as knots"),
            locked(from),
        ]
        .map(|c| c.with(|c| c.name += &format!(" from {from}")))
    };
    let cases: Vec<Case> = [0.0, 0.08, 0.16].into_iter().flat_map(early).collect();
    // The steep one is heard late by what it bends in the crossing, until that is made up.
    on_the_clock(VOCODER_MS, &cases.iter().filter(|c| c.plan.bend.is_none_or(|b| b.end_ms > 2_000)).cloned().collect::<Vec<_>>());
    on_the_clock(0.8, &cases);
    // Come into a few ms after its start, before the stretcher could have crossed in.
    let late: Vec<Case> = cases.into_iter().map(|c| c.with(|c| c.come = Come::Seek(OUT_START_S + 0.013))).collect();
    on_the_beat(VOCODER_MS, Some("late hold"), &late);
}

/// The case played at another output rate, from another rate of the new song, as float samples or 16-bit.
fn as_format(c: Case, (rate, b_rate, float): (u32, u32, bool)) -> Case {
    c.with(|c| (c.name, c.rate, c.b_rate, c.float) = (format!("{}, {b_rate} into {rate}{}", c.name, if float { " float" } else { "" }), rate, b_rate, float))
}

/// The stretcher's delay, its crossing and every time in a plan are frames of the output's rate.
#[test]
fn other_rates_and_float_samples_keep_the_beat() {
    let formats = [(48_000, 48_000, false), (48_000, 44_100, true), (44_100, 48_000, true)];
    let all = |cases: Vec<Case>| -> Vec<Case> { formats.iter().flat_map(|&f| cases.iter().cloned().map(move |c| as_format(c, f))).collect() };
    let whole = all(each_way().into_iter().chain([bend(1.06, 0.0, 8.0), locked(0.0)]).collect());
    // A frame more than at 44.1 kHz: two rates round apart.
    on_the_clock(VOCODER_MS + 0.03, &whole);
    on_the_clock(VARISPEED_MS + 0.02, &whole.iter().map(varispeed).collect::<Vec<_>>());
    on_the_beat(VOCODER_MS, Some("made to fit"), &all(cut_short(each_way())));
    on_the_beat(VOCODER_MS, Some("late hold"), &all(each_way().into_iter().map(|c| c.with(|c| c.come = Come::Seek(21.5))).collect()));
}

/// The new song's opening, four beats of it, and where its two repeats are over, s.
const SLICE_S: f64 = 4.0 * EVERY_S;
const LOOPED_S: f64 = 3.0 * SLICE_S;

/// `c` with the new song's opening looped and a click of it on every one of the old song's.
fn looped(c: Case) -> Case {
    c.with(|c| {
        c.plan.in_loop = Some(InLoop { ms: (SLICE_S * 1000.0).round() as i64, repeats: 2 });
        let (ratio, again) = (c.plan.tempo_ratio, LOOPED_S - SLICE_S);
        let old = every(0.113).into_iter().map(|s| s - OUT_START_S).filter(|&s| s >= 0.0);
        // Past the slice, those the old song has once the repeats are over.
        let song = |s: f64| if s < SLICE_S { s * ratio } else { c.inc.song(c.out.wall(s + again)) - again * ratio };
        c.b_clicks = Some(old.map(|s| IN_START_S + song(s)).collect());
    })
}

/// The old song is over before all the rounds of the new one's opening have played: it goes on after the rounds that fit,
/// on the beat, each part of it at the speed the plan has for it, and no beat is missing or heard twice.
#[test]
fn a_loop_that_loses_rounds_goes_on_on_the_beat() {
    // Beats uneven from the loop's end on, as a band's are, followed by the speeds.
    let speeds = [(0.0, 0.97), (LOOPED_S, 0.97), (LOOPED_S + 1.3, 0.982), (LOOPED_S + 2.6, 0.968), (LOOPED_S + 6.0, 1.0)];
    let followed = knots(&[(0.0, 1.0)], &speeds).named("locked").with(|c| c.plan.out_rates.clear());
    let kinds = [looped(followed), looped(fixed(0.97, 2.0)), looped(bend(0.97, LOOPED_S, 8.0))];
    let mut cases = Vec::new();
    for (end, rounds) in [(A_S, 2), (27.5, 2), (25.0, 1), (24.0, 1), (23.0, 0), (21.3, 0)] {
        for (c, format) in kinds.iter().flat_map(|c| [(c, (RATE, RATE, false)), (c, (48_000, 44_100, true))]) {
            let c = as_format(c.clone().with(|c| (c.a_secs, c.name) = (end, format!("{} ending at {end}", c.name))), format);
            cases.extend([(varispeed(&c), rounds), (c, rounds)]);
        }
    }
    let lines = par_map(&cases, |(c, rounds)| {
        let p = play(c);
        let (old, new) = (p.hits(0, OUT_START_S), p.hits(1, 0.0));
        assert_eq!(new.len(), p.clicks[1].len() + 4 * rounds, "{}: {:?}", c.name, p.log);
        // Each of the new song's clicks against the old one's; past that one's end, against where its beats would be.
        let steady = !c.plan.in_rates.is_empty();
        let late = new.iter().enumerate().take_while(|(k, _)| steady || *k < old.len()).map(|(k, t)| {
            let beat = old.get(k).copied().unwrap_or(old[0] + k as f64 * EVERY_S);
            (t - beat) * 1000.0
        });
        let off = late.fold(0.0, |m: f64, e| if e.abs() > m.abs() { e } else { m });
        (off, format!("{off:+.3} ms at most: {}", c.name))
    });
    println!("{}", lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n"));
    assert!(lines.iter().all(|l| l.0.abs() < VOCODER_MS), "{}", lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n"));
}

/// The old song over before the new one is due: no more silence than the rest that keeps the beat, and the new song's
/// first hit is heard, even where the plan had it come up slowly under the old one.
#[test]
fn a_song_left_alone_comes_in_with_its_first_hit() {
    let mut cases = Vec::new();
    for (rate, float) in [(RATE, false), (48_000, true)] {
        for (due, rest) in [(4.9, 0.0), (5.0, 0.0), (5.1, 0.1), (5.25, 0.25), (5.251, 0.0), (6.0, 0.0), (7.5, 0.0)] {
            for fade_ms in [5, 500, 2_000] {
                cases.push((as_format(fixed(0.95, 2.0), (rate, rate, float)).with(|c| {
                    let due = (due * 1000.0) as i64;
                    (c.a_secs, c.plan.in_delay_ms) = (25.0, due);
                    (c.plan.in_fade_start_ms, c.plan.in_fade_end_ms) = (due, (due + fade_ms).min((MIX_S * 1000.0) as i64));
                    c.name = format!("{} due at {due} over {fade_ms} ms", c.name);
                }), rest));
            }
        }
    }
    // A steady tone each, the new one's from its cue on.
    let tone = |c: &Case, secs: f64, from: f64, channel: usize| -> Vec<i16> {
        (0..(secs * c.rate as f64) as usize)
            .flat_map(|i| {
                let t = i as f64 / c.rate as f64 - from;
                let mut frame = [0; 2];
                frame[channel] = if t < 0.0 { 0 } else { (12_000.0 * (std::f64::consts::TAU * 441.0 * t).cos()) as i16 };
                frame
            })
            .collect()
    };
    let lines = par_map(&cases, |(c, rest)| {
        let p = play_songs(c, [&tone(c, c.a_secs, 0.0, 0), &tone(c, 20.0, IN_START_S, 1)], [vec![], vec![]]);
        let ms = |frames: usize| frames as f64 * 1000.0 / c.rate as f64;
        let level = |f: usize| p.heard[f * 2].unsigned_abs().max(p.heard[f * 2 + 1].unsigned_abs());
        let (mut quiet, mut hole) = (0, 0);
        for f in 0..p.heard.len() / 2 {
            quiet = if level(f) > 600 { 0 } else { quiet + 1 };
            hole = hole.max(quiet);
        }
        let at = ((OUT_START_S + 5.0 + rest) * c.rate as f64) as usize;
        let hit = (at..at + c.rate as usize * 60 / 1000).map(|f| p.heard[f * 2 + 1].unsigned_abs()).max().unwrap();
        let ok = ms(hole) < rest * 1000.0 + 3.0 && hit > 10_000;
        (ok, format!("{} {}: silent {:.1} ms, first 60 ms up to {hit}", if ok { "  " } else { "!!" }, c.name, ms(hole)))
    });
    println!("{}", lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n"));
    assert!(lines.iter().all(|l| l.0), "{}", lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n"));
}

/// A song landed in at another speed than its own crosses in at its own: it is ahead or behind by what that comes to, a few
/// ms at 4 %, and in step from the crossing on.
#[test]
fn a_seek_into_a_ride_is_in_step_once_crossed_in() {
    let cases: Vec<Case> = (0..18).map(|k| glide(1.04, 3.0, 0.97).with(|c| c.come = Come::Seek(23.6 + k as f64 * 0.0243))).collect();
    let mut late: Vec<(f64, f64)> = par_map(&cases, |c| {
        let p = play(c);
        let Come::Seek(to) = c.come else { unreachable!() };
        let walls = p.clicks[0].iter().filter(|&&s| s >= to).flat_map(|s| c.out_walls(s - OUT_START_S));
        let old: Vec<(f64, f64)> = p.hits(0, p.landed.0).into_iter().zip(walls).map(|(t, wall)| (t - p.landed.0, (t - wall) * 1000.0)).collect();
        // Its first click against where the later ones say it belongs.
        (old[0].0, old[0].1 - old[2].1)
    });
    late.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("{late:.3?}");
    assert!(late.iter().all(|&(t, e)| e.abs() < if t < CROSSING_S { 7.0 } else { 1.0 }), "{late:.3?}");
}

/// Markers of an echoed exit, each a tone of its own, s of the mix they are planned at (the new song's: s past its cue).
/// The syllable before the one the echo is for, that one, and the old song's next bar.
const BEFORE: (f64, f64, f64) = (700.0, 5.10, 5.45);
const CHOSEN: (f64, f64, f64) = (1_100.0, 5.60, 5.90);
const NEXT_BAR: (f64, f64, f64) = (1_700.0, 6.02, 6.40);
/// The new song's first hit, and its first word.
const FIRST: (f64, f64, f64) = (2_500.0, 0.0, 0.10);
const WORD_HZ: f64 = 3_100.0;
/// Where that word is planned in the mix, a second after a late entry at the soonest.
fn word_at(due: f64) -> f64 {
    (due + 1.0).max(7.0)
}
/// The echo sends this much of the mix, s, and repeats it so much later.
const SENT: (f64, f64) = (5.5, 6.0);
const REPEAT_S: f64 = 0.5;

/// An echo-out as the planner lays one out, off the downbeat at 6 s, the new song due at `due`: its repeats are down as
/// its first word plays.
fn echoed(due: f64) -> Case {
    let ms = |s: f64| (s * 1000.0).round() as i64;
    fixed(1.0, 0.0).with(|c| {
        let p = &mut c.plan;
        p.kind = TransitionKind::EchoOut;
        (p.out_fade_start_ms, p.out_fade_end_ms) = (ms(SENT.1), ms(SENT.1 + 0.5));
        (p.in_delay_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (ms(due), ms(due), ms(due) + 5);
        p.duration_ms = 8_500;
        let word = word_at(due);
        p.echo = Some(Echo {
            delay_ms: ms(REPEAT_S), feedback: 0.45, wet_db: -5.0, band: None,
            send: Some(Window { start_ms: ms(SENT.0), end_ms: ms(SENT.1) }),
            duck: Some(Duck { at_ms: ms(word) - 250, len_ms: 250, db: -12.0 }),
        });
        c.name = format!("due at {due}");
    })
}

/// Tones of `secs`, silent around them, on one channel.
fn marked(rate: u32, secs: f64, channel: usize, from: f64, marks: &[(f64, f64, f64)]) -> Vec<i16> {
    let mut x = vec![0i16; (secs * rate as f64) as usize * 2];
    for (f, frame) in x.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let t = f as f64 / rate as f64 - from;
        if let Some((hz, start, _)) = marks.iter().find(|m| t >= m.1 && t < m.2) {
            frame[channel] = (8_000.0 * (std::f64::consts::TAU * hz * (t - start)).cos()) as i16;
        }
    }
    x
}

impl Played {
    /// How loud a tone is between two moments of the mix, dB against a whole marker. Both channels together: an echo
    /// travels between them.
    fn tone(&self, hz: f64, from: f64, to: f64) -> f64 {
        let at = |t: f64| ((self.zero + t) * self.rate as f64).round() as usize;
        let (start, end) = (at(from), at(to));
        // Goertzel evaluates one Fourier magnitude without a sin/cos pair per sample.
        // Frames past the recording are silence: they affect the denominator only.
        let (sin, cos) = (std::f64::consts::TAU * hz / self.rate as f64).sin_cos();
        let (mut last, mut prev) = (0.0, 0.0);
        let frames = self.heard.as_chunks::<2>().0;
        for &[l, r] in &frames[start.min(frames.len())..end.min(frames.len())] {
            let v = f64::from(l) + f64::from(r);
            (last, prev) = (v + 2.0 * cos * last - prev, last);
        }
        let magnitude = (last - cos * prev).hypot(sin * prev);
        20.0 * (magnitude * 2.0 / (end - start) as f64 / 8_000.0).max(1e-5).log10()
    }
}

fn play_marked(c: &Case) -> Played {
    let a = marked(c.rate, c.a_secs, 0, OUT_START_S, &[BEFORE, CHOSEN, NEXT_BAR]);
    let word = word_at(c.plan.in_delay_ms as f64 / 1000.0) - c.plan.in_delay_ms as f64 / 1000.0;
    let b = marked(c.b_rate, 20.0, 1, IN_START_S, &[FIRST, (WORD_HZ, word, word + 0.3)]);
    play_songs(c, [&a, &b], [vec![], vec![]])
}

/// What of an echoed exit is heard where, dB.
#[derive(Debug)]
struct Exit {
    /// The chosen syllable, its first repeat and its second, each over its first 100 ms.
    chosen: [f64; 3],
    /// The most of anything else repeated: the syllable before it, the next bar.
    strays: [f64; 2],
    /// When the new song's first hit comes, s of the mix, how loud, and what is repeated under it.
    enters: f64,
    hit: f64,
    under_hit: f64,
    /// The new song's first word, and what is repeated under it.
    word: f64,
    under_word: f64,
}

fn exit(c: &Case) -> Exit {
    let p = play_marked(c);
    let step = 0.05;
    let most = |hz: f64, from: f64| (0..60).map(|k| from + k as f64 * step).map(|t| p.tone(hz, t, t + step)).fold(-100.0, f64::max);
    let sung = |k: f64| p.tone(CHOSEN.0, CHOSEN.1 + k * REPEAT_S + 0.02, CHOSEN.1 + k * REPEAT_S + 0.1);
    let due = c.plan.in_delay_ms as f64 / 1000.0;
    let enters = (0..1_000).map(|k| 2.9 + k as f64 * 0.005).find(|&t| p.tone(FIRST.0, t, t + 0.01) > -12.0).expect("it comes in");
    let word = enters + word_at(due) - due;
    Exit {
        chosen: [0.0, 1.0, 2.0].map(sung),
        // Past the sounds themselves.
        strays: [most(BEFORE.0, BEFORE.2 + 0.05), most(NEXT_BAR.0, NEXT_BAR.2 + 0.12)],
        enters,
        hit: p.tone(FIRST.0, enters + 0.01, enters + 0.09),
        under_hit: p.tone(CHOSEN.0, enters, enters + 0.1),
        word: p.tone(WORD_HZ, word + 0.02, word + 0.28),
        under_word: p.tone(CHOSEN.0, word, word + 0.3),
    }
}

/// The exits an echo is planned at: the new song in on the downbeat, under the old one before it, or after a rest; its
/// repeats never ducked; the old song on its way down before the send closes.
fn exits() -> Vec<Case> {
    vec![
        echoed(6.0),
        echoed(3.0),
        echoed(6.8),
        echoed(6.8).named("due at 6.8, no duck").with(|c| c.plan.echo.as_mut().unwrap().duck = None),
        echoed(6.5).named("due at 6.5, fading").with(|c| (c.plan.out_fade_start_ms, c.plan.out_fade_end_ms) = (5_750, 7_000)),
    ]
}

fn ending(c: &Case, end: f64) -> Case {
    c.clone().with(|c| (c.name, c.a_secs) = (format!("{}, file over at {end}", c.name), OUT_START_S + end))
}

/// The file ends early around the syllable an echo is for: that one is repeated, when and as loud as planned, or as much of
/// it as there is; never the one before it. The new song's first hit and first word are as clear of it as planned.
#[test]
fn an_echo_cut_short_repeats_the_syllable_it_was_for() {
    let sought = echoed(3.0).named("due at 3, from 1.5").with(|c| c.come = Come::Seek(OUT_START_S + 1.5));
    let kinds: Vec<Case> = exits().into_iter().flat_map(|c| [as_format(c.clone(), (48_000, 44_100, true)), c]).chain([sought]).collect();
    let lines = par_map(&kinds, |c| {
        let whole = exit(c);
        [6.3, 6.1, 5.95, 5.8, 5.75].map(|end| {
            let cut = exit(&ending(c, end));
            // On its way down already, the old song has less time to go.
            let within = if c.name.contains("fading") { 3.0 } else { 1.0 };
            let near = |k: usize| (cut.chosen[k] - whole.chosen[k]).abs() < within;
            // Repeats the new song has come in on sooner are held down for it.
            let sooner = cut.enters < whole.enters - 0.1;
            let ok = near(0)
                && (1..3).all(|k| near(k) || sooner && cut.chosen[k] < whole.chosen[k])
                && cut.strays.iter().all(|&s| s < -40.0)
                // Louder where the old song no longer shares the room.
                && cut.hit > whole.hit - 0.5
                && (cut.word - whole.word).abs() < 0.5
                && cut.under_hit < whole.under_hit.max(-20.0) + 1.0
                && cut.under_word < whole.under_word.max(-35.0) + 1.0;
            (ok, format!("{} {} over at {end}: {cut:.1?}\n     whole {whole:.1?}", if ok { "  " } else { "!!" }, c.name))
        })
    });
    let said: Vec<&str> = lines.iter().flatten().map(|l| l.1.as_str()).collect();
    println!("{}", said.join("\n"));
    assert!(lines.iter().flatten().all(|l| l.0), "{}", said.join("\n"));
}

/// The file ends in the rest before that syllable, or sooner: nothing is repeated for it, and the new song is as loud, after
/// no more silence than it was planned to come in after and the quarter second that keeps it on the beat.
#[test]
fn an_echo_whose_syllable_is_gone_repeats_nothing() {
    let cases: Vec<Case> = exits().iter().flat_map(|c| [5.55, 5.47, 5.2].map(|end| ending(c, end))).collect();
    let lines = par_map(&cases, |c| {
        let x = exit(c);
        let (due, fades) = (c.plan.in_delay_ms as f64 / 1000.0, c.plan.out_fade_end_ms as f64 / 1000.0);
        let latest = due.min(c.a_secs - OUT_START_S + (due - fades).max(0.0) + 0.25);
        let ok = x.chosen.iter().chain(&x.strays).all(|&s| s < -40.0) && x.hit > -3.5 && x.word > -3.5 && x.enters < latest + 0.01;
        (ok, format!("{} {}: {x:.1?}", if ok { "  " } else { "!!" }, c.name))
    });
    let said: Vec<&str> = lines.iter().map(|l| l.1.as_str()).collect();
    println!("{}", said.join("\n"));
    assert!(lines.iter().all(|l| l.0), "{}", said.join("\n"));
}

/// A tone a beat, each of another pitch, from `from` s on.
fn beats(rate: u32, secs: f64, channel: usize, from: f64) -> Vec<i16> {
    let marks: Vec<_> = (0..100).map(|k| (700.0 + 170.0 * (k % 9) as f64, k as f64 * EVERY_S, (k as f64 + 0.6) * EVERY_S)).collect();
    marked(rate, secs, channel, from, &marks)
}

/// Both channels of the mix between two moments, in playback order.
fn stereo(p: &Played, from: f64, to: f64) -> &[i16] {
    let at = |t: f64| ((p.zero + t) * p.rate as f64).round() as usize;
    &p.heard[2 * at(from)..2 * at(to)]
}

fn between(p: &Played, channel: usize, from: f64, to: f64) -> Vec<i16> {
    stereo(p, from, to).as_chunks::<2>().0.iter().map(|frame| frame[channel]).collect()
}

/// A roll plays one beat over and over. With that beat still in the file it goes round to its drop as it would have,
/// however soon the file ends after it; so does one of the new song's own while the old one is there. Without the beat, or
/// come into in the middle, the old song just goes.
#[test]
fn a_roll_needs_only_its_own_beat_of_the_file() {
    const FROM_S: f64 = 4.0;
    const DROP_S: f64 = FROM_S + 8.0 * EVERY_S;
    let ms = |s: f64| (s * 1000.0).round() as i64;
    let rolled = |c: Case, incoming: bool| c.with(|c| {
        c.plan.in_delay_ms = 0;
        c.plan.roll = Some(Roll { start_ms: ms(FROM_S), end_ms: ms(DROP_S), beat_ms: EVERY_S * 1000.0, incoming, solo_finish: false });
        (c.plan.out_fade_start_ms, c.plan.out_fade_end_ms) = (ms(DROP_S), if incoming { ms(MIX_S) } else { ms(DROP_S) + 20 });
    });
    let own = || rolled(fixed(1.0, 0.0), false);
    let sought = |to: f64| own().with(|c| c.come = Come::Seek(OUT_START_S + to));
    // (the mix, when the file is over, whether the roll is played)
    let mut cases = Vec::new();
    for c in [own(), as_format(own(), (48_000, 44_100, true)), rolled(glide(1.04, 3.0, 1.0), false), sought(3.0)] {
        cases.extend([DROP_S - 0.01, 6.0, FROM_S + EVERY_S + 0.05].map(|end| (c.clone(), end, true)));
        cases.push((c, FROM_S + 0.6 * EVERY_S, false));
    }
    cases.push((sought(FROM_S + 0.2), 6.0, false));
    cases.push((rolled(fixed(1.0, 0.0), true), DROP_S + 0.1, true));
    let lines = par_map(&cases, |(c, end, plays)| {
        let run = |c: &Case| {
            let at = OUT_START_S + c.out.song(FROM_S);
            play_songs(c, [&beats(c.rate, c.a_secs, 0, at), &beats(c.b_rate, 20.0, 1, IN_START_S + FROM_S)], [vec![], vec![]])
        };
        let (whole, cut) = (run(c), run(&ending(c, c.out.song(*end))));
        let channel = c.plan.roll.unwrap().incoming as usize;
        let (planned, heard) = (between(&whole, channel, FROM_S, DROP_S + 0.05), between(&cut, channel, FROM_S, DROP_S + 0.05));
        let off = planned.iter().zip(&heard).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        let after = between(&cut, 0, end + 0.01, MIX_S).iter().map(|v| v.unsigned_abs()).max().unwrap();
        // The stretcher rounds off the last of a file; the new song is held to one song's power as the old one goes sooner.
        // Another beat than the one that goes round is off by all of a tone.
        let same = if channel == 1 { 2_500 } else { 100 };
        let ok = if *plays { off <= same } else { off > 5_000 && after < 100 };
        (ok, format!("{} {} over at {end:.3}: {off} from the whole one's, {after} after the file", if ok { "  " } else { "!!" }, c.name))
    });
    let said = lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n");
    println!("{said}");
    assert!(lines.iter().all(|l| l.0), "{said}");
}

/// A brake slows down for longer than the audio it reads: a file that ends under it does not cut it off, and it comes to
/// its stop without a click.
#[test]
fn a_brake_outlasts_the_file_it_reads() {
    let mut cases = Vec::new();
    for due in [3_000, 6_800, 7_000] {
        for end in [6.35, 6.2, 6.0, 5.5] {
            cases.push(ending(&fixed(1.0, 0.0).named(&format!("due at {due}")).with(|c| {
                c.plan.kind = TransitionKind::Brake;
                c.plan.brake = Some(Brake { start_ms: 6_000, len_ms: 1_000 });
                (c.plan.out_fade_start_ms, c.plan.out_fade_end_ms) = (6_900, 7_000);
                (c.plan.in_delay_ms, c.plan.in_fade_start_ms, c.plan.in_fade_end_ms) = (due, due, due + 5);
            }), end));
        }
    }
    let lines = par_map(&cases, |c| {
        let end = c.a_secs - OUT_START_S;
        let old = marked(c.rate, c.a_secs, 0, 0.0, &[(500.0, 0.0, 100.0)]);
        let p = play_songs(c, [&old, &marked(c.b_rate, 20.0, 1, IN_START_S, &[(500.0, 0.0, 100.0)])], [vec![], vec![]]);
        let old = between(&p, 0, end - 0.5, end + 1.5);
        let slowing = between(&p, 0, end, end + 0.2).iter().map(|v| v.unsigned_abs()).max().unwrap();
        // The tone's own steps are under 600.
        let click = old.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap();
        let gone = between(&p, 0, end + 1.0, end + 1.5).iter().all(|v| v.abs() < 100);
        let quiet = |t: f64| (0..2).all(|ch| between(&p, ch, t, t + 0.005).iter().all(|v| v.abs() < 100));
        let hole = (0..400).map(|k| end + k as f64 * 0.005).filter(|&t| quiet(t)).count() as f64 * 0.005;
        let ok = slowing > 5_000 && click < 700 && gone && hole < 0.4;
        (ok, format!("{} {}: up to {slowing} after it, steps {click}, silent {hole:.3} s", if ok { "  " } else { "!!" }, c.name))
    });
    let said = lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n");
    println!("{said}");
    assert!(lines.iter().all(|l| l.0), "{said}");
}

/// The old song rings on over the new one as long as planned, also where its file ends just before that one is due.
#[test]
fn a_room_rings_on_when_the_file_ends_before_the_next_song() {
    // The planner's two shapes: held for a bar, and a long decay.
    let shapes = [("held", 4_500, (5_820, 6_040), 6_000, 2.4, 2_000, 9_000), ("long", 4_000, (5_641, 5_992), 5_855, 9.0, 0, 11_375)];
    let lines = par_map(&shapes, |&(name, sent, (from, until), due, decay_s, freeze_ms, length)| {
        let c = fixed(1.0, 0.0).named(name).with(|c| {
            c.plan.kind = TransitionKind::ReverbWash;
            c.plan.duration_ms = length;
            (c.plan.out_fade_start_ms, c.plan.out_fade_end_ms) = (from, until);
            (c.plan.in_delay_ms, c.plan.in_fade_start_ms, c.plan.in_fade_end_ms) = (due, due, due + 5);
            let send = Window { start_ms: sent, end_ms: until };
            c.plan.reverb = Some(Reverb { send, decay_s, wet_db: -2.0, low_cut_hz: 350.0, freeze_ms, fill_break: false, phrase_db: None, landing_db: None });
        });
        // The new song's first hit alone, so the room is heard after it.
        let run = |c: &Case| {
            let chord: Vec<_> = (0..200).map(|k| (600.0 + 97.0 * (k * 7 % 13) as f64, k as f64 * 0.05, (k + 1) as f64 * 0.05)).collect();
            play_songs(c, [&marked(c.rate, c.a_secs, 0, OUT_START_S, &chord), &marked(c.b_rate, 20.0, 1, IN_START_S, &[FIRST])], [vec![], vec![]])
        };
        let ring = |p: &Played, from: f64| {
            let x: Vec<f64> = (0..2).flat_map(|ch| between(p, ch, from, from + 0.4)).map(|v| v as f64).collect();
            10.0 * (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).max(1e-3).log10()
        };
        let planned = ring(&run(&c), until as f64 / 1000.0 + 1.0);
        [5.98, 5.8, 5.4, 5.0].map(|end| {
            let p = run(&ending(&c, end));
            let gone = end.min(until as f64 / 1000.0);
            let heard = ring(&p, gone + 1.0);
            let enters = (0..200).map(|k| gone - 0.2 + k as f64 * 0.005).find(|&t| p.tone(FIRST.0, t, t + 0.01) > -12.0);
            let ok = (heard - planned).abs() < 6.0 && enters.is_some_and(|t| (gone - 0.15..gone + 0.25).contains(&t));
            (ok, format!("{} {name} over at {end}: {heard:.1} dB a second on, {planned:.1} planned; in at {enters:.2?}", if ok { "  " } else { "!!" }))
        })
    });
    let said = lines.iter().flatten().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n");
    println!("{said}");
    assert!(lines.iter().flatten().all(|l| l.0), "{said}");
}

/// Four minutes of steady dance music as it is measured, every bar with a kick, dropping `drop` beats in.
fn dance(bpm: f64, drop: i64) -> TrackAnalysis {
    let (beat, from, to) = (60_000.0 / bpm, 120.0, 238_500.0);
    let at = |k: i64| (from + k as f64 * beat).round() as i64;
    let last = ((to - from) / beat / 4.0) as i64 * 4;
    let bars = |first: i64| (0..32).map(|i| BarProfile { start_ms: at(first + 4 * i), pulse: 1.0, repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default() }).collect();
    let beats = |r: std::ops::Range<i64>| r.map(|k| Beat { at_ms: at(k), downbeat: k % 4 == 0, sure: true }).collect();
    TrackAnalysis {
        song_id: "t".into(), analysis_version: 1, duration_ms: 240_000, beats_per_bar: 4, lufs: -9.0, key_confidence: 0.8,
        bpm, bpm_confidence: 0.9, beat_offset_ms: from, stability: 0.9, downbeat_confidence: 0.8,
        outro_bpm: bpm, outro_bpm_confidence: 0.9, outro_beat_offset_ms: from, outro_stability: 0.9,
        intro_bpm: bpm, intro_bpm_confidence: 0.9, intro_beat_offset_ms: from, intro_stability: 0.9,
        silence_start_ms: 100, silence_end_ms: to as i64, mixramp_start_ms: 400, mixramp_end_ms: 236_000,
        intro_end_ms: at(32), outro_start_ms: at(last - 64), drop_ms: at(drop), outro_centroid: 1200.0, intro_centroid: 1200.0,
        intro_bars: bars(0), outro_bars: bars(last - 128), intro_beats: beats(0..128), outro_beats: beats(last - 128..last),
        ..Default::default()
    }
}

/// Mixes the planner makes that hand the bass over on a beat, and when they do, s.
fn landings() -> Vec<(Case, f64)> {
    let style = MixStyle::Dj;
    let dj = AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
    let made = |name: &str, a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut p = plan(Some(a), Some(b), 240_000, 240_000, &dj);
        (p.out_start_ms, p.in_start_ms) = ((OUT_START_S * 1000.0) as i64, (IN_START_S * 1000.0) as i64);
        // Its riser would cover the markers.
        p.noise = None;
        let out = p.bend.map_or(Speed::flat(1.0), |b| Speed(vec![(b.start_ms as f64 / 1000.0, 1.0), (b.end_ms as f64 / 1000.0, 1.0 / p.tempo_ratio)]));
        assert!(p.out_glide.is_none() && p.out_rates.is_empty() && p.out_loop.is_none(), "{name}: {p:?}");
        case(name, p, out, Speed::flat(1.0))
    };
    let (a, b) = (dance(128.0, 0), dance(128.0, 64));
    // The one whose bars are known is rolled.
    let rolled = made("the old song rolling", &a, &TrackAnalysis { intro_bars: vec![], intro_beats: vec![], ..b.clone() });
    let rolling = made("the new song rolling", &TrackAnalysis { outro_bars: vec![], ..a.clone() }, &b);
    let quiet = made("no roll", &TrackAnalysis { outro_beats: vec![], ..a.clone() }, &TrackAnalysis { intro_beats: vec![], ..b });
    let bent = made("bent", &TrackAnalysis { outro_beats: vec![], ..dance(122.0, 0) }, &TrackAnalysis { intro_beats: vec![], ..dance(126.0, 64) });
    assert_eq!([&rolled, &rolling, &quiet].map(|c| c.plan.roll.map(|r| r.incoming)), [Some(false), Some(true), None]);
    assert!(bent.plan.bend.is_some());
    let swapped = |c: &Case, name: &str, late_ms: i64, len_ms: i64| {
        let hit = c.plan.bass_swap.map(|s| s.at_ms + s.len_ms).unwrap() + late_ms;
        c.clone().named(name).with(|c| c.plan.bass_swap = c.plan.bass_swap.map(|s| BassSwap { at_ms: hit - len_ms, len_ms, ..s }))
    };
    // As the planner redraws them: the old bass going over the whole last beat, and the change a bar on.
    let (breath, later) = (swapped(&quiet, "a breath before the bass", 0, 469), swapped(&quiet, "the bass a bar later", 1_875, 117));
    let sought = quiet.clone().named("come into late").with(|c| c.come = Come::Seek(OUT_START_S + 20.0));
    // On the beat too, between songs not matched beat by beat.
    let answer = quiet.clone().named("not beat-matched").with(|c| c.plan.kind = TransitionKind::MixRampFade);
    [rolled, rolling, quiet, bent, answer, breath, later, sought].into_iter().map(|c| {
        let swap = c.plan.bass_swap.expect("one bass at a time");
        (c, (swap.at_ms + swap.len_ms) as f64 / 1000.0)
    }).collect()
}

/// Each song's bass and body, on its own channel.
const BASS_HZ: [f64; 2] = [60.0, 80.0];
const BODY_HZ: [f64; 2] = [1_100.0, 1_700.0];

// Every cut is a prefix of the same song. Generate both signals once per plan.
fn bass_player(c: &Case) -> impl Fn(f64) -> Played + '_ {
    let song = |channel: usize, secs: f64| -> Vec<i16> {
        let tau = std::f64::consts::TAU;
        (0..(secs * RATE as f64) as usize).flat_map(|f| {
            let t = f as f64 / RATE as f64;
            let mut frame = [0; 2];
            frame[channel] = (6_000.0 * (tau * BASS_HZ[channel] * t).sin() + 4_000.0 * (tau * BODY_HZ[channel] * t).sin()) as i16;
            frame
        }).collect()
    };
    let len = c.plan.duration_ms as f64 / 1000.0;
    let end_at = |end| OUT_START_S + c.out.song(end);
    let a = song(0, end_at(len + 1.0));
    let b = song(1, len + 6.0);
    move |end| {
        let frames = (end_at(end) * RATE as f64) as usize;
        play_songs(c, [&a[..frames * 2], &b], [vec![], vec![]])
    }
}

/// When the new song's bass is there: the last moment it is not within 3 dB of full.
fn bass_lands(p: &Played, until: f64) -> f64 {
    let there = |t: f64| p.tone(BASS_HZ[1], t - 0.05, t + 0.05) > 20.0 * (0.75f64 * 0.708).log10();
    (0..).map(|k| until - k as f64 * 0.01).take_while(|&t| t > 0.1).find(|&t| !there(t)).expect("it was held back")
}

/// Whether `cut` has a hole, a click or a peak the whole mix has not, from `from` s on.
fn rough(whole: &Played, cut: &Played, from: f64, to: f64) -> bool {
    let of = |p: &Played| {
        let x = stereo(p, from, to);
        let peak = x.iter().map(|v| v.unsigned_abs() as i32).max().unwrap();
        let step = x.iter().zip(&x[2..]).map(|(&a, &b)| (i32::from(a) - i32::from(b)).abs()).max().unwrap();
        // 25 ms holds a whole wave of either bass.
        let quiet = x.chunks(2 * 1_102).any(|chunk| chunk.iter().all(|v| v.unsigned_abs() < 1_000));
        (peak, step, quiet)
    };
    let ((peak, step, quiet), (most, steepest, hole)) = (of(whole), of(cut));
    most > peak + 500 || steepest > step + 500 || hole && !quiet
}

/// The bass changes hands on a beat of the new song. A file that ends after it, however soon, changes nothing up to there:
/// not where the bass changes, a roll into it, nor either song's level. Only what is left of the old song goes sooner.
#[test]
fn a_bass_handoff_the_file_still_reaches_keeps_its_beat() {
    let lines = par_map(&landings(), |(c, hit)| {
        let (heard, len) = (c.plan.out_heard_until_ms() / 1000.0, c.plan.duration_ms as f64 / 1000.0);
        let play_until = bass_player(c);
        let whole = play_until(len + 1.0);
        let planned = bass_lands(&whole, len);
        // One in its fade already has less time to go.
        let fading = (c.plan.out_fade_start_ms as f64) < hit * 1000.0 - 1.0;
        let ends = [*hit, hit + 0.01, hit + 0.2, hit + 1.0, heard - 4.0, heard - 0.5].into_iter().filter(|end| (*hit..heard - 0.002).contains(end));
        ends.map(|end| {
            let cut = play_until(end);
            let lands = bass_lands(&cut, len);
            let until = hit - 0.03;
            let off = stereo(&whole, 0.0, until).iter().zip(stereo(&cut, 0.0, until)).map(|(&a, &b)| (i32::from(a) - i32::from(b)).abs()).max().unwrap();
            let ok = (lands - planned).abs() < 0.03 && (fading || off < 100) && !rough(&whole, &cut, hit - 2.0, len);
            (ok, format!("{} {}, on {hit:.3}, file over at {end:.3}: bass there at {lands:.2}, planned {planned:.2}, {off} off before it", if ok { "  " } else { "!!" }, c.name))
        }).collect::<Vec<_>>()
    });
    let said = lines.iter().flatten().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n");
    println!("{said}");
    assert!(lines.iter().flatten().all(|l| l.0), "{said}");
}

/// Over before that beat, the old song leaves the bass to the new one by its end, without a hole or a click. A file a little
/// short of the beat brings the bass only a little sooner, by at most twice what is missing.
#[test]
fn a_bass_handoff_the_file_does_not_reach_is_over_with_it() {
    let lines = par_map(&landings(), |(c, hit)| {
        let len = c.plan.duration_ms as f64 / 1000.0;
        let play_until = bass_player(c);
        let whole = play_until(len + 1.0);
        let planned = bass_lands(&whole, len);
        // Rolled out, the old song needs no more of the file than the beat that goes round.
        let first = c.plan.roll.filter(|r| !r.incoming).map_or(*hit, |r| (r.start_ms as f64 + 0.6 * r.beat_ms) / 1000.0);
        [first - 0.001, first - 0.1, first - 1.0, first - 4.0].into_iter().filter(|&end| end > 0.5).map(|end| {
            let cut = play_until(end);
            let lands = bass_lands(&cut, len);
            let ok = lands < end + 0.05 && planned - lands < 2.0 * (hit - end) + 0.05 && !rough(&whole, &cut, end - 0.5, len);
            (ok, format!("{} {}, on {hit:.3}, file over at {end:.3}: bass there at {lands:.2}, planned {planned:.2}", if ok { "  " } else { "!!" }, c.name))
        }).collect::<Vec<_>>()
    });
    let said = lines.iter().flatten().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n");
    println!("{said}");
    assert!(lines.iter().flatten().all(|l| l.0), "{said}");
}

/// Block the incoming reader just before it has enough for a wrap. The card
/// can play to within 60 ms of the last available sample before bytes resume.
#[test]
fn repeated_pickup_never_waits_for_a_slow_reader() {
    use nori_player::{pcm::Format, pipeline::{Patience, Reading}, queue::PlaybackError, transitions::WindowSong};
    use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};

    struct Limited(nori_player::sim::Reading, Option<Arc<AtomicBool>>);
    impl Reading for Limited {
        fn format(&self) -> Format { self.0.format() }
        fn duration_us(&self) -> i64 { self.0.duration_us() }
        fn buffer(&self) -> &[u8] { self.0.buffer() }
        fn at_us(&self) -> i64 { self.0.at_us() }
        fn ready(&mut self) -> bool {
            self.at_us() < 8_180_000 || self.1.as_ref().is_none_or(|gate| gate.load(Relaxed))
        }
        fn fill(&mut self) -> bool { self.0.fill() }
    }

    struct Stream(Tracks, Arc<AtomicBool>, usize);
    impl Songs for Stream {
        type Reading = Limited;
        fn about(&self, id: &ItemKey) -> WindowSong { self.0.about(id) }
        fn open(&mut self, id: &ItemKey, from: i64, patience: Patience) -> Result<Limited, (PlaybackError, String)> {
            self.2 += 1;
            Ok(Limited(self.0.open(id, from, patience)?, (id.id == "b").then(|| self.1.clone())))
        }
    }

    for (rate, channels) in [(RATE, 2), (48_000, 1)] {
        let run = |protect: bool, slow: bool, trace: Option<Trace>| {
            let mut m = blank();
            (m.out_start_ms, m.in_start_ms, m.duration_ms, m.out_fade_end_ms) = (1_000, 0, 26_000, 26_000);
            m.in_loop = Some(InLoop { ms: 8_277, repeats: 2 });
            m.loop_pickup = protect.then_some(nori_player::types::LoopPickup { cue_ms: 0, slice_ms: 8_277, tempo_ratio: 1.0 });
            let mut b = vec![4_000; 14 * rate as usize * channels];
            b[rate as usize * 81 / 10 * channels..rate as usize * 9 * channels].fill(-4_000);
            let mut tracks = Tracks::default();
            tracks.push(Track::new("a", Audio::pcm(RATE, 2, &vec![0; frames(27.0) * 2])));
            tracks.push(Track::new("b", Audio::pcm(rate, channels, &b)));
            let source = Stream(tracks, Arc::new(AtomicBool::new(!slow)), 0);
            let mut queue = Playlist::default();
            queue.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
            let mut p = Player::build(source, queue, Planned { plan: Some(m), now_ms: 0, log: Vec::new(), trace }, AudioTrack::new());
            p.play_from(0);
            let mut clocks = Vec::new();
            for tick in 1..=4_000 {
                p.sink.advance(STEP_MS * 1000);
                p.turn(p.now_ms + STEP_MS);
                if slow && tick * STEP_MS == 9_130 {
                    assert!(p.starved());
                    p.tracks.1.store(true, Relaxed);
                }
                clocks.push((p.current(), p.position_ms()));
                if p.ended() { break; }
            }
            assert!(p.ended() && p.sink.gaps.is_empty(), "protected {protect}, {rate} Hz, gaps {:?}", p.sink.gaps);
            assert_eq!(p.tracks.2, 2);
            assert!(p.sink.heard_frames > frames(31.0) as u64);
            if let Some(trace) = &p.app.trace {
                let seqs = p.queue.read(|q| q.seqs().clone());
                let mut all = trace.records();
                let r = all.next().unwrap();
                assert_eq!((r.from.seq, r.into.unwrap().seq), (seqs[0], seqs[1]), "{r}");
                let next = all.next().unwrap();
                assert_eq!(r.into, Some(next.from));
                assert!(next.pickup.is_none() && r.from.serial != next.from.serial);
                assert_eq!(r.reached, Reached::HeardOut);
                assert!(r.unexplained().is_empty() && r.changes.is_empty());
                let planned = &r.plans.last().unwrap().plan.as_ref().unwrap().mixer;
                assert_eq!(r.played.as_ref().unwrap().0.loop_pickup, planned.loop_pickup);
                assert_eq!(planned.loop_pickup.is_some(), protect);
                let line = r.to_string();
                if !protect {
                    assert!(r.pickup.is_none() && !line.contains("pickup"), "{r}");
                } else if slow {
                    let Some(PickupRender::Original { why: PickupFallback::ReaderPending, captured_frames }) = r.pickup else { panic!("{r}") };
                    assert!((frames(8.18)..frames(8.277)).contains(&captured_frames), "{r}");
                    assert!(line.contains("original pickup released (ReaderPending"), "{r}");
                } else {
                    assert_eq!(r.pickup, Some(PickupRender::Borrowed { wraps: 2, partial_frames: 0 }), "{r}");
                    assert!(line.contains("donor for 2 full wraps"), "{r}");
                }
                println!("{rate} Hz, slow {slow}, {r}");
            }
            (p.sink.heard_samples(), clocks)
        };
        let (plain, clocks) = run(false, true, Some(Trace::default()));
        for slow in [false, true] {
            let (protected, actual) = run(true, slow, Some(Trace::default()));
            let (off, times) = run(true, slow, None);
            assert!(protected == off && actual == times);
            if slow {
                assert!(plain == protected, "all repeats and the continuation at {rate} Hz");
                assert!(actual == clocks, "song clocks at {rate} Hz");
            }
            for pass in 0..3 {
                let at = frames(1.0 + 8.277 * pass as f64 + 8.2) * 2;
                let marker = protected[at];
                let original = slow || pass == 2;
                assert!(if original { marker < -100 } else { marker > 100 }, "{rate} Hz, slow {slow}, pass {pass}, marker {marker}");
            }
        }
    }
}

/// Two copies of the same pair. The first protects its pickup, the second loops normally.
#[test]
fn repeated_pickup_belongs_only_to_its_queue_entries() {
    let mut m = blank();
    (m.out_start_ms, m.in_start_ms, m.duration_ms, m.out_fade_end_ms) = (1_000, 0, 7_000, 7_000);
    m.in_loop = Some(InLoop { ms: 1_600, repeats: 3 });
    m.loop_pickup = Some(nori_player::types::LoopPickup { cue_ms: 0, slice_ms: 1_600, tempo_ratio: 1.0 });
    let mut tracks = Tracks::default();
    for id in ["a", "b"] {
        tracks.push(Track::new(id, Audio::pcm(RATE, 2, &vec![1_000; frames(8.0) * 2])));
    }
    let mut queue = Playlist::default();
    queue.set(["a", "b", "a", "b"].map(ItemKey::own).to_vec(), Some(0), false, 0);
    let seqs = queue.seqs().clone();
    let app = Planned { plan: Some(m), now_ms: 0, log: Vec::new(), trace: Some(Trace::default()) };
    let mut p: Rig = Player::build(tracks, queue, app, AudioTrack::new());
    p.play_from(0);
    for _ in 0..5_000 {
        p.sink.advance(STEP_MS * 1000);
        p.turn(p.now_ms + STEP_MS);
        if p.current() == Some(1) {
            p.app.plan.as_mut().unwrap().loop_pickup = None;
        }
        if p.ended() { break; }
    }
    assert!(p.ended() && p.sink.gaps.is_empty());
    let trace = p.app.trace.unwrap();
    let mut mixes = trace.records().filter(|r| r.played.is_some());
    let first = mixes.next().unwrap();
    let second = mixes.next().unwrap();
    assert!(mixes.next().is_none());
    assert_eq!((first.from.seq, first.into.unwrap().seq), (seqs[0], seqs[1]));
    assert_eq!((second.from.seq, second.into.unwrap().seq), (seqs[2], seqs[3]));
    assert!(first.into.unwrap().serial < second.from.serial);
    assert_eq!(first.pickup, Some(PickupRender::Borrowed { wraps: 3, partial_frames: 0 }), "{first}");
    assert!(second.played.as_ref().unwrap().0.loop_pickup.is_none() && second.pickup.is_none(), "{second}");
}

/// A DJ can leave between lines, but leaving before the first one can
/// turn a short vocal record into an instrumental. Only that line is on the right.
#[test]
fn short_song_keeps_its_only_line_between_two_mixes() {
    use nori_player::automix::{VocalPhrases, ANALYSIS_VERSION};
    use nori_player::sim::{prefs_off, Player};
    use nori_player::transitions::TransitionPrefs;
    use nori_player::types::VocalSpan;

    let record = |id: &str, seconds: i64, line: i64| {
        let end = seconds * 1000;
        let beats = |from: i64| (from..(from + 64_000).min(end)).step_by(500)
            .map(|at_ms| Beat { at_ms, downbeat: at_ms % 2_000 == 0, sure: true }).collect();
        let bars = |from: i64| (from..(from + 64_000).min(end)).step_by(2_000).map(|start_ms| BarProfile {
            start_ms, pulse: 0.9, voice: if (line..line + 4_000).contains(&start_ms) { 0.95 } else { 0.0 },
            repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default()
        }).collect();
        let tail = (end - 64_000).max(0);
        let mut a = TrackAnalysis {
            song_id: id.into(), analysis_version: ANALYSIS_VERSION, duration_ms: end, silence_end_ms: end, lufs: -12.0,
            bpm: 120.0, beats_per_bar: 4, bpm_confidence: 0.95, stability: 0.95, downbeat_confidence: 0.95,
            intro_bpm: 120.0, intro_bpm_confidence: 0.95, intro_stability: 0.95, outro_bpm: 120.0, outro_bpm_confidence: 0.95, outro_stability: 0.95,
            intro_beats: beats(0), outro_beats: beats(tail), intro_bars: bars(0), outro_bars: bars(tail),
            mixramp_start_ms: 300, mixramp_end_ms: end - 500, outro_start_ms: end - 8_000, ..Default::default()
        };
        a.apply_vocals(VocalPhrases::Timed(vec![VocalSpan { start_ms: line, end_ms: line + 4_000 }]));
        a
    };
    let style = MixStyle::Dj;
    let prefs = TransitionPrefs { auto_mix: true, style, auto_mix_max_s: style.longest_s(), max_tempo_change_pct: style.tempo_pct(), ..prefs_off() };
    let rate = 16_000;
    let beat = marked(rate, 0.5, 0, 0.0, &[(120.0, 0.0, 0.35)]);
    let outer = Track::new("a", Audio::looped(rate, 2, &beat, 120 * u64::from(rate)));
    let mut middle = marked(rate, 60.0, 1, 52.0, &[(880.0, 0.0, 4.0)]);
    for (frame, pulse) in middle.as_chunks_mut::<2>().0.iter_mut().zip(beat.as_chunks::<2>().0.iter().cycle()) { frame[0] = pulse[0]; }
    let mut p = Player::with_prefs(vec![outer.clone(), Track::new("b", Audio::pcm(rate, 2, &middle)), outer], prefs);
    p.app.analyses.extend([("a".into(), record("a", 120, 0)), ("b".into(), record("b", 60, 52_000))]);
    p.app.trace = Some(Trace::default());
    p.play_from(0);
    assert!(p.run_to_end(310_000) && p.sink.gaps.is_empty());
    let seqs = p.queue.read(|q| q.seqs().to_vec());
    let trace = p.app.trace.unwrap();
    let mixes: Vec<_> = trace.records().filter(|r| r.played.is_some()).collect();
    // Measure the marker on the card in 100 ms blocks. Allow one
    // partial block at each edge, and require a continuous line.
    let heard = p.sink.heard_samples();
    let blocks: Vec<_> = heard.chunks_exact(2 * rate as usize / 10).enumerate().filter_map(|(i, block)| {
        let right: Vec<_> = block.iter().skip(1).step_by(2).map(|&x| f64::from(x)).collect();
        (level_at(&right, 880.0, f64::from(rate)) > 2_000.0).then_some(i)
    }).collect();
    assert!(blocks.len() >= 38 && blocks.windows(2).all(|w| w[1] == w[0] + 1), "lost the four-second line: {blocks:?}");
    assert_eq!(mixes.len(), 2);
    for (r, pair) in mixes.iter().zip(seqs.windows(2)) {
        assert_eq!(r.reached, Reached::HeardOut, "{r}");
        assert_eq!([r.from.seq, r.into.unwrap().seq], pair);
    }
}
