//! What the terminal and desktop clients share around their session: the app's queue session over its
//! settings, their own settings kept as app values, logging in, the sound card (cpal) and the session
//! opened over them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nori_core::settings_store::Settings;

use nori_core::settings::SavedServer;
use nori_core::transport::{block_on, NetError};
use nori_http::Http;
use nori_output_cpal::{CpalOutput, Volume};

use crate::session::{Open, Out, Session};
use crate::Level;

pub mod folder;
pub mod instance;
pub mod watch;

/// A calendar date, and whether the zone it is in lies south of the equator (the seasons turn half a year
/// later there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Today {
    pub month: u32,
    pub day: u32,
    pub southern: bool,
}

impl Today {
    /// The local date now, in the local time zone.
    pub fn now() -> Today {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let (month, day) = nori_look::theme::utc_date(now + nori_core::library::local_offset_s(now));
        let link = std::fs::read_link("/etc/localtime").map(|p| p.to_string_lossy().into_owned()).ok();
        Today { month, day, southern: zone(std::env::var("TZ").ok(), link).is_some_and(|z| nori_look::theme::southern(&z)) }
    }
}

/// The IANA time zone: `tz` (the `TZ` variable), else where `link` (`/etc/localtime`) points.
fn zone(tz: Option<String>, link: Option<String>) -> Option<String> {
    if let Some(tz) = tz.filter(|z| !z.is_empty()) {
        return Some(tz.trim_start_matches(':').to_string());
    }
    link?.split_once("zoneinfo/").map(|(_, z)| z.to_string())
}

/// Opens `url` in the system's browser.
pub fn open_in_browser(url: &str) {
    open_in_browser_then(url.into(), |_| {});
}

/// Opens a browser and reports whether the system accepted the request, off the UI thread.
pub fn open_in_browser_then(url: String, done: impl FnOnce(bool) + Send + 'static) {
    crate::spawn("nori-browser", move || done(launch_browser(&url)));
}

#[cfg(not(windows))]
fn launch_browser(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut command = std::process::Command::new(opener);
    command.arg(url);
    browser_accepted(command)
}

#[cfg(not(windows))]
fn browser_accepted(mut command: std::process::Command) -> bool {
    use std::process::Stdio;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn launch_browser(url: &str) -> bool {
    use std::ptr::null;
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if url.contains('\0') || !url.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) {
        return false;
    }
    let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: wide.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // The worker owns this COM apartment and the URL stays alive through the shell call.
    unsafe {
        if CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) < 0 {
            return false;
        }
        let opened = ShellExecuteExW(&mut request) != 0;
        CoUninitialize();
        opened
    }
}

/// What removing a profile leaves open.
#[derive(Debug, PartialEq)]
pub enum ProfileRemoved {
    /// The one in use stays as it was.
    Elsewhere,
    /// This one opens: another took over, or the group in use opens again without its removed member
    /// (`settings::in_use_remade`).
    Opens(Box<SavedServer>),
    /// It was the last.
    Last,
}

/// A desktop client's object graph root (as Kotlin's `Nori`): the queue session over the settings, which
/// every view reads, and the plugins installed under the data directory, opened at the first ask.
pub struct Root {
    pub app: Arc<nori_core::queue::Session>,
    data: PathBuf,
    plugins: OnceLock<Plugged>,
}

impl Root {
    pub fn new(data: &Path) -> Root {
        Root { app: Arc::new(nori_core::queue::Session::new(Settings::new())), data: data.into(), plugins: OnceLock::new() }
    }

    pub fn data(&self) -> &Path {
        &self.data
    }

    /// The client quits: its last writes are kept, and go from the database's log into its file.
    pub fn closed(&self) {
        self.app.settings.clone().checkpoint();
        self.app.settings.writer.flush();
    }

    /// Opens the settings kept under the data directory as the live ones. The client certificates and
    /// pictures no saved profile uses go now, before a form can import one.
    pub fn open_settings(&self) -> Result<nori_core::settings::StoredPrefs, nori_core::CoreError> {
        let prefs = self.app.settings.open(&crate::db_path(&self.data))?;
        if let Some(servers) = self.app.settings.saved_servers() {
            nori_core::cert::forget_unused_client_certs(&self.data.to_string_lossy(), servers.clone());
            nori_core::pictures::forget_unused_pictures(self.data.to_string_lossy().into(), servers);
        }
        Ok(prefs)
    }

