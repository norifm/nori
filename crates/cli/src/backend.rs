//! The session behind the screen (nori-host's), its reports worded as [`Msg`]s, and the screens' reads.

use crate::i18n_gen::tr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

use nori_core::cache_policy::{Page, Read};
use nori_core::lyrics_follow::LyricsNow;
use nori_core::search::SearchView;
use nori_core::settings::SavedServer;
use nori_core::transport::NetError;
use nori_core::{AlbumDetail, ArtistDetail, PlaylistDetail, Song};
use nori_covers::memory::Image;
pub use nori_host::desktop::Root;
use nori_core::home::HomePlace;
use nori_host::pages::{HomePart, PageAsk, PageFailed, PageGot, ShelfItems};
pub use nori_host::pages::ALBUM_PAGE;
pub use nori_host::session::{Audio, Chore};
use nori_host::session::{Note, Said, UpdateFound};
pub use nori_host::Fetch;
use nori_look::cover::CoverColours;
use nori_output_cpal::CpalOutput;
use ratatui::crossterm::event::{KeyEvent, MouseEvent};

use crate::settings_view::{Facts, Storage};
use crate::text::net_error;

pub use nori_core::transport::block_on;

/// Everything that wakes the event loop.
pub enum Msg {
    /// The terminal is gone: nori closes.
    #[cfg(unix)]
    HungUp,
    /// Sync changed the saved profiles, which the settings now keep.
    ProfilesSynced(nori_core::sync::ProfilesSynced),
    /// Where sync stands, the pairing or the group's devices changed.
    SyncChanged,
    /// Something happened in the group, to word.
    SyncEvent(nori_core::sync::SyncEvent),
    /// The plugins synced profiles need were installed, or tried.
    NeededInstalled,
    /// This computer is to be asked, once after the update that made devices pair, to pair.
    Moved,
    /// A sign-in was to another account than the one profile sync holds, `name`d when known: it was
    /// signed out again.
    OtherAccount(Option<String>),
    Key(KeyEvent),
    /// A mouse event and when the input thread read it: when the user clicked, as near as it can tell.
    Mouse(MouseEvent, Instant),
    Paste(String),
    Resize,
    /// Terminal (or tmux pane) focus gained or lost.
    Focus(bool),
    Engine(nori_engine::Event),
    Data(Req, Result<Data, String>),
    /// A decoded cover by key, with derived colours when asked for.
    Cover { art: String, image: Arc<Image>, colours: Option<Box<CoverColours>> },
    /// What the lyrics panel shows changed.
    Lyrics(LyricsNow),
    Search(SearchView),
    /// A status bar message.
    Note { text: String, error: bool },
    Curve { text: String, arrival: u64 },
    /// What a link named, read for import `.0`.
    ImportRead(u32, Result<nori_core::m3u::LinkRead, String>),
    /// The songs found for the page of import `.0` from `.1` on.
    ImportMatched(u32, u32, Result<nori_core::m3u::LinkMatches, String>),
    /// Whether an import was made a playlist, or its songs added to one.
    ImportMade(u32, bool),
    /// The lists of a picked file.
    ImportFile(Result<Vec<nori_core::m3u::ImportList>, String>),
    /// What may stand in for row `.1` of import `.0`.
    StandIns(u32, usize, Result<Vec<nori_core::Song>, String>),
    /// The offline index was filled (said in these words): every page read from it is read again.
    Indexed(String),
    /// A plugin's cast started, changed or ended (None).
    Cast(Option<nori_plugins::Cast>),
    PlaylistDeleted(Req),
    /// Read again what `Req` reads, where it is on screen.
    Reload(Req),
    /// The queue another device left on the server, to offer here.
    Offer(Option<nori_core::library::QueueOffer>),
    /// The login form's result: the profile to keep, or the error.
    LoggedIn(Result<SavedServer, String>),
    /// Result of the reachability check made when a session opens.
    Reachable(Result<(), String>),
    /// The network is back: what failed to load is read again.
    NetworkBack,
    /// Another device set the volume (0 to 1).
    Volume(f32),
    /// The playing device's own equalizer changed (`Said::OnboardEq`).
    OnboardEq(nori_core::onboard_eq::controller::OnboardView),
    /// Downloaded songs to offer an analysis (`Said::AnalysisOffer`).
    AnalysisOffer(nori_core::automix::AnalysisOffer),
    /// Downloading some songs asks first (`Said::DownloadAsk`).
    DownloadAsk(u64, nori_core::transfers::DownloadAsk),
    /// The share sheet's link, or None when none was made.
    Shared(Option<String>),
    /// Where a nori link given to the app leads.
    SharedAt(nori_core::share::SharedAt),
    /// What syncing the imported playlist did.
    Synced(nori_core::Playlist, Result<nori_core::imported::ImportUpdated, String>),
    /// Imported playlists synced by themselves.
    Imported,
    /// The core's star marks moved (a heart pressed here or on another device), or what its seals read did.
    Starred,
    /// The other devices, the one playing or the jam changed: read them again.
    Remote,
    /// What plugins override of the settings changed: the settings are read again.
    Overridden,
    /// The profile's rules came after it opened.
    Rules,
    /// Whether the jam asked for opened, or why not.
    Jam(Result<(), nori_core::remote::JamError>),
    /// Session id opened on its own thread ([`Session::open`]), or why it did not.
    Opened(u64),
    /// Someone's jam joined (what the guest profile signs in with), or why not.
    Joined(Result<nori_core::remote::JamPass, String>),
    /// This guest left its jam, or the jam ended: what to say.
    Left(String),
    /// How signing the account in went.
    SignedIn(nori_core::providers::SignInResult),
    /// The account signed out, off the UI thread: a plugin answers behind its other calls.
    SignedOut,
    #[cfg(feature = "sign-in-window")]
    SignInWindowDone { id: u32, result: Result<Option<nori_core::providers::SignInResult>, crate::app::NoWindow> },
    /// The account acts as another of its identities now, or why not.
    IdentityChosen(Result<(), String>),
    /// A scrobbling account for saved profile `profile` signed in to, or why not.
    ScrobblerSignedIn { profile: String, account: Result<nori_core::settings::SavedScrobbler, nori_core::transport::NetError> },
    /// The token to allow on a scrobbling service's page for the account `form` describes, or why not.
    ScrobblerApproval {
        profile: String,
        form: Box<nori_core::scrobblers::ScrobblerForm>,
        approval: Result<nori_core::scrobblers::ScrobblerApproval, nori_core::transport::NetError>,
    },
    /// The code to show came, or expired: the runner's `code`th code sign-in ([`nori_core::providers::code::CodeSignIn`]).
    CodeStep { code: u32, event: nori_core::providers::flow::SignInEvent },
    /// A plugin installed (its id), or why not.
    Installed(Result<String, nori_plugins::Refusal>),
    /// A plugin picked on the welcome installed and on, or not.
    PickedInstalled { plugin: String, on: bool },
    /// A plugin to install, as its sheet shows it, or why it can't be.
    Preview(Result<nori_plugins::PluginPreview, nori_plugins::Refusal>),
    /// The plugins' lines in `song`'s info and under the player's output.
    Slots { song: String, info: Vec<nori_plugins::InfoGroup>, status: Vec<String> },
    /// Plugin `id`'s README.
    Readme { id: String, blocks: Vec<nori_plugins::ReadmeBlock> },
    /// What the plugin repos offer.
    Offers(nori_plugins::Offers),
    /// A repo added from what was typed, or why not.
    RepoAdded(nori_plugins::RepoAdd),
    /// Plugin updates found: installed, or waiting for the user.
    Updated(nori_plugins::Looked),
    /// What a plugin's page shows (its rows' lines, its assets), or the devices plugins control,
    /// changed: read them again.
    PluginsChanged,
    /// Provider plugin `plugin` asks for its sign-in page at `url`, for its account of profile `profile`.
    PluginSignIn { plugin: String, profile: String, url: String },
    DownloadLocationChecked(std::io::Result<(Option<String>, u64)>),
    DownloadLocationSet(std::io::Result<()>),
    /// A backup saved, or why not.
    BackedUp(Result<(), nori_host::desktop::BackupFailure>),
    /// What a backup restored, or why it couldn't.
    Restored(Result<Box<nori_core::backup::Restored>, nori_host::desktop::BackupFailure>),
    /// A payment started on Stripe's checkout page (its address, opened in the browser; None when nothing
    /// payable was chosen), or what to say of why not.
    SupportGiven(Result<Option<String>, String>),
    /// Stripe's page for the monthly payment's card and receipts (opened in the browser), or what to say of
    /// why not.
    SupportCard(Result<String, String>),
    /// The monthly payment stopped (the months it paid for) or was kept going (None), which the settings
    /// keep; or what to say of why not.
    SupportMonthly(Result<Option<u32>, String>),
    /// The support service told what this app has paid, which the settings keep.
    SupportRefreshed,
    /// A message from the session with this id; dropped once another session is open.
    From(u64, Box<Msg>),
}

