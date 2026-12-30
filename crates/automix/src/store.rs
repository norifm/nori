//! The `track_analysis` and `vocal_curve` tables, and the streaming analyser that feeds them.

use nori_model::{BarProfile, Beat, Edge, TrackAnalysis, VocalSpan};
use nori_player::automix::vocal::VocalCurve;
use rusqlite::{params, Connection, OptionalExtension};

use super::analysis::Analyzer;
use super::plan::matches_duration;
use super::VocalPhrases;
#[cfg(test)]
use super::ANALYSIS_VERSION;

/// The `track_analysis` columns in [`TrackAnalysis`] field order; `or` gives what a column that does not read as
/// its type stands for.
macro_rules! columns {
    ($($field:ident $(or $default:expr)?),* $(,)?) => {
        const COLUMNS: &[&str] = &[$(stringify!($field)),*];

        fn values(a: &TrackAnalysis) -> [&dyn rusqlite::ToSql; COLUMNS.len()] {
            [$(&a.$field),*]
        }

        fn row(r: &rusqlite::Row) -> rusqlite::Result<TrackAnalysis> {
            let mut at = 0..;
            Ok(TrackAnalysis { $($field: column!(r, at.next().expect("unbounded") $(, $default)?),)* ..TrackAnalysis::default() })
        }
    };
}

macro_rules! column {
    ($r:expr, $i:expr) => {
        $r.get($i)?
    };
    ($r:expr, $i:expr, $default:expr) => {
        $r.get($i).unwrap_or($default)
    };
}

columns! {
    song_id, analysis_version, duration_ms, bpm, bpm_confidence, beat_offset_ms, stability, downbeat_phase,
    downbeat_confidence, lufs, key, key_confidence, silence_start_ms, silence_end_ms, mixramp_start_ms, mixramp_end_ms,
    intro_end_ms, outro_start_ms, outro_centroid or 0.0, intro_centroid or 0.0,
    analysed_ms, outro_bpm or 0.0, outro_bpm_confidence or 0.0, outro_beat_offset_ms or 0.0, outro_stability or 0.0,
    outro_downbeat_phase or 0, intro_bpm or 0.0, intro_bpm_confidence or 0.0, intro_beat_offset_ms or 0.0,
    intro_stability or 0.0, intro_downbeat_phase or 0, beats_per_bar or 0, drop_ms or 0,
    exit_ms or 0, gap_ms or 0, gap_end_ms or 0, drop_runup_tonal_db or 0.0,
    intro_beats_per_bar or 0, outro_beats_per_bar or 0, intro_grid_source or 0, outro_grid_source or 0, last_drop_ms or 0, vocal_start_ms or 0, vocal_end_ms or 0,
    steady_intro_ms or 0,
    intro_grid_from_ms or 0, intro_grid_to_ms or 0, outro_grid_from_ms or 0, outro_grid_to_ms or 0, stop_ms or 0,
}

/// The bar profile, beat and edge columns, after [`COLUMNS`].
const BARS: [&str; 5] = ["intro_bars", "outro_bars", "intro_beats", "outro_beats", "edges"];

pub fn put(c: &Connection, a: &TrackAnalysis) -> rusqlite::Result<()> {
    let marks: Vec<String> = (1..=COLUMNS.len() + BARS.len()).map(|i| format!("?{i}")).collect();
    let bars = [encode_bars(&a.intro_bars, a.analysis_version), encode_bars(&a.outro_bars, a.analysis_version), encode_beats(&a.intro_beats), encode_beats(&a.outro_beats), encode_edges(a)];
    let mut all: Vec<&dyn rusqlite::ToSql> = values(a).to_vec();
    all.extend(bars.iter().map(|b| b as &dyn rusqlite::ToSql));
    c.prepare_cached(&format!("INSERT OR REPLACE INTO track_analysis(server, {}, {}) VALUES(sid(), {})", COLUMNS.join(", "), BARS.join(", "), marks.join(",")))?
        .execute(&all[..])
        .map(|_| ())
}

pub fn get(c: &Connection, song_id: &str) -> rusqlite::Result<Option<TrackAnalysis>> {
    c.prepare_cached(&format!("SELECT {}, {} FROM track_analysis WHERE server=sid() AND song_id=?1", COLUMNS.join(", "), BARS.join(", ")))?
        .query_row([song_id], |r| {
            let mut a = row(r)?;
            let blob = |i: usize| r.get::<_, Vec<u8>>(COLUMNS.len() + i).map(|b| decode_bars(&b, a.analysis_version)).unwrap_or_default();
            (a.intro_bars, a.outro_bars) = (blob(0), blob(1));
            let beats = |i: usize| r.get::<_, Vec<u8>>(COLUMNS.len() + i).map(|b| decode_beats(&b)).unwrap_or_default();
            (a.intro_beats, a.outro_beats) = (beats(2), beats(3));
            if let Ok(bytes) = r.get_ref(COLUMNS.len() + 4)?.as_blob() {
                let (edges, overview) = split_overview(bytes);
                (a.head, a.tail) = decode_edges(edges);
                a.overview = overview.to_vec();
            }
            Ok(a)
        })
        .optional()
}

/// Bytes per stored bar: its start (ms, i32) and its level, lows, pulse, voice, change and repeats 1, 4 and 8 bars on
/// (f32 each, NaN for none). Version 27 added repeats. Version 41 appends
/// the chord with the phrase return flag in the high bit.
const BAR_BYTES: usize = 36;
const CHORDS_FROM_VERSION: i32 = 41;
const BAR_WITH_CHORD: usize = BAR_BYTES + 1;
const BAR_BYTES_26: usize = 24;
const REPEATS_FROM_VERSION: i32 = 27;

