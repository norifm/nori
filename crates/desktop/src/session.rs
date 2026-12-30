//! The open server profile (nori-host's session), its reports worded as [`Msg`]s for the UI thread, and
//! the pages' reads.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use nori_core::cache_policy::{Page, Read};
use nori_core::lyrics_follow::LyricsNow;
use nori_core::remote::wire::DeviceKind;
use nori_core::search::SearchView;
use nori_core::settings::{HomeRow, SavedServer};
use nori_covers::loader::{Shown, Ticket};
use nori_covers::memory::Image;
use nori_engine::Event;
use nori_host::pages::{HomePart, PageAsk, PageFailed, PageGot};
use nori_host::session::{Chore, Note, Said, UpdateFound};
pub use nori_host::Fetch;
use nori_look::cover::CoverColours;
use nori_output_cpal::CpalOutput;

use crate::i18n_gen::tr;
use crate::words::{net_error, songs};
use crate::AppWindow;

pub use nori_core::transport::block_on;

pub enum PlaylistInput {
    Songs(Vec<nori_core::Song>),
    Album(String, Option<String>),
    Folder(String, Option<String>),
}

pub struct Picker {
    pub songs: Vec<nori_core::Song>,
    pub choices: Vec<nori_core::menus::PlaylistChoice>,
}

/// Cover draw size. Large and hero covers also get their page colours derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverSize {
    Card,
    Large,
    Hero,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CoverKey {
    pub id: String,
    pub size: CoverSize,
}

pub struct PlaylistPicture {
    pub png: Vec<u8>,
    pub pixels: Vec<u8>,
}

/// The side icons are decoded at.
pub const ICON_SIDE: u32 = 96;

