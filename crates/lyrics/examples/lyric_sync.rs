//! Measure automatic correction against timed lines and words. See docs/research/automix-vocals.md.
use std::{env, error::Error, fs, path::Path};

use nori_lyrics::sync::{check, SyncCheck, SyncKind};
use nori_model::{LyricLine, LyricWord, Lyrics};
use nori_player::automix::{analysis::Analyzer, vocal::VocalCurve};

fn read(path: &Path) -> Result<Vec<LyricLine>, Box<dyn Error>> {
    let mut lines = Vec::new();
    for row in fs::read_to_string(path)?.lines() {
        let mut fields = row.split_ascii_whitespace();
        let start_ms = fields.next().ok_or("missing line start")?.parse()?;
        let end_ms = fields.next().ok_or("missing line end")?.parse()?;
        let count = fields.next().ok_or("missing character count")?.parse::<usize>()?;
        let mut words = Vec::new();
        for field in fields {
            let (start, end) = field.split_once('-').ok_or("expected start-end in ms")?;
            words.push(LyricWord { start_ms: start.parse()?, end_ms: end.parse()?, ..Default::default() });
        }
        if start_ms < 0 || end_ms <= start_ms || words.is_empty() || count > 100_000 {
            return Err(format!("invalid line in {}", path.display()).into());
        }
        lines.push(LyricLine { start_ms, end_ms, text: "a".repeat(count), words, ..Default::default() });
    }
    Ok(lines)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut files = env::args_os().skip(1).peekable();
    let stress = files.next_if(|arg| arg == "--stress").is_some();
    let files = files.collect::<Vec<_>>();
    if files.is_empty() || (stress && files.len() < 2) {
        return Err("pass stereo 22050 Hz .s16 files with matching .lines files".into());
    }
    let references = files.iter().map(|f| read(&Path::new(f).with_extension("lines"))).collect::<Result<Vec<_>, _>>()?;
    if stress {
        println!("song\ttiming\tcase\treference\tchange_ms\tdecision\tapplied_ms");
    } else {
        println!("song\ttiming\tshift_ms\tdecision\tapplied_ms\terror_ms");
    }
    for (i, file) in files.iter().enumerate() {
        let path = Path::new(file);
        let reference = &references[i];
        let pcm = fs::read(path)?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(4) || reference.is_empty() {
            return Err(format!("invalid input for {}", path.display()).into());
        }
        let mut analyzer = Analyzer::new(22_050, pcm.len() as u64 * 1000 / (4 * 22_050));
        analyzer.feed_interleaved(pcm.as_chunks::<2>().0, 2, |v| i16::from_le_bytes(v) as f32 / 32768.0);
        let curve = analyzer.take_features().voice_curve();
        let report = |lines: &[LyricLine], case: &str, source: usize, delta: i64| {
            variants(lines, &curve, |format, result| {
                let applied = if result.kind == SyncKind::Shifted { result.offset_ms } else { 0 };
                if stress {
                    println!("{}\t{format}\t{case}\t{}\t{delta}\t{:?}\t{applied}", path.display(), Path::new(&files[source]).display(), result.kind);
                } else {
                    println!("{}\t{format}\t{delta}\t{:?}\t{applied}\t{}", path.display(), result.kind, delta.abs_diff(applied));
                }
            })
        };
        if stress {
            // None of these cases warrants a single global time shift.
            for delta in [-120, 0, 120] {
                report(&retime(reference, |_| delta), "near", i, delta)?;
            }
            let end = reference.last().unwrap().end_ms as f64;
            for drift in [-3000, -1500, 1500, 3000] {
                let lines = retime(reference, |ms| (drift as f64 * (ms as f64 / end - 0.5)).round() as i64);
                report(&lines, "drift", i, drift)?;
            }
            for (j, other) in references.iter().enumerate().filter(|(j, _)| *j != i) {
                report(other, "mismatch", j, 0)?;
            }
        } else {
            for delta in [0, -450, 450, -1200, 1200, -2350, 2350, -4100, 4100] {
                report(&retime(reference, |_| delta), "constant", i, delta)?;
            }
        }
    }
    Ok(())
}

fn retime(reference: &[LyricLine], delta: impl Fn(i64) -> i64) -> Vec<LyricLine> {
    let mut lines = reference.to_vec();
    let move_time = |ms: i64| ms.saturating_add(delta(ms));
    for line in &mut lines {
        line.start_ms = move_time(line.start_ms);
        line.end_ms = move_time(line.end_ms);
        for word in &mut line.words {
            word.start_ms = move_time(word.start_ms);
            word.end_ms = move_time(word.end_ms);
        }
    }
    lines
}

fn variants(lines: &[LyricLine], curve: &VocalCurve, report: impl Fn(&str, SyncCheck)) -> Result<(), Box<dyn Error>> {
    let starts = lines.iter().map(|l| (l.start_ms, l.text.clone())).collect();
    let starts = nori_lyrics::formats::from_lines(true, starts);
    let words = Lyrics { synced: true, word_timed: true, lines: lines.to_vec(), ..Default::default() };
    let mut full = Lyrics { synced: true, lines: lines.to_vec(), ..Default::default() };
    for l in &mut full.lines {
        l.words.clear();
    }
    for (kind, lyrics) in [("starts", starts), ("lines", full), ("words", words)] {
        report(kind, check(&lyrics, curve).ok_or("expected timed lyrics")?);
    }
    Ok(())
}
