//! Where songs come from: the client locates each song (its key) as a file, a URL (through a [`ByteSource`],
//! optionally via the stream cache) or a live stream. The engine opens it, keeps its bytes while it
//! plays, and fetches the next song in the same network wake.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::thread::Thread;

use nori_player::apart::Passage;
use nori_player::decode::Platform;
use nori_player::key::ItemKey;
use nori_player::pcm::Encoding;
use nori_player::pipeline::{Patience, Songs};
use nori_player::queue::PlaybackError;
use nori_player::transitions::WindowSong;

use crate::apart::{Open, Turns};
use crate::arriving::Listening;
use crate::demux::Demuxed;
use crate::pieces::Pieces;
use symphonia::core::io::MediaSource;
use crate::source::{ByteSource, Fetching, Keep, Loader, Waits};
use crate::store::Store;

pub(crate) type OpenResult = Result<Demuxed, (PlaybackError, String)>;

/// Where one song's bytes are.
#[derive(Clone)]
pub enum Source {
    /// On disk, in one file or in pieces read in order (media3's cache splits a song into spans).
    File(Vec<PathBuf>),
    /// A file on this device the library opens itself: a local profile's, which a browser reads through
    /// the handle it was given.
    Opened(Arc<dyn Fn() -> std::io::Result<Box<dyn MediaSource>> + Send + Sync>),
    /// A finished download opened by its storage provider. Keep the path as the
    /// identity for passage reads, even when playback uses a descriptor.
    Download { path: PathBuf, open: Arc<dyn Fn() -> std::io::Result<Box<dyn MediaSource>> + Send + Sync> },
    Url { url: String, bytes: Arc<dyn ByteSource> },
    /// A URL cached under `key`: read from disk when whole there, else written there as it loads.
    Cached { url: String, bytes: Arc<dyn ByteSource>, store: Arc<Store>, key: String },
    /// A whole song in the platform's stream cache, with its source for replacing a damaged copy.
    CachedFiles { url: String, bytes: Arc<dyn ByteSource>, files: Vec<PathBuf> },
    /// Internet radio: never cached or fetched ahead (`Loader::live`).
    Live { url: String, bytes: Arc<dyn ByteSource> },
}

/// A located song: its source, a container hint (extension or MIME type), and its tagged length.
#[derive(Clone)]
pub struct Located {
    pub source: Source,
    pub hint: Option<String>,
    pub duration_ms: Option<i64>,
    /// The server's byte length is a live transcode's estimate (Navidrome's `estimateContentLength`):
    /// nothing is asked past what is arriving (`Demuxed::load`), and the length is `duration_ms` until
    /// the bytes end.
    pub estimated: bool,
    /// A transcode the server can start at a whole second: opened mid-way, it streams from there.
    pub from_second: Option<FromSecond>,
}

/// A transcode from a whole second on: `url` with `&timeOffset=<seconds>` (Subsonic's), through `bytes`,
/// which must not keep it as the song's. A server that ignores the offset sends the whole file, with its
/// length ([`Demuxed::load_from`]).
#[derive(Clone)]
pub struct FromSecond {
    pub url: String,
    pub bytes: Arc<dyn ByteSource>,
}

/// A provider's nonblocking writer, bound to the profile and entry that started playback.
pub type ProgressWriter = Box<dyn Fn(i64, nori_player::pipeline::ProgressState) + Send>;

