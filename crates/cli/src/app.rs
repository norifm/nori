//! UI state and input handling, free of I/O: [`Msg`]s in, [`Cmd`]s out for the runner, so it runs in
//! tests without a server, sound card or terminal. The window has tabs along the top, a page and a player
//! bar; the full player replaces the page with its song and a panel, and [`Focus`] says which has the keys.

use crate::i18n_gen::tr;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nori_core::pages::ArtistAbout;
use nori_core::browse::{AlbumOrder, AlbumSort, HistoryAfter, LibraryFacets, LibraryFilter, LibrarySection, LibrarySort, PlaylistSongOrder, ProfileRules, ScopeSummary, SongsView, SortedList};
use nori_core::paged::Paged;
use nori_core::library::QueueOffer;
use nori_core::offer::Offered;
use nori_core::providers::flow::{AddDo, AddEvent, AddFlow, SignInEvent, SignInFlow, SignInShown, SignInWhy, WelcomeDo, WelcomeEvent, WelcomeFlow, WelcomePage, WelcomeService, WelcomeSource};
use nori_core::providers::{AfterAdding, FirstStep, LibraryWait};
use nori_core::menus::{DownloadAct, PageAction, PageKind, SongDownload};
use nori_core::mixes::board::{MixSheet, MixTile};
use nori_core::model::HistoryEntry;
use nori_core::settings::HomeRow;
use nori_core::setup::{SetupAnswer, SetupStep};
use nori_core::client::Starrable;
use nori_core::playlist::PlaylistView;
use nori_core::remote::wire::Pending;
use nori_core::remote::{Controls, DevicePage, JamControls, JamStart, JamView, Listening, Reach, RemoteDevice};
use nori_core::search::SearchView;
use nori_core::settings::{EqLevel, SavedServer, ServerKind, SoundBand, StoredPrefs, TapAction};
use nori_core::settings_store::SoundTool;
use nori_core::{Album, AlbumDetail, Artist, ArtistDetail, OriginKind, PageOrigin, Playlist, PlaylistDetail, Song};
use nori_core::sources::PlaylistAt;
use nori_engine::{Event, State};
use nori_core::tuning::SoundPage;
use nori_look::cover::CoverColours;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::art::{Colors, Theme};
use crate::backend::{Data, Downloads, Fetch, Msg, Req, ALBUM_PAGE};
use crate::keys::{action, Action, Scope};
use crate::lyrics::Words;
use crate::settings_view::{Alone, Chore, Opened, SettingsView, Switch};

/// The page's root view, under any opened album, artist or playlist pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Home,
    Search,
    /// The Library's All list: the playlists and favorites as one list.
    All,
    Albums,
    Artists,
    Songs,
    Playlists,
    Genres,
    Folders,
    /// The radio stations.
    Radio,
    Favorites,
    Downloads,
    History,
    /// The listening stats, from History.
    Stats,
    Equalizer,
    Settings,
    /// Supporting nori, from the end of Settings.
    Support,
    /// Full-window login form.
    Login,
}

/// Number key targets, in order: the tabs, then the rest.
pub const GO: [View; 9] = [View::Home, View::Albums, View::Artists, View::Songs, View::Playlists, View::Favorites, View::Downloads, View::Equalizer, View::Settings];

impl View {
    pub fn needs_library(self, offline: bool) -> bool {
        (self == View::Home && !offline)
            || matches!(self, View::All | View::Albums | View::Artists | View::Songs | View::Playlists | View::Favorites | View::Genres)
    }

    pub fn name(self) -> &'static str {
        match self {
            View::Search => tr("Search"),
            View::Home | View::Login => tr("Home"),
            View::All => tr("All"),
            View::Albums => tr("Albums"),
            View::Artists => tr("Artists"),
            View::Songs => tr("Songs"),
            View::Playlists => tr("Playlists"),
            View::Genres => tr("Genres"),
            View::Folders => tr("Folders"),
            View::Radio => tr("Radio"),
            View::Favorites => tr("Favorites"),
            View::History => tr("History"),
            View::Stats => tr("Listening"),
            View::Downloads => tr("Downloads"),
            View::Equalizer => tr("Equalizer"),
            View::Settings => tr("Settings"),
            View::Support => crate::text::support_title(),
        }
    }
}

/// The part of the window that has the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    Main,
    /// The full player's panel.
    Panel,
}

/// The full player's panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Panel {
    /// The song alone, in the middle.
    Playing,
    #[default]
    Lyrics,
    Queue,
    /// Where the music plays: this computer or another device (remote control), and the jam.
    Devices,
}

pub const PANELS: [Panel; 4] = [Panel::Playing, Panel::Queue, Panel::Lyrics, Panel::Devices];

/// Work for the runner.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Load(Req),
    /// Asks whether the plugin the install sheet showed may connect to any website, then installs it
    /// (the app asks; the runner never sees it).
    AskAnyHost(Box<nori_plugins::PluginPreview>),
    /// Opens a page outside nori in the browser.
    OpenLink(String),
    OpenSignInLink(String),
    CopyM3u(String),
    CopyLink(String),
    CopyCode(String),
    /// Saves a backup to `path`, or restores the one there, with `password`.
    Backup { restore: bool, path: String, password: String },
    /// `from`: the page the songs are the list of (`playlist_set`'s origin).
    Play { songs: Vec<Song>, start: usize, shuffle: bool, from: Option<PageOrigin> },
    PlayFetch(Fetch, bool),
    Enqueue(Vec<Song>, bool),
    EnqueueFetch(Fetch, bool),
    Toggle,
    Next,
    Previous,
    Seek(i64),
    Volume(f32),
    Jump(usize),
    Remove(usize),
    /// Takes the songs after the one playing out of the queue.
    Clear,
    /// Undo the last removal while it is on offer (`Session::undo`).
    Undo,
    /// Takes back this queue, played before the one shown (`Session::restore_previous`).
    RestoreQueue(i64),
    /// Lets go of it (`Session::dismiss_previous`); undone as a removal is.
    DismissQueue(i64),
    Move(usize, usize),
    Shuffle(bool),
    /// The next repeat mode after the one shown.
    CycleRepeat,
    Download(Vec<Song>),
    /// Keeps the song out of the mixes.
    ExcludeFromMixes(nori_core::ItemKey, bool),
    /// Sets the sleep timer.
    Sleep(nori_core::menus::SleepChoice),
    /// Adds songs to `playlist`, or makes one called `name` of them.
    AddToPlaylist { playlist: nori_core::Playlist, songs: Vec<Song> },
    NewPlaylist { name: String, songs: Vec<Song> },
    /// Makes a playlist called `name` of what `picks` chose for `list`, following `link` if it came from one.
    ImportPlaylist { serial: u32, name: String, link: Option<String>, list: nori_core::m3u::ImportList, picks: Vec<nori_core::m3u::ImportPick> },
    /// Reads the imported `playlist` again from its link.
    SyncPlaylist(nori_core::Playlist),
    /// The songs a sync of `playlist` asked about, answered with `picks`.
    ImportAnswer { serial: u32, playlist: nori_core::Playlist, asked: Vec<nori_core::imported::ImportAsk>, picks: Vec<nori_core::m3u::ImportPick> },
    /// Reads the public Spotify playlist or album a link names, for import `serial`.
    ImportLink { serial: u32, link: String },
    /// Reads the lists of the playlist file at a path.
    ImportFile(String),
    /// Matches the page of import `serial`'s songs from `from` on.
    ImportMatch { serial: u32, songs: Vec<nori_core::M3uEntry>, from: u32 },
    /// Searches what may stand in for row `row` of import `serial`.
    StandIns { serial: u32, row: usize, entry: nori_core::M3uEntry, query: String },
    /// The edited name and the path of a replacement cover, if picked.
    PlaylistDetails { playlist: Playlist, name: String, picture: Option<String> },
    /// A radio station kept on the server, or taken off it.
    StationAdd { name: String, url: String },
    StationDelete(nori_core::RadioStation),
    EditPlaylist { playlist: nori_core::Playlist, change: nori_host::session::PlaylistChange, said: String },
    /// Reads which of these songs are downloaded.
    ReadDownloads(Vec<nori_core::ItemKey>),
    /// Draws the mix again.
    RedrawMix(String),
    /// Keeps a mix as a playlist, its name made from `title` by the core.
    SaveMix { title: String, songs: Vec<Song> },
    /// Asks for the queue another device left, against what the player shows.
    LookForOffer,
    /// Plays the queue offered where it was left, and does not offer it again.
    TakeOffer(QueueOffer),
    DismissOffer(QueueOffer),
    /// Keeps an order of a list for the next time.
    Keep(nori_core::browse::ListPref),
    /// Plays random albums of the library, each whole.
    ShuffleAlbums,
    /// Plays random songs of those the songs list keeps: favorites only (`starred`), and its filter.
    ShuffleSongs { starred: bool, filter: LibraryFilter },
    DownloadFetch(Fetch),
    DownloadRemove(Vec<nori_core::ItemKey>),
    Star(Starrable, nori_core::ItemKey, bool),
    Setting(String, String),
    /// AutoMix or autofill of the queue shown, on the device playing it.
    QueueSetting(String, String),
    CheckDownloadLocation(Option<String>),
    SetDownloadLocation { parent: Option<String>, move_existing: bool },
    Level(EqLevel, f32),
    Band(u32, SoundBand),
    /// A graphic equalizer band's gain in dB.
    Graphic(u32, f32),
    Sound(SoundToolCmd),
    Action(Chore),
    /// The answer to the last AutoEQ note (`Session::curve_answer`).
    Curve(u64),
    /// Reads the saved sound profiles again (`App::sound_profiles_read`); `open`, shows them.
    SoundProfiles { open: bool },
    /// Saves the sound in use as profile `0`, keeping the devices one by that name was used on.
    SaveSoundProfile(String),
    /// Makes saved profile `0`'s sound the one in use.
    LoadSoundProfile(String),
    DeleteSoundProfile(String),
    /// Opens a new bug report about this crash of the run before, in the browser.
    ReportCrash(String),
    /// Checks for a newer nori now (`Session::update_check`).
    CheckUpdate,
    /// Starts paying what is chosen on Stripe's checkout page, in the browser.
    SupportGive(Box<nori_core::support::SupportChoice>),
    /// Asks the support service what this app has paid.
    SupportRefresh,
    /// Opens Stripe's page for the monthly payment's card and receipts.
    SupportCard,
    /// Stops the monthly payment (`stop`) or keeps one set to stop going.
    SupportMonthly { stop: bool },
    /// Reads back the downloads an analysis was offered for (`Session::analyse_downloads`).
    AnalyseDownloads,
    /// The answer to a big download's ask (`Session::download_answered`).
    DownloadAnswered(u64, bool),
    /// Stops downloading these songs: out of the queue, or a failed one let go.
    DownloadStop(Vec<nori_core::ItemKey>),
    DownloadStopAll,
    /// Every failed download queued again.
    DownloadRetryFailed,
    /// A link made as the share sheet set it (`Client::share`).
    Share { kind: nori_core::share::ShareKind, source: Option<String>, id: String, name: String, lasts: nori_core::share::ShareLasts, downloads: bool, in_nori: bool },
    /// Finds where this nori link to a song, album or playlist leads (`Client::shared_at`).
    OpenShared(String),
    Mouse(bool),
    Images(bool),
    Paint(bool),
    /// The local output, empty for the system default.
    Device(String),
    /// A sound page came in sight (true) or left it (`Parts::sound_page`).
    SoundPage(SoundPage, bool),
    /// The playing device's own equalizer (crate::onboard).
    OnboardEq(crate::onboard::OnboardCmd),
    SearchTyped(String),
    SearchServer(String),
    /// The server's next page of the search's kind picked.
    SearchMore(nori_core::search::SearchKind),
    /// The search's query was sent or a result of it used: it becomes a recent search.
    SearchUsed,
    /// A kind chip picked (None: All).
    SearchPick(Option<nori_core::search::SearchKind>),
    /// Forgets what this device played (`Core::history_clear`); the history is read again after it.
    ClearHistory,
    /// The song heard's lyrics looked up again.
    LyricsRefresh,
    /// The playing song cover by id, and the colors the player wears from it.
    Cover(String),
    Login(Box<SavedServer>),
    /// A saved profile's form, before [`Cmd::Login`]: one that gives a synced profile an address the other
    /// devices do not have first asks who uses it, unless `asked`.
    SaveProfile { draft: Box<SavedServer>, asked: bool },
    /// The .p12 file at `path`, opened with `password`, kept as `profile`'s client certificate.
    ImportCert { profile: Box<SavedServer>, path: String, password: String },
    SwitchServer(String),
    /// Saved profile `0` renamed `1`; blank, it is called after its provider again.
    RenameProfile(String, String),
    /// Saved profile `profile`'s scrobbling accounts changed, or one signed in to and added.
    Scrobbler { profile: String, change: ScrobblerChange },
    /// Makes a group of this name.
    NewGroup(String),
    /// Opens saved profile `0`'s form: its server refuses the login it has.
    EditProfile(String),
    /// Removes saved profile or group `0`.
    RemoveProfile(String),
    /// Saved profile or group `0`'s mark shows icon `1`.
    ProfileIcon(String, nori_core::settings::ProfileIcon),
    /// Group `0`'s items showing the member each comes from, or not.
    SourcesShown(String, bool),
    PlaybackOnly { group: String, member: String, on: bool },
    PairPlayback { id: String, target: String },
    /// Saved profile `0`'s mark shows the picture in the file at `1`, made square and kept.
    ProfilePicture(String, String),
    /// Saved profile `id` moved into a group or out of every group; `emptied`: the group its move empties,
    /// removed after it.
    PlaceProfile { id: String, to: nori_core::settings::ProfilePlace, emptied: Vec<String> },
    /// Saved profiles `onto` and `id`, in no group, as a new group called `name`.
    Grouped { onto: String, id: String, name: String },
    /// The account acts as its identity at this place from now on.
    ChooseIdentity(u32),
    /// Moves the music to this device, or here (None).
    Pick(Option<String>),
    /// Leaves the device controlled here playing.
    Disconnect(String),
    /// Controls this device, which goes on with what it plays.
    Connect(String),
    /// The music goes to this speaker, through the device reaching it.
    CastOn(nori_core::remote::ReachedOutput),
    JamStart,
    JamEnd,
    /// Accepts (true) or refuses a jam request.
    JamDecide(u64, bool),
    /// Joins the jam this invite link is to.
    JoinJam(String),
    /// The account sheet, as the session has the account.
    OfferSignIn,
    /// The provider's sign-in page in a window, or the pasted cookies.
    SignInWindow,
    SignIn(String),
    /// A code to allow in a browser, asked for and checked ([`nori_core::providers::code::CodeSignIn`]).
    SignInCode,
    SignOut,
    /// No reminder at start until the account is signed in, and its session ends, again.
    StopReminding,
    /// The user closed the repair notice (`Settings::repair_said`).
    RepairSaid,
    LeaveJam,
    /// A jam guest listens along (plays the host's music here, in step), or only watches.
    Listen(bool),
    JamPeerAnswer(bool),
    JamAlong(bool),
    JamRemoteSongs(bool),
    /// Who joins waits until the host or an admin lets them in.
    JamAskFirst(bool),
    /// Shows the hosted jam to people nearby, or stops.
    JamNearby(bool),
    /// Lets the member waiting by this id into the jam (true), or refuses it.
    JamAdmit(String, bool),
    /// The answer to who or what is asked about over the page.
    JamAnswer(Box<nori_core::remote::wire::Op>),
    JamAutoAccept(bool),
    Plugin(PluginCmd),
    /// Pairing and profile sync.
    Sync(SyncCmd),
    Quit,
}

/// What the runner asks of sync (the core's `Syncing`); each reads where sync stands again after.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncCmd {
    /// Shows this computer's code, to join a group.
    Show,
    /// Takes another device's code: pasted, or a device waiting nearby's.
    Take { link: String, nearby: bool },
    /// Yes to the confirmation; `keep` answers the first pairing's question.
    Confirm { keep: bool },
    /// Yes to joining the group of the device that took this computer's code.
    Join,
    MergeGroups(String),
    /// Stops the pairing under way, or forgets how the last one ended.
    Cancel,
    /// A pairing sheet opened or closed: devices waiting nearby are looked for while it is open.
    Look(bool),
    /// Asks before Reset pairing, with what it does.
    AskReset,
    /// Calls the group's device `0` `1` on every device; blank, it goes by its own name again.
    RenameDevice(String, String),
    RemoveDevice(String),
    Reset,
    KeepCopy(bool),
    Merge(nori_core::sync::MergeOffer),
    KeepApart(nori_core::sync::MergeOffer),
    /// Sync this profile on or off for profile `id`; off with `elsewhere`, the other devices remove it too.
    Profile { id: String, on: bool, elsewhere: bool },
    /// The sync server's address, as typed: one that is none is asked again. Blank for nori's.
    Server(String),
    /// Asks for the address of the user's own sync server, which counts once it is in.
    AskServer,
    /// The user's own sync server, typed from the pairing sheet, which shows a code made there; what doesn't
    /// read is asked again.
    OwnServer { address: String, key: String },
    /// The auth key of that server, as typed: a mistyped one is asked again, going back to the pairing sheet
    /// from there.
    AuthKey { typed: String, pairing: bool },
    /// The plugins synced profiles need, each from its repo.
    InstallNeeded,
    /// The side of synced profile `.0` that a conflict or a removal set aside, in place of what is here.
    UseOther(String),
    /// The user closed the notice that another device unpaired this computer.
    UnpairedSeen,
    /// The user answered the page after the update that made devices pair.
    MovedSeen,
}

/// What the runner does with the plugins (Settings › Plugins); each reads them again after.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginCmd {
    Read,
    /// The music goes to this device.
    CastTo(nori_plugins::CastTarget),
    /// The switch over every plugin changed.
    Switched,
    /// Shows the `.noriplugin` or plugin folder at this path before it is installed.
    Install(String),
    /// Installs what the sheet showed.
    InstallPreview(Box<nori_plugins::PluginPreview>),
    /// Lets the plugin connect to any website, as the sheet asking for it showed it.
    AllowAnyHost(String, nori_plugins::PackageId),
    Turn(String, bool),
    /// Turns on the plugin chosen on the first screen, and opens its form.
    TurnOnChosen(String),
    /// Installs the plugins picked on the welcome, with no sheet (picking them was the ask), and turns them
    /// on; each answers with [`Msg::PickedInstalled`].
    InstallPicked(Vec<String>),
    /// Moves the plugin to this place in the order.
    Place(String, u32),
    Uninstall(String),
    /// A row of a plugin, its new value.
    Set(String, String, nori_plugins::Value),
    /// Runs a plugin's action row.
    Act(String, String),
    /// Asks the repos what they offer.
    Look,
    /// Asks for plugin `.0`'s README, `.1` its offer.
    Readme(String, Option<Box<nori_plugins::Offer>>),
    /// The browser's search.
    Search(String),
    /// The browser narrowed to this repo, or showing all.
    ShowRepo(Option<String>),
    /// The category the browser shows.
    ShowCategory(nori_plugins::Category),
    /// Shows a version (newest first) of the offer at this place in those last read, before it is
    /// installed.
    Get(u32, u32),
    /// Runs a plugin's menu action on these items.
    Menu(nori_plugins::MenuEntry, nori_plugins::Items),
    /// Asks the plugins for this song's info lines and the player's status.
    Ask(Box<Song>),
    /// Keeps a plugin at its version, or lets it update.
    Hold(String, bool),
    /// Adds the repo this names (a GitHub `user/repo` or an index's address).
    AddRepo(String),
    /// Asks the plugin casting to end its cast: the music comes back here.
    EndCast,
    RemoveRepo(String),
    /// Names the repo at this address; empty, it has its own name again.
    RenameRepo(String, String),
    /// Sets a controlled device's noise control.
    Noise(String, nori_plugins::Noise),
    /// Lets a plugin fetch its assets on mobile data.
    AllowMobileAssets(String),
    /// Lets a plugin open these pipes while its package is the one the sheet asking for them showed.
    AllowPipes(String, nori_plugins::PackageId, Vec<nori_plugins::PipeGrant>),
}

impl Cmd {
    /// A short description for the debug log, without passwords.
    pub fn brief(&self) -> String {
        match self {
            Cmd::Load(r) => format!("load {r:?}"),
            Cmd::Play { songs, start, shuffle, .. } => format!("play {} songs from {start} shuffle={shuffle}", songs.len()),
            Cmd::Enqueue(songs, next) => format!("enqueue {} songs next={next}", songs.len()),
            Cmd::Download(songs) => format!("download {} songs", songs.len()),
            Cmd::Login(p) => format!("log in to {}", p.url),
            Cmd::SaveProfile { draft, .. } => format!("save the profile at {}", draft.url),
            Cmd::ImportCert { path, .. } => format!("import the client certificate {path}"),
            Cmd::Cover(art) => format!("cover {art}"),
            Cmd::LyricsRefresh => "lyrics refresh".into(),
            Cmd::Toggle => "toggle".into(),
            Cmd::Next => "next".into(),
            Cmd::Previous => "previous".into(),
            Cmd::Seek(ms) => format!("seek {ms}"),
            Cmd::Volume(v) => format!("volume {v}"),
            Cmd::Jump(i) => format!("jump {i}"),
            Cmd::Shuffle(on) => format!("shuffle {on}"),
            Cmd::CycleRepeat => "repeat".into(),
            Cmd::Setting(k, v) => format!("setting {k}={v}"),
            Cmd::QueueSetting(k, v) => format!("queue setting {k}={v}"),
            Cmd::Action(a) => format!("action {a:?}"),
            Cmd::Curve(_) => "curve".into(),
            Cmd::ReportCrash(_) => "report crash".into(),
            Cmd::CheckUpdate => "check update".into(),
            Cmd::SupportGive(c) => format!("support give {:?} {}", c.amount, c.currency.code),
            Cmd::SupportRefresh => "support refresh".into(),
            Cmd::SupportCard => "support card".into(),
            Cmd::SupportMonthly { stop } => format!("support monthly stop {stop}"),
            Cmd::AnalyseDownloads => "analyse downloads".into(),
            Cmd::SoundPage(page, on) => format!("sound page {page:?} {on}"),
            Cmd::OnboardEq(c) => format!("onboard eq {c:?}"),
            Cmd::Mouse(on) => format!("mouse {on}"),
            Cmd::Images(on) => format!("images {on}"),
            Cmd::Device(d) => format!("device {d}"),
            Cmd::Pick(d) => format!("play on {d:?}"),
            Cmd::Disconnect(_) => "disconnect".into(),
            Cmd::Connect(d) => format!("connect to {d}"),
            Cmd::CastOn(o) => format!("cast on {} through {}", o.output.name, o.via),
            Cmd::JamStart => "start a jam".into(),
            Cmd::JamEnd => "end the jam".into(),
            Cmd::JamDecide(r, yes) => format!("jam request {r} accepted={yes}"),
            Cmd::JoinJam(_) => "join a jam".into(),
            Cmd::OfferSignIn => "offer to sign in".into(),
            Cmd::SignInWindow => "sign-in window".into(),
            Cmd::SignIn(_) => "sign in with pasted cookies".into(),
            Cmd::SignOut => "sign out".into(),
            Cmd::StopReminding => "stop the sign-in reminder".into(),
            Cmd::RepairSaid => "repair said".into(),
            Cmd::LeaveJam => "leave the jam".into(),
            Cmd::JamAlong(on) => format!("room listening along {on}"),
            Cmd::JamRemoteSongs(on) => format!("room remote songs {on}"),
            Cmd::JamAskFirst(on) => format!("room ask first {on}"),
            Cmd::JamNearby(on) => format!("room nearby {on}"),
            Cmd::JamAdmit(m, yes) => format!("jam admit {m} accepted={yes}"),
            Cmd::JamAnswer(op) => format!("jam answer {op:?}"),
            Cmd::JamAutoAccept(on) => format!("room auto accept {on}"),
            Cmd::JamPeerAnswer(allow) => format!("P2P permission {allow}"),
            Cmd::Listen(on) => format!("listen along {on}"),
            Cmd::Quit => "quit".into(),
            Cmd::Sync(SyncCmd::Take { .. }) => "sync take a code".into(),
            Cmd::Sync(SyncCmd::AuthKey { .. }) => "sync auth key".into(),
            Cmd::Sync(c) => format!("sync {c:?}"),
            Cmd::RemoveProfile(_) => "remove a profile".into(),
            Cmd::EditProfile(_) => "edit a profile".into(),
            Cmd::Plugin(PluginCmd::Set(id, row, _)) => format!("plugin {id} row {row}"),
            Cmd::Plugin(c) => format!("plugin {c:?}"),
            _ => "an edit".into(),
        }
    }
}

/// `SoundTool` as a comparable command.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundToolCmd {
    Preset(usize),
    AutoPreamp(bool),
    /// At a frequency and gain.
    AddBand(f32, f32),
    RemoveBand(u32),
    ResetBands,
}

impl SoundToolCmd {
    pub fn tool(&self) -> Option<SoundTool> {
        Some(match self {
            SoundToolCmd::Preset(i) => SoundTool::Preset { preset: nori_core::dsp::eq_presets().get(*i)?.clone() },
            SoundToolCmd::AutoPreamp(a) => SoundTool::AutoPreamp { automatic: *a },
            SoundToolCmd::AddBand(freq, gain_db) => SoundTool::AddBand { freq: *freq, gain_db: *gain_db },
            SoundToolCmd::RemoveBand(i) => SoundTool::RemoveBand { index: *i },
            SoundToolCmd::ResetBands => SoundTool::ResetBands,
        })
    }
}

/// A list's selection and scroll.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    pub at: usize,
    pub top: usize,
    /// On a row whose options are each switched on their own (a plugin's flags): the row and the option
    /// the cursor is on.
    across: (usize, usize),
}

impl Sel {
    /// Selects line `at`.
    pub fn on(at: usize) -> Sel {
        Sel { at, ..Sel::default() }
    }

    /// The option the cursor is on along the selected row; the first on a row just reached.
    pub fn across(&self) -> usize {
        if self.across.0 == self.at { self.across.1 } else { 0 }
    }

    /// The line selected is now line `to`: the list scrolls with it, so it stays where it was on screen.
    fn moved_to(&mut self, to: usize) {
        self.top = (self.top + to).saturating_sub(self.at);
        self.at = to;
    }

    /// Moves the cursor one option along the selected row of `len`.
    pub fn move_across(&mut self, up: bool, len: usize) {
        let at = self.across();
        self.across = (self.at, if up { (at + 1).min(len.saturating_sub(1)) } else { at.saturating_sub(1) });
    }

    pub fn by(&mut self, d: isize, len: usize) {
        if len == 0 {
            self.at = 0;
            return;
        }
        self.at = (self.at as isize + d).clamp(0, len as isize - 1) as usize;
    }

    pub fn to(&mut self, i: usize, len: usize) {
        self.at = i.min(len.saturating_sub(1));
    }

    /// Scrolls so the selection shows in `height` rows.
    pub fn fit(&mut self, height: usize, len: usize) {
        if height == 0 {
            return;
        }
        self.at = self.at.min(len.saturating_sub(1));
        if self.at < self.top {
            self.top = self.at;
        } else if self.at >= self.top + height {
            self.top = self.at + 1 - height;
        }
        self.top = self.top.min(len.saturating_sub(height.min(len)));
    }
}

/// Loading state of fetched data.
#[derive(Debug, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    /// The first page in a new order or filter replaces this whole list when it arrives.
    Replacing(T),
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) | Load::Replacing(t) => Some(t),
            _ => None,
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self, Load::Failed(_))
    }

    /// The read failed with `e`: said in its place, unless what was read before still stands there.
    fn fail(&mut self, e: String) {
        if !matches!(self, Load::Ready(_)) {
            *self = Load::Failed(e);
        }
    }
}

impl<T> Load<Vec<T>> {
    fn replace_list(&mut self) {
        *self = match std::mem::take(self) {
            Load::Ready(rows) | Load::Replacing(rows) if !rows.is_empty() => Load::Replacing(rows),
            _ => Load::Loading,
        };
    }

    /// Page `rows` from `offset` into what is listed. While pages follow (`more`), the rows listed after
    /// it stay until their own page comes: a list read again in place keeps its length, and its cursor its
    /// row. True when such rows are left, and the next page is to be read now.
    fn page_in(&mut self, offset: u32, rows: Vec<T>, more: bool) -> bool {
        let Load::Ready(have) = self else {
            *self = Load::Ready(rows);
            return false;
        };
        let at = (offset as usize).min(have.len());
        let end = at + rows.len();
        let upto = if more { end.min(have.len()) } else { have.len() };
        have.splice(at..upto, rows);
        more && have.len() > end
    }
}

/// A page opened over the view.
pub enum Page {
    /// `known`: what the entry that opened it knew, its head until it is read.
    Album { id: String, source: Option<String>, known: Option<Box<nori_core::Album>>, detail: Load<Box<AlbumDetail>>, sel: Sel },
    DownloadedAlbum { id: String, source: Option<String>, detail: Load<Box<AlbumDetail>>, sel: Sel },
    DownloadedArtist { id: String, name: String, source: Option<String>, detail: Load<Box<ArtistDetail>>, sel: Sel },
    DownloadedPlaylist { id: String, source: Option<String>, mixed: bool, detail: Load<Box<PlaylistDetail>>, sel: Sel },
    /// `about`: its about part once read, and whether its biography shows whole.
    Artist { id: String, source: Option<String>, known: Option<Box<nori_core::Artist>>, detail: Load<Box<ArtistDetail>>, about: Option<Box<ArtistAbout>>, whole: bool, sel: Sel },
    /// A playlist where it is kept; `editable` once its page says the profile may change it. `order`: how
    /// its songs show and play, the one kept for it; `places`: its own rows in that order, once read
    /// (`browse::playlist_songs_in_order`), kept here so a long playlist is not sorted on each frame.
    Playlist { id: String, at: PlaylistAt, known: Option<Box<nori_core::Playlist>>, detail: Load<Box<PlaylistDetail>>, editable: bool, sel: Sel, filter: Filter, order: PlaylistSongOrder, places: Vec<u32> },
    /// One of the core's mixes, or the favorites.
    Mix { id: String, detail: Load<Box<MixSheet>>, sel: Sel },
    /// A genre's page, by its name: its songs and what its lists hold, then the Library's Albums, Artists or
    /// Songs list locked to it (`scoped`); its songs alone (`sel` theirs) without an index.
    Genre { name: String, songs: Load<Box<ScopePage>>, scoped: Box<Scoped>, sel: Sel },
    /// A decade's page, by its first year, as a genre's.
    Decade { start: u32, songs: Load<Box<ScopePage>>, scoped: Box<Scoped>, sel: Sel },
    /// One level of the folder tree: subfolders first, then its songs.
    Folder { id: String, source: Option<String>, detail: Load<Box<nori_core::Directory>>, sel: Sel },
    /// All of a Home shelf's entries: a library row's read a page at a time from an offset, a feed's or For
    /// you's as Home has them.
    Row { title: String, items: Vec<Item>, row: Option<HomeRow>, pages: Paged<u32>, sel: Sel },
    /// An import under review, its songs matched a page at a time from `started` on, the rest taking about
    /// `left` seconds; `serial` tells its answers apart. `to`: what it makes.
    Import { serial: u32, review: Load<Box<nori_core::m3u::ImportReview>>, sel: Sel, started: std::time::Instant, left: Option<u32>, to: ImportTo },
}

/// What an import's review makes.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportTo {
    /// A new playlist, following `link` if it came from one.
    New { link: Option<String> },
    /// Songs for the imported `playlist` its sync could not find (`asked`).
    Missed { playlist: Box<nori_core::Playlist>, asked: Vec<nori_core::imported::ImportAsk> },
}

impl Page {
    /// What the page reads; None for one made of what is already here.
    pub fn req(&self) -> Option<Req> {
        Some(match self {
            Page::Album { id, source, .. } => Req::Album(id.clone(), source.clone()),
            Page::DownloadedAlbum { id, source, .. } => Req::DownloadedAlbum(id.clone(), source.clone()),
            Page::DownloadedArtist { id, name, source, .. } => Req::DownloadedArtist { id: id.clone(), name: name.clone(), source: source.clone() },
            Page::DownloadedPlaylist { id, source, mixed, .. } => Req::DownloadedPlaylist { id: id.clone(), source: source.clone(), mixed: *mixed },
            Page::Artist { id, source, .. } => Req::Artist(id.clone(), source.clone()),
            Page::Playlist { id, at, .. } => Req::Playlist(id.clone(), at.clone()),
            Page::Mix { id, .. } => Req::Mix(id.clone()),
            Page::Genre { name, .. } => Req::Genre(name.clone()),
            Page::Decade { start, .. } => Req::Decade(*start),
            Page::Folder { id, source, .. } => Req::Folder(id.clone(), source.clone()),
            Page::Row { row, .. } => Req::Row { row: (*row)?, offset: 0 },
            Page::Import { .. } => return None,
        })
    }

    pub(crate) fn sel(&mut self) -> &mut Sel {
        // A genre's or a decade's page: the selection of the list it shows.
        if let Some(view) = self.songs_view().map(list_view) {
            if let Page::Genre { scoped, .. } | Page::Decade { scoped, .. } = self {
                return scoped.lists.sel_mut(view);
            }
        }
        match self {
            Page::Album { sel, .. } | Page::DownloadedAlbum { sel, .. } | Page::DownloadedArtist { sel, .. } | Page::DownloadedPlaylist { sel, .. } | Page::Artist { sel, .. } | Page::Playlist { sel, .. } | Page::Mix { sel, .. } | Page::Genre { sel, .. } | Page::Decade { sel, .. } | Page::Folder { sel, .. } | Page::Row { sel, .. } | Page::Import { sel, .. } => sel,
        }
    }

    fn len(&self) -> usize {
        match self {
            Page::Album { detail, .. } | Page::DownloadedAlbum { detail, .. } => detail.ready().map_or(0, |d| d.songs.len()),
            Page::DownloadedArtist { detail, .. } => detail.ready().map_or(0, |d| if d.albums.is_empty() { d.songs.len() } else { artist_lines(d, None).len() }),
            Page::DownloadedPlaylist { detail, .. } => detail.ready().map_or(0, |d| d.songs.len()),
            Page::Artist { detail, about, .. } => detail.ready().map_or(0, |d| if d.albums.is_empty() { d.songs.len() } else { artist_lines(d, about.as_deref()).len() }),
            Page::Playlist { detail, filter, places, .. } => detail.ready().map_or(0, |d| filter.songs_in(&d.songs, places).len()),
            Page::Mix { detail, .. } => detail.ready().map_or(0, |d| d.songs.len()),
            Page::Genre { songs, .. } | Page::Decade { songs, .. } => match self.scoped() {
                Some((scoped, view)) => scoped.lists.lines(view, &scoped.find).len(),
                None => songs.ready().map_or(0, |p| p.songs.len()),
            },
            Page::Folder { detail, .. } => detail.ready().map_or(0, |d| d.folders.len() + d.songs.len()),
            Page::Row { items, .. } => items.len(),
            Page::Import { review, .. } => review.ready().map_or(0, |r| r.picks.len()),
        }
    }

    /// The page's songs: an album's, a playlist's, a mix's, and an artist's that lists no albums (a provider's
    /// songs); an artist with albums lists those.
    pub fn songs(&self) -> Option<&[Song]> {
        match self {
            Page::Album { detail, .. } | Page::DownloadedAlbum { detail, .. } => detail.ready().map(|d| d.songs.as_slice()),
            Page::Playlist { detail, .. } | Page::DownloadedPlaylist { detail, .. } => detail.ready().map(|d| d.songs.as_slice()),
            Page::Mix { detail, .. } => detail.ready().map(|d| d.songs.as_slice()),
            Page::Genre { songs, .. } | Page::Decade { songs, .. } => songs.ready().map(|g| g.songs.as_slice()),
            Page::Folder { detail, .. } => detail.ready().map(|d| d.songs.as_slice()),
            Page::Artist { detail, .. } | Page::DownloadedArtist { detail, .. } => detail.ready().filter(|d| d.albums.is_empty()).map(|d| d.songs.as_slice()),
            Page::Row { .. } | Page::Import { .. } => None,
        }
    }

    /// The view a genre's or a decade's page shows once read (`browse::songs_view_shown`): the one its
    /// pages were left in where it offers it, else its songs; None where it offers none, listing its songs
    /// alone.
    pub fn songs_view(&self) -> Option<SongsView> {
        match self {
            Page::Genre { songs, scoped, .. } | Page::Decade { songs, scoped, .. } => {
                let summary = songs.ready()?.summary.as_ref()?;
                (!nori_core::browse::songs_views(summary).is_empty()).then(|| nori_core::browse::songs_view_shown(scoped.view, summary))
            }
            _ => None,
        }
    }

    /// The views a genre's or a decade's page offers once read, in their order; none without an index, or
    /// with neither albums nor artists.
    pub fn songs_views(&self) -> Vec<SongsView> {
        match self {
            Page::Genre { songs, .. } | Page::Decade { songs, .. } => songs.ready().and_then(|p| p.summary.as_ref()).map_or_else(Vec::new, nori_core::browse::songs_views),
            _ => Vec::new(),
        }
    }

    /// A genre's or a decade's page showing one of the Library's lists, and which.
    pub fn scoped(&self) -> Option<(&Scoped, View)> {
        let view = list_view(self.songs_view()?);
        match self {
            Page::Genre { scoped, .. } | Page::Decade { scoped, .. } => Some((scoped, view)),
            _ => None,
        }
    }

    fn scoped_mut(&mut self) -> Option<(&mut Scoped, View)> {
        let view = list_view(self.songs_view()?);
        match self {
            Page::Genre { scoped, .. } | Page::Decade { scoped, .. } => Some((scoped, view)),
            _ => None,
        }
    }

    /// The find typed into the list in front, where it has one: a playlist's, or the list a genre's or a
    /// decade's page shows.
    pub fn find(&self) -> Option<&Filter> {
        match self {
            Page::Playlist { filter, .. } => Some(filter),
            _ => self.scoped().map(|(s, _)| &s.find),
        }
    }

    /// A genre's page, to read, showing the list its pages were left in.
    pub fn genre(name: String, prefs: &HashMap<String, String>) -> Page {
        let scoped = Box::new(Scoped::saved(nori_core::browse::genre_scope(name.clone()), prefs));
        Page::Genre { name, songs: Load::Loading, scoped, sel: Sel::default() }
    }

    /// A decade's page, from its first year, to read.
    pub fn decade(start: u32, prefs: &HashMap<String, String>) -> Page {
        let scoped = Box::new(Scoped::saved(nori_core::browse::decade_scope(start), prefs));
        Page::Decade { start, songs: Load::Loading, scoped, sel: Sel::default() }
    }

    /// Playlist `p`'s page, to read, in the order it was left in.
    pub fn playlist(p: nori_core::Playlist, sel: Sel, prefs: &HashMap<String, String>) -> Page {
        let order = nori_core::browse::playlist_song_order_saved(prefs.clone(), p.clone());
        Page::Playlist { id: p.id.clone(), at: nori_core::sources::playlist_at(&p), known: Some(Box::new(p)), detail: Load::Loading, editable: false, sel, filter: Filter::default(), order, places: Vec::new() }
    }

    /// All the playlist's songs in the order shown, even while a filter hides some rows.
    pub fn playlist_shown(&self) -> Option<Vec<Song>> {
        let Page::Playlist { detail: Load::Ready(d), places, .. } = self else { return None };
        Some(places.iter().map(|&i| d.songs[i as usize].clone()).collect())
    }
}

/// A genre's or a decade's page as read: its songs, for Play and all it lists without an index, and what
/// its lists hold (`Core::scope_summary`; None without an index).
#[derive(Debug, Clone, PartialEq)]
pub struct ScopePage {
    pub songs: Vec<Song>,
    pub summary: Option<ScopeSummary>,
}

/// The Library's list a genre's or a decade's page shows as `view`.
pub fn list_view(view: SongsView) -> View {
    match view {
        SongsView::Albums => View::Albums,
        SongsView::Artists => View::Artists,
        SongsView::Songs => View::Songs,
    }
}

/// What a genre's or a decade's page shows of the Library's lists: the one chosen (one choice for every such
/// page, kept as it was left), its own Albums, Artists and Songs lists locked to its genre or years, and Find
/// over the one shown.
pub struct Scoped {
    pub view: SongsView,
    pub lists: Lists,
    pub find: Filter,
}

impl Scoped {
    /// Locked to `scope` (`browse::genre_scope`, `decade_scope`), on the view pages were left in, nothing read.
    pub fn saved(scope: LibraryFilter, prefs: &HashMap<String, String>) -> Self {
        Scoped { view: nori_core::browse::songs_view_saved(prefs.clone()), lists: Lists { scope: Some(scope), ..Lists::default() }, find: Filter::default() }
    }
}

/// The Library's orders, shared by its lists and those of a genre's or a decade's page.
pub struct Orders {
    pub album: AlbumOrder,
    pub song: String,
}

/// The Library's Albums, Artists and Songs lists, each what it has read and its pages, its selection, and
/// Albums' and Songs' Favorites, Filter and the Filter's choices. The Library keeps one; a genre's or a
/// decade's page another, locked to its genre or years (`scope`), whose reads ask the Library's with that
/// locked in their filter (`Req::Scoped`). Both list in the Library's orders ([`Orders`]).
pub struct Lists {
    /// None for the Library's own.
    pub scope: Option<LibraryFilter>,
    pub albums: Load<Vec<Album>>,
    /// The albums' pages, from an offset.
    pub album_pages: Paged<u32>,
    pub albums_sel: Sel,
    /// Whether only the favorite albums are listed.
    pub albums_favorites: bool,
    pub albums_filter: LibraryFilter,
    pub albums_facets: Option<LibraryFacets>,
    /// In Artist order, where each artist's shelf starts (`browse::artist_rows`).
    pub album_shelves: Vec<u32>,
    pub artists: Load<Vec<Artist>>,
    pub artists_sel: Sel,
    pub songs: Load<Vec<Song>>,
    pub song_pages: Paged<u32>,
    pub songs_sel: Sel,
    pub songs_favorites: bool,
    pub songs_filter: LibraryFilter,
    /// What the Library's Find held when its songs were asked for (`LibraryFilter::find`).
    pub songs_find: String,
    pub songs_facets: Option<LibraryFacets>,
}

impl Default for Lists {
    fn default() -> Self {
        Lists {
            scope: None,
            albums: Load::Idle,
            album_pages: Paged::new(0),
            albums_sel: Sel::default(),
            albums_favorites: false,
            albums_filter: LibraryFilter::default(),
            albums_facets: None,
            album_shelves: Vec::new(),
            artists: Load::Idle,
            artists_sel: Sel::default(),
            songs: Load::Idle,
            song_pages: Paged::new(0),
            songs_sel: Sel::default(),
            songs_favorites: false,
            songs_filter: LibraryFilter::default(),
            songs_find: String::new(),
            songs_facets: None,
        }
    }
}

/// What an answer to one of a [`Lists`]' reads did.
enum Took {
    /// Nothing: for an order or a filter left since, or a page already in.
    Stale,
    /// A page of list `View` came; the next to read follow.
    Listed(View, Vec<Req>),
    /// Kept: a failure, the Filter's choices.
    Kept,
}

impl Lists {
    /// What Songs is narrowed by: its Filter and Find's words, looked for in the pages not read yet too.
    fn songs_kept(&self) -> LibraryFilter {
        LibraryFilter { find: self.songs_find.clone(), ..self.songs_filter.clone() }
    }

    /// `req` as these lists ask it: the Library's own, or locked to their page's scope.
    fn req(&self, req: Req) -> Req {
        match &self.scope {
            Some(scope) => Req::Scoped(scope.clone(), Box::new(req)),
            None => req,
        }
    }

    /// Whether list `view` was asked for.
    fn read(&self, view: View) -> bool {
        match view {
            View::Albums => !matches!(self.albums, Load::Idle),
            View::Artists => !matches!(self.artists, Load::Idle),
            View::Songs => !matches!(self.songs, Load::Idle),
            _ => false,
        }
    }

    /// Whether list `view` has something to show.
    fn ready(&self, view: View) -> bool {
        match view {
            View::Albums => self.albums.ready().is_some(),
            View::Artists => self.artists.ready().is_some(),
            View::Songs => self.songs.ready().is_some(),
            _ => false,
        }
    }

    /// How many list `view` holds as read.
    fn len(&self, view: View) -> usize {
        match view {
            View::Albums => self.albums.ready().map_or(0, Vec::len),
            View::Artists => self.artists.ready().map_or(0, Vec::len),
            View::Songs => self.songs.ready().map_or(0, Vec::len),
            _ => 0,
        }
    }

    pub fn sel(&self, view: View) -> Sel {
        match view {
            View::Albums => self.albums_sel,
            View::Artists => self.artists_sel,
            _ => self.songs_sel,
        }
    }

    pub fn sel_mut(&mut self, view: View) -> &mut Sel {
        match view {
            View::Albums => &mut self.albums_sel,
            View::Artists => &mut self.artists_sel,
            _ => &mut self.songs_sel,
        }
    }

    /// The lines of list `view` that `find` keeps: in Artist order the albums under a line for each artist.
    pub fn lines(&self, view: View, find: &Filter) -> Vec<LibLine> {
        let found = nori_core::pages::Find::new(&find.text);
        let keeps = |k: usize| {
            find.text.is_empty()
                || match view {
                    View::Albums => self.albums.ready().is_some_and(|v| found.keeps(&[&v[k].name, &v[k].artist])),
                    View::Artists => self.artists.ready().is_some_and(|v| found.keeps(&[&v[k].name])),
                    _ => self.songs.ready().is_some_and(|v| found.keeps(&[&v[k].title, &v[k].artist, &v[k].album])),
                }
        };
        let entries = self.len(view);
        if view != View::Albums || self.album_shelves.is_empty() {
            return (0..entries).filter(|&k| keeps(k)).map(LibLine::Entry).collect();
        }
        let mut out = Vec::new();
        let starts: Vec<usize> = self.album_shelves.iter().map(|s| *s as usize).filter(|s| *s < entries).collect();
        for (k, &start) in starts.iter().enumerate() {
            let end = starts.get(k + 1).copied().unwrap_or(entries);
            let kept: Vec<usize> = (start..end).filter(|&k| keeps(k)).collect();
            if !kept.is_empty() {
                out.push(LibLine::Shelf(start));
                out.extend(kept.into_iter().map(LibLine::Entry));
            }
        }
        out
    }

    /// What `line` of list `view` stands for: an entry, or an artist's shelf, which opens the artist.
    fn item(&self, view: View, line: LibLine) -> Option<Item> {
        match line {
            LibLine::Shelf(start) => {
                let a = self.albums.ready()?.get(start)?;
                Some(Item::Artist(Artist { id: a.artist_id.clone()?, name: a.artist.clone(), source: a.source.clone(), ..Default::default() }))
            }
            LibLine::Entry(i) => match view {
                View::Albums => self.albums.ready()?.get(i).cloned().map(Item::Album),
                View::Artists => self.artists.ready()?.get(i).cloned().map(Item::Artist),
                _ => self.songs.ready().filter(|s| i < s.len()).map(|s| Item::Song(s.as_slice().into(), i)),
            },
            LibLine::Place(_) | LibLine::Gap | LibLine::Section(_) | LibLine::PlaylistSection(_) => None,
        }
    }

    /// List `view` to be read again when next shown.
    fn forget(&mut self, view: View) {
        match view {
            View::Albums => self.albums = Load::Idle,
            View::Artists => self.artists = Load::Idle,
            View::Songs => self.songs = Load::Idle,
            _ => {}
        }
    }

    /// List `view` to be read: what it shows stays until the first page replaces it.
    fn loading(&mut self, view: View) {
        match view {
            View::Albums => self.albums.replace_list(),
            View::Artists => self.artists.replace_list(),
            View::Songs => self.songs.replace_list(),
            _ => {}
        }
    }

    /// List `view` to be read again from its top in a new order or filter.
    fn reload(&mut self, view: View) {
        self.loading(view);
        *self.sel_mut(view) = Sel::default();
    }

    /// The reads of list `view` from its first page, in `orders` and its own Favorites and Filter.
    fn reads(&mut self, view: View, orders: &Orders) -> Vec<Req> {
        let reqs: Vec<Req> = match view {
            View::Albums => {
                self.album_pages.reset();
                let (order, favorites, filter) = (orders.album, self.albums_favorites, self.albums_filter.clone());
                self.album_pages.ask().map(|offset| Req::Albums { order, favorites, filter, offset }).into_iter().collect()
            }
            View::Artists => vec![Req::Artists],
            View::Songs => {
                self.song_pages.reset();
                let (starred, filter) = (self.songs_favorites, self.songs_kept());
                self.song_pages.ask().map(|offset| Req::Songs { sort: orders.song.clone(), starred, filter, offset }).into_iter().collect()
            }
            _ => Vec::new(),
        };
        reqs.into_iter().map(|r| self.req(r)).collect()
    }

    /// The next page of list `view` (Albums or Songs) once the selection nears the end of what `find` keeps.
    fn more(&mut self, view: View, orders: &Orders, find: &Filter) -> Option<Req> {
        let kept = if find.text.is_empty() { self.len(view) } else { self.lines(view, find).len() };
        let ask = match view {
            View::Albums if self.albums_sel.at + 50 >= kept => {
                self.album_pages.ask().map(|offset| Req::Albums { order: orders.album, favorites: self.albums_favorites, filter: self.albums_filter.clone(), offset })
            }
            View::Songs if self.songs_sel.at + 50 >= kept => {
                self.song_pages.ask().map(|offset| Req::Songs { sort: orders.song.clone(), starred: self.songs_favorites, filter: self.songs_kept(), offset })
            }
            _ => None,
        };
        ask.map(|r| self.req(r))
    }

    /// The read of what Albums' or Songs' Filter offers, where it is not read yet.
    fn facets_req(&self, view: View) -> Option<Req> {
        let albums = match view {
            View::Albums if self.albums_facets.is_none() => true,
            View::Songs if self.songs_facets.is_none() => false,
            _ => return None,
        };
        Some(self.req(Req::LibraryFacets { albums }))
    }

    /// Takes the answer `r` to `req`, one of these lists' reads (its inner read, for a page's).
    fn took(&mut self, req: Req, r: Result<Data, String>, orders: &Orders) -> Took {
        match (req, r) {
            // An order or filter left since is not shown.
            (Req::Albums { order, favorites, ref filter, .. }, _) if (order, favorites, filter) != (orders.album, self.albums_favorites, &self.albums_filter) => Took::Stale,
            (Req::Albums { order, favorites, filter, offset }, Ok(Data::Albums(v))) => {
                // The Library's favorites alone are read whole from the server; a page's from the index.
                let whole = favorites && filter.is_empty() && self.scope.is_none();
                if !self.album_pages.answered(&offset, nori_core::browse::next_album_page(order.sort, whole, offset, ALBUM_PAGE, v.len() as u32)) {
                    return Took::Stale;
                }
                let mut next = Vec::new();
                if self.albums.page_in(offset, v, self.album_pages.more()) {
                    next.extend(self.album_pages.ask().map(|offset| self.req(Req::Albums { order, favorites, filter: filter.clone(), offset })));
                }
                self.album_shelves = if order.sort == AlbumSort::ArtistRows { nori_core::browse::artist_rows(self.albums.ready().cloned().unwrap_or_default()) } else { Vec::new() };
                Took::Listed(View::Albums, next)
            }
            (Req::Albums { offset, .. }, Err(e)) => {
                self.album_pages.failed(&offset);
                // A later page's failure keeps what is listed; scrolling on asks for it again.
                if offset == 0 {
                    self.albums.fail(e);
                }
                Took::Kept
            }
            (Req::Artists, Ok(Data::Artists(v))) => {
                self.artists = Load::Ready(v);
                Took::Listed(View::Artists, Vec::new())
            }
            (Req::Artists, Err(e)) => {
                self.artists.fail(e);
                Took::Kept
            }
            (Req::Songs { ref sort, starred, ref filter, .. }, _) if (sort, starred, filter) != (&orders.song, self.songs_favorites, &self.songs_kept()) => Took::Stale,
            (Req::Songs { offset, .. }, Ok(Data::Songs(v, exhausted))) => {
                if !self.song_pages.answered(&offset, (!exhausted).then_some(offset + v.len() as u32)) {
                    return Took::Stale;
                }
                let mut next = Vec::new();
                if self.songs.page_in(offset, v, self.song_pages.more()) {
                    let (sort, starred, filter) = (orders.song.clone(), self.songs_favorites, self.songs_kept());
                    next.extend(self.song_pages.ask().map(|offset| self.req(Req::Songs { sort, starred, filter, offset })));
                }
                Took::Listed(View::Songs, next)
            }
            (Req::Songs { offset, .. }, Err(e)) => {
                self.song_pages.failed(&offset);
                if offset == 0 {
                    self.songs.fail(e);
                }
                Took::Kept
            }
            (Req::LibraryFacets { albums }, Ok(Data::LibraryFacets(facets))) => {
                if albums {
                    self.albums_facets = Some(facets);
                } else {
                    self.songs_facets = Some(facets);
                }
                Took::Kept
            }
            _ => Took::Stale,
        }
    }
}

/// A list's filter, typed after `/`: its text, and whether keys go to it. A row stays when the core's `Find`
/// keeps it; a long playlist offers one (`pages::filter_offered`), the library's lists always, as Android's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    pub text: String,
    pub typing: bool,
}

impl Filter {
    /// Typed into, or holding words.
    pub fn shown(&self) -> bool {
        self.typing || !self.text.is_empty()
    }

    /// The places in `songs` it keeps.
    pub fn songs(&self, songs: &[Song]) -> Vec<usize> {
        let find = nori_core::pages::Find::new(&self.text);
        (0..songs.len()).filter(|&i| find.keeps_song(&songs[i])).collect()
    }

    /// The places in `songs` it keeps, in the order `places` shows them (a playlist's).
    pub fn songs_in(&self, songs: &[Song], places: &[u32]) -> Vec<usize> {
        let find = nori_core::pages::Find::new(&self.text);
        places.iter().map(|&i| i as usize).filter(|&i| find.keeps_song(&songs[i])).collect()
    }

}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ranking {
    Songs,
    Artists,
    Albums,
    Genres,
}

impl Ranking {
    pub const ALL: [Ranking; 4] = [Self::Songs, Self::Artists, Self::Albums, Self::Genres];

    pub fn len(self, st: &nori_core::ListeningStats) -> usize {
        match self {
            Self::Songs => st.top_songs.len(),
            Self::Artists => st.top_artists.len(),
            Self::Albums => st.top_albums.len(),
            Self::Genres => st.top_genres.len(),
        }
    }
}

/// The listening stats (from History): how far back and whose plays they count, how the server account's
/// plays stood once asked for (once a visit), what was read, and the line the page is scrolled to.
pub struct Stats {
    pub period: nori_core::browse::StatsPeriod,
    pub source: nori_core::browse::StatsSource,
    pub server: Option<nori_core::browse::ServerHistory>,
    pub page: Load<Box<nori_core::browse::StatsPage>>,
    pub ranking: Ranking,
    pub expanded: bool,
    pub sel: Sel,
    /// The lines it scrolls through, from the last frame.
    pub room: usize,
}

impl Default for Stats {
    fn default() -> Self {
        Stats { period: nori_core::browse::StatsPeriod::OPENED, source: nori_core::browse::StatsSource::Device, server: None, page: Load::Idle, ranking: Ranking::Songs, expanded: false, sel: Sel::default(), room: 1 }
    }
}

impl Stats {
    pub fn shown(&self, len: usize) -> usize {
        if self.expanded { len } else { len.min(5) }
    }

    fn choose(&mut self, rank: Ranking) {
        self.ranking = rank;
        self.expanded = false;
        self.sel = Sel::default();
    }

    fn next_ranking(&mut self) {
        let Some(page) = self.page.ready() else { return };
        let next = Ranking::ALL.into_iter().cycle().skip_while(|r| *r != self.ranking).skip(1).take(Ranking::ALL.len()).find(|r| r.len(&page.stats) > 0);
        if let Some(rank) = next {
            self.choose(rank);
        }
    }

    pub fn dated(&self) -> bool {
        self.page.ready().is_none_or(|page| page.dated)
    }

    /// The read of what is chosen; the server account's new plays are asked for the first time they show.
    fn req(&self) -> Req {
        let sync = self.source == nori_core::browse::StatsSource::ServerAccount && self.server.is_none();
        Req::Stats { period: self.period, source: self.source, sync }
    }
}

/// A line of an artist's page that lists albums: a shelf's name (index into its release groups), or an
/// album under it; then the similar artists' heading and each of them (index into `ArtistAbout::similar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistLine {
    Shelf(usize),
    Album(usize),
    Similar,
    SimilarArtist(usize),
}

/// An artist's albums under their shelves (`pages::release_groups`), then the similar artists of its about
/// part; none for an artist listing songs.
pub fn artist_lines(d: &ArtistDetail, about: Option<&ArtistAbout>) -> Vec<ArtistLine> {
    if d.albums.is_empty() {
        return Vec::new();
    }
    let similar = about.map_or(0, |a| a.similar.len());
    let shelves = d.groups.iter().enumerate().flat_map(|(k, g)| std::iter::once(ArtistLine::Shelf(k)).chain(g.albums.iter().map(|i| ArtistLine::Album(*i as usize))));
    let similar = (similar > 0).then_some(ArtistLine::Similar).into_iter().chain((0..similar).map(ArtistLine::SimilarArtist));
    shelves.chain(similar).collect()
}

/// The pages an artist's about part links to, with their names.
pub fn about_links(a: &ArtistAbout) -> Vec<(&'static str, &str)> {
    [(crate::text::LAST_FM, &a.last_fm), (crate::text::MUSICBRAINZ, &a.musicbrainz)].into_iter().filter_map(|(name, url)| Some((name, url.as_deref()?))).collect()
}

/// The selected thing that item actions (open, enqueue, star...) apply to.
#[derive(Debug, Clone)]
pub enum Item {
    /// The songs of the list it is in, shared by all of the list's entries, and its place among them.
    Song(Arc<[Song]>, usize),
    Album(Album),
    DownloadedAlbum(Album),
    DownloadedArtist(Artist),
    DownloadedPlaylist(Playlist),
    Artist(Artist),
    Playlist(Playlist),
    Mix(MixTile),
    Genre(nori_core::browse::GenreTile),
    Decade(nori_core::browse::Decade),
    Folder(Artist),
}

impl Item {
    /// Each song of a list as an entry that plays the list from it.
    pub fn songs(songs: Vec<Song>) -> impl Iterator<Item = Item> {
        let songs: Arc<[Song]> = songs.into();
        (0..songs.len()).map(move |i| Item::Song(songs.clone(), i))
    }

    pub fn entry(&self) -> Entry<'_> {
        match self {
            Item::Song(songs, at) => Entry::Song(&songs[*at]),
            Item::Album(a) | Item::DownloadedAlbum(a) => Entry::Album(a),
            Item::Artist(a) | Item::DownloadedArtist(a) => Entry::Artist(a),
            Item::Playlist(p) => Entry::Playlist(p),
            Item::DownloadedPlaylist(p) => Entry::DownloadedPlaylist(p),
            Item::Mix(m) => Entry::Mix(m),
            Item::Genre(g) => Entry::Genre(g),
            Item::Decade(d) => Entry::Decade(d),
            Item::Folder(f) => Entry::Folder(f),
        }
    }
}

/// An entry as its row draws it: borrowed, as every frame draws them all.
#[derive(Clone, Copy)]
pub enum Entry<'a> {
    Song(&'a Song),
    Album(&'a Album),
    Artist(&'a Artist),
    Playlist(&'a Playlist),
    DownloadedPlaylist(&'a Playlist),
    Mix(&'a MixTile),
    Genre(&'a nori_core::browse::GenreTile),
    Decade(&'a nori_core::browse::Decade),
    Folder(&'a Artist),
}

impl Entry<'_> {
    /// What finds a song, album, artist or playlist again in a list that changed.
    fn key(self) -> Option<(nori_plugins::ItemKind, nori_core::ItemKey)> {
        use nori_core::Keyed;
        use nori_plugins::ItemKind;
        Some(match self {
            Entry::Song(s) => (ItemKind::Song, s.key()),
            Entry::Album(a) => (ItemKind::Album, a.key()),
            Entry::Artist(a) => (ItemKind::Artist, a.key()),
            Entry::Playlist(p) => (ItemKind::Playlist, p.key()),
            _ => return None,
        })
    }
}

/// A shelf of the All page as this client lists it: the section its heading opens, and its first entries
/// ([`HOME_ENTRIES`], as Home lists its shelves).
#[derive(Debug, Clone)]
pub struct AllShelf {
    pub section: LibrarySection,
    pub items: Vec<Item>,
}

/// The All page's shelves as entries to open and play.
pub(crate) fn all_shelves(shelves: Vec<nori_core::overview::LibraryShelf>) -> Vec<AllShelf> {
    use nori_core::overview::LibraryShelfItems as S;
    shelves
        .into_iter()
        .map(|s| {
            let mut items: Vec<Item> = match s.items {
                S::Playlists { v } => v.into_iter().map(Item::Playlist).collect(),
                S::Albums { v } => v.into_iter().map(Item::Album).collect(),
                S::Artists { v } => v.into_iter().map(Item::Artist).collect(),
                S::Songs { mut v } => {
                    v.truncate(HOME_ENTRIES);
                    Item::songs(v).collect()
                }
                S::Genres { v } => v.into_iter().map(Item::Genre).collect(),
                S::Decades { v } => v.into_iter().map(Item::Decade).collect(),
            };
            items.truncate(HOME_ENTRIES);
            AllShelf { section: s.section, items }
        })
        .collect()
}

/// The library section `section`'s view in this client, if it lists it.
pub fn section_view(section: LibrarySection) -> Option<View> {
    match section {
        LibrarySection::All => Some(View::All),
        LibrarySection::Albums => Some(View::Albums),
        LibrarySection::Artists => Some(View::Artists),
        LibrarySection::Songs => Some(View::Songs),
        LibrarySection::Playlists => Some(View::Playlists),
        LibrarySection::Genres => Some(View::Genres),
        LibrarySection::Folders => Some(View::Folders),
        LibrarySection::Radio => Some(View::Radio),
        _ => None,
    }
}

/// One of Home's shelves: its title, its entries, and the library's row it is (none for a source's own or a
/// plugin's).
#[derive(Debug, Clone)]
pub struct Shelf {
    pub title: String,
    pub items: Vec<Item>,
    pub row: Option<HomeRow>,
}

/// The home page: the queue another device left, For you, then its shelves, each a heading and its first
/// entries.
#[derive(Default)]
pub struct Home {
    /// Offline mode: the shelves are the downloads alone, and the first line says so with Turn off.
    pub offline: bool,
    /// Indexed like the session's Home rows, or a source's feed; None until loaded.
    pub shelves: Load<Vec<Option<Shelf>>>,
    pub filters: Vec<nori_core::home::HomeFilter>,
    pub selected: Option<nori_core::home::HomeFilter>,
    pub filtered: Option<Vec<Option<Shelf>>>,
    /// For you: the favorites, then the mixes.
    pub mixes: Vec<MixTile>,
    /// The queue left on the server, offered to carry on here (`Client::queue_offer`).
    pub offer: Offered,
    /// Selection over [`Home::lines`].
    pub sel: Sel,
    /// What plugins put on Home as it was last read (`Plugins::home_rev`).
    pub rev: u64,
}

/// How many of a shelf's entries Home lists; its heading opens all of them.
pub const HOME_ENTRIES: usize = 5;

/// Which of Home's shelves: For you, or a row by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfAt {
    ForYou,
    Row(usize),
}

/// A line of Home: the queue offered, a shelf's heading, one of its entries, or the gap before the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeLine {
    /// Offline mode on: what Home holds, Enter turning it off.
    Offline,
    Offer,
    Filters,
    Shelf(ShelfAt),
    Entry(ShelfAt, usize),
    Gap,
}

impl Home {
    fn rows(&self) -> &[Option<Shelf>] {
        if self.selected.is_some() {
            return self.filtered.as_deref().unwrap_or_default();
        }
        self.shelves.ready().map_or(&[], Vec::as_slice)
    }

    /// A shelf's title and entries; For you's are the mixes.
    pub fn shelf(&self, at: ShelfAt) -> Option<(String, Vec<Item>)> {
        match at {
            ShelfAt::ForYou => Some((crate::text::for_you().to_string(), self.mixes.iter().cloned().map(Item::Mix).collect())),
            ShelfAt::Row(i) => self.rows().get(i)?.as_ref().map(|s| (s.title.clone(), s.items.clone())),
        }
    }

    /// A shelf's title.
    pub fn title(&self, at: ShelfAt) -> &str {
        match at {
            ShelfAt::ForYou => crate::text::for_you(),
            ShelfAt::Row(i) => self.rows().get(i).and_then(|r| r.as_ref()).map_or("", |s| &s.title),
        }
    }

    /// Entry `n` of a shelf.
    pub fn entry(&self, at: ShelfAt, n: usize) -> Option<Entry<'_>> {
        match at {
            ShelfAt::ForYou => self.mixes.get(n).map(Entry::Mix),
            ShelfAt::Row(i) => self.rows().get(i)?.as_ref()?.items.get(n).map(Item::entry),
        }
    }

    /// How many entries a shelf has.
    pub fn count(&self, at: ShelfAt) -> usize {
        match at {
            ShelfAt::ForYou => self.mixes.len(),
            ShelfAt::Row(i) => self.rows().get(i).and_then(|r| r.as_ref()).map_or(0, |s| s.items.len()),
        }
    }

    pub fn lines(&self) -> Vec<HomeLine> {
        let mut out = Vec::new();
        if self.offline {
            out.push(HomeLine::Offline);
        } else if self.offer.shown().is_some() {
            out.push(HomeLine::Offer);
        }
        if !self.filters.is_empty() {
            out.push(HomeLine::Filters);
        }
        let shelves = std::iter::once(ShelfAt::ForYou).filter(|_| self.selected.is_none()).chain((0..self.rows().len()).map(ShelfAt::Row));
        for at in shelves.filter(|at| self.count(*at) > 0) {
            if !out.is_empty() {
                out.push(HomeLine::Gap);
            }
            out.push(HomeLine::Shelf(at));
            out.extend((0..self.count(at).min(HOME_ENTRIES)).map(|n| HomeLine::Entry(at, n)));
        }
        out
    }

    /// The selected line.
    pub fn line(&self) -> Option<HomeLine> {
        self.lines().get(self.sel.at).copied()
    }

    /// The entry selected.
    pub fn item(&self) -> Option<Item> {
        match self.line()? {
            HomeLine::Entry(ShelfAt::ForYou, n) => self.mixes.get(n).cloned().map(Item::Mix),
            HomeLine::Entry(ShelfAt::Row(i), n) => self.rows().get(i)?.as_ref()?.items.get(n).cloned(),
            _ => None,
        }
    }

    /// Takes the shelves read. A plugin's comes seconds after the others and between them, so past the first
    /// line the selection stays on its shelf and entry.
    fn show(&mut self, shelves: Vec<Option<Shelf>>) {
        let was = self.sel.at;
        let on = match self.line().filter(|_| was > 0) {
            Some(HomeLine::Shelf(ShelfAt::Row(i))) => Some((i, None)),
            Some(HomeLine::Entry(ShelfAt::Row(i), n)) => Some((i, Some(n))),
            _ => None,
        };
        let on = on.and_then(|(i, n)| {
            let s = self.rows().get(i)?.as_ref()?;
            Some((s.row, s.title.clone(), n, n.and_then(|n| s.items.get(n)?.entry().key())))
        });
        self.shelves = Load::Ready(shelves);
        let to = on.and_then(|(row, title, n, key)| {
            let i = self.rows().iter().position(|s| s.as_ref().is_some_and(|s| s.row == row && s.title == title))?;
            let line = match n {
                None => HomeLine::Shelf(ShelfAt::Row(i)),
                Some(n) => {
                    let items = &self.rows()[i].as_ref()?.items;
                    let same = items.iter().take(HOME_ENTRIES).position(|item| key.is_some() && item.entry().key() == key);
                    HomeLine::Entry(ShelfAt::Row(i), same.unwrap_or(n))
                }
            };
            self.lines().iter().position(|l| *l == line)
        });
        if let Some(to) = to {
            self.sel.moved_to(to);
        }
        self.settle(true);
    }

    /// Moves the selection off a gap in direction `down`.
    fn settle(&mut self, down: bool) {
        let lines = self.lines();
        if lines.get(self.sel.at) == Some(&HomeLine::Gap) {
            self.sel.at = if down && self.sel.at + 1 < lines.len() { self.sel.at + 1 } else { self.sel.at.saturating_sub(1) };
        }
    }
}

pub struct Library {
    /// A library change arrived behind the player or a detail page.
    refresh_on_return: bool,
    /// Its Albums, Artists and Songs lists.
    pub lists: Lists,
    /// The albums' order.
    pub album_order: AlbumOrder,
    /// The filter over the section open.
    pub find: Filter,
    pub playlists: Load<Vec<Playlist>>,
    /// Index in `playlists` where shared playlists begin (`== len` when there are none).
    pub playlists_shared_at: usize,
    pub genres: Load<Vec<nori_core::browse::GenreTile>>,
    pub genres_sel: Sel,
    pub folders: Load<Vec<Artist>>,
    pub folders_sel: Sel,
    pub stations: Load<Vec<nori_core::RadioStation>>,
    pub stations_sel: Sel,
    /// The artists' order (`browse::artist_sorts`).
    pub artist_sort: nori_core::browse::ArtistSort,
    /// The playlists' order (`browse::playlist_sorts`).
    pub playlist_sort: nori_core::browse::PlaylistSort,
    /// The songs' order, one of `browse::song_sorts`.
    pub song_sort: String,
    pub playlists_sel: Sel,
    /// The All list.
    pub all: Load<Vec<AllShelf>>,
    pub all_sel: Sel,
    /// The All page's shuffle, drawn anew each time the page is opened, so a refresh keeps it.
    pub all_seed: u64,
    pub library_sort: LibrarySort,
    pub library_reversed: bool,
    /// The starred songs.
    pub favorites: Load<Vec<Song>>,
    pub favorites_sel: Sel,
    /// What this device played, newest first, a page after the place the last one ended.
    pub history: Load<Vec<HistoryEntry>>,
    pub history_pages: Paged<Option<HistoryAfter>>,
    pub history_sel: Sel,
    /// What the downloads weigh, once weighed.
    pub downloads_bytes: Option<i64>,
}

impl Library {
    /// The orders its lists and those of genres' and decades' pages list in.
    pub fn orders(&self) -> Orders {
        Orders { album: self.album_order, song: self.song_sort.clone() }
    }
}

impl Default for Library {
    fn default() -> Self {
        Library {
            refresh_on_return: false,
            lists: Lists::default(),
            album_order: AlbumOrder::saved(Default::default(), false),
            find: Filter::default(),
            artist_sort: nori_core::browse::artist_sort_saved(Default::default()),
            playlists: Load::Idle,
            playlists_shared_at: 0,
            playlist_sort: nori_core::browse::playlist_sort_saved(Default::default()),
            genres: Load::Idle,
            genres_sel: Sel::default(),
            folders: Load::Idle,
            folders_sel: Sel::default(),
            stations: Load::Idle,
            stations_sel: Sel::default(),
            song_sort: nori_core::browse::song_sort_saved(Default::default()),
            playlists_sel: Sel::default(),
            all: Load::Idle,
            all_sel: Sel::default(),
            all_seed: 0,
            library_sort: nori_core::browse::library_sort_saved(Default::default()),
            library_reversed: false,
            favorites: Load::Idle,
            favorites_sel: Sel::default(),
            history: Load::Idle,
            history_pages: Paged::new(None),
            history_sel: Sel::default(),
            downloads_bytes: None,
        }
    }
}

/// A place the library keeps, on the row above its sections' chips; or shuffling the section, its first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Favorites,
    Downloads,
    History,
    /// The shown list shuffled: random albums, or every song.
    Shuffle,
    /// A radio station added, over the stations.
    NewStation,
}

/// A line of a library section: a place, the gap after them, an artist's shelf in Artist order (by the
/// index of its first album), or an entry of the section by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibLine {
    Place(Place),
    Gap,
    Shelf(usize),
    /// A shelf's heading on the All page, by its place: it opens its section.
    Section(usize),
    /// Section heading on the Playlists page (`false`: My playlists, `true`: Shared playlists).
    PlaylistSection(bool),
    Entry(usize),
}

#[derive(Default)]
pub struct Search {
    pub text: String,
    pub editing: bool,
    pub view: Option<SearchView>,
    /// Selection over `rows()`, titles included.
    pub sel: Sel,
    /// When to query the server, once typing pauses.
    pub ask_at: Option<Instant>,
    /// What the field offers before anything is typed.
    pub browse: Option<SearchBrowse>,
}

/// What an empty search offers, as Android's: the recent searches, then ways in that need no words, the
/// library's biggest genres and its decades.
#[derive(Default)]
pub struct SearchBrowse {
    pub recent: Vec<String>,
    pub genres: Vec<nori_core::browse::GenreTile>,
    pub decades: Vec<nori_core::browse::Decade>,
}

/// A search result row: a section's title (with its count) or an item.
pub enum SearchRow<'a> {
    Title(SearchTitle, usize),
    /// The heading of what a plugin found, in the plugin's words, with its count.
    Group(&'a nori_core::search::SearchGroup, usize),
    Song(&'a Song),
    Album(&'a Album),
    Artist(&'a Artist),
    Playlist(&'a Playlist),
    /// A search made before, searched again.
    Recent(&'a str),
    Genre(&'a nori_core::browse::GenreTile),
    /// The way to every genre.
    AllGenres,
    Decade(&'a nori_core::browse::Decade),
    /// The server's next page of the kind picked, on its way.
    LoadingMore,
}

impl SearchRow<'_> {
    fn heading(&self) -> bool {
        matches!(self, SearchRow::Title(..) | SearchRow::Group(..))
    }

    fn key(&self) -> Option<(nori_plugins::ItemKind, nori_core::ItemKey)> {
        match self {
            SearchRow::Song(s) => Entry::Song(s).key(),
            SearchRow::Album(a) => Entry::Album(a).key(),
            SearchRow::Artist(a) => Entry::Artist(a).key(),
            SearchRow::Playlist(p) => Entry::Playlist(p).key(),
            _ => None,
        }
    }
}

/// A section of the search's results (the top result, or a kind's), or of what an empty search offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTitle {
    Top,
    Kind(nori_core::search::SearchKind),
    Recent,
    Genres,
    Decades,
}

impl Search {
    pub fn dimmed(&self, row: &SearchRow<'_>) -> bool {
        self.view.as_ref().is_some_and(|v| v.library_only) && match row {
            SearchRow::Song(s) => s.is_external,
            SearchRow::Artist(a) => a.is_external,
            SearchRow::Album(a) => a.is_external,
            SearchRow::Playlist(p) => nori_core::is_provider_id(&p.id),
            _ => false,
        }
    }

    /// The results as one list, as the core laid them out: on All the top result, then the songs beside
    /// it and a row of each other kind, each under its title; with a kind picked, all of that kind. Below
    /// them what each plugin found, whatever became of the server's answer.
    /// Before anything is typed: the recent searches, the biggest genres and a way to all of them, the
    /// decades.
    pub fn rows(&self) -> Vec<SearchRow<'_>> {
        use nori_core::search::SearchKind;
        let mut out = Vec::new();
        if self.text.trim().is_empty() {
            let Some(b) = &self.browse else { return out };
            if !b.recent.is_empty() {
                out.push(SearchRow::Title(SearchTitle::Recent, b.recent.len()));
                out.extend(b.recent.iter().map(|q| SearchRow::Recent(q)));
            }
            if !b.genres.is_empty() {
                out.push(SearchRow::Title(SearchTitle::Genres, b.genres.len()));
                out.extend(b.genres.iter().map(SearchRow::Genre));
                out.push(SearchRow::AllGenres);
            }
            if !b.decades.is_empty() {
                out.push(SearchRow::Title(SearchTitle::Decades, b.decades.len()));
                out.extend(b.decades.iter().map(SearchRow::Decade));
            }
            return out;
        }
        let Some(v) = self.view.as_ref() else { return out };
        if let Some(r) = v.answer.result() {
            let item = |kind: SearchKind, at: u32| {
                let at = at as usize;
                match kind {
                    SearchKind::Songs => SearchRow::Song(&r.songs[at]),
                    SearchKind::Albums => SearchRow::Album(&r.albums[at]),
                    SearchKind::Artists => SearchRow::Artist(&r.artists[at]),
                    SearchKind::Playlists => SearchRow::Playlist(&r.playlists[at]),
                }
            };
            if let Some(t) = v.layout.top {
                out.push(SearchRow::Title(SearchTitle::Top, 1));
                out.push(item(t.kind, t.at));
            }
            for s in &v.layout.sections {
                out.push(SearchRow::Title(SearchTitle::Kind(s.kind), s.items.len()));
                out.extend(s.items.iter().map(|&at| item(s.kind, at)));
            }
            if v.kind.is_some() && v.loading_more == v.kind {
                out.push(SearchRow::LoadingMore);
            }
        }
        for g in &v.groups {
            let (r, title) = (&g.result, out.len());
            out.extend(r.songs.iter().map(SearchRow::Song));
            out.extend(r.albums.iter().map(SearchRow::Album));
            out.extend(r.artists.iter().map(SearchRow::Artist));
            out.extend(r.playlists.iter().map(SearchRow::Playlist));
            out.insert(title, SearchRow::Group(g, out.len() - title));
        }
        out
    }

    /// Takes the view the core gives. Results may still come above a plugin's group, so a selection moved
    /// into one stays on its item; the first row stays the first, for the best answer.
    pub(crate) fn show(&mut self, view: SearchView) {
        let on = self.group_item();
        self.view = Some(view);
        if let Some(to) = on.and_then(|on| {
            let rows = self.rows();
            let title = rows.iter().position(|r| matches!(r, SearchRow::Group(g, _) if g.plugin == on.0))?;
            let own = rows[title + 1..].iter().take_while(|r| !r.heading()).position(|r| r.key().as_ref() == Some(&on.1))?;
            Some(title + 1 + own)
        }) {
            self.sel.moved_to(to);
        }
        self.settle(true);
    }

    /// The plugin's item selected, by its plugin and its key; None on the first row that can be.
    fn group_item(&self) -> Option<(String, (nori_plugins::ItemKind, nori_core::ItemKey))> {
        self.view.as_ref().filter(|v| !v.groups.is_empty())?;
        let rows = self.rows();
        let above = rows.get(..self.sel.at)?;
        above.iter().find(|r| !r.heading() && !self.dimmed(r))?;
        let plugin = above.iter().rev().find_map(|r| match r {
            SearchRow::Group(g, _) => Some(g.plugin.clone()),
            _ => None,
        })?;
        Some((plugin, rows.get(self.sel.at)?.key()?))
    }

    /// The kind chip `by` chips on from the one lit (All first), clamped at the ends; None when there is
    /// no other.
    pub fn chip_step(&self, by: isize) -> Option<Option<nori_core::search::SearchKind>> {
        let v = self.view.as_ref()?;
        let chips: Vec<Option<nori_core::search::SearchKind>> = std::iter::once(None).chain(v.kinds.iter().copied().map(Some)).collect();
        let at = chips.iter().position(|c| *c == v.kind)? as isize;
        let to = (at + by).clamp(0, chips.len() as isize - 1) as usize;
        (to != at as usize).then_some(chips[to])
    }

    /// The kind picked whose next page to ask for: the selection is within a screen of its end, as the
    /// Library's lists page, and the server has more of it. The plugins' groups below it have no pages.
    pub fn more_due(&self) -> Option<nori_core::search::SearchKind> {
        const AHEAD: usize = 30;
        let v = self.view.as_ref()?;
        let kind = v.kind.filter(|k| v.more_to_load.contains(k) && v.loading_more.is_none())?;
        let rows = self.rows();
        let end = rows.iter().position(|r| matches!(r, SearchRow::Group(..))).unwrap_or(rows.len());
        (self.sel.at < end && self.sel.at + AHEAD >= end).then_some(kind)
    }

    /// Skip headings and grayed results, including a whole section of them at either end.
    pub(crate) fn settle(&mut self, down: bool) {
        let rows = self.rows();
        let selectable = |&i: &usize| rows.get(i).is_some_and(|row| !row.heading() && !matches!(row, SearchRow::LoadingMore) && !self.dimmed(row));
        let at = self.sel.at.min(rows.len().saturating_sub(1));
        let before = || (0..=at).rev().find(selectable);
        let after = || (at..rows.len()).find(selectable);
        self.sel.at = if down { after().or_else(before) } else { before().or_else(after) }.unwrap_or(at);
    }
}

/// The login form.
#[derive(Default)]
pub struct Login {
    /// The profile as the form has it, from its kind's choice on (its id too, which a client certificate
    /// is kept by).
    pub typed: SavedServer,
    /// The extra headers as typed, one per line.
    pub headers: String,
    pub focus: LoginLine,
    /// Its Advanced lines show.
    pub advanced: bool,
    /// Selection in the saved servers list.
    pub sel: Sel,
    /// Whether the saved servers list has the keys.
    pub on_list: bool,
    /// The page shown and the profile on its way (the core's).
    pub flow: AddFlow,
    /// Selection among the first screen's providers ([`App::provider_lines`]).
    pub choice: Sel,
    /// The saved profile the form changes, opened from its menu; None for a new one.
    pub editing: Option<String>,
}

/// The first run's questions (the core's `setup_steps`), over the app once the install's first profile
/// is in.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub steps: Vec<SetupStep>,
    /// The page shown, as an index into `steps`.
    pub at: usize,
    /// The answer given to each question, its check and what the preview shows.
    pub answers: Vec<(SetupStep, SetupAnswer)>,
    /// The line with the keys: an answer, then Continue; on the look, each setting row, then Start
    /// listening.
    pub line: usize,
    /// The pairing page alone, after the update that made devices pair.
    pub update: bool,
}

impl Setup {
    pub fn step(&self) -> SetupStep {
        self.steps[self.at]
    }

    /// The answer given to `step`, if it was answered.
    pub fn answered(&self, step: SetupStep) -> Option<SetupAnswer> {
        self.answers.iter().find(|(s, _)| *s == step).map(|(_, a)| *a)
    }
}

/// Rows shared by keyboard navigation, mouse hits and the first-run picker.
pub enum WelcomeLine {
    Source(WelcomeSource),
    Unavailable(WelcomeService),
    Checking,
    Retry(nori_plugins::RepoProblem),
    More { selected: usize },
}

/// A line of the first screen.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderLine {
    /// A kind a profile can be of: nori's own or a plugin's that is on.
    Kind(ServerKind),
    /// A plugin a repo offers that isn't on: quiet.
    Offered { id: String, name: String },
    /// An empty group, named as asked, once there are profiles to put in it.
    NewGroup,
}

/// A line of the login form the keys are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginLine {
    /// A field the core lists for the kind ([`login_option`] says how it takes the keys).
    Field(nori_core::providers::FormField),
    /// The Advanced head, which folds its lines away and back.
    Advanced,
}

impl Default for LoginLine {
    fn default() -> Self {
        LoginLine::Field(nori_core::providers::FormField::Address)
    }
}

/// How a login field takes the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginOption {
    /// Typed into; `hidden`, drawn as dots.
    Text { hidden: bool },
    /// Lines of text: Enter starts another.
    Lines,
    /// On or off.
    Switch,
    /// Opens a popup of its own (the proxy's, the client certificate's).
    Entry,
}

pub fn login_option(what: nori_core::providers::FormField) -> LoginOption {
    use nori_core::providers::FormField::*;
    match what {
        Password | JamPassword => LoginOption::Text { hidden: true },
        Name | Address | User | JamUser | SecondAddress | ApiKey => LoginOption::Text { hidden: false },
        Headers => LoginOption::Lines,
        LegacyAuth | SelfSigned | WifiOnly => LoginOption::Switch,
        ClientCert | Proxy | Folders => LoginOption::Entry,
    }
}

impl Login {
    /// The text of field `what` as typed; None for one that isn't typed into.
    pub fn text(&self, what: nori_core::providers::FormField) -> Option<&String> {
        use nori_core::providers::FormField::*;
        let p = &self.typed;
        Some(match what {
            Name => &p.name,
            Address => &p.url,
            User => &p.user,
            Password => &p.password,
            JamUser => &p.jam_user,
            JamPassword => &p.jam_password,
            SecondAddress => &p.alt_url,
            ApiKey => &p.api_key,
            Headers => &self.headers,
            LegacyAuth | SelfSigned | WifiOnly | ClientCert | Proxy | Folders => return None,
        })
    }

    fn text_mut(&mut self, what: nori_core::providers::FormField) -> Option<&mut String> {
        use nori_core::providers::FormField::*;
        let p = &mut self.typed;
        Some(match what {
            Name => &mut p.name,
            Address => &mut p.url,
            User => &mut p.user,
            Password => &mut p.password,
            JamUser => &mut p.jam_user,
            JamPassword => &mut p.jam_password,
            SecondAddress => &mut p.alt_url,
            ApiKey => &mut p.api_key,
            Headers => &mut self.headers,
            LegacyAuth | SelfSigned | WifiOnly | ClientCert | Proxy | Folders => return None,
        })
    }

    /// Switch `what`'s state; None for one that isn't a switch.
    pub fn switch(&self, what: nori_core::providers::FormField) -> Option<bool> {
        use nori_core::providers::FormField::*;
        match what {
            LegacyAuth => Some(self.typed.legacy_auth),
            SelfSigned => Some(self.typed.allow_self_signed),
            WifiOnly => Some(self.typed.wifi_only),
            _ => None,
        }
    }

    fn switched(&mut self, what: nori_core::providers::FormField) {
        use nori_core::providers::FormField::*;
        let p = &mut self.typed;
        match what {
            LegacyAuth => p.legacy_auth = !p.legacy_auth,
            SelfSigned => p.allow_self_signed = !p.allow_self_signed,
            WifiOnly => p.wifi_only = !p.wifi_only,
            _ => {}
        }
    }
}

/// The proxy's popup over the login form: its address, user and password as typed, the one the keys
/// are on, and what the core found wrong with them on Enter.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProxyDraft {
    pub fields: [String; 3],
    pub focus: usize,
    pub error: Option<nori_core::proxy::ProxyError>,
}

pub const PROXY_FIELDS: [&str; 3] = ["SOCKS5 address", "User", "Password"];

/// The client certificate's popup over the login form: the path of its .p12 file and its password as
/// typed, the one the keys are on, and what was wrong on Enter; `busy` while the file is read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CertDraft {
    pub fields: [String; 2],
    pub focus: usize,
    pub error: Option<CertWrong>,
    pub busy: bool,
}

/// Why the certificate's popup did not take what was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertWrong {
    /// No file named, and none set.
    NoFile,
    Refused(nori_core::cert::CertError),
}

pub const CERT_FIELDS: [&str; 2] = ["File (.p12)", "Password"];

/// Playback state for drawing; position extrapolated from `at`.
#[derive(Debug, Clone, Copy)]
pub struct Now {
    pub state: State,
    pub position_ms: i64,
    pub at: Instant,
    /// Paused while the music heard fades out: the place runs on until then.
    pub fading_until: Option<Instant>,
    pub speed: f32,
    pub mixing: bool,
    pub mix_in_ms: Option<i64>,
    pub mix_out: Option<nori_engine::MixSpan>,
    pub buffering: bool,
}

impl Default for Now {
    fn default() -> Self {
        Now { state: State::Idle, position_ms: 0, at: Instant::now(), fading_until: None, speed: 1.0, mixing: false, mix_in_ms: None, mix_out: None, buffering: false }
    }
}

impl Now {
    pub fn position(&self, now: Instant) -> i64 {
        let on = MusicClock::read();
        self.position_ms + (nori_engine::run_ms(self.state, self.buffering, on.moment(self.at), self.fading_until.map(|u| on.moment(u)), on.moment(now)) * self.speed as f64) as i64
    }

    pub fn runs(&self, now: Instant) -> bool {
        let on = MusicClock::read();
        nori_engine::runs(self.state, self.buffering, self.fading_until.map(|u| on.moment(u)), on.moment(now))
    }
}

/// The engine's music clock ([`nori_engine::Moment`]) and this app's `Instant`s, read at one moment: off
/// Android, where this runs, both are the machine's monotonic clock.
#[derive(Clone, Copy)]
pub struct MusicClock {
    instant: Instant,
    moment: nori_engine::Moment,
}

impl MusicClock {
    pub fn read() -> MusicClock {
        MusicClock { instant: Instant::now(), moment: nori_engine::Moment::now() }
    }

    pub fn moment(self, i: Instant) -> nori_engine::Moment {
        match i.checked_duration_since(self.instant) {
            Some(ahead) => self.moment + ahead,
            None => self.moment - self.instant.duration_since(i),
        }
    }

    pub fn instant(self, m: nori_engine::Moment) -> Instant {
        if m >= self.moment {
            self.instant + m.saturating_duration_since(self.moment)
        } else {
            self.instant.checked_sub(self.moment.saturating_duration_since(m)).unwrap_or(self.instant)
        }
    }
}

/// Remote control and jams as the runner last read them from the session; empty while both are off.
#[derive(Default)]
pub struct Devices {
    pub linked: bool,
    /// The panel's columns as last drawn, which the jam's notes wrap to.
    pub width: u16,
    /// A --silent-output session never opens a sound card.
    pub silent: bool,
    order: Vec<String>,
    expanded: bool,
    /// The chosen card, or the system route last reported by the engine.
    pub output: String,
    /// The hardware the engine last reported, independent of the output preference.
    reported_output: String,
    /// Why the open profile's library can't be read yet.
    pub library_waits: Option<LibraryWait>,
    /// Offline mode is available outside a guest session.
    pub show_offline: bool,
    /// Remote control or jams are switched on.
    pub on: bool,
    /// Where starting a jam stands, while remote control is on; Unavailable with jams off.
    pub jam_route: Option<nori_core::remote::JamRoute>,
    pub jam_start: Option<JamStart>,
    /// The account's other devices.
    pub list: Vec<RemoteDevice>,
    pub sel: Sel,
    /// The device playing while it is another one: its id and name.
    pub active: Option<(String, String)>,
    /// How the queue of the device playing plays on, while it is another one that tells it.
    pub modes: Option<nori_core::settings_model::QueueModes>,
    /// Hearts as the device playing shows them, by song, while it is another one.
    pub hearts: HashMap<nori_core::ItemKey, bool>,
    /// The jam this computer hosts, or is a guest in.
    pub jam: Option<JamView>,
    /// The profile's server is octo-fiesta: the jam's settings offer remote songs.
    pub remote_songs_offered: bool,
    /// Who asked for each entry of the displayed queue, by list index.
    pub added: HashMap<u32, String>,
    /// A jam guest's controls by its role: what its keys reach, and what the player says.
    pub controls: Option<JamControls>,
    /// The plugins whose rows show here too, those controlling a device among them.
    pub plugins: Vec<nori_plugins::PluginCard>,
    /// The connected devices plugins control.
    pub controlled: Vec<nori_plugins::ControlledDevice>,
    /// A plugin's cast, while one runs.
    pub cast: Option<nori_plugins::Cast>,
    /// The devices plugins can cast to now.
    pub targets: Vec<nori_plugins::CastTarget>,
    /// A plugin looks for devices while the panel is open.
    pub finds: bool,
    /// What other devices can cast to and this one cannot.
    pub reached: Vec<nori_core::remote::ReachedOutput>,
    /// The jams the user's other devices host, and those shown nearby while they are looked for.
    pub jams: Vec<nori_core::sync::NearbyJam>,
}

/// The sheet before installing what `p` shows: what it is, what it may reach, where it comes from.
fn preview_sheet(p: nori_plugins::PluginPreview, turns_on: bool, repos: &[nori_plugins::Repo]) -> Overlay {
    let c = &p.card;
    let mut lines: Vec<String> = c.about.iter().cloned().collect();
    lines.extend([crate::text::plugin_is(&c.points, !c.overrides.is_empty()), crate::text::plugin_reach(c)].into_iter().filter(|l| !l.is_empty()));
    if c.bluetooth {
        lines.push(crate::text::reaches_bluetooth().into());
    }
    lines.extend(p.repo.as_deref().map(|url| crate::text::from_repo(url, repos)));
    lines.extend(p.key.is_none().then(|| crate::text::unsigned().to_string()));
    lines.extend(turns_on.then(|| crate::text::installed_on().to_string()));
    let title = crate::text::install_version(&c.name, &c.version);
    let install = if c.any_host.is_some() { Cmd::AskAnyHost(Box::new(p)) } else { Cmd::Plugin(PluginCmd::InstallPreview(Box::new(p))) };
    Overlay::Confirm { other: None, scroll: 0, link: None, title, lines, yes: crate::text::install().into(), cmd: Box::new(install) }
}

/// The sheet after [`preview_sheet`] for a plugin asking to connect to any website: `cmd` once allowed.
pub fn any_host_sheet(name: &str, cmd: Cmd) -> Overlay {
    Overlay::Confirm { other: None, scroll: 0, link: None, title: crate::text::allow_any_host(name), lines: vec![crate::text::any_host_reach().into()], yes: tr("Allow").into(), cmd: Box::new(cmd) }
}

/// What the enabled plugins add to the screens, as last read.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Slots {
    /// Some plugin fills a place: the song's info and the player's status are asked for.
    pub asked: bool,
    /// The actions plugins add to the menus, each with the kind of item it is for.
    pub menu: Vec<(nori_plugins::ItemKind, nori_plugins::MenuEntry)>,
    /// The playing song's id and the plugins' lines in its info.
    pub info: Option<(String, Vec<nori_plugins::InfoGroup>)>,
    /// The plugins' lines under the output row.
    pub status: Vec<String>,
}

impl Slots {
    /// The menu actions plugins add for items of `kind`.
    pub fn menu_of(&self, kind: nori_plugins::ItemKind) -> impl Iterator<Item = &nori_plugins::MenuEntry> {
        self.menu.iter().filter(move |(k, _)| *k == kind).map(|(_, e)| e)
    }

    /// The playing song's info lines, read for `song`.
    pub fn info_of(&self, song: &str) -> &[nori_plugins::InfoGroup] {
        match &self.info {
            Some((id, groups)) if id == song => groups,
            _ => &[],
        }
    }
}

/// A row of the devices panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRow {
    /// Offline mode's switch.
    Offline,
    /// Choose an output locally or bring playback back from another device.
    Here,
    /// The device a plugin casts to.
    Cast,
    /// Index into [`Devices::targets`]: a device a plugin can cast to.
    Target(usize),
    /// Index into [`Devices::reached`]: a speaker another device casts to.
    Reached(usize),
    /// Index into [`Devices::list`]: its name, then what it plays.
    Device(usize),
    Detail(usize, nori_core::places::PlaceDetail),
    JamDevice,
    /// Starts a jam, shows the one hosted, or leaves someone else's.
    Jam,
    /// Who is in the jam.
    Listeners,
    /// A line of [`Devices::jam_note`].
    JamNote(usize),
    /// Who waits to be let in, by index into [`JamView::knocking`], for the host and its admins.
    Knock(usize),
    /// A guest's switch for listening along.
    Listen,
    /// A line of why a guest who asked to listen along does not.
    AlongNote(usize),
    /// A guest's heading over its requests.
    Asking,
    /// A request, by index into [`Devices::asks`].
    Ask(usize),
    /// A line of the note under a provider's song asked for: request, line.
    Downloads(usize, usize),
    /// Ends the jam.
    JamEnd,
    More(usize),
    /// Index into [`Devices::jams`]: joins that one.
    Hosted(usize),
    Pair,
    Manage,
    Divider,
    /// A device a plugin controls, with its battery: index into [`Devices::controlled`].
    Controlled(usize),
    /// Row `.1` of plugin `.0`, then its hint.
    Plugin(usize, usize),
    PluginHint(usize, usize),
    /// Why a plugin has no rows here.
    PluginStopped(usize),
}

impl Devices {
    /// Where the music plays (`nori_core::destination::destination_of`), for a jam guest's profile or not.
    pub fn destination(&self, guest: bool) -> nori_core::destination::Destination {
        let hosting = self.jam.as_ref().is_some_and(|j| j.hosting);
        nori_core::destination::destination_of(guest, self.active.as_ref().map(|(_, name)| name.clone()), self.cast.as_ref().map(Into::into), hosting)
    }

    /// A row across two reads of the open panel. Device names need not be unique.
    fn identity(&self, row: DeviceRow) -> (std::mem::Discriminant<DeviceRow>, &str, &str) {
        use DeviceRow::*;
        let (source, id): (&str, &str) = match row {
            Device(i) | Detail(i, _) => ("", &self.list[i].id),
            Target(i) => (&self.targets[i].plugin, &self.targets[i].id),
            Reached(i) => (&self.reached[i].output.plugin, &self.reached[i].output.id),
            Controlled(i) => (&self.controlled[i].card.id, &self.controlled[i].id),
            Hosted(i) => ("", &self.jams[i].link),
            Knock(k) => ("", &self.jam.as_ref().expect("who knocks has a jam").knocking[k].id),
            Ask(k) | Downloads(k, _) => self.asks().get(k).map_or(("", ""), |p| (p.from.as_str(), p.song.id.as_str())),
            Plugin(i, j) | PluginHint(i, j) => (&self.plugins[i].id, &self.plugins[i].rows[j].id),
            PluginStopped(i) => (&self.plugins[i].id, ""),
            Here | Cast | Pair | Manage | Divider | Jam | JamDevice | Listeners | JamNote(_) | Listen | AlongNote(_) | Asking | JamEnd | More(_) | Offline => ("", ""),
        };
        (std::mem::discriminant(&row), source, id)
    }

    pub fn places(&self) -> nori_core::places::Places {
        let input = nori_core::places::PlaceList {
            active: self.active.as_ref().map(|a| a.0.clone()),
            headphones: self.output_device().map(|d| d.name.clone()),
            devices: self.list.iter().map(Into::into).collect(),
            reached: self.reached.iter().map(Into::into).collect(),
            linked: self.linked,
            ..Default::default()
        }.outputs(self.cast.as_ref(), &self.targets);
        nori_core::places::places(self.destination(self.jam.as_ref().is_some_and(|j| !j.hosting)), input, self.order.clone(), self.expanded)
    }

    pub fn rows(&self) -> Vec<DeviceRow> {
        self.rows_for(&self.places())
    }

    /// Device `id`, while it has a page.
    pub fn with_page(&self, id: &str) -> Option<&RemoteDevice> {
        self.list.iter().find(|d| d.id == id && d.page.is_some())
    }

    /// The place in [`Devices::list`] of the device selected, when it has a page.
    pub fn page_selected(&self) -> Option<usize> {
        match self.rows().get(self.sel.at) {
            Some(DeviceRow::Device(i) | DeviceRow::Detail(i, _)) => Some(*i).filter(|&i| self.list[i].page.is_some()),
            _ => None,
        }
    }

    /// Whether the device at `i` is the one controlled here.
    pub fn controls_at(&self, i: usize) -> bool {
        self.active.as_ref().is_some_and(|(id, _)| self.list.get(i).is_some_and(|d| d.id == *id))
    }

    pub fn local_audio(&self) -> bool {
        self.jam.as_ref().is_some_and(|j| !j.hosting) || (self.active.is_none() && self.cast.is_none())
    }

    pub fn picks_output(&self) -> bool {
        self.local_audio() && !self.silent
    }

    pub fn rows_for(&self, places: &nori_core::places::Places) -> Vec<DeviceRow> {
        use nori_core::places::{PlaceDetail, PlaceKind};
        if self.jam.as_ref().is_some_and(|j| !j.hosting) {
            let mut rows = if self.silent { vec![DeviceRow::Jam] } else { vec![DeviceRow::Here, DeviceRow::Jam] };
            rows.extend(self.jam_rows());
            return rows;
        }
        let mut rows = Vec::new();
        for row in &places.rows {
            let i = row.index as usize;
            match row.kind {
                PlaceKind::Here => rows.push(DeviceRow::Here),
                PlaceKind::Headphones => {
                    if let Some(i) = self.output_device().and_then(|d| self.controlled.iter().position(|c| c.id == d.id)) {
                        rows.push(DeviceRow::Controlled(i));
                    }
                }
                PlaceKind::Cast => rows.push(DeviceRow::Cast),
                PlaceKind::Target => rows.push(DeviceRow::Target(i)),
                PlaceKind::Reached => rows.push(DeviceRow::Reached(i)),
                PlaceKind::Device => {
                    rows.push(DeviceRow::Device(i));
                    if row.detail != PlaceDetail::None { rows.push(DeviceRow::Detail(i, row.detail)); }
                }
            }
        }
        if places.more > 0 { rows.push(DeviceRow::More(places.more as usize)); }
        rows.push(if places.pair && self.on { DeviceRow::Pair } else { DeviceRow::Manage });
        for (c, card) in self.plugins.iter().enumerate() {
            if card.stopped.is_some() { rows.push(DeviceRow::PluginStopped(c)); }
            for (r, row) in card.rows.iter().enumerate().filter(|(_, row)| row.page.is_none()) {
                rows.push(DeviceRow::Plugin(c, r));
                if row.hint.is_some() {
                    rows.push(DeviceRow::PluginHint(c, r));
                }
            }
        }
        if self.show_offline { rows.push(DeviceRow::Offline); }
        if self.on && (self.jam.is_some() || !self.jams.is_empty() || self.jam_start != Some(JamStart::Unavailable)) {
            rows.push(DeviceRow::Divider);
            if self.jam.is_none() && !self.jams.is_empty() { rows.push(DeviceRow::Hosted(0)); }
            if self.jam.is_none() && self.jam_start == Some(JamStart::Offered) {
                rows.extend((0..self.jam_note().len()).map(DeviceRow::JamNote));
            }
            if self.jam.is_some() || !matches!(self.jam_start, Some(JamStart::Unavailable)) { rows.push(DeviceRow::Jam); }
            rows.extend(self.jam_rows());
        }
        rows
    }

    /// The jam under its row: who is in, what there is to know, who and what waits for an answer.
    fn jam_rows(&self) -> Vec<DeviceRow> {
        let Some(j) = &self.jam else { return Vec::new() };
        let mut rows = Vec::new();
        if j.device.is_some() {
            rows.push(DeviceRow::JamDevice);
        }
        if j.lists_people() && !self.listeners().is_empty() {
            rows.push(DeviceRow::Listeners);
        }
        rows.extend((0..self.jam_note().len()).map(DeviceRow::JamNote));
        if self.admits() {
            rows.extend((0..j.knocking.len()).map(DeviceRow::Knock));
        }
        let asks = self.asks();
        if !j.hosting {
            rows.push(DeviceRow::Listen);
            rows.extend((0..self.along_note().len()).map(DeviceRow::AlongNote));
            if !asks.is_empty() {
                rows.push(DeviceRow::Asking);
            }
        }
        for (k, p) in asks.iter().enumerate() {
            rows.push(DeviceRow::Ask(k));
            // The host decides, and its server downloads the song.
            if p.provider && j.hosting {
                rows.extend((0..self.downloads_note().len()).map(|n| DeviceRow::Downloads(k, n)));
            }
        }
        if j.hosting {
            rows.push(DeviceRow::JamEnd);
        }
        rows
    }

    /// `note` in the lines the panel has room for.
    fn wrapped(&self, note: &str) -> Vec<String> {
        if note.is_empty() {
            return Vec::new();
        }
        crate::ui::wrap(note, (self.width as usize).saturating_sub(JAM_NOTE_INDENT + 1).max(12))
    }

    /// The note under a provider's song asked for.
    pub fn downloads_note(&self) -> Vec<String> {
        self.wrapped(crate::text::jam_downloads())
    }

    /// The jam's note ([`crate::text::jam_note`]).
    pub fn jam_note(&self) -> Vec<String> {
        if self.jam.is_none() {
            return self.jam_route.map_or_else(Vec::new, |r| self.wrapped(crate::text::jam_route(r)));
        }
        self.jam.as_ref().and_then(|j| j.note()).map_or_else(Vec::new, |n| self.wrapped(&crate::text::jam_note(&n)))
    }

    /// Why this guest, having asked to listen along, does not.
    pub fn along_note(&self) -> Vec<String> {
        self.wrapped(crate::text::jam_along(self.listening()))
    }

    /// Who or what the row waits for an answer about, and the command that gives it.
    fn answer(&self, row: DeviceRow, yes: bool) -> Option<Cmd> {
        let j = self.jam.as_ref()?;
        match row {
            DeviceRow::Knock(k) if self.admits() => j.knocking.get(k).map(|m| Cmd::JamAdmit(m.id.clone(), yes)),
            // Only the host decides.
            DeviceRow::Ask(k) if j.hosting => self.asks().get(k).map(|p| Cmd::JamDecide(p.request, yes)),
            _ => None,
        }
    }

    /// Moves the selection off a line that only says something (what a device plays, a plugin's name
    /// or hint), in direction `down`.
    fn settle(&mut self, down: bool) {
        let rows = self.rows();
        let picks = |at: &usize| !matches!(rows[*at],
            DeviceRow::Detail(..) | DeviceRow::Divider | DeviceRow::PluginHint(..) | DeviceRow::PluginStopped(..)
                | DeviceRow::JamDevice | DeviceRow::Listeners | DeviceRow::JamNote(_) | DeviceRow::AlongNote(_) | DeviceRow::Asking | DeviceRow::Downloads(..)
        );
        if self.sel.at >= rows.len() || picks(&self.sel.at) {
            return;
        }
        let after = (self.sel.at + 1..rows.len()).find(picks);
        let before = (0..self.sel.at).rev().find(picks);
        if let Some(at) = if down { after.or(before) } else { before.or(after) } {
            self.sel.at = at;
        }
    }

    /// Row `r` of plugin `c` as the settings draw it.
    pub fn plugin_row(&self, c: usize, r: usize) -> Option<crate::settings_view::Row> {
        let card = self.plugins.get(c)?;
        Some(crate::settings_view::plugin_row(&card.id, card.rows.get(r)?, None))
    }

    /// The panel shows: other devices or jams are on, a plugin has rows here, casts or controls a device.
    pub fn shown(&self) -> bool {
        self.show_offline || self.on || self.jam.is_some() || !self.plugins.is_empty() || self.cast.is_some() || !self.controlled.is_empty() || self.finds
    }

    /// The headphones this computer plays on, when a plugin controls their noise and the music plays here.
    pub fn noise_headphones(&self, guest: bool) -> Option<&nori_plugins::ControlledDevice> {
        let here = matches!(self.destination(guest), nori_core::destination::Destination::Here { .. });
        self.output_device().filter(|d| here && !d.noise_modes.is_empty())
    }

    /// The controlled device this computer's `output` plays on ("" for the system's default).
    pub fn output_device(&self) -> Option<&nori_plugins::ControlledDevice> {
        nori_plugins::output_device(&self.controlled, (!self.output.is_empty()).then_some(self.output.as_str()))
    }

    /// The jam's guests, the host left out.
    pub fn listeners(&self) -> Vec<&nori_core::remote::wire::JamMember> {
        self.jam.as_ref().map_or_else(Vec::new, |j| j.listeners().collect())
    }

    /// The jam's host's name.
    pub fn host(&self) -> &str {
        self.jam.as_ref().map_or("", JamView::host)
    }

    /// The jam as the player bar says it: who waits for this device to decide, while someone does and no card
    /// asks about it over the page; else "Jam · 2 joined", a guest's with its host.
    pub fn jam_strip(&self) -> Option<String> {
        let j = self.jam.as_ref()?;
        if let Some(call) = j.call().filter(|_| j.asked.is_empty()) {
            return Some(crate::text::jam_called(&call));
        }
        let n = self.listeners().len();
        if self.controls.is_some_and(|c| c.paused_here) {
            return Some(crate::text::jam_paused_here().to_string());
        }
        if self.controls.is_some_and(|c| c.waiting) {
            return Some(crate::text::waiting_for_server().to_string());
        }
        Some(match () {
            _ if j.hosting => crate::text::jam_strip(n),
            _ if j.lists_people() => crate::text::jam_guest_strip(self.host(), n),
            _ => crate::text::jam_outside(j.waiting),
        })
    }

    /// The requests listed ([`JamView::asks`]).
    pub fn asks(&self) -> Vec<&Pending> {
        self.jam.as_ref().map_or_else(Vec::new, |j| j.asks().collect())
    }

    /// The songs this guest asked for that wait for the host, by id.
    pub fn asked(&self) -> HashSet<&str> {
        let guest = self.jam.as_ref().is_some_and(|j| !j.hosting);
        self.asks().into_iter().filter(|_| guest).map(|p| p.song.id.as_str()).collect()
    }

    /// Whether this device lets guests in: the host and its admins.
    pub fn admits(&self) -> bool {
        self.jam.as_ref().is_some_and(|j| j.admits())
    }

    /// How this guest listens along; Watching while hosting or in no jam.
    pub fn listening(&self) -> Listening {
        self.jam.as_ref().filter(|j| !j.hosting).map_or(Listening::Watching, |j| j.listening)
    }
}

/// A popup over the screen.
pub enum Overlay {
    PlaylistEditor { playlist: Playlist, name: String, picture: Option<String>, choosing: bool },
    Help { scroll: usize },
    /// A choice list; `target` receives the value picked.
    Picker { title: String, options: Vec<(String, String)>, sel: Sel, target: Target },
    /// A text field whose text goes to `target`.
    Input { title: String, text: String, secret: bool, target: Target },
    /// A question before `cmd` is carried out: what it is about, and the word for going ahead; `other`, a
    /// second answer and what it carries out, taken by its first letter. `scroll`: the rows of its text
    /// scrolled past.
    Confirm { title: String, lines: Vec<String>, yes: String, cmd: Box<Cmd>, link: Option<String>, scroll: usize, other: Option<(String, Box<Cmd>)> },
    /// What the selection's menu offers, the song's less used actions `folded` under More until it opens.
    Menu { title: String, item: Box<Item>, lines: Vec<crate::menu::MenuLine>, folded: Vec<crate::menu::MenuLine>, sel: Sel },
    /// A new playlist's name, for `songs`.
    NewPlaylist { text: String, songs: Vec<Song> },
    /// The jam's invite: its link and QR code.
    Invite { link: String },
    /// The page of the device with this id, in the devices panel's place.
    DevicePage { id: String },
    /// Pair a device, in `role`: the link typed or pasted, the nearby device picked (`at`), whether to keep
    /// an encrypted copy at a first pairing, and the code shown last.
    Pair { role: nori_core::sync::PairSide, text: String, at: usize, keep: bool, shown: Option<crate::pairing::ShownCode> },
    /// The share sheet: how long its link works and whether whoever opens it may download.
    Share(Box<ShareDraft>),
    /// A share link made: its QR code and the link.
    ShareLink { link: String },
    /// The thanks for a seal paid while the Support page is open, of `season`; any key ends it.
    Thanks { season: nori_look::theme::Season },
    JamSettings,
    /// An invite link pasted to join someone's jam, the jam nearby picked (`at`), and why joining failed.
    Join { text: String, at: usize, error: Option<String>, busy: bool },
    /// A plugin repo's address typed under the warning that it isn't nori's, while it is looked for
    /// (`busy`), and why it wasn't added.
    AddRepo { text: String, problem: Option<nori_plugins::RepoProblem>, busy: bool },
    /// The login form's proxy, as its popup has it.
    Proxy(ProxyDraft),
    /// The login form's client certificate, as its popup has it.
    Cert(CertDraft),
    /// The profile's account with a provider: who is signed in (empty: no one), whether the provider
    /// ended the session, cookies being pasted, why signing in failed, and a sign-in under way.
    /// `ways` are its provider's, in order; `flow` is the core's; `no_window`, why the sign-in window
    /// would not open.
    Account { kind: nori_core::settings::ServerKind, ways: Vec<nori_core::providers::SignIn>, user: String, pasting: bool, text: String, flow: SignInFlow, no_window: Option<NoWindow> },
}

/// Why the sign-in window did not open.
#[cfg(feature = "sign-in-window")]
pub use nori_sign_in_window::NoWindow;

pub(crate) fn sign_in_page<'a>(ways: &'a [nori_core::providers::SignIn], flow: &'a SignInFlow) -> Option<&'a str> {
    if let SignInShown::Page { start: Some(url) } = &flow.shown {
        return Some(url);
    }
    ways.iter().find_map(|way| match way {
        nori_core::providers::SignIn::WebPage { start_url } => Some(start_url.as_str()),
        _ => None,
    })
}

/// Why the sign-in window did not open: built without one, none can.
#[cfg(not(feature = "sign-in-window"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoWindow {
    Unavailable,
}

/// A change to a profile's scrobbling accounts.
#[derive(Debug, Clone, PartialEq)]
pub enum ScrobblerChange {
    /// The profile's server told what plays, or not.
    Itself(bool),
    Switch { id: String, on: bool },
    Remove(String),
    /// Sign in to the account the form describes and keep it.
    SignIn(Box<nori_core::scrobblers::ScrobblerForm>),
    /// Ask for a token to allow on the service's page for the account the form describes.
    Approve(Box<nori_core::scrobblers::ScrobblerForm>),
}

/// The field a Spotify playlist's or album's link is typed or pasted in, holding `text`.
fn link_import(text: String) -> Overlay {
    Overlay::Input { title: tr("Import from Spotify").into(), text, secret: false, target: Target::PlaylistLink }
}

/// Where an import comes from: a Spotify link, or a file (Android's Import playlist sheet).
fn import_from() -> Overlay {
    let options = vec![(tr("From a Spotify link").to_string(), "link".to_string()), (tr("From a file").to_string(), "file".to_string())];
    Overlay::Picker { title: tr("Import playlist").into(), options, sel: Sel::default(), target: Target::ImportFrom }
}

/// The start of a saved sound profile's value in its picker, before its name.
pub const SOUND_PROFILE: &str = "profile:";
/// Save as's value in the sound profiles' picker.
pub const SAVE_AS: &str = "save";

/// The question before saved sound profile `p` is deleted, with the outputs that stop using it.
fn delete_profile_sheet(p: &nori_core::SoundProfile) -> Overlay {
    let title = crate::text::android_form(tr("Delete “%1$s”?"), &p.name);
    Overlay::Confirm { other: None, scroll: 0, link: None, title, lines: vec![crate::text::profile_loss(&p.outputs)], yes: tr("Delete").into(), cmd: Box::new(Cmd::DeleteSoundProfile(p.name.clone())) }
}

/// What a picker sets.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    HomeFilter(Vec<nori_core::home::HomeFilter>),
    Setting(String),
    /// AutoMix or autofill of the queue shown, on the device playing it.
    QueueSetting(String),
    DownloadsMenu,
    DownloadLocation,
    ConfirmDownloadLocation { parent: Option<String>, has_downloads: bool },
    /// A new group's name.
    GroupName,
    /// A new radio station's name, asked first, then its stream's address.
    StationName,
    StationUrl(String),
    /// A Spotify playlist's or album's link, to import.
    PlaylistLink,
    /// Where an import comes from: "file" or "link".
    ImportFrom,
    /// A playlist file's path, to import.
    ImportFile,
    /// One of a picked file's lists, by its place, to review.
    ImportList(Vec<nori_core::m3u::ImportList>),
    /// What stands for row `row` of the import shown: one of `songs` by its place, "search" or "leave".
    StandIn { row: usize, songs: Vec<Song> },
    /// The words row `row`'s stand-ins are searched by.
    StandInSearch(usize),
    /// The name of the playlist the import shown makes.
    ImportName,
    /// The name of a new group of saved profiles `onto` and then `id`.
    GroupWith { onto: String, id: String },
    Device,
    Preset,
    /// A saved sound profile, by [`SOUND_PROFILE`] and its name, or Save as ([`SAVE_AS`]).
    SoundProfile,
    /// A new sound profile's name.
    SoundProfileName,
    /// The playlist these songs go to: one of `choices` by index, or a new one (empty).
    Playlist { songs: Vec<Song>, choices: Vec<nori_core::menus::PlaylistChoice>, query: String, searching: bool },
    PlaylistAlbum(Fetch),
    /// A sound level the equalizer's tools set.
    Level(EqLevel),
    /// A row of plugin `plugin`, of `kind`.
    Plugin { plugin: String, row: String, kind: nori_plugins::RowKind, query: String, searching: bool },
    /// The plugin file or folder to install.
    Install,
    /// The new name of the repo at this address.
    RepoName(String),
    /// The browser's search.
    PluginSearch,
    /// The repo the browser is narrowed to: its address, empty for all.
    PluginRepo,
    /// The category the browser shows, by its name in an index.
    PluginCategory,
    /// A line of a plugin's menu.
    PluginMenu,
    /// A controlled device's noise control: an index into its `modes`.
    Noise { device: String, modes: Vec<nori_plugins::Noise> },
    /// The file to save a backup to or restore one from; its password is asked next.
    BackupFile { restore: bool },
    BackupPassword { restore: bool, path: String },
    /// The sleep timer's choices, as offered.
    Sleep(Vec<nori_core::menus::SleepChoice>),
    /// Saved profile `0`'s new name.
    ProfileName(String),
    /// The name of the group's device `id`, which calls itself `own`.
    DeviceName { id: String, own: String },
    /// A line of saved profile `0`'s scrobbling accounts ([`crate::settings_view::SettingsView::scrobbling_menu`]).
    Scrobbling(String),
    /// Whether group `0`'s items show the member each comes from: `on` or `off`.
    Sources(String),
    GroupMember { group: String, member: String },
    /// Saved profile or group `0`'s icon, by its place in `ProfileIcon::ALL` then its picture
    /// ([`crate::settings_view::icon_picker`]).
    ProfileIcon(String),
    /// The file of the picture saved profile `0`'s mark shows.
    PictureFile(String),
    /// Where saved profile `0` moves: a group's id, or none for no group ([`crate::settings_view::place_menu`]).
    ProfilePlace(String),
    AddMember(String),
    PairPlayback(String),
    /// The kind of scrobbling account to add to saved profile `0`.
    ScrobblerKind(String),
    /// The next field of a scrobbling account being added to `profile`: `step` of
    /// [`nori_core::scrobblers::scrobbler_fields`].
    ScrobblerField { profile: String, form: Box<nori_core::scrobblers::ScrobblerForm>, step: usize },
    /// Which of the account's identities it acts as, by its place among them.
    Identity,
    /// The amount typed for Other on the Support page.
    SupportOther,
    /// The Support page's currency.
    SupportCurrency,
    /// What to do with the monthly payment: its card and receipts, stopping it or keeping it going.
    SupportMonthly,
    /// nori's sync server or the user's own ([`crate::settings_view::OWN`]).
    SyncServerPick,
    /// The address of the user's own sync server, as set now (empty for none).
    SyncServer(String),
    /// That server's auth key, as held now (empty for none); `pairing`, asked for from the pairing sheet.
    AuthKey { held: String, pairing: bool },
    /// The user's own sync server from the pairing sheet: its address, then its auth key.
    OwnServer,
    OwnServerKey(String),
    /// A line of the device's equalizer's picker (crate::onboard::menu).
    OnboardEq,
    /// Metadata filter category picker for list `of`.
    FilterMenu { of: FilterOf },
    /// Metadata filter value picker for one facet of list `of`.
    FilterValue { of: FilterOf, field: FilterField, query: String, searching: bool },
}

/// A list with Favorites and a Filter: Albums (which also filter by release type and compilation) or Songs,
/// the Library's or those of the genre's or the decade's page in front (`page`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterOf {
    pub albums: bool,
    pub page: bool,
}

impl Overlay {
    /// The field for the address of the user's own sync server, holding `text`.
    pub(crate) fn sync_address(text: String) -> Overlay {
        Overlay::Input { title: crate::text::sync_address().into(), text: text.clone(), secret: false, target: Target::SyncServer(text) }
    }

    /// The field for the sync server's auth key; `pairing`, over the pairing sheet, which it goes back to.
    pub(crate) fn auth_key(text: String, pairing: bool) -> Overlay {
        Overlay::Input { title: crate::text::auth_key().into(), text: text.clone(), secret: false, target: Target::AuthKey { held: text, pairing } }
    }
}

/// The visible entries of an `Overlay::Picker`, narrowed when a long list has a query.
pub(crate) fn picker_visible_options<'a>(options: &'a [(String, String)], target: &Target) -> Vec<&'a (String, String)> {
    if let Target::Playlist { choices, query, .. } = target {
        if !query.trim().is_empty() {
            return options.iter().skip(1).zip(choices).filter_map(|(option, c)| {
                nori_core::browse::filter_value_matches(&c.playlist.name, query).then_some(option)
            }).chain(options.first()).collect();
        }
    }
    if let Target::FilterValue { query, .. } | Target::Plugin { query, .. } = target {
        if nori_core::browse::filter_search_offered(options.len() as u32) && !query.trim().is_empty() {
            return options
                .iter()
                .filter(|(label, value)| !value.is_empty() && nori_core::browse::filter_value_matches(label, query))
                .collect();
        }
    }
    options.iter().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterField {
    Genre,
    Year,
    Grouping,
    Mood,
    ReleaseType,
    Compilation,
}

impl Target {
    /// How many characters it takes: of a device's name, as many as the group keeps.
    fn most(&self) -> usize {
        if matches!(self, Target::DeviceName { .. }) { 64 } else { usize::MAX }
    }

    /// The command for picking `value`; None for a non-numeric preset.
    pub fn cmd(self, value: String) -> Option<Cmd> {
        match self {
            Target::Setting(name) => Some(Cmd::Setting(name, value)),
            Target::QueueSetting(name) => Some(Cmd::QueueSetting(name, value)),
            Target::DownloadsMenu | Target::DownloadLocation | Target::ConfirmDownloadLocation { .. } => None,
            Target::Device => Some(Cmd::Device(value)),
            Target::Preset => value.parse().ok().map(|i| Cmd::Sound(SoundToolCmd::Preset(i))),
            Target::SoundProfile => value.strip_prefix(SOUND_PROFILE).map(|name| Cmd::LoadSoundProfile(name.to_string())),
            // The app asks before it replaces a profile.
            Target::SoundProfileName => None,
            Target::Playlist { choices, .. } => {
                let c = choices.get(value.parse::<usize>().ok()?)?;
                Some(Cmd::AddToPlaylist { playlist: c.playlist.clone(), songs: c.adds.clone() })
            }
            Target::Sleep(choices) => value.parse().ok().and_then(|i: usize| choices.get(i).copied()).map(Cmd::Sleep),
            Target::ProfileName(id) => Some(Cmd::RenameProfile(id, value)),
            Target::DeviceName { id, .. } => Some(Cmd::Sync(SyncCmd::RenameDevice(id, value))),
            Target::ProfileIcon(id) if value == crate::settings_view::PICTURE_REMOVE => Some(Cmd::ProfileIcon(id, nori_core::settings::ProfileIcon::Letter)),
            Target::ProfileIcon(id) => {
                use nori_core::settings::ProfileIcon;
                let icon = ProfileIcon::ALL.into_iter().chain([ProfileIcon::Picture]).nth(value.parse().ok()?)?;
                Some(Cmd::ProfileIcon(id, icon))
            }
            Target::Sources(id) => Some(Cmd::SourcesShown(id, value == "on")),
            Target::GroupMember { group, member } => match value.as_str() {
                "show" | "hide" => Some(Cmd::PlaybackOnly { group, member, on: value == "hide" }),
                _ => None,
            },
            Target::PictureFile(id) => Some(value.trim().to_string()).filter(|path| !path.is_empty()).map(|path| Cmd::ProfilePicture(id, path)),
            Target::ProfilePlace(_) => None,
            Target::PairPlayback(id) => Some(Cmd::PairPlayback { id, target: value }),
            Target::AddMember(group) => Some(Cmd::PlaceProfile { id: value, to: nori_core::settings::ProfilePlace::Group { group, before: None }, emptied: vec![] }),
            Target::Scrobbling(_) if value == "account" => Some(Cmd::OfferSignIn),
            Target::Scrobbling(profile) => {
                let (what, id) = value.split_once(':')?;
                let change = match what {
                    "on" | "off" if id.is_empty() => ScrobblerChange::Itself(what == "on"),
                    "on" | "off" => ScrobblerChange::Switch { id: id.to_string(), on: what == "on" },
                    "remove" => ScrobblerChange::Remove(id.to_string()),
                    _ => return None,
                };
                Some(Cmd::Scrobbler { profile, change })
            }
            Target::ScrobblerField { profile, form, step } => {
                use nori_core::scrobblers::{scrobbler_fields, scrobbler_form_with, scrobbler_sign_in, ScrobblerSignIn};
                let field = scrobbler_fields(form.kind)[step].field;
                let form = Box::new(scrobbler_form_with(*form, field, value));
                let change = match scrobbler_sign_in(form.kind) {
                    ScrobblerSignIn::Form => ScrobblerChange::SignIn(form),
                    ScrobblerSignIn::Browser => ScrobblerChange::Approve(form),
                };
                Some(Cmd::Scrobbler { profile, change })
            }
            Target::ScrobblerKind(_) => None,
            Target::Identity => value.parse().ok().map(Cmd::ChooseIdentity),
            Target::SyncServerPick if value == crate::settings_view::OWN => Some(Cmd::Sync(SyncCmd::AskServer)),
            Target::SyncServerPick | Target::SyncServer(_) => Some(Cmd::Sync(SyncCmd::Server(value))),
            Target::AuthKey { pairing, .. } => Some(Cmd::Sync(SyncCmd::AuthKey { typed: value, pairing })),
            // The Support page and library filters keep these themselves.
            Target::OwnServer | Target::OwnServerKey(_) | Target::SupportOther | Target::SupportCurrency | Target::SupportMonthly | Target::FilterMenu { .. } | Target::FilterValue { .. } => None,
            Target::Level(l) => value.parse().ok().map(|v| Cmd::Level(l, v)),
            Target::Plugin { plugin, row, kind, .. } => {
                use nori_plugins::{RowKind, Value};
                let v = match kind {
                    RowKind::Switch => Value::Switch(value.parse().ok()?),
                    RowKind::Choice | RowKind::Segments => Value::Choice(value.parse().ok()?),
                    RowKind::Level => Value::Level(value.parse().ok()?),
                    RowKind::Flags => Value::Flags(value.parse().ok()?),
                    RowKind::Text | RowKind::Secret => Value::Text(value),
                    RowKind::Action | RowKind::Status | RowKind::Section | RowKind::Note | RowKind::Link | RowKind::Page | RowKind::Meter => return None,
                };
                Some(Cmd::Plugin(PluginCmd::Set(plugin, row, v)))
            }
            Target::Install => Some(Cmd::Plugin(PluginCmd::Install(value.trim().to_string()))),
            Target::GroupName => Some(value.trim().to_string()).filter(|n| !n.is_empty()).map(Cmd::NewGroup),
            Target::ImportFile => Some(value.trim().to_string()).filter(|path| !path.is_empty()).map(Cmd::ImportFile),
            // The app keeps these itself.
            Target::StationName | Target::StationUrl(_) | Target::PlaylistAlbum(_) | Target::PlaylistLink | Target::ImportFrom | Target::ImportList(_) | Target::StandIn { .. } | Target::StandInSearch(_) | Target::ImportName => None,
            Target::GroupWith { onto, id } => Some(value.trim().to_string()).filter(|n| !n.is_empty()).map(|name| Cmd::Grouped { onto, id, name }),
            Target::RepoName(url) => Some(Cmd::Plugin(PluginCmd::RenameRepo(url, value))),
            Target::PluginSearch => Some(Cmd::Plugin(PluginCmd::Search(value))),
            Target::PluginRepo => Some(Cmd::Plugin(PluginCmd::ShowRepo(Some(value).filter(|u| !u.is_empty())))),
            Target::PluginCategory => Some(Cmd::Plugin(PluginCmd::ShowCategory(nori_plugins::Category::named(Some(&value))))),
            Target::HomeFilter(_) | Target::PluginMenu | Target::OnboardEq => None,
            Target::Noise { device, modes } => value.parse::<usize>().ok().and_then(|i| modes.get(i).copied()).map(|n| Cmd::Plugin(PluginCmd::Noise(device, n))),
            Target::BackupFile { .. } => None,
            Target::BackupPassword { restore, path } => Some(Cmd::Backup { restore, path, password: value }),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DownloadLocationWork {
    Checking,
    Applying { move_existing: bool },
}

/// A clickable area's meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// A tab of the top outline (or a footer link).
    Tab(View),
    /// A place on the library's first row.
    Place(Place),
    /// A section's chip on the library's second row.
    Chip(View),
    PlaylistTitle,
    /// A list row or card by index.
    Row(ListRef, usize),
    /// A list's whole area, for the wheel.
    List(ListRef),
    Seek,
    Volume,
    Button(Button),
    SearchField,
    SearchKind(Option<nori_core::search::SearchKind>),
    LoginLine(LoginLine),
    /// Index into `settings_view::groups()`.
    Group(usize),
    /// The equalizer's curve, off its points.
    Curve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListRef {
    Home,
    All,
    Albums,
    Artists,
    Songs,
    Playlists,
    Genres,
    Folders,
    Radio,
    Favorites,
    History,
    Search,
    Page,
    Downloads,
    Settings,
    Eq,
    Queue,
    Lyrics,
    Devices,
    Profiles,
    Providers,
    /// A first-run page's answers, or the look's setting rows.
    Setup,
    Picker,
    Menu,
    Help,
}

impl ListRef {
    /// The window part the list is in.
    fn focus(self) -> Focus {
        match self {
            ListRef::Queue | ListRef::Lyrics | ListRef::Devices => Focus::Panel,
            _ => Focus::Main,
        }
    }

    /// Whether a single click opens: lists of things with pages, not of songs.
    fn opens_on_click(self) -> bool {
        matches!(self, ListRef::All | ListRef::Albums | ListRef::Artists | ListRef::Playlists | ListRef::Genres | ListRef::Folders)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Previous,
    Toggle,
    Next,
    Shuffle,
    Repeat,
    Clear,
    Keep,
    RestoreQueue,
    DismissQueue,
    /// The queue's setting at this place (`App::queue_settings`).
    QueueSetting(usize),
    Panel(Panel),
    /// Opens the page of the device at this place of [`Devices::list`].
    DevicePage(usize),
    FollowLyrics,
    Full,
    PlayAll,
    ShuffleAll,
    /// Star the page's album or artist.
    Star,
    /// One of the page's actions (`menus::page_actions`).
    Page(PageAction),
    /// The mix shown, kept as a playlist.
    SaveMix,
    /// Yes or no to who or what waits in the jam.
    JamAnswer(bool),
    /// The import reviewed, made a playlist.
    CreateImport,
    /// The artist's biography whole, or four lines again.
    Biography,
    /// One of the pages the artist's about part links to, by its place in `about_links`.
    AboutLink(usize),
    /// Star the playing song.
    StarSong,
    DownloadsMenu,
    Help,
    Connect,
    /// The login's way to Settings › Plugins.
    LoginPlugins,
    /// The welcome's Restore a backup.
    WelcomeRestore,
    /// The welcome's and the first run's last page's Pair a device.
    WelcomePair,
    /// The Pair a device sheet's two roles: this computer's code, or pasting another's.
    PairRole(nori_core::sync::PairSide),
    WelcomeContinue,
    SetupBack,
    SetupSkip,
    SetupContinue,
    SetupStart,
    LoginSignIn,
    LoginGuest,
    /// A visitor's way to a profile, whose own has no library.
    AddProfile,
    /// Plays the queue offered on Home, or turns it down.
    Resume,
    Dismiss,
    /// History's listening stats, and forgetting what it lists.
    Stats,
    ClearHistory,
    /// The listening stats' choices: whose plays, how far back (by index into their `ALL`).
    StatsSource(u8),
    StatsPeriod(u8),
    StatsRanking(Ranking),
    StatsRow(usize),
    /// Closes the standing notice.
    CloseNotice,
    /// A genre's or a decade's page by album or as songs.
    SongsView(SongsView),
}

/// Layout facts from the last frame: whether a clock shows, and the playhead it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// A seek clock is on screen, so playback needs a redraw each second.
    pub clock: bool,
    /// Where: the time played, the bar and the length.
    pub clock_at: Option<[Rect; 3]>,
    /// A page's placeholders stand on screen (a read is on its way), and whether its read has outlasted
    /// the quick-load time, so they are drawn.
    pub sketch: Option<Rect>,
    pub sketch_due: bool,
    /// The area where a slow read's answer is coming in, and when it arrived.
    pub reveal: Option<(Rect, Instant)>,
    pub sheen: Duration,
    pub fade: Duration,
    /// Where the song is at the frame's time, ms.
    pub position_ms: i64,
}

impl Default for Shown {
    fn default() -> Self {
        let stage = nori_core::stage::stage();
        Shown {
            clock: true, clock_at: None, sketch: None, sketch_due: false, position_ms: 0, reveal: None,
            sheen: Duration::from_millis(stage.sheen_ms as u64), fade: Duration::from_millis(stage.fade_ms as u64),
        }
    }
}

/// A read answering this soon shows no placeholders (the core's `stage().quick_load_ms`).
pub const QUICK_LOAD: Duration = Duration::from_millis(nori_core::stage::QUICK_LOAD_MS as u64);

/// Columns before a note of the jam's, in the devices panel.
pub const JAM_NOTE_INDENT: usize = 4;

/// A mouse drag in progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drag {
    /// Seek bar position as a fraction of the song.
    Seek(f32),
    Volume,
    /// Index into `eq_rows`.
    Band(usize),
}

/// What answers whether an item shows starred: the open profile's core. None while no profile is open,
/// when nothing does.
#[derive(Default)]
pub struct Seals(pub Option<std::sync::Arc<nori_core::Core>>);

impl Seals {
    /// Whether item `key` of `kind` shows starred, its record saying `listed` ([`nori_core::Core::starred_in`]).
    pub fn starred(&self, kind: Starrable, key: &nori_core::ItemKey, listed: bool) -> bool {
        self.0.as_ref().is_some_and(|c| c.starred_in(key.source.clone(), kind, &key.id, listed))
    }
}

/// The queue as the terminal lists it: the player's own songs, shared rather than copied, and their order and
/// place (`view`, whose `songs` are left empty).
#[derive(Debug, Clone)]
pub struct Queued {
    pub view: PlaylistView,
    pub songs: std::sync::Arc<[std::sync::Arc<Song>]>,
    /// The queue played before it, while it can be restored.
    pub previous: Option<nori_core::PreviousQueue>,
}

impl std::ops::Deref for Queued {
    type Target = PlaylistView;
    fn deref(&self) -> &PlaylistView {
        &self.view
    }
}

#[derive(Default)]
pub struct App {
    /// The queue session over the settings, which the screens read.
    pub shared: std::sync::Arc<nori_core::queue::Session>,
    pub view: View,
    /// Pages opened over the view, topmost last.
    pub pages: Vec<Page>,
    /// Counts the imports opened: an answer for one no longer shown is dropped.
    pub(crate) import_serial: u32,
    /// The import whose playlist is being made.
    import_sending: Option<u32>,
    pub focus: Focus,
    pub home: Home,
    pub library: Library,
    pub search: Search,
    /// The full player's panel.
    pub panel: Panel,
    /// Full-window player.
    pub full: bool,
    /// The view and its pages under the full player when its devices panel opened a page over the settings
    /// (a device's, a plugin's), which Back from that page returns to, and the plugin pages open under it.
    device_under: Option<(View, Vec<Page>, usize)>,
    pub shown: Shown,
    /// When the placeholders on screen first stood there: they show once the read outlasts the quick-load
    /// time ([`App::drew`]).
    pub sketch_from: Option<Instant>,
    pub queue: Option<Queued>,
    /// Where what plays next comes from (`QueueRows::from`).
    pub queue_from: Option<String>,
    /// How many songs play next and how long they take, seconds (`QueueRows::next_songs`).
    pub queue_next: (u32, u64),
    pub queue_sel: Sel,
    pub downloads: Load<Box<Downloads>>,
    pub downloads_sel: Sel,
    pub stats: Stats,
    pub downloads_at: Option<Instant>,
    /// What the downloads are doing, for the line along the bottom, and when to read it again.
    pub work: Option<Box<nori_core::transfers::Progress>>,
    pub work_at: Option<Instant>,
    /// When to read again how far the library's sync is, while one runs.
    pub sync_at: Option<Instant>,
    pub settings: SettingsView,
    pub eq_sel: Sel,
    /// The playing device's own equalizer, as the session last said it (crate::onboard).
    pub onboard: Option<nori_core::onboard_eq::controller::OnboardView>,
    /// The saved sound profiles, as last read.
    pub sound_profiles: Vec<nori_core::SoundProfile>,
    pub support: crate::support::Support,
    pub login: Login,
    /// The first run's welcome: the sources picked, their plugins installing, their sign-ins.
    pub welcome: WelcomeFlow,
    pub more_plugins: bool,
    /// The first run's questions while they show.
    pub setup: Option<Setup>,
    pub lyrics: Words,
    /// Line selected by hand and the last time the listener moved it.
    pub lyrics_sel: Option<(usize, Instant)>,
    pub lyrics_wake: Option<Instant>,
    pub overlay: Option<Overlay>,
    pub(crate) download_location_work: Option<DownloadLocationWork>,
    pub now: Now,
    /// The audible song (during a mix, the louder one).
    pub song: Option<Song>,
    /// Songs' download states as last read, by id.
    pub downloaded: HashMap<nori_core::ItemKey, SongDownload>,
    pub seals: Seals,
    pub client: std::sync::Weak<nori_core::client::Client>,
    /// Ratings set this session via plugin scale actions, by item id.
    pub ratings: HashMap<String, u8>,
    pub devices: Devices,
    /// What the plugins add to the screens.
    pub slots: Slots,
    /// What the open profile offers (a jam guest's: the host's library, its picks asked of the host).
    pub rules: ProfileRules,
    /// The songs left out of every mix.
    pub excluded: std::collections::HashSet<nori_core::ItemKey>,
    /// The planned transition out of `song`.
    pub transition: Option<nori_core::automix::planner::TransitionNote>,
    /// The transition that brought `song` in, while still mixing.
    pub mixed_in: Option<nori_core::automix::planner::TransitionNote>,
    /// Cover id of `song`.
    pub cover_art: Option<String>,
    pub colours: Option<Box<CoverColours>>,
    /// The season's colors, for the chrome and the pages.
    pub look: Theme,
    /// The interface is dark, as the appearance setting and the terminal have it.
    pub dark: bool,
    /// The full player's colors: the cover's when it wears them, else the season's.
    pub theme: Theme,
    /// Paint the page in the season's colors.
    pub paint: bool,
    /// How many colors the terminal shows.
    pub colors: Colors,
    /// No stamp on the seal ($NORI_REDUCE_MOTION).
    pub reduced_motion: bool,
    /// The transport button or the seal just pressed, until its flash ends.
    pub flash: Option<(Button, Instant)>,
    /// The settings as the user set them, which the settings and equalizer screens show.
    pub prefs: StoredPrefs,
    /// The settings in effect, with what enabled plugins override: what the other screens wear and do.
    pub effective: StoredPrefs,
    pub volume: f32,
    pub mouse: bool,
    pub images: bool,
    /// The library's section last open, which its tab opens.
    pub section: View,
    /// Image protocol name, for the settings page.
    pub protocol: &'static str,
    pub offline: bool,
    pub unreachable: Option<String>,
    pub note: Option<(String, bool, Instant)>,
    curve_arrival: Option<u64>,
    /// The synced profile whose set-aside side the last sync note offers: `O` takes it.
    pub sync_other: Option<String>,
    /// The crash of the run before offered for a report, until `B` opens it.
    crash: Option<String>,
    /// `c` was pressed once on History: the next key clears it if it is `c` again.
    history_clear_asked: bool,
    /// What repairing the app's damaged data did: over every screen until the user closes it.
    pub repair: Option<nori_core::db::repair::Repair>,
    /// The device that unpaired this computer (`Syncing::unpaired_by`): over every screen, once the repair
    /// notice is closed, until the user closes it or pairs again.
    pub unpaired: Option<String>,
    pub hits: Vec<(Rect, Hit)>,
    pub cmds: Vec<Cmd>,
    pub dirty: bool,
    /// The terminal has focus; true until it says otherwise, as terminals without focus events never do.
    pub in_sight: bool,
    pub quit: bool,
    /// The sound page the session was last told is in sight.
    sound_page: Option<SoundPage>,
    pub drag: Option<Drag>,
    /// Where the equalizer's curve was drawn, for the mouse.
    pub eq_plot: Rect,
    pub seek_rect: Rect,
    pub volume_rect: Rect,
    /// The last left click, to detect a second click on the same target.
    last_click: Option<(Hit, Instant)>,
}

impl App {
    /// The screens over the app's queue session, whose settings they show and read again on each change.
    pub fn new(shared: std::sync::Arc<nori_core::queue::Session>) -> App {
        let prefs = shared.settings.current().unwrap_or_default();
        let effective = shared.settings.effective().unwrap_or_else(|| prefs.clone());
        let mut app = App { paint: true, home: Home { offline: effective.offline_mode, ..Default::default() }, effective, prefs, volume: 1.0, mouse: true, images: true, section: View::Albums, protocol: "none", dirty: true, in_sight: true, shared: shared.clone(), ..App::default() };
        app.settings.own.shared = shared;
        app.themed()
    }

    /// What the profile in use is called, on the top line, as the settings have it now.
    pub fn profile_name(&self) -> String {
        self.prefs.active_server().map(|sv| crate::text::profile_label(sv, &self.settings.own.kinds)).unwrap_or_default()
    }

    /// Takes the color settings (what the terminal shows, whether to paint) and dresses the screens.
    pub fn themed(mut self) -> App {
        self.retheme();
        self
    }

    /// What the terminal calls profile kind `kind`.
    pub fn provider_words(&self, kind: &nori_core::settings::ServerKind) -> crate::text::ProviderWords {
        crate::text::provider_of(&self.settings.own.kinds, kind)
    }

    /// Offers a report of `crash`, the run before's: `B` opens it in the browser.
    pub fn offer_crash(&mut self, crash: String) {
        self.say(crate::text::crash_offer(), false);
        self.crash = Some(crash);
    }

    pub fn say(&mut self, text: impl Into<String>, error: bool) {
        self.note = Some((text.into(), error, Instant::now() + NOTE_FOR));
        self.dirty = true;
    }

    fn set_download_location(&mut self, parent: Option<String>, move_existing: bool) {
        self.download_location_work = Some(DownloadLocationWork::Applying { move_existing });
        self.cmds.push(Cmd::SetDownloadLocation { parent, move_existing });
    }

    /// Takes the standing notice down, the repair's first; the runner marks it said.
    fn close_notice(&mut self) {
        if self.repair.take().is_some() {
            self.cmds.push(Cmd::RepairSaid);
        } else if self.unpaired.take().is_some() {
            self.cmds.push(Cmd::Sync(SyncCmd::UnpairedSeen));
        }
    }

    /// Takes the stored settings and those in effect, and updates what depends on them.
    pub fn prefs_changed(&mut self, prefs: StoredPrefs, effective: StoredPrefs) {
        let changed = self.home.offline != effective.offline_mode;
        (self.prefs, self.effective) = (prefs, effective);
        if changed {
            self.home = Home { offline: self.effective.offline_mode, ..Default::default() };
            if self.view == View::Home {
                self.read_view(View::Home);
            }
        }
        self.retheme();
        self.settings.invalidate();
        self.dirty = true;
    }

    pub fn retheme(&mut self) {
        let day = crate::art::Day::now();
        let dark = crate::art::terminal_dark(std::env::var("COLORFGBG").ok().as_deref());
        self.dark = self.effective.theme.is_dark(dark);
        self.look = Theme::season(&self.shared, &self.effective, day, dark, self.paint, self.colors);
        self.theme = match &self.colours {
            Some(c) if self.effective.theme.covers_tint_pages() && self.images => Theme::dyed(c.edge, &self.effective, day, self.dark, self.paint, self.colors),
            _ => self.look,
        };
    }

    /// Whether lyrics are visible (the full player's panel).
    pub fn lyrics_shown(&self) -> bool {
        self.full && self.panel == Panel::Lyrics
    }

    /// Whether the transition note is visible.
    pub fn transition_shown(&self) -> bool {
        self.full
    }

    // ---- going places ----

    /// The library's sections in their order, of those the profile has and this client lists.
    pub fn sections(&self) -> Vec<View> {
        let shown = nori_core::browse::library_sections_shown(self.rules.sections.clone());
        shown.into_iter().filter_map(section_view).collect()
    }

    /// The places on the library's first row, above its sections' chips, as the phone's library has them:
    /// the favorites where they are kept, downloads and history where the profile keeps them.
    pub fn places(&self) -> Vec<Place> {
        let mut out = Vec::new();
        if self.rules.sections.contains(&LibrarySection::Favourites) {
            out.push(Place::Favorites);
        }
        for (s, place) in [(LibrarySection::Downloads, Place::Downloads), (LibrarySection::History, Place::History)] {
            if self.rules.sections.contains(&s) {
                out.push(place);
            }
        }
        out
    }

    /// Whether the library's section `view` starts with shuffling it (an account's albums or songs).
    fn shuffles(&self, view: View) -> bool {
        self.rules.account && matches!(view, View::Albums | View::Songs)
    }

    /// What stands over the entries of the library's section `view`.
    fn place_over(&self, view: View) -> Option<Place> {
        match view {
            View::Radio => Some(Place::NewStation),
            _ => self.shuffles(view).then_some(Place::Shuffle),
        }
    }

    /// The lines of the library's section open: its places, then its entries; in Artist order the
    /// albums under a line for each artist.
    pub fn library_lines(&self) -> Vec<LibLine> {
        let l = &self.library;
        let mut out: Vec<LibLine> = self.place_over(self.view).map(LibLine::Place).into_iter().collect();
        // Its own lines, and whether it has any before the filter.
        let (lines, any) = match self.view {
            View::Albums | View::Artists | View::Songs => (l.lists.lines(self.view, &l.find), l.lists.len(self.view) > 0),
            View::All => {
                // Each shelf under its heading, the entries numbered across the page.
                let (mut lines, mut at) = (Vec::new(), 0);
                for (k, shelf) in l.all.ready().map_or(&[][..], Vec::as_slice).iter().enumerate() {
                    if k > 0 {
                        lines.push(LibLine::Gap);
                    }
                    lines.push(LibLine::Section(k));
                    lines.extend((at..at + shelf.items.len()).map(LibLine::Entry));
                    at += shelf.items.len();
                }
                (lines, at > 0)
            }
            View::Playlists | View::Genres | View::Folders | View::Radio => {
                let entries = match self.view {
                    View::Playlists => l.playlists.ready().map_or(0, Vec::len),
                    View::Genres => l.genres.ready().map_or(0, Vec::len),
                    View::Radio => l.stations.ready().map_or(0, Vec::len),
                    _ => l.folders.ready().map_or(0, Vec::len),
                };
                let find = nori_core::pages::Find::new(&l.find.text);
                let keeps = |k: usize| {
                    l.find.text.is_empty()
                        || match self.view {
                            View::Playlists => l.playlists.ready().is_some_and(|v| find.keeps(&[&v[k].name])),
                            View::Genres => l.genres.ready().is_some_and(|v| find.keeps(&[&v[k].name])),
                            View::Folders => l.folders.ready().is_some_and(|v| find.keeps(&[&v[k].name])),
                            View::Radio => l.stations.ready().is_some_and(|v| find.keeps(&[&v[k].name])),
                            _ => true,
                        }
                };
                let mut lines = Vec::new();
                if self.view == View::Playlists && l.playlists_shared_at < entries {
                    let mine: Vec<usize> = (0..l.playlists_shared_at).filter(|&k| keeps(k)).collect();
                    let shared: Vec<usize> = (l.playlists_shared_at..entries).filter(|&k| keeps(k)).collect();
                    if !mine.is_empty() {
                        lines.push(LibLine::PlaylistSection(false));
                        lines.extend(mine.into_iter().map(LibLine::Entry));
                        lines.push(LibLine::Gap);
                    }
                    if !shared.is_empty() {
                        lines.push(LibLine::PlaylistSection(true));
                        lines.extend(shared.into_iter().map(LibLine::Entry));
                    }
                } else {
                    lines.extend((0..entries).filter(|&k| keeps(k)).map(LibLine::Entry));
                }
                (lines, entries > 0)
            }
            _ => (Vec::new(), false),
        };
        if !out.is_empty() && any {
            out.push(LibLine::Gap);
        }
        out.extend(lines);
        out
    }

    /// The places in the favorite songs the filter keeps.
    pub fn favorite_places(&self) -> Vec<usize> {
        self.library.favorites.ready().map_or_else(Vec::new, |v| self.library.find.songs(v))
    }

    /// Selects the first entry of the library's section `view` once its first page came, past its places,
    /// unless the selection is already further on.
    fn onto_entries(&mut self, view: View) {
        let places = usize::from(self.place_over(view).is_some());
        let heading = usize::from(view == View::All || (view == View::Playlists && self.library.playlists.ready().is_some_and(|v| self.library.playlists_shared_at < v.len())));
        let first = if places > 0 { places + 1 + heading } else { heading };
        let l = &mut self.library;
        let (sel, has) = match view {
            View::All => (&mut l.all_sel, l.all.ready().is_some_and(|v| !v.is_empty())),
            View::Albums => (&mut l.lists.albums_sel, l.lists.albums.ready().is_some_and(|v| !v.is_empty())),
            View::Artists => (&mut l.lists.artists_sel, l.lists.artists.ready().is_some_and(|v| !v.is_empty())),
            View::Songs => (&mut l.lists.songs_sel, l.lists.songs.ready().is_some_and(|v| !v.is_empty())),
            View::Playlists => (&mut l.playlists_sel, l.playlists.ready().is_some_and(|v| !v.is_empty())),
            View::Genres => (&mut l.genres_sel, l.genres.ready().is_some_and(|v| !v.is_empty())),
            View::Folders => (&mut l.folders_sel, l.folders.ready().is_some_and(|v| !v.is_empty())),
            View::Radio => (&mut l.stations_sel, l.stations.ready().is_some_and(|v| !v.is_empty())),
            _ => return,
        };
        if has && first > 0 && sel.at < first {
            sel.at = first;
        }
    }

    /// The section the All page's shelf `k` stands for.
    fn all_section(&self, k: usize) -> Option<LibrarySection> {
        Some(self.library.all.ready()?.get(k)?.section)
    }

    /// The library section's selection and its line.
    fn library_line(&self) -> Option<LibLine> {
        let l = &self.library;
        let sel = match self.view {
            View::All => l.all_sel,
            View::Albums => l.lists.albums_sel,
            View::Artists => l.lists.artists_sel,
            View::Songs => l.lists.songs_sel,
            View::Playlists => l.playlists_sel,
            View::Genres => l.genres_sel,
            View::Folders => l.folders_sel,
            View::Radio => l.stations_sel,
            _ => return None,
        };
        self.library_lines().get(sel.at).copied()
    }

    /// Whether the profile has `view`.
    pub fn reaches(&self, view: View) -> bool {
        match view {
            View::Downloads => self.rules.sections.contains(&LibrarySection::Downloads),
            View::History | View::Stats => self.rules.sections.contains(&LibrarySection::History),
            View::Favorites => self.rules.stars,
            View::Home | View::Search | View::Equalizer | View::Settings | View::Support | View::Login => true,
            v => self.sections().contains(&v),
        }
    }

    /// The library's tab: the section last open, or the first the profile has.
    pub fn library(&self) -> View {
        if self.reaches(self.section) { self.section } else { self.sections().first().copied().unwrap_or(View::Favorites) }
    }

    /// A jam guest's: its picks are asked of the host, and the player shows the jam, which it controls by
    /// its role ([`App::offers`]).
    pub fn guest(&self) -> bool {
        self.rules.asks
    }

    /// Whether the player offers `control`: a jam guest's by its role (the core's jam controls), this
    /// computer's own player all of them.
    pub fn offers(&self, control: impl Fn(&Controls) -> Reach) -> bool {
        !self.guest() || self.devices.controls.is_some_and(|c| control(&c.controls) != Reach::Nowhere)
    }

    /// Opens a root view, closing any opened pages, and requests its data if needed.
    pub fn go(&mut self, view: View) {
        self.end_sketch();
        // A shuffled All page is shuffled anew each time it is opened.
        if view == View::All && self.view != View::All && self.library.library_sort == nori_core::browse::LibrarySort::Random {
            self.library.all = Load::Idle;
        }
        self.view = view;
        self.library.refresh_on_return = false;
        if view != View::Settings {
            self.sync_at = None;
        }
        self.device_under = None;
        if crate::chrome::tab_name(view) == crate::chrome::tab_name(View::Albums) {
            self.section = view;
        }
        self.pages.clear();
        self.full = false;
        self.focus = Focus::Main;
        self.follow_sound_page();
        self.dirty = true;
        // A list opens unfiltered.
        self.library.find = Filter::default();
        self.look_for_found();
        // What the downloads weigh, beside their place.
        if self.sections().contains(&view) && self.places().contains(&Place::Downloads) {
            self.cmds.push(Cmd::Load(Req::DownloadsSize));
        }
        self.read_view(view);
    }

    /// The waiting notice replaces the list, including its menu and keyboard shortcuts.
    pub fn library_waits(&self) -> Option<LibraryWait> {
        self.devices.library_waits.filter(|_| self.pages.is_empty() && self.view.needs_library(self.home.offline))
    }

    /// A library's first read can wait for its owner, or for a jam's host. No timer is needed.
    pub fn library_waits_changed(&mut self, waits: Option<LibraryWait>) {
        if self.devices.library_waits == waits {
            return;
        }
        self.devices.library_waits = waits;
        if waits.is_none() {
            self.library_changed();
        }
        self.dirty = true;
    }

    /// Reads what `view` shows, its filter left as it is. A list read before shows meanwhile, its cursor
    /// where it was; one that failed starts again.
    fn read_view(&mut self, view: View) {
        if view.needs_library(self.home.offline) && self.devices.library_waits.is_some() {
            return;
        }
        if self.view_failed(view) {
            let l = &mut self.library;
            match view {
                View::Home => self.home.shelves = Load::Idle,
                View::Playlists => l.playlists = Load::Idle,
                View::All => l.all = Load::Idle,
                View::Genres => l.genres = Load::Idle,
                View::Folders => l.folders = Load::Idle,
                View::Radio => l.stations = Load::Idle,
                View::Favorites => l.favorites = Load::Idle,
                view => l.lists.forget(view),
            }
        } else if self.view_ready(view) {
            self.read_list(view);
        }
        let l = &mut self.library;
        match view {
            View::Home => {
                if matches!(self.home.shelves, Load::Idle) {
                    self.home.shelves = Load::Loading;
                    self.home.mixes.clear();
                    self.home.sel = Sel::default();
                    self.read_list(view);
                }
                // Each time Home comes into sight, the queue another device left.
                self.cmds.push(Cmd::LookForOffer);
            }
            View::All if matches!(l.all, Load::Idle) => {
                l.all_seed = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), 0);
                l.all = Load::Loading;
                l.library_sort = nori_core::browse::library_sort_saved(self.prefs.list_prefs.clone());
                l.library_reversed = nori_core::browse::sort_reversed_saved(self.prefs.list_prefs.clone(), SortedList::Library);
                self.read_list(view);
            }
            View::Albums | View::Artists | View::Songs if !l.lists.read(view) => {
                l.lists.loading(view);
                self.order_saved(view);
                self.read_list(view);
            }
            // Plays change it: the list shown stays until the answer.
            View::History => {
                if matches!(l.history, Load::Idle) {
                    l.history = Load::Loading;
                }
                l.history_pages.reset();
                self.cmds.extend(l.history_pages.ask().map(|after| Cmd::Load(Req::History(after))));
            }
            View::Playlists if matches!(l.playlists, Load::Idle) => {
                l.playlists = Load::Loading;
                l.playlist_sort = nori_core::browse::playlist_sort_saved(self.prefs.list_prefs.clone());
                self.read_list(view);
            }
            View::Genres if matches!(l.genres, Load::Idle) => {
                l.genres = Load::Loading;
                self.read_list(view);
            }
            View::Folders if matches!(l.folders, Load::Idle) => {
                l.folders = Load::Loading;
                self.read_list(view);
            }
            View::Radio if matches!(l.stations, Load::Idle) => {
                l.stations = Load::Loading;
                self.read_list(view);
            }
            View::Favorites if matches!(l.favorites, Load::Idle) => {
                l.favorites = Load::Loading;
                self.read_list(view);
            }
            View::Downloads => self.cmds.push(Cmd::Load(Req::Downloads)),
            View::Stats => {
                self.stats = Stats { page: Load::Loading, ..Stats::default() };
                self.cmds.push(Cmd::Load(self.stats.req()));
            }
            View::Settings => {
                self.cmds.push(Cmd::Load(Req::Sync));
                if !self.settings.facts_asked {
                    self.settings.facts_asked = true;
                    self.cmds.push(Cmd::Load(Req::Facts));
                    self.cmds.push(Cmd::Plugin(PluginCmd::Read));
                    // Updates waiting show on the plugins' list.
                    if !self.settings.own.plugins.is_empty() && matches!(self.settings.own.shelf, crate::settings_view::Shelf::Unasked) {
                        self.cmds.push(Cmd::Plugin(PluginCmd::Look));
                    }
                }
            }
            View::Search => {
                self.search.editing |= self.search.view.is_none();
                self.cmds.push(Cmd::Load(Req::Browse));
            }
            // Each time it opens, what was paid elsewhere (a monthly payment, another device).
            View::Support => {
                self.support.opened(self.prefs.support.paid.len());
                self.cmds.push(Cmd::SupportRefresh);
            }
            _ => {}
        }
    }

    /// Asks for Home or a library list in its order and filter, from its first page; what it shows stays
    /// until the answer replaces it.
    fn read_list(&mut self, view: View) {
        self.read_rows(view);
        if self.rules.indexed {
            self.cmds.extend(self.library.lists.facets_req(view).map(Cmd::Load));
        }
    }

    /// The Library's order of list `view` as the settings keep it, for when it is first read (by the Library
    /// or by a genre's or a decade's page).
    fn order_saved(&mut self, view: View) {
        let (l, prefs) = (&mut self.library, &self.prefs.list_prefs);
        match view {
            View::Albums => l.album_order = AlbumOrder::saved(prefs.clone(), self.rules.indexed),
            View::Artists => l.artist_sort = nori_core::browse::artist_sort_saved(prefs.clone()),
            View::Songs => l.song_sort = nori_core::browse::song_sort_saved(prefs.clone()),
            _ => {}
        }
    }

    fn read_rows(&mut self, view: View) {
        let l = &mut self.library;
        match view {
            View::Home => self.cmds.push(Cmd::Load(Req::Home)),
            View::Albums | View::Artists | View::Songs => {
                let orders = l.orders();
                self.cmds.extend(l.lists.reads(view, &orders).into_iter().map(Cmd::Load));
            }
            View::Playlists => self.cmds.push(Cmd::Load(Req::Playlists)),
            View::All => self.cmds.push(Cmd::Load(Req::Library { sort: l.library_sort, reversed: l.library_reversed, seed: l.all_seed })),
            View::Genres => self.cmds.push(Cmd::Load(Req::Genres)),
            View::Folders => self.cmds.push(Cmd::Load(Req::Folders)),
            View::Radio => self.cmds.push(Cmd::Load(Req::Stations)),
            View::Favorites => self.cmds.push(Cmd::Load(Req::Favorites)),
            _ => {}
        }
    }

    pub(crate) fn open_page(&mut self, page: Page) {
        self.end_sketch();
        // Asked before the page: a provider answers both from one read of the artist, and the page then opens
        // with it in place.
        if let Page::Artist { id, source, .. } = &page {
            self.cmds.push(Cmd::Load(Req::ArtistAbout(id.clone(), source.clone())));
        }
        self.cmds.extend(page.req().map(Cmd::Load));
        // A double-click can open a result while the search field still has the keys.
        if self.view == View::Search {
            self.search.editing = false;
        }
        self.pages.push(page);
        self.focus = Focus::Main;
        self.full = false;
        self.dirty = true;
    }

    /// An import under review on its own page: `list` given (a file's), or read from `link` first. Its
    /// songs are matched a page at a time while it stays open.
    pub(crate) fn open_import(&mut self, list: Load<nori_core::m3u::ImportList>, link: Option<String>) {
        self.import_serial += 1;
        let serial = self.import_serial;
        let review = match list {
            Load::Ready(list) => {
                self.cmds.push(Cmd::ImportMatch { serial, songs: list.songs.clone(), from: 0 });
                Load::Ready(Box::new(nori_core::m3u::ImportReview::new(list, false)))
            }
            _ => Load::Loading,
        };
        self.cmds.extend(link.clone().map(|link| Cmd::ImportLink { serial, link }));
        self.open_page(Page::Import { serial, review, sel: Sel::default(), started: std::time::Instant::now(), left: None, to: ImportTo::New { link } });
    }

    /// What syncing `playlist` did: said, its page read again, and the songs it could not find offered to
    /// choose songs for.
    pub(crate) fn synced(&mut self, playlist: nori_core::Playlist, done: Result<nori_core::imported::ImportUpdated, String>) {
        use nori_core::imported::ImportUpdated;
        match done {
            Ok(ImportUpdated::Done { added, removed, ask }) => {
                self.say(crate::text::synced(added, removed), false);
                self.handle(Msg::Reload(Req::Playlist(playlist.id.clone(), nori_core::sources::playlist_at(&playlist))));
                if !ask.is_empty() {
                    self.import_serial += 1;
                    let list = nori_core::m3u::ImportList { name: Some(playlist.name.clone()), songs: ask.iter().map(|a| a.entry.clone()).collect() };
                    let mut review = nori_core::m3u::ImportReview::new(list, false);
                    review.matched(0, vec![None; ask.len()]);
                    let to = ImportTo::Missed { playlist: Box::new(playlist), asked: ask };
                    self.open_page(Page::Import { serial: self.import_serial, review: Load::Ready(Box::new(review)), sel: Sel::default(), started: std::time::Instant::now(), left: None, to });
                }
            }
            Ok(ImportUpdated::Unreadable) => self.say(crate::text::sync_unreadable(), true),
            // Syncing by itself already: its page is read again once it ends.
            Ok(ImportUpdated::Busy) => {}
            Err(e) => self.say(crate::text::sync_failed(&e), true),
        }
        self.dirty = true;
    }

    /// The import page `serial`, shown or under the pages opened after it: its songs go on being matched
    /// until it is closed.
    fn import_page(&mut self, serial: u32) -> Option<&mut Load<Box<nori_core::m3u::ImportReview>>> {
        self.pages.iter_mut().rev().find_map(|p| match p {
            Page::Import { serial: s, review, .. } if *s == serial => Some(review),
            _ => None,
        })
    }

    pub(crate) fn import_read(&mut self, serial: u32, read: Result<nori_core::m3u::LinkRead, String>) {
        if self.import_page(serial).is_none() {
            return;
        }
        let shown = match read {
            Ok(nori_core::m3u::LinkRead::List { list, cut }) => {
                self.cmds.push(Cmd::ImportMatch { serial, songs: list.songs.clone(), from: 0 });
                Load::Ready(Box::new(nori_core::m3u::ImportReview::new(list, cut)))
            }
            Ok(other) => Load::Failed(crate::text::link_unread(&other).into()),
            Err(e) => Load::Failed(e),
        };
        if let Some(review) = self.import_page(serial) {
            *review = shown;
        }
        self.dirty = true;
    }

    pub(crate) fn import_matched(&mut self, serial: u32, from: u32, page: Result<nori_core::m3u::LinkMatches, String>) {
        let mut failed = None;
        let Some(Page::Import { review, started, left, .. }) = self.pages.iter_mut().rev().find(|p| matches!(p, Page::Import { serial: s, .. } if *s == serial)) else { return };
        let next = match (page, review) {
            (Ok(page), Load::Ready(r)) => {
                r.matched(from, page.found);
                *left = nori_core::m3u::import_seconds_left(r.looked() as u32, r.picks.len() as u32, started.elapsed().as_millis() as u64);
                page.next.map(|next| Cmd::ImportMatch { serial, songs: r.list.songs.clone(), from: next })
            }
            // What was found and chosen stays.
            (Err(e), Load::Ready(r)) => {
                r.cut_short();
                failed = Some(e);
                None
            }
            _ => None,
        };
        self.cmds.extend(next);
        if let Some(e) = failed {
            self.say(e, true);
        }
        self.dirty = true;
    }

    /// A picked file's lists: none is said, one is reviewed, several are offered to choose from.
    pub(crate) fn import_file_read(&mut self, lists: Result<Vec<nori_core::m3u::ImportList>, String>) {
        match lists {
            Err(e) => self.say(e, true),
            Ok(lists) if lists.is_empty() => self.say(crate::text::import_file_empty(), true),
            Ok(mut lists) if lists.len() == 1 => self.open_import(Load::Ready(lists.remove(0)), None),
            Ok(lists) => {
                let options = lists.iter().enumerate().map(|(i, l)| (crate::text::import_list_line(l), i.to_string())).collect();
                self.overlay = Some(Overlay::Picker { title: tr("Playlists in this file").into(), options, sel: Sel::default(), target: Target::ImportList(lists) });
            }
        }
        self.dirty = true;
    }

    /// Row `row`'s stand-ins: the profile's search for its words.
    fn stand_ins_open(&mut self, row: usize) {
        let Some(Page::Import { review: Load::Ready(r), .. }) = self.pages.last() else { return };
        if r.picks.get(row) == Some(&nori_core::m3u::ImportPick::Looking) {
            return;
        }
        let Some(entry) = r.list.songs.get(row).cloned() else { return };
        self.stand_ins(row, nori_core::m3u::import_query(entry));
    }

    fn stand_ins(&mut self, row: usize, query: String) {
        let Some(Page::Import { serial, review: Load::Ready(r), .. }) = self.pages.last() else { return };
        let Some(entry) = r.list.songs.get(row).cloned() else { return };
        self.cmds.push(Cmd::StandIns { serial: *serial, row, entry, query });
    }

    /// What may stand in for row `row` of import `serial`, offered with searching again and leaving it out.
    pub(crate) fn stand_ins_found(&mut self, serial: u32, row: usize, found: Result<Vec<Song>, String>) {
        let Some(Load::Ready(r)) = self.import_page(serial) else { return };
        let title = r.list.songs.get(row).map(|e| e.title.clone()).unwrap_or_default();
        let songs = found.unwrap_or_default();
        let mut options: Vec<(String, String)> = songs.iter().enumerate().map(|(i, s)| (format!("{} · {}", s.title, s.artist), i.to_string())).collect();
        options.push((format!("{}…", tr("Search")), "search".into()));
        options.push((tr("Leave out").into(), "leave".into()));
        self.overlay = Some(Overlay::Picker { title, options, sel: Sel::default(), target: Target::StandIn { row, songs } });
        self.dirty = true;
    }

    /// Stand-in `value` picked for row `row`: one of `songs` by its place, or searching again, or none.
    fn stand_in_picked(&mut self, row: usize, songs: Vec<Song>, value: &str) -> Option<Overlay> {
        if value == "search" {
            let Some(Page::Import { review: Load::Ready(r), .. }) = self.pages.last() else { return None };
            let text = r.list.songs.get(row).cloned().map(nori_core::m3u::import_query).unwrap_or_default();
            return Some(Overlay::Input { title: tr("Search").into(), text, secret: false, target: Target::StandInSearch(row) });
        }
        let song = value.parse::<usize>().ok().and_then(|i| songs.into_iter().nth(i));
        if let Some(Page::Import { review: Load::Ready(r), .. }) = self.pages.last_mut() {
            r.choose(row, song);
        }
        None
    }

    /// Once every song was looked for, the playlist the import makes asks its name, the list's to start with;
    /// the songs a sync asked about are answered with those chosen.
    fn import_create(&mut self) {
        let Some(Page::Import { serial, review: Load::Ready(r), to, .. }) = self.pages.last() else { return };
        if self.import_sending == Some(*serial) {
            return;
        }
        if let ImportTo::Missed { playlist, asked } = to {
            self.import_sending = Some(*serial);
            self.cmds.push(Cmd::ImportAnswer { serial: *serial, playlist: (**playlist).clone(), asked: asked.clone(), picks: r.picks.clone() });
        } else if r.ready() {
            self.overlay = Some(Overlay::Input { title: crate::text::new_playlist().into(), text: crate::text::import_name(&r.list), secret: false, target: Target::ImportName });
        }
    }

    /// The import made a playlist named `name` of the songs chosen; its page goes once that is done
    /// ([`App::import_made`]).
    fn import_named(&mut self, name: String) {
        let Some(Page::Import { serial, review: Load::Ready(r), to: ImportTo::New { link }, .. }) = self.pages.last() else { return };
        self.import_sending = Some(*serial);
        self.cmds.push(Cmd::ImportPlaylist { serial: *serial, name, link: link.clone(), list: r.list.clone(), picks: r.picks.clone() });
    }

    /// Import `serial` was made a playlist, or its songs added to one: its page goes. Failed (not `made`), it
    /// stays with every song chosen.
    fn import_made(&mut self, serial: u32, made: bool) {
        self.import_sending = self.import_sending.filter(|s| *s != serial);
        let Some(at) = self.pages.iter().rposition(|p| matches!(p, Page::Import { serial: s, .. } if *s == serial)).filter(|_| made) else { return };
        // Not as Back does, which leaves the full player first.
        let shown = at + 1 == self.pages.len();
        self.pages.remove(at);
        if shown {
            self.end_sketch();
            self.reveal_library();
        }
        self.dirty = true;
    }

    /// What a nori link names is shown: its album or playlist where the open profile's library has it,
    /// else the public link it carries, in the browser.
    fn shared_opened(&mut self, at: nori_core::share::SharedAt) {
        use nori_core::share::{ShareKind, SharedAt};
        if self.view == View::Login && matches!(at, SharedAt::Here { .. }) {
            self.go(View::Home);
        }
        match at {
            SharedAt::Here { source, kind: ShareKind::Playlist, id, name } => {
                let known = nori_core::Playlist { id, source, name, ..Default::default() };
                self.open_page(Page::playlist(known, Sel::default(), &self.prefs.list_prefs));
            }
            SharedAt::Here { source, id, .. } => self.open_album(id, source),
            SharedAt::Elsewhere { name, public: Some(public) } => {
                self.cmds.push(Cmd::OpenLink(public));
                self.say(crate::text::shared_in_browser(&name), false);
            }
            SharedAt::Elsewhere { name, public: None } => self.say(crate::text::shared_elsewhere(&name), false),
        }
    }

    /// Album `id` of `source` (None: the profile's own).
    pub fn open_album(&mut self, id: String, source: Option<String>) {
        self.open_page(Page::Album { id, source, known: None, detail: Load::Loading, sel: Sel::default() });
    }

    /// Artist `id` of `source` (None: the profile's own), as one artist across the profile's sources.
    pub fn open_artist(&mut self, id: String, source: Option<String>) {
        self.open_page(Page::Artist { id, source, known: None, detail: Load::Loading, about: None, whole: false, sel: Sel::default() });
    }

    #[cfg(test)]
    pub(crate) fn open_playlist(&mut self, p: &nori_core::Playlist) {
        self.open_page(Page::playlist(p.clone(), Sel::default(), &self.prefs.list_prefs));
    }

    /// Opens the page of entry `item` (an album, artist or playlist), which shows what the entry knew until it
    /// is read, as Android's pages do.
    fn open_known(&mut self, item: Item) {
        let sel = Sel::default();
        match item {
            Item::Album(a) => self.open_page(Page::Album { id: a.id.clone(), source: a.source.clone(), known: Some(Box::new(a)), detail: Load::Loading, sel }),
            Item::Artist(a) => self.open_page(Page::Artist { id: a.id.clone(), source: a.source.clone(), known: Some(Box::new(a)), detail: Load::Loading, about: None, whole: false, sel }),
            Item::Playlist(p) => self.open_page(Page::playlist(p, sel, &self.prefs.list_prefs)),
            _ => {}
        }
    }

    /// The topmost opened page.
    pub fn page(&self) -> Option<&Page> {
        self.pages.last()
    }

    /// The page shown as a crash's journal says it (`nori_host::page_shown`): its kind and the opaque id
    /// of what it shows, else the view under it.
    pub fn shown(&self) -> String {
        match self.page() {
            Some(Page::Album { id, .. } | Page::DownloadedAlbum { id, .. }) => format!("Album {id}"),
            Some(Page::Artist { id, .. } | Page::DownloadedArtist { id, .. }) => format!("Artist {id}"),
            Some(Page::Playlist { id, .. } | Page::DownloadedPlaylist { id, .. }) => format!("Playlist {id}"),
            Some(Page::Mix { id, .. }) => format!("Mix {id}"),
            Some(Page::Genre { .. }) => "Genre".into(),
            Some(Page::Folder { .. }) => "Folder".into(),
            Some(Page::Decade { start, .. }) => format!("Decade {start}"),
            Some(Page::Row { row, .. }) => format!("HomeRow {row:?}"),
            Some(Page::Import { .. }) => "Import".into(),
            None => format!("{:?}", self.view),
        }
    }

    fn page_mut(&mut self) -> Option<&mut Page> {
        self.pages.last_mut()
    }

    /// A device arriving between Down and Enter must not turn Pair into a cast or a transfer.
    pub fn update_devices(&mut self, update: impl FnOnce(&mut Devices)) {
        let d = &mut self.devices;
        if !self.full || self.panel != Panel::Devices {
            return update(d);
        }
        let selected = d.rows().get(d.sel.at).map(|&row| {
            let (kind, source, id) = d.identity(row);
            (kind, source.to_owned(), id.to_owned())
        });
        let waited = matches!(d.rows().get(d.sel.at), Some(DeviceRow::Knock(_) | DeviceRow::Ask(_)));
        d.order = d.places().order;
        let drawn: Vec<String> = d.list.iter().map(|d| d.id.clone()).collect();
        update(d);
        // An arrow drawn for a device's place in the list is not to open the page of the one there now.
        if !d.list.iter().map(|d| &d.id).eq(&drawn) {
            self.hits.retain(|(_, h)| !matches!(h, Hit::Button(Button::DevicePage(_))));
        }
        let page_gone = matches!(&self.overlay, Some(Overlay::DevicePage { id }) if d.with_page(id).is_none());
        if page_gone || (!d.local_audio() && matches!(self.overlay, Some(Overlay::Picker { target: Target::Device, .. }))) {
            self.overlay = None;
        }
        if let Some((kind, source, id)) = selected {
            let rows = d.rows();
            let at = rows.iter().position(|&r| d.identity(r) == (kind, source.as_str(), id.as_str()));
            if let Some(at) = at {
                d.sel.across = (at, d.sel.across());
                d.sel.at = at;
            } else {
                // The next who waits, once one is answered. Never the row of the jam a guest would leave.
                let waits = |r: &DeviceRow| matches!(r, DeviceRow::Knock(_) | DeviceRow::Ask(_));
                let from = d.sel.at.min(rows.len());
                let next = rows[from..].iter().position(waits).map(|k| from + k).or_else(|| rows[..from].iter().rposition(waits)).filter(|_| waited);
                let rest = || rows.iter().position(|r| *r == DeviceRow::Here).or_else(|| rows.iter().position(|r| *r == DeviceRow::Listen));
                d.sel = Sel::on(next.or_else(rest).unwrap_or(0));
                d.settle(true);
            }
        }
    }

    /// Opens the full player on panel `p`; the same again closes it. The queue, lyrics and devices take
    /// the keys.
    pub fn set_panel(&mut self, p: Panel) {
        if self.full && self.panel == p {
            return self.close_full();
        }
        if p == Panel::Devices && !self.devices.shown() {
            return self.say(crate::text::remote_off(), false);
        }
        self.panel = p;
        self.open_full();
        match p {
            // Select the playing song.
            Panel::Queue => {
                let current = self.queue.as_ref().map_or(-1, |q| q.index);
                if let Some(row) = self.queue_order().iter().position(|&i| i == current as usize) {
                    self.queue_sel.at = row;
                }
            }
            // Select the device playing.
            Panel::Devices => {
                let d = &mut self.devices;
                d.expanded = false;
                d.order.clear();
                let rows = d.rows();
                let at = rows.iter().position(|r| match r {
                    DeviceRow::Device(i) => d.active.as_ref().is_some_and(|(id, _)| id == &d.list[*i].id),
                    DeviceRow::Cast => d.active.is_none(),
                    _ => false,
                });
                d.sel = Sel::on(at.unwrap_or(0));
            }
            Panel::Lyrics => self.lyrics_wake = Some(Instant::now()),
            Panel::Playing => {}
        }
    }

    fn open_full(&mut self) {
        if !self.full {
            self.ask_slots();
        }
        self.full = true;
        self.focus = Focus::Panel;
        if self.panel == Panel::Lyrics {
            self.lyrics_wake = Some(Instant::now());
        }
    }

    fn close_full(&mut self) {
        self.full = false;
        self.focus = Focus::Main;
        self.reveal_library();
    }

    /// The owner may have returned under the player or a detail page.
    /// Read the list marked idle by library_changed only when it is visible.
    fn reveal_library(&mut self) {
        if self.pages.is_empty() && std::mem::take(&mut self.library.refresh_on_return) {
            self.read_view(self.view);
        }
    }

    fn toggle_full(&mut self) {
        if self.full {
            self.close_full();
        } else {
            self.set_panel(self.panel);
        }
    }

    /// The next (or previous) panel of the full player.
    fn cycle(&mut self, forward: bool) {
        if !self.full {
            return self.dirty = false;
        }
        let shown: Vec<Panel> = PANELS.into_iter().filter(|p| *p != Panel::Devices || self.devices.shown()).collect();
        let at = shown.iter().position(|p| *p == self.panel).unwrap_or(0);
        let n = shown.len();
        let to = shown[if forward { (at + 1) % n } else { (at + n - 1) % n }];
        if to == Panel::Devices {
            return self.set_panel(to);
        }
        self.panel = to;
        self.open_full();
    }

    /// What the session's lyrics view shows now (`Handle::lyrics_heard`); another song's, still on its
    /// way, is let go.
    pub fn lyrics_now(&mut self, now: nori_core::lyrics_follow::LyricsNow) {
        if now.song() != self.song.as_ref().map(nori_core::Keyed::key).as_ref() {
            return;
        }
        self.lyrics = Words::of(now, self.now.position(Instant::now()));
        self.lyrics_wake = Some(Instant::now());
        // Better words of the song may have fewer lines than those scrolled through.
        let lines = self.lyrics.found().map_or(0, |l| l.pick.lyrics.lines.len());
        self.lyrics_sel = self.lyrics_sel.filter(|_| lines > 0).map(|(at, since)| (at.min(lines - 1), since));
    }

    // ---- what comes in ----

    pub fn handle(&mut self, msg: Msg) {
        // Handlers clear `dirty` when nothing changed; an earlier message in the batch stays dirty.
        let was = std::mem::replace(&mut self.dirty, true);
        self.take(msg);
        self.follow_sound_page();
        self.dirty |= was;
    }

    fn take(&mut self, msg: Msg) {
        match msg {
            #[cfg(unix)]
            Msg::HungUp => self.quit = true,
            Msg::Key(k) => self.key(k),
            Msg::Mouse(m, at) => self.mouse_event(m, at),
            Msg::Paste(text) => self.paste(&text),
            Msg::Resize => {}
            // Regaining focus redraws; the runner decides whether fully.
            Msg::Focus(on) => {
                self.in_sight = on;
                if !on {
                    self.shown.reveal = None;
                    self.shown.sketch = None;
                }
                self.dirty = on;
            }
            Msg::Engine(e) => self.engine(e),
            Msg::Data(req, r) => self.data(req, r),
            Msg::SupportGiven(Ok(Some(url))) => {
                let seals = self.prefs.support.paid.len();
                self.support.gave(url, seals);
                self.dirty = true;
            }
            Msg::SupportGiven(Ok(None)) | Msg::SupportCard(Ok(_)) | Msg::SupportMonthly(Ok(None)) => self.dirty = true,
            Msg::SupportMonthly(Ok(Some(months))) => self.say(crate::text::support_thanks_months(months), false),
            Msg::SupportGiven(Err(e)) | Msg::SupportCard(Err(e)) | Msg::SupportMonthly(Err(e)) => self.say(e, true),
            // The runner has read the settings again.
            // A seal more than the page saw is thanked for, the newest when several came at once.
            Msg::SupportRefreshed => {
                let paid = &self.prefs.support.paid;
                if self.support.seals(paid.len()) && self.view == View::Support && self.overlay.is_none() {
                    let southern = crate::art::Day::now().southern;
                    if let Some(s) = nori_core::support::support_stamps(paid.clone(), southern).last() {
                        self.overlay = Some(Overlay::Thanks { season: s.season });
                    }
                }
                self.dirty = true;
            }
            Msg::Cover { art, colours, .. } => {
                if let Some(c) = colours {
                    if self.cover_art.as_deref() == Some(&art) {
                        self.colours = Some(c);
                        self.retheme();
                    }
                }
            }
            Msg::Lyrics(now) => self.lyrics_now(now),
            Msg::Search(v) => {
                if v.query == self.search.text.trim() && self.search.view.as_ref().is_none_or(|shown| v.turn >= shown.turn) {
                    self.search.show(v);
                }
            }
            Msg::Note { text, error } => self.say(text, error),
            Msg::Curve { text, arrival } => {
                self.curve_arrival = Some(arrival);
                self.say(text, false);
            }
            Msg::Indexed(text) => {
                if self.view == View::Downloads {
                    self.cmds.push(Cmd::Load(Req::Downloads));
                }
                self.say(text, false);
                self.library_changed();
                if self.settings.facts_asked {
                    self.cmds.push(Cmd::Load(Req::Facts));
                }
            }
            Msg::ImportRead(serial, read) => self.import_read(serial, read),
            Msg::Synced(playlist, done) => self.synced(playlist, done),
            // Imported playlists synced by themselves: the playlists, and those on screen, read again.
            Msg::Imported => {
                self.handle(Msg::Reload(Req::Playlists));
                let shown: Vec<Req> = self.pages.iter().filter_map(Page::req).filter(|r| matches!(r, Req::Playlist(..))).collect();
                self.cmds.extend(shown.into_iter().map(Cmd::Load));
            }
            Msg::ImportMatched(serial, from, page) => self.import_matched(serial, from, page),
            Msg::ImportMade(serial, made) => self.import_made(serial, made),
            Msg::ImportFile(lists) => self.import_file_read(lists),
            Msg::StandIns(serial, row, found) => self.stand_ins_found(serial, row, found),
            Msg::Cast(c) => self.update_devices(|d| d.cast = c),
            Msg::PlaylistDeleted(req) => {
                if self.page().and_then(Page::req).as_ref() == Some(&req) {
                    self.back();
                }
            }
            // A page or list on screen, read again.
            Msg::Reload(Req::Work) => {
                self.cmds.push(Cmd::Load(Req::Work));
                // Recheck the active profile before offering Clear when Settings next opens.
                if self.view != View::Settings {
                    self.settings.facts_asked = false;
                }
                // Many downloads are removed on a thread of their own, which says so once it is done.
                if self.view == View::Downloads {
                    self.cmds.push(Cmd::Load(Req::Downloads));
                }
                if let Some(songs) = self.page().and_then(Page::songs).filter(|s| !s.is_empty()) {
                    self.cmds.push(Cmd::ReadDownloads(songs.iter().map(nori_core::Keyed::key).collect()));
                }
            }
            Msg::Reload(Req::Facts) => {
                if self.view == View::Settings {
                    self.cmds.push(Cmd::Load(Req::Facts));
                } else {
                    self.settings.facts_asked = false;
                }
            }
            Msg::Reload(Req::Sync) => {
                self.cmds.push(Cmd::Load(Req::Sync));
                if self.view != View::Settings || self.full {
                    self.dirty = false;
                }
            }
            Msg::Reload(Req::Playlists) => {
                if self.view == View::All {
                    self.read_rows(View::All);
                } else {
                    self.library.all = Load::Idle;
                }
                if let Some(view) = &self.search.view {
                    if view.answer.result().into_iter().chain(view.groups.iter().map(|g| &g.result)).any(|r| !r.playlists.is_empty()) {
                        self.cmds.push(Cmd::SearchServer(view.query.clone()));
                    }
                }
                for page in &self.pages {
                    if let Page::Row { row: Some(row @ HomeRow::Playlists), .. } = page {
                        self.cmds.push(Cmd::Load(Req::Row { row: *row, offset: 0 }));
                    }
                }
                if self.library.playlists.ready().is_some() {
                    self.cmds.push(Cmd::Load(Req::Playlists));
                }
                // Home.s playlists row is read with Home.
                let rows = |s: &Option<Shelf>| s.as_ref().is_some_and(|s| matches!(s.row, Some(HomeRow::Playlists)));
                if self.home.rows().iter().any(rows) {
                    self.cmds.push(Cmd::Load(Req::Home));
                }
            }
            Msg::Reload(Req::Stations) => {
                if self.view == View::Radio {
                    self.read_rows(View::Radio);
                } else {
                    self.library.stations = Load::Idle;
                }
            }
            Msg::Reload(req) => {
                if self.pages.iter().any(|p| p.req().as_ref() == Some(&req)) {
                    self.cmds.push(Cmd::Load(req));
                }
            }
            Msg::Offer(offer) => {
                let (here, playing) = (self.song.as_ref().map(nori_core::Keyed::key), self.now.state == State::Playing);
                self.home.offer.found(offer, here, playing);
            }
            Msg::LoggedIn(r) => {
                if let Err(said) = r {
                    self.login.flow.on(AddEvent::Refused { said });
                }
            }
            Msg::Reachable(r) => self.unreachable = r.err(),
            Msg::NetworkBack if self.failing() && !self.lyrics_focused() => self.refresh(),
            Msg::NetworkBack => {}
            // Another device playing shows its own volume.
            Msg::Volume(v) if self.devices.active.is_none() => self.volume = v,
            Msg::Volume(_) => self.dirty = false,
            Msg::OnboardEq(view) => self.onboard = Some(view),
            // The seals are read again as the page is drawn; Favorites lists what is liked now, read again in
            // place (the list and the cursor stay while it comes), or once it is shown again.
            Msg::Starred if self.view == View::Favorites && self.library.favorites.ready().is_some() => self.cmds.push(Cmd::Load(Req::Favorites)),
            Msg::Starred => {
                if !matches!(self.library.favorites, Load::Loading) {
                    self.library.favorites = Load::Idle;
                }
                // A plugin's Artists and Albums are the account's subscriptions and saved releases: a like
                // changes which it lists. Read again in place, the list and the cursor kept while it comes.
                if matches!(self.view, View::Artists | View::Albums) {
                    self.read_rows(self.view);
                }
            }
            Msg::AnalysisOffer(offer) => {
                let (title, lines) = crate::text::analysis_offer(&offer);
                self.overlay = Some(Overlay::Confirm { scroll: 0, link: None, title, lines, yes: crate::text::analyze().into(), cmd: Box::new(Cmd::AnalyseDownloads), other: None });
            }
            Msg::DownloadAsk(id, ask) => {
                let (title, note) = crate::text::download_ask(&ask);
                self.overlay = Some(Overlay::Confirm { other: None, scroll: 0, link: None, title, lines: vec![note], yes: crate::text::download().into(), cmd: Box::new(Cmd::DownloadAnswered(id, true)) });
            }
            Msg::DownloadLocationChecked(result) => {
                self.download_location_work = None;
                match result {
                    Ok((None, 0)) => self.set_download_location(None, false),
                    Ok((parent, count)) => {
                        let (title, options) = if count == 0 {
                            (tr("Download location"), vec![(tr("Use folder").into(), "use".into())])
                        } else {
                            (tr("Move existing downloads?"), vec![(tr("Keep in place").into(), "keep".into()), (tr("Move downloads").into(), "move".into())])
                        };
                        self.overlay = Some(Overlay::Picker {
                            title: title.into(),
                            options,
                            sel: Sel::default(),
                            target: Target::ConfirmDownloadLocation { parent, has_downloads: count > 0 },
                        });
                    }
                    Err(_) => self.say(tr("Choose a folder nori can write to"), true),
                }
            }
            Msg::DownloadLocationSet(result) => {
                let work = self.download_location_work.take();
                if result.is_err() {
                    let said = match work {
                        Some(DownloadLocationWork::Applying { move_existing: true }) => tr("Could not move all downloads. Check the storage and free space."),
                        _ => tr("Choose a folder nori can write to"),
                    };
                    self.say(said, true);
                }
            }
            Msg::SharedAt(at) => self.shared_opened(at),
            Msg::Shared(link) => match (link, &mut self.overlay) {
                (Some(link), Some(Overlay::Share(_))) => self.overlay = Some(Overlay::ShareLink { link }),
                (None, Some(Overlay::Share(d))) => {
                    d.busy = false;
                    self.say(crate::text::share_failed(), true);
                }
                _ => self.dirty = false,
            },
            // The runner read the devices into `devices`, the settings in effect, and the rules.
            Msg::Remote | Msg::Overridden | Msg::Rules => {}
            Msg::Jam(Ok(())) => {
                self.panel = Panel::Queue;
                self.invite();
            }
            Msg::Jam(Err(e)) => self.say(crate::text::jam_failed(&e, true), true),
            Msg::RepoAdded(added) => match (&mut self.overlay, added) {
                (Some(Overlay::AddRepo { .. }), nori_plugins::RepoAdd::Added { .. }) => {
                    self.overlay = None;
                    self.cmds.push(Cmd::Plugin(PluginCmd::Look));
                }
                (Some(Overlay::AddRepo { problem, busy, .. }), nori_plugins::RepoAdd::Failed { problem: why }) => {
                    *problem = Some(why);
                    *busy = false;
                }
                (_, nori_plugins::RepoAdd::Added { .. }) => self.cmds.push(Cmd::Plugin(PluginCmd::Look)),
                (_, nori_plugins::RepoAdd::Failed { problem }) => self.say(crate::text::repo_problem(problem), true),
            },
            Msg::Joined(Err(e)) => match &mut self.overlay {
                Some(Overlay::Join { error, busy, .. }) => {
                    *error = Some(e.clone());
                    *busy = false;
                }
                _ => self.say(e.clone(), true),
            },
            Msg::CodeStep { event, .. } => match &mut self.overlay {
                Some(Overlay::Account { flow, .. }) => {
                    flow.on(event);
                }
                _ => self.dirty = false,
            },
            // The runner opens the profile again as the identity chosen, and keeps a scrobbling account.
            Msg::IdentityChosen(Ok(())) | Msg::ScrobblerSignedIn { .. } => {}
            // Signing in waits for the page allowing nori, then Done.
            Msg::ScrobblerApproval { profile, form, approval } => match approval {
                Ok(a) => {
                    let kind = form.kind;
                    let form = Box::new(nori_core::scrobblers::ScrobblerForm { approved: a.token, ..*form });
                    let cmd = Box::new(Cmd::Scrobbler { profile, change: ScrobblerChange::SignIn(form) });
                    self.overlay = Some(crate::text::scrobbler_allow(kind, &a.page, cmd));
                }
                Err(e) => self.say(crate::text::scrobbler_approval_failed(&e), true),
            },
            Msg::IdentityChosen(Err(e)) => self.say(crate::text::identity_failed(&e), true),
            // The runner opens these, and the profiles a jam is joined and left with.
            Msg::SignedIn(r) => match &mut self.overlay {
                Some(Overlay::Account { flow, .. }) => {
                    flow.on(SignInEvent::Answered { result: r });
                    if flow.shown == nori_core::providers::flow::SignInShown::Closed {
                        self.overlay = None;
                    }
                }
                _ if matches!(r, nori_core::providers::SignInResult::SignedIn { .. }) => {}
                _ => {
                    let kind = self.prefs.active_server().map(|p| p.kind.clone()).unwrap_or_default();
                    let said = crate::text::sign_in(&self.provider_words(&kind).name, &r);
                    self.say(said, true);
                }
            },
            Msg::Preview(Ok(p)) => {
                self.settings.got();
                let turns_on = self.settings.alone.offer() == Some(p.card.id.as_str()) || !self.settings.own.plugins.iter().any(|c| c.id == p.card.id);
                self.overlay = Some(preview_sheet(p, turns_on, &self.settings.own.repos));
            }
            Msg::Installed(Ok(id)) => {
                self.settings.got();
                self.say(crate::text::plugin_installed(), false);
                if self.settings.alone.offer() == Some(id.as_str()) {
                    while self.settings.leave() {}
                    self.plugins_left();
                    self.cmds.push(Cmd::Plugin(PluginCmd::TurnOnChosen(id)));
                }
            }
            Msg::Installed(Err(e)) | Msg::Preview(Err(e)) => {
                self.settings.got();
                self.say(crate::text::plugin_refused(&e), true);
            }
            Msg::PickedInstalled { plugin, on } => {
                self.cmds.push(Cmd::Plugin(PluginCmd::Read));
                self.welcome_on(if on { WelcomeEvent::Installed { plugin } } else { WelcomeEvent::InstallRefused { plugin } });
            }
            Msg::Slots { song, info, status } => {
                if self.song.as_ref().is_some_and(|s| s.id == song) {
                    self.slots.info = Some((song, info));
                    self.slots.status = status;
                }
            }
            Msg::Updated(looked) => {
                let name = |id: String| self.settings.own.plugins.iter().find(|c| c.id == id).map_or(id, |c| c.name.clone());
                let said = if looked.waiting.is_empty() {
                    crate::text::plugins_updated(&looked.updated.into_iter().map(|u| (name(u.id), u.to)).collect::<Vec<_>>())
                } else {
                    crate::text::plugins_waiting(&looked.waiting.into_iter().map(|u| name(u.id)).collect::<Vec<_>>())
                };
                self.say(said, false);
                self.cmds.push(Cmd::Plugin(PluginCmd::Read));
            }
            Msg::PluginsChanged => self.cmds.push(Cmd::Plugin(PluginCmd::Read)),
            #[cfg(feature = "sign-in-window")]
            Msg::SignInWindowDone { .. } => {}
            Msg::From(..) | Msg::Opened(..) | Msg::SignedOut | Msg::Joined(Ok(_)) | Msg::Left(_) | Msg::Offers(_) | Msg::Readme { .. } | Msg::PluginSignIn { .. } | Msg::BackedUp(_) | Msg::Restored(_) | Msg::ProfilesSynced(_) | Msg::SyncChanged | Msg::SyncEvent(_) | Msg::NeededInstalled | Msg::Moved | Msg::OtherAccount(_) => {}
        }
    }

    fn engine(&mut self, e: Event) {
        match e {
            Event::State(s) => {
                // Restart the clock from now: the engine's status may still predate this event.
                let t = Instant::now();
                self.now.position_ms = self.now.position(t);
                self.now.at = t;
                self.now.state = s;
                if s == State::Playing {
                    self.lyrics_wake = Some(Instant::now());
                }
                // Music started: Home lets the offer go.
                let here = self.song.as_ref().map(nori_core::Keyed::key);
                self.home.offer.still(here, s == State::Playing);
            }
            Event::Song { .. } | Event::Looped { .. } => {}
            Event::Error { id, kind, .. } => {
                let message = crate::text::playback_error(kind);
                match id.and_then(|id| self.shared.song(&id)) {
                    Some(song) => self.say(format!("“{}” · {message}", song.title), true),
                    None => self.say(message, true),
                }
            }
            Event::Buffering(on) => self.now.buffering = on,
            Event::Output { name } => {
                self.curve_arrival = None;
                self.say(tr("Playing on {name}").replace("{name}", &name), false);
                self.update_devices(|d| {
                    d.output.clone_from(&name);
                    d.reported_output = name;
                });
            }
            Event::Mixing(on) => self.now.mixing = on,
            Event::Mixes { in_ms, out } => (self.now.mix_in_ms, self.now.mix_out) = (in_ms, out),
            Event::Waiting(true) => self.say(crate::text::waiting_for_server(), true),
            // Why playback stopped is the error before it, kept on screen; bridging shows with the queue.
            // How a jam's host is followed is the core's jam controls' to show.
            // What a station announces is its song's title, read with what plays.
            Event::Title(_) | Event::Stopped { .. } | Event::Bridge { .. } | Event::Waiting(false) | Event::Position { .. } | Event::Placed { .. } | Event::Awake(_) | Event::Following(_) | Event::OutputPlaying { .. } | Event::LongPause | Event::Focus { .. } => {}
        }
    }

    /// Asks the plugins that fill a place for the playing song's info and the player's status.
    fn ask_slots(&mut self) {
        if let Some(song) = self.song.clone().filter(|_| self.slots.asked) {
            self.cmds.push(Cmd::Plugin(PluginCmd::Ask(Box::new(song))));
        }
    }

    /// The audible song, as read from the engine; on a change, cover and lyrics follow.
    pub fn heard(&mut self, song: Option<Song>) {
        let changed = self.song.as_ref().map(|s| &s.id) != song.as_ref().map(|s| &s.id);
        self.song = song;
        // The player came to show the song offered.
        self.home.offer.still(self.song.as_ref().map(nori_core::Keyed::key), self.now.state == State::Playing);
        if !changed {
            return;
        }
        self.transition = None;
        self.ask_slots();
        let art = self.song.as_ref().and_then(|s| s.cover_art.clone());
        if art != self.cover_art {
            self.colours = None;
            self.retheme();
        }
        self.cover_art = art.clone();
        if let Some(art) = art {
            self.cmds.push(Cmd::Cover(art));
        }
        self.lyrics_sel = None;
    }

    fn data(&mut self, req: Req, r: Result<Data, String>) {
        match (req, r) {
            (Req::Home, Ok(Data::HomeFilters(filters))) => {
                if self.home.selected.as_ref().is_some_and(|f| !filters.contains(f)) {
                    self.home.selected = None;
                    self.home.filtered = None;
                }
                self.home.filters = filters;
            }
            (Req::FilteredHome(filter), result) if self.home.selected.as_ref() == Some(&filter) => {
                match result {
                    Ok(Data::HomeShelves(shelves)) => self.home.filtered = Some(shelves),
                    Err(e) => {
                        self.home.selected = None;
                        self.home.filtered = None;
                        self.say(e, true);
                    }
                    _ => {}
                }
            }
            (Req::Home, Ok(Data::HomeShelves(shelves))) => {
                self.home.show(shelves);
            }
            (Req::Home, Ok(Data::Mixes(tiles))) => {
                self.home.mixes = tiles;
                self.home.settle(true);
            }
            // Its shelves come empty first: with nothing on them, the page says why.
            (Req::Home, Err(e)) => match self.home.shelves.ready() {
                Some(rows) if rows.iter().flatten().any(|s| !s.items.is_empty()) => {}
                _ => self.home.shelves = Load::Failed(e),
            },
            // The Library's Albums, Artists and Songs lists, and those of the genre's or the decade's page asking.
            (req @ (Req::Albums { .. } | Req::Artists | Req::Songs { .. } | Req::LibraryFacets { .. }), r) => {
                let orders = self.library.orders();
                match self.library.lists.took(req, r, &orders) {
                    Took::Stale => self.dirty = false,
                    Took::Listed(view, next) => {
                        self.cmds.extend(next.into_iter().map(Cmd::Load));
                        self.onto_entries(view);
                        // Find may keep nothing of a page: on to the next.
                        if view == self.view && !self.library.find.text.is_empty() {
                            self.more();
                        }
                    }
                    Took::Kept => {}
                }
            }
            (Req::Scoped(scope, req), r) => {
                let orders = self.library.orders();
                let lists = self.pages.iter_mut().rev().find_map(|p| match p {
                    Page::Genre { scoped, .. } | Page::Decade { scoped, .. } if scoped.lists.scope.as_ref() == Some(&scope) => Some(&mut scoped.lists),
                    _ => None,
                });
                match lists.map(|l| l.took(*req, r, &orders)) {
                    None | Some(Took::Stale) => self.dirty = false,
                    Some(Took::Listed(_, next)) => self.cmds.extend(next.into_iter().map(Cmd::Load)),
                    Some(Took::Kept) => {}
                }
            }
            (Req::Playlists, Ok(Data::Playlists(nori_core::browse::SplitPlaylists { mut mine, shared }))) => {
                self.library.playlists_shared_at = mine.len();
                mine.extend(shared);
                self.library.playlists = Load::Ready(mine);
                self.onto_entries(View::Playlists);
            }
            (Req::Playlists, Err(e)) => self.library.playlists.fail(e),
            (Req::Library { sort, reversed, seed }, _) if (sort, reversed, seed) != (self.library.library_sort, self.library.library_reversed, self.library.all_seed) => self.dirty = false,
            (Req::Library { .. }, Ok(Data::Library(v))) => {
                self.library.all = Load::Ready(all_shelves(v));
                self.onto_entries(View::All);
            }
            (Req::Library { .. }, Err(e)) => self.library.all.fail(e),
            (Req::Genres, Ok(Data::Genres(v))) => {
                self.library.genres = Load::Ready(v);
                self.onto_entries(View::Genres);
            }
            (Req::Genres, Err(e)) => self.library.genres.fail(e),
            (Req::Folders, Ok(Data::Folders(v))) => {
                self.library.folders = Load::Ready(v);
                self.onto_entries(View::Folders);
            }
            (Req::Folders, Err(e)) => self.library.folders.fail(e),
            (Req::Stations, Ok(Data::Stations(v))) => {
                self.library.stations = Load::Ready(v);
                self.onto_entries(View::Radio);
            }
            (Req::Stations, Err(e)) => self.library.stations.fail(e),
            (Req::Browse, Ok(Data::Browse(b))) => {
                self.search.browse = Some(b);
                self.search.settle(true);
            }
            // An index that cannot be read offers nothing to browse; the field still searches.
            (Req::Browse, Err(_)) => {
                self.search.browse.get_or_insert_default();
            }
            (Req::PlaylistAlbum(album), answer) if matches!(&self.overlay, Some(Overlay::Picker { target: Target::PlaylistAlbum(asked), .. }) if *asked == album) => {
                self.overlay = None;
                match answer {
                    Ok(Data::Songs(songs, _)) if !songs.is_empty() => self.pick_playlist(songs),
                    Err(e) => self.say(e, true),
                    _ => self.say(tr("Nothing to play"), true),
                }
            }
            (Req::PlaylistChoices(asked), answer) if matches!(&self.overlay, Some(Overlay::Picker { target: Target::Playlist { songs, .. }, .. }) if *songs == asked) => {
                match answer {
                    Ok(Data::PlaylistChoices(choices)) => {
                        let (prefs, kinds) = (&self.prefs, &self.settings.own.kinds);
                        let named = |source: &Option<String>| crate::text::source_name(prefs, kinds, source);
                        let mut options = vec![(crate::text::new_playlist().into(), String::new())];
                        options.extend(choices.iter().enumerate().map(|(i, c)| (crate::text::playlist_choice(c, asked.len(), named), i.to_string())));
                        self.overlay = Some(Overlay::Picker { title: crate::text::add_to_playlist().into(), options, sel: Sel::default(), target: Target::Playlist { songs: asked, choices, query: String::new(), searching: false } });
                    }
                    Err(e) => {
                        self.overlay = None;
                        self.say(e, true);
                    }
                    _ => {}
                }
            }
            (Req::Favorites, Ok(Data::Favorites(v))) => self.library.favorites = Load::Ready(v),
            (Req::Favorites, Err(e)) => self.library.favorites.fail(e),
            (Req::History(after), Ok(Data::History(page))) => {
                let l = &mut self.library;
                if !l.history_pages.answered(&after, page.next.map(Some)) {
                    return self.dirty = false;
                }
                let songs = page.entries;
                match &mut l.history {
                    Load::Ready(have) if after.is_some() => have.extend(songs),
                    slot => *slot = Load::Ready(songs),
                }
            }
            (Req::History(after), Err(e)) => {
                let l = &mut self.library;
                l.history_pages.failed(&after);
                if after.is_none() {
                    l.history = Load::Failed(e);
                }
            }
            (Req::Stats { period, source, .. }, r) if (period, source) != (self.stats.period, self.stats.source) || self.view != View::Stats => {
                drop(r);
                self.dirty = false;
            }
            (Req::Stats { .. }, Ok(Data::Stats(page, server))) => {
                self.stats.server = server.or(self.stats.server);
                if self.stats.ranking.len(&page.stats) == 0 {
                    self.stats.choose(Ranking::ALL.into_iter().find(|r| r.len(&page.stats) > 0).unwrap_or(Ranking::Songs));
                }
                self.stats.page = Load::Ready(page);
            }
            (Req::Stats { .. }, Err(e)) => self.stats.page = Load::Failed(e),
            (Req::DownloadsSize, Ok(Data::DownloadsSize(bytes))) => self.library.downloads_bytes = Some(bytes),
            (Req::DownloadsSize, Err(_)) => self.dirty = false,
            (Req::Downloads | Req::DownloadProgress { .. }, Ok(Data::Downloads(mut d))) => {
                let held = self.work.as_ref().is_some_and(|w| w.held());
                let prev = self.downloads.ready().and_then(|old| old.kind);
                let kinds = nori_core::library::download_kinds(&d.stored);
                d.kind = prev.filter(|k| kinds.contains(k));
                self.downloads_at = d.refresh_at().filter(|_| !held);
                self.downloads = Load::Ready(d);
            }
            (Req::DownloadProgress { .. }, Ok(Data::DownloadProgress(s, failures))) => {
                let held = self.work.as_ref().is_some_and(|w| w.held());
                if let Load::Ready(d) = &mut self.downloads {
                    let s = *s;
                    (d.active, d.saved, d.queued, d.queued_more, d.failed, d.failed_more, d.failures) = (s.active, s.saved, s.queued, s.queued_more, s.failed, s.failed_more, failures);
                    self.downloads_at = d.refresh_at().filter(|_| !held);
                }
            }
            (Req::Downloads | Req::DownloadProgress { .. }, Err(e)) => self.downloads = Load::Failed(e),
            (Req::Work, Ok(Data::Work(w))) => {
                // One held stands still until the session says so ([`Req::Work`] read again).
                self.work_at = w.as_ref().is_some_and(|w| !w.held()).then(|| Instant::now() + WORK_EVERY);
                self.work = w;
            }
            // Followed while it runs on Settings; once it ends, the index's counts read again.
            (Req::Sync, Ok(Data::Sync(syncing, sync))) => {
                let ended = self.settings.facts.syncing && !syncing;
                self.sync_at = (syncing && self.view == View::Settings).then(|| Instant::now() + WORK_EVERY);
                if ended && self.settings.facts_asked {
                    self.cmds.push(Cmd::Load(Req::Facts));
                }
                let changed = self.settings.synced(syncing, sync);
                if !changed || self.view != View::Settings || self.full {
                    self.dirty = false;
                }
            }
            (Req::Outputs, Ok(Data::Outputs(names))) => {
                if let Some(Overlay::Picker { target: Target::Device, options, sel, .. }) = &mut self.overlay {
                    if options.is_empty() {
                        *options = crate::settings_view::output_options(&names, &self.settings.own.device);
                        *sel = Sel::on(options.iter().position(|(_, v)| v == &self.settings.own.device).unwrap_or(0));
                    }
                }
            }
            (Req::Facts, Ok(Data::Facts(f))) => self.settings.set_facts(*f),
            (Req::Facts, Err(_)) => {}
            (Req::Row { row, offset }, r) => {
                let Some(Page::Row { items, pages, .. }) = self.pages.iter_mut().rev().find(|p| matches!(p, Page::Row { row: Some(at), .. } if *at == row)) else { return self.dirty = false };
                match r {
                    Ok(Data::Row(v, done)) => {
                        if !pages.answered(&offset, (!done).then_some(offset + v.len() as u32)) {
                            return self.dirty = false;
                        }
                        items.truncate(offset as usize);
                        items.extend(v);
                    }
                    _ => pages.failed(&offset),
                }
            }
            // A page without its about part is still the page.
            (Req::ArtistAbout(id, source), r) => {
                let Ok(Data::ArtistAbout(a)) = r else { return };
                for page in self.pages.iter_mut() {
                    if let Page::Artist { id: of, source: of_source, about, .. } = page {
                        if *of == id && *of_source == source {
                            *about = Some(a.clone());
                        }
                    }
                }
            }
            (req, r) => {
                // A genre's or a decade's page read: the list it shows, read with it.
                let mut scoped = None;
                let depth = self.pages.len();
                for (at, page) in self.pages.iter_mut().enumerate().rev() {
                    if page.req().as_ref() != Some(&req) {
                        continue;
                    }
                    // What of its songs is downloaded, for its head's download entry.
                    if let Ok(Data::Album(d)) = &r {
                        self.cmds.push(Cmd::ReadDownloads(d.songs.iter().map(nori_core::Keyed::key).collect()));
                    }
                    if let Ok(Data::Playlist(d, _)) = &r {
                        self.cmds.push(Cmd::ReadDownloads(d.songs.iter().map(nori_core::Keyed::key).collect()));
                    }
                    if let Ok(Data::Mix(d)) = &r {
                        self.cmds.push(Cmd::ReadDownloads(d.songs.iter().map(nori_core::Keyed::key).collect()));
                    }
                    match (&mut *page, r) {
                        (Page::Album { detail, .. } | Page::DownloadedAlbum { detail, .. }, Ok(Data::Album(d))) => *detail = Load::Ready(d),
                        (Page::Artist { detail, sel, .. } | Page::DownloadedArtist { detail, sel, .. }, Ok(Data::Artist(d))) => {
                            // The first album, under its shelf's name.
                            if sel.at == 0 && !d.albums.is_empty() {
                                sel.at = 1;
                            }
                            *detail = Load::Ready(d);
                        }
                        (Page::Playlist { detail, editable, order, places, .. }, Ok(Data::Playlist(d, may))) => {
                            // A duplicate may now occupy the same row, even with the same source and ID.
                            use crate::menu::{MenuAct, MenuLine};
                            let row_menu = matches!(&self.overlay, Some(Overlay::Menu { lines, .. })
                                if lines.iter().any(|line| matches!(line, MenuLine::Act(MenuAct::Edit(_)))));
                            if at + 1 == depth && row_menu {
                                self.overlay = None;
                            }
                            *places = nori_core::browse::playlist_songs_in_order(&d.songs, *order).places;
                            (*detail, *editable) = (Load::Ready(d), may);
                        }
                        (Page::DownloadedPlaylist { detail, .. }, Ok(Data::Playlist(d, _))) => *detail = Load::Ready(d),
                        (Page::Mix { detail, .. }, Ok(Data::Mix(d))) => *detail = Load::Ready(d),
                        (Page::Mix { detail, .. }, Err(e)) => *detail = Load::Failed(e),
                        (Page::Genre { songs, .. }, Ok(Data::Genre(v))) | (Page::Decade { songs, .. }, Ok(Data::Decade(v))) => {
                            *songs = Load::Ready(v);
                            scoped = Some(at);
                        }
                        (Page::Genre { songs, .. } | Page::Decade { songs, .. }, Err(e)) => *songs = Load::Failed(e),
                        (Page::Folder { detail, .. }, Ok(Data::Folder(d))) => *detail = Load::Ready(d),
                        (Page::Folder { detail, .. }, Err(e)) => *detail = Load::Failed(e),
                        (Page::Album { detail, .. } | Page::DownloadedAlbum { detail, .. }, Err(e)) => *detail = Load::Failed(e),
                        (Page::Artist { detail, .. } | Page::DownloadedArtist { detail, .. }, Err(e)) => *detail = Load::Failed(e),
                        (Page::Playlist { detail, .. } | Page::DownloadedPlaylist { detail, .. }, Err(e)) => *detail = Load::Failed(e),
                        _ => {}
                    }
                    break;
                }
                if let Some(at) = scoped {
                    self.read_scoped(at, true);
                }
            }
        }
    }

    // ---- time ----

    /// When the loop must next wake on its own: the next second of playback (while a clock is drawn) and a
    /// lyrics change (both only in sight), a pending search, a note expiring, a downloads refresh (in sight). None when idle.
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        let clock = (self.in_sight && self.shown.clock && self.now.runs(now)).then(|| {
            let pos = self.now.position(now).max(0);
            let left = 1000 - pos % 1000;
            now + Duration::from_millis((left as f32 / self.now.speed.max(0.1)) as u64 + 5)
        });
        clock.into_iter().chain(self.next_change(now)).min()
    }

    /// Where the clock drawn stands, when a wake at `now` found nothing else to do: it alone moved since
    /// the last frame. None under an overlay, which may cover it.
    pub fn clock_alone(&self, now: Instant) -> Option<[Rect; 3]> {
        let still = self.now.runs(now) && self.overlay.is_none() && self.drag.is_none();
        let sketching = self.shown.sketch.is_some() || self.shown.reveal.is_some();
        self.shown.clock_at.filter(|_| still && !sketching && self.next_change(now).is_none_or(|at| at > now))
    }

    /// When something other than the clock changes on its own.
    fn next_change(&self, now: Instant) -> Option<Instant> {
        let mut at: Option<Instant> = None;
        let mut sooner = |t: Instant| at = Some(at.map_or(t, |a| a.min(t)));
        if let Some(t) = self.lyrics_wake.filter(|_| self.in_sight && self.lyrics_shown() && self.now.runs(now)) {
            sooner(t);
        }
        if let Some(t) = self.lyrics_return().filter(|_| self.in_sight && self.lyrics_shown()) {
            sooner(t);
        }
        if let Some(t) = self.search.ask_at {
            sooner(t);
        }
        if self.in_sight {
            if let Some(from) = self.sketch_from.filter(|_| !self.shown.sketch_due) {
                sooner(from + QUICK_LOAD);
            } else if self.sketch_moves() {
                // A terminal redraws the page for each step. Twenty steps per pass, six for the short fade.
                if self.shown.sketch.is_some_and(|area| !area.is_empty()) {
                    sooner(now + self.shown.sheen / 20);
                } else if let Some((_, start)) = self.shown.reveal {
                    sooner((now + self.shown.fade / 6).min(start + self.shown.fade));
                }
            }
        }
        if let Some((_, _, until)) = &self.note {
            sooner(*until);
        }
        if let Some(t) = self.downloads_at.filter(|_| self.in_sight) {
            sooner(t);
        }
        if let Some(t) = self.work_at.filter(|_| self.in_sight) {
            sooner(t);
        }
        if let Some(t) = self.sync_at.filter(|_| self.in_sight && self.view == View::Settings && !self.full) {
            sooner(t);
        }
        if let Some((_, since)) = self.flash {
            sooner(since + FLASH);
        }
        at
    }

    /// Only a painted page has the colors for the sheen and fade.
    pub fn sketch_moves(&self) -> bool {
        self.in_sight && self.look.painted && !self.reduced_motion && self.prefs.motion == nori_core::settings::Motion::Full
    }

    fn end_sketch(&mut self) {
        self.sketch_from = None;
        self.shown.sketch = None;
        self.shown.reveal = None;
    }

    /// After a frame: when its placeholders first stood, so they show once the read outlasts the
    /// quick-load time; none once they are gone.
    pub fn drew(&mut self, now: Instant) {
        self.sketch_from = if self.shown.sketch.is_some() { self.sketch_from.or(Some(now)) } else { None };
    }

    /// Runs whatever is due at `now`.
    pub fn tick(&mut self, now: Instant) {
        self.dirty = true;
        if self.lyrics_return().is_some_and(|t| t <= now) {
            self.lyrics_sel = None;
        }
        if self.search.ask_at.is_some_and(|t| t <= now) {
            self.search.ask_at = None;
            self.cmds.push(Cmd::SearchServer(self.search.text.trim().to_string()));
        }
        if self.note.as_ref().is_some_and(|(_, _, until)| *until <= now) {
            self.note = None;
        }
        if self.flash.is_some_and(|(_, since)| since + FLASH <= now) {
            self.flash = None;
        }
        if self.work_at.is_some_and(|t| t <= now) {
            self.work_at = None;
            self.cmds.push(Cmd::Load(Req::Work));
        }
        if self.view == View::Settings && !self.full && self.sync_at.is_some_and(|t| t <= now) {
            self.sync_at = None;
            self.cmds.push(Cmd::Load(Req::Sync));
        }
        if self.downloads_at.is_some_and(|t| t <= now) {
            self.downloads_at = None;
            if self.view == View::Downloads {
                let ask = self.downloads.ready().map_or(Req::Downloads, |d| Req::DownloadProgress { finished: d.finished });
                self.cmds.push(Cmd::Load(ask));
            }
        }
    }

    // ---- keys ----

    /// Whether lyrics take the list keys.
    fn lyrics_focused(&self) -> bool {
        self.full && self.panel == Panel::Lyrics
    }

    fn scopes(&self) -> &'static [Scope] {
        if self.lyrics_focused() {
            return &[Scope::Lyrics, Scope::List, Scope::Global];
        }
        match self.focus {
            Focus::Panel if self.panel == Panel::Queue => &[Scope::Edit, Scope::List, Scope::Global],
            // A plugin's row changes its value as a setting does.
            Focus::Panel if self.plugin_device_row().is_some() => &[Scope::Values, Scope::List, Scope::Global],
            Focus::Panel if self.panel == Panel::Devices => &[Scope::Edit, Scope::List, Scope::Global],
            Focus::Panel => &[Scope::List, Scope::Global],
            // Enter adds the profile a visitor lacks; nothing else waits for a key.
            Focus::Main if self.library_waits() == Some(LibraryWait::Profile) => &[Scope::List, Scope::Global],
            Focus::Main if self.library_waits().is_some() => &[Scope::Global],
            Focus::Main if self.page().is_some() => &[Scope::List, Scope::Global],
            Focus::Main => match self.view {
                View::Downloads | View::Home => &[Scope::Edit, Scope::List, Scope::Global],
                View::Equalizer => &[Scope::Eq, Scope::List, Scope::Global],
                View::Settings | View::Support => &[Scope::Values, Scope::List, Scope::Global],
                _ => &[Scope::List, Scope::Global],
            },
        }
    }

    pub fn key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            self.dirty = false;
            return;
        }
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.do_action(Action::Quit);
            return;
        }
        if self.devices.jam.as_ref().is_some_and(|j| j.peer_prompt) {
            match k.code {
                KeyCode::Char('Y') => self.jam_answer(true),
                KeyCode::Char('N' | 'n') | KeyCode::Esc => self.jam_answer(false),
                _ => {}
            }
            return;
        }
        if self.download_location_work.is_some() {
            self.dirty = false;
            return;
        }
        if self.overlay.is_some() {
            self.overlay_key(k);
            return;
        }
        // Over the screen, the standing notice takes Esc first.
        if k.code == KeyCode::Esc && (self.repair.is_some() || self.unpaired.is_some()) {
            return self.close_notice();
        }
        if self.setup.is_some() {
            self.setup_key(k);
            return;
        }
        if self.view == View::Login {
            self.login_key(k);
            return;
        }
        if self.view == View::Search && self.search.editing && !self.full {
            self.search_key(k);
            return;
        }
        if self.filter_mut().is_some_and(|f| f.typing) {
            self.filter_key(k);
            return;
        }
        let clear_asked = std::mem::take(&mut self.history_clear_asked);
        if clear_asked && self.note.as_ref().is_some_and(|n| n.0 == crate::text::history_clear_again()) {
            self.note = None;
        }
        match action(&k, self.scopes()) {
            // `c` also clears the queue: on History a single press only asks.
            Some(Action::ClearHistory) if !clear_asked && self.view == View::History && self.pages.is_empty() => {
                self.history_clear_asked = true;
                self.say(crate::text::history_clear_again(), false);
            }
            Some(a) => self.do_action(a),
            // A dropped ask takes its line down.
            None => self.dirty = clear_asked,
        }
    }

    fn paste(&mut self, text: &str) {
        if self.download_location_work.is_some() || matches!(self.overlay, Some(Overlay::Picker { target: Target::ConfirmDownloadLocation { .. }, .. })) {
            self.dirty = false;
            return;
        }
        // A paste intended for sign-in must never reach the search field behind it.
        if matches!(self.overlay, Some(Overlay::Account { pasting: false, .. })) {
            return;
        }
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if let Some(Overlay::Input { text: t, target, .. }) = &mut self.overlay {
            t.extend(text.chars().take(target.most().saturating_sub(t.chars().count())));
        } else if let Some(Overlay::NewPlaylist { text: t, .. } | Overlay::Join { text: t, .. } | Overlay::AddRepo { text: t, busy: false, .. } | Overlay::Account { text: t, pasting: true, .. } | Overlay::Pair { role: nori_core::sync::PairSide::Take, text: t, .. }) = &mut self.overlay {
            t.push_str(&text);
        } else if let Some(Overlay::PlaylistEditor { name, picture, choosing, .. }) = &mut self.overlay {
            picture.as_mut().filter(|_| *choosing).unwrap_or(name).push_str(&text);
        } else if let Some(Overlay::Proxy(d)) = &mut self.overlay {
            d.fields[d.focus].push_str(&text);
        } else if let Some(Overlay::Cert(d)) = &mut self.overlay {
            d.fields[d.focus].push_str(&text);
        } else if nori_core::share::is_share_link(&text) && self.overlay.is_none() {
            // On the first screen too: it plays with no profile.
            self.cmds.push(Cmd::OpenShared(text.trim().to_string()));
        } else if self.view == View::Login {
            if let (false, LoginLine::Field(what)) = (self.login_choosing(), self.login.focus) {
                if let Some(t) = self.login.text_mut(what) {
                    t.push_str(&text);
                }
            }
        } else if nori_core::remote::is_invite(&text) {
            // An invite pasted anywhere offers to join its jam, a pairing code to pair.
            self.overlay = Some(Overlay::Join { text, at: 0, error: None, busy: false });
        } else if nori_core::sync::is_pairing_code(text.trim().to_string()) && self.overlay.is_none() {
            self.pair_open();
            self.pair_role(nori_core::sync::PairSide::Take);
            self.pair_take(text.trim().to_string(), false);
        } else if nori_core::spotify::link(&text).is_some() {
            self.overlay = Some(link_import(text));
        } else {
            if self.view != View::Search {
                self.go(View::Search);
            }
            self.focus = Focus::Main;
            self.search.editing = true;
            self.search.text.push_str(&text);
            self.typed();
        }
    }

    fn typed(&mut self) {
        if self.search.text.trim().is_empty() {
            self.end_sketch();
        }
        self.cmds.push(Cmd::SearchTyped(self.search.text.clone()));
        let delay = nori_core::search::live_delay_ms(&self.search.text, nori_core::search::LIVE_SEARCH_DELAY_MS);
        self.search.ask_at = (delay > 0).then(|| Instant::now() + Duration::from_millis(delay as u64));
        self.search.sel = Sel::default();
        self.search.settle(true);
    }

    fn search_key(&mut self, k: KeyEvent) {
        match k.code {
            // Escape clears the field, then gives the keys back.
            KeyCode::Esc if !self.search.text.is_empty() => {
                self.search.text.clear();
                self.typed();
            }
            KeyCode::Esc => self.search.editing = false,
            KeyCode::Enter | KeyCode::Down | KeyCode::Tab => {
                self.search.editing = false;
                self.focus = Focus::Main;
                // Enter queries the server now, and keeps the query.
                if k.code == KeyCode::Enter && !self.search.text.trim().is_empty() {
                    self.search.ask_at = None;
                    self.cmds.push(Cmd::SearchServer(self.search.text.trim().to_string()));
                    self.cmds.push(Cmd::SearchUsed);
                }
                self.search.sel = Sel::default();
                self.search.settle(true);
            }
            KeyCode::Backspace => {
                self.search.text.pop();
                self.typed();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search.text.clear();
                self.typed();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search.text.push(c);
                self.typed();
            }
            _ => self.dirty = false,
        }
    }

    /// The filter of the list in front, where it has one: a long playlist's (or one being filtered), a
    /// genre's or a decade's, or the library's.
    pub fn filter_mut(&mut self) -> Option<&mut Filter> {
        if self.full || self.focus != Focus::Main || self.overlay.is_some() || self.library_waits().is_some() {
            return None;
        }
        if !self.pages.is_empty() {
            let page = self.pages.last_mut()?;
            if page.scoped().is_some() {
                // The Library's list it shows, once read, as the Library's.
                let (scoped, view) = page.scoped_mut()?;
                return scoped.lists.ready(view).then_some(&mut scoped.find);
            }
            return match page {
                Page::Playlist { detail: Load::Ready(d), filter, .. } if nori_core::pages::filter_offered(d.songs.len() as u32, filter.shown()) => Some(filter),
                _ => None,
            };
        }
        let l = &self.library;
        let loaded = match self.view {
            View::Albums | View::Artists | View::Songs => l.lists.ready(self.view),
            View::Playlists => l.playlists.ready().is_some(),
            View::Genres => l.genres.ready().is_some(),
            View::Folders => l.folders.ready().is_some(),
            View::Radio => l.stations.ready().is_some_and(|v| !v.is_empty()),
            View::Favorites => l.favorites.ready().is_some(),
            _ => false,
        };
        loaded.then_some(&mut self.library.find)
    }

    /// Typing into a list's filter: the list narrows with each key; enter keeps it, esc clears it, and `/` in
    /// an empty one goes on to Search.
    fn filter_key(&mut self, k: KeyEvent) {
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        let Some(f) = self.filter_mut() else { return };
        match k.code {
            KeyCode::Esc => *f = Filter::default(),
            KeyCode::Enter | KeyCode::Down | KeyCode::Tab => f.typing = false,
            KeyCode::Char('/') if f.text.is_empty() => {
                *f = Filter::default();
                self.go(View::Search);
                self.search.editing = true;
                return;
            }
            KeyCode::Backspace => {
                f.text.pop();
            }
            KeyCode::Char('u') if control => f.text.clear(),
            KeyCode::Char(c) if !control => f.text.push(c),
            _ => return self.dirty = false,
        }
        // The narrowed list starts at its top.
        match self.pages.last_mut() {
            Some(p) => *p.sel() = Sel::default(),
            None => {
                if let Some((sel, _)) = self.list() {
                    *sel = Sel::default();
                }
                self.onto_entries(self.view);
                self.look_for_found();
                self.more();
            }
        }
    }

    /// The Library's songs asked for by what Find holds in Songs now, where that changed; those listed stay
    /// until they come. Another section's Find is not theirs: they are read again when Songs opens next.
    fn look_for_found(&mut self) {
        let words = if self.view == View::Songs && !self.library.find.text.trim().is_empty() { self.library.find.text.clone() } else { String::new() };
        let lists = &mut self.library.lists;
        if lists.songs_find == words {
            return;
        }
        lists.songs_find = words;
        if self.view == View::Songs {
            self.reload_list();
        } else {
            lists.forget(View::Songs);
        }
    }

    /// The listening stats of `source`'s plays in `period`, read.
    fn stats_choose(&mut self, period: nori_core::browse::StatsPeriod, source: nori_core::browse::StatsSource) {
        if source == self.stats.source && !self.stats.dated() {
            return;
        }
        self.stats.choose(self.stats.ranking);
        (self.stats.period, self.stats.source) = (period, source);
        self.cmds.push(Cmd::Load(self.stats.req()));
    }

    fn open_ranked(&mut self, i: usize) {
        let Some(page) = self.stats.page.ready() else { return };
        let st = &page.stats;
        let rank = self.stats.ranking;
        let count = rank.len(st);
        if i >= self.stats.shown(count) {
            if count > 5 && i == self.stats.shown(count) {
                self.stats.expanded = !self.stats.expanded;
                self.stats.sel.at = self.stats.shown(count).min(5);
            }
            return;
        }
        match rank {
            Ranking::Songs => {
                let song = st.top_songs[i].song.clone();
                if !song.id.is_empty() {
                    self.tap(&[song], 0);
                }
            }
            Ranking::Artists | Ranking::Albums => {
                let item = if rank == Ranking::Artists { &st.top_artists[i] } else { &st.top_albums[i] };
                if item.id.is_empty() { return }
                if rank == Ranking::Artists {
                    self.open_artist(item.id.clone(), item.source.clone());
                } else {
                    self.open_album(item.id.clone(), item.source.clone());
                }
            }
            Ranking::Genres => self.open_page(Page::genre(st.top_genres[i].name.clone(), &self.prefs.list_prefs)),
        }
    }

    /// Forgets what this device played, and lists the history again.
    fn clear_history(&mut self) {
        self.cmds.push(Cmd::ClearHistory);
        self.library.history = Load::Loading;
        self.library.history_sel = Sel::default();
        self.library.history_pages.reset();
        self.cmds.extend(self.library.history_pages.ask().map(|after| Cmd::Load(Req::History(after))));
    }

    /// What the first screen lists: the kinds a profile can be of, then what the repos offer that isn't on.
    pub fn provider_lines(&self) -> Vec<ProviderLine> {
        let own = &self.settings.own;
        let kinds = own.kinds.providers().into_iter().map(|i| ProviderLine::Kind(i.kind));
        let offers = nori_plugins::provider_offers(own.offers().to_vec(), own.plugins.clone(), self.prefs.plugins_off).into_iter().map(|o| ProviderLine::Offered { id: o.id, name: o.name });
        let group = (!self.prefs.servers.is_empty()).then_some(ProviderLine::NewGroup);
        kinds.chain(offers).chain(group).collect()
    }

    /// The form's provider.
    pub fn login_info(&self) -> Option<nori_core::providers::ProviderInfo> {
        let kind = self.login.flow.kind()?;
        self.settings.own.kinds.providers().into_iter().find(|i| i.kind == *kind)
    }

    /// The fields the form shows, in the core's order: those the kind lists that a computer honors
    /// (`form_fields`).
    pub fn login_fields(&self) -> Vec<nori_core::providers::FieldSpec> {
        let Some(info) = self.login_info() else { return Vec::new() };
        nori_core::providers::form_fields(&info, nori_core::providers::Platform::Computer, &self.login.typed, self.login.editing.is_none())
    }

    /// The form's lines in order: its plain fields on a page that is the form, then, where the kind has
    /// advanced ones, the Advanced head and, unfolded, those (the proxy carries signing in elsewhere too).
    pub fn login_lines(&self) -> Vec<LoginLine> {
        let fields = self.login_fields();
        let form = self.login.flow.step() == Some(FirstStep::Form);
        let mut lines: Vec<LoginLine> = fields.iter().filter(|f| form && !f.advanced).map(|f| LoginLine::Field(f.what)).collect();
        if fields.iter().any(|f| f.advanced) {
            lines.push(LoginLine::Advanced);
            if self.login.advanced {
                lines.extend(fields.iter().filter(|f| f.advanced).map(|f| LoginLine::Field(f.what)));
            }
        }
        lines
    }

    /// The form's line `line` pressed: its field takes the keys, a switch turns, an entry's popup opens on
    /// what the form has, Advanced folds or unfolds.
    fn login_line_pressed(&mut self, line: LoginLine) {
        use nori_core::providers::FormField;
        self.login.focus = line;
        match line {
            LoginLine::Field(what) => match (login_option(what), what) {
                (LoginOption::Switch, _) => self.login.switched(what),
                (LoginOption::Entry, FormField::Proxy) => {
                    let p = self.login.typed.proxy.clone();
                    let login = p.as_ref().and_then(|p| p.login.clone()).unwrap_or_default();
                    let fields = [nori_core::proxy::proxy_address(p), login.user, login.password];
                    self.overlay = Some(Overlay::Proxy(ProxyDraft { fields, ..Default::default() }));
                }
                (LoginOption::Entry, _) => self.overlay = Some(Overlay::Cert(CertDraft::default())),
                _ => {}
            },
            LoginLine::Advanced => self.login.advanced = !self.login.advanced,
        }
    }

    /// A key on the client certificate's popup: Enter on its last field has the file read with the
    /// password ([`App::cert_imported`] says how it went), a set one staying when no file is named; Esc
    /// leaves the form's; ctrl+d takes a set one off.
    fn cert_key(&mut self, k: KeyEvent) {
        let set = !self.login.typed.client_cert.is_empty();
        let Some(Overlay::Cert(d)) = &mut self.overlay else { return };
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            _ if d.busy => self.dirty = false,
            KeyCode::Tab | KeyCode::Down => d.focus = (d.focus + 1) % d.fields.len(),
            KeyCode::BackTab | KeyCode::Up => d.focus = (d.focus + d.fields.len() - 1) % d.fields.len(),
            KeyCode::Enter if d.focus + 1 < d.fields.len() => d.focus += 1,
            KeyCode::Enter => match d.fields[0].trim() {
                "" if set => self.overlay = None,
                "" => d.error = Some(CertWrong::NoFile),
                path => {
                    let (path, password) = (path.to_string(), d.fields[1].clone());
                    d.busy = true;
                    self.cmds.push(Cmd::ImportCert { profile: Box::new(self.login.typed.clone()), path, password });
                }
            },
            KeyCode::Esc => self.overlay = None,
            KeyCode::Char('d') if control && set => {
                (self.login.typed.client_cert, self.login.typed.client_cert_password) = (String::new(), String::new());
                self.overlay = None;
            }
            KeyCode::Backspace => {
                d.fields[d.focus].pop();
                d.error = None;
            }
            KeyCode::Char('u') if control => {
                d.fields[d.focus].clear();
                d.error = None;
            }
            KeyCode::Char(c) if !control => {
                d.fields[d.focus].push(c);
                d.error = None;
            }
            _ => self.dirty = false,
        }
    }

    /// How reading the certificate's file went: kept as the form's, the popup closed, or the popup says why.
    pub fn cert_imported(&mut self, r: Result<SavedServer, nori_core::cert::CertError>) {
        let Some(Overlay::Cert(d)) = &mut self.overlay else { return };
        match r {
            Ok(p) => {
                (self.login.typed.client_cert, self.login.typed.client_cert_password) = (p.client_cert, p.client_cert_password);
                self.overlay = None;
            }
            Err(e) => (d.error, d.busy) = (Some(CertWrong::Refused(e)), false),
        }
    }

    /// A key on the proxy's popup: Enter on its last field saves what the core reads there and closes it,
    /// or says what is wrong; Esc leaves the form's; ctrl+d removes a proxy set.
    fn proxy_key(&mut self, k: KeyEvent) {
        let Some(Overlay::Proxy(d)) = &mut self.overlay else { return };
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Tab | KeyCode::Down => d.focus = (d.focus + 1) % d.fields.len(),
            KeyCode::BackTab | KeyCode::Up => d.focus = (d.focus + d.fields.len() - 1) % d.fields.len(),
            KeyCode::Enter if d.focus + 1 < d.fields.len() => d.focus += 1,
            KeyCode::Enter => {
                let [address, user, password] = d.fields.clone();
                match nori_core::proxy::proxy_from_form(address, user, password) {
                    Ok(proxy) => {
                        self.login.typed.proxy = proxy;
                        self.overlay = None;
                    }
                    Err(e) => d.error = Some(e),
                }
            }
            KeyCode::Esc => self.overlay = None,
            KeyCode::Char('d') if control && self.login.typed.proxy.is_some() => {
                self.login.typed.proxy = None;
                self.overlay = None;
            }
            KeyCode::Backspace => {
                d.fields[d.focus].pop();
                d.error = None;
            }
            KeyCode::Char('u') if control => {
                d.fields[d.focus].clear();
                d.error = None;
            }
            KeyCode::Char(c) if !control => {
                d.fields[d.focus].push(c);
                d.error = None;
            }
            _ => self.dirty = false,
        }
    }

    /// Starts adding a profile, from the first screen.
    fn add_profile(&mut self) {
        self.login = Login::default();
        self.choose_provider();
    }

    /// The first screen: what a new profile plays from, the repos asked what they offer.
    pub fn choose_provider(&mut self) {
        self.view = View::Login;
        self.login.flow.on(AddEvent::Start);
        self.cmds.push(Cmd::Plugin(PluginCmd::Read));
        if matches!(self.settings.own.shelf, crate::settings_view::Shelf::Unasked) {
            self.cmds.push(Cmd::Plugin(PluginCmd::Look));
        }
    }

    /// `kind`'s page, on its first field, or, with nothing to ask, the kind added at once from the first
    /// screen; a kind that can't be added now stays there.
    pub fn provider_chosen(&mut self, kind: ServerKind) {
        let Some(info) = self.settings.own.kinds.providers().into_iter().find(|i| i.kind == kind) else { return };
        self.provider_opened(&info);
    }

    /// Saved profile `id` moving to the place picked (`value`: a group's id, none for no group), or making a
    /// new group with the profile picked, whose name is asked.
    fn profile_moving(&mut self, id: String, value: &str) -> Option<Overlay> {
        use nori_core::settings::ProfilePlace;
        if self.prefs.servers.iter().any(|s| s.id == value && !s.is_group()) {
            return Some(Overlay::Input { title: tr("New group").into(), text: String::new(), secret: false, target: Target::GroupWith { onto: value.to_string(), id } });
        }
        let places = nori_core::providers::profile_places(self.prefs.servers.clone(), id.clone());
        let to = places.into_iter().find(|to| match to {
            ProfilePlace::Group { group, .. } => group == value,
            ProfilePlace::Alone { .. } => value.is_empty(),
        })?;
        self.profile_placing(id, to)
    }

    /// Saved profile `id` moving to `to`; moving a group's last member out asks first to remove the group
    /// (each group, for a profile still in two).
    pub(crate) fn profile_placing(&mut self, id: String, to: nori_core::settings::ProfilePlace) -> Option<Overlay> {
        let groups = nori_core::settings::profile_place_empties(self.prefs.servers.clone(), id.clone(), to.clone());
        if groups.is_empty() {
            self.cmds.push(Cmd::PlaceProfile { id, to, emptied: Vec::new() });
            return None;
        }
        let named = groups.iter().map(|g| crate::text::profile_label(g, &self.settings.own.kinds)).collect::<Vec<_>>().join(", ");
        let title = crate::text::remove_asked(&named);
        let lines = vec![tr("What nori keeps for it on this computer goes with it.").into()];
        let emptied = groups.into_iter().map(|g| g.id).collect();
        Some(Overlay::Confirm { other: None, scroll: 0, link: None, title, lines, yes: tr("Remove").into(), cmd: Box::new(Cmd::PlaceProfile { id, to, emptied }) })
    }

    /// The profile's rules as they are now. A server that came to refuse its login asks to sign in again;
    /// one that takes it again closes the question.
    pub(crate) fn rules_changed(&mut self, rules: nori_core::browse::ProfileRules) {
        let before = std::mem::replace(&mut self.rules, rules);
        self.dirty = true;
        self.settings.facts.rules.signed_out.clone_from(&self.rules.signed_out);
        if let Some(Overlay::Confirm { cmd, .. }) = &self.overlay {
            if matches!(&**cmd, Cmd::EditProfile(id) if !self.rules.signed_out.contains(id)) {
                self.overlay = None;
            }
        }
        let refused = self.rules.signed_out.iter().find(|id| !before.signed_out.contains(id));
        let Some(profile) = refused.and_then(|id| self.prefs.servers.iter().find(|s| &s.id == id)) else { return };
        let name = crate::text::server_called(profile, &self.settings.own.kinds);
        self.overlay = Some(Overlay::Confirm {
            title: crate::text::provider_sign_in(&name),
            lines: vec![crate::text::signed_out_again(&name)],
            yes: tr("Sign in").into(),
            cmd: Box::new(Cmd::EditProfile(profile.id.clone())),
            other: None,
            scroll: 0,
            link: None,
        });
    }

    /// Saved profile `id`'s form, as Android's Edit opens it: the fields its provider asks, saved over it
    /// without changing which profile is in use.
    pub(crate) fn edit_profile(&mut self, id: &str) {
        let Some(saved) = self.prefs.servers.iter().find(|s| s.id == id).cloned() else { return };
        self.login.flow.on(AddEvent::Edit { kind: saved.kind.clone() });
        self.login.headers = nori_core::settings::server_headers_text(saved.headers.clone());
        self.login.typed = saved;
        self.login.editing = Some(id.to_string());
        self.login.on_list = false;
        self.login.focus = self.login_lines().first().copied().unwrap_or_default();
        self.view = View::Login;
    }

    /// See [`App::provider_chosen`].
    pub(crate) fn provider_opened(&mut self, info: &nori_core::providers::ProviderInfo) {
        let then = self.login.flow.on(AddEvent::Chose { info: info.clone() });
        if self.login.typed.kind != info.kind || self.login.typed.id.is_empty() {
            self.login.typed = SavedServer { id: nori_core::settings::new_server_id(), kind: info.kind.clone(), ..Default::default() };
            self.login.headers.clear();
        }
        self.login.focus = self.login_lines().first().copied().unwrap_or_default();
        if then == AddDo::Connect {
            self.connect(AfterAdding::Remind);
        }
    }

    /// Whether the first screen shows.
    pub fn login_choosing(&self) -> bool {
        self.login.flow.choosing()
    }

    /// Whether the first screen is the welcome: the install has no profile yet, or the welcome's sign-ins
    /// are under way.
    pub fn welcome(&self) -> bool {
        self.login_choosing() && (self.prefs.servers.is_empty() || self.welcome.page != WelcomePage::Picking)
    }

    /// The split between the two groups, and the rows the cursor moves through.
    pub fn welcome_lines(&self) -> (usize, Vec<WelcomeLine>) {
        use crate::settings_view::Shelf;
        if self.welcome.page == WelcomePage::SigningIn {
            return (0, self.welcome.picked.iter().cloned().map(WelcomeLine::Source).collect());
        }
        let (mut kinds, mut offered) = (Vec::new(), Vec::new());
        for line in self.provider_lines() {
            match line {
                ProviderLine::Kind(kind) => kinds.push(kind),
                ProviderLine::Offered { id, .. } => offered.push(id),
                ProviderLine::NewGroup => {}
            }
        }
        let choices = nori_core::providers::flow::welcome_choices(kinds, offered);
        let mut lines: Vec<_> = choices.library.into_iter().map(WelcomeLine::Source).collect();
        let split = lines.len();
        lines.extend(choices.featured.into_iter().map(|pin| pin.source.map_or(WelcomeLine::Unavailable(pin.service), WelcomeLine::Source)));
        let has_more = !choices.more.is_empty();
        if has_more {
            let selected = choices.more.iter().filter(|s| self.welcome.picked.contains(s)).count();
            lines.push(WelcomeLine::More { selected });
            if self.more_plugins {
                lines.extend(choices.more.into_iter().map(WelcomeLine::Source));
            }
        }
        match &self.settings.own.shelf {
            Shelf::Asking(_) | Shelf::Unasked if !has_more => lines.push(WelcomeLine::Checking),
            Shelf::Read(read) if !has_more || self.more_plugins => {
                if let Some(failed) = read.failed.first() {
                    lines.push(WelcomeLine::Retry(failed.problem));
                }
            }
            _ => {}
        }
        (split, lines)
    }

    /// Takes `event` on the welcome and does what it asks: installs the plugins picked, or once a profile
    /// is in, the first run's questions over the app. The one source picked signs in on its own page.
    pub fn welcome_on(&mut self, event: WelcomeEvent) {
        let page = self.welcome.page.clone();
        match self.welcome.on(event) {
            WelcomeDo::Install { plugins } => self.cmds.push(Cmd::Plugin(PluginCmd::InstallPicked(plugins))),
            WelcomeDo::Questions => {
                self.welcome = WelcomeFlow::default();
                self.more_plugins = false;
                self.go(View::Home);
                self.setup_start();
            }
            WelcomeDo::Nothing => {}
        }
        if self.welcome.page != page {
            self.login.choice = Sel::default();
        }
        if let Some(kind) = self.welcome.one().filter(|_| self.login_choosing()) {
            self.provider_chosen(kind);
        }
        self.dirty = true;
    }

    /// A profile of `kind` in, from the welcome's sign-ins: the questions follow, or the other sources'
    /// sign-ins stay over the app.
    pub fn welcome_added(&mut self, kind: ServerKind) {
        if self.welcome.page != WelcomePage::SigningIn {
            return;
        }
        self.welcome_on(WelcomeEvent::Added { kind });
        if self.welcome.page == WelcomePage::SigningIn {
            self.view = View::Login;
        }
    }

    /// A key on the welcome: ↑ ↓ through the sources (on the sign-ins, those picked) and Continue; enter
    /// picks a source, or opens a picked one's sign-in.
    fn welcome_key(&mut self, k: KeyEvent) {
        let signing = self.welcome.page == WelcomePage::SigningIn;
        let (_, rows) = self.welcome_lines();
        let lines = rows.len();
        let at = self.login.choice.at;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.login.choice.by(-1, lines + 1),
            KeyCode::Down | KeyCode::Char('j') => self.login.choice.by(1, lines + 1),
            KeyCode::Enter | KeyCode::Char(' ') if at == lines => self.welcome_on(WelcomeEvent::Continue),
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(row) = rows.into_iter().nth(at) {
                    self.welcome_line(row);
                }
            }
            KeyCode::Char('c') => self.welcome_on(WelcomeEvent::Continue),
            KeyCode::Char('r') if !signing => self.overlay = Some(crate::settings_view::backup_asked(true)),
            KeyCode::Char('d') if !signing => self.pair_open(),
            KeyCode::Char('p') if !signing => self.plugins_alone(Alone::Plugins),
            KeyCode::Esc if signing => self.welcome_on(WelcomeEvent::Back),
            KeyCode::Esc if self.more_plugins => {
                self.more_plugins = false;
                if let Some(i) = rows.iter().position(|row| matches!(row, WelcomeLine::More { .. })) {
                    self.login.choice.at = i;
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => self.quit = true,
            _ => self.dirty = false,
        }
    }

    /// Activate the row as drawn. A picked source opens its form on the sign-in page.
    fn welcome_line(&mut self, row: WelcomeLine) {
        match (&self.welcome.page, row) {
            (WelcomePage::Picking, WelcomeLine::Source(source)) => self.welcome_on(WelcomeEvent::Toggled { source }),
            (WelcomePage::Picking, WelcomeLine::More { .. }) => self.more_plugins = !self.more_plugins,
            (WelcomePage::Picking, WelcomeLine::Retry(_)) => self.cmds.push(Cmd::Plugin(PluginCmd::Look)),
            (WelcomePage::SigningIn, WelcomeLine::Source(WelcomeSource::Kind { kind })) if !self.welcome.added.contains(&kind) => {
                self.provider_chosen(kind);
            }
            _ => {}
        }
    }

    /// The account page shows: a provider with an account and nothing to fill.
    pub fn login_account(&self) -> bool {
        self.login.flow.step() == Some(FirstStep::Account)
    }

    /// The first screen's line `at`: a kind's form, a plugin off turned on, or the page of one not installed.
    fn provider_open(&mut self, at: usize) {
        match self.provider_lines().into_iter().nth(at) {
            Some(ProviderLine::Kind(kind)) => self.provider_chosen(kind),
            // With every plugin off none could run: it leads to the switch.
            Some(ProviderLine::Offered { .. }) if self.prefs.plugins_off => self.plugins_alone(Alone::Plugins),
            Some(ProviderLine::Offered { id, .. }) if self.settings.own.plugins.iter().any(|c| c.id == id) => self.cmds.push(Cmd::Plugin(PluginCmd::TurnOnChosen(id))),
            Some(ProviderLine::Offered { id, .. }) => {
                self.plugins_alone(Alone::Offer(id.clone()));
                self.plugin_page(crate::settings_view::PluginPage::Plugin(id));
            }
            Some(ProviderLine::NewGroup) => self.overlay = Some(Overlay::Input { title: tr("New group").into(), text: String::new(), secret: false, target: Target::GroupName }),
            None => {}
        }
    }

    /// Settings › Plugins on its own, from the first screen: no profile is needed to add one.
    fn plugins_alone(&mut self, alone: Alone) {
        self.settings.alone = alone;
        self.settings.row = Sel::default();
        self.settings.invalidate();
        self.view = View::Settings;
        self.focus = Focus::Main;
        self.cmds.push(Cmd::Plugin(PluginCmd::Read));
    }

    fn login_key(&mut self, k: KeyEvent) {
        if self.welcome() {
            self.welcome_key(k)
        } else if self.login_choosing() {
            self.provider_key(k)
        } else {
            self.form_key(k)
        }
    }

    /// A key on the first screen.
    fn provider_key(&mut self, k: KeyEvent) {
        let providers = self.provider_lines().len();
        let listed = nori_core::settings::library_profiles(self.settings.own.kinds.profile_roles(self.prefs.servers.clone()));
        let profiles = listed.len();
        let l = &mut self.login;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') if l.on_list => l.sel.by(-1, profiles),
            KeyCode::Down | KeyCode::Char('j') if l.on_list => l.sel.by(1, profiles),
            KeyCode::Up | KeyCode::Char('k') => l.choice.by(-1, providers),
            KeyCode::Down | KeyCode::Char('j') => l.choice.by(1, providers),
            KeyCode::Tab if profiles > 0 => l.on_list = !l.on_list,
            KeyCode::Esc if l.on_list => l.on_list = false,
            KeyCode::Esc if profiles > 0 => self.view = View::Settings,
            KeyCode::Esc | KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('p') => self.plugins_alone(Alone::Plugins),
            KeyCode::Enter if l.on_list => {
                if let Some(s) = listed.get(l.sel.at) {
                    self.cmds.push(Cmd::SwitchServer(s.id.clone()));
                }
            }
            KeyCode::Enter if !l.flow.busy() => {
                let at = l.choice.at;
                self.provider_open(at);
            }
            _ => {}
        }
    }

    /// A key on a provider's page.
    fn form_key(&mut self, k: KeyEvent) {
        if self.login_account() {
            match k.code {
                KeyCode::Enter => return self.connect(AfterAdding::SignIn),
                KeyCode::Char('g') => return self.connect(AfterAdding::Guest),
                _ => {}
            }
        }
        let lines = self.login_lines();
        let at = lines.iter().position(|&f| f == self.login.focus);
        let typing = match self.login.focus {
            LoginLine::Field(what) => matches!(login_option(what), LoginOption::Text { .. } | LoginOption::Lines).then_some(what),
            LoginLine::Advanced => None,
        };
        // Enter on a text goes on to the next text, and on the last one connects; on lines of text it starts
        // another.
        let next_text = at.and_then(|i| lines.get(i + 1)).filter(|l| matches!(l, LoginLine::Field(w) if matches!(login_option(*w), LoginOption::Text { .. } | LoginOption::Lines))).copied();
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Tab | KeyCode::Down => {
                if let Some(i) = at {
                    self.login.focus = lines[(i + 1) % lines.len()];
                }
            }
            KeyCode::BackTab | KeyCode::Up => {
                if let Some(i) = at {
                    self.login.focus = lines[(i + lines.len() - 1) % lines.len()];
                }
            }
            KeyCode::Enter => match (typing, next_text) {
                (Some(nori_core::providers::FormField::Headers), _) => self.login.headers.push('\n'),
                (None, _) => {
                    let line = self.login.focus;
                    self.login_line_pressed(line);
                }
                (Some(_), Some(next)) => self.login.focus = next,
                (Some(_), None) => self.connect(AfterAdding::Remind),
            },
            KeyCode::Char(' ') if typing.is_none() && at.is_some() => {
                let line = self.login.focus;
                self.login_line_pressed(line);
            }
            // Its answer is on the way, and says what the form was for.
            KeyCode::Esc if self.login.flow.busy() => {}
            // A saved profile's form goes back to the page it was opened from.
            KeyCode::Esc if self.login.editing.take().is_some() => {
                self.login.flow = AddFlow::default();
                self.view = View::Settings;
            }
            KeyCode::Esc => {
                self.login.flow.on(AddEvent::Back);
                // The one source picked signs in on its own page: back is the welcome's sources.
                if self.welcome.one().is_some() {
                    self.welcome_on(WelcomeEvent::Back);
                }
            }
            KeyCode::Backspace if at.is_some() => {
                if let Some(t) = typing.and_then(|w| self.login.text_mut(w)) {
                    t.pop();
                }
            }
            KeyCode::Char(c) if at.is_some() && !control => {
                if let Some(t) = typing.and_then(|w| self.login.text_mut(w)) {
                    t.push(c);
                }
            }
            _ => {}
        }
    }

    /// Sends the form: the profile of what it shows, the address with https:// where typed without a scheme.
    fn connect(&mut self, after: AfterAdding) {
        let Some(info) = self.login_info() else { return };
        let fields = self.login_fields();
        let l = &self.login;
        let mut typed = nori_core::settings::server_from_form(l.typed.clone(), l.headers.clone());
        let url = typed.url.trim_end_matches('/');
        typed.url = if url.is_empty() || url.contains("://") { url.to_string() } else { format!("https://{url}") };
        for text in [&mut typed.name, &mut typed.user, &mut typed.api_key] {
            *text = text.trim().to_string();
        }
        let base = SavedServer { id: l.typed.id.clone(), kind: info.kind.clone(), ..Default::default() };
        let draft = nori_core::providers::form_taken(base, &typed, &fields);
        if self.login.editing.is_some() {
            return self.cmds.push(Cmd::SaveProfile { draft: Box::new(draft), asked: false });
        }
        self.log_in(draft, after);
    }

    /// Who uses the address `draft` gives a profile that syncs: all devices, or this one only.
    pub fn address_asked(&mut self, draft: SavedServer) {
        let (title, line, all, here) = crate::text::address_asked();
        let save = |own_address| Box::new(Cmd::SaveProfile { draft: Box::new(SavedServer { own_address, ..draft.clone() }), asked: true });
        self.overlay = Some(Overlay::Confirm { scroll: 0, link: None, title: title.into(), lines: vec![line.into()], yes: all.into(), cmd: save(false), other: Some((here.into(), save(true))) });
    }

    /// Sends profile `draft`, as the form has it, to be checked and kept.
    pub fn log_in(&mut self, draft: SavedServer, after: AfterAdding) {
        let list = nori_core::settings::ServerList { servers: self.prefs.servers.clone(), active_server_id: self.prefs.active_server_id.clone() };
        let added = self.settings.own.kinds.adds_profile(list, draft.clone()).then_some(after);
        let ready = self.settings.own.kinds.server_ready(draft.clone());
        if let AddDo::Send { .. } = self.login.flow.on(AddEvent::Send { ready, added }) {
            self.cmds.push(Cmd::Login(Box::new(draft)));
        }
    }

    /// The first run's questions, once the install's first profile is in; this computer streams over no
    /// mobile network.
    pub fn setup_start(&mut self) {
        let pairs = !self.settings.own.sync.paired;
        self.setup = Some(Setup { steps: nori_core::setup::setup_steps(false, pairs), at: 0, answers: Vec::new(), line: 0, update: false });
        self.setup_to(0);
    }

    /// Once after the update that made devices pair: the first run's pairing page alone, saying why. Its keys
    /// start on Pair a device. The first run asks by itself.
    pub fn moved(&mut self) {
        if self.setup.is_some() || self.view == View::Login {
            return;
        }
        self.setup = Some(Setup { steps: vec![SetupStep::Pair], at: 0, answers: Vec::new(), line: 0, update: true });
        let line = self.setup_rows().iter().map(|s| s.rows.len()).sum();
        self.setup.iter_mut().for_each(|s| s.line = line);
        self.dirty = true;
    }

    /// The run is over; the page after the update does not come back.
    fn setup_end(&mut self) {
        if self.setup.take().is_some_and(|s| s.update) {
            self.cmds.push(Cmd::Sync(SyncCmd::MovedSeen));
        }
    }

    /// The first run's page of Settings' own rows: the online lookups, or the look; none on a question.
    pub fn setup_rows(&self) -> Vec<crate::settings_view::Section> {
        match self.setup.as_ref().map(|s| s.step()) {
            Some(SetupStep::Look) => crate::settings_view::setup_look(&self.prefs, &self.settings.own, self.dark, self.rules.clone(), crate::art::Day::now()),
            Some(SetupStep::Online) => crate::settings_view::setup_online(&self.prefs, &self.settings.own, self.rules.clone(), crate::art::Day::now()),
            Some(SetupStep::Pair) => crate::settings_view::setup_pair(&self.prefs, &self.settings.own.sync, self.setup.as_ref().is_some_and(|s| s.update)),
            _ => Vec::new(),
        }
    }

    /// The pills under the first run's look or pairing page: Start listening on the last page, Continue
    /// before it; Pair a device over Start listening on the pairing page.
    pub fn setup_ends(&self) -> Vec<(&'static str, Button)> {
        let Some(s) = &self.setup else { return Vec::new() };
        match s.step() {
            SetupStep::Pair => vec![(crate::text::pair_a_device(), Button::WelcomePair), (if s.update { crate::text::later() } else { crate::text::setup_start() }, Button::SetupStart)],
            _ if s.at + 1 < s.steps.len() => vec![(crate::text::setup_continue(), Button::SetupContinue)],
            _ => vec![(crate::text::setup_start(), Button::SetupStart)],
        }
    }

    /// Pair a device on the welcome or the first run's last page: the run is over, and the sheet opens.
    fn setup_pair(&mut self) {
        if !self.prefs.sync {
            return self.dirty = false;
        }
        self.setup_end();
        self.pair_open();
    }

    /// The run's page `at`, the keys on the answer given there before.
    fn setup_to(&mut self, at: usize) {
        let Some(s) = &mut self.setup else { return };
        s.at = at;
        let given = s.answered(s.step());
        s.line = nori_core::setup::setup_answers(s.step()).into_iter().position(|a| Some(a) == given).unwrap_or(0);
        self.dirty = true;
    }

    /// The next page; Skip leaves the question's settings as they are.
    fn setup_next(&mut self) {
        let Some(s) = &self.setup else { return };
        if s.at + 1 < s.steps.len() {
            let at = s.at + 1;
            self.setup_to(at);
        }
    }

    fn setup_back(&mut self) {
        if let Some(at) = self.setup.as_ref().and_then(|s| s.at.checked_sub(1)) {
            self.setup_to(at);
        }
    }

    /// `answer` to the question shown: its settings changed by name at once (the core's `setup_settings`).
    fn setup_answer(&mut self, answer: SetupAnswer) {
        let Some(s) = &mut self.setup else { return };
        let step = s.step();
        s.answers.retain(|(at, _)| *at != step);
        s.answers.push((step, answer));
        self.cmds.extend(nori_core::setup::setup_settings(answer).into_iter().map(|p| Cmd::Setting(p.name, p.value)));
    }

    /// Continue: the next page, once the question shown is answered; a page that asks none goes on.
    fn setup_continue(&mut self) {
        if self.setup.as_ref().is_some_and(|s| s.answered(s.step()).is_some() || nori_core::setup::setup_answers(s.step()).is_empty()) {
            self.setup_next();
        }
    }

    fn setup_key(&mut self, k: KeyEvent) {
        let Some(s) = &mut self.setup else { return };
        let step = s.step();
        if matches!(step, SetupStep::Online | SetupStep::Look | SetupStep::Pair) {
            return self.rows_key(k);
        }
        let answers = nori_core::setup::setup_answers(step);
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => s.line = s.line.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => s.line = (s.line + 1).min(answers.len()),
            KeyCode::Enter | KeyCode::Char(' ') => match answers.get(s.line).copied() {
                Some(answer) => self.setup_answer(answer),
                None => self.setup_continue(),
            },
            KeyCode::Char('c') => self.setup_continue(),
            KeyCode::Char('s') => self.setup_next(),
            KeyCode::Esc => self.setup_back(),
            _ => self.dirty = false,
        }
    }

    /// A key on a page of Settings' rows: ↑ ↓ through them and the pill under them (Continue, or Start
    /// listening on the look); ← → and enter as Settings has them, each change taken at once.
    fn rows_key(&mut self, k: KeyEvent) {
        let rows: Vec<crate::settings_view::Row> = self.setup_rows().into_iter().flat_map(|s| s.rows).collect();
        let ends = self.setup_ends();
        let Some(s) = &mut self.setup else { return };
        let row = rows.get(s.line).cloned();
        let end = s.line.checked_sub(rows.len()).and_then(|i| ends.get(i)).map(|e| e.1);
        // The keys pass over the lines explaining the row above them.
        let note = |line: &usize| matches!(rows.get(*line), Some(crate::settings_view::Row::Prose { .. }));
        match (k.code, row) {
            (KeyCode::Up | KeyCode::Char('k'), _) => s.line = (0..s.line).rev().find(|l| !note(l)).unwrap_or(s.line),
            (KeyCode::Down | KeyCode::Char('j'), _) => s.line = (s.line + 1..rows.len() + ends.len()).find(|l| !note(l)).unwrap_or(s.line),
            (KeyCode::Left | KeyCode::Char('h'), Some(row)) => self.cmds.extend(crate::settings_view::step_row(row, false, &mut Sel::on(s.line))),
            (KeyCode::Right | KeyCode::Char('l'), Some(row)) => self.cmds.extend(crate::settings_view::step_row(row, true, &mut Sel::on(s.line))),
            (KeyCode::Enter | KeyCode::Char(' '), None) => match end {
                Some(b) => self.button(b),
                None => self.dirty = false,
            },
            (KeyCode::Char('s'), _) if s.step() == SetupStep::Online => self.setup_next(),
            (KeyCode::Enter | KeyCode::Char(' '), Some(row)) => match crate::settings_view::open_row(row, 0) {
                Some(Opened::Cmds(c)) => self.cmds.extend(c),
                Some(Opened::Overlay(o)) => self.overlay = Some(o),
                _ => {}
            },
            (KeyCode::Esc, _) if s.update => self.setup_end(),
            (KeyCode::Esc, _) => self.setup_back(),
            _ => self.dirty = false,
        }
    }

    /// A click on a first-run page's line `i`: an answer, or on the look a setting row.
    fn setup_clicked(&mut self, i: usize) {
        if let Some(s) = &mut self.setup {
            s.line = i;
        }
        self.setup_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        let Some(o) = &mut self.overlay else { return };
        match o {
            Overlay::PlaylistEditor { playlist, name, picture, choosing } => {
                match k.code {
                    KeyCode::Esc => self.overlay = None,
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if picture.is_some() => *choosing = !*choosing,
                    KeyCode::Enter if !name.trim().is_empty() => {
                        let picture = picture.take().filter(|path| !path.is_empty());
                        self.cmds.push(Cmd::PlaylistDetails { playlist: playlist.clone(), name: name.clone(), picture });
                        self.overlay = None;
                    }
                    code => {
                        let field = picture.as_mut().filter(|_| *choosing).unwrap_or(name);
                        match code {
                            KeyCode::Backspace => { field.pop(); }
                            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => field.push(c),
                            _ => {}
                        }
                    }
                }
            }
            Overlay::Proxy(_) => self.proxy_key(k),
            Overlay::Cert(_) => self.cert_key(k),
            Overlay::Help { scroll } => match k.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll += 10,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                _ => self.overlay = None,
            },
            Overlay::Picker { options, sel, target, .. } => {
                let visible_len = picker_visible_options(options, target).len();
                let searchable = matches!(target, Target::Playlist { .. }) || nori_core::browse::filter_search_offered(options.len() as u32);
                if let Target::FilterValue { query, searching, .. } | Target::Plugin { query, searching, .. } | Target::Playlist { query, searching, .. } = target {
                    if *searching {
                        match k.code {
                            KeyCode::Esc => {
                                if !query.is_empty() {
                                    query.clear();
                                    sel.at = 0;
                                } else {
                                    *searching = false;
                                }
                                return;
                            }
                            KeyCode::Backspace => {
                                query.pop();
                                sel.at = 0;
                                return;
                            }
                            KeyCode::Down => {
                                sel.by(1, visible_len);
                                return;
                            }
                            KeyCode::Up => {
                                sel.by(-1, visible_len);
                                return;
                            }
                            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT) => {
                                query.push(c);
                                sel.at = 0;
                                return;
                            }
                            KeyCode::Enter => {}
                            _ => return,
                        }
                    } else if k.code == KeyCode::Char('/') && searchable {
                        *searching = true;
                        return;
                    }
                }
                let visible = picker_visible_options(options, target);
                let visible_len = visible.len();
                match k.code {
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Up | KeyCode::Char('k') if matches!(target, Target::Sources(_)) => {
                        let step = if matches!(k.code, KeyCode::Down | KeyCode::Char('j')) { 1 } else { -1 };
                        let mut next = sel.at;
                        while let Some(at) = next.checked_add_signed(step).filter(|at| *at < visible_len) {
                            next = at;
                            if !visible[at].1.is_empty() {
                                sel.at = at;
                                break;
                            }
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => sel.by(1, visible_len),
                    KeyCode::Up | KeyCode::Char('k') => sel.by(-1, visible_len),
                    // A saved sound profile is deleted once the user says so.
                    KeyCode::Char('d') | KeyCode::Delete if *target == Target::SoundProfile => {
                        let name = visible.get(sel.at).and_then(|(_, value)| value.strip_prefix(SOUND_PROFILE)).map(str::to_string);
                        match name.and_then(|name| self.sound_profiles.iter().find(|p| p.name == name).cloned()) {
                            Some(profile) => self.overlay = Some(delete_profile_sheet(&profile)),
                            None => self.dirty = false,
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('l') | KeyCode::Char(' ') => {
                        if matches!(target, Target::Sources(_)) && visible.get(sel.at).is_some_and(|(_, v)| v.is_empty()) {
                            return;
                        }
                        // A playlist that has the songs already takes nothing.
                        let full = |value: &str| matches!(&*target, Target::Playlist { choices, .. } if value.parse::<usize>().ok().and_then(|i| choices.get(i)).is_some_and(|c| c.adds.is_empty()));
                        if let Some((_, value)) = visible.get(sel.at).copied().filter(|(_, value)| !full(value)) {
                            let (target, value) = (target.clone(), value.clone());
                            self.overlay = match target {
                                Target::Playlist { songs, query, .. } if value.is_empty() => Some(Overlay::NewPlaylist { text: query.trim().into(), songs }),
                                Target::HomeFilter(filters) => {
                                    let picked = value.parse::<usize>().ok().and_then(|i| i.checked_sub(1)).and_then(|i| filters.get(i));
                                    self.home.selected = picked.filter(|f| self.home.filters.contains(f)).cloned();
                                    self.home.filtered = None;
                                    if let Some(filter) = self.home.selected.clone() {
                                        self.cmds.push(Cmd::Load(Req::FilteredHome(filter)));
                                    }
                                    None
                                }
                                Target::OnboardEq => {
                                    let (cmd, confirm) = crate::onboard::picked(&value, self.onboard.as_ref());
                                    self.cmds.extend(cmd);
                                    confirm
                                }
                                Target::PluginMenu => {
                                    let (sheet, cmd) = self.settings.plugin_menu_picked(&value);
                                    self.cmds.extend(cmd);
                                    sheet
                                }
                                Target::SupportCurrency => {
                                    self.support.currency(value);
                                    None
                                }
                                Target::SupportMonthly => {
                                    self.cmds.push(if value == "card" { Cmd::SupportCard } else { Cmd::SupportMonthly { stop: value == "stop" } });
                                    None
                                }
                                Target::DownloadsMenu => self.downloads_menu_picked(&value),
                                Target::ConfirmDownloadLocation { parent, .. } => {
                                    self.set_download_location(parent, value == "move");
                                    None
                                }
                                Target::FilterMenu { of } => self.filter_menu_picked(of, &value),
                                Target::FilterValue { of, field, .. } => {
                                    self.filter_value_picked(of, field, &value);
                                    None
                                }
                                Target::Sources(_) if value == "rename" => self.settings.key(),
                                Target::Sources(id) if value == "add" => self.settings.add_member_menu(&self.prefs, id),
                                Target::Sources(id) if value.starts_with("member:") => self.settings.member_menu(&self.prefs, id, &value["member:".len()..]),
                                Target::GroupMember { member, .. } if value == "out" => self.profile_moving(member, ""),
                                Target::GroupMember { member, .. } if value == "move" => crate::settings_view::place_menu(&self.prefs, &self.settings.own.kinds, &member),
                                Target::GroupMember { group, member } if value == "up" || value == "down" => {
                                    self.settings.member_step(&self.prefs, group, &member, value == "up").and_then(|to| self.profile_placing(member, to))
                                }
                                Target::Scrobbling(profile) if value == "add" => Some(crate::text::scrobbler_kinds(profile)),
                                Target::Scrobbling(profile) | Target::GroupMember { member: profile, .. } if value == "edit" => {
                                    self.edit_profile(&profile);
                                    None
                                }
                                Target::ProfileIcon(id) if value == crate::settings_view::PICTURE_CHOOSE => Some(Overlay::Input { title: tr("Picture file").into(), text: String::new(), secret: false, target: Target::PictureFile(id) }),
                                Target::ProfilePlace(id) => self.profile_moving(id, &value),
                                Target::SoundProfile if value == SAVE_AS => Some(self.save_as_sheet(String::new())),
                                Target::ImportFrom if value == "file" => Some(Overlay::Input { title: tr("From a file").into(), text: String::new(), secret: false, target: Target::ImportFile }),
                                Target::ImportFrom => Some(link_import(String::new())),
                                Target::ImportList(mut lists) => {
                                    if let Some(i) = value.parse::<usize>().ok().filter(|&i| i < lists.len()) {
                                        self.open_import(Load::Ready(lists.swap_remove(i)), None);
                                    }
                                    None
                                }
                                Target::StandIn { row, songs } => self.stand_in_picked(row, songs, &value),
                                Target::ScrobblerKind(profile) => {
                                    let kind = nori_core::settings::ScrobblerKind::from_id(&value);
                                    kind.map(|kind| crate::text::scrobbler_field(profile, Box::new(nori_core::scrobblers::ScrobblerForm { kind, ..Default::default() }), 0))
                                }
                                target => {
                                    self.cmds.extend(target.cmd(value));
                                    None
                                }
                            };
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('h') if matches!(target, Target::GroupMember { .. } | Target::AddMember(_)) => {
                        self.overlay = self.settings.group_menu(&self.prefs);
                    }
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('h') => self.overlay = None,
                    _ => {}
                }
            }
            Overlay::DevicePage { id } => match k.code {
                KeyCode::Enter | KeyCode::Char('l') => {
                    let act = self.devices.with_page(id).and_then(|d| d.page).map(|page| match page {
                        DevicePage::Disconnect => Cmd::Disconnect(id.clone()),
                        DevicePage::Connect => Cmd::Connect(id.clone()),
                    });
                    self.cmds.extend(act);
                    self.overlay = None;
                }
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('h') | KeyCode::Backspace => self.overlay = None,
                _ => self.dirty = false,
            },
            Overlay::Invite { .. } if k.code == KeyCode::Char('s') => self.overlay = Some(Overlay::JamSettings),
            Overlay::Share(d) => match k.code {
                KeyCode::Left | KeyCode::Char('h') if !d.busy => d.lasts = d.lasts.saturating_sub(1),
                KeyCode::Right | KeyCode::Char('l') if !d.busy => d.lasts = (d.lasts + 1).min(nori_core::share::ShareLasts::ALL.len() - 1),
                KeyCode::Char(' ') | KeyCode::Char('d') if !d.busy => d.downloads = !d.downloads,
                KeyCode::Char('n') if !d.busy => d.in_nori = !d.in_nori,
                KeyCode::Enter if !d.busy => {
                    d.busy = true;
                    let cmd = Cmd::Share { kind: d.kind, source: d.source.clone(), id: d.id.clone(), name: d.title.clone(), lasts: d.lasts(), downloads: d.downloads, in_nori: d.in_nori };
                    self.cmds.push(cmd);
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                _ => self.dirty = false,
            },
            Overlay::ShareLink { link } if k.code == KeyCode::Char('c') => {
                let link = link.clone();
                self.cmds.push(Cmd::CopyLink(link));
            }
            Overlay::Invite { .. } | Overlay::ShareLink { .. } | Overlay::Thanks { .. } => self.overlay = None,
            Overlay::JamSettings => match k.code {
                KeyCode::Char('l') => {
                    if let Some(j) = &self.devices.jam { self.cmds.push(Cmd::JamAlong(!j.along)); }
                }
                KeyCode::Char('r') if self.devices.remote_songs_offered => {
                    if let Some(j) = &self.devices.jam { self.cmds.push(Cmd::JamRemoteSongs(!j.remote_songs)); }
                }
                KeyCode::Char('a') => {
                    if let Some(j) = &self.devices.jam { self.cmds.push(Cmd::JamAutoAccept(!j.auto_accept)); }
                }
                KeyCode::Char('f') => {
                    if let Some(j) = &self.devices.jam { self.cmds.push(Cmd::JamAskFirst(!j.ask_first)); }
                }
                KeyCode::Char('n') => {
                    if let Some(j) = &self.devices.jam { self.cmds.push(Cmd::JamNearby(!j.nearby)); }
                }
                KeyCode::Esc | KeyCode::Char('h') => self.invite(),
                KeyCode::Char('q') => self.overlay = None,
                _ => {}
            },
            Overlay::Join { busy: true, .. } | Overlay::AddRepo { busy: true, .. } if k.code != KeyCode::Esc => self.dirty = false,
            Overlay::Account { flow, .. } if flow.busy() && k.code != KeyCode::Esc => self.dirty = false,
            Overlay::Account { flow, .. } if matches!(flow.shown, SignInShown::Code { .. }) => match k.code {
                KeyCode::Enter if !flow.checks_code() => self.sign_in_with_code(),
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                KeyCode::Char(key @ ('o' | 'l' | 'c')) if k.modifiers.is_empty() && flow.checks_code() => {
                    if let SignInShown::Code { code: Some(code), .. } = &flow.shown {
                        self.cmds.push(match key {
                            'o' => Cmd::OpenSignInLink(code.url.clone()),
                            'l' => Cmd::CopyLink(code.url.clone()),
                            _ => Cmd::CopyCode(code.code.clone()),
                        });
                    }
                }
                _ => {}
            },
            Overlay::Account { pasting: true, text, flow, no_window, ways, .. } => match k.code {
                KeyCode::Char(key @ ('o' | 'l')) if k.modifiers == KeyModifiers::CONTROL => {
                    if let Some(url) = sign_in_page(ways, flow) {
                        self.cmds.push(if key == 'o' { Cmd::OpenSignInLink(url.into()) } else { Cmd::CopyLink(url.into()) });
                    }
                }
                KeyCode::Enter if !text.trim().is_empty() => {
                    *no_window = None;
                    if flow.on(SignInEvent::Sent) {
                        self.cmds.push(Cmd::SignIn(text.trim().to_string()));
                    }
                }
                KeyCode::Esc => {
                    if let Some(Overlay::Account { pasting, .. }) = &mut self.overlay {
                        *pasting = false;
                    }
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Overlay::Account { user, ways, pasting, flow, no_window, .. } => match k.code {
                KeyCode::Enter if !user.is_empty() => {
                    self.cmds.push(Cmd::SignOut);
                    self.overlay = None;
                }
                KeyCode::Enter if ways.first() == Some(&nori_core::providers::SignIn::Code) => self.sign_in_with_code(),
                KeyCode::Enter => {
                    *no_window = None;
                    flow.on(SignInEvent::Retry);
                    if flow.on(SignInEvent::Sent) {
                        self.cmds.push(Cmd::SignInWindow);
                    }
                }
                KeyCode::Char('w') if user.is_empty() && ways.first() == Some(&nori_core::providers::SignIn::Code) && ways.iter().any(|w| matches!(w, nori_core::providers::SignIn::WebPage { .. })) => {
                    *no_window = None;
                    flow.on(SignInEvent::Retry);
                    if flow.on(SignInEvent::Sent) {
                        self.cmds.push(Cmd::SignInWindow);
                    }
                }
                KeyCode::Char('p') if user.is_empty() && ways.as_slice() != [nori_core::providers::SignIn::Code] => *pasting = true,
                KeyCode::Char('d') if flow.shown == (nori_core::providers::flow::SignInShown::Offered { why: SignInWhy::Ended }) => {
                    self.cmds.push(Cmd::StopReminding);
                    self.overlay = None;
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                _ => {}
            },
            Overlay::AddRepo { text, problem, busy } => match k.code {
                KeyCode::Enter if !text.trim().is_empty() => {
                    *busy = true;
                    *problem = None;
                    self.cmds.push(Cmd::Plugin(PluginCmd::AddRepo(text.trim().to_string())));
                }
                KeyCode::Esc => self.overlay = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Overlay::Join { text, at, error, busy } => match k.code {
                KeyCode::Up => *at = at.saturating_sub(1),
                KeyCode::Down => *at = (*at + 1).min(self.settings.own.sync.jams.len().saturating_sub(1)),
                KeyCode::Enter if text.trim().is_empty() && !self.settings.own.sync.jams.is_empty() => {
                    let jams = &self.settings.own.sync.jams;
                    let link = jams[(*at).min(jams.len() - 1)].link.clone();
                    *busy = true;
                    *error = None;
                    self.cmds.push(Cmd::JoinJam(link));
                }
                KeyCode::Enter if nori_core::remote::is_invite(text) => {
                    *busy = true;
                    *error = None;
                    let link = text.trim().to_string();
                    self.cmds.push(Cmd::JoinJam(link));
                }
                // The field takes any link nori opens: one to a song, album or playlist opens it.
                KeyCode::Enter if nori_core::share::is_share_link(text) => {
                    let link = text.trim().to_string();
                    self.overlay = None;
                    self.cmds.push(Cmd::OpenShared(link));
                }
                KeyCode::Enter => *error = Some(crate::text::not_an_invite().into()),
                KeyCode::Esc => self.overlay = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Overlay::Menu { lines, folded, sel, item, .. } => match k.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    sel.by(1, lines.len());
                    if matches!(lines.get(sel.at), Some(crate::menu::MenuLine::Heading(_))) {
                        sel.by(1, lines.len());
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    sel.by(-1, lines.len());
                    if matches!(lines.get(sel.at), Some(crate::menu::MenuLine::Heading(_))) {
                        sel.by(-1, lines.len());
                    }
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char('0'..='5')
                    if matches!(lines.get(sel.at), Some(crate::menu::MenuLine::Act(crate::menu::MenuAct::Plugin(e, _))) if e.scale > 0) =>
                {
                    if let Some(crate::menu::MenuLine::Act(crate::menu::MenuAct::Plugin(e, v))) = lines.get_mut(sel.at) {
                        let next = match k.code {
                            KeyCode::Left => v.saturating_sub(1),
                            KeyCode::Right => (*v + 1).min(e.scale),
                            KeyCode::Char(c) => {
                                let n = (c as u8 - b'0').min(e.scale);
                                if n == *v { 0 } else { n }
                            }
                            _ => *v,
                        };
                        if next != *v {
                            *v = next;
                            let mut entry = e.clone();
                            entry.action = format!("{}:{next}", entry.action);
                            let target = (**item).clone();
                            if let Some(id) = crate::menu::item_id(&target) {
                                self.ratings.insert(id, next);
                            }
                            if let Some(items) = crate::menu::menu_items(target) {
                                self.cmds.push(Cmd::Plugin(PluginCmd::Menu(entry, items)));
                            }
                        }
                    }
                }
                KeyCode::Enter | KeyCode::Char('l') => match lines.get(sel.at).cloned() {
                    // More opens in its place.
                    Some(crate::menu::MenuLine::More) => {
                        let rest = std::mem::take(folded);
                        lines.splice(sel.at..=sel.at, rest);
                    }
                    Some(crate::menu::MenuLine::Act(act)) => {
                        let item = (**item).clone();
                        self.menu_act(act, item);
                    }
                    _ => {}
                },
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('h') | KeyCode::Char('m') => self.overlay = None,
                _ => {}
            },
            Overlay::NewPlaylist { text, songs } => match k.code {
                KeyCode::Enter if !text.trim().is_empty() => {
                    let (name, songs) = (text.trim().to_string(), std::mem::take(songs));
                    self.overlay = None;
                    self.cmds.push(Cmd::NewPlaylist { name, songs });
                }
                KeyCode::Esc => self.overlay = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Overlay::Confirm { cmd, link, scroll, other, .. } => match k.code {
                // The second answer's letter comes before the keys that scroll or take the link.
                KeyCode::Char(c) if k.modifiers.is_empty() && other.as_ref().is_some_and(|(word, _)| crate::text::answer_key(word) == c) => {
                    let then = other.as_ref().map(|(_, cmd)| (**cmd).clone()).expect("checked");
                    self.cmds.push(then);
                    self.overlay = None;
                }
                KeyCode::Char('o') if k.modifiers.is_empty() && link.is_some() => self.cmds.extend(link.clone().map(Cmd::OpenSignInLink)),
                KeyCode::Char('l') if k.modifiers.is_empty() && link.is_some() => self.cmds.extend(link.clone().map(Cmd::CopyLink)),
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::Enter => {
                    let yes = (**cmd).clone();
                    self.overlay = None;
                    match yes {
                        Cmd::AskAnyHost(p) => self.overlay = Some(any_host_sheet(&p.card.name.clone(), Cmd::Plugin(PluginCmd::InstallPreview(p)))),
                        yes => self.cmds.push(yes),
                    }
                }
                KeyCode::Esc => {
                    let asked = (**cmd).clone();
                    self.overlay = None;
                    match asked {
                        // Back to where a sound profile's question came from: its name, or the list.
                        Cmd::SaveSoundProfile(name) => self.overlay = Some(self.save_as_sheet(name)),
                        Cmd::DeleteSoundProfile(_) => self.sound_profiles_read(self.sound_profiles.clone(), true),
                        _ => {}
                    }
                }
                _ => self.dirty = false,
            },
            Overlay::Pair { .. } => self.pair_key(k),
            Overlay::Input { text, target, .. } => match k.code {
                KeyCode::Enter => {
                    let (target, typed) = (target.clone(), text.clone());
                    self.overlay = None;
                    match target {
                        // A repo that isn't nori's is added only once the user says they trust it.
                        // Each field of an account being added asks the next, the last signs in.
                        Target::ScrobblerField { profile, form, step } if step + 1 < nori_core::scrobblers::scrobbler_fields(form.kind).len() => {
                            let field = nori_core::scrobblers::scrobbler_fields(form.kind)[step].field;
                            let form = nori_core::scrobblers::scrobbler_form_with(*form, field, typed);
                            self.overlay = Some(crate::text::scrobbler_field(profile, Box::new(form), step + 1));
                        }
                        Target::SupportOther => self.support.typed(typed),
                        Target::DownloadLocation => {
                            let parent = (!typed.is_empty()).then_some(typed);
                            if parent != self.prefs.download_folders.selected {
                                self.download_location_work = Some(DownloadLocationWork::Checking);
                                self.cmds.push(Cmd::CheckDownloadLocation(parent));
                            }
                        }
                        // Made from the provider choice, the group is shown where profiles are dragged into it.
                        Target::GroupName => {
                            if let Some(made) = Target::GroupName.cmd(typed) {
                                self.cmds.push(made);
                                self.go(View::Settings);
                            }
                        }
                        // A station takes a name and an address: what makes none of them asks again.
                        Target::StationName => {
                            let name = typed.trim().to_string();
                            self.overlay = Some(if name.is_empty() {
                                Overlay::Input { title: format!("{} · {}", tr("New station"), tr("Name")), text: String::new(), secret: false, target: Target::StationName }
                            } else {
                                Overlay::Input { title: format!("{name} · {}", tr("Stream URL")), text: "https://".into(), secret: false, target: Target::StationUrl(name) }
                            });
                        }
                        Target::StationUrl(name) => {
                            let url = typed.trim().to_string();
                            if nori_core::browse::radio_can_add(name.clone(), url.clone()) {
                                self.cmds.push(Cmd::StationAdd { name, url });
                            } else {
                                self.overlay = Some(Overlay::Input { title: format!("{name} · {}", tr("Stream URL")), text: typed, secret: false, target: Target::StationUrl(name) });
                            }
                        }
                        Target::PlaylistLink if !typed.trim().is_empty() => self.open_import(Load::Loading, Some(typed.trim().to_string())),
                        Target::StandInSearch(row) => self.stand_ins(row, typed.trim().to_string()),
                        Target::ImportName if !typed.trim().is_empty() => self.import_named(typed.trim().to_string()),
                        Target::SoundProfileName => self.save_as_named(typed),
                        Target::BackupFile { restore } if !typed.trim().is_empty() => {
                            let target = Target::BackupPassword { restore, path: typed.trim().to_string() };
                            self.overlay = Some(Overlay::Input { title: crate::text::backup_password().into(), text: String::new(), secret: true, target });
                        }
                        Target::OwnServer if !typed.trim().is_empty() => {
                            let key = self.settings.own.sync.auth_key.clone();
                            self.overlay = Some(Overlay::Input { title: crate::text::auth_key().into(), text: key, secret: false, target: Target::OwnServerKey(typed) });
                        }
                        // No address: nori's own server, which has no key.
                        Target::OwnServer => {
                            self.cmds.push(Cmd::Sync(SyncCmd::Server(typed)));
                            self.pair_open();
                        }
                        Target::OwnServerKey(address) => {
                            self.pair_open();
                            self.cmds.push(Cmd::Sync(SyncCmd::OwnServer { address, key: typed }));
                        }
                        Target::AuthKey { pairing, .. } => {
                            self.cmds.push(Cmd::Sync(SyncCmd::AuthKey { typed, pairing }));
                            if pairing {
                                self.pair_open();
                            }
                        }
                        t => self.cmds.extend(t.cmd(typed)),
                    }
                }
                KeyCode::Esc => {
                    let back = matches!(target, Target::OwnServer | Target::OwnServerKey(_) | Target::AuthKey { pairing: true, .. });
                    self.overlay = None;
                    if back {
                        self.pair_open();
                    }
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && text.chars().count() < target.most() => text.push(c),
                _ => {}
            },
        }
    }

    pub fn do_action(&mut self, a: Action) {
        let now = Instant::now();
        match a {
            Action::Quit => {
                self.quit = true;
                self.cmds.push(Cmd::Quit);
            }
            Action::Help => self.overlay = Some(Overlay::Help { scroll: 0 }),
            Action::Join => self.join(),
            Action::Search if self.on_settings() && self.settings.browsing() => self.overlay = Some(self.settings.search_field()),
            // A jam guest's keys reach what its role does (Spotify's Jam): an admin's the host's playback, a
            // guest's play and pause its own listening; shuffle, repeat and removals are the host's.
            Action::TogglePlay if !self.offers(|c| c.play_pause) => self.dirty = false,
            Action::Next | Action::Previous if !self.offers(|c| c.skip) => self.dirty = false,
            Action::SeekBack | Action::SeekForward | Action::SeekBackLong | Action::SeekForwardLong if !self.offers(|c| c.seek) => self.dirty = false,
            Action::Shuffle | Action::Repeat if self.guest() => self.dirty = false,
            Action::MoveUp | Action::MoveDown if self.queue_in_focus() && !self.offers(|c| c.reorder) => self.dirty = false,
            Action::Remove | Action::Undo if self.guest() && self.queue_in_focus() => self.dirty = false,
            Action::TogglePlay => {
                self.pressed(Button::Toggle);
                self.cmds.push(Cmd::Toggle);
            }
            Action::Next => {
                self.pressed(Button::Next);
                self.cmds.push(Cmd::Next);
            }
            Action::Previous => {
                self.pressed(Button::Previous);
                self.cmds.push(Cmd::Previous);
            }
            Action::SeekBack => self.seek_by(-5_000, now),
            Action::SeekForward => self.seek_by(5_000, now),
            Action::SeekBackLong => self.seek_by(-30_000, now),
            Action::SeekForwardLong => self.seek_by(30_000, now),
            Action::VolumeUp => self.move_volume(1),
            Action::VolumeDown => self.move_volume(-1),
            Action::Search => match self.filter_mut() {
                Some(f) => f.typing = true,
                None => {
                    self.go(View::Search);
                    self.search.editing = true;
                }
            },
            Action::Stats if self.view == View::Stats && self.pages.is_empty() && !self.full => self.stats.next_ranking(),
            Action::Stats if self.view == View::History && self.pages.is_empty() => self.go(View::Stats),
            Action::ClearHistory if self.view == View::History && self.pages.is_empty() => self.clear_history(),
            Action::Stats | Action::ClearHistory => self.dirty = false,
            Action::Import if self.view == View::Playlists && self.pages.is_empty() => self.overlay = Some(import_from()),
            Action::Import => self.dirty = false,
            Action::Curve => self.cmds.extend(self.curve_arrival.take().map(Cmd::Curve)),
            Action::UseOther => {
                if let Some(id) = self.sync_other.take() {
                    self.cmds.push(Cmd::Sync(SyncCmd::UseOther(id)));
                }
            }
            Action::ReportCrash => self.cmds.extend(self.crash.take().map(Cmd::ReportCrash)),
            Action::JamAnswer(yes) => self.jam_answer(yes),
            Action::Mouse => {
                self.mouse = !self.mouse;
                self.cmds.push(Cmd::Mouse(self.mouse));
                self.say(if self.mouse { tr("Mouse on") } else { tr("Mouse off: the terminal selects text") }, false);
            }
            Action::Images => {
                self.images = !self.images;
                self.retheme();
                self.cmds.push(Cmd::Images(self.images));
            }
            Action::Shuffle => {
                self.pressed(Button::Shuffle);
                let on = !self.queue_shuffled();
                self.cmds.push(Cmd::Shuffle(on));
                self.say(if on { tr("Shuffle on") } else { tr("Shuffle off") }, false);
            }
            Action::Repeat => {
                self.pressed(Button::Repeat);
                self.cmds.push(Cmd::CycleRepeat);
            }
            Action::History => {
                if self.reaches(View::History) {
                    self.go(View::History);
                }
            }
            Action::Go(n) => {
                if let Some(v) = GO.get(n as usize).filter(|v| self.reaches(**v)) {
                    self.go(*v);
                }
            }
            Action::Panel(p) => self.set_panel(p),
            Action::Noise => self.noise_next(),
            Action::Full => self.toggle_full(),
            Action::Sort | Action::ReverseSort => self.sort_list(a),
            Action::Favorites if self.view == View::Stats && self.pages.is_empty() && !self.full => {
                let all = nori_core::browse::StatsSource::ALL;
                let at = all.iter().position(|s| *s == self.stats.source).unwrap_or(0);
                self.stats_choose(self.stats.period, all[(at + 1) % all.len()]);
            }
            Action::Favorites => self.favorites_toggle(),
            Action::Filter => self.open_filter(),
            Action::Radio => {
                if let Some(s) = self.song.as_ref().filter(|_| self.rules.radio) {
                    self.cmds.push(Cmd::PlayFetch(Fetch::Radio(s.id.clone(), s.source.clone()), false));
                }
            }
            Action::NextPane | Action::PreviousPane => self.cycle(a == Action::NextPane),
            Action::Back => self.back(),
            Action::Refresh => self.refresh(),
            Action::Sooner | Action::Later | Action::Unnudge => {
                if let Some(l) = self.lyrics.found() {
                    let dir = match a {
                        Action::Sooner => 1,
                        Action::Later => -1,
                        _ => 0,
                    };
                    let ms = l.clock.nudge(dir);
                    self.lyrics_wake = Some(now);
                    self.say(if ms == 0 { tr("Lyrics on their own timing").to_string() } else { tr("Lyrics {nudge}").replace("{nudge}", &crate::text::nudge(ms)) }, false);
                }
            }
            Action::GroupBack | Action::GroupOn if self.on_settings() && !self.settings.deep() => {
                let g = self.settings.group_at() as isize + if a == Action::GroupOn { 1 } else { -1 };
                let last = crate::settings_view::groups().count() as isize - 1;
                self.settings.jump(g.clamp(0, last) as usize);
            }
            Action::GroupBack | Action::GroupOn if self.view == View::Search && self.pages.is_empty() && !self.full => match self.search.chip_step(if a == Action::GroupOn { 1 } else { -1 }) {
                Some(kind) => {
                    self.cmds.push(Cmd::SearchPick(kind));
                    self.search.sel = Sel::default();
                }
                None => self.dirty = false,
            },
            Action::GroupBack | Action::GroupOn if self.view == View::Downloads && self.pages.is_empty() && !self.full => {
                if let Load::Ready(d) = &mut self.downloads {
                    let kinds = nori_core::library::download_kinds(&d.stored);
                    let chips: Vec<Option<nori_core::library::DownloadKind>> = std::iter::once(None).chain(kinds.into_iter().map(Some)).collect();
                    if chips.len() > 1 {
                        let at = chips.iter().position(|c| *c == d.kind).unwrap_or(0);
                        let to = if a == Action::GroupOn { (at + 1).min(chips.len() - 1) } else { at.saturating_sub(1) };
                        d.kind = chips[to];
                        self.downloads_sel = Sel::default();
                    } else {
                        self.dirty = false;
                    }
                } else {
                    self.dirty = false;
                }
            }
            Action::GroupBack | Action::GroupOn if self.view == View::Stats && self.pages.is_empty() && !self.full => {
                let all = nori_core::browse::StatsPeriod::ALL;
                let at = all.iter().position(|p| *p == self.stats.period).unwrap_or(0);
                let to = if a == Action::GroupOn { (at + 1).min(all.len() - 1) } else { at.saturating_sub(1) };
                self.stats_choose(all[to], self.stats.source);
            }
            Action::GroupBack | Action::GroupOn if self.page().is_some_and(|p| !p.songs_views().is_empty()) && !self.full => {
                let p = self.page().expect("a page of songs");
                let (views, shown) = (p.songs_views(), p.songs_view().unwrap_or(SongsView::Songs));
                let at = views.iter().position(|v| *v == shown).unwrap_or(0);
                let to = if a == Action::GroupOn { (at + 1).min(views.len() - 1) } else { at.saturating_sub(1) };
                self.songs_view_pick(views[to]);
            }
            Action::GroupBack | Action::GroupOn => {
                // The library's section before or after, from one of them.
                let sections = self.sections();
                match sections.iter().position(|v| *v == self.view).filter(|_| self.page().is_none() && !self.full) {
                    Some(at) => {
                        let to = if a == Action::GroupOn { (at + 1).min(sections.len() - 1) } else { at.saturating_sub(1) };
                        self.go(sections[to]);
                    }
                    None => self.dirty = false,
                }
            }
            Action::Key => match self.settings.key().filter(|_| self.view == View::Settings) {
                Some(o) => self.overlay = Some(o),
                None => self.dirty = false,
            },
            Action::Decrease | Action::Increase => {
                let up = a == Action::Increase;
                if let Some(row) = self.plugin_device_row() {
                    return self.cmds.extend(crate::settings_view::step_row(row, up, &mut self.devices.sel));
                }
                match self.view {
                    View::Equalizer => self.eq_step(up),
                    View::Support => self.support.step(&self.prefs.support, up),
                    View::Settings => {
                        let cmds = self.settings.step(up);
                        self.cmds.extend(cmds);
                    }
                    _ => {}
                }
            }
            Action::OnboardEq if self.focus == Focus::Main && self.view == View::Equalizer => {
                if let Some(menu) = crate::onboard::menu(self.onboard.as_ref()) {
                    self.overlay = Some(menu);
                }
            }
            Action::Remove if self.focus == Focus::Main && self.view == View::Equalizer => {
                if let Some(crate::settings_view::EqRow::Band(i)) = crate::settings_view::eq_rows(&self.prefs).get(self.eq_sel.at) {
                    self.cmds.push(Cmd::Sound(SoundToolCmd::RemoveBand(*i as u32)));
                }
            }
            Action::FreqDown | Action::FreqUp | Action::Narrower | Action::Wider | Action::BandKind | Action::BandSide => {
                let rows = crate::settings_view::eq_rows(&self.prefs);
                let cmd = rows.get(self.eq_sel.at).filter(|_| self.view == View::Equalizer).and_then(|row| match a {
                    Action::FreqDown | Action::FreqUp => row.shift(&self.prefs, a == Action::FreqUp),
                    Action::Narrower | Action::Wider => row.width(&self.prefs, a == Action::Narrower),
                    _ => row.cycle(&self.prefs, a == Action::BandSide),
                });
                match cmd {
                    Some(c) => self.cmds.push(c),
                    None => self.dirty = false,
                }
            }
            Action::Remove if self.focus == Focus::Main && self.view == View::Settings => match self.settings.remove_key() {
                Some(o) => self.overlay = Some(o),
                None => self.dirty = false,
            },
            // A song on its way stops, a failed one is let go, a downloaded one is asked about.
            Action::Remove if self.focus == Focus::Main && self.view == View::Downloads => {
                let queued = self.downloads.ready().and_then(|d| match d.rows().get(self.downloads_sel.at) {
                    Some(DownloadRow::Queued(songs, i) | DownloadRow::Song(songs, i, Some(_))) => Some(nori_core::Keyed::key(&songs[*i])),
                    _ => None,
                });
                match (queued, self.selected()) {
                    (Some(id), _) => self.cmds.push(Cmd::DownloadStop(vec![id])),
                    (None, Some(Item::Song(songs, i))) => self.ask_remove(vec![nori_core::Keyed::key(&songs[i])]),
                    _ => self.dirty = false,
                }
            }
            Action::Remove if self.queue_in_focus() => match self.queue_selected_index() {
                // The song playing stays: the rows a remove leaves are the core's (`stage::QueueRows::kept`).
                Some(i) if self.queue.as_ref().is_none_or(|q| q.index != i as i32) => self.cmds.push(Cmd::Remove(i)),
                _ => self.dirty = false,
            },
            Action::Remove if self.devices_in_focus() => match self.devices.rows().get(self.devices.sel.at).and_then(|&r| self.devices.answer(r, false)) {
                Some(no) => self.cmds.push(no),
                None => self.dirty = false,
            },
            Action::Remove if self.home_line() == Some(HomeLine::Offer) => self.take_offer(false),
            Action::Remove => self.dirty = false,
            Action::Jam => match self.on_settings().then(|| self.settings.icon_menu()).flatten() {
                Some(o) => self.overlay = Some(o),
                None => {
                    let item = if self.focus == Focus::Main { self.selected() } else { None };
                    self.jam_with(item);
                }
            },
            Action::Menu if self.on_settings() => match self.settings.plugin_menu().or_else(|| self.settings.scrobbling_menu()).or_else(|| self.settings.group_menu(&self.prefs)) {
                Some(o) => self.overlay = Some(o),
                None => self.dirty = false,
            },
            Action::Enqueue if self.on_settings() => match self.settings.place_here(&self.prefs) {
                Some(o) => self.overlay = Some(o),
                None => self.dirty = false,
            },
            Action::DownloadsMenu => {
                if self.view == View::Downloads && self.pages.is_empty() && !self.full && self.downloads.ready().is_some() {
                    self.overlay = Some(Overlay::Picker {
                        title: tr("Downloads").into(),
                        options: vec![(tr("Library downloads").into(), "library".into()), (tr("Storage").into(), "storage".into())],
                        sel: Sel::default(), target: Target::DownloadsMenu,
                    });
                }
            }
            Action::Menu => match self.devices.page_selected().filter(|_| self.devices_in_focus()) {
                Some(i) => self.device_page_open(i),
                None => self.open_menu(),
            },
            Action::Undo if self.queue_in_focus() => self.cmds.push(Cmd::Undo),
            Action::Undo => self.dirty = false,
            Action::Clear if self.queue_in_focus() => self.clear_queue(),
            Action::Clear if self.focus == Focus::Main && self.view == View::Downloads && self.pages.is_empty() => self.stop_all_downloads(),
            Action::Keep if self.queue_in_focus() => self.keep_queue(),
            Action::RestoreQueue if self.queue_in_focus() => self.previous_queue(Cmd::RestoreQueue),
            Action::DismissQueue if self.queue_in_focus() => self.previous_queue(Cmd::DismissQueue),
            Action::QueueSetting(i) if self.queue_in_focus() => self.queue_setting(i),
            Action::Clear | Action::Keep | Action::RestoreQueue | Action::DismissQueue | Action::QueueSetting(_) => self.dirty = false,
            Action::MoveUp | Action::MoveDown if self.on_settings() => match self.settings.profile_step(&self.prefs, a == Action::MoveUp) {
                Some((id, to)) => self.overlay = self.profile_placing(id, to).or(self.overlay.take()),
                None => match self.settings.move_here(a == Action::MoveUp) {
                    Some(c) => self.cmds.push(c),
                    None => self.dirty = false,
                },
            },
            Action::MoveUp | Action::MoveDown if !self.queue_in_focus() => self.dirty = false,
            Action::MoveUp | Action::MoveDown => self.queue_move(a == Action::MoveDown),
            _ => self.list_action(a),
        }
    }

    /// Shows `b` reversed for [`FLASH`]: the press feedback of a click or a key (none with reduced motion).
    fn pressed(&mut self, b: Button) {
        if !self.reduced_motion {
            self.flash = Some((b, Instant::now()));
        }
    }

    fn seek_by(&mut self, delta: i64, now: Instant) {
        let Some(song) = &self.song else { return };
        let len = song.duration as i64 * 1000;
        let to = nori_core::stage::seek_by(self.now.position(now), delta, len);
        self.sought(to, now);
    }

    /// Seeks to `to`, shown at once from `at`, when the seek is sent (the engine's status says it from the
    /// seek on).
    fn sought(&mut self, to: i64, at: Instant) {
        self.now.position_ms = to;
        self.now.at = at;
        self.cmds.push(Cmd::Seek(to));
    }

    /// Takes the engine's status.
    pub fn follow_now(&mut self, n: Now) {
        self.now = n;
    }

    /// Takes the queue as it stands; once the server dropped and it went on with the downloads, says so.
    pub fn queue_now(&mut self, q: Queued) {
        if q.bridging && !self.queue.as_ref().is_some_and(|old| old.bridging) {
            self.say(crate::text::bridging(), false);
        }
        self.queue = Some(q);
    }

    /// The session closed: nothing plays any more, and signing in is what is left.
    pub fn session_ended(&mut self) {
        (self.now, self.lyrics_wake, self.setup, self.seals, self.sync_at) = (Now::default(), None, None, Seals::default(), None);
        self.settings.synced(false, None);
        self.ratings.clear();
        self.go(View::Login);
        self.choose_provider();
    }

    /// `steps` volume keys or wheel notches: a cast's device moves by its own setting.
    fn move_volume(&mut self, steps: i32) {
        let casts = self.devices.cast.as_ref().is_some_and(|c| c.volume.is_some());
        let step = if casts { self.effective.cast_volume_step } else { nori_core::stage::VOLUME_STEP };
        self.set_volume(nori_core::stage::volume_by(self.volume, steps * step));
    }

    pub fn set_volume(&mut self, v: f32) {
        // A cast's device takes each percent; this computer's volume goes in twentieths.
        let marks = if self.devices.cast.is_some() { 100.0 } else { 20.0 };
        self.volume = (v * marks).round().clamp(0.0, marks) / marks;
        self.cmds.push(Cmd::Volume(self.volume));
    }

    pub fn queue_shuffled(&self) -> bool {
        self.queue.as_ref().is_some_and(|q| q.shuffle)
    }

    pub fn repeat(&self) -> u8 {
        self.queue.as_ref().map_or(0, |q| q.repeat)
    }

    /// Back: out of the full player, then out of a page.
    fn back(&mut self) {
        if self.full {
            if self.lyrics_sel.is_some() && self.panel == Panel::Lyrics {
                self.lyrics_sel = None;
            } else {
                self.close_full();
            }
            return;
        }
        if self.on_settings() && self.settings.leave() {
            self.over_player_left();
            if self.settings.alone.offer().is_some() && !self.settings.deep() {
                self.plugins_left();
            }
            return;
        }
        if self.view == View::Settings && self.settings.alone != Alone::No {
            return self.plugins_left();
        }
        if self.view == View::Support && self.pages.is_empty() {
            return self.go(View::Settings);
        }
        // A filter kept goes before the list does.
        if let Some(f) = self.filter_mut().filter(|f| f.shown()) {
            *f = Filter::default();
            if self.pages.is_empty() {
                self.look_for_found();
            }
            return;
        }
        if self.view == View::Stats && self.pages.is_empty() {
            return self.go(View::History);
        }
        if self.pages.pop().is_none() {
            self.dirty = false;
        } else {
            self.end_sketch();
            self.reveal_library();
        }
    }

    /// Pages closed: once the one the devices panel opened did, back to the player and that panel, over
    /// the view as it was.
    pub fn over_player_left(&mut self) {
        if self.device_under.as_ref().is_none_or(|u| self.settings.depth() > u.2) {
            return;
        }
        let Some((view, pages, _)) = self.device_under.take() else { return };
        self.view = view;
        self.pages = pages;
        self.follow_sound_page();
        self.open_full();
    }

    /// Back on the first screen from the plugins on their own.
    fn plugins_left(&mut self) {
        self.settings.alone = Alone::No;
        self.settings.invalidate();
        self.view = View::Login;
    }

    /// The pages read from the library, read again: the offline index filled (those read before a library
    /// of files was first scanned had nothing to show), or the profile in use taken anew in place.
    pub(crate) fn library_changed(&mut self) {
        // The list open is read again in place, keeping its cursor and filter; the others when next shown.
        let open = (self.pages.is_empty() && !self.full).then_some(self.view);
        self.library.refresh_on_return = open.is_none() && self.view.needs_library(false);
        let shown = |view| open == Some(view);
        if !shown(View::Home) {
            self.home.shelves = Load::Idle;
        }
        let l = &mut self.library;
        if !shown(View::Albums) {
            l.lists.albums = Load::Idle;
        }
        if !shown(View::Artists) {
            l.lists.artists = Load::Idle;
        }
        if !shown(View::Songs) {
            l.lists.songs = Load::Idle;
        }
        if !shown(View::Playlists) {
            l.playlists = Load::Idle;
        }
        if !shown(View::All) {
            l.all = Load::Idle;
        }
        if !shown(View::Genres) {
            l.genres = Load::Idle;
        }
        if !shown(View::Folders) {
            l.folders = Load::Idle;
        }
        if !shown(View::Radio) {
            l.stations = Load::Idle;
        }
        if !shown(View::Favorites) {
            l.favorites = Load::Idle;
        }
        (l.lists.albums_facets, l.lists.songs_facets) = (None, None);
        if let Some(view) = open {
            self.read_list(view);
        }
    }

    /// What plugins put on Home changed: Home is read again, at once where it is in view, else when it next is.
    pub(crate) fn home_moved(&mut self) {
        if self.view == View::Home && self.pages.is_empty() && !self.full {
            return self.read_list(View::Home);
        }
        self.home.shelves = Load::Idle;
        self.library.refresh_on_return |= self.view == View::Home || self.device_under.as_ref().is_some_and(|u| u.0 == View::Home);
    }

    /// Whether what is in view could not be read.
    fn failing(&self) -> bool {
        if let Some(p) = self.pages.last() {
            return match p {
                Page::Album { detail, .. } | Page::DownloadedAlbum { detail, .. } => detail.failed(),
                Page::Artist { detail, .. } | Page::DownloadedArtist { detail, .. } => detail.failed(),
                Page::Playlist { detail, .. } | Page::DownloadedPlaylist { detail, .. } => detail.failed(),
                Page::Mix { detail, .. } => detail.failed(),
                Page::Genre { songs, .. } | Page::Decade { songs, .. } => songs.failed(),
                Page::Folder { detail, .. } => detail.failed(),
                Page::Row { .. } | Page::Import { .. } => false,
            };
        }
        self.view_failed(self.view)
    }

    /// Whether list `view` is read and shows.
    fn view_ready(&self, view: View) -> bool {
        let l = &self.library;
        match view {
            View::Home => self.home.shelves.ready().is_some(),
            View::Albums | View::Artists | View::Songs => l.lists.read(view),
            View::Playlists => l.playlists.ready().is_some(),
            View::All => l.all.ready().is_some(),
            View::Genres => l.genres.ready().is_some(),
            View::Folders => l.folders.ready().is_some(),
            View::Radio => l.stations.ready().is_some(),
            View::Favorites => l.favorites.ready().is_some(),
            _ => false,
        }
    }

    /// Whether list `view` could not be read.
    fn view_failed(&self, view: View) -> bool {
        let l = &self.library;
        match view {
            View::Home => self.home.shelves.failed(),
            View::Albums => l.lists.albums.failed(),
            View::Artists => l.lists.artists.failed(),
            View::Songs => l.lists.songs.failed(),
            View::Playlists => l.playlists.failed(),
            View::All => l.all.failed(),
            View::Genres => l.genres.failed(),
            View::Folders => l.folders.failed(),
            View::Radio => l.stations.failed(),
            View::Favorites => l.favorites.failed(),
            View::History => l.history.failed(),
            View::Stats => self.stats.page.failed(),
            _ => false,
        }
    }

    fn refresh(&mut self) {
        if self.lyrics_focused() {
            return self.cmds.push(Cmd::LyricsRefresh);
        }
        if self.library_waits().is_some() {
            return;
        }
        if self.view == View::Support && self.pages.is_empty() {
            return self.cmds.push(Cmd::SupportRefresh);
        }
        if let Some(p) = self.pages.last_mut() {
            if let Page::Row { pages, row: Some(_), .. } = p {
                pages.reset();
                pages.ask();
            }
            self.cmds.extend(p.req().map(Cmd::Load));
            return;
        }
        match self.view {
            View::Home | View::Albums | View::Artists | View::Songs | View::Playlists | View::All | View::Genres | View::Folders | View::Radio | View::Favorites => return self.read_list(self.view),
            View::History => return self.read_view(View::History),
            View::Settings => self.settings.facts_asked = false,
            View::Stats => self.stats.server = None,
            _ => {}
        }
        self.go(self.view);
    }

    // ---- lists ----

    /// The focused list's selection and length; None for home shelves and lyrics.
    fn list(&mut self) -> Option<(&mut Sel, usize)> {
        if self.focus == Focus::Panel {
            return match self.panel {
                Panel::Queue => {
                    let len = self.queue_order().len();
                    Some((&mut self.queue_sel, len))
                }
                Panel::Devices => {
                    let len = self.devices.rows().len();
                    Some((&mut self.devices.sel, len))
                }
                Panel::Lyrics | Panel::Playing => None,
            };
        }
        if self.page().is_some() {
            let p = self.page_mut()?;
            let len = p.len();
            return Some((p.sel(), len));
        }
        let lines = self.library_lines().len();
        let l = &self.library;
        let (favorites, history) = (self.favorite_places().len(), l.history.ready().map_or(0, Vec::len));
        Some(match self.view {
            View::Albums => (&mut self.library.lists.albums_sel, lines),
            View::Artists => (&mut self.library.lists.artists_sel, lines),
            View::Songs => (&mut self.library.lists.songs_sel, lines),
            View::Playlists => (&mut self.library.playlists_sel, lines),
            View::All => (&mut self.library.all_sel, lines),
            View::Genres => (&mut self.library.genres_sel, lines),
            View::Folders => (&mut self.library.folders_sel, lines),
            View::Radio => (&mut self.library.stations_sel, lines),
            View::Favorites => (&mut self.library.favorites_sel, favorites),
            View::History => (&mut self.library.history_sel, history),
            View::Stats => (&mut self.stats.sel, self.stats.room),
            View::Search => {
                let len = self.search.rows().len();
                (&mut self.search.sel, len)
            }
            View::Downloads => {
                let len = self.downloads.ready().map_or(0, |d| d.rows().len());
                (&mut self.downloads_sel, len)
            }
            View::Equalizer => (&mut self.eq_sel, crate::settings_view::eq_rows(&self.prefs).len()),
            View::Support => (&mut self.support.sel, crate::support::Support::lines(&self.prefs.support).len()),
            View::Settings => {
                self.settings.pages(&self.prefs);
                return Some(self.settings.list());
            }
            View::Home => {
                let len = self.home.lines().len();
                (&mut self.home.sel, len)
            }
            View::Login => return None,
        })
    }

    /// The plugin's row selected in the devices panel, while it has the keys.
    fn plugin_device_row(&self) -> Option<crate::settings_view::Row> {
        if self.focus != Focus::Panel || self.panel != Panel::Devices {
            return None;
        }
        match self.devices.rows().get(self.devices.sel.at) {
            Some(DeviceRow::Plugin(c, r)) => self.devices.plugin_row(*c, *r),
            _ => None,
        }
    }

    fn list_action(&mut self, a: Action) {
        if self.lyrics_focused() {
            return self.lyrics_action(a);
        }
        if self.focus == Focus::Main && self.library_waits() == Some(LibraryWait::Profile) {
            if a == Action::Open {
                self.add_profile();
            }
            return;
        }
        if a == Action::Open && self.view == View::Stats && self.focus == Focus::Main && self.pages.is_empty() {
            return self.open_ranked(self.stats.sel.at);
        }
        let Some((sel, len)) = self.list() else { return };
        let page = 10;
        match a {
            Action::Up | Action::Left => sel.by(-1, len),
            Action::Down | Action::Right => sel.by(1, len),
            Action::Top => sel.to(0, len),
            Action::Bottom => sel.to(len.saturating_sub(1), len),
            Action::PageUp => sel.by(-page, len),
            Action::PageDown => sel.by(page, len),
            _ => return self.act_on_selected(a),
        }
        self.settle(!matches!(a, Action::Up | Action::Left | Action::PageUp | Action::Top));
        self.more();
    }

    /// Moves the focused list's selection off a line that is not a row, in direction `down`.
    fn settle(&mut self, down: bool) {
        if self.focus == Focus::Panel && self.panel == Panel::Devices {
            self.devices.settle(down);
        }
        if self.focus == Focus::Main && self.page().is_none() {
            match self.view {
                View::Settings => self.settings.skip_titles(down),
                View::Search => self.search.settle(down),
                View::Home => self.home.settle(down),
                View::All | View::Albums | View::Artists | View::Songs | View::Playlists | View::Genres | View::Folders | View::Radio => {
                    let len = self.library_lines().len();
                    let step = if down { 1 } else { -1 };
                    while matches!(self.library_line(), Some(LibLine::Gap | LibLine::PlaylistSection(_))) {
                        if let Some((sel, _)) = self.list() {
                            let before = sel.at;
                            sel.by(step, len);
                            if sel.at == before {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Requests the next page when the selection nears the end of a paged list.
    fn more(&mut self) {
        if self.focus != Focus::Main {
            return;
        }
        // A Home row in full, a page at a time.
        if let Some(Page::Row { items, row: Some(row), pages, sel, .. }) = self.pages.last_mut() {
            if sel.at + 30 >= items.len() {
                let row = *row;
                self.cmds.extend(pages.ask().map(|offset| Cmd::Load(Req::Row { row, offset })));
            }
            return;
        }
        let orders = self.library.orders();
        // The Library's list a genre's or a decade's page shows, as the Library's.
        if let Some(p) = self.pages.last_mut() {
            if let Some((scoped, view)) = p.scoped_mut() {
                self.cmds.extend(scoped.lists.more(view, &orders, &Filter::default()).map(Cmd::Load));
            }
            return;
        }
        let l = &mut self.library;
        match self.view {
            View::Albums | View::Songs => self.cmds.extend(l.lists.more(self.view, &orders, &l.find).map(Cmd::Load)),
            View::Search => self.cmds.extend(self.search.more_due().map(Cmd::SearchMore)),
            View::History => {
                let len = l.history.ready().map_or(0, Vec::len);
                if l.history_sel.at + 30 >= len {
                    self.cmds.extend(l.history_pages.ask().map(|after| Cmd::Load(Req::History(after))));
                }
            }
            _ => {}
        }
    }

    /// The selected item in the focused part.
    pub fn selected(&self) -> Option<Item> {
        if self.focus == Focus::Panel {
            let q = self.queue.as_ref()?;
            let i = match self.panel {
                Panel::Queue => self.queue_selected_index()?,
                Panel::Lyrics | Panel::Devices | Panel::Playing => return None,
            };
            return q.songs.get(i).map(|s| Item::Song([Song::clone(s)].into(), 0));
        }
        if self.library_waits().is_some() {
            return None;
        }
        if let Some(p) = self.page() {
            return match p {
                // The songs as shown, from the row: the menu's edits find its own row through `places`.
                Page::Playlist { sel, filter, places, detail, .. } => {
                    let own = *filter.songs_in(&detail.ready()?.songs, places).get(sel.at)?;
                    Some(Item::Song(p.playlist_shown()?.into(), places.iter().position(|&i| i as usize == own)?))
                }
                // The row of the Library's list it shows, as the Library's.
                Page::Genre { .. } | Page::Decade { .. } if p.scoped().is_some() => {
                    let (scoped, view) = p.scoped()?;
                    let line = *scoped.lists.lines(view, &scoped.find).get(scoped.lists.sel(view).at)?;
                    scoped.lists.item(view, line)
                }
                Page::Album { sel, .. } | Page::DownloadedAlbum { sel, .. } | Page::DownloadedPlaylist { sel, .. } | Page::Mix { sel, .. } | Page::Genre { sel, .. } | Page::Decade { sel, .. } => p.songs().filter(|s| sel.at < s.len()).map(|s| Item::Song(s.into(), sel.at)),
                Page::Folder { detail, sel, .. } => detail.ready().and_then(|d| {
                    if sel.at < d.folders.len() {
                        Some(Item::Folder(d.folders[sel.at].clone()))
                    } else {
                        let i = sel.at - d.folders.len();
                        (i < d.songs.len()).then(|| Item::Song(d.songs.as_slice().into(), i))
                    }
                }),
                Page::Artist { sel, .. } | Page::DownloadedArtist { sel, .. } if p.songs().is_some() => p.songs().filter(|s| sel.at < s.len()).map(|s| Item::Song(s.into(), sel.at)),
                Page::DownloadedArtist { detail, sel, .. } => match artist_lines(detail.ready()?, None).get(sel.at)? {
                    ArtistLine::Album(i) => detail.ready()?.albums.get(*i).cloned().map(Item::DownloadedAlbum),
                    _ => None,
                },
                Page::Artist { detail, about, sel, .. } => match artist_lines(detail.ready()?, about.as_deref()).get(sel.at)? {
                    ArtistLine::Album(i) => detail.ready()?.albums.get(*i).cloned().map(Item::Album),
                    ArtistLine::SimilarArtist(i) => about.as_ref()?.similar.get(*i).cloned().map(Item::Artist),
                    ArtistLine::Shelf(_) | ArtistLine::Similar => None,
                },
                Page::Row { items, sel, .. } => items.get(sel.at).cloned(),
                Page::Import { .. } => None,
            };
        }
        let l = &self.library;
        match self.view {
            View::Home => self.home.item(),
            // An artist's shelf stands for the artist, as its line opens their page.
            View::Albums | View::Artists | View::Songs => l.lists.item(self.view, self.library_line()?),
            View::All | View::Playlists | View::Genres | View::Folders | View::Radio => match self.library_line()? {
                LibLine::Entry(i) => match self.view {
                    View::All => l.all.ready()?.iter().flat_map(|s| &s.items).nth(i).cloned(),
                    View::Genres => l.genres.ready()?.get(i).cloned().map(Item::Genre),
                    View::Folders => l.folders.ready()?.get(i).cloned().map(Item::Folder),
                        View::Radio => l.stations.ready()?.get(i).map(|s| Item::Song([s.song()].into(), 0)),
                        _ => l.playlists.ready()?.get(i).cloned().map(Item::Playlist),
                },
                LibLine::Place(_) | LibLine::Gap | LibLine::Section(_) | LibLine::PlaylistSection(_) | LibLine::Shelf(_) => None,
            },
            View::Favorites => {
                let kept: Arc<[Song]> = self.favorite_places().into_iter().filter_map(|i| l.favorites.ready()?.get(i).cloned()).collect();
                (l.favorites_sel.at < kept.len()).then_some(Item::Song(kept, l.favorites_sel.at))
            }
            View::History => l.history.ready().filter(|h| l.history_sel.at < h.len()).map(|h| Item::Song(h.iter().map(|e| e.song.clone()).collect(), l.history_sel.at)),
            View::Search => match self.search.rows().get(self.search.sel.at)? {
                row if self.search.dimmed(row) => None,
                // Search songs play alone: the list is no page's queue and may hold provider songs.
                SearchRow::Song(s) => Some(Item::Song([(*s).clone()].into(), 0)),
                SearchRow::Album(a) => Some(Item::Album((*a).clone())),
                SearchRow::Artist(a) => Some(Item::Artist((*a).clone())),
                SearchRow::Playlist(p) => Some(Item::Playlist((*p).clone())),
                SearchRow::Genre(g) => Some(Item::Genre((*g).clone())),
                SearchRow::Title(..) | SearchRow::Group(..) | SearchRow::Recent(_) | SearchRow::AllGenres | SearchRow::Decade(_) | SearchRow::LoadingMore => None,
            },
            View::Downloads => {
                let rows = self.downloads.ready()?.rows();
                match rows.get(self.downloads_sel.at)? {
                    DownloadRow::Album(a) => Some(Item::DownloadedAlbum((*a).clone())),
                    DownloadRow::Artist(a) => Some(Item::DownloadedArtist((*a).clone())),
                    DownloadRow::Playlist(p) => Some(Item::DownloadedPlaylist((*p).clone())),
                    DownloadRow::Song(songs, i, _) | DownloadRow::Queued(songs, i) => Some(Item::Song((*songs).into(), *i)),
                    DownloadRow::Header(_) | DownloadRow::More(_) | DownloadRow::RetryAll => None,
                }
            }
            _ => None,
        }
    }

    fn act_on_selected(&mut self, a: Action) {
        match self.focus {
            Focus::Panel if a == Action::Open => {
                let i = match self.panel {
                    Panel::Queue => self.queue_selected_index().filter(|_| !self.guest()),
                    Panel::Devices => return self.device_open(),
                    _ => None,
                };
                if let Some(i) = i {
                    self.cmds.push(Cmd::Jump(i));
                }
                return;
            }
            Focus::Main if self.page().is_none() && self.view == View::Settings => {
                if a == Action::Open {
                    self.settings_open();
                }
                return;
            }
            Focus::Main if self.page().is_none() && self.view == View::Equalizer => {
                if a == Action::Open {
                    self.eq_open();
                }
                return;
            }
            Focus::Main if self.page().is_none() && self.view == View::Support => {
                if a == Action::Open {
                    match self.support.open(&self.prefs.support) {
                        Some(crate::settings_view::Opened::Cmds(c)) => self.cmds.extend(c),
                        Some(crate::settings_view::Opened::Overlay(o)) => self.overlay = Some(o),
                        _ => {}
                    }
                }
                return;
            }
            _ => {}
        }
        if let (Action::Open, Some(Page::Import { sel, .. })) = (a, self.page().filter(|_| self.focus == Focus::Main)) {
            let row = sel.at;
            return self.stand_ins_open(row);
        }
        if matches!(a, Action::PlayAll | Action::ShuffleAll) {
            return self.play_all(a == Action::ShuffleAll);
        }
        match (a, self.home_line()) {
            (Action::Open, Some(HomeLine::Offline)) => self.cmds.push(Cmd::Setting("offlineMode".into(), "false".into())),
            (Action::Open, Some(HomeLine::Filters)) => {
                let filters = self.home.filters.clone();
                let at = filters.iter().position(|f| Some(f) == self.home.selected.as_ref()).map_or(0, |i| i + 1);
                let options = std::iter::once(tr("All").to_string()).chain(filters.iter().map(|f| f.label.clone()))
                    .enumerate().map(|(i, label)| (label, i.to_string())).collect();
                self.overlay = Some(Overlay::Picker { title: crate::text::listen_now().into(), options, sel: Sel { at, ..Default::default() }, target: Target::HomeFilter(filters) });
                return;
            }
            (Action::Open, Some(HomeLine::Shelf(at))) => return self.open_shelf(at),
            (Action::Open, Some(HomeLine::Offer)) => return self.take_offer(true),
            _ => {}
        }
        match (a, self.library_line().filter(|_| self.focus == Focus::Main && self.page().is_none())) {
            (Action::Open, Some(LibLine::Place(place))) => return self.open_place(place),
            (Action::Open, Some(LibLine::Section(k))) => {
                // In the section's own order, as it was left.
                if let Some(view) = self.all_section(k).and_then(section_view) {
                    return self.go(view);
                }
                return self.dirty = false;
            }
            _ => {}
        }
        if a == Action::Open && self.search_browsed() {
            return;
        }
        if a == Action::Open && self.focus == Focus::Main && self.view == View::Downloads && self.pages.is_empty() {
            let retry = self.downloads.ready().is_some_and(|d| matches!(d.rows().get(self.downloads_sel.at), Some(DownloadRow::RetryAll)));
            if retry {
                return self.cmds.push(Cmd::DownloadRetryFailed);
            }
        }
        let Some(item) = self.selected() else { return };
        if a == Action::Open {
            self.search_result_used();
        }
        match (a, item) {
            (Action::Open, Item::Song(songs, i)) => self.tap(&songs, i),
            (Action::Open, item @ Item::Album(_)) => self.open_known(item),
            (Action::Open, Item::DownloadedAlbum(a)) => self.open_page(Page::DownloadedAlbum { id: a.id, source: a.source, detail: Load::Loading, sel: Sel::default() }),
            (Action::Open, Item::DownloadedArtist(a)) => self.open_page(Page::DownloadedArtist { id: a.id, name: a.name, source: a.source, detail: Load::Loading, sel: Sel::default() }),
            (Action::Open, Item::DownloadedPlaylist(p)) => self.open_page(Page::DownloadedPlaylist { id: p.id, source: p.source, mixed: p.mixed, detail: Load::Loading, sel: Sel::default() }),
            (Action::Open, item @ (Item::Artist(_) | Item::Playlist(_))) => self.open_known(item),
            (Action::Open, Item::Mix(m)) => self.open_page(Page::Mix { id: m.id, detail: Load::Loading, sel: Sel::default() }),
            (Action::Open, Item::Genre(g)) => self.open_page(Page::genre(g.name, &self.prefs.list_prefs)),
            (Action::Open, Item::Folder(f)) => self.open_page(Page::Folder { id: f.id, source: f.source, detail: Load::Loading, sel: Sel::default() }),
            (Action::Open, Item::Decade(d)) => self.open_page(Page::decade(d.start, &self.prefs.list_prefs)),
            (Action::Enqueue | Action::PlayNext, item) => {
                let next = a == Action::PlayNext;
                match item {
                    Item::Song(songs, i) => self.cmds.push(Cmd::Enqueue(vec![songs[i].clone()], next)),
                    Item::Album(al) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Album(al.id, al.source), next)),
                    Item::DownloadedAlbum(a) => self.cmds.push(Cmd::EnqueueFetch(Fetch::DownloadedAlbum(a.id, a.source), next)),
                    Item::DownloadedArtist(a) => self.cmds.push(Cmd::EnqueueFetch(Fetch::DownloadedArtist { id: a.id, name: a.name, source: a.source }, next)),
                    Item::DownloadedPlaylist(p) => self.cmds.push(Cmd::EnqueueFetch(Fetch::DownloadedPlaylist { id: p.id, source: p.source, mixed: p.mixed }, next)),
                    Item::Artist(ar) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Artist(ar.id, ar.source), next)),
                    Item::Playlist(p) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Playlist(p.id.clone(), nori_core::sources::playlist_at(&p)), next)),
                    Item::Mix(m) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Mix(m.id), next)),
                    Item::Genre(g) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Genre(g.name), next)),
                    Item::Folder(f) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Folder(f.id, f.source), next)),
                    Item::Decade(d) => self.cmds.push(Cmd::EnqueueFetch(Fetch::Decade(d.start), next)),
                }
            }
            // Seals are where songs carry them, downloads the account's.
            (Action::Star, _) if !self.rules.stars => self.dirty = false,
            (Action::Download, _) if !self.rules.downloads => self.dirty = false,
            // A radio station is no song to keep, nor is one of a public link.
            (Action::Star | Action::Download, Item::Song(ref songs, i)) if !nori_core::song_starrable(&songs[i].id) => self.dirty = false,
            (Action::Download, item) => match item {
                Item::Song(songs, i) => self.cmds.push(Cmd::Download(vec![songs[i].clone()])),
                Item::Album(al) => self.cmds.push(Cmd::DownloadFetch(Fetch::Album(al.id, al.source))),
                Item::DownloadedAlbum(_) | Item::DownloadedArtist(_) | Item::DownloadedPlaylist(_) => {},
                Item::Artist(ar) => self.cmds.push(Cmd::DownloadFetch(Fetch::Artist(ar.id, ar.source))),
                Item::Playlist(p) => self.cmds.push(Cmd::DownloadFetch(Fetch::Playlist(p.id.clone(), nori_core::sources::playlist_at(&p)))),
                Item::Mix(m) => self.cmds.push(Cmd::DownloadFetch(Fetch::Mix(m.id))),
                Item::Genre(g) => self.cmds.push(Cmd::DownloadFetch(Fetch::Genre(g.name))),
                Item::Folder(f) => self.cmds.push(Cmd::DownloadFetch(Fetch::Folder(f.id, f.source))),
                Item::Decade(d) => self.cmds.push(Cmd::DownloadFetch(Fetch::Decade(d.start))),
            },
            (Action::Star, item) => {
                let (kind, id, listed) = match item {
                    Item::Song(songs, i) => (Starrable::Song, nori_core::Keyed::key(&songs[i]), songs[i].starred),
                    Item::Album(al) => (Starrable::Album, nori_core::Keyed::key(&al), al.starred),
                    Item::DownloadedAlbum(a) => (Starrable::Album, nori_core::Keyed::key(&a), a.starred),
                    Item::Artist(ar) | Item::DownloadedArtist(ar) => (Starrable::Artist, nori_core::Keyed::key(&ar), ar.starred),
                    // Someone else's playlist its source can save to the account's library.
                    Item::Playlist(p) => match p.starred {
                        Some(listed) => (Starrable::Playlist, nori_core::Keyed::key(&p), listed),
                        None => return,
                    },
                    Item::DownloadedPlaylist(_) | Item::Mix(_) | Item::Genre(_) | Item::Decade(_) | Item::Folder(_) => return,
                };
                self.star(kind, id, listed);
            }
            _ => self.dirty = false,
        }
    }

    pub(crate) fn preview_playlist(&mut self, press: &nori_core::sources::PlaylistWrite) {
        for page in &mut self.pages {
            if let Page::Playlist { detail: Load::Ready(d), places, order, sel, filter, .. } = page {
                if press.preview_detail(d) {
                    *places = nori_core::browse::playlist_songs_in_order(&d.songs, *order).places;
                    sel.at = sel.at.min(filter.songs_in(&d.songs, places).len().saturating_sub(1));
                }
            }
        }
        if let Load::Ready(lists) = &mut self.library.playlists {
            let mine = self.library.playlists_shared_at;
            let old = lists.len();
            if press.preview_list(lists) {
                // Only an owned playlist may be deleted.
                self.library.playlists_shared_at = mine.saturating_sub(old - lists.len());
                self.onto_entries(View::Playlists);
            }
        }
        self.dirty = true;
    }

    /// Change the order of the playlist page shown, as the Library's lists change theirs: Sort steps to the
    /// next order it offers, Reverse sort turns the one shown around. The row selected stays selected, and
    /// the order is kept for that playlist.
    fn sort_playlist(&mut self, action: Action) {
        use nori_core::browse::{playlist_song_order_kept, playlist_song_order_picked, playlist_songs_in_order};
        let Some(Page::Playlist { detail: Load::Ready(d), order, places, filter, sel, .. }) = self.pages.last_mut() else { return self.dirty = false };
        let sorts = playlist_songs_in_order(&d.songs, *order).sorts;
        // A song or two in their own order offer no order to change to.
        let Some(&first) = sorts.first() else { return self.dirty = false };
        let picked = match action {
            Action::ReverseSort => order.sort,
            _ => sorts.iter().position(|&s| s == order.sort).map_or(first, |i| sorts[(i + 1) % sorts.len()]),
        };
        let selected = filter.songs_in(&d.songs, places).get(sel.at).copied();
        *order = playlist_song_order_picked(*order, picked);
        *places = playlist_songs_in_order(&d.songs, *order).places;
        sel.at = selected.and_then(|own| filter.songs_in(&d.songs, places).iter().position(|&i| i == own)).unwrap_or(0);
        self.cmds.push(Cmd::Keep(playlist_song_order_kept(d.playlist.clone(), *order)));
    }

    /// Change the open section's order, or that of the Library's list a genre's or a decade's page shows (the
    /// Library's, one for both), and keep it for next time.
    fn sort_list(&mut self, action: Action) {
        if self.full {
            return self.dirty = false;
        }
        if matches!(self.page(), Some(Page::Playlist { .. })) {
            return self.sort_playlist(action);
        }
        let view = match self.page() {
            None => self.view,
            Some(p) => match p.scoped() {
                Some((_, view)) => view,
                None => return self.dirty = false,
            },
        };
        let l = &mut self.library;
        match view {
            View::All => {
                use nori_core::browse::{library_sort_direction, library_sort_kept, library_sorts, sort_picked, sort_reversed_kept, SortDirection, SortPick};
                let all = library_sorts();
                let Some(at) = all.iter().position(|&s| s == l.library_sort) else { return };
                let picked = if action == Action::ReverseSort { at } else { (at + 1) % all.len() };
                let now = SortPick { order: at as u32, reversed: l.library_reversed };
                let next = sort_picked(now, picked as u32, library_sort_direction(all[picked]) != SortDirection::Shuffled);
                if next == now {
                    return self.dirty = false;
                }
                if next.order != now.order {
                    l.library_sort = all[picked];
                    self.cmds.push(Cmd::Keep(library_sort_kept(l.library_sort)));
                }
                if next.reversed != now.reversed {
                    l.library_reversed = next.reversed;
                    self.cmds.push(Cmd::Keep(sort_reversed_kept(SortedList::Library, next.reversed)));
                }
            }
            View::Albums => {
                let all = nori_core::browse::album_sorts();
                let Some(at) = all.iter().position(|&s| s == l.album_order.sort) else { return };
                let picked = if action == Action::ReverseSort { at } else { (at + 1) % all.len() };
                let next = l.album_order.picked(all[picked], self.rules.indexed);
                if next == l.album_order {
                    return self.dirty = false;
                }
                let [sort, direction] = next.kept();
                if next.sort != l.album_order.sort {
                    self.cmds.push(Cmd::Keep(sort));
                }
                if next.reversed != l.album_order.reversed {
                    self.cmds.push(Cmd::Keep(direction));
                }
                l.album_order = next;
            }
            _ if action == Action::ReverseSort => return self.dirty = false,
            View::Songs => {
                let all = nori_core::browse::song_sorts();
                let at = all.iter().position(|s| s.name == l.song_sort).map_or(0, |i| (i + 1) % all.len());
                l.song_sort = all[at].name.clone();
                self.cmds.push(Cmd::Keep(nori_core::browse::song_sort_kept(l.song_sort.clone())));
            }
            View::Artists => {
                let all = nori_core::browse::artist_sorts();
                let at = all.iter().position(|&s| s == l.artist_sort).map_or(0, |i| (i + 1) % all.len());
                l.artist_sort = all[at];
                self.cmds.push(Cmd::Keep(nori_core::browse::artist_sort_kept(l.artist_sort)));
            }
            View::Playlists => {
                let all = nori_core::browse::playlist_sorts();
                let at = all.iter().position(|&s| s == l.playlist_sort).map_or(0, |i| (i + 1) % all.len());
                l.playlist_sort = all[at];
                self.cmds.push(Cmd::Keep(nori_core::browse::playlist_sort_kept(l.playlist_sort)));
            }
            _ => return self.dirty = false,
        }
        if self.pages.is_empty() {
            self.reload_list();
        } else {
            self.order_changed(view);
        }
    }

    /// Every list `view` read (the Library's, and those of genres' and decades' pages) read again from its top,
    /// in the order now the Library's.
    fn order_changed(&mut self, view: View) {
        let orders = self.library.orders();
        let scoped = self.pages.iter_mut().filter_map(|p| match p {
            Page::Genre { scoped, .. } | Page::Decade { scoped, .. } => Some(&mut scoped.lists),
            _ => None,
        });
        for lists in std::iter::once(&mut self.library.lists).chain(scoped) {
            if lists.read(view) {
                lists.reload(view);
                self.cmds.extend(lists.reads(view, &orders).into_iter().map(Cmd::Load));
            }
        }
    }

    /// The list in front with Favorites and a Filter: the Library's Albums or Songs, or that a genre's or a
    /// decade's page shows of them.
    fn filter_of(&self) -> Option<FilterOf> {
        if self.full {
            return None;
        }
        let (view, page) = match self.page() {
            Some(p) => (p.scoped()?.1, true),
            None => (self.view, false),
        };
        match view {
            View::Albums | View::Songs => Some(FilterOf { albums: view == View::Albums, page }),
            _ => None,
        }
    }

    /// The lists `of` is one of: the Library's, or those of the page in front.
    fn lists_of(&self, of: FilterOf) -> Option<&Lists> {
        if !of.page {
            return Some(&self.library.lists);
        }
        self.page()?.scoped().map(|(s, _)| &s.lists)
    }

    fn lists_of_mut(&mut self, of: FilterOf) -> Option<&mut Lists> {
        if !of.page {
            return Some(&mut self.library.lists);
        }
        self.pages.last_mut()?.scoped_mut().map(|(s, _)| &mut s.lists)
    }

    /// What list `of` offers to filter by (None while the index's are unread), its filter and whether it
    /// lists only the favorites. A genre's or a decade's page offers what its own items carry.
    fn filter_state(&self, of: FilterOf) -> Option<(Option<LibraryFacets>, &LibraryFilter, bool)> {
        let l = self.lists_of(of)?;
        Some(if of.albums { (l.albums_facets.clone(), &l.albums_filter, l.albums_favorites) } else { (l.songs_facets.clone(), &l.songs_filter, l.songs_favorites) })
    }

    /// List `of`'s filter and whether it lists only the favorites, to change.
    fn filter_state_mut(&mut self, of: FilterOf) -> Option<(&mut LibraryFilter, &mut bool)> {
        let l = self.lists_of_mut(of)?;
        Some(if of.albums { (&mut l.albums_filter, &mut l.albums_favorites) } else { (&mut l.songs_filter, &mut l.songs_favorites) })
    }

    /// List `of` from its top, as its filter now has it.
    fn filtered(&mut self, of: FilterOf) {
        if !of.page {
            return self.reload_list();
        }
        let orders = self.library.orders();
        let view = if of.albums { View::Albums } else { View::Songs };
        if let Some(lists) = self.lists_of_mut(of) {
            lists.reload(view);
            let reads = lists.reads(view, &orders);
            self.cmds.extend(reads.into_iter().map(Cmd::Load));
        }
    }

    /// The open list (albums or songs, a genre's or a decade's view) listing only the favorites, or
    /// everything again, in the same order.
    fn favorites_toggle(&mut self) {
        let Some(of) = self.filter_of().filter(|_| self.rules.stars) else { return self.dirty = false };
        if let Some((_, favorites)) = self.filter_state_mut(of) {
            *favorites = !*favorites;
        }
        self.filtered(of);
    }

    /// Opens the filter picker for the open list (the library's Albums or Songs, a genre's or a decade's
    /// view): its favorites, then its metadata.
    fn open_filter(&mut self) {
        let r = &self.rules;
        let Some(of) = self.filter_of() else { return self.dirty = false };
        if !(r.indexed || r.stars) {
            return self.dirty = false;
        }
        let albums = of.albums;
        let Some((facets, filter, favorites)) = self.filter_state(of) else { return self.dirty = false };
        if self.rules.indexed && facets.is_none() {
            let lists = self.lists_of(of).expect("the list filtered");
            self.cmds.extend(lists.facets_req(if albums { View::Albums } else { View::Songs }).map(Cmd::Load));
            return;
        }
        let facets = facets.unwrap_or_default();
        if !self.rules.stars && facets.is_empty() && filter.is_empty() {
            self.say(crate::text::no_metadata_filters(), false);
            return;
        }
        let mut options = Vec::new();
        let row = |name: &str, current: Option<String>| format!("{name} · {}", current.unwrap_or_else(|| crate::text::any().into()));
        if self.rules.stars {
            let on = if favorites { crate::text::on() } else { crate::text::off() };
            options.push((format!("{} · {on}", crate::text::favorites_only()), "favorites".into()));
        }
        if !facets.genres.is_empty() || filter.genre.is_some() {
            options.push((row(tr("Genre"), filter.genre.clone()), "genre".into()));
        }
        if !facets.years.is_empty() || filter.year_from > 0 {
            let cur = (filter.year_from > 0).then(|| filter.year_from.to_string());
            options.push((row(tr("Year"), cur), "year".into()));
        }
        if !facets.groupings.is_empty() || filter.grouping.is_some() {
            options.push((row(tr("Grouping"), filter.grouping.clone()), "grouping".into()));
        }
        if !facets.moods.is_empty() || filter.mood.is_some() {
            options.push((row(tr("Mood"), filter.mood.clone()), "mood".into()));
        }
        if albums && (!facets.release_types.is_empty() || filter.release_type.is_some()) {
            options.push((row(tr("Release type"), filter.release_type.clone()), "release_type".into()));
        }
        if albums && (facets.has_compilations || filter.compilation.is_some()) {
            let cur = filter.compilation.map(|c| if c { crate::text::compilations() } else { crate::text::not_compilations() }.into());
            options.push((row(tr("Compilation"), cur), "compilation".into()));
        }
        if !filter.is_empty() || favorites {
            options.push((crate::text::clear_filters().into(), "clear".into()));
        }
        let title = if albums { crate::text::filter_albums() } else { crate::text::filter_songs() };
        self.overlay = Some(Overlay::Picker { title: title.into(), options, sel: Sel::default(), target: Target::FilterMenu { of } });
    }

    fn filter_menu_picked(&mut self, of: FilterOf, value: &str) -> Option<Overlay> {
        if value == "clear" {
            if let Some((filter, favorites)) = self.filter_state_mut(of) {
                (*filter, *favorites) = (LibraryFilter::default(), false);
            }
            self.filtered(of);
            return None;
        }
        if value == "favorites" {
            self.favorites_toggle();
            return None;
        }
        let (field, title) = match value {
            "genre" => (FilterField::Genre, tr("Genre")),
            "year" => (FilterField::Year, tr("Year")),
            "grouping" => (FilterField::Grouping, tr("Grouping")),
            "mood" => (FilterField::Mood, tr("Mood")),
            "release_type" => (FilterField::ReleaseType, tr("Release type")),
            "compilation" => (FilterField::Compilation, tr("Compilation")),
            _ => return None,
        };
        let (facets, filter, _) = self.filter_state(of)?;
        let facets = facets?;
        let mut options = vec![(crate::text::any().to_string(), String::new())];
        let current = match field {
            FilterField::Genre => {
                options.extend(facets.genres.iter().cloned().map(|v| (v.clone(), v)));
                filter.genre.clone().unwrap_or_default()
            }
            FilterField::Year => {
                options.extend(facets.years.iter().map(|y| { let s = y.to_string(); (s.clone(), s) }));
                if filter.year_from > 0 { filter.year_from.to_string() } else { String::new() }
            }
            FilterField::Grouping => {
                options.extend(facets.groupings.iter().cloned().map(|v| (v.clone(), v)));
                filter.grouping.clone().unwrap_or_default()
            }
            FilterField::Mood => {
                options.extend(facets.moods.iter().cloned().map(|v| (v.clone(), v)));
                filter.mood.clone().unwrap_or_default()
            }
            FilterField::ReleaseType => {
                options.extend(facets.release_types.iter().cloned().map(|v| (v.clone(), v)));
                filter.release_type.clone().unwrap_or_default()
            }
            FilterField::Compilation => {
                options.push((crate::text::compilations().into(), "1".into()));
                options.push((crate::text::not_compilations().into(), "0".into()));
                match filter.compilation {
                    Some(true) => "1".into(),
                    Some(false) => "0".into(),
                    None => String::new(),
                }
            }
        };
        let at = options.iter().position(|(_, v)| *v == current).unwrap_or(0);
        Some(Overlay::Picker {
            title: title.into(),
            options,
            sel: Sel { at, ..Sel::default() },
            target: Target::FilterValue { of, field, query: String::new(), searching: false },
        })
    }

    fn filter_value_picked(&mut self, of: FilterOf, field: FilterField, value: &str) {
        let Some((filter, _)) = self.filter_state_mut(of) else { return };
        let opt = (!value.is_empty()).then(|| value.to_string());
        match field {
            FilterField::Genre => filter.genre = opt,
            FilterField::Year => {
                let y = value.parse::<u32>().unwrap_or(0);
                (filter.year_from, filter.year_to) = (y, y);
            }
            FilterField::Grouping => filter.grouping = opt,
            FilterField::Mood => filter.mood = opt,
            FilterField::ReleaseType => filter.release_type = opt,
            FilterField::Compilation => filter.compilation = match value {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
        }
        self.filtered(of);
    }

    /// Read the open section from the top with its current order and filter.
    pub(crate) fn reload_list(&mut self) {
        let l = &mut self.library;
        match self.view {
            View::Albums | View::Songs | View::Artists => l.lists.reload(self.view),
            View::Playlists => {
                l.playlists.replace_list();
                l.playlists_sel = Sel::default();
            }
            View::All => {
                l.all.replace_list();
                l.all_sel = Sel::default();
            }
            _ => return,
        }
        self.read_rows(self.view);
    }

    /// Plays the queue offered where it was left (`take`), or turns it down; either way it is not offered
    /// again (`queue_offer_done`).
    fn take_offer(&mut self, take: bool) {
        if let Some(offer) = self.home.offer.close() {
            self.cmds.push(if take { Cmd::TakeOffer(offer) } else { Cmd::DismissOffer(offer) });
            self.home.settle(true);
        }
    }

    /// Home's line selected, while Home has the keys.
    fn home_line(&self) -> Option<HomeLine> {
        (self.focus == Focus::Main && self.page().is_none() && self.view == View::Home).then(|| self.home.line()).flatten()
    }

    /// All of Home's shelf `i`, as a page.
    fn open_shelf(&mut self, at: ShelfAt) {
        let Some((title, items)) = self.home.shelf(at) else { return };
        let row = match at {
            ShelfAt::Row(i) => self.home.rows().get(i).and_then(|r| r.as_ref()).and_then(|s| s.row),
            ShelfAt::ForYou => None,
        };
        let mut pages = Paged::new(0);
        // A library row's first page is asked as it opens; a shelf from elsewhere has no pages.
        if row.is_some() {
            pages.ask();
        } else {
            pages.end();
        }
        self.open_page(Page::Row { title, items, row, pages, sel: Sel::default() });
    }

    /// Shows genres' and decades' pages as `view` from now on: this one and those under it, and the next
    /// one opened (kept as the settings keep a list's order). Its Find starts empty; its list is read the
    /// first time it shows, and kept as it was left after.
    fn songs_view_pick(&mut self, view: SongsView) {
        if self.page().and_then(Page::songs_view) == Some(view) || self.page().is_none_or(|p| !p.songs_views().contains(&view)) {
            return self.dirty = false;
        }
        for p in &mut self.pages {
            if let Page::Genre { scoped, .. } | Page::Decade { scoped, .. } = p {
                scoped.view = view;
            }
        }
        if let Some(Page::Genre { scoped, .. } | Page::Decade { scoped, .. }) = self.page_mut() {
            scoped.find = Filter::default();
        }
        self.read_scoped(self.pages.len() - 1, false);
        self.cmds.push(Cmd::Keep(nori_core::browse::songs_view_kept(view)));
    }

    /// Reads the Library's list that page `at` (a genre's or a decade's) shows, locked to it, and what its
    /// Filter offers: where it is not read yet, or `again` (the page read again), in place. The Library's
    /// order of it is the saved one where the Library has not read it yet.
    fn read_scoped(&mut self, at: usize, again: bool) {
        let Some((scoped, view)) = self.pages.get(at).and_then(Page::scoped) else { return };
        if scoped.lists.read(view) && !again {
            return;
        }
        if !scoped.lists.read(view) && !self.library.lists.read(view) {
            self.order_saved(view);
        }
        let orders = self.library.orders();
        let Some((scoped, view)) = self.pages[at].scoped_mut() else { return };
        let lists = &mut scoped.lists;
        if again {
            (lists.albums_facets, lists.songs_facets) = (None, None);
            // The others when next shown.
            for other in [View::Albums, View::Artists, View::Songs].into_iter().filter(|v| *v != view) {
                lists.forget(other);
            }
        }
        lists.loading(view);
        let mut reads = lists.reads(view, &orders);
        reads.extend(lists.facets_req(view));
        self.cmds.extend(reads.into_iter().map(Cmd::Load));
    }

    /// A song picked from a list, per the `tap_action` setting (not offered here; default PlayList).
    fn tap(&mut self, songs: &[Song], i: usize) {
        match self.effective.tap_action {
            // A station is tuned to, whatever a tap does to songs.
            _ if nori_core::is_radio(&songs[i].id) => self.cmds.push(Cmd::Play { songs: vec![songs[i].clone()], start: 0, shuffle: false, from: None }),
            TapAction::PlayOne => self.cmds.push(Cmd::Play { songs: vec![songs[i].clone()], start: 0, shuffle: false, from: None }),
            TapAction::Queue => self.cmds.push(Cmd::Enqueue(vec![songs[i].clone()], false)),
            TapAction::PlayNext => self.cmds.push(Cmd::Enqueue(vec![songs[i].clone()], true)),
            TapAction::PlayList => {
                let from = self.origin_here();
                self.cmds.push(Cmd::Play { songs: songs.to_vec(), start: i, shuffle: false, from })
            }
        }
    }

    /// The page the focused song list belongs to, as a queue origin.
    fn origin_here(&self) -> Option<PageOrigin> {
        if self.focus != Focus::Main {
            return None;
        }
        if let Some(page) = self.page() {
            return Some(match page {
                Page::Album { id, source, .. } => PageOrigin::of(OriginKind::Album, id.as_str(), source.clone()),
                Page::DownloadedAlbum { id, source, .. } | Page::DownloadedArtist { id, source, .. } | Page::DownloadedPlaylist { id, source, .. } => PageOrigin::of(OriginKind::Downloads, id.as_str(), source.clone()),
                Page::Artist { id, source, .. } => PageOrigin::of(OriginKind::Artist, id.as_str(), source.clone()),
                Page::Playlist { id, at, .. } => Fetch::Playlist(id.clone(), at.clone()).origin(),
                Page::Mix { id, .. } => PageOrigin::new(OriginKind::Mix, id.as_str()),
                Page::Genre { name, .. } => PageOrigin::new(OriginKind::Genre, name.as_str()),
                Page::Decade { .. } => PageOrigin::new(OriginKind::Songs, ""),
                Page::Folder { id, source, .. } => PageOrigin::of(OriginKind::Folder, id.as_str(), source.clone()),
                Page::Row { .. } | Page::Import { .. } => return None,
            });
        }
        match self.view {
            View::Songs => Some(PageOrigin::new(OriginKind::Songs, "")),
            View::Search => Some(PageOrigin::new(OriginKind::Search, self.search.text.as_str())),
            View::Downloads => Some(PageOrigin::new(OriginKind::Downloads, "")),
            _ => None,
        }
    }

    /// Opens the line of an empty search's browse that is no item: a recent search searched again, every
    /// genre, a decade's songs. False on any other line.
    fn search_browsed(&mut self) -> bool {
        enum Browsed {
            Again(String),
            Genres,
            Decade(u32),
        }
        if self.focus != Focus::Main || self.page().is_some() || self.view != View::Search {
            return false;
        }
        let browsed = match self.search.rows().get(self.search.sel.at) {
            Some(SearchRow::Recent(q)) => Browsed::Again(q.to_string()),
            Some(SearchRow::AllGenres) => Browsed::Genres,
            Some(SearchRow::Decade(d)) => Browsed::Decade(d.start),
            _ => return false,
        };
        match browsed {
            Browsed::Again(q) => {
                self.search.text = q;
                self.typed();
            }
            Browsed::Genres => self.go(View::Genres),
            Browsed::Decade(start) => self.open_page(Page::decade(start, &self.prefs.list_prefs)),
        }
        true
    }

    /// The item selected was acted on: on the search's results, its query becomes a recent search.
    fn search_result_used(&mut self) {
        if self.focus == Focus::Main && self.page().is_none() && self.view == View::Search {
            self.cmds.push(Cmd::SearchUsed);
        }
    }

    /// Plays the page, or shuffled.
    pub(crate) fn play_page(&mut self, shuffle: bool) {
        self.focus = Focus::Main;
        self.play_all(shuffle);
    }

    /// Flips a song's seal.
    pub(crate) fn star_song(&mut self, s: Song) {
        self.star(Starrable::Song, nori_core::Keyed::key(&s), s.starred);
    }

    fn play_all(&mut self, shuffle: bool) {
        if self.focus == Focus::Main && self.page().is_some() {
            match self.page() {
                Some(Page::Artist { id, source, .. }) => self.cmds.push(Cmd::PlayFetch(Fetch::Artist(id.clone(), source.clone()), shuffle)),
                Some(Page::DownloadedArtist { id, name, source, .. }) => self.cmds.push(Cmd::PlayFetch(Fetch::DownloadedArtist { id: id.clone(), name: name.clone(), source: source.clone() }, shuffle)),
                Some(Page::Import { .. }) if !shuffle => self.import_create(),
                Some(Page::Import { .. }) => self.dirty = false,
                Some(p) => {
                    if let Some(songs) = p.playlist_shown().or_else(|| p.songs().map(<[Song]>::to_vec)) {
                        let from = self.origin_here();
                        self.cmds.push(Cmd::Play { songs, start: 0, shuffle, from });
                    }
                }
                None => {}
            }
            return;
        }
        let item = self.selected();
        if item.is_some() {
            self.search_result_used();
        }
        match item {
            Some(Item::Album(a)) => self.cmds.push(Cmd::PlayFetch(Fetch::Album(a.id, a.source), shuffle)),
            Some(Item::DownloadedAlbum(a)) => self.cmds.push(Cmd::PlayFetch(Fetch::DownloadedAlbum(a.id, a.source), shuffle)),
            Some(Item::DownloadedArtist(a)) => self.cmds.push(Cmd::PlayFetch(Fetch::DownloadedArtist { id: a.id, name: a.name, source: a.source }, shuffle)),
            Some(Item::DownloadedPlaylist(p)) => self.cmds.push(Cmd::PlayFetch(Fetch::DownloadedPlaylist { id: p.id, source: p.source, mixed: p.mixed }, shuffle)),
            Some(Item::Artist(a)) => self.cmds.push(Cmd::PlayFetch(Fetch::Artist(a.id, a.source), shuffle)),
            Some(Item::Playlist(p)) => self.cmds.push(Cmd::PlayFetch(Fetch::Playlist(p.id.clone(), nori_core::sources::playlist_at(&p)), shuffle)),
            Some(Item::Mix(m)) => self.cmds.push(Cmd::PlayFetch(Fetch::Mix(m.id), shuffle)),
            Some(Item::Genre(g)) => self.cmds.push(Cmd::PlayFetch(Fetch::Genre(g.name), shuffle)),
            Some(Item::Folder(f)) => self.cmds.push(Cmd::PlayFetch(Fetch::Folder(f.id, f.source), shuffle)),
            Some(Item::Decade(d)) => self.cmds.push(Cmd::PlayFetch(Fetch::Decade(d.start), shuffle)),
            Some(Item::Song(songs, _)) => {
                let from = self.origin_here();
                self.cmds.push(Cmd::Play { songs: songs.to_vec(), start: 0, shuffle, from })
            }
            None => {}
        }
    }

    /// Flips an item's heart (`listed`: its record's flag): the core marks it at once and says so
    /// ([`Msg::Starred`]); a song in the queue of another device playing shows here at once.
    fn star(&mut self, kind: Starrable, key: nori_core::ItemKey, listed: bool) {
        if !nori_core::song_starrable(&key.id) {
            return;
        }
        let on = !self.starred(kind, &key, listed);
        // A like is stamped on the playing song's seal.
        if on && kind == Starrable::Song && self.song.as_ref().is_some_and(|s| nori_core::Keyed::is(s, &key)) {
            self.pressed(Button::StarSong);
        }
        if let Some(heart) = self.devices.hearts.get_mut(&key).filter(|_| kind == Starrable::Song) {
            *heart = on;
        }
        self.cmds.push(Cmd::Star(kind, key, on));
    }

    /// Whether item `key` shows starred (`listed`: its record's flag): a song in the queue of another
    /// device playing as that device shows it, else as the core has it.
    pub fn starred(&self, kind: Starrable, key: &nori_core::ItemKey, listed: bool) -> bool {
        match self.devices.hearts.get(key).filter(|_| kind == Starrable::Song) {
            Some(on) => *on,
            None => self.seals.starred(kind, key, listed),
        }
    }

    /// What the page's head offers, in the core's order (`menus::page_actions`); none for a page of a Home
    /// row, and none but downloads' removal for a downloaded album.
    pub fn page_actions(&self) -> Vec<PageAction> {
        let Some(page) = self.page() else { return Vec::new() };
        let kind = match page {
            Page::Album { .. } | Page::DownloadedAlbum { .. } => PageKind::Album,
            Page::Artist { .. } | Page::DownloadedArtist { .. } => PageKind::Artist,
            Page::Playlist { id, detail, editable, .. } => nori_core::menus::playlist_page(id, *editable && detail.ready().is_some_and(|d| d.imported)),
            Page::DownloadedPlaylist { .. } | Page::Genre { .. } | Page::Decade { .. } => PageKind::Playlist { imported: false },
            Page::Folder { .. } => PageKind::Album,
            Page::Mix { detail, .. } => PageKind::Mix { refreshable: detail.ready().is_some_and(|m| m.refreshable) },
            Page::Row { .. } | Page::Import { .. } => return Vec::new(),
        };
        if matches!(page, Page::Artist { detail: Load::Loading | Load::Idle | Load::Failed(_), .. } | Page::DownloadedArtist { detail: Load::Loading | Load::Idle | Load::Failed(_), .. }) {
            return Vec::new();
        }
        let songs = page.songs().unwrap_or_default();
        let missing = self.page_missing();
        let pending = self.page_pending();
        let mix = matches!(page, Page::Artist { id, .. } if nori_core::menus::artist_mix_offered(&self.rules, id));
        let shares = self.rules.share_pages && self.page_share().is_some();
        nori_core::menus::page_actions(kind, songs.len() as u32, missing as u32, pending as u32, self.rules.downloads, mix, shares)
    }

    /// How many of the page's songs are not downloaded.
    pub fn page_missing(&self) -> usize {
        let songs = self.page().and_then(Page::songs).unwrap_or_default();
        songs.iter().filter(|s| self.downloaded.get(&nori_core::Keyed::key(*s)) != Some(&SongDownload::Done)).count()
    }

    /// How many of the page's songs are currently downloading or waiting.
    pub fn page_pending(&self) -> usize {
        let songs = self.page().and_then(Page::songs).unwrap_or_default();
        songs.iter().filter(|s| self.downloaded.get(&nori_core::Keyed::key(*s)) == Some(&SongDownload::Pending)).count()
    }

    /// Does one of the page's actions.
    pub(crate) fn page_act(&mut self, a: PageAction) {
        let Some(page) = self.page() else { return };
        if let (PageAction::AddToQueue, Page::Playlist { order, detail: Load::Ready(d), .. }) = (a, page) {
            if d.filling {
                self.cmds.push(Cmd::EnqueueFetch(Fetch::filling_playlist(&d.playlist, *order), false));
            } else if let Some(songs) = page.playlist_shown() {
                self.cmds.push(Cmd::Enqueue(songs, false));
            }
            return;
        }
        let songs = page.songs().map(<[Song]>::to_vec).unwrap_or_default();
        let fetch = match page {
            Page::Album { id, source, .. } => Some(Fetch::Album(id.clone(), source.clone())),
            Page::DownloadedAlbum { id, source, .. } => Some(Fetch::DownloadedAlbum(id.clone(), source.clone())),
            Page::DownloadedArtist { id, name, source, .. } => Some(Fetch::DownloadedArtist { id: id.clone(), name: name.clone(), source: source.clone() }),
            Page::DownloadedPlaylist { id, source, mixed, .. } => Some(Fetch::DownloadedPlaylist { id: id.clone(), source: source.clone(), mixed: *mixed }),
            Page::Artist { id, source, .. } => Some(Fetch::Artist(id.clone(), source.clone())),
            Page::Playlist { id, at, .. } => Some(Fetch::Playlist(id.clone(), at.clone())),
            Page::Mix { id, .. } => Some(Fetch::Mix(id.clone())),
            Page::Genre { name, .. } => Some(Fetch::Genre(name.clone())),
            Page::Decade { start, .. } => Some(Fetch::Decade(*start)),
            Page::Folder { id, source, .. } => Some(Fetch::Folder(id.clone(), source.clone())),
            Page::Row { .. } | Page::Import { .. } => None,
        };
        match a {
            PageAction::Download { act: DownloadAct::Remove } => {
                self.ask_remove(songs.iter().map(nori_core::Keyed::key).collect());
            }
            PageAction::Download { act: DownloadAct::Stop } => {
                let pending: Vec<nori_core::ItemKey> = songs.iter().map(nori_core::Keyed::key).filter(|k| self.downloaded.get(k) == Some(&SongDownload::Pending)).collect();
                if !pending.is_empty() {
                    self.cmds.push(Cmd::DownloadStop(pending));
                }
            }
            // A playlist is downloaded whole, so it is kept downloaded as it changes.
            PageAction::Download { act: DownloadAct::Missing } if matches!(fetch, Some(Fetch::Playlist(_, PlaylistAt::Source { .. }))) => self.cmds.extend(fetch.map(Cmd::DownloadFetch)),
            PageAction::Download { act: DownloadAct::Missing } => {
                let missing: Vec<Song> = songs.into_iter().filter(|s| self.downloaded.get(&nori_core::Keyed::key(s)) != Some(&SongDownload::Done)).collect();
                self.cmds.push(Cmd::Download(missing));
            }
            PageAction::Download { act: DownloadAct::All } | PageAction::DownloadEverything => self.cmds.extend(fetch.map(Cmd::DownloadFetch)),
            PageAction::AddToQueue => self.cmds.extend(fetch.map(|f| Cmd::EnqueueFetch(f, false))),
            PageAction::InstantMix => {
                if let Some(Fetch::Artist(id, source)) = fetch {
                    self.cmds.push(Cmd::PlayFetch(Fetch::ArtistRadio(id, source), false));
                }
            }
            PageAction::Refresh => {
                if let Some(Page::Mix { id, .. }) = self.page() {
                    self.cmds.push(Cmd::RedrawMix(id.clone()));
                }
            }
            PageAction::Share => {
                if let Some(d) = self.page_share() {
                    self.overlay = Some(Overlay::Share(Box::new(d)));
                }
            }
            PageAction::Update => {
                if let Some(Page::Playlist { detail: Load::Ready(d), .. }) = self.page() {
                    self.cmds.push(Cmd::SyncPlaylist(d.playlist.clone()));
                    self.say(crate::text::syncing(), false);
                }
            }
            // The terminal has no smart playlists to edit.
            PageAction::Edit => self.dirty = false,
        }
    }

    /// Keeps the mix shown as a playlist on the account, named by the core (`saved_mix_name`).
    pub(crate) fn save_mix(&mut self) {
        if let Some(Page::Mix { detail: Load::Ready(m), .. }) = self.page() {
            let (title, songs) = (crate::text::mix_name(m.name).to_string(), m.songs.clone());
            self.cmds.push(Cmd::SaveMix { title, songs });
        }
    }

    /// Takes the download state of songs, as their page and menu show it.
    pub fn knows_downloads(&mut self, ids: Vec<nori_core::ItemKey>, states: Vec<SongDownload>) {
        self.downloaded.extend(ids.into_iter().zip(states));
    }

    /// Flips the seal on the page's album, artist or playlist.
    fn star_page(&mut self) {
        let (kind, id, listed) = match self.page() {
            Some(Page::Album { detail: Load::Ready(d), .. } | Page::DownloadedAlbum { detail: Load::Ready(d), .. }) => (Starrable::Album, nori_core::Keyed::key(&d.album), d.album.starred),
            Some(Page::Artist { detail: Load::Ready(d), .. }) => (Starrable::Artist, nori_core::Keyed::key(&d.artist), d.artist.starred),
            // Saved to the account's library, or sealed on this device where the account can't keep it (the core's).
            Some(Page::Playlist { detail: Load::Ready(d), .. }) if d.playlist.starred.is_some() => (Starrable::Playlist, nori_core::Keyed::key(&d.playlist), d.playlist.starred == Some(true)),
            _ => return,
        };
        self.star(kind, id, listed);
    }

    // ---- the queue ----

    /// Queue list indexes in play order.
    pub fn queue_order(&self) -> Vec<usize> {
        self.queue.as_ref().map_or_else(Vec::new, |q| q.order.iter().map(|&i| i as usize).collect())
    }

    /// Songs after the one playing, in play order: what a clear takes.
    pub fn upcoming(&self) -> usize {
        self.queue.as_ref().and_then(|q| Some(q.order.len() - 1 - q.order.iter().position(|&i| i as i32 == q.index)?)).unwrap_or(0)
    }

    /// What the queue's head offers for the whole queue (the core's `queue_actions`).
    pub fn queue_offers(&self) -> Vec<nori_core::menus::QueueAction> {
        nori_core::menus::queue_actions(self.queue.as_ref().map_or(0, |q| q.songs.iter().filter(|s| nori_core::song_starrable(&s.id)).count() as u32), self.upcoming() as u32, self.rules.playlists, self.guest())
    }

    /// Clears the queue, its undo on u, where the queue offers it.
    fn clear_queue(&mut self) {
        if self.queue_offers().contains(&nori_core::menus::QueueAction::Clear) {
            self.cmds.push(Cmd::Clear);
        } else {
            self.dirty = false;
        }
    }

    /// Does `what` with the queue played before the one shown, while it is on offer.
    fn previous_queue(&mut self, what: fn(i64) -> Cmd) {
        match self.queue.as_ref().and_then(|q| q.previous.as_ref()) {
            Some(p) => self.cmds.push(what(p.id)),
            None => self.dirty = false,
        }
    }

    /// The queue's songs in play order go into a playlist picked next, where the queue offers it.
    fn keep_queue(&mut self) {
        let songs: Vec<Song> = self.queue.as_ref().map(|q| q.order.iter().filter_map(|&i| q.songs.get(i as usize).map(|s| Song::clone(s))).collect()).unwrap_or_default();
        if self.queue_offers().contains(&nori_core::menus::QueueAction::AddToPlaylist) {
            self.pick_playlist(songs);
        } else {
            self.dirty = false;
        }
    }

    /// AutoMix and autofill as the queue offers them, with whether each is on: the playing device's, none for a
    /// jam guest.
    pub fn queue_settings(&self) -> Vec<(crate::settings_view::Row, bool)> {
        let modes = match (self.guest(), &self.devices.active) {
            (true, _) => None,
            (_, Some(_)) => self.devices.modes.clone(),
            (_, None) => Some(nori_core::settings_model::queue_modes(&self.prefs)),
        };
        crate::settings_view::queue_settings(&self.prefs, modes)
    }

    /// The choice of the queue's setting `i`, as Settings opens it.
    fn queue_setting(&mut self, i: usize) {
        match self.queue_settings().into_iter().nth(i).and_then(|(row, _)| crate::settings_view::open_row(row, 0)) {
            Some(Opened::Overlay(o)) => self.overlay = Some(o),
            _ => self.dirty = false,
        }
    }

    fn queue_in_focus(&self) -> bool {
        self.focus == Focus::Panel && self.panel == Panel::Queue
    }

    fn devices_in_focus(&self) -> bool {
        self.focus == Focus::Panel && self.panel == Panel::Devices
    }

    fn queue_selected_index(&self) -> Option<usize> {
        if !self.queue_in_focus() {
            return None;
        }
        self.queue_order().get(self.queue_sel.at).copied()
    }

    fn queue_move(&mut self, down: bool) {
        let Some(from) = self.queue_selected_index() else { return };
        let Some(at) = self.queue_sel.at.checked_add_signed(if down { 1 } else { -1 }) else { return };
        let Some(&to) = self.queue_order().get(at) else { return };
        self.cmds.push(Cmd::Move(from, to));
        self.queue_sel.at = at;
    }

    // ---- other devices and the jam ----

    pub fn choosing_output(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Picker { target: Target::Device, .. }))
    }

    /// A page stands in the devices' place: the outputs, or a device's own.
    pub fn over_devices(&self) -> bool {
        self.choosing_output() || matches!(self.overlay, Some(Overlay::DevicePage { .. }))
    }

    fn device_page_open(&mut self, i: usize) {
        self.focus = Focus::Panel;
        match self.devices.list.get(i).filter(|d| d.page.is_some()) {
            Some(d) => self.overlay = Some(Overlay::DevicePage { id: d.id.clone() }),
            None => self.dirty = false,
        }
    }

    pub fn output_selected(&mut self, name: String) {
        // Moving between the default and its named card sends no new Output event.
        self.update_devices(|d| d.output = if name.is_empty() { d.reported_output.clone() } else { name });
    }

    /// Enter on a device opens its outputs locally or moves playback to that device.
    fn device_open(&mut self) {
        let d = &self.devices;
        match d.rows().get(d.sel.at).copied() {
            Some(row @ (DeviceRow::Knock(_) | DeviceRow::Ask(_))) => match d.answer(row, true) {
                Some(yes) => self.cmds.push(yes),
                None => self.dirty = false,
            },
            Some(DeviceRow::Listen) => self.cmds.push(Cmd::Listen(d.listening() == Listening::Watching)),
            Some(DeviceRow::JamEnd) => self.cmds.push(Cmd::JamEnd),
            Some(DeviceRow::Offline) => self.cmds.push(Cmd::Setting("offlineMode".into(), (!self.effective.offline_mode).to_string())),
            Some(DeviceRow::Here) if d.picks_output() => {
                self.overlay = Some(Overlay::Picker { title: tr("Output device").into(), options: Vec::new(), sel: Sel::default(), target: Target::Device });
                self.cmds.push(Cmd::Load(Req::Outputs));
            }
            Some(DeviceRow::Here) if !d.local_audio() => {
                if d.cast.is_some() {
                    self.cmds.push(Cmd::Plugin(PluginCmd::EndCast));
                }
                if d.on {
                    self.cmds.push(Cmd::Pick(None));
                }
            }
            Some(DeviceRow::Here | DeviceRow::Cast) => self.dirty = false,
            Some(DeviceRow::Reached(i)) => {
                if let Some(o) = d.reached.get(i).cloned() {
                    self.cmds.push(Cmd::CastOn(o));
                }
            }
            Some(DeviceRow::Target(i)) => {
                if let Some(t) = d.targets.get(i).cloned() {
                    self.cmds.push(Cmd::Plugin(PluginCmd::CastTo(t)));
                }
            }
            // The music is there already: all there is to open is its page.
            Some(DeviceRow::Device(i) | DeviceRow::Detail(i, _)) if d.controls_at(i) => self.device_page_open(i),
            Some(DeviceRow::Device(i) | DeviceRow::Detail(i, _)) => {
                if let Some(id) = d.list.get(i).map(|x| x.id.clone()) {
                    self.cmds.push(Cmd::Pick(Some(id)));
                }
            }
            Some(DeviceRow::Jam) if self.guest() => self.cmds.push(Cmd::LeaveJam),
            Some(DeviceRow::Jam) if d.jam.is_some() => self.invite(),
            Some(DeviceRow::Jam) => self.jam_start(),
            Some(DeviceRow::More(_)) => self.devices.expanded = true,
            // Over Join a jam, which lists the same ones and says how joining goes.
            Some(DeviceRow::Hosted(i)) => {
                let Some(link) = d.jams.get(i).map(|j| j.link.clone()) else { return };
                self.overlay = Some(Overlay::Join { text: String::new(), at: i, error: None, busy: true });
                self.cmds.push(Cmd::JoinJam(link));
            }
            Some(DeviceRow::Pair) if self.prefs.sync => self.pair_open(),
            Some(DeviceRow::Pair | DeviceRow::Manage) => self.open_over_player(crate::settings_view::PluginPage::YourDevices),
            Some(DeviceRow::Plugin(c, r)) => match self.devices.plugin_row(c, r).and_then(|row| crate::settings_view::open_row(row, self.devices.sel.across())) {
                Some(Opened::Cmds(c)) => self.cmds.extend(c),
                Some(Opened::Overlay(o)) => self.overlay = Some(o),
                Some(Opened::Plugins(page)) => self.open_over_player(page),
                _ => self.dirty = false,
            },
            Some(DeviceRow::Controlled(i)) => {
                let Some(c) = d.controlled.get(i) else { return };
                let id = c.id.clone();
                self.open_over_player(crate::settings_view::PluginPage::Device(id));
            }
            Some(
                DeviceRow::JamDevice | DeviceRow::Listeners | DeviceRow::JamNote(_) | DeviceRow::AlongNote(_) | DeviceRow::Asking | DeviceRow::Downloads(..)
                | DeviceRow::Divider | DeviceRow::PluginHint(..) | DeviceRow::PluginStopped(..),
            )
            | None => self.dirty = false,
        }
    }

    /// The account sheet's code step: a new code asked for, to be shown and checked.
    pub fn sign_in_with_code(&mut self) {
        if let Some(Overlay::Account { flow, no_window, .. }) = &mut self.overlay {
            *no_window = None;
            if flow.on(SignInEvent::Code) {
                self.cmds.push(Cmd::SignInCode);
            }
        }
    }

    pub fn sign_in_window_failed(&mut self, why: NoWindow) {
        if let Some(Overlay::Account { pasting, flow, no_window, .. }) = &mut self.overlay {
            *pasting = true;
            *no_window = Some(why);
            flow.on(SignInEvent::Unsent);
            self.dirty = true;
        }
    }

    /// A code is asked for or checked on the account sheet: the runner's code sign-in runs only while so.
    pub fn checks_code(&self) -> bool {
        matches!(&self.overlay, Some(Overlay::Account { flow, .. }) if flow.checks_code())
    }

    /// Yes or no to who or what waits first in the jam, shown over the page.
    fn jam_answer(&mut self, yes: bool) {
        if self.devices.jam.as_ref().is_some_and(|j| j.peer_prompt) {
            self.cmds.push(Cmd::JamPeerAnswer(yes));
            return;
        }
        use nori_core::remote::{wire::Op, JamCall};
        match self.devices.jam.as_ref().and_then(|j| j.asked.first()) {
            Some(JamCall::Knock { member, .. }) => self.cmds.push(Cmd::JamAnswer(Box::new(Op::Admit { member: member.clone(), accept: yes }))),
            Some(&JamCall::Song { request, .. }) => self.cmds.push(Cmd::JamAnswer(Box::new(Op::Decide { request, accept: yes }))),
            None => self.dirty = false,
        }
    }

    /// Shows the hosted jam's invite.
    fn invite(&mut self) {
        if let Some(link) = self.devices.jam.as_ref().and_then(|j| j.link.clone()) {
            self.overlay = Some(Overlay::Invite { link });
        }
    }

    fn downloads_menu_picked(&mut self, value: &str) -> Option<Overlay> {
        if value == "storage" {
            let data = crate::settings_view::Gid::Core(nori_core::settings_pages::SettingsPage::Data);
            let group = crate::settings_view::groups().position(|g| g.id == data)?;
            while self.settings.leave() {}
            self.go(View::Settings);
            self.settings.pages(&self.prefs);
            self.settings.jump(group);
            return None;
        }
        let d = self.downloads.ready()?;
        if d.automatic {
            return Some(Overlay::Confirm {
                title: tr("Library downloads").into(),
                lines: vec![tr("Download new songs automatically").into()],
                yes: tr("Turn off").into(),
                cmd: Box::new(Cmd::Action(Chore::StopKeepingLibrary)),
                other: None, scroll: 0, link: None,
            });
        }
        let (allowed, explanation) = crate::settings_view::library_download(d.mode);
        if !allowed {
            self.say(explanation, false);
            return None;
        }
        Some(Overlay::Confirm {
            title: tr("Download the whole library").into(),
            lines: vec![explanation.into()],
            yes: tr("Download now").into(),
            cmd: Box::new(Cmd::Action(Chore::DownloadLibrary)),
            other: Some((tr("Download new songs automatically").into(), Box::new(Cmd::Action(Chore::KeepLibrary)))),
            scroll: 0, link: None,
        })
    }

    /// Stops every unfinished download, asking first when there are several (the core's `stop_all_asks`).
    fn stop_all_downloads(&mut self) {
        let unfinished = self.downloads.ready().map_or(0, |d| d.unfinished());
        if unfinished == 0 {
            self.dirty = false;
        } else if nori_core::menus::stop_all_asks(unfinished) {
            let (title, note) = crate::text::stop_all(unfinished);
            self.overlay = Some(Overlay::Confirm { other: None, scroll: 0, link: None, title: title.into(), lines: vec![note], yes: crate::text::stop_all_button().into(), cmd: Box::new(Cmd::DownloadStopAll) });
        } else {
            self.cmds.push(Cmd::DownloadStopAll);
        }
    }

    /// What the page's Share links to: an album, or a playlist a server keeps, with its name.
    pub(crate) fn page_share(&self) -> Option<ShareDraft> {
        use nori_core::share::ShareKind;
        let album = |detail: &Load<Box<AlbumDetail>>| detail.ready().map(|d| (d.album.name.clone(), d.album.artist.clone())).unwrap_or_default();
        let playlist = |detail: &Load<Box<PlaylistDetail>>| detail.ready().map(|d| (d.playlist.name.clone(), d.playlist.owner.clone().unwrap_or_default())).unwrap_or_default();
        let (kind, source, id, (title, line)) = match self.page()? {
            Page::Album { id, source, detail, .. } | Page::DownloadedAlbum { id, source, detail, .. } => (ShareKind::Album, source.clone(), id.clone(), album(detail)),
            Page::Playlist { id, at: PlaylistAt::Source { source }, detail, .. } => (ShareKind::Playlist, source.clone(), id.clone(), playlist(detail)),
            Page::DownloadedPlaylist { id, source, mixed: false, detail, .. } => (ShareKind::Playlist, source.clone(), id.clone(), playlist(detail)),
            _ => return None,
        };
        Some(ShareDraft::new(kind, source, id, title, line, self.prefs.share_in_nori))
    }

    /// Asks for an invite link, to join someone's jam.
    fn join(&mut self) {
        self.overlay = Some(Overlay::Join { text: String::new(), at: 0, error: None, busy: false });
    }

    /// Starts a jam; the one hosted shows its invite instead, and where jams cannot start, why. A guest
    /// starts none.
    fn jam_start(&mut self) {
        if self.guest() {
            self.dirty = false;
        } else if self.devices.jam.is_some() {
            self.invite();
        } else if self.devices.jam_start == Some(JamStart::Offered) {
            self.cmds.push(Cmd::JamStart);
        } else {
            self.say(if self.devices.jam_start == Some(JamStart::Unsupported) { crate::text::jam_unsupported() } else { crate::text::jams_off() }, false);
        }
    }

    /// Starts a jam around a song, album, artist, playlist or mix, which plays (a jam alone with none).
    pub(crate) fn jam_with(&mut self, item: Option<Item>) {
        let play = match item {
            Some(Item::Song(songs, i)) => Some(Cmd::Play { songs: songs.to_vec(), start: i, shuffle: false, from: self.origin_here() }),
            Some(Item::Album(a)) => Some(Cmd::PlayFetch(Fetch::Album(a.id, a.source), false)),
            Some(Item::DownloadedAlbum(a)) => Some(Cmd::PlayFetch(Fetch::DownloadedAlbum(a.id, a.source), false)),
            Some(Item::DownloadedArtist(a)) => Some(Cmd::PlayFetch(Fetch::DownloadedArtist { id: a.id, name: a.name, source: a.source }, false)),
            Some(Item::DownloadedPlaylist(p)) => Some(Cmd::PlayFetch(Fetch::DownloadedPlaylist { id: p.id, source: p.source, mixed: p.mixed }, false)),
            Some(Item::Artist(a)) => Some(Cmd::PlayFetch(Fetch::Artist(a.id, a.source), false)),
            Some(Item::Playlist(p)) => Some(Cmd::PlayFetch(Fetch::Playlist(p.id.clone(), nori_core::sources::playlist_at(&p)), false)),
            Some(Item::Mix(m)) => Some(Cmd::PlayFetch(Fetch::Mix(m.id), false)),
            Some(Item::Genre(g)) => Some(Cmd::PlayFetch(Fetch::Genre(g.name), false)),
            Some(Item::Folder(f)) => Some(Cmd::PlayFetch(Fetch::Folder(f.id, f.source), false)),
            Some(Item::Decade(d)) => Some(Cmd::PlayFetch(Fetch::Decade(d.start), false)),
            None => None,
        };
        if self.devices.jam.is_none() && self.devices.jam_start == Some(JamStart::Offered) {
            self.cmds.extend(play);
        }
        self.jam_start();
    }

    // ---- lyrics ----

    fn lyrics_return(&self) -> Option<Instant> {
        let (_, since) = self.lyrics_sel?;
        self.lyrics.found()?.pick.lyrics.synced.then(|| since + Duration::from_millis(nori_look::lyrics::READING_MS as u64))
    }

    fn lyrics_action(&mut self, a: Action) {
        let Some(l) = self.lyrics.found() else { return };
        let len = l.pick.lyrics.lines.len();
        // `active` is past the end after the last line.
        let active = (l.clock.shown().active.max(0) as usize).min(len.saturating_sub(1));
        let at = self.lyrics_sel.map_or(active, |(i, _)| i);
        let now = Instant::now();
        match a {
            Action::Up => self.lyrics_sel = Some((at.saturating_sub(1), now)),
            Action::Down => self.lyrics_sel = Some(((at + 1).min(len.saturating_sub(1)), now)),
            Action::Top => self.lyrics_sel = Some((0, now)),
            Action::Bottom => self.lyrics_sel = Some((len.saturating_sub(1), now)),
            Action::Open if l.pick.lyrics.synced => {
                let to = l.clock.tap(at);
                self.lyrics_sel = None;
                self.sought(to, now);
                self.lyrics_wake = Some(now);
            }
            _ => {}
        }
    }

    // ---- the settings and the equalizer ----

    fn settings_open(&mut self) {
        if let Some(menu) = self.settings.group_menu(&self.prefs) {
            self.overlay = Some(menu);
            return;
        }
        match self.settings.open() {
            Some(Opened::Cmds(c)) => self.cmds.extend(c),
            Some(Opened::Overlay(o)) => self.overlay = Some(o),
            Some(Opened::View(v)) => self.go(v),
            Some(Opened::Own(switch)) => self.own_toggle(switch),
            Some(Opened::Plugins(page)) => self.plugin_page(page),
            Some(Opened::Pair) => self.pair_open(),
            Some(Opened::Login) => self.add_profile(),
            None => self.dirty = false,
        }
    }

    // ---- pairing ----

    /// What sync shows now, as the runner read it. The Pair a device sheet closes once the pairing is
    /// over: the device that sent the key hears the core's one notice of the new device, the new device
    /// says it is paired.
    pub fn sync_shown(&mut self, shown: crate::pairing::SyncShown) {
        if let Some(Overlay::Pair { role, shown: code, .. }) = &mut self.overlay {
            if let nori_core::sync::PairingView::Code { link, short } = &shown.pairing {
                *code = Some((link.clone(), short.clone()));
            }
            if crate::pairing::stage(*role, &shown.pairing, code.as_ref()) == crate::pairing::Stage::Done {
                if shown.pairing == nori_core::sync::PairingView::Paired {
                    self.say(crate::text::paired(), false);
                }
                self.pair_close();
            }
        }
        // The jam selected stays selected when others come and go around it.
        self.update_devices(|d| d.jams.clone_from(&shown.jams));
        self.settings.own.sync = shown;
        self.settings.invalidate();
        self.dirty = true;
    }

    /// Opens Pair a device on the side this computer takes: in no group, its code shows at once.
    pub fn pair_open(&mut self) {
        let role = nori_core::sync::pair_side(self.settings.own.sync.pairing.clone(), self.settings.own.sync.paired, self.prefs.servers.len() as u32);
        self.overlay = Some(Overlay::Pair { role, text: String::new(), at: 0, keep: self.settings.own.sync.keeps_copy, shown: None });
        self.cmds.push(Cmd::Sync(SyncCmd::Look(true)));
        let under_way = !matches!(self.settings.own.sync.pairing, nori_core::sync::PairingView::Idle | nori_core::sync::PairingView::Refused { .. } | nori_core::sync::PairingView::Sent | nori_core::sync::PairingView::Paired);
        if !under_way {
            self.cmds.push(Cmd::Sync(if role == nori_core::sync::PairSide::Show { SyncCmd::Show } else { SyncCmd::Cancel }));
        }
    }

    /// Showing this computer's code starts a meeting. Pasting another code stops it.
    fn pair_role(&mut self, to: nori_core::sync::PairSide) {
        let Some(Overlay::Pair { role, shown, .. }) = &mut self.overlay else { return };
        if *role == to {
            return self.dirty = false;
        }
        *role = to;
        *shown = None;
        self.cmds.push(Cmd::Sync(if to == nori_core::sync::PairSide::Show { SyncCmd::Show } else { SyncCmd::Cancel }));
    }

    /// Takes the other device's code, as typed or pasted (`nearby`: a device waiting nearby's).
    fn pair_take(&mut self, link: String, nearby: bool) {
        if let Some(Overlay::Pair { keep, .. }) = &mut self.overlay {
            *keep = true;
        }
        if !link.trim().is_empty() {
            self.cmds.push(Cmd::Sync(SyncCmd::Take { link: link.trim().to_string(), nearby }));
        }
    }

    /// Closes the sheet: a pairing under way stops.
    fn pair_close(&mut self) {
        self.overlay = None;
        self.cmds.push(Cmd::Sync(SyncCmd::Cancel));
        self.cmds.push(Cmd::Sync(SyncCmd::Look(false)));
    }

    /// A key on the Pair a device sheet: on the question, enter pairs and space switches the copy; on this
    /// computer's code, y copies its link, enter makes a new one once it stopped and, in no group, s asks for the
    /// user's own sync server; while taking a code,
    /// typing fills the link, ↑ ↓ pick a device waiting nearby and enter pairs; tab changes sides.
    fn pair_key(&mut self, k: KeyEvent) {
        use crate::pairing::{stage, Stage};
        use nori_core::sync::PairSide as Role;
        let Some(Overlay::Pair { role, text, at, keep, shown }) = &mut self.overlay else { return };
        let sync = &self.settings.own.sync;
        let now = stage(*role, &sync.pairing, shown.as_ref());
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        match (now, k.code) {
            (_, KeyCode::Esc) => self.pair_close(),
            (Stage::Confirm { .. }, KeyCode::Enter) => {
                let keep = *keep;
                self.cmds.push(Cmd::Sync(SyncCmd::Confirm { keep }));
            }
            (Stage::Confirm { asks_keep: true, .. }, KeyCode::Char(' ')) => *keep = !*keep,
            (Stage::Merge { words, .. }, KeyCode::Enter) => self.cmds.push(Cmd::Sync(SyncCmd::MergeGroups(words))),
            (Stage::Join { .. }, KeyCode::Enter) => self.cmds.push(Cmd::Sync(SyncCmd::Join)),
            (Stage::Confirm { .. } | Stage::Join { .. } | Stage::Merge { .. } | Stage::Asked(_) | Stage::Merging, _) => self.dirty = false,
            (_, KeyCode::Tab | KeyCode::BackTab) => {
                let to = if *role == Role::Show { Role::Take } else { Role::Show };
                self.pair_role(to);
            }
            (Stage::Code { link, .. }, KeyCode::Char('y')) => {
                self.cmds.push(Cmd::CopyLink(link));
            }
            (Stage::Code { .. } | Stage::Stopped(_) | Stage::Waiting, KeyCode::Char('s')) if *role == Role::Show && !sync.paired => {
                let address = self.prefs.sync_server.clone().unwrap_or_default();
                self.overlay = Some(Overlay::Input { title: crate::text::sync_address().into(), text: address, secret: false, target: Target::OwnServer });
            }
            (Stage::Stopped(_), KeyCode::Enter) => {
                *shown = None;
                self.cmds.push(Cmd::Sync(SyncCmd::Show));
            }
            (Stage::Taking(_) | Stage::Waiting, _) if *role == Role::Take => match k.code {
                KeyCode::Up => *at = at.saturating_sub(1),
                KeyCode::Down => *at = (*at + 1).min(sync.nearby.len().saturating_sub(1)),
                KeyCode::Enter if text.trim().is_empty() => match sync.nearby.get(*at).map(|d| d.link.clone()) {
                    Some(link) => self.pair_take(link, true),
                    None => self.dirty = false,
                },
                KeyCode::Enter => {
                    let link = text.clone();
                    self.pair_take(link, false);
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if control => text.clear(),
                KeyCode::Char(c) if !control => text.push(c),
                _ => self.dirty = false,
            },
            _ => self.dirty = false,
        }
    }

    /// Whether the main area shows the settings, focused.
    fn on_settings(&self) -> bool {
        self.focus == Focus::Main && self.view == View::Settings && self.page().is_none() && !self.full
    }

    /// Opens a plugin page, asking what it shows for the first time.
    /// The headphones playing on to their next noise control mode.
    fn noise_next(&mut self) {
        let Some(d) = self.devices.noise_headphones(self.guest()) else {
            self.dirty = false;
            return;
        };
        if let Some(next) = nori_plugins::next_noise(d.noise_cycle.clone(), d.noise) {
            let id = d.id.clone();
            self.cmds.push(Cmd::Plugin(PluginCmd::Noise(id, next)));
        }
    }

    /// Opens `page` over the settings from the full player's devices panel; Back from it returns there.
    fn open_over_player(&mut self, page: crate::settings_view::PluginPage) {
        let under = (self.view, std::mem::take(&mut self.pages), self.settings.depth());
        self.go(View::Settings);
        self.plugin_page(page);
        self.device_under = Some(under);
    }

    fn plugin_page(&mut self, page: crate::settings_view::PluginPage) {
        use crate::settings_view::PluginPage;
        let plugins = !matches!(page, PluginPage::HomeRows | PluginPage::YourDevices | PluginPage::AdvancedOutput);
        self.settings.enter(page, &self.prefs);
        if plugins && matches!(self.settings.own.shelf, crate::settings_view::Shelf::Unasked) {
            self.cmds.push(Cmd::Plugin(PluginCmd::Look));
        }
        self.cmds.extend(self.settings.readme_wanted());
    }

    fn own_toggle(&mut self, switch: Switch) {
        match switch {
            Switch::Mouse => self.do_action(Action::Mouse),
            Switch::Images => self.do_action(Action::Images),
            Switch::Transparent => self.cmds.push(Cmd::Paint(!self.paint)),
            Switch::Setting(_) | Switch::Stores(..) | Switch::Plugin { .. } | Switch::Turn(_) | Switch::Hold(_) | Switch::AllOff | Switch::KeepCopy | Switch::SyncProfile { .. } => {}
        }
        self.settings.invalidate();
    }

    /// The sound page in sight: the equalizer, a plugin's page, or Settings, which holds the Sound group.
    fn sound_page_in_sight(&self) -> Option<SoundPage> {
        match self.view {
            View::Equalizer => Some(SoundPage::Equalizer),
            View::Settings => match self.settings.own.stack.last() {
                Some((crate::settings_view::PluginPage::AdvancedOutput, _)) => Some(SoundPage::Sound),
                Some((crate::settings_view::PluginPage::Plugin(_), _)) => Some(SoundPage::Plugin),
                Some(_) => None,
                None => (self.settings.alone == crate::settings_view::Alone::No).then_some(SoundPage::Sound),
            },
            _ => None,
        }
    }

    /// Tells the session when the sound page in sight changes; the new one first, so the buffer holds
    /// from one to the next.
    fn follow_sound_page(&mut self) {
        let now = self.sound_page_in_sight();
        if now == self.sound_page {
            return;
        }
        if let Some(page) = now {
            self.cmds.push(Cmd::SoundPage(page, true));
        }
        if let Some(page) = std::mem::replace(&mut self.sound_page, now) {
            self.cmds.push(Cmd::SoundPage(page, false));
        }
    }

    fn eq_step(&mut self, up: bool) {
        let rows = crate::settings_view::eq_rows(&self.prefs);
        if let Some(row) = rows.get(self.eq_sel.at) {
            if let Some(c) = row.step(&self.prefs, up) {
                self.cmds.push(c);
            }
        }
    }

    fn eq_open(&mut self) {
        let rows = crate::settings_view::eq_rows(&self.prefs);
        match rows.get(self.eq_sel.at) {
            Some(crate::settings_view::EqRow::Presets) => {
                let options = nori_core::dsp::eq_presets().iter().enumerate().map(|(i, p)| (crate::text::preset(p.kind).to_string(), i.to_string())).collect();
                self.overlay = Some(Overlay::Picker { title: tr("Presets").into(), options, sel: Sel::default(), target: Target::Preset });
            }
            Some(crate::settings_view::EqRow::Profiles) => self.cmds.push(Cmd::SoundProfiles { open: true }),
            Some(crate::settings_view::EqRow::SaveAs) => self.overlay = Some(self.save_as_sheet(String::new())),
            // Asked first when it discards something, as desktop and web ask.
            Some(crate::settings_view::EqRow::Reset) if crate::settings_view::EqRow::resets(&self.prefs) => {
                let graphic = self.prefs.eq_mode == nori_core::settings::EqMode::Graphic;
                let (title, line) = if graphic {
                    (tr("Reset the graphic equalizer?"), tr("Every band goes back to 0 dB and Auto pre-amp turns on."))
                } else {
                    (tr("Reset the parametric equalizer?"), tr("Every band is removed and Auto pre-amp turns on."))
                };
                self.overlay = Some(Overlay::Confirm { other: None, scroll: 0, link: None, title: title.into(), lines: vec![line.into()], yes: tr("Reset").into(), cmd: Box::new(Cmd::Sound(SoundToolCmd::ResetBands)) });
            }
            Some(row) => {
                if let Some(c) = row.open(&self.prefs) {
                    self.cmds.push(c);
                }
            }
            None => {}
        }
    }

    /// The saved sound profiles read (`open`: asked for, so shown, each with the devices it is used for).
    /// With none saved, the list says so and offers Save as.
    pub fn sound_profiles_read(&mut self, profiles: Vec<nori_core::SoundProfile>, open: bool) {
        self.sound_profiles = profiles;
        // A list open already shows the profiles as they are now; any other sheet stays.
        let showing = matches!(&self.overlay, Some(Overlay::Picker { target: Target::SoundProfile, .. }));
        if !(open || showing) || (self.overlay.is_some() && !showing) {
            return;
        }
        let at = match &self.overlay {
            Some(Overlay::Picker { sel, .. }) if showing => sel.at,
            _ => 0,
        };
        let options: Vec<(String, String)> = if self.sound_profiles.is_empty() {
            vec![(tr("No saved profiles").into(), String::new()), (tr("Save the sound as…").into(), SAVE_AS.into())]
        } else {
            self.sound_profiles.iter().map(|p| (crate::text::sound_profile_line(p), format!("{SOUND_PROFILE}{}", p.name))).collect()
        };
        let sel = Sel::on(if self.sound_profiles.is_empty() { 1 } else { at.min(options.len() - 1) });
        self.overlay = Some(Overlay::Picker { title: tr("Profiles").into(), options, sel, target: Target::SoundProfile });
    }

    /// Save as's sheet, holding `name`; the profiles are read again so a name in use is asked about.
    fn save_as_sheet(&mut self, name: String) -> Overlay {
        self.cmds.push(Cmd::SoundProfiles { open: false });
        Overlay::Input { title: tr("Save the sound as…").into(), text: name, secret: false, target: Target::SoundProfileName }
    }

    /// Save as given `typed`: nothing for a blank name (the sheet stays), a question before replacing a
    /// profile of that name, otherwise saved.
    fn save_as_named(&mut self, typed: String) {
        let name = typed.trim().to_string();
        if name.is_empty() {
            self.overlay = Some(Overlay::Input { title: tr("Save the sound as…").into(), text: typed, secret: false, target: Target::SoundProfileName });
        } else if let Some(taken) = self.sound_profiles.iter().find(|p| p.name == name) {
            let lines = vec![crate::text::profile_replace(&taken.outputs)];
            let title = crate::text::android_form(tr("Replace “%1$s”?"), &name);
            self.overlay = Some(Overlay::Confirm { other: None, scroll: 0, link: None, title, lines, yes: tr("Replace").into(), cmd: Box::new(Cmd::SaveSoundProfile(name)) });
        } else {
            self.cmds.push(Cmd::SaveSoundProfile(name));
        }
    }

    /// Profile `name` saved: the list shows it, as desktop's and web's do.
    pub fn sound_profile_saved(&mut self, name: &str, profiles: Vec<nori_core::SoundProfile>) {
        self.sound_profiles_read(profiles, true);
        let at = self.sound_profiles.iter().position(|p| p.name == name);
        if let (Some(Overlay::Picker { sel, target: Target::SoundProfile, .. }), Some(at)) = (&mut self.overlay, at) {
            *sel = Sel::on(at);
        }
    }

    /// Saving profile `name` failed: said, and its sheet back with the name in it.
    pub fn sound_profile_unsaved(&mut self, name: String) {
        self.say(tr("Couldn’t save the sound profile."), true);
        self.overlay = Some(Overlay::Input { title: tr("Save the sound as…").into(), text: name, secret: false, target: Target::SoundProfileName });
    }

    // ---- the mouse ----

    fn hit(&self, col: u16, row: u16) -> Option<Hit> {
        // Last drawn wins: overlays are drawn last.
        let confirming_location = matches!(self.overlay, Some(Overlay::Picker { target: Target::ConfirmDownloadLocation { .. }, .. }));
        self.hits.iter().rev().find(|(r, h)| {
            r.contains(Position { x: col, y: row }) && (!confirming_location || matches!(h, Hit::Row(ListRef::Picker, _) | Hit::List(ListRef::Picker)))
        }).map(|(_, h)| *h)
    }

    /// Takes mouse event `m`, read at `at`.
    fn mouse_event(&mut self, m: MouseEvent, at: Instant) {
        if !self.mouse || self.download_location_work.is_some() {
            self.dirty = false;
            return;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Right) if self.overlay.is_none() => {
                match self.hit(m.column, m.row) {
                    Some(Hit::PlaylistTitle) => self.playlist_menu(),
                    Some(Hit::Row(l @ (ListRef::Home | ListRef::Playlists | ListRef::All | ListRef::Search | ListRef::Favorites | ListRef::Page | ListRef::Albums | ListRef::Artists | ListRef::Songs | ListRef::Queue), i)) => {
                        self.focus = l.focus();
                        if let Some((sel, len)) = self.list() {
                            sel.to(i, len);
                            self.open_menu();
                        }
                    }
                    _ => self.dirty = false,
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let Some(h) = self.hit(m.column, m.row) else {
                    self.dirty = false;
                    return;
                };
                // Timed by when the clicks were read, however long they waited for the screen.
                let again = self.last_click.is_some_and(|(last, t)| last == h && at.saturating_duration_since(t) < Duration::from_millis(500));
                self.last_click = Some((h, at));
                self.click(h, m.column, m.row, again);
            }
            MouseEventKind::Drag(MouseButton::Left) => match self.drag {
                Some(Drag::Seek(_)) => self.drag = Some(Drag::Seek(share(self.seek_rect, m.column))),
                Some(Drag::Volume) => self.set_volume(share(self.volume_rect, m.column)),
                Some(Drag::Band(i)) => self.band_to(i, m.column, m.row),
                None => self.dirty = false,
            },
            MouseEventKind::Up(MouseButton::Left) => match self.drag.take() {
                Some(Drag::Seek(s)) => self.seek_share(s),
                Some(Drag::Volume | Drag::Band(_)) => {}
                None => self.dirty = false,
            },
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d = if m.kind == MouseEventKind::ScrollDown { 1 } else { -1 };
                match self.hit(m.column, m.row) {
                    // The wheel changes an equalizer control, up for more.
                    Some(Hit::Row(ListRef::Eq, i)) => {
                        self.focus = Focus::Main;
                        self.eq_sel.at = i;
                        self.eq_step(d < 0);
                    }
                    Some(Hit::Row(l, _) | Hit::List(l)) => self.scroll(l, d),
                    Some(Hit::Volume) => self.move_volume(-d as i32),
                    Some(Hit::Seek) => {
                        if let Some(song) = self.song.as_ref().filter(|s| s.duration > 0) {
                            self.sought(nori_core::stage::wheel_seek(self.now.position(at), -d as i32, song.duration as i64 * 1000), at);
                        }
                    }
                    _ => self.dirty = false,
                }
            }
            _ => self.dirty = false,
        }
    }

    fn seek_share(&mut self, share: f32) {
        let Some(song) = &self.song else { return };
        let to = (song.duration as f32 * 1000.0 * share) as i64;
        self.sought(to, Instant::now());
    }

    fn scroll(&mut self, l: ListRef, d: isize) {
        match l {
            ListRef::Help => {
                if let Some(Overlay::Help { scroll }) = &mut self.overlay {
                    *scroll = (*scroll as isize + d * 3).max(0) as usize;
                }
            }
            ListRef::Lyrics => {
                let len = self.lyrics.found().map_or(0, |l| l.pick.lyrics.lines.len());
                let at = self.lyrics_sel.map(|(i, _)| i).unwrap_or_else(|| self.lyrics.found().map_or(0, |l| l.clock.shown().active.max(0) as usize));
                self.lyrics_sel = Some(((at as isize + d * 3).clamp(0, len.saturating_sub(1) as isize) as usize, Instant::now()));
            }
            ListRef::Picker => {
                if let Some(Overlay::Picker { sel, options, target, .. }) = &mut self.overlay {
                    let len = picker_visible_options(options, target).len();
                    sel.by(d * 3, len);
                }
            }
            ListRef::Menu => {
                if let Some(Overlay::Menu { sel, lines, .. }) = &mut self.overlay {
                    sel.by(d, lines.len());
                }
            }
            ListRef::Profiles | ListRef::Providers | ListRef::Setup => {}
            _ => {
                self.focus = l.focus();
                if let Some((sel, len)) = self.list() {
                    sel.by(d * 3, len);
                }
                self.settle(d > 0);
                self.more();
            }
        }
    }

    fn click(&mut self, h: Hit, col: u16, row: u16, again: bool) {
        if self.over_devices() && !matches!(h, Hit::Row(ListRef::Picker, _) | Hit::List(ListRef::Picker)) {
            self.overlay = None;
            if !self.full || matches!(h, Hit::Button(Button::Full)) {
                return;
            }
        }
        match h {
            Hit::PlaylistTitle => self.playlist_menu(),
            Hit::Tab(view) => self.go(view),
            Hit::Seek => self.drag = Some(Drag::Seek(share(self.seek_rect, col))),
            Hit::Volume => {
                self.drag = Some(Drag::Volume);
                self.set_volume(share(self.volume_rect, col));
            }
            Hit::SearchKind(kind) => {
                self.cmds.push(Cmd::SearchPick(kind));
                self.search.sel = Sel::default();
            }
            Hit::SearchField => {
                if self.view != View::Search {
                    self.go(View::Search);
                }
                self.focus = Focus::Main;
                self.search.editing = true;
            }
            Hit::LoginLine(line) => {
                self.login.on_list = false;
                self.login_line_pressed(line);
            }
            Hit::Group(g) => {
                self.focus = Focus::Main;
                self.settings.jump(g);
            }
            Hit::Button(b) => self.button(b),
            Hit::Place(p) => self.open_place(p),
            Hit::Chip(v) => self.go(v),
            Hit::List(l) => {
                if !matches!(l, ListRef::Help | ListRef::Picker | ListRef::Menu | ListRef::Profiles | ListRef::Providers) && !self.full {
                    self.focus = l.focus();
                } else {
                    self.dirty = false;
                }
            }
            Hit::Curve => self.add_band_at(col, row),
            Hit::Row(ListRef::Eq, i) => {
                self.focus = Focus::Main;
                self.eq_sel.at = i;
                let rows = crate::settings_view::eq_rows(&self.prefs);
                match rows.get(i) {
                    Some(r) if r.band(&self.prefs).is_some() => {
                        self.drag = Some(Drag::Band(i));
                    }
                    Some(r) if r.clicks() || again => self.eq_open(),
                    _ => {}
                }
            }
            Hit::Row(l, i) => self.click_row(l, i, again),
        }
    }

    /// Where cell `x`, `y` is on the equalizer's curve: across (0..1) and dB.
    fn on_curve(&self, x: u16, y: u16) -> Option<(f32, f32)> {
        let r = self.eq_plot;
        if r.width < 2 || r.height < 2 {
            return None;
        }
        let across = (x.saturating_sub(r.x).min(r.width - 1) as f32 + 0.5) / r.width as f32;
        let down = (y.saturating_sub(r.y).min(r.height - 1) as f32 + 0.5) / r.height as f32;
        Some((across, (1.0 - 2.0 * down) * nori_core::dsp::CURVE_DB))
    }

    /// Band row `i` dragged to cell `x`, `y` on the curve.
    fn band_to(&mut self, i: usize, x: u16, y: u16) {
        let Some((at, db)) = self.on_curve(x, y) else { return };
        let rows = crate::settings_view::eq_rows(&self.prefs);
        match rows.get(i).and_then(|row| row.place(&self.prefs, at, db)) {
            Some(c) => self.cmds.push(c),
            None => self.dirty = false,
        }
    }

    /// A click on the parametric curve off its points: a band added there, and chosen.
    fn add_band_at(&mut self, x: u16, y: u16) {
        let Some((at, db)) = self.on_curve(x, y).filter(|_| self.prefs.eq_mode == nori_core::settings::EqMode::Parametric && self.prefs.eq_enabled) else {
            self.dirty = false;
            return;
        };
        let r = nori_core::settings::EQ_RANGES.gain;
        self.cmds.push(Cmd::Sound(SoundToolCmd::AddBand(nori_core::dsp::band_freq_at(at), ((db * 2.0).round() / 2.0).clamp(r.min, r.max))));
        // The new band's row: after the bands there are, where the pre-amp is now.
        let rows = crate::settings_view::eq_rows(&self.prefs);
        if let Some(at) = rows.iter().position(|r| matches!(r, crate::settings_view::EqRow::AutoPreamp)) {
            self.focus = Focus::Main;
            self.eq_sel.at = at;
        }
    }

    /// Opens a library's place, or shuffles the section shown.
    fn open_place(&mut self, place: Place) {
        match place {
            Place::Favorites => self.go(View::Favorites),
            Place::Downloads => self.go(View::Downloads),
            Place::History => self.go(View::History),
            Place::NewStation => {
                self.overlay = Some(Overlay::Input { title: format!("{} · {}", tr("New station"), tr("Name")), text: String::new(), secret: false, target: Target::StationName })
            }
            Place::Shuffle if self.view == View::Albums => self.cmds.push(Cmd::ShuffleAlbums),
            Place::Shuffle => self.cmds.push(Cmd::ShuffleSongs { starred: self.library.lists.songs_favorites, filter: self.library.lists.songs_kept() }),
        }
    }

    fn button(&mut self, b: Button) {
        match b {
            Button::Previous => self.do_action(Action::Previous),
            Button::Toggle => self.do_action(Action::TogglePlay),
            Button::Next => self.do_action(Action::Next),
            Button::Shuffle => self.do_action(Action::Shuffle),
            Button::Repeat => self.do_action(Action::Repeat),
            Button::Clear => self.clear_queue(),
            Button::JamAnswer(yes) => self.jam_answer(yes),
            Button::Keep => self.keep_queue(),
            Button::RestoreQueue => self.previous_queue(Cmd::RestoreQueue),
            Button::DismissQueue => self.previous_queue(Cmd::DismissQueue),
            Button::QueueSetting(i) => self.queue_setting(i),
            Button::Panel(p) => self.set_panel(p),
            Button::DevicePage(i) => self.device_page_open(i),
            Button::FollowLyrics => self.lyrics_sel = None,
            Button::Full => self.toggle_full(),
            Button::PlayAll => self.play_all(false),
            Button::ShuffleAll => self.play_all(true),
            Button::Star => self.star_page(),
            Button::Page(a) => self.page_act(a),
            Button::SaveMix => self.save_mix(),
            Button::CreateImport => self.import_create(),
            Button::Stats => self.do_action(Action::Stats),
            Button::ClearHistory => self.do_action(Action::ClearHistory),
            Button::StatsSource(i) => self.stats_choose(self.stats.period, nori_core::browse::StatsSource::ALL[i as usize]),
            Button::StatsRanking(rank) => self.stats.choose(rank),
            Button::StatsRow(i) => self.open_ranked(i),
            Button::StatsPeriod(i) => self.stats_choose(nori_core::browse::StatsPeriod::ALL[i as usize], self.stats.source),
            Button::Biography => {
                if let Some(Page::Artist { whole, .. }) = self.page_mut() {
                    *whole = !*whole;
                }
            }
            Button::AboutLink(i) => {
                let url = match self.page() {
                    Some(Page::Artist { about: Some(a), .. }) => about_links(a).get(i).map(|(_, u)| u.to_string()),
                    _ => None,
                };
                self.cmds.extend(url.map(Cmd::OpenLink));
            }
            Button::StarSong => {
                if let Some(s) = self.song.as_ref().filter(|_| self.rules.stars) {
                    let (id, listed) = (nori_core::Keyed::key(s), s.starred);
                    self.star(Starrable::Song, id, listed);
                }
            }
            Button::DownloadsMenu => self.do_action(Action::DownloadsMenu),
            Button::Help => self.do_action(Action::Help),
            Button::Connect => self.connect(AfterAdding::Remind),
            Button::LoginSignIn => self.connect(AfterAdding::SignIn),
            Button::LoginGuest => self.connect(AfterAdding::Guest),
            Button::LoginPlugins => self.plugins_alone(Alone::Plugins),
            Button::WelcomeRestore => self.overlay = Some(crate::settings_view::backup_asked(true)),
            Button::WelcomePair => self.setup_pair(),
            Button::PairRole(role) => self.pair_role(role),
            Button::WelcomeContinue => self.welcome_on(WelcomeEvent::Continue),
            Button::SetupBack => self.setup_back(),
            Button::SetupSkip => self.setup_next(),
            Button::SetupContinue => self.setup_continue(),
            Button::SetupStart => self.setup_end(),
            Button::AddProfile => self.add_profile(),
            Button::Resume => self.take_offer(true),
            Button::Dismiss => self.take_offer(false),
            Button::CloseNotice => self.close_notice(),
            Button::SongsView(v) => self.songs_view_pick(v),
        }
    }

    fn click_row(&mut self, l: ListRef, i: usize, again: bool) {
        match l {
            ListRef::Picker => {
                if let Some(Overlay::Picker { sel, options, target, .. }) = &mut self.overlay {
                    let len = picker_visible_options(options, target).len();
                    sel.to(i, len);
                }
                self.overlay_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                return;
            }
            ListRef::Menu => {
                if let Some(Overlay::Menu { sel, lines, .. }) = &mut self.overlay {
                    sel.to(i, lines.len());
                }
                self.overlay_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                return;
            }
            ListRef::Lyrics => {
                self.lyrics_sel = Some((i, Instant::now()));
                if again {
                    self.lyrics_action(Action::Open);
                }
                return;
            }
            ListRef::Profiles => {
                self.login.on_list = true;
                self.login.sel.at = i;
                if again {
                    self.login_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                return;
            }
            ListRef::Providers => {
                self.login.on_list = false;
                self.login.choice.at = i;
                // The welcome's sources are picked with a click.
                if again || self.welcome() {
                    self.login_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                return;
            }
            ListRef::Setup => return self.setup_clicked(i),
            ListRef::Help => return,
            _ => {}
        }
        self.focus = l.focus();
        if let Some((sel, len)) = self.list() {
            sel.to(i, len);
        }
        // What has a page of its own and switches act on one click; songs on a second.
        let page = matches!(l, ListRef::Page | ListRef::Home) && !matches!(self.selected(), Some(Item::Song(..)));
        let settings_now = l == ListRef::Settings && self.settings.clicks_open();
        if again || l.opens_on_click() || page || settings_now {
            self.act_on_selected(Action::Open);
        }
    }
}

/// `col`'s position across `r`, 0 to 1.
fn share(r: Rect, col: u16) -> f32 {
    if r.width == 0 {
        return 0.0;
    }
    (col.saturating_sub(r.x) as f32 / r.width.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0)
}

impl Downloads {
    /// The next refresh: in a second while downloads run.
    fn refresh_at(&self) -> Option<Instant> {
        (!self.active.is_empty() || !self.queued.is_empty()).then(|| Instant::now() + Duration::from_secs(1))
    }

    /// Songs not downloaded yet: downloading, waiting or failed, listed or not.
    pub fn unfinished(&self) -> u32 {
        (self.active.len() + self.queued.len() + self.failed.len()) as u32 + self.queued_more + self.failed_more
    }

    /// Downloads page rows, narrowed by `self.kind` when picked: the queue (each list cut short, with how
    /// many more it holds, and Retry all over the failed songs), then what is kept.
    pub fn rows(&self) -> Vec<DownloadRow<'_>> {
        use nori_core::library::DownloadKind;
        let mut out = Vec::new();
        match self.kind {
            None => {
                // Those saved already are songs kept, which d asks to remove, not songs to stop.
                for (title, list, more, saved) in [(tr("Downloading"), &self.active, 0, self.saved as usize), (tr("Waiting"), &self.queued, self.queued_more, 0)] {
                    if list.is_empty() {
                        continue;
                    }
                    out.push(DownloadRow::Header(format!("{title} ({})", list.len() as u32 + more)));
                    out.extend((0..list.len()).map(|i| if i < saved { DownloadRow::Song(list, i, None) } else { DownloadRow::Queued(list, i) }));
                    if more > 0 {
                        out.push(DownloadRow::More(more));
                    }
                }
                if !self.failed.is_empty() {
                    out.push(DownloadRow::Header(format!("{} ({})", tr("Failed"), self.failed.len() as u32 + self.failed_more)));
                    out.push(DownloadRow::RetryAll);
                    for i in 0..self.failed.len() {
                        let failure = self.failures.get(i).copied().flatten().unwrap_or(nori_core::transfers::DownloadFailure::Other);
                        out.push(DownloadRow::Song(&self.failed, i, Some(failure)));
                    }
                    if self.failed_more > 0 {
                        out.push(DownloadRow::More(self.failed_more));
                    }
                }
                if !self.stored.songs.is_empty() {
                    out.push(DownloadRow::Header(format!("{} ({})", tr("Songs"), self.stored.songs.len())));
                    out.extend((0..self.stored.songs.len()).map(|i| DownloadRow::Song(&self.stored.songs, i, None)));
                }
                if !self.stored.playlists.is_empty() {
                    out.push(DownloadRow::Header(format!("{} ({})", tr("Playlists"), self.stored.playlists.len())));
                    out.extend(self.stored.playlists.iter().map(DownloadRow::Playlist));
                }
                if !self.stored.albums.is_empty() {
                    out.push(DownloadRow::Header(format!("{} ({})", tr("Albums"), self.stored.albums.len())));
                    out.extend(self.stored.albums.iter().map(DownloadRow::Album));
                }
            }
            Some(DownloadKind::Albums) => out.extend(self.stored.albums.iter().map(DownloadRow::Album)),
            Some(DownloadKind::Artists) => out.extend(self.stored.artists.iter().map(DownloadRow::Artist)),
            Some(DownloadKind::Songs) => {
                for i in 0..self.stored.all_songs.len() {
                    out.push(DownloadRow::Song(&self.stored.all_songs, i, None));
                }
            }
            Some(DownloadKind::Playlists) => out.extend(self.stored.playlists.iter().map(DownloadRow::Playlist)),
        }
        out
    }
}

/// A downloads page row: a heading, album, artist, playlist, or song in its list (a failed one with why).
pub enum DownloadRow<'a> {
    Header(String),
    /// A song downloading or waiting.
    Queued(&'a [Song], usize),
    /// How many more a list cut short holds.
    More(u32),
    /// Queues every failed song again.
    RetryAll,
    Album(&'a Album),
    Artist(&'a Artist),
    Playlist(&'a Playlist),
    Song(&'a [Song], usize, Option<nori_core::transfers::DownloadFailure>),
}

/// How long a status note shows.
pub const NOTE_FOR: Duration = Duration::from_secs(4);
/// How often the line along the bottom reads what the downloads are doing, while they do something.
const WORK_EVERY: Duration = Duration::from_secs(1);

/// How long a pressed transport button or a stamped seal shows reversed.
pub const FLASH: Duration = Duration::from_millis(230);

/// The share sheet's item and choices: what it shares (its kind, source and id), named `title` over
/// `line`; `lasts` the place of the choice in [`nori_core::share::ShareLasts::ALL`]; `in_nori` for a link
/// that opens in nori; `busy` while the link is made.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareDraft {
    pub kind: nori_core::share::ShareKind,
    pub source: Option<String>,
    pub id: String,
    pub title: String,
    pub line: String,
    pub lasts: usize,
    pub downloads: bool,
    pub in_nori: bool,
    pub busy: bool,
}

impl ShareDraft {
    /// A sheet on the `kind` `id` of `source`, set as the core sets a link by default; `in_nori` as the
    /// sheet was last left (`StoredPrefs::share_in_nori`).
    pub fn new(kind: nori_core::share::ShareKind, source: Option<String>, id: String, title: String, line: String, in_nori: bool) -> ShareDraft {
        use nori_core::share::ShareLasts;
        let lasts = ShareLasts::ALL.iter().position(|l| *l == ShareLasts::default()).unwrap_or(0);
        ShareDraft { kind, source, id, title, line, lasts, downloads: false, in_nori, busy: false }
    }

    pub fn lasts(&self) -> nori_core::share::ShareLasts {
        nori_core::share::ShareLasts::ALL.get(self.lasts).copied().unwrap_or_default()
    }
}
