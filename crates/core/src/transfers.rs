//! Download bookkeeping in the core's database. Progress tracking and reporting are nori-transfers'.

use std::collections::{HashMap, HashSet};
use std::sync::{atomic::Ordering, Arc};

use nori_transfers::kept::{self, Update};

use crate::automix::Lacking;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::settings_pages::LibraryDownload;
use crate::{db, Core, ItemKey, Keyed, Song};

pub use nori_transfers::kept::{KeptChange, KeptCheck};
pub use nori_transfers::transfers::*;

/// The finished downloads, or the others, of the profile. `done` is written out since the index of the
/// unfinished serves only a query that names them, and `+server` leads to it: SQLite would read every
/// download of the profile otherwise.
pub(crate) fn downloads_where(done: bool) -> &'static str {
    if done {
        concat!("server ", db::in_profile!(), " AND done=1")
    } else {
        concat!("+server ", db::in_profile!(), " AND done=0")
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The ids of [`Self::downloads`], same order.
    pub fn download_ids(&self, done: bool) -> crate::Result<Vec<ItemKey>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!("SELECT nullif(server, sid()), id FROM downloads WHERE {} ORDER BY ts DESC", downloads_where(done)))?;
        let rows = st.query_map([], |r| db::key_of(r, 0))?;
        Ok(rows.filter_map(|id| id.ok()).collect())
    }

    /// The finished downloads, or the others, newest first.
    pub fn downloads(&self, done: bool) -> crate::Result<Vec<Song>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!("SELECT {} FROM downloads i WHERE {} ORDER BY ts DESC", db::items::SONG, downloads_where(done)))?;
        // A row that doesn't read (a damaged file SQLite still reads) is left out, as the profile opens.
        let songs = db::decoded(st.query_map([], |r| db::items::song(r, 0))?, "downloads")?;
        Ok(songs)
    }
}

impl Core {
    /// The covers the downloads name, finished ones first, the latest first, each once: without reading
    /// the songs. A cover of another source's names that source, as its song's does ([`Keyed::of_source`]).
    pub(crate) fn downloads_covers(&self) -> crate::Result<Vec<String>> {
        let c = self.db.lock();
        let mut covers = Vec::new();
        for done in [true, false] {
            let mut st = c.prepare_cached(&format!("SELECT cover_art, nullif(server, sid()) FROM downloads WHERE {} AND cover_art IS NOT NULL GROUP BY server, cover_art ORDER BY max(ts) DESC", downloads_where(done)))?;
            let rows = st.query_map([], |r| Ok(ItemKey { id: r.get(0)?, source: r.get(1)? }))?;
            covers.extend(db::decoded(rows, "downloads' covers")?.into_iter().map(|key| key.text().into_owned()));
        }
        Ok(covers)
    }
}

/// A single portable path component, also safe on Windows and removable drives.
fn component(value: &str, fallback: &str) -> String {
    let mut name = String::new();
    for c in value.trim().trim_start_matches('.').chars() {
        let c = if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c };
        if name.len() + c.len_utf8() > 160 {
            break;
        }
        name.push(c);
    }
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        return fallback.into();
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
    if device { format!("_{name}") } else { name.into() }
}

/// Identify the returned container. The requested quality and the server's original
/// extension can both differ from the bytes that actually arrived.
fn audio_extension(bytes: &[u8]) -> Option<&'static str> {
    let bytes = &bytes[..bytes.len().min(4096)];
    match bytes {
        [b'f', b'L', b'a', b'C', ..] => Some("flac"),
        [b'O', b'g', b'g', b'S', ..] => Some(if bytes.windows(8).any(|w| w == b"OpusHead") { "opus" } else { "ogg" }),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some("m4a"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Some("wav"),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Some(if bytes.windows(4).any(|w| w == b"webm") { "webm" } else { "mka" }),
        [0xff, b, c, ..] if b & 0xf6 == 0xf0 && (c >> 2) & 15 < 13 => Some("aac"),
        [0xff, b, c, ..] if b & 0xe6 == 0xe2 && b & 0x18 != 8 && c & 0xf0 != 0xf0 && c & 12 != 12 => Some("mp3"),
        [b'I', b'D', b'3', 2..=4, _, flags, a, b, c, d, ..] if (a | b | c | d) < 128 => {
            let size = [a, b, c, d].into_iter().fold(0usize, |size, n| (size << 7) + usize::from(*n));
            let offset = 10 + size + if flags & 0x10 != 0 { 10 } else { 0 };
            // A large ID3 tag can fill the entire prefix of an MP3.
            bytes.get(offset..).filter(|tail| !tail.starts_with(b"ID3")).and_then(audio_extension).or(Some("mp3"))
        }
        _ => None,
    }
}

/// Relative components only. The destination owns collision handling.
pub fn download_layout(song: &crate::Song, prefix: &[u8]) -> Option<Vec<String>> {
    let extension = audio_extension(prefix)?;
    let artist = component(&song.artist, "Unknown Artist");
    let album = component(&song.album, "Unknown Album");
    let title = component(&song.title, "Untitled");
    let number = match (song.disc_number, song.track) {
        (_, 0) => String::new(),
        (0 | 1, track) => format!("{track:02} - "),
        (disc, track) => format!("{disc}-{track:02} - "),
    };
    Some(vec![artist, album, format!("{number}{title}.{extension}")])
}

/// The library's song keys as last gone through, a list.
const LIBRARY_SNAPSHOT: &str = "downloads.library";

/// One read, kept while the client confirms space and mobile data.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct AccountDownloads {
    client: Arc<Client>,
    revision: u64,
    songs: Vec<crate::Song>,
    keys: Vec<String>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl AccountDownloads {
    pub fn ask(&self, free_bytes: Option<u64>) -> Option<DownloadAsk> {
        self.client.core.download_ask_for(&self.songs, free_bytes)
    }

    pub fn is_empty(&self) -> bool {
        self.songs.is_empty()
    }

    pub fn queue(&self, automatic: bool) -> NetResult<DownloadQueued> {
        let core = &self.client.core;
        let _commit = core.library_commit.lock();
        self.client.require_library(self.revision)?;
        let queued = core.queue_downloads(self.songs.clone(), automatic.then_some(self.keys.as_slice()))?;
        if automatic {
            core.keep_library(true);
        }
        Ok(queued)
    }
}

impl Core {
    fn keep_library(&self, enabled: bool) {
        if self.auto_download_library() == enabled {
            return;
        }
        self.session.settings.update(|p| {
            p.auto_download_libraries.retain(|id| id != &self.id);
            if enabled {
                p.auto_download_libraries.push(self.id.clone());
            }
        });
        if !enabled {
            if let Err(e) = crate::db::kv_delete(&self.db.lock(), LIBRARY_SNAPSHOT) {
                crate::alog::info(&format!("forgetting the download snapshot: {e}"));
            }
        }
    }

    fn library_index(&self) -> crate::Result<Vec<crate::Song>> {
        if !self.is_group() {
            return self.indexed_songs();
        }
        let mut songs = Vec::new();
        for (id, member) in self.others() {
            let rules = member.core.rules();
            if rules.indexed && rules.downloads {
                songs.extend(member.core.indexed_songs()?.into_iter().map(|s| crate::Song { source: Some(id.clone()), ..s }));
            }
        }
        Ok(songs)
    }
}

impl Core {
    pub fn download_remove(&self, id: ItemKey) -> crate::Result<()> {
        self.download_settle(vec![id], vec![false])
    }

    #[cfg(test)]
    /// Marks one queued download finished.
    pub(crate) fn download_done(&self, id: ItemKey) -> crate::Result<()> {
        self.download_settle(vec![id], vec![true])
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Includes queued rows so clients can name the file before marking it complete.
    pub fn download_layout(&self, id: &ItemKey, prefix: Vec<u8>) -> Option<Vec<String>> {
        let sql = format!(concat!("{} WHERE ", crate::db::of_key!()), LAYOUT_COLUMNS);
        let db = self.db.lock();
        let song = db.prepare_cached(&sql).ok()?.query_row(crate::db::key_params(id), layout_song).ok()?;
        download_layout(&song, &prefix)
    }

    pub fn library_download_mode(&self) -> LibraryDownload {
        let mode = self.rules().library_download;
        if mode != LibraryDownload::Indexed {
            return mode;
        }
        let ready = if self.is_group() {
            self.others().iter().any(|(_, c)| {
                let r = c.core.rules();
                r.indexed && r.downloads && c.core.has_indexed_song().unwrap_or(false)
            })
        } else {
            self.has_indexed_song().unwrap_or(false)
        };
        if ready { mode } else { LibraryDownload::NeedsIndex }
    }

    pub fn auto_download_library(&self) -> bool {
        self.session.settings.prefs(|p| p.auto_download_libraries.contains(&self.id))
    }

    pub fn stop_library_downloads(&self) {
        let _commit = self.library_commit.lock();
        self.account_revision.fetch_add(1, Ordering::Relaxed);
        self.keep_library(false);
    }

    pub fn has_downloads(&self) -> bool {
        let counts = self.download_counts();
        counts.done != 0 || counts.pending != 0 || self.auto_download_library()
    }

    /// Keep the download rows until the platform has removed their original files.
    pub async fn downloads_to_clear(&self) -> crate::Result<Vec<ItemKey>> {
        let _sync = self.kept_sync.lock().await;
        let mut members = self.others();
        members.sort_by(|a, b| a.0.cmp(&b.0));
        let mut guards = Vec::new();
        for (_, member) in &members {
            guards.push(member.core.kept_sync.lock().await);
            member.core.stop_library_downloads();
        }
        self.stop_library_downloads();
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        let ids = {
            let mut query = tx.prepare(concat!("SELECT nullif(server, sid()), id FROM downloads WHERE server ", crate::db::in_profile!()))?;
            let rows = query.query_map([], |r| crate::db::key_of(r, 0))?;
            crate::db::decoded(rows, "downloads")?
        };
        for table in ["kept_songs", "kept_brought", "kept_playlists"] {
            tx.execute(&format!(concat!("DELETE FROM {} WHERE server ", crate::db::in_profile!()), table), [])?;
        }
        tx.commit()?;
        Ok(ids)
    }
}

impl Client {
    fn require_library(&self, revision: u64) -> NetResult<()> {
        let valid = match self.core.library_download_mode() {
            LibraryDownload::Account => self.account() == crate::providers::AccountState::SignedIn,
            LibraryDownload::Indexed => true,
            _ => false,
        };
        if !valid || self.core.account_revision.load(Ordering::Relaxed) != revision {
            return Err(crate::providers::nowhere("song library"));
        }
        Ok(())
    }