/// The client's side of the songs.
pub trait Library: Send + 'static {
    fn locate(&mut self, id: &ItemKey) -> Result<Located, String>;
    fn progress_writer(&self, _id: &ItemKey) -> Option<ProgressWriter> { None }
    /// Only providers with progress support construct a request. Its answer wakes the engine.
    fn request_resume(&self, _id: &ItemKey, _request: impl FnOnce() -> nori_player::pipeline::Resume) {}
    /// An alternative recording to open while the queue continues to refer to the selected song.
    fn playback_copy(&mut self, _id: &ItemKey) -> Option<Located> {
        None
    }
    fn recording_opened(&self, _id: &ItemKey, _alternate: bool) {}
    /// A matched server song's own source if its local copy failed to open or decode.
    fn after_file_error(&mut self, _id: &ItemKey) -> Option<Located> {
        None
    }

    /// Length, album and track number of `id`, for the planner and seek bar.
    fn about(&self, id: &ItemKey) -> WindowSong;
    /// `next` is being fetched (a song started, or the queue changed): the moment to fetch later songs
    /// to disk in the same network wake ([`crate::ahead`]).
    fn ahead(&mut self, _next: &ItemKey) {}
    /// The queue entry that owned the disk prefetch plan is gone or has no successor.
    fn cancel_ahead(&mut self) {}

    /// What hears `id`'s bytes as it is fetched ahead (AutoMix measuring). Must not block the fetch
    /// (`Listening`'s `wait` off): the song may play meanwhile.
    fn taker(&self, _id: &ItemKey, _hint: Option<&str>) -> Option<Listening> {
        None
    }

    /// `id` played nothing and is restarted: drop its stream cache entry (a download stays).
    fn forget(&mut self, _id: &ItemKey) {}

    /// Whether `id` is a provider's song (octo-fiesta's, a plugin's): its server answers only once the
    /// provider gives the song, so a request it never answers fails the song, not the network.
    fn is_provider(&self, _id: &ItemKey) -> bool {
        false
    }

    /// Target bitrate (kbps) when streaming `id` as a transcode whose byte length may be unknown.
    fn target_kbps(&self, _id: &ItemKey) -> Option<u32> {
        None
    }

    /// The current choice between a download and a stream, if this song has both.
    fn source_key(&self, _id: &ItemKey) -> Option<String> {
        None
    }

    /// Local downloaded file(s) to fall back to when streaming a higher-quality copy of `id` fails
    /// to reach the server.
    fn fallback(&self, _id: &ItemKey) -> Option<Vec<PathBuf>> {
        None
    }
}

impl Source {
    /// Which copy of a song it is: its file, its cache key, else its address.
    fn copy(&self) -> String {
        match self {
            Source::File(paths) => paths.first().map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
            Source::Opened(_) => String::new(),
            Source::Download { path, .. } => path.to_string_lossy().into_owned(),
            Source::Cached { key, .. } => key.clone(),
            Source::Url { url, .. } | Source::CachedFiles { url, .. } | Source::Live { url, .. } => url.clone(),
        }
    }
}

/// Songs whose bytes are kept: the current and the next. The previous one is on disk by then, and
/// keeping it cost a whole song of memory for a rarely pressed button.
const KEPT: usize = 2;

#[derive(PartialEq)]
enum Recording {
    Requested,
    /// Keep a buffered original through handoff and seeks after the alternate failed.
    Fallback,
}

/// What a kept loader holds: a song's bytes from its start, or from a whole second on (a transcode
/// opened mid-way, [`FromSecond`]), kept apart from them.
struct Held {
    recording: Recording,
    song: ItemKey,
    from_second: Option<i64>,
    /// Which stream of the song: its cache key, else its address. Another quality chosen is another.
    stream: String,
}

impl Held {
    /// The bytes of song `id` from its start.
    fn is(&self, id: &ItemKey) -> bool {
        self.from_second.is_none() && self.song == *id
    }
}

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.from_second {
            None => write!(f, "{}", self.song),
            Some(secs) => write!(f, "{} from {secs} s", self.song),
        }
    }
}

/// A song can be reused. A station stays connected only while its reader holds it, including
/// during a pause. The engine still needs to find it for ICY titles and buffering.
enum Kept {
    Song(Arc<Loader>),
    Live(Weak<Loader>),
}