    fn completed_downloads(&self) -> std::io::Result<Vec<String>> {
        // The queue's weak connection can expire when another profile's account sheet closes.
        // The app connection still sees every profile's downloads.
        let Some(db) = self.app.settings.app_db() else { return Ok(Vec::new()) };
        let db = db.lock();
        // The downloads table first appears when a profile opens.
        let has_table = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='downloads')";
        if !db.query_row(has_table, [], |r| r.get::<_, bool>(0)).map_err(std::io::Error::other)? {
            return Ok(Vec::new());
        }
        let profiles = nori_core::transfers::downloads_by_profile(&db).map_err(std::io::Error::other)?;
        drop(db);
        Ok(profiles.into_iter().flat_map(|p| p.files).collect())
    }

    /// Check the destination before asking about existing downloads.
    pub fn download_location(&self, parent: Option<&Path>) -> std::io::Result<u64> {
        self.check_download_folder(parent)?;
        Ok(self.completed_downloads()?.len() as u64)
    }

    fn check_download_folder(&self, parent: Option<&Path>) -> std::io::Result<()> {
        use std::{fs, io};
        let Some(parent) = parent else { return Ok(()) };
        if !parent.is_absolute() || !parent.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let folder = nori_engine::store::prepare_download_staging(&crate::music_dir(&self.data), parent)?;
        // The chosen folder and .nori-downloads hold the two new directory entries.
        #[cfg(unix)]
        for parent in folder.ancestors().skip(1).take(2) {
            fs::File::open(parent)?.sync_all()?;
        }
        let probe = folder.join(nori_core::settings::new_server_id());
        drop(fs::File::create_new(&probe)?);
        fs::remove_file(probe)
    }

    /// Record both locations before moving any file so an interrupted move stays playable.
    pub fn set_download_location(&self, parent: Option<&Path>, move_existing: bool) -> std::io::Result<()> {
        use std::io;
        self.check_download_folder(parent)?;
        let path = match parent {
            Some(p) => p.to_str().ok_or(io::ErrorKind::InvalidInput)?,
            None => "",
        };
        let names = if move_existing { self.completed_downloads()? } else { Vec::new() };
        if let Some(parent) = parent {
            nori_engine::store::prepare_download_folder(&crate::music_dir(&self.data), parent)?;
        }
        let settings = &self.app.settings;
        settings.edit_by_name("downloadFolder", path).ok_or(io::ErrorKind::InvalidInput)?;
        if !names.is_empty() {
            if !settings.download_location_saved() {
                return Err(io::Error::other("could not save the download location"));
            }
            nori_engine::Store::move_downloads(&crate::music_dir(&self.data), settings, &names)?;
        }
        Ok(())
    }

    /// Saved profile `id` showing the picture in the file at `from` on its circle, made square and kept
    /// under the data directory (`nori_covers::profile_picture_file_kept`).
    pub fn profile_picture_picked(&self, id: &str, from: &Path) -> Result<(), nori_covers::PictureError> {
        let name = nori_covers::profile_picture_file_kept(&self.data, id, from)?;
        crate::profile_picture_shown(&self.app.settings, id, name);
        Ok(())
    }

    /// The active profile's connections (its proxy, its server's headers and TLS; a group's members' each
    /// to their own server), or plain ones while no profile is saved: for what reaches the web outside a
    /// session, a jam joined or plugins before one opens.
    pub fn http(&self) -> Arc<Http> {
        let prefs = self.app.settings.current().unwrap_or_default();
        match prefs.active_server() {
            Some(profile) => Http::in_use(profile, &prefs.servers, &self.data),
            None => Http::new(),
        }
    }

    /// `profile`'s account apart from the session open, with a core and client of its own over the
    /// profile's own connections, so editing it opens nothing else; `pictured` hears its picture change.
    pub fn account(&self, profile: &SavedServer, pictured: Box<dyn Fn() + Send + Sync>) -> Result<crate::account::Account, String> {
        crate::account::Account::apart(self.app.clone(), self.plugins().kinds.clone(), Http::for_profile(profile, &self.data), &self.data, profile, pictured)
    }

    /// Removes saved profile `id` (`Settings::profile_remove`) and, once that is written, off this thread
    /// (a library is many rows), its rows in the database. Which profile takes over from the one in use is
    /// the core's (`settings::servers_removed`). An error when the removal couldn't be written: nothing
    /// changed.
    pub fn remove_profile(&self, id: &str) -> Result<ProfileRemoved, nori_core::CoreError> {
        let Some(changed) = self.app.settings.profile_remove(id.to_string())? else { return Ok(ProfileRemoved::Elsewhere) };
        self.forget(id);
        let prefs = changed.change.prefs;
        let after = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() };
        Ok(match prefs.active_server().cloned() {
            _ if !nori_core::settings::in_use_remade(changed.before, after) => ProfileRemoved::Elsewhere,
            Some(p) => ProfileRemoved::Opens(Box::new(p)),
            None => ProfileRemoved::Last,
        })
    }

    /// A visitor's profile left in use goes ([`nori_core::share::visit_over`]). Whether there was one.
    pub fn visit_over(&self) -> bool {
        nori_core::share::visit_over(&self.app.settings).inspect(|id| self.forget(id)).is_some()
    }

    /// The groups a move removed (`settings::servers_profile_placed`), once `nori_host::profile_placed` wrote
    /// it: their rows forgotten.
    pub fn groups_removed(&self, groups: &[String]) {
        groups.iter().for_each(|g| self.forget(g));
    }

    /// Removed profile `id`'s rows and downloads forgotten, off this thread.
    fn forget(&self, id: &str) {
        crate::forget_profile_later(&self.data, id.to_string(), self.app.settings.clone());
    }

    /// The plugins, laid over the settings, and the kinds of profile they and nori open.
    pub fn plugins(&self) -> &Plugged {
        self.plugins.get_or_init(|| {
            let watched = Arc::new(Watched::default());
            let host = nori_plugins::open(self.data.join("plugins"), self.app.settings.clone(), watched.clone());
            let _ = watched.plugins.set(Arc::downgrade(&host));
            // Watched only while an enabled plugin reaches devices or hears outputs connect (BlueZ and
            // IOBluetooth are how the desktop hears them); elsewhere plugins' Bluetooth is unsupported.
            #[cfg(target_os = "linux")]
            host.use_bluetooth(Arc::new(crate::bluez::Bluez::new(Arc::downgrade(&host))), true);
            #[cfg(target_os = "macos")]
            host.use_bluetooth(Arc::new(crate::macbt::MacBluetooth::new(Arc::downgrade(&host))), true);
            host.use_usb(crate::usb::port());
            host.onboard_eq(self.app.settings.clone(), watched.clone());
            let kinds = nori_core::providers::Kinds::with_plugins(host.clone());
            kinds.set_files(Arc::new(nori_core::local::Disk::folders()));
            Plugged { kinds, host, watched }
        })
    }

    /// Installs (or updates) the plugin package or folder at `file` and turns it on.
    pub fn install_plugin(&self, file: &Path) -> Result<(), String> {
        let host = &self.plugins().host;
        let installed = host.install(file).map_err(|e| format!("{}: {e:?}", file.display()))?;
        host.turn(installed.id.clone(), true);
        Ok(())
    }

    /// Looks for plugin updates at most once a day, off this thread, through the open profile's
    /// connection, and installs them unless they wait for the user; `done` hears what came of it, when
    /// any was found.
    pub fn update_plugins(&self, done: impl FnOnce(nori_plugins::Looked) + Send + 'static) {
        let host = self.plugins().host.clone();
        if !host.updates_due(nori_time::unix_ms()) {
            return;
        }
        crate::spawn("nori-plugin-update", move || {
            let looked = block_on(host.update(nori_time::unix_ms()));
            if looked != nori_plugins::Looked::default() {
                done(looked);
            }
        });
    }

    /// Saves a backup of the app's settings and plugins at `path`, sealed with `password`, off this
    /// thread; `done` hears how it went.
    pub fn make_backup(&self, path: PathBuf, password: String, done: impl FnOnce(Result<(), BackupFailure>) + Send + 'static) {
        let (host, settings) = (self.plugins().host.clone(), self.app.settings.clone());
        crate::spawn("nori-backup", move || {
            let made = nori_core::backup::make(&settings, &host, &password).map_err(BackupFailure::Backup);
            done(made.and_then(|file| std::fs::write(&path, file).map_err(|e| BackupFailure::WriteFile(e.to_string()))));
        });
    }

    /// Restores the backup at `path` with `password`, off this thread; `done` hears what came back, for
    /// the session to apply (`Session::backup_restored`).
    pub fn restore_backup(&self, path: PathBuf, password: String, done: impl FnOnce(Result<nori_core::backup::Restored, BackupFailure>) + Send + 'static) {
        let (host, settings) = (self.plugins().host.clone(), self.app.settings.clone());
        crate::spawn("nori-restore", move || {
            let file = crate::read_picked(&path).map_err(|e| BackupFailure::ReadFile(e.to_string()));
            done(file.and_then(|f| block_on(nori_core::backup::restore(&settings, &host, &f, &password)).map_err(BackupFailure::Backup)));
        });
    }

    /// Why plugins are off at this start, with the names of those nori stopped in; None after the first ask.
    pub fn safe_start(&self) -> Option<(nori_plugins::SafeStart, Vec<String>)> {
        let host = &self.plugins().host;
        let safe = host.take_safe_start()?;
        let names = match &safe {
            nori_plugins::SafeStart::Crashed { plugins } => {
                let cards = host.cards("en".into());
                plugins.iter().map(|id| cards.iter().find(|c| c.id == *id).map_or_else(|| id.clone(), |c| c.name.clone())).collect()
            }
            nori_plugins::SafeStart::AllOff => Vec::new(),
        };
        Some((safe, names))
    }

    /// Logs `draft` in, over its own connections, and keeps it, in use as `how` says, blocking
    /// ([`nori_core::providers::log_in`]).
    pub fn log_in(&self, draft: SavedServer, how: nori_core::settings::SignIn) -> Result<SavedServer, NetError> {
        block_on(nori_core::providers::log_in(&self.plugins().kinds, Http::for_profile(&draft, &self.data), &self.app.settings, draft, how))
    }
}