impl Msg {
    /// A short description for the debug log, without lyrics, pixels or passwords.
    pub fn brief(&self) -> String {
        match self {
            #[cfg(unix)]
            Msg::HungUp => "the terminal is gone".into(),
            Msg::ProfilesSynced(s) => format!("profiles synced: {:?}, {} removed", s.active, s.removed.len()),
            Msg::SyncChanged => "sync changed".into(),
            Msg::SyncEvent(e) => format!("sync: {e:?}"),
            Msg::NeededInstalled => "needed plugins installed".into(),
            Msg::Moved => "moved notice".into(),
            Msg::OtherAccount(_) => "signed in to another account".into(),
            Msg::Key(k) => format!("key {:?} {:?} {:?}", k.code, k.modifiers, k.kind),
            Msg::Mouse(m, _) => format!("mouse {:?} at {},{}", m.kind, m.column, m.row),
            Msg::Paste(p) => format!("paste of {} bytes", p.len()),
            Msg::Resize => "resize".into(),
            Msg::Focus(on) => format!("focus {}", if *on { "gained" } else { "lost" }),
            Msg::Engine(e) => format!("engine {e:?}"),
            Msg::Data(req, r) => format!("data {req:?} {}", if r.is_ok() { "ok" } else { "failed" }),
            Msg::Cover { art, image, colours } => format!("cover {art} {}x{}{}", image.width, image.height, if colours.is_some() { " with colours" } else { "" }),
            Msg::Lyrics(now) => format!("lyrics for {:?}", now.song()),
            Msg::Search(v) => format!("search results for {:?}", v.query),
            Msg::Curve { text, .. } => format!("curve {text:?}"),
            Msg::Note { text, error } => format!("note {text:?} error={error}"),
            Msg::ImportRead(serial, r) => format!("import {serial} read: {}", r.is_ok()),
            Msg::ImportMatched(serial, from, r) => format!("import {serial} matched from {from}: {}", r.is_ok()),
            Msg::ImportMade(serial, made) => format!("import {serial} made: {made}"),
            Msg::ImportFile(r) => format!("import file read: {}", r.as_ref().map_or(0, Vec::len)),
            Msg::StandIns(serial, row, r) => format!("import {serial} stand-ins of {row}: {}", r.as_ref().map_or(0, Vec::len)),
            Msg::Indexed(text) => format!("indexed: {text}"),
            Msg::Cast(c) => format!("cast {c:?}"),
            Msg::Offer(o) => format!("queue offered: {}", o.is_some()),
            Msg::PlaylistDeleted(_) => "playlist deleted".into(),
            Msg::Reload(r) => format!("read {r:?} again"),
            Msg::LoggedIn(r) => format!("logged in: {}", r.is_ok()),
            Msg::Reachable(r) => format!("reachable: {}", r.is_ok()),
            Msg::NetworkBack => "network back".into(),
            Msg::Volume(v) => format!("volume {v}"),
            Msg::OnboardEq(v) => format!("onboard eq {:?} {:?}", v.read, v.save),
            Msg::AnalysisOffer(o) => format!("analysis offer {o:?}"),
            Msg::DownloadAsk(_, a) => format!("download ask {a:?}"),
            Msg::Shared(link) => format!("shared: {}", link.is_some()),
            Msg::SharedAt(at) => format!("a nori link leads {}", if matches!(at, nori_core::share::SharedAt::Here { .. }) { "here" } else { "elsewhere" }),
            Msg::Starred => "star marks".into(),
            Msg::Synced(..) => "playlist synced".into(),
            Msg::Imported => "imported playlists synced".into(),
            Msg::Remote => "remote".into(),
            Msg::SupportGiven(r) => format!("support given: {}", r.is_ok()),
            Msg::SupportCard(r) => format!("support card: {}", r.is_ok()),
            Msg::SupportMonthly(r) => format!("support monthly: {r:?}"),
            Msg::SupportRefreshed => "support refreshed".into(),
            Msg::Overridden => "overrides".into(),
            Msg::Rules => "rules".into(),
            Msg::Jam(r) => format!("jam opened: {}", r.is_ok()),
            Msg::Opened(id) => format!("session {id} opened"),
            Msg::Joined(r) => format!("jam joined: {}", r.is_ok()),
            Msg::Left(said) => format!("jam left: {said}"),
            #[cfg(feature = "sign-in-window")]
            Msg::SignInWindowDone { .. } => "sign-in window closed".into(),
            Msg::SignedOut => "signed out".into(),
            Msg::SignedIn(r) => format!("signed in: {}", matches!(r, nori_core::providers::SignInResult::SignedIn { .. })),
            Msg::IdentityChosen(r) => format!("identity chosen: {}", r.is_ok()),
            Msg::ScrobblerSignedIn { account, .. } => format!("scrobbler signed in: {}", account.is_ok()),
            Msg::ScrobblerApproval { approval, .. } => format!("scrobbler approval: {}", approval.is_ok()),
            Msg::CodeStep { code, event } => format!("code sign-in {code}: {}", if matches!(event, nori_core::providers::flow::SignInEvent::CodeExpired) { "expired" } else { "shown" }),
            Msg::Installed(r) => format!("plugin installed: {r:?}"),
            Msg::PickedInstalled { plugin, on } => format!("plugin picked: {plugin} on: {on}"),
            Msg::Preview(r) => format!("plugin preview: {:?}", r.as_ref().map(|p| &p.card.id)),
            Msg::Slots { song, info, status } => format!("plugins on {song}: {} info groups, {} status lines", info.len(), status.len()),
            Msg::Updated(u) => format!("{} plugins updated, {} waiting", u.updated.len(), u.waiting.len()),
            Msg::PluginsChanged => "plugins changed".into(),
            Msg::PluginSignIn { plugin, .. } => format!("plugin {plugin} asks to sign in"),
            Msg::DownloadLocationChecked(r) => format!("download location checked: {r:?}"),
            Msg::DownloadLocationSet(r) => format!("download location set: {r:?}"),
            Msg::BackedUp(r) => format!("backed up: {r:?}"),
            Msg::Restored(r) => format!("restored: {:?}", r.as_ref().map(|r| &r.plugins)),
            Msg::Readme { id, blocks } => format!("{id}'s readme, {} blocks", blocks.len()),
            Msg::Offers(o) => format!("{} plugins offered, {} repos unread", o.offers.len(), o.failed.len()),
            Msg::RepoAdded(r) => format!("repo added: {r:?}"),
            Msg::From(id, m) => format!("session {id}: {}", m.brief()),
        }
    }
}

