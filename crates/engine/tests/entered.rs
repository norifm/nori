//! Fragmented AAC songs opened far in: a provider's HLS playlist asks for its header and the segments from
//! the time on, an MP4 with an index (`sidx`) for its start and the fragment of the time, and what is heard
//! is what reading the song up to there would give, sample for sample.
//! Needs ffmpeg; passes trivially without it.

use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::Duration;

use nori_engine::demux::Demuxed;
use nori_engine::{Body, ByteSource, Cancel, Event, Loader, OpenError, Store};
use nori_player::decode::Platform;
use nori_player::pcm::Encoding;
use nori_player::pipeline::{Patience, Reading};
use nori_time::Instant;
use parking_lot::Mutex;
use symphonia::core::io::MediaSource;

use crate::common::{ffmpeg, Signal, Virtual};
use crate::transcode::Rig;

const RATE: usize = 44_100;
/// The song's length, and its segments'.
const SECS: i64 = 60;
const SEGMENT: i64 = 2;

/// A playlist's files by name, `list.m3u8` among them.
type Files = HashMap<String, Vec<u8>>;

/// `sound` as an HLS playlist of [`SEGMENT`] second fragments.
fn playlist(sound: &str) -> Files {
    // No noise substitution: its random samples would depend on where decoding began.
    playlist_as(sound, &["-c:a", "aac", "-aac_pns", "0", "-b:a", "96k"], SEGMENT).expect("ffmpeg made the playlist")
}

/// [`playlist`] with these encoder options and segments of `secs`; None when this ffmpeg can't.
fn playlist_as(sound: &str, codec: &[&str], secs: i64) -> Option<Files> {
    let dir = nori_testdir::TempDir::new("entered-hls");
    let args = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", sound, "-ac", "2"];
    let secs = secs.to_string();
    let hls = ["-strict", "-2", "-f", "hls", "-hls_time", &secs, "-hls_segment_type", "fmp4", "-hls_playlist_type", "vod", "-hls_segment_filename", "s%d.m4s", "list.m3u8"];
    let made = std::process::Command::new("ffmpeg").current_dir(&*dir).args(args).args(codec).args(hls).status().is_ok_and(|s| s.success());
    made.then(|| std::fs::read_dir(&*dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), std::fs::read(f.path()).unwrap())).collect())
}

/// A tone that rises all through the song, so every place sounds its own.
fn rising() -> &'static Files {
    static MADE: std::sync::OnceLock<Files> = std::sync::OnceLock::new();
    MADE.get_or_init(|| playlist(&format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=44100:d={SECS}")))
}

/// [`rising`] with its playlist rewritten.
fn relisted(edit: impl Fn(&str) -> String) -> Files {
    let mut files = rising().clone();
    let list = files.get_mut("list.m3u8").unwrap();
    *list = edit(std::str::from_utf8(list).unwrap()).into_bytes();
    files
}

/// Serves a playlist's files, each request's file kept; the body of `breaks` drops once after that many
/// bytes. A segment in `holds` answers only once its request is called off, as on a link too slow to bring
/// it before the listener is elsewhere.
struct Cdn {
    files: Mutex<Files>,
    asked: Mutex<Vec<String>>,
    /// This file answers with this status (0: not in time) so many times; at the first, the files become `then`.
    refuses: Mutex<Option<(String, u16, u32)>>,
    then: Mutex<Option<Files>>,
    holds: Mutex<std::ops::Range<i64>>,
    breaks: Mutex<Option<(String, u64)>>,
    /// Segments come this many bytes a second of the clock.
    pace: Option<(Virtual, u64)>,
}

/// A body that comes at a pace: its bytes, the clock's delivery, when it was asked for and bytes a second.
struct Paced(Cursor<Vec<u8>>, crate::common::Delivery, i64, u64);

impl Read for Paced {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let most = buf.len().min(4096);
        let n = self.0.read(&mut buf[..most])?;
        self.1.at(self.2 + (self.0.position() * 1_000_000_000 / self.3) as i64);
        Ok(n)
    }
}

struct Reset;

impl Read for Reset {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::ConnectionReset.into())
    }
}

impl ByteSource for Cdn {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        unreachable!("a playlist and its segments are asked for outside the cache, not {url} from {from}")
    }

    fn open_plain(&self, url: &str, _: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        let name = url.rsplit('/').next().unwrap();
        self.asked.lock().push(name.to_string());
        if number(name).is_some_and(|k| self.holds.lock().contains(&k)) {
            let off = Arc::new(Signal::default());
            let o = off.clone();
            cancel.on_cancel(move || o.bump());
            off.reach(1);
            return Err("called off".into());
        }
        let refused = self.refuses.lock().as_mut().filter(|(n, _, left)| n == name && *left > 0).map(|(_, status, left)| {
            *left -= 1;
            *status
        });
        if let Some(status) = refused {
            if let Some(files) = self.then.lock().take() {
                *self.files.lock() = files;
            }
            return Err(if status == 0 { OpenError::TimedOut } else { OpenError::Status(status) });
        }
        let body = Cursor::new(self.files.lock().get(name).ok_or(OpenError::Status(404))?.clone());
        let broken = self.breaks.lock().take_if(|(n, _)| n == name);
        let reader: Box<dyn Read + Send> = match broken {
            Some((_, after)) => Box::new(body.take(after).chain(Reset)),
            None => match &self.pace {
                Some((clock, rate)) => Box::new(Paced(body, clock.delivery(), clock.now_ns(), *rate)),
                None => Box::new(body),
            },
        };
        Ok(Body { start: 0, len: None, reader })
    }
}

/// A segment's number.
fn number(name: &str) -> Option<i64> {
    name.strip_prefix('s')?.strip_suffix(".m4s")?.parse().ok()
}

impl Cdn {
    fn new(files: Files) -> Arc<Cdn> {
        Arc::new(Cdn { files: Mutex::new(files), asked: Mutex::default(), refuses: Mutex::default(), then: Mutex::default(), holds: Mutex::new(0..0), breaks: Mutex::default(), pace: None })
    }

    /// Nothing between the song's start and the segment before `ms`'s comes.
    fn only_near(&self, ms: i64) {
        *self.holds.lock() = 1..ms / 1000 / SEGMENT - 1;
    }

    /// The numbers of the segments asked for since the last call.
    fn segments(&self) -> Vec<i64> {
        let asked = std::mem::take(&mut *self.asked.lock());
        asked.iter().filter_map(|n| number(n)).collect()
    }
}