impl Kept {
    fn loader(&self) -> Option<Cow<'_, Arc<Loader>>> {
        match self {
            Self::Song(loader) => Some(Cow::Borrowed(loader)),
            Self::Live(loader) => loader.upgrade().map(Cow::Owned),
        }
    }
}

/// The engine's [`Songs`]: the library's songs, their loaders kept while needed.
pub struct Sources<L: Library> {
    pub library: L,
    /// Decoded to float for high quality output, else 16-bit.
    pub encoding: Encoding,
    platform: Platform,
    load: [i64; 5],
    waits: Waits,
    engine: Thread,
    loaders: Vec<(Held, Kept)>,
    /// Watch an alternate only until its first bytes arrive or it fails to open.
    pending_copy: Option<(ItemKey, Weak<Loader>)>,
    fetching: Arc<Fetching>,
    /// The song last opened and its [`Source::copy`]; and the passages asked for, with those of their songs.
    opened: Option<(ItemKey, String)>,
    apart: Vec<(ItemKey, String, Weak<Passage>)>,
    /// What there is no thread for, on the caller's turns ([`crate::Driven`]).
    pub(crate) turns: Option<Turns>,
}

impl<L: Library> Sources<L> {
    /// `load` from `nori_player::transport::load_control`; `engine` is woken when awaited bytes arrive;
    /// the loaders' requests are `fetching`'s.
    pub fn new(library: L, load: [i64; 5], platform: Platform, waits: Waits, engine: Thread, fetching: Arc<Fetching>) -> Sources<L> {
        Sources { library, encoding: Encoding::Pcm16, platform, load, waits, engine, loaders: Vec::new(), pending_copy: None, fetching, opened: None, apart: Vec::new(), turns: None }
    }

    /// Reuse only the same stream of a song. A failure gets another try when the network returns.
    fn reuse(&mut self, id: &ItemKey, stream: &str) -> Option<Arc<Loader>> {
        let k = self.loaders.iter().position(|(i, _)| i.is(id))?;
        let (held, Kept::Song(loader)) = self.loaders.remove(k) else { return None };
        if held.stream != stream || loader.error().is_some() {
            return None;
        }
        self.keep(held, Kept::Song(loader.clone()));
        Some(loader)
    }

    /// The loader of `id`, started if needed (writing `keep`'s cache entry, fed to `taker`), holding at
    /// most `budget` bytes (None: its window's cap), its server waited for as `patience` says (None: as a
    /// kept loader was, a new one in full).
    #[allow(clippy::too_many_arguments)]
    fn loader(&mut self, id: &ItemKey, url: &str, bytes: &Arc<dyn ByteSource>, duration_ms: Option<i64>, keep: Option<(&Arc<Store>, &str)>, budget: Option<u64>, patience: Option<Patience>, fail_fast: bool, taker: impl FnOnce() -> Option<Listening>) -> Arc<Loader> {
        let stream = keep.map_or(url, |(_, key)| key);
        if let Some(loader) = self.reuse(id, stream) {
            loader.limit(budget);
            if let Some(p) = patience {
                loader.wait_for_server(p);
            }
            if fail_fast {
                loader.fail_fast();
            }
            return loader;
        }
        // Made on the loader's thread: the fetching ahead may have to hand the song over.
        let keep = keep.map(|(store, key)| {
            let (store, key) = (store.clone(), key.to_string());
            Box::new(move || store.writer_for_player(&key)) as Keep
        });
        let stream = stream.to_string();
        let loader = Loader::start_with(&self.fetching, bytes.clone(), url.to_string(), self.load, duration_ms, keep, budget, taker(), self.waits, patience.unwrap_or_default(), self.library.is_provider(id), fail_fast);
        self.keep(Held { recording: Recording::Requested, song: id.clone(), from_second: None, stream }, Kept::Song(loader.clone()));
        loader
    }