/// The client's own settings, kept as app values in the database under keys of its own.
pub mod own {
    use nori_core::settings_store::Settings;

    pub fn text(settings: &Settings, key: &str) -> Option<String> {
        settings.app_value(key).filter(|v| !v.is_empty())
    }

    /// The output device kept under `key`. A name an older version saved is kept as the output's name now.
    pub fn output(settings: &Settings, key: &'static str) -> Option<String> {
        let saved = text(settings, key)?;
        let Some(now) = nori_output_cpal::CpalOutput::renamed(&saved) else { return Some(saved) };
        settings.keep_app_value(key, now.clone());
        Some(now).filter(|n| !n.is_empty())
    }

    pub fn flag(settings: &Settings, key: &str, default: bool) -> bool {
        settings.app_value(key).map_or(default, |v| v == "true")
    }

    pub fn number(settings: &Settings, key: &str, default: f32) -> f32 {
        settings.app_value(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
}

/// Why a backup couldn't be made or restored: the backup's own reason, or its file's (the system's
/// words).
#[derive(Debug, Clone, PartialEq)]
pub enum BackupFailure {
    Backup(nori_core::backup::BackupError),
    ReadFile(String),
    WriteFile(String),
}

/// The plugin host, the kinds of profile it adds, and what hears from it.
pub struct Plugged {
    pub host: Arc<nori_plugins::Plugins>,
    pub kinds: Arc<nori_core::providers::Kinds>,
    pub watched: Arc<Watched>,
}

/// A plugin's notice, in its words.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub plugin: String,
    pub problem: bool,
    pub words: String,
}

/// Where a client takes the plugins' notices.
type Hears = Box<dyn Fn(Notice) + Send + Sync>;

/// Where a client opens a plugin's sign-in page: the plugin's id and the page's address.
type SignsIn = Box<dyn Fn(String, String, String) + Send + Sync>;

/// What a desktop client does with what plugins say: the open session takes the settings laid anew and
/// the plugins' controls; notices go to the client that hears them ([`Watched::hear`]), sign-in pages
/// to the one that opens them ([`Watched::sign_in_with`]); what they say of their rows is kept for their
/// pages ([`Watched::as_said`]), and commands go to D-Bus on Linux. The desktop has no wake: nothing starts it while it is closed.
#[derive(Default)]
pub struct Watched {
    session: std::sync::Mutex<Option<std::sync::Weak<crate::session::Parts>>>,
    plugins: std::sync::OnceLock<std::sync::Weak<nori_plugins::Plugins>>,
    heard: std::sync::Mutex<Option<Hears>>,
    /// Told when a plugin's page or the devices plugins control changed ([`Watched::on_changed`]).
    changed: std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// What plugins last said of their rows ([`Watched::as_said`]).
    said: std::sync::Mutex<Said>,
    /// mDNS for the plugins, while one browses.
    browsing: std::sync::Mutex<Option<Browsing>>,
    casts: std::sync::Mutex<Option<CastSeen>>,
    signs_in: std::sync::Mutex<Option<SignsIn>>,
    #[cfg(target_os = "linux")]
    commands: std::sync::Mutex<Option<nori_mpris::Commands>>,
}

/// What plugins said of their rows, by plugin and row: status rows' lines, and whether each row shows
/// and takes input.
#[derive(Default)]
struct Said {
    status: std::collections::HashMap<(String, String), String>,
    shown: std::collections::HashMap<(String, String), (bool, bool)>,
}

/// Where a client takes the cast's changes.
type CastSeen = Box<dyn Fn(Option<nori_plugins::Cast>) + Send + Sync>;

/// mDNS browsing for plugins, over mdns-sd's own thread: the kinds browsed.
struct Browsing {
    daemon: mdns_sd::ServiceDaemon,
    kinds: std::collections::BTreeSet<String>,
}

/// The view goes to the client through its session, as the engine's events do.
impl nori_core::onboard_eq::controller::OnboardListener for Watched {
    fn changed(&self, view: nori_core::onboard_eq::controller::OnboardView) {
        if let Some(s) = self.session() {
            (s.out)(crate::session::Said::OnboardEq(view));
        }
    }
}

impl Watched {
    /// Sends the plugins' notices to `to`, from whatever thread a plugin runs on.
    pub fn hear(&self, to: impl Fn(Notice) + Send + Sync + 'static) {
        *self.heard.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(to));
    }

