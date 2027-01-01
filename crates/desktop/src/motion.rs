//! A plugin's moving cover, a muted loop in the player's sleeve: fetched once, its H.264 frames decoded on
//! a thread of its own while the sleeve shows and sent to the UI at their own pace. An HLS playlist in
//! fragmented MP4 (a master's lightest H.264 variant that is sharp enough, whole files or byte ranges), or
//! one such MP4 file, fetched over the profile's own connections. What isn't that keeps the poster.
//! Nothing touches the audio.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nori_covers::Image;
use nori_engine::{ByteSource, Cancel, OpenError};
use rust_h264::decoder::{Frame, OrderedDecoder};
use rust_h264::nal::{parse_annex_b, parse_sps_info, NalUnit, NalUnitType};

/// A variant at least this tall is sharp enough for the sleeve.
const ENOUGH_HEIGHT: u32 = 720;
/// The most a loop may weigh, bytes: past it the poster stays.
const MOST_BYTES: u64 = 64 << 20;
/// How long a frame shows when the file says no durations, ms.
const FALLBACK_FRAME_MS: u64 = 33;

#[derive(Debug, PartialEq)]
pub enum Failed {
    /// The server answered this error: the plugin hears it and can look the loop up again.
    Status(u16),
    /// Nothing here can play it.
    Unplayable(String),
}

/// A segment's place: its URL and, with a byte range, where in it.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    url: String,
    range: Option<(u64, u64)>,
}

/// What a media playlist lists.
#[derive(Debug, Default, PartialEq)]
struct Media {
    init: Option<Part>,
    segments: Vec<Part>,
}

/// `to` against the playlist at `base`.
fn resolved(base: &str, to: &str) -> String {
    if to.contains("://") {
        return to.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("http", base));
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let dir = path.rsplit_once('/').map_or("", |d| d.0);
    match (to.strip_prefix('/'), dir.is_empty()) {
        (Some(whole), _) => format!("{scheme}://{host}/{whole}"),
        (None, true) => format!("{scheme}://{host}/{to}"),
        (None, false) => format!("{scheme}://{host}/{dir}/{to}"),
    }
}

/// An attribute of an HLS tag's list, its quotes off.
fn attribute<'a>(list: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = list;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, tail) = quoted.split_once('"')?;
                (value, tail.strip_prefix(',').unwrap_or(tail))
            }
            None => after.split_once(',').unwrap_or((after, "")),
        };
        if key.trim() == name {
            return Some(value);
        }
        rest = next;
    }
    None
}

/// What a playlist says of its variants.
#[derive(Debug, PartialEq)]
enum Variant {
    /// It lists none: it is the media playlist.
    Itself,
    /// The lightest H.264 one as tall as [`ENOUGH_HEIGHT`], else the tallest.
    At(String),
    NoneToPlay,
}