    /// A live stream's loader, new on each open: what an earlier connection held is past.
    fn live(&mut self, id: &ItemKey, url: &str, bytes: &Arc<dyn ByteSource>) -> Arc<Loader> {
        self.loaders.retain(|(i, _)| !i.is(id));
        let loader = Loader::live(&self.fetching, bytes.clone(), url.to_string(), self.waits);
        self.keep(Held { recording: Recording::Requested, song: id.clone(), from_second: None, stream: url.to_string() }, Kept::Live(Arc::downgrade(&loader)));
        loader
    }

    /// Keeps `loader` as the most recent, dropping the oldest past [`KEPT`].
    fn keep(&mut self, held: Held, loader: Kept) {
        self.loaders.push((held, loader));
        if self.loaders.len() > KEPT {
            self.loaders.remove(0);
        }
    }

    /// Song `id` from `from_ms` as undecoded packets; not for a live stream. `ahead`: only probed while
    /// another song plays, so it gets what that one leaves of the cap.
    pub fn open_packets(&mut self, id: &ItemKey, from_ms: i64, ahead: bool, patience: Patience) -> OpenResult {
        self.open_as(id, from_ms, Some(ahead), patience)
    }

    /// Reopen the packet reader's fallback in decoding mode, without another server attempt.
    pub(crate) fn decode_download(&self, id: &ItemKey, paths: &[PathBuf], ms: i64) -> Option<Demuxed> {
        let file = Pieces::open(paths).ok()?;
        let duration = self.library.about(id).duration_ms;
        Demuxed::open(Box::new(file), None, ms, (duration > 0).then_some(duration), self.encoding, self.platform).ok()
    }

    fn preferred(&mut self, id: &ItemKey) -> Option<Located> {
        // Even a temporary failure can leave a playable original in memory.
        // Retry the alternate once the loader is retired or the original fails.
        if self.loaders.iter().any(|(held, loader)| held.is(id) && held.recording == Recording::Fallback
            && loader.loader().is_some_and(|l| l.error().is_none())) {
            return None;
        }
        let mut at = self.library.playback_copy(id)?;
        // A playback-only copy has no queue record of its own.
        if at.duration_ms.is_none() {
            let duration = self.library.about(id).duration_ms;
            at.duration_ms = (duration > 0).then_some(duration);
        }
        Some(at)
    }

    /// Song `id` from `from_ms`, decoded, or as packets (`Some(ahead)`, see [`Sources::open_packets`]).
    fn open_as(&mut self, id: &ItemKey, from_ms: i64, packets: Option<bool>, patience: Patience) -> OpenResult {
        if self.pending_copy.as_ref().is_some_and(|(key, _)| key == id) { self.pending_copy = None; }
        let preferred = self.preferred(id);
        if let Some(copy) = &preferred {
            if let Ok(mut open) = self.open_located(id, copy, from_ms, packets, Patience::Short) {
                self.library.recording_opened(id, true);
                open.alternate = Some(copy.source.copy());
                return Ok(open);
            }
        }
        self.library.recording_opened(id, false);
        let at = self.library.locate(id).map_err(|e| (PlaybackError::Source, e))?;
        let result = self.open_located(id, &at, from_ms, packets, patience);
        if preferred.is_some() && result.is_ok() { self.keep_original(id); }
        // A browser File can outlive the file on disk. Only its first read reveals the loss.
        if result.is_err() && matches!(at.source, Source::Opened(_)) {
            if let Some(server) = self.library.after_file_error(id) {
                return self.open_located(id, &server, from_ms, packets, patience);
            }
        }
        result
    }

