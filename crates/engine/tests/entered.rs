//! Fragmented AAC songs opened far in: a provider's HLS playlist asks for its header and the segments from
//! the time on, and what is heard is what reading the song up to there would give, sample for sample.
//! Needs ffmpeg; passes trivially without it.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::Duration;

use nori_engine::demux::Demuxed;
use nori_engine::{Body, ByteSource, Cancel, Event, Loader, OpenError, Store};
use nori_player::decode::Platform;
use nori_player::pcm::Encoding;
use nori_player::pipeline::Reading;
use nori_time::Instant;
use parking_lot::Mutex;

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
    let dir = nori_testdir::TempDir::new("entered-hls");
    // No noise substitution: its random samples would depend on where decoding began.
    let args = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", sound, "-ac", "2", "-c:a", "aac", "-aac_pns", "0", "-b:a", "96k"];
    let hls = ["-f", "hls", "-hls_time", "2", "-hls_segment_type", "fmp4", "-hls_playlist_type", "vod", "-hls_segment_filename", "s%d.m4s", "list.m3u8"];
    assert!(std::process::Command::new("ffmpeg").current_dir(&*dir).args(args).args(hls).status().is_ok_and(|s| s.success()), "ffmpeg made the playlist");
    std::fs::read_dir(&*dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), std::fs::read(f.path()).unwrap())).collect()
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
    files: Files,
    asked: Mutex<Vec<String>>,
    holds: Mutex<std::ops::Range<i64>>,
    breaks: Mutex<Option<(String, u64)>>,
}

struct Reset;

impl Read for Reset {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::ConnectionReset.into())
    }
}

impl ByteSource for Cdn {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        unreachable!("a playlist and its segments are asked for outside the cache")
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
        let body = Cursor::new(self.files.get(name).ok_or(OpenError::Status(404))?.clone());
        let broken = self.breaks.lock().take_if(|(n, _)| n == name);
        let reader: Box<dyn Read + Send> = match broken {
            Some((_, after)) => Box::new(body.take(after).chain(Reset)),
            None => Box::new(body),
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
        Arc::new(Cdn { files, asked: Mutex::default(), holds: Mutex::new(0..0), breaks: Mutex::default() })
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
    Loader::start(resolving(cdn.clone()), "hls:song".into(), nori_player::transport::load_control(256), Some(SECS * 1000), None)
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
    let nonsense = |list: &str| list.replacen("#EXTINF:", "#EXTINF:-", 1);
    let far_off = |list: &str| list.replacen("#EXTINF:", "#EXTINF:1e300", 1);
    let started_late = |list: &str| {
        let at = list.find("#EXTINF").unwrap();
        let second = at + 1 + list[at + 1..].find("#EXTINF").unwrap();
        format!("{}{}", &list[..at], &list[second..])
    };
    type Edit<'a> = &'a dyn Fn(&str) -> String;
    let edits: [(&str, Edit); 5] = [("rounded", &rounded), ("untimed", &untimed), ("nonsense", &nonsense), ("far off", &far_off), ("started late", &started_late)];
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
        let whole = kept.then(|| (0..).map_while(|k| cdn.files.get(&format!("s{k}.m4s"))).fold(cdn.files["init.mp4"].clone(), |all, s| [all, s.clone()].concat()));
        assert!(copy == whole, "at {ms} ms");
    }
}

/// The engine goes far into an HLS song: its place is the one asked for, the rest of it is heard, and the
/// next song follows at its end.
#[test]
fn an_hls_song_gone_far_into_plays_to_its_end() {
    let Some([_, b, _]) = crate::estimated::songs() else { return };
    struct Both(Arc<Cdn>, Arc<Vec<u8>>);
    impl ByteSource for Both {
        fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
            let mut b = Cursor::new(self.1.to_vec());
            b.set_position(from);
            Ok(Body { start: from, len: Some(self.1.len() as u64), reader: Box::new(b) })
        }

        fn open_plain(&self, url: &str, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
            self.0.open_plain(url, from, cancel)
        }
    }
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