fn variant(text: &str, base: &str) -> Variant {
    let mut lines = text.lines();
    let mut found: Vec<(u32, u64, String)> = Vec::new();
    let mut any = false;
    while let Some(line) = lines.next() {
        let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") else { continue };
        any = true;
        let uri = lines.next().unwrap_or_default().trim();
        if !attribute(list, "CODECS").is_some_and(|c| c.split(',').any(|c| c.trim().starts_with("avc1"))) {
            continue;
        }
        let height = attribute(list, "RESOLUTION").and_then(|r| r.split_once('x')).and_then(|r| r.1.parse().ok()).unwrap_or(0);
        let bandwidth = attribute(list, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(u64::MAX);
        found.push((height, bandwidth, resolved(base, uri)));
    }
    if !any {
        return Variant::Itself;
    }
    let enough = found.iter().filter(|v| v.0 >= ENOUGH_HEIGHT).min_by_key(|v| v.1);
    enough.or(found.iter().max_by_key(|v| v.0)).map_or(Variant::NoneToPlay, |v| Variant::At(v.2.clone()))
}

/// `length[@offset]`, the offset after `last` when it says none.
fn byte_range(text: &str, last: u64) -> Option<(u64, u64)> {
    let (length, at) = text.split_once('@').map_or((text, None), |(l, a)| (l, Some(a)));
    Some((at.map_or(Some(last), |a| a.parse().ok())?, length.parse().ok()?))
}

fn media(text: &str, base: &str) -> Result<Media, Failed> {
    let mut out = Media::default();
    let mut range = None;
    let mut last = 0;
    for line in text.lines().map(str::trim) {
        if let Some(key) = line.strip_prefix("#EXT-X-KEY:") {
            if attribute(key, "METHOD") != Some("NONE") {
                return Err(Failed::Unplayable("encrypted".into()));
            }
        } else if let Some(map) = line.strip_prefix("#EXT-X-MAP:") {
            let url = resolved(base, attribute(map, "URI").unwrap_or_default());
            let at = attribute(map, "BYTERANGE").and_then(|r| byte_range(r, 0));
            out.init = Some(Part { url, range: at });
        } else if let Some(r) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = byte_range(r, last);
        } else if !line.is_empty() && !line.starts_with('#') {
            last = range.map_or(0, |(at, length)| at + length);
            out.segments.push(Part { url: resolved(base, line), range: range.take() });
        }
    }
    Ok(out)
}

/// The boxes of `b`: type, contents, and where each starts.
fn boxes(b: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8], usize)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let head = b.get(at..at + 8)?;
        let size = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
        let kind = <[u8; 4]>::try_from(&head[4..8]).ok()?;
        let (skip, size) = match size {
            0 => (8, b.len() - at),
            1 => (16, u64::from_be_bytes(b.get(at + 8..at + 16)?.try_into().ok()?) as usize),
            n => (8, n),
        };
        let start = at;
        let body = b.get(at + skip..at + size)?;
        at += size.max(8);
        Some((kind, body, start))
    })
}

fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).find(|x| &x.0 == kind).map(|x| x.1)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// The video track's decoder setup.
#[derive(Debug, PartialEq)]
struct Track {
    /// SPS and PPS with their start codes.
    setup: Vec<u8>,
    /// Bytes of a NAL unit's length in a sample.
    length_size: usize,
    timescale: u32,
    default_duration: u32,
    default_size: u32,
}

/// `count` length-prefixed NAL units of an `avcC` from `at`, into `setup` with start codes.
fn units(avcc: &[u8], mut at: usize, count: usize, setup: &mut Vec<u8>) -> Option<usize> {
    for _ in 0..count {
        let n = be16(avcc, at)? as usize;
        setup.extend_from_slice(&[0, 0, 0, 1]);
        setup.extend_from_slice(avcc.get(at + 2..at + 2 + n)?);
        at += 2 + n;
    }
    Some(at)
}

/// The H.264 video track of an MP4 header.
fn track(file: &[u8]) -> Option<Track> {
    let moov = child(file, b"moov")?;
    let trex = child(moov, b"mvex").and_then(|m| child(m, b"trex"));
    let default_duration = trex.and_then(|t| be32(t, 12)).unwrap_or(0);
    let default_size = trex.and_then(|t| be32(t, 16)).unwrap_or(0);
    boxes(moov).filter(|b| &b.0 == b"trak").find_map(|t| {
        let mdia = child(t.1, b"mdia")?;
        let mdhd = child(mdia, b"mdhd")?;
        let timescale = if mdhd.first() == Some(&1) { be32(mdhd, 20)? } else { be32(mdhd, 12)? };
        let stsd = child(child(child(mdia, b"minf")?, b"stbl")?, b"stsd")?;
        // The sample entry after the full box's head and its count; its own fields take 78 bytes.
        let avc1 = child(stsd.get(8..)?, b"avc1")?;
        let avcc = child(avc1.get(78..)?, b"avcC")?;
        let length_size = (*avcc.get(4)? as usize & 3) + 1;
        let mut setup = Vec::new();
        let at = units(avcc, 6, *avcc.get(5)? as usize & 31, &mut setup)?;
        units(avcc, at + 1, *avcc.get(at)? as usize, &mut setup)?;
        Some(Track { setup, length_size, timescale, default_duration, default_size })
    })
}

