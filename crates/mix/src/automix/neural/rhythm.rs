//! Read beats and bars over up to a minute at one end of a song. Overlapping windows
//! share the work so every frame is scored with music on both sides of it.

use super::{counting::beats_and_bars, network::{Read, SHARE_DB}, RhythmModel, Tracked, BORDER, FPS, MELS, WINDOW};
use crate::automix::beats::MixEnd;
#[cfg(feature = "neural-beats")]
use crate::automix::beats::EndRead;

/// Where each window starts and which of its frames to keep. Neighbors overlap by two borders.
fn windows(n: usize) -> Vec<(usize, std::ops::Range<usize>)> {
    let step = WINDOW - 2 * BORDER;
    let count = n.saturating_sub(2 * BORDER).div_ceil(step).max(1);
    let start = |i: usize| if i + 1 == count { n.saturating_sub(WINDOW) } else { i * step };
    (0..count)
        .map(|i| {
            let from = if i == 0 { 0 } else { start(i) + BORDER };
            let to = if i + 1 == count { n } else { start(i + 1) + BORDER };
            (start(i), from..to)
        })
        .collect()
}

fn probability(logit: f32) -> f32 {
    1. / (1. + (-logit).exp())
}

fn band(row: &[f32; 8]) -> [u8; 4] {
    let down = |logit: f32| (2. * SHARE_DB * (1. - probability(logit))).round() as u8;
    [down(row[5]), down(row[6]), down(row[7]), down(row[4])]
}

impl RhythmModel {
    /// Logits for every frame: a beat, a bar start, a new part of the song where a bar starts, and someone singing; and how
    /// loud the singers, the drums, the bass and the instruments are.
    pub fn logits(&self, mel: &[[f32; MELS]]) -> Vec<[f32; 8]> {
        let mut out = Vec::with_capacity(mel.len());
        for (start, keep) in windows(mel.len()) {
            let scores = self.0.run(&mel[start..mel.len().min(start + WINDOW)], Read::Full);
            out.extend(&scores[keep.start - start..keep.end - start]);
        }
        out
    }

    /// `whole` says that both edges are the song's own and not cuts through it.
    pub(super) fn estimate(&self, mel: &[[f32; MELS]], end: MixEnd, whole: bool) -> Tracked {
        let n = mel.len();
        let logits = self.logits(mel);
        // How many frames beside the cut are at `edge` or nearer to it.
        let cut = |i: usize, edge: usize| !whole && match end {
            MixEnd::Intro => i + edge >= n,
            MixEnd::Outro => i < edge,
        };
        let parts = logits.iter().enumerate().map(|(i, row)| if cut(i, PART_EDGE) { None } else { Some(probability(row[2] + PART_LIMIT)) }).collect();
        let voice = logits.iter().enumerate().map(|(i, row)| if cut(i, EDGE) { None } else { Some(probability(row[3])) }).collect();
        // Every other frame has the same.
        let shares = logits.iter().step_by(2).map(band).collect();
        let scores: Vec<[f32; 2]> = logits.iter().enumerate().map(|(i, &[beat, bar, ..])| if cut(i, EDGE) { [0.; 2] } else { [beat, bar].map(probability) }).collect();
        if let Some((beats, downbeats)) = beats_and_bars(&scores, FPS) {
            Tracked { beats, downbeats, parts, voice, shares }
        } else {
            // A short clip or a sparse passage may not establish a meter.
            let (beat, bar): (Vec<_>, Vec<_>) = scores.into_iter().map(|[a, b]| (a - 0.5, b - 0.5)).unzip();
            Tracked { parts, voice, shares, ..Tracked::from_peaks(&beat, &bar) }
        }
    }

    /// Only the levels and singing continue here. Counting beats through a
    /// drumless ending can change the tempo of the bars we actually mix.
    #[cfg(feature = "neural-beats")]
    pub(in crate::automix) fn hear_coda(&self, mel: &[[f32; MELS]], lead: usize, heard: &mut EndRead) {
        if mel.len() <= lead { return; }
        let scores = self.0.run(&mel[..mel.len().min(WINDOW)], Read::Coda);
        let tail = &scores[lead..];
        // A final unpaired frame already has its own 40 ms reading.
        let skip = heard.voice.sure.len() % 2;
        heard.voice.sure.extend(tail.iter().map(|row| Some(probability(row[3]))));
        heard.shares.extend(tail.iter().skip(skip).step_by(2).map(band));
    }
}

/// Frames beside a cut that may hold half an attack.
const EDGE: usize = 6;
/// Frames beside a cut where too little of one side is heard to tell a new part.
const PART_EDGE: usize = 3 * FPS as usize;
/// Added to a part's logit so that a third is the best place to draw the line (`phrase::SECTION_CHANGE`).
const PART_LIMIT: f32 = 0.6;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_each_frame_once_with_music_around_the_seams() {
        for n in (0..2 * WINDOW + 10).chain([5_000, 9_999]) {
            let all = windows(n);
            let mut next = 0;
            for (i, (start, keep)) in all.iter().enumerate() {
                assert_eq!(keep.start, next, "{n} frames");
                assert!(keep.end <= n && keep.end - start <= WINDOW, "{n} frames");
                assert!(i == 0 || keep.start - start >= BORDER, "{n} frames");
                assert!(i + 1 == all.len() || start + WINDOW - keep.end >= BORDER, "{n} frames");
                next = keep.end;
            }
            assert_eq!(next, n);
        }
        assert_eq!(windows(WINDOW).len(), 1);
        assert_eq!(windows(super::super::READ_FRAMES).len(), 2);
    }
}