/// The provider: song `a` (its stream address on the server, or `hls:`) is the playlist.
struct Provider;

impl nori_core::providers::ResolveStream for Provider {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        (address.starts_with("hls:") || address.contains("&id=a")).then(|| Ok("https://cdn/list.m3u8".into()))
    }

    fn refused(&self, _: &str) -> bool {
        false
    }
}

fn resolving(bytes: Arc<dyn ByteSource>) -> Arc<dyn ByteSource> {
    Arc::new(nori_engine::core::Resolving::new(bytes, Arc::new(Provider)))
}

fn wait(d: &mut Demuxed) {
    let until = Instant::now() + nori_testdir::STUCK;
    while !d.ready() {
        assert!(Instant::now() < until, "never ready");
        std::thread::park_timeout(Duration::from_millis(20));
    }
}

/// The song opened on `loader` at `ms`: where its first sample is (us), and its samples, at most `most`.
fn heard(loader: &Arc<Loader>, ms: i64, most: usize) -> (i64, Vec<i16>) {
    let mut d = Demuxed::load(loader.clone(), std::thread::current(), Some("m4a"), ms, Some(SECS * 1000), false, Encoding::Pcm16, Platform::default());
    let (mut at, mut out) = (None, Vec::new());
    wait(&mut d);
    while out.len() < most && d.fill() {
        at.get_or_insert(d.at_us());
        out.extend(d.buffer().as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)));
        wait(&mut d);
    }
    assert!(d.error().is_none(), "at {ms} ms: {:?}", d.error());
    out.truncate(most);
    (at.unwrap_or(-1), out)
}

fn loader(cdn: &Arc<Cdn>) -> Arc<Loader> {
    let mut waits = nori_engine::Waits::default();
    waits.retry_ms = 1;
    Loader::start_within(&Arc::default(), resolving(cdn.clone()), "hls:song".into(), nori_player::transport::load_control(256), Some(SECS * 1000), None, None, None, waits, Patience::Full, false)
}

/// The same, read from the song's start up to `ms`: a playlist that doesn't say its times is.
fn read_through(files: &Files, ms: i64) -> (i64, Vec<i16>) {
    let mut files = files.clone();
    let list = String::from_utf8(files.remove("list.m3u8").unwrap()).unwrap();
    files.insert("list.m3u8".into(), list.replacen("#EXTINF", "#EXT-X-DISCONTINUITY\n#EXTINF", 1).into_bytes());
    let cdn = Cdn::new(files);
    let l = loader(&cdn);
    let got = heard(&l, ms, usize::MAX);
    let asked = cdn.segments();
    assert!((0..=ms.min(SECS * 1000 - 1) / 1000 / SEGMENT).all(|k| asked.contains(&k)), "read through to {ms} ms: {asked:?}");
    got
}

/// A place far in is heard after the playlist, its header, and the segments from there on, sample for
/// sample and stamped as when the song is read up to there; so is every later seek, back and on.
#[test]
fn an_hls_song_is_entered_where_it_is_wanted() {
    if !ffmpeg() {
        return;
    }
    let cdn = Cdn::new(rising().clone());
    let last = SECS * 1000 - 20;
    let through: HashMap<i64, _> = [30_000, 30_001, 32_199, 32_250, 45_678, 12_345, last].into_iter().map(|ms| (ms, read_through(rising(), ms))).collect();
    let entered = |ms: i64, asked: &[i64]| {
        // No earlier than the one before its own; the loader may have begun the song's start meanwhile.
        let first = ms / 1000 / SEGMENT - 1;
        assert!(asked.iter().all(|&k| k >= first || k <= 1), "at {ms} ms asked for {asked:?}");
    };
    for (&ms, whole) in &through {
        cdn.only_near(ms);
        assert!(heard(&loader(&cdn), ms, usize::MAX) == *whole, "opened at {ms} ms");
        assert_eq!(whole.0, ms / 1000 * 1_000_000 + (ms % 1000 * RATE as i64 / 1000) * 1_000_000 / RATE as i64);
        entered(ms, &cdn.segments());
    }
    // On one loader, as a listener seeking: ahead, back, and near.
    let l = loader(&cdn);
    *cdn.holds.lock() = 20..SECS;
    let start = heard(&l, 0, RATE);
    cdn.segments();
    cdn.only_near(45_678);
    let mut d = Demuxed::load(l.clone(), std::thread::current(), Some("m4a"), 45_678, Some(SECS * 1000), false, Encoding::Pcm16, Platform::default());
    wait(&mut d);
    assert_eq!(d.duration_us(), SECS * 1_000_000, "the library's length: a segment says none");
    drop(d);
    for ms in [45_678, 30_000, 12_345, last, 30_001, 32_250, 30_000] {
        cdn.only_near(ms);
        assert!(heard(&l, ms, usize::MAX) == through[&ms], "gone to {ms} ms");
        entered(ms, &cdn.segments());
    }
    // Read already: nothing is asked again.
    assert!(heard(&l, 32_199, usize::MAX) == through[&32_199]);
    assert_eq!(*cdn.asked.lock(), [""; 0], "the segments at hand");
    // To its start, and past its end.
    *cdn.holds.lock() = 0..0;
    assert!(heard(&l, 0, RATE) == start);
    assert!(heard(&l, SECS * 1000 + 5_000, usize::MAX).1.is_empty());
}

/// A connection dropped right at the place, or in the middle of a segment, is asked again from there.
#[test]
fn an_hls_song_entered_part_way_survives_a_dropped_connection() {
    if !ffmpeg() {
        return;
    }
    let whole = read_through(rising(), 40_300);
    for (name, after) in [("s20.m4s", 0), ("s20.m4s", 100), ("s20.m4s", 9_000), ("s23.m4s", 9_000), ("s29.m4s", 0)] {
        let cdn = Cdn::new(rising().clone());
        cdn.only_near(40_300);
        *cdn.breaks.lock() = Some((name.into(), after));
        assert!(heard(&loader(&cdn), 40_300, usize::MAX) == whole, "{name} dropped after {after} bytes");
        assert!(cdn.breaks.lock().is_none());
        assert!(cdn.segments().iter().all(|k| *k <= 1 || *k >= 19));
    }
}