/// A screen's data request.
#[derive(Debug, Clone, PartialEq)]
pub enum Req {
    Home,
    FilteredHome(nori_core::home::HomeFilter),
    /// The albums in a `browse::album_sorts` order, `favorites` only the starred, narrowed by `filter`.
    Albums { order: nori_core::browse::AlbumOrder, favorites: bool, filter: nori_core::browse::LibraryFilter, offset: u32 },
    Artists,
    Playlists,
    /// The Library's All page: a shelf per section in `sort`'s order, a shuffle by `seed`.
    Library { sort: nori_core::browse::LibrarySort, reversed: bool, seed: u64 },
    /// The songs in a `browse::song_sorts` order, `starred` only the favorites, narrowed by `filter`.
    Songs { sort: String, starred: bool, filter: nori_core::browse::LibraryFilter, offset: u32 },
    /// Metadata filter values available in the offline index for Albums (`albums`) or Songs (`!albums`).
    LibraryFacets { albums: bool },
    /// One of the reads above (Albums, Artists, Songs, LibraryFacets) for a genre's or a decade's page, with
    /// its genre or years (`browse::genre_scope`, `decade_scope`) locked in: the Library's lists locked to it.
    Scoped(nori_core::browse::LibraryFilter, Box<Req>),
    /// This device's listening history from where a page left off.
    History(Option<nori_core::browse::HistoryAfter>),
    /// The listening stats of `source`'s plays in `period`; `sync` asks the server account's new plays first.
    Stats { period: nori_core::browse::StatsPeriod, source: nori_core::browse::StatsSource, sync: bool },
    /// The genres with songs, and a genre's songs by its name.
    Genres,
    Genre(String),
    /// What an empty search offers to browse: the recent searches, the biggest genres and the decades.
    Browse,
    /// A decade's songs, by its first year.
    Decade(u32),
    /// Top-level music folders, and one folder's subfolders and songs by id and source.
    Folders,
    Folder(String, Option<String>),
    /// The radio stations.
    Stations,
    /// What the downloads weigh.
    DownloadsSize,
    /// An album or artist by id, in its source (None: the profile's own).
    Album(String, Option<String>),
    DownloadedAlbum(String, Option<String>),
    DownloadedArtist { id: String, name: String, source: Option<String> },
    DownloadedPlaylist { id: String, source: Option<String>, mixed: bool },
    Artist(String, Option<String>),
    /// An artist page's about part, read after its page.
    ArtistAbout(String, Option<String>),
    /// A playlist by id, where it is kept.
    Playlist(String, nori_core::sources::PlaylistAt),
    Mix(String),
    /// A Home row in full, a page from `offset`.
    Row { row: nori_core::settings::HomeRow, offset: u32 },
    Favorites,
    Downloads,
    /// The downloads screen's queue sections, for the refresh while downloads run, read when `finished`
    /// songs were done (the whole page once more are).
    DownloadProgress { finished: usize },
    /// What the downloads are doing, for the line along the bottom.
    Work,
    /// Whether the library's sync runs, and how far it is.
    Sync,
    Facts,
    Outputs,
    /// The playlists these songs may go into (the core's `playlist_choices`).
    PlaylistChoices(Vec<Song>),
    PlaylistAlbum(Fetch),
}