/// `bars` as analysis `version` stores them.
fn encode_bars(bars: &[BarProfile], version: i32) -> Vec<u8> {
    let size = match version {
        ..REPEATS_FROM_VERSION => BAR_BYTES_26,
        REPEATS_FROM_VERSION..CHORDS_FROM_VERSION => BAR_BYTES,
        _ => BAR_WITH_CHORD,
    };
    bars.iter()
        .flat_map(|b| {
            let mut x = [0u8; BAR_WITH_CHORD];
            x[..4].copy_from_slice(&(b.start_ms.clamp(i32::MIN as i64, i32::MAX as i64) as i32).to_le_bytes());
            let repeat = |r: Option<f32>| r.unwrap_or(f32::NAN);
            for (i, v) in [b.level_db, b.low_db, b.pulse, b.voice, b.change, repeat(b.repeat1), repeat(b.repeat4), repeat(b.repeat8)].into_iter().enumerate() {
                x[4 + 4 * i..8 + 4 * i].copy_from_slice(&v.to_le_bytes());
            }
            x[BAR_BYTES] = if b.chord <= 36 { b.chord | (u8::from(b.reprise) << 7) } else { 0 };
            x.into_iter().take(size)
        })
        .collect()
}

/// The bars stored in `b` by analysis `version`.
fn decode_bars(b: &[u8], version: i32) -> Vec<BarProfile> {
    let f = |x: &[u8], i: usize| f32::from_le_bytes([x[4 + 4 * i], x[5 + 4 * i], x[6 + 4 * i], x[7 + 4 * i]]);
    let bar = |x: &[u8]| BarProfile { start_ms: i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as i64, level_db: f(x, 0), low_db: f(x, 1), pulse: f(x, 2), voice: f(x, 3), change: f(x, 4), ..BarProfile::default() };
    let repeat = |v: f32| (!v.is_nan()).then_some(v);
    if version < REPEATS_FROM_VERSION {
        return b.as_chunks::<BAR_BYTES_26>().0.iter().map(|x| bar(x)).collect();
    }
    let size = if version >= CHORDS_FROM_VERSION { BAR_WITH_CHORD } else { BAR_BYTES };
    b.chunks_exact(size).map(|x| {
        let marker = x.get(BAR_BYTES).copied().unwrap_or(0);
        let chord = marker & 0x7f;
        BarProfile {
            repeat1: repeat(f(x, 5)), repeat4: repeat(f(x, 6)), repeat8: repeat(f(x, 7)),
            chord: if chord <= 36 { chord } else { 0 }, reprise: marker & 0x80 != 0 && chord <= 36, ..bar(x)
        }
    }).collect()
}

/// Bytes per stored beat: its time (ms, i32) and flags (bit 0 downbeat, bit 1 sure).
const BEAT_BYTES: usize = 5;

fn encode_beats(beats: &[Beat]) -> Vec<u8> {
    beats
        .iter()
        .flat_map(|b| {
            let t = (b.at_ms.clamp(i32::MIN as i64, i32::MAX as i64) as i32).to_le_bytes();
            [t[0], t[1], t[2], t[3], b.downbeat as u8 | (b.sure as u8) << 1]
        })
        .collect()
}

fn decode_beats(b: &[u8]) -> Vec<Beat> {
    b.as_chunks::<BEAT_BYTES>().0.iter().map(|x| Beat { at_ms: i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as i64, downbeat: x[4] & 1 != 0, sure: x[4] & 2 != 0 }).collect()
}


/// Each edge holds its level, eight frequency bands and twelve pitch classes.
const EDGE_FLOATS: usize = 1 + 8 + 12;

fn encode_edges(a: &TrackAnalysis) -> Vec<u8> {
    let mut bytes = encode_ends(a);
    if a.overview.len() == TrackAnalysis::OVERVIEW_BINS {
        bytes.extend_from_slice(&a.overview);
        bytes.extend_from_slice(OVERVIEW_TAG);
    }
    bytes
}

/// Both fingerprints as little-endian f32s, head then tail. Version 34
/// appends two equally long level curves with their shared sample count.
/// Version 35 appends the incoming bass percentages at the same times.
/// Version 38 appends the curves of the middle, the highs and the parts, of each the head's and the tail's.
/// Keep the original prefix readable when the curves are missing or damaged.
fn encode_ends(a: &TrackAnalysis) -> Vec<u8> {
    let (Some(h), Some(t)) = (&a.head, &a.tail) else { return Vec::new() };
    if [h, t].iter().any(|e| e.bands.len() != 8 || e.chroma.len() != 12) {
        return Vec::new();
    }
    let mut bytes: Vec<u8> = [h, t].into_iter().flat_map(|e| core::iter::once(e.db).chain(e.bands.iter().chain(&e.chroma).copied())).flat_map(f32::to_le_bytes).collect();
    let n = h.levels.len();
    if (1..=Edge::LEVELS).contains(&n) && n == t.levels.len() {
        bytes.extend((n as u16).to_le_bytes());
        bytes.extend_from_slice(&h.levels);
        bytes.extend_from_slice(&t.levels);
        if h.bass_percent.len() == n {
            bytes.extend_from_slice(&h.bass_percent);
            if t.bass_percent.len() == n {
                bytes.extend_from_slice(&t.bass_percent);
                if h.harmony.len() == 12 && t.harmony.len() == 12 {
                    bytes.extend(h.harmony.iter().chain(&t.harmony).chain([&h.tuning, &t.tuning]).copied().flat_map(f32::to_le_bytes));
                    let tones = [&h.mids, &t.mids, &h.highs, &t.highs];
                    if tones.iter().all(|x| x.len() == n) {
                        tones.iter().for_each(|x| bytes.extend_from_slice(x));
                        // The beat model listens to one end at a time: an end it has not heard yet has none.
                        for x in [&h.parts, &t.parts] {
                            bytes.push(u8::from(x.len() == 4 * n));
                            bytes.extend_from_slice(if x.len() == 4 * n { x } else { &[] });
                        }
                        if [h, t].iter().all(|e| e.waveform.len() == n * Edge::WAVE_PER_LEVEL) {
                            bytes.extend_from_slice(&h.waveform);
                            bytes.extend_from_slice(&t.waveform);
                        }
                    }
                }
            }
        }
    }
    bytes
}

// The length of the existing edge curves varies with the song and the model.
// A tagged trailer keeps old rows readable without scheduling reanalysis.
const OVERVIEW_TAG: &[u8] = b"nori-wave1";

