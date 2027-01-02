//! One open server profile: core, client, the engine on the client's output, store, downloader, cover
//! loader and search. Work that waits on the network runs among the session's tasks and reports through
//! the client's [`Out`], as facts the client words.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use nori_core::bridge::BridgeTake;
use nori_core::browse::ProfileRules;
use nori_core::cache_policy::{Page, Read};
use nori_core::client::{Client, Starrable};
use nori_core::covers::CoverNet;
use nori_core::library::StarsShown;
use nori_core::profiles::{CurveNotice, DeviceCurve, DeviceEffect, OutputArrival};
use nori_core::playlist::{Hand, QueueEdit};
use nori_core::lyrics_follow::LyricsNow;
use nori_core::rules::{queue_keep, BridgeStep, QueueMoment};
use nori_core::scrobblers::PlaybackPosition;
use nori_core::search::{SearchSession, SearchView};
pub use nori_core::sources::{PlaylistChange, PlaylistChanged};
use nori_core::update::UpdateCheck;
use nori_core::settings::{SavedServer, SettingChange, SoundError, StoredPrefs};
use nori_core::settings_store::{APPLY_AUDIO, APPLY_GAIN, CACHE_LIMIT, PLAYER, PREVIOUS_OFFER, REPLAN, SOUND};
use nori_core::transfers::{DownloadQueued, DOWNLOADS_AT_ONCE};
use nori_core::transport::{block_on, Exchange, FailureKind, NetError, Transport, TransportError, TransportResponse};
use nori_tasks::Tasks;
use nori_core::{Core, CoreError, IngestStats, ItemKey, Keyed, PageOrigin, Song};
use nori_covers::loader::{Config as CoverConfig, Loader, Shown, Ticket};
use nori_covers::memory::Image;
use nori_core::automix::beats::{EndRead, MixEnd};
use nori_engine::core::{resolving, settings, Analyses, CoreApp, CoreLibrary, CoreQueue, Downloader, Measurer, MobileData};
use nori_engine::words_elsewhere::Elsewhere;
use nori_engine::{Announced, AudioOutput, Body, ByteSource, Cancel, Config, Engine, Event, Filling, State, Store, Tuning};
use nori_look::cover::CoverColours;

use nori_core::remote::{JamCall, Press, Reach};
use crate::{db_path, derive, net, save, Fetch, Keeper, Level};
use nori_remote::wire::Op;

/// What a session reports from any thread.
pub enum Said {
    Engine(Event),
    /// What the lyrics view shows changed ([`Handle::lyrics_heard`]).
    Lyrics(LyricsNow),
    Search(SearchView),
    Note(Note),
    /// The reachability check made when a session opens.
    Reachable(Result<(), NetError>),
    /// The network is back ([`Handle::network_back`]): a page that failed to load is worth asking for again.
    NetworkBack,
    /// Refresh the devices, jam and queue, including the previous queue on offer.
    Remote,
    /// The jam this guest is in ended (`host`: its host's name, if seen): the client leaves it as on
    /// Leave, and says so.
    JamEnded { host: Option<String> },
    /// Someone new waits for this device to decide in a jam: the client says so, whatever it shows, and
    /// offers to let them in or accept the song.
    JamCalled(JamCall),
    /// Another device set the volume (0 to 1).
    Volume(f32),
    /// The AutoEQ curve of the device music moved to was offered or applied; the client says so, and
    /// answers through [`Handle::curve_answer`].
    Curve { arrival: u64, notice: CurveNotice },
    /// A heart changed (pressed here, or by another device): hearts are read again ([`Handle::starred`]).
    Starred,
    /// Downloads or the work on saved songs started: the client follows [`Handle::progress`] until it is None.
    Working,
    /// The profile in use keeps another picture of its account: its marks are drawn again.
    Pictured,
    /// What an update check found ([`Handle::update_check`]).
    Update(UpdateFound),
    /// A download big enough to ask first (`Core::download_ask`). Pass its request ID and the user's
    /// answer to [`Handle::download_answered`].
    DownloadAsk(u64, nori_core::transfers::DownloadAsk),
    /// A download over mobile data, with its size when that alone would ask: answered as [`Said::DownloadAsk`].
    /// Only on a device whose client says what its network is.
    DownloadMobile(u64, Option<nori_core::transfers::DownloadAsk>),
    /// Downloaded songs to offer an analysis: AutoMix was turned on, or an update changed the analysis
    /// ([`Handle::analysis_offer`]). The client asks, and answers yes through [`Handle::analyse_downloads`].
    AnalysisOffer(nori_core::automix::AnalysisOffer),
    /// The settings changed, not by this client: what plugins override of them, or how the queue plays on,
    /// set from another device ([`Handle::queue_setting`]). It draws again what it reads of them.
    Overridden,
    /// Imported playlists followed their links by themselves ([`Handle::imports_update`]): the playlists,
    /// and a playlist's page shown, are read again.
    Imported,
    /// The profile's rules changed after it opened (its provider answered late, or its server refuses the
    /// login now): the client follows them ([`Handle::account_changed`]).
    Rules,
    /// A sync of the library started or ended: the client follows [`Handle::syncing`] and
    /// [`Handle::sync_progress`] until it ends, then reads the index's counts again.
    /// Only a successful sync that wrote index rows sets `changed`, even when no note was requested.
    Syncing { changed: bool },
}

/// What an update check found that is worth saying: a newer release always, the rest only when the
/// check was asked for.
#[derive(Debug, Clone)]
pub enum UpdateFound {
    /// A signed installer is available for the installed desktop client.
    Installer(nori_core::update::AppUpdate),
    /// A newer release, installed from its page.
    Newer { version: String, page: String },
    /// This build is the newest, `latest`.
    Latest(String),
    Failed(NetError),
}

impl UpdateFound {
    /// What to say of `check`'s outcome; None for nothing (not due, or nothing newer when not `asked`).
    fn of(check: Result<UpdateCheck, NetError>, asked: bool, installed: bool) -> Option<UpdateFound> {
        let found = match check {
            Ok(UpdateCheck::NotDue) => return None,
            Ok(UpdateCheck::NoApk { version, page }) => UpdateFound::Newer { version, page },
            Ok(UpdateCheck::Available { skipped: true, .. }) if installed && !asked => return None,
            Ok(UpdateCheck::Available { update, .. }) if installed => UpdateFound::Installer(update),
            Ok(UpdateCheck::Available { update, .. }) => UpdateFound::Newer { version: update.version, page: update.page },
            Ok(UpdateCheck::UpToDate { latest }) => UpdateFound::Latest(latest),
            Err(e) => UpdateFound::Failed(e),
        };
        (asked || matches!(found, UpdateFound::Newer { .. } | UpdateFound::Installer(_))).then_some(found)
    }
}

/// Something done or failed, for the status line.
pub enum Note {
    Queued { next: bool, songs: usize },
    /// A jam guest's pick went to the host to decide on: the first song's title.
    Asked(String),
    NothingToPlay,
    SongsFailed(NetError),
    NothingToPutBack,
    Downloading(usize),
    DownloadFailed(CoreError),
    StarFailed(NetError),
    Indexing,
    Indexed(IngestStats),
    IndexStopped(NetError),
    Done(Chore),
    /// An AutoEQ curve could not be fetched.
    CurveFailed(NetError),
}

/// Maintenance a settings page runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chore {
    SyncLibrary,
    DownloadLibrary,
    KeepLibrary,
    StopKeepingLibrary,
    ClearDownloads,
    ClearStream,
    ClearCovers,
    ClearLyrics,
}

/// Where a session's reports go.
pub type Out = Arc<dyn Fn(Said) + Send + Sync>;

/// The engine's events, as the session hands them on.
pub type Events = Box<dyn FnMut(Event) + Send>;

/// The engine of [`Session::open_driven`], turned by its caller, and the songs measured as they arrive
/// on its turns.
pub struct Driven {
    engine: nori_engine::Driven<CoreApp, CoreQueue, Events, nori_engine::Monotonic>,
    player: Arc<Engine>,
    analyses: Arc<Analyses>,
    /// Analyses stored as songs came ([`Analyses::news`]), as last seen: a new one replans the transition.
    measured: u64,
    /// Songs heard for the words of their lyrics, once someone can.
    words: Option<Arc<Elsewhere>>,
}

impl Driven {
    /// Has `reader` read the ends of the songs measured as they come ([`Analyses::read_ends_by`]).
    pub fn read_ends_by(&self, reader: nori_engine::core::EndsReader) {
        self.analyses.read_ends_by(reader);
    }

    /// That reader cannot run here ([`Analyses::reads_no_ends`]).
    pub fn reads_no_ends(&self) {
        self.analyses.reads_no_ends();
    }

    /// What the reader found ([`Analyses::end_read`]).
    pub fn end_read(&self, request: u64, end: MixEnd, read: EndRead) {
        self.analyses.end_read(request, end, read);
    }

    /// Has `worker` place the words of the lyrics shown whose words have no times (`nori_engine::words_elsewhere`); `wake`
    /// asks for a turn.
    pub fn place_words_by(&mut self, worker: nori_engine::words_elsewhere::Worker, wake: impl Fn() + Send + Sync + 'static) {
        self.words = Some(Elsewhere::new(self.analyses.clone(), worker, Box::new(wake)));
    }

    /// Who places them, to be told what that worker answers.
    pub fn words(&self) -> Option<&Elsewhere> {
        self.words.as_deref()
    }

    /// The worker cannot run here: no song is decoded for it any more.
    pub fn places_no_words(&mut self) {
        self.words = None;
    }

    /// Something mixes are planned by has come.
    pub fn replan(&self) {
        self.player.measured();
    }

    /// [`nori_engine::Driven::turn`], then a slice of measuring if one is due: ms until the next turn is
    /// due (`None`: when woken), or `None` once the engine stopped.
    pub fn turn(&mut self) -> Option<Option<i64>> {
        let next = self.engine.turn()?;
        if let Some(words) = &self.words {
            words.turn(|id| self.engine.held(id));
        }
        let measuring = self.analyses.turn();
        let measured = self.analyses.news();
        if measured != self.measured {
            self.measured = measured;
            self.player.measured();
        }
        Some([next, measuring].into_iter().flatten().min())
    }
}

/// The platform's HTTP: the core's API and covers, and the engine's audio, over one connection pool
/// (nori-http's ureq agent natively).
pub trait Net: Transport + ByteSource {}

impl<T: Transport + ByteSource> Net for T {}

/// A group member's own door to the network, by the member's id, where the platform's HTTP keeps one for
/// each (nori-http: its proxy, headers and TLS); None: the member goes out as the group does.
pub type MemberNet = Arc<dyn Fn(&str) -> Option<Arc<dyn Transport>> + Send + Sync>;

/// The platform's HTTP taken anew for the profile open (first), as the saved profiles (second) say now,
/// where it keeps their connections (nori-http: proxies, headers, TLS); nothing where it keeps none.
pub type Retake = Arc<dyn Fn(&SavedServer, &[SavedServer]) + Send + Sync>;

/// Audio bytes over HTTP: refused when offline, requests counted.
pub struct Audio {
    http: Option<Arc<dyn Net>>,
    pub requests: AtomicU64,
}

impl Audio {
    pub fn new(http: Arc<dyn Net>, offline: bool) -> Audio {
        Audio { http: (!offline).then_some(http), requests: AtomicU64::new(0) }
    }

    fn request(&self) -> Result<&dyn Net, nori_engine::OpenError> {
        let http = self.http.as_deref().ok_or("offline")?;
        self.requests.fetch_add(1, Ordering::Relaxed);
        Ok(http)
    }
}

impl ByteSource for Audio {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.open_cancellable(url, None, from, &Cancel::new())
    }

    fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, nori_engine::OpenError> {
        self.request()?.open_cancellable(url, key, from, cancel)
    }

    fn open_part(&self, url: &str, key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<Body, nori_engine::OpenError> {
        self.request()?.open_part(url, key, from, end, cancel)
    }

    fn open_live(&self, url: &str, cancel: &Cancel) -> Result<(Body, Option<usize>), String> {
        self.http.as_ref().ok_or("offline")?.open_live(url, cancel)
    }

    /// Never while the profile is opened offline: no network ends that.
    fn network_gone(&self, url: &str) -> bool {
        self.http.as_ref().is_some_and(|http| http.network_gone(url))
    }

    /// The platform's HTTP fetches on its own events where nothing may block (the web).
    fn push(&self, fill: Filling) -> Option<Filling> {
        let Some(http) = &self.http else { return Some(fill) };
        let given = http.push(fill);
        if given.is_none() {
            self.requests.fetch_add(1, Ordering::Relaxed);
        }
        given
    }

    fn push_live(&self, tuning: Tuning) -> Option<Tuning> {
        let Some(http) = &self.http else { return Some(tuning) };
        http.push_live(tuning)
    }
}

/// The offline transport: every request fails as unreachable, so the core shows what is stored and
/// queues writes for later.
pub(crate) struct Offline;

fn offline() -> TransportError {
    TransportError::Failed { kind: FailureKind::NoRoute, detail: Some("offline".into()) }
}

#[async_trait::async_trait]
impl Transport for Offline {
    async fn get(&self, _: String, _: u32) -> Result<TransportResponse, TransportError> {
        Err(offline())
    }

    async fn send(&self, _: Exchange) -> Result<TransportResponse, TransportError> {
        Err(offline())
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Offline
    }
}

/// The core's rules moved: the client follows them, whatever thread the answer that moved them came on.
struct Ruled(Out);

impl nori_core::browse::RulesShown for Ruled {
    fn rules(&self, _: ProfileRules) {
        (self.0)(Said::Rules);
    }
}

/// The core's star marks moved: the client reads its hearts again, and other devices see the queue's.
impl StarsShown for crate::remote::Shown {
    fn moved(&self) {
        self.remotes.played(&self.engine);
        (self.out)(Said::Starred);
    }
}

pub struct Open<'a> {
    /// The app's queue session, over its settings.
    pub queue: Arc<nori_core::queue::Session>,
    pub data: &'a Path,
    pub http: Arc<dyn Net>,
    /// Each member's own door, for a group ([`MemberNet`]).
    pub member_net: MemberNet,
    /// `http` taken anew as a saved profile changes ([`Retake`]).
    pub retake: Retake,
    pub profile: SavedServer,
    /// The sound card. The client built it and owns its device volume.
    pub output: Box<dyn AudioOutput>,
    /// The volume, set through [`Handle::set_volume`] (or followed with [`Handle::volume_followed`] where
    /// the system keeps it).
    pub volume: Arc<Level>,
    /// Bytes the engine may hold for songs ahead. 256 on the desktop, less on a phone.
    pub memory_mb: u32,
    pub covers: Option<CoverConfig>,
    pub offline: bool,
    /// The process's media controls, driven by this session while it is open. Always a field, so a
    /// client built without `desktop` (where nothing can fill it) compiles either way.
    pub mpris: Option<MediaControls>,
    /// This device as the account's other devices list it (remote control).
    pub device: nori_core::remote::RemoteMe,
    /// The platform's mDNS for remote control (Bonjour on iOS). None: with `desktop`, the session's own
    /// (mdns-sd); without, no nearby devices.
    pub discovery: Option<Arc<dyn nori_core::remote::Discovery>>,
    /// The client's sync, whose group room reaches my devices for remote control.
    pub sync: Option<Arc<nori_core::sync::Syncing>>,
    /// Where work that waits on the network runs ([`crate::tasks`] natively).
    pub tasks: Arc<dyn Tasks>,
    /// Songs are kept as files under `data`: the stream cache and downloads. A browser keeps none.
    pub keeps_music: bool,
    /// The platform's own decoders, preferred to those here.
    pub decoders: nori_engine::Platform,
    pub out: Out,
    /// The kinds of profile it opens: nori's own, and its plugins' where the client has them.
    pub kinds: Arc<nori_core::providers::Kinds>,
}

#[cfg(feature = "desktop")]
pub type MediaControls = Arc<nori_mpris::Mpris>;
/// No media controls without `desktop`: only `None` fits.
#[cfg(not(feature = "desktop"))]
pub enum MediaControls {}

/// How long closing a session waits for its engine's thread, which the system's audio may hold (a device
/// that hangs as it closes): a window waits on it as a profile is switched.
const ENGINE_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Downloads removed on the caller's thread; more go on one of their own.
const REMOVED_AT_ONCE: usize = 32;

/// How long a thread that draws waits for the index to answer a search.
#[cfg(not(target_arch = "wasm32"))]
const INDEX_WAIT: std::time::Duration = std::time::Duration::from_millis(8);

/// The query to look up in the index next, for [`Handle::search_typed_soon`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
enum Searching {
    #[default]
    Idle,
    Running,
    Next(String, std::sync::mpsc::SyncSender<Option<SearchView>>),
}

/// A song handed over at most this far from where it already plays here goes on, rather than jump.
const GOES_ON_MS: u64 = 1_500;

/// One open server profile. Its controls are [`Handle`]'s; closing it saves the queue and stops the
/// engine.
pub struct Session {
    h: Handle,
}

impl std::ops::Deref for Session {
    type Target = Handle;

    fn deref(&self) -> &Handle {
        &self.h
    }
}

/// An open session's parts, shared by its tasks, the remote control and the media keys: cloning it is
/// one reference.
#[derive(Clone)]
pub struct Handle(Arc<Parts>);

impl std::ops::Deref for Handle {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.0
    }
}

/// A new pick or a close must not slip between accepting a late answer and starting its queue.
#[derive(Default)]
struct Plays {
    dismissed_queue: Option<i64>,
    pressed: u64,
    closed: bool,
}

/// A Play that still needs its songs. Keep the session that was open at the press, even if the
/// same profile opens again before the songs arrive.
pub struct PendingPlay {
    session: Handle,
    pressed: u64,
}

impl PendingPlay {
    /// The number of songs fetched. A newer pick or a closed session leaves the queue alone.
    pub async fn fetch(self, what: Fetch, shuffle: bool) -> Result<usize, NetError> {
        let from = what.origin();
        let radio = matches!(what, Fetch::Radio(..) | Fetch::ArtistRadio(..));
        let songs = what.songs(&self.session.client).await?;
        Ok(self.finish(songs, from, shuffle, radio))
    }

    /// The library's random albums, or random songs from the filtered list.
    pub async fn shuffle(self, listed: Option<(bool, nori_core::browse::LibraryFilter)>) -> Result<usize, NetError> {
        let client = &self.session.client;
        let (songs, from) = match listed {
            None => client.shuffle_library(true).await?,
            Some((favorites, filter)) => {
                let s = client.shuffle_listed(favorites, filter).await?;
                (s.songs, s.from)
            }
        };
        Ok(self.finish(songs, from, false, false))
    }

    fn finish(self, songs: Vec<Song>, from: PageOrigin, shuffle: bool, radio: bool) -> usize {
        let n = songs.len();
        let me = self.session;
        let plays = me.plays.lock();
        if !plays.closed && plays.pressed == self.pressed && n > 0 {
            if radio {
                let origin = songs.first().map(|s| Fetch::Radio(s.id.clone(), s.source.clone()).origin());
                me.play_around(songs, 0, origin);
            } else {
                me.play_kept(songs, 0, shuffle, Some(from), false);
            }
        }
        n
    }
}

struct PendingPosition {
    listen: nori_core::scrobble::AnnouncedListen,
    at: PlaybackPosition,
    due_us: i64,
}

pub struct Parts {
    pub core: Arc<Core>,
    pub client: Arc<Client>,
    pub engine: Arc<Engine>,
    /// The stream cache and downloads, where the platform keeps music files.
    pub store: Option<Arc<Store>>,
    downloader: Option<Arc<Downloader>>,
    pub(crate) analyses: Arc<Analyses>,
    pub covers: Option<Arc<Loader>>,
    /// Held while the downloads' covers are made the ones kept, one pass at a time: a pass that read the
    /// downloads before another's change would let go of its covers.
    covers_kept: Arc<parking_lot::Mutex<()>>,
    /// Bytes over the profile's own connections, refused offline: what the client fetches itself (a
    /// moving cover).
    pub bytes: Arc<dyn ByteSource>,
    level: Arc<Level>,
    search: Arc<SearchSession>,
    #[cfg(not(target_arch = "wasm32"))]
    searching: parking_lot::Mutex<Searching>,
    pub(crate) lyrics: crate::lyrics::Lyrics,
    pub offline: bool,
    /// The process's media controls while this session drives them.
    #[cfg(feature = "desktop")]
    pub(crate) media: Option<crate::remote::Media>,
    keeper: Arc<Keeper>,
    playback_order: AtomicU64,
    pending_position: parking_lot::Mutex<Option<PendingPosition>>,
    /// The database file, for its size.
    pub db: PathBuf,
    /// Remote control and jams, while switched on.
    pub(crate) remotes: Arc<crate::remote::Remotes>,
    device: nori_core::remote::RemoteMe,
    /// The profile is a jam guest's: songs picked are asked of the jam's host, and nothing else plays.
    pub guest: bool,
    /// The profile lasts only while it is open: a jam guest's, or a visitor's.
    passing: bool,
    /// The saved profile open.
    profile_id: String,
    /// What opens its account or a member's again, as saved now ([`Handle::profile_saved`]).
    reopening: Reopening,
    /// Its account: signing in and out, who it acts as.
    account: crate::account::Account,
    /// The rules the client was last told of ([`Parts::account_changed`]).
    rules_shown: parking_lot::Mutex<ProfileRules>,
    /// The app is in sight ([`Handle::in_sight`]); a remote made later starts from it.
    seen: std::sync::atomic::AtomicBool,
    /// The library's syncs running ([`Handle::syncing`]).
    syncs: std::sync::atomic::AtomicU32,
    discovery: Option<Arc<dyn nori_core::remote::Discovery>>,
    sync: Option<Arc<nori_core::sync::Syncing>>,
    /// The AutoEQ notice said last, waiting for an answer.
    curve: parking_lot::Mutex<Option<(OutputArrival, CurveNotice)>>,
    /// Queue changes from pending requests cannot overlap closing. The next profile reuses the queue.
    plays: parking_lot::Mutex<Plays>,
    /// The download [`Said::DownloadAsk`] asked about, waiting for an answer.
    download_asked: parking_lot::Mutex<Option<AskedDownload>>,
    /// The sound pages in sight ([`Parts::sound_page`]).
    pub(crate) tuning: nori_core::tuning::SoundTuning,
    pub(crate) tasks: Arc<dyn Tasks>,
    pub(crate) out: Out,
    /// The plugin host the session's kinds come with, told what plays.
    #[cfg(feature = "plugins")]
    pub(crate) plugins: Option<Arc<nori_plugins::Plugins>>,
    #[cfg(feature = "plugins")]
    receiver: Option<crate::receiver::Receiver>,
    /// The output the engine last said it plays on, for the plugins.
    #[cfg(feature = "plugins")]
    pub(crate) output: parking_lot::Mutex<String>,
}

enum DownloadRequest {
    Account(Arc<nori_core::transfers::AccountDownloads>, bool),
    Songs(Vec<Song>),
    Playlist(String, Vec<Song>),
    Retry(Vec<ItemKey>),
}

struct AskedDownload {
    id: u64,
    request: DownloadRequest,
    metered: bool,
}

/// What a session opened its profile's account and members with, to open one again in place.
struct Reopening {
    /// The profiles we actually opened. An unchanged member keeps its pending writes.
    members: parking_lot::Mutex<Vec<SavedServer>>,
    member_net: MemberNet,
    retake: Retake,
    /// The profile's own requests (offline: none go out).
    transport: Arc<dyn Transport>,
    cover_net: Arc<CoverNet>,
}

/// Drops the guests' and visitors' profiles saved besides `open`, with their rows: they last only while open.
fn forget_left_guests(settings: &nori_core::settings_store::Settings, open: &str, db: &str) {
    let gone = |s: &nori_core::settings::SavedServer| s.id != open && nori_remote::is_passing_key(&s.api_key);
    if !settings.prefs(|p| p.servers.iter().any(gone)) {
        return;
    }
    let left = settings.update(|prefs| {
        let (left, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut prefs.servers).into_iter().partition(gone);
        prefs.servers = kept;
        left
    });
    for guest in left.unwrap_or_default() {
        forget_passing_rows(db.to_owned(), &guest.id);
    }
}

fn forget_passing_rows(db: String, profile: &str) {
    if let Err(e) = nori_core::client::db_forget_server(db, nori_core::settings::server_db_id(profile)) {
        nori_core::alog::info(&format!("forgetting a passing profile's rows: {e}"));
    }
}

/// Why a session did not open: its profile's rows could not be opened (the database), its profile could
/// not be set up (the server), or something else. Each says what went wrong in English, for a log or a
/// client that shows it as it is; [`OpenError::unopened`] is what a client words.
#[derive(Debug)]
pub enum OpenError {
    Database(nori_core::CoreError),
    Server(nori_core::CoreError),
    Other(String),
}

impl OpenError {
    /// Why the profile did not open, as far as the core can name it.
    pub fn unopened(&self) -> nori_core::Unopened {
        match self {
            OpenError::Database(e) | OpenError::Server(e) => e.unopened(),
            OpenError::Other(_) => nori_core::Unopened::Other,
        }
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            OpenError::Database(e) => write!(f, "the database: {e}"),
            OpenError::Server(e) => write!(f, "the server: {e}"),
            OpenError::Other(said) => f.write_str(said),
        }
    }
}

impl From<String> for OpenError {
    fn from(said: String) -> OpenError {
        OpenError::Other(said)
    }
}

impl From<OpenError> for String {
    fn from(e: OpenError) -> String {
        e.to_string()
    }
}

impl Session {
    /// Opens the profile without touching the network, so an unreachable server still opens with what
    /// is stored; [`Handle::check`] reports reachability.
    pub fn open(o: Open) -> Result<Session, OpenError> {
        let session = Self::prepare(o)?;
        session.begin_downloads();
        Ok(session)
    }

    /// Like [`Session::open`] for clients that must install the session to receive network changes.
    /// Call [`Session::begin_downloads`] once the session can receive them.
    pub fn prepare(o: Open) -> Result<Session, OpenError> {
        Self::open_with(o, false, |library, app, queue, output, config, events| Engine::start(library, app, queue, output, None, config, events))
    }