/// A playlist whose times are off, missing or broken off, or whose stamps don't start at 0, is read from
/// its start: the same sound.
#[test]
fn an_hls_song_is_read_through_when_its_times_dont_hold() {
    if !ffmpeg() {
        return;
    }
    // Lengths rounded to a second put the place seconds away.
    let rounded = |list: &str| list.lines().map(|l| if l.starts_with("#EXTINF") { "#EXTINF:3," } else { l }).collect::<Vec<_>>().join("\n");
    let untimed = |list: &str| list.replacen("#EXTINF", "#OTHER", 1);
    // A time that jumps without the playlist's saying so.
    let left_out = |list: &str| {
        let at = list.find("s8.m4s").unwrap();
        let from = list[..at].rfind("#EXTINF").unwrap();
        format!("{}{}", &list[..from], &list[at + 7..])
    };
    let nonsense = |list: &str| list.replacen("#EXTINF:", "#EXTINF:-", 1);
    let far_off = |list: &str| list.replacen("#EXTINF:", "#EXTINF:1e300", 1);
    let endless = |list: &str| list.replacen("#EXTINF:", &format!("#EXTINF:{}", "9".repeat(400)), 1).replacen("#EXTINF:2", &format!("#EXTINF:{}", "9".repeat(30)), 1);
    let started_late = |list: &str| {
        let at = list.find("#EXTINF").unwrap();
        let second = at + 1 + list[at + 1..].find("#EXTINF").unwrap();
        format!("{}{}", &list[..at], &list[second..])
    };
    type Edit<'a> = &'a dyn Fn(&str) -> String;
    let edits: [(&str, Edit); 7] = [("endless", &endless), ("a segment left out", &left_out), ("rounded", &rounded), ("untimed", &untimed), ("nonsense", &nonsense), ("far off", &far_off), ("started late", &started_late)];
    for (what, edit) in edits {
        let files = relisted(edit);
        let cdn = Cdn::new(files.clone());
        let l = loader(&cdn);
        for ms in [31_000, 11_000] {
            let mut through = files.clone();
            let list = String::from_utf8(through["list.m3u8"].clone()).unwrap();
            through.insert("list.m3u8".into(), format!("{list}\n#EXT-X-DISCONTINUITY\n").into_bytes());
            assert!(heard(&l, ms, RATE * 4) == heard(&loader(&Cdn::new(through)), ms, RATE * 4), "{what}, at {ms} ms");
        }
    }
}

/// A song entered part way is not kept as the song's copy, however far it plays; one read from its start
/// is, a near seek and all.
#[test]
fn only_a_whole_hls_song_is_kept() {
    if !ffmpeg() {
        return;
    }
    let dir = nori_testdir::TempDir::new("entered-kept");
    let store = Store::open(&*dir, 1 << 30).unwrap();
    for (ms, kept) in [(30_000, false), (3_000, true)] {
        let cdn = Cdn::new(rising().clone());
        if !kept {
            cdn.only_near(ms);
        }
        let key = format!("song-{ms}:raw");
        let l = Loader::start(resolving(cdn.clone()), "hls:song".into(), nori_player::transport::load_control(256), Some(SECS * 1000), store.writer(&key));
        heard(&l, ms, usize::MAX);
        let until = Instant::now() + nori_testdir::STUCK;
        while l.fetching() {
            assert!(Instant::now() < until, "the song's end came");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(l.complete(), kept, "at {ms} ms");
        assert_eq!(l.length().is_some(), kept, "at {ms} ms");
        drop(l);
        let copy = store.peek(&key).map(|p| std::fs::read(p).unwrap());
        let whole = kept.then(|| (0..).map_while(|k| cdn.files.lock().get(&format!("s{k}.m4s")).cloned()).fold(rising()["init.mp4"].clone(), |all, s| [all, s].concat()));
        assert!(copy == whole, "at {ms} ms");
    }
}

/// Song a as a playlist, b as a file.
struct Both(Arc<Cdn>, Arc<Vec<u8>>);

impl ByteSource for Both {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        assert!(from < nori_engine::source::APART);
        let mut b = Cursor::new(self.1.to_vec());
        b.set_position(from);
        Ok(Body { start: from, len: Some(self.1.len() as u64), reader: Box::new(b) })
    }

    fn open_plain(&self, url: &str, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.0.open_plain(url, from, cancel)
    }
}

/// The engine goes far into an HLS song: its place is the one asked for, the rest of it is heard, and the
/// next song follows at its end.
#[test]
fn an_hls_song_gone_far_into_plays_to_its_end() {
    let Some([_, b, _]) = crate::estimated::songs() else { return };
    let a_secs = crate::estimated::A_SECS as i64;
    // At b's sample rate, which the tone is counted in.
    let cdn = Cdn::new(playlist(&format!("sine=frequency=440:sample_rate=48000:duration={a_secs}")));
    let rig = Rig::new(resolving(Arc::new(Both(cdn.clone(), b.clone()))), true, Virtual::default());
    let mut before = 0.0;
    let to = a_secs * 1000 - 10_000;
    let heard = rig.play_a_then(0, || {
        assert!(rig.time.until(Duration::from_secs(20), || rig.card.secs() >= 3.0), "a plays");
        rig.engine.go_to(0, to);
        before = rig.card.secs();
        assert!(rig.time.until(Duration::from_secs(5), || rig.card.secs() >= before + 2.0), "a plays on");
        let s = rig.engine.status();
        assert!((to..to + 2_100).contains(&s.position_ms), "at {} ms, two seconds after {to}", s.position_ms);
    });
    assert!((9.5..=10.5).contains(&(heard - before)), "the last ten seconds of a: {heard} s, {before} before");
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })));
}

/// Times are rounded in many playlists: the place is entered all the same, where the song counts it.
#[test]
fn rounded_playlists_are_entered() {
    if !ffmpeg() {
        return;
    }
    let through: Vec<_> = [30_000, 45_678, 57_990].map(|ms| (ms, read_through(rising(), ms))).into();
    for (what, digits) in [("rounded", 3), ("rounded", 2), ("rounded", 1), ("rounded", 0), ("cut", 3), ("cut", 2)] {
        let one = 10f64.powi(digits);
        let edit = |l: &str| match l.strip_prefix("#EXTINF:").and_then(|l| l.strip_suffix(',')) {
            Some(s) => {
                let s = s.parse::<f64>().unwrap() * one;
                format!("#EXTINF:{:.*},", digits as usize, if what == "cut" { s.floor() } else { s.round() } / one)
            }
            None => l.to_string(),
        };
        let cdn = Cdn::new(relisted(|list| list.lines().map(edit).collect::<Vec<_>>().join("\n")));
        for (ms, whole) in &through {
            cdn.segments();
            assert!(heard(&loader(&cdn), *ms, usize::MAX) == *whole, "{what} to {digits}, at {ms} ms");
        }
        cdn.only_near(45_000);
        assert!(heard(&loader(&cdn), 45_678, usize::MAX) == through[1].1, "{what} to {digits}: entered");
    }
}

