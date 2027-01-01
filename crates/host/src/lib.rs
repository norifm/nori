//! What the terminal, desktop and iOS clients share around an open session: the queue saved as it
//! changes, a collection's songs, the offline index, cover colours and the output volume in dB. Media
//! controls (`desktop` feature) sit over the engine. Each client words what happens itself.

#[cfg(all(feature = "desktop", target_os = "linux"))]
mod bluez;
#[cfg(all(feature = "desktop", any(test, target_os = "macos")))]
mod btids;
pub mod account;
#[cfg(feature = "desktop")]
pub mod desktop;
mod lyrics;
#[cfg(all(feature = "desktop", target_os = "macos"))]
mod macbt;
#[cfg(all(feature = "desktop", target_os = "macos"))]
pub use macbt::beside_main_run_loop;
#[cfg(feature = "desktop")]
mod netwatch;
pub mod pages;
pub mod player;
#[cfg(feature = "plugins")]
mod plugged;
#[cfg(feature = "plugins")]
pub mod receiver;
pub mod remote;
mod destination;
pub mod session;
pub mod support;
mod sleep;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub mod sync;
mod tuning;
#[cfg(feature = "usb-hid")]
mod usb;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use nori_time::Duration;

use nori_core::client::Client;
pub use nori_core::sources::PlaylistAt;
use nori_core::remote::JamPass;
use nori_core::settings::{ProfilePlace, SavedServer, ServerList};
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, NetError};
use nori_core::{Core, OriginKind, PageOrigin, Song};
use nori_tasks::Tasks;
use nori_covers::memory::Image;
#[cfg(feature = "desktop")]
use nori_engine::{State, Status};
use nori_engine::Engine;
use nori_look::cover::CoverColours;

