//! The whole engine writing AudioTracks on a simulated output ([`super::air`]): what the ear hears at each
//! kind of change, sample by sample, against the songs themselves.

use std::time::Duration;

use nori_core::ItemKey;
use nori_engine::testing::{Device, Stepper, Virtual};
use nori_engine::{Engine, OffloadOutput, Lead, Settings, SharedQueue, Sound, State};
use nori_player::automix::analysis::Analyzer;
use nori_player::automix::ANALYSIS_VERSION;
use nori_player::engine::{Host, Plan};
use nori_player::pipeline::{App, Songs as SongList, Splice};
use nori_player::sim;
use nori_player::stage::{Inputs, Prepares, Preparing, Slot, SoundStage, StageMaker, StageSpec, Tap};
use nori_player::transitions::TransitionPrefs;
use nori_player::types::TrackAnalysis;

use super::chip::{mp3, Chip};
use super::air::{frames_of, Air, Output, BLUETOOTH, MS, RATE, SPEAKER};
use super::tests::{wav, wav_at, Songs, TestTicks, Wavs};
use super::*;

/// The app, changed while the engine plays.
#[derive(Clone)]
struct Live(Arc<Mutex<sim::App>>);

impl Host for Live {
    fn plan_for(&mut self, outgoing: &ItemKey, seq: u64) -> Option<Plan> {
        self.0.lock().plan_for(outgoing, seq)
    }
    fn wants_analysis(&mut self, song: &ItemKey) -> Option<u64> {
        self.0.lock().wants_analysis(song)
    }
    fn analysed(&mut self, song: &ItemKey, analyzer: Analyzer, channels: usize, frames: u64, rate: u32) {
        self.0.lock().analysed(song, analyzer, channels, frames, rate);
    }
    fn log(&mut self, message: &str) {
        self.0.lock().log(message);
    }
    fn now_ms(&self) -> i64 {
        self.0.lock().now_ms()
    }
}

impl App for Live {
    fn clock(&mut self, now_ms: i64) {
        self.0.lock().clock(now_ms);
    }
    fn auto_mix(&self) -> bool {
        self.0.lock().auto_mix()
    }
    fn window<S: SongList>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.lock().window(songs, ids, seqs, shuffling);
    }
    fn transitions_off(&mut self, off: bool) {
        self.0.lock().transitions_off(off);
    }
    fn gain(&mut self, list: &nori_player::playlist::Playlist, index: usize) -> f32 {
        self.0.lock().gain(list, index)
    }
    fn spliced(&mut self, what: &str, at: Splice) {
        self.0.lock().spliced(what, at);
    }
}

/// The output's mixer, once per period.
impl Device for Air {
    fn due_ns(&self) -> i64 {
        self.next_mix
    }
    fn tick(&mut self, now_ns: i64) -> bool {
        self.mix(now_ns)
    }
}

struct Phone {
    engine: Engine,
    time: Stepper<Air>,
    queue: SharedQueue,
    app: Live,
    out: Output,
    chip: Option<Chip>,
    server: Arc<Slow>,
    /// The places the engine said the music went on at on another path.
    placed: Arc<Mutex<Vec<(usize, i64)>>>,
}

/// Songs whose server answers for the second no sooner than `until_ns`.
struct Slow {
    songs: Songs,
    until_ns: i64,
    /// When set, the first song gets a new URL that answers at this time.
    reopen_ns: std::sync::OnceLock<i64>,
    clock: Virtual,
}

impl nori_engine::ByteSource for Slow {
    fn open(&self, url: &str, from: u64) -> Result<nori_engine::Body, nori_engine::OpenError> {
        if url == "s1" && self.clock.now_ns() < self.until_ns {
            self.clock.delivery().at(self.until_ns);
        }
        if url == "s0-reopened" {
            self.clock.delivery().at(*self.reopen_ns.get().expect("new URL"));
            return self.songs.0.open("s0", from);
        }
        self.songs.0.open(url, from)
    }
}

struct SlowSongs(Arc<Slow>);

impl nori_engine::Library for SlowSongs {
    fn locate(&mut self, id: &ItemKey) -> Result<nori_engine::Located, String> {
        let songs = Songs(self.0.songs.0.clone()).locate(id)?;
        let url = if id.id.as_str() == "s0" && self.0.reopen_ns.get().is_some() { "s0-reopened" } else { id.id.as_str() };
        Ok(nori_engine::Located { source: nori_engine::Source::Url { url: url.to_string(), bytes: self.0.clone() }, ..songs })
    }
    fn about(&self, id: &ItemKey) -> nori_player::transitions::WindowSong {
        self.0.songs.about(id)
    }
}

/// `secs` of noise, no sample near zero: any silence is a gap.
fn music(secs: u32, seed: u64) -> Vec<i16> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..secs * RATE * 2)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = 2_000 + (x >> 49) as i16 % 9_000;
            if x & 1 == 0 { v } else { -v }
        })
        .collect()
}

impl Phone {
    fn on(out: Output, songs: &[&[i16]], settings: Settings, tracks: usize) -> Phone {
        Phone::with(out, songs.iter().map(|s| wav(s)).collect(), settings, tracks, 0)
    }

    /// Playing `files`; the server has the second no sooner than at `slow_ms`.
    fn with(out: Output, files: Vec<Vec<u8>>, settings: Settings, tracks: usize, slow_ms: i64) -> Phone {
        Phone::decoding(out, files, settings, tracks, slow_ms, None)
    }

    /// With a decoder of its own for the MP3s among `files`, if they are given as the songs they are.
    fn decoding(out: Output, files: Vec<Vec<u8>>, settings: Settings, tracks: usize, slow_ms: i64, songs: Option<Vec<Arc<Vec<i16>>>>) -> Phone {
        let names: Vec<String> = (0..files.len()).map(|k| format!("s{k}")).collect();
        let mp3s = if songs.is_some() { files.clone() } else { Vec::new() };
        let wavs = Arc::new(Wavs(names.iter().cloned().zip(files.into_iter().map(Arc::new)).collect()));
        let queue = SharedQueue::default();
        queue.0.lock().set(names.iter().map(ItemKey::own).collect(), Some(0), false, 0);
        let clock = Virtual::default();
        let ticks = Arc::new(TestTicks(clock.clone()));
        let reads = ticks.clone();
        let now: super::air::Now = Arc::new(move || reads.now_ns());
        let chip = songs.map(|songs| Chip::new(out, now.clone(), &mp3s, songs));
        let (mut air, mut opener) = Air::new(out, now);
        air.chip = chip.clone();
        opener.most = tracks.max(1);
        // None: not even one beside the phone's decoder.
        opener.beside = chip.clone().filter(|_| tracks == 0);
        let shared = Arc::new(Shared { ticks: Ticks(ticks), ..Shared::default() });
        let output = TrackOutput::new(Box::new(opener), false, shared);
        let mut app = sim::App::new();
        app.prefs = sim::prefs_off();
        let app = Live(Arc::new(Mutex::new(app)));
        let config = nori_engine::Config { settings, ..Default::default() };
        let until_ns = clock.now_ns() + slow_ms * MS;
        let placed: Arc<Mutex<Vec<(usize, i64)>>> = Arc::default();
        let said = placed.clone();
        let server = Arc::new(Slow { songs: Songs(wavs), until_ns, reopen_ns: Default::default(), clock: clock.clone() });
        let library = SlowSongs(server.clone());
        let engine = Engine::start_on(library, app.clone(), queue.clone(), Box::new(output), chip.clone().map(|c| Box::new(c) as Box<dyn OffloadOutput>), config, clock.clone(), move |e| {
            if let nori_engine::Event::Placed { index, ms } = e {
                said.lock().push((index, ms));
            }
        });
        engine.queue_changed();
        engine.play_at(0, 0);
        Phone { engine, time: Stepper::new(clock, Arc::new(Mutex::new(air))), queue, app, out, chip, server, placed }
    }

