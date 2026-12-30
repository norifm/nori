//! The engine over nori-core, for clients that link it: the core's queue, transition planner, analysis
//! store and settings drive the engine; songs stream through the client's [`ByteSource`] or play from
//! downloads and the stream cache. Downloads and measuring ahead run here too.

use nori_player::key::ItemKey;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use nori_player::automix::analysis::Analyzer;
use nori_player::automix::beats::{self, Ends, MixEnd};
use nori_player::dsp::Band;
use nori_player::engine::{Host, Plan};
use nori_player::pipeline::{App, Queue, Sound};
use nori_player::playlist::Playlist;
use nori_player::queue::{OnError, PlaybackError};
use nori_player::transitions::{Parting, WindowSong};
use nori_player::types::TrackAnalysis;
use nori_core::automix::store::AnalysisStream;
use nori_core::automix::Measured;
use nori_core::client::Client;
use nori_core::providers::{Login, ResolveStream, StreamParts};
use nori_core::queue::Session;
use nori_core::overrides::Layer;
use nori_core::settings::StoredPrefs;

use nori_core::transfers;

use crate::hls;
use nori_core::Core;
use parking_lot::{Condvar, Mutex};
use symphonia::core::io::MediaSource;

use crate::ahead::{AheadSong, Takers};
use crate::arriving::{Heard, Listening, Steps};
use crate::engine::Settings;
use crate::library::{Library, Located, Source};
use crate::source::{open_watched, ByteSource, Cancel, Fetching, OpenError, APART, LOCKED_REST, LOCKED_TRIES};
use crate::store::{Part, Store};

/// A core session's queue. Edit it there, then call [`crate::Engine::queue_changed`].
#[derive(Clone)]
pub struct CoreQueue(pub Arc<Session>);

impl Queue for CoreQueue {
    fn read<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R {
        self.0.playlist(f)
    }

    fn moved_to(&mut self, index: usize) {
        self.0.moved_to(index as i32);
    }

    fn next_cancelled(&self) -> Option<Arc<AtomicBool>> {
        Some(self.0.next_cancelled())
    }

    /// An explicit song with "skip explicit songs" on.
    fn skips(&self, list: &Playlist, index: usize) -> bool {
        self.0.skips(list, index)
    }
}

/// The core's planner, analysis store and log, and a session's queue rules, as the engine's [`App`].
pub struct CoreApp {
    session: Arc<Session>,
    /// The songs being measured as they arrive.
    analyses: Arc<Analyses>,
    /// The clock the engine's last call was made at.
    now_ms: i64,
    measurer: Option<Arc<Measurer>>,
    /// Wakes the engine's thread through its clock ([`App::wakes_with`]).
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Per-device sound: the core holding the profiles, the outputs seen, and the current one.
    devices: Option<Arc<Core>>,
    known: Vec<String>,
    output: Option<String>,
    /// The client has an offline bridge.
    bridge: bool,
    /// ReplayGain levels already logged.
    gains_said: Vec<(ItemKey, f32)>,
}

impl CoreApp {
    pub fn new(session: Arc<Session>, analyses: Arc<Analyses>) -> CoreApp {
        CoreApp {
            session,
            analyses,
            now_ms: 0,
            measurer: None,
            wake: Arc::new(|| {}),
            devices: None,
            known: Vec::new(),
            output: None,
            bridge: false,
            gains_said: Vec::new(),
        }
    }

    /// The client runs the offline bridge (`Core::bridge_start`): unreachable songs go to it when the
    /// setting says so (`Event::Bridge`).
    pub fn bridging(mut self) -> CoreApp {
        self.bridge = true;
        self
    }

    /// Each output device gets the sound the core keeps for it, as Android's `DeviceSound`.
    pub fn per_device(mut self, core: Arc<Core>) -> CoreApp {
        self.devices = Some(core);
        self.known = nori_player::outputs::initial_known(&[]);
        self
    }

    /// Upcoming songs on disk are measured by `measurer`.
    pub fn measuring(mut self, measurer: Arc<Measurer>) -> CoreApp {
        self.measurer = Some(measurer);
        self
    }
}

impl Host for CoreApp {
    fn plan_for(&mut self, outgoing_id: &ItemKey, outgoing_seq: u64) -> Option<Plan> {
        self.session.planner.plan_for(outgoing_id, outgoing_seq)
    }

    fn parting(&mut self, _: &ItemKey, outgoing_seq: u64, parting: Parting) {
        self.session.planner.parting(outgoing_seq, parting);
    }

    fn mix_step(&mut self, from: u64, step: nori_player::played::Step) {
        self.session.planner.mix_step(from, step);
    }

    fn ends_by(&mut self, outgoing_id: &ItemKey, outgoing_seq: u64, plan: Option<&Plan>) {
        self.session.planner.ends_by(outgoing_id, outgoing_seq, plan);
    }

    /// Not a song being measured as it arrives: that measure ends sooner, with the song's bytes.
    fn wants_analysis(&mut self, song_id: &ItemKey) -> Option<u64> {
        if self.analyses.arrivals.lock().has(song_id) {
            return None;
        }
        self.session.planner.wants_analysis(song_id)
    }

    fn analysed(&mut self, song_id: &ItemKey, analyzer: Analyzer, _channels: usize, frames: u64, rate: u32) {
        self.session.planner.analysed(song_id, analyzer, frames, rate);
    }

    fn log(&mut self, message: &str) {
        nori_core::alog::info(message);
    }

    fn now_ms(&self) -> i64 {
        self.now_ms
    }
}

impl App for CoreApp {
    fn sung_opening(&mut self, pair: (u64, u64), plan: &Plan) -> Option<nori_player::types::TransitionPlan> {
        self.session.planner.sung_opening(pair, plan)
    }

    fn clock(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }

    /// With a measurer, upcoming songs are measured too when the profile measures songs.
    fn auto_mix(&self) -> bool {
        self.measurer.is_some() && !self.session.measure().is_empty()
    }

    /// The session picks the songs (`Session::measure`); the measurer takes those on disk.
    fn measure_ahead<S: nori_player::pipeline::Songs>(&mut self, _songs: &mut S, _ids: &[ItemKey]) {
        if let Some(m) = &self.measurer {
            m.update(self.session.measure(), self.wake.clone());
        }
    }

    fn wakes_with(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = wake;
    }

    fn pending_outputs(&self) -> Option<Arc<std::sync::atomic::AtomicUsize>> {
        self.devices.as_ref().map(|core| core.pending_outputs.clone())
    }

    /// The core names the device and applies its sound (`Core::device_arrive`), stored in the settings;
    /// its AutoEQ curve is the client's to ask for on `Event::Output` (`Client::device_curve`).
    fn output_changed(&mut self, kind: nori_player::outputs::OutputKind, name: &str) -> Option<(String, Option<Sound>)> {
        let core = self.devices.clone()?;
        let seen = nori_player::outputs::refresh(&[(kind, name)], Some((kind, name)), &self.known, None);
        if let Some(known) = seen.known {
            self.known = known;
        }
        if self.output.as_ref() == Some(&seen.current) {
            return None;
        }
        self.output = Some(seen.current.clone());
        core.device_arrive_with(seen.current.clone(), |_, effect| {
            let sound = match effect.apply {
                Some(s) => {
                    let store = &self.session.settings;
                    store.change(|p| p.clone().with_sound(s));
                    let layer = store.layer();
                    Some(store.with_prefs(|p| settings(p, layer).sound)?)
                }
                None => None,
            };
            Some((seen.current, sound))
        })?
    }

    fn measured(&mut self) -> bool {
        self.measurer.as_ref().is_some_and(|m| m.measured.swap(false, Ordering::AcqRel))
    }

    /// The core keeps the window itself.
    fn window<S: nori_player::pipeline::Songs>(&mut self, _songs: &S, _ids: &[ItemKey], _seqs: &[u64], _shuffling: bool) {
        if !self.session.window() {
            return;
        }
        // A requeue that keeps the current entry and its successor gets no measure_ahead call.
        // Refresh lengths only for songs already requested. New songs wait for the usual call.
        if let Some(m) = &self.measurer {
            let ids = self.session.measure();
            if !ids.is_empty() && m.plan.lock().songs.iter().map(|(id, _)| id).eq(&ids) {
                m.ask(ids);
            }
        }
    }

    /// The core counts failing songs and applies its settings.
    fn on_error(&mut self, kind: PlaybackError, _has_next: bool) -> Option<OnError> {
        Some(self.session.error(kind, false, self.bridge))
    }

    fn playing(&mut self) {
        self.session.playing();
    }

    fn audio_focus(&mut self, focus: nori_player::focus::Focus, nori: nori_player::focus::FocusAct) -> nori_player::focus::FocusAct {
        self.session.decide_focus(focus, nori)
    }

    fn transitions_off(&mut self, off: bool) {
        self.session.planner.transition_setup(off);
    }

    fn listened_along(&self) -> bool {
        self.session.listened_along()
    }

    fn runs_on(&mut self, ms: i64) -> Option<i64> {
        self.session.runs_on(ms)
    }

    fn loudness(&mut self, id: &ItemKey) -> Option<f32> {
        self.session.loudness(id)
    }

    /// The core's ReplayGain for the song at `index` of the list the engine holds.
    fn gain(&mut self, list: &Playlist, index: usize) -> f32 {
        let g = self.session.gain_of(list, index, false);
        let id = &list.ids()[index];
        // Logged once per song and level (device checks read it).
        if !self.gains_said.iter().any(|(i, v)| i == id && *v == g) {
            self.gains_said.retain(|(i, _)| i != id);
            if self.gains_said.len() >= 16 {
                self.gains_said.remove(0);
            }
            self.gains_said.push((id.clone(), g));
            nori_core::alog::info(&format!("ReplayGain: {id} at {:+.2} dB", 20.0 * g.max(1e-6).log10()));
        }
        g
    }
}

/// Songs from the logged-in server at the network's quality (`Client::metered`). With a store,
/// downloads and whole cached copies play from disk, streams are cached, and later songs are fetched
/// ahead as the core says (`Client::precache_targets`).
pub struct CoreLibrary {
    pub client: Arc<Client>,
    pub bytes: Arc<dyn ByteSource>,
    pub store: Option<Arc<Store>>,
    pub analyses: Arc<Analyses>,
}

/// The container a cache key names (`<song>:192opus` is Opus); None for the original file.
pub fn key_format(key: &str) -> Option<String> {
    let q = key.rsplit_once(':')?.1.trim_start_matches(|c: char| c.is_ascii_digit());
    (!q.is_empty()).then(|| q.to_string())
}

/// The target bitrate (kbps) a stream cache key names (`<song>:128opus` -> 128); None for original
/// quality or a download key.
pub fn key_bit_rate(key: &str) -> Option<u32> {
    if nori_core::stream::download_name_of(key).is_some() {
        return None;
    }
    let q = key.rsplit_once(':')?.1;
    let digits: String = q.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok().filter(|&n| n > 0)
}

impl CoreLibrary {
    fn locate_song(&self, id: &ItemKey, try_file: bool) -> Result<Located, String> {
        let song = self.client.session().song(id);
        let duration_ms = song.as_ref().map(|s| s.duration as i64 * 1000).filter(|&d| d > 0);
        // A download may be transcoded: the file says what it is.
        let downloaded = self.client.core().transfers().held().state(id) == transfers::HeldState::Done;
        let mut candidate = downloaded.then(|| self.client.resolve_playback(id)).flatten();
        if candidate.as_ref().is_some_and(|(target, _)| nori_core::stream::download_name_of(&target.key).is_some()) {
            if let Some(path) = self.store.as_ref().and_then(|s| s.downloaded(&self.client.core().download_name(id))) {
                return Ok(Located { source: Source::File(vec![path]), hint: None, duration_ms, estimated: false, from_second: None });
            }
            candidate = None; // The row survived removal of the file.
        }
        if let Some(file) = try_file.then(|| self.client.file_of(id)).flatten() {
            nori_core::alog::info(&format!("{id} opens from its file"));
            return Ok(Located { hint: Some(file.extension()), source: Source::Opened(Arc::new(move || file.open())), duration_ms, estimated: false, from_second: None });
        }
        let (target, check) = candidate.or_else(|| self.client.resolve(id.clone(), false, self.client.metered()).map(|t| (t, None)))
            .ok_or_else(|| format!("{id}: its source is not the profile's"))?;
        if nori_core::queue::is_radio(&id.id) {
            return Ok(Located { source: Source::Live { url: target.url, bytes: self.bytes.clone() }, hint: None, duration_ms: None, estimated: false, from_second: None });
        }
        // When streaming over a lower-quality download, song.suffix may reflect the probed download
        // (e.g. from the Downloads page) rather than the server's original file.
        let hint = key_format(&target.key)
            .or_else(|| (!downloaded).then(|| song.as_ref().map(|s| s.suffix.clone())).flatten())
            .filter(|s| !s.is_empty());
        let (url, bytes) = (target.url, checked_stream(&self.client, self.bytes.clone(), check));
        // A transcode (its key names the format) starts where it is asked to.
        let from_second = key_format(&target.key).filter(|_| self.client.core().starts_transcodes()).map(|_| crate::FromSecond { url: url.clone(), bytes: bytes.clone() });
        let source = match &self.store {
            Some(store) => Source::Cached { url, bytes, store: store.clone(), key: target.key },
            None => Source::Url { url, bytes },
        };
        Ok(Located { source, hint, duration_ms, estimated: false, from_second })
    }
}

/// A lookup address is only for this queue entry. Never write its bytes into the original
/// track's cache or pass the lookup address to a transport.
pub fn lookup_stream(bytes: Arc<dyn ByteSource>, url: String, resolver: Arc<dyn ResolveStream>) -> Located {
    let source = Source::Url { url, bytes: Arc::new(Resolving::new(bytes, resolver)) };
    Located { source, hint: None, duration_ms: None, estimated: false, from_second: None }
}

impl Library for CoreLibrary {
    fn locate(&mut self, id: &ItemKey) -> Result<Located, String> {
        self.locate_song(id, true)
    }

    fn playback_copy(&mut self, id: &ItemKey) -> Option<Located> {
        match self.client.playback_source(id)? {
            nori_core::PlaybackSource::Indexed(copy) => self.locate(&copy).ok(),
            nori_core::PlaybackSource::Lookup { address, resolver } => Some(lookup_stream(self.bytes.clone(), address, resolver)),
        }
    }

    fn recording_opened(&self, id: &ItemKey, alternate: bool) {
        self.client.recording_opened(id, alternate);
    }

    fn after_file_error(&mut self, id: &ItemKey) -> Option<Located> {
        if !self.client.can_stream_copy(id) { return None; }
        self.locate_song(id, false).ok()
    }

    fn about(&self, id: &ItemKey) -> WindowSong {
        about(self.client.session(), id)
    }

    /// Fetches the core's precache targets except `next` into the store.
    fn ahead(&mut self, next: &ItemKey) {
        let Some(store) = &self.store else { return };
        store.fetch_ahead(self.bytes.clone(), ahead_songs(self.client.precache_now(), next), Some(measuring_ahead(&self.analyses, self.client.session().clone())));
    }