/// A coded frame: where in the file, and for how long it shows.
#[derive(Debug, PartialEq, Clone, Copy)]
struct Sample {
    at: usize,
    size: usize,
    ms: u64,
}

/// The most frames read of a moving cover, a loop of seconds: over ten minutes at 60 a second.
const MOST_SAMPLES: usize = 40_000;

/// The samples of the fragments of `file`.
fn samples(file: &[u8], t: &Track) -> Vec<Sample> {
    let mut out = Vec::new();
    for (kind, moof, start) in boxes(file) {
        if &kind != b"moof" {
            continue;
        }
        let Some(traf) = child(moof, b"traf") else { continue };
        let Some(tfhd) = child(traf, b"tfhd") else { continue };
        let flags = be32(tfhd, 0).unwrap_or(0) & 0xFF_FFFF;
        let mut at = 8;
        at += if flags & 1 != 0 { 8 } else { 0 } + if flags & 2 != 0 { 4 } else { 0 };
        let mut duration = t.default_duration;
        if flags & 8 != 0 {
            duration = be32(tfhd, at).unwrap_or(duration);
            at += 4;
        }
        let size = if flags & 0x10 != 0 { be32(tfhd, at).unwrap_or(t.default_size) } else { t.default_size };
        // A run with no offset of its own goes on from the one before.
        let mut data = start;
        for trun in boxes(traf).filter(|b| &b.0 == b"trun").map(|b| b.1) {
            let run = be32(trun, 0).unwrap_or(0) & 0xFF_FFFF;
            let count = be32(trun, 4).unwrap_or(0);
            let mut read = 8;
            if run & 1 != 0 {
                data = (start as i64 + be32(trun, read).unwrap_or(0) as i32 as i64) as usize;
                read += 4;
            }
            read += if run & 4 != 0 { 4 } else { 0 };
            for _ in 0..count {
                // The count is the file's word: a damaged one can say four billion.
                if data >= file.len() || out.len() >= MOST_SAMPLES {
                    break;
                }
                let (mut d, mut s) = (duration, size);
                if run & 0x100 != 0 {
                    d = be32(trun, read).unwrap_or(d);
                    read += 4;
                }
                if run & 0x200 != 0 {
                    s = be32(trun, read).unwrap_or(s);
                    read += 4;
                }
                read += if run & 0x400 != 0 { 4 } else { 0 } + if run & 0x800 != 0 { 4 } else { 0 };
                let ms = (d as u64 * 1000).checked_div(t.timescale as u64).filter(|ms| *ms > 0).unwrap_or(FALLBACK_FRAME_MS);
                out.push(Sample { at: data, size: s as usize, ms });
                data = data.saturating_add(s as usize);
            }
        }
    }
    out
}

/// A sample's NAL units with start codes, into `out`.
fn annex_b(sample: &[u8], length_size: usize, out: &mut Vec<u8>) {
    out.clear();
    let mut at = 0;
    while let Some(head) = sample.get(at..at + length_size) {
        let n = head.iter().fold(0usize, |n, b| n << 8 | *b as usize);
        let Some(unit) = sample[at + length_size..].get(..n) else { return };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
        at += length_size + n;
    }
}

/// A fetched loop, ready to decode again each time the sleeve shows.
pub struct Video {
    file: Vec<u8>,
    track: Track,
    samples: Vec<Sample>,
}

fn fetch(net: &dyn ByteSource, part: &Part) -> Result<Vec<u8>, Failed> {
    let cancel = Cancel::new();
    let got = match part.range {
        Some((at, length)) => net.open_part(&part.url, None, at, at + length, &cancel),
        None => net.open_plain(&part.url, 0, &cancel),
    };
    let body = got.map_err(|e| match e {
        OpenError::Status(status) => Failed::Status(status),
        e => Failed::Unplayable(e.to_string()),
    })?;
    let mut file = Vec::new();
    body.reader.take(MOST_BYTES + 1).read_to_end(&mut file).map_err(|e| Failed::Unplayable(e.to_string()))?;
    if file.len() as u64 > MOST_BYTES {
        return Err(Failed::Unplayable("too long".into()));
    }
    Ok(file)
}