    fn open_located(&mut self, id: &ItemKey, at: &Located, from_ms: i64, packets: Option<bool>, patience: Patience) -> OpenResult {
        if packets.is_none() {
            let copy = at.source.copy();
            // Another copy than its passage was worked out from (a download came in between) is not in step with it.
            for (.., passage) in self.apart.iter().filter(|(song, other, _)| song == id && *other != copy) {
                if let Some(passage) = passage.upgrade() {
                    passage.drop_it();
                }
            }
            self.opened = Some((id.clone(), copy));
        }
        let (encoding, platform, engine) = (self.encoding, self.platform, self.engine.clone());
        let opened = |source: Box<dyn MediaSource>, hint: Option<String>| {
            match packets {
                Some(_) => Demuxed::open_packets(source, hint.as_deref(), from_ms, at.duration_ms),
                None => Demuxed::open(source, hint.as_deref(), from_ms, at.duration_ms, encoding, platform),
            }
            .map_err(|e| (PlaybackError::Audio, e))
        };
        let open_error = |e: std::io::Error| {
            let kind = if e.kind() == std::io::ErrorKind::NotFound { PlaybackError::MissingFile } else { PlaybackError::Source };
            (kind, format!("Could not open the audio file: {e}"))
        };
        let file = |paths: &[PathBuf]| {
            let file = Box::new(Pieces::open(paths).map_err(open_error)?);
            opened(file, at.hint.clone().or_else(|| paths.first()?.extension().map(|e| e.to_string_lossy().into_owned())))
        };
        let cached_file = |paths: &[PathBuf], discard: &mut dyn FnMut()| match file(paths) {
            Ok(d) if !d.cut_short() => Ok(Some(d)),
            Ok(_) | Err((PlaybackError::Audio, _)) => {
                discard();
                Ok(None)
            }
            Err((PlaybackError::MissingFile, _)) => Ok(None), // Evicted after it was located.
            Err(e) => Err(e),
        };
        let target_kbps = self.library.target_kbps(id);
        let load = |loader: Arc<Loader>, from_ms: i64, duration_ms: Option<i64>, estimated: bool, fallback: Option<Vec<PathBuf>>| match packets {
            Some(_) => Demuxed::load_packets_with_kbps(loader, engine.clone(), at.hint.as_deref(), from_ms, duration_ms, estimated, target_kbps, fallback),
            None => Demuxed::load_with_kbps(loader, engine.clone(), at.hint.as_deref(), from_ms, duration_ms, estimated, encoding, platform, target_kbps, fallback),
        };
        // Opened to play: the whole cap, whatever its budget was.
        let budget = packets.filter(|&ahead| ahead).map(|_| self.left_for(id));
        // Release a prefetch at the old quality before reading the cache. Android supplies
        // the files directly and identifies its loader by URL.
        if let Source::Cached { key, .. } | Source::CachedFiles { url: key, .. } = &at.source {
            self.loaders.retain(|(held, _)| held.song != *id || held.stream == *key);
        }
        let cached = match &at.source {
            Source::Cached { store, key, .. } if self.whole(id).is_none() => store.cached(key),
            _ => None,
        };
        // A transcode opened mid-way is asked for from there, not read from its start up to there.
        if let Some(f) = at.from_second.as_ref().filter(|_| packets.is_none() && cached.is_none() && self.whole(id).is_none()) {
            let secs = from_ms / 1000;
            if secs > 0 {
                let fallback = self.library.fallback(id);
                let duration_ms = at.duration_ms.map(|d| d - secs * 1000);
                let url = format!("{}&timeOffset={secs}", f.url);
                let loader = Loader::start_with(&self.fetching, f.bytes.clone(), url.clone(), self.load, duration_ms, None, None, None, self.waits, patience, self.library.is_provider(id), fallback.is_some());
                self.keep(Held { recording: Recording::Requested, song: id.clone(), from_second: Some(secs), stream: url }, Kept::Song(loader.clone()));
                return Ok(Demuxed::load_from_with_kbps(loader, engine, at.hint.as_deref(), from_ms, secs * 1000, at.duration_ms, at.estimated, encoding, platform, target_kbps, fallback));
            }
        }
        match &at.source {
            Source::File(paths) => {
                // Drop any stale network loader started ahead (e.g. before moving onto mobile data).
                self.loaders.retain(|(held, _)| !held.is(id));
                file(paths)
            }
            Source::Download { open, .. } => {
                self.loaders.retain(|(held, _)| !held.is(id));
                opened(open().map_err(open_error)?, at.hint.clone())
            }
            Source::Opened(open) => opened(open().map_err(open_error)?, at.hint.clone()),
            Source::CachedFiles { url, bytes, files } => {
                if let Some(d) = cached_file(files, &mut || {
                    self.loaders.retain(|(held, _)| !held.is(id));
                    bytes.forget(url);
                })? {
                    return Ok(d);
                }
                let fallback = self.library.fallback(id);
                let fail_fast = fallback.is_some();
                Ok(load(self.loader(id, url, bytes, at.duration_ms, None, budget, Some(patience), fail_fast, || None), from_ms, at.duration_ms, at.estimated, fallback))
            }
            // No stream cache to measure it from later: measured as it comes, when fetched from its start.
            Source::Url { url, bytes } => {
                let fallback = self.library.fallback(id);
                let fail_fast = fallback.is_some();
                let taker = (from_ms == 0).then(|| self.taker(id, at.hint.as_deref())).flatten();
                Ok(load(self.loader(id, url, bytes, at.duration_ms, None, budget, Some(patience), fail_fast, || taker), from_ms, at.duration_ms, at.estimated, fallback))
            }
            Source::Cached { url, bytes, store, key } => {
                if let Some(path) = cached {
                    if let Some(d) = cached_file(&[path], &mut || store.drop_cached(std::slice::from_ref(key)))? {
                        return Ok(d);
                    }
                }
                let fallback = self.library.fallback(id);
                let fail_fast = fallback.is_some();
                Ok(load(self.loader(id, url, bytes, at.duration_ms, Some((store, key)), budget, Some(patience), fail_fast, || None), from_ms, at.duration_ms, at.estimated, fallback))
            }
            // A live stream starts where the station is now.
            Source::Live { url, bytes } if packets.is_none() => Ok(load(self.live(id, url, bytes), 0, None, false, None)),
            Source::Live { .. } => Err((PlaybackError::Audio, "Live streams require software decoding".into())),
        }
    }