    /// Tells `to` whenever what a plugin's page shows (its rows' lines, its assets) or the controlled
    /// devices changed, from whatever thread: the client reads them again.
    pub fn on_changed(&self, to: impl Fn() + Send + Sync + 'static) {
        *self.changed.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(to));
    }

    fn tell_changed(&self) {
        if let Some(to) = self.changed.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            to();
        }
    }

    /// `cards` as their pages draw them now: the rows their plugins hide left out, each status row's
    /// value the line it said last. What it returns are the rows that show but take no input now, by
    /// plugin and row.
    pub fn as_said(&self, cards: &mut [nori_plugins::PluginCard]) -> std::collections::HashSet<(String, String)> {
        let said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        let mut off = std::collections::HashSet::new();
        for c in cards {
            let key = |row: &str| (c.id.clone(), row.to_string());
            c.rows.retain(|r| said.shown.get(&key(&r.id)).is_none_or(|(shown, _)| *shown));
            for r in &mut c.rows {
                if let Some(line) = said.status.get(&key(&r.id)) {
                    r.value = Some(nori_plugins::Value::Text(line.clone()));
                }
                if said.shown.get(&key(&r.id)).is_some_and(|(_, enabled)| !enabled) {
                    off.insert(key(&r.id));
                }
            }
        }
        off
    }

    /// Tells `to` of each change of the cast running (None: it ended), for the output picker.
    pub fn hear_casts(&self, to: impl Fn(Option<nori_plugins::Cast>) + Send + Sync + 'static) {
        *self.casts.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(to));
    }

    /// Opens plugins' sign-in pages with `open` (the plugin, the profile whose account it signs in, the
    /// page; see [`crate::session::Handle::sign_in_account`]), from whatever thread a plugin runs on.
    pub fn sign_in_with(&self, open: impl Fn(String, String, String) + Send + Sync + 'static) {
        *self.signs_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(open));
    }

    fn session(&self) -> Option<crate::session::Handle> {
        self.session.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(std::sync::Weak::upgrade).map(crate::session::Handle::of)
    }

    /// Plugin `id`'s word `key` with `args` in its `{0}`, `{1}`…; the key itself where it has no such word.
    fn said(&self, id: &str, key: String, args: &[String]) -> String {
        let word = self.plugins.get().and_then(std::sync::Weak::upgrade).and_then(|p| p.word(id.into(), key.clone(), "en".into()));
        args.iter().enumerate().fold(word.unwrap_or(key), |line, (i, a)| line.replace(&format!("{{{i}}}"), a))
    }
}