/// Every codec an MP4 fragment carries here, and an encoder delay cut by an edit list.
#[test]
fn every_codec_is_entered_as_it_is_read_through() {
    if !ffmpeg() {
        return;
    }
    let sound = format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=48000:d={SECS}");
    let codecs: [&[&str]; 6] = [
        &["-c:a", "aac", "-aac_pns", "0"],
        &["-c:a", "aac_at", "-profile:a", "4", "-b:a", "64k"],
        &["-c:a", "aac_at", "-profile:a", "28", "-b:a", "32k"],
        &["-c:a", "libopus", "-b:a", "96k"],
        &["-c:a", "flac", "-sample_fmt", "s16"],
        &["-c:a", "alac"],
    ];
    crate::common::par_each(&codecs, |codec| {
        // Apple's encoder is a Mac's.
        let Some(files) = playlist_as(&sound, codec, SEGMENT) else { return assert_eq!(codec[1], "aac_at") };
        let mut delayed = files.clone();
        let init = delayed.get_mut("init.mp4").unwrap();
        let elst = init.windows(4).position(|w| w == b"elst").unwrap();
        init[elst + 16..elst + 20].copy_from_slice(&1024u32.to_be_bytes());
        for (what, files) in [("as made", &files), ("1024 cut", &delayed)] {
            for ms in [30_000, 41_007, 12_345] {
                let whole = read_through(files, ms);
                let cdn = Cdn::new(files.clone());
                cdn.only_near(ms);
                assert!(!whole.1.is_empty() && heard(&loader(&cdn), ms, usize::MAX) == whole, "{codec:?} {what} at {ms} ms");
            }
        }
    });
}

/// What `loader` gives from `ms` on until it ends or fails, the failure, and whether the song is to be
/// opened again.
fn ends(l: &Arc<Loader>, ms: i64) -> (Vec<i16>, Option<String>, bool) {
    let mut d = Demuxed::load(l.clone(), std::thread::current(), Some("m4a"), ms, Some(SECS * 1000), false, Encoding::Pcm16, Platform::default());
    let mut out = Vec::new();
    let until = Instant::now() + nori_testdir::STUCK;
    loop {
        while !d.ready() {
            if l.moved() {
                return (out, None, true);
            }
            assert!(Instant::now() < until, "never ready");
            std::thread::park_timeout(Duration::from_millis(5));
        }
        if !d.fill() {
            return (out, d.error().map(|e| format!("{e:?}")), l.moved());
        }
        out.extend(d.buffer().as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)));
    }
}

/// A segment refused once, where the place is or later, is asked at the playlist served anew, at other
/// addresses too; one refused for good fails the song as when it is read through.
#[test]
fn a_refused_segment_is_asked_at_the_new_playlist() {
    if !ffmpeg() {
        return;
    }
    let ms = 40_300;
    let whole = read_through(rising(), ms).1;
    let renamed: Files = rising().iter().map(|(n, b)| (n.replace("s", "s0"), b.clone())).map(|(n, b)| if n.ends_with(".m3u8") || n.starts_with("lis") { ("list.m3u8".into(), String::from_utf8(b).unwrap().replace("\ns", "\ns0").into_bytes()) } else { (n.replace(".m4s0", ".m4s"), b) }).collect();
    assert!(renamed.contains_key("s020.m4s") && renamed.contains_key("init.mp4"), "{:?}", renamed.keys());
    for status in [403, 404, 410, 0] {
        for name in ["s20.m4s", "s21.m4s", "s22.m4s", "s29.m4s"] {
            for then in [None, Some(renamed.clone())] {
                let cdn = Cdn::new(rising().clone());
                *cdn.refuses.lock() = Some((name.into(), status, 1));
                *cdn.then.lock() = then;
                cdn.only_near(ms);
                let (got, failed, moved) = ends(&loader(&cdn), ms);
                assert!(!moved && failed.is_none() && got == whole, "{name} {status}: {failed:?}, {} of {}", got.len(), whole.len());
            }
            let fails = |files: Files| {
                let cdn = Cdn::new(files);
                *cdn.refuses.lock() = Some((name.into(), status, u32::MAX));
                ends(&loader(&cdn), ms)
            };
            let untimed = relisted(|l| format!("{l}\n#EXT-X-DISCONTINUITY\n"));
            let (now, before) = (fails(rising().clone()), fails(untimed));
            assert_eq!((now.0.len(), &now.1, now.2), (before.0.len(), &before.1, before.2), "{name} {status} for good");
        }
    }
}

/// The playlist served after a refusal cuts the song elsewhere, or is none: its segments are never taken
/// for the ones before, the song is opened again.
#[test]
fn another_playlist_is_never_read_on_as_the_one_before() {
    if !ffmpeg() {
        return;
    }
    let sound = format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=44100:d={SECS}");
    let longer = playlist_as(&sound, &["-c:a", "aac", "-aac_pns", "0", "-b:a", "96k"], 3).unwrap();
    let mut none = rising().clone();
    none.insert("list.m3u8".into(), b"not a playlist".to_vec());
    let whole = read_through(rising(), 40_300).1;
    for (what, then) in [("longer segments", longer), ("no playlist", none)] {
        for name in ["s22.m4s", "s25.m4s"] {
            let cdn = Cdn::new(rising().clone());
            *cdn.refuses.lock() = Some((name.into(), 403, 1));
            *cdn.then.lock() = Some(then.clone());
            cdn.only_near(40_300);
            let (got, failed, moved) = ends(&loader(&cdn), 40_300);
            assert!(whole.starts_with(&got) && got.len() < whole.len(), "{what}, {name}: wrong sound after {} samples", got.len());
            assert!(moved, "{what}, {name}: {failed:?}");
        }
    }
}

