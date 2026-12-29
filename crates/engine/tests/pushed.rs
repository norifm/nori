//! Songs whose bytes the platform pushes as its requests answer (the web's fetch, where nothing may
//! block): opened on the caller's turns as the bytes come, decoded as from a file. Compressed songs come
//! from ffmpeg; tests needing it pass trivially without it.

use crate::common;

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use nori_engine::demux::Demuxed;
use nori_engine::{Body, ByteSource, Fetching, Filling, Loader, Next, OpenError, Waits};
use nori_player::pcm::Encoding;
use nori_player::pipeline::{Patience, Reading};
use parking_lot::Mutex;

/// Hands every loader's fetching to the test.
#[derive(Default)]
struct Pushes(Mutex<Vec<Filling>>);

impl ByteSource for Pushes {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        unreachable!("a pushed song is never read on a thread")
    }

    fn push(&self, fill: Filling) -> Option<Filling> {
        self.0.lock().push(fill);
        None
    }
}

/// The network as the test plays it: `song` answered from any byte asked for, `chunk` bytes per step.
struct Network<'a> {
    song: &'a [u8],
    chunk: usize,
    asked: Vec<u64>,
}

impl Network<'_> {
    /// One step of `fill`; false when it waits or stopped.
    fn step(&mut self, fill: &mut Filling) -> bool {
        let len = self.song.len() as u64;
        match fill.poll_next(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Next::Open(from)) => {
                self.asked.push(from);
                let answer = if from >= len { Err(OpenError::PastEnd { len: Some(len) }) } else { Ok((from, Some(len))) };
                fill.opened(from, answer);
                true
            }
            Poll::Ready(Next::Read(from)) => {
                let end = (from as usize + self.chunk).min(self.song.len());
                fill.took(from, Ok(&self.song[from as usize..end]));
                true
            }
            Poll::Ready(Next::Wait | Next::Stop) | Poll::Pending => false,
        }
    }
}

/// Everything `d` decodes, as interleaved bytes, `more` bringing bytes while it is not ready.
fn decoded(d: &mut Demuxed, mut more: impl FnMut() -> bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut waits = 0;
    loop {
        if !d.ready() {
            waits += 1;
            assert!(waits < 10_000, "it opens within a few requests, not trying over and over");
            assert!(more(), "bytes come until the song is read: {:?}", d.error());
            continue;
        }
        if !d.fill() {
            break;
        }
        out.extend_from_slice(d.buffer());
    }
    assert!(d.error().is_none(), "{:?}", d.error());
    out
}

fn encode(_dir: &Path, name: &str, secs: u32, codec: &[&str]) -> Vec<u8> {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
    let input = format!("sine=frequency=440:sample_rate=48000:duration={secs}");
    let mut args = vec!["-f", "lavfi", "-i", &input, "-ac", "2"];
    args.extend_from_slice(codec);
    common::ffmpeg_cached(ext, &[], None, &args).unwrap_or_else(|| panic!("ffmpeg made {name}"))
}

/// A loader of `song` (as `hint`) at `from_ms`, its bytes pushed `chunk` at a time; what it decodes
/// and the requests made, and what the same song decodes to from a file.
fn pushed_and_file(song: &[u8], hint: &str, secs: i64, from_ms: i64, load: [i64; 5], chunk: usize) -> (Vec<u8>, Vec<u8>, Vec<u64>) {
    let pushes = Arc::new(Pushes::default());
    let loader = Loader::start_within(&Arc::new(Fetching::default()), pushes.clone(), "song".into(), load, Some(secs * 1000), None, None, None, Waits::default(), Patience::Full, false);
    let mut fill = pushes.0.lock().pop().expect("the fetching was pushed");
    let mut net = Network { song, chunk, asked: Vec::new() };
    let mut d = Demuxed::load(loader.clone(), std::thread::current(), Some(hint), from_ms, Some(secs * 1000), false, Encoding::Pcm16, Default::default());
    let heard = decoded(&mut d, || net.step(&mut fill));
    let mut file = Demuxed::open(Box::new(Cursor::new(song.to_vec())), Some(hint), from_ms, Some(secs * 1000), Encoding::Pcm16, Default::default()).unwrap();
    let want = decoded(&mut file, || false);
    (heard, want, net.asked)
}

/// 5-20 s ahead.
const SMALL_WINDOW: [i64; 5] = [5_000, 20_000, 0, 0, 1 << 30];
const WHOLE: [i64; 5] = [60_000, 600_000, 0, 0, 1 << 30];