    fn cancel_ahead(&mut self) {
        if let Some(store) = &self.store {
            store.fetch_ahead(self.bytes.clone(), Vec::new(), None);
        }
    }

    fn taker(&self, id: &ItemKey, hint: Option<&str>) -> Option<Listening> {
        self.analyses.measure_as_it_comes(id, hint, false)
    }

    fn is_provider(&self, id: &ItemKey) -> bool {
        self.client.is_provider(id)
    }

    fn target_kbps(&self, id: &ItemKey) -> Option<u32> {
        let (target, _) = self.client.resolve_playback(id)?;
        key_bit_rate(&target.key)
    }

    fn source_key(&self, id: &ItemKey) -> Option<String> {
        self.client.download_choice_key(id)
    }

    fn fallback(&self, id: &ItemKey) -> Option<Vec<std::path::PathBuf>> {
        let store = self.store.as_ref()?;
        let name = {
            let held = self.client.core().transfers().held();
            (held.state(id) == transfers::HeldState::Done).then(|| held.name(id))
        };
        // Cached at another quality, it plays too when the stream fails.
        name.and_then(|n| store.downloaded(&n)).or_else(|| store.peek(&self.client.core().cached_copy(id)?)).map(|p| vec![p])
    }

    fn forget(&mut self, id: &ItemKey) {
        let Some(store) = &self.store else { return };
        let Some((target, _)) = self.client.resolve_playback(id) else { return };
        if nori_core::stream::download_name_of(&target.key).is_some() {
            return;
        }
        if store.peek(&target.key).is_some() {
            nori_core::alog::info(&format!("{id} is fetched anew: its stream cache entry {} goes", target.key));
            store.drop_cached(&[target.key]);
        }
    }
}

/// Only legacy downloads without an indexed original need a lookup. It runs once on
/// the loader thread, so opening the next song cannot block the output thread.
pub fn checked_stream(client: &Arc<Client>, bytes: Arc<dyn ByteSource>, check: Option<nori_core::stream::LegacyCheck>) -> Arc<dyn ByteSource> {
    let Some(check) = check else { return bytes };
    Arc::new(CheckedStream { client: client.clone(), bytes, check, improves: Default::default() })
}

struct CheckedStream {
    client: Arc<Client>,
    bytes: Arc<dyn ByteSource>,
    check: nori_core::stream::LegacyCheck,
    improves: std::sync::OnceLock<bool>,
}

impl ByteSource for CheckedStream {
    fn open(&self, url: &str, from: u64) -> Result<crate::source::Body, OpenError> {
        self.open_cancellable(url, None, from, &crate::source::Cancel::new())
    }

    fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &crate::source::Cancel) -> Result<crate::source::Body, OpenError> {
        if !self.improves.get_or_init(|| nori_core::transport::block_on(self.check.improves(&self.client))) {
            return Err(OpenError::Refused("No confirmed improvement over the download".into()));
        }
        if cancel.cancelled() { return Err(OpenError::TimedOut) }
        self.bytes.open_cancellable(url, key, from, cancel)
    }

    fn enter(&self, url: &str, ms: i64, held: std::ops::Range<u64>) -> Option<crate::Entry> {
        self.bytes.enter(url, ms, held)
    }

    fn network_gone(&self, url: &str) -> bool {
        self.bytes.network_gone(url)
    }

    fn forget(&self, url: &str) -> bool {
        self.bytes.forget(url)
    }

    fn files(&self, url: &str) -> Option<Vec<std::path::PathBuf>> {
        self.bytes.files(url)
    }
}

/// `bytes`, opening the stream addresses of `client`'s provider at the URLs they resolve to
/// ([`Resolving`]), a song the server refuses for the profile's login told apart from any other.
pub fn resolving(client: &Arc<Client>, bytes: Arc<dyn ByteSource>) -> Arc<dyn ByteSource> {
    let resolver = client.stream_resolver().unwrap_or_else(|| Arc::new(Urls));
    Arc::new(Resolving { client: Some(client.clone()), ..Resolving::new(bytes, resolver) })
}

/// A server's addresses are URLs already.
struct Urls;

impl ResolveStream for Urls {
    fn resolve(&self, _: &str) -> Option<nori_core::client::NetResult<String>> {
        None
    }

    fn refused(&self, _: &str) -> bool {
        false
    }
}

/// A byte source over a provider's stream addresses: each opens at the URL it resolves to now, on the
/// opening thread. A refused URL is forgotten, so the loader's next try resolves it anew. An address
/// served as an HLS playlist reads as its segments' stream ([`crate::hls`]). Other URLs pass through.
/// Pushed to a platform where nothing blocks (the web), each open resolves on its events instead.
#[derive(Clone)]
pub struct Resolving {
    bytes: Arc<dyn ByteSource>,
    resolver: Arc<dyn ResolveStream>,
    playlists: Playlists,
    moved: Moved,
    /// Asks a server that refused a song about the login.
    client: Option<Arc<Client>>,
}

/// The addresses a body read refused with another way to the song left: their next open is
/// [`OpenError::Moved`].
type Moved = Arc<Mutex<HashSet<String>>>;

/// `resolver` told that `address` was refused; marked in `moved` when another way to the song is left.
fn refused_reading(resolver: &dyn ResolveStream, moved: &Moved, address: &str) {
    if resolver.refused(address) {
        moved.lock().insert(address.to_string());
    }
}

/// The addresses lately served as HLS playlists, newest last, with what was learned of them.
type Playlists = Arc<Mutex<Vec<(String, Arc<hls::Playlist>)>>>;

/// Playlists kept: the songs playing and coming up, and those looked at meanwhile. A song entered at a segment
/// can't go on without its own.
const PLAYLISTS_KEPT: usize = 32;

/// Past this a stream's answer is logged: at a song's start it is what the listener waits for.
const SLOW_ANSWER: std::time::Duration = std::time::Duration::from_secs(1);

impl ByteSource for Resolving {
    fn open(&self, url: &str, from: u64) -> Result<crate::source::Body, OpenError> {
        self.open_cancellable(url, None, from, &crate::source::Cancel::new())
    }

    fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &crate::source::Cancel) -> Result<crate::source::Body, OpenError> {
        let asked = nori_time::Instant::now();
        let opened = match self.open_resolved(url, key, from, cancel) {
            Err(e) if e.refusal() && !cancel.cancelled() => Err(nori_core::transport::block_on(self.meant(url, e))),
            opened => opened,
        };
        let waited = asked.elapsed();
        if waited >= SLOW_ANSWER {
            let kind = if url.contains("id=ext-") { "not on the server yet" } else { "on the server" };
            nori_core::alog::info(&format!("a stream took {} ms to answer from byte {from}, {kind}: {}", waited.as_millis(), if opened.is_ok() { "opened" } else { "failed" }));
        }
        opened
    }

    // A group can sit beneath a playback resolver. The URL of a part is
    // already resolved, and the default open_cancellable would drop its end.
    fn open_part(&self, url: &str, key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<crate::source::Body, OpenError> {
        self.bytes.open_part(url, key, from, end, cancel)
    }

    fn open_live(&self, url: &str, cancel: &Cancel) -> Result<(crate::source::Body, Option<usize>), String> {
        match self.resolver.live(url) {
            Some(reader) => Ok((crate::source::Body { start: 0, len: None, reader }, None)),
            None => self.bytes.open_live(url, cancel),
        }
    }

    fn whole(&self, url: &str) -> bool {
        self.resolver.whole(url) || self.bytes.whole(url)
    }

    fn enter(&self, url: &str, ms: i64, held: std::ops::Range<u64>) -> Option<crate::Entry> {
        self.playlist(url).filter(|p| !p.refused.load(Ordering::Relaxed))?.enter(ms, held)
    }

    fn network_gone(&self, url: &str) -> bool {
        self.bytes.network_gone(url)
    }

    fn forget(&self, url: &str) -> bool {
        self.bytes.forget(url)
    }

    fn files(&self, url: &str) -> Option<Vec<std::path::PathBuf>> {
        self.bytes.files(url)
    }

    fn push(&self, fill: crate::source::Filling) -> Option<crate::source::Filling> {
        // Given back, the loader's thread opens through this source, which resolves.
        self.bytes.push(fill.resolved_by(Some(Arc::new(self.clone())))).map(|fill| fill.resolved_by(None))
    }

    fn push_live(&self, tuning: crate::source::Tuning) -> Option<crate::source::Tuning> {
        self.bytes.push_live(tuning.resolved_by(Some(Arc::new(self.clone())))).map(|t| t.resolved_by(None))
    }

    fn peer_song(&self, url: &str) -> Option<nori_core::remote::PeerSong> {
        self.client.as_ref()?.peer_song(url)
    }

    fn resolve(&self, url: &str) -> Result<String, OpenError> {
        match self.resolver.resolve(url) {
            Some(served) => served.map_err(provider_error),
            None => Ok(url.to_string()),
        }
    }

    fn refused(&self, url: &str) -> bool {
        self.resolver.refused(url)
    }

    fn unavailable(&self, url: &str) -> bool {
        self.resolver.unavailable(url)
    }

    fn meant<'a>(&'a self, url: &'a str, e: OpenError) -> std::pin::Pin<Box<dyn std::future::Future<Output = OpenError> + Send + 'a>> {
        Box::pin(async move {
            let Some(client) = &self.client else { return e };
            match client.login_at(url).await {
                Login::Taken => e,
                Login::Refused => OpenError::SignIn,
                Login::Locked => OpenError::Locked,
            }
        })
    }
}

impl Resolving {
    /// `url` opened at what it resolves to now; a refusal with another way to the song left is
    /// [`OpenError::Moved`], also when a body read before was refused that way.
    fn open_resolved(&self, url: &str, key: Option<&str>, from: u64, cancel: &crate::source::Cancel) -> Result<crate::source::Body, OpenError> {
        if self.moved.lock().remove(url) {
            return Err(OpenError::Moved);
        }
        let Some(served) = self.resolver.resolve(url) else {
            // No byte of a segment's own is asked for elsewhere.
            return if from < APART { self.bytes.open_cancellable(url, key, from, cancel) } else { Err(OpenError::Moved) };
        };
        let served = served.map_err(provider_error)?;
        let opened = if let Some(song) = self.peer_song(&served) {
            PeerReader::open(song, from, cancel)
        } else if served.starts_with("nori-peer:") {
            Err(OpenError::Failed("Jam peer disconnected".into()))
        } else if let Some(parts) = self.resolver.parts(url).filter(|p| from < p.len) {
            self.open_parts(url, &served, key, from, parts, cancel)
        } else {
            self.open_whole(url, &served, key, from, cancel)
        };
        match opened {
            Err(e) if e.refusal() && self.resolver.refused(url) => Err(OpenError::Moved),
            Err(e) if e.unavailable() && (!cancel.cancelled() || cancel.timed_out()) && self.resolver.unavailable(url) => Err(OpenError::Moved),
            opened => opened,
        }
    }
}

/// Pull on the loader thread, never the sound card. A far seek opens a fresh range.
struct PeerReader {
    song: nori_core::remote::PeerSong,
    cancel: Cancel,
    next: u64,
    total: Option<u64>,
    part: std::io::Cursor<Vec<u8>>,
}

impl PeerReader {
    fn open(song: nori_core::remote::PeerSong, start: u64, cancel: &Cancel) -> Result<crate::source::Body, OpenError> {
        let mut reader = Self { song, cancel: cancel.clone(), next: start, total: None, part: Default::default() };
        reader.fill().map_err(|e| match e {
            nori_core::remote::PeerFailure::Denied => OpenError::Refused("Jam range denied".into()),
            _ if cancel.cancelled() => OpenError::TimedOut,
            _ => OpenError::Failed("Jam peer unavailable".into()),
        })?;
        Ok(crate::source::Body { start, len: reader.total, reader: Box::new(reader) })
    }

    fn fill(&mut self) -> Result<(), nori_core::remote::PeerFailure> {
        let (part, total) = self.song.blocking_read(self.next, |stop| self.cancel.on_cancel(stop))?;
        self.next += part.len() as u64;
        self.total = total;
        self.part = std::io::Cursor::new(part);
        Ok(())
    }
}

impl std::io::Read for PeerReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !buf.is_empty() && self.part.position() == self.part.get_ref().len() as u64 && self.total != Some(self.next) {
            self.fill().map_err(|_| std::io::Error::other("Jam peer disconnected"))?;
        }
        self.part.read(buf)
    }
}

/// Why a provider gave no URL, as an open's failure: only a request that never came back is the network's.
fn provider_error(e: nori_core::transport::NetError) -> OpenError {
    match e {
        nori_core::transport::NetError::Transport { .. } => OpenError::Failed(e.to_string()),
        nori_core::transport::NetError::Http { status: 401 } => OpenError::SignIn,
        nori_core::transport::NetError::Http { status } => OpenError::Status(status),
        _ => OpenError::Refused(e.to_string()),
    }
}

impl Resolving {
    pub fn new(bytes: Arc<dyn ByteSource>, resolver: Arc<dyn ResolveStream>) -> Resolving {
        Resolving { bytes, resolver, playlists: Arc::default(), moved: Arc::default(), client: None }
    }

    /// The playlist `address` was lately served as.
    fn playlist(&self, address: &str) -> Option<Arc<hls::Playlist>> {
        self.playlists.lock().iter().find(|(a, _)| a == address).map(|(_, p)| p.clone())
    }

    /// `address` (served at `served`) from byte `from` in one request, or as its segments when it is an
    /// HLS playlist: one whose path ends in `.m3u8`, read outside the cache, or a body from the start that
    /// begins as a playlist does, whose copy the client's cache then drops.
    fn open_whole(&self, address: &str, served: &str, key: Option<&str>, from: u64, cancel: &crate::source::Cancel) -> Result<crate::source::Body, OpenError> {
        let refused = match self.playlist(address) {
            Some(playlist) if !playlist.refused.load(Ordering::Relaxed) => return Ok(self.segments(address, playlist, from, cancel)),
            previous => previous,
        };
        let path = served.split(['?', '#']).next().unwrap_or_default();
        // The resume byte belongs to the audio. Refresh even an unnamed playlist from its start.
        let plain = refused.is_some() || path.ends_with(".m3u8");
        // A byte of a segment's own is no byte of a file.
        let asked = if from < APART { from } else { 0 };
        let body = if plain { self.bytes.open_plain(served, 0, cancel) } else { self.bytes.open_cancellable(served, key, asked, cancel) };
        let body = body.inspect_err(|e| {
            if let OpenError::Status(status) = e {
                nori_core::alog::info(&format!("a resolved stream returned HTTP {status}"));
            } else {
                nori_core::alog::info("a resolved stream could not be opened");
            }
        })?;
        if body.start != 0 {
            return Ok(body);
        }
        let mut head = Vec::with_capacity(hls::MARK.len());
        let mut reader = body.reader;
        reader.by_ref().take(hls::MARK.len() as u64).read_to_end(&mut head).map_err(|e| OpenError::Failed(e.to_string()))?;
        if head != hls::MARK {
            if let Some(previous) = &refused {
                // The provider now serves a file. Its bytes need not line up with the segments.
                self.playlists.lock().retain(|(_, p)| !Arc::ptr_eq(p, previous));
            }
            if from >= APART || (refused.is_some() && from > 0) {
                return Err(OpenError::Moved);
            }
            let reader = Box::new(std::io::Cursor::new(head).chain(reader));
            return Ok(crate::source::Body { reader, ..body });
        }
        // A read cut short is the network's, tried again; a playlist that can't be played is refused.
        let mut text = head;
        reader.take(hls::MOST).read_to_end(&mut text).map_err(|e| OpenError::Failed(e.to_string()))?;
        let playlist = hls::Playlist::parse(&String::from_utf8_lossy(&text), served).map_err(|e| OpenError::Refused(format!("Could not play the HLS playlist: {e}")))?;
        if !plain {
            // Its text went into the client's cache as the song's; the song is its segments.
            self.bytes.forget(address);
        }
        let playlist = Arc::new(playlist);
        let mut kept = self.playlists.lock();
        let before = kept.iter().position(|(a, _)| a == address).map(|k| kept.remove(k).1);
        kept.push((address.to_string(), playlist.clone()));
        let over = kept.len().saturating_sub(PLAYLISTS_KEPT);
        kept.drain(..over);
        drop(kept);
        // A segment's own bytes go on only among the same segments.
        if from >= APART && !before.is_some_and(|b| playlist.cuts_as(&b)) {
            return Err(OpenError::Moved);
        }
        Ok(self.segments(address, playlist, from, cancel))
    }