impl nori_plugins::Client for Watched {
    fn layer_changed(&self, effect: u32) {
        if let Some(session) = self.session() {
            session.overrides_changed(effect);
        } else {
            // The welcome screen can change plugins before a profile opens.
            self.tell_changed();
        }
    }
    fn status(&self, id: String, row: String, words: String, args: Vec<String>) {
        let line = self.said(&id, words, &args);
        self.said.lock().unwrap_or_else(|e| e.into_inner()).status.insert((id, row), line);
        self.tell_changed();
    }
    fn shown(&self, id: String, row: String, shown: bool, enabled: bool) {
        self.said.lock().unwrap_or_else(|e| e.into_inner()).shown.insert((id, row), (shown, enabled));
        self.tell_changed();
    }
    fn notice(&self, id: String, problem: bool, words: String, args: Vec<String>) {
        let words = self.said(&id, words, &args);
        nori_core::alog::info(&format!("plugin {id} says{}: {words}", if problem { " (a problem)" } else { "" }));
        if let Some(to) = self.heard.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            to(Notice { plugin: id, problem, words });
        }
    }
    fn devices_changed(&self) {
        if let Some(s) = self.session() {
            s.outputs_changed();
        }
        self.tell_changed();
    }

    fn browse(&self, kind: String, on: bool) {
        let mut b = self.browsing.lock().unwrap_or_else(|e| e.into_inner());
        let ty = format!("{kind}.local.");
        if !on {
            if let Some(browsing) = b.as_mut() {
                let _ = browsing.daemon.stop_browse(&ty);
                browsing.kinds.remove(&kind);
                if browsing.kinds.is_empty() {
                    let _ = browsing.daemon.shutdown();
                    *b = None;
                }
            }
            return;
        }
        if b.is_none() {
            let Some(daemon) = crate::remote::mdns_daemon() else { return };
            *b = Some(Browsing { daemon, kinds: Default::default() });
        }
        let browsing = b.as_mut().expect("made");
        let (Ok(events), Some(plugins)) = (browsing.daemon.browse(&ty), self.plugins.get().cloned()) else { return };
        browsing.kinds.insert(kind.clone());
        crate::spawn("nori-plugin-mdns", move || {
            while let Ok(e) = events.recv() {
                let Some(p) = plugins.upgrade() else { return };
                match e {
                    mdns_sd::ServiceEvent::ServiceResolved(s) => {
                        let Some(ip) = crate::remote::address_of(&s) else { continue };
                        let name = s.fullname.strip_suffix(&format!(".{ty}")).unwrap_or(&s.fullname).to_string();
                        let txt = s.txt_properties.iter().map(|t| nori_plugins::TxtEntry { key: t.key().to_string(), value: t.val_str().to_string() }).collect();
                        p.discovered(kind.clone(), nori_plugins::Service { name, host: ip.to_string(), port: s.port, txt });
                    }
                    mdns_sd::ServiceEvent::SearchStopped(_) => return,
                    _ => {}
                }
            }
        });
    }

    /// The desktop holds no lock for multicast.
    fn multicast(&self, _: bool) {}

    fn cast(&self, cast: Option<nori_plugins::Cast>) {
        if let Some(s) = self.session() {
            s.cast_changed(cast.as_ref());
        }
        if let Some(to) = self.casts.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            to(cast);
        }
    }
    fn control(&self, control: nori_plugins::Control) {
        if let Some(s) = self.session() {
            s.plugin_control(control);
        }
    }
    /// The desktop holds no Wi-Fi lock.
    fn streaming(&self, _: bool) {}
    fn pressed(&self, press: nori_core::deciders::Press) {
        if let Some(s) = self.session() {
            s.pressed(press);
        }
    }
    fn sign_in(&self, id: String, profile: String, url: String) -> bool {
        let opens = self.signs_in.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(open) = opens.as_ref() {
            open(id, profile, url);
        }
        opens.is_some()
    }
    fn wake(&self, _: Vec<nori_plugins::WakeEvent>) {}
    /// Linux: `fm.nori.Commands` on the session bus while any plugin has commands.
    fn commands(&self, commands: Vec<nori_plugins::Command>) {
        #[cfg(target_os = "linux")]
        {
            let mut held = self.commands.lock().unwrap_or_else(|e| e.into_inner());
            *held = None;
            let plugins = self.plugins.get().cloned();
            if !commands.is_empty() {
                let run = move |plugin: String, command: String| {
                    if let Some(p) = plugins.as_ref().and_then(std::sync::Weak::upgrade) {
                        p.command(nori_plugins::Command { plugin, command });
                    }
                };
                *held = nori_mpris::Commands::start(Box::new(run)).map_err(|e| nori_core::alog::info(&format!("plugin commands: {e}"))).ok();
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = commands;
    }
    /// A desktop's screen is on while it runs.
    fn watch_screen(&self, _: bool) {}
    /// Its line is read again with the page ([`nori_plugins::Plugins::assets`]).
    fn asset(&self, _: String, _: String, _: nori_plugins::AssetState) {
        self.tell_changed();
    }
    /// No notification here: MPRIS has no buttons of a player's own.
    fn buttons_changed(&self) {}
    fn last_exit(&self) -> nori_plugins::LastExit {
        nori_plugins::LastExit::Unknown
    }
    fn asks_before_updates(&self) -> bool {
        crate::store_build()
    }
}

/// Where a desktop session's music goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// The sound card by name; None for the system's default.
    Card(Option<String>),
    /// Nowhere, at real time ([`nori_engine::WavOutput::silent`]): no sound card opens. A device test's
    /// peer on the computer the test runs on.
    Silent,
}

/// The output `to`, at the level `volume` sets.
fn card(to: &Output, volume: Volume) -> Box<dyn nori_engine::AudioOutput> {
    match to {
        Output::Card(Some(name)) => Box::new(CpalOutput::with_device(name).with_volume(volume)),
        Output::Card(None) => Box::new(CpalOutput::new().with_volume(volume)),
        Output::Silent => Box::new(nori_engine::WavOutput::silent()),
    }
}

/// A desktop session's opening.
pub struct DesktopOpen<'a> {
    pub root: &'a Root,
    pub profile: SavedServer,
    pub output: Output,
    /// 0 to 1.
    pub volume: f32,
    pub covers: Option<nori_covers::loader::Config>,
    pub offline: bool,
    /// The process's media controls, driven by this session while it is open.
    pub mpris: Option<Arc<nori_mpris::Mpris>>,
    /// This client, as my other devices and a jam list it.
    pub device: nori_core::remote::RemoteMe,
    /// The client's sync, whose group room reaches my devices.
    pub sync: Option<Arc<nori_core::sync::Syncing>>,
    pub out: Out,
}

/// A session a client opens on a thread of its own, so a slow open (its database repaired as its core
/// opens) never holds the client's thread. What the session says before the client takes it is kept for
/// it, in order; `then` is what the client does once it is open.
pub struct Opening<M, T> {
    id: u64,
    pub then: T,
    early: Vec<M>,
}

/// An open that finished ([`Opening::finished`]).
pub enum Opened<S, M, T> {
    /// The one being opened, with what it said meanwhile.
    Taken { session: S, then: T, early: Vec<M> },
    /// One another open took the place of: to be closed, off the client's thread.
    Stale(S),
}

impl<M, T> Opening<M, T> {
    /// Session `id` is opening.
    pub fn new(id: u64, then: T) -> Opening<M, T> {
        Opening { id, then, early: Vec::new() }
    }

    /// `said` by session `id`: kept while `opening` is that session's, else given back.
    pub fn keep(opening: &mut Option<Opening<M, T>>, id: u64, said: M) -> Option<M> {
        match opening {
            Some(o) if o.id == id => {
                o.early.push(said);
                None
            }
            _ => Some(said),
        }
    }

    /// Session `id` opened as `session`: taken when `opening` waits for it, which then ends.
    pub fn finished<S>(opening: &mut Option<Opening<M, T>>, id: u64, session: S) -> Opened<S, M, T> {
        match opening.take_if(|o| o.id == id) {
            Some(o) => Opened::Taken { session, then: o.then, early: o.early },
            None => Opened::Stale(session),
        }
    }
}

