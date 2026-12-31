//! Songs on disk in a client-named directory: the stream cache (by the core's `<source-qualified song>:<quality>` keys)
//! and downloads (by id), as plain files.
//!
//! A streamed song is written as it loads and becomes an entry only when whole; until then it is a
//! `.part` file. The cache is held to a size limit, evicting whole songs in [`CacheOrder`]'s order (unused
//! this run first, then least recently used).

#[cfg(feature = "core")]
mod visible;

use nori_player::key::ItemKey;
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::RandomState;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hashlink::LinkedHashMap;
use parking_lot::Mutex;

#[cfg(feature = "core")]
use nori_core::{settings::DownloadFolders, settings_store::Settings};

/// The stream cache's eviction order: keys an earlier run left and this one has not used go first, then
/// least recently used. Android's media3 cache is held to it too (crates/android stream_cache.rs).
#[derive(Default)]
pub struct CacheOrder {
    /// Oldest first. Each new leftover goes ahead of all earlier seeds and touches.
    used: LinkedHashMap<String, (), RandomState>,
}

impl CacheOrder {
    /// `key` was just used.
    pub fn touch(&mut self, key: &str) {
        if self.used.to_back(key).is_none() {
            self.used.insert(key.to_string(), ());
        }
    }

    /// The keys the cache held at startup; unknown ones join as older than anything used.
    pub fn seed<'a>(&mut self, held: impl IntoIterator<Item = &'a str>) {
        for k in held {
            if !self.used.contains_key(k) {
                self.used.insert_front(k.to_string(), ());
            }
        }
    }

    /// The next key to drop, forgotten as it is returned (a later use makes it known again).
    pub fn pop_oldest(&mut self) -> Option<String> {
        self.used.pop_front().map(|(key, ())| key)
    }

    /// Every cached copy of song `id` at any quality (`nori_net::stream_cache_key`: its text, a colon and
    /// the quality, which never holds a colon), forgotten as they are returned (the caller drops them).
    pub fn copies(&mut self, id: &ItemKey) -> Vec<String> {
        let text = id.text();
        let keys: Vec<String> = self.used.keys().filter(|k| k.rsplit_once(':').is_some_and(|(before, _)| before == text)).cloned().collect();
        for k in &keys {
            self.used.remove(k);
        }
        keys
    }

    /// `key` is no longer cached.
    pub fn forget(&mut self, key: &str) {
        self.used.remove(key);
    }

    /// The cache was emptied.
    pub fn clear(&mut self) {
        self.used.clear();
    }

    /// Evicts [`CacheOrder::pop_oldest`] keys through `remove` while `space()` exceeds `max_bytes`. Twin of
    /// `ResizableEvictor.trimLocked` (core/.../playback/MediaSources.kt).
    pub fn trim(&mut self, max_bytes: i64, mut space: impl FnMut() -> i64, mut remove: impl FnMut(&str)) {
        while space() > max_bytes {
            let Some(key) = self.pop_oldest() else { return };
            remove(&key);
        }
    }
}

const STREAM: &str = "stream";
const DOWNLOADS: &str = "downloads";
const PART: &str = ".part";
/// The downloads' writers' locks ([`Store::download_writing`]), a folder of their own: no download's name
/// is ever a lock's, and nothing that reads the downloads sees them.
const LOCKS: &str = "locks";

/// A key as a portable file name: alphanumerics, `-`, `_` and non-leading `.` kept, the rest `%XX`.
fn file_name(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 8);
    for b in key.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || (b == b'.' && !out.is_empty()) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Whether `entry` is a part of the download whose file is `file`: `<file>.<quality>.part`, or `<file>.part`
/// from before qualities were kept apart.
fn part_of(file: &str, entry: &str) -> bool {
    entry.strip_suffix(PART).and_then(|n| n.strip_prefix(file)).is_some_and(|q| q.is_empty() || q.strip_prefix('.').is_some_and(|q| !q.contains('.')))
}

/// What a download that did not finish left on disk.
pub(crate) struct Part {
    pub path: PathBuf,
    /// The length its file had as its first bytes came; None where the server said none.
    pub len: Option<u64>,
    /// `<file>.<quality>`, which its name starts with.
    stem: String,
}

impl Part {
    fn new(folder: &Path, stem: String) -> Part {
        Part { path: folder.join(format!("{stem}{PART}")), len: None, stem }
    }

    /// The length `path` names, where it is a part of `stem`'s: `<stem>.part` or `<stem>-<length>.part`.
    fn len_of(stem: &str, path: &Path) -> Option<Option<u64>> {
        let rest = path.file_name()?.to_str()?.strip_suffix(PART)?.strip_prefix(stem)?;
        if rest.is_empty() { Some(None) } else { rest.strip_prefix('-')?.parse().ok().map(Some) }
    }

    /// Starts over, the file `len` long as the server says now.
    #[cfg(feature = "core")]
    pub(crate) fn anew(&mut self, len: Option<u64>) {
        let _ = fs::remove_file(&self.path);
        self.set_length(len);
    }

    #[cfg(feature = "core")]
    fn set_length(&mut self, len: Option<u64>) {
        let end = len.map_or_else(String::new, |l| format!("-{l}"));
        self.path.set_file_name(format!("{}{end}{PART}", self.stem));
        self.len = len;
    }
}

/// A single response can be split across several range requests. Keep
/// buffered bytes and their logical offset together across those requests.
#[cfg(feature = "core")]
pub(crate) struct DownloadWriter<'a> {
    pub part: &'a mut Part,
    file: Option<File>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    card: Option<Box<visible::exfat::stream::Card>>,
}

#[cfg(feature = "core")]
impl<'a> DownloadWriter<'a> {
    pub fn new(_store: &Store, part: &'a mut Part, _name: &str, _request: Option<&str>) -> io::Result<Self> {
        Ok(Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            card: _request.map(|key| visible::exfat::stream::Card::open(&_store.dir, part, _name, key)).transpose()?.flatten(),
            part, file: None,
        })
    }

    pub fn size(&self) -> io::Result<u64> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = &self.card {
            return Ok(card.size());
        }
        match fs::metadata(&self.part.path) {
            Ok(m) => Ok(m.len()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// The file the song is written to, whole from its first byte, where it is a plain one.
    pub fn written(&self) -> Option<crate::arriving::Written> {
        self.file.as_ref().map(|_| crate::arriving::Written { path: self.part.path.clone(), from: 0, late: 0 })
    }

    pub fn begin(&mut self, append: bool, len: Option<u64>) -> io::Result<()> {
        self.file = None;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = &mut self.card {
            if !append {
                card.restart()?;
                self.part.len = len;
            }
            return Ok(());
        }
        if !append {
            self.part.anew(len);
        }
        self.file = Some(File::options().create(true).write(true).append(append).truncate(!append).open(&self.part.path)?);
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn fallback(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.card = None;
        self.begin(false, self.part.len)?;
        self.file.as_mut().unwrap().write_all(&bytes)
    }

    pub fn write(&mut self, bytes: &[u8], _layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = &mut self.card {
            if let Some(prefix) = card.write(bytes, self.part.len, _layout)? {
                self.fallback(prefix)?;
            }
            return Ok(());
        }
        self.file.as_mut().unwrap().write_all(bytes)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = &mut self.card {
            if let Some(prefix) = card.flush()? {
                self.fallback(prefix)?;
            }
        }
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        Ok(())
    }

    // Stop removes the queue row. Preserve its bytes like an ordinary part,
    // without leaving a token-headed track visible in the music folder.
    pub fn pause(&mut self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = self.card.take() {
            self.part.set_length(self.part.len);
            card.pause(&self.part.path)?;
        }
        Ok(())
    }

    pub fn finish(mut self, store: &Store, name: &str, request: Option<&str>, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
        self.flush()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(card) = self.card {
            return card.finish();
        }
        store.finish_download(&self.part.path, name, request, layout)
    }
}

/// The right to write the download saved under `name` in the store at `dir` ([`Store::download_writing`]).
fn writing(dir: &Path, name: &str) -> io::Result<File> {
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCKS).join(file_name(name)))?;
    lock.lock()?;
    Ok(lock)
}