    /// Song `id` to be read once more for its passage, elsewhere and while the player reads it, without asking for a byte;
    /// None while more of it is coming in.
    fn again(&mut self, id: &ItemKey, passage: &Arc<Passage>) -> Option<Open> {
        let Located { source, hint, duration_ms, estimated, .. } = self.preferred(id).or_else(|| self.library.locate(id).ok())?;
        let copy = source.copy();
        if self.opened.as_ref().is_some_and(|(song, other)| song == id && *other != copy) {
            return None;
        }
        self.apart.retain(|(.., other)| other.strong_count() > 0 && !std::ptr::eq(other.as_ptr(), Arc::as_ptr(passage)));
        self.apart.push((id.clone(), copy.clone(), Arc::downgrade(passage)));
        let passage_ms = passage.decode_from_ms();
        let (encoding, platform) = (self.encoding, self.platform);
        let files = move |paths: Vec<PathBuf>, hint: Option<String>| -> Open {
            Box::new(move || {
                let hint = hint.or_else(|| paths.first()?.extension().map(|e| e.to_string_lossy().into_owned()));
                let file = Pieces::open(&paths).ok()?;
                Demuxed::for_passage(Box::new(file), hint.as_deref(), passage_ms, duration_ms, encoding, platform).filter(|d| !d.cut_short())
            })
        };
        match source {
            Source::File(paths) => return Some(files(paths, hint)),
            Source::Download { open, .. } => return Some(Box::new(move || {
                Demuxed::for_passage(open().ok()?, hint.as_deref(), passage_ms, duration_ms, encoding, platform).filter(|d| !d.cut_short())
            })),
            Source::Opened(open) => return Some(Box::new(move || Demuxed::for_passage(open().ok()?, hint.as_deref(), passage_ms, duration_ms, encoding, platform))),
            Source::CachedFiles { files: paths, .. } if self.whole(id).is_none() => return Some(files(paths, hint)),
            Source::Cached { store, key, .. } => {
                if let Some(path) = self.whole(id).is_none().then(|| store.cached(&key)).flatten() {
                    return Some(files(vec![path], hint));
                }
            }
            Source::CachedFiles { .. } | Source::Url { .. } => {}
            Source::Live { .. } => return None,
        }
        let (_, Kept::Song(loader)) = self.loaders.iter().find(|(held, _)| held.is(id) && held.stream == copy)? else { return None };
        let loader = loader.clone();
        // More comes in as a song that is played is read on: its ending waits for all of it.
        let late = duration_ms.is_some_and(|d| passage.from_ms() > d / 2);
        (if late { loader.complete() } else { loader.at_rest() }).then(|| Box::new(move || Demuxed::again(&loader, hint.as_deref(), passage_ms, duration_ms, estimated, encoding, platform)) as Open)
    }