/// Seeks in quick succession, back to before the segment entered, and into the last one, then on over the
/// song's end: gapless, crossfaded, mixed, or into the song again, the card hears what it does when the
/// song is read through.
#[test]
fn an_entered_song_ends_as_one_read_through() {
    use nori_core::settings::AutoMixMode;
    // Long enough to be mixed into.
    let Some(b) = crate::common::ffmpeg_cached("opus", &[], None, &["-f", "lavfi", "-i", "sine=frequency=660:sample_rate=48000:duration=40", "-ac", "2", "-c:a", "libopus"]) else { return };
    let b = Arc::new(b);
    let secs = crate::estimated::A_SECS as i64;
    let entered = playlist(&format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=48000:d={secs}"));
    let mut through = entered.clone();
    through.get_mut("list.m3u8").unwrap().extend_from_slice(b"\n#EXT-X-DISCONTINUITY\n");
    let mut kinds: Vec<Vec<f32>> = Vec::new();
    for (what, crossfade, mix, again) in [("gapless", 0, false, false), ("crossfade", 4, false, false), ("AutoMix", 0, true, false), ("repeat one", 0, false, true)] {
        let ends = [&entered, &through].map(|files| {
            let clock = Virtual::default();
            let cdn = Arc::new(Cdn { pace: Some((clock.clone(), 20_000)), ..Arc::into_inner(Cdn::new(files.clone())).unwrap() });
            let prefs = |p: &mut nori_core::settings::StoredPrefs| {
                p.crossfade_sec = crossfade;
                p.crossfade_keep_albums = false;
                p.auto_mix = if mix { AutoMixMode::Smooth } else { AutoMixMode::Off };
            };
            let rig = Rig::with(resolving(Arc::new(Both(cdn.clone(), b.clone()))), true, clock, prefs, |core| {
                core.session.register(vec![nori_core::Song { id: "b".into(), title: "b".into(), duration: 40, suffix: "opus".into(), ..Default::default() }]);
                if again {
                    core.session.repeat(nori_player::playlist::REPEAT_ONE);
                }
            });
            rig.engine.play_at(0, 0);
            assert!(rig.time.until(Duration::from_secs(20), || rig.card.secs() >= 2.0), "{what}: a plays");
            for ms in [45_000, 36_000, 50_300] {
                rig.engine.go_to(0, ms);
            }
            for ms in [36_000, 41_000, secs * 1000 - 6_500, secs * 1000 - 7_000] {
                let before = rig.card.secs();
                assert!(rig.time.until(Duration::from_secs(60), || rig.card.secs() >= before + 0.7), "{what}: plays on before {ms}");
                rig.engine.go_to(0, ms);
            }
            let from = rig.card.secs();
            assert!(rig.time.until(Duration::from_secs(60), || rig.card.secs() >= from + 10.0), "{what}: over the end");
            assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })), "{what}");
            assert_eq!(rig.engine.status().underruns, 0, "{what}");
            // 30 s in lies before every place, and past what the start loads.
            assert_eq!(cdn.segments().contains(&15), std::ptr::eq(files, &through), "{what}");
            let heard = rig.card.heard.lock();
            let quiet = heard.iter().skip((from * 96_000.0) as usize).position(|s| s.abs() > 0.05).unwrap();
            // From the last seek on, its fade in passed.
            heard[(from * 96_000.0) as usize + quiet..][..9 * 96_000].to_vec()
        });
        let far = (0..2_000).step_by(2).map(|k| ends[0][96_000 + k..][..8 * 96_000 - 2_000].iter().zip(&ends[1][96_000..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)).fold(f32::MAX, f32::min);
        assert!(far < 0.01, "{what}: {far} apart");
        // The four endings are four.
        assert!(kinds.iter().all(|k| k.iter().zip(&ends[0]).any(|(a, b)| (a - b).abs() > 0.1)), "{what}");
        let [end, _] = ends;
        kinds.push(end);
    }
}

/// A byte of a segment's own never leaves for a server or a cache: an address that is no provider's any
/// more, or serves a file now, opens the song again.
#[test]
fn a_byte_of_a_segments_own_is_asked_of_nobody() {
    use nori_engine::source::APART;
    struct No(Option<&'static str>);
    impl nori_core::providers::ResolveStream for No {
        fn resolve(&self, _: &str) -> Option<nori_core::client::NetResult<String>> {
            self.0.map(|url| Ok(url.into()))
        }

        fn refused(&self, _: &str) -> bool {
            false
        }
    }
    struct File;
    impl ByteSource for File {
        fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
            assert_eq!(from, 0);
            Ok(Body { start: 0, len: Some(9), reader: Box::new(Cursor::new(b"some file".to_vec())) })
        }
    }
    for url in [None, Some("https://cdn/a.mp4"), Some("https://cdn/a.m3u8")] {
        let resolving = nori_engine::core::Resolving::new(Arc::new(File), Arc::new(No(url)));
        for from in [APART, 7 * APART, 7 * APART + 5] {
            assert!(matches!(resolving.open("hls:song", from), Err(OpenError::Moved)), "{url:?}");
        }
    }
}

/// The same as the listener hears it: the song goes on from its place, to its end and into the next one.
#[test]
fn a_song_cut_anew_while_entered_plays_on() {
    let Some([_, b, _]) = crate::estimated::songs() else { return };
    let a_secs = crate::estimated::A_SECS as i64;
    let tone = format!("sine=frequency=440:sample_rate=48000:duration={a_secs}");
    let clock = Virtual::default();
    let cdn = Cdn { pace: Some((clock.clone(), 20_000)), ..Arc::into_inner(Cdn::new(playlist(&tone))).unwrap() };
    *cdn.refuses.lock() = Some(("s27.m4s".into(), 403, 1));
    *cdn.then.lock() = Some(playlist_as(&tone, &["-c:a", "aac", "-b:a", "96k"], 3).unwrap());
    let cdn = Arc::new(cdn);
    let rig = Rig::new(resolving(Arc::new(Both(cdn.clone(), b.clone()))), true, clock);
    let heard = rig.play_a_then(0, || {
        assert!(rig.time.until(Duration::from_secs(60), || rig.card.secs() >= 1.0), "a plays");
        rig.engine.go_to(0, 45_000);
    });
    assert!(cdn.then.lock().is_none(), "cut anew");
    // The card counts from its opening, anew when the song is opened again.
    assert!((14.5..=15.5).contains(&heard), "the last 15 seconds of a: {heard} s");
}

