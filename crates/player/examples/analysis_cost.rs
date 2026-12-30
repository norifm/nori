//! What analysing a song costs, less its decoding, and a digest of all it found: the same before and after a change that
//! must not alter the analysis. Build with --release and run `analysis_cost STEREO.s16le RATE [RUNS]`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

use nori_player::automix::{self, analysis::{Analyzer, Features}};

/// The process's CPU milliseconds and, on a Mac, its cycles in millions.
#[cfg(unix)]
fn spent() -> (f64, f64) {
    // SAFETY: both calls only fill in the struct they are given.
    unsafe {
        let mut time: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time);
        let cpu = time.tv_sec as f64 * 1000.0 + time.tv_nsec as f64 / 1e6;
        #[cfg(target_os = "macos")]
        {
            let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
            // Cycles tell more than the clock on a busy Mac, whose cores change speed.
            (cpu, usage.ri_cycles as f64 / 1e6)
        }
        #[cfg(not(target_os = "macos"))]
        (cpu, f64::NAN)
    }
}

#[cfg(not(unix))]
fn spent() -> (f64, f64) {
    (f64::NAN, f64::NAN)
}

fn digest(f: &Features) -> u64 {
    let h = &mut DefaultHasher::new();
    for v in [&f.onset, &f.low_onset, &f.power, &f.low_power, &f.vocal, &f.centroid, &f.blocks_k, &f.blocks_raw, &f.voice, &f.voice_loudness] {
        v.len().hash(h);
        v.iter().for_each(|x| x.to_bits().hash(h));
    }
    f.chroma.iter().flatten().for_each(|x| x.to_bits().hash(h));
    f.pitch.iter().chain([&f.tuning_cs.0, &f.tuning_cs.1, &f.tuning_weight, &f.duration_s, &f.chroma_t0]).for_each(|x| x.to_bits().hash(h));
    f.timbre.hash(h);
    f.instrumental.hash(h);
    format!("{:?} {:?}", f.head, f.tail).hash(h);
    h.finish()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path, rate, rest @ ..] = &args[..] else { return Err("analysis_cost STEREO.s16le RATE [RUNS]".into()) };
    let (rate, runs) = (rate.parse::<u32>()?, rest.first().map_or(Ok(3), |r| r.parse::<usize>())?);
    let pcm: Vec<f32> = std::fs::read(path)?.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
    let ms = pcm.len() as u64 / 2 * 1000 / u64::from(rate);
    println!("{} s of music", ms / 1000);
    for run in 1..=runs {
        let (wall, start) = (Instant::now(), spent());
        let mut a = Analyzer::new(rate, ms);
        // An MP3 frame at a time, as its decoder hands them over.
        pcm.chunks(2 * 1152).for_each(|x| a.feed_interleaved(x, 2, |v| v));
        let features = a.take_features();
        let fed = spent();
        let found = digest(&features);
        let before = spent();
        let mut done = automix::finish("song", &features);
        let end = spent();
        done.track.analysed_ms = 0;
        let mut h = DefaultHasher::new();
        format!("{:?}", done.track).hash(&mut h);
        println!(
            "run {run}: samples {:.1} ms ({:.0} M cycles), whole song {:.1} ms ({:.0} M), {:.0} ms of wall; features {found:016x}, analysis {:016x}",
            fed.0 - start.0, fed.1 - start.1, end.0 - before.0, end.1 - before.1, wall.elapsed().as_secs_f64() * 1000.0, h.finish()
        );
        let before = spent();
        let mut light = Analyzer::loudness(rate, ms);
        pcm.chunks(2 * 1152).for_each(|x| light.feed_interleaved(x, 2, |v| v));
        let lufs = light.lufs();
        let end = spent();
        println!("run {run}: its loudness alone {:.1} ms ({:.0} M), {}", end.0 - before.0, end.1 - before.1, if lufs.to_bits() == done.track.lufs.to_bits() { "the same" } else { "NOT the same" });
    }
    Ok(())
}