    /// [`Session::open`] with the engine on the caller's thread, for a platform without threads (the web):
    /// the caller turns the [`Driven`] whenever `wake` is called and once the time it asks for has passed.
    pub fn open_driven(o: Open, wake: impl Fn() + Send + Sync + Clone + 'static) -> Result<(Session, Driven), OpenError> {
        let mut driven = None;
        let s = Self::open_with(o, true, |library, app, queue, output, config, events| {
            let analyses = library.analyses.clone();
            let (engine, d) = Engine::driven(library, app, queue, output, config, nori_engine::Monotonic::new(), wake, events);
            driven = Some((d, analyses));
            engine
        })?;
        s.begin_downloads();
        let (engine, analyses) = driven.expect("the engine was made");
        let player = s.engine.clone();
        Ok((s, Driven { engine, player, analyses, measured: 0, words: None }))
    }

    /// [`Session::open`] with the engine on `clock`: a test's, which moves only when the test moves it.
    #[cfg(any(test, feature = "testing"))]
    pub fn open_on<C: nori_engine::Clock + Sync>(o: Open, clock: C) -> Result<Session, OpenError> {
        let session = Self::prepare_on(o, clock)?;
        session.begin_downloads();
        Ok(session)
    }

    /// [`Session::prepare`] with the engine on a test's clock.
    #[cfg(any(test, feature = "testing"))]
    pub fn prepare_on<C: nori_engine::Clock + Sync>(o: Open, clock: C) -> Result<Session, OpenError> {
        Self::open_with(o, false, |library, app, queue, output, config, events| Engine::start_on(library, app, queue, output, None, config, clock, events))
    }

    /// `turns`: the caller drives the engine, so songs are measured on its turns, not threads.
    fn open_with(o: Open, turns: bool, start: impl FnOnce(CoreLibrary, CoreApp, CoreQueue, Box<dyn AudioOutput>, Config, Events) -> Engine) -> Result<Session, OpenError> {
        let db = db_path(o.data);
        forget_left_guests(&o.queue.settings, &o.profile.id, &db);
        let core = Core::new(db.clone(), nori_core::settings::server_db_id(&o.profile.id), o.queue.clone()).map_err(OpenError::Database)?;
        core.use_kinds(o.kinds.clone());
        let transport: Arc<dyn Transport> = if o.offline { Arc::new(Offline) } else { o.http.clone() };
        o.kinds.set_transport(transport.clone());
        core.configure_profile(o.profile.clone()).map_err(OpenError::Server)?;
        let cover_net = CoverNet::over(o.http.clone());
        // A source that can't open here (its plugin off) is left out until the profile opens again.
        let servers = o.queue.settings.prefs(|p| p.servers.clone());
        let mut members = Vec::new();
        for source in nori_core::settings::group_members(servers, o.profile.clone()) {
            let own = (o.member_net)(&source.id).filter(|_| !o.offline).unwrap_or_else(|| transport.clone());
            match core.clone().open_source(db.clone(), source.clone(), own, cover_net.clone()) {
                Ok(_) => members.push(source),
                Err(e) => nori_core::alog::info(&format!("a source of the profile did not open: {e}")),
            }
        }
        let client = Client::new(core.clone(), transport.clone(), cover_net.clone());
        client.set_profile(net(&o.profile));
        let reopening = Reopening { members: parking_lot::Mutex::new(members), member_net: o.member_net, retake: o.retake, transport, cover_net: cover_net.clone() };
        // Plugins reach the open profile: its session, its songs' URLs for a cast.
        #[cfg(feature = "plugins")]
        o.kinds.open_client(client.clone());
        let prefs = core.session.settings.current().unwrap_or_default();
        // Set by the client before the engine starts, so the first chain has the right compensation.
        let level = o.volume;
        let output = o.output;
        let store = match o.keeps_music {
            true => Some(Store::open_for(crate::music_dir(o.data), o.queue.settings.clone()).map_err(|e| format!("the music directory: {e}"))?),
            false => None,
        };
        if let Some(store) = &store {
            let noted = Arc::downgrade(&core);
            store.on_whole(Box::new(move |key| {
                if let Some(core) = noted.upgrade() {
                    core.stream_cached(key.into());
                }
            }));
            // Lists the cache's folder: not on the thread opening the profile.
            let (core, store) = (core.clone(), store.clone());
            std::thread::spawn(move || core.stream_cache_opened(store));
        }
        let bytes: Arc<dyn ByteSource> = Arc::new(Audio::new(o.http.clone(), o.offline));
        let audio = resolving(&client, bytes.clone());
        let analyses = if turns { Analyses::on_turns(client.clone()) } else { Analyses::of(client.clone()) };
        let downloader = store.as_ref().map(|store| Downloader::new(client.clone(), audio.clone(), store.clone(), analyses.clone()));
        // `bridging`: a song the network cannot bring raises `Event::Bridge` (see `Handle::bridge`).
        let guest = nori_remote::is_guest_key(&o.profile.api_key);
        let passing = nori_remote::is_passing_key(&o.profile.api_key);
        let rules = core.rules();
        // What was not measured as it came is on no disk to be measured later.
        core.session.songs_come_once(store.is_none());
        let app = CoreApp::new(core.session.clone(), analyses.clone()).per_device(core.clone()).bridging();
        // A guest plays its host's transitions.
        let app = match &store {
            Some(store) if rules.measures => app.measuring(Measurer::new(analyses.clone(), store.clone())),
            _ => app,
        };
        let library = CoreLibrary { client: client.clone(), bytes: audio, store: store.clone(), analyses: analyses.clone() };
        let config = Config { memory_mb: o.memory_mb, settings: settings(&prefs, core.session.settings.layer()), platform: o.decoders, ..Config::default() };
        // The session hears events among its tasks, off the engine's thread.
        let heard: Arc<std::sync::OnceLock<std::sync::Weak<Parts>>> = Arc::default();
        let (to, out, tasks) = (heard.clone(), o.out.clone(), o.tasks.clone());
        let events: Events = Box::new(move |e| {
            // Provider progress has already been posted by the engine, including on shutdown.
            if matches!(e, Event::Left { .. }) {
                return;
            }
            if let Some(parts) = to.get().and_then(std::sync::Weak::upgrade) {
                let h = Handle(parts);
                // Even the event task can run after a disconnect and reconnect with the same name.
                // Capture the connection here and report the output before its notice.
                if let Event::Output { name } = &e {
                    let Some(arrival) = h.core.output_arrival() else { return };
                    h.curve.lock().take();
                    let output = name.clone();
                    out(Said::Engine(e.clone()));
                    tasks.spawn(Box::pin(async move {
                        h.heard(&e, None);
                        h.device_curve(arrival, output).await;
                    }));
                    return;
                }
                let e = e.clone();
                // The next command can already have replaced the status when this task runs.
                let at = matches!(e, Event::Song { .. } | Event::Looped { .. } | Event::State(State::Ended)
                    | Event::OutputPlaying { .. } | Event::Position { seek: true, .. }).then(|| {
                    h.engine.status_with(|s| PlaybackPosition {
                        order: h.playback_order.fetch_add(1, Ordering::Relaxed) + 1,
                        ms: match e { Event::Position { ms, .. } => ms, _ => s.position_ms },
                        pace: if s.pace > 0.0 { s.pace } else { s.speed },
                        playing: match e { Event::OutputPlaying { playing, .. } => playing, _ => s.output_playing },
                    })
                });
                tasks.spawn(Box::pin(async move { h.heard(&e, at) }));
            }
            out(Said::Engine(e));
        });
        let engine = Arc::new(start(library, app, CoreQueue(core.session.clone()), output, config, events));
        // A jam host renews its public playlist on an existing audio wake, even during a long song.
        if let Some(sync) = o.sync.clone() {
            if !guest && !o.offline {
                client.clone().identify_synced_accounts(sync.clone());
            }
            engine.on_wake(Some(Box::new(move || sync.woke())));
        }
        engine.set_volume(level.get());
        let covers = o.covers.map(|config| Arc::new(Loader::new(config, cover_net)));
        let remotes = Arc::new(crate::remote::Remotes::new(level.clone()));
        let (saved, playing) = (core.clone(), engine.clone());
        let keeper = Keeper::start(move || save(&saved, &playing), o.tasks.clone());
        // A jam guest is no device of the account's: the jam lists it as a guest.
        let device = if guest { nori_core::remote::RemoteMe { kind: nori_remote::wire::DeviceKind::Guest, ..o.device } } else { o.device };
        #[cfg(feature = "desktop")]
        let media = o.mpris.map(|m| crate::remote::Media::new(m, covers.clone(), core.clone()));
        let pictured = o.out.clone();
        let active = heard.clone();
        let account = crate::account::Account::new(client.clone(), core.session.settings.clone(), o.profile.id.clone(),
            Box::new(move || pictured(Said::Pictured)),
            Box::new(move || {
                if let Some(parts) = active.get().and_then(std::sync::Weak::upgrade) {
                    Handle(parts).sync_when_due();
                }
            }),
        );
        core.watch_rules(Some(Arc::new(Ruled(o.out.clone()))));
        let parts = Parts {
            #[cfg(feature = "plugins")]
            receiver: o.kinds.plugins().filter(|_| !guest && !o.offline)
                .and_then(|plugins| crate::receiver::Receiver::open_on(plugins, &o.profile, &device.name, &core, &engine, o.profile.wifi_only && client.metered())),
            account,
            core,
            client,
            engine,
            store,
            downloader,
            analyses,
            covers,
            covers_kept: Arc::default(),
            plays: Default::default(),
            download_asked: parking_lot::Mutex::default(),
            bytes,
            level,
            search: SearchSession::new(),
            #[cfg(not(target_arch = "wasm32"))]
            searching: Default::default(),
            lyrics: crate::lyrics::Lyrics::new(&o.queue.settings),
            offline: o.offline,
            #[cfg(feature = "desktop")]
            media,
            keeper,
            playback_order: AtomicU64::default(),
            pending_position: Default::default(),
            db: PathBuf::from(db),
            remotes,
            device,
            guest,
            passing,
            profile_id: o.profile.id.clone(),
            reopening,
            rules_shown: parking_lot::Mutex::new(rules),
            seen: true.into(),
            syncs: Default::default(),
            discovery: o.discovery,
            sync: o.sync,
            curve: Default::default(),
            tuning: Default::default(),
            tasks: o.tasks,
            out: o.out,
            #[cfg(feature = "plugins")]
            plugins: o.kinds.plugins().cloned(),
            #[cfg(feature = "plugins")]
            output: Default::default(),
        };
        let h = Handle(Arc::new(parts));
        let _ = heard.set(Arc::downgrade(&h.0));
        #[cfg(feature = "desktop")]
        if let Some(m) = &h.media {
            m.mpris.serve(Some(Arc::new(h.clone())));
        }
        h.restore();
        #[cfg(feature = "plugins")]
        h.player_shown(true);
        h.follow_remote();
        #[cfg(feature = "plugins")]
        h.follow_bluetooth();
        #[cfg(feature = "desktop")]
        {
            let me = h.weak();
            crate::netwatch::on_change(move || me.upgrade().map(|parts| Handle::of(parts).network_back()).is_some());
        }
        h.account.keep_picture();
        Ok(Session { h })
    }

    /// Resume the queue and check for newly allowed downloads and changes to kept playlists.
    pub fn begin_downloads(&self) {
        self.resume_downloads();
        self.settle_rules();
        self.sync_kept(nori_core::transfers::KeptCheck::Opened);
        self.keep_download_covers();
    }

    /// Saves the queue and stops the engine, as the client quits: the remote's last sends go first, so
    /// the device leaves the others' lists at once.
    pub fn close(&self) {
        let remote = self.remote();
        self.end();
        if let Some(r) = remote {
            r.sent();
        }
    }

    /// Saves the queue and stops the engine and the remote, which sends what it still has meanwhile.
    fn end(&self) {
        self.plays.lock().closed = true;
        #[cfg(feature = "plugins")]
        if let Some(receiver) = &self.receiver {
            receiver.close();
        }
        self.core.close_output();
        self.curve.lock().take();
        #[cfg(feature = "desktop")]
        if let Some(m) = &self.media {
            m.mpris.serve(None);
        }
        self.keep(QueueMoment::Closing);
        // What waits for the songs ahead holds the profile, and they no longer come.
        self.lyrics_view(false);
        self.remotes.set(None);
        self.keeper.stop();
        if !self.engine.stop_within(ENGINE_STOP_WAIT) {
            nori_core::alog::info("the engine did not stop in time: its thread ends once the system's audio lets it go");
        }
    }

    /// Closes the session as `next` takes over (None: the sign-in), without waiting on the network. A
    /// jam guest's profile is left for good then: the jam is told, and its rows are forgotten.
    pub fn close_for(&self, next: Option<&SavedServer>) {
        let left = self.passing && next.is_none_or(|p| p.id != self.profile_id);
        if let Some(r) = self.remote().filter(|_| left && self.guest) {
            r.jam_leave();
        }
        self.end();
        if left {
            forget_passing_rows(self.db.to_string_lossy().into_owned(), &self.profile_id);
        }
    }
}

impl Handle {
    /// The session, held weakly (by what outlives it, a plugin's client).
    pub fn weak(&self) -> std::sync::Weak<Parts> {
        Arc::downgrade(&self.0)
    }

    pub fn of(parts: Arc<Parts>) -> Handle {
        Handle(parts)
    }

    fn note(&self, n: Note) {
        (self.out)(Said::Note(n));
    }

    /// Runs `work` among the session's tasks.
    pub(crate) fn run(&self, work: impl std::future::Future<Output = ()> + Send + 'static) {
        self.tasks.spawn(Box::pin(work));
    }

    /// An engine event, as the session takes it before the client does: scrobbling, queue saves and refills,
    /// the offline bridge and the other devices.
    fn heard(&self, e: &Event, at: Option<PlaybackPosition>) {
        #[cfg(feature = "desktop")]
        self.mpris_heard(e);
        #[cfg(feature = "plugins")]
        self.plugins_heard(e);
        // A receiver's server owns arrival, refill and play history on its timeline.
        #[cfg(feature = "plugins")]
        let ours = self.receiver.is_none();
        #[cfg(not(feature = "plugins"))]
        let ours = true;
        if ours {
            if let Some(at) = at {
                self.listen(e, at);
            }
            match e {
                Event::Song { .. } => self.arrived(),
                Event::State(State::Ended) => self.ended(),
                Event::State(State::Paused) => self.keep(QueueMoment::Paused),
                Event::Bridge { .. } => self.bridge(),
                Event::Error { .. } => self.sync_when_due(),
                _ => {}
            }
        }
        match e {
            Event::Song { .. } | Event::Looped { .. } | Event::State(_) | Event::Position { .. } | Event::Placed { .. } | Event::Mixing(_)
                | Event::Mixes { .. } | Event::Buffering(_) | Event::Following(_) | Event::Waiting(_) => self.remotes.played(&self.engine),
            Event::Stopped { .. } if !self.engine.superseded(e) => self.core.session.sleep_stopped(),
            Event::Title(announced) => self.aired(announced.clone()),
            _ => {}
        }
    }

    /// Looks in the library for the cover of the song a station `announced` without a picture; found while
    /// it is still on, the station's title is said again, for the clients to show it.
    fn aired(&self, announced: Announced) {
        let station = self.engine.status_with(|s| s.id.clone());
        let Some(station) = station.filter(|_| announced.picture.is_none() && !self.offline) else {
            return;
        };
        let me = self.clone();
        self.run(async move {
            if me.client.clone().air_cover(station, announced.title.clone()).await
                && me.engine.status_with(|s| s.announced.as_ref() == Some(&announced)) {
                #[cfg(feature = "desktop")]
                me.mpris_changed();
                (me.out)(Said::Engine(Event::Title(announced)));
            }
        });
    }

    /// Tells the media controls the song or state changed.
    #[cfg(feature = "desktop")]
    pub fn mpris_changed(&self) {
        if let Some(m) = &self.media {
            m.mpris.changed();
        }
    }

    /// Tells the media controls of engine event `e`: the song, what a station announces or the state changed,
    /// or the place jumped (a seek, a restart, a song coming in past its start).
    #[cfg(feature = "desktop")]
    fn mpris_heard(&self, e: &Event) {
        let Some(m) = &self.media else { return };
        if matches!(e, Event::Song { .. } | Event::State(_) | Event::Looped { .. } | Event::Bridge { .. } | Event::Title(_)) {
            m.mpris.changed();
        }
        let jumped = self.engine.status_with(|s| m.seen.lock().jumped(s));
        if jumped && self.remotes.elsewhere().is_none() {
            m.mpris.seeked();
        }
    }

    /// Pings the server in the background, fills an offline index that is empty or behind the server,
    /// flushes pending writes and asks again for the favourites the restored queue's seals still wait for;
    /// a library read from files is read again, offline too.
    pub fn check(&self) {
        let rescans = self.core.any_rescans();
        if rescans {
            self.rescan();
        }
        if self.offline {
            return;
        }
        let me = self.clone();
        self.run(async move {
            let r = me.client.read_now(Read::Ping).await.map(|_| ());
            let ok = r.is_ok();
            (me.out)(Said::Reachable(r));
            // Search and the songs list read the offline index, where the profile keeps one.
            if ok && !rescans {
                if me.core.any_empty_index() {
                    me.sync();
                } else if !cfg!(target_arch = "wasm32") {
                    // The pages read by now may have left a few rows in an index never filled. A browser's
                    // page asks itself, as nothing here can sync for it.
                    me.sync_when_due();
                }
            }
            let _ = me.client.flush_pending().await;
            if ok {
                me.client.clone().queue_favourites_missed(me.shown()).await;
            }
        });
        self.imports_update();
    }

    /// While the app is in sight, the imported playlists not updated for a day follow their links
    /// (`Client::imports_update_due`); never in the background.
    fn imports_update(&self) {
        if self.offline || !self.seen.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        self.run(async move {
            if me.client.clone().imports_update_due().await > 0 {
                me.sync_kept(nori_core::transfers::KeptCheck::Opened);
                (me.out)(Said::Imported);
            }
        });
    }

    /// Checks for a newer release of nori: `asked` from the settings, else once a day while the setting
    /// is on (a client that shows updates asks as a session opens). [`UpdateFound::of`] says what is
    /// said.
    pub fn update_check(&self, asked: bool) {
        self.desktop_update_check(asked, None);
    }

    /// Only installations that can verify and replace their own package opt into downloads.
    pub fn desktop_update_check(&self, asked: bool, package: Option<nori_core::update::DesktopPackage>) {
        if crate::store_build() {
            return;
        }
        let me = self.clone();
        self.run(async move {
            let targets = package.map(|p| vec![p.target()]).unwrap_or_default();
            let check = me.client.update_check(asked, nori_core::app_version().into(), targets).await;
            if let Some(found) = UpdateFound::of(check, asked, package.is_some()) {
                (me.out)(Said::Update(found));
            }
        });
    }

    /// Offers the downloads an analysis when an update changed it, once per change, with AutoMix on (a
    /// client asks as a session opens).
    pub fn analysis_offer(&self) {
        let me = self.clone();
        self.run(async move {
            if let Some(offer) = me.core.analysis_offer_at_start() {
                (me.out)(Said::AnalysisOffer(offer));
            }
        });
    }

    /// Reads back the downloads lacking an analysis or the beat model's read (`Core::download_unanalysed`),
    /// under the downloads' progress.
    pub fn analyse_downloads(&self) {
        let Some(d) = self.downloader.clone() else { return };
        let out = self.out.clone();
        self.run(async move {
            if d.measure_saved() > 0 {
                out(Said::Working);
            }
        });
    }

    /// Fills the offline index from the server, on a thread of its own: its pages are written between
    /// requests, which would hold up the session's other tasks.
    pub fn sync(&self) {
        self.sync_saying(true, false);
    }

    /// Syncs the offline index without a word when the server's library changed since its last sync
    /// (`Client::sync_due`): as the server answers, as the app comes into sight, and after a song would not play.
    fn sync_when_due(&self) {
        if self.offline {
            return;
        }
        let me = self.clone();
        self.run(async move {
            // Another check may have started one while this one waited for the server.
            if me.client.sync_due().await && !me.syncing() {
                me.sync_saying(false, true);
            }
        });
    }

    /// Reads a library of files again ([`ProfileRules::rescans`]): only what changed is read, and it is
    /// said only when it fills an empty library or fails. How far it is: [`Session::sync_progress`].
    fn rescan(&self) {
        if !self.syncing() {
            self.sync_saying(self.core.index_size().map_or(true, |s| s.songs == 0), true);
        }
    }

    /// [`Session::sync`], its start and end noted or not; followed either way ([`Said::Syncing`]).
    fn sync_saying(&self, said: bool, automatic: bool) {
        use std::sync::atomic::Ordering;
        /// A sync counted as running until it ends, a panic included.
        struct Counted(Handle);
        impl Drop for Counted {
            fn drop(&mut self) {
                self.0.syncs.fetch_sub(1, Ordering::AcqRel);
            }
        }
        self.syncs.fetch_add(1, Ordering::AcqRel);
        (self.out)(Said::Syncing { changed: false });
        let counted = Counted(self.clone());
        crate::spawn("nori-sync", move || {
            let me = counted.0.clone();
            let out = me.out.clone();
            if said {
                out(Said::Note(Note::Indexing));
            }
            let before = me.core.index_version();
            let synced = if automatic { block_on(me.client.sync_automatic(me.offline)) } else { block_on(me.client.sync_library()) };
            if synced.is_ok() && !me.offline && me.rules().indexed && me.core.auto_download_library() {
                if let Ok(queued) = block_on(me.client.sync_library_downloads()) {
                    me.kept_changed(nori_core::transfers::KeptChange { queued, gone: Vec::new() }, MobileData::Unapproved);
                }
            }
            drop(counted);
            out(Said::Syncing { changed: synced.is_ok() && me.core.index_version() != before });
            match synced {
                Ok(total) if said => out(Said::Note(Note::Indexed(total))),
                Ok(_) => {}
                Err(e) => out(Said::Note(Note::IndexStopped(e))),
            }
        });
    }

    /// How far the library's sync is, when it can say: the files read of a library of files.
    pub fn sync_progress(&self) -> Option<nori_core::providers::local::SyncProgress> {
        self.client.sync_progress()
    }

    /// Whether a sync of the library runs ([`Said::Syncing`]).
    pub fn syncing(&self) -> bool {
        self.syncs.load(std::sync::atomic::Ordering::Acquire) > 0
    }