/// [`rising`] as one MP4 of 2 s fragments behind an index of them, as YouTube's AAC is.
fn listed() -> &'static [u8] {
    static MADE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    MADE.get_or_init(|| {
        let dir = nori_testdir::TempDir::new("entered-sidx");
        let sound = format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=44100:d={SECS}");
        let args = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &sound, "-ac", "2", "-c:a", "aac", "-aac_pns", "0", "-b:a", "96k"];
        let mp4 = ["-movflags", "+dash+global_sidx", "-frag_duration", "2000000", "a.mp4"];
        assert!(std::process::Command::new("ffmpeg").current_dir(&*dir).args(args).args(mp4).status().is_ok_and(|s| s.success()), "ffmpeg made the song");
        let song = std::fs::read(dir.join("a.mp4")).unwrap();
        assert!(places(&song, b"moof").len() > 20 && places(&song, b"sidx").len() == 1);
        song
    })
}

/// Where the top boxes of `kind` start in `song`.
fn places(song: &[u8], kind: &[u8; 4]) -> Vec<usize> {
    let (mut at, mut found) = (0, Vec::new());
    while at + 8 <= song.len() {
        if &song[at + 4..at + 8] == kind {
            found.push(at);
        }
        at += u32::from_be_bytes(song[at..at + 4].try_into().unwrap()) as usize;
    }
    found
}

/// [`listed`] with its index passed over: the song is walked from its start.
fn unlisted() -> Vec<u8> {
    let mut song = listed().to_vec();
    let at = places(&song, b"sidx")[0];
    song[at + 4..at + 8].copy_from_slice(b"free");
    song
}

/// A song's bytes that note which were read.
struct Noted {
    song: Cursor<Vec<u8>>,
    read: Arc<Mutex<Vec<std::ops::Range<u64>>>>,
}

impl Read for Noted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let at = self.song.position();
        let n = self.song.read(buf)?;
        self.read.lock().push(at..at + n as u64);
        Ok(n)
    }
}

impl Seek for Noted {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.song.seek(to)
    }
}

impl MediaSource for Noted {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.song.get_ref().len() as u64)
    }
}

/// `song` opened at `ms`: its first sample's time and at most `most` samples, or why not; and the bytes read
/// to open it.
#[allow(clippy::type_complexity)]
fn opened(song: Vec<u8>, ms: i64, most: usize) -> (Result<(i64, Vec<i16>), String>, Vec<std::ops::Range<u64>>) {
    let read = Arc::new(Mutex::new(Vec::new()));
    let source = Noted { song: Cursor::new(song), read: read.clone() };
    let mut d = match Demuxed::open(Box::new(source), Some("m4a"), ms, Some(SECS * 1000), Encoding::Pcm16, Platform::default()) {
        Ok(d) => d,
        Err(e) => return (Err(e), Vec::new()),
    };
    let to_open = read.lock().clone();
    let (mut at, mut out) = (-1, Vec::new());
    while out.len() < most && d.fill() {
        if at < 0 {
            at = d.at_us();
        }
        out.extend(d.buffer().as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)));
    }
    out.truncate(most);
    (Ok((at, out)), to_open)
}

/// A place far into an MP4 with an index is opened by its start and the fragment there, and heard sample
/// for sample and stamped as when every fragment before it is walked.
#[test]
fn an_indexed_mp4_is_entered_where_it_is_wanted() {
    if !ffmpeg() {
        return;
    }
    let first = places(listed(), b"moof");
    for ms in [30_000, 30_001, 32_199, 32_250, 45_678, 12_345, SECS * 1000 - 20, SECS * 1000 + 5_000, 2_100, 300, 1] {
        let (whole, walked) = opened(unlisted(), ms, usize::MAX);
        let (heard, read) = opened(listed().to_vec(), ms, usize::MAX);
        assert!(heard == whole, "at {ms} ms");
        if ms > 10_000 {
            // The third fragment on is not touched before the one 2.3 s ahead of the place at the earliest.
            let near = first[((ms.min(SECS * 1000) - 2_300) / 2_100) as usize] as u64;
            let between = |read: &[std::ops::Range<u64>]| read.iter().any(|r| r.end > first[2] as u64 && r.start < near);
            assert!(!between(&read), "at {ms} ms read {read:?}, the place at {near}");
            assert!(between(&walked), "at {ms} ms");
        }
    }
    // The same index with 32-bit numbers, eight bytes shorter.
    let (mut short, at) = (listed().to_vec(), places(listed(), b"sidx")[0]);
    let size = u32::from_be_bytes(short[at..at + 4].try_into().unwrap()) - 8;
    short[at..at + 4].copy_from_slice(&size.to_be_bytes());
    short[at + 8] = 0;
    short.drain(at + 20..at + 28);
    let (heard, read) = opened(short, 30_000, usize::MAX);
    assert!(heard == opened(unlisted(), 30_000, usize::MAX).0);
    assert!(read.iter().any(|r| r.start > first[10] as u64) && !read.iter().any(|r| r.end > first[2] as u64 && r.start < first[10] as u64), "{read:?}");
}

/// A song at one address, each request's first byte kept; a body holds only so much, as on a slow link, or
/// drops once.
struct Server {
    song: Vec<u8>,
    asked: Mutex<Vec<u64>>,
    /// Bytes sent from the song's start before nothing more comes.
    first: u64,
    /// A body from the middle on drops once after so many bytes.
    breaks: Mutex<Option<u64>>,
}

/// Nothing more comes, until the request is called off.
struct Quiet(Arc<Signal>);

impl Read for Quiet {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        self.0.reach(1);
        Err(std::io::ErrorKind::ConnectionReset.into())
    }
}

impl ByteSource for Server {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        unreachable!("asked for with its cancel")
    }

    fn open_cancellable(&self, _: &str, _: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.asked.lock().push(from);
        let rest = Cursor::new(self.song[from as usize..].to_vec());
        let reader: Box<dyn Read + Send> = if from < self.first {
            let off = Arc::new(Signal::default());
            let o = off.clone();
            cancel.on_cancel(move || o.bump());
            Box::new(rest.take(self.first - from).chain(Quiet(off)))
        } else {
            match self.breaks.lock().take() {
                Some(after) => Box::new(rest.take(after).chain(Reset)),
                None => Box::new(rest),
            }
        };
        Ok(Body { start: from, len: Some(self.song.len() as u64), reader })
    }
}