/// Messages from other threads to the UI thread.
pub enum Msg {
    /// The network is back: the page that failed is read again.
    NetworkBack,
    #[cfg(unix)]
    PickOutput(String),
    #[cfg(unix)]
    OutputPicker,
    AudioOutputs(Vec<String>),
    #[cfg(target_os = "macos")]
    WidgetOpen(crate::macos_widgets::WidgetRoute),
    Engine(Event),
    PlaylistPicture(u64, Option<Result<PlaylistPicture, nori_covers::PictureError>>),
    /// Session `id` opened on its own thread ([`Session::open`]), or why it did not.
    Opened(u64),
    /// A settings chore ended: the sizes Settings shows are read again.
    ChoreDone,
    /// The picture picked for profile `id`'s circle, as kept (`nori_covers::profile_picture_file_kept`).
    PicturePicked { id: String, picked: Result<String, nori_covers::PictureError> },
    Data(Req, Result<Data, String>),
    /// Folders the Folders tree read ahead ([`Session::read_ahead`]), each by source and id; None for one
    /// that could not be read.
    FolderAhead(Vec<(Option<String>, String, Option<Box<nori_core::Directory>>)>),
    /// A decoded cover, with page colours for large sizes.
    /// A cover's picture, or one standing in for it while it comes.
    Cover { key: CoverKey, image: Arc<Image>, colours: Option<Box<CoverColours>>, shown: Shown },
    /// The cover could not be had.
    NoCover(CoverKey),
    Search(SearchView),
    Lyrics(LyricsNow),
    Facts(Box<crate::settings::Facts>),
    Note { text: String, error: bool },
    /// What a link named, read for import `serial` (`Handle::playlist_link_read`).
    ImportRead(u32, Result<nori_core::m3u::LinkRead, nori_core::transport::NetError>),
    /// The songs found for the page of import `serial` from the given place on.
    ImportMatched(u32, u32, Result<nori_core::m3u::LinkMatches, nori_core::transport::NetError>),
    /// An import was made a playlist, or its songs added to one: what is said and changed, if anything.
    ImportMade(u32, Result<Option<(String, PlaylistChange)>, nori_core::transport::NetError>),
    /// What syncing the imported playlist did (`Handle::playlist_import_update`).
    Synced(nori_core::Playlist, Result<nori_core::imported::ImportUpdated, nori_core::transport::NetError>),
    /// Imported playlists synced by themselves: the playlists, and the one shown, are read again.
    Imported,
    /// The lists of a picked file (`m3u::playlist_file_read`).
    ImportFile(Vec<nori_core::m3u::ImportList>),
    /// What may stand in for row `.1` of import `serial`.
    StandIns(u32, usize, Result<Vec<nori_core::Song>, nori_core::transport::NetError>),
    /// The offline index was filled (said in these words): the page on screen read from it is read again.
    Indexed(String),
    /// A playlist write the server took, and what to say: the playlists are read again.
    Playlist { text: String, change: PlaylistChange },
    /// A radio station was added or deleted: the stations are read again.
    Stations,
    /// A playlist that did not take the songs, and why.
    PlaylistRefused(nori_core::menus::PlaylistRefusal),
    /// A playlist write that failed or was refused: the page shown may already show it, so it is read again.
    PlaylistUnchanged(PlaylistChange),
    /// A note with a button, answered with [`nori_host::session::Handle::curve_answer`].
    Ask { text: String, action: String, arrival: u64 },
    /// A newer nori is out: a note whose button opens its release `page`.
    Update { version: String, page: String },
    Installer(nori_core::update::AppUpdate),
    UpdateProgress(Arc<nori_engine::Cancel>, crate::update::Progress),
    /// Downloaded songs to offer an analysis: asked in a dialog, answered with
    /// [`nori_host::session::Handle::analyse_downloads`].
    AnalysisOffer(nori_core::automix::AnalysisOffer),
    /// Downloading some songs asks first ([`nori_host::session::Said::DownloadAsk`]).
    DownloadAsk(u64, nori_core::transfers::DownloadAsk),
    /// The profile the sign-in form made, and what follows its opening when it was added.
    LoggedIn(Result<SavedServer, String>),
    /// A payment started on Stripe's checkout page, its address opened in the browser (None: nothing
    /// payable was chosen); or what to say of why not.
    SupportGiven(Result<Option<String>, String>),
    /// The support service told what this app has paid; the settings keep it.
    SupportRefreshed,
    /// The monthly payment stopped (the months it paid for) or was kept going (None); or what to say of why
    /// not. The settings keep what changed.
    SupportMonthly(Result<Option<u32>, String>),
    /// The account's sign-in answered.
    SignedIn(nori_core::providers::SignInResult),
    /// The account signed out, off the UI thread: a plugin answers behind its other calls.
    SignedOut,
    /// A scrobbling account for profile `profile` signed in, or why not.
    ScrobblerSignedIn { profile: String, account: Result<nori_core::settings::SavedScrobbler, String> },
    /// The token to allow on a scrobbling service's page, and that page, or why there is none.
    ScrobblerApproval(Result<nori_core::scrobblers::ScrobblerApproval, String>),
    /// The sign-in window (its process id) came back on a signed-in page, and the core's answer.
    SignInWindowDone(u32, Result<Option<nori_core::providers::SignInResult>, nori_sign_in_window::NoWindow>),
    SignInBrowserFailed(String),
    /// The `code`th code sign-in's code came, or expired.
    CodeStep { code: u32, event: nori_core::providers::flow::SignInEvent },
    /// Provider plugin `plugin` asks for its sign-in page at `url`, for its account of profile `profile`.
    PluginSignIn { plugin: String, profile: String, url: String },
    /// A headphone's AutoEQ curve as preset text (None: AutoEQ has none for it), by the headphone's name.
    AutoEqCurve(nori_core::profiles::OutputArrival, String, Result<Option<String>, String>),
    /// The AutoEQ list was fetched again, or could not be.
    AutoEqList(Result<(), String>),
    Reachable(Result<(), String>),
    /// The other devices or the jam changed (remote control, jams).
    Remote,
    /// A plugin's cast started, changed or ended.
    Cast,
    /// The jam asked for opened, or why not.
    Jam(Result<(), nori_core::remote::JamError>),
    /// This computer is to be asked, once after the update that made devices pair (`Client::moved_notice`).
    Moved,
    /// The first run's preview covers, decoded (`setup::decode_covers`).
    SetupCovers(Vec<Vec<u8>>),
    /// A plugin picked on the welcome installed and on, or not.
    WelcomeInstalled { plugin: String, on: bool },
    /// Someone's jam joined (what the guest profile signs in with), or why not.
    Joined(Result<nori_core::remote::JamPass, String>),
    /// The jam this guest is in ended (its host's name, if seen).
    JamEnded(Option<String>),
    /// Another device set the volume (0 to 1).
    Volume(f32),
    /// A heart changed, here or on another device.
    Starred,
    /// Downloads or the work on saved songs started: the progress card follows them.
    Working,
    /// The profile in use keeps another picture of its account.
    Pictured,
    /// The playing device's own equalizer changed (crate::onboard).
    OnboardEq(nori_core::onboard_eq::controller::OnboardView),
    /// What plugins override of the settings changed.
    Overridden,
    /// The profile's rules came after it opened.
    Rules,
    /// A sync of the library started or ended.
    Syncing,
    /// Those the signed-in account may act as, its own first; empty when it is only itself or they could
    /// not be read.
    Identities(Vec<nori_core::providers::Identity>),
    /// The account acts as another of them now, or why not.
    IdentityChosen(Result<(), String>),
    /// The share sheet's link, to copy; None when none was made.
    Shared(Option<String>),
    /// Where a nori link nori was opened with leads (`Client::shared_at`).
    SharedAt(nori_core::share::SharedAt),
    Choices(u64, Result<Picker, nori_core::transport::NetError>),
    /// A queue another device or app left on the server, worth offering here, or none.
    Offer(Option<nori_core::library::QueueOffer>),
    /// A plugin installed (its id), or why not.
    PluginInstalled(Result<String, nori_plugins::Refusal>),
    /// A plugin's install sheet, or why it can't be installed.
    PluginPreview(Result<nori_plugins::PluginPreview, nori_plugins::Refusal>),
    /// The plugins' lines in song `song`'s details.
    MixPicture { request: u64, picture: Option<Box<crate::mix_view::Picture>> },
    SongInfo { song: String, groups: Vec<nori_plugins::InfoGroup> },
    /// The plugins' lines under the player's output, asked for song `song`.
    PlayerStatus { song: Option<nori_core::ItemKey>, lines: Vec<String> },
    /// A plugin's still sleeve's address for song `song`, to fetch.
    Artwork { song: nori_core::ItemKey, url: String },
    /// A plugin's moving cover for `song`, which plays while the sleeve shows.
    Loop { song: nori_core::Song, artwork: nori_plugins::Artwork },
    /// A frame of the moving cover of song `song`.
    LoopFrame { song: nori_core::ItemKey },
    /// The moving cover of `song` failed; with a status, its plugin hears it.
    LoopFailed { song: nori_core::Song, artwork: nori_plugins::Artwork, status: Option<u16> },
    /// A plugin's still sleeve for song `song`, drawn as its cover in Now Playing.
    Sleeve { song: nori_core::ItemKey, image: Arc<Image> },
    /// Plugin `id`'s README.
    PluginReadme { id: String, blocks: Vec<nori_plugins::ReadmeBlock> },
    /// Plugin `id`'s icon as straight RGBA pixels, `session::ICON_SIDE` square, or that it has none.
    PluginIcon { id: String, pixels: Option<Vec<u8>> },
    /// What the plugin repos offer.
    PluginOffers(nori_plugins::Offers),
    /// A repo added from what was typed, or why not.
    RepoAdded(nori_plugins::RepoAdd),
    /// Plugin updates found: installed, or waiting for the user.
    PluginsUpdated(nori_plugins::Looked),
    /// What a plugin's page shows (its rows' lines, its assets), or the devices plugins control, changed.
    PluginsChanged,
    DownloadFolderPicked(crate::picker::Picked),
    DownloadLocationChecked(Option<PathBuf>, std::io::Result<u64>),
    DownloadLocationApplied(std::io::Result<()>),
    /// A backup saved, or why not.
    BackedUp(Result<(), nori_host::desktop::BackupFailure>),
    /// What a backup restored, or why it couldn't.
    Restored(Result<Box<nori_core::backup::Restored>, nori_host::desktop::BackupFailure>),
    /// A later launch named this server on its command line.
    ServerGiven(nori_host::GivenServer),
    /// nori was opened with this pairing code, jam invitation or link to a song, album or playlist: a
    /// link clicked outside it.
    LinkGiven(String),
    /// Sync changed the saved profiles, which the settings now keep.
    ProfilesSynced(nori_core::sync::ProfilesSynced),
    /// Where sync stands or the pairing changed.
    SyncChanged,
    /// Something happened in the group, to word.
    SyncEvent(nori_core::sync::SyncEvent),
    /// Install on Your devices is done.
    NeededInstalled,
    /// A sign-in here was to another account than the profile syncs with, named when known, and was
    /// signed out.
    OtherAccount(Option<String>),
    /// A message from the session with this id; dropped once another session is open.
    From(u64, Box<Msg>),
}

