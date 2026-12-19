//! Check AutoMix against independent word timings. See docs/research/automix-vocals.md.
use std::{error::Error, fs, io};

use nori_player::{
    automix::{analyse_bytes, eval::vocal_overlap, plan::plan, VocalPhrases},
    pcm::Encoding,
    types::{AutoMixSettings, MixStyle, TrackAnalysis, VocalSpan},
};

struct Song {
    track: TrackAnalysis,
    words: Vec<(i64, i64)>,
    first: i64,
    last: i64,
}

impl Song {
    fn read(line: &str, lyrics: bool) -> Result<Self, Box<dyn Error>> {
        let mut fields = line.split_whitespace();
        let file = fields.next().ok_or("expected a PCM file")?;
        let mut words = Vec::new();
        for field in fields {
            let (start, end) = field.split_once('-').ok_or("expected start-end in ms")?;
            let (start, end) = (start.parse::<i64>()?, end.parse::<i64>()?);
            if start < 0 || start > end {
                return Err(format!("{file} has an invalid word at {field}").into());
            }
            words.push((start, end));
        }
        let first = words.iter().map(|w| w.0).min().ok_or("expected at least one word")?;
        let last = words.iter().map(|w| w.1).max().ok_or("expected at least one word")?;
        let pcm = fs::read(file)?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(4) {
            return Err(format!("{file} needs stereo s16le at 22050 Hz").into());
        }
        let mut track = analyse_bytes(file, &pcm, 22_050, 2, Encoding::Pcm16).track;
        if lyrics {
            let mut vocals: Vec<_> = words.iter().filter(|(a, b)| a < b).map(|&(start_ms, end_ms)| VocalSpan { start_ms, end_ms }).collect();
            VocalSpan::merge(&mut vocals);
            track.apply_vocals(VocalPhrases::Timed(vocals));
        }
        Ok(Self { track, words, first, last })
    }

    fn singing(&self, ms: i64) -> bool {
        self.words.iter().any(|&(from, to)| (from..to).contains(&ms))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let lyrics = std::env::args().any(|arg| arg == "--lyrics");
    let crossfade = std::env::args().any(|arg| arg == "--crossfade");
    if lyrics && crossfade {
        return Err("the fixed crossfade has no lyrics input".into());
    }
    let mut songs = Vec::new();
    for line in io::stdin().lines() {
        songs.push(Song::read(&line?, lyrics)?);
    }
    if songs.len() < 2 {
        return Err("expected at least two annotated songs on stdin".into());
    }
    println!("style\tout\tin\tkind\tlate_ms\tearly_ms\tshift_ms\tcompeting_ms");
    for style in [MixStyle::Dj, MixStyle::Smooth] {
        // The unanalyzed fade is identical in both styles. Score each pair once.
        if crossfade && style == MixStyle::Smooth {
            break;
        }
        let max_transition_s = if crossfade { 8.0 } else { style.longest_s() as f32 };
        let settings = AutoMixSettings { style, max_transition_s, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let label = if crossfade { "Crossfade".to_owned() } else { format!("{style:?}") };
        for (i, a) in songs.iter().enumerate() {
            for (j, b) in songs.iter().enumerate().filter(|(j, _)| *j != i) {
                let tracks = if crossfade { (None, None) } else { (Some(&a.track), Some(&b.track)) };
                let p = plan(tracks.0, tracks.1, a.track.duration_ms, b.track.duration_ms, &settings);
                let late = (p.in_start_ms - b.first).max(0);
                let early = (a.last - p.out_start_ms - p.out_held_ms().round() as i64).max(0);
                let (clash, _) = vocal_overlap(&p, |t| {
                    let x = p.out_start_ms + p.out_heard_ms(t * 1000.0) as i64;
                    let y = p.in_start_ms + p.in_song_ms(t * 1000.0) as i64;
                    a.singing(x) && b.singing(y)
                });
                let shift = p.in_key.map_or(0, |k| {
                    let end = p.in_song_ms((p.duration_ms + k.ramp_ms) as f64);
                    (p.in_start_ms + end.round() as i64 - b.first).max(0)
                });
                println!("{label}\t{i}\t{j}\t{:?}\t{late}\t{early}\t{shift}\t{}", p.kind, (clash * 1000.0).round() as i64);
            }
        }
    }
    Ok(())
}