    /// Drops every song's bytes (a long pause).
    pub fn let_go(&mut self) {
        self.loaders.clear();
    }

    /// An edit can remove the next song without ever opening a replacement. Drop its
    /// prefetch now. An active reader still owns its loader through a switch fade.
    pub(crate) fn keep_queued(&mut self, current: Option<&ItemKey>, next: Option<&ItemKey>) {
        self.loaders.retain(|(held, _)| Some(&held.song) == current || Some(&held.song) == next);
        if next.is_none() {
            self.library.cancel_ahead();
        }
    }

    /// Drops `id`'s bytes in memory and its cache entry ([`Library::forget`]).
    pub fn forget(&mut self, id: &ItemKey) {
        self.loaders.retain(|(i, _)| i.song != *id);
        self.library.forget(id);
    }

    /// Every loader's state in words ([`Loader::words`]), for a stall report.
    pub fn words(&self) -> String {
        let words: Vec<_> = self.loaders.iter().filter_map(|(id, l)| Some(format!("{id}: {}", l.loader()?.words()))).collect();
        if words.is_empty() { "no loaders".into() } else { words.join("; ") }
    }

    /// The loader `id` was last opened on, if kept: of the whole song, or of a transcode from part way in.
    pub fn loading(&self, id: &ItemKey) -> Option<Cow<'_, Arc<Loader>>> {
        self.loaders.iter().rev().find(|(i, _)| i.song == *id)?.1.loader()
    }

    /// The bytes of `id` to read beside the player, while all of them are kept.
    pub(crate) fn held(&self, id: &ItemKey) -> Option<Box<dyn MediaSource>> {
        self.whole(id)?.beside()
    }

    /// The loader of `id`'s bytes from its start, if kept.
    fn whole(&self, id: &ItemKey) -> Option<&Arc<Loader>> {
        self.loaders.iter().find_map(|(i, l)| match l {
            Kept::Song(loader) if i.is(id) => Some(loader),
            _ => None,
        })
    }

    /// A failed lookup must not consume the only opportunity to buffer the next
    /// song. Use the loader's existing wake, and ignore retired prefetches.
    pub(crate) fn failed_prefetch(&mut self) -> Option<ItemKey> {
        let (id, weak) = self.pending_copy.as_ref()?;
        if let Some(loader) = self.whole(id).filter(|l| std::ptr::eq(Arc::as_ptr(l), weak.as_ptr())) {
            if !loader.ready_from_or_wake(0, &self.engine) { return None }
            if loader.error().is_some() { return self.pending_copy.take().map(|(key, _)| key); }
        }
        self.pending_copy = None;
        None
    }

    fn keep_original(&mut self, id: &ItemKey) {
        if let Some((held, _)) = self.loaders.last_mut().filter(|(h, _)| h.is(id)) {
            held.recording = Recording::Fallback;
        }
    }

    pub(crate) fn prefetch_original(&mut self, id: &ItemKey) {
        self.prefetch(id, None);
        self.keep_original(id);
    }

    fn prefetch(&mut self, id: &ItemKey, preferred: Option<Located>) {
        let alternate = preferred.is_some();
        let loader = match preferred.map(Ok).unwrap_or_else(|| self.library.locate(id)) {
            Ok(Located { source: Source::Url { url, bytes }, duration_ms, hint, .. }) => {
                let budget = self.left_for(id);
                let fail_fast = self.library.fallback(id).is_some();
                let taker = self.taker(id, hint.as_deref());
                self.loader(id, &url, &bytes, duration_ms, None, Some(budget), None, fail_fast, || taker)
            }
            Ok(Located { source: Source::Cached { url, bytes, store, key }, duration_ms, hint, .. }) if store.cached(&key).is_none() => {
                let budget = self.left_for(id);
                let fail_fast = self.library.fallback(id).is_some();
                let taker = self.taker(id, hint.as_deref());
                self.loader(id, &url, &bytes, duration_ms, Some((&store, &key)), Some(budget), None, fail_fast, || taker)
            }
            _ => return,
        };
        if alternate {
            self.pending_copy = Some((id.clone(), Arc::downgrade(&loader)));
        }
    }

    /// The library's taker for `id`, asked only when a new loader starts.
    fn taker(&self, id: &ItemKey, hint: Option<&str>) -> Option<Listening> {
        self.whole(id).is_none().then(|| self.library.taker(id, hint)).flatten()
    }

    /// What the other kept songs leave of the memory cap for `id`, fetched ahead. At least a sixth of
    /// it, so a mix into `id` has its start at hand.
    fn left_for(&self, id: &ItemKey) -> u64 {
        let cap = self.load[4].max(1) as u64;
        let others: u64 = self.loaders.iter().filter(|(i, _)| !i.is(id)).filter_map(|(_, l)| l.loader()).map(|l| l.holding()).sum();
        cap.saturating_sub(others).max(cap / 6)
    }
}