/// What a playlist write did, for the pages that show it.
pub enum PlaylistChange {
    Made,
    Changed(PageAsk),
    Deleted(PageAsk),
}

/// Sends [`Msg`]s to the UI thread: queued in the app's inbox, then the window is woken to drain it.
#[derive(Clone)]
pub struct Tx {
    inbox: mpsc::Sender<Msg>,
    ui: slint::Weak<AppWindow>,
}

impl Tx {
    pub fn new(ui: slint::Weak<AppWindow>) -> (Tx, mpsc::Receiver<Msg>) {
        let (inbox, rx) = mpsc::channel();
        (Tx { inbox, ui }, rx)
    }

    pub fn send(&self, m: Msg) {
        if self.inbox.send(m).is_ok() {
            let _ = self.ui.upgrade_in_event_loop(|ui| ui.invoke_messages_arrived());
        }
    }

    /// What the user chose in a picker; one that did not open is said.
    pub fn picked(&self, picked: crate::picker::Picked) -> Option<PathBuf> {
        picked.unwrap_or_else(|crate::picker::NoPicker| {
            self.send(Msg::Note { text: crate::words::no_picker().into(), error: true });
            None
        })
    }
}

/// A page read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Req {
    /// Home's "For you" and the shelves of these rows.
    Home(Vec<HomeRow>),
    FilteredHome(nori_core::home::HomeFilter),
    Page(PageAsk),
}