    /// Restores the saved queue, paused at its position, shuffled, repeating and with the songs added by
    /// hand or by autofill marked as it was, its seals as its sources' favourites have them now
    /// ([`Client::queue_favourites`]); with none saved
    /// the queue is empty (the one left by the profile open before, a jam's host's songs, is no queue of
    /// this one's).
    /// A queue the last run ended while opening is set aside: this one starts empty.
    fn restore(&self) {
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            return;
        }
        use nori_core::alog::{self, CrashEvent};
        let session = &self.core.session;
        let Some(_running) = nori_core::recovery::restoring_queue(self.profile_id.clone()) else {
            if let Err(e) = self.core.set_aside_queue() {
                alog::info(&format!("the queue that crashed the last run was not set aside: {e}"));
            }
            session.set(Vec::new(), None, false, None);
            return self.engine.queue_changed();
        };
        let saved = self.core.load_queue();
        let empty = if saved.is_ok() { CrashEvent::NoSavedQueue } else { CrashEvent::SavedQueueReadFailed };
        let Some(q) = saved.ok().filter(|q| !q.songs.is_empty()) else {
            session.set(Vec::new(), None, false, None);
            alog::crash(empty);
            return self.engine.queue_changed();
        };
        let (index, position_ms) = (q.index, q.position_ms as i64);
        let at = self.set_kept(q);
        self.engine.go_to(at.at.unwrap_or(index) as usize, position_ms);
        self.after_kept(&at);
    }

    /// Sets kept queue `q`: its order, repeat, page and marks as they were.
    fn set_kept(&self, q: nori_core::PlayQueue) -> nori_core::playlist::QueueChange {
        let session = &self.core.session;
        let ids = q.songs.iter().map(Keyed::key).collect();
        let at = match q.order {
            Some(order) => session.set_shuffled(ids, order, Some(q.index), q.origin),
            None => session.set(ids, Some(q.index), false, q.origin),
        };
        session.mark(nori_core::playlist::queue_saved_hands(q.songs.len() as u32, q.queued, q.auto));
        session.repeat(q.repeat);
        self.engine.set_repeat(q.repeat);
        self.engine.queue_changed();
        at
    }

    /// Brings a kept queue up to date: the rest of its page's songs, and its seals as they are now.
    fn after_kept(&self, change: &nori_core::playlist::QueueChange) {
        if change.follows {
            self.follow();
        }
        if !self.offline {
            let (client, hearts) = (self.client.clone(), self.shown());
            self.run(async move { client.queue_favourites(hearts).await });
        }
    }

    /// Takes back queue `id`, played before this one on the device playing ([`crate::player::QueueShown::previous`]).
    /// The two swap, so it is undone the same way.
    pub fn restore_previous(&self, id: i64) {
        match self.playback() {
            crate::player::Playback::Here => self.restore_previous_here(id),
            // Only on its own word: the device can have changed since the press, to one with an older nori.
            crate::player::Playback::There(e) if e.offers(id) => e.send(Op::RestoreQueue { id }),
            _ => {}
        }
    }

    /// Lets go of queue `id` on offer, on the device playing. `back`: undoes that, while it still can be.
    pub fn dismiss_previous(&self, id: i64, back: bool) {
        if !back {
            self.plays.lock().dismissed_queue = Some(id);
        }
        match self.playback() {
            crate::player::Playback::Here => {
                if !self.dismiss_previous_here(id, back) && back {
                    self.note(Note::NothingToPutBack);
                }
            }
            crate::player::Playback::There(e) if back || e.offers(id) => e.send(Op::DismissQueue { id, back }),
            _ => {}
        }
    }

    pub(crate) fn dismiss_previous_here(&self, id: i64, back: bool) -> bool {
        let done = if back { self.core.previous_put_back(id) } else { self.core.previous_dismiss(id) };
        if done {
            self.keeper.later(queue_keep(QueueMoment::Edited).save_after_ms);
            self.remotes.played(&self.engine);
        }
        done
    }

    /// [`Handle::restore_previous`] here: it plays on while music plays and waits paused otherwise. The
    /// stored songs are read among the session's tasks. A song picked meanwhile plays instead, and so does
    /// one a press for a queue no longer on offer finds loading.
    pub(crate) fn restore_previous_here(&self, id: i64) {
        match self.core.previous_id() {
            Some(on_offer) if on_offer == id => {}
            // The second press of a double click named the queue already taken: nothing to say.
            Some(_) => return,
            None => return self.note(Note::NothingToPutBack),
        }
        let pressed = self.picked();
        let me = self.clone();
        self.run(async move {
            let read = me.core.previous_prepare(id).unwrap_or(false);
            let plays = me.plays.lock();
            // Playback handed to another device meanwhile goes on there.
            if plays.closed || plays.pressed != pressed || me.elsewhere().is_some() {
                return;
            }
            let (heard, ms, state, song) = me.engine.status_with(|s| (s.index.zip(s.seq), played_ms(s), s.state, s.id.clone()));
            // During a mix the queue is already on the next song, and only its own entry stays.
            let audible = me.core.previous_continues(heard.map(|(_, seq)| seq)) && heard.is_some_and(|(_, seq)| me.core.session.playlist(|p| p.current().is_some_and(|c| p.seqs()[c] == seq)));
            let Some(q) = read.then(|| me.core.previous_swap_at(id, heard, ms)).flatten() else {
                drop(plays);
                me.remotes.played(&me.engine);
                if me.core.previous_id().is_none() {
                    me.note(Note::NothingToPutBack);
                }
                return;
            };
            let (index, position_ms) = (q.index, q.position_ms as i64);
            // Both queues are on the same song after a tap on the one playing in a list: it goes on.
            let goes_on = audible && matches!(state, State::Playing | State::Paused) && q.songs.get(index as usize).map(Keyed::key) == song;
            let change = me.set_kept(q);
            let at = change.at.unwrap_or(index) as usize;
            if goes_on {
                // Nothing to move.
            } else if state == State::Playing {
                me.engine.play_at(at, position_ms);
            } else {
                me.engine.park_at(at, position_ms);
            }
            drop(plays);
            me.told_of_edit();
            me.after_kept(&change);
        });
    }

    /// Something else is about to play here: a queue with songs added by hand can be taken back
    /// (`Core::queue_replaced_at`). A handoff can already include the songs added by hand.
    fn queue_replaced(&self, ids: &[ItemKey], marks: Option<&nori_core::QueueMarks>, continues: bool) {
        if !self.core.session.offers_previous() {
            return;
        }
        let added: Vec<_> = match marks {
            Some(m) if m.started => {
                let auto: std::collections::HashSet<_> = m.auto.iter().copied().collect();
                ids.iter().enumerate().filter(|(i, _)| !auto.contains(&(*i as u32))).map(|(_, id)| id.clone()).collect()
            }
            Some(m) => m.queued.iter().filter_map(|&i| ids.get(i as usize).cloned()).collect(),
            None => Vec::new(),
        };
        let (heard, ms) = self.engine.status_with(|s| (s.index.zip(s.seq), played_ms(s)));
        self.core.queue_replaced_at(heard, ms, &added, continues);
    }

    /// A new group takes a copy of this library's queue in the pairing
    /// transaction. Flush a recent seek or edit before the old session closes.
    pub fn keep_before_pairing(&self, library: &str) {
        if self.profile_id == library && self.core.kind() != nori_core::settings::ServerKind::Group {
            self.keep(QueueMoment::Closing);
        }
    }

    /// Saves the queue and pushes it to the server as `rules::queue_keep` says for `moment`.
    pub fn keep(&self, moment: QueueMoment) {
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            return;
        }
        let k = queue_keep(moment);
        if k.save_after_ms > 0 {
            self.keeper.later(k.save_after_ms);
        } else {
            save(&self.core, &self.engine);
        }
        if k.push && self.rules().subsonic {
            let (client, st) = (self.client.clone(), self.engine.status());
            self.run(async move {
                let _ = client.playlist_push(st.id.clone(), st.position_now().max(0)).await;
            });
        }
    }

    /// Plays `songs` from `start` (with `shuffle`, from wherever shuffle starts), on the device playing.
    /// Provider songs are dropped unless picked: the server downloads whatever is requested. `from` is the
    /// page the songs are the list of (`playlist_set`).
    pub fn play(&self, songs: Vec<Song>, start: usize, shuffle: bool, from: Option<PageOrigin>) {
        self.picked();
        self.play_kept(songs, start, shuffle, from, false);
    }

    /// `songs` as the queue around the song playing, `songs[at]`: it goes on where it is, playing or
    /// paused, rather than starting again (a tap on it in a list). Any other song plays as [`Handle::play`]
    /// would. True when it went on.
    pub fn keep_playing(&self, songs: Vec<Song>, at: usize, from: Option<PageOrigin>) -> bool {
        self.picked();
        self.play_around(songs, at, from)
    }

    fn play_around(&self, songs: Vec<Song>, at: usize, from: Option<PageOrigin>) -> bool {
        #[cfg(feature = "plugins")]
        if self.local_receiver().is_some() {
            self.play_kept(songs, at, false, from, false);
            return false;
        }
        let playing = match self.elsewhere().filter(|_| !self.guest) {
            Some(e) => e.song().map(Keyed::key),
            // The last song stays visible after the queue ends, but there is nothing to resume.
            None => self.engine.status_with(|s| s.id.clone().filter(|_| matches!(s.state, State::Playing | State::Paused))),
        };
        let keep = playing.as_ref().zip(songs.get(at)).is_some_and(|(key, song)| song.is(key));
        self.play_kept(songs, at, false, from, keep);
        keep
    }

    /// Fetches `what`'s songs among the session's tasks and hands them to `then`; says so when that fails.
    fn fetched(&self, what: Fetch, then: impl FnOnce(&Handle, Vec<Song>) + Send + 'static) {
        let me = self.clone();
        self.run(async move {
            match what.songs(&me.client).await {
                Ok(songs) => then(&me, songs),
                Err(e) => me.note(Note::SongsFailed(e)),
            }
        });
    }

    /// Supersedes any earlier [`PendingPlay`].
    pub(crate) fn picked(&self) -> u64 {
        let mut plays = self.plays.lock();
        plays.pressed += 1;
        plays.pressed
    }

    /// Reserves this Play before the client waits for songs or sends the work to another thread.
    pub fn pending_play(&self) -> PendingPlay {
        PendingPlay { session: self.clone(), pressed: self.picked() }
    }

    /// Plays an album, playlist or artist once its songs are fetched, unless something else is picked
    /// first; a radio from the song playing goes on with it.
    pub fn play_later(&self, what: Fetch, shuffle: bool) {
        if matches!(what, Fetch::Album(..) | Fetch::DownloadedAlbum(..)) {
            nori_core::alog::crash(nori_core::alog::CrashEvent::AlbumPlayRequested);
        }
        let play = self.pending_play();
        let pressed = play.pressed;
        let me = self.clone();
        self.run(async move {
            let note = match play.fetch(what, shuffle).await {
                Ok(0) => Note::NothingToPlay,
                Err(e) => Note::SongsFailed(e),
                Ok(_) => return,
            };
            let current = {
                let plays = me.plays.lock();
                !plays.closed && plays.pressed == pressed
            };
            if current {
                me.note(note);
            }
        });
    }

    /// On the device playing, adds songs right after the current one (`next`) or after the pending hand-added songs.
    pub fn enqueue(&self, songs: Vec<Song>, next: bool) {
        let plays = self.plays.lock();
        if !plays.closed {
            self.add(songs, next);
        }
    }

    /// Enqueues an album, playlist or artist once fetched.
    pub fn enqueue_later(&self, what: Fetch, next: bool) {
        self.fetched(what, move |me, songs| me.enqueue(songs, next));
    }

    /// The account's active device while it is another one, which the player shows and every control
    /// here acts on.
    pub fn elsewhere(&self) -> Option<crate::remote::Elsewhere> {
        self.remotes.elsewhere()
    }

    /// The jam this profile is a guest in, as the player shows it in place of this device's own playback:
    /// the host's song, its queue around it and the playhead. A guest's controls reach no device.
    pub fn jam_playing(&self) -> Option<crate::remote::Elsewhere> {
        self.remotes.jam_playing()
    }

    /// Plays or pauses; a queue restored but never started starts where it was.
    pub fn toggle(&self) {
        if !self.there(Press::Toggle) && !self.start_restored() {
            self.engine.toggle();
        }
    }

    /// Plays; a queue restored but never started starts where it was.
    pub fn resume(&self) {
        if !self.there(Press::Play) {
            self.play_here();
        }
    }

    /// Plays here; a queue restored but never started starts where it was.
    pub(crate) fn play_here(&self) {
        if !self.start_restored() {
            self.engine.play();
        }
    }

    /// Pauses, on the device playing.
    pub fn halt(&self) {
        if !self.there(Press::Pause) {
            self.engine.pause();
        }
    }

    /// Resume a restored queue before the engine has started it.
    fn start_restored(&self) -> bool {
        let Some(ms) = self.engine.status_with(|s| (s.state == State::Idle).then(|| s.position_now())) else { return false };
        let Some(at) = self.core.session.playlist(|p| p.current()) else { return false };
        self.engine.play_at(at, ms);
        true
    }

    pub fn previous(&self) {
        if !self.there(Press::Previous) {
            self.engine.previous();
        }
    }

    pub fn seek(&self, ms: i64) {
        if !self.there(Press::Seek { ms }) {
            self.engine.seek(ms);
            // A transfer can read our position before the decoder reports the seek.
            self.remotes.played(&self.engine);
        }
    }

    /// Plays the song at list index `index`.
    pub fn jump(&self, index: usize) {
        self.jump_at(index, 0);
    }

    /// Like [`Handle::jump`], starting at `ms` and returning the engine's jump number when playing
    /// here. A remote jump carries only the index and has no local number.
    pub fn jump_at(&self, index: usize, ms: i64) -> Option<u64> {
        self.picked();
        if self.there(Press::Jump { index: index as u32 }) {
            return None;
        }
        let jump = self.engine.play_at(index, ms);
        self.remotes.played(&self.engine);
        Some(jump)
    }

    #[cfg(feature = "plugins")]
    pub(crate) fn local_receiver(&self) -> Option<&crate::receiver::Receiver> {
        self.receiver.as_ref().filter(|r| r.local())
    }

    /// Sends `press` to the active device while it is another one; false while this one plays. A jam
    /// guest's go by its role ([`nori_core::remote::Remote::jam_press`]): to the host, carried out here
    /// (false), or nowhere; its volume is its own.
    fn there(&self, press: Press) -> bool {
        if self.guest {
            let jam = self.jam_playing();
            return match jam.as_ref().and_then(|j| Some((j, j.jam_op(press)?))) {
                Some((j, op)) => j.jam_press(op) != Reach::Here,
                None => !matches!(press, Press::Volume { .. }),
            };
        }
        #[cfg(feature = "plugins")]
        if let Press::Volume { level } = press {
            if self.cast_took(level) {
                return true;
            }
        }
        let Some(e) = self.elsewhere() else {
            #[cfg(feature = "plugins")]
            if let Some(receiver) = self.local_receiver() {
                return receiver.press(press);
            }
            return self.remote().is_some_and(|r| r.pressed_here(press));
        };
        if let Some(op) = e.op(press) {
            e.send(op);
        }
        true
    }

    /// The remote control and jams, while switched on: other devices to control, the jam hosted.
    pub fn remote(&self) -> Option<Arc<nori_core::remote::Remote>> {
        self.remotes.get()
    }

    /// The app came into sight or left it: a mirrored device's clock and the search for a playing
    /// device follow only while it is seen. Leaving it, what was written goes into the database's file.
    pub fn in_sight(&self, seen: bool) {
        self.seen.store(seen, std::sync::atomic::Ordering::Relaxed);
        // The player shows on every page of a desktop client while it is seen.
        #[cfg(feature = "plugins")]
        self.player_shown(seen);
        if !seen {
            self.core.session.settings.clone().checkpoint();
        } else {
            self.retry_pending();
            self.sync_kept(nori_core::transfers::KeptCheck::Shown);
            if self.core.any_rescans() {
                self.rescan();
            } else {
                self.sync_when_due();
            }
            self.imports_update();
        }
        let Some(remote) = self.remote() else { return };
        remote.clone().sight(if seen { nori_core::remote::Sight::Screen } else { nori_core::remote::Sight::Nothing });
        if seen {
            remote.discover_active(true);
        }
    }

    /// With `playOnBluetooth` on, a Bluetooth audio device connecting plays, as a play press does; the
    /// plugin host is how the desktop hears them, and watches Bluetooth only while this is on.
    #[cfg(feature = "plugins")]
    fn follow_bluetooth(&self) {
        let Some(plugins) = &self.plugins else { return };
        let on = self.core.session.settings.effective().is_some_and(|p| p.play_on_bluetooth);
        let me = self.weak();
        plugins.hear_outputs_connect(on.then(|| {
            Arc::new(move || {
                if let Some(parts) = me.upgrade() {
                    Handle::of(parts).resume();
                }
            }) as Arc<dyn Fn() + Send + Sync>
        }));
    }

    fn retry_pending(&self) {
        if self.offline {
            return;
        }
        let session = self.weak();
        let client = self.client.clone();
        self.run(async move {
            // A network watcher can still reach a closed session while its last tasks finish.
            if session.upgrade().is_none_or(|s| s.plays.lock().closed) {
                return;
            }
            if let Err(e) = client.flush_pending().await {
                nori_core::alog::info(&format!("replaying pending writes: {e}"));
            }
        });
    }

    /// Retry waiting playback, autofill, downloads, remote connections and queued writes
    /// when the network returns, even if the app stayed in sight.
    pub fn network_back(&self) {
        self.engine.network_back();
        if self.downloader.as_ref().is_some_and(|d| d.network_back()) {
            (self.out)(Said::Working);
        }
        if !self.guest && self.elsewhere().is_none() && self.core.session.network_back() {
            self.refill();
        }
        if let Some(r) = self.remote() {
            r.network_back();
        }
        self.retry_pending();
        self.network_cost_changed();
        (self.out)(Said::NetworkBack);
    }

    /// The network may cost another than it did: what plugins wait to fetch for free is looked at.
    pub fn network_cost_changed(&self) {
        #[cfg(feature = "plugins")]
        if let Some(receiver) = &self.receiver {
            receiver.metered(self.client.metered());
        }
        #[cfg(feature = "plugins")]
        if let Some(plugins) = &self.plugins {
            plugins.network_changed();
        }
    }

    /// Makes or drops the remote as the settings say, and serves while remote control is on.
    fn follow_remote(&self) {
        let prefs = self.core.session.settings.effective().unwrap_or_default();
        if self.offline || !self.rules().remote || !(prefs.remote_control || self.guest) {
            return self.remotes.set(None);
        }
        let remote = self.remotes.get().unwrap_or_else(|| {
            #[cfg(feature = "desktop")]
            let mdns = self.discovery.is_none().then(crate::remote::Mdns::new);
            #[cfg(feature = "desktop")]
            let discovery = self.discovery.clone().or_else(|| mdns.clone().map(|m| m as Arc<dyn nori_core::remote::Discovery>));
            #[cfg(not(feature = "desktop"))]
            let discovery = self.discovery.clone();
            let player = Arc::new(crate::remote::HostPlayer(self.clone()));
            let r = nori_core::remote::Remote::with_tasks(self.client.clone(), self.device.clone(), player, self.shown(), discovery, self.sync.clone(), self.tasks.clone());
            #[cfg(feature = "desktop")]
            if let Some(m) = &mdns {
                m.serve(&r);
            }
            // A guest listening along plays its jam's music here.
            if self.guest {
                r.follow_with(Some(Arc::new(crate::remote::Along { engine: self.engine.clone(), session: self.core.session.clone() })));
            }
            self.remotes.set(Some(r.clone()));
            self.remotes.played(&self.engine);
            #[cfg(feature = "plugins")]
            self.outputs_changed();
            if !self.seen.load(std::sync::atomic::Ordering::Relaxed) {
                r.clone().sight(nori_core::remote::Sight::Nothing);
            } else if prefs.remote_control && !self.guest {
                r.clone().discover_active(true);
            }
            r
        });
        // A guest is no device of the account's; it follows its jam.
        remote.clone().serve(prefs.remote_control && !self.guest);
        if self.guest {
            remote.clone().watch(true);
        }
        self.remotes.played(&self.engine);
    }

    /// Removes the song at list index `index` on the device playing; if it was playing, the next one
    /// takes its place.
    pub fn remove(&self, index: usize) {
        self.plays.lock().dismissed_queue = None;
        if !self.there(Press::Remove { index: index as u32 }) {
            self.remove_here(index);
        }
    }

    /// Removes everything after the current song, on the device playing; [`Handle::put_back_cleared`]
    /// undoes it.
    pub fn clear_upcoming(&self) {
        self.plays.lock().dismissed_queue = None;
        if !self.there(Press::Clear) {
            self.clear_here();
        }
    }

    pub(crate) fn clear_here(&self) {
        self.core.session.clear_upcoming();
        self.edited();
    }

    /// Undoes the last clear where it was made (here, or on the device playing): the songs it took out
    /// go back where they were; the playing song is unchanged.
    pub fn put_back_cleared(&self) {
        self.put_back_removed(None);
    }

    /// Undoes the removal of `id` where it was removed.
    pub fn put_back(&self, id: &ItemKey) {
        self.put_back_removed(Some(id));
    }

    fn put_back_removed(&self, id: Option<&ItemKey>) {
        let back = match (self.elsewhere(), id) {
            (Some(e), Some(id)) => e.put_back(id),
            (Some(e), None) => e.put_back_cleared(),
            (None, id) => self.restore_here(id),
        };
        if !back {
            self.note(Note::NothingToPutBack);
        }
    }

    /// Undoes the last removal here while its undo is on offer (`nori_queue::undo`), for a client that
    /// shows no undo of its own.
    pub fn undo(&self) {
        let dismissed = self.plays.lock().dismissed_queue.take();
        if let Some(id) = dismissed {
            self.dismiss_previous(id, true);
        } else if self.elsewhere().is_some() || !self.restore_here(None) {
            self.note(Note::NothingToPutBack);
        }
    }

    /// Moves the song at list index `from` to `to`, on the device playing.
    pub fn move_song(&self, from: usize, to: usize) {
        if !self.there(Press::Move { from: from as u32, to: to as u32 }) {
            self.move_here(from, to);
        }
    }

    pub fn shuffle(&self, on: bool) {
        if !self.there(Press::Shuffle { on }) {
            self.shuffle_here(on);
        }
    }

    /// A page's Shuffle and Play as they stand (`pages::hero_buttons`): for the queue `page` started while it
    /// is the one in play, `playing` or `buffering`, here or on the device the player shows.
    pub fn page_buttons(&self, page: &PageOrigin, playing: bool, buffering: bool) -> nori_core::pages::HeroButtons {
        nori_core::pages::hero_buttons(self.page_playing().as_ref() == Some(page), playing, buffering, true, true)
    }

    /// The page the queue the player shows was started from; None if unknown.
    pub fn page_playing(&self) -> Option<PageOrigin> {
        match self.playback() {
            crate::player::Playback::There(e) => e.mirror.page,
            _ => self.core.session.origin(),
        }
    }

    pub fn repeat(&self, mode: u8) {
        if !self.there(Press::Repeat { mode }) {
            self.repeat_here(mode);
        }
    }

    /// The next repeat mode after the one shown (`nori_core::rules::queue_next_repeat`), on the device playing.
    pub fn cycle_repeat(&self) {
        let now = match self.playback() {
            crate::player::Playback::Here => self.core.session.playlist(|p| p.repeat()),
            crate::player::Playback::There(e) | crate::player::Playback::Jam(Some(e)) => e.mirror.repeat,
            crate::player::Playback::Jam(None) => return,
        };
        self.repeat(nori_core::rules::queue_next_repeat(now));
    }

    /// The settings the queue shown plays on by, as the device playing it has them
    /// ([`nori_core::settings_model::queue_settings`]).
    pub fn queue_modes(&self) -> Option<nori_core::settings_model::QueueModes> {
        self.playback().modes(|| self.core.session.settings.prefs(nori_core::settings_model::queue_modes))
    }

    /// Sets AutoMix or autofill for the queue shown: here, or on the device playing it while that is another
    /// one. A jam's guest sets neither.
    pub fn queue_setting(&self, name: &str, value: &str) {
        use crate::player::Playback;
        match self.playback() {
            Playback::Here => {
                self.setting(name, value);
            }
            Playback::There(e) => e.send(nori_remote::wire::Op::QueueMode { name: name.into(), value: value.into() }),
            Playback::Jam(_) => {}
        }
    }

    /// Another device set one of this queue's settings: the client reads its settings again.
    pub(crate) fn queue_mode_from_afar(&self, name: &str, value: &str) {
        if self.setting(name, value).is_some() {
            (self.out)(Said::Overridden);
        }
    }

    /// Starts pending work. Only a mobile data prompt can grant approval for the submitted songs.
    fn start_downloads(&self, queued: &DownloadQueued, mobile: MobileData) {
        if let Some(d) = &self.downloader {
            d.start_queued(DOWNLOADS_AT_ONCE, queued, mobile);
            (self.out)(Said::Working);
        }
    }

    /// What the downloads are doing now, for the client's progress: a batch's bytes, then the work on the
    /// saved songs; None once all is done. One [`held`](nori_core::transfers::Progress::held) stands still until
    /// [`Said::Working`].
    pub fn progress(&self) -> Option<nori_core::transfers::Progress> {
        let waiting = self.offline || self.downloader.as_ref().is_some_and(|d| d.waiting());
        self.core.download_progress(waiting, nori_core::db::now_ms())
    }

    /// Queues `songs` for download (their covers kept too) and starts the downloader; one big enough asks
    /// first ([`Said::DownloadAsk`]).
    pub fn download(&self, songs: Vec<Song>) {
        self.request_download(DownloadRequest::Songs(songs));
    }

    fn request_download(&self, request: DownloadRequest) {
        // A client may still have the previous profile's dialog open.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let metered = self.client.metered();
        let free = || self.store.as_ref().and_then(|s| crate::free_bytes(&s.download_dir()));
        let size = match &request {
            DownloadRequest::Account(batch, _) => batch.ask(free()),
            DownloadRequest::Songs(songs) | DownloadRequest::Playlist(_, songs) => self.core.download_ask_for(songs, free()),
            // Failed rows are already accounted for in the queue.
            DownloadRequest::Retry(_) => None,
        };
        if let Some(said) = download_question(id, size, metered) {
            *self.download_asked.lock() = Some(AskedDownload { id, request, metered });
            (self.out)(said);
        } else {
            self.download_now(request, MobileData::Unapproved);
        }
    }

    /// A late answer to a replaced question must leave the current one alone.
    pub fn download_answered(&self, id: u64, yes: bool) {
        let Some(asked) = self.download_asked.lock().take_if(|q| q.id == id).filter(|_| yes) else { return };
        self.download_now(asked.request, if asked.metered { MobileData::Approved } else { MobileData::Unapproved });
    }

    fn download_now(&self, request: DownloadRequest, mobile: MobileData) {
        let queued = match request {
            DownloadRequest::Playlist(id, songs) => return self.download_playlist_now(id, songs, mobile),
            DownloadRequest::Account(batch, automatic) => match batch.queue(automatic) {
                Ok(queued) => {
                    (self.out)(Said::Working);
                    Ok(queued)
                }
                Err(e) => return self.note(Note::SongsFailed(e)),
            },
            DownloadRequest::Songs(songs) => self.core.download_queue(songs),
            DownloadRequest::Retry(mut again) => {
                // Retry the existing rows only. Inserting a snapshot could undo a Stop while the dialog was open.
                again.retain(|id| self.core.rules_of(&id.source).is_some_and(|r| r.downloads));
                self.core.transfers().with(|t| again.retain(|id| t.phase(id) == Some(nori_core::DownloadPhase::Failed)));
                if again.is_empty() {
                    return;
                }
                Ok(DownloadQueued { again, fresh: Vec::new() })
            }
        };
        match queued {
            Ok(queued) => {
                self.note(queued_note(&queued));
                self.keep_download_covers();
                self.start_downloads(&queued, mobile);
            }
            Err(e) => self.note(Note::DownloadFailed(e)),
        }
    }

    /// Stops downloading `ids`: those waiting leave the queue, a failed one is let go, and one arriving
    /// stops where it is.
    pub fn downloads_stop(&self, ids: &[ItemKey]) {
        // A song saved already is kept: removing it is Remove download's, not Stop's.
        let ids: Vec<ItemKey> = {
            let held = self.core.transfers().held();
            ids.iter().filter(|id| held.state(id) != nori_core::transfers::HeldState::Done).cloned().collect()
        };
        for id in &ids {
            let _ = self.core.download_remove(id.clone());
        }
        self.downloads_stopped(&ids);
        (self.out)(Said::Working);
    }

    /// Stops every download not finished yet.
    pub fn downloads_stop_all(&self) {
        let ids = self.core.download_cancel_all().unwrap_or_default();
        self.downloads_stopped(&ids);
        (self.out)(Said::Working);
    }

    /// Rows that left the queue also leave the progress batch and lose their mobile data approval.
    fn downloads_stopped(&self, ids: &[ItemKey]) {
        self.core.transfers().with(|t| ids.iter().for_each(|id| _ = t.removed(id)));
        if let Some(d) = &self.downloader {
            d.stop(ids);
        }
    }

    /// Retries one failed row, with the same mobile data confirmation as a song download.
    pub fn downloads_retry(&self, id: &ItemKey) {
        match self.core.download_failed_song(id) {
            Ok(Some(song)) => self.request_download(DownloadRequest::Retry(vec![song.key()])),
            Ok(None) => {}
            Err(e) => self.note(Note::DownloadFailed(e)),
        }
    }

    /// Every failed download queued again, listed on the screen or not.
    pub fn downloads_retry_failed(&self) {
        match self.core.download_failed() {
            Ok(songs) if !songs.is_empty() => self.request_download(DownloadRequest::Retry(songs.iter().map(Keyed::key).collect())),
            Ok(_) => {}
            Err(e) => self.note(Note::DownloadFailed(e)),
        }
    }

    /// Keeps the covers of the profile's downloads and lets go of the others, on a thread of its own: a
    /// cover not on this device yet is fetched.
    fn keep_download_covers(&self) {
        let Some(loader) = self.covers.clone() else { return };
        let (core, lock) = (self.core.clone(), self.covers_kept.clone());
        crate::spawn("nori-download-covers", move || {
            let _pass = lock.lock();
            if let Ok(kept) = core.download_covers() {
                loader.keep_only(&kept.owner, &kept.urls);
            }
        });
    }

    /// [`Handle::download`] of what `what` names, once fetched; a playlist and the favorites are kept
    /// downloaded as they change (`Core::download_playlist`).
    pub fn download_later(&self, what: Fetch) {
        match what.kept_id() {
            Some(id) => self.fetched(what, move |me, songs| me.download_playlist(id, songs)),
            None => self.fetched(what, |me, songs| me.download(songs)),
        }
    }

    /// Downloads playlist `id`, all of whose `songs` are given, and keeps it downloaded as it changes
    /// (`Core::download_playlist`).
    pub fn download_playlist(&self, id: String, songs: Vec<Song>) {
        self.request_download(DownloadRequest::Playlist(id, songs));
    }

    fn download_playlist_now(&self, id: String, songs: Vec<Song>, mobile: MobileData) {
        match self.core.download_playlist(id, songs) {
            Ok(change) => {
                self.note(queued_note(&change.queued));
                self.kept_changed(change, mobile);
            }
            Err(e) => self.note(Note::DownloadFailed(e)),
        }
    }

    /// Brings the playlists kept downloaded up to date with the server when `check` is due
    /// (`Client::kept_playlists_sync`).
    fn sync_kept(&self, check: nori_core::transfers::KeptCheck) {
        if self.offline || !self.rules().downloads {
            return;
        }
        let me = self.clone();
        self.run(async move {
            if let Ok(change) = me.client.kept_playlists_sync(check).await {
                me.kept_changed(change, MobileData::Unapproved);
            }
        });
    }

    /// Changes `playlist` where it is kept (`Client::playlist_change`); what it changed of the downloads
    /// follows. Waits for it; not on a UI thread.
    pub fn playlist_change(&self, playlist: nori_core::Playlist, change: PlaylistChange) -> Result<PlaylistChanged, NetError> {
        self.send_playlist_change(self.client.clone().prepare_playlist_change(playlist, change))
    }

    /// Sends an edit reserved on the caller's turn, with the usual search and download updates.
    pub fn send_playlist_change(&self, press: Arc<nori_core::sources::PlaylistWrite>) -> Result<PlaylistChanged, NetError> {
        let changed = block_on(press.send())?;
        if let PlaylistChanged::Done { kept } = &changed {
            self.search.playlists_changed();
            self.kept_changed(kept.clone(), MobileData::Unapproved);
        }
        Ok(changed)
    }

    /// A new radio station ([`nori_core::client::Client::station_create`]). Waits for it; not on a UI thread.
    pub fn station_create(&self, name: String, stream_url: String) -> Result<(), NetError> {
        block_on(self.client.clone().station_create(name, stream_url))
    }

    /// Deletes `station` from its source. Waits for it; not on a UI thread.
    pub fn station_delete(&self, station: nori_core::RadioStation) -> Result<(), NetError> {
        block_on(self.client.clone().station_delete(station))
    }

    /// A new playlist named `name` of `songs`, kept where `Client::new_playlist_in` says. Waits for it;
    /// not on a UI thread.
    pub fn playlist_make(&self, name: String, songs: Vec<Song>) -> Result<(), NetError> {
        block_on(self.client.clone().playlist_create(name, songs))
    }

    /// The public Spotify playlist or album `link` names, read whole (`Client::playlist_link_read`).
    /// Waits for it; not on a UI thread.
    pub fn playlist_link_read(&self, link: String) -> Result<nori_core::m3u::LinkRead, NetError> {
        block_on(self.client.clone().playlist_link_read(link))
    }

    /// The songs of this profile a page of `songs` from `from` on name (`Client::playlist_link_match`).
    /// Waits for it; not on a UI thread.
    pub fn playlist_link_match(&self, songs: Vec<nori_core::M3uEntry>, from: u32) -> Result<nori_core::m3u::LinkMatches, NetError> {
        block_on(self.client.clone().playlist_link_match(songs, from))
    }

    /// What may stand in for `entry`'s song, searched by `query` (`Client::playlist_import_candidates`).
    /// Waits for it; not on a UI thread.
    pub fn playlist_import_candidates(&self, entry: nori_core::M3uEntry, query: String) -> Result<Vec<Song>, NetError> {
        block_on(self.client.clone().playlist_import_candidates(entry, query))
    }

    /// A playlist named `name` of what `picks` chose for `list`, following `link` if it came from one
    /// (`Client::playlist_import_create`). Waits for it; not on a UI thread.
    pub fn playlist_import_make(&self, name: String, link: Option<String>, list: nori_core::m3u::ImportList, picks: Vec<nori_core::m3u::ImportPick>) -> Result<(), NetError> {
        block_on(self.client.clone().playlist_import_create(name, link, list, picks))
    }

    /// Whether `playlist` follows the link it was imported from. Reads the database; not on a UI thread.
    pub fn playlist_imported(&self, playlist: nori_core::Playlist) -> bool {
        self.client.clone().playlist_imported(playlist)
    }

    /// Imported `playlist` read again from its link (`Client::playlist_import_update`); the downloads of
    /// a kept one follow. Waits for it; not on a UI thread.
    pub fn playlist_import_update(&self, playlist: nori_core::Playlist) -> Result<nori_core::imported::ImportUpdated, NetError> {
        let updated = block_on(self.client.clone().playlist_import_update(playlist))?;
        self.sync_kept(nori_core::transfers::KeptCheck::Opened);
        Ok(updated)
    }

    /// The songs an update asked about, answered (`Client::playlist_import_answer`). Waits for it; not on a
    /// UI thread.
    pub fn playlist_import_answer(&self, playlist: nori_core::Playlist, asked: Vec<nori_core::imported::ImportAsk>, picks: Vec<nori_core::m3u::ImportPick>) -> Result<(), NetError> {
        block_on(self.client.clone().playlist_import_answer(playlist, asked, picks))?;
        self.sync_kept(nori_core::transfers::KeptCheck::Opened);
        Ok(())
    }

    /// Does what keeping playlists downloaded changed: the songs queued download, covers too, and those
    /// gone are deleted.
    fn kept_changed(&self, change: nori_core::transfers::KeptChange, mobile: MobileData) {
        self.downloads_remove(&change.gone);
        if !change.queued.fresh.is_empty() || !change.queued.again.is_empty() {
            self.keep_download_covers();
            self.start_downloads(&change.queued, mobile);
        }
    }

    /// Where song `id`'s download stands.
    pub fn download_state(&self, id: &ItemKey) -> nori_core::menus::SongDownload {
        self.download_states(std::slice::from_ref(id))[0]
    }

    /// `song` with the actual file facts of what is playing or kept as its download, probing an
    /// unprobed saved download on demand.
    pub fn song_shown(&self, song: Song) -> Song {
        let playing = self.engine.file_quality_of(&nori_core::Keyed::key(&song));
        self.analyses.song_shown(song, playing)
    }

    /// The downloaded tracks of album `id` of `source`, probing any legacy unprobed files first so
    /// the album's caption and rows show their actual downloaded quality.
    pub fn downloaded_album(&self, id: String, source: Option<String>) -> Result<Option<nori_core::AlbumDetail>, nori_core::CoreError> {
        let Some(detail) = self.core.downloaded_album(id.clone(), source.clone())? else { return Ok(None) };
        let unprobed: Vec<ItemKey> = detail.songs.iter().map(nori_core::Keyed::key).filter(|k| self.core.download_needs_probe(k.clone())).collect();
        if unprobed.is_empty() {
            return Ok(Some(detail));
        }
        self.analyses.probe_downloads(&unprobed);
        self.core.downloaded_album(id, source)
    }

    /// Where each song's download stands, told from memory: a list is drawn again each second while
    /// downloads run.
    pub fn download_states(&self, ids: &[ItemKey]) -> Vec<nori_core::menus::SongDownload> {
        use nori_core::menus::SongDownload;
        use nori_core::transfers::HeldState;
        let held = self.core.download_held(ids);
        self.core.download_waiting(ids)
            .into_iter()
            .zip(held)
            .map(|(waits, held)| match held {
                HeldState::Done => SongDownload::Done,
                HeldState::Pending if waits => SongDownload::Pending,
                HeldState::Pending | HeldState::Absent => SongDownload::None,
            })
            .collect()
    }

    /// Each song's row mark (`menus::download_glyphs`), none where downloads are not the profile's.
    pub fn download_glyphs(&self, ids: &[ItemKey], page: bool) -> Vec<nori_core::menus::DownloadGlyph> {
        if !self.rules().downloads {
            return vec![nori_core::menus::DownloadGlyph::None; ids.len()];
        }
        nori_core::menus::download_glyphs(&self.download_states(ids), page)
    }

    /// Deletes downloads from disk, and the covers no download keeps any more. More than an album or two go
    /// on a thread of their own, [`Said::Working`] once they are gone.
    pub fn downloads_remove(&self, ids: &[ItemKey]) {
        if ids.len() <= REMOVED_AT_ONCE {
            return self.downloads_removed(ids);
        }
        let (me, ids) = (self.clone(), ids.to_vec());
        crate::spawn("nori-remove", move || {
            me.downloads_removed(&ids);
            (me.out)(Said::Working);
        });
    }

    fn downloads_removed(&self, ids: &[ItemKey]) {
        if let Err(e) = self.remove_files(ids) {
            nori_core::alog::info(&format!("removing downloads: {e}"));
        }
    }

    fn remove_files(&self, ids: &[ItemKey]) -> Result<(), nori_core::CoreError> {
        if ids.is_empty() {
            return Ok(());
        }
        if let Some(store) = &self.store {
            let names = ids.iter().map(|id| self.core.download_name(id)).collect::<Vec<_>>();
            store.delete_downloads(&names).map_err(|e| nori_core::CoreError::Db { reason: e.to_string() })?;
        }
        self.core.download_settle(ids.to_vec(), vec![false; ids.len()])?;
        self.downloads_stopped(ids);
        self.keep_download_covers();
        Ok(())
    }

    /// Sets a setting by name and applies its effects, as Android's player does. None if no such setting.
    pub fn setting(&self, name: &str, value: &str) -> Option<SettingChange> {
        let remote = |p: &StoredPrefs| p.remote_control;
        let (before, remote_before) = (self.core.session.settings.prefs(|p| p.auto_mix), self.core.session.settings.in_effect(remote));
        let change = self.core.session.settings.edit_by_name(name, value)?;
        self.took(&change);
        if name == "musicFolders" && change.server {
            self.sync_when_due();
        }
        if self.core.session.settings.in_effect(remote) != remote_before {
            self.follow_remote();
        }
        if let Some(offer) = self.core.analysis_offer_on_switch(before, change.prefs.auto_mix) {
            (self.out)(Said::AnalysisOffer(offer));
        }
        Some(change)
    }

    /// Lays `overrides` (key and value as text) over the settings, for a client whose plugins run outside
    /// nori's plugin host, and applies them.
    pub fn lay_overrides(&self, overrides: Vec<(String, String)>) {
        let settings = &self.core.session.settings;
        let before = settings.effective();
        let effect = settings.set_layer(nori_core::overrides::Layer { overrides, ..settings.layer() });
        if effect != 0 || settings.effective() != before {
            self.overrides_changed(effect);
        }
    }

    /// The settings in effect changed with what plugins override: applies `effect` and follows remote
    /// control.
    pub fn overrides_changed(&self, effect: u32) {
        self.lyrics_settings_changed();
        if let Some(prefs) = self.core.session.settings.current() {
            self.apply(effect, &prefs);
        }
        self.follow_remote();
        #[cfg(feature = "plugins")]
        self.follow_bluetooth();
        (self.out)(Said::Overridden);
    }

    /// Applies the settings a backup restored (`nori_backup::restore`), as [`Session::setting`] does a
    /// change.
    pub fn backup_restored(&self, change: &SettingChange) {
        self.took(change);
        self.follow_remote();
    }

    fn took(&self, change: &SettingChange) {
        self.lyrics_settings_changed();
        self.apply(change.effect, &change.prefs);
        #[cfg(feature = "plugins")]
        self.follow_bluetooth();
        if let Some(store) = self.store.as_ref().filter(|_| change.effect & CACHE_LIMIT != 0) {
            store.set_limit(change.prefs.cache_mb.max(0) as u64 * 1024 * 1024);
        }
        if change.server {
            // Per-server settings (music folder, second address bitrate) live on the profile.
            if let Some(s) = change.prefs.active_server() {
                self.client.set_profile(net(s));
            }
        }
    }

    /// The system moved the volume by itself (its keys, where it keeps the volume), 0 to 1: the
    /// account's other devices see it.
    pub fn volume_followed(&self, v: f32) {
        self.set_level(v);
    }

    /// The volume, 0 to 1.
    pub fn volume(&self) -> f32 {
        self.level.get()
    }

    /// Sets the volume of the device playing, as the client's own control does; the account's other
    /// devices see it.
    pub fn set_volume(&self, v: f32) {
        if !self.there(Press::Volume { level: v }) {
            self.set_level(v);
        }
    }

    /// Applies a settings change's `effect` bits to the engine; a change to what is heard made while a
    /// sound page is in sight makes the next ones heard at once ([`Parts::sound_page`]).
    pub fn apply(&self, effect: u32, prefs: &StoredPrefs) {
        self.core.with_current_output(|arrival| self.apply_for(effect, prefs, arrival));
        if effect & PREVIOUS_OFFER != 0 && self.core.previous_offer_changed() {
            // Leave undo for a remote queue or a local song removal intact.
            if matches!(self.playback(), crate::player::Playback::Here) {
                self.plays.lock().dismissed_queue = None;
            }
            self.keeper.later(queue_keep(QueueMoment::Edited).save_after_ms);
            self.remotes.played(&self.engine);
            (self.out)(Said::Remote);
        }
    }

    fn apply_for(&self, effect: u32, prefs: &StoredPrefs, arrival: &OutputArrival) {
        if effect & (APPLY_AUDIO | APPLY_GAIN | SOUND) != 0 {
            self.sound_edited();
        }
        if effect & (APPLY_AUDIO | SOUND | PLAYER) != 0 {
            // Even a change to offload carries a complete sound. An output may have changed
            // since the edit, or its device command may still be ahead of us in the queue.
            let store = &self.core.session.settings;
            let layer = store.layer();
            let next = store.with_prefs(|p| settings(p, layer)).unwrap_or_else(|| settings(prefs, store.layer()));
            let (core, arrival) = (self.core.clone(), arrival.clone());
            self.engine.set_device_settings(move || {
                core.with_current_output(|current| {
                    if *current == arrival {
                        return next;
                    }
                    // An unbound output may have supplied no sound after Undo cleared the loose one.
                    let store = &core.session.settings;
                    let layer = store.layer();
                    store.prefs(|p| settings(p, layer))
                })
            });
        }
        if effect & APPLY_GAIN != 0 {
            self.engine.gain_changed();
        }
        if effect & REPLAN != 0 {
            self.engine.replan();
        }
        if effect & (APPLY_AUDIO | APPLY_GAIN | PLAYER | REPLAN) != 0 {
            self.core.session.needs_changed();
        }
    }

    /// Does what a device step said (`DeviceEffect`): loads the sound it gives and, when it asks, has the
    /// device arrive again.
    pub fn device_effect(&self, output: &str, effect: DeviceEffect) {
        let settings = &self.core.session.settings;
        if let Some(change) = effect.apply.and_then(|s| settings.change(|p| p.clone().with_sound(s))) {
            self.apply(change.effect, &change.prefs);
        }
        if effect.arrive {
            let Some(arrival) = self.core.device_arrive_with(output.to_string(), |arrival, effect| {
                self.curve.lock().take();
                self.curve_sound(arrival, &effect);
                arrival.clone()
            }) else { return };
            let (me, output) = (self.clone(), output.to_string());
            self.run(async move { me.device_curve(arrival, output).await });
        }
    }

    /// An explicit device picker choice. None for an intentionally inactive device, whose
    /// binding can be saved across a route change. A live choice belongs to one connection.
    pub fn adopt_curve(&self, output: String, name: String, text: String, live: Option<&OutputArrival>) -> Option<Result<(), SoundError>> {
        if live.is_some_and(|a| !a.matches(&output)) {
            return None;
        }
        let save = |arrival: &OutputArrival| {
            let effect = self.core.device_adopt(output, name, text, live.is_some())?;
            self.curve_sound(arrival, &effect);
            Ok(())
        };
        match live {
            Some(arrival) => self.core.with_output(arrival, || save(arrival)),
            None => self.core.with_current_output(save),
        }
    }

    /// Imports an AutoEQ curve into the current sound only while `arrival` still owns the output.
    pub fn import_curve_for(&self, arrival: &OutputArrival, text: String) -> Option<Result<(), SoundError>> {
        self.core.with_output(arrival, || {
            if let Some(change) = self.core.session.settings.sound_tool(nori_core::settings_store::SoundTool::Import { text })? {
                if let Some(prefs) = self.core.session.settings.current() {
                    self.apply_for(change.effect, &prefs, arrival);
                }
            }
            Ok(())
        })
    }

    /// Called under the same output guard as the profile writes.
    fn curve_sound(&self, arrival: &OutputArrival, effect: &DeviceEffect) {
        let settings = &self.core.session.settings;
        if let Some(change) = effect.apply.as_ref().and_then(|s| settings.change(|p| p.clone().with_sound(s.clone()))) {
            self.apply_for(change.effect, &change.prefs, arrival);
        }
    }

    async fn device_curve(&self, arrival: OutputArrival, output: String) {
        let c = self.client.device_curve_for(&arrival, &output, false, |e| self.curve_sound(&arrival, e)).await;
        self.device_curve_done(&arrival, Ok(c));
    }

    fn device_curve_done(&self, arrival: &OutputArrival, result: Result<DeviceCurve, NetError>) {
        self.core.with_output(arrival, || match result {
            Ok(DeviceCurve { notice: Some(notice), .. }) => {
                *self.curve.lock() = Some((arrival.clone(), notice.clone()));
                (self.out)(Said::Curve { arrival: arrival.id, notice });
            }
            Ok(_) => {}
            Err(e) => self.note(Note::CurveFailed(e)),
        });
    }

    /// Answer only the connection the client showed, even if a newer notice is waiting.
    pub fn curve_answer(&self, id: u64) {
        let Some((arrival, notice)) = self.curve.lock().take_if(|(a, _)| a.id == id) else { return };
        match notice {
            CurveNotice::Offer { output, entry } => {
                let me = self.clone();
                self.run(async move {
                    let result = me.client.device_accept_for(&arrival, &output, entry, |e| me.curve_sound(&arrival, e)).await;
                    me.device_curve_done(&arrival, result);
                });
            }
            CurveNotice::Applied { output, curve, before, created } => {
                self.core.undo_on_output(&arrival, || {
                    let effect = self.core.device_undo(output, curve, created, before);
                    self.curve_sound(&arrival, &effect);
                });
            }
        }
    }

    /// Applies `effect` with the stored settings (after an in-place edit such as an equalizer band).
    pub fn applied(&self, effect: u32) {
        if let Some(p) = self.core.session.settings.current() {
            self.apply(effect, &p);
        }
    }

    /// Requests cover `id` at `px` square: the core's rendition for that size is fetched
    /// ([`nori_core::covers::cover_rendition`]) and decoded to `px`, and meanwhile its other rendition, when
    /// kept, stands in ([`Loader::request_standing_in`]). `done` gets each picture or the failure, and its
    /// [`Shown`]; when `colours`, with its page colors, derived off the caller's thread in the pictures'
    /// order (a memory hit answers at once). The cover's own colors alike the stand-in's
    /// ([`CoverColours::alike`]) come as the stand-in's, so a page wearing them does not change. None
    /// without a cover loader.
    pub fn cover(&self, id: String, px: u32, colours: bool, done: impl FnMut(Result<Arc<Image>, nori_covers::Error>, Option<Box<CoverColours>>, Shown) + Send + 'static) -> Option<Ticket> {
        let covers = self.covers.as_ref()?;
        let (own, stand_ins) = self.core.cover_addresses(&id, px)?;
        if !colours {
            let mut done = done;
            return Some(covers.request_standing_in(&own, &stand_ins, px, px, move |r, shown| done(r, None, shown)));
        }
        // The colors are worked out on a thread started by the first picture, which takes the rest in order.
        let (tx, rx) = std::sync::mpsc::channel::<(Result<Arc<Image>, nori_covers::Error>, Shown)>();
        let mut waiting = Some((rx, done));
        Some(covers.request_standing_in(&own, &stand_ins, px, px, move |r, shown| {
            let _ = tx.send((r, shown));
            if let Some((rx, done)) = waiting.take() {
                crate::spawn("nori-colours", move || colours_in_order(rx, done));
            }
        }))
    }

    /// Searches the offline index for the typed text; working offline, that is the whole answer
    /// ([`Handle::search_server`] asks no server).
    pub fn search_typed(&self, text: &str) -> SearchView {
        if self.offline {
            return self.search.typed_offline(self.core.clone(), text.to_string());
        }
        self.search.typed_with_index(self.core.clone(), text.to_string())
    }

    /// [`Handle::search_typed`] for a thread that draws: None when the index takes longer than a moment
    /// (`INDEX_WAIT`), whose answer then comes as [`Said::Search`]; what is shown stays until then. Of
    /// the queries typed meanwhile only the last is searched for.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn search_typed_soon(&self, text: &str) -> Option<SearchView> {
        use std::sync::mpsc::{sync_channel, TrySendError};
        let view = self.search.typed(text.to_string());
        if view.query.is_empty() {
            return Some(view);
        }
        // Without room of its own: an answer is taken only by a caller still waiting.
        let (tx, answer) = sync_channel(0);
        let next = Searching::Next(view.query.clone(), tx);
        let start = matches!(std::mem::replace(&mut *self.searching.lock(), next), Searching::Idle);
        if start {
            let me = self.clone();
            crate::spawn("nori-search", move || loop {
                // Release the slot before reading the index so typing can replace a pending query.
                let (query, asked) = {
                    let mut slot = me.searching.lock();
                    let Searching::Next(query, asked) = std::mem::take(&mut *slot) else { return };
                    *slot = Searching::Running;
                    (query, asked)
                };
                let found = me.search.indexed(me.core.clone(), query, me.offline);
                if let Err(TrySendError::Full(Some(v)) | TrySendError::Disconnected(Some(v))) = asked.try_send(found) {
                    (me.out)(Said::Search(v));
                }
            });
        }
        // Nothing found in the index is an answer too: the server's is waited for.
        answer.recv_timeout(INDEX_WAIT).ok().map(|found| found.unwrap_or(view))
    }

    /// The search's query was sent or a result of it used: it becomes a recent search. A typing pause is
    /// neither.
    pub fn search_used(&self) {
        let _ = self.core.search_remember_recent(self.search.query());
    }

    /// The search's kind chip `kind` picked (None: All).
    pub fn search_pick(&self, kind: Option<nori_core::search::SearchKind>) -> SearchView {
        self.search.pick(kind)
    }

    /// The search's Library switch turned `on`.
    pub fn search_library_only(&self, on: bool) -> SearchView {
        self.search.library_only(on)
    }

    /// The plugins changed: the search shown without the groups of those no longer in Search; None when it
    /// stays as it is.
    pub fn search_plugins_changed(&self) -> Option<SearchView> {
        self.search.plugins_changed(self.client.clone())
    }

    /// Searches the server in the background, reporting typed failures with the offline results.
    pub fn search_server(&self, query: String) {
        if self.offline || query.trim().is_empty() {
            return;
        }
        let (search, client, out) = (self.search.clone(), self.client.clone(), self.out.clone());
        self.run(async move {
            if let Some(v) = search.answer(client, query, |v| out(Said::Search(v))).await {
                out(Said::Search(v));
            }
        });
    }

    /// Reads the server's next page of `kind` for the search shown, in the background: the loading row,
    /// then the page added, each as [`Said::Search`]. Nothing while there is no more to read.
    pub fn search_more(&self, kind: nori_core::search::SearchKind) {
        if self.offline {
            return;
        }
        let (search, client, out, tasks) = (self.search.clone(), self.client.clone(), self.out.clone(), self.tasks.clone());
        self.run(async move {
            let shown = out.clone();
            if let Some(v) = search.more_each(client, kind, |after| tasks.sleep(after), |v| shown(Said::Search(v))).await {
                out(Said::Search(v));
            }
        });
    }

    /// [`Handle::search_more`] on the caller's thread: the view with the page added; None while there is
    /// no more to read.
    pub fn search_more_now(&self, kind: nori_core::search::SearchKind) -> Option<SearchView> {
        if self.offline {
            return None;
        }
        block_on(self.search.more_each(self.client.clone(), kind, |after| self.tasks.sleep(after), |_| {}))
    }

    /// The server's answer to `query` on the caller's thread, as [`Handle::search_server`] reports it;
    /// None offline or when stale.
    pub fn search_server_showing_now(&self, query: String, show: impl FnMut(SearchView)) -> Option<SearchView> {
        if self.offline || query.trim().is_empty() {
            return None;
        }
        block_on(self.search.answer(self.client.clone(), query, show))
    }

    /// Saved profile `id` signed in to again (its form saved), or joined to the group open here: where it
    /// reaches this session ([`nori_core::settings::in_use_holds`]: it is the profile open or one of its
    /// members), the session takes it as saved now in place, playing on: its connections are taken anew,
    /// then the profile's account or that member's source opened again. A song already playing goes on
    /// over the connection it opened; what is asked after goes as saved now. Whether it reached it.
    pub fn profile_saved(&self, id: &str) -> bool {
        let Some(prefs) = self.core.session.settings.current().filter(|_| !self.guest) else { return false };
        let list = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: self.profile_id.clone() };
        let find = |id: &str| prefs.servers.iter().find(|s| s.id == id).cloned();
        let (Some(open), Some(saved)) = (find(&self.profile_id), find(id)) else { return false };
        if !nori_core::settings::in_use_holds(list, id.to_string()) {
            return false;
        }
        let r = &self.reopening;
        if id != self.profile_id && r.members.lock().contains(&saved) {
            return true;
        }
        (r.retake)(&open, &prefs.servers);
        let opened = if id == self.profile_id {
            self.core.configure_profile(saved.clone()).map(|()| {
                self.client.set_profile(net(&saved));
                #[cfg(feature = "plugins")]
                if let Some(receiver) = &self.receiver {
                    receiver.metered(self.client.metered());
                    receiver.reconfigure(&saved);
                }
            })
        } else {
            let door = (r.member_net)(id).filter(|_| !self.offline).unwrap_or_else(|| r.transport.clone());
            self.core.clone().open_source(self.db.to_string_lossy().into_owned(), saved.clone(), door, r.cover_net.clone()).map(|_| {
                let mut members = r.members.lock();
                members.retain(|p| p.id != id);
                members.push(saved);
            })
        };
        match opened {
            Ok(()) => {
                self.settle_rules();
                // Another address or account empties the library.
                self.check();
            }
            Err(e) => nori_core::alog::info(&format!("a saved profile did not open again: {e}")),
        }
        true
    }

    /// Downloads left waiting go on, where the profile's rules have them.
    fn resume_downloads(&self) {
        if !self.offline && self.rules().downloads && self.core.download_counts().pending > 0 {
            self.start_downloads(&DownloadQueued::default(), MobileData::Unapproved);
        }
    }

    /// The rules a provider gave none of in time as the profile opened, once it does (a plugin compiling
    /// after an update): the client is told, and downloads they newly allow go on.
    fn settle_rules(&self) {
        let (me, downloads) = (self.clone(), self.rules().downloads);
        self.run(async move {
            if me.client.rules_settled().await && !downloads {
                me.resume_downloads();
            }
        });
    }

    /// The profile's account: signing it in and out, who it acts as.
    pub fn account(&self) -> &crate::account::Account {
        &self.account
    }

    /// The account a plugin's sign-in page signs in for saved profile `profile`: this session's own, or a
    /// member's of its group, through the member's own client; None for any other profile.
    pub fn sign_in_account(&self, profile: &str) -> Option<crate::account::Account> {
        let settings = &self.core.session.settings;
        if settings.current()?.active_server_id == profile {
            return Some(self.account.clone());
        }
        let member = self.client.in_source(&Some(profile.into())).ok()?;
        let out = self.out.clone();
        let active = self.weak();
        Some(crate::account::Account::new(member, settings.clone(), profile.into(), Box::new(move || out(Said::Pictured)), Box::new(move || {
            if let Some(parts) = active.upgrade() {
                Handle(parts).sync_when_due();
            }
        })))
    }

    /// What the app offers over the profile (a guest's: the host's library, read only), as the core
    /// has it now.
    pub fn rules(&self) -> ProfileRules {
        self.core.rules()
    }

    /// The account as it is, once its rules changed since the client was last told (a source ended the
    /// account's session, or took it up again); None while they stand.
    pub fn account_changed(&self) -> Option<nori_core::providers::AccountState> {
        let now = self.core.rules();
        let mut shown = self.rules_shown.lock();
        (now != *shown).then(|| {
            *shown = now;
            self.account.keep_picture();
            self.client.account()
        })
    }

    /// Stars or unstars an item of `source` in that source (a server queues it offline); says so when it
    /// fails.
    pub fn star(&self, source: Option<String>, kind: Starrable, id: String, on: bool) {
        if !self.rules().stars {
            return;
        }
        let out = self.out.clone();
        self.write_star(ItemKey { source, id }, kind, on, move |e| out(Said::Note(Note::StarFailed(e))));
    }

    fn write_star(&self, key: ItemKey, kind: Starrable, on: bool, failed: impl FnOnce(NetError) + Send + 'static) {
        // The executor may poll the next press first.
        let source = key.source.clone();
        let press = self.client.clone().prepare_star(key.source, kind, key.id, on, self.shown());
        let me = self.clone();
        self.run(async move {
            let result = match press {
                Ok(press) => press.send().await,
                Err(e) => Err(e),
            };
            match result {
                Err(e) => failed(e),
                // The heart stands; favorites not brought up to date now are at the next look.
                Ok(()) if kind == Starrable::Song => {
                    if let Ok(change) = me.client.kept_favorites_written(source).await {
                        me.kept_changed(change, MobileData::Unapproved);
                    }
                }
                Ok(()) => {}
            }
        });
    }

    /// Whether `song` shows starred: as `there` (the device playing, while it is another one) shows it
    /// when the song is in its queue, else its source's mark over the song's record.
    pub fn starred(&self, song: &Song, there: Option<&crate::remote::Elsewhere>) -> bool {
        there.and_then(|e| e.starred(&song.key())).unwrap_or_else(|| self.core.starred_from(song.source.as_deref(), Starrable::Song, &song.id, song.starred))
    }

    /// [`Handle::starred`] of each of `songs`, that device's queue read once for them all.
    pub fn starred_each(&self, songs: &[Song], there: Option<&crate::remote::Elsewhere>) -> Vec<bool> {
        let hearts = there.map(|e| e.hearts()).unwrap_or_default();
        songs.iter().map(|s| hearts.get(&(s.source.as_deref(), s.id.as_str())).copied().unwrap_or_else(|| self.starred(s, None))).collect()
    }

    /// Whether song `key` shows starred, its record saying `listed`, as [`Handle::starred`] does with the
    /// device playing elsewhere, without copying that device's queue.
    pub fn song_starred(&self, key: &ItemKey, listed: bool) -> bool {
        self.remotes.get().and_then(|r| r.mirrored_starred(key)).unwrap_or_else(|| self.core.starred_from(key.source.as_deref(), Starrable::Song, &key.id, listed))
    }

    /// Stars or unstars song `key` once: through `there` while the song is in its queue (that device
    /// tells the server and shows it), else from here. A radio station is no song to star, nor is one of a public link.
    pub fn star_song(&self, key: ItemKey, on: bool, there: Option<&crate::remote::Elsewhere>) {
        if !nori_core::song_starrable(&key.id) {
            return;
        }
        if !there.is_some_and(|e| e.star(&key, on)) {
            self.star(key.source, Starrable::Song, key.id, on);
        }
    }

    /// [`Handle::action`] on a thread of its own, for a client's drawing thread; `then` once it is done.
    pub fn action_later(&self, chore: Chore, then: impl FnOnce() + Send + 'static) {
        let me = self.clone();
        crate::spawn("nori-chore", move || {
            me.action(chore);
            then();
        });
    }

    /// Runs a settings page's maintenance button. Reads or deletes much of what is on disk.
    pub fn action(&self, chore: Chore) {
        match chore {
            Chore::SyncLibrary => return self.sync(),
            Chore::DownloadLibrary | Chore::KeepLibrary => {
                return match block_on(self.client.clone().prepare_account_downloads()) {
                    Ok(batch) => {
                        let empty = batch.is_empty();
                        let request = DownloadRequest::Account(batch, chore == Chore::KeepLibrary);
                        if empty {
                            self.download_now(request, MobileData::Unapproved);
                        } else {
                            self.request_download(request);
                        }
                    }
                    Err(e) => self.note(Note::SongsFailed(e)),
                };
            }
            Chore::StopKeepingLibrary => {
                self.core.stop_library_downloads();
                return (self.out)(Said::Working);
            }
            Chore::ClearDownloads => {
                self.download_asked.lock().take();
                let result = block_on(self.core.downloads_to_clear()).and_then(|ids| {
                    if let Some(d) = &self.downloader {
                        d.stop(&ids);
                    }
                    self.remove_files(&ids)
                });
                (self.out)(Said::Working);
                if let Err(e) = result {
                    return self.note(Note::DownloadFailed(e));
                }
            }
            Chore::ClearStream => {
                if let Some(store) = &self.store {
                    store.clear_cache();
                }
            }
            Chore::ClearLyrics => self.core.lyrics_cache_clear(),
            Chore::ClearCovers => {
                if let Some(l) = &self.covers {
                    l.clear_disk();
                }
            }
        }
        self.note(Note::Done(chore));
    }

    fn listen(&self, e: &Event, at: PlaybackPosition) {
        use nori_core::scrobble::TrackChange;
        let q = &self.core.session;
        let (now, wall) = (monotonic_ms(), nori_core::db::now_ms());
        let tz = (nori_core::library::local_offset_s(wall / 1000) * 1000) as i32;
        let playing = at.playing;
        let send = match e {
            Event::Song { id, .. } => Some(q.scrobble_track(Some(id.clone()), TrackChange::Moved, playing, now, wall, tz)),
            Event::Looped { id, .. } => Some(q.scrobble_track(Some(id.clone()), TrackChange::Looped, playing, now, wall, tz)),
            Event::State(State::Ended) => Some(q.scrobble_track(None, TrackChange::Ended, false, now, wall, tz)),
            Event::Position { seek: true, ms, .. } => q.scrobble_seek(*ms, playing, now, wall, tz),
            Event::OutputPlaying { playing, credit_ms, .. } => {
                let credit = if *playing { (*credit_ms).max(0) } else { 0 };
                q.scrobble_playing(*playing, now - credit, wall - credit)
            }
            _ => None,
        };
        if let Some(send) = send {
            self.pending_position.lock().take();
            if send.counted.is_some() || send.playing.is_some() || send.skipped.is_some() {
                let client = self.client.clone();
                self.run(async move { client.scrobble_at(send, at).await });
            }
            return;
        }
        let Some(listen) = q.announced_listen() else { return };
        // A drag can last for many timer intervals. Keep one sleeper and move
        // its deadline until the last seek or output change has settled.
        let due_us = self.tasks.now_us() + 150_000;
        let mut pending = self.pending_position.lock();
        if pending.as_ref().is_some_and(|p| p.at.order > at.order) {
            return;
        }
        if pending.replace(PendingPosition { listen, at, due_us }).is_some() {
            return;
        }
        drop(pending);
        let me = self.clone();
        self.run(async move {
            let mut delay = 150_000;
            let PendingPosition { listen, mut at, .. } = loop {
                me.tasks.sleep(nori_time::Duration::from_micros(delay)).await;
                let mut pending = me.pending_position.lock();
                let Some(next) = pending.as_ref() else { return };
                let left = next.due_us - me.tasks.now_us();
                if left <= 0 {
                    break pending.take().unwrap();
                }
                delay = left as u64;
            };
            if at.playing {
                at.ms = me.engine.status_with(|s| s.position_ms);
            }
            me.client.playback_position(listen.key, listen.sequence, at).await;
        });
    }

    /// Runs the core's steps for a new song (`nori_queue::Session::song_arrived`).
    fn arrived(&self) {
        let steps = self.core.session.song_arrived();
        self.keeper.later(steps.save_after_ms);
        let client = self.client.clone();
        self.run(async move { client.lyrics_prefetch().await });
        if steps.fill {
            self.refill();
        }
        if steps.arrange {
            self.arrange();
        }
        if matches!(steps.bridge, BridgeStep::Bridging | BridgeStep::Parked | BridgeStep::Left) {
            // Each asks whether the server answers. Bridging: the bridge's songs ahead go. Parked: back
            // to the parked song, else bridged further. Left: the bridge's songs go.
            let me = self.clone();
            let step = steps.bridge;
            self.run(async move {
                let edit = match step {
                    BridgeStep::Bridging => me.client.bridge_ahead().await,
                    BridgeStep::Parked => me.client.bridge_parked().await,
                    _ => me.client.bridge_left().await,
                };
                if let Some(edit) = edit {
                    me.apply_edit(&edit);
                }
            });
        }
        if steps.pause_at_end {
            self.engine.pause_at_end(true);
        }
    }

    /// Hands an unreachable song to the core's offline bridge and applies its decision.
    fn bridge(&self) {
        match self.core.bridge_take() {
            BridgeTake::Jump { index } => {
                self.engine.play_at(index as usize, 0);
            }
            BridgeTake::Bridged { edit } => self.apply_edit(&edit),
            BridgeTake::Skip => {
                self.engine.next();
                self.engine.play();
            }
            BridgeTake::Stop => {}
        }
    }

    /// Appends autofill songs; a next pressed while fetching is applied when they land.
    fn refill(&self) {
        let end = self.core.session.queue_end();
        let me = self.clone();
        self.run(async move {
            let fresh = me.client.autofill().await;
            me.filled(end, fresh);
        });
    }

    /// Next; at the queue's end with autofill on, fetches songs first.
    pub fn next(&self) {
        if self.there(Press::Next) {
            return;
        }
        #[cfg(feature = "plugins")]
        if self.local_receiver().is_some() {
            self.engine.next();
            return;
        }
        if self.core.session.playlist(|p| p.next().is_some()) {
            self.engine.next();
            return;
        }
        match self.core.session.autofill_next() {
            nori_core::autofill::FillNext::Skip => {
                self.engine.next();
            }
            nori_core::autofill::FillNext::Fetch => self.refill(),
            nori_core::autofill::FillNext::Wait => {}
        }
    }

    /// The queue played out: a plugin may say what plays now (`Client::queue_ended`).
    fn ended(&self) {
        if self.core.session.deciders().is_none() {
            return;
        }
        let end = self.core.session.queue_end();
        let me = self.clone();
        self.run(async move {
            let songs = me.client.queue_ended(end.last.clone()).await;
            let after = end.after;
            if me.core.session.append_after_end(end, songs.iter().map(Keyed::key).collect()).is_some() {
                me.extended(after);
            }
        });
    }

    /// A queue that played out while songs were fetched can continue at its old end.
    fn extended(&self, after: Option<u64>) {
        self.edited();
        if let Some(after) = after {
            self.engine.resume_after_refill(after);
        }
    }

    /// A media key or button pressed: what it does is the core's (`Session::media_button`).
    pub fn pressed(&self, press: nori_core::deciders::Press) {
        use nori_core::deciders::ButtonAct;
        match self.core.session.media_button(press) {
            ButtonAct::PlayPause => self.toggle(),
            ButtonAct::Next => self.next(),
            ButtonAct::Previous => self.previous(),
            ButtonAct::Nothing => {}
        }
    }

    fn filled(&self, end: nori_core::autofill::QueueEnd, fresh: Arc<nori_core::autofill::Refill>) {
        let after = end.after;
        let Some(added) = self.client.autofill_arrived(end, fresh) else { return };
        self.edited();
        if added.skip {
            self.engine.next();
        } else if let Some(end) = after {
            self.engine.resume_after_refill(end);
        }
    }

    /// Sets the volume here; the account's other devices see it.
    fn set_level(&self, v: f32) {
        self.level.set(v);
        self.engine.set_volume(self.level.get());
        self.remotes.played(&self.engine);
    }

    /// A cast started, changed or ended: the client's volume is the one its steps move.
    #[cfg(feature = "plugins")]
    pub fn cast_changed(&self, cast: Option<&nori_plugins::Cast>) {
        if let Some(receiver) = &self.receiver {
            receiver.casting(cast.is_some_and(|c| c.kind == nori_plugins::CastKind::Target));
        }
        (self.out)(Said::Volume(shown_level(cast, self.level.get())));
        self.remotes.cast_volume(cast.and_then(|c| c.volume), &self.engine);
        self.outputs_changed();
    }

    /// Other devices see what plugins here can cast to now.
    #[cfg(feature = "plugins")]
    pub fn outputs_changed(&self) {
        let (Some(p), Some(r)) = (&self.plugins, self.remotes.get()) else { return };
        r.outputs_changed(p.cast_targets().into_iter().map(|t| nori_remote::wire::CastOutput {
            look: match t.look {
                nori_plugins::CastLook::Speaker => nori_remote::wire::OutputLook::Speaker,
                nori_plugins::CastLook::Headphones => nori_remote::wire::OutputLook::Headphones,
                nori_plugins::CastLook::Phone => nori_remote::wire::OutputLook::Phone,
                nori_plugins::CastLook::Tv => nori_remote::wire::OutputLook::Tv,
            },
            plugin: t.plugin,
            id: t.id,
            name: t.name,
        }).collect());
    }

    /// Another device picked `output`, which a plugin here reaches.
    pub(crate) fn cast_from_afar(&self, output: nori_remote::wire::CastOutput) {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            self.plugins_moment();
            p.cast_to(nori_plugins::CastTarget { plugin: output.plugin, id: output.id, name: output.name, look: Default::default() });
        }
        #[cfg(not(feature = "plugins"))]
        let _ = output;
    }

    /// A plugin's cast with a volume of its own takes `level` as that volume.
    fn cast_took(&self, level: f32) -> bool {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            return p.cast().is_some_and(|c| c.volume.is_some()) && p.cast_volume((level.clamp(0.0, 1.0) * 100.0).round() as u8);
        }
        let _ = level;
        false
    }

    /// Another device set the volume: as [`Handle::set_level`], and the client is told.
    pub(crate) fn volume_from_afar(&self, v: f32) {
        if self.cast_took(v) {
            return;
        }
        self.set_level(v);
        (self.out)(Said::Volume(self.level.get()));
    }

    /// Notifications for both the core's star marks and remote playback.
    fn shown(&self) -> Arc<crate::remote::Shown> {
        Arc::new(crate::remote::Shown { out: self.out.clone(), remotes: self.remotes.clone(), engine: self.engine.clone() })
    }

    /// Another device favourited a song (or not): the server is told, and the core's marks follow; the
    /// devices see it once marked.
    pub(crate) fn star_from_afar(&self, id: String, source: Option<String>, on: bool) {
        let Some(key) = self.remotes.get().and_then(|r| r.star_asked(id, source)) else {
            return nori_core::alog::info("remote: star not kept: songs of two sources in the queue have its id");
        };
        self.write_star(key, Starrable::Song, on, |e| nori_core::alog::info(&format!("remote: star not kept: {e}")));
    }

    /// After a queue edit: tells the engine and schedules a save.
    fn edited(&self) {
        self.engine.queue_changed();
        self.told_of_edit();
    }

    /// What follows a queue edit the engine was told of: the queue saved, lyrics fetched ahead, and the
    /// remotes told.
    fn told_of_edit(&self) {
        self.keeper.later(queue_keep(QueueMoment::Edited).save_after_ms);
        let client = self.client.clone();
        self.run(async move { client.lyrics_prefetch().await });
        self.remotes.played(&self.engine);
    }

    /// Removes the song at list index `index` here; if it was playing, the next one takes its place.
    pub(crate) fn remove_here(&self, index: usize) {
        let (current, playing) = (self.heard_at(), self.engine.status_with(|s| s.state == State::Playing));
        let change = self.core.session.remove(index as u32, index as u32 + 1);
        self.edited();
        if let (true, Some(at)) = (current == Some(index), change.at) {
            self.position_at(at as usize, 0, playing);
        }
    }

    fn position_at(&self, at: usize, ms: i64, play: bool) {
        if play {
            self.engine.play_at(at, ms);
        } else {
            self.engine.go_to(at, ms);
        }
    }

    /// Restore one removal or a whole clear without copying the songs back out of the store.
    pub(crate) fn restore_here(&self, id: Option<&ItemKey>) -> bool {
        let Some(before) = self.core.session.restore_in_place(id) else { return false };
        self.inserted(before);
        true
    }

    /// Another device's undo: `song` back where it was taken out, else at list index `index`.
    pub(crate) fn put_back_from_afar(&self, song: Song, index: usize) {
        let id = song.key();
        if !self.restore_here(Some(&id)) {
            let q = &self.core.session;
            q.register(vec![song]);
            let len = q.playlist(|p| p.len());
            q.take(index.min(len) as u32, vec![id], vec![Hand::No]);
            self.inserted(len);
        }
    }

    fn inserted(&self, before: usize) {
        self.edited();
        if before == 0 {
            self.engine.go_to(0, 0);
        }
    }

    pub(crate) fn move_here(&self, from: usize, to: usize) {
        self.core.session.move_range(from as u32, from as u32 + 1, to as u32);
        self.edited();
    }

    pub(crate) fn shuffle_here(&self, on: bool) {
        self.core.session.show_shuffle(on);
        let change = self.core.session.shuffle(on);
        self.edited();
        if on {
            self.arrange();
        }
        if change.follows {
            self.follow();
        }
    }

    pub(crate) fn repeat_here(&self, mode: u8) {
        // Set on the queue first so the screen shows it at once.
        self.core.session.repeat(mode);
        self.engine.set_repeat(mode);
        self.keeper.later(queue_keep(QueueMoment::Edited).save_after_ms);
    }

    /// A queue handed over from another device: `songs` from `index` at `position_ms`, playing or not,
    /// shuffled into `order` under `shuffle`, repeating as `repeat` says.
    #[allow(clippy::too_many_arguments, reason = "the transfer's own fields, as they came")]
    pub(crate) fn replace(&self, songs: Vec<Song>, index: usize, position_ms: i64, play: bool, order: Option<Vec<u32>>, shuffle: bool, repeat: u8, marks: Option<nori_core::QueueMarks>) {
        if songs.is_empty() {
            return;
        }
        self.picked();
        let q = &self.core.session;
        let ids = q.register_keys(songs);
        let index = index.min(ids.len() - 1);
        // The song playing here with another list around it, as a tap on it from afar asks: it goes on.
        let goes_on = play && !shuffle && self.engine.status_with(|st| {
            st.state == State::Playing && st.id.as_ref() == Some(&ids[index]) && st.position_now().abs_diff(position_ms) < GOES_ON_MS
        });
        self.queue_replaced(&ids, marks.as_ref(), goes_on);
        let change = q.handed(ids, index as u32, order, shuffle, repeat, marks);
        self.engine.set_repeat(repeat);
        self.engine.queue_changed();
        let at = change.at.unwrap_or(0) as usize;
        if goes_on {
            // Nothing to move.
        } else if play {
            self.engine.play_at(at, position_ms);
        } else {
            self.engine.park_at(at, position_ms);
        }
        // Saved at once: the device it came from has given it away.
        let core = self.core.clone();
        self.run(async move {
            if let Err(e) = core.playlist_save(position_ms.max(0) as u64) {
                nori_core::alog::info(&format!("the queue handed over is not saved yet: {e}"));
            }
        });
        // The remotes hear of the queue with the song it plays: a handed queue shows playing at once.
        self.told_of_edit();
    }

    /// Applies a queue edit the core made itself (the offline bridge).
    fn apply_edit(&self, e: &QueueEdit) {
        self.edited();
        if let Some(seek) = e.seek {
            self.engine.play_at(seek as usize, 0);
        }
    }

    /// [`Handle::play`]; `keep`: the start is the song playing, which goes on with no jump (the queue's
    /// `set` keeps its entry). A search's song plays alone: its results are no album. Sent to the active
    /// device while it is another one.
    fn play_kept(&self, songs: Vec<Song>, start: usize, shuffle: bool, from: Option<PageOrigin>, keep: bool) {
        let (songs, start) = if from.as_ref().is_some_and(|o| o.kind == nori_core::OriginKind::Search) {
            let Some(song) = songs.into_iter().nth(start) else { return };
            (vec![song], 0)
        } else {
            let mut picked = 0;
            let songs: Vec<_> = songs.into_iter().enumerate()
                .filter(|(i, s)| *i == start || !s.is_provider())
                .enumerate().map(|(at, (i, song))| {
                    if i == start {
                        picked = at;
                    }
                    song
                }).collect();
            (songs, picked)
        };
        if songs.is_empty() {
            return;
        }
        if self.guest {
            // A guest plays the host's library, not a station of its own.
            if let Some(r) = self.remotes.get().filter(|_| !songs.iter().any(|s| nori_core::is_radio(&s.id))) {
                self.asked(r.jam_play(songs, start as u32, shuffle));
            }
            return;
        }
        if let Some(e) = self.remotes.elsewhere() {
            return e.play(songs, start, shuffle, from, keep);
        }
        #[cfg(feature = "plugins")]
        if let Some(receiver) = self.local_receiver() {
            return receiver.play(songs.into_iter().map(|s| s.id).collect(), start, shuffle);
        }
        if from.as_ref().is_some_and(|o| o.kind == nori_core::OriginKind::Album) {
            nori_core::alog::crash(nori_core::alog::CrashEvent::AlbumPlaybackStarting);
        }
        self.queue_replaced(&[], None, keep);
        let change = self.core.session.start_songs(songs, (!shuffle).then_some(start as u32), from);
        self.edited();
        if !keep {
            self.engine.play_at(change.at.unwrap_or(0) as usize, 0);
        }
        if change.follows {
            self.follow();
        }
        if change.shuffled {
            self.arrange();
        }
    }

    /// Arranges the next songs of a shuffled queue for AutoMix (`Session::arrange`), away from the thread asking.
    fn arrange(&self) {
        let me = self.clone();
        self.run(async move {
            if me.core.session.arrange() {
                me.edited();
            }
        });
    }

    /// The rest of the songs of the page the queue was started from, once they come, join it
    /// (`Client::queue_follow`); a queue that played out meanwhile plays on into them.
    fn follow(&self) {
        let me = self.clone();
        self.run(async move {
            let Some(followed) = me.client.queue_follow().await else { return };
            me.extended(followed.after);
        });
    }

    /// Says what a guest's pick asked of the host.
    fn asked(&self, picked: nori_core::jam_pick::Picked) {
        if let nori_core::jam_pick::Picked::Asked { title } = picked {
            self.note(Note::Asked(title));
        }
    }

    /// [`Handle::enqueue_here`] on the device playing: the active device while it is another one.
    fn add(&self, songs: Vec<Song>, next: bool) {
        if self.guest {
            if let Some(r) = self.remotes.get() {
                self.asked(r.jam_add(queueable(songs), next));
            }
            return;
        }
        let Some(e) = self.remotes.elsewhere() else { return self.enqueue_here(songs, next) };
        let songs = queueable(songs);
        if !songs.is_empty() {
            e.send(Op::Add { songs, next });
        }
    }

    pub(crate) fn enqueue_here(&self, songs: Vec<Song>, next: bool) {
        let songs = queueable(songs);
        if songs.is_empty() {
            return;
        }
        #[cfg(feature = "plugins")]
        if let Some(receiver) = self.local_receiver() {
            return receiver.enqueue(songs.into_iter().map(|s| s.id).collect(), next);
        }
        let n = songs.len();
        let q = &self.core.session;
        let ids = q.register_keys(songs);
        let hands = vec![if next { Hand::Next } else { Hand::Last }; n];
        q.drop_auto(ids.clone(), hands.clone());
        // Playlist::take chooses the position for hand-added songs, including under shuffle.
        let len = q.playlist(|p| p.len());
        q.take(len as u32, ids, hands);
        self.inserted(len);
        self.note(Note::Queued { next, songs: n });
    }
}