    /// `playlist`'s stream from byte `from`. A refused segment marks the playlist for refresh and
    /// reports the address refused, so the loader's next open resolves a new one.
    fn segments(&self, address: &str, playlist: Arc<hls::Playlist>, from: u64, cancel: &crate::source::Cancel) -> crate::source::Body {
        let (resolver, refused_list, moved, address) = (self.resolver.clone(), playlist.clone(), self.moved.clone(), address.to_string());
        let refused = Box::new(move || {
            refused_list.refused.store(true, Ordering::Relaxed);
            refused_reading(&*resolver, &moved, &address);
        });
        let len = playlist.len().filter(|_| from < APART);
        crate::source::Body { start: from, len, reader: Box::new(hls::Segments::new(self.bytes.clone(), playlist, from, cancel.clone(), refused)) }
    }

    /// `address` (served at `served`) from byte `from` as one body read a part at a time.
    fn open_parts(&self, address: &str, served: &str, key: Option<&str>, from: u64, parts: StreamParts, cancel: &crate::source::Cancel) -> Result<crate::source::Body, OpenError> {
        let end = parts.len.min(from + parts.most);
        let first = self.bytes.open_part(served, key, from, end, cancel)?;
        // A server ignoring the range may send the whole stream. Check the
        // advertised length even then: a repeated first chunk also starts at 0.
        let end = if first.start == from {
            end
        } else if first.start == 0 && first.len.is_none_or(|len| len == parts.len) {
            parts.len
        } else {
            return Err(OpenError::Refused(format!("a part asked from byte {from} came from {}", first.start)));
        };
        let reader = Parts {
            bytes: self.bytes.clone(),
            resolver: self.resolver.clone(),
            moved: self.moved.clone(),
            address: address.to_string(),
            key: key.map(str::to_string),
            cancel: cancel.clone(),
            parts,
            at: first.start,
            end,
            body: first.reader,
        };
        Ok(crate::source::Body { start: first.start, len: Some(parts.len), reader: Box::new(reader) })
    }
}

/// A stream asked for a part at a time ([`ResolveStream::parts`]), read as one body: at each part's end
/// the next is asked for, at the URL the address resolves to then.
struct Parts {
    bytes: Arc<dyn ByteSource>,
    resolver: Arc<dyn ResolveStream>,
    moved: Moved,
    address: String,
    key: Option<String>,
    cancel: crate::source::Cancel,
    parts: StreamParts,
    /// The next byte read.
    at: u64,
    /// Where the open part ends.
    end: u64,
    body: Box<dyn std::io::Read + Send>,
}

impl std::io::Read for Parts {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.at == self.end {
            if self.at >= self.parts.len {
                return Ok(0);
            }
            let served = self.resolver.resolve(&self.address).unwrap_or_else(|| Ok(self.address.clone())).map_err(|e| std::io::Error::other(e.to_string()))?;
            let end = self.parts.len.min(self.at + self.parts.most);
            let next = self.bytes.open_part(&served, self.key.as_deref(), self.at, end, &self.cancel).map_err(|e| {
                if e.refusal() {
                    refused_reading(&*self.resolver, &self.moved, &self.address);
                }
                std::io::Error::other(e.to_string())
            })?;
            if next.start != self.at {
                refused_reading(&*self.resolver, &self.moved, &self.address);
                return Err(std::io::Error::other(format!("a part asked from byte {} came from {}", self.at, next.start)));
            }
            (self.body, self.end) = (next.reader, end);
        }
        let want = buf.len().min((self.end - self.at) as usize);
        let n = self.body.read(&mut buf[..want])?;
        // Let the provider replace a mirror that stopped making progress.
        if n == 0 {
            if !self.cancel.cancelled() {
                refused_reading(&*self.resolver, &self.moved, &self.address);
            }
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, format!("a part ended at byte {} of {}", self.at, self.end)));
        }
        self.at += n as u64;
        Ok(n)
    }
}

/// The songs of `fetch` to fetch ahead, less `next` (the engine's loader fetches it).
pub fn ahead_songs(fetch: Vec<nori_core::stream::Fetch>, next: &ItemKey) -> Vec<AheadSong> {
    fetch.into_iter().filter(|f| f.id != *next).map(|f| AheadSong { id: f.id, url: f.url, key: f.key }).collect()
}

/// Measures each song fetched ahead as it arrives ([`Analyses::measure_as_it_comes`]); the fetch may wait
/// for it.
pub fn measuring_ahead(analyses: &Arc<Analyses>, session: Arc<Session>) -> Takers {
    let analyses = analyses.clone();
    Arc::new(move |song: &AheadSong| analyses.measure_as_it_comes(&song.id, key_format(&song.key).or_else(|| session.song(&song.id).map(|s| s.suffix)).as_deref(), true))
}

/// What the planner and seek bar know of `id`, from `session`'s songs.
pub fn about(session: &Session, id: &ItemKey) -> WindowSong {
    nori_core::queue::window_song_of(session.song(id).as_ref(), id)
}

/// What the user agreed to when submitting these downloads, independent of the current network.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MobileData {
    Unapproved,
    Approved,
}

/// Runs the core's download queue: fetches pending songs whole into the store, a few at a time, oldest
/// first, each taking up what an earlier run left of it at the same quality. Progress is the core's
/// (`transfers`). Threads live only while there is work: with no network the songs wait, and nothing runs until
/// [`Downloader::network_back`].
pub struct Downloader {
    client: Arc<Client>,
    bytes: Arc<dyn ByteSource>,
    store: Arc<Store>,
    analyses: Arc<Analyses>,
    /// Watches the requests: one that goes silent is called off.
    fetching: Arc<Fetching>,
    work: Mutex<Work>,
    /// Some song being fetched was stopped ([`Work::stopped`]): read on every chunk, so the lock is taken
    /// only then.
    stopping: AtomicBool,
    /// Ends a wait between two tries ([`Downloader::again`]).
    woken: Condvar,
}

#[derive(Default)]
struct Work {
    running: usize,
    /// Being fetched, and failed this run (tried again only when asked again).
    busy: HashSet<ItemKey>,
    failed: HashSet<ItemKey>,
    /// The sources ([`ItemKey::source`]) that failed with no network there: their songs wait for it. By
    /// source, as one may be on this computer and need none.
    away: HashSet<Option<String>>,
    /// Those the network came back for and that have not answered since, each with its tries. One song of
    /// each is asked for until then.
    returning: HashMap<Option<String>, usize>,
    /// Where each source was last asked for a song: what tells whether a network is missing for it.
    asked_at: HashMap<Option<String>, String>,
    /// Songs at once, and whether the current network is metered.
    slots: usize,
    metered: bool,
    /// Only these unfinished songs may use mobile data, even when workers reread the queue.
    mobile: HashSet<ItemKey>,
    /// Being fetched when they were stopped ([`Downloader::stop`]): they end at once.
    stopped: HashSet<ItemKey>,
    /// The requests of those being fetched.
    asking: HashMap<ItemKey, Cancel>,
    /// Unfinished ones, oldest first, as read when the workers started or last ran out.
    waiting: VecDeque<ItemKey>,
    /// A single local mover drains settled songs without using a network slot.
    moving: Option<VecDeque<String>>,
    /// The parts on disk as the workers started; None until one looks.
    parts: Option<Arc<Vec<PathBuf>>>,
    threads: Vec<JoinHandle<()>>,
}

impl Work {
    fn allowed(&self, id: &ItemKey) -> bool {
        !self.metered || self.mobile.contains(id)
    }

    /// Requests to cancel outside the lock after a switch to mobile data.
    fn held_requests(&self) -> Vec<Cancel> {
        self.asking.iter().filter(|(id, _)| !self.allowed(id)).map(|(_, request)| request.clone()).collect()
    }

    /// Whether `id`'s source is asked for another song now.
    fn reachable(&self, id: &ItemKey) -> bool {
        !self.away.contains(&id.source) && !(self.returning.contains_key(&id.source) && self.busy.iter().any(|b| b.source == id.source))
    }

    /// Starts workers until `want` run; one the system refuses ends the try (the next
    /// [`Downloader::start`] tries again).
    fn staff(&mut self, want: usize, mut start: impl FnMut() -> std::io::Result<JoinHandle<()>>) {
        while self.running < want {
            let Ok(t) = start() else { return };
            self.running += 1;
            self.threads.push(t);
        }
    }
}

/// Connections in a row that bring no bytes before a download fails.
const DOWNLOAD_TRIES: u32 = 3;
const DOWNLOAD_CHUNK: usize = 64 * 1024;
/// How long a download's connection may bring nothing before it is made anew, ms.
const DOWNLOAD_STALL_MS: u64 = 30_000;
/// The waits between tries once the network is back, ms: its address comes first, its route and name
/// servers a moment later. After them the source is taken as it is.
const RETURN_WAITS_MS: [u64; 4] = [500, 1_000, 2_000, 4_000];

/// Settles how `core`'s downloads from before 1.3 are named (`Core::download_names_settled`), by the names
/// `store` holds: a group saved its members' songs under other names than each member did.
fn settle_names(core: &Core, store: &Store) {
    let names = core.download_names_unsettled();
    if names.is_empty() {
        return;
    }
    let saved = store.saved_downloads();
    let present = names.into_iter().filter(|n| saved.has(&n.name, n.whole)).collect();
    if let Err(e) = core.download_names_settled(present) {
        nori_core::alog::info(&format!("downloads: their names are not settled: {e}"));
    }
}

impl Downloader {
    /// Downloads for `client`'s core; saved songs are read back through `analyses` from `store`.
    pub fn new(client: Arc<Client>, bytes: Arc<dyn ByteSource>, store: Arc<Store>, analyses: Arc<Analyses>) -> Arc<Downloader> {
        settle_names(client.core(), &store);
        analyses.install(Box::new(StoreShelf { analyses: Arc::downgrade(&analyses), store: store.clone() }));
        Arc::new(Downloader { client, bytes, store, analyses, fetching: Arc::default(), work: Mutex::default(), stopping: AtomicBool::new(false), woken: Condvar::new() })
    }