/// A page read's answer.
pub enum Data {
    Home(HomePart),
    Page(PageGot),
    Downloads(Box<nori_host::pages::Downloads>, Vec<Option<nori_core::transfers::DownloadFailure>>, nori_core::settings_pages::LibraryDownload, bool),
    /// What is on its way, and why each failed song failed.
    DownloadProgress(Box<nori_core::transfers::DownloadSections>, Vec<Option<nori_core::transfers::DownloadFailure>>, bool),
}

/// Desktop-only settings, stored as app values in the database.
pub mod own {
    pub use nori_host::desktop::own::{number, output, text};
    pub const VOLUME: &str = "desktop.volume";
    /// Output device name; empty for the system default.
    pub const DEVICE: &str = "desktop.device";
}

/// Logs `draft` in and keeps it, in use as `how` says (blocking).
pub fn check_login(root: &nori_host::desktop::Root, draft: SavedServer, how: nori_core::settings::SignIn) -> Result<SavedServer, String> {
    root.log_in(draft, how).map_err(|e| net_error(&e))
}

/// One open server profile; its messages come tagged with its id.
pub struct Session {
    #[cfg(unix)]
    pub local_api: Option<crate::local_api::Bridge>,
    #[cfg(target_os = "macos")]
    pub widgets: Option<crate::macos_widgets::Bridge>,
    pub id: u64,
    host: nori_host::session::Session,
    tx: Tx,
    ahead: Arc<Mutex<Ahead>>,
    /// Home's "For you" came: its placeholder is gone, so a read of another day brings all of Home at once.
    for_you: Arc<AtomicBool>,
}