/// Over the network the place takes two requests, or one more when the connection drops there.
#[test]
fn an_indexed_mp4_takes_two_requests_to_enter() {
    if !ffmpeg() {
        return;
    }
    let (whole, _) = opened(unlisted(), 40_300, usize::MAX);
    let whole = whole.unwrap();
    for breaks in [None, Some(0), Some(10), Some(500), Some(9_000), Some(60_000)] {
        let server = Arc::new(Server { song: listed().to_vec(), asked: Mutex::default(), first: 30_000, breaks: Mutex::new(breaks) });
        let l = Loader::start(server.clone(), "song".into(), nori_player::transport::load_control(256), Some(SECS * 1000), None);
        assert!(heard(&l, 40_300, usize::MAX) == whole, "dropped after {breaks:?}");
        assert!(server.breaks.lock().is_none());
        let asked = server.asked.lock();
        assert_eq!(asked.len(), 2 + breaks.is_some() as usize, "{asked:?}");
    }
}

/// An index that is broken, says something else than the fragments, or isn't the only one, and a broken
/// fragment, never crash; a fragment is only entered at its own time, so the sound stays the song's.
#[test]
fn an_mp4s_wrong_index_never_changes_the_sound() {
    if !ffmpeg() {
        return;
    }
    let song = listed();
    let (sidx, moofs) = (places(song, b"sidx")[0], places(song, b"moof"));
    let most = RATE / 5;
    let (whole, _) = opened(unlisted(), 30_000, most);
    let changed = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut song = song.to_vec();
        edit(&mut song);
        opened(song, 30_000, most).0
    };
    for at in sidx + 8..moofs[0] {
        for bits in [0x01, 0x80, 0xff] {
            let heard = changed(&|s| s[at] ^= bits);
            // The scale it is in and its version are read by the walk as well.
            let read_anyway = (sidx + 8..sidx + 20).contains(&at) || (sidx + 36..sidx + 40).contains(&at);
            assert!(heard == whole || read_anyway, "byte {} of the index by {bits:x}: {:?}", at - sidx, heard.map(|h| h.0));
        }
    }
    let index = song[sidx..moofs[0]].to_vec();
    assert!(changed(&|s| drop(s.splice(sidx..sidx, index.clone()))) == whole, "two indexes");
    assert!(changed(&|s| drop(s.splice(moofs[0]..moofs[0], *b"\0\0\0\x08free"))) == whole, "something between");
    assert!(changed(&|s| s.truncate(moofs[10])).is_ok(), "ends before the place");
    let near = moofs.iter().rposition(|&m| opened(song.to_vec(), 30_000, 1).1.iter().any(|r| r.start == m as u64)).unwrap();
    for at in moofs[near]..moofs[near] + 160 {
        for bits in [0x01, 0x80, 0xff] {
            let _ = changed(&|s| s[at] ^= bits);
        }
    }
}