    async fn library_songs(&self, revision: u64) -> NetResult<(Vec<crate::Song>, Vec<String>)> {
        self.require_library(revision)?;
        let mut songs = if self.core.rules().library_download == LibraryDownload::Account {
            // A cached page or a public catalog cannot stand in for the account library.
            let read = Read::SongPage { offset: 0, count: i32::MAX };
            let Some(crate::providers::Answer::Page(page)) = self.core.provider().read(self, read).await? else {
                return Err(crate::providers::nowhere("account songs"));
            };
            let Page::Found { mut v } = *page else { return Err(crate::providers::nowhere("account songs")) };
            v.songs.retain(|s| s.source.is_none());
            v.songs
        } else {
            self.core.library_index()?
        };
        self.require_library(revision)?;
        let mut seen = HashSet::new();
        songs.retain(|s| !s.id.is_empty() && !s.id.starts_with("ext-") && seen.insert(s.key()));
        let keys = songs.iter().map(|s| s.key().text().into_owned()).collect();
        let held = self.core.downloads.held();
        songs.retain(|s| held.state(&s.key()) == HeldState::Absent);
        Ok((songs, keys))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    pub async fn prepare_account_downloads(self: Arc<Self>) -> NetResult<Arc<AccountDownloads>> {
        let revision = self.core.account_revision.load(Ordering::Relaxed);
        let (songs, keys) = self.library_songs(revision).await?;
        Ok(Arc::new(AccountDownloads { client: self, revision, songs, keys }))
    }

    /// Compare membership, not files. Stopping a transfer or deleting a local copy must stick.
    pub async fn sync_library_downloads(&self) -> NetResult<DownloadQueued> {
        let core = &self.core;
        if !core.auto_download_library() || self.transport.network() != crate::transport::Network::Unmetered {
            return Ok(DownloadQueued::default());
        }
        let _sync = core.kept_sync.lock().await;
        let revision = core.account_revision.load(Ordering::Relaxed);
        if !core.auto_download_library() {
            return Ok(DownloadQueued::default());
        }
        let (mut songs, keys) = self.library_songs(revision).await?;
        let _commit = core.library_commit.lock();
        self.require_library(revision)?;
        if !core.auto_download_library() || self.transport.network() != crate::transport::Network::Unmetered {
            return Ok(DownloadQueued::default());
        }
        let previous = db::kv_cached::<HashSet<String>>(&core.db.lock(), LIBRARY_SNAPSHOT)?;
        if let Some(previous) = previous {
            songs.retain(|s| !previous.contains(s.key().text().as_ref()));
            if !songs.is_empty() {
                return Ok(core.queue_downloads(songs, Some(&keys))?);
            }
            if previous.len() == keys.len() && keys.iter().all(|k| previous.contains(k)) {
                return Ok(DownloadQueued::default());
            }
        }
        db::kv_store(&core.db.lock(), LIBRARY_SNAPSHOT, &keys)?;
        Ok(DownloadQueued::default())
    }
}

/// One profile's finished downloads: the id its rows are kept under (`server_db`) and the names its
/// songs' files are saved under ([`Core::download_name`]), newest first.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfileDownloads {
    pub profile: String,
    pub files: Vec<String>,
}

const LAYOUT_COLUMNS: &str = "SELECT artist, album, title, disc_number, track FROM downloads";

fn layout_song(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::Song> {
    Ok(crate::Song {
        artist: r.get::<_, Option<_>>(0)?.unwrap_or_default(),
        album: r.get::<_, Option<_>>(1)?.unwrap_or_default(),
        title: r.get::<_, Option<_>>(2)?.unwrap_or_default(),
        disc_number: r.get::<_, Option<_>>(3)?.unwrap_or_default(),
        track: r.get::<_, Option<_>>(4)?.unwrap_or_default(),
        ..Default::default()
    })
}

/// Moving an inactive profile's files uses the app connection, which has no sid().
pub fn moved_download_layout(c: &rusqlite::Connection, name: &str, prefix: &[u8]) -> Option<Vec<String>> {
    let key = ItemKey::from_text(name);
    let song = if let Some(owner) = key.source {
        let sql = format!("{LAYOUT_COLUMNS} WHERE server=?1 AND id=?2 AND done=1 AND named=1");
        c.prepare_cached(&sql).ok()?.query_row((owner, key.id), layout_song).ok()?
    } else {
        let sql = format!("{LAYOUT_COLUMNS} WHERE id=?1 AND done=1 AND coalesce(named,0)=0");
        c.prepare_cached(&sql).ok()?.query_row([key.id], layout_song).ok()?
    };
    download_layout(&song, prefix)
}

/// Completed files across profiles, also used when changing the device's download location.
pub fn downloads_by_profile(c: &rusqlite::Connection) -> crate::Result<Vec<ProfileDownloads>> {
    let mut st = c.prepare_cached("SELECT server, id, named FROM downloads WHERE done=1 ORDER BY server, ts DESC")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?)))?;
    let mut out: Vec<ProfileDownloads> = Vec::new();
    for (profile, id, named) in rows.filter_map(|r| r.ok()) {
        let file = stored_name(&id, &profile, named);
        match out.last_mut() {
            Some(p) if p.profile == profile => p.files.push(file),
            _ => out.push(ProfileDownloads { profile, files: vec![file] }),
        }
    }
    Ok(out)
}

// The settings connection can open before the first profile creates the table.
fn have_downloads(c: &rusqlite::Connection) -> crate::Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='downloads')", [], |r| r.get(0))?)
}

/// Include transfers with a pinned destination, even if none have finished yet.
pub fn movable_download_count(c: &rusqlite::Connection) -> crate::Result<u64> {
    if !have_downloads(c)? {
        return Ok(0);
    }
    Ok(c.query_row("SELECT count(*) FROM downloads WHERE done=1 OR partial_folder IS NOT NULL", [], |r| r.get::<_, i64>(0))? as u64)
}