fn load(net: &dyn ByteSource, url: &str) -> Result<Video, Failed> {
    let plain = |url: &str| Part { url: url.to_string(), range: None };
    let first = fetch(net, &plain(url))?;
    let file = if first.starts_with(b"#EXTM3U") {
        let text = String::from_utf8_lossy(&first).into_owned();
        let (text, base) = match variant(&text, url) {
            Variant::Itself => (text, url.to_string()),
            Variant::At(at) => (String::from_utf8_lossy(&fetch(net, &plain(&at))?).into_owned(), at),
            Variant::NoneToPlay => return Err(Failed::Unplayable("no H.264 variant".into())),
        };
        let list = media(&text, &base)?;
        let mut file = Vec::new();
        for part in list.init.iter().chain(&list.segments) {
            file.extend(fetch(net, part)?);
            if file.len() as u64 > MOST_BYTES {
                return Err(Failed::Unplayable("too long".into()));
            }
        }
        file
    } else {
        first
    };
    let track = track(&file).ok_or_else(|| Failed::Unplayable("no H.264 track".into()))?;
    let samples = samples(&file, &track);
    if samples.is_empty() {
        return Err(Failed::Unplayable("not fragmented".into()));
    }
    Ok(Video { file, track, samples })
}

/// Limit coded dimensions before the decoder allocates reference pictures. A crop can hide a much
/// larger picture than the one the UI sees. H.264 can hold at most 16 frames for reordering.
const LARGEST: u32 = 4096;
const MAX_REORDER: u32 = 16;

/// Bound the list allocated by the Annex B parser. A corrupt sample can otherwise look like
/// millions of tiny units.
fn nals(data: &[u8]) -> Result<Vec<NalUnit<'_>>, Failed> {
    if data.windows(3).filter(|bytes| *bytes == [0, 0, 1]).nth(1024).is_some() {
        return Err(Failed::Unplayable("too many H.264 units".into()));
    }
    Ok(parse_annex_b(data))
}

fn reorder_depth(nal: &NalUnit<'_>) -> Result<u32, Failed> {
    let info = parse_sps_info(nal).map_err(invalid)?;
    if !info.progressive || info.chroma_format != 1 || info.bit_depth_luma != 8 || info.bit_depth_chroma != 8 {
        return Err(Failed::Unplayable("expected progressive 8-bit 4:2:0".into()));
    }
    let depth = info.max_reorder_frames.unwrap_or(MAX_REORDER);
    let (width, height) = (info.coded_width, info.coded_height);
    if depth > MAX_REORDER || width > LARGEST || height > LARGEST || info.width == 0 || info.height == 0 {
        return Err(Failed::Unplayable(format!("a {width}×{height} frame with reorder depth {depth}")));
    }
    // Bound the total pixels in reference pictures, reordered output and the two frames in use.
    let pictures = info.reference_frames + depth + 2;
    if width * height * pictures > 96 << 20 {
        return Err(Failed::Unplayable("too many large H.264 pictures".into()));
    }
    Ok(depth)
}

fn invalid(error: rust_h264::error::DecodeError) -> Failed {
    Failed::Unplayable(error.to_string())
}