fn split_overview(bytes: &[u8]) -> (&[u8], &[u8]) {
    if let Some(data) = bytes.strip_suffix(OVERVIEW_TAG) {
        if let Some(prefix) = data.len().checked_sub(TrackAnalysis::OVERVIEW_BINS) {
            return data.split_at(prefix);
        }
    }
    (bytes, &[])
}

/// The notes of both ends, after the bass curves, and after those how each is tuned.
const HARMONY_BYTES: usize = 2 * 12 * 4;
const TUNING_BYTES: usize = 2 * 4;

/// Borrow the stored curves so checking a cached ending does not allocate
/// either Edge. Each older format ends at one of the boundaries below.
#[derive(Default)]
struct Curves<'a> {
    levels: [&'a [u8]; 2],
    bass: [&'a [u8]; 2],
    harmony: [&'a [u8]; 2],
    tuning: [f32; 2],
    tones: [&'a [u8]; 4],
    parts: [&'a [u8]; 2],
    waves: [&'a [u8]; 2],
}

impl<'a> Curves<'a> {
    fn read(b: &'a [u8]) -> Self {
        let mut c = Self::default();
        let Some(&[lo, hi, ref data @ ..]) = b.get(2 * EDGE_FLOATS * 4..) else { return c };
        let n = u16::from_le_bytes([lo, hi]) as usize;
        if !(1..=Edge::LEVELS).contains(&n) || data.len() < 2 * n { return c; }
        c.levels = [&data[..n], &data[n..2 * n]];
        let mut rest = &data[2 * n..];
        for bass in &mut c.bass {
            let Some((curve, after)) = rest.split_at_checked(n) else { return c };
            (*bass, rest) = (curve, after);
        }
        let Some((notes, rest)) = rest.split_at_checked(HARMONY_BYTES) else { return c };
        (c.harmony[0], c.harmony[1]) = notes.split_at(HARMONY_BYTES / 2);
        let Some((tuning, rest)) = rest.split_at_checked(TUNING_BYTES) else { return c };
        c.tuning = std::array::from_fn(|i| f32::from_le_bytes(tuning.as_chunks::<4>().0[i]));
        let Some((tones, mut rest)) = rest.split_at_checked(4 * n) else { return c };
        c.tones = std::array::from_fn(|i| &tones[i * n..(i + 1) * n]);
        for part in &mut c.parts {
            let Some((&there @ (0 | 1), after)) = rest.split_first() else { return c };
            let Some((curves, after)) = after.split_at_checked(if there == 1 { 4 * n } else { 0 }) else { return c };
            (*part, rest) = (curves, after);
        }
        let size = n * Edge::WAVE_PER_LEVEL;
        if let Some(waves) = rest.get(..2 * size) {
            c.waves = [&waves[..size], &waves[size..]];
        }
        c
    }
}

fn decode_edges(b: &[u8]) -> (Option<Edge>, Option<Edge>) {
    let Some(fingerprints) = b.get(..2 * EDGE_FLOATS * 4) else { return (None, None) };
    let c = Curves::read(b);
    let values = fingerprints.as_chunks::<4>().0;
    let edge = |end: usize| {
        let e = &values[end * EDGE_FLOATS..][..EDGE_FLOATS];
        Some(Edge {
            db: f32::from_le_bytes(e[0]),
            bands: e[1..9].iter().copied().map(f32::from_le_bytes).collect(),
            chroma: e[9..].iter().copied().map(f32::from_le_bytes).collect(),
            waveform: c.waves[end].to_vec(),
            levels: c.levels[end].to_vec(), bass_percent: c.bass[end].to_vec(),
            mids: c.tones[end].to_vec(), highs: c.tones[2 + end].to_vec(),
            parts: c.parts[end].to_vec(),
            harmony: c.harmony[end].as_chunks::<4>().0.iter().copied().map(f32::from_le_bytes).collect(),
            tuning: if c.tuning[end].is_finite() { c.tuning[end] } else { 0.0 },
        })
    };
    (edge(0), edge(1))
}

/// Version 39 has the same measurements, except where the model stopped at a
/// breakdown and filled the rest from its last second. In that case all four
/// parts stay exactly the same distance below the mix even as it fades.
pub const COMPATIBLE_FROM: i32 = 39;
/// Earlier measurements may contain a copied ending. Optional new
/// harmonic information never requires downloading a song again.
const COMPLETE_ENDING: i32 = 40;

fn repeated_ending(levels: &[u8], parts: &[u8], duration: i64, stop: i64) -> bool {
    let n = levels.len();
    if parts.len() != 4 * n || stop <= 0 { return false; }
    let silence = duration.saturating_sub(stop).max(0) as u64;
    let end = n.saturating_sub(silence.div_ceil(Edge::LEVEL_MS as u64) as usize);
    // Four consecutive readings cover the shortest coda the new model hears.
    let Some(start) = end.checked_sub(4) else { return false };
    parts.chunks_exact(n).all(|part| {
        let below = |i: usize| i16::from(part[i]) - i16::from(levels[i]);
        (start + 1..end).all(|i| below(i) == below(start))
    })
}

/// Keep what the model heard of the same file (measurements within a second)
/// if it still fits the queued song and an update cannot fill in a part it missed.
pub fn put_measured(c: &Connection, a: TrackAnalysis, expected_ms: i64) -> rusqlite::Result<TrackAnalysis> {
    let read = |old: &TrackAnalysis| old.analysis_version >= COMPATIBLE_FROM
        && matches_duration(old.duration_ms, expected_ms)
        && !super::beats::needs_model(old.intro_grid_source, old.outro_grid_source)
        && (old.analysis_version >= COMPLETE_ENDING || !old.tail.as_ref().is_some_and(|t|
            repeated_ending(&t.levels, &t.parts, old.duration_ms, old.silence_end_ms)));
    if let Some(mut old) = get(c, &a.song_id)?.filter(|old| read(old) && old.duration_ms.abs_diff(a.duration_ms) <= 1000) {
        // A new pass over exactly the same bars can supply the missing
        // harmony without overwriting the model's grid, voices or cues.
        let aligned = |x: &[BarProfile], y: &[BarProfile]| x.len() == y.len() && x.iter().zip(y).all(|(m, n)|
            m.start_ms == n.start_ms && m.level_db == n.level_db && m.low_db == n.low_db && m.pulse == n.pulse);
        let mut filled = false;
        if old.analysis_version == COMPLETE_ENDING && a.analysis_version == CHORDS_FROM_VERSION
            && old.duration_ms == a.duration_ms && aligned(&old.intro_bars, &a.intro_bars) && aligned(&old.outro_bars, &a.outro_bars)
            && a.intro_bars.iter().chain(&a.outro_bars).any(|b| b.chord != 0 || b.reprise) {
            for (bar, fresh) in old.intro_bars.iter_mut().chain(&mut old.outro_bars).zip(a.intro_bars.iter().chain(&a.outro_bars)) {
                (bar.chord, bar.reprise) = (fresh.chord, fresh.reprise);
            }
            old.analysis_version = CHORDS_FROM_VERSION;
            filled = true;
        }
        // An ordinary read can supply the stereo waveform missing from an older
        // analysis. Keep the model's beat grid and only copy time-aligned data.
        if old.duration_ms == a.duration_ms && old.overview.is_empty() && a.overview.len() == TrackAnalysis::OVERVIEW_BINS {
            old.overview = a.overview;
            for (end, measured) in [(old.head.as_mut(), a.head), (old.tail.as_mut(), a.tail)] {
                if let (Some(end), Some(fresh)) = (end, measured) {
                    if fresh.waveform.len() == end.levels.len() * Edge::WAVE_PER_LEVEL {
                        end.waveform = fresh.waveform;
                    }
                }
            }
            filled = true;
        }
        if filled {
            put(c, &old)?;
        }
        return Ok(old);
    }
    put(c, &a)?;
    Ok(a)
}

/// A whole song's measurement turned into its analysis and vocal curve; costly, so done before taking the database.
pub fn measure(song_id: &str, features: &crate::analysis::Features) -> (TrackAnalysis, VocalCurve) {
    (crate::finish(song_id, features).track, features.voice_curve())
}

/// Of how [`loudness`] is measured: a row of an earlier one is not used.
const LOUDNESS_VERSION: i32 = 1;

/// Stores the loudness of a song nothing else was measured of.
pub fn put_loudness(c: &Connection, song_id: &str, duration_ms: i64, lufs: f32) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO song_loudness(server, song_id, version, duration_ms, lufs) VALUES(sid(), ?1, ?2, ?3, ?4)")?.execute(params![song_id, LOUDNESS_VERSION, duration_ms, lufs]).map(|_| ())
}

/// A song's integrated loudness, by itself or with the rest of its analysis, whichever was measured last.
pub fn loudness(c: &Connection, song_id: &str) -> rusqlite::Result<Option<f32>> {
    let alone = c.prepare_cached("SELECT lufs FROM song_loudness WHERE server=sid() AND song_id=?1 AND version=?2")?.query_row(params![song_id, LOUDNESS_VERSION], |r| r.get(0)).optional()?;
    match alone {
        Some(lufs) => Ok(Some(lufs)),
        None => c.prepare_cached("SELECT lufs FROM track_analysis WHERE server=sid() AND song_id=?1")?.query_row([song_id], |r| r.get(0)).optional(),
    }
}

/// Which songs (id, expected ms or 0) lack their loudness, by itself or in a current analysis.
pub fn loudness_missing(c: &Connection, songs: &[(&str, i64)]) -> rusqlite::Result<Vec<bool>> {
    let mut st = c.prepare_cached(
        "SELECT duration_ms FROM song_loudness WHERE server=sid() AND song_id=?1 AND version=?2 \
         UNION ALL SELECT duration_ms FROM track_analysis WHERE server=sid() AND song_id=?1 AND analysis_version>=?3",
    )?;
    songs.iter().map(|&(id, ms)| {
        let mut rows = st.query(params![id, LOUDNESS_VERSION, COMPATIBLE_FROM])?;
        while let Some(r) = rows.next()? {
            if matches_duration(r.get(0)?, ms) {
                return Ok(false);
            }
        }
        Ok(true)
    }).collect()
}

/// Stores a measured song: its analysis ([`put_measured`]) and vocal curve.
pub fn put_finished(c: &Connection, track: TrackAnalysis, curve: &VocalCurve, expected_ms: i64) -> rusqlite::Result<TrackAnalysis> {
    let song_id = track.song_id.clone();
    let stored = put_measured(c, track, expected_ms)?;
    put_voice(c, &song_id, curve)?;
    // Of an earlier recording, maybe.
    c.prepare_cached("DELETE FROM song_loudness WHERE server=sid() AND song_id=?1")?.execute([&song_id])?;
    Ok(stored)
}

/// Stores a song's vocal activity curve (`vocal.rs`), used to check synced lyrics against the audio.
pub fn put_voice(c: &Connection, song_id: &str, curve: &VocalCurve) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO vocal_curve(server, song_id, curve) VALUES(sid(), ?1, ?2)")?.execute(params![song_id, curve.encode()]).map(|_| ())
}

/// A song's vocal activity curve; None when absent or stored in an old format.
pub fn get_voice(c: &Connection, song_id: &str) -> rusqlite::Result<Option<VocalCurve>> {
    let blob: Option<Vec<u8>> = c.prepare_cached("SELECT curve FROM vocal_curve WHERE server=sid() AND song_id=?1")?.query_row([song_id], |r| r.get(0)).optional()?;
    Ok(blob.and_then(|b| VocalCurve::decode(&b)))
}

/// Store the time pairs and whether their releases are estimates. An empty set restores the measured vocal.
pub fn put_sung(c: &Connection, song_id: &str, phrases: &VocalPhrases) -> rusqlite::Result<bool> {
    use std::fmt::Write;
    let key = sung_key(song_id);
    let old = nori_db::kv_get(c, &key)?;
    if phrases.spans().is_empty() {
        if old.is_none() {
            return Ok(false);
        }
        return nori_db::kv_delete(c, &key).map(|_| true);
    }
    let mut value = match phrases {
        VocalPhrases::Timed(_) => String::new(),
        VocalPhrases::LineStarts(_) => String::from("starts"),
    };
    for span in phrases.spans() {
        if !value.is_empty() {
            value.push(' ');
        }
        let _ = write!(value, "{} {}", span.start_ms, span.end_ms);
    }
    if old.as_deref() == Some(value.as_str()) {
        return Ok(false);
    }
    nori_db::kv_put(c, &key, &value).map(|_| true)
}

/// The original two integers still give the first and last word. Discard an incomplete
/// set together so a damaged record cannot turn a rest into a safe cue.
fn phrases(value: &str) -> Option<VocalPhrases> {
    let estimated = value.strip_prefix("starts ");
    let mut fields = estimated.unwrap_or(value).split_ascii_whitespace();
    let mut spans = Vec::new();
    while let Some(start) = fields.next() {
        spans.push(VocalSpan { start_ms: start.parse().ok()?, end_ms: fields.next()?.parse().ok()? });
    }
    Some(if estimated.is_some() { VocalPhrases::LineStarts(spans) } else { VocalPhrases::Timed(spans) })
}

pub fn get_with_lyrics(c: &Connection, song_id: &str) -> rusqlite::Result<Option<TrackAnalysis>> {
    let Some(mut a) = get(c, song_id)? else { return Ok(None) };
    if let Some(spans) = nori_db::kv_get(c, &sung_key(song_id))?.and_then(|v| phrases(&v)) {
        a.apply_vocals(spans);
    }
    Ok(Some(a))
}

fn sung_key(song_id: &str) -> String {
    format!("sung|{song_id}")
}

/// Which songs (id, expected ms or 0) have a current analysis the beat model has not yet looked at.
pub fn neural_missing(c: &Connection, songs: &[(&str, i64)]) -> rusqlite::Result<Vec<bool>> {
    let mut st = c.prepare_cached(
        "SELECT analysis_version, intro_grid_source, outro_grid_source, duration_ms FROM track_analysis WHERE server=sid() AND song_id=?1",
    )?;
    let to_read = |r: &rusqlite::Row, expected_ms| {
        let version: i32 = r.get(0)?;
        Ok(version >= COMPATIBLE_FROM && matches_duration(r.get(3)?, expected_ms)
            && super::beats::needs_model(r.get(1).unwrap_or(0), r.get(2).unwrap_or(0)))
    };
    songs.iter().map(|&(id, ms)| Ok(st.query_row([id], |r| to_read(r, ms)).optional()?.unwrap_or(false))).collect()
}

/// Only ask for the extra curves on rows that may have an unread ending.
const ROWS_AND_CURVES: &str = "SELECT t.analysis_version, v.curve, t.duration_ms, t.silence_end_ms, \
    CASE WHEN t.analysis_version < ?2 THEN t.edges END FROM track_analysis t \
    LEFT JOIN vocal_curve v ON v.server=t.server AND v.song_id=t.song_id WHERE t.server=sid()";

/// A row this version plans from, with a vocal curve it reads.
fn current(r: &rusqlite::Row, expected_ms: i64) -> rusqlite::Result<bool> {
    let version: i32 = r.get(0)?;
    if version < COMPATIBLE_FROM || !r.get_ref(1)?.as_blob().is_ok_and(VocalCurve::reads) { return Ok(false); }
    let duration_ms = r.get(2)?;
    if !matches_duration(duration_ms, expected_ms) { return Ok(false); }
    if version >= COMPLETE_ENDING { return Ok(true); }
    let curves = Curves::read(r.get_ref(4)?.as_blob().unwrap_or_default());
    Ok(!repeated_ending(curves.levels[1], curves.parts[1], duration_ms, r.get(3)?))
}

/// Which songs (id, expected ms or 0) lack a current analysis or a readable vocal curve.
pub fn missing(c: &Connection, songs: &[(&str, i64)]) -> rusqlite::Result<Vec<bool>> {
    let mut st = c.prepare_cached(&format!("{ROWS_AND_CURVES} AND t.song_id=?1"))?;
    songs.iter().map(|&(id, ms)| Ok(!st.query_row(params![id, COMPLETE_ENDING], |r| current(r, ms)).optional()?.unwrap_or(false))).collect()
}

/// A song measured as it is decoded, fed buffer by buffer.
pub struct AnalysisStream {
    a: Analyzer,
    channels: usize,
}

impl AnalysisStream {
    /// `expected_ms` (0 if unknown) sizes the buffers so feeding never reallocates.
    pub fn new(rate: u32, channels: usize, expected_ms: u64) -> Self {
        AnalysisStream { a: Analyzer::new(rate.max(1), expected_ms), channels: channels.clamp(1, 8) }
    }

    /// One that measures only the song's loudness.
    pub fn loudness(rate: u32, channels: usize, expected_ms: u64) -> Self {
        AnalysisStream { a: Analyzer::loudness(rate.max(1), expected_ms), channels: channels.clamp(1, 8) }
    }

    /// Interleaved float samples.
    pub fn feed_f32(&mut self, x: &[f32]) {
        self.a.feed_interleaved(x, self.channels, |v| v);
    }

    /// [`Analyzer::music_ms`].
    pub fn music_ms(&self) -> (i64, i64) {
        self.a.music_ms()
    }

    pub fn into_analyzer(self) -> Analyzer {
        self.a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_profiles_come_back() {
        let c = nori_db::open("", "s").unwrap();
        let bar = |i: i64| BarProfile {
            start_ms: 1_000 + 2_000 * i,
            level_db: -3.5 - i as f32,
            low_db: -40.0,
            pulse: 0.25 * i as f32,
            voice: 1.0 - 0.25 * i as f32,
            change: 0.1 * i as f32,
            repeat1: (i > 0).then_some(0.3),
            repeat4: (i % 2 == 0).then_some(0.9 - 0.1 * i as f32),
            repeat8: (i == 1).then_some(0.5),
            chord: (i + 1) as u8, reprise: i == 2,
        };
        let beat = |i: i64| Beat { at_ms: 500 * i - 250, downbeat: i % 4 == 0, sure: i % 3 != 0 };
        let edge = |db: f32| Edge { db, levels: vec![(-db * 2.0) as u8; 300], bands: (0..8).map(|i| db - i as f32).collect(), chroma: (0..12).map(|i| i as f32 / 12.0).collect(), ..Edge::default() };
        let tones = |of: u8, edge: Edge| Edge { mids: vec![of; Edge::LEVELS], highs: vec![of + 1; Edge::LEVELS], ..edge };
        let a = TrackAnalysis {
            song_id: "a".into(),
            analysis_version: crate::ANALYSIS_VERSION,
            intro_bars: (0..4).map(bar).collect(),
            outro_bars: vec![bar(2)],
            intro_beats: (0..9).map(beat).collect(),
            outro_beats: vec![beat(7)],
            // The beat model has listened to the ending so far.
            head: Some(Edge { bass_percent: vec![84; Edge::LEVELS], harmony: vec![0.25; 12], tuning: 0.31, ..tones(50, edge(-20.0)) }),
            tail: Some(Edge { bass_percent: vec![7; Edge::LEVELS], harmony: (0..12).map(|i| i as f32 / 20.0).collect(), tuning: -0.12, parts: (0..4 * Edge::LEVELS).map(|i| i as u8).collect(), ..tones(60, edge(-33.5)) }),
            ..TrackAnalysis::default()
        };
        put(&c, &a).unwrap();
        let got = get(&c, "a").unwrap().expect("the row");
        assert_eq!((got.intro_bars.len(), got.outro_bars.len()), (4, 1));
        assert_eq!((&got.intro_beats, &got.outro_beats), (&a.intro_beats, &a.outro_beats), "beats come back as they went in");
        assert_eq!((&got.intro_bars, &got.outro_bars), (&a.intro_bars, &a.outro_bars), "bars come back as measured");
        assert_eq!((&got.head, &got.tail), (&a.head, &a.tail), "edges come back as measured");
        put(&c, &TrackAnalysis { song_id: "b".into(), head: None, ..a.clone() }).unwrap();
        assert_eq!(get(&c, "b").unwrap().map(|b| (b.head, b.tail)), Some((None, None)), "half measured is not measured");
        let mut measured = a.clone();
        measured.head.as_mut().unwrap().waveform = vec![61; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        measured.tail.as_mut().unwrap().waveform = vec![88; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        assert!(get(&c, "a").unwrap().unwrap().overview.is_empty());
        measured.overview = vec![87; TrackAnalysis::OVERVIEW_BINS];
        put(&c, &measured).unwrap();
        let reread = get(&c, "a").unwrap().unwrap();
        assert_eq!(reread.overview, measured.overview);
        assert_eq!(reread.tail, measured.tail);
        let with_overview = encode_edges(&measured);
        let truncated = &with_overview[..with_overview.len() - 3];
        assert!(split_overview(truncated).1.is_empty());
        assert_eq!(decode_edges(truncated).0, measured.head);
        measured.overview.clear();
        let packed = encode_edges(&measured);
        assert_eq!(decode_edges(&packed), (measured.head, measured.tail));
        assert_eq!(decode_edges(&packed[..packed.len() - 1]), (a.head.clone(), a.tail.clone()));
        let all = encode_edges(&a);
        let bytes = &all[..all.len() - 4 * Edge::LEVELS - 2 - 4 * Edge::LEVELS];
        // Cut off within the parts or before them, the rest is there.
        for (cut, highs) in [(1, true), (4 * Edge::LEVELS + 1, true), (4 * Edge::LEVELS + 3, false)] {
            let (_, tail) = decode_edges(&all[..all.len() - cut]);
            let whole = a.tail.clone().unwrap();
            let highs = if highs { (whole.mids.clone(), whole.highs.clone()) } else { (vec![], vec![]) };
            assert_eq!(tail, Some(Edge { mids: highs.0, highs: highs.1, parts: vec![], ..whole }), "{cut} bytes short");
        }
        let whole = bytes.len() - TUNING_BYTES;
        let v34 = whole - 2 * Edge::LEVELS - HARMONY_BYTES;
        // Older rows and partial curves keep what is whole.
        let opening = Edge { bass_percent: vec![84; Edge::LEVELS], ..edge(-20.0) };
        let ending = Edge { bass_percent: vec![7; Edge::LEVELS], ..edge(-33.5) };
        for (prefix, head, tail) in [
            (v34, edge(-20.0), edge(-33.5)), (v34 + Edge::LEVELS - 1, edge(-20.0), edge(-33.5)),
            (v34 + Edge::LEVELS, opening.clone(), edge(-33.5)), (whole - HARMONY_BYTES, opening.clone(), ending.clone()), (whole - 1, opening, ending),
        ] {
            assert_eq!(decode_edges(&bytes[..prefix]), (Some(head), Some(tail)), "{prefix} bytes");
        }
        for prefix in [2 * EDGE_FLOATS * 4, v34 - 1] {
            let (h, t) = decode_edges(&bytes[..prefix]);
            for (edge, original) in [(h, &a.head), (t, &a.tail)] {
                let mut expected = original.clone().unwrap();
                expected.levels.clear();
                expected.bass_percent.clear();
                expected.harmony.clear();
                expected.tuning = 0.0;
                (expected.mids, expected.highs, expected.parts) = Default::default();
                assert_eq!(edge, Some(expected), "old and truncated rows retain the fingerprint");
            }
        }
        let older = encode_bars(&a.intro_bars, 40);
        assert_eq!(older.len(), 4 * 36);
        let expected: Vec<_> = a.intro_bars.iter().map(|b| BarProfile { chord: 0, reprise: false, ..*b }).collect();
        assert_eq!(decode_bars(&older, 40), expected);
        let mut damaged = encode_bars(&a.intro_bars, 41);
        damaged[36] = 255;
        damaged.pop();
        let partial = decode_bars(&damaged, 41);
        assert_eq!(partial.len(), 3);
        assert_eq!(partial[0], expected[0]);
        assert_eq!(partial[2], a.intro_bars[2]);
        // A reader and writer that both change the layout still round-trip. Check the
        // version 26 bytes, before bars kept their repeats, independently of both.
        put(&c, &TrackAnalysis { analysis_version: 26, ..a.clone() }).unwrap();
        let (bars, beats): (Vec<u8>, Vec<u8>) = c.query_row("SELECT intro_bars, intro_beats FROM track_analysis WHERE song_id = 'a'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(bars.len(), 4 * 24);
        let second_bar = [
            3_000_i32.to_le_bytes(), (-4.5_f32).to_le_bytes(), (-40.0_f32).to_le_bytes(),
            0.25_f32.to_le_bytes(), 0.75_f32.to_le_bytes(), 0.1_f32.to_le_bytes(),
        ];
        assert_eq!(&bars[24..48], second_bar.as_flattened());
        // A tentative downbeat at -250 ms and a sure beat at +250 ms.
        assert_eq!(beats[..10], [0x06, 0xff, 0xff, 0xff, 1, 0xfa, 0, 0, 0, 2]);
        let got = get(&c, "a").unwrap().expect("the row");
        let unrepeated: Vec<BarProfile> = a.intro_bars.iter().map(|b| BarProfile { repeat1: None, repeat4: None, repeat8: None, chord: 0, reprise: false, ..*b }).collect();
        assert_eq!(got.intro_bars, unrepeated, "old bars come back as they were measured");
    }

    #[test]
    fn rows_keep_the_stored_format() {
        let c = nori_db::open("", "s").unwrap();
        // A row as stored: each column holds its position, so a field read from another column shows.
        let names = &COLUMNS[1..];
        let values: Vec<String> = (2..=COLUMNS.len()).map(|i| i.to_string()).collect();
        c.execute_batch(&format!("INSERT INTO track_analysis(server, song_id, {}) VALUES('s', 'a', {})", names.join(", "), values.join(", "))).unwrap();
        let a = get(&c, "a").unwrap().expect("the row");
        let shown = format!("{a:?}");
        for (name, v) in names.iter().zip(&values) {
            assert!([",", ".0,", " }", ".0 }"].iter().any(|end| shown.contains(&format!(" {name}: {v}{end}"))), "{name} is not {v}: {shown}");
        }
        put(&c, &TrackAnalysis { song_id: "b".into(), ..a }).unwrap();
        let stored = |id: &str| -> String {
            c.query_row(&format!("SELECT {} FROM track_analysis WHERE song_id=?1", names.join(" || ',' || ")), [id], |r| r.get(0)).unwrap()
        };
        assert_eq!(stored("a"), stored("b"), "written back as read");
    }

    #[test]
    fn lyrics_say_where_a_song_is_sung() {
        let c = nori_db::open("", "s").unwrap();
        put(&c, &TrackAnalysis { song_id: "a".into(), duration_ms: 200_000, vocal_start_ms: 5_000, vocal_end_ms: 150_000, ..Default::default() }).unwrap();
        let sung = |id: &str| get_with_lyrics(&c, id).unwrap().map(|a| (a.vocal_start_ms, a.vocal_end_ms));
        assert_eq!(sung("a"), Some((5_000, 150_000)), "the voice measured");
        let span = |start_ms, end_ms| VocalSpan { start_ms, end_ms };
        let vocals = VocalPhrases::Timed(vec![span(12_000, 13_500), span(187_000, 190_000)]);
        assert!(put_sung(&c, "a", &vocals).unwrap());
        assert_eq!(get_with_lyrics(&c, "a").unwrap().unwrap().vocals, vocals.spans());
        assert!(get(&c, "a").unwrap().unwrap().vocals.is_empty());
        assert!(!put_sung(&c, "a", &vocals).unwrap(), "unchanged");
        assert_eq!(sung("a"), Some((12_000, 190_000)));
        let inferred = VocalPhrases::LineStarts(vec![span(6_000, 9_000), span(140_000, 148_500)]);
        put_sung(&c, "a", &inferred).unwrap();
        assert_eq!(sung("a"), Some((5_000, 150_000)));
        put_sung(&c, "a", &VocalPhrases::Timed(inferred.spans().to_vec())).unwrap();
        assert_eq!(sung("a"), Some((6_000, 148_500)));
        assert!(put_sung(&c, "a", &VocalPhrases::Timed(vec![])).unwrap());
        assert!(!put_sung(&c, "a", &VocalPhrases::Timed(vec![])).unwrap());
        assert_eq!(sung("a"), Some((5_000, 150_000)));
        for bad in ["12000 15000 17000", "1 5 3 6", "5 2", "0 1 bad 4"] {
            nori_db::kv_put(&c, &sung_key("a"), bad).unwrap();
            assert_eq!(sung("a"), Some((5_000, 150_000)), "{bad}");
        }
        nori_db::kv_put(&c, &sung_key("a"), "-300 230000").unwrap();
        assert!(get_with_lyrics(&c, "a").unwrap().unwrap().vocals.is_empty());
        assert_eq!(sung("a"), Some((0, 200_000)), "within the song");
        put_sung(&c, "a", &VocalPhrases::Timed(vec![span(210_000, 230_000)])).unwrap();
        assert_eq!(sung("a"), Some((5_000, 150_000)), "words past its end say nothing");
        assert_eq!(sung("b"), None);
    }

    /// A song measured before the vocal curve's format changed is measured again, so its lyrics can be
    /// checked against its voice.
    #[test]
    fn an_unreadable_curve_is_measured_again() {
        let c = nori_db::open("", "s").unwrap();
        put(&c, &TrackAnalysis { song_id: "a".into(), analysis_version: ANALYSIS_VERSION, ..Default::default() }).unwrap();
        let songs = [("a", 0)];
        assert_eq!(missing(&c, &songs).unwrap(), [true], "no curve");
        c.execute("INSERT INTO vocal_curve(server, song_id, curve) VALUES('s', 'a', ?1)", [vec![0u8; 16]]).unwrap();
        assert_eq!(missing(&c, &songs).unwrap(), [true], "a curve of an older format");
        put_voice(&c, "a", &VocalCurve { fps: 10.0, t0: 0.0, level: vec![1, 2, 3], loudness: vec![4, 5, 6] }).unwrap();
        assert_eq!(missing(&c, &songs).unwrap(), [false]);
    }

    #[test]
    fn a_different_recording_needs_measuring_before_its_beats_are_read() {
        let c = nori_db::open("", "s").unwrap();
        let track = TrackAnalysis { song_id: "a".into(), analysis_version: ANALYSIS_VERSION, duration_ms: 90_000, ..Default::default() };
        let curve = VocalCurve { fps: 10.0, t0: 0.0, level: vec![1, 2, 3], loudness: vec![4, 5, 6] };
        put_finished(&c, track.clone(), &curve, 0).unwrap();
        let songs = [("a", 0), ("a", 87_000), ("a", 86_999), ("a", 93_001)];
        assert_eq!(missing(&c, &songs).unwrap(), [false, false, true, true]);
        assert_eq!(neural_missing(&c, &songs).unwrap(), [true, true, false, false]);

        // The two measurements are a second apart. Only the new one fits the queue.
        let checked = crate::beats::GRID_CHECKED;
        put(&c, &TrackAnalysis { intro_grid_source: checked, outro_grid_source: checked, ..track.clone() }).unwrap();
        let fresh = TrackAnalysis { duration_ms: 91_000, ..track };
        assert_eq!(put_measured(&c, fresh.clone(), 94_000).unwrap(), fresh);
        assert_eq!(missing(&c, &[("a", 94_000)]).unwrap(), [false]);
    }

    #[test]
    fn only_a_copied_ending_needs_another_read_after_the_update() {
        let c = nori_db::open("", "s").unwrap();
        let curve = VocalCurve { fps: 10.0, t0: 0.0, level: vec![1, 2, 3], loudness: vec![4, 5, 6] };
        let edge = Edge {
            bands: vec![0.0; 8], chroma: vec![0.0; 12], harmony: vec![0.0; 12],
            levels: vec![31, 32, 35, 40, 45, 50, 255, 255], bass_percent: vec![20; 8],
            mids: vec![35; 8], highs: vec![50; 8], ..Default::default()
        };
        let parts = [2, 7, 5, 15].into_iter().flat_map(|d| edge.levels.iter().map(move |x| x.saturating_add(d))).collect();
        let mut old = TrackAnalysis {
            song_id: "s".into(), analysis_version: 39, duration_ms: 90_000, silence_end_ms: 89_600,
            intro_grid_source: crate::beats::GRID_NEURAL, outro_grid_source: crate::beats::GRID_CHECKED,
            head: Some(edge.clone()), tail: Some(Edge { parts, ..edge }), ..Default::default()
        };
        put(&c, &old).unwrap();
        put_voice(&c, "s", &curve).unwrap();
        let fresh = TrackAnalysis { song_id: "s".into(), analysis_version: ANALYSIS_VERSION, duration_ms: old.duration_ms, ..Default::default() };
        let songs = [("s", old.duration_ms)];
        assert_eq!(missing(&c, &songs).unwrap(), [true]);
        assert_eq!(put_measured(&c, fresh.clone(), old.duration_ms).unwrap(), fresh);
        assert_eq!(missing(&c, &songs).unwrap(), [false]);
        assert_eq!(neural_missing(&c, &songs).unwrap(), [true]);
        old.tail.as_mut().unwrap().parts[3 * 8 + 4] -= 1;
        put(&c, &old).unwrap();
        assert_eq!(missing(&c, &songs).unwrap(), [false]);
        assert_eq!(put_measured(&c, fresh.clone(), old.duration_ms).unwrap(), old);
        let fresh = TrackAnalysis { overview: vec![93; TrackAnalysis::OVERVIEW_BINS], ..fresh };
        old.overview.clone_from(&fresh.overview);
        assert_eq!(put_measured(&c, fresh, old.duration_ms).unwrap(), old);
        assert_eq!(get(&c, "s").unwrap().unwrap(), old);
    }

    #[test]
    fn matching_bars_gain_harmony_without_losing_the_model_read() {
        let c = nori_db::open("", "s").unwrap();
        let old = TrackAnalysis {
            song_id: "s".into(), analysis_version: 40, duration_ms: 90_000,
            intro_grid_source: crate::beats::GRID_NEURAL, outro_grid_source: crate::beats::GRID_CHECKED,
            intro_bars: vec![BarProfile { start_ms: 120, voice: 0.9, change: 0.7, ..Default::default() }], ..Default::default()
        };
        put(&c, &old).unwrap();
        let mut fresh = TrackAnalysis { analysis_version: 41, ..old.clone() };
        fresh.intro_bars[0] = BarProfile { start_ms: 620, chord: 22, reprise: true, ..Default::default() };
        assert_eq!(put_measured(&c, fresh.clone(), old.duration_ms).unwrap(), old);
        fresh.intro_bars[0].start_ms = 120;
        let stored = put_measured(&c, fresh, old.duration_ms).unwrap();
        assert_eq!(stored.analysis_version, 41);
        assert_eq!(stored.intro_bars[0], BarProfile { chord: 22, reprise: true, ..old.intro_bars[0] });
        assert_eq!(get(&c, "s").unwrap().unwrap(), stored);
    }

    #[test]
    fn outdated_and_mute_rows_are_missing() {
        let c = nori_db::open("", "s").unwrap();
        let curve = VocalCurve { fps: 10.0, t0: 0.0, level: vec![1, 2, 3], loudness: vec![4, 5, 6] };
        for (id, version, voiced) in [("now", ANALYSIS_VERSION, true), ("old", COMPATIBLE_FROM - 1, true), ("mute", ANALYSIS_VERSION, false)] {
            put(&c, &TrackAnalysis { song_id: id.into(), analysis_version: version, ..Default::default() }).unwrap();
            if voiced {
                put_voice(&c, id, &curve).unwrap();
            }
        }
        assert_eq!(missing(&c, &[("now", 0), ("old", 0), ("mute", 0), ("none", 0)]).unwrap(), [false, true, true, true]);
    }
}