/// The key of an entry's file name; None for anything else.
fn key_of(name: &str) -> Option<String> {
    if name.ends_with(PART) {
        return None;
    }
    let b = name.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(name.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

struct Held {
    /// Bytes cached, once counted.
    bytes: Option<u64>,
    limit: u64,
    /// Keys being written: one writer each (a second would truncate the first's file).
    writing: HashSet<String>,
    /// Keys whose partial entry the fetching ahead left for the player to resume.
    left: HashSet<String>,
}

/// The downloads folder as [`Store::saved_downloads`] read it, by file name.
#[derive(Debug, Default)]
pub struct SavedDownloads {
    whole: HashSet<String>,
    parts: HashSet<String>,
}

impl SavedDownloads {
    /// Whether the download saved under `name` is there whole (`whole`), or in part (not `whole`): a waiting
    /// download's own bytes are a part, never another's whole file of the same name.
    pub fn has(&self, name: &str, whole: bool) -> bool {
        let file = file_name(name);
        if whole { self.whole.contains(&file) } else { self.parts.contains(&file) }
    }
}

/// Private staging directory, also home to downloads made before visible files.
#[cfg(feature = "core")]
pub fn download_folder(dir: &Path, parent: &Path) -> PathBuf {
    let owner = dir.parent().and_then(Path::file_name).unwrap_or_else(|| std::ffi::OsStr::new("nori"));
    parent.join(".nori-downloads").join(owner)
}

/// A chosen directory may already contain links with the staging folders' names.
#[cfg(feature = "core")]
pub fn prepare_download_staging(dir: &Path, parent: &Path) -> io::Result<PathBuf> {
    let path = download_folder(dir, parent);
    visible::directory(parent.join(".nori-downloads").as_path(), true)?;
    visible::directory(&path, true)?;
    Ok(path)
}

/// Only a fresh selection opts an existing folder into visible downloads.
#[cfg(feature = "core")]
pub fn prepare_download_folder(dir: &Path, parent: &Path) -> io::Result<PathBuf> {
    let path = prepare_download_staging(dir, parent)?;
    fs::create_dir_all(visible::index(dir, &path))?;
    Ok(path)
}

struct DownloadDirs {
    selected: PathBuf,
    others: Vec<PathBuf>,
}

impl DownloadDirs {
    #[cfg(feature = "core")]
    fn for_device(dir: &Path, folders: &DownloadFolders) -> Self {
        let custom = |path: &String| download_folder(dir, Path::new(path));
        let mut others: Vec<_> = folders.previous.iter().map(custom).collect();
        let original = dir.join(DOWNLOADS);
        let selected = match &folders.selected {
            Some(path) => {
                others.push(original);
                custom(path)
            }
            None => original,
        };
        Self { selected, others }
    }

    fn all(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.selected).chain(&self.others)
    }
}

/// A private download or a previously published file in a custom folder.
fn finished_file(_dir: &Path, folder: &Path, file: &str) -> Option<(PathBuf, fs::Metadata)> {
    let path = folder.join(file);
    if let Ok(meta) = path.metadata() {
        if meta.is_file() {
            return Some((path, meta));
        }
    }
    #[cfg(feature = "core")]
    if folder.parent() != Some(_dir) {
        return visible::resolve(folder, &visible::index(_dir, folder).join(file)).ok();
    }
    None
}

/// Told the key of a streamed song that became whole ([`Store::on_whole`]).
pub type OnWhole = Box<dyn Fn(&str) + Send + Sync>;

/// The songs on disk, shared by loaders, the downloader and the measurer.
pub struct Store {
    dir: PathBuf,
    #[cfg(feature = "core")]
    settings: Option<Arc<Settings>>,
    order: Mutex<CacheOrder>,
    held: Mutex<Held>,
    /// [`Store::fetch_ahead`].
    pub(crate) ahead: Arc<crate::ahead::Ahead>,
    /// [`Store::on_whole`] listeners.
    whole: Mutex<Vec<OnWhole>>,
    me: std::sync::Weak<Store>,
}

/// Keep the old file independent until publication succeeds, including for
/// callers that still have it open. APFS can share the data blocks safely.
#[cfg(feature = "core")]
fn stage_move(mut from: File, temp: &Path) -> io::Result<()> {
    let source = from.metadata()?;
    if !source.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::{ffi::OsStrExt, fs::{MetadataExt, OpenOptionsExt}, io::AsRawFd};
        let path = CString::new(temp.as_os_str().as_bytes())?;
        // Cloning preserves mode bits. Copy files with unusual permissions
        // normally so an external file cannot bring execute or write access.
        let ordinary = matches!(source.mode() & 0o7777, 0o600 | 0o640 | 0o644);
        const CLONE_NOOWNERCOPY: u32 = 0x0002;
        // SAFETY: The source descriptor and NUL-terminated destination live
        // through the call. fclonefileat creates the destination exclusively.
        if ordinary && unsafe { libc::fclonefileat(from.as_raw_fd(), libc::AT_FDCWD, path.as_ptr(), CLONE_NOOWNERCOPY) } == 0 {
            let to = File::options().read(true).custom_flags(libc::O_NOFOLLOW).open(temp)?;
            if to.metadata()?.len() != source.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // The destination directory gets a full sync before removing the source.
            return visible::order_write(&to);
        }
    }
    let mut to = File::create_new(temp)?;
    if io::copy(&mut from, &mut to)? != source.len() || to.metadata()?.len() != source.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    to.sync_all()
}