impl<L: Library> Songs for Sources<L> {
    type Reading = Demuxed;

    fn resume_position(&self, id: &ItemKey) -> Option<Arc<std::sync::OnceLock<i64>>> {
        let mut position = None;
        self.library.request_resume(id, || {
            let fetching = self.fetching.clone();
            let engine = self.engine.clone();
            let (request, result) = nori_player::pipeline::Resume::new(self.library.about(id).duration_ms, move || fetching.wake(&engine));
            position = Some(result);
            request
        });
        position
    }

    fn open(&mut self, id: &ItemKey, from_ms: i64, patience: Patience) -> OpenResult {
        self.open_as(id, from_ms, None, patience)
    }

    fn original(&mut self, id: &ItemKey, ms: i64, alternate: &str) -> Option<Demuxed> {
        // The entire alternate can arrive successfully and still fail to decode.
        self.library.recording_opened(id, false);
        self.loaders.retain(|(held, _)| held.song != *id);
        let at = self.library.locate(id).ok()?;
        if at.source.copy() == alternate { return None }
        let open = self.open_located(id, &at, ms, None, Patience::Full).ok()?;
        self.keep_original(id);
        Some(open)
    }

    fn about(&self, id: &ItemKey) -> WindowSong {
        self.library.about(id)
    }

    fn source_key(&self, id: &ItemKey) -> Option<String> {
        self.library.source_key(id)
    }

    fn apart(&mut self, id: &ItemKey, passage: &Arc<Passage>) -> bool {
        let Some(open) = self.again(id, passage) else { return false };
        match &mut self.turns {
            Some(turns) => {
                turns.take(passage.clone(), open);
                true
            }
            None => crate::apart::on_thread(passage.clone(), open),
        }
    }

    fn upcoming(&mut self, id: &ItemKey) {
        self.library.ahead(id);
        self.pending_copy = None;
        let preferred = self.preferred(id);
        self.prefetch(id, preferred);
    }
}