/// The folders still to read ahead, by source and id, whether a thread is reading them, those read
/// already (a list asked again before the tree heard of the last answers names those again), and when
/// the tree was last used ([`Session::folders_used`]).
#[derive(Default)]
struct Ahead {
    queue: VecDeque<(Option<String>, String)>,
    reading: bool,
    read: HashSet<(Option<String>, String)>,
    used: Option<std::time::Instant>,
}

/// How long the Folders tree is left alone before folders are read ahead: a folder opened right after
/// another is unfolded finds the server free, not reading the one before it.
const AHEAD_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// How long answers read ahead gather before the window is told, so it redraws once for them: kept and
/// local folders answer in a millisecond, and a folder of a thousand is a thousand redraws of both panes
/// otherwise. A slower answer, from the server, goes on its own.
const AHEAD_GATHER: std::time::Duration = std::time::Duration::from_millis(50);

/// What is still to be read ahead is not read for a closed profile.
impl Drop for Session {
    fn drop(&mut self) {
        self.ahead.lock().unwrap_or_else(|e| e.into_inner()).queue.clear();
    }
}

impl std::ops::Deref for Session {
    type Target = nori_host::session::Session;

    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

impl Session {
    /// The id of the next session to open.
    pub fn next_id() -> u64 {
        static IDS: AtomicU64 = AtomicU64::new(0);
        IDS.fetch_add(1, Ordering::Relaxed)
    }

    /// Opens the profile as session `id` ([`Session::next_id`]) without touching the network, so an
    /// unreachable server still opens. `mpris`: the process's media controls, driven by this session
    /// while it is open. `output`: where it plays; None for the device the settings keep. Run off the
    /// window's thread: a damaged database is repaired as it opens.
    pub fn open(root: &nori_host::desktop::Root, profile: SavedServer, tx: Tx, mpris: Option<Arc<nori_mpris::Mpris>>, output: Option<nori_host::desktop::Output>, id: u64, sync: Arc<nori_core::sync::Syncing>) -> Result<Session, String> {
        let to = tx.clone();
        let out = Arc::new(move |s: Said| to.send(Msg::From(id, Box::new(worded(s)))));
        let settings = &root.app.settings;
        let o = nori_host::desktop::DesktopOpen {
            root,
            profile,
            output: output.unwrap_or_else(|| nori_host::desktop::Output::Card(own::output(settings, own::DEVICE))),
            volume: own::number(settings, own::VOLUME, 1.0),
            covers: Some(nori_covers::Config { memory_bytes: 0, kept_dir: Some(root.data().join("download-covers")), ..nori_covers::Config::new(root.data().join("covers")) }),
            offline: false,
            mpris,
            device: nori_core::remote::RemoteMe { name: nori_host::device_name(), kind: DeviceKind::Desktop },
            sync: Some(sync),
            out,
        };
        let host = nori_host::desktop::open(o)?;
        Ok(Session {
            #[cfg(unix)]
            local_api: crate::local_api::start(host.clone(), root.plugins().host.clone(), tx.clone(), id),
            #[cfg(target_os = "macos")]
            widgets: crate::macos_widgets::start(host.clone(), tx.clone(), id),
            id, host, tx,
            ahead: Arc::default(),
            for_you: Arc::default(),
        })
    }

    #[cfg(unix)]
    pub fn local_api_changed(&mut self, root: &nori_host::desktop::Root) {
        if root.app.settings.with_prefs(|p| p.local_api) != Some(true) {
            self.local_api = None;
        } else if self.local_api.is_none() {
            self.local_api = crate::local_api::start(self.host.clone(), root.plugins().host.clone(), self.tx.clone(), self.id);
        }
    }

    fn sender(&self) -> impl Fn(Msg) + Send + 'static {
        let (tx, id) = (self.tx.clone(), self.id);
        move |m| tx.send(Msg::From(id, Box::new(m)))
    }