impl Store {
    /// Opens the store in `dir` (created if needed), the stream cache limited to `limit` bytes.
    pub fn open(dir: impl Into<PathBuf>, limit: u64) -> io::Result<Arc<Store>> {
        Store::opened(dir.into(), limit, Arc::default(), #[cfg(feature = "core")] None)
    }

    /// The session's store follows the device's choice of download folder.
    #[cfg(feature = "core")]
    pub fn open_for(dir: PathBuf, settings: Arc<Settings>) -> io::Result<Arc<Store>> {
        let limit = settings.prefs(|p| p.cache_mb.max(0) as u64 * 1024 * 1024);
        let store = Store::opened(dir, limit, Arc::default(), Some(settings))?;
        store.finish_removals();
        store.retry_moves();
        Ok(store)
    }

    /// [`Store::open`], its fetching ahead among `fetching`'s, on whose clock its requests stall.
    #[cfg(feature = "testing")]
    pub fn open_within(dir: impl Into<PathBuf>, limit: u64, fetching: Arc<crate::source::Fetching>) -> io::Result<Arc<Store>> {
        Store::opened(dir.into(), limit, fetching, #[cfg(feature = "core")] None)
    }

    fn opened(dir: PathBuf, limit: u64, fetching: Arc<crate::source::Fetching>, #[cfg(feature = "core")] settings: Option<Arc<Settings>>) -> io::Result<Arc<Store>> {
        fs::create_dir_all(dir.join(STREAM))?;
        // Partial entries from an earlier run are stale.
        if let Ok(entries) = fs::read_dir(dir.join(STREAM)) {
            for e in entries.flatten() {
                if e.file_name().to_str().is_some_and(|n| n.ends_with(PART)) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        fs::create_dir_all(dir.join(DOWNLOADS))?;
        fs::create_dir_all(dir.join(LOCKS))?;
        Ok(Arc::new_cyclic(|me| Store {
            dir,
            #[cfg(feature = "core")]
            settings,
            order: Mutex::default(),
            held: Mutex::new(Held { bytes: None, limit, writing: HashSet::new(), left: HashSet::new() }),
            ahead: crate::ahead::Ahead::within(fetching),
            whole: Mutex::new(Vec::new()),
            me: me.clone(),
        }))
    }

    /// Registers `told`, called (on the writing thread) with a streamed song's key whenever it becomes whole.
    pub fn on_whole(&self, told: OnWhole) {
        self.whole.lock().push(told);
    }

    fn me(&self) -> Option<Arc<Store>> {
        self.me.upgrade()
    }

    fn stream_path(&self, key: &str) -> PathBuf {
        self.dir.join(STREAM).join(file_name(key))
    }

    fn download_dirs(&self) -> DownloadDirs {
        #[cfg(feature = "core")]
        if let Some(settings) = &self.settings {
            return settings.prefs(|p| DownloadDirs::for_device(&self.dir, &p.download_folders));
        }
        DownloadDirs { selected: self.dir.join(DOWNLOADS), others: Vec::new() }
    }

    /// Remove songs from the open store, including earlier locations.
    #[cfg(feature = "core")]
    pub fn delete_downloads(&self, names: &[String]) -> io::Result<()> {
        match &self.settings {
            Some(settings) => Self::remove_downloads(&self.dir, settings, names),
            None => Self::remove_in(&self.dir, None, [&self.dir.join(DOWNLOADS)], names),
        }
    }

    /// The directory to check for free space before a batch.
    pub fn download_dir(&self) -> PathBuf {
        self.download_dirs().selected
    }

    /// The private file path. Use `downloaded` to find a completed download in any location.
    pub fn download_path(&self, name: &str) -> PathBuf {
        self.download_dir().join(file_name(name))
    }

    /// Resume the same encoding where it started, discarding parts of other encodings.
    pub fn download_part(&self, name: &str, quality: &str) -> PathBuf {
        Self::part_in(name, quality, &self.download_dirs().selected, &self.download_parts()).path
    }

    /// Every part on disk, all downloads' alike.
    pub(crate) fn download_parts(&self) -> Vec<PathBuf> {
        let dirs = self.download_dirs();
        let files = dirs.all().flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten());
        files.map(|e| e.path()).filter(|p| p.to_str().is_some_and(|p| p.ends_with(PART))).collect()
    }

    fn part_in(name: &str, quality: &str, destination: &Path, parts: &[PathBuf]) -> Part {
        let name = file_name(name);
        let mut part = Part::new(destination, format!("{name}.{}", file_name(quality)));
        let mut found = false;
        for path in parts.iter().filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| part_of(&name, n))) {
            match Part::len_of(&part.stem, path).filter(|_| !found && path.is_file()) {
                Some(len) => (found, part.path, part.len) = (true, path.clone(), len),
                None => _ = fs::remove_file(path),
            }
        }
        part
    }

    /// What `parts` ([`Store::download_parts`]) hold of the download, or where it starts in `folder`.
    #[cfg(feature = "core")]
    pub(crate) fn resume_download(&self, name: &str, quality: &str, folder: Option<&str>, parts: &[PathBuf]) -> io::Result<Part> {
        let destination = folder.map_or_else(|| self.dir.join(DOWNLOADS), |p| download_folder(&self.dir, Path::new(p)));
        let part = Self::part_in(name, quality, &destination, parts);
        if !part.path.parent().is_some_and(Path::is_dir) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(part)
    }

    #[cfg(feature = "core")]
    pub(crate) fn recover_download(&self, name: &str, parent: &str, request: &str) -> io::Result<bool> {
        let folder = download_folder(&self.dir, Path::new(parent));
        visible::recover_download(&self.dir, &folder, &file_name(name), request)
    }

    /// A change during a transfer must not rename the file across volumes.
    #[cfg(feature = "core")]
    pub(crate) fn finish_download(&self, part: &Path, name: &str, request: Option<&str>, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
        visible::publish(&self.dir, part, &file_name(name), None, request, layout)
    }

    #[cfg(all(feature = "core", any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn stopped_transfers(self: &Arc<Self>, core: &Arc<nori_core::Core>, ids: &[ItemKey]) -> Option<std::thread::JoinHandle<()>> {
        let dirs = self.download_dirs();
        if ids.is_empty() || dirs.others.is_empty() {
            return None;
        }
        let (store, core, ids) = (self.clone(), core.clone(), ids.to_vec());
        std::thread::Builder::new().name("nori-stop".into()).spawn(move || {
            for id in ids {
                let name = core.download_name(&id);
                let file = file_name(&name);
                let Ok(_lock) = writing(&store.dir, &name) else { continue };
                // A new request may already own the path.
                if !matches!(core.download_queue_state(&id), Ok(None)) {
                    continue;
                }
                for folder in dirs.all().filter(|d| d.parent() != Some(&store.dir)) {
                    let pending = visible::index(&store.dir, folder).join(format!(".{file}"));
                    if let Err(e) = visible::exfat::stream::pause_pending(folder, &pending) {
                        nori_core::alog::info(&format!("stopping download: {e}"));
                    }
                }
            }
        }).ok()
    }

    /// The right to write the download saved under `name`, held until the file is dropped: one writer a
    /// song, whichever session or view of its profile asks, in this process or another. Waits while
    /// another writes it. The lock goes with the process that held it; its empty file stays, read by
    /// nothing else.
    pub fn download_writing(&self, name: &str) -> io::Result<File> {
        #[cfg(feature = "core")]
        if let Some(settings) = &self.settings {
            Self::clean_drives(&self.dir, settings, &self.download_dirs())?;
        }
        writing(&self.dir, name)
    }