/// One pass, including pictures held back for B-frame reordering at the end of the last fragment.
/// A sample's duration travels with its picture through the reorder buffer.
fn decode(video: &Video, stop: &AtomicBool, mut emit: impl FnMut(Frame, u64) -> Result<(), Failed>) -> Result<(), Failed> {
    let setup = nals(&video.track.setup)?;
    let mut depth = 0;
    for nal in &setup {
        match nal.nal_unit_type {
            NalUnitType::Sps => depth = depth.max(reorder_depth(nal)?),
            NalUnitType::Pps => (),
            _ => return Err(Failed::Unplayable("invalid H.264 setup".into())),
        }
    }
    let mut decoder = OrderedDecoder::with_max_depth(depth as usize);
    for nal in setup {
        decoder.decode_nal_with_meta(&nal, 0).map_err(invalid)?;
    }
    let mut unit = Vec::new();
    for s in &video.samples {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(sample) = video.file.get(s.at..).and_then(|data| data.get(..s.size)) else { continue };
        if sample.len() > 8 << 20 {
            return Err(Failed::Unplayable("H.264 sample too large".into()));
        }
        annex_b(sample, video.track.length_size, &mut unit);
        for nal in nals(&unit)? {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if nal.nal_unit_type == NalUnitType::Sps && reorder_depth(&nal)? > depth {
                return Err(Failed::Unplayable("changed H.264 reorder depth".into()));
            }
            for (frame, ms) in decoder.decode_nal_with_meta(&nal, s.ms).map_err(invalid)? {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                emit(frame, ms)?;
            }
        }
    }
    for (frame, ms) in decoder.flush_with_meta() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        emit(frame, ms)?;
    }
    Ok(())
}

fn write_rgba(frame: &Frame, pixels: &mut [u8]) -> Result<(), Failed> {
    nori_covers::decode::write_yuv420(frame.width as usize, [&frame.y, &frame.u, &frame.v], pixels)
        .map_err(|error| Failed::Unplayable(error.to_string()))
}

const NO_FRAME: &str = "no frame in time";

/// Decodes `video` over and over until `stop`, writing each frame into `shown` when it is due and then
/// calling `show`. While the UI hasn't taken the last frame (`busy`), the next is left out but still waited for.
fn run(video: &Video, stop: &AtomicBool, busy: &AtomicBool, shown: &Mutex<Image>, show: &(dyn Fn() + Send + Sync)) -> Result<(), Failed> {
    let mut unseen = 0;
    while !stop.load(Ordering::Relaxed) {
        let mut due = Instant::now();
        let mut in_time = false;
        decode(video, stop, |frame, ms| {
            due += Duration::from_millis(ms);
            if Instant::now() > due {
                return Ok(());
            }
            in_time = true;
            // The UI hasn't taken the last frame: this one is left out, but its time is still waited out,
            // or the decoder would run flat out and its clock would race ahead of the video.
            if busy.load(Ordering::Relaxed) {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                return Ok(());
            }
            let (width, height) = (frame.width, frame.height);
            {
                let mut image = shown.lock().unwrap_or_else(|e| e.into_inner());
                if (image.width, image.height) != (width, height) {
                    *image = Image { width, height, pixels: vec![0; (width * height * 4) as usize].into_boxed_slice() };
                }
                write_rgba(&frame, &mut image.pixels)?;
            }
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            busy.store(true, Ordering::Relaxed);
            show();
            Ok(())
        })?;
        // No frame to show, or a machine too slow for any: played on, it would keep a core busy for as long
        // as the song plays and show nothing. Twice, as one that slept through a pass is late for all of it.
        unseen = if in_time { 0 } else { unseen + 1 };
        if unseen == 2 {
            return Err(Failed::Unplayable(NO_FRAME.into()));
        }
    }
    Ok(())
}