    /// Reads a page: the cached answer first, then the server's if it differs.
    pub fn load(&self, req: Req) {
        let send = self.sender();
        match req.clone() {
            Req::FilteredHome(filter) => self.host.read_filtered_home(filter, move |r| {
                send(Msg::Data(req, r.map(|h| Data::Home(HomePart::Shelves(h))).map_err(|e| net_error(&e))))
            }),
            Req::Home(rows) => {
                let shown = self.for_you.clone();
                self.host.read_home(rows, true, !shown.load(Ordering::Relaxed), move |r| {
                    if matches!(r, Ok(HomePart::Mixes(_))) {
                        shown.store(true, Ordering::Relaxed);
                    }
                    send(Msg::Data(req.clone(), r.map(Data::Home).map_err(|e| net_error(&e))));
                });
            }
            Req::Page(ask) => {
                let core = self.host.core.clone();
                self.host.read_page(ask, move |r| {
                    let data = r.map(|got| match got {
                        PageGot::Downloads(d) => {
                            let failures = core.download_failures(d.sections.failed.iter().map(nori_core::Keyed::key).collect());
                            Data::Downloads(d, failures, core.library_download_mode(), core.auto_download_library())
                        }
                        PageGot::DownloadProgress(s) => {
                            let failures = core.download_failures(s.failed.iter().map(nori_core::Keyed::key).collect());
                            Data::DownloadProgress(s, failures, core.auto_download_library())
                        }
                        other => Data::Page(other),
                    });
                    send(Msg::Data(req.clone(), data.map_err(|e| page_failed(&e))));
                })
            }
        }
    }

    /// The Folders tree was used: reading ahead waits until it is left alone ([`AHEAD_AFTER`]).
    pub fn folders_used(&self) {
        self.ahead.lock().unwrap_or_else(|e| e.into_inner()).used = Some(std::time::Instant::now());
    }