/// Where a queue left now goes on from: its last song played out starts again rather than at its end.
fn played_ms(s: &nori_engine::Status) -> u64 {
    if s.state == State::Ended { 0 } else { s.position_now().max(0) as u64 }
}

/// `songs` as they may be added to a queue: a single picked song may be a provider's; lists never include
/// them (the server downloads whatever is requested).
fn queueable(songs: Vec<Song>) -> Vec<Song> {
    if songs.len() == 1 { songs } else { songs.into_iter().filter(|s| !s.is_provider()).collect() }
}

/// What a download asks before it starts: `ask` when it is big, and on mobile data in any case.
fn download_question(id: u64, ask: Option<nori_core::transfers::DownloadAsk>, metered: bool) -> Option<Said> {
    if metered { Some(Said::DownloadMobile(id, ask)) } else { ask.map(|size| Said::DownloadAsk(id, size)) }
}

/// What to say of the songs accepted into the download queue.
fn queued_note(queued: &DownloadQueued) -> Note {
    Note::Downloading(queued.fresh.len() + queued.again.len())
}

/// Runs `Client::read_each` (the stored copy, then the server's if different; an error only when
/// nothing is stored), handing each page to `each`.
pub fn read_pages(client: &Client, read: Read, each: impl FnMut(Page)) -> Result<(), NetError> {
    block_on(client.read_each(read, each))
}