    /// Stops fetching `ids`, whose rows are already gone: one arriving is called off, its part kept for a
    /// later try; the others are no longer in the queue.
    pub fn stop(&self, ids: &[ItemKey]) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let stopped = self.store.stopped_transfers(self.core(), ids);
        let mut w = self.work.lock();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(thread) = stopped {
            w.threads.push(thread);
        }
        for id in ids {
            w.mobile.remove(id);
        }
        let arriving: Vec<ItemKey> = ids.iter().filter(|id| w.busy.contains(*id)).cloned().collect();
        if arriving.is_empty() {
            return;
        }
        self.stopping.store(true, Ordering::Relaxed);
        let requests: Vec<Cancel> = arriving.iter().filter_map(|id| w.asking.get(id).cloned()).collect();
        w.stopped.extend(arriving);
        drop(w);
        self.woken.notify_all();
        requests.iter().for_each(Cancel::close);
    }

    /// Whether `id` was stopped while it was fetched.
    fn stopped(&self, id: &ItemKey) -> bool {
        self.stopping.load(Ordering::Relaxed) && self.work.lock().stopped.contains(id)
    }

    fn core(&self) -> &Arc<Core> {
        self.client.core()
    }

    /// Starts the whole queue, including earlier failures, `slots` songs at a time.
    pub fn start(self: &Arc<Self>, slots: usize) {
        let mut w = self.work.lock();
        let pending = self.pending();
        w.failed.clear();
        w.metered = self.client.metered();
        if w.metered {
            w.mobile.extend(pending.iter().cloned());
        }
        self.start_pending(&mut w, slots, pending);
    }

    /// Starts pending work, applying the caller's retry and mobile data choices only to the submitted songs.
    pub fn start_queued(self: &Arc<Self>, slots: usize, queued: &transfers::DownloadQueued, mobile: MobileData) {
        let mut w = self.work.lock();
        w.metered = self.client.metered();
        // A playlist refresh can add a removed song back. Consent belongs to the old row.
        if mobile == MobileData::Unapproved {
            for id in &queued.fresh {
                w.mobile.remove(id);
            }
        }
        for id in queued.again.iter().chain(&queued.fresh) {
            w.failed.remove(id);
            if mobile == MobileData::Approved {
                w.mobile.insert(id.clone());
            }
        }
        // The new network may already be visible before its change notification arrives.
        let requests = w.held_requests();
        self.start_pending(&mut w, slots, self.pending());
        drop(w);
        requests.iter().for_each(Cancel::close);
    }

    fn start_pending(self: &Arc<Self>, w: &mut Work, slots: usize, mut pending: Vec<ItemKey>) {
        w.away.clear();
        w.returning.clear();
        w.slots = slots.max(1);
        // Failed rows are unfinished too. Marking them queued would erase their failure reasons.
        let now = nori_core::db::now_ms();
        self.core().transfers().with(|t| t.follow_pending(&pending, |id| !w.failed.contains(id) && !w.busy.contains(id), now));
        // The progress also covers songs waiting for Wi-Fi, including after a profile opens.
        pending.retain(|id| !w.failed.contains(id) && w.allowed(id));
        self.go(w, pending);
    }

    /// Puts workers on `pending`, up to the slots.
    fn go(self: &Arc<Self>, w: &mut Work, pending: Vec<ItemKey>) {
        w.parts = None;
        w.threads.retain(|t| !t.is_finished());
        w.staff(w.slots.min(pending.len()), || {
            let me = self.clone();
            std::thread::Builder::new().name("nori-download".into()).spawn(move || me.run())
        });
        w.waiting = pending.into();
    }

    /// The network changed: the songs waiting for it go on, each from the byte it broke at; those that failed
    /// stay failed. Downloads begun on an unmetered network wait for one: nobody agreed to mobile data.
    /// Those being fetched as the device moved from one straight to mobile data are called off and wait too.
    /// Returns whether any go on.
    pub fn network_back(self: &Arc<Self>) -> bool {
        let mut w = self.work.lock();
        if w.running == 0 && w.away.is_empty() && w.returning.is_empty() && !w.metered {
            return false;
        }
        let was_metered = w.metered;
        w.metered = self.client.metered();
        let wifi_back = was_metered && !w.metered;
        let requests = w.held_requests();
        if w.away.is_empty() && w.returning.is_empty() && !wifi_back && requests.is_empty() {
            return false;
        }
        // A server can have both songs waiting for Wi-Fi and approved songs waiting for a route.
        let pending = self.pending();
        let resumes = |id: &ItemKey| {
            let held = wifi_back && !w.mobile.contains(id);
            !w.failed.contains(id) && w.allowed(id) && (held || w.away.contains(&id.source) || w.returning.contains_key(&id.source))
        };
        w.returning = pending.iter().filter(|id| resumes(id)).map(|id| (id.source.clone(), 0)).collect();
        w.away.clear();
        let goes = !w.returning.is_empty();
        if goes {
            self.go(&mut w, pending);
        }
        drop(w);
        self.woken.notify_all();
        requests.iter().for_each(Cancel::close);
        goes
    }

    /// Whether songs wait for a network and nothing is fetched meanwhile.
    pub fn waiting(&self) -> bool {
        let w = self.work.lock();
        w.running == 0 && (!w.away.is_empty() || w.metered && self.core().transfers().with(|t| t.fetching()))
    }

    /// Reads back from disk the downloaded songs lacking a measurement (`Core::download_unanalysed`);
    /// how many were queued.
    pub fn measure_saved(&self) -> u32 {
        let core = self.core();
        let ids = core.download_unanalysed().unwrap_or_default();
        self.analyses.analyse(ids)
    }

    /// Blocks until nothing is left to fetch or read back.
    pub fn wait(&self) {
        loop {
            let Some(t) = self.work.lock().threads.pop() else { break };
            let _ = t.join();
        }
        self.analyses.wait();
    }

    /// Unfinished downloads, oldest first.
    fn pending(&self) -> Vec<ItemKey> {
        let mut ids = self.core().download_ids(false).unwrap_or_default();
        ids.reverse();
        ids
    }

    fn take(&self) -> Option<ItemKey> {
        let mut w = self.work.lock();
        let left = |w: &mut Work| {
            while let Some(id) = w.waiting.pop_front() {
                let open = !w.busy.contains(&id) && !w.failed.contains(&id) && w.allowed(&id) && w.reachable(&id);
                if open && self.core().transfers().held().state(&id) == transfers::HeldState::Pending {
                    return Some(id);
                }
            }
            None
        };
        // Read again once they ran out: some may have come meanwhile.
        let id = left(&mut w).or_else(|| {
            w.waiting = self.pending().into();
            left(&mut w)
        });
        match &id {
            Some(id) => {
                w.busy.insert(id.clone());
            }
            None => w.running -= 1,
        }
        id
    }

    /// Whether a try that ended with `failure` leaves `id`'s source waiting for the network. A source already
    /// waiting, or just called back, is so for the songs it was fetching then too.
    fn waits(&self, w: &Work, id: &ItemKey, failure: transfers::DownloadFailure) -> bool {
        use transfers::DownloadFailure as Failure;
        matches!(failure, Failure::Network | Failure::Timeout) && (w.away.contains(&id.source) || w.returning.contains_key(&id.source) || w.asked_at.get(&id.source).is_some_and(|url| self.bytes.network_gone(url)))
    }

    /// Whether to ask for `id` again after `failure` (None: it came), once a moment passed: its source's
    /// network just came back and may not be all there yet. An answer of the source, or the last try, ends
    /// that and puts its other songs on the free slots.
    fn again(self: &Arc<Self>, id: &ItemKey, failure: Option<transfers::DownloadFailure>) -> bool {
        let mut w = self.work.lock();
        // A canceled or unapproved probe leaves the next song to find out whether the network is back.
        if w.stopped.contains(id) || !w.allowed(id) {
            return false;
        }
        let Some(tries) = w.returning.get_mut(&id.source) else { return false };
        if let (Some(transfers::DownloadFailure::Network), Some(wait)) = (failure, RETURN_WAITS_MS.get(*tries)) {
            *tries += 1;
            self.woken.wait_for(&mut w, std::time::Duration::from_millis(*wait));
            return !w.stopped.contains(id) && !w.away.contains(&id.source) && w.allowed(id);
        }
        w.returning.remove(&id.source);
        if failure.is_some_and(|f| self.waits(&w, id, f)) {
            w.away.insert(id.source.clone());
        }
        let pending = self.pending();
        self.go(&mut w, pending);
        false
    }

    fn run(self: Arc<Self>) {
        while let Some(id) = self.take() {
            let core = self.core();
            let mut part = None;
            let mut fetched = self.fetch(&id, &mut part);
            while self.again(&id, fetched.as_ref().err().map(|(reason, _)| *reason)) {
                fetched = self.fetch(&id, &mut part);
            }
            // The writer's lock is held until the row says the song finished: a writer waiting for it then
            // finds the row done.
            let result = fetched.and_then(|_writing| {
                if self.stopped(&id) {
                    return Err((transfers::DownloadFailure::Other, "Stopped".into()));
                }
                self.probe_saved(core, &id);
                core.download_settle_for_move(vec![id.clone()], vec![true]).map_err(|e| (transfers::DownloadFailure::Storage, e.to_string()))
            });
            let now = nori_core::db::now_ms();
            let mut w = self.work.lock();
            w.busy.remove(&id);
            let cancelled = w.asking.remove(&id).is_some_and(|request| request.closed());
            // Stopped: its row is gone, so there is nothing to settle, and its slot and mark go.
            if w.stopped.remove(&id) {
                self.stopping.store(!w.stopped.is_empty(), Ordering::Relaxed);
                core.transfers().with(|t| _ = t.removed(&id));
                continue;
            }
            if let Err((reason, detail)) = &result {
                nori_core::alog::info(&format!("download {id}: {detail}"));
                // A handoff can hold one song while another from the same server uses mobile data.
                let held = matches!(reason, transfers::DownloadFailure::Network | transfers::DownloadFailure::Timeout) && (cancelled || !w.allowed(&id));
                if held || self.waits(&w, &id, *reason) {
                    if !held && !w.returning.contains_key(&id.source) {
                        w.away.insert(id.source.clone());
                    }
                    core.transfers().with(|t| _ = t.forget(&id));
                    continue;
                }
            }
            w.mobile.remove(&id);
            if let Err((reason, _)) = result {
                w.failed.insert(id.clone());
                core.transfers().with(|t| t.failed(&id, reason, now));
                continue;
            }
            core.transfers().with(|t| t.followed(&id, transfers::COMPLETED, now));
            if let Ok(ready) = result {
                if !ready.is_empty() {
                    self.move_finished(&mut w, ready);
                }
            }
            drop(w);
            self.store.drop_copies(&core.stream_cache_item(id.clone()));
            self.analyses.saved(vec![id]);
        }
    }

    // A bulk move can hold the folder lock for minutes. The download has
    // already settled, so the next network request needn't wait for that lock.
    fn move_finished(self: &Arc<Self>, work: &mut Work, ready: Vec<String>) {
        if let Some(queue) = &mut work.moving {
            queue.extend(ready);
            return;
        }
        let me = self.clone();
        let mover = std::thread::Builder::new().name("nori-move".into()).spawn(move || loop {
            let name = {
                let mut work = me.work.lock();
                let Some(name) = work.moving.as_mut().and_then(VecDeque::pop_front) else {
                    work.moving = None;
                    return;
                };
                name
            };
            if let Err(e) = me.store.resume_moves(Some(&name)) {
                nori_core::alog::info(&format!("moving finished download: {e}"));
            }
        });
        match mover {
            Ok(thread) => {
                work.moving = Some(ready.into());
                work.threads.retain(|t| !t.is_finished());
                work.threads.push(thread);
            }
            Err(e) => nori_core::alog::info(&format!("starting download move: {e}")),
        }
    }

    /// Probes the saved download file for `id` and records its actual file quality on its `downloads` row.
    fn probe_saved(&self, core: &Core, id: &ItemKey) {
        let Some(path) = self.store.downloaded(&core.download_name(id)) else { return };
        let Ok(file) = std::fs::File::open(&path) else { return };
        let duration_s = core.download_duration(id);
        if let Some(fq) = crate::demux::probe_file(Box::new(file), None, duration_s) {
            if let Err(e) = core.download_record_quality(id.clone(), fq) {
                nori_core::alog::info(&format!("download {id}: could not record quality: {e}"));
            }
        }
    }

    /// Fetches `id` whole into the store at the download quality, as its one writer: the writer's lock
    /// ([`Store::download_writing`]) is returned, for the caller to hold until the row is settled. A broken
    /// connection is taken up at once where it broke, until [`DOWNLOAD_TRIES`] in a row bring nothing; a
    /// refused one fails the download until it is requested again, or leaves it waiting where there is
    /// no network ([`Downloader::network_back`]).
    fn fetch(&self, id: &ItemKey, previous: &mut Option<Part>) -> Result<std::fs::File, (transfers::DownloadFailure, String)> {
        use transfers::DownloadFailure as Failure;
        let storage = |e: std::io::Error| (Failure::Storage, format!("Could not save the download: {e}"));
        let now = nori_core::db::now_ms();
        let core = self.core().clone();
        let slot = core.transfers().with(|t| {
            t.followed(id, transfers::DOWNLOADING, now);
            t.open(id, now)
        });
        let quality = core.session.settings.in_effect(|p| nori_core::stream::StreamQuality { bit_rate: p.download.bit_rate.max(0) as u32, format: p.download.format.clone() });
        let name = core.download_name(id);
        // A session closed for another (a group opened over this profile) lets its downloads run on: the
        // song is written by one of them, and the other takes it as done once its row says it finished.
        // Only the row says so: a file of the same name may be another account's song.
        let writing = self.store.download_writing(&name).map_err(storage)?;
        let queued = match core.download_queue_state(id).map_err(|e| (Failure::Storage, e.to_string()))? {
            Some((true, _)) => return Ok(writing),
            Some((false, ts)) => ts,
            None => return Err((Failure::Other, "Stopped".into())),
        };
        let target = transfers::DownloadQuality::format_stored(quality.bit_rate, &quality.format);
        let folder = core.download_destination(id.clone()).map_err(|e| (Failure::Storage, e.to_string()))?;
        let request_key = folder.as_ref().map(|_| format!("{queued} {target}"));
        if let (Some(parent), Some(key)) = (&folder, &request_key) {
            if self.store.recover_download(&name, parent, key).map_err(storage)? {
                return Ok(writing);
            }
        }
        let request = Cancel::stalling_after(&self.fetching, DOWNLOAD_STALL_MS);
        let (parts, approved) = {
            let mut w = self.work.lock();
            // Stop may have found the worker busy before it had a request to cancel.
            if w.stopped.contains(id) {
                return Err((Failure::Other, "Stopped".into()));
            }
            if !w.allowed(id) || w.away.contains(&id.source) {
                return Err((Failure::Network, "Waiting for a network".into()));
            }
            w.asking.insert(id.clone(), request.clone());
            let parts = w.parts.get_or_insert_with(|| Arc::new(self.store.download_parts())).clone();
            (parts, w.mobile.contains(id))
        };
        // Workers can outlive the session receiving network changes. Check the transport before
        // opening or reading again. Only a change to mobile data needs the lock.
        let check_network = || -> Result<(), (Failure, String)> {
            if !approved && self.client.metered() {
                let mut w = self.work.lock();
                if self.client.metered() && !w.mobile.contains(id) {
                    w.metered = true;
                    drop(w);
                    request.close();
                    return Err((Failure::Network, "Waiting for Wi-Fi".into()));
                }
            }
            Ok(())
        };
        // The last try may have added the length to the file name after the workers scanned the folder.
        // Let the store check that part against the current quality again.
        let paths = previous.as_ref().map_or(parts.as_slice(), |p| std::slice::from_ref(&p.path));
        let part = self.store.resume_download(&name, &format!("{}{}", quality.bit_rate, quality.format), folder.as_deref(), paths).map_err(storage)?;
        let part = previous.insert(part);
        let url = self.client.download_target(id.clone(), quality).ok_or_else(|| (Failure::Other, "No download source is available for this song".into()))?.url;
        self.work.lock().asked_at.insert(id.source.clone(), url.clone());
        core.download_record_target(id.clone(), target).map_err(|e| (Failure::Storage, e.to_string()))?;
        let mut chunk = vec![0u8; DOWNLOAD_CHUNK];
        let mut output = crate::store::DownloadWriter::new(&self.store, part, &name, request_key.as_deref()).map_err(storage)?;
        // Measured as it downloads from the first byte; one taken up is measured from the disk later.
        let hint = core.session.song(id).or_else(|| core.download_song(id)).map(|s| s.suffix).filter(|s| !s.is_empty());
        let mut taker = if output.size().map_err(storage)? == 0 { self.analyses.measure_download_as_it_comes(id, hint.as_deref()) } else { None };
        let (mut idle, mut locked) = (0, 0);
        // The furthest any connection got: a rangeless server's file starts over, so its size can shrink.
        let mut furthest = 0;
        // A rejected range needs a full request, but the old bytes are still
        // useful on a later retry if that request brings nothing.
        let mut restart = false;
        loop {
            let have = if restart { 0 } else { output.size().map_err(storage)? };
            furthest = have.max(furthest);
            if let Err(e) = check_network() {
                output.pause().map_err(storage)?;
                return Err(e);
            }
            let body = match open_watched(&*self.bytes, &url, None, have, &request) {
                // A range from another version cannot be appended. A full response can
                // replace the part directly once the first bytes arrive.
                Ok(b) if have > 0 && b.start != 0 && idle < DOWNLOAD_TRIES && output.part.len.zip(b.len).is_some_and(|(then, now)| now > 0 && then != now) => {
                    drop(b);
                    restart = true;
                    (taker, idle, furthest) = (None, idle + 1, 0);
                    continue;
                }
                Ok(b) => b,
                Err(OpenError::Locked) if locked < LOCKED_TRIES && !self.stopped(id) => {
                    locked += 1;
                    if !self.fetching.rest(LOCKED_REST) {
                        std::thread::sleep(LOCKED_REST);
                    }
                    continue;
                }
                // Nothing past what is on disk: complete (a transcode's length was an estimate).
                Err(OpenError::PastEnd { len }) if have > 0 && len.is_none_or(|l| l == have) => return output.finish(&self.store, &name, request_key.as_deref(), |prefix| core.download_layout(id, prefix)).map(|()| writing).map_err(storage),
                // A shorter file than the one begun.
                Err(OpenError::PastEnd { .. }) if have > 0 && idle < DOWNLOAD_TRIES => {
                    restart = true;
                    (taker, idle, furthest) = (None, idle + 1, 0);
                    continue;
                }
                Err(e) => {
                    let reason = match e {
                        OpenError::Status(401 | 407) | OpenError::SignIn => Failure::Authentication,
                        OpenError::Status(403) => Failure::Forbidden,
                        OpenError::Status(404 | 410) => Failure::NotFound,
                        OpenError::Status(408 | 504) | OpenError::TimedOut => Failure::Timeout,
                        OpenError::Status(status) => Failure::Http { status },
                        OpenError::Failed(_) => Failure::Network,
                        _ => Failure::Other,
                    };
                    output.pause().map_err(storage)?;
                    return Err((reason, e.to_string()));
                }
            };
            let append = have > 0 && body.start == have;
            // A server ignoring the range can send an empty response. Keep the part
            // until the replacement's first bytes arrive.
            let start = if append { have } else { 0 };
            let (mut at, mut reader) = (start, body.reader);
            let read_error = loop {
                if let Err(e) = check_network() {
                    output.pause().map_err(storage)?;
                    return Err(e);
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break None,
                    Ok(n) => {
                        if at == start {
                            if !append && have > 0 {
                                taker = None;
                            }
                            restart = false;
                            output.begin(append, body.len).map_err(storage)?;
                        }
                        output.write(&chunk[..n], |prefix| core.download_layout(id, prefix)).map_err(storage)?;
                        if let Some(t) = taker.as_mut() {
                            t.take(&chunk[..n]);
                        }
                        at += n as u64;
                        core.transfers().with(|t| t.note(slot, body.len.unwrap_or(0) as i64, at as i64, nori_core::db::now_ms()));
                        if self.stopped(id) {
                            output.pause().map_err(storage)?;
                            return Err((Failure::Other, "Stopped".into()));
                        }
                    }
                    Err(e) => break Some(e),
                }
            };
            if at > start && read_error.is_none() && body.len.is_none_or(|l| at == l) {
                let kept = output.finish(&self.store, &name, request_key.as_deref(), |prefix| core.download_layout(id, prefix)).map_err(storage);
                if let Some(t) = taker.take() {
                    t.end(kept.is_ok());
                }
                return kept.map(|()| writing);
            }
            // Progress is past every connection before it: one that starts over must get further.
            idle = if at > furthest { 0 } else { idle + 1 };
            furthest = furthest.max(at);
            if idle >= DOWNLOAD_TRIES {
                output.pause().map_err(storage)?;
                return Err(match read_error {
                    Some(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => (Failure::Timeout, "The download timed out".into()),
                    Some(e) => (Failure::Network, format!("The download was interrupted: {e}")),
                    None => (Failure::Network, "The download ended before all bytes arrived".into()),
                });
            }
        }
    }
}