pub enum Data {
    /// Home's shelves in the order they show; None for one not read yet.
    HomeShelves(Vec<Option<crate::app::Shelf>>),
    HomeFilters(Vec<nori_core::home::HomeFilter>),
    /// For you's tiles.
    Mixes(Vec<nori_core::mixes::board::MixTile>),
    /// A page of a Home row in full, and whether it was the last.
    Row(Vec<crate::app::Item>, bool),
    Mix(Box<nori_core::mixes::board::MixSheet>),
    Albums(Vec<nori_core::Album>),
    Artists(Vec<nori_core::Artist>),
    /// The profile's playlists, its own apart from those other accounts share.
    Playlists(nori_core::browse::SplitPlaylists),
    Library(Vec<nori_core::overview::LibraryShelf>),
    Songs(Vec<Song>, bool),
    LibraryFacets(nori_core::browse::LibraryFacets),
    History(nori_core::browse::HistoryPage),
    /// The listening stats, and how the server account's plays stood when asked for.
    Stats(Box<nori_core::browse::StatsPage>, Option<nori_core::browse::ServerHistory>),
    Genres(Vec<nori_core::browse::GenreTile>),
    /// A genre's songs, and what its lists hold.
    Genre(Box<crate::app::ScopePage>),
    Browse(crate::app::SearchBrowse),
    /// A decade's songs, and what its lists hold.
    Decade(Box<crate::app::ScopePage>),
    Folders(Vec<nori_core::Artist>),
    Folder(Box<nori_core::Directory>),
    Stations(Vec<nori_core::RadioStation>),
    DownloadsSize(i64),
    /// The starred songs.
    Favorites(Vec<Song>),
    Album(Box<AlbumDetail>),
    Artist(Box<ArtistDetail>),
    ArtistAbout(Box<nori_core::pages::ArtistAbout>),
    /// A playlist's page, and whether the profile may change it.
    Playlist(Box<PlaylistDetail>, bool),
    Downloads(Box<Downloads>),
    DownloadProgress(Box<nori_core::transfers::DownloadSections>, Vec<Option<nori_core::transfers::DownloadFailure>>),
    /// None once the downloads are done.
    Work(Option<Box<nori_core::transfers::Progress>>),
    /// Whether the library's sync runs, and how far it is where it can say.
    Sync(bool, Option<nori_core::providers::local::SyncProgress>),
    Facts(Box<Facts>),
    Outputs(Vec<String>),
    PlaylistChoices(Vec<nori_core::menus::PlaylistChoice>),
}

/// The downloads screen's sections.
#[derive(Default)]
pub struct Downloads {
    pub mode: nori_core::settings_pages::LibraryDownload,
    pub automatic: bool,
    pub active: Vec<Song>,
    /// The first `saved` of `active` are downloaded, still worked on (`DownloadSections`).
    pub saved: u32,
    pub queued: Vec<Song>,
    /// How many more wait, and failed, than the lists hold (`DownloadSections`).
    pub queued_more: u32,
    pub failed: Vec<Song>,
    pub failed_more: u32,
    pub failures: Vec<Option<nori_core::transfers::DownloadFailure>>,
    pub stored: nori_core::library::DownloadedLibrary,
    /// Active kind filter on the Downloads page; None for All.
    pub kind: Option<nori_core::library::DownloadKind>,
    /// How many songs this session had finished when `stored` was read; more means read it again.
    pub finished: usize,
}


/// Logs `draft` in and keeps it, in use as `how` says (blocking): the core checks it with its provider
/// (a server is tried through its second address, then with legacy auth, which the profile then keeps).
pub fn check_login(root: &Root, draft: SavedServer, how: nori_core::settings::SignIn) -> Result<SavedServer, String> {
    root.log_in(draft, how).map_err(|e| match net_error(&e) {
        e if e.is_empty() => tr("the server did not answer").to_string(),
        e => e,
    })
}

/// The terminal client's own settings, stored in the core's `app_kv`.
pub mod own {
    #[cfg(test)]
    pub use nori_host::desktop::own::text;
    pub use nori_host::desktop::own::{flag, number, output};
    pub const MOUSE: &str = "tui.mouse";
    pub const IMAGES: &str = "tui.images";
    pub const PAINT: &str = "tui.paint";
    pub const VOLUME: &str = "tui.volume";
    /// Output device name opened at start; empty for the system default.
    pub const DEVICE: &str = "tui.device";
}