/// The file at `path`, picked to be restored or imported, no further than any such file goes: a video or a
/// disk image picked by mistake is not read whole into memory to learn it is none.
pub fn read_picked(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(64 << 20).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether a store installed this build (Flatpak, Nix, a distribution's package): its updates come from
/// there, and nori checks for none. A package in `/usr/bin` looks like nori's own `.deb` once installed, so
/// its build sets `NORI_STORE_BUILD`.
pub fn store_build() -> bool {
    option_env!("NORI_STORE_BUILD").is_some() || std::env::var_os("FLATPAK_ID").is_some() || std::env::current_exe().is_ok_and(|e| e.starts_with("/nix/store"))
}

/// The database shared by all profiles and the settings.
/// Bytes free to this user on the disk holding `dir`; None when the system can't say.
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: all zeros is a valid `statvfs`, which the call fills.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` ends in NUL and `st` outlives the call.
        (unsafe { libc::statvfs(path.as_ptr(), &mut st) } == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(all(windows, feature = "desktop"))]
    {
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: `path` ends in NUL; the totals not wanted are null, which the call allows.
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }
    #[cfg(not(any(unix, all(windows, feature = "desktop"))))]
    {
        let _ = dir;
        None
    }
}

pub fn db_path(data: &Path) -> String {
    data.join(nori_core::db::DB_FILE).to_string_lossy().into_owned()
}

pub use nori_core::{net_profile as net, server_config as config};

/// Notes in the crash journal that `page` ([`pages::PageAsk::shown`]'s words) is the one shown now, once
/// each time it changes: a crash's report says the page it happened on.
pub fn page_shown(page: &str) {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != page {
        page.clone_into(&mut last);
        nori_core::alog::crash(nori_core::alog::CrashEvent::PageShown(page));
    }
}

/// Keeps the log under `data` for the desktop and terminal clients (`logs/nori.log`, rotated), with its
/// crash diagnostics apart, and starts the steps a crash makes the next run skip
/// ([`nori_core::recovery`]). When this run was started again after a crash, what the crash journal
/// says of it ([`nori_core::alog::last_run_crash`]), for its report.
pub fn keep_log(data: &std::path::Path) -> Option<String> {
    let logs = data.join("logs");
    let offset_min = nori_core::library::local_offset_s(nori_core::db::now_ms() / 1000) / 60;
    nori_core::alog::alog_persist(logs.to_string_lossy().into_owned(), offset_min as i32);
    let journaled = nori_core::alog::start_crash_journal(logs);
    nori_core::recovery::start(data, nori_core::app_version());
    #[cfg(all(feature = "desktop", unix))]
    desktop::watch::mark_ending_signals();
    #[cfg(feature = "desktop")]
    let crashed = std::num::NonZeroU32::new(desktop::watch::restarts()).map(|times| {
        let crash = nori_core::alog::last_run_crash();
        nori_core::alog::crash(nori_core::alog::CrashEvent::Restarted(times.get()));
        crash
    });
    #[cfg(not(feature = "desktop"))]
    let crashed = None;
    if !journaled {
        return crashed;
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        nori_core::alog::crash(nori_core::alog::CrashEvent::Panic { location: panic.location(), backtrace: &backtrace });
        before(panic);
    }));
    #[cfg(all(windows, feature = "desktop"))]
    native_crash::keep();
    crashed
}

/// Windows faults outside Rust (an access violation in a system library) end the process without a panic;
/// the top-level exception filter records where, then lets Windows Error Reporting go on.
#[cfg(all(windows, feature = "desktop"))]
mod native_crash {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};

    pub(super) fn keep() {
        // SAFETY: `filter` has the signature Windows calls.
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows passes valid exception pointers to the filter.
        let Some(record) = (unsafe { info.as_ref() }).and_then(|i| unsafe { i.ExceptionRecord.as_ref() }) else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let address = record.ExceptionAddress;
        let mut module: HMODULE = std::ptr::null_mut();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        // SAFETY: with FROM_ADDRESS the name argument is an address inside the module looked for.
        let found = unsafe { GetModuleHandleExW(flags, address as *const u16, &mut module) } != 0;
        let mut path = [0u16; 260];
        // SAFETY: `path` holds `path.len()` characters.
        let len = if found { (unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) }) as usize } else { 0 };
        let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
        let name = path.rsplit(['\\', '/']).next().filter(|n| !n.is_empty());
        let offset = if found { (address as usize).wrapping_sub(module as usize) } else { address as usize };
        nori_core::alog::crash(nori_core::alog::CrashEvent::NativeException { code: record.ExceptionCode as u32, module: name, offset });
        EXCEPTION_CONTINUE_SEARCH
    }
}

/// This computer's name, as the account's other devices list it (remote control). A browser has none.
#[cfg(any(unix, windows))]
pub fn device_name() -> String {
    let name = host_name();
    let name = name.trim_end_matches(".local");
    if name.is_empty() { "nori".into() } else { name.into() }
}

#[cfg(unix)]
fn host_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is writable for its whole length; gethostname writes a NUL-terminated name into it.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    if ok { String::from_utf8_lossy(buf.split(|b| *b == 0).next().unwrap_or_default()).into_owned() } else { String::new() }
}

/// Windows sets it for every process.
#[cfg(windows)]
fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// Why a jam was not joined.
#[derive(Debug)]
pub enum JoinError {
    /// The invite is to the jam this device hosts.
    Own,
    /// The jam has ended.
    Ended,
    Failed(nori_core::remote::JamError),
}

/// Joins the jam `link` invites to (blocking), named as the active profile's user, else `device`; never
/// one `remote` (this device's) opened ([`nori_core::remote::jam_join`]).
pub fn jam_join(transport: Arc<dyn nori_core::transport::Transport>, settings: &Arc<Settings>, link: String, device: &str, remote: Option<Arc<nori_core::remote::Remote>>) -> Result<JamPass, JoinError> {
    use nori_core::remote::JamJoin;
    let user = settings.prefs(|p| p.active_server().map(|s| s.user.clone()).filter(|u| !u.is_empty()));
    match block_on(nori_core::remote::jam_join(transport, settings.clone(), remote, link, user.unwrap_or_else(|| device.into()))) {
        Ok(JamJoin::Joined { pass }) => Ok(pass),
        Ok(JamJoin::Own) => Err(JoinError::Own),
        Ok(JamJoin::Ended) => Err(JoinError::Ended),
        Err(e) => Err(JoinError::Failed(e)),
    }
}

/// The guest profile `pass` signs in with, called `name`, made the active one in place of any guest
/// profile before it. The account's profile active until now is opened again by [`jam_left`].
pub fn jam_joined(settings: &Settings, pass: JamPass, name: &str) -> SavedServer {
    nori_core::remote::jam_joining(settings);
    let joining = settings.prefs(|p| p.active_server().cloned());
    let guest = nori_core::remote::jam_profile(pass, joining, nori_core::settings::new_server_id(), name.into());
    settings.change(|prefs| nori_core::providers::profile_activated(prefs.clone(), guest.clone()));
    guest
}

/// Drops the jam's guest profile; the profile to open now: the one open before the jam, else the first
/// one saved, else none (the login).
pub fn jam_left(settings: &Settings) -> Option<SavedServer> {
    nori_core::remote::leave_guest_profile(settings)
}

/// A server named on the command line (`--url`, `--user`, `--password`).
#[derive(Clone, PartialEq, Eq)]
pub struct GivenServer {
    pub url: String,
    pub user: String,
    pub password: String,
}

/// Without the password, so no log or failed assert shows it.
impl std::fmt::Debug for GivenServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GivenServer").field("url", &self.url).field("user", &self.user).finish_non_exhaustive()
    }
}

/// Saves `given` as a profile, unless one of its URL and user is saved (whose password it then sets,
/// unless it gave none), and makes it the active one; the profile to open.
pub fn server_given(settings: &Settings, given: &GivenServer) -> Option<SavedServer> {
    let mut id = None;
    profiles_kept(settings, |mut list| {
        let found = list.servers.iter().find(|s| s.kind == nori_core::settings::ServerKind::Subsonic && s.url == given.url && s.user == given.user).map(|s| s.id.clone());
        let saved = found.unwrap_or_else(|| {
            let s = SavedServer { id: nori_core::settings::new_server_id(), url: given.url.clone(), user: given.user.clone(), password: given.password.clone(), ..Default::default() };
            list.servers.push(s.clone());
            s.id
        });
        list.servers.iter_mut().filter(|s| s.id == saved && !given.password.is_empty()).for_each(|s| s.password = given.password.clone());
        id = Some(saved);
        Some(list)
    });
    profile_picked(settings, &id?)
}

/// Makes saved profile `id` the active one; the profile to open, if it is saved.
pub fn profile_picked(settings: &Settings, id: &str) -> Option<SavedServer> {
    let mut picked = None;
    profiles_kept(settings, |list| {
        let profile = list.servers.iter().find(|s| s.id == id && !s.playback_provider).cloned()?;
        picked = Some(profile.clone());
        let prefs = nori_core::providers::profile_activated(nori_core::settings::StoredPrefs { servers: list.servers, active_server_id: list.active_server_id, ..Default::default() }, profile);
        Some(ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id })
    });
    picked
}

/// Saved profile `id` changed by `look` (its name, its icon), nothing its connection reads, so nothing
/// reconnects.
pub fn profile_look(settings: &Settings, id: &str, look: impl FnOnce(&mut SavedServer)) {
    profiles_kept(settings, |list| {
        let mut profile = list.servers.iter().find(|s| s.id == id).cloned()?;
        look(&mut profile);
        Some(nori_core::settings::servers_updated(list, profile))
    });
}

/// Saved profile `id` renamed; blank, it is called after its provider again.
pub fn profile_renamed(settings: &Settings, id: &str, name: &str) {
    profile_look(settings, id, |p| p.name = name.trim().to_string());
}

/// Saved profile `id` with `account` in place of its namesake among its scrobbling accounts, or added.
pub fn scrobbler_kept(settings: &Settings, id: &str, account: nori_core::settings::SavedScrobbler) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_scrobbler_put(std::mem::take(p), account));
}

/// Saved profile `id`'s scrobbling account `account` turned on or off.
pub fn scrobbler_switched(settings: &Settings, id: &str, account: &str, on: bool) {
    profile_look(settings, id, |p| p.scrobblers.iter_mut().filter(|a| a.id == account).for_each(|a| a.on = on));
}

/// Saved profile `id`'s server or provider told what plays, or not.
pub fn server_scrobble_switched(settings: &Settings, id: &str, on: bool) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_scrobble_switched(std::mem::take(p), on));
}

/// Group `id`'s items showing the member each comes from, or not.
pub fn sources_shown(settings: &Settings, id: &str, on: bool) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_sources_shown(std::mem::take(p), on));
}

/// Saved profile `id` without its scrobbling account `account`.
pub fn scrobbler_removed(settings: &Settings, id: &str, account: &str) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_scrobbler_removed(std::mem::take(p), account.to_string()));
}

/// A new group called `name`, with no members yet, saved after the profiles; its id.
pub fn group_made(settings: &Settings, name: &str) -> String {
    let group = nori_core::settings::group_new(name.trim().to_string(), Vec::new());
    let id = group.id.clone();
    profiles_kept(settings, |mut list| {
        list.servers.push(group);
        Some(list)
    });
    id
}

/// The saved profiles as `change` makes them of those written, written at once (`Settings::profiles_change`):
/// whether the profile in use plays from other profiles now (`settings::in_use_remade`), so it opens again;
/// None when `change` made nothing of them.
fn profiles_changed(settings: &Settings, change: impl FnOnce(ServerList) -> Option<ServerList>) -> Result<Option<bool>, nori_core::CoreError> {
    let changed = settings.profiles_change(change)?;
    Ok(changed.map(|c| nori_core::settings::in_use_remade(c.before, ServerList { servers: c.change.prefs.servers, active_server_id: c.change.prefs.active_server_id })))
}

/// [`profiles_changed`] for a change that removes nothing: a write that fails leaves the profiles as they
/// were, and is logged.
fn profiles_kept(settings: &Settings, change: impl FnOnce(ServerList) -> Option<ServerList>) -> bool {
    profiles_changed(settings, change).unwrap_or_else(|e| {
        nori_core::alog::info(&format!("profiles: could not write: {e}"));
        None
    }) == Some(true)
}

/// Set a group member's playback role. True when the active group needs to reopen.
pub fn group_playback_only(settings: &Settings, group: &str, member: &str, on: bool) -> Result<Option<bool>, nori_core::CoreError> {
    profiles_changed(settings, |list| nori_core::settings::servers_playback_only(list, group.into(), member.into(), on))
}

/// Saved profile `id` put at `to`, among a group's members or the profiles listed, and the groups it
/// empties, `agreed` (`settings::profile_place_empties`), removed with it (`settings::servers_profile_placed`),
/// over the profiles written (`Settings::profiles_change`). None when it didn't move. Else what that does to
/// the profile open (`settings::in_use_after`). The client forgets what the groups kept only after this
/// returns Ok, the move written.
pub fn profile_placed(settings: &Settings, id: &str, to: ProfilePlace, agreed: &[String]) -> Result<Option<nori_core::settings::InUseAfter>, nori_core::CoreError> {
    let changed = settings.profiles_change(|list| nori_core::settings::servers_profile_placed(list, id.to_string(), to, agreed.to_vec()))?;
    Ok(changed.map(|c| {
        let after = ServerList { servers: c.change.prefs.servers, active_server_id: c.change.prefs.active_server_id };
        nori_core::settings::in_use_after(c.before, after, id.to_string(), agreed.to_vec())
    }))
}

/// Saved profiles `onto` and `id`, in no group, as a new group called `name` in `onto`'s place; whether the
/// profile in use plays from other profiles now (`in_use_remade`).
pub fn profiles_grouped(settings: &Settings, onto: &str, id: &str, name: &str) -> bool {
    profiles_kept(settings, |list| Some(nori_core::settings::servers_grouped(list, onto.to_string(), id.to_string(), name.trim().to_string())))
}

/// Pair a playback provider, preserving the current session when another library was selected.
pub fn playback_paired(settings: &Settings, id: &str, target: &str, name: &str) -> Result<Option<nori_core::settings::InUseAfter>, nori_core::CoreError> {
    let changed = nori_core::providers::pair_playback(settings, id.into(), target.into(), name.into())?;
    Ok(changed.map(|c| {
        let after = ServerList { servers: c.change.prefs.servers, active_server_id: c.change.prefs.active_server_id };
        nori_core::settings::in_use_after(c.before, after, id.into(), vec![])
    }))
}

/// Saved profile `id` showing picture `name` on its circle, kept by nori-covers' `profile_picture_kept`.
pub fn profile_picture_shown(settings: &Settings, id: &str, name: String) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_with_picture(std::mem::take(p), name));
}

/// Saved profile `id` showing `icon` on its circle; any icon but a picture lets its picture go.
pub fn profile_icon_set(settings: &Settings, id: &str, icon: nori_core::settings::ProfileIcon) {
    profile_look(settings, id, |p| *p = nori_core::settings::profile_with_icon(std::mem::take(p), icon));
}

/// Where a session keeps its songs, streamed and downloaded ([`nori_engine::Store`]).
pub fn music_dir(data: &Path) -> std::path::PathBuf {
    data.join("music")
}

/// Forgets removed profile `id`: its rows in the database and its downloads' files (nori-transfers'
/// `profile_forget`). Slow (a library is many rows, and a download being written is waited for): callers
/// run it on a thread of its own.
pub fn forget_profile(data: &Path, id: &str, settings: &Settings) -> Result<(), String> {
    let db = db_path(data);
    let names = nori_core::transfers::profile_download_names(&db, id).map_err(|e| format!("the database: {e}"))?;
    nori_engine::Store::remove_downloads(&music_dir(data), settings, &names).map_err(|e| format!("the downloads: {e}"))?;
    nori_core::transfers::profile_forget(&db, id).map_err(|e| format!("the database: {e}"))
}

/// [`forget_profile`] on a thread of its own, its failure logged.
pub fn forget_profile_later(data: &Path, id: String, settings: Arc<Settings>) {
    let data = data.to_path_buf();
    spawn("nori-forget", move || {
        if let Err(e) = forget_profile(&data, &id, &settings) {
            nori_core::alog::info(&format!("forgetting a removed profile: {e}"));
        }
    });
}

/// Runs `f` on a named thread. A system out of threads for a moment is asked again for two seconds: what was
/// asked for would else never end. A browser has none, and what needs one is not done there.
pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let f = Arc::new(std::sync::Mutex::new(Some(f)));
    for _ in 0..40 {
        let own = f.clone();
        let run = move || {
            let f = own.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(f) = f {
                f();
            }
        };
        if std::thread::Builder::new().name(name.into()).spawn(run).is_ok() {
            return;
        }
        if cfg!(target_arch = "wasm32") {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    nori_core::alog::info(&format!("no thread for {name}"));
}

/// The client's volume, 0 to 1. The account's other devices read and set it too (remote control).
pub struct Level {
    value: AtomicU32,
    /// Sets the sound card's level; None where this client cannot set the volume, which is then followed
    /// but not offered to other devices.
    card: Option<Box<dyn Fn(f32) + Send + Sync>>,
}

impl Level {
    pub fn new(v: f32, card: Option<Box<dyn Fn(f32) + Send + Sync>>) -> Arc<Level> {
        let level = Level { value: AtomicU32::new(0), card };
        level.set(v);
        Arc::new(level)
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.value.load(Ordering::Relaxed))
    }

    pub fn set(&self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        self.value.store(v.to_bits(), Ordering::Relaxed);
        if let Some(card) = &self.card {
            card(v);
        }
    }

    /// As another device shows and sets it, 0 to 100; None when this client cannot set it.
    pub fn percent(&self) -> Option<u8> {
        self.card.as_ref().map(|_| (self.get() * 100.0).round() as u8)
    }
}

/// Page colours from a cover, as Android's `CoverLoader.colours`: RGBA converted to ARGB.
pub fn derive(image: &Image) -> CoverColours {
    let px: Vec<u32> = image.pixels.as_chunks::<4>().0.iter().map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect();
    nori_look::cover::derive(&px, image.width as usize, image.height as usize, false)
}

/// A collection whose songs are fetched on demand. An album, playlist, artist or song is named by its id
/// and the profile's source it comes from (its `source`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetch {
    Album(String, Option<String>),
    DownloadedAlbum(String, Option<String>),
    DownloadedArtist { id: String, name: String, source: Option<String> },
    DownloadedPlaylist { id: String, source: Option<String>, mixed: bool },
    Playlist(String, PlaylistAt),
    /// Add to queue while the page is filling needs the whole list in the order picked on the page.
    SortedPlaylist(String, PlaylistAt, nori_core::browse::PlaylistSongOrder),
    Artist(String, Option<String>),
    /// The radio of a song.
    Radio(String, Option<String>),
    /// The instant mix of an artist.
    ArtistRadio(String, Option<String>),
    /// One of the core's mixes (or the favourites), as its page lists it.
    Mix(String),
    /// A genre's songs, by its name.
    Genre(String),
    /// A decade's songs, by its first year, as the library's song list plays them.
    Decade(u32),
    /// A folder's own songs, by its id, in the source it comes from.
    Folder(String, Option<String>),
}

impl Fetch {
    /// What to queue when a playlist page has only shown part of the list.
    pub fn filling_playlist(playlist: &nori_core::Playlist, order: nori_core::browse::PlaylistSongOrder) -> Self {
        let at = nori_core::sources::playlist_at(playlist);
        if order.is_own() { Self::Playlist(playlist.id.clone(), at) } else { Self::SortedPlaylist(playlist.id.clone(), at, order) }
    }

    /// The id these songs are kept downloaded under as they change (`Core::download_playlist`): a playlist
    /// of a source of the profile, and the favorites.
    pub fn kept_id(&self) -> Option<String> {
        match self {
            Fetch::Playlist(id, PlaylistAt::Source { .. }) => Some(id.clone()),
            Fetch::Mix(id) if id == nori_core::mixes::board::FAVOURITES_MIX => Some(nori_core::transfers::favorites_kept_id()),
            _ => None,
        }
    }

    /// The page these songs are the list of.
    pub fn origin(&self) -> PageOrigin {
        match self {
            Fetch::Album(id, source) => PageOrigin::of(OriginKind::Album, id.as_str(), source.clone()),
            Fetch::DownloadedAlbum(id, source) => PageOrigin::of(OriginKind::Downloads, id.as_str(), source.clone()),
            Fetch::DownloadedArtist { id, source, .. } => PageOrigin::of(OriginKind::Downloads, id.as_str(), source.clone()),
            Fetch::DownloadedPlaylist { id, source, .. } => PageOrigin::of(OriginKind::Downloads, id.as_str(), source.clone()),
            Fetch::Playlist(id, at) | Fetch::SortedPlaylist(id, at, _) => PageOrigin::of(OriginKind::Playlist, id.as_str(), match at {
                crate::PlaylistAt::Source { source } => source.clone(),
                crate::PlaylistAt::Device => None,
            }),
            Fetch::Artist(id, source) => PageOrigin::of(OriginKind::Artist, id.as_str(), source.clone()),
            Fetch::Radio(id, _) | Fetch::ArtistRadio(id, _) => PageOrigin::new(OriginKind::Songs, id.as_str()),
            Fetch::Mix(id) => PageOrigin::new(OriginKind::Mix, id.as_str()),
            Fetch::Genre(name) => PageOrigin::new(OriginKind::Genre, name.as_str()),
            Fetch::Decade(_) => PageOrigin::new(OriginKind::Songs, ""),
            Fetch::Folder(id, source) => PageOrigin::of(OriginKind::Folder, id.as_str(), source.clone()),
        }
    }

    /// The collection's songs, from the source it comes from.
    pub async fn songs(self, client: &Arc<Client>) -> Result<Vec<Song>, NetError> {
        Ok(match self {
            Fetch::DownloadedAlbum(id, source) => client.core().downloaded_album(id, source)?.map(|a| a.songs).unwrap_or_default(),
            Fetch::DownloadedArtist { id, name, source } => client.core().downloaded_artist(id, name, source)?.map(|a| a.songs).unwrap_or_default(),
            Fetch::DownloadedPlaylist { id, source, mixed } => client.core().downloaded_playlist(id, source, mixed)?.map(|p| p.songs).unwrap_or_default(),
            Fetch::Album(id, source) => client.clone().album_songs_in(source, id).await?,
            Fetch::Playlist(id, at) => client.clone().playlist_songs_at(id, at).await?,
            Fetch::SortedPlaylist(id, at, order) => {
                let mut songs = client.clone().playlist_songs_at(id, at).await?;
                let places = nori_core::browse::playlist_songs_in_order(&songs, order).places;
                places.into_iter().map(|i| std::mem::take(&mut songs[i as usize])).collect()
            }
            Fetch::Artist(id, source) => client.clone().artist_songs_in(source, id).await?,
            Fetch::Mix(id) => client.mix_songs(id).await?,
            Fetch::Radio(id, source) => client.clone().radio_in(source, id).await?,
            Fetch::ArtistRadio(id, source) => client.clone().artist_radio_in(source, id).await?,
            Fetch::Genre(name) => client.genre_songs(name).await?,
            Fetch::Decade(start) => client.core().decade_songs(start)?,
            Fetch::Folder(id, source) => {
                let mut songs = Vec::new();
                client
                    .clone()
                    .read_each_in(source, nori_core::cache_policy::Read::FolderById { id }, |p| {
                        if let nori_core::cache_policy::Page::DirectoryPage { v } = p {
                            songs = v.songs;
                        }
                    })
                    .await?;
                songs
            }
        })
    }
}

/// Where a session's work that waits on the network runs natively: one [`nori_tasks::Native`] thread,
/// parked while nothing is ready. Requests answer from nori-http's own threads.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn tasks() -> Arc<dyn Tasks> {
    Arc::new(nori_tasks::Native::lasting("nori-tasks"))
}

/// Saves the queue and playback position.
pub fn save(core: &Core, engine: &Engine) {
    let (heard, ms) = engine.status_with(|s| (s.index.zip(s.seq), s.position_now()));
    let _ = core.playlist_save_heard(heard, ms.max(0) as u64);
}

/// Debounced queue saves (`rules::queue_keep`): a task that sleeps until a save is due, alive while one
/// is; due times are kept on the tasks' clock.
pub struct Keeper {
    save: Box<dyn Fn() + Send + Sync>,
    tasks: Arc<dyn Tasks>,
    due: parking_lot::Mutex<Due>,
}

/// Where the next save stands.
#[derive(Default)]
enum Due {
    /// None is due, and no task waits.
    #[default]
    Idle,
    /// Due then, µs on the tasks' clock; the task waits for it.
    At(i64),
    /// The task saves, nothing due after it yet.
    Saving,
    /// Nothing is saved again.
    Stopped,
}

impl Keeper {
    /// Saves with `save` when due, waiting among `tasks`.
    pub fn start(save: impl Fn() + Send + Sync + 'static, tasks: Arc<dyn Tasks>) -> Arc<Keeper> {
        Arc::new(Keeper { save: Box::new(save), tasks, due: parking_lot::Mutex::default() })
    }

    /// Schedules a save `ms` from now, replacing any pending one.
    pub fn later(self: &Arc<Self>, ms: i64) {
        let mut due = self.due.lock();
        let waiting = match *due {
            Due::Stopped => return,
            Due::Idle => false,
            Due::At(_) | Due::Saving => true,
        };
        *due = Due::At(self.tasks.now_us() + ms.max(0) * 1000);
        if waiting {
            return;
        }
        let me = self.clone();
        self.tasks.spawn(Box::pin(async move {
            loop {
                let wait = {
                    let mut due = me.due.lock();
                    let now = me.tasks.now_us();
                    match *due {
                        Due::At(at) if now < at => Duration::from_micros((at - now) as u64),
                        Due::At(_) => {
                            *due = Due::Saving;
                            Duration::ZERO
                        }
                        Due::Saving => {
                            *due = Due::Idle;
                            return;
                        }
                        Due::Idle | Due::Stopped => return,
                    }
                };
                if wait.is_zero() {
                    (me.save)();
                } else {
                    me.tasks.sleep(wait).await;
                }
            }
        }));
    }

    pub fn stop(&self) {
        *self.due.lock() = Due::Stopped;
    }
}

/// The place heard at the last look, for telling a jump (MPRIS's Seeked) from the music moving on.
#[cfg(feature = "desktop")]
#[derive(Default)]
pub(crate) struct PlaceSeen(Option<Seen>);

#[cfg(feature = "desktop")]
struct Seen {
    index: usize,
    id: Option<nori_core::ItemKey>,
    ms: i64,
    at: nori_time::Moment,
    pace: f32,
    playing: bool,
    buffering: bool,
}

/// A place this far from where the last look ran on to has jumped.
#[cfg(feature = "desktop")]
const JUMP_MS: i64 = 500;

#[cfg(feature = "desktop")]
impl PlaceSeen {
    /// Looks at `s`: whether its place jumped since the last look, within the song away from where that
    /// look ran on to, or into another song anywhere but its start.
    pub(crate) fn jumped(&mut self, s: &Status) -> bool {
        let Some(index) = s.index else {
            self.0 = None;
            return false;
        };
        let seen = Seen { index, id: s.id.clone(), ms: s.position_ms, at: s.at, pace: s.pace, playing: s.state == State::Playing, buffering: s.buffering };
        let ran_to = match self.0.replace(seen) {
            Some(p) if p.index == index && p.id == s.id && p.playing && !p.buffering => p.ms + (s.at.saturating_duration_since(p.at).as_secs_f64() * 1000.0 * p.pace as f64) as i64,
            Some(p) if p.index == index && p.id == s.id => p.ms,
            _ => 0,
        };
        (s.position_ms - ran_to).abs() > JUMP_MS
    }
}

/// Tests that spawn a process take this shared, and tests that rely on a released file lock or a closed
/// port take it alone. A child holds copies of every open file and socket until it executes, so under
/// `cargo test`'s threads a spawn can keep another test's released lock or closed port alive.
#[cfg(test)]
pub(crate) static SPAWNS: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(test)]
pub(crate) fn spawning() -> std::sync::RwLockReadGuard<'static, ()> {
    SPAWNS.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) fn no_spawns() -> std::sync::RwLockWriteGuard<'static, ()> {
    SPAWNS.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use nori_core::settings::{SavedScrobbler, SavedServer, StoredPrefs};

    /// A profile's scrobbling account is added, switched and removed in place; another profile's isn't.
    #[test]
    fn scrobbling_accounts_change_in_their_profile() {
        let settings = nori_core::settings_store::Settings::default();
        settings.open("").unwrap();
        let profile = |id: &str| SavedServer { id: id.into(), ..Default::default() };
        settings.put(StoredPrefs { servers: vec![profile("a"), profile("b")], ..Default::default() });
        let account = |id: &str| SavedScrobbler { id: id.into(), on: true, ..Default::default() };
        super::scrobbler_kept(&settings, "a", account("x"));
        super::scrobbler_kept(&settings, "a", account("y"));
        super::scrobbler_switched(&settings, "a", "x", false);
        super::scrobbler_removed(&settings, "a", "y");
        let servers = settings.current().unwrap().servers;
        assert_eq!(servers[0].scrobblers, [SavedScrobbler { on: false, ..account("x") }]);
        assert!(servers[1].scrobblers.is_empty());
    }

    #[test]
    fn merged_downloads_remain_under_their_original_ids_until_explicitly_removed() {
        use nori_core::transfers::{download_name, download_owner, profile_download_names};
        let dir = nori_testdir::TempDir::new("host-merged");
        let data = dir.path();
        let db = super::db_path(data);
        let settings = Settings::new();
        settings.open(&db).unwrap();
        let store = nori_engine::Store::open(super::music_dir(data), 1 << 20).unwrap();
        let old = download_name("same", "a");
        let kept = download_name("same", "b");
        let partial = download_name("half", "a");
        let files = [store.download_path(&old), store.download_path(&kept), store.download_part(&partial, "192opus")];
        for (i, path) in files.iter().enumerate() {
            std::fs::write(path, [i as u8; 8]).unwrap();
        }
        let c = nori_core::db::open(&db, "a").unwrap();
        c.execute_batch("INSERT INTO downloads(server,id,ts,named,done) VALUES ('a','same',0,1,1),('b','same',0,1,1),('a','half',0,1,0)").unwrap();
        drop(c);
        assert_eq!(download_owner(&old).as_deref(), Some("a"));
        let names = profile_download_names(&db, "a").unwrap();
        assert!(names.contains(&old) && names.contains(&partial) && !names.contains(&kept));
        super::forget_profile(data, "b", &settings).unwrap();
        assert_eq!(std::fs::read(&files[0]).unwrap(), [0; 8]);
        assert_eq!(std::fs::read(&files[2]).unwrap(), [2; 8]);
        assert!(!files[1].exists());
        assert_eq!(profile_download_names(&db, "a").unwrap(), names);
    }

    /// A removed profile's downloads go with its rows, whole and in part; another profile's (a group's
    /// other member's) stay.
    #[test]
    fn a_removed_profiles_downloads_go_with_its_rows() {
        let dir = nori_testdir::TempDir::new("host-forget");
        let data = dir.path();
        let c = nori_core::db::open(&super::db_path(data), "a").unwrap();
        for (server, id) in [("a", "mine"), ("a", "half"), ("b", "theirs")] {
            c.execute("INSERT INTO downloads(server, id, ts, named) VALUES(?1, ?2, 0, 1)", [server, id]).unwrap();
        }
        let store = nori_engine::Store::open(super::music_dir(data), 1 << 20).unwrap();
        let name = |id: &str, server: &str| nori_core::transfers::download_name(id, server);
        let (mine, half, theirs) = (store.download_path(&name("mine", "a")), store.download_part(&name("half", "a"), "192opus"), store.download_path(&name("theirs", "b")));
        for f in [&mine, &half, &theirs] {
            std::fs::write(f, [0u8; 8]).unwrap();
        }
        super::forget_profile(data, "a", &Settings::new()).unwrap();
        assert!(!mine.exists() && !half.exists(), "its files went");
        assert!(theirs.exists(), "another profile's stayed");
        let left: i64 = c.query_row("SELECT count(*) FROM downloads WHERE server='a'", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    /// In a process of its own: the hook is the whole process's.
    #[test]
    fn a_panic_is_kept_in_the_log() {
        let _turn = crate::spawning();
        const DATA: &str = "NORI_KEPT_LOG";
        if let Some(data) = std::env::var_os(DATA) {
            nori_core::set_app_version("2.0.0-beta.7".into());
            super::keep_log(std::path::Path::new(&data));
            nori_core::alog::crash(nori_core::alog::CrashEvent::DesktopStarted);
            nori_core::alog::info("private.example Authorization: Bearer secret-cookie");
            let _ = std::thread::Builder::new().name("private-user".into()).spawn(|| panic!("private-file.mp3")).unwrap().join();
            nori_core::alog::info("kept-in-the-full-log");
            assert!(!nori_core::alog::last_run_crash().contains("private-legacy"));
            return;
        }
        let dir = nori_testdir::TempDir::new("host-kept-log");
        std::fs::create_dir(dir.join("logs")).unwrap();
        let legacy = dir.join("logs/nori.log");
        std::fs::write(&legacy, "private-legacy").unwrap();
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_panic_is_kept_in_the_log", "--nocapture"])
            .env(DATA, dir.path())
            .env("RUST_BACKTRACE", "0")
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        let log = std::fs::read_to_string(dir.join("logs/nori-crash.log")).unwrap();
        assert!(log.contains("Desktop started, nori 2.0.0-beta.7 (UTC)"), "{log}");
        assert!(std::fs::read_to_string(dir.join("recovery")).unwrap().starts_with("version 2.0.0-beta.7\n"));
        assert!(log.lines().any(|line| line.contains("Rust panic at ") && line.contains("lib.rs:")), "{log}");
        assert!(log.contains("stack frame 0x"), "{log}");
        for private in ["private.example", "secret-cookie", "private-user", "private-file.mp3"] {
            assert!(!log.contains(private), "{log}");
        }
        let full = std::fs::read_to_string(legacy).unwrap();
        assert!(full.starts_with("private-legacy") && full.contains("kept-in-the-full-log"), "the full log goes on beside it: {full}");
        assert!(!log.contains("kept-in-the-full-log"), "an ordinary line stays out of the crash journal");
    }

    /// In a process of its own: recovery marks are process-wide.
    #[test]
    fn recovery_starts_even_when_the_log_cannot_open() {
        const DATA: &str = "NORI_NO_LOG_RECOVERY";
        if let Some(data) = std::env::var_os(DATA) {
            super::keep_log(std::path::Path::new(&data));
            assert!(nori_core::recovery::skips(nori_core::recovery::Step::RestoreQueue));
            return;
        }
        let dir = nori_testdir::TempDir::new("host-no-log-recovery");
        std::fs::write(dir.join("logs"), "blocking the logs directory").unwrap();
        std::fs::write(dir.join("recovery"), format!("version {}\ncrashed \nrunning restore-queue\n", nori_core::app_version())).unwrap();
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::recovery_starts_even_when_the_log_cannot_open", "--nocapture"])
            .env(DATA, dir.path())
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    }

    /// In a process of its own, which the fault ends.
    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn a_native_fault_is_kept_in_the_log() {
        const DATA: &str = "NORI_FAULT_LOG";
        if let Some(data) = std::env::var_os(DATA) {
            use windows_sys::Win32::System::Diagnostics::Debug::{SEM_NOGPFAULTERRORBOX, SetErrorMode};
            super::keep_log(std::path::Path::new(&data));
            // SAFETY: the write faults on purpose; the error box would wait for a click.
            unsafe {
                SetErrorMode(SEM_NOGPFAULTERRORBOX);
                std::ptr::without_provenance_mut::<u8>(8).write_volatile(1);
            }
            return;
        }
        let dir = nori_testdir::TempDir::new("host-fault-log");
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_native_fault_is_kept_in_the_log", "--nocapture"])
            .env(DATA, dir.path())
            .output()
            .unwrap();
        assert!(!run.status.success());
        let log = std::fs::read_to_string(dir.join("logs/nori-crash.log")).unwrap();
        let exe = std::env::current_exe().unwrap();
        let exe = exe.file_name().unwrap().to_string_lossy();
        assert!(log.contains(&format!("Native exception 0xc0000005 at {exe}+0x")), "{log}");
    }

    use super::*;
    use nori_core::ItemKey;
    use nori_core::settings::ServerKind;

    /// Saves are put off until the last one asked for is due; none after the stop.
    #[test]
    fn queue_saves_wait_for_the_last_one_asked() {
        let sim = Arc::new(nori_tasks::Native::simulated("keeper", 0).unwrap());
        let saves = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (seen, clock) = (saves.clone(), sim.clone());
        let keeper = Keeper::start(move || seen.lock().push(clock.now_us() / 1000), sim.clone());
        keeper.later(150);
        sim.pass(Duration::from_millis(50));
        keeper.later(150);
        sim.pass(Duration::from_secs(10));
        assert_eq!(*saves.lock(), [200], "one save, 150 ms after the second ask");
        keeper.stop();
        keeper.later(0);
        sim.pass(Duration::from_secs(10));
        assert_eq!(saves.lock().len(), 1, "nothing saved once stopped");
    }

    /// A guest profile takes the active one's place while in a jam; leaving drops it and opens the
    /// account's again, also after a second jam joined from the first.
    #[test]
    fn a_jam_guest_profile_comes_and_goes() {
        let dir = nori_testdir::TempDir::new("host-jam");
        let settings = Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let own = |id: &str| SavedServer { id: id.into(), url: format!("http://{id}"), user: "ann".into(), password: "pw".into(), ..Default::default() };
        prefs.servers = vec![own("home"), own("work")];
        prefs.active_server_id = "work".into();
        settings.put(prefs);
        let pass = |n: u8| JamPass { url: "http://friend".into(), api_key: nori_remote::guest_key(&format!("key{n}")), kind: ServerKind::Subsonic };

        let first = jam_joined(&settings, pass(1), "Jam");
        settings.writer.flush();
        let second = jam_joined(&settings, pass(2), "Jam");
        settings.writer.flush();
        let p = settings.current().unwrap();
        let ids: Vec<&str> = p.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["home", "work", second.id.as_str()], "one guest profile, the latest");
        assert_ne!(first.id, second.id);
        assert_eq!((p.active_server_id.as_str(), second.name.as_str()), (second.id.as_str(), "Jam"));

        assert_eq!(jam_left(&settings).map(|s| s.id), Some("work".into()), "the profile open before the jams");
        let p = settings.current().unwrap();
        assert_eq!((p.servers.len(), p.active_server_id.as_str()), (2, "work"));
    }

    /// Picking an account's profile drops the guest profile open until then; the others keep their places.
    #[test]
    fn a_picked_profile_replaces_a_jam_guest() {
        let dir = nori_testdir::TempDir::new("host-pick");
        let settings = Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let own = |id: &str| SavedServer { id: id.into(), url: format!("http://{id}"), user: "ann".into(), ..Default::default() };
        prefs.servers = vec![own("home"), own("work")];
        prefs.active_server_id = "work".into();
        settings.put(prefs);
        jam_joined(&settings, JamPass { url: "http://friend".into(), api_key: nori_remote::guest_key("k"), kind: ServerKind::Subsonic }, "Jam");

        assert_eq!(profile_picked(&settings, "nope"), None);
        assert_eq!(settings.current().unwrap().servers.len(), 3, "nothing changes for a profile not saved");
        assert_eq!(profile_picked(&settings, "home"), Some(own("home")));
        let p = settings.current().unwrap();
        let ids: Vec<&str> = p.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!((ids, p.active_server_id.as_str()), (vec!["home", "work"], "home"));
        profile_picked(&settings, "work");
        let ids: Vec<String> = settings.current().unwrap().servers.into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["home", "work"], "switching back moves nothing");
    }

    #[test]
    fn plugin_jam_guest_is_signed_out_and_temporary() {
        let dir = nori_testdir::TempDir::new("host-plugin-jam");
        let settings = Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let kind = ServerKind::Plugin { id: "dev.example.music".into() };
        let own = SavedServer { id: "mine".into(), kind: kind.clone(), user: "private-account".into(), password: "private-cookie".into(), ..Default::default() };
        prefs.servers.push(own.clone());
        prefs.active_server_id = own.id.clone();
        settings.put(prefs);
        let guest = jam_joined(&settings, JamPass { url: "http://192.168.1.2:5678".into(), api_key: nori_remote::guest_key("lan-guestsecret"), kind: kind.clone() }, "Jam");
        assert_eq!(guest.kind, kind);
        assert!(guest.user.is_empty() && guest.password.is_empty());
        assert_eq!(jam_left(&settings).unwrap(), own);
    }

    /// With the profile open before the jam gone, leaving opens the first one saved, else the login.
    #[test]
    fn leaving_a_jam_falls_back_to_the_profile_used_last() {
        let dir = nori_testdir::TempDir::new("host-jam-back");
        let settings = Settings::new();
        let mut prefs = settings.open(&db_path(dir.path())).unwrap();
        let own = |id: &str| SavedServer { id: id.into(), url: format!("http://{id}"), user: "ann".into(), ..Default::default() };
        prefs.servers = vec![own("work"), own("home")];
        prefs.active_server_id = "gone".into();
        settings.put(prefs);
        let pass = JamPass { url: "http://friend".into(), api_key: nori_remote::guest_key("key"), kind: ServerKind::Subsonic };
        jam_joined(&settings, pass.clone(), "Jam");
        assert_eq!(jam_left(&settings).map(|s| s.id), Some("work".into()));

        let mut prefs = settings.current().unwrap();
        prefs.servers.clear();
        settings.put(prefs);
        jam_joined(&settings, pass, "Jam");
        assert_eq!(jam_left(&settings).map(|s| s.id), None, "the login");
        assert!(settings.current().unwrap().servers.is_empty());
    }

    /// Seeked's rule: a jump within the song, or a song coming in past its start, but not the music
    /// moving on at its pace, a pause, a stall, or a resume.
    #[cfg(feature = "desktop")]
    #[test]
    fn a_place_jumps_only_off_its_run() {
        let start = nori_time::Moment::now();
        let mut seen = PlaceSeen::default();
        // (seconds since start, index, id, ms, playing, buffering, pace, jumped)
        let looks = [
            (0.0, Some(0), "a", 0, true, false, 1.0, false),
            (10.0, Some(0), "a", 10_000, true, false, 1.0, false),
            (11.0, Some(0), "a", 11_040, true, false, 1.0, false),
            (12.0, Some(0), "a", 60_000, true, false, 1.0, true),
            (13.0, Some(0), "a", 61_000, false, false, 1.0, false),
            (40.0, Some(0), "a", 61_000, false, false, 1.0, false),
            (41.0, Some(0), "a", 20_000, false, false, 1.0, true),
            (90.0, Some(0), "a", 20_000, true, false, 1.0, false),
            (93.0, Some(0), "a", 0, true, false, 1.0, true),
            (94.0, Some(1), "b", 120, true, false, 1.0, false),
            (100.0, Some(2), "c", 15_000, true, false, 1.5, true),
            (102.0, Some(2), "c", 18_000, true, false, 1.0, false),
            (104.0, Some(2), "c", 0, true, false, 1.0, true),
            (105.0, Some(2), "d", 30_000, true, false, 1.0, true),
            (106.0, None, "", 0, false, false, 1.0, false),
            (107.0, Some(2), "d", 0, true, false, 1.0, false),
            (108.0, Some(2), "d", 1_000, true, true, 1.0, false),
            (110.0, Some(2), "d", 1_000, true, false, 1.0, false),
            (111.0, Some(2), "d", 2_000, true, false, 1.0, false),
        ];
        for (n, (t, index, id, ms, playing, buffering, pace, jumped)) in looks.into_iter().enumerate() {
            let state = if playing { State::Playing } else { State::Paused };
            let at = start + Duration::from_secs_f64(t);
            let status = Status { state, index, id: index.map(|_| id.to_string()).map(ItemKey::own), position_ms: ms, at, buffering, pace, ..Status::default() };
            assert_eq!(seen.jumped(&status), jumped, "look {n}");
        }
    }
}