/// Where whole songs are on disk: a client's downloads and stream cache.
pub trait Shelf: Send + Sync {
    /// The files holding all of `id`, in order; None while anything is missing.
    fn whole(&self, id: &ItemKey) -> Option<Whole>;
}

/// A song whole on disk: its files in order, and a container hint when the file alone should not
/// decide (a cache key names it).
pub struct Whole {
    pub files: Vec<std::path::PathBuf>,
    pub hint: Option<String>,
}

/// nori-engine's disk: finished downloads and whole stream cache entries, of the profile `analyses`
/// works for. Weak: the analyses hold their shelf.
struct StoreShelf {
    analyses: std::sync::Weak<Analyses>,
    store: Arc<Store>,
}

impl Shelf for StoreShelf {
    fn whole(&self, id: &ItemKey) -> Option<Whole> {
        let client = self.analyses.upgrade()?.client()?;
        if client.core().transfers().held().state(id) == transfers::HeldState::Done {
            if let Some(p) = self.store.downloaded(&client.core().download_name(id)) {
                return Some(Whole { files: vec![p], hint: None });
            }
        }
        // The current network's quality first, then the other's.
        let metered = client.metered();
        let (key, path) = [metered, !metered].into_iter().find_map(|m| {
            let key = client.resolve(id.clone(), false, m)?.key;
            self.store.peek(&key).map(|p| (key, p))
        })?;
        let hint = key_format(&key).or_else(|| client.session().song(id).map(|s| s.suffix)).filter(|s| !s.is_empty());
        Some(Whole { files: vec![path], hint })
    }
}

/// AutoMix's measuring ahead: upcoming unanalysed songs that are whole on disk are decoded on a
/// lowest-priority thread and their analysis stored, so a transition knows both songs' tempo and beats.
/// Songs not on disk yet are looked at again when one arrives ([`Measurer::arrived`]) or the list
/// changes, never by polling. Turning AutoMix on also checks the two songs of the next mix.
/// The thread lives only while there is news.
///
/// With AutoMix on (and the `neural-beats` feature), the same decode keeps the ends of the
/// current and next song for the rhythm model's intro and outro grids; the model loads when needed and is
/// dropped with the thread.
pub struct Measurer {
    /// The profile to store into, asked per look (a profile switch replaces it).
    pub(crate) analyses: Arc<Analyses>,
    shelf: Box<dyn Shelf>,
    plan: Mutex<Schedule>,
    /// Signalled when the measuring thread ends, for [`Measurer::wait`].
    idle: Condvar,
    /// Bumped when the list changes or beats stop; read per buffer so an unwanted decode stops.
    asked: AtomicU64,
    /// Something was stored since the engine last asked.
    measured: AtomicBool,
    /// Called on the measuring thread whenever something was stored.
    told: Option<Box<dyn Fn() + Send + Sync>>,
    decoded: AtomicU64,
    /// Songs heard for the words of their lyrics (words.rs).
    #[cfg(feature = "neural-beats")]
    pub(crate) words: Mutex<crate::words::Listening>,
}

/// When the measurer looks and at what, apart from threads and the disk.
#[derive(Default)]
struct Schedule {
    /// Each recording with its expected length in ms (0 if unknown).
    songs: Vec<(ItemKey, i64)>,
    /// A queue change or arrival takes precedence over a check of just the next mix.
    pending: Option<Look>,
    /// Whether this queue has been asked for with the beat model.
    beats: bool,
    running: bool,
    engine: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Expected length, bytes on disk and whether the beat model heard that recording.
    tried: HashMap<ItemKey, (i64, u64, bool)>,
    /// What the log last said of a round: unmeasured, asked, not on the device yet.
    said: Option<(usize, usize, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
enum Look {
    Queue,
    Beats,
}

/// Tried songs remembered before those no longer asked for are dropped.
const TRIED_KEPT: usize = 256;

impl Schedule {
    /// The songs to measure, and whether a thread should start.
    fn ask(&mut self, songs: Vec<(ItemKey, i64)>) -> bool {
        if songs != self.songs {
            self.songs = songs;
            self.pending = Some(Look::Queue);
            if self.tried.len() > TRIED_KEPT {
                let songs = &self.songs;
                self.tried.retain(|id, _| songs.iter().any(|(s, _)| s == id));
            }
        }
        self.start()
    }

    fn want_beats(&mut self, beats: bool, asked: &AtomicU64) {
        if self.beats != beats {
            self.beats = beats;
            if !beats {
                asked.fetch_add(1, Ordering::AcqRel);
            }
            if !matches!(self.pending, Some(Look::Queue)) {
                self.pending = beats.then_some(Look::Beats);
            }
        }
    }

    /// A song arrived on disk; returns whether a thread should start.
    fn arrived(&mut self) -> bool {
        self.pending = Some(Look::Queue);
        self.start()
    }

    fn start(&mut self) -> bool {
        if self.running || self.songs.is_empty() || self.pending.is_none() {
            return false;
        }
        self.running = true;
        true
    }

    /// The songs to look at, once per news; None ends the thread.
    fn next(&mut self) -> Option<(Look, Vec<(ItemKey, i64)>)> {
        let Some(look) = self.pending.take().filter(|_| !self.songs.is_empty()) else {
            self.running = false;
            return None;
        };
        let songs = self.batch(&look).to_vec();
        Some((look, songs))
    }

    // A beat-only pass sees just the next mix. Compare the same slice when
    // an arrival asks for a full pass without changing the queue.
    fn batch(&self, look: &Look) -> &[(ItemKey, i64)] {
        match look {
            Look::Queue => &self.songs,
            Look::Beats => &self.songs[..self.songs.len().min(LISTEN_AHEAD)],
        }
    }

    fn wants_beats(&self, entry: &(ItemKey, i64)) -> bool {
        self.beats && self.songs.iter().take(LISTEN_AHEAD).any(|s| s == entry)
    }

    /// Only whole files reach this point. A smaller one can replace stale bytes after
    /// the queue has already announced the new duration.
    fn worth(&self, song: &(ItemKey, i64), bytes: u64, listen: bool) -> bool {
        self.songs.contains(song) && self.tried.get(&song.0).is_none_or(|&(ms, had, heard)| ms != song.1 || bytes != had || (listen && !heard))
    }

    fn tried(&mut self, song: &(ItemKey, i64), bytes: u64, heard: bool) {
        self.tried.insert(song.0.clone(), (song.1, bytes, heard));
    }
}

impl Measurer {
    /// Measures from nori-engine's [`Store`], looking again whenever a cached song becomes whole.
    pub fn new(analyses: Arc<Analyses>, store: Arc<Store>) -> Arc<Measurer> {
        let shelf = StoreShelf { analyses: Arc::downgrade(&analyses), store: store.clone() };
        let m = Measurer::on_shelf(analyses, Box::new(shelf), None);
        let weak = Arc::downgrade(&m);
        store.on_whole(Box::new(move |_| {
            if let Some(m) = weak.upgrade() {
                m.arrived();
            }
        }));
        m
    }

    /// Measures songs `shelf` has whole, storing into the profile `analyses` work for; `told` hears of
    /// each stored song.
    pub fn on_shelf(analyses: Arc<Analyses>, shelf: Box<dyn Shelf>, told: Option<Box<dyn Fn() + Send + Sync>>) -> Arc<Measurer> {
        let m = Arc::new(Measurer { analyses, shelf, plan: Mutex::new(Schedule::default()), idle: Condvar::new(), asked: AtomicU64::new(0), measured: AtomicBool::new(false), told, decoded: AtomicU64::new(0), #[cfg(feature = "neural-beats")] words: Default::default() });
        m.analyses.arrivals.lock().watch(&m);
        #[cfg(feature = "neural-beats")]
        m.hears();
        m
    }

    /// A song was measured elsewhere: replan.
    pub(crate) fn stored_elsewhere(&self) {
        self.measured.store(true, Ordering::Release);
        self.wake_engine();
        if let Some(told) = &self.told {
            told();
        }
    }

    /// Measures `ids` from now on; `wake` wakes the engine when something is stored.
    pub fn update(self: &Arc<Self>, ids: Vec<ItemKey>, wake: Arc<dyn Fn() + Send + Sync>) {
        self.plan.lock().engine = Some(wake);
        self.ask(ids);
    }

    fn wake_engine(&self) {
        let wake = self.plan.lock().engine.clone();
        if let Some(w) = wake {
            w();
        }
    }

    /// Measures `ids` (current song first), replacing the old list; an empty one stops.
    pub fn ask(self: &Arc<Self>, ids: Vec<ItemKey>) {
        #[cfg(feature = "neural-beats")]
        self.hears();
        let client = self.analyses.client();
        let beats = !ids.is_empty() && cfg!(feature = "neural-beats") && client.as_ref().is_some_and(|c| beats_enabled(c.core()));
        let songs = match client {
            Some(client) => client.core().session.durations(ids),
            None => ids.into_iter().map(|id| (id, 0)).collect(),
        };
        let mut plan = self.plan.lock();
        if songs != plan.songs {
            self.asked.fetch_add(1, Ordering::AcqRel);
        }
        plan.want_beats(beats, &self.asked);
        let start = plan.ask(songs);
        drop(plan);
        if start {
            self.spawn();
        }
    }

    /// A song became whole on disk: look again.
    pub fn arrived(self: &Arc<Self>) {
        #[cfg(feature = "neural-beats")]
        {
            self.hears();
            nori_core::words::Ear::listen(self.clone());
        }
        let start = self.plan.lock().arrived();
        if start {
            self.spawn();
        }
    }

    /// Whether the measuring thread runs.
    pub fn busy(&self) -> bool {
        self.plan.lock().running
    }

    /// Blocks until the measuring thread ends.
    pub fn wait(&self) {
        let mut plan = self.plan.lock();
        while plan.running {
            self.idle.wait(&mut plan);
        }
    }

    /// Songs decoded so far.
    pub fn decoded(&self) -> u64 {
        self.decoded.load(Ordering::Relaxed)
    }

    fn spawn(self: &Arc<Self>) {
        let me = self.clone();
        if std::thread::Builder::new().name("nori-measure".into()).spawn(move || me.run()).is_err() {
            self.plan.lock().running = false;
            self.idle.notify_all();
        }
    }

    /// Settings notifications can be coalesced. Remember an off switch the worker saw itself,
    /// even if the next request already has AutoMix back on.
    fn beats_stopped(&self, core: &Core) {
        let mut plan = self.plan.lock();
        if plan.beats {
            plan.want_beats(false, &self.asked);
            // A request to turn it back on may have raced the interrupted read.
            plan.want_beats(beats_enabled(core), &self.asked);
        }
    }

    /// The cache's last event may have found this song still streaming. Check the switch
    /// under the same lock as ask so a quick re-enable cannot miss the skipped read.
    fn streamed(self: &Arc<Self>, core: &Core, id: &ItemKey) {
        let mut plan = self.plan.lock();
        if !plan.songs.iter().take(LISTEN_AHEAD).any(|(song, _)| song == id) {
            return;
        }
        plan.want_beats(beats_enabled(core), &self.asked);
        if plan.beats {
            drop(plan);
            self.arrived();
        }
    }

    fn run(&self) {
        crate::arriving::lower_priority();
        let mut model = Model::new(&self.analyses.models);
        'rounds: loop {
            let Some((look, songs)) = self.plan.lock().next() else {
                self.idle.notify_all();
                return;
            };
            let Some(client) = self.analyses.client() else { continue };
            let core = client.core();
            // A settings change alone brought no new files. Only check the saved grids.
            let missing = match look {
                Look::Queue => core.analysis_missing(songs.iter().map(|(id, _)| id.clone()).collect()).unwrap_or_default(),
                Look::Beats => Vec::new(),
            };
            let near = if beats_enabled(core) {
                listen_to(core, &songs, &missing)
            } else {
                self.beats_stopped(core);
                Vec::new()
            };
            let todo = songs.iter().filter(|(id, _)| missing.contains(id) || near.contains(id));
            let mut waiting = 0;
            for entry @ (id, _) in todo {
                let plan = self.plan.lock();
                // An edit can move a song into the next mix. Take the new order
                // so one decode supplies both its lyrics timing and its beats.
                if plan.pending == Some(Look::Queue) && plan.batch(&look) != songs {
                    continue 'rounds;
                }
                if !missing.contains(id) && !plan.wants_beats(entry) {
                    continue;
                }
                drop(plan);
                // Measured as it arrives: that decode's end is news here.
                if self.analyses.arrivals.lock().has(id) {
                    waiting += 1;
                    continue;
                }
                let Some((song, hint)) = self.on_device(&client, id) else {
                    waiting += 1;
                    continue;
                };
                let bytes = song.byte_len().unwrap_or(0);
                let asked_to_listen = near.contains(id);
                if !self.plan.lock().worth(entry, bytes, asked_to_listen) {
                    continue;
                }
                let listen = model.ready(core, asked_to_listen);
                if asked_to_listen {
                    core.session.planner.set_beats_read(listen);
                    if !listen {
                        self.beats_stopped(core);
                    }
                }
                // Ask again: it may have been measured as it arrived meanwhile.
                let classical = missing.contains(id) && !core.analysis_missing(vec![id.clone()]).unwrap_or_default().is_empty();
                if !classical && !listen {
                    continue;
                }
                self.decoded.fetch_add(1, Ordering::Relaxed);
                let cpu = crate::arriving::thread_cpu_ms();
                let measured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.measure(core, entry, song, hint.as_deref(), classical, listen.then_some(&model))));
                let (stored, heard) = match measured {
                    Ok(Some(result)) => result,
                    Ok(None) => continue,
                    // A song that can't be decoded is not tried again; the ones after it are.
                    Err(p) => {
                        nori_core::alog::info(&format!("measuring {id} ahead: {}", crate::panic_words(&*p)));
                        self.plan.lock().tried(entry, bytes, true);
                        continue;
                    }
                };
                if let (Some(a), Some(b)) = (cpu, crate::arriving::thread_cpu_ms()) {
                    nori_core::alog::info(&format!("measuring {id} ahead from the disk took {} ms of CPU", b.saturating_sub(a)));
                }
                self.plan.lock().tried(entry, bytes, heard);
                if stored && (classical || heard) {
                    self.measured.store(true, Ordering::Release);
                    self.wake_engine();
                    if let Some(told) = &self.told {
                        told();
                    }
                }
            }
            let round = (missing.len(), songs.len(), waiting);
            if self.plan.lock().said.replace(round) != Some(round) {
                nori_core::alog::info(&format!("measuring ahead: {} of {} unmeasured, {waiting} not on the device yet", missing.len(), songs.len()));
            }
        }
    }

    /// Song `id` to read, with its container hint, once all of it is on this device: its own file, as
    /// playback opens it, or what the shelf holds.
    pub(crate) fn on_device(&self, client: &Client, id: &ItemKey) -> Option<(Box<dyn MediaSource>, Option<String>)> {
        if let Some(file) = client.file_of(id) {
            return Some((file.open().ok()?, Some(file.extension())));
        }
        let whole = self.shelf.whole(id)?;
        Some((Box::new(crate::pieces::Pieces::open(&whole.files).ok()?), whole.hint))
    }

    /// A song can stay in the lyrics window after its beat-only decode is canceled.
    fn keep_decoding<'a>(&'a self, entry: &'a (ItemKey, i64), classical: bool) -> impl FnMut() -> bool + 'a {
        let mut asked = None;
        move || {
            let now = self.asked.load(Ordering::Acquire);
            if asked != Some(now) {
                let plan = self.plan.lock();
                let wanted = if classical { plan.songs.contains(entry) } else { plan.wants_beats(entry) };
                if !wanted {
                    return false;
                }
                asked = Some(now);
            }
            true
        }
    }

    /// Returns whether an analysis was stored and whether the model had the song, or None if abandoned.
    fn measure(&self, core: &Core, entry: &(ItemKey, i64), song: Box<dyn MediaSource>, hint: Option<&str>, classical: bool, model: Option<&Model<'_>>) -> Option<(bool, bool)> {
        let (id, expected_ms) = (&entry.0, entry.1);
        let mut wanted = self.keep_decoding(entry, classical);
        let Decoded { stream, ends } = decode(id, "measuring ahead", song, hint, expected_ms, model.is_some(), &mut wanted)?;
        if !wanted() {
            return None;
        }
        if !classical && !beats_enabled(core) {
            self.beats_stopped(core);
            return None;
        }
        let measured = stream.and_then(|stream| self.finish(core, id, stream, expected_ms));
        let stored = measured.is_some();
        let mut heard = model.is_some();
        if let (Some(model), Some(ends), Some(measured)) = (model, ends, measured) {
            // The classical read can finish after a shuffle moved this song
            // outside the pair. Save that work but leave the model free.
            if self.plan.lock().wants_beats(entry) {
                heard = listen_while(core, id, model, ends, measured, || {
                    if !beats_enabled(core) {
                        self.beats_stopped(core);
                        return false;
                    }
                    self.plan.lock().wants_beats(entry)
                });
            } else {
                heard = false;
            }
            crate::arriving::give_memory_back();
        }
        Some((stored, heard))
    }

    /// Stores the analysis of all of `id`; None when it was not stored.
    fn finish(&self, core: &Core, id: &ItemKey, stream: AnalysisStream, expected_ms: i64) -> Option<Measured> {
        let a = core.analysis_finish_whole(id, stream, expected_ms).ok().flatten();
        nori_core::alog::info(&match &a {
            Some(m) => format!("analysed {id} ahead: {}", tempo(&m.track)),
            None => format!("analysed {id} ahead: not stored: not the whole song, or too short"),
        });
        a
    }
}

/// An analysis's tempo, for the log.
pub(crate) fn tempo(t: &TrackAnalysis) -> String {
    format!("{:.2} bpm (conf {:.2}, stab {:.2})", t.bpm, t.bpm_confidence, t.stability)
}

/// One whole-song decode's results: the fed analyser and the kept ends. Neither if not decoded to the end.
pub(crate) struct Decoded {
    pub stream: Option<AnalysisStream>,
    pub ends: Option<Ends>,
}

/// Decodes `id` whole from `song` for the analyser and, if `ends`, the beat model while
/// `go_on` (asked per buffer); None when abandoned. `what` names the work in the log.
pub(crate) fn decode(id: &ItemKey, what: &str, song: Box<dyn MediaSource>, hint: Option<&str>, expected_ms: i64, ends: bool, mut go_on: impl FnMut() -> bool) -> Option<Decoded> {
    let mut left = false;
    let mut stream = None;
    let mut kept = None;
    let mut heard = false;
    let whole = crate::demux::decode_whole(song, hint, |rate, channels, samples| {
        if !go_on() {
            left = true;
            return false;
        }
        heard = true;
        stream.get_or_insert_with(|| AnalysisStream::new(rate, channels, expected_ms.max(0) as u64)).feed_f32(samples);
        if ends {
            kept.get_or_insert_with(|| Ends::new(rate)).feed(samples, channels);
        }
        true
    });
    if left {
        return None;
    }
    if !heard {
        nori_core::alog::info(&format!("{what} {id}: nothing decoded ({})", whole.err().unwrap_or_default()));
        return Some(Decoded { stream: None, ends: None });
    }
    if !matches!(whole, Ok(true)) {
        nori_core::alog::info(&format!("{what} {id}: stopped before its end, not stored"));
        return Some(Decoded { stream: None, ends: None });
    }
    Some(Decoded { stream, ends: kept })
}

// ---- measured as it comes ----

/// The songs being measured as they arrive, and the measurers told when one is stored (or not).
#[derive(Default)]
pub(crate) struct Arrivals {
    songs: Vec<ItemKey>,
    measurers: Vec<std::sync::Weak<Measurer>>,
    /// Songs measured as they arrived and stored.
    stored: u64,
}

impl Arrivals {
    pub(crate) fn has(&self, id: &ItemKey) -> bool {
        self.songs.iter().any(|i| i == id)
    }