pub struct Open {
    pub root: Arc<Root>,
    pub profile: SavedServer,
    pub output: nori_host::desktop::Output,
    pub images: bool,
    pub offline: bool,
    /// The process's media controls, driven by this session while it is open.
    pub mpris: Option<Arc<nori_mpris::Mpris>>,
    /// The client's sync, whose group room reaches my devices.
    pub sync: Option<Arc<nori_core::sync::Syncing>>,
    /// This device's name, as my other devices and a jam list it.
    pub name: String,
    pub tx: Sender<Msg>,
}

/// One open server profile; its messages come tagged with its id.
pub struct Session {
    pub id: u64,
    host: nori_host::session::Session,
    tx: Sender<Msg>,
}

impl std::ops::Deref for Session {
    type Target = nori_host::session::Session;

    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

impl Session {
    /// A new session's id, for [`Session::open`].
    pub fn next_id() -> u64 {
        static IDS: AtomicU64 = AtomicU64::new(0);
        IDS.fetch_add(1, Ordering::Relaxed)
    }

    /// Opens session `id`; slow when the profile's data is repaired as it opens, so run off the terminal's
    /// thread.
    pub fn open(o: Open, id: u64) -> Result<Session, String> {
        let tx = o.tx.clone();
        let out = Arc::new(move |s: Said| {
            if let Some(m) = worded(s) {
                let _ = tx.send(Msg::From(id, Box::new(m)));
            }
        });
        let host = nori_host::desktop::open(nori_host::desktop::DesktopOpen {
            root: &o.root,
            profile: o.profile,
            output: o.output,
            volume: own::number(&o.root.app.settings, own::VOLUME, 1.0),
            covers: o.images.then(|| nori_covers::Config { kept_dir: Some(o.root.data().join("download-covers")), ..nori_covers::Config::new(o.root.data().join("covers")) }),
            offline: o.offline,
            mpris: o.mpris,
            device: nori_core::remote::RemoteMe { name: o.name, kind: nori_core::remote::wire::DeviceKind::Terminal },
            sync: o.sync,
            out,
        })?;
        Ok(Session { id, host, tx: o.tx })
    }