/// The client's openings, one at a time: every session shares the app's queue, media keys and plugins, so one
/// that another took the place of is closed before the next opens.
pub struct Openings<S> {
    /// The last asked for.
    wanted: AtomicU64,
    turn: Mutex<()>,
    /// The one that opened, until the client takes it.
    done: Mutex<Option<(u64, Result<S, String>)>>,
}

impl<S> Default for Openings<S> {
    fn default() -> Self {
        Openings { wanted: AtomicU64::new(0), turn: Mutex::new(()), done: Mutex::new(None) }
    }
}

impl<S: Send + 'static> Openings<S> {
    /// Opens session `id` with `open` on a thread of its own and calls `told` once [`Openings::take`] has it;
    /// one that another was asked for after is given to `close`.
    pub fn start(self: &Arc<Self>, id: u64, open: impl FnOnce() -> Result<S, String> + Send + 'static, close: impl Fn(S) + Send + 'static, told: impl FnOnce() + Send + 'static) {
        fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
            m.lock().unwrap_or_else(|e| e.into_inner())
        }
        self.wanted.store(id, Ordering::SeqCst);
        let me = self.clone();
        crate::spawn("nori-open", move || {
            let _turn = lock(&me.turn);
            let wanted = || me.wanted.load(Ordering::SeqCst) == id;
            // Turns come in any order: what is done by now may be the one that took this one's place.
            if !wanted() {
                return;
            }
            let left = lock(&me.done).take();
            if let Some((_, Ok(left))) = left {
                close(left);
            }
            // A panic opening it is logged by the hook, and leaves the first screen rather than none.
            let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(open)).unwrap_or_else(|_| Err("it stopped opening".into()));
            match opened {
                Ok(s) if !wanted() => return close(s),
                opened => *lock(&me.done) = Some((id, opened)),
            }
            told();
        });
    }

    /// Session `id`, or why it did not open; None where another was asked for since, which closes it.
    pub fn take(&self, id: u64) -> Option<Result<S, String>> {
        if self.wanted.load(Ordering::SeqCst) != id {
            return None;
        }
        self.done.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(at, _)| *at == id).map(|(_, opened)| opened)
    }
}