    /// Takes `id` on; false when it is being measured already.
    fn begin(&mut self, id: &ItemKey) -> bool {
        if self.has(id) {
            return false;
        }
        self.songs.push(id.clone());
        true
    }

    fn end(&mut self, id: &ItemKey) {
        self.songs.retain(|i| i != id);
    }

    fn watch(&mut self, m: &Arc<Measurer>) {
        self.measurers.retain(|w| w.strong_count() > 0);
        self.measurers.push(Arc::downgrade(m));
    }

    pub(crate) fn measurers(&self) -> Vec<Arc<Measurer>> {
        self.measurers.iter().filter_map(|w| w.upgrade()).collect()
    }
}

/// AutoMix analysis for one client: the songs measured as they arrive, the measurers looking ahead, and
/// the read-back of saved downloads (processing.rs), over the profile `client` gives.
pub struct Analyses {
    client: Box<dyn Fn() -> Option<Arc<Client>> + Send + Sync>,
    pub(crate) arrivals: Mutex<Arrivals>,
    /// Signalled when a song's measuring as it arrives ends, for [`Analyses::wait_arrivals`].
    arrived: Condvar,
    pub(crate) read_back: crate::processing::ReadBack,
    pub(crate) models: Models,
    /// Songs measured as they arrive on the caller's turns, where there are no threads ([`Analyses::turn`]).
    steps: Option<Steps>,
    /// Who reads the ends of a song measured as it came, where the rhythm model runs outside this module.
    reader: std::sync::OnceLock<EndsReader>,
    /// It cannot run here after all.
    no_reader: AtomicBool,
    /// The songs it reads now.
    reading: Mutex<Vec<Reading>>,
    /// Songs read so and stored.
    read: AtomicU64,
}

/// A song measured as it came whose ends are read elsewhere.
struct Reading {
    id: ItemKey,
    request: u64,
    core: Arc<Core>,
    measured: Measured,
    intro: Option<beats::EndRead>,
    outro: Option<beats::EndRead>,
}

/// Songs being read elsewhere kept at once, each about a megabyte. One dropped is listened to again.
const READING_KEPT: usize = 4;

/// The web worker can outlive the profile, and the same song can be handed over again.
static NEXT_READING: AtomicU64 = AtomicU64::new(0);

/// Given the song, request number and cuts. Answer each cut with its request number in [`Analyses::end_read`].
pub type EndsReader = Box<dyn Fn(&ItemKey, u64, Vec<beats::Cut>) + Send + Sync>;

impl Analyses {
    /// Over the profile `client` gives at each use (a profile switch replaces it).
    pub fn new(client: impl Fn() -> Option<Arc<Client>> + Send + Sync + 'static) -> Arc<Analyses> {
        Analyses::made(Box::new(client), None)
    }

    fn made(client: Box<dyn Fn() -> Option<Arc<Client>> + Send + Sync>, steps: Option<Steps>) -> Arc<Analyses> {
        Arc::new(Analyses { client, arrivals: Mutex::default(), arrived: Condvar::new(), read_back: Default::default(), models: Models::default(), steps, reader: Default::default(), no_reader: AtomicBool::new(false), reading: Mutex::default(), read: AtomicU64::new(0) })
    }

    /// Over `client` for good.
    pub fn of(client: Arc<Client>) -> Arc<Analyses> {
        Analyses::new(move || Some(client.clone()))
    }

    /// Over `client`, measuring songs as they arrive on the caller's [`Analyses::turn`]s instead of
    /// threads (an engine its caller drives).
    pub fn on_turns(client: Arc<Client>) -> Arc<Analyses> {
        Analyses::made(Box::new(move || Some(client.clone())), Some(Steps::default()))
    }

    /// Measures a slice of the songs arriving, if one is due ([`Steps::turn`]): ms until the next is.
    pub fn turn(&self) -> Option<i64> {
        self.steps.as_ref()?.turn()
    }

    /// Decodes `song`, all of it here, for `heard` on those turns.
    pub(crate) fn decode_on_turns(&self, song: crate::demux::Decoding, heard: Box<dyn Heard>) {
        if let Some(steps) = &self.steps {
            steps.decode(song, heard);
        }
    }

    /// Has `reader` read the ends of each song measured as it comes while AutoMix is on. Set once, before the first song.
    pub fn read_ends_by(&self, reader: EndsReader) {
        let _ = self.reader.set(reader);
    }

    /// The reader ([`Analyses::read_ends_by`]) cannot run here: no more ends are kept for it.
    pub fn reads_no_ends(&self) {
        self.no_reader.store(true, Ordering::Relaxed);
        self.reading.lock().clear();
    }

    /// Whether the ends of songs are kept for the reader now.
    fn keeps_ends(&self, core: &Core) -> bool {
        self.reader.get().is_some() && !self.no_reader.load(Ordering::Relaxed) && core.session.settings.with_effective(|p| p.auto_mix.on()).unwrap_or(false)
    }