/// Each picture `pictures` brings with its page colors, in order; colors alike the ones before come as
/// those ([`Handle::cover`]).
fn colours_in_order(pictures: std::sync::mpsc::Receiver<(Result<Arc<Image>, nori_covers::Error>, Shown)>, mut done: impl FnMut(Result<Arc<Image>, nori_covers::Error>, Option<Box<CoverColours>>, Shown)) {
    let mut worn: Option<CoverColours> = None;
    for (r, shown) in pictures {
        let Ok(image) = r else {
            done(r, None, shown);
            continue;
        };
        let derived = derive(&image);
        let c = match worn.take() {
            Some(before) if before.alike(&derived) => before,
            _ => derived,
        };
        worn = Some(c.clone());
        done(Ok(image), Some(Box::new(c)), shown);
    }
}

/// [`read_pages`] of an item's read in `source`, the source the item comes from.
pub fn read_pages_in(client: &Arc<Client>, source: Option<String>, read: Read, each: impl FnMut(Page)) -> Result<(), NetError> {
    block_on(client.clone().read_each_in(source, read, each))
}

/// The same monotonic clock remote handoffs use to close a listen.
fn monotonic_ms() -> i64 {
    nori_remote::clock::now_us() / 1_000
}

#[cfg(test)]
#[path = "refill_tests.rs"]
mod refill_tests;