/// A loop playing; dropped, it stops.
pub struct Playing {
    stop: Arc<AtomicBool>,
    /// The frame in `shown` is the UI's to take; the decoder writes the next only once this is cleared.
    pub busy: Arc<AtomicBool>,
    /// The frame to show, one buffer for the whole loop.
    pub shown: Arc<Mutex<Image>>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The video once fetched, kept for the song.
pub type Kept = Arc<Mutex<Option<Arc<Video>>>>;

/// Plays the loop at `url`, fetched through `net`: `show` once a frame is in [`Playing::shown`], a failure
/// to `failed`.
pub fn play(net: Arc<dyn ByteSource>, url: String, kept: Kept, show: impl Fn() + Send + Sync + 'static, failed: impl Fn(Failed) + Send + 'static) -> Playing {
    let (stop, busy) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let shown = Arc::new(Mutex::new(Image { width: 0, height: 0, pixels: Box::default() }));
    let (halt, wait, frame) = (stop.clone(), busy.clone(), shown.clone());
    nori_host::spawn("nori-motion", move || {
        let have = kept.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let video = match have.map_or_else(|| load(&*net, &url).map(Arc::new), Ok) {
            Ok(v) => v,
            Err(e) => return failed(e),
        };
        *kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(video.clone());
        // A crash decoding a server's bytes leaves the next run with still covers.
        let Some(_running) = nori_core::recovery::step(nori_core::recovery::Step::MovingCover) else {
            return failed(Failed::Unplayable("the last run ended decoding one".into()));
        };
        if let Err(e) = run(&video, &halt, &wait, &frame, &show) {
            failed(e);
        }
    });
    Playing { stop, busy, shown }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }

