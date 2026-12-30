//! Build in release mode with --features neural-beats. On Android or a Unix host run
//! `model_cost MONO.s16le RATE [WARM_RUNS] [all|rhythm|letters|solo]`.
//! Use e.g. 30 seconds at 44100 Hz. Run each model in a fresh process for independent
//! first-use costs. Cold includes loading bundled weights, warm reuses them. Both include
//! feature extraction and finishing the passage, excluding file I/O and audio decoding.

#[cfg(not(all(unix, feature = "neural-beats")))]
fn main() -> Result<(), &'static str> {
    Err("model_cost requires Unix and --features neural-beats")
}

#[cfg(all(unix, feature = "neural-beats"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    bench::run()
}

#[cfg(all(unix, feature = "neural-beats"))]
mod bench {
    use std::{env, fs, hint::black_box, io, sync::Arc, time::Instant};

    use nori_player::{
        apart::{Passage, Step, Work},
        automix::neural::{LetterListener, LetterModel, RhythmModel},
        pcm::{Encoding, Format},
        pipeline::Reading,
    };

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    fn cpu_ms() -> io::Result<f64> {
        let mut time = std::mem::MaybeUninit::uninit();
        // SAFETY: clock_gettime initializes the supplied timespec on success.
        let time = unsafe {
            if libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            time.assume_init()
        };
        Ok(time.tv_sec as f64 * 1000.0 + time.tv_nsec as f64 / 1e6)
    }

    fn measure<T>(name: &str, seconds: f64, warm_runs: usize, mut infer: impl FnMut() -> Result<T>) -> Result<()> {
        // Solo keeps only a weak reference to its network between passages.
        // Hold the first finished Work so the next passage shares those weights.
        let mut first = None;
        for i in 0..=warm_runs {
            let cpu = cpu_ms()?;
            let start = Instant::now();
            let output = black_box(infer()?);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let cpu = cpu_ms()? - cpu;
            let phase = if i == 0 { "cold" } else { "warm" };
            println!("{name}\t{phase}\t{i}\t{seconds:.6}\t{cpu:.3}\t{elapsed:.3}\t{:.3}\t{:.3}", cpu / seconds, elapsed / seconds);
            if i == 0 {
                first = Some(output);
            }
        }
        drop(first);
        Ok(())
    }

    /// Hand the entire clip to the production voice separator as one decoded buffer.
    struct Mono<'a> {
        pcm: &'a [u8],
        rate: u32,
        filled: bool,
    }

    impl Reading for Mono<'_> {
        fn format(&self) -> Format {
            Format { rate: self.rate, channels: 1, encoding: Encoding::Pcm16 }
        }

        fn duration_us(&self) -> i64 {
            (self.pcm.len() / 2) as i64 * 1_000_000 / i64::from(self.rate)
        }

        fn fill(&mut self) -> bool {
            !std::mem::replace(&mut self.filled, true)
        }

        fn buffer(&self) -> &[u8] {
            if self.filled {
                self.pcm
            } else {
                &[]
            }
        }

        fn at_us(&self) -> i64 {
            0
        }
    }

    pub fn run() -> Result<()> {
        const USAGE: &str = "model_cost MONO.s16le RATE [WARM_RUNS] [all|rhythm|letters|solo]";
        let mut args = env::args().skip(1);
        let path = args.next().ok_or(USAGE)?;
        let rate: u32 = args.next().ok_or(USAGE)?.parse()?;
        let warm_runs = args.next().map_or(Ok(3), |n| n.parse::<usize>())?;
        let model = args.next().unwrap_or_else(|| "all".into());
        if args.next().is_some() || !matches!(model.as_str(), "all" | "rhythm" | "letters" | "solo") {
            return Err(USAGE.into());
        }

        let pcm = fs::read(path)?;
        let (frames, tail) = pcm.as_chunks::<2>();
        let seconds = frames.len() as f64 / f64::from(rate);
        // Rhythm reads at most 58 seconds from one end. Never count an unread tail.
        if !tail.is_empty() || !(8000..=192000).contains(&rate) || !(1.0..=58.0).contains(&seconds) {
            return Err("expected 1–58 s of mono s16le at 8000–192000 Hz".into());
        }
        let samples: Vec<_> = frames.iter().map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0).collect();
        println!("model\tphase\trun\tmusic_s\tcpu_ms\telapsed_ms\tcpu_ms_per_s\telapsed_ms_per_s");
        if model == "all" || model == "rhythm" {
            let mut rhythm = None;
            measure("rhythm", seconds, warm_runs, || {
                let model = rhythm.get_or_insert_with(RhythmModel::bundled);
                Ok(model.track_window(&samples, rate, true))
            })?;
        }
        if model == "all" || model == "letters" {
            let mut letters = None;
            measure("letters", seconds, warm_runs, || {
                let model = letters.get_or_insert_with(|| Arc::new(LetterModel::bundled()));
                let mut listener = LetterListener::new(Arc::clone(model), rate, 1);
                for chunk in samples.chunks(4096) {
                    listener.feed(chunk);
                }
                Ok(listener.finish())
            })?;
        }
        if model == "all" || model == "solo" {
            let end_ms = (seconds * 1000.0).round() as i64;
            measure("solo", seconds, warm_runs, || {
                let passage = Passage::new((0, end_ms));
                let mut work = Work::new(passage.clone(), || Some(Mono { pcm: &pcm, rate, filled: false }))
                    .ok_or("solo unavailable on this CPU or passage")?;
                while work.step() == Step::More {}
                if passage.done() != Some(true) {
                    return Err("solo did not produce the full passage".into());
                }
                Ok(work)
            })?;
        }
        Ok(())
    }
}