#[path = "carry_on.rs"]
mod carry_on;

#[cfg(all(test, feature = "plugins"))]
#[path = "elsewhere_tests.rs"]
mod elsewhere_tests;

/// A session's opening for a test: online, playing into `output`, reporting nowhere.
#[cfg(test)]
pub(crate) fn test_open<'a>(queue: Arc<nori_core::queue::Session>, data: &'a Path, profile: SavedServer, output: Box<dyn AudioOutput>) -> Open<'a> {
    Open {
        queue,
        data,
        http: patient::Patient::new(),
        member_net: Arc::new(|_: &str| None),
        retake: Arc::new(|_: &SavedServer, _: &[SavedServer]| {}),
        profile,
        kinds: nori_core::providers::Kinds::builtin(),
        output,
        volume: Level::new(1.0, None),
        memory_mb: 16,
        covers: None,
        offline: false,
        mpris: None,
        device: nori_core::remote::RemoteMe { name: "Mac".into(), kind: nori_remote::wire::DeviceKind::Desktop },
        discovery: None,
        sync: None,
        tasks: crate::tasks(),
        keeps_music: true,
        decoders: Default::default(),
        out: Arc::new(|_| {}),
    }
}

#[cfg(test)]
use nori_engine::testing::Device;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../engine/tests/common/card.rs"]
mod test_card;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/common/patient.rs"]
mod patient;