    /// Loads a screen's data in the background: the stored copy first, then the server's if different.
    pub fn load(&self, req: Req) {
        let (id, tx, asked) = (self.id, self.tx.clone(), req.clone());
        let send = move |r: Result<Data, String>| {
            let _ = tx.send(Msg::From(id, Box::new(Msg::Data(asked.clone(), r))));
        };
        let ask = match req.clone() {
            Req::Albums { order, favorites, filter, offset } => Some(PageAsk::Albums { order, offset, favorites, filter }),
            Req::Artists => Some(PageAsk::Artists),
            Req::Playlists => Some(PageAsk::Playlists),
            Req::Library { sort, reversed, seed } => Some(PageAsk::LibraryShelves { sort, reversed, seed }),
            Req::Album(id, source) => Some(PageAsk::Album(id, source)),
            Req::DownloadedAlbum(id, source) => Some(PageAsk::DownloadedAlbum(id, source)),
            Req::DownloadedArtist { id, name, source } => Some(PageAsk::DownloadedArtist { id, name, source }),
            Req::DownloadedPlaylist { id, source, mixed } => Some(PageAsk::DownloadedPlaylist { id, source, mixed }),
            Req::Artist(id, source) => Some(PageAsk::Artist(id, source)),
            Req::ArtistAbout(id, source) => Some(PageAsk::ArtistAbout(id, source)),
            Req::Playlist(id, at) => Some(PageAsk::Playlist(id, at)),
            Req::Mix(id) => Some(PageAsk::Mix(id)),
            Req::Favorites => Some(PageAsk::Favorites),
            // The index's songs in the order asked for (the server's own for a profile that keeps none).
            Req::Songs { sort, starred, filter, offset } => Some(PageAsk::Songs { sort, reversed: false, favorites: starred, offset, filter }),
            Req::LibraryFacets { albums } => Some(PageAsk::LibraryFacets { albums }),
            Req::Scoped(scope, req) => scoped_ask(scope, *req),
            Req::History(after) => Some(PageAsk::History(after)),
            Req::Stats { period, source, sync } => Some(PageAsk::Stats { period, source, sync }),
            Req::Downloads => Some(PageAsk::Downloads),
            Req::DownloadProgress { finished } => Some(PageAsk::DownloadProgress { finished }),
            Req::Genres => Some(PageAsk::Genres),
            Req::Genre(name) => Some(PageAsk::Genre(name)),
            Req::Decade(start) => Some(PageAsk::Decade(start)),
            Req::Folders => Some(PageAsk::Folders),
            Req::Stations => Some(PageAsk::Stations),
            Req::Folder(id, source) => Some(PageAsk::Folder(id, source)),
            Req::Row { .. } | Req::Home | Req::FilteredHome(_) | Req::Browse | Req::DownloadsSize | Req::Work | Req::Sync | Req::Facts | Req::Outputs | Req::PlaylistChoices(_) | Req::PlaylistAlbum(_) => None,
        };
        if let Some(ask) = ask {
            let (client, prefs) = (self.client.clone(), self.core.session.settings.current().unwrap_or_default());
            let core = self.core.clone();
            // Whether the profile may change a playlist, as that playlist's source's account.
            let editable = move |p: &nori_core::Playlist| {
                let user = nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), p.source.clone()).map(|s| s.user).unwrap_or_default();
                client.playlist_editable_in(p, &user)
            };
            return self.host.read_page(ask, move |r| send(r.map(|got| data_of(got, &editable, &core)).map_err(|e| page_failed(&e))));
        }
        match req {
            Req::Row { row, offset } => {
                use crate::app::Item;
                let page = nori_core::browse::home_row_page(row, offset);
                self.host.read_page(PageAsk::HomeRow { row, offset }, move |r| {
                    let last = |got: usize| !page.clone().is_some_and(|s| nori_core::browse::home_row_more(s, got as u32));
                    send(match r {
                        Ok(PageGot::Albums(v)) => Ok(Data::Row(v.iter().cloned().map(Item::Album).collect(), last(v.len()))),
                        Ok(PageGot::Playlists(v)) => Ok(Data::Row(v.into_iter().map(Item::Playlist).collect(), true)),
                        Ok(PageGot::Songs { songs, exhausted }) => Ok(Data::Row(Item::songs(songs).collect(), exhausted)),
                        Ok(_) | Err(PageFailed::Nothing) => Ok(Data::Row(Vec::new(), true)),
                        Err(e) => Err(page_failed(&e)),
                    })
                });
            }
            Req::Home | Req::FilteredHome(_) => {
                let rows = self.host.home_rows();
                let regular = matches!(req, Req::Home);
                let read_rows = rows.clone();
                // The library's shelves and the sources' own (their feeds), drawn in the order woven: a
                // feed shelf's songs first (a song plays the shelf's songs from it), then its albums,
                // playlists and artists, as the desktop's.
                let show = move |r: Result<HomePart, nori_core::transport::NetError>| {
                    use crate::app::Item;
                    let home = match r {
                        Ok(HomePart::Shelves(home)) => home,
                        Ok(HomePart::Mixes(tiles)) => return send(Ok(Data::Mixes(tiles))),
                        Err(e) => return send(Err(unreachable(&e))),
                    };
                    let shown = home.places.iter().map(|p| match *p {
                        HomePlace::Row { at } => rows.get(at as usize).zip(home.rows.get(at as usize).cloned().flatten()).map(|(&row, items)| {
                            let items = match items {
                                ShelfItems::Albums { v } => v.into_iter().map(Item::Album).collect(),
                                ShelfItems::Playlists { v } => v.into_iter().map(Item::Playlist).collect(),
                                ShelfItems::Songs { v } => Item::songs(v).collect::<Vec<_>>(),
                            };
                            crate::app::Shelf { row: Some(row), title: crate::text::home_row(row).to_string(), items }
                        }),
                        HomePlace::Feed { at } => home.feed.get(at as usize).map(|f| {
                            let songs = Item::songs(f.songs.clone());
                            let rest = f.albums.iter().cloned().map(Item::Album).chain(f.playlists.iter().cloned().map(Item::Playlist)).chain(f.artists.iter().cloned().map(Item::Artist));
                            crate::app::Shelf { row: None, title: f.title.clone(), items: songs.chain(rest).collect() }
                        }),
                    });
                    if regular {
                        send(Ok(Data::HomeFilters(home.filters)));
                    }
                    send(Ok(Data::HomeShelves(shown.collect())));
                };
                if let Req::FilteredHome(filter) = req {
                    self.host.read_filtered_home(filter, move |r| show(r.map(HomePart::Shelves)));
                } else {
                    // "For you" is lines above the shelves, which would move down as it came: both at once.
                    self.host.read_home(read_rows, true, false, show);
                }
            }
            Req::Browse => {
                let recent = self.core.search_history().unwrap_or_default();
                self.host.read_page(PageAsk::Browse, move |r| {
                    send(match r {
                        Ok(PageGot::Browse { genres, decades }) => Ok(Data::Browse(crate::app::SearchBrowse { recent: recent.clone(), genres, decades })),
                        Ok(_) => Ok(Data::Browse(crate::app::SearchBrowse { recent: recent.clone(), ..Default::default() })),
                        Err(e) => Err(page_failed(&e)),
                    })
                });
            }
            Req::PlaylistAlbum(album) => {
                let client = self.client.clone();
                nori_host::spawn("nori-read", move || send(block_on(album.songs(&client)).map(|songs| Data::Songs(songs, true)).map_err(|e| crate::text::playlist_load_failed(&e))));
            }
            Req::PlaylistChoices(songs) => {
                let client = self.client.clone();
                nori_host::spawn("nori-read", move || send(block_on(client.playlist_choices(songs)).map(Data::PlaylistChoices).map_err(|e| crate::text::playlist_load_failed(&e))));
            }
            Req::DownloadsSize => {
                let core = self.core.clone();
                nori_host::spawn("nori-read", move || send(core.downloaded_bytes().map(Data::DownloadsSize).map_err(|e| e.to_string())));
            }
            Req::Work => send(Ok(Data::Work(self.host.progress().map(Box::new)))),
            Req::Sync => send(Ok(Data::Sync(self.host.syncing(), self.host.sync_progress()))),
            Req::Outputs => nori_host::spawn("nori-outputs", move || send(Ok(Data::Outputs(CpalOutput::devices())))),
            Req::Facts => {
                let (core, client, store, db, offline) = (self.core.clone(), self.client.clone(), self.store.clone(), self.db.clone(), self.offline);
                let covers_bytes = self.covers.as_ref().map_or(0, |l| l.disk_bytes());
                nori_host::spawn("nori-read", move || {
                    // What this computer knows shows at once; the server's part once it answers.
                    let known = facts(&core, &client, store.as_deref(), &db, covers_bytes);
                    send(Ok(Data::Facts(Box::new(known.clone()))));
                    let (folders, identities) = if offline { Default::default() } else { asked_facts(&client) };
                    send(Ok(Data::Facts(Box::new(Facts { folders, identities, asked: true, ..known }))));
                });
            }
            _ => {}
        }
    }

    /// Requests cover `art` at `size` px with its colours; its smaller rendition, when kept, comes first.
    pub fn cover(&self, art: String, size: u32) -> Option<nori_covers::loader::Ticket> {
        let (tx, me) = (self.tx.clone(), self.id);
        self.host.cover(art.clone(), size, true, move |image, colours, _| {
            if let Ok(image) = image {
                let _ = tx.send(Msg::From(me, Box::new(Msg::Cover { art: art.clone(), image, colours })));
            }
        })
    }

    pub fn search_more(&self, kind: nori_core::search::SearchKind) {
        self.host.search_more(kind);
    }

    pub fn search_server(&self, query: String) {
        self.host.search_server(query, net_error);
    }

    /// Starts hosting a jam on the server's relay; [`Msg::Jam`] says whether it opened.
    pub fn jam_open(&self, peer: bool) {
        let Some(r) = self.remote() else { return };
        let (tx, me) = (self.tx.clone(), self.id);
        nori_host::spawn("nori-jam", move || {
            let opened = block_on(r.jam_open_with(peer, true, false)).map(drop);
            let _ = tx.send(Msg::From(me, Box::new(Msg::Jam(opened))));
        });
    }

    /// Leaves the jam this guest is in, at once ([`Msg::Left`]); the relay is told on the way.
    pub fn jam_leave(&self) {
        if let Some(r) = self.remote() {
            r.jam_leave();
        }
        let _ = self.tx.send(Msg::Left(crate::text::jam_left().into()));
    }
}