    /// Reads `folders` (by source and id) in the background, in order and one at a time, in place of
    /// those still waiting from before, each answer coming as [`Msg::FolderAhead`]: the Folders tree
    /// learns which folders hold folders before they are opened. One at a time, so a long list costs the
    /// server no burst, only once the tree is left alone ([`Session::folders_used`]), and an empty list
    /// while a folder opened is read leaves the server to that read; folders folded away, or a tab left,
    /// are dropped by the next call. Kept a day ([`Client::folder_ahead`]).
    pub fn read_ahead(&self, folders: Vec<(Option<String>, String)>) {
        let mut ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        let ahead = &mut *ahead;
        ahead.queue = folders.into_iter().filter(|f| !ahead.read.contains(f)).collect();
        if ahead.reading || ahead.queue.is_empty() {
            return;
        }
        ahead.reading = true;
        let (state, client, send) = (self.ahead.clone(), self.client.clone(), self.sender());
        nori_host::spawn("nori-read-ahead", move || {
            let (mut gathered, mut since) = (Vec::new(), std::time::Instant::now());
            let tell = |gathered: &mut Vec<_>| {
                if !gathered.is_empty() {
                    send(Msg::FolderAhead(std::mem::take(gathered)));
                }
            };
            loop {
                let next = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(wait) = guard.used.and_then(|at| AHEAD_AFTER.checked_sub(at.elapsed())).filter(|w| !w.is_zero()) {
                        drop(guard);
                        tell(&mut gathered);
                        std::thread::sleep(wait);
                        continue;
                    }
                    let ahead = &mut *guard;
                    let next = std::iter::from_fn(|| ahead.queue.pop_front()).find(|f| !ahead.read.contains(f));
                    ahead.reading = next.is_some();
                    if let Some(f) = &next {
                        ahead.read.insert(f.clone());
                    }
                    next
                };
                let Some((source, id)) = next else { return tell(&mut gathered) };
                if gathered.is_empty() {
                    since = std::time::Instant::now();
                }
                let read = block_on(client.clone().folder_ahead(source.clone(), id.clone()));
                gathered.push((source, id, read.ok().flatten().map(Box::new)));
                if since.elapsed() >= AHEAD_GATHER {
                    tell(&mut gathered);
                }
            }
        });
    }

    /// Requests a cover at `px` square, with its page colours where `colours`, derived off this thread; its
    /// other rendition, when kept, stands in until it comes.
    pub fn cover(&self, key: CoverKey, px: u32, colours: bool) -> Option<Ticket> {
        let send = self.sender();
        self.host.cover(key.id.clone(), px, colours, move |image, colours, shown| {
            send(match image {
                Ok(image) => Msg::Cover { key: key.clone(), image, colours, shown },
                Err(_) => Msg::NoCover(key.clone()),
            });
        })
    }

    /// Remote control, while it is on: the other devices and moving the music between them.
    pub fn remote(&self) -> Option<Arc<nori_core::remote::Remote>> {
        self.host.remote()
    }

    /// Asks whether the notice after the update that made devices pair is owed; [`Msg::Moved`] says it is.
    pub fn moved_notice(&self) {
        let (client, send) = (self.client.clone(), self.sender());
        nori_host::spawn("nori-moved", move || {
            if client.moved_notice() {
                send(Msg::Moved);
            }
        });
    }

    /// Starts hosting a jam with the start sheet's `choice`; [`Msg::Jam`] says whether it opened.
    pub fn jam_open(&self, choice: crate::jam::Choice) {
        let (Some(r), send) = (self.remote(), self.sender()) else { return };
        nori_host::spawn("nori-jam", move || {
            let opened = block_on(r.clone().jam_open_with(choice.along, choice.ask_first));
            // Nobody has the invite before it shows: the settings are in place before anyone can join.
            if matches!(opened, Ok(Some(_))) {
                choice.apply(&r);
            }
            send(Msg::Jam(opened.map(drop)))
        });
    }

    pub fn playlist_choices(&self, serial: u64, input: PlaylistInput) {
        let (client, send) = (self.client.clone(), self.sender());
        nori_host::spawn("nori-choices", move || {
            let result = block_on(async {
                let songs = match input {
                    PlaylistInput::Songs(songs) => songs,
                    PlaylistInput::Album(id, source) => client.clone().album_songs_in(source, id).await?,
                    PlaylistInput::Folder(id, source) => Fetch::Folder(id, source).songs(&client).await?,
                };
                let choices = if songs.is_empty() { Vec::new() } else { client.playlist_choices(songs.clone()).await? };
                Ok(Picker { songs, choices })
            });
            send(Msg::Choices(serial, result));
        });
    }

    /// Searches the server (after a typing pause).
    pub fn search_server(&self, query: String) {
        self.host.search_server(query, net_error);
    }

    /// The server's next page of the search's `kind`, shown as it comes.
    pub fn search_more(&self, kind: nori_core::search::SearchKind) {
        self.host.search_more(kind);
    }

    /// Gathers [`Facts`](crate::settings::Facts) on a worker (asks the server for music folders).
    pub fn facts(&self) {
        let (core, client, store, db, send) = (self.core.clone(), self.client.clone(), self.store.clone(), self.db.clone(), self.sender());
        let cover_bytes = self.covers.as_ref().map_or(0, |l| l.disk_bytes());
        nori_host::spawn("nori-facts", move || {
            let index = core.index_size().unwrap_or_default();
            // Every profile's: they share this computer's download folder.
            let listed = core.downloads_by_profile().unwrap_or_default();
            let all_download_songs = listed.iter().map(|p| p.files.len() as u32).sum();
            let profiles: Vec<(String, u64)> =
                listed.into_iter().map(|p| { let b = store.as_ref().map_or(0, |s| s.download_bytes_of(&p.files)); (p.profile, b) }).collect();
            let facts = crate::settings::Facts {
                has_downloads: core.has_downloads(),
                indexed: (index.songs, index.albums, index.artists),
                stream_bytes: store.as_ref().map_or(0, |s| s.cache_bytes()),
                cover_bytes,
                lyrics_bytes: core.lyrics_cache_bytes().max(0) as u64,
                download_bytes: profiles.iter().map(|p| p.1).sum(),
                all_download_songs,
                download_profiles: profiles,
                database_bytes: std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0),
                folders: Vec::new(),
                asked: false,
                devices: CpalOutput::devices(),
                device: own::text(&core.session.settings, own::DEVICE).unwrap_or_default(),
                syncing: false,
                library_progress: None,
                unsent: client.unsent().map_or((0, 0), |u| (u.waiting, u.dropped)),
                rules: core.rules(),
                advanced_output_open: false,
                current_output: String::new(),
                sync: Default::default(),
            };
            // What this computer knows shows at once; the server's folders once it answers.
            send(Msg::Facts(Box::new(facts.clone())));
            let folders = match block_on(client.read_now(Read::MusicFolders)) {
                Ok(Page::Folders { v }) => v.into_iter().map(|f| (f.name, f.id)).collect(),
                _ => Vec::new(),
            };
            send(Msg::Facts(Box::new(crate::settings::Facts { folders, asked: true, ..facts })));
        });
    }
}