    #[cfg(feature = "core")]
    fn move_lock(dir: &Path) -> io::Result<File> {
        fs::create_dir_all(dir)?;
        let lock = File::options().create(true).truncate(false).write(true).open(dir.join("moves.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Serialize a new selection with recovery and workers from every open profile.
    #[cfg(feature = "core")]
    pub fn change_download_folder(dir: &Path, settings: &Settings, path: &str, move_existing: bool) -> io::Result<()> {
        let _lock = Self::move_lock(dir)?;
        settings.select_download_folder(path, move_existing).map_err(io::Error::other)?.ok_or(io::ErrorKind::InvalidInput)?;
        if !move_existing {
            return Ok(());
        }
        let db = settings.app_db().ok_or(io::ErrorKind::NotConnected)?;
        let names = nori_core::transfers::pending_download_moves(&db.lock(), path).map_err(io::Error::other)?;
        Self::move_downloads(dir, settings, &names)
    }

    #[cfg(feature = "core")]
    fn retry_moves(self: &Arc<Self>) {
        let Some(settings) = &self.settings else { return };
        if !settings.prefs(|p| p.download_folders.selected.is_some() || !p.download_folders.previous.is_empty()) {
            return;
        }
        let Some(db) = settings.app_db() else { return };
        let pending = db.lock().query_row("SELECT EXISTS(SELECT 1 FROM downloads WHERE move_folder IS NOT NULL AND done=1)", [], |r| r.get::<_, bool>(0));
        if matches!(pending, Ok(true)) {
            let store = self.clone();
            std::thread::spawn(move || {
                if let Err(e) = store.resume_moves(None) {
                    nori_core::alog::info(&format!("resuming download moves: {e}"));
                }
            });
        }
    }

    #[cfg(feature = "core")]
    pub(crate) fn resume_moves(&self, finished: Option<&String>) -> io::Result<()> {
        let Some(settings) = &self.settings else { return Ok(()) };
        let _lock = Self::move_lock(&self.dir)?;
        let path = settings.prefs(|p| p.download_folders.selected.clone().unwrap_or_default());
        let db = settings.app_db().ok_or(io::ErrorKind::NotConnected)?;
        if let Some(name) = finished {
            if nori_core::transfers::download_move_requested(&db.lock(), &path, name).map_err(io::Error::other)? {
                Self::move_downloads(&self.dir, settings, std::slice::from_ref(name))?;
            }
        } else {
            let names = nori_core::transfers::pending_download_moves(&db.lock(), &path).map_err(io::Error::other)?;
            Self::move_downloads(&self.dir, settings, &names)?;
        }
        Ok(())
    }

    /// Move completed songs under the same per-song lock as downloads and removals.
    #[cfg(feature = "core")]
    pub fn move_downloads(dir: &Path, settings: &Settings, names: &[String]) -> io::Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let (dirs, path) = settings.prefs(|p| (DownloadDirs::for_device(dir, &p.download_folders), p.download_folders.selected.clone().unwrap_or_default()));
        Self::clean_drives(dir, settings, &dirs)?;
        let mut failure = None;
        let mut moved = Vec::new();
        for batch in names.chunks(64) {
            let mut stop = false;
            for name in batch {
                match Self::move_one(dir, settings, &dirs, name) {
                    Ok(()) => moved.push(name.clone()),
                    Err(e) => {
                        stop = e.kind() == io::ErrorKind::StorageFull || !dirs.selected.is_dir();
                        failure.get_or_insert(e);
                        if stop {
                            break;
                        }
                    }
                }
            }
            if let Some(db) = settings.app_db() {
                nori_core::transfers::finish_download_moves(&mut db.lock(), &path, &moved).map_err(io::Error::other)?;
            }
            moved.clear();
            if stop {
                break;
            }
        }
        failure.map_or(Ok(()), Err)
    }

    #[cfg(feature = "core")]
    fn move_one(dir: &Path, settings: &Settings, dirs: &DownloadDirs, name: &str) -> io::Result<()> {
        let _writing = writing(dir, name)?;
        let file = file_name(name);
        // A link to matching bytes is not a durable copy on the chosen drive.
        // Refuse dangling links too, before staging can replace them.
        match fs::symlink_metadata(dirs.selected.join(&file)) {
            Ok(meta) if meta.is_symlink() => return Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let target = finished_file(dir, &dirs.selected, &file);
        let Some((folder, source)) = dirs.others.iter().find_map(|d| finished_file(dir, d, &file).map(|(p, _)| (d, p))) else {
            return target.map(|_| ()).ok_or(io::ErrorKind::NotFound.into());
        };
        // Publish only a complete file. A failed copy leaves the original playable.
        let temp = dirs.selected.join(format!(".move-{file}"));
        let copy = || -> io::Result<()> {
            let from = File::open(&source)?;
            if temp.try_exists()? {
                fs::remove_file(&temp)?;
            }
            visible::finish_move(dir, &temp, &file, from, |prefix| {
                let db = settings.app_db()?;
                let layout = nori_core::transfers::moved_download_layout(&db.lock(), name, &prefix);
                layout
            })?;
            #[cfg(unix)]
            File::open(&dirs.selected)?.sync_all()?;
            Ok(())
        };
        if let Some((path, _)) = target {
            // Publication committed just before an interruption. Only retire
            // the old copy when it still agrees with the complete destination.
            if source.canonicalize()? == path.canonicalize()? {
                return Ok(());
            }
            visible::verify_copy(&source, &path)?;
            #[cfg(unix)]
            File::open(path.parent().unwrap())?.sync_all()?;
        } else if !visible::recover_pending(dir, &dirs.selected, &file, Some(&source))? {
            if let Err(e) = copy() {
                let _ = fs::remove_file(temp);
                return Err(e);
            }
        }
        if source == folder.join(&file) {
            fs::remove_file(source)?;
        } else {
            visible::remove(dir, folder, &file)?;
        }
        Ok(())
    }

    /// Delete each drive's copies. Keep the names for drives that are away.
    #[cfg(feature = "core")]
    pub fn remove_downloads(dir: &Path, settings: &Settings, names: &[String]) -> io::Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let dirs = settings.prefs(|p| DownloadDirs::for_device(dir, &p.download_folders));
        Self::remove_in(dir, Some(settings), dirs.all(), names)
    }

    /// Check returning drives when opening, measuring or starting a download, before reusing a name.
    #[cfg(feature = "core")]
    fn finish_removals(&self) {
        let Some(settings) = &self.settings else { return };
        if let Err(e) = Self::clean_drives(&self.dir, settings, &self.download_dirs()) {
            nori_core::alog::info(&format!("removing downloads: {e}"));
        }
    }

    #[cfg(feature = "core")]
    fn clean_drives(dir: &Path, settings: &Settings, dirs: &DownloadDirs) -> io::Result<()> {
        if dirs.others.is_empty() {
            return Ok(());
        }
        let original = dir.join(DOWNLOADS);
        for folder in dirs.all().filter(|d| **d != original && d.is_dir()) {
            let path = folder.to_string_lossy();
            let pending = || settings.pending_download_removals(&path).map_err(io::Error::other);
            if pending()?.is_empty() {
                continue;
            }
            // Two sessions can notice the same drive. Only one may act on a pending removal.
            let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("removals.lock"))?;
            lock.lock()?;
            let names = pending()?;
            if !names.is_empty() {
                match Self::remove_in(dir, None, [folder], &names) {
                    // Another card at this mount point must not block unrelated songs.
                    Err(e) if e.kind() == io::ErrorKind::NotConnected => {
                        // Only acknowledge the entries belonging to this card, even
                        // when a previous batch already removed some of them.
                        for name in &names {
                            match Self::remove_in(dir, None, [folder], std::slice::from_ref(name)) {
                                Err(e) if e.kind() == io::ErrorKind::NotConnected => continue,
                                result => result?,
                            }
                            settings.downloads_deleted(&path, vec![name.clone()]).map_err(io::Error::other)?;
                        }
                        continue;
                    }
                    result => result?,
                }
                settings.downloads_deleted(&path, names).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }

    #[cfg(feature = "core")]
    fn remove_in<'a>(dir: &Path, settings: Option<&Settings>, folders: impl IntoIterator<Item = &'a PathBuf>, names: &[String]) -> io::Result<()> {
        let folders: Vec<_> = folders.into_iter().collect();
        let mut names = names.to_vec();
        names.sort_unstable();
        names.dedup();
        let deferred = |folder: &PathBuf, names: &[String], e: io::Error| {
            let Some(settings) = settings.filter(|_| *folder != dir.join(DOWNLOADS)) else { return Err(e) };
            settings.defer_download_removals(&folder.to_string_lossy(), names.to_vec()).map_err(io::Error::other)
        };
        // Lock in a fixed order, in batches small enough to leave descriptors for playback.
        for batch in names.chunks(64) {
            let _locks = batch.iter().map(|name| writing(dir, name)).collect::<io::Result<Vec<_>>>()?;
            for folder in &folders {
                let remove = || -> io::Result<()> {
                    if folder.parent() != Some(dir) && folder.is_dir() {
                        for name in batch {
                            visible::remove(dir, folder, &file_name(name))?;
                        }
                    }
                    Self::remove_files(folder, batch.iter().map(|name| file_name(name)))
                };
                if let Err(e) = remove() {
                    deferred(folder, batch, e)?;
                }
            }
        }
        // A writer may have created its first part while its lock was waited for, so parts are looked for
        // last, once for all: few are left of however many downloads.
        for folder in &folders {
            let parts = || -> io::Result<Vec<String>> {
                let files = fs::read_dir(folder)?.map(|e| Ok(e?.file_name().into_string().unwrap_or_default()));
                files.filter(|n| n.as_ref().is_ok_and(|n| n.ends_with(PART)) || n.is_err()).collect()
            };
            let parts = match parts() {
                Ok(parts) => parts,
                Err(e) => {
                    deferred(folder, &names, e)?;
                    continue;
                }
            };
            if parts.is_empty() {
                continue;
            }
            for name in &names {
                let file = file_name(name);
                let left: Vec<String> = parts.iter().filter(|n| part_of(&file, n)).cloned().collect();
                if !left.is_empty() {
                    let _lock = writing(dir, name)?;
                    if let Err(e) = Self::remove_files(folder, left) {
                        deferred(folder, std::slice::from_ref(name), e)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Deletes `files` of `folder`; one not there is no failure, a folder not there is.
    #[cfg(feature = "core")]
    fn remove_files(folder: &Path, files: impl IntoIterator<Item = String>) -> io::Result<()> {
        for file in files {
            match fs::remove_file(folder.join(file)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound && folder.is_dir() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The finished download saved under `name`, if present.
    pub fn downloaded(&self, name: &str) -> Option<PathBuf> {
        let file = file_name(name);
        self.download_dirs().all().find_map(|d| finished_file(&self.dir, d, &file).map(|(p, _)| p))
    }

    /// The downloads saved, whole and in part, each folder read once.
    pub fn saved_downloads(&self) -> SavedDownloads {
        let mut saved = SavedDownloads::default();
        let dirs = self.download_dirs();
        #[cfg(feature = "core")]
        for folder in dirs.all().filter(|d| d.parent() != Some(&self.dir)) {
            if let Ok(files) = fs::read_dir(visible::index(&self.dir, folder)) {
                for file in files.flatten() {
                    let Ok(name) = file.file_name().into_string() else { continue };
                    if !name.starts_with('.') && visible::resolve(folder, &file.path()).is_ok() {
                        saved.whole.insert(name);
                    }
                }
            }
        }
        for e in dirs.all().filter_map(|dir| fs::read_dir(dir).ok()).flatten().flatten() {
            let Ok(n) = e.file_name().into_string() else { continue };
            match n.strip_suffix(PART) {
                // `<name>.<quality>.part`, or `<name>.part` from before qualities were kept apart.
                Some(stem) => {
                    saved.parts.extend(stem.rsplit_once('.').map(|(file, _)| file.to_string()));
                    saved.parts.insert(stem.to_string());
                }
                None => _ = saved.whole.insert(n),
            }
        }
        saved
    }

    /// The cached song under `key`, if present; counts as a use.
    pub fn cached(&self, key: &str) -> Option<PathBuf> {
        let p = self.stream_path(key);
        if !p.is_file() {
            return None;
        }
        self.order.lock().touch(key);
        Some(p)
    }

    /// [`Store::cached`] without counting as a use (background reads such as measuring).
    pub fn peek(&self, key: &str) -> Option<PathBuf> {
        let p = self.stream_path(key);
        p.is_file().then_some(p)
    }

    /// A writer for `key`; None if the file cannot be made or another writer has it (first come keeps it).
    pub fn writer(self: &Arc<Self>, key: &str) -> Option<Writer> {
        let resume = {
            let mut h = self.held.lock();
            if !h.writing.insert(key.to_string()) {
                return None;
            }
            h.left.remove(key)
        };
        let mut part = self.stream_path(key).into_os_string();
        part.push(PART);
        let part = PathBuf::from(part);
        // Resume a part the fetching ahead left; otherwise start afresh.
        let opened = if resume { fs::OpenOptions::new().append(true).open(&part).and_then(|f| Ok((f.metadata()?.len(), f))) } else { File::create(&part).map(|f| (0, f)) };
        let Ok((at, file)) = opened.or_else(|_| File::create(&part).map(|f| (0, f))) else {
            self.held.lock().writing.remove(key);
            return None;
        };
        Some(Writer { store: self.clone(), key: key.to_string(), part: Some(part), file: Some(file), at })
    }

    /// The player's writer for `key`: takes it over from the fetching ahead where it got to
    /// ([`crate::ahead::Ahead::take_over`]), which may block for a chunk (call on the loader's thread).
    pub fn writer_for_player(self: &Arc<Self>, key: &str) -> Option<Writer> {
        self.ahead.take_over(key);
        self.writer(key)
    }

    /// Whether `key` is being written.
    pub fn writing(&self, key: &str) -> bool {
        self.held.lock().writing.contains(key)
    }

    /// Fetches `songs` whole into the stream cache ahead of their turn ([`crate::ahead`]). A new list
    /// replaces the old; an empty one stops.
    pub fn fetch_ahead(self: &Arc<Self>, bytes: Arc<dyn crate::source::ByteSource>, songs: Vec<crate::ahead::AheadSong>, takers: Option<crate::ahead::Takers>) {
        self.ahead.ask(self.clone(), bytes, songs, takers);
    }

    /// Whether songs are being fetched ahead.
    pub fn fetching_ahead(&self) -> bool {
        self.ahead.busy()
    }

    /// Blocks until no song is being fetched ahead.
    pub fn wait_ahead(&self) {
        self.ahead.wait()
    }

    /// Sets the cache limit, evicting what is over it.
    pub fn set_limit(&self, limit: u64) {
        let mut h = self.held.lock();
        h.limit = limit;
        self.trim(&mut h, 0);
    }

    /// Drops the cached `keys` (e.g. a song now downloaded).
    pub fn drop_cached(&self, keys: &[String]) {
        let mut h = self.held.lock();
        for k in keys {
            self.remove(&mut h, k);
        }
    }

    /// Drops every cached copy of the source-qualified song `id`, at any quality: the order knows them
    /// all once the cache was counted, without listing the folder.
    pub fn drop_copies(&self, id: &ItemKey) {
        let mut h = self.held.lock();
        self.count(&mut h);
        let keys = self.order.lock().copies(id);
        for k in keys {
            self.remove(&mut h, &k);
        }
    }

    /// Empties the stream cache; downloads stay.
    pub fn clear_cache(&self) {
        let mut h = self.held.lock();
        self.count(&mut h);
        for (k, _) in self.entries() {
            if self.remove(&mut h, &k) {
                self.order.lock().forget(&k);
            }
        }
    }

    /// Bytes the stream cache holds.
    pub fn cache_bytes(&self) -> u64 {
        self.count(&mut self.held.lock())
    }

    /// Bytes a profile's finished downloads hold across the device's folders.
    pub fn download_bytes_of(&self, names: &[String]) -> u64 {
        #[cfg(feature = "core")]
        self.finish_removals();
        let dirs = self.download_dirs();
        names.iter().filter_map(|name| {
            let file = file_name(name);
            dirs.all().find_map(|dir| finished_file(&self.dir, dir, &file).map(|(_, meta)| meta))
        }).map(|m| m.len()).sum()
    }

    fn entries(&self) -> Vec<(String, u64)> {
        let Ok(dir) = fs::read_dir(self.dir.join(STREAM)) else { return Vec::new() };
        dir.filter_map(|e| {
            let e = e.ok()?;
            let key = key_of(e.file_name().to_str()?)?;
            Some((key, e.metadata().ok()?.len()))
        })
        .collect()
    }

    // The stream folder's entries change only under `held`'s lock, with their count, so no change lands
    // between a listing and the count made from it.

    /// The cache's size, counted from disk on first use (seeding the order with what is there).
    fn count(&self, h: &mut Held) -> u64 {
        if let Some(b) = h.bytes {
            return b;
        }
        let entries = self.entries();
        self.order.lock().seed(entries.iter().map(|e| e.0.as_str()));
        *h.bytes.insert(entries.iter().map(|e| e.1).sum())
    }

    /// Removes `key`'s entry; whether there was one.
    fn remove(&self, h: &mut Held, key: &str) -> bool {
        let Some(len) = self.remove_file(key) else { return false };
        if let Some(b) = h.bytes.as_mut() {
            *b = b.saturating_sub(len);
        }
        true
    }

    /// Removes `key`'s file, leaving the count to the caller; its length if it was there.
    fn remove_file(&self, key: &str) -> Option<u64> {
        let p = self.stream_path(key);
        let len = fs::metadata(&p).ok()?.len();
        fs::remove_file(&p).ok().map(|_| len)
    }

    /// Accounts `added` bytes and evicts whole songs until the cache fits.
    fn trim(&self, h: &mut Held, added: u64) {
        let bytes = std::cell::Cell::new(self.count(h) + added);
        if bytes.get() > h.limit {
            let removed = |key: &str| {
                if let Some(len) = self.remove_file(key) {
                    bytes.set(bytes.get().saturating_sub(len));
                }
            };
            self.order.lock().trim(h.limit as i64, || bytes.get() as i64, removed);
        }
        h.bytes = Some(bytes.get());
    }

    /// `key` is fully written: turns the part into an entry.
    fn finished(&self, key: &str, part: &Path, len: u64) -> bool {
        {
            let mut h = self.held.lock();
            // A song larger than the cache would evict every other song and then itself.
            if len > h.limit {
                let _ = fs::remove_file(part);
                return false;
            }
            // Count first, so the new entry is counted once.
            self.count(&mut h);
            let entry = self.stream_path(key);
            // A whole entry written again (the fetching ahead finished it first) is replaced, not added to.
            let replaced = fs::metadata(&entry).map_or(0, |m| m.len());
            if fs::rename(part, &entry).is_err() {
                let _ = fs::remove_file(part);
                return false;
            }
            if let Some(b) = h.bytes.as_mut() {
                *b = b.saturating_sub(replaced);
            }
            self.order.lock().touch(key);
            self.trim(&mut h, len);
        }
        for told in self.whole.lock().iter() {
            told(key);
        }
        true
    }
}

/// The songs whole in the stream cache, for the core's offline mode and bridge.
#[cfg(feature = "core")]
impl nori_core::cached::StreamCache for Store {
    fn whole(&self) -> Result<Vec<String>, nori_core::cached::StreamCacheFailure> {
        let dir = fs::read_dir(self.dir.join(STREAM)).map_err(|e| nori_core::cached::StreamCacheFailure::Failed { detail: e.to_string() })?;
        Ok(dir.filter_map(|e| key_of(e.ok()?.file_name().to_str()?)).collect())
    }

    fn first_held(&self, keys: Vec<String>) -> Result<Option<String>, nori_core::cached::StreamCacheFailure> {
        Ok(keys.into_iter().find(|k| self.peek(k).is_some()))
    }
}

/// A stream cache entry being written. Only contiguous bytes are taken; a gap (a seek past what was
/// loaded) abandons it.
pub struct Writer {
    store: Arc<Store>,
    key: String,
    /// The part file, removed on drop unless handed on (finished, or left for the next writer).
    part: Option<PathBuf>,
    file: Option<File>,
    at: u64,
}

impl Writer {
    /// Writes bytes `from..`; false once the entry was abandoned.
    pub fn write(&mut self, from: u64, bytes: &[u8]) -> bool {
        let Some(f) = self.file.as_mut() else { return false };
        if from != self.at || f.write_all(bytes).is_err() {
            self.file = None;
            return false;
        }
        self.at += bytes.len() as u64;
        true
    }

    /// The song ended at `len` bytes. Kept if all of it was written and it fits in the cache.
    pub fn finish(mut self, len: u64) -> bool {
        let Some(mut f) = self.file.take() else { return false };
        if self.at != len || f.flush().is_err() || f.seek(SeekFrom::End(0)).map_or(true, |e| e != len) {
            return false;
        }
        #[allow(clippy::drop_non_drop, reason = "closes the file before it is moved; wasm's File has no Drop")]
        drop(f);
        let Some(part) = self.part.take() else { return false };
        self.store.finished(&self.key, &part, len)
    }

    /// [`Writer::finish`] and open the entry for reading; None if not kept or already evicted.
    pub fn finish_open(self, len: u64) -> Option<File> {
        let (store, key) = (self.store.clone(), self.key.clone());
        if !self.finish(len) {
            return None;
        }
        File::open(store.stream_path(&key)).ok().filter(|f| f.metadata().is_ok_and(|m| m.len() == len))
    }

    /// Where its bytes can be read back meanwhile: all of them once written.
    pub fn file(&self) -> Option<crate::arriving::Written> {
        self.file.as_ref()?;
        Some(crate::arriving::Written { path: self.part.clone()?, from: 0, late: 0 })
    }

    /// Bytes written.
    pub fn written(&self) -> u64 {
        self.at
    }

    /// Its file, to read back what it holds (to resume an entry the fetching ahead began).
    pub fn read_back(&mut self) -> io::Result<File> {
        if let Some(f) = self.file.as_mut() {
            f.flush()?;
        }
        let file = File::open(self.part.as_ref().ok_or_else(|| io::Error::other("the entry was handed on"))?)?;
        if file.metadata()?.len() != self.at {
            return Err(io::Error::other("the entry is not what it was"));
        }
        Ok(file)
    }

    /// Keeps the part for the next writer to resume.
    pub fn leave(mut self) {
        let Some(mut f) = self.file.take() else { return };
        if f.flush().is_err() {
            return;
        }
        self.store.held.lock().left.insert(self.key.clone());
        self.part = None;
    }
}

impl crate::ahead::Keeping for Store {
    fn kept(&self, key: &str) -> bool {
        self.peek(key).is_some()
    }

    fn busy(&self, key: &str) -> bool {
        self.writing(key)
    }

    fn entry(&self, key: &str) -> Option<Box<dyn crate::ahead::Entry>> {
        // The trait takes `&self`; the store always lives in an Arc.
        let me = self.me()?;
        me.writer(key).map(|w| Box::new(w) as Box<dyn crate::ahead::Entry>)
    }
}

impl crate::ahead::Entry for Writer {
    fn write(&mut self, from: u64, bytes: &[u8]) -> bool {
        Writer::write(self, from, bytes)
    }

    fn written(&self) -> u64 {
        self.at
    }

    fn file(&self) -> Option<crate::arriving::Written> {
        Writer::file(self)
    }

    fn finish(self: Box<Self>, len: u64) -> bool {
        Writer::finish(*self, len)
    }

    fn leave(self: Box<Self>) {
        Writer::leave(*self)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(part) = &self.part {
            let _ = fs::remove_file(part);
        }
        self.store.held.lock().writing.remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_leftovers_go_first() {
        let mut o = CacheOrder::default();
        o.touch("a");
        o.touch("b");
        o.seed(["a", "old", "b", "played", "older"]);
        o.touch("played");
        o.touch("a");
        o.seed(["old", "gone", "oldest", "played"]);
        o.forget("gone");
        let evicted: Vec<_> = std::iter::from_fn(|| o.pop_oldest()).collect();
        assert_eq!(evicted, ["oldest", "older", "old", "b", "played", "a"]);
        o.touch("b");
        assert_eq!(o.pop_oldest().as_deref(), Some("b"), "known again after use");
    }

    #[test]
    fn copies_take_every_quality() {
        let mut o = CacheOrder::default();
        o.touch("x:0");
        o.touch("x:192opus");
        o.touch("xy:0");
        o.touch("x:a:0");
        o.touch("dl:x");
        o.touch("x\u{1f}acct2:0");
        o.seed(["x:320mp3"]);
        let mut c = o.copies(&ItemKey::own("x"));
        c.sort();
        assert_eq!(c, ["x:0", "x:192opus", "x:320mp3"]);
        assert_eq!(o.copies(&ItemKey { source: Some("acct2".into()), id: "x".into() }), ["x\u{1f}acct2:0"], "another source's x is its own");
        assert_eq!(o.pop_oldest().as_deref(), Some("xy:0"), "only the copies were dropped");
    }

    /// The order's trimming against `ResizableEvictor.trimLocked`'s answers (core_twins.tsv, made by
    /// tools/twins.sh from the Kotlin).
    #[test]
    fn trimming_as_kotlin_does() {
        let table = include_str!("../../core/testdata/twins/core_twins.tsv");
        let list = |s: &'static str| if s == "_" { Vec::new() } else { s.split(',').collect::<Vec<_>>() };
        let rows: Vec<Vec<&str>> = table.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[0] == "trim").map(|f| f[1..].to_vec()).collect();
        assert!(!rows.is_empty());
        for r in rows {
            let order: Vec<(&str, i64)> = list(r[0]).into_iter().map(|e| e.split_once(':').unwrap()).map(|(k, n)| (k, n.parse().unwrap())).collect();
            // Touched in listed order, so the first is least recently used.
            let mut cache = CacheOrder::default();
            for (k, _) in &order {
                cache.touch(k);
            }
            let space = std::cell::Cell::new(order.iter().map(|o| o.1).sum::<i64>());
            let mut removed = Vec::new();
            cache.trim(
                r[1].parse().unwrap(),
                || space.get(),
                |k| {
                    space.set(space.get() - order.iter().find(|o| o.0 == k).unwrap().1);
                    removed.push(k.to_string());
                },
            );
            assert_eq!(removed, list(r[2]), "{r:?}");
        }
    }

    /// A temporary directory.
    fn dir(name: &str) -> nori_testdir::TempDir {
        nori_testdir::TempDir::new(name)
    }

    fn put(s: &Arc<Store>, key: &str, len: usize) {
        let mut w = s.writer(key).unwrap();
        assert!(w.write(0, &vec![7u8; len]));
        assert!(w.finish(len as u64));
    }

    #[test]
    fn keys_become_file_names_and_back() {
        for k in ["a1:0", "x:192opus", "dl:s/1", ".hidden", "é"] {
            assert_eq!(key_of(&file_name(k)).as_deref(), Some(k));
        }
        assert!(!file_name("../up").contains('/'));
        assert_eq!(key_of("a%3A0.part"), None, "half written is not an entry");
    }

    #[test]
    fn entry_only_when_whole() {
        let d = dir("store-whole");
        let s = Store::open(d.path(), 1 << 20).unwrap();
        let mut w = s.writer("a:0").unwrap();
        assert!(w.write(0, &[1; 100]));
        assert!(s.cached("a:0").is_none(), "not while it loads");
        assert!(!w.write(150, &[1; 10]), "a gap gives it up");
        assert!(!w.finish(110));
        assert!(s.cached("a:0").is_none());
        put(&s, "a:0", 100);
        assert_eq!(fs::read(s.cached("a:0").unwrap()).unwrap().len(), 100);
        let w = s.writer("b:0").unwrap();
        assert!(s.writer("b:0").is_none() && s.writing("b:0"), "one writer at a time: a second would truncate the first's file");
        drop(w);
        assert!(!s.writing("b:0"));
        assert!(fs::read_dir(s.dir.join(STREAM)).unwrap().count() == 1, "an entry let go leaves nothing behind");
    }

    /// A song written again over its whole entry (the fetching ahead finished it as the player began its
    /// own copy) is counted once: no other song goes for it.
    #[test]
    fn an_entry_written_again_is_counted_once() {
        let d = dir("store-again");
        let s = Store::open(d.path(), 300).unwrap();
        // a's second copy is shorter: 100 + 50 + 150 fit.
        for (key, bytes) in [("a:0", 100), ("b:0", 100), ("a:0", 50), ("c:0", 150)] {
            put(&s, key, bytes);
        }
        assert!(s.peek("b:0").is_some(), "three songs fit");
    }

    #[test]
    fn an_oversized_stream_leaves_cached_songs_playable() {
        let d = dir("store-oversized");
        let s = Store::open(d.path(), 100).unwrap();
        put(&s, "a:0", 100);
        s.on_whole(Box::new(|key| panic!("{key} was reported as cached despite exceeding the limit")));
        // A new song and a replacement for the one already cached.
        for key in ["b:0", "a:0"] {
            let mut w = s.writer(key).unwrap();
            assert!(w.write(0, &[1; 101]));
            assert!(!w.finish(101));
            assert_eq!(fs::read(s.cached("a:0").unwrap()).unwrap(), [7; 100]);
            assert_eq!(s.cache_bytes(), 100);
        }
        assert_eq!(fs::read_dir(s.dir.join(STREAM)).unwrap().count(), 1, "no parts left behind");
    }

    #[cfg(feature = "core")]
    #[test]
    fn new_downloads_follow_the_folder_and_parts_finish_where_they_started() {
        let d = dir("download-folder");
        let settings = Settings::new();
        settings.open(&d.path().join("prefs").to_string_lossy()).unwrap();
        let store = || Store::open_for(d.path().join("music"), settings.clone()).unwrap();
        let s = store();
        let original = s.download_dir();
        fs::write(s.download_path("a"), [1; 8]).unwrap();
        let card = download_folder(&s.dir, d.path());
        fs::create_dir_all(&card).unwrap();
        settings.edit_by_name("downloadFolder", &d.path().to_string_lossy()).unwrap();
        let part = s.download_part("b", "opus");
        assert_eq!(part.parent(), Some(card.as_path()));
        fs::write(&part, [2; 4]).unwrap();
        settings.edit_by_name("downloadFolder", "").unwrap();
        assert_eq!(s.download_part("b", "opus"), part);
        let away = d.join("away");
        fs::rename(&card, &away).unwrap();
        let resume = || s.resume_download("b", "opus", d.path().to_str(), &s.download_parts()).map(|p| p.path);
        assert_eq!(resume().unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::rename(&away, &card).unwrap();
        assert_eq!(resume().unwrap(), part);
        s.finish_download(&part, "b", Some("request"), |_| None).unwrap();
        let reopened = store();
        assert_eq!(reopened.download_path("c"), original.join("c"));
        assert_eq!(reopened.downloaded("b"), Some(card.join("b")));
        assert!(reopened.saved_downloads().has("b", true));
        assert_eq!(reopened.download_bytes_of(&["a".into(), "b".into()]), 12);
        Store::remove_downloads(&s.dir, &settings, &["b".into()]).unwrap();
        assert!(s.downloaded("b").is_none());
        assert_eq!(s.downloaded("a"), Some(original.join("a")));
    }

    #[cfg(all(feature = "core", unix))]
    #[test]
    fn a_download_refuses_linked_folders_and_waits_for_the_drive_to_return() {
        let d = dir("linked-download");
        let settings = Settings::new();
        settings.open(&d.join("app.db").to_string_lossy()).unwrap();
        let music = d.join("music");
        let card = d.join("card");
        let away = d.join("away");
        fs::create_dir(&card).unwrap();
        let store = Store::open_for(music.clone(), settings.clone()).unwrap();
        let link = |name| std::os::unix::fs::symlink(&music, card.join(name)).unwrap();
        link(".nori-downloads");
        assert!(prepare_download_folder(&music, &card).is_err());
        fs::remove_file(card.join(".nori-downloads")).unwrap();
        prepare_download_folder(&music, &card).unwrap();
        settings.edit_by_name("downloadFolder", card.to_str().unwrap()).unwrap();
        let part = store.download_part("a", "flac");
        fs::write(&part, b"fLaC").unwrap();
        let finish = || store.finish_download(&part, "a", Some("request"), |_| Some(vec!["Band".into(), "Album".into(), "Track.flac".into()]));
        link("Band");
        assert!(finish().is_err());
        assert!(!music.join("Album").exists());
        fs::remove_file(card.join("Band")).unwrap();
        finish().unwrap();
        let path = card.join("Band/Album/Track.flac");
        assert_eq!(store.downloaded("a"), Some(path.clone()));
        fs::rename(&card, &away).unwrap();
        store.delete_downloads(&["a".into()]).unwrap();
        fs::rename(&away, &card).unwrap();
        assert!(path.exists());
        Store::open_for(music, settings).unwrap();
        assert!(!path.exists());
    }

    #[cfg(feature = "core")]
    #[test]
    fn an_interrupted_move_recovers_a_published_track_without_staging_another_copy() {
        let d = dir("move-published");
        let settings = Settings::new();
        settings.open(&d.join("app.db").to_string_lossy()).unwrap();
        let store = Store::open_for(d.join("music"), settings.clone()).unwrap();
        let original = store.download_path("song");
        fs::write(&original, b"fLaC").unwrap();
        let folder = prepare_download_folder(&store.dir, &d).unwrap();
        settings.edit_by_name("downloadFolder", d.path().to_str().unwrap()).unwrap();
        let part = folder.join("song.part");
        fs::copy(&original, &part).unwrap();
        store.finish_download(&part, "song", Some("request"), |_| Some(vec!["Band".into(), "Album".into(), "Track.flac".into()])).unwrap();
        let records = visible::index(&store.dir, &folder);
        fs::rename(records.join("song"), records.join(".song")).unwrap();
        fs::write(&original, b"edit").unwrap();
        assert_eq!(Store::move_downloads(&store.dir, &settings, &["song".into()]).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&original).unwrap(), b"edit");
        fs::write(&original, b"fLaC").unwrap();
        // The published file must suffice even when staging is unavailable.
        fs::create_dir(folder.join(".move-song")).unwrap();
        Store::move_downloads(&store.dir, &settings, &["song".into()]).unwrap();
        assert!(!original.exists());
        assert_eq!(store.downloaded("song"), Some(d.join("Band/Album/Track.flac")));
        assert!(folder.join(".move-song").is_dir());
    }

    #[cfg(feature = "core")]
    #[test]
    fn a_committed_download_move_can_finish_after_a_restart() {
        let d = dir("move-committed");
        let settings = Settings::new();
        let path = d.join("app.db").to_string_lossy().into_owned();
        settings.open(&path).unwrap();
        let db = nori_core::db::open(&path, "a").unwrap();
        db.execute_batch("INSERT INTO downloads(server,id,ts,named,done) VALUES('a','song',0,0,1)").unwrap();
        let store = Store::open_for(d.join("music"), settings.clone()).unwrap();
        let original = store.download_path("song");
        fs::write(&original, b"finished").unwrap();
        let card = prepare_download_staging(&store.dir, &d).unwrap();
        let target = d.path().to_str().unwrap();
        settings.select_download_folder(target, true).unwrap().unwrap();
        let copy = card.join("song");
        #[cfg(unix)]
        {
            let other = d.join("other");
            fs::write(&other, b"finished").unwrap();
            std::os::unix::fs::symlink(&other, &copy).unwrap();
            let name = String::from("song");
            assert_eq!(store.resume_moves(Some(&name)).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read(&original).unwrap(), b"finished");
            assert_eq!(nori_core::transfers::pending_download_moves(&db, target).unwrap(), ["song"]);
            fs::remove_file(&other).unwrap();
            assert_eq!(store.resume_moves(None).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read_link(&copy).unwrap(), other);
            assert_eq!(fs::read(&original).unwrap(), b"finished");
            fs::remove_file(&copy).unwrap();
        }
        fs::write(&copy, b"conflict").unwrap();
        assert!(store.resume_moves(None).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"finished");
        assert_eq!(fs::read(&copy).unwrap(), b"conflict");
        assert_eq!(nori_core::transfers::pending_download_moves(&db, target).unwrap(), ["song"]);
        fs::write(&copy, b"finished").unwrap();
        store.resume_moves(None).unwrap();
        assert!(!original.exists());
        assert_eq!(fs::read(copy).unwrap(), b"finished");
        assert!(nori_core::transfers::pending_download_moves(&db, target).unwrap().is_empty());
    }

    #[cfg(feature = "core")]
    #[test]
    fn moving_downloads_keeps_parts_and_missing_songs_recoverable() {
        let d = dir("move-downloads");
        let settings = Settings::new();
        settings.open(&d.join("app.db").to_string_lossy()).unwrap();
        let store = Store::open_for(d.join("music"), settings.clone()).unwrap();
        let song = store.download_path("a");
        let part = store.download_part("b", "opus");
        fs::write(&song, b"finished").unwrap();
        fs::write(&part, b"partial").unwrap();
        settings.edit_by_name("downloadFolder", &d.path().to_string_lossy()).unwrap();
        let move_songs = || Store::move_downloads(&store.dir, &settings, &["away".into(), "a".into()]);
        assert!(move_songs().is_err());
        assert_eq!(fs::read(&song).unwrap(), b"finished");
        fs::create_dir_all(store.download_dir()).unwrap();
        assert_eq!(move_songs().unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!song.exists());
        assert_eq!(fs::read(store.download_path("a")).unwrap(), b"finished");
        assert_eq!(fs::read(&part).unwrap(), b"partial");
        settings.edit_by_name("downloadFolder", "").unwrap();
        Store::move_downloads(&store.dir, &settings, &["a".into()]).unwrap();
        assert_eq!(fs::read(&song).unwrap(), b"finished");
    }

    #[cfg(all(feature = "core", unix))]
    #[test]
    fn moving_a_download_leaves_open_handles_on_the_old_file() {
        let d = dir("move-open-download");
        let settings = Settings::new();
        settings.open(&d.join("app.db").to_string_lossy()).unwrap();
        let store = Store::open_for(d.join("music"), settings.clone()).unwrap();
        let folder = prepare_download_folder(&store.dir, &d).unwrap();
        let part = folder.join("song.part");
        fs::write(&part, b"fLaC").unwrap();
        store.finish_download(&part, "song", Some("request"), |_| Some(vec!["Band".into(), "Album".into(), "Track.flac".into()])).unwrap();
        settings.edit_by_name("downloadFolder", d.path().to_str().unwrap()).unwrap();
        let path = store.downloaded("song").unwrap();
        let mut external = File::options().write(true).open(&path).unwrap();
        settings.edit_by_name("downloadFolder", "").unwrap();
        Store::move_downloads(&store.dir, &settings, &["song".into()]).unwrap();
        assert!(!path.exists());
        external.write_all(b"edit").unwrap();
        assert_eq!(fs::read(store.download_path("song")).unwrap(), b"fLaC");
    }

    #[test]
    fn download_bytes_count_the_songs_finished_downloads() {
        let d = dir("store-downloads");
        let s = Store::open(d.path(), 1 << 20).unwrap();
        fs::write(s.download_path("a"), [0u8; 300]).unwrap();
        fs::write(s.download_path("other"), [0u8; 20]).unwrap();
        fs::write(s.download_part("b", "0"), [0u8; 50]).unwrap();
        put(&s, "c:0", 70);
        assert_eq!(s.download_bytes_of(&["a".into(), "b".into(), "c".into()]), 300);
    }

    /// What the downloads folder holds, read once: whole files, parts at a quality and from before
    /// qualities, names alike in their beginning kept apart. A whole file is no part. A writer's lock is
    /// none of them, nor in the way of a download whose name ends as a lock's did: held or left behind,
    /// it is neither played, counted nor listed.
    #[test]
    fn saved_downloads_say_what_is_whole_and_what_in_part() {
        let d = dir("store-saved");
        let s = Store::open(d.path(), 1 << 20).unwrap();
        let mine = "s1\u{1f}nd";
        fs::write(s.download_path(mine), [0u8; 30]).unwrap();
        fs::write(s.download_part("s2", "192opus"), [0u8; 10]).unwrap();
        fs::write(d.path().join(DOWNLOADS).join(format!("old{PART}")), [0u8; 10]).unwrap();
        // `x` being written, `y`'s lock left by a writer that went; `x.lock` a download of its own.
        let writing = s.download_writing("x").unwrap();
        drop(s.download_writing("y").unwrap());
        fs::write(s.download_path("x.lock"), [0u8; 20]).unwrap();
        let saved = s.saved_downloads();
        // (name, asked whole, there)
        let cases = [
            (mine, true, true),
            (mine, false, false),
            ("s1", false, false),
            ("s2", true, false),
            ("s2", false, true),
            ("old", false, true),
            ("x", true, false),
            ("x", false, false),
            ("y", true, false),
            ("x.lock", true, true),
            ("x.lock", false, false),
            ("s", false, false),
        ];
        for (name, whole, there) in cases {
            assert_eq!(saved.has(name, whole), there, "{name}, whole {whole}");
        }
        assert_eq!(fs::read(s.downloaded("x.lock").expect("its own file")).unwrap(), [0u8; 20], "not a lock");
        assert!(s.downloaded("x").is_none() && s.downloaded("y").is_none(), "a lock is no download");
        assert_eq!(s.download_bytes_of(&["x".into(), "y".into(), "x.lock".into()]), 20, "nor counted");
        drop(writing);
        drop(s.download_writing("y").unwrap());
    }

    #[test]
    fn a_songs_copies_go_at_every_quality() {
        let d = dir("store-copies");
        let s = Store::open(d.path(), 1 << 20).unwrap();
        put(&s, "a:0", 100);
        put(&s, "b:0", 50);
        drop(s);
        // Copies from an earlier run, and one this run wrote.
        let s = Store::open(d.path(), 1 << 20).unwrap();
        put(&s, "a:192opus", 30);
        s.drop_copies(&ItemKey::own("a"));
        assert!(s.cached("a:0").is_none() && s.cached("a:192opus").is_none(), "every copy of a went");
        assert!(s.cached("b:0").is_some(), "another song's stays");
        assert_eq!(s.cache_bytes(), 50);
    }

    #[test]
    fn evicts_leftovers_then_lru() {
        let d = dir("store-limit");
        let s = Store::open(d.path(), 1000).unwrap();
        put(&s, "old:0", 300);
        drop(s);
        let s = Store::open(d.path(), 1000).unwrap();
        put(&s, "a:0", 300);
        put(&s, "b:0", 300);
        put(&s, "c:0", 300);
        assert!(s.cached("old:0").is_none(), "what this run never used went first");
        assert!(s.cached("b:0").is_some() && s.cached("c:0").is_some());
        put(&s, "d:0", 300);
        assert!(s.cached("a:0").is_none(), "then a, the least recently used");
        assert!(s.cached("b:0").is_some() && s.cached("c:0").is_some() && s.cached("d:0").is_some());
        s.set_limit(400);
        assert_eq!(s.cache_bytes(), 300);
        assert!(s.cached("d:0").is_some(), "the latest used stays");
        s.clear_cache();
        assert_eq!(s.cache_bytes(), 0);
    }

    /// Clearing the cache while songs finish leaves the count true to the disk, and everything left can
    /// still be evicted.
    #[test]
    fn clearing_while_songs_finish_keeps_the_count() {
        let d = dir("store-clear-race");
        let s = Store::open(d.path(), 1 << 30).unwrap();
        let on_disk = |s: &Store| s.entries().iter().map(|e| e.1).sum::<u64>();
        for round in 0..300 {
            let writer = {
                let s = s.clone();
                std::thread::spawn(move || {
                    for i in 0..20 {
                        put(&s, &format!("{round}-{i}:0"), 100);
                    }
                })
            };
            for _ in 0..20 {
                s.clear_cache();
            }
            writer.join().unwrap();
            assert_eq!(s.cache_bytes(), on_disk(&s), "round {round}");
            s.set_limit(0);
            assert_eq!(on_disk(&s), 0, "round {round}: every entry left is in the order");
            s.set_limit(1 << 30);
        }
    }
}