/// Reopen after a crash or a missing drive. An empty path denotes private storage.
pub fn pending_download_moves(c: &rusqlite::Connection, path: &str) -> crate::Result<Vec<String>> {
    if !have_downloads(c)? {
        return Ok(Vec::new());
    }
    let mut st = c.prepare_cached("SELECT server,id,named FROM downloads WHERE move_folder=?1 AND done=1 ORDER BY server,ts DESC")?;
    let rows = st.query_map([path], |r| Ok(stored_name(&r.get::<_, String>(1)?, &r.get::<_, String>(0)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Check a single completion after waiting for another location change.
pub fn download_move_requested(c: &rusqlite::Connection, path: &str, name: &str) -> crate::Result<bool> {
    let key = ItemKey::from_text(name);
    let exists = if let Some(owner) = key.source {
        c.prepare_cached("SELECT EXISTS(SELECT 1 FROM downloads WHERE server=?1 AND id=?2 AND named=1 AND move_folder=?3 AND done=1)")?
            .query_row((owner, key.id, path), |r| r.get(0))?
    } else {
        c.prepare_cached("SELECT EXISTS(SELECT 1 FROM downloads WHERE id=?1 AND coalesce(named,0)=0 AND move_folder=?2 AND done=1)")?
            .query_row((key.id, path), |r| r.get(0))?
    };
    Ok(exists)
}

/// A delayed acknowledgment must never clear a newer request for another folder.
pub fn finish_download_moves(c: &mut rusqlite::Connection, path: &str, names: &[String]) -> crate::Result<()> {
    if names.is_empty() || !have_downloads(c)? {
        return Ok(());
    }
    let tx = c.transaction()?;
    for name in names {
        let key = ItemKey::from_text(name);
        if let Some(owner) = key.source {
            tx.prepare_cached("UPDATE downloads SET move_folder=NULL WHERE server=?1 AND id=?2 AND named=1 AND move_folder=?3 AND done=1")?.execute((owner, key.id, path))?;
        } else {
            tx.prepare_cached("UPDATE downloads SET move_folder=NULL WHERE id=?1 AND coalesce(named,0)=0 AND move_folder=?2 AND done=1")?.execute((key.id, path))?;
        }
    }
    tx.commit()?;
    Ok(())
}

impl Core {
    /// [`Core::download_ask`] for a host that keeps the songs until the user answers.
    pub fn download_ask_for(&self, songs: &[crate::Song], free_bytes: Option<u64>) -> Option<DownloadAsk> {
        let kbps = self.download_kbps();
        let held = self.downloads.held();
        let mut seen = HashSet::new();
        let mut bytes = 0;
        for song in songs {
            let key = song.key();
            if held.state(&key) == HeldState::Absent && seen.insert(key) {
                bytes += expected_bytes(song.size as i64, song.duration as i64, kbps).max(0) as u64;
            }
        }
        download_ask(seen.len() as u32, bytes, free_bytes)
    }

    /// The name song `id`'s download is saved under in the platform's store (`Held::name`).
    pub fn download_name(&self, id: &ItemKey) -> String {
        self.downloads.held().name(id)
    }

    /// The cache key of song `id`'s download.
    pub fn download_key(&self, id: &ItemKey) -> String {
        crate::stream::download_key(&self.download_name(id))
    }

    /// Whether song `id`'s row says its download finished, whichever core settled it.
    pub fn download_finished(&self, id: &ItemKey) -> crate::Result<bool> {
        Ok(self.download_queue_state(id)?.is_some_and(|(done, _)| done))
    }

    /// The queue timestamp distinguishes a retry from a new request for the same song.
    pub fn download_queue_state(&self, id: &ItemKey) -> crate::Result<Option<(bool, i64)>> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let mut st = c.prepare_cached(concat!("SELECT done, ts FROM downloads WHERE ", crate::db::of_key!()))?;
        Ok(st.query_row(crate::db::key_params(id), |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// The song whose download is saved as `name`, as this profile keys it (`Held::of_name`).
    pub fn download_of_name(&self, name: &str) -> Option<ItemKey> {
        self.downloads.held().of_name(name)
    }

    /// What the downloads are doing at the platform's `now` (`waiting` for a network), for a client that
    /// draws its own progress; None once all is done.
    pub fn download_progress(&self, waiting: bool, now: i64) -> Option<Progress> {
        self.downloads.with(|t| t.progress(waiting, now))
    }

    /// The bytes this profile's finished downloads take, as listed.
    pub fn downloaded_bytes(&self) -> crate::Result<i64> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(concat!("SELECT coalesce(sum(size), 0) FROM downloads WHERE server ", crate::db::in_profile!(), " AND done=1"))?;
        Ok(st.query_row([], |r| r.get(0))?)
    }

    /// Every song of this profile's index, in index order.
    pub(crate) fn indexed_songs(&self) -> crate::Result<Vec<crate::Song>> {
        self.read_index(|c| {
            let mut st = c.prepare(&format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 ORDER BY rowid", crate::db::items::SONG))?;
            let rows = st.query_map([crate::db::ItemKind::Song], |r| crate::db::items::song(r, 0))?;
            Ok(crate::db::decoded(rows, "songs")?)
        })
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    pub fn has_movable_downloads(&self) -> crate::Result<bool> {
        Ok(self.db.lock().query_row("SELECT EXISTS(SELECT 1 FROM downloads WHERE done=1 OR partial_folder IS NOT NULL)", [], |r| r.get(0))?)
    }

    pub fn pending_download_moves(&self, path: String) -> crate::Result<Vec<String>> {
        pending_download_moves(&self.db.lock(), &path)
    }

    pub fn finish_download_moves(&self, path: String, names: Vec<String>) -> crate::Result<()> {
        finish_download_moves(&mut self.db.lock(), &path, &names)
    }

    /// The folder a transfer started in, even when that drive is absent on retry.
    pub fn download_destination(&self, id: ItemKey) -> crate::Result<Option<String>> {
        self.session.settings.with_download_folder(|folder| {
            let (source, song) = crate::db::key_params(&id);
            let c = self.db.lock();
            let mut start = c.prepare_cached(concat!(
                "UPDATE downloads SET partial_folder=coalesce(partial_folder, ?3) WHERE ", crate::db::of_key!(),
                " AND done=0 RETURNING nullif(partial_folder, '')"
            ))?;
            Ok(start.query_row(rusqlite::params![source, song, folder.unwrap_or_default()], |r| r.get(0))?)
        })
    }

    /// Finished albums, artists, loose songs, all songs and kept playlists, in newest-download order.
    pub fn downloaded_library(&self) -> crate::Result<crate::library::DownloadedLibrary> {
        let songs = self.downloads(true)?;
        let playlists = self.downloaded_playlists(&songs)?;
        Ok(crate::library::downloaded_library_with_playlists(songs, playlists))
    }

    /// The downloaded tracks of album `id` of `source` (None: the profile's own), in disc and track order.
    pub fn downloaded_album(&self, id: String, source: Option<String>) -> crate::Result<Option<crate::AlbumDetail>> {
        let songs = {
            let c = self.db.lock();
            let mut st = c.prepare_cached(&format!(concat!("SELECT {} FROM downloads i WHERE server ", crate::db::in_profile!(), " AND done=1 AND album_id=?1 AND nullif(server, sid()) IS ?2 ORDER BY ts DESC"), crate::db::items::SONG))?;
            let rows = st.query_map(rusqlite::params![id, source], |r| crate::db::items::song(r, 0))?;
            crate::db::decoded(rows, "downloads")?
        };
        Ok(crate::library::downloaded_album(songs))
    }

    /// An artist's downloaded albums and tracks (matched by `id` when non-empty, else by `name`),
    /// in `source` (None: the profile's own).
    pub fn downloaded_artist(&self, id: String, name: String, source: Option<String>) -> crate::Result<Option<crate::ArtistDetail>> {
        let songs = {
            let c = self.db.lock();
            let sql = if !id.is_empty() {
                format!(concat!("SELECT {} FROM downloads i WHERE server ", crate::db::in_profile!(), " AND done=1 AND artist_id=?1 AND nullif(server, sid()) IS ?2 ORDER BY ts DESC"), crate::db::items::SONG)
            } else {
                format!(concat!("SELECT {} FROM downloads i WHERE server ", crate::db::in_profile!(), " AND done=1 AND lower_text(coalesce(artist, ''))=lower_text(?1) AND nullif(server, sid()) IS ?2 ORDER BY ts DESC"), crate::db::items::SONG)
            };
            let mut st = c.prepare_cached(&sql)?;
            let arg = if !id.is_empty() { &id } else { &name };
            let rows = st.query_map(rusqlite::params![arg, source], |r| crate::db::items::song(r, 0))?;
            crate::db::decoded(rows, "downloads")?
        };
        Ok(crate::library::downloaded_artist(songs))
    }

    /// A kept or device playlist's downloaded tracks, in playlist order.
    pub fn downloaded_playlist(&self, id: String, source: Option<String>, mixed: bool) -> crate::Result<Option<crate::PlaylistDetail>> {
        // A device playlist or an old page can still name a former member. Its downloads
        // stay in the shared database, outside this group's Downloads list.
        let members = self.others();
        let in_profile = |source: &Option<String>| source.as_ref().is_none_or(|id| members.iter().any(|(member, _)| member == id));
        if mixed {
            let Some(detail) = self.mixed_playlist(id)? else { return Ok(None) };
            let mut songs = Vec::new();
            for s in detail.songs {
                if in_profile(&s.source) && self.download_finished(&s.key())? {
                    songs.push(s);
                }
            }
            return Ok(crate::library::downloaded_playlist(detail.playlist, songs));
        }
        if !in_profile(&source) {
            return Ok(None);
        }
        let (stored_name, songs) = {
            let c = self.db.lock();
            let stored_name: Option<String> = rusqlite::OptionalExtension::optional(
                c.prepare_cached("SELECT name FROM kept_playlists WHERE server=coalesce(?1, sid()) AND id=?2")?
                    .query_row(rusqlite::params![source, id], |r| r.get(0)),
            )?
            .flatten();
            let sql = format!(
                "SELECT {} FROM kept_songs ks JOIN downloads i ON i.server=ks.server AND i.id=ks.song
                 WHERE ks.server=coalesce(?1, sid()) AND ks.playlist=?2 AND i.done=1 ORDER BY ks.at, i.ts DESC",
                crate::db::items::SONG
            );
            let mut st = c.prepare_cached(&sql)?;
            let rows = st.query_map(rusqlite::params![source, id], |r| crate::db::items::song(r, 0))?;
            (stored_name, crate::db::decoded(rows, "downloads")?)
        };
        let playlist = self.playlist_meta(&id, &source, stored_name);
        Ok(crate::library::downloaded_playlist(playlist, songs))
    }

    /// Every profile's finished downloads on this device, from the one database they share.
    pub fn downloads_by_profile(&self) -> crate::Result<Vec<ProfileDownloads>> {
        downloads_by_profile(&self.db.lock())
    }

    /// Android moves finished downloads from all profiles, including inactive ones.
    pub fn moved_download_layout(&self, name: String, prefix: Vec<u8>) -> Option<Vec<String>> {
        moved_download_layout(&self.db.lock(), &name, &prefix)
    }

    /// The names the downloads from before 1.3 may be saved under, for those whose names are not settled
    /// (`Held::unsettled`): the platform says which of them its store holds
    /// ([`Core::download_names_settled`]). Empty once every row says how its file is named.
    pub fn download_names_unsettled(&self) -> Vec<SavedName> {
        self.downloads.held().unsettled()
    }

    /// Settles how the downloads from before 1.3 are named, by the names of
    /// [`Core::download_names_unsettled`] the store holds (`present`; `Held::settled`). Each row keeps it;
    /// one another core settled meanwhile keeps that one's word, taken here too.
    pub fn download_names_settled(&self, present: Vec<SavedName>) -> crate::Result<()> {
        use rusqlite::OptionalExtension;
        let present: HashSet<SavedName> = present.into_iter().collect();
        let settled = self.downloads.held().settled(&present);
        let mut kept = Vec::with_capacity(settled.len());
        {
            let mut c = self.db.lock();
            let tx = c.transaction()?;
            {
                let mut set = tx.prepare_cached(concat!("UPDATE downloads SET named=?3 WHERE ", crate::db::of_key!(), " AND named IS NULL"))?;
                let mut read = tx.prepare_cached(concat!("SELECT named FROM downloads WHERE ", crate::db::of_key!()))?;
                for (id, named) in settled {
                    let (source, song) = crate::db::key_params(&id);
                    if let Some(named) = named {
                        set.execute(rusqlite::params![source, song, named.stored()])?;
                    }
                    let now = Named::of_stored(read.query_row(rusqlite::params![source, song], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten());
                    kept.extend(now.map(|n| (id, n)));
                }
            }
            tx.commit()?;
        }
        let mut held = self.downloads.held();
        kept.iter().for_each(|(id, named)| held.settle(id, *named));
        Ok(())
    }

    /// Queues `songs` for download, each in the rows of its source; see [`DownloadQueued`]. A song whose
    /// source's rules keep no downloads is left out.
    pub fn download_queue(&self, songs: Vec<crate::Song>) -> crate::Result<DownloadQueued> {
        self.queue_downloads(songs, None)
    }

    /// Downloads playlist `id`'s `songs` and keeps it downloaded: songs added to it later are downloaded
    /// as [`Client::kept_playlists_sync`] finds them, and those leaving it go when keeping it brought them.
    /// Removing all its downloads stops keeping it. Another source's playlist (its songs' one source, a
    /// group's member) is kept in that source's rows, as when its profile is open alone.
    /// The favorites ([`favorites_kept_id`]) are kept in the rows of each source they come from.
    pub fn download_playlist(&self, id: String, songs: Vec<crate::Song>) -> crate::Result<KeptChange> {
        if id == kept::FAVORITES && self.is_group() {
            return self.keep_group_favorites(songs);
        }
        let member = crate::sources::one_source(&songs).flatten().map(|m| {
            let c = self.source(&m);
            (m, c)
        });
        match member {
            None if !self.is_group() => self.keep_playlist(None, id, songs),
            Some((m, Some(c))) => self.keep_playlist(Some((&m, &c.core)), id, songs),
            // Songs of no one source the profile has: no playlist of its to keep.
            _ => Ok(KeptChange { queued: self.download_queue(songs)?, gone: Vec::new() }),
        }
    }

    /// Queues every indexed song, in index order ([`Core::download_queue`]); a group's, its members'.
    pub fn download_queue_library(&self) -> crate::Result<DownloadQueued> {
        self.download_queue(self.library_index()?)
    }

    /// Downloaded songs lacking a current analysis or, with AutoMix on, the beat model's read, newest first.
    pub fn download_unanalysed(&self) -> crate::Result<Vec<ItemKey>> {
        Ok(self.download_lacking()?.into_iter().map(|l| l.id).collect())
    }

    /// Whether the beat model reads downloads once saved: with AutoMix on, in a build that has it.
    pub fn download_beats(&self) -> bool {
        nori_player::automix::beats::AVAILABLE && self.session.settings.in_effect(|p| p.auto_mix.on())
    }

    /// Whether `id` is a finished download whose saved file has not been probed for its actual quality yet.
    pub fn download_needs_probe(&self, id: ItemKey) -> bool {
        self.downloads.held().needs_probe(&id)
    }

    /// Records the actual file facts `file` probed from `id`'s saved download onto its `downloads` row,
    /// keeping the server's strings and bitrate when the file is untouched (`Song::with_file`).
    pub fn download_record_quality(&self, id: ItemKey, file: crate::FileQuality) -> crate::Result<()> {
        use rusqlite::OptionalExtension;
        let held_quality = {
            let c = self.db.lock();
            let read_sql = format!(concat!("SELECT i.dl_quality, {} FROM downloads i WHERE ", crate::db::of_key!()), crate::db::items::SONG);
            let existing: Option<(Option<String>, crate::Song)> = c
                .prepare_cached(&read_sql)?
                .query_row(crate::db::key_params(&id), |r| Ok((r.get(0)?, crate::db::items::song(r, 1)?)))
                .optional()?;
            let Some((existing_dl_quality, song)) = existing else { return Ok(()) };
            let untouched = song.is_untouched(&file);
            let updated = song.with_file(file);
            let (dl_quality_col, held_q) = if untouched || crate::is_lossless(&updated.suffix) {
                (Some("0:".to_string()), Some(DownloadQuality::Original))
            } else if existing_dl_quality
                .as_deref()
                .and_then(DownloadQuality::from_stored)
                .is_some_and(|q| matches!(q, DownloadQuality::Transcoded { .. }))
            {
                (existing_dl_quality, None)
            } else {
                let q = DownloadQuality::from_row(None, true, &updated.suffix, updated.bit_rate, updated.size);
                (None, Some(q))
            };
            let mut st = c.prepare_cached(concat!(
                "UPDATE downloads SET suffix=?3, content_type=?4, bit_rate=?5, size=?6, sampling_rate=?7, bit_depth=?8, channel_count=?9, probed=1, dl_quality=?10 WHERE ",
                crate::db::of_key!(),
            ))?;
            let (source, song_id) = crate::db::key_params(&id);
            st.execute(rusqlite::params![
                source,
                song_id,
                updated.suffix,
                updated.content_type,
                updated.bit_rate,
                updated.size as i64,
                updated.sampling_rate,
                updated.bit_depth,
                updated.channel_count,
                dl_quality_col,
            ])?;
            held_q
        };
        self.downloads.held().probed_with_quality(&id, held_quality);
        Ok(())
    }

    /// `song` with the file facts of what is playing (`playing`), else its probed download, else `song`
    /// unchanged.
    pub fn song_shown(&self, mut song: crate::Song, playing: Option<crate::FileQuality>) -> crate::Song {
        song.user_rating = self.rating(&song.id, song.user_rating);
        if let Some(file) = playing {
            return song.with_file(file);
        }
        match self.download_file(&song.key()) {
            Some(file) => song.with_file(file),
            None => song,
        }
    }

    /// The request the downloader actually ran. Constructing a URL (including a discarded
    /// retry) must never change a pending download's quality.
    pub fn download_record_target(&self, id: ItemKey, target: String) -> crate::Result<()> {
        let Some(quality) = DownloadQuality::from_stored(&target) else { return Ok(()) };
        let (source, song_id) = crate::db::key_params(&id);
        let changed = self.db.lock().execute(
            concat!("UPDATE downloads SET dl_quality=?3 WHERE ", crate::db::of_key!(), " AND done=0"),
            rusqlite::params![source, song_id, target],
        )?;
        if changed != 0 {
            self.downloads.held().set_quality(&id, quality);
        }
        Ok(())
    }

    /// Records settled downloads in order: finished, or removed (`finished` false). One transaction.
    pub fn download_settle(&self, ids: Vec<ItemKey>, finished: Vec<bool>) -> crate::Result<()> {
        self.download_settle_for_move(ids, finished).map(drop)
    }

    /// Return only newly finished files that need a local move. The request
    /// stays on the row until the platform confirms publication.
    pub fn download_settle_for_move(&self, ids: Vec<ItemKey>, finished: Vec<bool>) -> crate::Result<Vec<String>> {
        let mut moves = Vec::new();
        // Read first: the in-memory table is asked per list row and must not wait for the statements.
        let mut state: HashMap<&ItemKey, HeldState> = {
            let held = self.downloads.held();
            ids.iter().map(|id| (id, held.state(id))).collect()
        };
        {
            let mut c = self.db.lock();
            let tx = c.transaction()?;
            {
                let mut done = tx.prepare_cached(concat!("UPDATE downloads SET done=1, partial_folder=NULL WHERE ", crate::db::of_key!(), " RETURNING move_folder, server, named"))?;
                let mut delete = tx.prepare_cached(concat!("DELETE FROM downloads WHERE ", crate::db::of_key!()))?;
                for (id, f) in ids.iter().zip(&finished) {
                    let now = state.get_mut(id).expect("read above");
                    match (*now, *f) {
                        (HeldState::Absent, _) | (HeldState::Done, true) => {}
                        (_, true) => {
                            let mut rows = done.query(crate::db::key_params(id))?;
                            if let Some(row) = rows.next()? {
                                if let Some(path) = row.get::<_, Option<String>>(0)? {
                                    moves.push((path, stored_name(&id.id, &row.get::<_, String>(1)?, row.get(2)?)));
                                }
                            }
                            *now = HeldState::Done;
                        }
                        (_, false) => {
                            delete.execute(crate::db::key_params(id))?;
                            *now = HeldState::Absent;
                        }
                    }
                }
            }
            tx.commit()?;
        }
        let mut held = self.downloads.held();
        for (id, f) in ids.iter().zip(finished) {
            if f {
                held.finished(id);
            } else {
                held.removed(id);
            }
        }
        drop(held);
        if moves.is_empty() {
            return Ok(Vec::new());
        }
        let target = self.session.settings.prefs(|p| p.download_folders.selected.clone().unwrap_or_default());
        Ok(moves.into_iter().filter_map(|(path, name)| (path == target).then_some(name)).collect())
    }
}

impl Core {
    /// The tagged duration (seconds) of download `id` (pending or finished), 0 if unknown.
    pub fn download_duration(&self, id: &ItemKey) -> u32 {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        c.prepare_cached(concat!("SELECT duration FROM downloads WHERE ", crate::db::of_key!()))
            .ok()
            .and_then(|mut st| st.query_row(crate::db::key_params(id), |r| r.get::<_, Option<u32>>(0)).optional().ok().flatten().flatten())
            .unwrap_or(0)
    }

    /// The probed file facts of finished download `id`, if it is downloaded and has been probed.
    pub fn download_file(&self, id: &ItemKey) -> Option<crate::FileQuality> {
        use rusqlite::OptionalExtension;
        if !self.downloads.held().is_probed(id) {
            return None;
        }
        let c = self.db.lock();
        let mut st = c
            .prepare_cached(concat!(
                "SELECT suffix, content_type, bit_rate, size, sampling_rate, bit_depth, channel_count FROM downloads WHERE ",
                crate::db::of_key!(),
                " AND done=1 AND probed=1",
            ))
            .ok()?;
        st.query_row(crate::db::key_params(id), |r| {
            Ok(crate::FileQuality {
                suffix: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                content_type: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                bit_rate: r.get::<_, Option<u32>>(2)?.unwrap_or(0),
                size: r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as u64,
                sampling_rate: r.get::<_, Option<u32>>(4)?.unwrap_or(0),
                bit_depth: r.get::<_, Option<u32>>(5)?.unwrap_or(0),
                channel_count: r.get::<_, Option<u32>>(6)?.unwrap_or(0),
            })
        })
        .optional()
        .ok()
        .flatten()
    }

    /// [`Core::download_playlist`] kept in the rows of `member` (its id and core; None: this profile's
    /// own), its songs queued here.
    pub(crate) fn keep_playlist(&self, member: Option<(&str, &Core)>, id: String, songs: Vec<crate::Song>) -> crate::Result<KeptChange> {
        let source = member.map(|(m, _)| m.to_string());
        let keeper = member.map_or(self, |(_, c)| c);
        let (queued, update) = self.queue_playlist(keeper, &source, id, songs)?;
        let gone = kept::apply(&mut keeper.db.lock(), update)?;
        Ok(KeptChange { queued, gone: gone.into_iter().map(|id| ItemKey { source: source.clone(), id }).collect() })
    }

    /// A group's favorites kept downloaded, each source's in its own rows. A source with none yet is kept
    /// too, so its first favorite is downloaded as well.
    fn keep_group_favorites(&self, songs: Vec<crate::Song>) -> crate::Result<KeptChange> {
        let mut change = KeptChange::default();
        for (m, c) in self.others() {
            let rules = c.core.rules();
            if rules.downloads && rules.stars {
                let own = songs.iter().filter(|s| s.source.as_ref() == Some(&m)).cloned().collect();
                change.add(self.keep_playlist(Some((&m, &c.core)), kept::FAVORITES.into(), own)?);
            }
        }
        Ok(change)
    }

    /// Only fresh downloads belong to the kept playlists. A song already saved on its own stays independent.
    fn queue_playlist(&self, keeper: &Core, source: &Option<String>, id: String, songs: Vec<crate::Song>) -> crate::Result<(DownloadQueued, Update)> {
        let held = songs.iter().filter(|s| s.source == *source).map(|s| s.id.clone()).collect();
        let queued = self.download_queue(songs)?;
        let brought = queued.fresh.iter().filter(|k| k.source == *source).map(|k| k.id.clone()).collect();
        let name = keeper.known_playlist_name(&id);
        Ok((queued, Update::Keep { id, name, songs: held, brought }))
    }

    /// Locally known name of playlist `id` in this core (from its cached playlist list or open page).
    fn known_playlist_name(&self, id: &str) -> Option<String> {
        if let Some(p) = self.cached_playlists_own().into_iter().find(|p| !p.mixed && p.id == id && !p.name.is_empty()) {
            return Some(p.name);
        }
        let prefix = format!("page:playlist/{id}");
        self.kept.lock().iter().find_map(|(k, v)| match (k.starts_with(&prefix), &v.page) {
            (true, Page::PlaylistPage { v }) if !v.playlist.name.is_empty() => Some(v.playlist.name.clone()),
            _ => None,
        })
    }

    /// Best locally known metadata for kept playlist `(source, id)`.
    fn playlist_meta(&self, id: &str, source: &Option<String>, stored_name: Option<String>) -> crate::Playlist {
        if let Some(p) = self.cached_playlists().into_iter().find(|p| !p.mixed && p.id == id && p.source == *source) {
            return p;
        }
        let name = stored_name.filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
        crate::Playlist { id: id.to_string(), name, source: source.clone(), ..Default::default() }
    }

    /// Kept playlists and device mixed playlists that have finished downloads, newest download first.
    pub(crate) fn downloaded_playlists(&self, finished: &[crate::Song]) -> crate::Result<Vec<crate::Playlist>> {
        if finished.is_empty() {
            return Ok(Vec::new());
        }
        let cached = self.cached_playlists();
        let lookup = |id: &str, source: &Option<String>, stored_name: Option<String>| {
            if let Some(p) = cached.iter().find(|p| !p.mixed && p.id == id && p.source == *source) {
                return p.clone();
            }
            let name = stored_name.filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
            crate::Playlist { id: id.to_string(), name, source: source.clone(), ..Default::default() }
        };
        let mut out: Vec<(i64, crate::Playlist)> = Vec::new();
        {
            let c = self.db.lock();
            let mut st = c.prepare_cached(concat!(
                "SELECT nullif(kp.server, sid()), kp.id, kp.name, count(i.id), coalesce(sum(i.duration), 0), max(i.ts), ",
                "(SELECT d.cover_art FROM kept_songs ks2 JOIN downloads d ON d.server=ks2.server AND d.id=ks2.song ",
                " WHERE ks2.server=kp.server AND ks2.playlist=kp.id AND d.done=1 AND d.cover_art IS NOT NULL ORDER BY ks2.at, d.ts DESC LIMIT 1) ",
                "FROM kept_playlists kp JOIN kept_songs ks ON ks.server=kp.server AND ks.playlist=kp.id ",
                "JOIN downloads i ON i.server=ks.server AND i.id=ks.song ",
                "WHERE kp.server ", crate::db::in_profile!(), " AND kp.id<>?1 AND i.done=1 ",
                "GROUP BY kp.server, kp.id"
            ))?;
            // The favorites have a page of their own.
            let rows = st.query_map([kept::FAVORITES], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })?;
            for (source, id, stored_name, song_count, duration, ts, cover) in crate::db::decoded(rows, "kept playlists")? {
                let mut p = lookup(&id, &source, stored_name);
                p.song_count = Some(song_count);
                p.duration = duration;
                if p.cover_art.is_none() {
                    p.cover_art = cover.map(|c| match &source {
                        Some(s) => ItemKey { source: Some(s.clone()), id: c }.text().into_owned(),
                        None => c,
                    });
                }
                out.push((ts, p));
            }
        }
        let done_pos: HashMap<ItemKey, usize> = finished.iter().enumerate().map(|(i, s)| (s.key(), i)).collect();
        for mp in self.mixed_playlists().unwrap_or_default() {
            let Ok(Some(detail)) = self.mixed_playlist(mp.id.clone()) else { continue };
            let kept: Vec<&crate::Song> = detail.songs.iter().filter(|s| done_pos.contains_key(&s.key())).collect();
            if kept.is_empty() {
                continue;
            }
            let mut p = detail.playlist;
            p.song_count = Some(kept.len() as u32);
            p.duration = kept.iter().fold(0u32, |n, s| s.duration.saturating_add(n));
            if p.cover_art.is_none() {
                p.cover_art = kept.iter().find_map(|s| s.cover_art.clone());
            }
            // Mixed playlists without a `ts` sort by their most recently downloaded song's position.
            let rank = kept.iter().filter_map(|s| done_pos.get(&s.key())).min().copied().unwrap_or(usize::MAX);
            out.push((i64::MAX - rank as i64, p));
        }
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| crate::db::natural_cmp(&a.1.name, &b.1.name)));
        Ok(out.into_iter().map(|(_, p)| p).collect())
    }

    /// Each song's state in the downloads table, from memory.
    pub fn download_held(&self, ids: &[ItemKey]) -> Vec<HeldState> {
        let held = self.downloads.held();
        ids.iter().map(|id| held.state(id)).collect()
    }

    /// Whether each of `ids` is being or waits to be downloaded (not failed), from memory.
    pub fn download_waiting(&self, ids: &[ItemKey]) -> Vec<bool> {
        let held = self.download_held(ids);
        self.downloads.with(|t| ids.iter().zip(held).map(|(id, held)| held == HeldState::Pending && t.still_to_come(id)).collect())
    }

    fn download_kbps(&self) -> i32 {
        self.session.settings.in_effect(|p| p.download.bit_rate)
    }

    /// The analysable downloads lacking a current analysis or, with AutoMix on, the beat model's read of one,
    /// newest first. Each is looked up in its source's rows.
    pub(crate) fn download_lacking(&self) -> crate::Result<Vec<Lacking>> {
        let ids = self.download_ids(true)?;
        let analyses = self.analyses_missing(&ids)?;
        let beats = if self.download_beats() { self.beats_missing(&ids)? } else { vec![false; ids.len()] };
        let each = ids.into_iter().zip(analyses).zip(beats);
        Ok(each.map(|((id, analysis), beats)| Lacking { id, analysis, beats }).filter(|l| l.analysis || l.beats).collect())
    }

    /// The server's original indexed song metadata for `id` (from `items`, not `downloads`), if present.
    pub(crate) fn indexed_song_of(&self, id: &ItemKey) -> Option<crate::Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!(concat!("SELECT {} FROM items i WHERE ", crate::db::of_key!(), " AND kind=?3"), crate::db::items::SONG);
        let (source, song_id) = crate::db::key_params(id);
        let mut st = c.prepare_cached(&sql).ok()?;
        st.query_row(rusqlite::params![source, song_id, crate::db::ItemKind::Song], |r| crate::db::items::song(r, 0))
            .optional()
            .ok()
            .flatten()
    }

    fn queue_downloads(&self, songs: Vec<crate::Song>, library: Option<&[String]>) -> crate::Result<DownloadQueued> {
        let songs: Vec<crate::Song> = songs.into_iter().filter(|s| self.rules_of(&s.source).is_some_and(|r| r.downloads)).collect();
        self.downloads.with(|t| {
            t.follow_quality(self.download_kbps());
            t.know(&songs);
        });
        let (kbps, fmt) = self.session.settings.in_effect(|p| (p.download.bit_rate.max(0) as u32, p.download.format.clone()));
        let stored = DownloadQuality::format_stored(kbps, &fmt);
        let quality = DownloadQuality::from_stored(&stored).unwrap_or_default();
        let snapshot = library.map(db::pack).transpose()?;
        // A failed snapshot returns no work to the downloader. Pending rows would hide those songs on retry.
        let q = {
            let mut db = self.db.lock();
            let tx = db.transaction()?;
            let queued = queue_rows_in(&tx, songs, Some(&stored))?;
            if let Some(snapshot) = snapshot {
                db::kv_put(&tx, LIBRARY_SNAPSHOT, &snapshot)?;
            }
            tx.commit()?;
            queued
        };
        let mut held = self.downloads.held();
        q.fresh.iter().for_each(|id| held.queued_with_quality(id, quality.clone()));
        drop(held);
        let beats = self.download_beats();
        self.downloads.with(|t| t.set_beats_ahead(beats));
        Ok(q)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// What downloaded songs still wait for, for the notification; `now` is the platform clock.
    pub fn download_processing(&self, now: i64) -> Option<Processing> {
        self.downloads.with(|t| t.processing_at(now))
    }

    /// Resolves once a mark changed since the last [`Core::download_marks_changed`], or these downloads
    /// were let go, so the platform follows processing without polling.
    pub async fn download_marks_moved(&self) {
        self.downloads.marks_moved().await
    }

    /// The marks changed since the last call, with their phase now (None: removed).
    pub fn download_marks_changed(&self) -> DownloadMarks {
        self.downloads.with(Tracker::marks_changed)
    }

    /// Known failure causes for the requested songs, in the same order.
    pub fn download_failures(&self, ids: Vec<ItemKey>) -> Vec<Option<DownloadFailure>> {
        self.downloads.with(|t| ids.iter().map(|id| t.failure(id)).collect())
    }

    /// Gives up stuck processing steps; `now` is the platform clock. Returns ms until the next deadline,
    /// -1 when nothing is processing.
    pub fn download_processing_expire(&self, now: i64) -> i64 {
        self.downloads.with(|t| t.expire_at(now))
    }

    /// The batch's speed (bytes/s) and seconds left, for checks.
    pub fn download_speed_eta(&self) -> Vec<i64> {
        let (speed, eta) = self.downloads.with(Tracker::speed_eta);
        vec![speed, eta]
    }

    /// Removes all unfinished downloads and their marks; returns their ids for the platform to stop.
    pub fn download_cancel_all(&self) -> crate::Result<Vec<ItemKey>> {
        let ids: Vec<ItemKey> = {
            let c = self.db.lock();
            let ids: Vec<ItemKey> = {
                let mut st = c.prepare_cached(concat!("SELECT nullif(server, sid()), id FROM downloads WHERE +server ", crate::db::in_profile!(), " AND done=0"))?;
                let rows = st.query_map([], |r| crate::db::key_of(r, 0))?;
                rows.filter_map(|r| r.ok()).collect()
            };
            c.execute(concat!("DELETE FROM downloads WHERE +server ", crate::db::in_profile!(), " AND done=0"), [])?;
            let mut held = self.downloads.held();
            ids.iter().for_each(|id| held.removed(id));
            ids
        };
        // After releasing the database: the tracker reads it under its own lock.
        self.downloads.with(|t| ids.iter().for_each(|id| _ = t.forget(id)));
        Ok(ids)
    }

    /// Download counts, from memory.
    pub fn download_counts(&self) -> DownloadCounts {
        self.downloads.held().counts()
    }

    /// Reconciles the table with the platform's queue (`known`) after a restart: records finished songs,
    /// marks failed ones and reports what is left.
    pub fn download_recover(&self, known: Vec<DownloadKnown>) -> crate::Result<DownloadRecovery> {
        let pending = self.downloads(false)?;
        self.downloads.with(|t| {
            t.follow_quality(self.download_kbps());
            t.know(&pending);
        });
        let pending: Vec<ItemKey> = pending.iter().map(Keyed::key).collect();
        let (mut r, failed) = recovery(&pending, &known);
        self.download_settle(r.finished.clone(), vec![true; r.finished.len()])?;
        r.failed = self.downloads.with(|t| failed.into_iter().map(|(id, length, bytes)| DownloadFailed { progress: t.failed_before(&id, length, bytes), id }).collect());
        Ok(r)
    }

    /// The downloads screen: pending songs by state, oldest first, and this session's finished, newest first.
    pub fn download_sections(&self) -> crate::Result<DownloadSections> {
        use rusqlite::OptionalExtension;
        // By key: a library on its way is long, and only the songs listed are read.
        let pending = self.download_ids(false)?;
        let recent = self.downloads.with(|t| t.saved_ids());
        let done: Vec<ItemKey> = {
            let held = self.downloads.held();
            recent.into_iter().filter(|id| held.state(id) == HeldState::Done).collect()
        };
        let lists = self.downloads.with(|t| t.sections(&pending, &done, ItemKey::clone));
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!(concat!("SELECT {} FROM downloads i WHERE ", crate::db::of_key!()), crate::db::items::SONG))?;
        let mut decoded = crate::db::Undecodable::new("downloads");
        // One removed since the keys were read is left out.
        let shown = DownloadSections::shown(lists, |id| decoded.kept(st.query_row(crate::db::key_params(id), |r| crate::db::items::song(r, 0)).optional()).map(Option::flatten))?;
        // The saved songs still worked on lead the songs downloading.
        let done: HashSet<ItemKey> = done.into_iter().collect();
        let saved = shown.active.iter().take_while(|s| done.contains(&s.key())).count() as u32;
        Ok(DownloadSections { saved, ..shown })
    }

    /// Every failed download, listed on the screen or not: what Retry all queues again.
    pub fn download_failed(&self) -> crate::Result<Vec<crate::Song>> {
        let pending = self.downloads(false)?;
        let [_, _, failed, _] = self.downloads.with(|t| t.sections(&pending, &[], Keyed::key));
        Ok(failed)
    }

    /// Whether downloading `songs` asks first ([`nori_transfers::transfers::download_ask`]): those not downloaded or on
    /// their way yet, sized at the download quality, with `free_bytes` left where they go (None: unknown).
    pub fn download_ask(&self, songs: Vec<crate::Song>, free_bytes: Option<u64>) -> Option<DownloadAsk> {
        self.download_ask_for(&songs, free_bytes)
    }

    /// [`Core::download_sections`]' counts, without reading the songs.
    pub fn download_queue_counts(&self) -> crate::Result<DownloadQueueCounts> {
        let held = self.downloads.held();
        let waiting = held.counts().pending;
        Ok(self.downloads.with(|t| t.queue_counts(waiting, |id| held.state(id))))
    }
}

/// How long a kept playlist the list says did not change goes without its songs being read.
const KEPT_READ_MS: i64 = 24 * 60 * 60 * 1000;

/// A profile can reopen while its previous sync waits for a reply. Both connections must
/// take turns, or one can finish the other's removals before the destination answers.
pub(crate) fn kept_sync_lock(db: &rusqlite::Connection, server: &str) -> std::sync::Arc<futures_util::lock::Mutex<()>> {
    use std::sync::{Arc, LazyLock, Weak};
    type Locks = HashMap<(String, String), Weak<futures_util::lock::Mutex<()>>>;
    static LOCKS: LazyLock<parking_lot::Mutex<Locks>> = LazyLock::new(Default::default);

    let Some(path) = db.path().filter(|p| !p.is_empty()) else { return Arc::default() };
    let mut locks = LOCKS.lock();
    locks.retain(|_, lock| lock.strong_count() > 0);
    let slot = locks.entry((path.into(), server.into())).or_default();
    if let Some(lock) = slot.upgrade() {
        return lock;
    }
    let lock = Arc::default();
    *slot = Arc::downgrade(&lock);
    lock
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Brings the playlists kept downloaded up to date with the source, when `check` is due
    /// ([`nori_transfers::kept::check_due`]): songs added are queued, the songs that left them go when
    /// keeping brought them, and a playlist no longer listed, or whose downloads were all removed, is let
    /// go. Also checks for library additions on opted-in profiles. A group's playlists are looked
    /// at in each member.
    pub async fn kept_playlists_sync(&self, check: KeptCheck) -> NetResult<KeptChange> {
        let mut change = KeptChange::default();
        let now = crate::db::now_ms();
        let last = {
            let mut last = self.kept_checked_ms.lock();
            if !nori_transfers::kept::check_due(check, *last, now) {
                return Ok(change);
            }
            last.replace(now)
        };
        let failed = if self.core.is_group() {
            let mut failed = None;
            for (id, member) in self.core.others() {
                if let Err(e) = nori_tasks::background(self.kept_sync_in(Some((&id, &member)), &mut change)).await {
                    failed = Some(e);
                }
            }
            failed
        } else {
            nori_tasks::background(self.kept_sync_in(None, &mut change)).await.err()
        };
        let failed = match self.sync_library_downloads().await {
            Ok(queued) => {
                change.add(KeptChange { queued, gone: Vec::new() });
                failed
            }
            Err(e) => Some(e),
        };
        match failed {
            None => Ok(change),
            Some(e) => {
                // Not looked at: coming back in sight tries again.
                *self.kept_checked_ms.lock() = last;
                if change == KeptChange::default() { Err(e) } else { Ok(change) }
            }
        }
    }

    /// After this device's write `w` was taken: a kept playlist it changed (songs added, moved or removed,
    /// or the playlist deleted) is brought up to date now, not at the next look.
    pub async fn kept_playlist_written(&self, w: Write) -> NetResult<KeptChange> {
        self.kept_written_in(None, w).await
    }

    /// After a song of `source` (None: the profile's own) was starred or unstarred: that source's favorites,
    /// when kept downloaded, are brought up to date now, not at the next look. Presses made while one look
    /// is on its way share the next.
    pub async fn kept_favorites_written(&self, source: Option<String>) -> NetResult<KeptChange> {
        let member = source.as_deref().and_then(|m| Some((m, self.core.source(m)?)));
        let c = member.as_ref().map_or(self, |(_, c)| c);
        if !self.core.rules().downloads || !nori_transfers::kept::keeps(&c.core.db.lock(), kept::FAVORITES)? {
            return Ok(KeptChange::default());
        }
        c.core.favorites_moved.store(true, Ordering::Relaxed);
        let _sync = c.core.kept_sync.lock().await;
        if !c.core.favorites_moved.swap(false, Ordering::Relaxed) || !nori_transfers::kept::kept(&mut c.core.db.lock())?.iter().any(|id| id == kept::FAVORITES) {
            return Ok(KeptChange::default());
        }
        let songs = nori_tasks::background(c.favorite_songs_answered()).await?;
        let songs = songs.into_iter().map(|s| crate::Song { source: source.clone(), ..s }).collect();
        Ok(self.core.keep_playlist(member.as_ref().map(|(m, c)| (*m, &*c.core)), kept::FAVORITES.into(), songs)?)
    }
}

/// The id [`Core::download_playlist`] keeps the account's favorite songs downloaded under.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn favorites_kept_id() -> String {
    kept::FAVORITES.into()
}

impl Client {
    /// [`Client::kept_playlists_sync`] of the playlists kept in `member`'s rows (its id and client; None:
    /// this profile's own), their songs queued here.
    async fn kept_sync_in(&self, member: Option<(&str, &Client)>, change: &mut KeptChange) -> NetResult<()> {
        let c = member.map_or(self, |(_, c)| c);
        let _sync = c.core.kept_sync.lock().await;
        let source = member.map(|(m, _)| m.to_string());
        let mut kept = nori_transfers::kept::kept(&mut c.core.db.lock())?;
        let mut complete = true;
        if let Some(at) = kept.iter().position(|id| id == kept::FAVORITES) {
            let id = kept.remove(at);
            match c.favorite_songs_answered().await {
                Ok(songs) => {
                    let songs = songs.into_iter().map(|s| crate::Song { source: source.clone(), ..s }).collect();
                    let (queued, update) = self.core.queue_playlist(&c.core, &source, id, songs)?;
                    kept::record(&mut c.core.db.lock(), update)?;
                    change.add(KeptChange { queued, gone: Vec::new() });
                }
                Err(_) => complete = false,
            }
        }
        let listed = if kept.is_empty() {
            Vec::new()
        } else {
            // A merged list can contain only the other sources when this one failed.
            let Page::Playlists { v } = c.read_now_parts(Read::PlaylistList, None).await? else { return Ok(()) };
            v
        };
        for id in kept {
            if let Some(p) = listed.iter().find(|p| p.id == id) {
                // As the list says it was when its songs were read last. A day on they are read anyway: Navidrome
                // fills a smart playlist, and says it changed, only as its songs are read.
                let (key, version) = (format!("kept_read:{id}"), p.changed_ms.unwrap_or(0));
                let read = c.core.kv_get(&key).and_then(|v| v.split_once(' ').and_then(|(v, at)| Some((v.parse::<i64>().ok()?, at.parse::<i64>().ok()?))));
                let now = crate::db::now_ms();
                if version != 0 && read.is_some_and(|(v, at)| v == version && (0..KEPT_READ_MS).contains(&(now - at))) {
                    continue;
                }
                // An unreadable playlist might now hold a song that left another one. Keep
                // queueing additions, but leave this source's removals for a complete sync.
                let Ok(songs) = c.playlist_songs_answered(&id, false).await else {
                    complete = false;
                    continue;
                };
                let songs = songs.into_iter().map(|s| crate::Song { source: source.clone(), ..s }).collect();
                let (queued, update) = self.core.queue_playlist(&c.core, &source, id, songs)?;
                kept::record(&mut c.core.db.lock(), update)?;
                change.add(KeptChange { queued, gone: Vec::new() });
                c.core.kv_put(&key, &format!("{version} {now}"));
            } else if !matches!(c.core.kind(), crate::settings::ServerKind::Plugin { .. }) {
                // A service may list only the playlists it could reach (or none while signed out).
                // Explicit deletions still release downloads through kept_written_in.
                kept::record(&mut c.core.db.lock(), Update::Vanished(id))?;
            }
        }
        if complete {
            let gone = kept::finish(&mut c.core.db.lock())?;
            change.gone.extend(gone.into_iter().map(|id| ItemKey { source: source.clone(), id }));
        }
        Ok(())
    }

    /// This source's favorite songs, asked of it now, with this device's own marks. Where its list may be cut
    /// short ([`crate::providers::Provider::lists_all_favorites`]) a downloaded one it leaves out stays,
    /// unless it was unstarred here.
    async fn favorite_songs_answered(&self) -> NetResult<Vec<crate::Song>> {
        let Page::StarredPage { v } = self.read_now(Read::StarredItems).await? else { return Err(crate::providers::nowhere("favorites")) };
        let mut songs = v.songs;
        if !self.core.provider().lists_all_favorites() {
            let listed: std::collections::HashSet<String> = songs.iter().map(|s| s.id.clone()).collect();
            let held = nori_transfers::kept::songs(&self.core.db.lock(), kept::FAVORITES)?;
            let left_out = held.into_iter().filter(|id| !listed.contains(id) && self.core.starred(crate::client::Starrable::Song, id, true));
            songs.extend(left_out.filter_map(|id| self.core.download_song(&ItemKey::own(id))));
        }
        Ok(songs)
    }

    /// [`Client::kept_playlist_written`] of a playlist of `member` (its id and client; None: this
    /// profile's own), kept in its rows, its songs queued here.
    pub(crate) async fn kept_written_in(&self, member: Option<(&str, &Client)>, w: Write) -> NetResult<KeptChange> {
        let (Write::AddToPlaylist { id, .. } | Write::RemoveFromPlaylist { id, .. } | Write::ReplacePlaylist { id, .. } | Write::DeletePlaylist { id }) = &w else {
            return Ok(KeptChange::default());
        };
        let c = member.map_or(self, |(_, c)| c);
        let source = member.map(|(m, _)| m.to_string());
        if !nori_transfers::kept::kept(&mut c.core.db.lock())?.contains(id) {
            return Ok(KeptChange::default());
        }
        if matches!(w, Write::DeletePlaylist { .. }) {
            let gone = nori_transfers::kept::vanished(&mut c.core.db.lock(), id)?;
            return Ok(KeptChange { gone: gone.into_iter().map(|id| ItemKey { source: source.clone(), id }).collect(), ..Default::default() });
        }
        // The open screen can reuse the answer unless a pending write or a plugin's account
        // may still show the old rows. A plugin's next edit uses the kept page (Client::kept_row).
        let save_page = c.core.provider().queues_writes() && !c.core.pending_any()?;
        let songs = c.playlist_songs_answered(id, save_page).await?;
        let songs = songs.into_iter().map(|s| crate::Song { source: source.clone(), ..s }).collect();
        Ok(self.core.keep_playlist(member.map(|(m, c)| (m, &*c.core)), id.clone(), songs)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::keys;
    use crate::ItemKey;
    use crate::Song;

    fn song(id: &str) -> Song {
        Song { id: id.into(), ..Default::default() }
    }

    fn core() -> std::sync::Arc<Core> {
        Core::new(String::new(), "t".into(), Default::default()).unwrap()
    }

    #[test]
    fn download_layout_names_queued_bytes_and_bounds_each_component() {
        let c = core();
        let song = Song { artist: "../Band\\A".into(), album: "CON. ".into(), title: "Song? ".into(), track: 3, disc_number: 2, suffix: "flac".into(), ..song("a") };
        c.download_queue(vec![song.clone()]).unwrap();
        assert_eq!(c.download_layout(&song.key(), b"OggSxxOpusHead".to_vec()).unwrap(), ["_Band_A", "_CON", "2-03 - Song_.opus"]);
        let blank = Song { artist: "..".into(), album: ".".into(), title: "🎵".repeat(200), ..song };
        let layout = download_layout(&blank, b"fLaC").unwrap();
        assert_eq!(layout[..2], ["Unknown Artist", "Unknown Album"]);
        assert!(layout[2].len() < 200);
        assert!(download_layout(&blank, b"not music").is_none());
        assert_eq!(audio_extension(b"ID3\x04\0\0\0\0\0\0fLaC"), Some("flac"));
        assert_eq!(audio_extension(b"\xff\xfb\x90"), Some("mp3"));
        assert_eq!(audio_extension(b"\xff\xf1\x50"), Some("aac"));
        assert_eq!(audio_extension(b"\0\0\0 ftypM4A "), Some("m4a"));
    }

    #[test]
    fn retries_keep_the_original_download_location() {
        let dir = nori_testdir::TempDir::new("download-resume");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let card = dir.join("card").to_string_lossy().into_owned();
        let open = || {
            let c = Core::new(path.clone(), "profile".into(), Default::default()).unwrap();
            c.session.settings.open(&path).unwrap();
            c
        };
        let c = open();
        c.download_queue(vec![song("a"), song("b")]).unwrap();
        assert_eq!(c.download_destination(ItemKey::own("b")).unwrap(), None);
        c.session.settings.edit_by_name("downloadFolder", &card).unwrap();
        assert_eq!(c.download_destination(ItemKey::own("b")).unwrap(), None);
        assert_eq!(c.download_destination(ItemKey::own("a")).unwrap().as_ref(), Some(&card));
        c.session.settings.edit_by_name("downloadFolder", "").unwrap();
        assert!(c.session.settings.download_location_saved());
        drop(c);
        let c = open();
        c.download_queue(vec![song("a"), song("b")]).unwrap();
        assert_eq!(c.download_destination(ItemKey::own("a")).unwrap(), Some(card));
        assert_eq!(c.download_destination(ItemKey::own("b")).unwrap(), None);
    }

    #[test]
    fn download_move_survives_restart_and_a_later_choice_wins() {
        let dir = nori_testdir::TempDir::new("download-move");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let card = dir.join("card").to_string_lossy().into_owned();
        let open = || {
            let c = Core::new(path.clone(), "profile".into(), Default::default()).unwrap();
            c.session.settings.open(&path).unwrap();
            c
        };
        let c = open();
        c.download_queue(vec![song("started"), song("waiting")]).unwrap();
        assert!(!c.has_movable_downloads().unwrap());
        let started = ItemKey::own("started");
        let waiting = ItemKey::own("waiting");
        assert_eq!(c.download_destination(started.clone()).unwrap(), None);
        assert!(c.has_movable_downloads().unwrap());
        c.session.settings.select_download_folder(&card, true).unwrap().unwrap();
        assert!(c.pending_download_moves(card.clone()).unwrap().is_empty());
        drop(c);

        let c = open();
        assert_eq!(c.download_destination(started.clone()).unwrap(), None);
        assert_eq!(c.download_destination(waiting.clone()).unwrap(), Some(card.clone()));
        let ready = c.download_settle_for_move(vec![started.clone(), waiting.clone()], vec![true, true]).unwrap();
        assert_eq!(ready, [c.download_name(&started)]);
        drop(c);

        let c = open();
        assert_eq!(c.pending_download_moves(card.clone()).unwrap(), ready);
        c.session.settings.select_download_folder("", true).unwrap().unwrap();
        c.finish_download_moves(card.clone(), ready).unwrap();
        assert_eq!(c.pending_download_moves(String::new()).unwrap().len(), 2);
        c.session.settings.select_download_folder(&card, false).unwrap().unwrap();
        assert!(c.pending_download_moves(String::new()).unwrap().is_empty());
        assert!(c.pending_download_moves(card).unwrap().is_empty());
    }

    #[test]
    fn a_failed_download_move_plan_does_not_change_the_setting() {
        let dir = nori_testdir::TempDir::new("download-move-failed");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let card = dir.join("card").to_string_lossy().into_owned();
        let c = Core::new(path.clone(), "profile".into(), Default::default()).unwrap();
        c.session.settings.open(&path).unwrap();
        c.download_queue(vec![song("a")]).unwrap();
        let a = ItemKey::own("a");
        c.download_destination(a.clone()).unwrap();
        c.db.lock().execute_batch("CREATE TRIGGER reject_move BEFORE UPDATE OF move_folder ON downloads BEGIN SELECT RAISE(ABORT, 'no room'); END;").unwrap();
        assert!(c.session.settings.select_download_folder(&card, true).is_err());
        assert_eq!(c.session.settings.prefs(|p| p.download_folders.selected.clone()), None);
        assert!(c.download_settle_for_move(vec![a], vec![true]).unwrap().is_empty());
    }

    #[test]
    fn downloaded_album_contains_only_finished_tracks() {
        let c = core();
        let songs = ["one", "pending", "other"].map(|id| Song {
            id: id.into(), album_id: Some(if id == "other" { "b" } else { "a" }.into()),
            ..Default::default()
        }).to_vec();
        c.download_queue(songs).unwrap();
        c.download_settle(vec![ItemKey::own("one"), ItemKey::own("other")], vec![true, true]).unwrap();
        let album = c.downloaded_album("a".into(), None).unwrap().unwrap();
        assert_eq!(album.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["one"]);
        assert_eq!(album.album.song_count, 1);
        assert!(c.downloaded_album("missing".into(), None).unwrap().is_none());
    }

    #[test]
    fn downloads_are_listed_by_profile_across_the_shared_database() {
        let dir = nori_testdir::TempDir::new("downloads-by-profile");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let home = Core::new(path.clone(), "home".into(), Default::default()).unwrap();
        let away = Core::new(path, "away".into(), Default::default()).unwrap();
        home.download_queue(["h1", "h2", "pending"].map(song).to_vec()).unwrap();
        home.download_settle(vec![ItemKey::own("h1"), ItemKey::own("h2")], vec![true, true]).unwrap();
        away.download_queue(vec![song("a1")]).unwrap();
        away.download_settle(vec![ItemKey::own("a1")], vec![true]).unwrap();
        let mut listed = home.downloads_by_profile().unwrap();
        listed.iter_mut().for_each(|p| p.files.sort());
        assert_eq!(listed, [
            ProfileDownloads { profile: "away".into(), files: vec![download_name("a1", "away")] },
            ProfileDownloads { profile: "home".into(), files: vec![download_name("h1", "home"), download_name("h2", "home")] },
        ]);
        assert_eq!(away.downloads_by_profile().unwrap().len(), 2, "either profile sees both");
        let ids = crate::client::tests::block(home.downloads_to_clear()).unwrap();
        assert_eq!(ids.len(), 3);
        home.download_settle(ids, vec![false; 3]).unwrap();
        assert_eq!(away.downloads_by_profile().unwrap(), [listed[0].clone()], "clearing home leaves away intact");
    }

    /// Group `g` over the database at `path`, with member `nd` opened as its source over `wire`.
    fn group_of_nd(path: &str, wire: std::sync::Arc<crate::client::tests::Fake>) -> std::sync::Arc<Core> {
        use crate::settings::{SavedServer, ServerKind};
        let group = Core::new(path.into(), "g".into(), Default::default()).unwrap();
        group.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["nd".into()], ..Default::default() }).unwrap();
        let member = SavedServer { id: "nd".into(), url: "http://nd".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        group.clone().open_source(path.into(), member, wire, crate::covers::CoverNet::new()).unwrap();
        group
    }

    /// A group opened over a database where its member has a finished and a waiting download: the group
    /// knows both as the member's, plays the finished one from its download and recovers the waiting one.
    #[test]
    fn a_group_opened_again_knows_its_members_downloads() {
        let dir = nori_testdir::TempDir::new("group-downloads");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        {
            let member = Core::new(path.clone(), "nd".into(), Default::default()).unwrap();
            member.download_queue(vec![song("done"), song("waiting")]).unwrap();
            member.download_settle(vec![ItemKey::own("done")], vec![true]).unwrap();
        }
        let wire = std::sync::Arc::new(crate::client::tests::Fake::default());
        let group = group_of_nd(&path, wire.clone());
        let of_member = |id: &str| ItemKey { source: Some("nd".into()), id: id.into() };

        let counts = group.download_counts();
        assert_eq!((counts.done, counts.pending), (1, 1));
        let held = |id: &str| group.downloads.held().state(&of_member(id));
        assert_eq!((held("done"), held("waiting")), (HeldState::Done, HeldState::Pending));
        let client = Client::new(group.clone(), wire, crate::covers::CoverNet::new());
        assert!(client.resolve_now(&of_member("done")).unwrap().key.starts_with("dl:"), "played from its download");
        assert!(!client.resolve_now(&of_member("waiting")).unwrap().key.starts_with("dl:"), "streamed until it is saved");
        let recovered = group.download_recover(vec![]).unwrap();
        assert_eq!(recovered.lost, [of_member("waiting")], "asked for again");
    }

    /// A download has one name and one cache key from its member's own profile and from a group of the
    /// member, whichever of them queued it; another profile has no song of that name.
    #[test]
    fn a_download_has_one_name_from_its_profile_and_its_group() {
        let (own, of_member) = (ItemKey::own("s1"), ItemKey { source: Some("nd".into()), id: "s1".into() });
        for queued_in_group in [false, true] {
            let dir = nori_testdir::TempDir::new("download-one-name");
            let path = dir.join("nori.db").to_string_lossy().into_owned();
            let profile = || Core::new(path.clone(), "nd".into(), Default::default()).unwrap();
            let group = || group_of_nd(&path, Default::default());
            let (profile, group) = match queued_in_group {
                false => {
                    let profile = profile();
                    profile.download_queue(vec![song("s1")]).unwrap();
                    (profile, group())
                }
                true => {
                    let group = group();
                    group.download_queue(vec![Song { source: Some("nd".into()), ..song("s1") }]).unwrap();
                    (profile(), group)
                }
            };
            let what = if queued_in_group { "queued in the group" } else { "queued in the profile" };
            assert_eq!((profile.downloads.held().state(&own), group.downloads.held().state(&of_member)), (HeldState::Pending, HeldState::Pending), "{what}: both have it");
            let name = profile.download_name(&own);
            assert_eq!(name, download_name("s1", "nd"), "{what}");
            assert_eq!(group.download_name(&of_member), name, "{what}: the group's name");
            assert_eq!(group.download_key(&of_member), profile.download_key(&own), "{what}: one cache key");
            assert_eq!((profile.download_of_name(&name), group.download_of_name(&name)), (Some(own.clone()), Some(of_member.clone())), "{what}: each view's song");
            let other = Core::new(path.clone(), "other".into(), Default::default()).unwrap();
            assert_eq!(other.download_of_name(&name), None, "{what}: not another profile's");
        }
    }

    /// Downloads saved before 1.3 are found by their song's id until their names are settled. Settling
    /// takes a finished one's name from a whole file only (its owner's first), a waiting one's from any of
    /// it, keeps it in their rows, leaves a finished one with no whole file as it was, leaves another
    /// profile's rows alone, and a core that settles after another keeps the other's word.
    #[test]
    fn names_from_before_are_settled_once_and_kept() {
        let dir = nori_testdir::TempDir::new("download-names");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let open = |id: &str| Core::new(path.clone(), id.into(), Default::default()).unwrap();
        let ids = ["a", "b", "c", "d", "e", "f"];
        let finished = ["a", "b", "e", "f"];
        for id in ["nd", "other"] {
            let core = open(id);
            core.download_queue(ids.map(song).to_vec()).unwrap();
            core.download_settle(keys(&finished), vec![true; finished.len()]).unwrap();
            core.db.lock().execute("UPDATE downloads SET named=NULL WHERE server=sid()", []).unwrap();
        }
        let names = |core: &Core| ids.map(|id| core.download_name(&ItemKey::own(id)));
        let saved = |name: String, whole: bool| SavedName { name, whole };
        // Each by its owner's name and its song's, whole where it finished.
        let asked = |owner: &str, of: &[&str]| {
            let mut asked: Vec<SavedName> = of.iter().flat_map(|id| [download_name(id, owner), id.to_string()].map(|n| saved(n, finished.contains(id)))).collect();
            asked.sort();
            asked
        };

        let nd = open("nd");
        let stale = open("nd");
        assert_eq!(names(&nd), ids, "found by their song");
        assert_eq!(nd.download_names_unsettled(), asked("nd", &ids));
        // `a` whole under its song (saved alone); `b` whole under its owner's name (saved by a group); `c` in
        // part under its song; nothing of `d`; `e` whole under its song, its owner's name only in part, so not
        // asked for; nothing whole of `f`.
        nd.download_names_settled(vec![saved("a".into(), true), saved(download_name("b", "nd"), true), saved("c".into(), false), saved("e".into(), true)]).unwrap();
        let settled = ["a".to_string(), download_name("b", "nd"), "c".into(), download_name("d", "nd"), "e".into(), "f".into()];
        assert_eq!(names(&nd), settled);
        assert_eq!(nd.download_names_unsettled(), asked("nd", &["f"]), "a finished one with nothing whole is left");

        // Opened before, it found nothing saved: its word comes second, and the rows' stands.
        stale.download_names_settled(vec![]).unwrap();
        assert_eq!(names(&stale), settled, "the first settling stands");

        let again = open("nd");
        assert_eq!(names(&again), settled, "kept in the rows");
        let mut listed = again.downloads_by_profile().unwrap();
        listed.iter_mut().for_each(|p| p.files.sort());
        let by_owner = vec!["a".to_string(), download_name("b", "nd"), "e".into(), "f".into()];
        let by_song = vec!["a".to_string(), "b".into(), "e".into(), "f".into()];
        assert_eq!(listed, [ProfileDownloads { profile: "nd".into(), files: by_owner }, ProfileDownloads { profile: "other".into(), files: by_song }], "listed by the names their files have");
        assert_eq!(open("other").download_names_unsettled(), asked("other", &ids), "another profile's rows wait for it");
    }

    #[test]
    fn reports_skip_busy_database() {
        let core = core();
        core.download_queue(vec![Song { id: "busy".into(), size: 4_000_000, ..Default::default() }]).unwrap();
        let busy = core.db.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let downloads = core.downloads.clone();
        std::thread::spawn(move || {
            tx.send(downloads.with(|t| {
                t.followed(&ItemKey::own("busy"), QUEUED, 0);
                t.start_fraction(&ItemKey::own("busy"))
            }))
            .unwrap();
        });
        let fraction = rx.recv_timeout(nori_testdir::STUCK).expect("answered while the database was busy");
        drop(busy);
        assert_eq!(fraction, 0.0, "its size known from the queue");
    }

    #[test]
    fn queueing() {
        {
            let core = core();
            let q = core.download_queue(vec![song("a"), song("b"), song("a")]).unwrap();
            assert_eq!((q.fresh, q.again), (keys(&["a", "b"]), vec![]));
            core.download_done(ItemKey::own("a")).unwrap();
            let q = core.download_queue(vec![song("a"), song("b"), song("c")]).unwrap();
            assert_eq!(q.fresh, keys(&["c"]));
            assert_eq!(q.again, keys(&["b"]));
            // Listed newest first.
            let pending: Vec<String> = core.downloads(false).unwrap().into_iter().rev().map(|s| s.id).collect();
            assert_eq!(pending, ["b", "c"]);
        }

        // Library queue follows index order.
        {
            let core = core();
            let songs: Vec<crate::Song> = ["x", "y", "z"].map(song).to_vec();
            crate::db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
            core.download_queue(vec![songs[1].clone()]).unwrap();
            let q = core.download_queue_library().unwrap();
            assert_eq!((q.fresh, q.again), (keys(&["x", "z"]), keys(&["y"])));
            assert_eq!(core.downloads(false).unwrap().len(), 3);
        }
    }

    #[test]
    fn library_downloads_retry_after_a_failed_snapshot() {
        use crate::client::tests::{block, Fake};

        let core = core();
        core.session.settings.open("").unwrap();
        let client = Client::new(core.clone(), Arc::new(Fake::default()), Default::default());
        let prepare = || block(client.clone().prepare_account_downloads()).unwrap();
        let sync = || block(client.sync_library_downloads());
        let fail = || core.db.lock().execute_batch(
            "CREATE TEMP TRIGGER fail_snapshot BEFORE INSERT ON kv WHEN new.key='downloads.library'
             BEGIN SELECT RAISE(ABORT, 'snapshot failed'); END;",
        ).unwrap();
        let recover = || {
            core.db.lock().execute_batch("DROP TRIGGER fail_snapshot").unwrap();
            assert!(core.downloads(false).unwrap().is_empty());
            assert_eq!(core.download_counts().pending, 0);
        };

        crate::db::index(&mut core.db.lock(), &[], &[], &[song("first")]).unwrap();
        fail();
        assert!(prepare().queue(true).is_err());
        assert!(!core.auto_download_library());
        recover();
        assert_eq!(prepare().queue(true).unwrap().fresh, keys(&["first"]));

        core.download_remove(ItemKey::own("first")).unwrap();
        crate::db::index(&mut core.db.lock(), &[], &[], &[song("new")]).unwrap();
        fail();
        assert!(sync().is_err());
        recover();
        assert_eq!(sync().unwrap().fresh, keys(&["new"]), "the earlier removal still sticks");
        assert_eq!(sync().unwrap(), DownloadQueued::default());
    }

    #[test]
    fn restart() {
        {
            let known = |id: &str, state| DownloadKnown { id: ItemKey::own(id), state, length: 100, bytes: 50 };
            let pending = keys(&["lost", "removing", "done", "failed", "queued"]);
            let all = [known("removing", REMOVING), known("done", COMPLETED), known("failed", FAILED), known("queued", QUEUED), known("other", COMPLETED)];
            let (r, failed) = recovery(&pending, &all);
            assert_eq!(r.lost, keys(&["lost", "removing"]));
            assert_eq!(r.finished, keys(&["done"]));
            assert_eq!(failed, [(ItemKey::own("failed"), 100, 50)]);
            assert!(r.unfinished);
            assert!(!recovery(&pending[..1], &[]).0.unfinished);

            let core = core();
            core.download_queue(vec![song("a"), song("b")]).unwrap();
            let r = core.download_recover(vec![known("a", COMPLETED), known("b", FAILED)]).unwrap();
            assert_eq!(r.finished, keys(&["a"]));
            assert_eq!(r.failed, [DownloadFailed { id: ItemKey::own("b"), progress: 0.5 }]);
            assert_eq!(core.downloads(true).unwrap().len(), 1);
            assert_eq!(core.downloads.with(|t| t.phase(&ItemKey::own("b"))), Some(nori_model::DownloadPhase::Failed));
        }

        // Restart failure wakes downloads.
        {
            use std::future::Future;
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;
            struct Woke(AtomicBool);
            impl std::task::Wake for Woke {
                fn wake(self: Arc<Self>) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let core = core();
            core.download_queue(vec![song("a")]).unwrap();
            core.downloads.with(|t| t.marks_changed());
            let woke = Arc::new(Woke(AtomicBool::new(false)));
            let waker = std::task::Waker::from(woke.clone());
            let mut moved = std::pin::pin!(core.downloads.marks_moved());
            assert!(moved.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending());
            core.download_recover(vec![DownloadKnown { id: ItemKey::own("a"), state: FAILED, length: 100, bytes: 50 }]).unwrap();
            assert!(woke.0.load(Ordering::SeqCst));
        }
    }

    /// The screen lists the head of a big queue and counts the rest; Retry all still gets every failed song.
    #[test]
    fn a_big_queue_shows_its_head_and_counts_the_rest() {
        let core = core();
        let ids: Vec<String> = (0..60).map(|i| format!("s{i:02}")).collect();
        core.download_queue(ids.iter().map(|i| song(i)).collect()).unwrap();
        core.downloads.with(|t| {
            t.followed(&ItemKey::own("s00"), DOWNLOADING, 0);
            for i in &ids[1..26] {
                t.followed(&ItemKey::own(i), FAILED, 0);
            }
        });
        let s = core.download_sections().unwrap();
        assert_eq!((s.active.len(), s.queued.len(), s.queued_more, s.failed.len(), s.failed_more), (1, 20, 14, 20, 5));
        assert_eq!([s.queued[0].id.as_str(), s.queued[1].id.as_str()], ["s26", "s27"], "in queue order");
        assert_eq!(s.unfinished(), 60);
        assert_eq!(core.download_failed().unwrap().len(), 25);
    }

    /// Only a download that is many songs, big, or bigger than the room left asks first; songs already
    /// downloaded or on their way count for nothing.
    #[test]
    fn a_download_asks_first_only_when_big() {
        let core = core();
        let sized = |id: &str, mb: u64| Song { id: id.into(), size: mb << 20, ..Default::default() };
        let many: Vec<Song> = (0..201).map(|i| sized(&format!("m{i}"), 1)).collect();
        let ask = core.download_ask(many.clone(), None).expect("201 songs ask");
        assert_eq!((ask.songs, ask.bytes, ask.fits), (201, 201 << 20, true));
        assert_eq!(core.download_ask(many[..200].to_vec(), None), None, "an album or a playlist of 200 starts");
        assert!(core.download_ask(vec![sized("big", 6_000)], None).is_some(), "over 5 GB");
        let other = Song { source: Some("other".into()), ..sized("a", 50) };
        let tight = core.download_ask_for(&[sized("a", 50), sized("a", 50), other], Some(60 << 20)).expect("no room");
        assert_eq!((tight.songs, tight.bytes), (2, 100 << 20), "each source's copy counts once");
        assert!(!tight.fits);
        core.download_queue(many[..150].to_vec()).unwrap();
        assert_eq!(core.download_ask(many, None), None, "150 of them already on their way");
    }

    #[test]
    fn queue_counts_are_the_sections_sizes() {
        let core = core();
        core.download_queue(["a", "b", "c", "d", "e"].map(song).to_vec()).unwrap();
        core.downloads.with(|t| {
            t.followed(&ItemKey::own("a"), DOWNLOADING, 0);
            t.followed(&ItemKey::own("b"), FAILED, 0);
            t.followed(&ItemKey::own("e"), COMPLETED, 0);
        });
        core.download_settle(vec![ItemKey::own("e")], vec![true]).unwrap();
        let s = core.download_sections().unwrap();
        let counts = core.download_queue_counts().unwrap();
        assert_eq!(counts, DownloadQueueCounts { waiting: (s.active.len() + s.queued.len()) as u32, failed: s.failed.len() as u32 });
        assert_eq!(core.download_waiting(&keys(&["a", "b", "c", "d", "e", "x"])), [true, false, true, true, false, false], "failed, saved and unknown ones wait for nothing");
        // "a" downloading, "e" saved and processed, "c" and "d" queued.
        assert_eq!(counts, DownloadQueueCounts { waiting: 4, failed: 1 });
        assert_eq!((s.saved, s.active[0].id.as_str()), (1, "e"), "the saved song leads, with nothing left to stop");
    }

    #[test]
    fn held_state_tracks_settle_and_cancel() {
        let core = core();
        let state = |id: &str| core.downloads.held().state(&ItemKey::own(id));
        core.download_queue(vec![song("a"), song("b"), song("c"), song("d")]).unwrap();
        let v0 = core.download_counts();
        assert_eq!((v0.done, v0.pending, state("a"), state("x")), (0, 4, HeldState::Pending, HeldState::Absent));
        // "b" finishes then goes; "x" never existed.
        let ids = keys(&["a", "b", "b", "x"]);
        core.download_settle(ids, vec![true, true, false, false]).unwrap();
        let v1 = core.download_counts();
        assert_eq!((v1.done, v1.pending, state("a"), state("b")), (1, 2, HeldState::Done, HeldState::Absent));
        assert!(v1.version > v0.version);
        assert_eq!(core.downloads(true).unwrap().len(), 1);

        let mut gone = core.download_cancel_all().unwrap();
        gone.sort();
        assert_eq!(gone, keys(&["c", "d"]));
        assert_eq!((core.download_counts().pending, core.downloads(false).unwrap().len(), state("a")), (0, 0, HeldState::Done), "finished songs stay");
        let reloaded = Downloads::load(&core.db, "t").unwrap();
        assert_eq!(reloaded.held().counts().done, 1, "the table agrees");
    }

    #[test]
    fn download_record_quality_updates_download_and_song_shown() {
        let core = core();
        let original = Song {
            id: "s1".into(),
            album_id: Some("a1".into()),
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 950,
            size: 25_000_000,
            sampling_rate: 44_100,
            bit_depth: 16,
            channel_count: 2,
            ..Default::default()
        };
        core.download_queue(vec![original.clone()]).unwrap();
        core.download_settle(vec![ItemKey::own("s1")], vec![true]).unwrap();
        assert!(core.download_needs_probe(ItemKey::own("s1")), "settled download without probe needs one");
        assert_eq!(core.song_shown(original.clone(), None).suffix, "flac", "unprobed download falls back to song");

        let opus = crate::FileQuality {
            suffix: "opus".into(),
            content_type: "audio/opus".into(),
            bit_rate: 128,
            size: 3_200_000,
            sampling_rate: 48_000,
            bit_depth: 0,
            channel_count: 2,
        };
        core.download_record_quality(ItemKey::own("s1"), opus.clone()).unwrap();
        assert!(!core.download_needs_probe(ItemKey::own("s1")));
        assert_eq!(core.song_shown(original.clone(), None).file_quality(), opus, "song_shown overlays probed download quality");
        assert_eq!(core.downloads(true).unwrap()[0].file_quality(), opus, "downloads table stores probed quality");
        assert_eq!(core.downloaded_album("a1".into(), None).unwrap().unwrap().songs[0].file_quality(), opus, "downloaded album reads probed quality");

        // Playing file quality takes precedence over stored download or server metadata.
        let mp3 = crate::FileQuality { suffix: "mp3".into(), content_type: "audio/mpeg".into(), bit_rate: 192, size: 4_800_000, sampling_rate: 44_100, bit_depth: 0, channel_count: 2 };
        assert_eq!(core.song_shown(original.clone(), Some(mp3.clone())).file_quality(), mp3);

        // Persisted across reloads.
        let reloaded = Downloads::load(&core.db, "t").unwrap();
        assert!(!reloaded.held().needs_probe(&ItemKey::own("s1")));
        assert!(reloaded.held().is_probed(&ItemKey::own("s1")));

        // Removing the download reverts song_shown back to the original server metadata.
        core.download_settle(vec![ItemKey::own("s1")], vec![false]).unwrap();
        assert_eq!(core.song_shown(original.clone(), None).file_quality(), original.file_quality());
    }

    #[test]
    fn downloaded_library_groups_artists_all_songs_and_playlists() {
        let core = core();
        let track = |id: &str, artist_id: &str, artist: &str, album_id: &str, album: &str| crate::Song {
            id: id.into(),
            title: id.into(),
            artist_id: Some(artist_id.into()),
            artist: artist.into(),
            album_id: Some(album_id.into()),
            album: album.into(),
            duration: 180,
            ..Default::default()
        };
        let s1 = track("s1", "ar1", "Pink Floyd", "al1", "Animals");
        let s2 = track("s2", "ar2", "Björk", "al2", "Homogenic");
        core.cache_put("page:playlists".into(), br#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"pl1","name":"Road Mix","songCount":2}]}}}"#.to_vec()).unwrap();
        core.download_playlist("pl1".into(), vec![s2.clone(), s1.clone()]).unwrap();
        let mixed = core.mixed_playlist_create("My Mix".into(), vec![s1.clone()]).unwrap();
        core.download_settle(keys(&["s1", "s2"]), vec![true, true]).unwrap();

        let lib = core.downloaded_library().unwrap();
        assert_eq!(lib.albums.len(), 2);
        assert_eq!(lib.artists.len(), 2);
        assert_eq!(lib.all_songs.len(), 2);
        assert!(lib.songs.is_empty());
        let pl_names: Vec<&str> = lib.playlists.iter().map(|p| p.name.as_str()).collect();
        assert!(pl_names.contains(&"Road Mix") && pl_names.contains(&"My Mix"), "{pl_names:?}");

        let artist = core.downloaded_artist("ar1".into(), "Pink Floyd".into(), None).unwrap().unwrap();
        assert_eq!((artist.artist.name.as_str(), artist.albums.len(), artist.songs.len()), ("Pink Floyd", 1, 1));

        let pl = core.downloaded_playlist("pl1".into(), None, false).unwrap().unwrap();
        assert_eq!(pl.playlist.name, "Road Mix");
        assert_eq!(pl.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s1"], "keeps playlist order");

        let mpl = core.downloaded_playlist(mixed.id, None, true).unwrap().unwrap();
        assert_eq!(mpl.playlist.name, "My Mix");
        assert_eq!(mpl.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s1"]);
    }
}