/// Why a page has nothing, in words.
fn page_failed(e: &PageFailed) -> String {
    match e {
        PageFailed::Nothing => tr("The server sent nothing for this page").into(),
        PageFailed::Net(e) => net_error(e),
        PageFailed::NotDownloaded => tr("Album is no longer downloaded").into(),
        PageFailed::Stored(e) => e.to_string(),
        PageFailed::EmptyMix => tr("This mix has nothing in it yet").into(),
    }
}

/// A session's report as the UI thread takes it.
fn worded(s: Said) -> Msg {
    let note = |text: String, error: bool| Msg::Note { text, error };
    match s {
        Said::Engine(e) => Msg::Engine(e),
        Said::Lyrics(now) => Msg::Lyrics(now),
        Said::Search(v) => Msg::Search(v),
        Said::Reachable(r) => Msg::Reachable(r.map_err(|e| net_error(&e))),
        // Who waits in the jam is read with it.
        Said::Remote | Said::JamCalled(_) => Msg::Remote,
        Said::JamEnded { host } => Msg::JamEnded(host),
        Said::Volume(v) => Msg::Volume(v),
        Said::Starred => Msg::Starred,
        Said::Working => Msg::Working,
        Said::Pictured => Msg::Pictured,
        Said::NetworkBack => Msg::NetworkBack,
        Said::Overridden => Msg::Overridden,
        Said::OnboardEq(view) => Msg::OnboardEq(view),
        Said::Imported => Msg::Imported,
        Said::Rules => Msg::Rules,
        Said::Syncing => Msg::Syncing,
        Said::Update(found) => match found {
            UpdateFound::Installer(update) => Msg::Installer(update),
            UpdateFound::Newer { version, page } => Msg::Update { version, page },
            UpdateFound::Latest(latest) => note(crate::words::android_form(tr("You have the latest version (%1$s)"), &latest), false),
            UpdateFound::Failed(e) => note(crate::words::update_failed(&e), true),
        },
        Said::AnalysisOffer(o) => Msg::AnalysisOffer(o),
        Said::DownloadAsk(id, a) => Msg::DownloadAsk(id, a),
        // No computer says its network is metered: what comes instead only draws the downloads again.
        Said::DownloadMobile(..) => Msg::Working,
        Said::Curve { arrival, notice } => {
            let (text, action) = crate::words::curve_notice(&notice);
            Msg::Ask { text, action: action.into(), arrival }
        }
        Said::Note(n) => match n {
            Note::Queued { next, songs: n } => note(crate::words::queued(next, n as u64), false),
            Note::Asked(song) => note(tr("Asked the host for “{song}”").replace("{song}", &song), false),
            Note::NothingToPlay => note(tr("Nothing to play").into(), false),
            Note::SongsFailed(e) => note(tr("Could not load the songs: {why}").replace("{why}", &net_error(&e)), true),
            Note::NothingToPutBack => note(tr("Nothing to put back").into(), false),
            Note::Downloading(n) => note(crate::words::downloading(n as u64), false),
            Note::DownloadFailed(e) => note(tr("Could not download the library: {why}").replace("{why}", &e.to_string()), true),
            Note::StarFailed(e) => note(tr("Could not change the favorite: {why}").replace("{why}", &net_error(&e)), true),
            Note::Indexing => note(tr("Filling the offline index…").into(), false),
            Note::Indexed(t) => Msg::Indexed(tr("Offline index: {songs}").replace("{songs}", &songs(t.songs as usize))),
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
    }
}
