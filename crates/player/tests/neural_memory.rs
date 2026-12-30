//! What the beat model holds on the heap while it measures a song, as nori-engine's measurer runs it: the
//! song decoded piece by piece into the classical analyser and the ends kept for the model, the model loaded, and
//! its two windows run. Counted by a global allocator of this binary's own (the live bytes and their peak), so the
//! figures are the Rust heap's exactly, not the process's RSS.
//!
//! `cargo test -p nori-player --features neural-beats --test neural_memory -- --nocapture`

#![cfg(feature = "neural-beats")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use nori_player::automix::analysis::Analyzer;
use nori_player::automix::beats::{self, Ends, MixEnd};
use nori_player::automix::neural::RhythmModel;

struct Peak;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn grew(by: isize) {
    let now = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

// SAFETY: every call is the system allocator's own; only a count is kept beside it.
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            grew(l.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            grew(l.size() as isize);
        }
        p
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, size) };
        if !q.is_null() {
            grew(size as isize - l.size() as isize);
        }
        q
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size() as isize, Ordering::Relaxed);
    }
}

#[global_allocator]
static A: Peak = Peak;

fn rss_mb() -> Option<f64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    Some(line.split_whitespace().next()?.parse::<f64>().ok()? / 1024.)
}

/// Freed memory back to the system, as nori-engine's measurer does once the model has read a song
/// (`arriving::give_memory_back`).
fn give_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only returns free memory to the system.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn mb(b: isize) -> f64 {
    b as f64 / 1_048_576.0
}

/// The peak starts again from what is live now; answers what is live.
fn mark() -> isize {
    let now = LIVE.load(Ordering::Relaxed);
    PEAK.store(now, Ordering::Relaxed);
    now
}

fn peak() -> isize {
    PEAK.load(Ordering::Relaxed)
}

/// A song of `secs` at 44.1 kHz stereo with a beat in it (a click every half second over a quiet tone), made a
/// piece at a time as a decoder hands it over: never whole in memory.
fn pieces(secs: usize, mut each: impl FnMut(&[f32])) {
    let rate = 44_100usize;
    let mut buf = vec![0f32; 4096 * 2];
    let total = secs * rate;
    let mut at = 0;
    while at < total {
        let n = 4096.min(total - at);
        for i in 0..n {
            let t = at + i;
            let click = if t % (rate / 2) < 400 { 0.6 * (1.0 - (t % (rate / 2)) as f32 / 400.0) } else { 0.0 };
            let v = click + 0.05 * (t as f32 * 2.0 * std::f32::consts::PI * 220.0 / rate as f32).sin();
            buf[2 * i] = v;
            buf[2 * i + 1] = v;
        }
        each(&buf[..2 * n]);
        at += n;
    }
}

/// One song measured with the model, as the measurer does it: the peak of each step over what was live before the song.
fn measure(model: &RhythmModel, secs: usize) -> [isize; 4] {
    let base = mark();
    let mut a = Analyzer::new(44_100, secs as u64 * 1000);
    let mut ends = Ends::new(44_100);
    pieces(secs, |x| {
        a.feed_interleaved(x, 2, |v| v);
        ends.feed_beside(x, 2, || a.music_ms());
    });
    let decoded = peak() - base;
    drop(a);
    mark();
    let mut windows = 0;
    let before = LIVE.load(Ordering::Relaxed);
    let row = nori_player::types::TrackAnalysis { silence_end_ms: secs as i64 * 1000, ..Default::default() };
    let sounds = ends.listen(&row);
    let heard = peak() - base;
    let kept = mark() - base;
    assert!(before > kept, "listening let go of nothing");
    assert!(kept < 4 << 20, "a song waiting for the model held {:.1} MiB", mb(kept));
    eprintln!("waiting for the model: {:.2} MiB", mb(kept));
    let mut read = sounds.reader(model);
    for end in [MixEnd::Intro, MixEnd::Outro] {
        let (from, to) = beats::window(&row, end, (0, row.silence_end_ms)).unwrap();
        let g = read(end);
        let first = g.beats.first().unwrap().at_ms;
        let last = g.beats.last().unwrap().at_ms;
        assert!(first < from + 1_000 && last > to - 1_000 && to - from == 58_000, "{end:?} tracked {first}..{last} ms");
        assert!(g.grid.is_some_and(|g| (g.bpm - 120.0).abs() < 2.0), "a click every half second is 120 bpm: {g:?}");
        windows += 1;
    }
    assert_eq!(windows, 2);
    let run = peak() - base;
    drop(read);
    let left = LIVE.load(Ordering::Relaxed) - base;
    [decoded, heard, run, left]
}

/// Even at exactly 58 seconds both reads cover the same recording.
/// Fit the first and last 30 seconds separately on the shared predictions.
fn short_song(model: &RhythmModel, secs: usize) {
    let mut ends = Ends::new(44_100);
    pieces(secs, |x| ends.feed(x, 2));
    let row = nori_player::types::TrackAnalysis { silence_end_ms: secs as i64 * 1000, ..Default::default() };
    let mut read = ends.listen(&row).reader(model);
    let intro = read(MixEnd::Intro);
    let before = mark();
    let outro = read(MixEnd::Outro);
    assert!(peak() - before < 1 << 20, "the second grid allocated another model window");
    assert_eq!(intro.beats, outro.beats);
    let middle = row.silence_end_ms as f64 / 2.0;
    assert!(intro.grid.unwrap().anchor_ms < middle);
    assert!(outro.grid.unwrap().anchor_ms > middle);
}