    fn new(out: Output, songs: &[&[i16]]) -> Phone {
        Phone::on(out, songs, Settings::default(), 3)
    }

    fn run(&self, ms: u64) {
        self.time.run(Duration::from_millis(ms));
    }

    /// What was heard up to now from the first sound on, in 16-bit steps; and the frame now.
    fn heard(&self) -> Vec<[f64; 2]> {
        let air = self.time.device.lock();
        let now = frames_of(self.time.clock.now_ns()) as usize;
        let heard = &air.heard[..now.min(air.heard.len())];
        let first = heard.iter().position(|h| h[0] != 0.0).unwrap_or(heard.len());
        heard[first..].iter().map(|h| h.map(|v| v * 32_768.0)).collect()
    }

    /// The place in the song, ms, read now.
    fn place(&self) -> i64 {
        self.engine.look();
        self.time.clock.settle();
        self.engine.status().position_ms
    }

    /// (Tracks opened, those open now).
    fn tracks(&self) -> (usize, usize) {
        let air = self.time.device.lock();
        let wires = air.wires.lock();
        (wires.len(), wires.iter().filter(|w| !w.lock().released).count())
    }

    /// Frames from the call to a change to its being heard.
    fn soon(&self) -> usize {
        frames_of((self.out.delay_ms + 2 * self.out.period_ms + 260) * MS) as usize
    }
}

/// `heard` is `song`'s frames from `from` on, each once and in order, at a level between `low` and `high`.
fn assert_plays(what: &str, heard: &[[f64; 2]], song: &[i16], from: usize, (low, high): (f64, f64)) {
    for (i, h) in heard.iter().enumerate() {
        for (c, h) in h.iter().enumerate() {
            let Some(&v) = song.get((from + i) * 2 + c) else { panic!("{what}: past the song's end") };
            let (a, b) = (f64::from(v) * low, f64::from(v) * high);
            assert!(*h >= a.min(b) - 1.6 && *h <= a.max(b) + 1.6, "{what}: frame {i} of {} (channel {c}) heard at {}, not from {a} to {b}", heard.len(), h);
        }
    }
}

const ONE: (f64, f64) = (1.0, 1.0);

fn at_preamp(db: f64) -> Settings {
    Settings { sound: Sound { preamp_db: db, ..Sound::default() }, ..Settings::default() }
}

#[test]
fn the_same_music_in_another_track_is_the_same_sound() {
    // A sound page opened and closed: a small track takes over, and is filled again. Sample for sample.
    for out in [SPEAKER, BLUETOOTH] {
        let a = music(40, 1);
        let p = Phone::new(out, &[&a]);
        for k in 0..3 {
            p.run(6_037);
            p.engine.set_shallow(true);
            p.run(3_011);
            p.engine.set_shallow(false);
            assert_eq!(p.tracks(), (k + 2, 1), "{out:?}: one took over");
        }
        let heard = p.heard();
        assert!(heard.len() > 26 * RATE as usize);
        for (i, h) in heard.iter().enumerate() {
            assert!((h[0] - f64::from(a[i * 2])).abs() < 1e-3 && (h[1] - f64::from(a[i * 2 + 1])).abs() < 1e-3, "{out:?}: frame {i} is the song's: {h:?}");
        }
        p.engine.stop();
    }
}

#[test]
fn a_sound_change_is_heard_soon_and_loses_nothing() {
    let half = 10f64.powf(-6.0 / 20.0);
    for out in [SPEAKER, BLUETOOTH] {
        for shallow in [false, true] {
            for what in ["equalizer", "slider", "replay gain"] {
                let a = music(30, 2);
                let p = Phone::new(out, &[&a]);
                p.engine.set_shallow(shallow);
                p.run(9_500);
                let before = p.heard().len();
                let level = match what {
                    "equalizer" => {
                        p.engine.set_settings(at_preamp(-6.0));
                        half
                    }
                    "slider" => {
                        for k in 1..=24 {
                            p.engine.set_settings(at_preamp(-0.25 * f64::from(k)));
                            p.run(25);
                        }
                        half
                    }
                    _ => {
                        p.app.0.lock().gains.insert("s0".into(), 0.5);
                        p.engine.gain_changed();
                        0.5
                    }
                };
                let asked = p.heard().len();
                p.run(4_000);
                let heard = p.heard();
                let what = format!("{what}, shallow {shallow}, on {out:?}");
                assert_plays(&what, &heard[..before], &a, 0, ONE);
                // The fade between the two sounds, and for a slider one more change after the last under way.
                let by = asked + p.soon() + if what.starts_with("slider") { p.soon() } else { 0 } + frames_of(60 * MS) as usize;
                assert_plays(&what, &heard[before..by], &a, before, (level, 1.0));
                assert_plays(&what, &heard[by..], &a, by, (level, level));
                assert_eq!(p.tracks().1, 1, "{what}");
                p.engine.stop();
            }
        }
    }
}

/// Where `heard` from `at` on is in `song`, at `level`.
fn place_in(heard: &[[f64; 2]], at: usize, song: &[i16], level: f64) -> Option<usize> {
    (0..song.len() / 2 - 8).find(|&f| (0..8).all(|i| (heard[at + i][0] - f64::from(song[(f + i) * 2]) * level).abs() < 1.6))
}