/// A session's report as the event loop takes it.
fn worded(s: Said) -> Option<Msg> {
    let note = |text: String, error: bool| Msg::Note { text, error };
    Some(match s {
        // Who waits in the jam is read with it.
        Said::Remote | Said::JamCalled(_) => Msg::Remote,
        Said::JamEnded { host } => Msg::Left(crate::text::jam_ended(host.as_deref())),
        Said::Starred => Msg::Starred,
        Said::Working => Msg::Reload(Req::Work),
        Said::Overridden => Msg::Overridden,
        Said::Imported => Msg::Imported,
        Said::Rules => Msg::Rules,
        Said::Syncing => Msg::Reload(Req::Sync),
        // The terminal draws no account pictures.
        Said::Pictured => return None,
        Said::NetworkBack => Msg::NetworkBack,
        Said::Volume(v) => Msg::Volume(v),
        Said::OnboardEq(view) => Msg::OnboardEq(view),
        Said::Curve { arrival, notice } => Msg::Curve { text: crate::text::curve_notice(&notice), arrival },
        Said::AnalysisOffer(o) => Msg::AnalysisOffer(o),
        Said::DownloadAsk(id, a) => Msg::DownloadAsk(id, a),
        // No computer says its network is metered.
        Said::DownloadMobile(..) => return None,
        Said::Update(found) => match found {
            UpdateFound::Newer { version, page } | UpdateFound::Installer(nori_core::update::AppUpdate { version, page, .. }) => note(tr("nori {version} is out: {page}").replace("{version}", &version).replace("{page}", &page), false),
            UpdateFound::Latest(latest) => note(crate::text::android_form(tr("You have the latest version (%1$s)"), &latest), false),
            UpdateFound::Failed(e) => note(crate::text::update_failed(&e), true),
        },
        Said::Engine(e) => Msg::Engine(e),
        Said::Lyrics(now) => Msg::Lyrics(now),
        Said::Search(v) => Msg::Search(v),
        Said::Reachable(r) => Msg::Reachable(r.map_err(|e| unreachable(&e))),
        Said::Note(n) => match n {
            Note::Queued { next, songs } => note(crate::text::queued(next, songs as u64), false),
            Note::Asked(song) => note(tr("Asked the host for “{song}”").replace("{song}", &song), false),
            Note::NothingToPlay => note(tr("Nothing to play").into(), false),
            Note::SongsFailed(e) => note(tr("Could not load the songs: {why}").replace("{why}", &net_error(&e)), true),
            Note::NothingToPutBack => note(tr("Nothing to put back").into(), false),
            Note::Downloading(n) => note(crate::text::downloading(n as u64), false),
            Note::DownloadFailed(e) => note(tr("Could not download: {why}").replace("{why}", &e.to_string()), true),
            Note::StarFailed(e) => note(tr("Could not change the favorite: {why}").replace("{why}", &net_error(&e)), true),
            Note::Indexing => note(tr("Filling the offline index…").into(), false),
            Note::Indexed(t) => Msg::Indexed(crate::text::indexed(&t)),
            Note::IndexStopped(e) => note(tr("The offline index stopped: {why}").replace("{why}", &net_error(&e)), true),
            Note::CurveFailed(e) => note(tr("Could not fetch the AutoEQ curve: {why}").replace("{why}", &net_error(&e)), true),
            Note::Done(chore) => note(
                match chore {
                    Chore::ClearDownloads => tr("Cleared the downloads"),
                    Chore::ClearStream => tr("Cleared the streamed music"),
                    Chore::ClearLyrics => tr("Cleared the lyrics found online"),
                    _ => tr("Cleared the covers"),
                }
                .into(),
                false,
            ),
        },
    })
}

/// A genre's or a decade's page's read of one of the Library's lists (`req`), locked to its `scope`: the
/// Library's albums and songs with it in their filter (`browse::scoped`), its artists, and what its items
/// carry to filter by.
pub(crate) fn scoped_ask(scope: nori_core::browse::LibraryFilter, req: Req) -> Option<PageAsk> {
    use nori_core::browse::scoped;
    Some(match req {
        Req::Albums { order, favorites, filter, offset } => PageAsk::Albums { order, offset, favorites, filter: scoped(scope, filter) },
        Req::Artists => PageAsk::ScopeArtists(scope),
        Req::Songs { sort, starred, filter, offset } => PageAsk::Songs { sort, reversed: false, favorites: starred, offset, filter: scoped(scope, filter) },
        Req::LibraryFacets { albums } => PageAsk::ScopeFacets { albums, scope },
        _ => return None,
    })
}

