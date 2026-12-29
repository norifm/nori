//! macOS WidgetKit bridge: exports compact, ready-to-render snapshots and cached covers to the
//! widget extension's container, handles interactive AppIntent commands over a local Unix socket,
//! and triggers WidgetCenter reloads when state changes. Never polls and never starts downloads.

use std::collections::{hash_map::RandomState, HashSet};
use std::ffi::{c_char, c_int, c_void, CString};
use std::hash::BuildHasher;
use std::io::{self, BufRead, BufReader, Read as _, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nori_core::browse::{StatsPeriod, StatsSource};
use nori_core::Keyed;
use nori_host::session::Handle;
use nori_host::Fetch;
use nori_look::cover::CoverColours;
use nori_look::dress;
use serde::{Deserialize, Serialize};

use crate::look::{self, Look, Today};
use crate::session::{Msg, Tx};
use crate::words;

/// Bundle identifier of the embedded macOS WidgetKit extension.
const EXTENSION_BUNDLE_ID: &str = "dev.nori.desktop.widgets";

/// Widget kinds matching `macos/Widgets/Sources/WidgetKinds.swift`.
const KIND_NOW_PLAYING: &str = "dev.nori.desktop.widgets.now-playing";
const KIND_UP_NEXT: &str = "dev.nori.desktop.widgets.up-next";
const KIND_LISTENING_JOURNAL: &str = "dev.nori.desktop.widgets.listening-journal";

const DIRTY_PLAYER: u8 = 1 << 0;
const DIRTY_THEME: u8 = 1 << 1;
const DIRTY_LIBRARY: u8 = 1 << 2;
const DIRTY_ALL: u8 = DIRTY_PLAYER | DIRTY_THEME | DIRTY_LIBRARY;

/// Route requested by a widget tap or deep link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WidgetRoute {
    Player,
    Queue,
    Devices,
    Stats,
    History,
    Library,
    Settings,
    Album { id: String, source: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetSnapshot {
    pub schema_version: u32,
    pub updated_at_ms: i64,
    pub app_running: bool,
    pub theme: LookSnapshot,
    pub now_playing: Option<NowPlayingSnapshot>,
    pub queue: QueueSnapshot,
    pub journal: JournalSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookSnapshot {
    pub dark: bool,
    pub midnight: bool,
    pub covers_tint: bool,
    pub page: u32,
    pub surface: u32,
    pub ink: u32,
    pub quiet: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub pill: u32,
    pub pill_ink: u32,
    pub hairline: u32,
    pub veil_13: u32,
    pub veil_6: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlayingSnapshot {
    pub song_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: Option<String>,
    pub source: Option<String>,
    pub cover_file: Option<String>,
    pub playing: bool,
    /// The Jam can keep playing while a guest's own listening is paused.
    pub clock_running: Option<bool>,
    pub buffering: bool,
    pub duration_ms: i64,
    pub position_ms: i64,
    pub position_at_ms: i64,
    pub speed: f32,
    pub favorite: bool,
    pub remote_device: Option<String>,
    pub cover_look: Option<LookSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSnapshot {
    pub revision: String,
    pub shuffle: bool,
    pub repeat: String,
    pub from: Option<String>,
    pub total: usize,
    pub upcoming: Vec<QueueRowSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueRowSnapshot {
    pub index: usize,
    pub order_pos: usize,
    pub title: String,
    pub artist: String,
    pub duration_ms: i64,
    pub cover_file: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalSnapshot {
    pub total_ms: i64,
    pub plays: u32,
    pub active_days: u32,
    pub days: Vec<JournalDaySnapshot>,
    pub top_albums: Vec<TopAlbumSnapshot>,
    pub recent_plays: Vec<RecentPlaySnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalDaySnapshot {
    pub label: String,
    pub weekday: u8,
    pub ms: i64,
    pub plays: u32,
    pub is_today: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopAlbumSnapshot {
    pub id: String,
    pub source: Option<String>,
    pub title: String,
    pub artist: String,
    pub plays: u32,
    pub listened_ms: i64,
    pub cover_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPlaySnapshot {
    pub title: String,
    pub artist: String,
    pub album_id: Option<String>,
    pub source: Option<String>,
    pub played_at_ms: i64,
    pub cover_file: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum WidgetCommand {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Favorite,
    Jump {
        revision: String,
        index: usize,
    },
    PlayAlbum {
        id: String,
        source: Option<String>,
    },
    Open {
        route: String,
        id: Option<String>,
        source: Option<String>,
    },
}

struct SharedState {
    system_dark: bool,
    now_cover: Option<CoverColours>,
    cached_journal: JournalSnapshot,
    last_snapshot: Option<WidgetSnapshot>,
}

struct Inner {
    h: Handle,
    tx: Tx,
    session_id: u64,
    dir: PathBuf,
    sock_path: PathBuf,
    keys: RandomState,
    dirty: AtomicU8,
    closed: AtomicBool,
    wake: (Mutex<bool>, Condvar),
    state: Mutex<SharedState>,
}

pub struct Bridge {
    inner: Arc<Inner>,
}

impl Bridge {
    /// Schedules a player/queue/cover snapshot update (coalesced on the worker thread).
    pub fn player_changed(&self, now_cover: Option<CoverColours>, system_dark: bool) {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.now_cover = now_cover;
            st.system_dark = system_dark;
        }
        self.mark(DIRTY_PLAYER);
    }

    /// Schedules a theme/season snapshot update.
    pub fn theme_changed(&self, system_dark: bool) {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.system_dark = system_dark;
        }
        self.mark(DIRTY_THEME);
    }

    /// Refresh listening stats after a library or history update.
    pub fn library_changed(&self) {
        self.mark(DIRTY_LIBRARY);
    }

    fn mark(&self, bits: u8) {
        self.inner.dirty.fetch_or(bits, Ordering::Release);
        let (lock, cv) = &self.inner.wake;
        if let Ok(mut pending) = lock.lock() {
            *pending = true;
            cv.notify_one();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.inner.closed.store(true, Ordering::Release);
        let (lock, cv) = &self.inner.wake;
        if let Ok(mut pending) = lock.lock() {
            *pending = true;
            cv.notify_all();
        }
        let _ = UnixStream::connect(&self.inner.sock_path);
        let _ = std::fs::remove_file(&self.inner.sock_path);
        // Mark app closed and paused so widgets never display a stale Pause button.
        if let Ok(mut st) = self.inner.state.lock() {
            if let Some(mut snap) = st.last_snapshot.take() {
                snap.app_running = false;
                snap.updated_at_ms = now_ms();
                if let Some(np) = snap.now_playing.as_mut() {
                    np.playing = false;
                    np.clock_running = Some(false);
                    np.buffering = false;
                }
                let _ = write_snapshot(&self.inner.dir, &snap);
                reload_widgets(Some(KIND_NOW_PLAYING));
                reload_widgets(Some(KIND_UP_NEXT));
            }
        }
    }
}

/// Starts the macOS widget snapshot & command bridge for this session.
pub fn start(h: Handle, tx: Tx, session_id: u64) -> Option<Bridge> {
    if cfg!(test) || std::env::var_os("NORI_DISABLE_WIDGETS").is_some() {
        return None;
    }
    let (dir, sock_path) = widget_paths()?;
    start_in(h, tx, session_id, dir, sock_path).ok()
}

fn start_in(h: Handle, tx: Tx, session_id: u64, dir: PathBuf, sock_path: PathBuf) -> io::Result<Bridge> {
    std::fs::create_dir_all(dir.join("covers"))?;
    if let Some(parent) = sock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;

    let inner = Arc::new(Inner {
        h,
        tx,
        session_id,
        dir,
        sock_path,
        keys: RandomState::new(),
        dirty: AtomicU8::new(DIRTY_ALL),
        closed: AtomicBool::new(false),
        wake: (Mutex::new(true), Condvar::new()),
        state: Mutex::new(SharedState {
            system_dark: false,
            now_cover: None,
            cached_journal: JournalSnapshot::default(),
            last_snapshot: None,
        }),
    });

    // Background snapshot writer (coalesces bursts, never blocks UI).
    let writer = inner.clone();
    std::thread::Builder::new()
        .name("nori-widgets-writer".into())
        .spawn(move || writer.writer_loop())?;

    // Background command socket for interactive AppIntent buttons.
    let cmd = inner.clone();
    std::thread::Builder::new()
        .name("nori-widgets-cmd".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                if cmd.closed.load(Ordering::Acquire) {
                    break;
                }
                let s = cmd.clone();
                nori_host::spawn("nori-widget-intent", move || {
                    let _ = s.handle_client(stream);
                });
            }
        })?;

    Ok(Bridge { inner })
}

/// Shared directory and command socket inside the widget extension's own sandbox container.
/// Both the unsandboxed desktop app and the sandboxed extension can read/write here without
/// requiring an App Group provisioning profile or Apple Developer Team ID.
fn widget_paths() -> Option<(PathBuf, PathBuf)> {
    if let Some(custom) = std::env::var_os("NORI_WIDGET_DIR") {
        let dir = PathBuf::from(custom);
        let sock = dir.join("w.sock");
        return Some((dir, sock));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let container = home.join("Library/Containers").join(EXTENSION_BUNDLE_ID).join("Data");
    let dir = container.join("Library/Application Support/nori-widgets");
    let sock = container.join("tmp/w.sock");
    Some((dir, sock))
}

impl Inner {
    fn writer_loop(&self) {
        let (lock, cv) = &self.wake;
        loop {
            {
                let mut pending = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*pending && !self.closed.load(Ordering::Acquire) {
                    pending = cv.wait(pending).unwrap_or_else(|e| e.into_inner());
                }
                *pending = false;
            }
            if self.closed.load(Ordering::Acquire) {
                break;
            }
            // Brief coalescing window so rapid track skips or theme updates become one write.
            std::thread::sleep(Duration::from_millis(120));
            if self.closed.load(Ordering::Acquire) {
                break;
            }
            let bits = self.dirty.swap(0, Ordering::AcqRel);
            if bits == 0 {
                continue;
            }
            self.export_snapshot(bits);
        }
    }

    fn export_snapshot(&self, bits: u8) {
        let (system_dark, now_cover) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.system_dark, st.now_cover.clone())
        };

        let today = Today::now();
        let prefs = self.h.core.session.settings.prefs(|p| p.clone());
        let plain_look = look::plain(&self.h.core.session, &prefs, system_dark, today);
        let dark = look::is_dark(&prefs, system_dark);
        let midnight = prefs.theme == nori_core::settings::ThemeMode::Midnight;
        let covers_tint = prefs.theme.covers_tint_pages();
        let theme_snap = look_snapshot(&plain_look, dark, midnight, covers_tint);

        let now = self.h.now();
        let now_playing = now.song.as_ref().map(|song| {
            let cover_file = song.cover_art.as_deref().and_then(|id| self.export_cover(id, 480));
            let cover_look = now_cover.as_ref().filter(|_| covers_tint).map(|c| {
                let l = look::cover(&self.h.core.session, &prefs, system_dark, today, c);
                look_snapshot(&l, dark, midnight, covers_tint)
            });
            let remote_device = (!matches!(self.h.playback(), nori_host::player::Playback::Here))
                .then(|| now.device.clone())
                .flatten()
                .filter(|d| !d.is_empty());
            NowPlayingSnapshot {
                song_id: song.id.clone(),
                title: words::title(&song.title).to_string(),
                artist: song.artist.clone(),
                album: words::album(&song.album, song.album_id.as_deref()).to_string(),
                album_id: song.album_id.clone(),
                source: song.source.clone(),
                cover_file,
                playing: now.playing,
                clock_running: Some(now.state == nori_engine::State::Playing),
                buffering: now.buffering,
                duration_ms: song.duration as i64 * 1000,
                position_ms: now.position_now().max(0),
                position_at_ms: now_ms(),
                speed: now.pace,
                favorite: self.h.song_starred(&song.key(), song.starred),
                remote_device,
                cover_look,
            }
        });

        let queue = self.build_queue();

        let journal = if bits & DIRTY_LIBRARY != 0 {
            let journal = self.build_journal();
            self.state.lock().unwrap_or_else(|e| e.into_inner()).cached_journal = journal.clone();
            journal
        } else {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).cached_journal.clone()
        };

        let snap = WidgetSnapshot {
            schema_version: 1,
            updated_at_ms: now_ms(),
            app_running: true,
            theme: theme_snap,
            now_playing,
            queue,
            journal,
        };

        if write_snapshot(&self.dir, &snap).is_ok() {
            self.prune_covers(&snap);
            if let Ok(mut st) = self.state.lock() {
                st.last_snapshot = Some(snap);
            }
            if bits & DIRTY_THEME != 0 {
                reload_widgets(None);
            } else {
                if bits & DIRTY_PLAYER != 0 {
                    reload_widgets(Some(KIND_NOW_PLAYING));
                    reload_widgets(Some(KIND_UP_NEXT));
                }
                if bits & DIRTY_LIBRARY != 0 {
                    reload_widgets(Some(KIND_LISTENING_JOURNAL));
                }
            }
        }
    }

    fn queue_revision(&self, q: &nori_host::player::QueueShown) -> String {
        let device = self.h.elsewhere().map(|e| e.mirror.id);
        format!("{:x}", self.keys.hash_one((device, q.view.rev, q.jam, q.rows.now)))
    }

    fn build_queue(&self) -> QueueSnapshot {
        let q = self.h.queue_shown(None);
        let revision = self.queue_revision(&q);
        let now_pos = q.rows.now.max(-1);
        let start = (now_pos + 1).max(0) as usize;
        let upcoming = q
            .rows
            .order
            .iter()
            .enumerate()
            .skip(start)
            .take(6)
            .filter_map(|(order_pos, &index)| {
                let song = q.songs.get(index as usize)?;
                Some(QueueRowSnapshot {
                    index: index as usize,
                    order_pos,
                    title: words::title(&song.title).to_string(),
                    artist: song.artist.clone(),
                    duration_ms: song.duration as i64 * 1000,
                    cover_file: song.cover_art.as_deref().and_then(|id| self.export_cover(id, 240)),
                })
            })
            .collect();
        let repeat = match q.view.repeat {
            1 => "all",
            2 => "one",
            _ => "off",
        };
        QueueSnapshot {
            revision,
            shuffle: q.view.shuffle,
            repeat: repeat.into(),
            from: q.rows.from.clone(),
            total: q.view.len as usize,
            upcoming,
        }
    }

    fn build_journal(&self) -> JournalSnapshot {
        let now_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let offset_s = nori_core::library::local_offset_s(now_s);
        let tz_offset_ms = (offset_s * 1000) as i32;

        let stats = self
            .h
            .core
            .stats_page(StatsPeriod::Week, StatsSource::Device, tz_offset_ms)
            .map(|p| p.stats)
            .unwrap_or_default();

        let recent_entries = self
            .h
            .core
            .history_recent(250, None, false)
            .map(|(entries, _)| entries)
            .unwrap_or_default();

        let days = build_seven_days(&recent_entries, now_s, offset_s);

        let top_albums = stats
            .top_albums
            .into_iter()
            .take(3)
            .map(|a| {
                // Find an artist from recent history if present.
                let artist = recent_entries
                    .iter()
                    .find(|e| {
                        if a.id.is_empty() {
                            e.song.album == a.name
                        } else {
                            e.song.source == a.source && e.song.album_id.as_deref() == Some(a.id.as_str())
                        }
                    })
                    .map(|e| e.song.artist.clone())
                    .unwrap_or_default();
                TopAlbumSnapshot {
                    id: a.id,
                    source: a.source,
                    title: a.name,
                    artist,
                    plays: a.plays,
                    listened_ms: a.listened_ms,
                    cover_file: a.cover_art.as_deref().and_then(|id| self.export_cover(id, 240)),
                }
            })
            .collect();

        let recent_plays = recent_entries
            .into_iter()
            .take(4)
            .map(|e| RecentPlaySnapshot {
                title: words::title(&e.song.title).to_string(),
                artist: e.song.artist,
                album_id: e.song.album_id,
                source: e.song.source,
                played_at_ms: e.started_ms,
                cover_file: e.song.cover_art.as_deref().and_then(|id| self.export_cover(id, 160)),
            })
            .collect();

        JournalSnapshot {
            total_ms: stats.listened_ms,
            plays: stats.plays,
            active_days: stats.active_days,
            days,
            top_albums,
            recent_plays,
        }
    }

    /// Exports an ALREADY-CACHED cover file into `<dir>/covers/<key>.img` without ever starting a
    /// network fetch or provider download.
    fn export_cover(&self, cover_id: &str, px: u32) -> Option<String> {
        let covers = self.h.covers.as_ref()?;
        let (own, stand_ins) = self.h.core.cover_addresses(cover_id, px)?;
        let disk = covers.disk();

        for url in std::iter::once(&own).chain(stand_ins.iter()) {
            // Check local file:// covers directly.
            if let Some(path) = url.strip_prefix("file://") {
                let src = Path::new(path);
                if src.is_file() {
                    return copy_cover_file(&self.dir, url, src);
                }
            }
            // Check nori-covers disk cache (both normalized key and legacy address key).
            if let Some(disk) = disk {
                for key in [covers.key(url), nori_covers::disk::Key::of_address(url)] {
                    let src = disk.path(key);
                    if src.is_file() {
                        return copy_cover_file(&self.dir, url, &src);
                    }
                }
            }
        }
        None
    }

    fn prune_covers(&self, snap: &WidgetSnapshot) {
        let mut keep = HashSet::new();
        if let Some(np) = &snap.now_playing {
            if let Some(f) = &np.cover_file {
                keep.insert(f.clone());
            }
        }
        for row in &snap.queue.upcoming {
            if let Some(f) = &row.cover_file {
                keep.insert(f.clone());
            }
        }
        for a in &snap.journal.top_albums {
            if let Some(f) = &a.cover_file {
                keep.insert(f.clone());
            }
        }
        for r in &snap.journal.recent_plays {
            if let Some(f) = &r.cover_file {
                keep.insert(f.clone());
            }
        }
        let covers_dir = self.dir.join("covers");
        let Ok(entries) = std::fs::read_dir(&covers_dir) else { return };
        let files: Vec<_> = entries.flatten().collect();
        if files.len() <= 64 {
            return;
        }
        for e in files {
            if let Some(name) = e.file_name().to_str() {
                if !keep.contains(name) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    fn handle_client(&self, mut stream: UnixStream) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut bytes = Vec::new();
        BufReader::new((&stream).take(16_385)).read_until(b'\n', &mut bytes)?;
        let result = match serde_json::from_slice::<WidgetCommand>(&bytes) {
            Ok(cmd) => self.run_command(cmd),
            Err(_) => Err("Invalid widget command"),
        };
        let reply = match result {
            Ok(()) => serde_json::json!({"ok": true}),
            Err(err) => serde_json::json!({"ok": false, "error": err}),
        };
        stream.write_all(reply.to_string().as_bytes())
    }

    fn run_command(&self, cmd: WidgetCommand) -> Result<(), &'static str> {
        let h = &self.h;
        match cmd {
            WidgetCommand::Toggle => {
                h.toggle();
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Play => {
                h.resume();
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Pause => {
                h.halt();
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Next => {
                h.next();
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Previous => {
                h.previous();
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Favorite => {
                let now = h.now();
                let Some(song) = now.song else {
                    return Err("Nothing playing");
                };
                let next = !h.song_starred(&song.key(), song.starred);
                h.star_song(song.key(), next, h.playback().mirrored());
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Jump { revision, index } => {
                let q = h.queue_shown(None);
                if self.queue_revision(&q) != revision || index >= q.songs.len() {
                    self.export_snapshot(DIRTY_PLAYER);
                    return Err("Queue changed");
                }
                h.jump(index);
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::PlayAlbum { id, source } => {
                h.play_later(Fetch::Album(id, source), false);
                self.export_snapshot(DIRTY_PLAYER);
            }
            WidgetCommand::Open { route, id, source } => {
                let target = match route.as_str() {
                    "player" => WidgetRoute::Player,
                    "queue" => WidgetRoute::Queue,
                    "devices" => WidgetRoute::Devices,
                    "stats" => WidgetRoute::Stats,
                    "history" => WidgetRoute::History,
                    "library" => WidgetRoute::Library,
                    "settings" => WidgetRoute::Settings,
                    "album" => WidgetRoute::Album { id: id.ok_or("Missing album id")?, source },
                    _ => WidgetRoute::Player,
                };
                self.tx.send(Msg::From(self.session_id, Box::new(Msg::WidgetOpen(target))));
            }
        }
        Ok(())
    }
}

fn look_snapshot(look: &Look, dark: bool, midnight: bool, covers_tint: bool) -> LookSnapshot {
    let t = look.table();
    LookSnapshot {
        dark,
        midnight,
        covers_tint,
        page: t[dress::BACKGROUND],
        surface: t[dress::SURFACE_CONTAINER],
        ink: t[dress::ON],
        quiet: t[dress::ON_VARIANT],
        accent: t[dress::ACCENT],
        on_accent: t[dress::ON_PRIMARY],
        pill: t[dress::PILL],
        pill_ink: t[dress::PILL_INK],
        hairline: t[dress::OUTLINE_VARIANT],
        veil_13: t[dress::VEIL_13],
        veil_6: t[dress::VEIL_6],
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Computes the last 7 local calendar days ending on today, oldest first.
pub(crate) fn build_seven_days(entries: &[nori_core::HistoryEntry], now_s: i64, offset_s: i64) -> Vec<JournalDaySnapshot> {
    const DAY_S: i64 = 86_400;
    const LABELS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];
    let today_day = (now_s + offset_s).div_euclid(DAY_S);
    let first_day = today_day - 6;

    let mut ms = [0i64; 7];
    let mut plays = [0u32; 7];
    for e in entries {
        let local_day = (e.started_ms.div_euclid(1000) + offset_s).div_euclid(DAY_S);
        let idx = local_day - first_day;
        if (0..7).contains(&idx) {
            ms[idx as usize] += e.heard_ms.max(0);
            plays[idx as usize] += 1;
        }
    }

    (0..7)
        .map(|i| {
            let day_num = first_day + i as i64;
            // 1970-01-01 was Thursday (index 3 in Mon=0..Sun=6).
            let weekday = (day_num + 3).rem_euclid(7) as usize;
            JournalDaySnapshot {
                label: LABELS[weekday].into(),
                weekday: weekday as u8,
                ms: ms[i],
                plays: plays[i],
                is_today: i == 6,
            }
        })
        .collect()
}

fn copy_cover_file(dir: &Path, url: &str, src: &Path) -> Option<String> {
    // Deterministic short filename from URL using FNV-1a 64-bit.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let name = format!("{h:016x}.img");
    let dst = dir.join("covers").join(&name);
    if dst.is_file() {
        return Some(name);
    }
    let tmp = dir.join("covers").join(format!(".{name}.{}.tmp", std::process::id()));
    if std::fs::copy(src, &tmp).is_ok() && std::fs::rename(&tmp, &dst).is_ok() {
        return Some(name);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

fn write_snapshot(dir: &Path, snap: &WidgetSnapshot) -> io::Result<()> {
    let json = serde_json::to_vec(snap).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".snapshot.{}.tmp", std::process::id()));
    let dst = dir.join("snapshot.json");
    std::fs::write(&tmp, &json)?;
    std::fs::rename(&tmp, &dst)
}

// Optional dynamic bridge to WidgetKit (`libNoriWidgetBridge.dylib` in `nori.app/Contents/Frameworks`).
// Keeps `crates/desktop` pure Rust so Linux cross-compilation and `cargo test` need no Swift toolchain.
type WidgetFn = unsafe extern "C" fn();
type ReloadKindFn = unsafe extern "C" fn(*const c_char);

struct ReloadBridge {
    register_host: Option<WidgetFn>,
    reload_all: Option<WidgetFn>,
    reload_kind: Option<ReloadKindFn>,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: c_int = 0x1;

fn reload_bridge() -> &'static ReloadBridge {
    static BRIDGE: OnceLock<ReloadBridge> = OnceLock::new();
    BRIDGE.get_or_init(|| {
        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(macos_dir) = exe.parent() {
                if let Some(contents) = macos_dir.parent() {
                    candidates.push(contents.join("Frameworks/libNoriWidgetBridge.dylib"));
                }
            }
        }
        for path in candidates {
            if !path.is_file() {
                continue;
            }
            let Ok(cpath) = CString::new(path.to_string_lossy().as_bytes()) else { continue };
            // SAFETY: loading a verified companion dylib from our own app bundle.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_LAZY) };
            if handle.is_null() {
                continue;
            }
            let register = unsafe { dlsym(handle, c"nori_widgets_register_host".as_ptr()) };
            let all = unsafe { dlsym(handle, c"nori_widgets_reload_all".as_ptr()) };
            let kind = unsafe { dlsym(handle, c"nori_widgets_reload_kind".as_ptr()) };
            return ReloadBridge {
                register_host: (!register.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, WidgetFn>(register) }),
                reload_all: (!all.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, WidgetFn>(all) }),
                reload_kind: (!kind.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, ReloadKindFn>(kind) }),
            };
        }
        ReloadBridge { register_host: None, reload_all: None, reload_kind: None }
    })
}

/// The gallery needs the current app's helper even before someone chooses a profile.
pub fn register_host() {
    if cfg!(test) || std::env::var_os("NORI_DISABLE_WIDGETS").is_some() {
        return;
    }
    nori_host::spawn("nori-widget-register", || {
        if let Some(register) = reload_bridge().register_host {
            // SAFETY: the bundled Swift bridge exports this no-argument C function.
            unsafe { register() }
        }
    });
}

fn reload_widgets(kind: Option<&str>) {
    let bridge = reload_bridge();
    match (kind, bridge.reload_kind, bridge.reload_all) {
        (Some(k), Some(f), _) => {
            if let Ok(ck) = CString::new(k) {
                unsafe { f(ck.as_ptr()) };
            }
        }
        (_, _, Some(f)) => unsafe { f() },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_days_buckets_entries_and_marks_today() {
        // 2026-12-14 12:00:00 UTC is a Monday.
        let now_s: i64 = 1_797_249_600;
        let entry = |days_ago: i64, heard_ms: i64| nori_core::HistoryEntry {
            started_ms: (now_s - days_ago * 86_400) * 1000,
            heard_ms,
            ..Default::default()
        };
        let entries = vec![
            entry(0, 180_000),
            entry(0, 240_000),
            entry(2, 300_000),
            entry(8, 999_000), // outside 7-day window
        ];
        let days = build_seven_days(&entries, now_s, 0);
        assert_eq!(days.len(), 7);
        assert!(days[6].is_today);
        assert!(!days[5].is_today);
        assert_eq!(days[6].plays, 2);
        assert_eq!(days[6].ms, 420_000);
        assert_eq!(days[4].plays, 1);
        assert_eq!(days[4].ms, 300_000);
        assert_eq!(days.iter().map(|d| d.plays).sum::<u32>(), 3);
    }

    #[test]
    fn write_snapshot_is_atomic_and_round_trips() {
        let dir = nori_testdir::TempDir::new("macos-widgets-snap");
        let snap = WidgetSnapshot {
            schema_version: 1,
            updated_at_ms: 12345,
            app_running: true,
            theme: LookSnapshot {
                dark: true,
                midnight: false,
                covers_tint: true,
                page: 0xFF0C_0C0C,
                surface: 0xFF17_171D,
                ink: 0xFFEB_EBEB,
                quiet: 0xFF9E_9EA8,
                accent: 0xFFD8_D0E8,
                on_accent: 0xFF14_1210,
                pill: 0xFFEB_EBEB,
                pill_ink: 0xFF0C_0C0C,
                hairline: 0x24EB_EBEB,
                veil_13: 0x21EB_EBEB,
                veil_6: 0x0FEB_EBEB,
            },
            now_playing: None,
            queue: QueueSnapshot::default(),
            journal: JournalSnapshot::default(),
        };
        write_snapshot(dir.path(), &snap).unwrap();
        let path = dir.path().join("snapshot.json");
        // A widget that already opened the file finishes reading the old snapshot.
        let reader = std::fs::File::open(&path).unwrap();
        let stopped = WidgetSnapshot { app_running: false, updated_at_ms: 23456, ..snap };
        write_snapshot(dir.path(), &stopped).unwrap();
        let parsed: WidgetSnapshot = serde_json::from_reader(reader).unwrap();
        assert_eq!(parsed.theme.page, 0xFF0C_0C0C);
        assert_eq!(parsed.updated_at_ms, 12345);
        assert!(parsed.app_running);

        let current: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(current["updatedAtMs"], 23456);
        assert_eq!(current["appRunning"], false);
    }
}