/// The longest run of silence, frames.
fn silence(heard: &[[f64; 2]]) -> usize {
    let (mut run, mut longest) = (0, 0);
    for h in heard {
        run = if h[0] == 0.0 { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

#[test]
fn with_no_second_track_a_change_waits_for_what_is_written() {
    let a = music(40, 3);
    let p = Phone::on(SPEAKER, &[&a], Settings::default(), 1);
    p.run(9_500);
    let before = p.heard().len();
    p.engine.set_settings(at_preamp(-6.0));
    p.run(16_000);
    let heard = p.heard();
    assert_eq!(p.tracks(), (1, 1));
    let half = 10f64.powf(-6.0 / 20.0);
    let by = before + 13 * RATE as usize;
    assert_plays("before", &heard[..by], &a, 0, (half, 1.0));
    assert_plays("after", &heard[by..], &a, by, (half, half));
    p.engine.stop();
}

#[test]
fn a_jump_crosses_over() {
    let (a, b, c) = (music(60, 7), music(60, 10), music(60, 11));
    for out in [SPEAKER, BLUETOOTH] {
        for shallow in [false, true] {
            for (what, song, place) in [("seek", &a, 40), ("skip", &b, 0)] {
                let what = format!("{what}, shallow {shallow}, on {out:?}");
                let p = Phone::on(out, &[&a, &b], Settings { fade_ms: 200, ..Settings::default() }, 3);
                p.engine.set_shallow(shallow);
                p.run(9_500);
                let before = p.heard().len();
                if place > 0 {
                    p.engine.seek(40_000);
                } else {
                    p.engine.go_to(1, 0);
                }
                p.run(3_000);
                let heard = p.heard();
                assert_eq!(silence(&heard), 0, "{what}: no gap");
                let on = place * RATE as usize;
                let at = heard.len() - RATE as usize;
                let came = at - (place_in(&heard, at, song, 1.0).expect("the new music") - on);
                assert!(came > before && came <= before + p.soon(), "{what}: heard {} frames after", came - before);
                // The old plays to within a mix of the new, each at its own level.
                let mix = frames_of(2 * out.period_ms * MS) as usize;
                // Faded in at the start.
                let on_full = RATE as usize / 2;
                assert_plays(&what, &heard[on_full..came - mix], &a, on_full, ONE);
                assert_plays(&what, &heard[came + mix..], song, on + mix, ONE);
                let place = p.place() - on as i64 / 48;
                let ear = (heard.len() - came) as i64 / 48;
                assert!((place - ear).abs() < 40, "{what}: shows {place} ms, heard {ear}");
                assert_eq!(p.tracks().1, 1, "{what}");
                p.engine.stop();
            }
        }
        // Skip after skip, faster than any is heard: the last one plays, from its start.
        for step_ms in [5, 40, 90, 130, 200, 350] {
            let what = format!("skips {step_ms} ms apart on {out:?}");
            let p = Phone::new(out, &[&a, &b, &a, &b, &a, &b, &c]);
            p.run(9_500);
            for k in 1..=6 {
                p.engine.go_to(k, 0);
                p.run(step_ms);
            }
            p.run(3_000);
            let heard = p.heard();
            let at = heard.len() - RATE as usize;
            let on = place_in(&heard, at, &c, 1.0).expect("the last song");
            assert!(on >= 90 * RATE as usize / 100 && silence(&heard) <= frames_of(400 * MS) as usize, "{what}: {on}, {} frames silent", silence(&heard));
            assert_plays(&what, &heard[at..], &c, on, ONE);
            assert_eq!((p.engine.status().index, p.tracks().1), (Some(6), 1), "{what}");
            p.engine.stop();
        }
        // Skipped while paused: silent, then the new song from its start.
        let p = Phone::on(out, &[&a, &b], Settings { fade_ms: 200, ..Settings::default() }, 3);
        p.run(9_500);
        p.engine.pause();
        p.run(1_000);
        let paused = p.heard().len();
        p.engine.go_to(1, 0);
        p.run(1_000);
        assert!(p.heard()[paused..].iter().all(|h| h[0] == 0.0), "{out:?}: silent");
        p.engine.play();
        p.run(3_000);
        let heard = p.heard();
        let at = heard.len() - RATE as usize;
        let on = place_in(&heard, at, &b, 1.0).expect("the new song");
        assert_plays("played on", &heard[at..], &b, on, ONE);
        assert!(on < 2 * RATE as usize + RATE as usize / 10);
        // And paused while a jump is on its way.
        for after in [10, 60, 120, 250] {
            p.engine.seek(20_000);
            p.run(after);
            p.engine.pause();
            p.run(1_000);
            assert!(p.heard().iter().rev().take(RATE as usize / 4).all(|h| h[0] == 0.0), "{out:?}: paused after {after} ms");
            p.engine.play();
            p.run(3_000);
            let heard = p.heard();
            let on = place_in(&heard, heard.len() - 4_800, &b, 1.0).expect("the song");
            assert!(on.abs_diff(23 * RATE as usize) < RATE as usize, "{out:?}: paused after {after} ms: at {on}");
            assert_eq!(p.tracks().1, 1);
        }
        p.engine.stop();
    }
}

#[test]
fn a_skip_to_another_rate_crosses_over() {
    // 48 to 96 kHz and back: the old song plays on until the new is at the mixer in a track of its own rate.
    let (a, b) = (music(40, 14), music(80, 15));
    let every_other: Vec<i16> = b.as_chunks::<4>().0.iter().flat_map(|f| [f[0], f[1]]).collect();
    for out in [SPEAKER, BLUETOOTH] {
        let p = Phone::with(out, vec![wav(&a), wav_at(&b, 2 * RATE)], Settings::default(), 3, 0);
        p.run(9_500);
        for (k, song) in [(1, &every_other), (0, &a)] {
            let before = p.heard().len();
            p.engine.go_to(k, 0);
            p.run(5_000);
            let heard = p.heard();
            assert_eq!(silence(&heard), 0, "{out:?}, to song {k}");
            let at = heard.len() - RATE as usize;
            let came = at - place_in(&heard, at, song, 1.0).expect("the new song");
            assert!(came <= before + p.soon(), "{out:?}, to song {k}: after {} frames", came - before);
            assert_plays("after", &heard[at..], song, at - came, ONE);
            assert_eq!(p.tracks().1, 1);
            let ear = (heard.len() - came) as i64 / 48;
            assert!((p.place() - ear).abs() < 40, "{out:?}: shows {}, heard {ear}", p.place());
        }
        p.engine.stop();
        // With no second track it is a new one after the old.
        let p = Phone::with(out, vec![wav(&a), wav_at(&b, 2 * RATE)], Settings::default(), 1, 0);
        p.run(9_500);
        p.engine.go_to(1, 0);
        p.run(5_000);
        let heard = p.heard();
        let at = heard.len() - RATE as usize;
        let on = place_in(&heard, at, &every_other, 1.0).expect("the new song");
        assert_plays("refused", &heard[at..], &every_other, on, ONE);
        p.engine.stop();
    }
}

#[test]
fn a_song_that_takes_long_to_come() {
    // The old song for 0.3 s, silence until the bytes are there, then the new from its first frame.
    let (a, b) = (music(40, 16), music(40, 17));
    for out in [SPEAKER, BLUETOOTH] {
        let p = Phone::with(out, vec![wav(&a), wav(&b)], Settings::default(), 3, 11_500);
        p.run(9_500);
        let before = p.heard().len();
        p.engine.go_to(1, 0);
        p.run(6_000);
        let heard = p.heard();
        let at = heard.len() - RATE as usize;
        let came = at - place_in(&heard, at, &b, 1.0).expect("the new song");
        let quiet = came - heard[..came].iter().rposition(|h| h[0] != 0.0).expect("the old song") - 1;
        let ms = |frames: usize| frames / 48;
        assert!((250..700).contains(&ms(came - quiet - before)), "{out:?}: the old plays {} ms on", ms(came - quiet - before));
        assert!((1_900..2_700).contains(&ms(came - before)), "{out:?}: the new after {} ms", ms(came - before));
        let mix = frames_of(2 * out.period_ms * MS) as usize;
        assert_plays("the new", &heard[came + mix..], &b, mix, ONE);
        assert_eq!(p.tracks().1, 1);
        p.engine.stop();
    }
}

#[test]
fn a_seek_in_a_mix_crosses_over() {
    let (a, b) = (music(20, 12), music(40, 13));
    let p = Phone::new(SPEAKER, &[&a, &b]);
    p.app.0.lock().prefs = TransitionPrefs { crossfade_s: 6, ..sim::prefs_off() };
    p.engine.replan();
    p.run(17_000);
    p.engine.seek(30_000);
    p.run(3_000);
    let heard = p.heard();
    // Two songs' samples may cancel out.
    assert!(silence(&heard) < 4);
    let at = heard.len() - RATE as usize;
    let on = place_in(&heard, at, &b, 1.0).or_else(|| place_in(&heard, at, &a, 1.0)).expect("one song alone");
    assert_plays("sought", &heard[at..], if p.engine.status().index == Some(1) { &b } else { &a }, on, ONE);
    p.engine.stop();
}

#[test]
fn what_follows_is_changed_in_time() {
    // The next song is in the track already, 12 s ahead, when it is taken out of the queue, and when the mix
    // into it is asked for: nothing of the song heard is touched, nothing else heard.
    for out in [SPEAKER, BLUETOOTH] {
        let (a, b, c) = (music(20, 4), music(20, 5), music(20, 6));
        for at_ms in [15_000, 19_000, 19_600] {
            let what = format!("queue changed at {at_ms} ms on {out:?}");
            let p = Phone::new(out, &[&a, &b, &c]);
            p.run(at_ms);
            p.queue.0.lock().remove(1, 2);
            p.engine.queue_changed();
            p.run(8_000);
            let heard = p.heard();
            assert_plays(&what, &heard[..a.len() / 2], &a, 0, ONE);
            assert_plays(&what, &heard[a.len() / 2..], &c, 0, ONE);
            assert_eq!(p.engine.status().index, Some(1), "{what}");
            p.engine.stop();
        }
        let what = format!("a crossfade asked for on {out:?}");
        let p = Phone::new(out, &[&a, &b]);
        p.run(13_000);
        p.app.0.lock().prefs = TransitionPrefs { crossfade_s: 4, ..sim::prefs_off() };
        p.engine.replan();
        p.run(12_000);
        let heard = p.heard();
        let (starts, ends) = (15 * RATE as usize, 20 * RATE as usize);
        assert_plays(&what, &heard[..starts], &a, 0, ONE);
        assert_plays(&what, &heard[ends + 4_800..], &b, 4 * RATE as usize + 4_800, ONE);
        p.engine.stop();
    }
}

#[test]
fn paused_and_sought() {
    for out in [SPEAKER, BLUETOOTH] {
        let a = music(60, 7);
        // Paused, changed while paused, played on: at the new sound from where it was.
        let p = Phone::on(out, &[&a], Settings { fade_ms: 200, ..Settings::default() }, 3);
        p.run(9_500);
        p.engine.pause();
        p.run(2_000);
        assert_eq!(p.engine.status().state, State::Paused);
        p.engine.set_settings(Settings { fade_ms: 200, ..at_preamp(-6.0) });
        p.run(1_000);
        let resumed = p.heard().len();
        p.engine.play();
        p.run(4_000);
        let heard = p.heard();
        let half = 10f64.powf(-6.0 / 20.0);
        let on = resumed + heard[resumed..].iter().position(|h| h[0] != 0.0).expect("plays on");
        assert!(on - resumed <= p.soon(), "{out:?}: played on after {} frames", on - resumed);
        let at = heard.len() - RATE as usize;
        let from = (0..a.len() / 2 - 8).find(|&f| (0..8).all(|i| (heard[at + i][0] - f64::from(a[(f + i) * 2]) * half).abs() < 1.6)).expect("the song");
        assert_plays("on", &heard[at..], &a, from, (half, half));
        let lost = (from - (at - on)) as i64 - frames_of(9_500 * MS) as i64;
        assert!(lost.abs() <= p.soon() as i64, "{out:?}: on from where it paused: {lost} frames off");
        p.engine.stop();

        // A seek: the new place alone, from its first frame.
        let p = Phone::new(out, &[&a]);
        p.run(9_500);
        p.engine.seek(40_000);
        p.run(3_000);
        let heard = p.heard();
        let at = heard.len() - RATE as usize;
        let from = (0..a.len() / 2 - 8).find(|&f| (0..8).all(|i| (heard[at + i][0] - f64::from(a[(f + i) * 2])).abs() < 1.6)).expect("the song");
        assert_plays("sought", &heard[at..], &a, from, ONE);
        assert!(from >= 40 * RATE as usize + at - heard.len() + 2 * RATE as usize, "{out:?}: heard soon");
        assert!(p.place() > 42_000);
        p.engine.stop();
    }
}

#[test]
fn faster_and_without_silence() {
    let mut a = music(60, 8);
    // Silence from 30 to 34 s.
    a[60 * RATE as usize..68 * RATE as usize].fill(0);
    let p = Phone::new(SPEAKER, &[&a]);
    p.run(9_500);
    p.engine.set_settings(Settings { speed: 1.25, ..Settings::default() });
    p.run(1_000);
    let (at, from) = (p.place(), p.heard().len());
    p.run(8_000);
    let gone = p.place() - at;
    assert!((gone - 10_000).abs() < 60, "{gone} ms of the song in 8 s");
    let heard = p.heard();
    assert!(heard[from - RATE as usize..].windows(200).all(|w| w.iter().any(|h| h[0].abs() > 100.0)), "no gap");
    p.engine.set_settings(Settings { skip_silence: true, ..Settings::default() });
    p.run(18_000);
    let heard = p.heard();
    let (mut run, mut longest) = (0, 0);
    for h in &heard[from..] {
        run = if h[0].abs() < 4.0 { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    assert!(longest < 2 * RATE as usize, "the silence is skipped: {longest} frames left");
    assert_eq!(p.tracks().1, 1);
    p.engine.stop();
}

#[test]
fn a_guest_moves_to_the_hosts_place_without_a_gap() {
    for out in [SPEAKER, BLUETOOTH] {
        let a = music(60, 9);
        let p = Phone::new(out, &[&a]);
        p.run(9_500);
        // The host is 250 ms further on.
        let there = p.place() as f64 + 250.0;
        let from = p.heard().len();
        for k in 0..12 {
            let lead = Lead { index: 0, ms: there + f64::from(k) * 1_000.0, ago_us: 0, there_us: i64::from(k) * 1_000_000, clock_rate: 1.0, rate: 1.0, playing: true, preparing: false, fade_us: 0, speed: 1.0, pitch: 1.0, mix: None, mix_place: None };
            p.engine.follow(Some(lead));
            p.run(1_000);
        }
        let off = p.place() as f64 - (there + 12_000.0);
        assert!(off.abs() < 40.0, "{out:?}: {off} ms from the host");
        let heard = p.heard();
        assert!(heard[from..].windows(200).all(|w| w.iter().any(|h| h[0].abs() > 100.0)), "{out:?}: no gap");
        p.engine.stop();
    }
}

/// As the app starts out: the phone's own decoder for what it can.
fn as_shipped() -> Settings {
    Settings { offload: true, fade_ms: 200, ..Settings::default() }
}

/// `song` as an MP3, and as the CPU plays that.
fn coded(song: &[i16]) -> Option<(Vec<u8>, Arc<Vec<i16>>)> {
    let file = mp3(song)?;
    let p = Phone::with(SPEAKER, vec![file.clone()], Settings::default(), 3, 0);
    p.run(song.len() as u64 / 96 + 1_000);
    let heard = p.heard();
    p.engine.stop();
    Some((file, Arc::new(heard.iter().flatten().map(|v| v.round() as i16).collect())))
}

#[test]
fn a_jump_crosses_over_as_shipped() {
    // The songs are the CPU's, the phone's decoder there and wanted.
    let (a, b) = (music(60, 20), music(60, 21));
    for out in [SPEAKER, BLUETOOTH] {
        for (what, song, place) in [("seek", &a, 40), ("skip", &b, 0)] {
            let what = format!("{what} on {out:?}");
            let p = Phone::decoding(out, vec![wav(&a), wav(&b)], as_shipped(), 3, 0, Some(vec![Arc::default(); 2]));
            p.run(9_500);
            let before = p.heard().len();
            if place > 0 {
                p.engine.seek(40_000);
            } else {
                p.engine.go_to(1, 0);
            }
            p.run(3_000);
            let heard = p.heard();
            assert_eq!(silence(&heard), 0, "{what}: no gap");
            let on = place * RATE as usize;
            let at = heard.len() - RATE as usize;
            let came = at - (place_in(&heard, at, song, 1.0).expect("the new music") - on);
            assert!(came > before && came <= before + p.soon(), "{what}: heard {} frames after", came - before);
            let mix = frames_of(2 * out.period_ms * MS) as usize;
            let on_full = RATE as usize / 2;
            assert_plays(&what, &heard[on_full..came - mix], &a, on_full, ONE);
            assert_plays(&what, &heard[came + mix..], song, on + mix, ONE);
            assert_eq!((p.tracks().1, p.chip.as_ref().map(|c| c.tracks().0)), (1, Some(0)), "{what}");
            p.engine.stop();
        }
    }
}

/// How loud `heard` is, per 10 ms, against all of it at `level`.
fn loudness(heard: &[[f64; 2]], level: f64) -> (f64, f64) {
    let rms = |h: &[[f64; 2]]| (h.iter().map(|h| h[0] * h[0]).sum::<f64>() / h.len() as f64).sqrt();
    let parts = heard.as_chunks::<{ RATE as usize / 100 }>().0.iter().map(|h| rms(h) / level);
    parts.fold((f64::MAX, 0.0), |(low, high), v| (low.min(v), high.max(v)))
}

#[test]
fn a_jump_from_the_phones_decoder_crosses_over() {
    let songs = [music(40, 22), music(20, 23), music(20, 24)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, songs): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    for out in [SPEAKER, BLUETOOTH] {
        for (what, to, place) in [("seek", 0, 30), ("skip", 1, 0)] {
            for tracks in [3, 0] {
                let what = format!("{what} with {tracks} tracks on {out:?}");
                let p = Phone::decoding(out, files.clone(), as_shipped(), tracks, 0, Some(songs.clone()));
                let chip = p.chip.clone().expect("one");
                p.run(9_500);
                assert_eq!((chip.tracks(), p.tracks().0), ((1, true), 0), "{what}: the phone decodes it");
                let before = p.heard().len();
                if place > 0 {
                    p.engine.seek(30_000);
                } else {
                    p.engine.go_to(1, 0);
                }
                p.run(3_000);
                let heard = p.heard();
                let at = heard.len() - RATE as usize;
                let on = place * RATE as usize;
                let came = at + on - place_in(&heard, at, &songs[to], 1.0).unwrap_or_else(|| panic!("{what}: the new music"));
                assert_eq!((chip.tracks(), p.tracks().1), ((1, false), 1), "{what}: the CPU plays it");
                let place = p.place() - on as i64 / 48;
                let ear = heard.len() as i64 / 48 - came as i64 / 48;
                assert!((place - ear).abs() < 60, "{what}: shows {place} ms, heard {ear}");
                if tracks == 0 {
                    assert!(silence(&heard) < RATE as usize * 6 / 10, "{what}: {} frames silent", silence(&heard));
                    p.engine.stop();
                    continue;
                }
                assert!(silence(&heard) < 8, "{what}: no gap");
                assert!(came > before && came <= before + p.soon(), "{what}: heard {} frames after", came as i64 - before as i64);
                let (low, _) = loudness(&heard[RATE as usize..], loudness(&heard[RATE as usize..before], 1.0).0);
                assert!(low > 0.6, "{what}: no dip: {low}");
                let mix = frames_of(100 * MS) as usize;
                assert_plays(&what, &heard[came + mix..], &songs[to], on + mix, ONE);
                // From the next song on the phone decodes again.
                p.run(18_000);
                assert_eq!((p.engine.status().index, chip.tracks(), p.tracks().1), (Some(to + 1), (2, true), 0), "{what}: from the next song on");
                p.engine.stop();
            }
        }
    }
}

#[test]
fn a_sound_change_takes_over_from_the_phones_decoder_in_step() {
    let Some((file, song)) = coded(&music(40, 25)) else { return };
    let half = 10f64.powf(-6.0 / 20.0);
    for out in [SPEAKER, BLUETOOTH] {
        let what = format!("{out:?}");
        let p = Phone::decoding(out, vec![file.clone()], as_shipped(), 3, 0, Some(vec![song.clone()]));
        let chip = p.chip.clone().expect("one");
        p.run(9_500);
        assert_eq!((chip.tracks(), p.tracks().0), ((1, true), 0), "{what}: the phone decodes it");
        let before = p.heard().len();
        let from = place_in(&p.heard(), before - 4_800, &song, 1.0).expect("the song") + 4_800;
        p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
        p.run(4_000);
        let heard = p.heard();
        assert_eq!((chip.tracks(), p.tracks().1), ((1, false), 1), "{what}: the CPU plays it");
        let at = heard.len() - RATE as usize;
        let on = place_in(&heard, at, &song, half).expect("the song goes on");
        let off = (on as i64 - from as i64) - (at as i64 - before as i64);
        assert!(off.abs() < 48 * 8, "{what}: {off} frames out of step");
        let by = before + frames_of(1_200 * MS) as usize;
        assert_plays(&what, &heard[by..], &song, (by + on) - at, (half, half));
        assert!(silence(&heard) < 8, "{what}: no gap");
        let level = loudness(&heard[RATE as usize..before], 1.0).0;
        let (low, high) = loudness(&heard[before..by], level);
        assert!(low > 0.38 && high < 1.35, "{what}: from {low} to {high}");
        assert!((p.place() - (on as i64 + i64::from(RATE)) / 48).abs() < 60, "{what}: shows {}", p.place());
        p.engine.stop();
    }
}

#[test]
fn a_sound_change_waiting_across_a_join_uses_the_new_songs_position() {
    let songs = [music(10, 70), music(20, 71)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, songs): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let p = Phone::decoding(SPEAKER, files, as_shipped(), 3, 0, Some(songs.clone()));
    p.run(9_000);
    // The chip has the next song queued. The CPU's copy of the first arrives after the join.
    p.server.reopen_ns.set(p.time.clock.now_ns() + 2_000 * MS).expect("first URL change");
    p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
    p.run(1_700);
    let chip = p.chip.as_ref().expect("phone decoder");
    assert_eq!((p.engine.status().index, chip.tracks()), (Some(1), (1, true)));
    p.run(3_300);
    let heard = p.heard();
    let at = heard.len() - 4_800;
    let on = place_in(&heard, at, &songs[1], 10f64.powf(-6.0 / 20.0)).expect("the second song with the new sound");
    assert!(on.abs_diff(4 * RATE as usize) < RATE as usize / 2, "the second song continued at frame {on}");
    p.engine.stop();
}

#[test]
fn the_phones_decoder_left_in_a_hurry() {
    let songs = [music(40, 26), music(20, 27), music(20, 28)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, songs): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let half = 10f64.powf(-6.0 / 20.0);
    for out in [SPEAKER, BLUETOOTH] {
        let phone = |slow_ms| {
            let p = Phone::decoding(out, files.clone(), as_shipped(), 3, slow_ms, Some(songs.clone()));
            p.run(9_500);
            p
        };
        let last = |p: &Phone, song: &[i16], level| {
            let heard = p.heard();
            let at = heard.len() - RATE as usize;
            let on = place_in(&heard, at, song, level).expect("the song asked for last");
            assert_plays("the last", &heard[at..], song, on, (level, level));
            assert_eq!((p.chip.as_ref().map(|c| c.tracks()), p.tracks().1), (Some((1, false)), 1), "{out:?}: one plays");
            on
        };
        // Skipped again before the first is heard.
        for after in [5, 60, 150, 400] {
            let p = phone(0);
            p.engine.go_to(1, 0);
            p.run(after);
            p.engine.go_to(2, 0);
            p.run(3_000);
            let on = last(&p, &songs[2], 1.0);
            assert!(on > 14 * RATE as usize / 10, "{out:?}, after {after} ms: at {on}");
            assert!(silence(&p.heard()) < 8, "{out:?}, after {after} ms: {} frames silent", silence(&p.heard()));
            p.engine.stop();
        }
        // A song whose bytes come two seconds late: the old one for 0.3 s, and from its start once there.
        let p = phone(11_500);
        p.engine.go_to(1, 0);
        p.run(6_000);
        last(&p, &songs[1], 1.0);
        assert!(silence(&p.heard()) > RATE as usize);
        p.engine.stop();
        // Paused while the equalizer's change, or a skip, is on its way.
        for (equalizer, after) in [(true, 10), (true, 120), (true, 300), (false, 10), (false, 120)] {
            let p = phone(0);
            let level = if equalizer {
                p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
                half
            } else {
                p.engine.go_to(1, 0);
                1.0
            };
            p.run(after);
            p.engine.pause();
            p.run(1_500);
            let what = format!("{out:?}, equalizer {equalizer}, paused after {after} ms");
            assert!(p.heard().iter().rev().take(RATE as usize / 2).all(|h| h[0] == 0.0), "{what}: silent");
            p.engine.play();
            p.run(4_000);
            let heard = p.heard();
            let song = &songs[usize::from(!equalizer)];
            let on = place_in(&heard, heard.len() - 4_800, song, level).unwrap_or_else(|| panic!("{what}: plays on"));
            let about = if equalizer { 13_500 } else { 4_000 } * 48;
            assert!(on.abs_diff(about) < RATE as usize, "{what}: at {on}");
            p.engine.stop();
        }
        // A slider dragged from the first touch.
        let p = phone(0);
        let before = p.heard().len();
        for k in 1..=24 {
            p.engine.set_settings(Settings { sound: Sound { preamp_db: -0.25 * f64::from(k), ..Sound::default() }, ..as_shipped() });
            p.run(25);
        }
        p.run(4_000);
        last(&p, &songs[0], half);
        assert!(silence(&p.heard()) < 8);
        let level = loudness(&p.heard()[RATE as usize..before], 1.0).0;
        let (low, high) = loudness(&p.heard()[before..], level);
        assert!(low > 0.38 && high < 1.35, "{out:?}: a slider from {low} to {high}");
        p.engine.stop();
    }
}

/// Steady music at `bpm`, as measured.
fn measured(id: &str, bpm: f64, ms: i64) -> TrackAnalysis {
    TrackAnalysis {
        song_id: id.into(),
        analysis_version: ANALYSIS_VERSION,
        duration_ms: ms,
        bpm,
        bpm_confidence: 1.0,
        beat_offset_ms: 250.0,
        stability: 1.0,
        downbeat_confidence: 1.0,
        lufs: -14.0,
        silence_end_ms: ms,
        mixramp_end_ms: ms,
        intro_end_ms: 250,
        outro_start_ms: ms - 16_000,
        outro_bpm: bpm,
        outro_bpm_confidence: 1.0,
        outro_beat_offset_ms: 250.0,
        outro_stability: 1.0,
        intro_bpm: bpm,
        intro_bpm_confidence: 1.0,
        intro_beat_offset_ms: 250.0,
        intro_stability: 1.0,
        ..Default::default()
    }
}

/// A plugin's stage: the song at the hundredths its data says, once that is there.
struct Level(f32);

impl SoundStage for Level {
    fn inputs(&mut self, inputs: &Inputs) {
        self.0 = inputs.song.prepared_by("level").map_or(1.0, |d| f32::from(d[0]) / 100.0);
    }
    fn process(&mut self, planar: &mut [f32]) {
        planar.iter_mut().for_each(|v| *v *= self.0);
    }
    fn reset(&mut self) {}
}

struct MakesLevel;

impl StageMaker for MakesLevel {
    fn make(&self, _: u32, _: usize, inputs: &Inputs) -> Option<Box<dyn SoundStage>> {
        let mut level = Level(1.0);
        level.inputs(inputs);
        Some(Box::new(level))
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the plugin made of each song, and who is told of more.
#[derive(Default)]
struct Levels {
    of: Mutex<Vec<(String, u8)>>,
    told: Mutex<Option<Wake>>,
}

impl Levels {
    /// The data for `song` comes.
    fn come(&self, song: &str, level: u8) {
        self.of.lock().push((song.into(), level));
        let told = self.told.lock().clone();
        told.expect("the engine listens")();
    }
}

impl Preparing for Levels {
    fn tap(&self, _: &ItemKey, _: nori_player::pcm::Format, _: u64) -> Option<Box<dyn Tap>> {
        None
    }
    fn prepared(&self, id: &ItemKey) -> Vec<(String, Arc<[u8]>)> {
        self.of.lock().iter().filter(|(s, _)| *s == id.id).map(|(_, v)| ("level".to_string(), Arc::from(&[*v][..]))).collect()
    }
    fn on_prepared(&self, wake: Wake) {
        *self.told.lock() = Some(wake);
    }
}

/// Two songs an AutoMix mixes, the second at another tempo; `levels`: played through a plugin's stage.
fn mixing(out: Output, songs: &[&[i16]; 2], levels: Option<&Arc<Levels>>) -> Phone {
    let preparing = levels.map(|l| Arc::downgrade(l) as std::sync::Weak<dyn Preparing>).map(Prepares);
    let stages = levels.map(|_| StageSpec { maker: Arc::new(MakesLevel), slot: Slot::Master, rows: Vec::new() }).into_iter().collect();
    let p = Phone::on(out, songs, Settings { auto_mix: true, stages, preparing, ..Settings::default() }, 3);
    {
        let mut app = p.app.0.lock();
        app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..sim::prefs_off() };
        for (id, bpm) in [("s0", 120.0), ("s1", 124.0)] {
            app.analyses.insert(id.into(), measured(id, bpm, 40_000));
        }
    }
    p.engine.replan();
    p
}

/// `heard` is what `plain` was at a level between `low` and `high`.
fn assert_like(what: &str, heard: &[[f64; 2]], plain: &[[f64; 2]], (low, high): (f64, f64)) {
    assert!(heard.len() <= plain.len() && !heard.is_empty(), "{what}");
    for (i, (h, v)) in heard.iter().zip(plain).enumerate() {
        for c in 0..2 {
            let (a, b) = (v[c] * low, v[c] * high);
            assert!(h[c] >= a.min(b) - 1.6 && h[c] <= a.max(b) + 1.6, "{what}: frame {i} of {} heard at {}, not from {a} to {b}", heard.len(), h[c]);
        }
    }
}

#[test]
fn changes_all_through_an_automix() {
    // Against the same mix left alone: a sound page opened and closed changes nothing, a sound change is heard
    // soon and once, wherever in the mix it is made.
    let (a, b) = (music(40, 30), music(40, 31));
    let half = 10f64.powf(-6.0 / 20.0);
    for out in [SPEAKER, BLUETOOTH] {
        let p = mixing(out, &[&a, &b], None);
        p.run(48_000);
        let plain = p.heard();
        let log = p.app.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("transition s0 -> s1: BeatMatched")), "{log:?}");
        p.engine.stop();
        let from = plain.iter().zip(a.as_chunks::<2>().0).position(|(h, s)| (h[0] - f64::from(s[0])).abs() > 1.6).expect("mixed") as u64 * 1000 / u64::from(RATE);
        assert!((20_000..36_000).contains(&from), "the mix is heard from {from} ms");
        for at in [from - 3_000, from + 500, from + 5_000, from + 9_000] {
            let what = format!("{out:?}, at {at} ms of a mix from {from}");
            let p = mixing(out, &[&a, &b], None);
            p.run(at);
            p.engine.set_shallow(true);
            p.run(1_500);
            p.engine.set_shallow(false);
            p.run(48_000 - at - 1_500);
            assert_like(&what, &p.heard(), &plain, ONE);
            assert!(p.tracks().0 > 1, "{what}: handed over");
            p.engine.stop();

            let p = mixing(out, &[&a, &b], None);
            p.run(at);
            let before = p.heard().len();
            p.engine.set_settings(Settings { auto_mix: true, ..at_preamp(-6.0) });
            p.run(48_000 - at);
            let heard = p.heard();
            let by = before + p.soon() + frames_of(60 * MS) as usize;
            assert_like(&what, &heard[..before], &plain, ONE);
            assert_like(&what, &heard[before..by], &plain[before..], (half, 1.0));
            assert_like(&what, &heard[by..], &plain[by..], (half, half));
            assert_eq!(p.tracks().1, 1, "{what}");
            p.engine.stop();
        }
    }
}

#[test]
fn a_plugins_data_for_the_song_heard_comes() {
    // Heard soon and without a gap, as if it had been there from the start: within a song, and in a mix.
    let (a, b) = (music(40, 32), music(40, 33));
    for out in [SPEAKER, BLUETOOTH] {
        let levels = Arc::new(Levels::default());
        levels.of.lock().push(("s0".into(), 50));
        let p = mixing(out, &[&a, &b], Some(&levels));
        p.run(48_000);
        let known = p.heard();
        p.engine.stop();
        let levels = Arc::new(Levels::default());
        let p = mixing(out, &[&a, &b], Some(&levels));
        p.run(48_000);
        let plain = p.heard();
        p.engine.stop();
        for at in [9_500, 27_000, 30_000] {
            let what = format!("{out:?}, data at {at} ms");
            let levels = Arc::new(Levels::default());
            let p = mixing(out, &[&a, &b], Some(&levels));
            p.run(at);
            let before = p.heard().len();
            levels.come("s0", 50);
            p.run(48_000 - at);
            let heard = p.heard();
            let by = before + p.soon() + frames_of(60 * MS) as usize;
            assert_like(&what, &heard[..before], &plain, ONE);
            assert_like(&what, &heard[before..by], &plain[before..], (0.5, 1.0));
            assert_like(&what, &heard[by..], &known[by..], ONE);
            assert!(p.tracks().0 > 1 && p.tracks().1 == 1, "{what}: handed over");
            p.engine.stop();
        }
    }
}

#[test]
fn jumps_in_the_last_song_of_the_queue() {
    // From it and in it, one after another, whoever decodes it and however much the track holds.
    let songs = [music(30, 40), music(60, 41)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, decoded): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let raw: Vec<Arc<Vec<i16>>> = songs.iter().map(|s| Arc::new(s.clone())).collect();
    let mut wrong = Vec::new();
    for out in [SPEAKER, BLUETOOTH] {
        for coded in [false, true] {
            for shallow in [false, true] {
                // The equalizer in and out again: the song is the CPU's now, or the phone's decoder is back.
                for &equalized in if coded && !shallow { &[false, true][..] } else { &[false] } {
                    for (jumps, gap) in [(&[(1, 20)][..], 0), (&[(1, 0)], 0), (&[(0, 0)], 0), (&[(1, 20), (1, 40)], 150), (&[(1, 20), (1, 40)], 300), (&[(1, 0), (0, 0)], 220), (&[(0, 0), (1, 0)], 150), (&[(1, 10), (1, 20), (1, 30)], 3_000)] {
                        let what = format!("coded {coded}, shallow {shallow}, equalized before {equalized}, {jumps:?} {gap} ms apart, delay {}", out.delay_ms);
                        let (files, songs) = if coded { (files.clone(), &decoded) } else { (songs.iter().map(|s| wav(s)).collect(), &raw) };
                        let p = Phone::decoding(out, files, as_shipped(), 3, 0, Some(songs.clone()));
                        p.engine.go_to(1, 0);
                        p.run(6_000);
                        if equalized {
                            p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
                            p.run(3_000);
                            p.engine.set_settings(as_shipped());
                            p.run(2_000);
                        }
                        if shallow {
                            p.engine.set_shallow(true);
                            p.run(1_500);
                        }
                        let before = p.heard().len();
                        p.placed.lock().clear();
                        for &(song, at) in jumps {
                            if song == 1 && at > 0 {
                                p.engine.seek(at * 1_000);
                            } else {
                                p.engine.go_to(song, 0);
                            }
                            p.run(gap);
                        }
                        p.run(3_000);
                        let heard = p.heard();
                        let &(song, place) = jumps.last().expect("one");
                        let at = heard.len() - RATE as usize;
                        let on = place_in(&heard, at, &songs[song], 1.0).map(|on| on as i64 / 48 - place * 1_000);
                        let quiet = silence(&heard[before - RATE as usize..]);
                        let (low, _) = loudness(&heard[before..], loudness(&heard[before - RATE as usize..before], 1.0).0);
                        let placed = p.placed.lock().len();
                        if quiet > 8 || low < 0.6 || placed > jumps.len() + usize::from(coded) || on.is_none_or(|on| on < 1_400) {
                            wrong.push(format!("{what}: {quiet} silent, down to {low:.2}, at {on:?}, placed {placed}, tracks {:?} {:?}", p.tracks(), p.chip.as_ref().map(|c| c.tracks())));
                        }
                        p.engine.stop();
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn the_phones_decoder_comes_back_with_the_next_song_or_after_a_pause() {
    let songs = [music(40, 50), music(20, 51)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, songs): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let half = 10f64.powf(-6.0 / 20.0);
    for out in [SPEAKER, BLUETOOTH] {
        let what = format!("{out:?}");
        let p = Phone::decoding(out, files.clone(), as_shipped(), 3, 0, Some(songs.clone()));
        let chip = p.chip.clone().expect("one");
        p.run(9_500);
        p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
        p.run(3_000);
        // The equalizer off again: heard soon, with no dip, and the CPU plays the song to its end.
        let before = p.heard().len();
        p.engine.set_settings(as_shipped());
        p.run(8_000);
        let heard = p.heard();
        let on = place_in(&heard, before - RATE as usize, &songs[0], half).expect("the song") + RATE as usize;
        let by = p.soon() + frames_of(60 * MS) as usize;
        assert_plays(&what, &heard[before..][..by], &songs[0], on, (half, 1.0));
        assert_plays(&what, &heard[before + by..], &songs[0], on + by, ONE);
        assert_eq!((chip.tracks(), p.tracks().1), ((1, false), 1), "{what}: the CPU's still");
        p.run(24_000);
        assert_eq!((p.engine.status().index, chip.tracks(), p.tracks().1), (Some(1), (2, true), 0), "{what}: from the next song on");
        // Sought in, the song is the CPU's, till it is paused.
        p.engine.seek(5_000);
        p.run(2_000);
        assert_eq!((chip.tracks(), p.tracks().1), ((2, false), 1), "{what}: the CPU's after a seek");
        p.engine.pause();
        p.run(1_000);
        p.engine.play();
        p.run(3_000);
        assert_eq!((chip.tracks(), p.tracks().1), ((3, true), 0), "{what}: decoded there again");
        let heard = p.heard();
        let on = place_in(&heard, heard.len() - 4_800, &songs[1], 1.0).expect("the song goes on");
        assert!(on.abs_diff(10 * RATE as usize) < RATE as usize, "{what}: at {on}");
        p.engine.stop();
    }
}

/// Songs of an ordinary length, the equalizer on and off in the first: the phone's decoder has the second from
/// its start, and keeps the queue.
fn back_with_the_second_song(off_ms: u64, slow_ms: i64) {
    let songs = [music(185, 60), music(30, 61), music(20, 62)];
    let Some(made) = songs.iter().map(|s| coded(s)).collect::<Option<Vec<_>>>() else { return };
    let (files, songs): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let p = Phone::decoding(SPEAKER, files, as_shipped(), 3, slow_ms, Some(songs.clone()));
    let chip = p.chip.clone().expect("one");
    p.run(off_ms - 5_000);
    p.engine.set_settings(Settings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..as_shipped() });
    p.run(5_000);
    p.engine.set_settings(as_shipped());
    p.run(184_000 - off_ms);
    assert_eq!((p.engine.status().index, chip.tracks(), p.tracks().1), (Some(0), (1, false), 1), "the CPU plays the first to its end");
    p.run(4_000);
    assert_eq!((p.engine.status().index, chip.tracks(), p.tracks().1), (Some(1), (2, true), 0), "the second is decoded there");
    let heard = p.heard();
    let end = 185 * RATE as usize;
    assert!(silence(&heard[..end - RATE as usize]) < 8, "no gap in the first");
    // To its last tenth of a second.
    let last = &heard[end - 2 * RATE as usize..end - RATE as usize / 10];
    let on = place_in(last, 0, &songs[0], 1.0).expect("the first");
    assert!(on.abs_diff(end - 2 * RATE as usize) < RATE as usize / 10, "at {on} of {end}");
    assert_plays("to the first's end", last, &songs[0], on, ONE);
    let on = place_in(&heard, heard.len() - 4_800, &songs[1], 1.0).expect("the second");
    assert!(on.abs_diff(3 * RATE as usize) < RATE as usize, "from its start: at {on}");
    p.run(30_000);
    assert_eq!((p.engine.status().index, chip.tracks()), (Some(2), (2, true)), "and the third after it");
    p.engine.stop();
}

#[test]
fn the_phones_decoder_has_the_next_song_after_the_equalizer() {
    back_with_the_second_song(10_000, 0);
}

/// The next song's bytes come once the CPU is close to reading them itself, or has read them already.
#[test]
fn the_phones_decoder_has_a_next_song_that_came_late() {
    back_with_the_second_song(10_000, 181_000);
}

#[test]
fn the_phones_decoder_has_the_next_song_after_the_equalizer_near_the_end() {
    back_with_the_second_song(182_000, 0);
}

/// The largest step between two samples of `heard`, of full scale.
fn largest_step(heard: &[[f64; 2]]) -> f64 {
    heard.windows(2).map(|w| (w[1][0] - w[0][0]).abs() / 32_768.0).fold(0.0, f64::max)
}

#[test]
fn an_output_that_refuses_a_second_track_does_not_click() {
    // A tone of 200 Hz at half of full scale, whose own steps are 0.013.
    let tone: Vec<i16> = (0..60 * RATE).flat_map(|i| [((f64::from(i) * 200.0 * std::f64::consts::TAU / f64::from(RATE)).sin() * 16_384.0) as i16; 2]).collect();
    for out in [SPEAKER, BLUETOOTH] {
        for fade_ms in [0, 200] {
            let what = format!("a fade of {fade_ms} ms on {out:?}");
            let p = Phone::on(out, &[&tone, &tone], Settings { fade_ms, ..Settings::default() }, 1);
            p.run(5_003);
            for k in 0..8 {
                let before = p.heard().len() - RATE as usize / 10;
                if k % 2 == 0 {
                    p.engine.seek(20_000 + 1_003 * k);
                } else {
                    p.engine.go_to((k as usize / 2) % 2, 0);
                }
                p.run(1_501);
                let heard = p.heard();
                assert!(largest_step(&heard[before..]) < 0.018, "{what}, jump {k}: a step of {}", largest_step(&heard[before..]));
                // Down and up around it, and the mixes it takes.
                let most = 100 + 2 * fade_ms as i64;
                assert!(silence(&heard[before..]) <= frames_of(most * MS) as usize, "{what}, jump {k}: {} ms silent", silence(&heard[before..]) / 48);
            }
            // A sound change is late there, with nothing cut.
            let before = p.heard().len() - RATE as usize / 10;
            p.engine.set_settings(Settings { fade_ms, ..at_preamp(-6.0) });
            p.run(14_000);
            let heard = p.heard();
            assert!(largest_step(&heard[before..]) < 0.018, "{what}, the equalizer: a step of {}", largest_step(&heard[before..]));
            assert!(silence(&heard[before..]) < 8, "{what}, the equalizer: no gap");
            assert!(heard[heard.len() - RATE as usize..].iter().all(|h| h[0].abs() < 8_300.0), "{what}: the new sound");
            assert_eq!(p.tracks(), (1, 1), "{what}");
            p.engine.stop();
        }
    }
}
