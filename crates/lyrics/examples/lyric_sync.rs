//! Measure automatic correction against timed lines and words. See docs/research/automix-vocals.md.
use std::{env, error::Error, fs, path::Path};

use nori_lyrics::sync::{check, SyncKind};
use nori_model::{LyricLine, LyricWord, Lyrics};
use nori_player::automix::analysis::Analyzer;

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
    let files = env::args_os().skip(1);
    if files.len() == 0 {
        return Err("pass stereo 22050 Hz .s16 files with matching .lines files".into());
    }
    println!("song\ttiming\tshift_ms\tdecision\tapplied_ms\terror_ms");
    for file in files {
        let path = Path::new(&file);
        let reference = read(&path.with_extension("lines"))?;
        let pcm = fs::read(path)?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(4) || reference.is_empty() {
            return Err(format!("invalid input for {}", path.display()).into());
        }
        let mut analyzer = Analyzer::new(22_050, pcm.len() as u64 * 1000 / (4 * 22_050));
        analyzer.feed_interleaved(pcm.as_chunks::<2>().0, 2, |v| i16::from_le_bytes(v) as f32 / 32768.0);
        let curve = analyzer.take_features().voice_curve();
        for word_timed in [false, true] {
            for shift in [0_i64, -450, 450, -1200, 1200, -2350, 2350, -4100, 4100] {
                let mut lines = reference.clone();
                for line in &mut lines {
                    line.start_ms = line.start_ms.saturating_add(shift);
                    line.end_ms = line.end_ms.saturating_add(shift);
                    if !word_timed {
                        line.words.clear();
                    }
                    for word in &mut line.words {
                        word.start_ms = word.start_ms.saturating_add(shift);
                        word.end_ms = word.end_ms.saturating_add(shift);
                    }
                }
                let lyrics = Lyrics { synced: true, word_timed, lines, ..Default::default() };
                if !word_timed {
                    let starts = lyrics.lines.iter().map(|l| (l.start_ms, l.text.clone())).collect();
                    report(path, "starts", shift, &nori_lyrics::formats::from_lines(true, starts), &curve)?;
                }
                report(path, if word_timed { "words" } else { "lines" }, shift, &lyrics, &curve)?;
            }
        }
    }
    Ok(())
}

fn report(path: &Path, timing: &str, shift: i64, lyrics: &Lyrics, curve: &nori_player::automix::vocal::VocalCurve) -> Result<(), Box<dyn Error>> {
    let result = check(lyrics, curve).ok_or("expected timed lyrics")?;
    let applied = if result.kind == SyncKind::Shifted { result.offset_ms } else { 0 };
    println!("{}\t{timing}\t{shift}\t{:?}\t{applied}\t{}", path.display(), result.kind, (shift - applied).abs());
    Ok(())
}