#[test]
fn pushed_songs_decode_like_files_from_the_start_or_after_a_seek() {
    if !common::ffmpeg() {
        return;
    }
    // At most 130 kB of these songs, below the decoder's initial threshold.
    const TINY_WINDOW: [i64; 5] = [2_000, 8_000, 0, 0, 1 << 30];
    let dir = nori_testdir::TempDir::new("pushed");
    let codecs: [(&str, &[&str]); 3] = [
        ("mp3", &["-c:a", "libmp3lame", "-b:a", "128k"]),
        ("flac", &["-c:a", "flac"]),
        ("ogg", &["-c:a", "libopus", "-b:a", "96k"]),
    ];
    common::par_each(&codecs, |&(hint, args)| {
        let name = format!("pushed.{hint}");
        for (secs, window, seeks) in [
            (20, WHOLE, &[0][..]),
            // Far enough to need a new request outside the initial window.
            (100, SMALL_WINDOW, &[95_000][..]),
            (60, TINY_WINDOW, &[0, 40_000][..]),
        ] {
            let song = encode(dir.path(), &name, secs, args);
            for &from_ms in seeks {
                let (heard, want, asked) = pushed_and_file(&song, hint, i64::from(secs), from_ms, window, 16 * 1024);
                assert!(!want.is_empty() && heard == want, "{hint} at {from_ms} ms: the same samples as from a file ({} and {} bytes), asked {asked:?}", heard.len(), want.len());
                let requests_ok = match window {
                    // The Ogg reader looks for its last page first.
                    WHOLE => hint == "ogg" || asked == [0],
                    SMALL_WINDOW => asked.len() < 16 && asked.iter().any(|&offset| offset > 0),
                    _ => true,
                };
                assert!(requests_ok, "{hint} at {from_ms} ms: unexpected requests {asked:?}");
            }
        }
    });
}

/// [`Pushes`] behind a cache that forgets a song whenever told (the phone's media3 cache), counting how
/// often.
#[derive(Default)]
struct Cached(Pushes, Mutex<u32>);

impl ByteSource for Cached {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        unreachable!("a pushed song is never read on a thread")
    }

    fn push(&self, fill: Filling) -> Option<Filling> {
        self.0.push(fill)
    }

    fn forget(&self, _: &str) -> bool {
        *self.1.lock() += 1;
        true
    }
}

/// An Ogg cut short on the server itself (without its last page) looks like a cached copy cut short:
/// fetched anew once, then played as it is.
#[test]
fn a_pushed_song_cut_short_on_the_server_is_fetched_again_once() {
    if !common::ffmpeg() {
        return;
    }
    let dir = nori_testdir::TempDir::new("pushed-cut");
    let mut song = encode(dir.path(), "c.ogg", 20, &["-c:a", "libopus", "-b:a", "96k"]);
    let last_page = song.windows(4).rposition(|w| w == b"OggS").unwrap();
    song.truncate(last_page);
    let cached = Arc::new(Cached::default());
    let loader = Loader::start_within(&Arc::new(Fetching::default()), cached.clone(), "song".into(), WHOLE, Some(20_000), None, None, None, Waits::default(), Patience::Full, false);
    let mut fill = cached.0 .0.lock().pop().expect("the fetching was pushed");
    let mut net = Network { song: &song, chunk: 16 * 1024, asked: Vec::new() };
    let mut d = Demuxed::load(loader, std::thread::current(), Some("ogg"), 0, Some(20_000), false, Encoding::Pcm16, Default::default());
    assert!(!decoded(&mut d, || net.step(&mut fill)).is_empty());
    assert_eq!(*cached.1.lock(), 1, "forgotten once");
}

/// Opened mid-way as a transcode from there (the web's seek), its request refused for good: it is ready at
/// once with the failure, not waiting for an answer that came.
#[test]
fn a_pushed_song_opened_mid_way_and_refused_fails_at_once() {
    let pushes = Arc::new(Pushes::default());
    let loader = Loader::start_within(&Arc::new(Fetching::default()), pushes.clone(), "song".into(), WHOLE, Some(60_000), None, None, None, Waits::default(), Patience::Full, false);
    let mut fill = pushes.0.lock().pop().expect("the fetching was pushed");
    let mut d = Demuxed::load_from(loader, std::thread::current(), Some("wav"), 30_000, 30_000, Some(60_000), false, Encoding::Pcm16, Default::default());
    assert!(!d.ready(), "waiting for the transcode");
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(fill.poll_next(&mut cx), Poll::Ready(Next::Open(0))));
    assert_eq!(fill.opened(0, Err(OpenError::Refused("not found".into()))), None);
    assert!(d.ready(), "the refusal ends the wait on the next turn");
    assert_eq!(d.error(), Some((nori_player::queue::PlaybackError::Source, "not found".into())));
}