/// Opens the profile on the sound card, over its own connections, without touching the network
/// ([`Session::open`]).
pub fn open(o: DesktopOpen) -> Result<Session, String> {
    if o.output == Output::Silent {
        nori_core::alog::info("output: silent, no sound card");
    }
    let level = Volume::default();
    let output = card(&o.output, level.clone());
    let set = level.clone();
    let volume = Level::new(o.volume, Some(Box::new(move |v| set.set(v))));
    let here = o.output.clone();
    let plugged = o.root.plugins();
    let http = Http::in_use(&o.profile, &o.root.app.settings.prefs(|p| p.servers.clone()), o.root.data());
    let session = Session::open(Open {
        queue: o.root.app.clone(),
        data: o.root.data(),
        member_net: Arc::new(http.member_net()),
        retake: Arc::new(http.retaking(o.root.data())),
        http,
        profile: o.profile,
        output,
        volume,
        memory_mb: 256,
        covers: o.covers,
        offline: o.offline,
        mpris: o.mpris,
        device: o.device,
        discovery: None,
        sync: o.sync,
        tasks: crate::tasks(),
        keeps_music: true,
        decoders: Default::default(),
        out: o.out,
        kinds: plugged.kinds.clone(),
    })?;
    *plugged.watched.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.weak());
    // A plugin's cast takes the music, and the sound card gets it back, at its volume, when it ends.
    let engine = Arc::downgrade(&session.engine);
    let (core, covers) = (session.core.clone(), session.covers.clone());
    plugged.host.set_cards(Box::new(move |to| {
        let Some(engine) = engine.upgrade() else { return };
        match to {
            nori_plugins::Card::Sink(sink) => {
                let (queue, core, covers) = (core.session.clone(), core.clone(), covers.clone());
                let cover = covers.map(|c| {
                    Box::new(move |art: &str, size: u32| {
                        let mut file = Vec::new();
                        let address = core.cover_address(art.to_string(), nori_core::covers::cover_rendition(size))?;
                        c.kept(&address, &mut file).then_some(file)
                    }) as nori_engine::core::CoverFile
                });
                let shows = Arc::new(nori_engine::core::QueueShows { queue, cover });
                let (out, offload) = nori_engine::cast::card(sink, Some(shows));
                engine.set_card(out, offload, true)
            }
            nori_plugins::Card::Here => engine.set_card(card(&here, level.clone()), None, false),
            nori_plugins::Card::Elsewhere { playing, position_ms } => engine.play_elsewhere(playing, position_ms.map(|ms| ms as i64)),
            nori_plugins::Card::Back => engine.come_back(),
        }
    }));
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_location_moves_only_completed_downloads_when_asked() {
        let home = nori_testdir::TempDir::new("change-location");
        let root = Root::new(home.path());
        root.open_settings().unwrap();
        let db = nori_core::db::open(&crate::db_path(home.path()), "a").unwrap();
        db.execute_batch("INSERT INTO downloads(server, id, ts, named, done) VALUES ('a','first',0,1,1),('b','second',0,1,1),('a','waiting',0,1,0)").unwrap();
        let db = Arc::new(parking_lot::Mutex::new(db));
        root.app.db.set(&db);
        let store = nori_engine::Store::open_for(crate::music_dir(home.path()), root.app.settings.clone()).unwrap();
        let names = root.completed_downloads().unwrap();
        assert_eq!(names.len(), 2);
        for name in &names {
            std::fs::write(store.download_path(name), name).unwrap();
        }
        let original = store.download_dir();
        let card = home.join("card");
        std::fs::create_dir(&card).unwrap();
        assert_eq!(root.download_location(Some(&card)).unwrap(), 2);
        root.set_download_location(Some(&card), false).unwrap();
        for name in &names {
            assert!(store.downloaded(name).unwrap().starts_with(&original));
        }
        root.set_download_location(None, false).unwrap();
        root.set_download_location(Some(&card), true).unwrap();
        for name in &names {
            let path = store.downloaded(name).unwrap();
            assert!(path.starts_with(&card));
            assert_eq!(std::fs::read_to_string(path).unwrap(), *name);
        }
        // The move back still includes both profiles after the last profile connection closes.
        drop(db);
        assert_eq!(root.download_location(None).unwrap(), 2);
        root.set_download_location(None, true).unwrap();
        assert_eq!(store.download_dir(), original);
        for name in &names {
            assert_eq!(std::fs::read_to_string(store.download_path(name)).unwrap(), *name);
        }
    }

    #[test]
    fn moving_downloads_uses_each_profiles_metadata_and_keeps_replacements() {
        let home = nori_testdir::TempDir::new("visible-move");
        let root = Root::new(home.path());
        root.open_settings().unwrap();
        let db = nori_core::db::open(&crate::db_path(home.path()), "a").unwrap();
        db.execute_batch("INSERT INTO downloads(server,id,ts,named,done,artist,album,title) VALUES
            ('a','1',0,1,1,'Artist','Album','Track'),('b','1',0,1,1,'Artist','Album','Track')").unwrap();
        drop(db);
        let store = nori_engine::Store::open_for(crate::music_dir(home.path()), root.app.settings.clone()).unwrap();
        let names = root.completed_downloads().unwrap();
        let card = home.join("card");
        std::fs::create_dir(&card).unwrap();
        for name in &names {
            std::fs::write(store.download_path(name), format!("fLaC{name}")).unwrap();
        }
        root.set_download_location(Some(&card), true).unwrap();
        let album = card.join("Artist").join("Album");
        let a = album.join("Track.flac");
        let b = album.join("Track (2).flac");
        assert_eq!(store.downloaded(&names[0]), Some(a.clone()));
        assert_eq!(store.downloaded(&names[1]), Some(b.clone()));
        root.set_download_location(None, true).unwrap();
        assert!(!a.exists() && !b.exists());
        for name in &names {
            assert_eq!(std::fs::read_to_string(store.download_path(name)).unwrap(), format!("fLaC{name}"));
        }
        root.set_download_location(Some(&card), true).unwrap();
        std::fs::write(&a, "a different file").unwrap();
        store.delete_downloads(&names).unwrap();
        assert_eq!(std::fs::read_to_string(a).unwrap(), "a different file");
        assert!(!b.exists());
    }

    #[test]
    fn download_folders_are_writable_and_separate_for_each_app() {
        let home = nori_testdir::TempDir::new("download-folders");
        let music = home.path().join("Music");
        std::fs::create_dir(&music).unwrap();
        for client in ["nori", "nori-terminal"] {
            let root = Root::new(&home.path().join(client));
            std::fs::create_dir(root.data()).unwrap();
            root.open_settings().unwrap();
            assert_eq!(root.download_location(Some(&music)).unwrap(), 0);
            root.set_download_location(Some(&music), false).unwrap();
            let store = nori_engine::Store::open_for(crate::music_dir(root.data()), root.app.settings.clone()).unwrap();
            let song = store.download_path("track");
            assert!(song.starts_with(&music));
            assert!(!song.exists(), "each app owns its downloads");
            std::fs::write(&song, client).unwrap();
            assert!(root.download_location(Some(&song)).is_err());
            assert_eq!(store.downloaded("track"), Some(song));
        }
    }

    /// The thread of an opening that another took the place of may get its turn only once that one is open.
    #[test]
    fn a_late_opening_leaves_the_one_after_it_open() {
        let openings = Arc::new(Openings::<&str>::default());
        let (told, tells) = std::sync::mpsc::channel();
        openings.start(2, || Ok("new"), |_| {}, move || told.send(()).unwrap());
        tells.recv_timeout(nori_testdir::STUCK).unwrap();
        // Its thread waits for its turn, asked for before the other.
        let turn = openings.turn.lock().unwrap();
        let (closed, closes) = std::sync::mpsc::channel();
        openings.start(1, || Ok("old"), move |s| closed.send(s).unwrap(), || {});
        openings.wanted.store(2, Ordering::SeqCst);
        drop(turn);
        assert_eq!(closes.recv_timeout(nori_testdir::STUCK), Err(std::sync::mpsc::RecvTimeoutError::Disconnected), "it closes nothing");
        assert_eq!(openings.take(2), Some(Ok("new")));
    }

    /// What a session says while it opens comes with it, in order; another session's is given back,
    /// and an open another took the place of is stale.
    #[test]
    fn an_opening_keeps_what_its_session_says_until_taken() {
        let mut opening = Some(Opening::new(1, "first"));
        assert_eq!(Opening::keep(&mut opening, 1, "a"), None);
        assert_eq!(Opening::keep(&mut opening, 0, "earlier"), Some("earlier"));
        match Opening::finished(&mut opening, 1, "one") {
            Opened::Taken { session, then, early } => assert_eq!((session, then, early), ("one", "first", vec!["a"])),
            Opened::Stale(_) => panic!("the open waited for is taken"),
        }
        // Another profile opens before the next one finishes.
        opening = Some(Opening::new(2, "second"));
        assert_eq!(Opening::keep(&mut opening, 2, "x"), None);
        opening = Some(Opening::new(3, "third"));
        assert_eq!(Opening::keep(&mut opening, 2, "from the replaced one"), Some("from the replaced one"));
        assert_eq!(Opening::keep(&mut opening, 3, "b"), None);
        assert_eq!(Opening::keep(&mut opening, 3, "c"), None);
        assert!(matches!(Opening::finished(&mut opening, 2, "two"), Opened::Stale("two")), "an open replaced");
        match Opening::finished(&mut opening, 3, "three") {
            Opened::Taken { session, then, early } => assert_eq!((session, then, early), ("three", "third", vec!["b", "c"])),
            Opened::Stale(_) => panic!("the open waited for is taken"),
        }
        assert!(opening.is_none());
        assert_eq!(Opening::keep(&mut opening, 2, "after"), Some("after"), "said once taken goes to the session");
    }

    /// The client certificates no saved profile uses go as the settings open, and none goes while the
    /// settings may not be the saved ones: a database nothing of which reads is repaired with its
    /// profiles lost, and says no profile has one.
    #[test]
    fn certificates_go_only_by_the_saved_profiles() {
        for (unreadable, kept) in [(false, false), (true, true)] {
            let dir = nori_testdir::TempDir::new("host-certs");
            if unreadable {
                std::fs::write(crate::db_path(dir.path()), vec![0x5a; 16384]).unwrap();
            }
            let cert = dir.join("certs").join("a1.p12");
            std::fs::create_dir_all(cert.parent().unwrap()).unwrap();
            std::fs::write(&cert, b"p12").unwrap();
            let root = Root::new(dir.path());
            root.open_settings().unwrap();
            assert_eq!(cert.exists(), kept, "an unreadable database: {unreadable}");
        }
    }

    /// After a quit the database's file alone, without its log, holds what the run wrote.
    #[test]
    fn a_quit_moves_the_log_into_the_file() {
        let dir = nori_testdir::TempDir::new("host-quit-checkpoint");
        let root = Root::new(dir.path());
        root.open_settings().unwrap();
        let alone = |copy: &str| -> Option<String> {
            let copy = dir.join(copy);
            std::fs::copy(crate::db_path(dir.path()), &copy).unwrap();
            let c = nori_core::db::open_app(&copy.to_string_lossy()).unwrap();
            c.query_row("SELECT (SELECT value FROM app_kv WHERE key='last')", [], |r| r.get(0)).unwrap()
        };
        root.app.settings.keep_app_value("last", "last".into());
        root.app.settings.writer.flush();
        assert_eq!(alone("before.db"), None, "only the log has it");
        root.app.settings.keep_app_value("last", "written as it quits".into());
        root.closed();
        assert_eq!(alone("closed.db").as_deref(), Some("written as it quits"));
    }

    #[cfg(unix)]
    #[test]
    fn browser_open_checks_the_launch_and_exit_status() {
        let _turn = crate::spawning();
        use std::process::Command;
        assert!(!browser_accepted(Command::new("nori-test-no-such-browser-opener")));
        for (status, accepted) in [("exit 0", true), ("exit 3", false)] {
            let mut command = Command::new("sh");
            command.args(["-c", status]);
            assert_eq!(browser_accepted(command), accepted);
        }
    }

    #[test]
    fn plugin_overrides_reach_the_client_before_a_profile_opens() {
        use nori_plugins::Client;
        let watched = Watched::default();
        let (tx, rx) = std::sync::mpsc::channel();
        watched.on_changed(move || tx.send(()).unwrap());
        watched.layer_changed(0);
        rx.try_recv().expect("settings changed without an active session");
    }

    #[test]
    fn a_plugins_page_shows_what_it_said_of_its_rows() {
        use nori_plugins::{Client, PluginCard, PluginRow, RowKind, Value};
        let w = Watched::default();
        w.status("p".into(), "state".into(), "Fine {0}".into(), vec!["now".into()]);
        w.shown("p".into(), "gone".into(), false, true);
        w.shown("p".into(), "dim".into(), true, false);
        let row = |id: &str| PluginRow { id: id.into(), kind: RowKind::Status, label: id.into(), options: Vec::new(), min: None, max: None, step: None, value: None, hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None };
        let mut cards = [PluginCard { id: "p".into(), version: "1.0.0".into(), name: "P".into(), about: None, enabled: true, repo: None, held: false, stopped: None, points: Vec::new(), overrides: Vec::new(), net: Vec::new(), server: false, any_host: None, lan: false, pipes: Vec::new(), pipes_asked: Vec::new(), package_id: None, bluetooth: false, usb: false, usb_writes: false, permissions: Vec::new(), hooks: Vec::new(), wakes: Vec::new(), commands: Vec::new(), cache_bytes: 0, asset_bytes: 0, rows: vec![row("state"), row("gone"), row("dim")] }];
        let off = w.as_said(&mut cards);
        let rows: Vec<(&str, Option<&Value>)> = cards[0].rows.iter().map(|r| (r.id.as_str(), r.value.as_ref())).collect();
        assert_eq!(rows, [("state", Some(&Value::Text("Fine now".into()))), ("dim", None)], "a hidden row is left out");
        assert_eq!(off, std::collections::HashSet::from([("p".to_string(), "dim".to_string())]));
    }

    #[test]
    fn the_zone_is_tz_else_the_localtime_link() {
        let link = || Some("/usr/share/zoneinfo/Australia/Sydney".to_string());
        assert_eq!(zone(None, link()).as_deref(), Some("Australia/Sydney"));
        assert_eq!(zone(Some(":Europe/Berlin".into()), link()).as_deref(), Some("Europe/Berlin"));
        assert_eq!(zone(Some(String::new()), link()).as_deref(), Some("Australia/Sydney"), "an empty TZ is unset");
        assert_eq!(zone(None, Some("/etc/UTC".into())), None);
    }

    #[test]
    fn a_plugins_notice_reaches_the_client_in_its_words() {
        let dir = nori_testdir::TempDir::new("host-plugin-notice");
        let watched = Arc::new(Watched::default());
        let host = nori_plugins::open(dir.path().join("plugins"), nori_core::settings_store::Settings::new(), watched.clone());
        let _ = watched.plugins.set(Arc::downgrade(&host));
        let id = host.install_from(nori_plugins::testing::fixture("").to_string_lossy().into_owned()).unwrap();
        host.turn(id, true);
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let into = heard.clone();
        watched.hear(move |n| into.lock().unwrap().push(n));
        let entry = host.menu_entries(nori_plugins::ItemKind::Song, "en".into()).remove(0);
        let song = nori_core::Song { title: "Blue".into(), ..Default::default() };
        block_on(host.run_menu(entry, nori_plugins::Items::Songs(vec![song]))).unwrap();
        assert_eq!(*heard.lock().unwrap(), [Notice { plugin: nori_plugins::testing::FIXTURE.into(), problem: false, words: "Count letters".into() }]);
    }
}