    /// What the reader ([`Analyses::read_ends_by`]) found at one end. Store once it has read both.
    pub fn end_read(&self, request: u64, end: MixEnd, read: beats::EndRead) {
        let mut reading = self.reading.lock();
        let Some(at) = reading.iter().position(|r| r.request == request) else { return };
        match end {
            MixEnd::Intro => reading[at].intro = Some(read),
            MixEnd::Outro => reading[at].outro = Some(read),
        }
        if reading[at].intro.is_none() || reading[at].outro.is_none() {
            return;
        }
        let Reading { id, core, measured, intro, outro, .. } = reading.remove(at);
        drop(reading);
        if let Ok(Some(_)) = core.analysis_read(&id, measured, &intro.unwrap_or_default(), &outro.unwrap_or_default()) {
            self.read.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Has the reader read the ends of `id`, just measured.
    fn read_elsewhere(&self, id: &ItemKey, core: &Arc<Core>, measured: Measured, mut ends: Ends) {
        let Some(read) = self.reader.get() else { return };
        // Read while it came again: that stays.
        if !beats::needs_model(measured.track.intro_grid_source, measured.track.outro_grid_source) {
            return;
        }
        let cuts = ends.cuts(&measured.track);
        // An end with too little in it to read is done with.
        let short = |end| cuts.iter().all(|c| c.end != end).then(beats::EndRead::default);
        let mut reading = self.reading.lock();
        reading.retain(|r| r.id != *id);
        if reading.len() == READING_KEPT {
            reading.remove(0);
        }
        let request = NEXT_READING.fetch_add(1, Ordering::Relaxed);
        reading.push(Reading { id: id.clone(), request, core: core.clone(), intro: short(MixEnd::Intro), outro: short(MixEnd::Outro), measured });
        drop(reading);
        if cuts.is_empty() {
            // Stored as it is, or the song would come for its ends at every play.
            self.end_read(request, MixEnd::Intro, beats::EndRead::default());
        } else {
            read(id, request, cuts);
        }
    }

    /// Grows with each analysis stored as a song came or by a reader elsewhere: a plan may have changed.
    pub fn news(&self) -> u64 {
        self.measured_as_they_came() + self.read.load(Ordering::Relaxed)
    }

    /// The client the analyses work through now, if any.
    pub fn client(&self) -> Option<Arc<Client>> {
        (self.client)()
    }

    /// The heap the loaded beat model holds (1 where the heap is not counted); 0 when none is loaded.
    pub fn model_bytes(&self) -> u64 {
        // Sampling memory must never make this thread the model's last owner.
        let Some(loaded) = self.models.loaded.try_lock() else { return 0 };
        if loaded.model.strong_count() == 0 { 0 } else { loaded.bytes }
    }

    /// Songs measured as they arrived and stored (perf report, tests).
    pub fn measured_as_they_came(&self) -> u64 {
        self.arrivals.lock().stored
    }

    /// Whether any song is being measured as it arrives.
    pub fn measuring_as_they_come(&self) -> bool {
        !self.arrivals.lock().songs.is_empty()
    }

    /// Blocks until no song is being measured as it arrives.
    pub fn wait_arrivals(&self) {
        let mut a = self.arrivals.lock();
        while !a.songs.is_empty() {
            self.arrived.wait(&mut a);
        }
    }

    /// Measures `id` as its bytes arrive (`crate::arriving`), if the profile measures songs, it is unanalysed, its
    /// container allows it (`hint`: not MP4) and it is not already being measured. `wait`: the fetch may
    /// block on the decoder (not for a loader the player reads).
    pub fn measure_as_it_comes(self: &Arc<Self>, id: &ItemKey, hint: Option<&str>, wait: bool) -> Option<Listening> {
        let client = self.client()?;
        if !client.session().planner.measures() {
            return None;
        }
        self.listen_as_it_comes(client.core().clone(), id, hint, wait)
    }

    /// [`Analyses::measure_as_it_comes`] for a download, whatever the profile says: every download is
    /// analysed once (`nori_core::transfers::needs`).
    pub fn measure_download_as_it_comes(self: &Arc<Self>, id: &ItemKey, hint: Option<&str>) -> Option<Listening> {
        self.listen_as_it_comes(self.client()?.core().clone(), id, hint, true)
    }

    fn listen_as_it_comes(self: &Arc<Self>, core: Arc<Core>, id: &ItemKey, hint: Option<&str>, wait: bool) -> Option<Listening> {
        if !nori_core::queue::analysable(&id.id) || !crate::demux::decodes_as_it_comes(hint) {
            return None;
        }
        let ends = self.keeps_ends(&core);
        // One measured while AutoMix was off, or whose reading was lost with the page, comes again for its ends.
        let unread = || ends && core.analysis_neural_missing(vec![id.clone()]).is_ok_and(|ids| !ids.is_empty());
        if core.analysis_missing(vec![id.clone()]).ok()?.is_empty() && !unread() {
            return None;
        }
        if !self.arrivals.lock().begin(id) {
            return None;
        }
        let expected_ms = core.session.song(id).map_or(0, |s| s.duration as i64 * 1000);
        let heard = AsItComes { id: id.clone(), core: core.clone(), analyses: self.clone(), expected_ms, stream: None, keeps_ends: ends, ends: None, cpu_from: None };
        let listening = match &self.steps {
            Some(steps) => Some(Listening::on_turns(hint.map(str::to_string), Box::new(heard), steps)),
            None => Listening::start(hint.map(str::to_string), wait, Box::new(heard)),
        };
        match listening {
            Some(l) => {
                core.transfers().with(|t| t.analysing_began(id));
                Some(l)
            }
            None => {
                self.arrivals.lock().end(id);
                self.arrived.notify_all();
                None
            }
        }
    }
}

/// Feeds decoded samples into the analyser; stores it once the whole song came.
struct AsItComes {
    id: ItemKey,
    core: Arc<Core>,
    analyses: Arc<Analyses>,
    expected_ms: i64,
    stream: Option<AnalysisStream>,
    /// Its ends are kept for a reader elsewhere ([`Analyses::read_ends_by`]).
    keeps_ends: bool,
    ends: Option<Ends>,
    /// The decoder thread's CPU time at the start, for the log.
    cpu_from: Option<u64>,
}

impl Heard for AsItComes {
    fn samples(&mut self, rate: u32, channels: usize, samples: &[f32]) {
        if self.stream.is_none() {
            self.cpu_from = crate::arriving::thread_cpu_ms();
        }
        let expected = self.expected_ms.max(0) as u64;
        self.stream.get_or_insert_with(|| AnalysisStream::new(rate, channels, expected)).feed_f32(samples);
        if self.keeps_ends {
            self.ends.get_or_insert_with(|| Ends::new(rate)).feed(samples, channels);
        }
    }

    fn done(self: Box<Self>, whole: bool) {
        let AsItComes { id, core, analyses, expected_ms, stream, ends, cpu_from, keeps_ends } = *self;
        let stored = match stream {
            Some(stream) if whole => {
                let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| core.analysis_finish_whole(&id, stream, expected_ms).ok().flatten()));
                let a = finished.unwrap_or_else(|p| {
                    nori_core::alog::info(&format!("measuring {id} as it came: {}", crate::panic_words(&*p)));
                    None
                });
                let cpu = match (cpu_from, crate::arriving::thread_cpu_ms()) {
                    (Some(a), Some(b)) => format!(", {} ms of CPU", b.saturating_sub(a)),
                    _ => String::new(),
                };
                nori_core::alog::info(&match &a {
                    Some(m) => format!("analysed {id} as it came: {}{cpu}", tempo(&m.track)),
                    None => format!("analysed {id} as it came: not stored: not the whole song, or too short"),
                });
                let stored = a.is_some();
                if let Some((measured, ends)) = a.zip(ends) {
                    analyses.read_elsewhere(&id, &core, measured, ends);
                }
                stored
            }
            Some(_) => {
                nori_core::alog::info(&format!("measuring {id} as it came: its bytes did not all come, dropped"));
                false
            }
            None => false,
        };
        let measurers = {
            let mut a = analyses.arrivals.lock();
            a.stored += stored as u64;
            a.end(&id);
            analyses.arrived.notify_all();
            a.measurers()
        };
        core.transfers().with(|t| t.analysing_ended(&id, stored));
        analyses.kick();
        for m in measurers {
            if stored {
                if !keeps_ends && cfg!(feature = "neural-beats") {
                    m.streamed(&core, &id);
                }
                m.stored_elsewhere();
            } else {
                // Not stored: the measurer may find it whole on disk.
                m.arrived();
            }
        }
    }
}

/// Songs the beat model reads: the current and the next (the next mix needs no more).
const LISTEN_AHEAD: usize = 2;

fn beats_enabled(core: &Core) -> bool {
    beats::AVAILABLE && core.session.settings.with_effective(|p| p.auto_mix.on()).unwrap_or(false)
}

/// The songs for the beat model when it is on.
fn listen_to(core: &Core, songs: &[(ItemKey, i64)], missing: &[ItemKey]) -> Vec<ItemKey> {
    let near = songs.iter().take(LISTEN_AHEAD).map(|(id, _)| id);
    let mut out = core.analysis_neural_missing(near.clone().cloned().collect()).unwrap_or_default();
    // Unmeasured ones: the same decode feeds the model.
    out.extend(near.filter(|id| missing.contains(id)).cloned());
    out
}

// The pair can change while waiting for the download worker or during the intro.
fn read_ends(mut read: impl FnMut(MixEnd) -> beats::EndRead, wanted: impl Fn() -> bool) -> Option<(beats::EndRead, beats::EndRead)> {
    if !wanted() {
        return None;
    }
    let intro = read(MixEnd::Intro);
    if !wanted() {
        return None;
    }
    let outro = read(MixEnd::Outro);
    Some((intro, outro))
}

/// Runs the rhythm model over both ends of `id`, just measured, and stores what the song is by them.
/// Returns false when switching AutoMix off interrupted the read.
pub(crate) fn listen(core: &Core, id: &ItemKey, model: &Model, ends: Ends, measured: Measured) -> bool {
    listen_while(core, id, model, ends, measured, || beats_enabled(core))
}

fn listen_while(core: &Core, id: &ItemKey, model: &Model, mut ends: Ends, measured: Measured, wanted: impl Fn() -> bool) -> bool {
    let Some(beats_model) = &model.loaded else { return false };
    let _one = model.models.running.lock();
    // The other worker may have finished this song while we waited.
    if !core.analysis_neural_missing(vec![id.clone()]).is_ok_and(|unread| !unread.is_empty()) {
        return true;
    }
    let t0 = nori_time::Instant::now();
    let read = beats_model.reader(&mut ends, &measured.track);
    let Some((intro, outro)) = read_ends(read, wanted) else { return false };
    let ms = t0.elapsed().as_millis();
    let stored = core.analysis_read(id, measured, &intro, &outro).ok().flatten();
    nori_core::alog::info(&match &stored {
        Some(t) => format!("beat model on {id} in {ms} ms: {}, intro {}, outro {}", tempo(t), heard(&intro, t.intro_grid_source), heard(&outro, t.outro_grid_source)),
        None => format!("beat model on {id}: not stored"),
    });
    true
}

/// What the model read of an end whose grid came from `source`, for the log.
fn heard(read: &beats::EndRead, source: i32) -> String {
    let Some(g) = read.grid else { return "nothing it was sure of".into() };
    let used = if source == beats::GRID_NEURAL { "used" } else { "measured one kept" };
    format!("{:.2} bpm (conf {:.2}, stab {:.2}), {} to the bar, {used}", g.bpm, g.confidence, g.stability, g.beats_per_bar)
}

/// The queue and download workers share one copy of the weights. Only one window's
/// temporary buffers are live at a time. The last worker to finish releases the model.
#[derive(Default)]
pub(crate) struct Models {
    running: Mutex<()>,
    loaded: Mutex<LoadedModel>,
}

#[derive(Default)]
struct LoadedModel {
    model: std::sync::Weak<BeatModel>,
    bytes: u64,
}

pub(crate) struct Model<'a> {
    models: &'a Models,
    loaded: Option<Arc<BeatModel>>,
}

impl Model<'_> {
    pub(crate) fn new(models: &Models) -> Model<'_> {
        Model { models, loaded: None }
    }

    pub(crate) fn ready(&mut self, core: &Core, requested: bool) -> bool {
        if !requested || !beats_enabled(core) {
            self.release();
            return false;
        }
        #[cfg(feature = "neural-beats")]
        self.loaded.get_or_insert_with(|| self.models.acquire());
        self.loaded.is_some()
    }

    fn release(&mut self) {
        #[cfg(feature = "neural-beats")]
        if let Some(model) = self.loaded.take().and_then(Arc::into_inner) {
            drop(model);
            crate::arriving::give_memory_back();
        }
    }
}

impl Drop for Model<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

struct BeatModel {
    #[cfg(feature = "neural-beats")]
    tracker: nori_player::automix::neural::RhythmModel,
}

#[cfg(feature = "neural-beats")]
impl Models {
    fn acquire(&self) -> Arc<BeatModel> {
        let mut current = self.loaded.lock();
        if let Some(model) = current.model.upgrade() {
            return model;
        }
        let before = nori_core::heap::live_bytes();
        let tracker = nori_player::automix::neural::RhythmModel::bundled();
        let bytes = before.zip(nori_core::heap::live_bytes()).map_or(1, |(a, b)| (b - a).max(1) as u64);
        let model = Arc::new(BeatModel { tracker });
        *current = LoadedModel { model: Arc::downgrade(&model), bytes };
        model
    }
}

impl BeatModel {
    #[cfg(feature = "neural-beats")]
    fn reader<'a>(&'a self, ends: &'a mut Ends, row: &'a TrackAnalysis) -> impl FnMut(MixEnd) -> beats::EndRead + 'a {
        ends.reader(&self.tracker, row)
    }

    #[cfg(not(feature = "neural-beats"))]
    fn reader(&self, _: &mut Ends, _: &TrackAnalysis) -> impl FnMut(MixEnd) -> beats::EndRead {
        |_| beats::EndRead::default()
    }
}

#[cfg(all(test, feature = "neural-beats"))]
#[test]
fn workers_share_the_model_only_while_active() {
    let analyses = Analyses::new(|| None);
    let models = &analyses.models;
    let mut queue = Model { models, loaded: Some(models.acquire()) };
    let downloads = Model { models, loaded: Some(models.acquire()) };
    assert!(Arc::ptr_eq(queue.loaded.as_ref().unwrap(), downloads.loaded.as_ref().unwrap()));
    assert!(analyses.model_bytes() > 0);
    queue.release();
    assert!(analyses.model_bytes() > 0);
    drop(downloads);
    assert_eq!(analyses.model_bytes(), 0);
}

/// Plays along with a jam's host (a [`nori_core::remote::Follower`]'s lead): the host's songs queued
/// here ([`queued_for`]) and the engine on its place.
pub fn follow(engine: &crate::Engine, session: &Session, lead: Option<nori_core::remote::Lead>) {
    let Some(l) = lead else {
        engine.follow(None);
        engine.pause();
        return;
    };
    let (index, changed) = queued_for(session, &l);
    if changed {
        engine.queue_changed();
    }
    let ago_us = l.ago_us();

    let mix_place = l.mix_place.and_then(|(from, ms, rate)| {
        index
            .checked_add_signed(from as isize - l.index as isize)
            .map(|from| (from, ms, rate))
    });
    engine.follow(Some(crate::Lead { index, ms: l.ms, ago_us, there_us: l.there_us, clock_rate: l.clock_rate, rate: l.rate, playing: l.playing, preparing: l.preparing, fade_us: l.fade_us, speed: l.speed, pitch: l.pitch, mix: l.mix ,
        mix_place}));
}

/// The playback the account's other devices see, from the engine's status `s` run on to now (held while
/// it waits for audio), at `volume` (0 to 100) where it can be set.
pub fn playing(s: &crate::Status, volume: Option<u8>) -> nori_core::remote::Playing {
    let now = nori_time::Moment::now();
    let (position_ms, mix_position_ms) = s.positions_at(now, s.buffering);
    nori_core::remote::Playing {
        playing: s.state == crate::State::Playing,
        fade_us: s.fading_until.filter(|_| s.state == crate::State::Paused && !s.buffering)
            .map_or(0, |until| until.saturating_duration_since(now).as_micros() as u32),
        // The wire represents a playhead waiting for its first sample as buffering.
        // A zero song rate alone would read back as the default speed on older players.
        buffering: s.buffering || (s.state == crate::State::Playing && s.pace == 0.0),
        held: s.held,
        waiting: s.waiting,
        mixing: s.mixing && s.pace > 0.0,
        mix_in_ms: s.mix_in_ms,
        mix_out: s.mix_out.map(|m| nori_core::remote::wire::MixRange { start_ms: m.start_ms, length_ms: m.length_ms }),
        mix_from: s.mix_from.filter(|_| s.pace > 0.0).map(|i| i as u32),
        mix_position_ms,
        mix_rate: s.speed,
        position_ms: position_ms.max(0),
        rate: s.pace,
        index: s.index.map(|i| i as u32),
        volume,
    }
}