/// A page read's answer as a screen's data; a playlist says whether the profile may change it.
fn data_of(got: PageGot, editable: &dyn Fn(&nori_core::Playlist) -> bool, core: &nori_core::Core) -> Data {
    match got {
        PageGot::Albums(v) => Data::Albums(v),
        PageGot::Artists(v) => {
            let sort = nori_core::browse::artist_sort_saved(core.session.settings.current().unwrap_or_default().list_prefs);
            Data::Artists(core.artists_in_order(v, sort, false).unwrap_or_default())
        }
        PageGot::Playlists(v) => {
            let sort = nori_core::browse::playlist_sort_saved(core.session.settings.current().unwrap_or_default().list_prefs);
            Data::Playlists(core.split_playlists(core.playlists_in_order(v, sort, false).unwrap_or_default()))
        }
        PageGot::LibraryShelves(v) => Data::Library(v),
        PageGot::Favorites(s) => Data::Favorites(s.songs),
        PageGot::Songs { songs, exhausted } => Data::Songs(songs, exhausted),
        PageGot::LibraryFacets(f) => Data::LibraryFacets(f),
        PageGot::Album(d) => Data::Album(d),
        PageGot::Artist(d) => Data::Artist(d),
        PageGot::ArtistAbout(a) => Data::ArtistAbout(a),
        PageGot::Playlist(d) => {
            let editable = editable(&d.playlist);
            Data::Playlist(d, editable)
        }
        PageGot::Mix(m) => Data::Mix(m),
        PageGot::Genres(v) => Data::Genres(v),
        PageGot::Genre { songs, summary } => Data::Genre(Box::new(crate::app::ScopePage { songs, summary })),
        PageGot::Decade { songs, summary } => Data::Decade(Box::new(crate::app::ScopePage { songs, summary })),
        PageGot::Folders(v) => Data::Folders(v),
        PageGot::Folder(d) => Data::Folder(d),
        PageGot::Stations(v) => Data::Stations(v),
        // Asked for by `Req::Browse` alone, which reads the recent searches with them.
        PageGot::Browse { .. } | PageGot::Decades(_) => unreachable!("an empty search's browse is read whole by Req::Browse"),
        PageGot::History(page) => Data::History(page),
        PageGot::Stats { page, server } => Data::Stats(page, server),
        PageGot::Downloads(d) => {
            let nori_host::pages::Downloads { sections, stored } = *d;
            let failures = core.download_failures(sections.failed.iter().map(nori_core::Keyed::key).collect());
            Data::Downloads(Box::new(Downloads {
                mode: core.library_download_mode(),
                automatic: core.auto_download_library(),
                finished: sections.finished_count(),
                active: sections.active,
                saved: sections.saved,
                queued: sections.queued,
                queued_more: sections.queued_more,
                failed: sections.failed,
                failed_more: sections.failed_more,
                failures,
                stored,
                kind: None,
            }))
        }
        PageGot::DownloadProgress(s) => {
            let failures = core.download_failures(s.failed.iter().map(nori_core::Keyed::key).collect());
            Data::DownloadProgress(s, failures)
        }
    }
}

/// Why a page has nothing, in words.
fn page_failed(e: &PageFailed) -> String {
    match e {
        PageFailed::Nothing => tr("The server sent nothing for this page").into(),
        PageFailed::Net(e) => unreachable(e),
        PageFailed::NotDownloaded => tr("Album is no longer downloaded").into(),
        PageFailed::Stored(e) => e.to_string(),
        PageFailed::EmptyMix => tr("This mix has nothing in it yet").into(),
    }
}

/// An unreachable server in words.
fn unreachable(e: &NetError) -> String {
    match net_error(e) {
        e if e.is_empty() => tr("The server did not answer").into(),
        // Already a full sentence.
        e if e.ends_with(['.', '?']) => e,
        e => tr("The server did not answer: {why}").replace("{why}", &e),
    }
}

/// The settings' facts the server knows: its music folders and the account's identities.
fn asked_facts(client: &nori_core::client::Client) -> (Vec<nori_core::MusicFolder>, Vec<nori_core::providers::Identity>) {
    let folders = match block_on(client.read_now(Read::MusicFolders)) {
        Ok(Page::Folders { v }) => v,
        _ => Vec::new(),
    };
    (folders, block_on(client.identities()).unwrap_or_default())
}

/// Library, storage and device facts for the settings page.
fn facts(core: &nori_core::Core, client: &nori_core::client::Client, store: Option<&nori_engine::Store>, db: &PathBuf, cover_bytes: u64) -> Facts {
    let index = core.index_size().unwrap_or_default();
    // Every profile's: they share this computer's download folder.
    let listed = core.downloads_by_profile().unwrap_or_default();
    let all_download_songs = listed.iter().map(|p| p.files.len() as u32).sum();
    let download_profiles: Vec<(String, i64)> = listed.into_iter().map(|p| { let b = store.map_or(0, |s| s.download_bytes_of(&p.files)) as i64; (p.profile, b) }).collect();
    Facts {
        asked: false,
        has_downloads: core.has_downloads(),
        indexed: (index.songs, index.albums, index.artists),
        storage: Storage {
            stream: store.map_or(0, |s| s.cache_bytes()) as i64,
            covers: cover_bytes as i64,
            lyrics: core.lyrics_cache_bytes(),
            downloads: download_profiles.iter().map(|p| p.1).sum(),
            all_download_songs,
            download_profiles,
            database: std::fs::metadata(db).map(|m| m.len() as i64).unwrap_or(0),
        },
        folders: Vec::new(),
        devices: CpalOutput::devices(),
        unsent: client.unsent().map_or((0, 0), |u| (u.waiting, u.dropped)),
        rules: core.rules(),
        identities: Vec::new(),
        // The view's own, kept as the facts come (`SettingsView::set_facts`).
        expanded: Vec::new(),
        syncing: false,
        sync: None,
    }
}