// Even when the last steady bars fit in the cached intro, listen to
// the music after them. The worker gets a separate cut of the same end.
fn coda(model: &RhythmModel) {
    let mut ends = Ends::new(44_100);
    pieces(66, |x| ends.feed(x, 2));
    let row = nori_player::types::TrackAnalysis { silence_end_ms: 66_000, exit_ms: 58_000, ..Default::default() };
    let mut read = ends.listen(&row).reader(model);
    let intro = read(MixEnd::Intro);
    let before = mark();
    let outro = read(MixEnd::Outro);
    assert!(peak() - before < 8 << 20, "repeated a full window for the coda");
    drop(read);
    assert_eq!(intro.beats, outro.beats);
    assert_eq!(outro.voice.sure.len(), 66 * 50);
    assert_eq!(outro.shares.len(), 66 * 25);
    assert_eq!(intro.shares, outro.shares[..58 * 25]);
    let mut ends = Ends::new(44_100);
    pieces(66, |x| ends.feed(x, 2));
    let cut = ends.cuts(&row).pop().unwrap();
    assert_eq!(cut.coda, 8 * cut.rate as usize);
    let worker = beats::read_with_coda(model, &cut.x, cut.rate, cut.end, cut.from_ms, cut.coda);
    assert_eq!(outro.grid, worker.grid);
    assert_eq!(outro.beats, worker.beats);
    assert_eq!(outro.shares, worker.shares);
    assert_eq!(outro.voice, worker.voice);
    let broken = beats::read_with_coda(model, &cut.x, cut.rate, cut.end, cut.from_ms, usize::MAX);
    assert!(broken.beats.is_empty() && broken.shares.is_empty());
}

// Measure collecting the analyzer's features separately from the rhythm network below.
fn feature_heap() {
    let base = mark();
    let mut analyzer = Analyzer::new(44_100, 120_000);
    let mut state = 152_u32;
    let mut samples = [0.0; 4096];
    for _ in 0..44_100 * 120 / samples.len() {
        for sample in &mut samples {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = state as i32 as f32 * 1e-10;
        }
        analyzer.feed(&samples);
    }
    let before = mark();
    let features = analyzer.take_features();
    let extra = peak() - before;
    eprintln!("collecting features: {:.2} MiB over the streaming analyzer", mb(extra));
    assert!(extra < 3 << 20, "collecting features allocated {:.1} MiB", mb(extra));
    drop(features);
    drop(analyzer);
    assert!(LIVE.load(Ordering::Relaxed) - base < 1 << 20, "analysis retained song data");
}

#[test]
fn beat_model_heap_is_bounded() {
    feature_heap();
    if let Some(resident) = rss_mb() {
        eprintln!("resident {resident:.1} MiB before the model");
    }
    let base = mark();
    let model = RhythmModel::bundled();
    let loaded = LIVE.load(Ordering::Relaxed) - base;
    let load_peak = peak() - base;
    eprintln!("model: {:.1} MiB held once loaded, {:.1} MiB at the peak of loading", mb(loaded), mb(load_peak));
    assert!(load_peak < 10 << 20, "model load held {:.1} MiB", mb(load_peak));
    let mut runs = Vec::new();
    for secs in [360, 900] {
        let [decoded, heard, run, left] = measure(&model, secs);
        eprintln!(
            "{} min song: decode into the analyzer and the ends {:.1} MiB, their spectrum {:.1} MiB, the model {:.1} MiB, {:.1} MiB left after",
            secs / 60,
            mb(decoded),
            mb(heard),
            mb(run),
            mb(left)
        );
        assert!(heard < 13 << 20, "the ends and their spectrum held {:.1} MiB", mb(heard));
        // 13.1 MiB on x86-64, whose matrix product packs into larger blocks. Samples still held would add about 8.
        assert!(run < 14 << 20, "the model ran over {:.1} MiB: are the samples still there?", mb(run));
        runs.push(run);
        let held = rss_mb();
        give_back();
        if let (Some(held), Some(trimmed)) = (held, rss_mb()) {
            eprintln!("  resident {held:.1} MiB after the song, {trimmed:.1} MiB once freed memory is handed back");
        }
    }
    short_song(&model, 40);
    short_song(&model, 58);
    coda(&model);
    drop(model);
    let after = LIVE.load(Ordering::Relaxed) - base;
    eprintln!("after the model is dropped: {:.1} MiB", mb(after));
    assert!(after < 1 << 20, "model retained {:.1} MiB after drop", mb(after));
    // The model's run does not grow with the song: both windows are 58 s whatever its length.
    assert!((runs[1] - runs[0]).abs() < 4 << 20, "a longer song costs the model no more: {runs:?}");
}