    /// A video none of whose frames come: its thread gives up rather than read it over and over.
    #[test]
    fn a_video_with_no_frames_ends() {
        // x264's parameter sets for 160×160 in the baseline profile, and samples past the file's end.
        let setup = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0b, 0xdc, 0x28, 0x56, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xc8, 0x3c, 0x50, 0xae,
            0, 0, 0, 1, 0x68, 0xce, 0x0f, 0x2c, 0x80,
        ];
        let track = Track { setup, length_size: 4, timescale: 1000, default_duration: 40, default_size: 10 };
        let video = Video { file: vec![0; 8], track, samples: (0..3).map(|i| Sample { at: 100 * i + 100, size: 10, ms: 40 }).collect() };
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (stop, busy) = (AtomicBool::new(false), AtomicBool::new(false));
            let shown = Mutex::new(Image { width: 0, height: 0, pixels: Box::default() });
            done.send(match run(&video, &stop, &busy, &shown, &|| {}) {
                Err(Failed::Unplayable(why)) => why,
                _ => "played".into(),
            })
        });
        assert_eq!(ended.recv_timeout(nori_testdir::STUCK).unwrap(), NO_FRAME);
    }

    #[test]
    fn cropped_b_frames_keep_their_duration_and_display_order_through_the_last_frame() {
        // Nine x264 High pictures from FFmpeg testsrc2, brightening each frame. Coded at 48×32.
        let file = include_bytes!("motion/cover.mp4").to_vec();
        let track = track(&file).unwrap();
        let mut samples = samples(&file, &track);
        for (i, sample) in samples.iter_mut().enumerate() {
            sample.ms = i as u64 + 1;
        }
        let video = Video { file, track, samples };
        let mut frames = Vec::new();
        decode(&video, &AtomicBool::new(false), |frame, ms| {
            assert_eq!((frame.width, frame.height), (34, 26));
            if frames.is_empty() {
                let mut rgba = vec![0; 34 * 26 * 4];
                write_rgba(&frame, &mut rgba)?;
                assert_eq!(&rgba[..4], &[126, 9, 253, 255]);
            }
            frames.push((frame.y[0], ms));
            Ok(())
        }).unwrap();
        assert_eq!(frames, [(78, 1), (89, 4), (99, 3), (109, 5), (119, 2), (129, 8), (139, 7), (149, 9), (159, 6)]);
    }

    #[test]
    fn oversized_pictures_are_rejected_in_the_header_and_in_a_sample() {
        // An x264 SPS for 4112×16, without a single slice to decode.
        let sps = [0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x2a, 0xd9, 0, 0x10, 0x1e, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xc8, 0x3c, 0x60, 0xc9, 0x20];
        let track = track(include_bytes!("motion/cover.mp4")).unwrap();
        let mut file = sps.to_vec();
        file[3] = (file.len() - 4) as u8;
        let samples = vec![Sample { at: 0, size: file.len(), ms: 40 }];
        let mut video = Video { file, track, samples };
        let check = |video: &Video| {
            let result = decode(video, &AtomicBool::new(false), |_, _| panic!("unexpected frame"));
            assert!(matches!(result, Err(Failed::Unplayable(reason)) if reason.contains("4112")));
        };
        check(&video);
        video.track.setup = sps.to_vec();
        video.samples.clear();
        check(&video);
    }

    #[test]
    fn a_relative_address_goes_by_its_playlist() {
        for (to, want) in [("b.mp4", "https://h/a/b.mp4"), ("/d.mp4", "https://h/d.mp4"), ("https://x/e", "https://x/e")] {
            assert_eq!(resolved("https://h/a/p.m3u8?t=1", to), want);
        }
    }

    #[test]
    fn a_master_gives_the_lightest_sharp_h264() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900,RESOLUTION=540x540,CODECS=\"avc1.640020\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=720x720,CODECS=\"hvc1.2.4.L123.B0\"\nhevc.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000,RESOLUTION=1080x1080,CODECS=\"avc1.640028,mp4a.40.2\"\nhigh.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=1500,RESOLUTION=720x720,CODECS=\"avc1.64001f\"\nmid.m3u8\n";
        assert_eq!(variant(master, "https://h/m.m3u8"), Variant::At("https://h/mid.m3u8".into()));
        let small = "#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=480x480,CODECS=\"avc1.1\"\na.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2,RESOLUTION=540x540,CODECS=\"avc1.1\"\nb.m3u8\n";
        assert_eq!(variant(small, "https://h/m.m3u8"), Variant::At("https://h/b.m3u8".into()), "the tallest there is");
        let hevc = "#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"hvc1.1\"\na.m3u8\n";
        assert_eq!(variant(hevc, "https://h/m.m3u8"), Variant::NoneToPlay, "the poster stays");
        assert_eq!(variant("#EXTM3U\n#EXTINF:1,\ns.m4s\n", "https://h/m.m3u8"), Variant::Itself);
    }

    #[test]
    fn a_media_playlist_gives_its_parts_in_order() {
        let list = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"800@0\"\n#EXTINF:6,\n#EXT-X-BYTERANGE:100@800\nv.mp4\n#EXTINF:6,\n#EXT-X-BYTERANGE:50\nv.mp4\n#EXTINF:6,\nw.m4s\n";
        let m = media(list, "https://h/a/p.m3u8").unwrap();
        assert_eq!(m.init, Some(Part { url: "https://h/a/init.mp4".into(), range: Some((0, 800)) }));
        let at: Vec<_> = m.segments.iter().map(|p| (p.url.as_str(), p.range)).collect();
        assert_eq!(at, [("https://h/a/v.mp4", Some((800, 100))), ("https://h/a/v.mp4", Some((900, 50))), ("https://h/a/w.m4s", None)]);
        assert!(matches!(media("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n", "https://h/p"), Err(Failed::Unplayable(_))), "encrypted");
    }

    /// Serves the playlists it holds, each by its URL; anything else answers 410. Each ask, with its range.
    struct Served {
        files: Vec<(&'static str, &'static str)>,
        asked: Mutex<Vec<Part>>,
    }

    impl ByteSource for Served {
        fn open(&self, url: &str, from: u64) -> Result<nori_engine::Body, OpenError> {
            self.open_plain(url, from, &Cancel::new())
        }

        fn open_plain(&self, url: &str, _from: u64, _: &Cancel) -> Result<nori_engine::Body, OpenError> {
            self.asked.lock().unwrap().push(Part { url: url.to_string(), range: None });
            let (_, text) = self.files.iter().find(|(at, _)| *at == url).ok_or(OpenError::Status(410))?;
            Ok(nori_engine::Body { start: 0, len: Some(text.len() as u64), reader: Box::new(std::io::Cursor::new(text.as_bytes())) })
        }

        fn open_part(&self, url: &str, _: Option<&str>, from: u64, end: u64, _: &Cancel) -> Result<nori_engine::Body, OpenError> {
            self.asked.lock().unwrap().push(Part { url: url.to_string(), range: Some((from, end - from)) });
            Err(OpenError::Status(410))
        }
    }

    /// Every part of a loop comes through the byte source it is handed (the profile's connections, its
    /// proxy), a part in a file as its range; the server's refusal is the plugin's to hear.
    #[test]
    fn a_loop_comes_through_the_profiles_connections() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900,RESOLUTION=720x720,CODECS=\"avc1.640020\"\nv/low.m3u8\n";
        let low = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"800@0\"\n#EXTINF:6,\n#EXT-X-BYTERANGE:100@800\nv.mp4\n";
        let net = Served { files: vec![("https://h/m.m3u8", master), ("https://h/v/low.m3u8", low)], asked: Mutex::default() };
        assert!(matches!(load(&net, "https://h/m.m3u8"), Err(Failed::Status(410))));
        let part = |url: &str, range| Part { url: url.into(), range };
        assert_eq!(net.asked.into_inner().unwrap(), [part("https://h/m.m3u8", None), part("https://h/v/low.m3u8", None), part("https://h/v/init.mp4", Some((0, 800)))]);
    }

    #[test]
    fn a_fragment_gives_its_samples_where_they_are() {
        let t = Track { setup: Vec::new(), length_size: 4, timescale: 1000, default_duration: 40, default_size: 0 };
        // tfhd: default-base-is-moof, no fields; trun: a data offset and each sample's size.
        let tfhd = boxed(b"tfhd", &[0, 2, 0, 0, 0, 0, 0, 1]);
        let trun = |offset: u32| [&[0, 0, 2, 1, 0, 0, 0, 2][..], &offset.to_be_bytes(), &5u32.to_be_bytes(), &7u32.to_be_bytes()].concat();
        let moof = |offset| boxed(b"moof", &boxed(b"traf", &[tfhd.clone(), boxed(b"trun", &trun(offset))].concat()));
        let offset = moof(0).len() as u32 + 8;
        let file = [boxed(b"ftyp", &[0; 8]), moof(offset), boxed(b"mdat", &[0; 12])].concat();
        let start = 16 + offset as usize;
        assert_eq!(samples(&file, &t), [Sample { at: start, size: 5, ms: 40 }, Sample { at: start + 5, size: 7, ms: 40 }]);
    }

    #[test]
    fn every_run_of_a_fragment_gives_its_samples() {
        let t = Track { setup: Vec::new(), length_size: 4, timescale: 1000, default_duration: 40, default_size: 0 };
        // Apple's: one traf of two runs, each with its own offset from the moof.
        let tfhd = boxed(b"tfhd", &[0, 2, 0, 0, 0, 0, 0, 1]);
        let run = |offset: u32, size: u32| boxed(b"trun", &[&[0, 0, 2, 1, 0, 0, 0, 1][..], &offset.to_be_bytes(), &size.to_be_bytes()].concat());
        let moof = |first: u32, second: u32| boxed(b"moof", &boxed(b"traf", &[tfhd.clone(), run(first, 5), run(second, 7)].concat()));
        let first = moof(0, 0).len() as u32 + 8;
        let file = [boxed(b"ftyp", &[0; 8]), moof(first, first + 5), boxed(b"mdat", &[0; 12])].concat();
        let start = 16 + first as usize;
        assert_eq!(samples(&file, &t), [Sample { at: start, size: 5, ms: 40 }, Sample { at: start + 5, size: 7, ms: 40 }]);
    }

    #[test]
    fn a_sample_becomes_units_with_start_codes() {
        let mut out = Vec::new();
        annex_b(&[0, 0, 0, 2, 9, 8, 0, 0, 0, 1, 7], 4, &mut out);
        assert_eq!(out, [0, 0, 0, 1, 9, 8, 0, 0, 0, 1, 7]);
        annex_b(&[0, 0, 0, 9, 1], 4, &mut out);
        assert_eq!(out, Vec::<u8>::new(), "a cut unit is left out");
    }
}