/// Where the host's song is in this session's queue, followed by the one after it there, and whether
/// the queue was set to the host's songs for it. The queue is set anew only when those two are not in it
/// in a row already, so the song playing here and the one read ahead stay as they are.
pub fn queued_for(session: &Session, l: &nori_core::remote::Lead) -> (usize, bool) {
    let ids: Vec<ItemKey> = l.songs.iter().map(nori_core::Keyed::key).collect();
    let (at, next) = (&ids[l.index], ids.get(l.index + 1));
    let found = session.playlist(|p| {
        let here = p.ids();
        // Nearest to the song playing here: the same song may be queued twice.
        let cur = p.current().unwrap_or(0);
        (0..here.len()).filter(|&k|  {
                let outgoing = l.mix_place.is_none_or(|(from, _, _)| {
                    k.checked_add_signed(from as isize - l.index as isize)
                        .and_then(|i| here.get(i))
                        == ids.get(from)
                });
                outgoing && here[k] == *at && here.get(k + 1) == next
            }).min_by_key(|&k| k.abs_diff(cur))
    });
    match found {
        Some(k) => (k, false),
        None => {
            session.register(l.songs.clone());
            // The host's queue, the host's to fill: never refilled here.
            session.set(ids, Some(l.index as u32), false, Some(nori_core::PageOrigin::new(nori_core::OriginKind::Jam, "")));
            (l.index, true)
        }
    }
}

/// How long play and pause fade in and out.
const PLAY_PAUSE_FADE_MS: i32 = 150;

/// Engine settings from the core's, with what plugins lay over them (`nori_core::overrides`): their
/// overrides and their sound stages.
pub fn settings(stored: &StoredPrefs, layer: Layer) -> Settings {
    let effective;
    let s = if layer.overrides.is_empty() {
        stored
    } else {
        effective = nori_core::overrides::effective(stored, &layer.overrides);
        &effective
    };
    let t = nori_core::overrides::Tunables::with(&layer.overrides);
    let bands = if s.eq_enabled { s.eq_bands.iter().map(Band::from).collect() } else { Vec::new() };
    let sound = if s.sound_bypass { Sound::default() } else { Sound {
        // The graphic equalizer replaces the parametric bands.
        graphic: nori_core::dsp::graphic_sliders(s),
        bands: if s.eq_mode == nori_core::settings::EqMode::Graphic { Vec::new() } else { bands },
        effects: s.effects().player(),
        preamp_db: nori_core::dsp::effective_preamp_db(s) as f64,
        crossfeed_db: s.headphone.crossfeed_db() as f64,
        balance: s.balance as f64,
        mono: s.mono,
        limiter: s.limiter,
        threshold_db: s.limiter_threshold_db as f64,
    } };
    let sound = if layer.onboard_eq { sound.without_eq() } else { sound };
    Settings {
        sound,
        fade_ms: PLAY_PAUSE_FADE_MS,
        hi_res: s.hi_res,
        // Bit-perfect plays each song at its own rate.
        max_rate: if s.bit_perfect { 0 } else { s.max_rate.hz() },
        offload: s.offload,
        crossfade_s: s.crossfade_sec,
        auto_mix: s.auto_mix.on(),
        gain_boost_db: if s.gain_prefs().boosts() { nori_player::gain::BOOST_MAX_DB } else { 0.0 },
        speed: t.speed,
        pitch: t.pitch,
        skip_silence: t.skip_silence,
        previous_always_skips: t.previous_always_skips,
        stages: layer.stages,
        preparing: layer.preparing,
    }
}

/// What a cast's device shows of the queue's songs ([`crate::cast::Shows`]): their lines as the queue
/// has them, and their covers by `cover` (a song's cover art id, which names its source, at a size, as
/// the file the cache holds).
#[cfg(feature = "plugins")]
pub struct QueueShows {
    pub queue: Arc<Session>,
    pub cover: Option<CoverFile>,
}

/// A cover's file by its cover art id and size.
#[cfg(feature = "plugins")]
pub type CoverFile = Box<dyn Fn(&str, u32) -> Option<Vec<u8>> + Send + Sync>;

#[cfg(feature = "plugins")]
impl crate::cast::Shows for QueueShows {
    fn now(&self, id: &ItemKey) -> Option<crate::cast::Shown> {
        let s = self.queue.song(id)?;
        Some(crate::cast::Shown { title: s.title, artist: s.artist, album: s.album, duration_ms: s.duration.saturating_mul(1000) })
    }

    /// JPEG only: the server's renditions are; another is left out rather than encoded here.
    fn cover(&self, id: &ItemKey, size: u32) -> Option<(String, Vec<u8>)> {
        let art = self.queue.cover_art(id)?;
        let bytes = (self.cover.as_ref()?)(&art, size)?;
        bytes.starts_with(&[0xff, 0xd8]).then_some((art, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<(ItemKey, i64)> {
        v.iter().map(|s| (ItemKey::own(*s), 0)).collect()
    }

    /// A download worker the system refuses to start ends the try at once: the queue waits for the next
    /// start.
    #[test]
    fn a_refused_worker_ends_the_try() {
        let (said, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut w = Work::default();
            w.staff(2, || Err(std::io::Error::other("refused")));
            said.send(w.running).unwrap();
        });
        assert_eq!(done.recv_timeout(nori_testdir::STUCK).expect("the try ends"), 0, "none runs");
    }

    #[test]
    fn a_device_with_the_equalizer_keeps_every_other_effect() {
        let prefs = StoredPrefs { eq_enabled: true, eq_graphic: vec![3.0; 10], eq_preamp_db: Some(-3.0), balance: 0.2, mono: true, limiter_threshold_db: -2.0, ..Default::default() };
        let sound = |onboard_eq| settings(&prefs, Layer { onboard_eq, ..Default::default() }).sound;
        let effects = Sound { balance: f64::from(prefs.balance), mono: true, threshold_db: -2.0, ..Sound::default() };
        assert_eq!(sound(false), Sound { graphic: vec![3.0; 10], preamp_db: -3.0, ..effects.clone() });
        assert_eq!(sound(true), effects);
        let flat = StoredPrefs { balance: 0.0, mono: false, ..prefs.clone() };
        assert!(!settings(&flat, Layer { onboard_eq: true, ..Default::default() }).sound.on(), "nothing touches the samples: offload and bit-perfect stay");
    }

    #[test]
    fn settings_build_the_chain() {
        use nori_core::settings::EqMode;
        let bell = nori_core::settings::SoundBand { kind: nori_core::EqKind::Peaking, freq: 1000.0, gain_db: 2.0, q: 1.0, channel: nori_core::settings::BandChannel::Both };
        let p = StoredPrefs { eq_enabled: true, eq_mode: EqMode::Parametric, eq_graphic: vec![3.0; 10], eq_bands: vec![bell], ..StoredPrefs::default() };
        let s = settings(&p, Layer::default()).sound;
        assert!(s.graphic.is_empty() && !s.bands.is_empty(), "parametric: the bands play");
        let g = settings(&StoredPrefs { eq_mode: EqMode::Graphic, ..p.clone() }, Layer::default()).sound;
        assert!(g.bands.is_empty() && g.graphic == vec![3.0; 10], "graphic: the sliders play, the bands wait");
        assert_eq!(g.preamp_db, -3.0, "the automatic pre-amp pays back the sliders");
        let off = settings(&StoredPrefs { eq_enabled: false, eq_mode: EqMode::Graphic, ..p.clone() }, Layer::default()).sound;
        assert!(off.graphic.is_empty() && off.bands.is_empty() && !off.on());
        let fx = settings(&StoredPrefs { volume_boost_db: 4.0, compressor: Some(nori_core::settings::CompressorPreset::Light), ..StoredPrefs::default() }, Layer::default()).sound;
        assert!(fx.on() && fx.effects.boost_db == 4.0 && fx.effects.compressor.is_some() && fx.effects.guard());
        // Bypass: the identity chain.
        let none = settings(&StoredPrefs { sound_bypass: true, limiter: true, headphone: nori_core::settings::HeadphoneSound::Natural, mono: true, ..StoredPrefs { eq_mode: EqMode::Graphic, ..p } }, Layer::default());
        assert_eq!(none.sound, nori_player::pipeline::Sound::default());
        assert!(!none.sound.on());
    }

    #[test]
    fn bit_perfect_ignores_max_rate() {
        use nori_core::settings::MaxRate;
        assert_eq!(settings(&StoredPrefs { max_rate: MaxRate::Khz48, ..StoredPrefs::default() }, Layer::default()).max_rate, 48_000);
        assert_eq!(settings(&StoredPrefs { max_rate: MaxRate::Khz48, bit_perfect: true, ..StoredPrefs::default() }, Layer::default()).max_rate, 0);
    }

    /// What plugins lay over the settings reaches the engine; the stored settings stay as they are.
    #[test]
    fn plugins_overrides_reach_the_engine() {
        let stored = StoredPrefs::default();
        let o = |pairs: &[(&str, &str)]| Layer { overrides: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Layer::default() };
        let s = settings(&stored, o(&[("playback.speed", "1.5"), ("silence.skip", "true"), ("crossfadeSec", "4")]));
        assert_eq!((s.speed, s.pitch, s.skip_silence, s.crossfade_s), (1.5, 1.0, true, 4));
        assert_eq!(stored.crossfade_sec, StoredPrefs::default().crossfade_sec);
        let plain = settings(&stored, Layer::default());
        assert_eq!((plain.speed, plain.skip_silence, plain.crossfade_s), (1.0, false, stored.crossfade_sec));
    }

    #[test]
    fn looks() {
        let mut s = Schedule::default();
        assert!(s.ask(ids(&["a", "b", "c"])), "songs to measure: a thread");
        assert_eq!(s.next(), Some((Look::Queue, ids(&["a", "b", "c"]))));
        assert_eq!(s.next(), None, "nothing new: the thread ends");
        assert!(!s.running);
        // Repeated asks with the same list.
        for _ in 0..100 {
            assert!(!s.ask(ids(&["a", "b", "c"])), "no thread, no look");
        }
        assert!(s.ask(ids(&["b", "c", "d"])), "the queue moved: a look");

        let _ = s.next();
        s.want_beats(true, &AtomicU64::default());
        let (look, pair) = s.next().unwrap();
        assert_eq!(pair, ids(&["b", "c"]));
        assert!(!s.arrived());
        assert_eq!(s.batch(&look), pair, "an arrival leaves the current pair alone");
        assert!(!s.ask(ids(&["b", "d", "c"])));
        assert_ne!(s.batch(&look), pair, "a different next song needs a new pass");

        // Arrival during a look is kept.
        let mut s = Schedule::default();
        assert!(!s.arrived(), "nothing asked for: nothing to look at");
        assert!(s.ask(ids(&["a", "b"])));
        assert_eq!(s.next(), Some((Look::Queue, ids(&["a", "b"]))));
        // Arrivals while measuring: no second thread, news kept.
        assert!(!s.arrived());
        assert!(!s.arrived());
        assert_eq!(s.next(), Some((Look::Queue, ids(&["a", "b"]))), "one more look for both arrivals");
        assert_eq!(s.next(), None);
        assert!(s.arrived(), "a later arrival starts a thread again");
    }

    #[test]
    fn beat_reads_stop_when_the_pair_changes() {
        for after in [0, 1, 2] {
            let plan = Mutex::new(Schedule { beats: true, songs: ids(&["a", "b", "c"]), ..Default::default() });
            let song = (ItemKey::own("b"), 0);
            let replace = || plan.lock().songs.swap(1, 2);
            if after == 0 {
                replace(); // While waiting for the download worker to release the model.
            }
            let mut reads = Vec::new();
            let result = read_ends(|end| {
                reads.push(end);
                if reads.len() == after {
                    replace();
                }
                beats::EndRead::default()
            }, || plan.lock().wants_beats(&song));
            assert_eq!(reads, [MixEnd::Intro, MixEnd::Outro][..after]);
            assert_eq!(result.is_some(), after == 2, "never store a partial grid");
        }
    }

    #[test]
    fn beat_only_work_follows_the_next_pair() {
        let dir = nori_testdir::TempDir::new("move-beats");
        let m = Measurer::new(Analyses::new(|| None), Store::open(dir.join("cache"), 16 << 20).unwrap());
        let entry = (ItemKey::own("b"), 0);
        let mut lyrics = m.keep_decoding(&entry, true);
        let mut beats = m.keep_decoding(&entry, false);
        m.plan.lock().want_beats(true, &m.asked);
        m.plan.lock().ask(ids(&["a", "b", "c"]));
        assert!(beats() && lyrics());
        m.plan.lock().ask(ids(&["a", "c", "b"]));
        m.asked.fetch_add(1, Ordering::AcqRel);
        assert!(lyrics());
        assert!(!beats(), "the song moved beyond the next mix");
    }

    #[test]
    fn switching_off_stops_only_the_beat_decode() {
        let dir = nori_testdir::TempDir::new("stop-beats");
        let m = Measurer::new(Analyses::new(|| None), Store::open(dir.join("cache"), 16 << 20).unwrap());
        let id = ItemKey::own("a");
        let queue = ids(&["a", "b"]);
        {
            let mut plan = m.plan.lock();
            plan.want_beats(true, &m.asked);
            assert!(plan.ask(queue.clone()));
            assert_eq!(plan.next(), Some((Look::Queue, queue.clone())));
        }
        let mut lyrics = m.keep_decoding(&queue[0], true);
        assert!(lyrics());
        let mut beats = m.keep_decoding(&queue[0], false);
        let mut buffers = 0;
        let song = std::io::Cursor::new(crate::arriving::tests::wav(44_100));
        let result = decode(&id, "test", Box::new(song), Some("wav"), 1000, true, || {
            buffers += 1;
            if buffers == 2 {
                m.ask(queue.iter().map(|(id, _)| id.clone()).collect());
            }
            beats()
        });
        assert!(result.is_none(), "the beat-only decode was abandoned");
        assert_eq!(buffers, 2);
        assert!(lyrics(), "the same song is still wanted for lyrics");
        let mut plan = m.plan.lock();
        assert!(plan.worth(&queue[0], 1000, true), "the interrupted song can be retried");
        plan.want_beats(true, &m.asked);
        assert_eq!(plan.next(), Some((Look::Beats, queue.clone())));
        assert_eq!(plan.next(), None);
    }

    #[test]
    fn song_retried_when_the_file_size_changes() {
        let mut s = Schedule::default();
        let a = (ItemKey::own("a"), 0);
        s.ask(ids(&["a", "b"]));
        assert!(s.worth(&a, 1000, false));
        s.tried(&a, 1000, true);
        assert!(!s.worth(&a, 1000, false), "tried with these bytes: not again, however often it is looked at");
        assert!(s.worth(&a, 5000, false), "more of it has come since: once more");
        assert!(!s.worth(&(ItemKey::own("z"), 0), 1000, false), "not asked for");
        s.ask(ids(&["b"]));
        assert!(!s.worth(&a, 5000, false), "no longer asked for");
    }

    #[test]
    fn measured_song_decoded_for_model() {
        let mut s = Schedule::default();
        let a = (ItemKey::own("a"), 0);
        s.ask(ids(&["a", "b"]));
        s.tried(&a, 1000, false);
        assert!(!s.worth(&a, 1000, false));
        assert!(s.worth(&a, 1000, true), "the model has not heard it");
        s.tried(&a, 1000, true);
        assert!(!s.worth(&a, 1000, true), "heard: never again");
    }
}