/// The volume a client shows: a cast's while it says one, else this device's `level`.
#[cfg(feature = "plugins")]
fn shown_level(cast: Option<&nori_plugins::Cast>, level: f32) -> f32 {
    cast.and_then(|c| c.volume).map_or(level, |v| v as f32 / 100.0)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::net::TcpListener;
    use std::sync::mpsc;

    use nori_engine::Loader;

    use super::*;
    use nori_core::ItemKey;

    #[test]
    fn an_update_check_says_a_newer_release_and_the_rest_only_when_asked() {
        let newer = || Ok(UpdateCheck::NoApk { version: "1.0.0".into(), page: "p".into() });
        let latest = || Ok(UpdateCheck::UpToDate { latest: "0.9.0".into() });
        let failed = || Err(NetError::Http { status: 500 });
        let installer = |skipped| Ok(UpdateCheck::Available {
            update: nori_core::update::AppUpdate {
                version: "1.0.0".into(), page: "p".into(), notes: String::new(),
                apk_name: "setup.exe".into(), apk_url: "u".into(), apk_bytes: 10,
            },
            skipped,
        });
        assert!(UpdateFound::of(installer(true), false, true).is_none());
        assert!(matches!(UpdateFound::of(installer(true), true, true), Some(UpdateFound::Installer(_))));
        assert!(matches!(UpdateFound::of(installer(false), false, true), Some(UpdateFound::Installer(_))));
        assert!(matches!(UpdateFound::of(installer(false), false, false), Some(UpdateFound::Newer { .. })));
        let said = |check, asked| UpdateFound::of(check, asked, false);
        assert!(matches!(said(newer(), false), Some(UpdateFound::Newer { version, page }) if version == "1.0.0" && page == "p"));
        assert!([said(latest(), false), said(failed(), false), said(Ok(UpdateCheck::NotDue), false)].iter().all(Option::is_none), "a check of its own says nothing else");
        assert!(matches!(said(latest(), true), Some(UpdateFound::Latest(v)) if v == "0.9.0"));
        assert!(matches!(said(failed(), true), Some(UpdateFound::Failed(NetError::Http { status: 500 }))));
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn a_cast_with_a_volume_is_the_volume_shown() {
        use nori_plugins::{Cast, CastKind};
        let cast = Cast { plugin: "p".into(), kind: CastKind::Sink, device: "Kitchen".into(), look: Default::default(), playing: true, position_ms: 0, volume: Some(85), bursts: false };
        assert_eq!(shown_level(Some(&cast), 0.7), 0.85);
        assert_eq!(shown_level(None, 0.7), 0.7, "this device's own again");
        assert_eq!(shown_level(Some(&Cast { volume: None, ..cast }), 0.7), 0.7, "a cast that says none");
    }

    #[test]
    fn downloads_said_are_the_ones_queued() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        core.download_queue(vec![song("done")]).unwrap();
        core.download_settle(vec![ItemKey::own("done")], vec![true]).unwrap();
        let said = queued_note(&core.download_queue(vec![song("done"), song("new"), song("ext-1")]).unwrap());
        assert!(matches!(said, Note::Downloading(2)), "the finished song is not downloaded again; a provider's is");
    }

    /// The test controls what the output reports when the engine starts watching it.
    struct Watching<F>(F);

    impl<F: FnMut(nori_engine::DeviceWatch) + Send> AudioOutput for Watching<F> {
        fn watch(&mut self, changed: nori_engine::DeviceWatch) {
            (self.0)(changed);
        }
        fn open(&mut self, want: nori_engine::OutputFormat) -> Result<nori_engine::OutputFormat, String> {
            Ok(want)
        }
        fn start(&mut self, _: nori_engine::Feed) -> Result<(), String> {
            Ok(())
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn close(&mut self) {}
        fn latency_us(&self) -> u64 {
            0
        }
    }

    #[test]
    fn autoeq_notices_and_undo_belong_to_one_output_arrival() {
        delayed_autoeq(DuringFetch::Switch);
    }

    #[test]
    fn autoeq_cannot_change_a_reopened_session() {
        delayed_autoeq(DuringFetch::Reopen);
    }

    #[test]
    fn autoeq_rejects_a_reconnect_before_the_engine_turns() {
        delayed_autoeq(DuringFetch::Reconnect);
    }

    #[test]
    fn autoeq_ignores_duplicate_device_reports() {
        delayed_autoeq(DuringFetch::Duplicate);
    }

    enum DuringFetch { Switch, Reopen, Reconnect, Duplicate }

    fn delayed_autoeq(during: DuringFetch) {
        use nori_engine::{Device, OutputKind};
        #[derive(Default)]
        struct Presets {
            requests: AtomicU64,
            release: nori_tasks::Notify,
        }
        #[async_trait::async_trait]
        impl Transport for Presets {
            async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
                let text = if url == nori_core::autoeq::INDEX_URL {
                    "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n"
                } else if url.contains("WH-1000XM6") {
                    if self.requests.fetch_add(1, Ordering::Relaxed) == 0 {
                        self.release.notified().await;
                    }
                    "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n"
                } else {
                    return Err(offline());
                };
                Ok(TransportResponse { status: 200, body: text.as_bytes().to_vec(), headers: Vec::new() })
            }
            async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
                self.get(e.url, e.timeout_ms).await
            }
            fn address_changed(&self) {}
            fn network(&self) -> nori_core::transport::Network {
                nori_core::transport::Network::Unmetered
            }
        }
        impl ByteSource for Presets {
            fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
                Err("not asked".into())
            }
        }

        let dir = nori_testdir::TempDir::new("host-autoeq");
        let prefs = nori_core::settings_store::Settings::new();
        let initial = prefs.open(&db_path(dir.path())).unwrap();
        prefs.put(StoredPrefs { remote_control: false, auto_eq_enabled: true, auto_eq_auto: true, profile_per_output: true, ..initial });
        let sound = || prefs.prefs(StoredPrefs::sound);
        let original = sound();
        let mut room = original.clone();
        room.mono = true;
        let queue = Arc::new(nori_core::queue::Session::new(prefs.clone()));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        let (told, notices) = mpsc::channel();
        let out: Out = Arc::new(move |said| {
            if let Said::Curve { arrival, notice } = said {
                told.send((arrival, notice)).unwrap();
            }
        });
        let http = Arc::new(Presets::default());
        let tasks = Arc::new(nori_tasks::Native::new("host-autoeq").unwrap());
        let open = || {
            let (send, watch) = mpsc::channel::<nori_engine::DeviceWatch>();
            let output = Box::new(Watching(move |changed| send.send(changed).unwrap()));
            let o = Open { http: http.clone(), tasks: tasks.clone(), out: out.clone(), ..test_open(queue.clone(), dir.path(), profile.clone(), output) };
            let (s, engine) = Session::open_driven(o, || {}).unwrap();
            (s, engine, watch.recv_timeout(nori_testdir::STUCK).unwrap())
        };
        let (s, mut engine, changed) = open();
        let original_dsp = engine.engine.applied_sound().clone();
        let route = |engine: &mut Driven, kind| {
            changed(Device { kind, name: "WH-1000XM6".into() });
            engine.turn().unwrap();
            tasks.settle();
        };
        let buds = "Bluetooth: WH-1000XM6";
        let bound = || s.core.profiles().unwrap().iter().any(|p| p.outputs.iter().any(|o| o == buds));
        let speaker = nori_core::outputs::outputs_speaker();
        s.core.profile_save(nori_core::SoundProfile { name: "Room".into(), sound: room.clone(), outputs: vec![speaker] }).unwrap();
        route(&mut engine, OutputKind::Bluetooth);
        assert_eq!(http.requests.load(Ordering::Relaxed), 1);
        if matches!(during, DuringFetch::Duplicate | DuringFetch::Reconnect) {
            let arrival = s.core.output_arrival().unwrap();
            let reconnect = matches!(during, DuringFetch::Reconnect);
            if reconnect {
                changed(Device { kind: OutputKind::Speaker, name: String::new() });
            }
            // Same device key even if a driver pads the name. Release before either
            // queued report reaches the engine. The iPhone route also reads A again.
            changed(Device { kind: OutputKind::Bluetooth, name: " WH-1000XM6 ".into() });
            http.release.notify();
            tasks.settle();
            if reconnect {
                assert_eq!(sound(), original);
                assert!(!bound());
                assert!(notices.try_recv().is_err());
                let preset = "Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n";
                assert!(s.adopt_curve(buds.into(), "Picked".into(), preset.into(), Some(&arrival)).is_none());
                assert!(!bound());
            }
            engine.turn().unwrap();
            tasks.settle();
            let (id, notice) = notices.try_recv().unwrap();
            assert!(matches!(notice, CurveNotice::Applied { .. }));
            assert_eq!(id != arrival.id, reconnect);
            assert_eq!(http.requests.load(Ordering::Relaxed), if reconnect { 2 } else { 1 });
            assert!(notices.try_recv().is_err());
            assert!(bound() && sound().eq_enabled);
            if reconnect {
                changed(Device { kind: OutputKind::Speaker, name: String::new() });
                changed(Device { kind: OutputKind::Bluetooth, name: "WH-1000XM6".into() });
                s.curve_answer(id);
                assert!(bound() && sound().eq_enabled, "the button belongs to the previous connection");
                engine.turn().unwrap();
                tasks.settle();
                assert!(bound() && sound().eq_enabled);
            } else {
                s.curve_answer(id);
                assert_eq!(sound(), original);
                assert!(!bound());
            }
            s.close();
            return;
        }
        if matches!(during, DuringFetch::Reopen) {
            s.close_for(Some(&profile));
            let (next, mut player, report) = open();
            report(Device { kind: OutputKind::Speaker, name: String::new() });
            player.turn().unwrap();
            tasks.settle();
            assert_eq!(sound(), room);
            let saved = next.core.profiles().unwrap();
            http.release.notify();
            tasks.settle();
            assert_eq!(sound(), room);
            assert_eq!(next.core.profiles().unwrap(), saved);
            assert!(notices.try_recv().is_err());
            next.close();
            return;
        }
        route(&mut engine, OutputKind::Speaker);
        assert_eq!(sound(), room);
        let speaker_dsp = engine.engine.applied_sound().clone();
        assert!(speaker_dsp.mono);
        http.release.notify();
        tasks.settle();
        assert_eq!(sound(), room);
        assert!(notices.try_recv().is_err());
        assert!(!bound());

        route(&mut engine, OutputKind::Bluetooth);
        let (first, notice) = notices.try_recv().unwrap();
        assert!(matches!(notice, CurveNotice::Applied { .. }));
        assert!(sound().eq_enabled);
        // An unrelated setting still carries a full copy of the headphones' sound.
        engine.turn().unwrap();
        assert_ne!(engine.engine.applied_sound(), &speaker_dsp);
        assert!(engine.engine.offload_enabled());
        changed(Device { kind: OutputKind::Speaker, name: String::new() });
        s.setting("offload", "false").unwrap();
        engine.turn().unwrap();
        tasks.settle();
        assert_eq!(engine.engine.applied_sound(), &speaker_dsp);
        assert!(!engine.engine.offload_enabled());
        assert!(!prefs.prefs(|p| p.offload));
        s.curve_answer(first);
        assert_eq!(sound(), room);
        assert!(bound());

        s.core.device_forget(buds.into());
        route(&mut engine, OutputKind::Bluetooth);
        let (second, notice) = notices.try_recv().unwrap();
        assert!(matches!(notice, CurveNotice::Applied { .. }));
        assert_ne!(first, second);
        s.curve_answer(first);
        assert!(sound().eq_enabled);

        // The headphone EQ has reached the processor. Queue a switch, then undo before the
        // engine takes it. Undo clears the loose sound, so the unbound speaker supplies none.
        engine.turn().unwrap();
        let headphones = engine.engine.applied_sound();
        assert!(!headphones.graphic.is_empty() || !headphones.bands.is_empty());
        s.core.device_forget(nori_core::outputs::outputs_speaker());
        changed(Device { kind: OutputKind::Speaker, name: String::new() });
        s.curve_answer(second);
        assert_eq!(sound(), original);
        engine.turn().unwrap();
        tasks.settle();
        assert_eq!(engine.engine.applied_sound(), &original_dsp);
        assert_eq!(s.core.device_quiet(), [buds]);
        assert!(!bound());
        s.close();
    }

    /// Switching profiles waits only so long for an engine the system's audio holds up; its thread ends
    /// once the audio lets go.
    #[test]
    fn a_switch_waits_only_so_long_for_a_held_engine() {
        let dir = nori_testdir::TempDir::new("host-held-engine");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        let (go, held) = mpsc::channel::<()>();
        let output = Watching(move |_| {
            let _ = held.recv();
        });
        let s = Session::open(Open { offline: true, ..test_open(queue, dir.path(), profile, Box::new(output)) }).unwrap();
        let (closed, closing) = mpsc::channel();
        std::thread::spawn(move || {
            s.close_for(None);
            let _ = closed.send(s);
        });
        let s = closing.recv_timeout(nori_testdir::STUCK).expect("the switch goes on");
        drop(go);
        assert!(s.engine.stop_within(nori_testdir::STUCK), "the engine's thread ends once the audio lets go");
    }

    /// A plugin profile opens while its plugin is busy (compiling after an update), with the rules of a
    /// plugin that says none, and takes the plugin's own once it answers; the client is told.
    #[cfg(feature = "plugins")]
    #[test]
    fn a_plugin_profile_opens_without_waiting_on_its_plugin() {
        use nori_plugins::testing::FIXTURE;
        let dir = nori_testdir::TempDir::new("host-plugin-rules-late");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        // Its rules for a profile called "feed" have a Home feed.
        let profile = SavedServer { id: "p".into(), name: "feed".into(), kind: nori_core::settings::ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() };
        (prefs.servers, prefs.active_server_id, prefs.remote_control) = (vec![profile.clone()], "p".into(), false);
        settings.put(prefs);
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("")).unwrap();
        plugins.turn(FIXTURE.into(), true);
        let (release, held) = std::sync::mpsc::channel::<()>();
        plugins.worker(FIXTURE).unwrap().post(move |_, _| {
            let _ = held.recv();
            Ok(())
        });
        let (told, rules_said) = std::sync::mpsc::channel();
        let out: Out = Arc::new(move |s| {
            if matches!(s, Said::Rules) {
                let _ = told.send(());
            }
        });
        let (data, queue) = (dir.path().to_path_buf(), Arc::new(nori_core::queue::Session::new(settings)));
        let (opened, opening) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let kinds = nori_core::providers::Kinds::with_plugins(plugins);
            let output = Box::new(nori_engine::wav::WavOutput::new(data.join("out.wav"), 1.0));
            let _ = opened.send(Session::open(Open { offline: true, kinds, out, ..test_open(queue, &data, profile, output) }).map_err(|e| format!("{e:?}")));
        });
        let s = opening.recv_timeout(nori_testdir::STUCK).expect("opened while the plugin is busy").unwrap();
        assert!(!s.rules().feed, "a plugin that says nothing has no feed");
        release.send(()).unwrap();
        rules_said.recv_timeout(nori_testdir::STUCK).expect("told of the plugin's rules");
        assert!(s.rules().feed, "the plugin's own rules");
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn saving_new_plugin_credentials_retires_queued_favorites() {
        use futures_util::FutureExt;
        use nori_plugins::testing::{fixture, Quiet, FIXTURE};

        let dir = nori_testdir::TempDir::new("host-favorite-profile");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let profile = SavedServer {
            id: "p".into(), name: "ended".into(), user: "Ada".into(),
            kind: nori_core::settings::ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default()
        };
        (prefs.servers, prefs.active_server_id, prefs.remote_control) = (vec![profile.clone()], profile.id.clone(), false);
        settings.put(prefs.clone());
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(Quiet));
        plugins.install(&fixture("")).unwrap();
        plugins.turn(FIXTURE.into(), true);
        let kinds = nori_core::providers::Kinds::with_plugins(plugins);
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let s = Session::open(Open { offline: true, kinds, ..test_open(queue, dir.path(), profile, Box::new(test_card::Card::new())) }).unwrap();
        let resume = || {
            // The fixture resumes the account on the first read.
            block_on(s.client.rules_settled());
            block_on(s.client.read_now(Read::SongById { id: "who".into() })).unwrap();
            assert!(!s.rules().stars_here);
        };
        resume();
        let press = |on| s.client.clone().prepare_star(None, Starrable::Song, "who".into(), on, s.shown()).unwrap();
        let (add, remove) = (press(true), press(false));
        let mut waiting = std::pin::pin!(remove.send());
        assert!(waiting.as_mut().now_or_never().is_none());
        assert!(s.profile_saved("p"));
        assert!(!s.rules().stars_here, "an unchanged save keeps the resumed plugin session");
        assert!(!s.core.starred(Starrable::Song, "who", true), "unchanged credentials keep the mark");
        assert!(waiting.as_mut().now_or_never().is_none(), "the same account keeps its queue");

        prefs.servers[0].user = "Bea".into();
        settings.put(prefs);
        assert!(s.profile_saved("p"));
        resume();
        drop(add);
        assert!(matches!(block_on(waiting), Err(NetError::Api { reason, .. }) if reason.contains("pending favorite")));
        assert!(s.core.starred(Starrable::Song, "who", true), "the new account has no pending unstar");
        s.close();
    }

    /// A sync is said as it starts and as it ends, and runs in between: a client follows it by that.
    #[test]
    fn a_sync_is_said_as_it_starts_and_ends() {
        let dir = nori_testdir::TempDir::new("host-sync-said");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        // Hold the first connection and keep any others in the listener's backlog.
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let (accepted, connections) = mpsc::channel();
        std::thread::spawn(move || {
            let (socket, _) = server.accept().unwrap();
            let _ = accepted.send((socket, server));
        });
        let (told, said) = mpsc::channel();
        let out: Out = Arc::new(move |s| {
            if matches!(s, Said::Syncing { changed: false }) {
                let _ = told.send(());
            }
        });
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "t".into(), url, user: "Ann".into(), password: "p".into(), ..Default::default() };
        let output = Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0));
        let s = Session::open(Open { out, ..test_open(queue, dir.path(), profile, output) }).unwrap();
        while said.try_recv().is_ok() {}
        s.sync();
        said.recv_timeout(nori_testdir::STUCK).expect("its start said");
        let held = connections.recv_timeout(nori_testdir::STUCK).expect("the client reached the server");
        assert!(s.syncing(), "running while the server keeps it waiting");
        drop(held);
        said.recv_timeout(nori_testdir::STUCK).expect("its end said");
        assert!(!s.syncing());
    }

    /// What the app wrote is in the database's file, without its log, once the app leaves sight.
    #[test]
    fn leaving_sight_moves_the_log_into_the_file() {
        let dir = nori_testdir::TempDir::new("host-checkpoint");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let alone = |copy: &str| -> i64 {
            let copy = dir.join(copy);
            std::fs::copy(db_path(dir.path()), &copy).unwrap();
            let c = nori_core::db::open_app(&copy.to_string_lossy()).unwrap();
            c.query_row("SELECT count(*) FROM app_kv WHERE key='seen'", [], |r| r.get(0)).unwrap()
        };
        settings.keep_app_value("seen", "seen".into());
        settings.writer.flush();
        assert_eq!(alone("before.db"), 0, "only the log has it");
        s.in_sight(false);
        settings.writer.flush();
        assert_eq!(alone("hidden.db"), 1);
    }

    /// Working offline no server is asked, so the index's answer ends the search.
    #[test]
    fn an_offline_search_ends_with_the_indexs_answer() {
        use nori_core::search::SearchShown;
        let dir = nori_testdir::TempDir::new("host-offline-search");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        assert!(matches!(s.search_typed("orchard").answer, SearchShown::NothingFound), "not asking a server it never asks");
    }

    #[test]
    fn editing_a_playlist_reopens_its_search() {
        use nori_core::search::SearchShown;
        let dir = nori_testdir::TempDir::new("playlist-search");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        let s = Session::open(test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))).unwrap();
        let p = s.core.mixed_playlist_create("Orchard".into(), vec![]).unwrap();
        let query = s.search_typed("orchard").query;
        s.search.server(query, nori_core::SearchResult { playlists: vec![p.clone()], ..Default::default() }).unwrap();
        s.playlist_change(p, PlaylistChange::Details { name: "Orchard walk".into(), cover: None }).unwrap();
        let view = s.search_typed("orchard");
        assert!(matches!(view.answer, SearchShown::Asking { .. }));
    }

    #[test]
    fn a_page_shuffle_starts_a_fresh_shuffled_queue() {
        let dir = nori_testdir::TempDir::new("host-page-shuffle");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "t".into(), user: "Ann".into(), ..Default::default() };
        // The engine's word that a Play landed: the queue shows its song only then.
        let (landed, lands) = std::sync::mpsc::channel();
        let out: Out = Arc::new(move |said| {
            if let Said::Engine(nori_engine::Event::Position { jumps, .. }) = said {
                let _ = landed.send(jumps);
            }
        });
        let s = Session::open(Open { offline: true, out, ..test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let album = PageOrigin::new(nori_core::OriginKind::Album, "al");
        let songs: Vec<Song> = (0..20).map(|i| Song { id: format!("s{i}"), artist: format!("ar{}", i % 5), ..Default::default() }).collect();
        s.play(songs.clone(), 0, true, Some(album.clone()));
        let shuffled_entries = || s.core.session.playlist(|p| {
            let mut order = p.shuffle_order().expect("the page is shuffled").to_vec();
            order.sort_unstable();
            assert_eq!(order, (0..20).collect::<Vec<_>>(), "each song plays once");
            p.seqs().clone()
        });
        let first = shuffled_entries();
        let b = s.page_buttons(&album, true, false);
        assert_eq!((b.shuffle_lit, b.shuffle_press, b.play_press), (false, nori_core::pages::HeroPress::Start, nori_core::pages::HeroPress::Toggle));
        // Two shuffles can draw the same order. New queue entries identify a fresh play.
        s.play(songs, 0, true, Some(album));
        assert!(s.core.session.shuffle_shown());
        assert_ne!(shuffled_entries(), first, "Shuffle on the page starts a fresh queue");
        // The player's own Shuffle still toggles the existing queue without changing the playing song.
        let playing = || s.core.session.playlist(|p| p.current_id().map(|k| k.id.clone()));
        while lands.recv_timeout(nori_testdir::STUCK).expect("the second Play lands") < 2 {}
        let started = playing();
        s.shuffle(false);
        assert!(!s.core.session.shuffle_shown());
        assert_eq!(playing(), started);
        assert_eq!(s.core.session.playlist(|p| p.play_order().collect::<Vec<_>>()), (0..20).collect::<Vec<_>>());
        s.shuffle(true);
        assert!(s.core.session.shuffle_shown());
        assert_eq!(playing(), started);
        s.close();
    }

    /// Saved under `data`: the group "home" of nd1 (at http://own), nd2 (at http://other) and a member
    /// not saved, in use; the queue session over them, and the group.
    fn saved_group(data: &Path) -> (Arc<nori_core::queue::Session>, SavedServer) {
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(data)).unwrap();
        prefs.remote_control = false;
        let home = SavedServer { id: "home".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["nd1".into(), "nd2".into(), "missing".into()], ..Default::default() };
        let own = SavedServer { id: "nd1".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let other = SavedServer { id: "nd2".into(), url: "http://other".into(), user: "ann".into(), ..Default::default() };
        prefs.servers = vec![home.clone(), own, other];
        prefs.active_server_id = "home".into();
        settings.put(prefs);
        (Arc::new(nori_core::queue::Session::new(settings)), home)
    }

    /// A group opens with the members it lists that are saved; its queue stays its own, each song in it
    /// saying which member it comes from.
    #[test]
    fn a_group_opens_with_its_members() {
        let dir = nori_testdir::TempDir::new("host-sources");
        let (queue, home) = saved_group(dir.path());
        let open = || Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), home.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let s = open();
        assert!(s.client.in_source(&Some("nd2".into())).is_ok());
        assert!(s.client.in_source(&Some("missing".into())).is_err(), "a source not saved is left out");
        assert!(s.client.in_source(&None).is_err(), "the group holds no music of its own");
        let songs = vec![Song { id: "a".into(), source: Some("nd1".into()), ..Default::default() }, Song { id: "b".into(), source: Some("nd2".into()), ..Default::default() }];
        s.play(songs, 0, false, None);
        s.keep(QueueMoment::Closing);
        s.close();
        let s = open();
        let (a, b) = (ItemKey { source: Some("nd1".into()), id: "a".into() }, ItemKey { source: Some("nd2".into()), id: "b".into() });
        assert_eq!(s.core.session.playlist(|p| p.ids().to_vec()), [a, b.clone()], "kept with the group's queue");
        assert!(s.core.session.song(&b).is_some() && s.core.session.song(&ItemKey::own("b")).is_none(), "b is nd2's");
        s.close();
    }

    /// Two members' songs of one id in a list: the one picked plays, not the other member's.
    #[test]
    fn the_picked_one_of_two_members_songs_of_one_id_plays() {
        let dir = nori_testdir::TempDir::new("host-picked-member");
        let (queue, home) = saved_group(dir.path());
        let s = Session::open(Open { offline: true, ..test_open(queue, dir.path(), home, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let songs = vec![Song { id: "x".into(), source: Some("nd1".into()), ..Default::default() }, Song { id: "x".into(), source: Some("nd2".into()), ..Default::default() }];
        s.play(songs, 1, false, None);
        assert_eq!(s.core.session.playlist(|p| p.current_id().cloned()), Some(ItemKey { source: Some("nd2".into()), id: "x".into() }));
        s.close();
    }

    /// The URLs asked of it. Songs are refused unless the test serves a delayed tone.
    #[derive(Default)]
    struct Asked {
        playback_reports: bool,
        urls: parking_lot::Mutex<Vec<String>>,
        slow_song: Option<nori_engine::testing::Virtual>,
        metered: std::sync::atomic::AtomicBool,
        unreachable: std::sync::atomic::AtomicBool,
    }

    impl Asked {
        /// How many of the URLs asked start with `prefix`.
        fn of(&self, prefix: &str) -> usize {
            self.urls.lock().iter().filter(|url| url.starts_with(prefix)).count()
        }
    }

    #[async_trait::async_trait]
    impl Transport for Asked {
        async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
            if self.unreachable.load(Ordering::Relaxed) {
                return Err(offline());
            }
            if self.playback_reports && url.contains("/rest/getOpenSubsonicExtensions?") {
                self.urls.lock().push(url);
                return Ok(TransportResponse { status: 200, body: br#"{"subsonic-response":{"status":"ok","openSubsonicExtensions":[{"name":"playbackReport","versions":[1]}]}}"#.to_vec(), headers: Vec::new() });
            }
            self.urls.lock().push(url);
            Ok(TransportResponse { status: 200, body: br#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#.to_vec(), headers: Vec::new() })
        }

        async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
            self.get(e.url, e.timeout_ms).await
        }

        fn address_changed(&self) {}

        fn network(&self) -> nori_core::transport::Network {
            use nori_core::transport::Network;
            if self.metered.load(Ordering::Relaxed) { Network::Metered } else { Network::Unmetered }
        }
    }

    impl ByteSource for Asked {
        fn open(&self, url: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
            use nori_engine::testing::{sine, wav};
            self.urls.lock().push(url.into());
            // A definite refusal, so network recovery does not repeat the request.
            let Some(clock) = &self.slow_song else { return Err(nori_engine::OpenError::Status(404)) };
            clock.wait_until(2_000_000_000);
            let bytes = wav(44_100, &sine(44_100, 440.0, 10.0, 16_000.0));
            Ok(Body { start: 0, len: Some(bytes.len() as u64), reader: Box::new(std::io::Cursor::new(bytes)) })
        }
    }

    #[test]
    fn reconnect_retries_each_members_writes_without_another_press() {
        let dir = nori_testdir::TempDir::new("host-reconnect");
        let (queue, group) = saved_group(dir.path());
        let tasks = Arc::new(nori_tasks::Native::simulated("reconnect", 0).unwrap());
        let away = || Arc::new(Asked { unreachable: true.into(), ..Default::default() });
        let (own, other) = (away(), away());
        let first = own.clone();
        let s = Session::open(Open {
            http: other.clone(),
            member_net: Arc::new(move |id| if id == "nd1" { Some(first.clone()) } else { None }),
            tasks: tasks.clone(),
            ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new()))
        }).unwrap();
        for member in ["nd1", "nd2"] {
            s.star(Some(member.into()), Starrable::Song, "1".into(), true);
        }
        tasks.settle();
        assert_eq!(s.client.unsent().unwrap().waiting, 2);

        other.unreachable.store(false, Ordering::Relaxed);
        s.network_back();
        tasks.settle();
        assert_eq!(s.client.unsent().unwrap().waiting, 1, "only the first server is still away");
        assert_eq!(other.of("http://other/rest/star?"), 1);

        own.unreachable.store(false, Ordering::Relaxed);
        s.network_back();
        tasks.settle();
        assert_eq!(s.client.unsent().unwrap().waiting, 0);
        assert_eq!(own.of("http://own/rest/star?"), 1);
        assert_eq!(other.of("http://other/rest/star?"), 1, "already accepted");

        own.unreachable.store(true, Ordering::Relaxed);
        s.star(Some("nd1".into()), Starrable::Song, "1".into(), false);
        tasks.settle();
        assert_eq!(s.client.unsent().unwrap().waiting, 1);
        s.close();
        own.unreachable.store(false, Ordering::Relaxed);
        s.network_back();
        tasks.settle();
        assert_eq!(own.of("http://own/rest/unstar?"), 0, "a closed session leaves the write for the next open");
        assert_eq!(s.client.unsent().unwrap().waiting, 1);
    }

    #[test]
    fn saving_an_unchanged_member_keeps_its_favorite_queue() {
        use futures_util::FutureExt;
        let dir = nori_testdir::TempDir::new("host-member-favorites");
        let (queue, group) = saved_group(dir.path());
        let server = Arc::new(Asked::default());
        let s = Session::open(Open { http: server.clone(), ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new())) }).unwrap();
        let press = |on| s.client.clone().prepare_star(Some("nd1".into()), Starrable::Song, "1".into(), on, s.shown()).unwrap();
        let (add, remove) = (press(true), press(false));
        let mut waiting = std::pin::pin!(remove.send());
        assert!(waiting.as_mut().now_or_never().is_none());
        assert!(s.profile_saved("nd1"));
        assert!(waiting.as_mut().now_or_never().is_none());
        let last = press(true);
        let mut last = std::pin::pin!(last.send());
        assert!(last.as_mut().now_or_never().is_none(), "a new press joins the same queue");
        block_on(add.send()).unwrap();
        block_on(waiting).unwrap();
        block_on(last).unwrap();
        assert_eq!(server.of("http://own/rest/star?"), 2);
        assert_eq!(server.of("http://own/rest/unstar?"), 1);
        s.close();
    }

    #[test]
    fn forwarded_favorites_keep_press_order_when_tasks_run_in_reverse() {
        use futures_util::FutureExt;
        use nori_core::remote::RemotePlayer;
        use nori_tasks::{Sleep, Task};

        // Capture just the tasks dispatched by the two commands on this thread.
        struct Dispatch {
            other: Arc<dyn Tasks>,
            caller: std::thread::ThreadId,
            held: parking_lot::Mutex<Option<Vec<Task>>>,
        }
        impl Tasks for Dispatch {
            fn spawn(&self, task: Task) {
                if std::thread::current().id() == self.caller {
                    if let Some(held) = self.held.lock().as_mut() {
                        held.push(task);
                        return;
                    }
                }
                self.other.spawn(task);
            }
            fn sleep(&self, after: nori_time::Duration) -> Sleep { self.other.sleep(after) }
        }

        let dir = nori_testdir::TempDir::new("host-forwarded-favorites");
        let (queue, group) = saved_group(dir.path());
        let mut prefs = queue.settings.current().unwrap();
        prefs.remote_control = true;
        queue.settings.put(prefs);
        let server = Arc::new(Asked::default());
        let tasks = Arc::new(Dispatch { other: crate::tasks(), caller: std::thread::current().id(), held: Default::default() });
        let s = Session::open(Open { http: server.clone(), tasks: tasks.clone(), ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new())) }).unwrap();
        let player = crate::remote::HostPlayer(s.h.clone());
        *tasks.held.lock() = Some(Vec::new());
        for on in [true, false] {
            player.apply(Op::Star { id: "1".into(), source: Some("nd1".into()), on });
            assert_eq!(s.core.starred_in(Some("nd1".into()), Starrable::Song, "1", !on), on);
        }
        let mut writes = tasks.held.lock().take().unwrap();
        assert_eq!(writes.len(), 2);
        let mut remove = writes.pop().unwrap();
        assert!(remove.as_mut().now_or_never().is_none());
        assert_eq!(server.of("http://own/rest/unstar?"), 0);
        writes.pop().unwrap().now_or_never().expect("the first write can run");
        assert_eq!(server.of("http://own/rest/star?"), 1);
        remove.now_or_never().expect("the second write can now run");
        assert_eq!(server.of("http://own/rest/unstar?"), 1);
        assert!(!s.core.starred_in(Some("nd1".into()), Starrable::Song, "1", true));
        s.close();
    }

    #[test]
    fn retrying_one_download_leaves_the_other_servers_failure_alone() {
        let dir = nori_testdir::TempDir::new("host-retry");
        let (queue, group) = saved_group(dir.path());
        let server = Arc::new(Asked::default());
        let (asked, questions) = mpsc::channel();
        let out: Out = Arc::new(move |said| {
            if let Said::DownloadMobile(id, _) = said {
                asked.send(id).unwrap();
            }
        });
        let s = Session::open(Open { http: server.clone(), out, ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new())) }).unwrap();
        let d = s.downloader.as_ref().unwrap();
        let song = |source: &str, id: &str| Song { source: Some(source.into()), id: id.into(), duration: 1, ..Default::default() };
        let requests = || (server.of("http://own/rest/stream"), server.of("http://other/rest/stream"));
        s.download(vec![song("nd1", "x"), song("nd2", "x")]);
        d.wait();
        assert_eq!(requests(), (1, 1));
        let failed = s.core.download_sections().unwrap().failed;
        assert_eq!(failed.len(), 2);
        let selected = failed.into_iter().find(|song| song.source.as_deref() == Some("nd1")).unwrap();
        let id = selected.key();
        assert!(s.core.download_song(&id).is_none(), "a failure is not a saved download");
        s.core.download_marks_changed();
        // Hold the writer so progress can be read before the fixture refuses the retry.
        let writing = s.store.as_ref().unwrap().download_writing(&s.core.download_name(&id)).unwrap();
        s.downloads_retry(&id);
        let progress = s.progress();
        drop(writing);
        d.wait();
        let Some(nori_core::transfers::Progress::Fetching(n)) = progress else { panic!("the retry started") };
        assert_eq!((n.position, n.total), (1, 1), "only the selected song is in this batch");
        assert_eq!(requests(), (2, 1));
        assert_eq!(s.core.download_marks_changed().ids, std::slice::from_ref(&id));
        s.download(vec![song("nd2", "new")]);
        d.wait();
        assert_eq!(requests(), (2, 2));
        s.downloads_retry_failed();
        d.wait();
        assert_eq!(requests(), (3, 4));
        s.downloads_stop(std::slice::from_ref(&id));
        s.downloads_retry(&id);
        d.wait();
        assert_eq!(requests(), (3, 4), "a stale retry cannot bring a stopped song back");
        s.download(vec![selected]);
        d.wait();
        assert_eq!(requests(), (4, 4), "the song can still be queued afresh");

        server.metered.store(true, Ordering::Relaxed);
        for all in [false, true] {
            let before = requests();
            for yes in [false, true] {
                if all {
                    s.downloads_retry_failed();
                } else {
                    s.downloads_retry(&id);
                }
                let question = questions.try_recv().expect("a retry asks before using mobile data");
                d.wait();
                assert_eq!(requests(), before);
                s.download_answered(question, yes);
                d.wait();
                if !yes {
                    assert_eq!(requests(), before, "cancel leaves every failure alone");
                    assert_eq!(s.core.download_failed().unwrap().len(), 3);
                }
            }
            assert_eq!(requests(), if all { (6, 6) } else { (5, 4) });
        }
        s.downloads_retry(&id);
        let one = questions.try_recv().unwrap();
        s.downloads_retry_failed();
        let all = questions.try_recv().unwrap();
        s.download_answered(one, true);
        d.wait();
        assert_eq!(requests(), (6, 6), "an earlier yes cannot approve Retry all");
        s.downloads_stop(std::slice::from_ref(&id));
        s.download_answered(all, true);
        d.wait();
        assert_eq!(requests(), (6, 8), "the two remaining failures were approved");
        assert_eq!(s.core.download_counts().pending, 2, "stopping a row during confirmation sticks");
        s.close();
    }

    #[test]
    fn clear_downloads_removes_finished_files_and_pending_group_rows() {
        let dir = nori_testdir::TempDir::new("host-clear-downloads");
        let (queue, group) = saved_group(dir.path());
        let s = Session::open(Open { offline: true, ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new())) }).unwrap();
        let songs = ["nd1", "nd2"].map(|source| Song { source: Some(source.into()), id: "same".into(), ..Default::default() });
        let queued = s.core.download_queue(songs.to_vec()).unwrap();
        assert_eq!(queued.fresh.len(), 2);
        let done = queued.fresh[0].clone();
        let store = s.store.as_ref().unwrap();
        let file = store.download_path(&s.core.download_name(&done));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"saved").unwrap();
        s.core.download_settle(vec![done], vec![true]).unwrap();
        assert!(s.core.has_downloads());
        s.action(Chore::ClearDownloads);
        assert!(!file.exists());
        assert!(!s.core.has_downloads());
        assert!(s.core.download_ids(true).unwrap().is_empty());
        assert!(s.core.download_ids(false).unwrap().is_empty());
        s.close();
    }

    #[test]
    fn a_retry_started_on_wifi_and_a_reopened_queue_need_mobile_consent() {
        let dir = nori_testdir::TempDir::new("host-retry-handoff");
        let (queue, group) = saved_group(dir.path());
        let server = Arc::new(Asked::default());
        let open = || Open { http: server.clone(), ..test_open(queue.clone(), dir.path(), group.clone(), Box::new(test_card::Card::new())) };
        let song = |id: &str| Song { source: Some("nd1".into()), id: id.into(), duration: 1, ..Default::default() };
        let stream = "http://own/rest/stream";
        // Change paths after the host checked the cost but before the downloader starts the retry.
        let network = server.clone();
        let out: Out = Arc::new(move |said| {
            if matches!(said, Said::Note(Note::Downloading(_))) && network.of(stream) > 0 {
                network.metered.store(true, Ordering::Relaxed);
            }
        });
        let s = Session::open(Open { out, ..open() }).unwrap();
        let d = s.downloader.as_ref().unwrap();
        s.download(vec![song("a"), song("b")]);
        d.wait();
        assert_eq!(server.of(stream), 2);
        s.downloads_retry_failed();
        d.wait();
        assert!(d.waiting());
        assert_eq!(server.of(stream), 2);
        s.close();
        drop(s);

        let s = Session::open(open()).unwrap();
        let d = s.downloader.as_ref().unwrap();
        d.wait();
        assert!(d.waiting(), "reopening the profile keeps the queue held");
        assert_eq!(server.of(stream), 2);
        let queued = s.core.download_queue(vec![song("b"), song("c")]).unwrap();
        s.kept_changed(nori_core::transfers::KeptChange { queued, gone: Vec::new() }, MobileData::Unapproved);
        d.wait();
        assert!(d.waiting(), "a playlist refresh gives no consent");
        assert_eq!(server.of(stream), 2);
        server.metered.store(false, Ordering::Relaxed);
        assert!(d.network_back());
        d.wait();
        assert_eq!(server.of(stream), 5, "Wi-Fi resumes all three songs");
        s.close();
    }

    #[test]
    fn a_song_returning_to_a_kept_playlist_needs_new_mobile_consent() {
        let dir = nori_testdir::TempDir::new("host-kept-mobile");
        let (queue, group) = saved_group(dir.path());
        let server = Arc::new(Asked::default());
        server.metered.store(true, Ordering::Relaxed);
        let tasks = Arc::new(nori_tasks::Native::new("host-test").unwrap());
        let s = Session::open(Open { http: server.clone(), tasks: tasks.clone(), ..test_open(queue, dir.path(), group, Box::new(test_card::Card::new())) }).unwrap();
        tasks.settle();
        let d = s.downloader.as_ref().unwrap();
        let songs: Vec<_> = (0..=DOWNLOADS_AT_ONCE).map(|i| Song { source: Some("nd1".into()), id: i.to_string(), duration: 1, ..Default::default() }).collect();
        let playlist = |songs: &[Song]| s.core.download_playlist("p".into(), songs.to_vec()).unwrap();
        let first = &songs[..DOWNLOADS_AT_ONCE];
        let last = songs.last().unwrap().key();
        let change = playlist(&songs);
        // Keep every worker on an earlier song while the last one leaves and rejoins.
        let store = s.store.as_ref().unwrap();
        let writers: Vec<_> = first.iter().map(|song| store.download_writing(&s.core.download_name(&song.key())).unwrap()).collect();
        s.kept_changed(change, MobileData::Approved);
        let removed = playlist(first);
        assert_eq!(removed.gone, std::slice::from_ref(&last));
        s.kept_changed(removed, MobileData::Unapproved);
        let added = playlist(&songs);
        assert_eq!(added.queued.fresh, std::slice::from_ref(&last));
        // Workers can reread the new row before the host announces the refresh.
        drop(writers);
        d.wait();
        let stream = "http://own/rest/stream";
        assert_eq!(server.of(stream), DOWNLOADS_AT_ONCE);
        s.kept_changed(added, MobileData::Unapproved);
        d.wait();
        assert_eq!(server.of(stream), DOWNLOADS_AT_ONCE);
        assert!(d.waiting());
        server.metered.store(false, Ordering::Relaxed);
        assert!(d.network_back());
        d.wait();
        assert_eq!(s.core.download_failures(vec![last]), [Some(nori_core::transfers::DownloadFailure::NotFound)], "Wi-Fi reaches the server");
        s.close();
    }

    /// Changing the address or music folders refreshes the index while the profile stays open,
    /// even if a page left a song in the empty index before the server answered.
    #[test]
    fn changing_a_profiles_address_or_music_folders_refreshes_its_index() {
        /// Its first answer comes after a page's song, put into the index at the path.
        struct Server(Arc<parking_lot::Mutex<Option<String>>>);
        #[async_trait::async_trait]
        impl Transport for Server {
            async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
                if let Some(path) = self.0.lock().take() {
                    let mut c = nori_core::db::open(&path, &nori_core::settings::server_db_id("own")).unwrap();
                    nori_core::db::index(&mut c, &[], &[], &[Song { id: "a".into(), title: "A".into(), ..Default::default() }]).unwrap();
                }
                let said = if url.contains("getScanStatus") {
                    r#","scanStatus":{"scanning":false,"count":3,"lastScan":"monday"}"#
                } else if url.contains("getAlbumList2") {
                    r#","albumList2":{"album":[{"id":"al","name":"N"}]}"#
                } else if url.contains("getPlaylists") {
                    r#","playlists":{}"#
                } else if url.contains("search3") && !url.contains("songOffset=0") {
                    r#","searchResult3":{}"#
                } else if url.contains("search3") && url.contains("musicFolderId=2") {
                    r#","searchResult3":{"song":[{"id":"c","title":"C"}]}"#
                } else if url.contains("search3") {
                    r#","searchResult3":{"song":[{"id":"a","title":"A"},{"id":"b","title":"B"},{"id":"c","title":"C"}]}"#
                } else {
                    ""
                };
                Ok(TransportResponse { status: 200, body: format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1"{said}}}}}"#).into_bytes(), headers: Vec::new() })
            }
            async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
                self.get(e.url, e.timeout_ms).await
            }
            fn address_changed(&self) {}
            fn network(&self) -> nori_core::transport::Network {
                nori_core::transport::Network::Unmetered
            }
        }
        impl ByteSource for Server {
            fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
                Err("not asked".into())
            }
        }
        let dir = nori_testdir::TempDir::new("host-part-index");
        let dir = dir.path();
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir)).unwrap();
        prefs.remote_control = false;
        let profile = SavedServer { id: "own".into(), url: "http://music.invalid".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        (prefs.servers, prefs.active_server_id) = (vec![profile.clone()], "own".into());
        settings.put(prefs.clone());
        let (told, syncs) = mpsc::channel();
        let told = parking_lot::Mutex::new(told);
        let out: Out = Arc::new(move |said| {
            if let Said::Syncing { changed } = said {
                let _ = told.lock().send(changed);
            }
        });
        let asked = Arc::new(parking_lot::Mutex::new(None));
        let s = Session::open(Open {
            http: Arc::new(Server(asked.clone())),
            out,
            ..test_open(Arc::new(nori_core::queue::Session::new(settings.clone())), dir, profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))
        })
        .unwrap();
        prefs.servers[0].url = "http://moved.invalid".into();
        settings.put(prefs);
        *asked.lock() = Some(db_path(dir));
        assert!(s.profile_saved("own"));
        let indexed = || {
            assert!(!syncs.recv_timeout(nori_testdir::STUCK).expect("the sync started"));
            assert!(syncs.recv_timeout(nori_testdir::STUCK).expect("the index changed"));
            s.core.index_size().unwrap().songs
        };
        assert_eq!(indexed(), 3);

        // The server's scan did not change. The profile now asks for a different library.
        s.setting("musicFolders", "2").unwrap();
        assert_eq!(indexed(), 1);
        s.setting("musicFolders", "").unwrap();
        assert_eq!(indexed(), 3);

        s.sync();
        assert!(!syncs.recv_timeout(nori_testdir::STUCK).expect("the sync started"));
        assert!(!syncs.recv_timeout(nori_testdir::STUCK).expect("the same rows were read again"));
        s.close();
    }

    /// A Home read ends when the callback is dropped. A stalled read must fail even if some parts came.
    fn home_parts<T>(parts: mpsc::Receiver<T>) -> impl Iterator<Item = T> {
        std::iter::from_fn(move || match parts.recv_timeout(nori_testdir::STUCK) {
            Ok(part) => Some(part),
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("Home never finished loading"),
        })
    }

    /// A Home shelf with nothing stored whose read fails comes empty, so the page stops waiting for it.
    #[test]
    fn a_home_shelf_that_cannot_be_read_comes_empty() {
        struct Refused;
        #[async_trait::async_trait]
        impl Transport for Refused {
            async fn get(&self, _: String, _: u32) -> Result<TransportResponse, TransportError> {
                Ok(TransportResponse { status: 500, body: Vec::new(), headers: Vec::new() })
            }
            async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
                self.get(e.url, e.timeout_ms).await
            }
            fn address_changed(&self) {}
            fn network(&self) -> nori_core::transport::Network {
                nori_core::transport::Network::Unmetered
            }
        }
        impl ByteSource for Refused {
            fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
                Err("refused".into())
            }
        }
        let dir = nori_testdir::TempDir::new("host-home-refused-shelf");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "own".into(), url: "http://music.invalid".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let s = Session::open(Open { http: Arc::new(Refused), ..test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let (part, parts) = std::sync::mpsc::channel();
        let part = parking_lot::Mutex::new(part);
        s.read_home(vec![nori_core::settings::HomeRow::Recent], true, false, move |p| {
            let _ = part.lock().send(p);
        });
        let mut shelves = None;
        for p in home_parts(parts) {
            if let Ok(crate::pages::HomePart::Shelves(home)) = p {
                shelves = Some(home.rows);
            }
        }
        assert!(matches!(shelves.as_deref(), Some([Some(nori_core::home::ShelfItems::Albums { v })]) if v.is_empty()), "{shelves:?}");
        s.close();
    }

    /// A page that holds "For you"'s place gets the stored shelves before the day's mixes are drawn, and the
    /// same Home in the end as one that takes both at once: for a profile, a group of them, with nothing
    /// indexed and where the draws fail. "For you" comes with tiles, and changes only as it did then.
    #[test]
    fn stored_shelves_come_before_the_days_draws() {
        use crate::pages::HomePart;
        use nori_core::mixes::board::MixLookup;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Case {
            Profile,
            Group,
            Empty,
            Failing,
            GoesOffline,
        }
        let songs: Vec<nori_core::Song> = (0..60).map(|i| nori_core::Song { id: format!("s{i}"), title: format!("Song {i}"), artist: format!("Artist {}", i % 12), cover_art: Some(format!("c{i}")), ..Default::default() }).collect();
        // Home's parts in the order they came: whether the mixes (their tiles) or the shelves, and whether
        // Discover was drawn by then.
        let read = |case: Case, shelves_first: bool| {
            let dir = nori_testdir::TempDir::new(&format!("host-home-{case:?}-{shelves_first}"));
            let dir = dir.path();
            let (queue, profile, source) = if case == Case::Group {
                let (queue, home) = saved_group(dir);
                (queue, home, "nd1")
            } else {
                let settings = nori_core::settings_store::Settings::new();
                let mut prefs = settings.open(&db_path(dir)).unwrap();
                prefs.remote_control = false;
                settings.put(prefs);
                let profile = SavedServer { id: "own".into(), url: "http://music.invalid".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
                (Arc::new(nori_core::queue::Session::new(settings)), profile, "own")
            };
            let s = Session::open(Open { http: Arc::new(Asked::default()), ..test_open(queue.clone(), dir, profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
            {
                let mut c = nori_core::db::open(&db_path(dir), &nori_core::settings::server_db_id(source)).unwrap();
                if case != Case::Empty {
                    nori_core::db::index(&mut c, &[], &[], &songs).unwrap();
                }
                if case == Case::Failing {
                    c.execute_batch("DROP TABLE mix_excluded").unwrap();
                }
            }
            let (part, parts) = std::sync::mpsc::channel();
            let (part, core) = (parking_lot::Mutex::new(part), s.core.clone());
            s.read_home(vec![nori_core::settings::HomeRow::TopSongs], true, shelves_first, move |p| {
                let drawn = !matches!(core.mix_page("discover".into()), MixLookup::NotDrawn);
                if case == Case::GoesOffline {
                    queue.settings.edit_by_name("offlineMode", "true").unwrap();
                }
                let _ = part.lock().send((p.unwrap(), drawn));
            });
            let (mut order, mut mixes, mut shelves) = (Vec::new(), Vec::new(), None);
            for (p, drawn) in home_parts(parts) {
                order.push((matches!(p, HomePart::Mixes(_)), drawn));
                match p {
                    HomePart::Mixes(m) => mixes.push(m),
                    HomePart::Shelves(h) => shelves = Some((h.rows, h.places)),
                }
            }
            s.close();
            (order, mixes, shelves)
        };
        for case in [Case::Profile, Case::Group, Case::Empty, Case::Failing] {
            let (together, first) = (read(case, false), read(case, true));
            let drawn = matches!(case, Case::Profile | Case::Group);
            assert_eq!(together.0[..2], [(true, drawn), (false, drawn)], "{case:?}");
            assert_eq!(first.0[..2], [(false, false), (true, drawn)], "{case:?}");
            let covered = first.1[0].iter().any(|t| t.id == "discover" && !t.covers.is_empty());
            assert_eq!(covered, drawn, "{case:?}: {:?}", first.1);
            assert_eq!(first.1[0].len(), 6, "{case:?}: a tile not drawn stays, loading");
            assert_eq!((together.1, together.2), (first.1, first.2), "{case:?}: the same tiles after one another, and the same shelves");
        }
        assert_eq!(read(Case::GoesOffline, true).0, [(false, false)], "offline mode's Home has no mixes to follow");
    }

    /// A group's member reads through its own door where the platform keeps one, and through the group's
    /// where it keeps none.
    #[test]
    fn a_groups_members_read_through_their_own_doors() {
        let dir = nori_testdir::TempDir::new("host-member-doors");
        let (queue, home) = saved_group(dir.path());
        let (group, door) = (Arc::new(Asked::default()), Arc::new(Asked::default()));
        let doors = door.clone();
        let member_net: MemberNet = Arc::new(move |id: &str| (id == "nd1").then(|| doors.clone() as Arc<dyn Transport>));
        let s = Session::open(Open { http: group.clone(), member_net, ..test_open(queue, dir.path(), home, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        for member in ["nd1", "nd2"] {
            let _ = block_on(s.client.in_source(&Some(member.into())).unwrap().read_now(Read::GenreList));
        }
        let genres = |at: &str| format!("http://{at}/rest/getGenres");
        assert_eq!((door.of(&genres("own")), group.of(&genres("own"))), (1, 0), "nd1's through its door");
        assert_eq!((door.of(&genres("other")), group.of(&genres("other"))), (0, 1), "nd2's through the group's");
        s.close();
    }

    #[test]
    fn the_previous_queue_is_offered_only_while_switched_on() {
        let dir = nori_testdir::TempDir::new("host-queue-offer");
        let (queue, profile) = saved_group(dir.path());
        let open = Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, Box::new(test_card::Card::new())) };
        let s = Session::open_on(open, nori_engine::testing::Virtual::default()).unwrap();
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        let replace = || s.play_kept(vec![song("a"), song("b")], 0, false, Some(PageOrigin::new(nori_core::OriginKind::Album, "album")), true);
        replace();
        s.enqueue(vec![song("c")], false);
        replace();
        let shown = s.queue_shown(None);
        assert_eq!(shown.previous.as_ref().map(|p| p.songs), Some(3));

        // Disabling restore invalidates the dismissal undo without consuming the song removal.
        s.remove(1);
        s.dismiss_previous(shown.previous.unwrap().id, false);
        s.setting("offerPreviousQueue", "false").unwrap();
        s.undo();
        assert_eq!(queue.snapshot().1, [ItemKey::own("a"), ItemKey::own("b")]);
        assert!(s.queue_shown(None).previous.is_none());

        s.setting("offerPreviousQueue", "true").unwrap();
        s.enqueue(vec![song("c")], false);
        replace();
        let shown = s.queue_shown(None);
        assert!(shown.previous.is_some());
        s.setting("offerPreviousQueue", "false").unwrap();
        assert!(s.queue_stale(Some(&shown)), "clients refresh an active offer");
        assert!(s.queue_shown(None).previous.is_none());
        s.enqueue(vec![song("c")], false);
        s.replace(vec![song("a")], 0, 0, false, None, false, 0, None);
        assert!(s.queue_shown(None).previous.is_none(), "a handoff also respects the switch");
        s.close();
    }

    /// A profile opens on its own saved queue or none, not on the one the profile open before left (a
    /// jam's host's songs, once the guest left).
    #[test]
    fn a_profile_opens_without_the_last_ones_queue() {
        let dir = nori_testdir::TempDir::new("host-queue");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        queue.register(vec![Song { id: "host-song".into(), duration: 100, ..Default::default() }]);
        queue.set(vec![ItemKey::own("host-song")], Some(0), false, None);
        let profile = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) })
        .unwrap();
        assert!(queue.playlist(|p| p.ids().is_empty()), "the host's songs are gone");
        s.close();
    }

    /// A guest profile still saved from a run before goes with its rows once another profile opens.
    #[test]
    fn a_guest_profile_left_saved_goes_when_another_opens() {
        let dir = nori_testdir::TempDir::new("host-guest-left-saved");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let guest = SavedServer { id: "guest".into(), url: "http://friend".into(), api_key: nori_remote::guest_key("k"), ..Default::default() };
        let own = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        prefs.servers = vec![own.clone(), guest.clone()];
        prefs.active_server_id = "own".into();
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let open = |p: &SavedServer| Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), p.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let saved = || settings.current().unwrap().servers.into_iter().map(|s| s.id).collect::<Vec<_>>();

        let s = open(&guest);
        s.core.search_remember("song".into()).unwrap();
        s.close();
        assert_eq!(saved(), ["own", "guest"], "the guest open stays");
        let s = open(&own);
        s.close();
        assert_eq!(saved(), ["own"]);
        let s = open(&guest);
        assert!(s.core.search_history().unwrap().is_empty());
        s.close();
    }

    /// A guest profile left takes its rows with it; one opened again keeps them.
    #[test]
    fn a_guest_profiles_rows_go_once_it_is_left() {
        let dir = nori_testdir::TempDir::new("host-guest-rows");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        let guest = SavedServer { id: "guest".into(), url: "http://friend".into(), api_key: nori_remote::guest_key("k"), ..Default::default() };
        let own = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let open = || Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), guest.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();

        let s = open();
        s.core.search_remember("song".into()).unwrap();
        s.close_for(Some(&guest));
        let s = open();
        assert_eq!(s.core.search_history().unwrap(), ["song"]);
        s.close_for(Some(&own));
        let s = open();
        assert!(s.core.search_history().unwrap().is_empty());
        s.close();
    }

    /// The repeat button goes off, all, one, off, as every client shows it.
    #[test]
    fn repeat_cycles_off_all_one() {
        let dir = nori_testdir::TempDir::new("host-repeat");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        let profile = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let modes: Vec<u8> = (0..3).map(|_| {
            s.cycle_repeat();
            queue.playlist(|p| p.repeat())
        }).collect();
        assert_eq!(modes, [nori_core::rules::REPEAT_ALL, nori_core::rules::REPEAT_ONE, nori_core::rules::REPEAT_OFF]);
        s.close();
    }

    #[test]
    fn a_pending_play_supersedes_an_older_request_before_either_loads() {
        let dir = nori_testdir::TempDir::new("host-pending-play");
        let (queue, profile) = saved_group(dir.path());
        let output = Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0));
        let s = Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, output) }).unwrap();
        let playlist = s.core.mixed_playlist_create("P".into(), vec![Song { id: "a".into(), source: Some("nd1".into()), ..Default::default() }]).unwrap();
        let what = Fetch::Playlist(playlist.id, crate::PlaylistAt::Device);
        let older = s.pending_play();
        let newer = s.pending_play();
        assert_eq!(block_on(older.fetch(what.clone(), false)).unwrap(), 1);
        assert!(queue.snapshot().1.is_empty());
        assert_eq!(block_on(newer.fetch(what.clone(), false)).unwrap(), 1);
        assert_eq!(queue.origin(), Some(what.origin()));
        assert_eq!(queue.snapshot().1, [ItemKey { id: "a".into(), source: Some("nd1".into()) }]);
        s.close();
    }

    /// A search's results are no album: the song picked from them plays alone, tapped or already playing.
    #[test]
    fn a_search_song_plays_alone() {
        let dir = nori_testdir::TempDir::new("host-search-play");
        let queue = Arc::new(nori_core::queue::Session::new(nori_core::settings_store::Settings::new()));
        let profile = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let found: Vec<Song> = ["a", "b", "c"].map(|id| Song { id: id.into(), ..Default::default() }).into();
        let search = || Some(PageOrigin::new(nori_core::OriginKind::Search, "dogs"));
        let ids = || queue.playlist(|p| (p.ids().to_vec(), p.current()));
        s.play(found.clone(), 1, false, search());
        assert_eq!(ids(), (vec![nori_core::ItemKey::own("b")], Some(0)));
        s.keep_playing(found, 2, search());
        assert_eq!(ids(), (vec![nori_core::ItemKey::own("c")], Some(0)));
        // On a regular page only the picked occurrence of a provider song may enter the queue.
        let page = ["ext-x", "a", "ext-x", "a", "ext-y"].map(|id| Song { id: id.into(), ..Default::default() });
        s.play(page.into(), 2, false, None);
        assert_eq!(ids(), (["a", "ext-x", "a"].map(nori_core::ItemKey::own).into(), Some(1)));
        s.close();
    }

    /// Typing pauses ask the server but keep nothing; a query sent, or one whose result is used, becomes a
    /// recent search.
    #[test]
    fn a_search_is_kept_once_it_is_used() {
        let dir = nori_testdir::TempDir::new("host-search-kept");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "own".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), ..Default::default() };
        let s = Session::open(test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))).unwrap();
        for typed in ["do", "dogs"] {
            s.search_typed(typed);
            s.search_server(typed.into());
        }
        assert!(s.core.search_history().unwrap().is_empty());
        s.search_used();
        assert_eq!(s.core.search_history().unwrap(), ["dogs"]);
        s.close();
    }

    /// A clear keeps the song playing and takes the rest; its undo, the client's or the terminal's, puts
    /// them back in place once.
    #[test]
    fn a_clear_is_undone_in_place() {
        let dir = nori_testdir::TempDir::new("host-clear");
        // Its clock stands still: the undo is offered however slow the machine.
        let queue = Arc::new(nori_core::queue::Session::with_clock(nori_core::settings_store::Settings::new(), || 1_700_000_000_000));
        let profile = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let s = Session::open(Open { offline: true, ..test_open(queue.clone(), dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let songs: Vec<Song> = ["a", "b", "c", "d"].map(|id| Song { id: id.into(), ..Default::default() }).into();
        s.play(songs, 1, false, None);
        let ids = || queue.playlist(|p| (p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>(), p.current()));
        for undo in [Handle::put_back_cleared as fn(&Handle), Handle::undo] {
            s.clear_upcoming();
            assert_eq!(ids(), (vec!["a".to_string(), "b".into()], Some(1)));
            undo(&s);
            assert_eq!(ids(), (vec!["a".to_string(), "b".into(), "c".into(), "d".into()], Some(1)));
            undo(&s);
            assert_eq!(queue.playlist(|p| p.len()), 4, "once");
        }
        s.close();
    }

    /// Every provider obeys the shared remote switch when opening a session.
    #[test]
    fn profile_remote_follows_the_switch() {
        let dir = nori_testdir::TempDir::new("host-remote-switch");
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&db_path(dir.path())).unwrap();
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let kinds = nori_core::providers::Kinds::builtin();
        for kind in kinds.providers().into_iter().map(|p| p.kind) {
            for on in [false, true] {
                let mut prefs = settings.current().unwrap();
                prefs.remote_control = on;
                settings.put(prefs);
                let profile = SavedServer { id: "own".into(), kind: kind.clone(), url: "http://127.0.0.1:9".into(), user: "ann".into(), ..Default::default() };
                let s = Session::open(test_open(queue.clone(), dir.path(), profile.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))).unwrap();
                assert_eq!(s.rules(), kinds.rules_of(profile, false));
                assert_eq!(s.remote().is_some(), on && s.rules().remote);
                s.close();
            }
        }
    }

    /// A plugin turning remote control off drops the remote while the switch stays on; every plugin off
    /// or the override gone, it is made again.
    #[test]
    fn a_plugins_override_of_remote_control_is_followed() {
        let dir = nori_testdir::TempDir::new("host-remote-override");
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&db_path(dir.path())).unwrap();
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let profile = SavedServer { id: "own".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), ..Default::default() };
        let s = Session::open(test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))).unwrap();
        assert!(s.remote().is_some());
        s.lay_overrides(vec![("remoteControl".into(), "false".into())]);
        assert!(s.remote().is_none());
        assert_eq!(settings.with_prefs(|p| p.remote_control), Some(true), "the switch stays as set");
        s.setting("pluginsOff", "true");
        assert!(s.remote().is_some(), "every plugin off");
        s.setting("pluginsOff", "false");
        assert!(s.remote().is_none());
        s.lay_overrides(Vec::new());
        assert!(s.remote().is_some());
        s.close();
    }

    /// A profile's own setting (music folders) is kept in the settings store, survives a reopen, and
    /// updates the client's profile.
    #[test]
    fn music_folders_setting_is_kept() {
        let dir = nori_testdir::TempDir::new("host-music-folders");
        let db = db_path(dir.path());
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&db).unwrap();
        let profile = SavedServer { id: "own".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), ..Default::default() };
        settings.put(StoredPrefs { servers: vec![profile.clone()], active_server_id: "own".into(), ..settings.current().unwrap() });
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let s = Session::open(test_open(queue, dir.path(), profile, Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)))).unwrap();
        let ids = || settings.with_prefs(|p| p.active_server().map(|s| s.music_folder_ids.clone()).unwrap_or_default()).unwrap();
        assert!(ids().is_empty());
        assert!(s.setting("musicFolders", "2").is_some());
        assert_eq!(ids(), ["2"]);
        s.setting("musicFolders", "");
        assert!(ids().is_empty(), "all folders again");
        s.setting("musicFolders", "1,3");
        assert_eq!(ids(), ["1", "3"]);
        settings.writer.flush();
        let reopened = nori_core::settings_store::Settings::new();
        assert_eq!(reopened.open(&db).unwrap().active_server().unwrap().music_folder_ids, ["1", "3"]);
        s.close();
    }

    /// A queue the last run ended while opening is set aside: the next run starts with none, and none is
    /// saved for the run after. In a process of its own: the marks are the whole process's.
    #[test]
    fn a_queue_that_crashed_the_last_run_is_set_aside() {
        const DATA: &str = "NORI_CRASHED_QUEUE";
        let Some(data) = std::env::var_os(DATA) else {
            let dir = nori_testdir::TempDir::new("host-crashed-queue");
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "session::tests::a_queue_that_crashed_the_last_run_is_set_aside", "--nocapture"])
                .env(DATA, dir.path())
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
            return;
        };
        let dir = std::path::Path::new(&data);
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir)).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let profile = SavedServer { id: "own".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let open = || Session::open(Open { offline: true, ..test_open(queue.clone(), dir, profile.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let s = open();
        let song = |id: &str| Song { id: id.into(), title: id.into(), duration: 100, ..Default::default() };
        s.play(vec![song("a"), song("b")], 1, false, None);
        s.keep(QueueMoment::Closing);
        s.close();
        std::fs::write(dir.join("recovery"), "version 1\nskip \nrunning restore-queue\n").unwrap();
        nori_core::recovery::start(dir, "1");
        let s = open();
        assert_eq!(s.core.session.playlist(|p| p.current()), None);
        assert!(s.core.load_queue().unwrap().songs.is_empty());
        s.close();
    }

    #[test]
    fn a_restored_queue_announces_now_playing_once_on_play() {
        restored_playback(false);
    }

    #[test]
    fn playback_reports_follow_pauses_and_seeks() {
        restored_playback(true);
    }

    fn restored_playback(playback_reports: bool) {
        use nori_engine::testing::{Stepper, Virtual};
        use std::time::Duration;

        let dir = nori_testdir::TempDir::new("host-restore-scrobble");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        prefs.auto_fill = None;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let song = Song { id: "a".into(), duration: 10, suffix: "wav".into(), ..Default::default() };
        let profile = SavedServer { id: "own".into(), url: "http://music.invalid".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let core = Core::new(db_path(dir.path()), profile.id.clone(), queue.clone()).unwrap();
        core.configure_profile(profile.clone()).unwrap();
        core.save_queue(nori_core::PlayQueue { songs: vec![song.clone()], position_ms: 500, ..Default::default() }).unwrap();
        drop(core);

        let tasks = Arc::new(nori_tasks::Native::simulated("host-scrobble", 0).unwrap());
        let (card, clock) = (test_card::Card::new(), Virtual::default());
        let http = Arc::new(Asked { playback_reports, slow_song: Some(clock.clone()), ..Default::default() });
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let open = Open { http: http.clone(), tasks: tasks.clone(), ..test_open(queue, dir.path(), profile, Box::new(card.clone())) };
        let s = Session::open_on(open, clock).unwrap();
        time.clock.settle();
        tasks.settle();
        let requests = || http.of("http://music.invalid/rest/scrobble");
        assert_eq!(s.engine.status().position_ms, 500);
        assert_eq!(requests(), 0);

        // Cancel a start before the first bytes arrive, then try again while still waiting.
        let waiting = || {
            time.run(Duration::from_millis(500));
            tasks.settle();
            let st = s.engine.status();
            assert_eq!((st.state, st.buffering), (State::Playing, true));
            assert!(card.heard.lock().is_empty());
        };
        s.resume();
        waiting();
        s.engine.pause_now();
        time.run(Duration::from_millis(500));
        tasks.settle();
        assert_eq!(s.engine.status().state, State::Paused);
        assert!(card.heard.lock().is_empty());
        assert_eq!(requests(), 0, "an aborted start must not announce the song");
        assert!(s.core.session.hand_listen(7, &ItemKey::own("a"), monotonic_ms()).is_none());
        s.resume();
        waiting();
        assert_eq!(requests(), 0, "still buffering");
        time.run(Duration::from_secs(3));
        tasks.settle();
        assert!((card.last_second_hz() - 440.0).abs() < 5.0);
        if playback_reports {
            let reports = || http.urls.lock().iter().filter(|url| url.contains("/rest/reportPlayback?")).cloned().collect::<Vec<_>>();
            assert_eq!(reports().len(), 1);
            s.engine.pause_now();
            time.run(Duration::from_millis(500));
            tasks.pass(Duration::from_millis(150));
            let paused = s.engine.status().position_ms;
            assert!(reports().last().unwrap().contains("state=paused"));
            assert!(reports().last().unwrap().contains(&format!("positionMs={paused}&")));
            let before = reports().len();
            for ms in (1600..=6500).step_by(100) {
                s.seek(ms);
                time.run(Duration::from_millis(30));
                tasks.pass(Duration::from_millis(30));
            }
            assert_eq!(reports().len(), before);
            tasks.pass(Duration::from_millis(150));
            assert_eq!(reports().len(), before + 1);
            let last = reports().pop().unwrap();
            assert!(last.contains("state=paused") && last.contains("positionMs=6500&"), "{last}");
            s.resume();
            time.run(Duration::from_secs(1));
            tasks.pass(Duration::from_millis(150));
            assert!(reports().last().unwrap().contains("state=playing"));
            // A brief pause to scrub and resume only needs the final playing position.
            s.engine.pause_now();
            time.run(Duration::from_millis(100));
            tasks.pass(Duration::from_millis(40));
            s.seek(2000);
            time.run(Duration::from_millis(50));
            tasks.pass(Duration::from_millis(40));
            s.resume();
            time.run(Duration::from_secs(1));
            tasks.settle();
            tasks.pass(Duration::from_millis(150));
            let last = reports().pop().unwrap();
            // The output may already have presented its first buffer after the seek.
            let landed: i64 = last.split_once("positionMs=").unwrap().1.split('&').next().unwrap().parse().unwrap();
            assert!(last.contains("state=playing") && (2000..=3000).contains(&landed), "{last}");
            assert!(time.until(Duration::from_secs(12), || s.engine.status().state == State::Ended));
            tasks.pass(Duration::from_millis(150));
            assert_eq!(reports().len(), 6, "{:?}", reports());
            assert!(reports().last().unwrap().contains("state=stopped"));
            assert!(reports().iter().all(|url| url.contains("mediaId=a&") && url.contains("ignoreScrobble=true")));
            assert_eq!(requests(), 0);
            s.close();
            return;
        }
        assert_eq!(requests(), 1);
        let announcements = || http.urls.lock().iter().filter(|url| url.ends_with("&id=a&submission=false")).count();
        assert_eq!(announcements(), 1);

        // The last entry plays again without a song change.
        assert!(time.until(Duration::from_secs(12), || s.engine.status().state == State::Ended));
        tasks.settle();
        card.heard.lock().clear();
        s.resume();
        assert!(time.until(Duration::from_secs(5), || card.secs() >= 1.0));
        tasks.settle();
        assert!((card.last_second_hz() - 440.0).abs() < 5.0);
        assert_eq!(announcements(), 2);

        // Removing the playing entry starts the next listen at the same index and song ID.
        s.enqueue(vec![song], true);
        time.clock.settle();
        s.remove(0);
        assert!(time.until(Duration::from_secs(5), || card.secs() >= 3.0));
        tasks.settle();
        assert!((card.last_second_hz() - 440.0).abs() < 5.0);
        assert_eq!(announcements(), 3);
        s.close();
    }

    /// A queue restored from the session before shows each song sealed as the server lists it now, not
    /// as it was when queued, whether or not Home reads the favourites: the client is told to read its
    /// seals again.
    #[test]
    fn a_restored_queue_is_sealed_as_the_server_lists_it_now() {
        let dir = nori_testdir::TempDir::new("host-restored-seals");
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        prefs.remote_control = false;
        settings.put(prefs);
        let queue = Arc::new(nori_core::queue::Session::new(settings));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = SavedServer { id: "own".into(), url: format!("http://{}", listener.local_addr().unwrap()), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let open = |offline: bool, out: Out| Session::open(Open { offline, out, ..test_open(queue.clone(), dir.path(), profile.clone(), Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0))) }).unwrap();
        let s = open(true, Arc::new(|_| {}));
        let song = |id: &str, starred: bool| Song { id: id.into(), title: id.into(), duration: 100, starred, ..Default::default() };
        s.play(vec![song("a", true), song("b", false)], 0, false, None);
        s.keep(QueueMoment::Closing);
        s.close();
        std::thread::spawn(move || {
            let body = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","starred2":{"song":[{"id":"b","title":"b"}]}}}"#;
            for mut c in listener.incoming().flatten() {
                let mut got = Vec::new();
                let mut buf = [0u8; 1024];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n @ 1..) = c.read(&mut buf) else { break };
                    got.extend_from_slice(&buf[..n]);
                }
                let _ = std::io::Write::write_all(&mut c, format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let (said, starred) = std::sync::mpsc::channel();
        let said = parking_lot::Mutex::new(said);
        let s = open(false, Arc::new(move |e| {
            if matches!(e, Said::Starred) {
                let _ = said.lock().send(());
            }
        }));
        starred.recv_timeout(nori_testdir::STUCK).expect("told to read the seals again");
        let seal = |id: &str| s.starred(&s.core.session.song(&ItemKey::own(id)).unwrap(), None);
        assert_eq!((seal("a"), seal("b")), (false, true));
        s.close();
    }

    /// A song's request the server never answers is dropped with its song: the connection closes. The
    /// request has no wait of its own and the loader's stall is longer than the test waits, so only
    /// letting go can end it.
    #[test]
    fn a_song_let_go_hangs_up_its_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/song", listener.local_addr().unwrap());
        let (asked, closed) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            asked.0.send(()).unwrap();
            s.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
            let _ = closed.0.send(s.read(&mut buf).ok());
        });
        let audio = Arc::new(Audio::new(patient::Patient::new(), false));
        let mut waits = nori_engine::Waits::default();
        waits.stall_ms = 2 * nori_testdir::STUCK.as_millis() as u64;
        let loader = Loader::start_within(&Arc::default(), audio, url, [1_000, 4_000, 0, 0, 1 << 30], None, None, None, None, waits, Default::default(), false);
        asked.1.recv_timeout(nori_testdir::STUCK).expect("the request came");
        drop(loader);
        assert_eq!(closed.1.recv_timeout(nori_testdir::STUCK), Ok(Some(0)), "the client hung up");
    }
}

#[cfg(test)]
mod cover_colours {
    use super::*;

    /// `side` square, dark blue at the top to `foot` at the bottom, RGBA.
    fn sleeve(side: u32, foot: [u8; 3]) -> Arc<Image> {
        let pixels = (0..side * side)
            .flat_map(|i| {
                let t = (i / side) as f32 / (side - 1) as f32;
                let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
                [mix(20, foot[0]), mix(30, foot[1]), mix(120, foot[2]), 255]
            })
            .collect();
        Arc::new(Image { width: side, height: side, pixels })
    }

    fn worn(pictures: Vec<(Arc<Image>, Shown)>) -> Vec<(Shown, CoverColours)> {
        let (tx, rx) = std::sync::mpsc::channel();
        for (image, shown) in pictures {
            tx.send((Ok(image), shown)).unwrap();
        }
        drop(tx);
        let mut got = Vec::new();
        colours_in_order(rx, |r, c, shown| {
            assert!(r.is_ok());
            got.push((shown, *c.unwrap()));
        });
        got
    }

    #[test]
    fn the_cover_wears_its_stand_ins_colours_when_they_are_alike() {
        let (small, large) = (sleeve(40, [230, 120, 40]), sleeve(160, [230, 120, 40]));
        let got = worn(vec![(small, Shown::StandIn), (large.clone(), Shown::Own)]);
        assert_eq!(got[1].1, got[0].1, "the stand-in's, not a second change");
        assert_eq!(got.iter().map(|(s, _)| *s).collect::<Vec<_>>(), [Shown::StandIn, Shown::Own]);
        let other = worn(vec![(sleeve(40, [230, 120, 40]), Shown::StandIn), (sleeve(160, [240, 240, 240]), Shown::Own)]);
        assert_eq!(other[1].1, derive(&sleeve(160, [240, 240, 240])), "another picture: its own");
        assert_ne!(derive(&large), got[0].1, "the two sizes do differ");
    }
}