/// How a muxer lays out a song behind its index.
#[derive(Debug, Clone, Default)]
struct Layout {
    /// 32-bit numbers in the index and the fragments' times.
    short: bool,
    /// Boxes before the index, each segment and the end.
    before: Vec<u8>,
    each: Vec<u8>,
    after: Vec<u8>,
    /// Fragments to an index entry.
    to_one: usize,
    /// Ticks the fragments' times and the index start at.
    from: u64,
    /// The fragments leave it unsaid that their bytes count from themselves.
    unsaid: bool,
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

/// `song` laid out anew, behind an index of its fragments.
fn laid_out(song: &[u8], l: &Layout) -> Vec<u8> {
    let (sidx, moofs) = (places(song, b"sidx")[0], places(song, b"moof"));
    let ends = moofs[1..].iter().copied().chain([places(song, b"mfra").first().copied().unwrap_or(song.len())]);
    let lasts: Vec<u32> = (0..moofs.len()).map(|k| u32::from_be_bytes(song[sidx + 40 + k * 12 + 4..][..4].try_into().unwrap())).collect();
    let fragments: Vec<Vec<u8>> = moofs.iter().zip(ends).map(|(&at, end)| {
        let mut f = song[at..end].to_vec();
        let tfhd = f.windows(4).position(|w| w == b"tfhd").unwrap();
        if l.unsaid {
            f[tfhd + 5] &= !0x02;
        }
        let tfdt = f.windows(4).position(|w| w == b"tfdt").unwrap();
        assert_eq!(f[tfdt + 4], 1);
        let ticks = u64::from_be_bytes(f[tfdt + 8..tfdt + 16].try_into().unwrap()) + l.from;
        if l.short {
            // The four bytes left over stay at its end.
            f[tfdt + 4] = 0;
            f[tfdt + 8..tfdt + 12].copy_from_slice(&(ticks as u32).to_be_bytes());
        } else {
            f[tfdt + 8..tfdt + 16].copy_from_slice(&ticks.to_be_bytes());
        }
        [&l.each[..], &f].concat()
    }).collect();
    let entries: Vec<u8> = fragments.chunks(l.to_one.max(1)).zip(lasts.chunks(l.to_one.max(1))).flat_map(|(f, d)| {
        let size: usize = f.iter().map(Vec::len).sum();
        [(size as u32).to_be_bytes(), d.iter().sum::<u32>().to_be_bytes(), 0x9000_0000u32.to_be_bytes()].concat()
    }).collect();
    let mut index = song[sidx + 8..sidx + 20].to_vec();
    index[0] = !l.short as u8;
    index.extend(if l.short { [(l.from as u32).to_be_bytes(), [0; 4]].concat() } else { [l.from.to_be_bytes(), [0; 8]].concat() });
    index.extend([[0, 0], ((entries.len() / 12) as u16).to_be_bytes()].concat());
    index.extend(entries);
    [&song[..sidx], &l.before, &boxed(b"sidx", &index), &fragments.concat(), &l.after].concat()
}

/// The layouts of YouTube, shaka's packager, MP4Box and ffmpeg, and turns of them: each is entered, and
/// sounds as when its fragments are walked.
#[test]
fn every_muxers_index_is_entered() {
    if !ffmpeg() {
        return;
    }
    let styp = boxed(b"styp", b"msdh\0\0\0\0msdhmsix");
    let layouts = [
        ("YouTube", Layout::default()),
        ("YouTube, 32-bit", Layout { short: true, ..Default::default() }),
        ("MP4Box", Layout { before: boxed(b"free", b"IsoMedia File Produced with GPAC"), to_one: 3, ..Default::default() }),
        ("MP4Box, a type to each segment", Layout { each: styp.clone(), to_one: 2, ..Default::default() }),
        ("an event to each segment", Layout { each: [&styp[..], &boxed(b"emsg", &[0; 40]), &boxed(b"prft", &[0; 24])].concat(), ..Default::default() }),
        ("a table at the end", Layout { after: boxed(b"mfra", &boxed(b"mfro", &[0; 8])), ..Default::default() }),
        ("cut from a longer one", Layout { from: 5_000_000_000, ..Default::default() }),
        ("an encoder delay in", Layout { from: 1024, short: true, ..Default::default() }),
        ("bytes counted unsaid", Layout { unsaid: true, ..Default::default() }),
    ];
    crate::common::par_each(&layouts, |(what, layout)| {
        let song = laid_out(listed(), layout);
        let (sidx, moofs) = (places(&song, b"sidx")[0], places(&song, b"moof"));
        let mut walked = song.clone();
        walked[sidx + 4..sidx + 8].copy_from_slice(b"free");
        for ms in [30_000, 45_678, SECS * 1000 - 20, SECS * 1000 + 5_000, 2_100] {
            let (whole, _) = opened(walked.clone(), ms, usize::MAX);
            let (heard, read) = opened(song.clone(), ms, usize::MAX);
            assert!(heard == whole, "{what}, at {ms} ms");
            assert!(whole.is_ok_and(|w| ms > SECS * 1000 || !w.1.is_empty()), "{what}");
            let between = moofs[3] as u64..moofs[9] as u64;
            assert!(ms < 30_000 || !read.iter().any(|r| r.end > between.start && r.start < between.end), "{what}, at {ms} ms: {read:?}");
        }
    });
}

/// Every codec behind ffmpeg's index, and the layouts of ffmpeg that aren't entered.
#[test]
fn every_codec_behind_an_index_is_entered_as_it_is_walked() {
    if !ffmpeg() {
        return;
    }
    let sound = format!("aevalsrc=0.4*sin(2*PI*(300+20*t)*t):s=48000:d={SECS}");
    let codecs: [&[&str]; 6] = [
        &["aac", "-aac_pns", "0"],
        &["aac_at", "-profile:a", "4", "-b:a", "64k"],
        &["aac_at", "-profile:a", "28", "-b:a", "32k"],
        &["libopus", "-b:a", "96k"],
        &["flac", "-sample_fmt", "s16"],
        &["alac"],
    ];
    crate::common::par_each(&codecs, |codec| {
        let dir = nori_testdir::TempDir::new("entered-codec");
        let made = |flags: &str| {
            let args = ["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &sound, "-ac", "2", "-strict", "-2", "-c:a"];
            let mp4 = ["-movflags", flags, "-frag_duration", "2000000", "a.mp4"];
            let ok = std::process::Command::new("ffmpeg").current_dir(&*dir).args(args).args(*codec).args(mp4).status().is_ok_and(|s| s.success());
            ok.then(|| std::fs::read(dir.join("a.mp4")).unwrap())
        };
        // Apple's encoder is a Mac's.
        let Some(song) = made("+dash+global_sidx") else { return assert_eq!(codec[0], "aac_at") };
        for flags in ["+dash+global_sidx", "+dash", "+empty_moov+default_base_moof", "+frag_keyframe+empty_moov", "+delay_moov+default_base_moof+global_sidx"] {
            let song = made(flags).unwrap();
            let mut walked = song.clone();
            for at in places(&song, b"sidx") {
                walked[at + 4..at + 8].copy_from_slice(b"free");
            }
            for ms in [30_000, 41_007, 12_345] {
                let (whole, _) = opened(walked.clone(), ms, usize::MAX);
                assert!(whole.as_ref().is_ok_and(|w| !w.1.is_empty()), "{codec:?} {flags} at {ms} ms: {:?}", whole.err());
                assert!(opened(song.clone(), ms, usize::MAX).0 == whole, "{codec:?} {flags} at {ms} ms");
            }
        }
        let first = places(&song, b"moof");
        let read = opened(song, 41_007, 1).1;
        assert!(!read.iter().any(|r| r.end > first[4] as u64 && r.start < first[10] as u64), "{codec:?}: {read:?}");
    });
}

/// An encoder delay said by iTunes' tag is cut where the place is entered as where it is walked to.
#[test]
fn an_indexed_mp4s_encoder_delay_is_cut() {
    if !ffmpeg() {
        return;
    }
    let plain = listed();
    let text = [&[0; 8][..], b" 00000000 00000840 000001CA 0000000000059E36"].concat();
    let tag = boxed(b"----", &[boxed(b"mean", b"\0\0\0\0com.apple.iTunes"), boxed(b"name", b"\0\0\0\0iTunSMPB"), boxed(b"data", &text)].concat());
    let udta = boxed(b"udta", &boxed(b"meta", &[vec![0; 4], boxed(b"ilst", &tag)].concat()));
    let moov = places(plain, b"moov")[0];
    let size = u32::from_be_bytes(plain[moov..moov + 4].try_into().unwrap());
    let mut song = plain.to_vec();
    // Only the first of its kind is read.
    let own = song.windows(4).position(|w| w == b"udta").unwrap();
    song[own..own + 4].copy_from_slice(b"free");
    song[moov..moov + 4].copy_from_slice(&(size + udta.len() as u32).to_be_bytes());
    let end = moov + size as usize;
    song.splice(end..end, udta);
    let mut walked = song.clone();
    let at = places(&song, b"sidx")[0];
    walked[at + 4..at + 8].copy_from_slice(b"free");
    for ms in [30_000, 41_007, SECS * 1000 - 100, SECS * 1000 + 5_000] {
        let (whole, _) = opened(walked.clone(), ms, usize::MAX);
        let (heard, read) = opened(song.clone(), ms, usize::MAX);
        assert!(heard == whole && whole.is_ok(), "at {ms} ms");
        let first = places(&song, b"moof");
        assert!(!read.iter().any(|r| r.end > first[4] as u64 && r.start < first[10] as u64), "at {ms} ms");
        assert!(ms > SECS * 1000 || heard != opened(plain.to_vec(), ms, usize::MAX).0, "the delay is cut at {ms} ms");
    }
}
