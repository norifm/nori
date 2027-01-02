//! A local profile's sync: what the platform lists against the files kept in `local_files`. Only files
//! new or changed are read; a new file whose audio is a gone file's takes that file's row, so its song
//! keeps its id, plays and seal. When anything changed, or the index is gone, the songs, albums and
//! artists are made again from every kept file and indexed, the seals carried over; nothing changed,
//! nothing is written. The platform is asked for an album's picture only while the file it is asked of
//! is new or changed: the picture it gave is kept with that file's identity.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nori_local::group::{self, Entry};
use nori_local::scan::{self, Known};
use nori_local::tags::{self, Tags};
use nori_local::{DevicePlaylist, FileKind, Files, FoundFile, MediaSource};
use rusqlite::{params, Connection, OptionalExtension};

use super::{playlists, SyncProgress};
use crate::client::NetResult;
use crate::transport::NetError;
use crate::{db, Core, IngestStats, Result};
use crate::order::Arrange;

/// Files read between writes of what was read: a first sync of a large library fills in parts.
const BATCH: usize = 256;

/// Items indexed at a time, the database free for others between.
const INDEXED: usize = 1000;

/// The `kv` key of the playlists found ([`Playlists`]).
pub(super) const PLAYLISTS: &str = "local_playlists";
/// The `kv` key of what the pictures and playlists listed were, to tell when they changed.
const OTHERS: &str = "local_others";
/// The `kv` key of the playlist files that could not be read as the index was last made.
const LISTS_UNREAD: &str = "local_lists_unread";
/// The `kv` key of the pictures the platform found for albums ([`Asked`]), by the music file asked of.
const FOUND: &str = "local_found";
/// The `kv` key of the highest row a file of the profile was kept as: a song's id is its file's row, so
/// no row is given again once its file is gone.
pub(super) const ROWS: &str = "local_rows";
/// The `kv` key saying the ids made of paths leave the device's folder out ([`Files::root`]).
const ROOTED: &str = "local_rooted";

/// How long a file that is gone is known again when it comes back.
const GONE_MS: i64 = 365 * 24 * 60 * 60 * 1000;

/// The platform's answer for an album's picture, asked of a music file as it was then.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Asked {
    size: u64,
    modified_ms: i64,
    picture: Option<String>,
}

/// A playlist file found, with its songs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Playlist {
    pub(super) path: String,
    /// What it is known by; None as versions before 1.4 kept it, whose id is its whole path's.
    #[serde(default)]
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) songs: Vec<String>,
}

/// What a file read changes of its row.
enum Kept {
    /// Row `row` is the file at `found` now (a changed file, or a moved one known again).
    Moved { row: i64, found: FoundFile, read: tags::Read },
    /// A song new to the library.
    New { found: FoundFile, read: tags::Read },
    /// A file that holds no music nori plays, kept so it is not read again until it changes.
    Left { found: FoundFile },
    /// Row `row`'s file is listed again as it was.
    Back { row: i64 },
    /// Row `row`'s file is gone: deleted, or on a drive that is not there. A song is kept to be known
    /// again ([`GONE_MS`]), out of the library meanwhile.
    Gone { row: i64 },
}

/// Syncs `core`'s library with what `files` lists under `folders`, telling `progress` how far it is;
/// what the index holds after. While the files can't be read, the library stays as it is.
pub(super) async fn scan(core: &Core, files: &dyn Files, folders: &[String], mut progress: impl FnMut(Option<SyncProgress>)) -> NetResult<IngestStats> {
    let listed = files.list(folders).ok_or_else(|| NetError::LocalScan { reason: "Could not list the music folders".into() })?;
    let of_kind = |kind| listed.iter().filter(move |f| nori_local::kind_of(&f.path) == Some(kind));
    let music: Vec<FoundFile> = of_kind(FileKind::Music).cloned().collect();
    let mut others: Vec<&FoundFile> = of_kind(FileKind::Picture).collect();
    let disc_pictures = others.iter().any(|f| Path::new(&f.path).parent().is_some_and(group::is_disc_folder));
    let picture_count = others.len();
    others.extend(of_kind(FileKind::Playlist));
    others.arrange_by(|a, b| a.path.cmp(&b.path));
    let kept_lists = files.playlists().map_err(|e| {
        crate::alog::info(&format!("local: the device's playlists could not be read: {e}"));
        NetError::LocalScan { reason: "Could not read the device's playlists".into() }
    })?;
    let mut others_now = others
        .iter()
        .map(|f| format!("{}\u{1f}{}\u{1f}{}", f.path, f.size, f.modified_ms))
        .chain(kept_lists.iter().map(|p| format!("{}\u{1f}{}\u{1f}{}", p.path, p.name, p.songs.join("\u{1f}"))))
        // Older indexes ignored disc pictures. Regroup those libraries once from saved tags.
        .chain(disc_pictures.then(|| "disc covers".to_string()))
        // Older scans skipped file URIs or dropped paths on disconnected drives.
        .chain((others.len() > picture_count || !kept_lists.is_empty()).then(|| "playlist paths".to_string()))
        .collect::<Vec<_>>()
        .join("\u{1e}");
    let (known, others_then, lists_unread) = {
        let mut c = core.db.lock();
        let known = if files.root().is_empty() { known(&c)? } else { follow_folder(&mut c, files)? };
        let lists_unread: Vec<String> = db::kv_cached(&c, LISTS_UNREAD)?.unwrap_or_default();
        (known, db::kv_get(&c, OTHERS)?, lists_unread)
    };
    // Only a matching listing without this marker needs the one-time credit check.
    let old_grouping = others_then.as_deref() == Some(others_now.as_str());
    others_now.push_str("\u{1e}artist case");
    // An index without the songs kept was dropped (a repaired database leaves it to fill again): it is made
    // again below from the files kept, none read.
    let whole = |size: &IngestStats, songs_kept: bool| size.songs > 0 || !songs_kept;
    // A file kept with its tags is a song.
    let songs_kept = known.iter().any(|k| k.fingerprint.is_some() && !k.gone);
    let mut plan = scan::plan(known, &music);
    let lists_back = lists_unread.iter().any(|l| text(files, l).is_some());
    if plan.is_empty() && !lists_back && (old_grouping || others_then.as_deref() == Some(others_now.as_str())) {
        let size = core.index_size()?;
        if whole(&size, songs_kept) && (!old_grouping || keep_album_credits(&core.db.lock(), &others_now)?) {
            return Ok(size);
        }
    }
    let of = plan.to_read() as u32;
    let mut read = 0;
    let mut skipped_files = 0;
    progress(Some(SyncProgress { read, of: Some(of), unit: super::SyncUnit::Files }));
    let mut batch: Vec<Kept> = std::mem::take(&mut plan.back).into_iter().map(|row| Kept::Back { row }).collect();
    // A file whose drive failed as it was read stays as it was kept: the next scan reads it.
    let mut unread = 0;
    let changed = std::mem::take(&mut plan.changed);
    for (row, found) in changed {
        match read_file(files, &found.path) {
            FileRead::Music(r) => batch.push(Kept::Moved { row, found, read: *r }),
            FileRead::NoMusic => {
                skipped_files += 1;
                batch.push(Kept::Left { found });
            }
            FileRead::Failed => unread += 1,
        }
        read += 1;
        flush(core, &mut batch, read, of, &mut progress)?;
        turn(read).await;
    }
    let mut rematcher = scan::Rematcher::new(std::mem::take(&mut plan.gone));
    for found in std::mem::take(&mut plan.new) {
        match read_file(files, &found.path) {
            FileRead::Music(r) => batch.push(match rematcher.take(r.fingerprint) {
                Some(row) => Kept::Moved { row, found, read: *r },
                None => Kept::New { found, read: *r },
            }),
            FileRead::NoMusic => {
                skipped_files += 1;
                batch.push(Kept::Left { found });
            }
            FileRead::Failed => unread += 1,
        }
        read += 1;
        flush(core, &mut batch, read, of, &mut progress)?;
        turn(read).await;
    }
    batch.extend(rematcher.into_remaining().filter(|k| !k.gone).map(|k| Kept::Gone { row: k.row }));
    keep(core, std::mem::take(&mut batch))?;
    skipped_files += unread;
    if unread > 0 {
        crate::alog::info(&format!("local: {unread} files could not be read, and are read again at the next scan"));
        // Every one that changed: the library is as it was.
        let size = core.index_size()?;
        if db::kv_get(&core.db.lock(), OTHERS)?.as_deref() == Some(others_now.as_str()) && whole(&size, songs_kept) && !lists_back {
            return Ok(IngestStats { skipped_files, ..size });
        }
    }
    let pictures: Vec<String> = of_kind(FileKind::Picture).map(|f| f.path.clone()).collect();
    let mut lists_unread = Vec::new();
    let mut playlists: Vec<DevicePlaylist> = of_kind(FileKind::Playlist)
        .filter_map(|f| {
            let Some(text) = text(files, &f.path) else {
                skipped_files += 1;
                lists_unread.push(f.path.clone());
                return None;
            };
            let m = nori_local::playlist::parse(&f.path, &text);
            Some(DevicePlaylist { path: f.path.clone(), name: m.name, songs: m.paths })
        })
        .collect();
    playlists.extend(kept_lists);
    // It is written in parts: one stopped between two is made again at the next sync.
    db::kv_delete(&core.db.lock(), OTHERS)?;
    let pictures_failed = index(core, files, &pictures, &playlists)?;
    // So is one missing pictures that failed, which asks for those again. A playlist that could not be read
    // is tried by itself: one never readable would have the whole library made again each time.
    {
        let c = core.db.lock();
        db::kv_store(&c, LISTS_UNREAD, &lists_unread)?;
        if pictures_failed == 0 {
            db::kv_put(&c, OTHERS, &others_now)?;
        }
    }
    core.cache_stale("page:")?;
    if skipped_files > 0 {
        crate::alog::info(&format!("Local music scan skipped {skipped_files} unreadable or unsupported files"));
    }
    Ok(IngestStats { skipped_files, pictures_failed, ..core.index_size()? })
}

/// Older scans counted case variants as different artists. Check their inferred compilations
/// once, keeping only one album's spellings. Mark the listing current if no credits need fixing.
fn keep_album_credits(c: &Connection, listing: &str) -> rusqlite::Result<bool> {
    let mut st = c.prepare(
        "SELECT s.album_id, f.tags FROM items s JOIN local_files f ON f.server=s.server AND f.path=s.path
         WHERE s.server=sid() AND s.kind=2 AND f.tags IS NOT NULL AND s.album_id IN
           (SELECT id FROM items WHERE server=sid() AND kind=1 AND artist_id IS NULL AND is_compilation=1)
         ORDER BY s.album_id",
    )?;
    let mut rows = st.query([])?;
    let mut album = String::new();
    let mut spellings: HashMap<String, String> = HashMap::new();
    let mut decoded = db::Undecodable::new("local file tags");
    while let Some(row) = rows.next()? {
        let id = row.get_ref(0)?.as_str()?;
        if id != album {
            id.clone_into(&mut album);
            spellings.clear();
        }
        let Some(tags) = decoded.kept(db::unpack::<Tags>(row, 1))? else { continue };
        for artist in tags.artists {
            let first = spellings.entry(artist.to_lowercase()).or_insert_with(|| artist.clone());
            if *first != artist {
                return Ok(false);
            }
        }
    }
    db::kv_put(c, OTHERS, listing)?;
    Ok(true)
}

/// Writes `batch` once it holds a batch's files, and says how far the sync is.
fn flush(core: &Core, batch: &mut Vec<Kept>, read: u32, of: u32, progress: &mut impl FnMut(Option<SyncProgress>)) -> Result<()> {
    if batch.len() >= BATCH {
        keep(core, std::mem::take(batch))?;
    }
    progress(Some(SyncProgress { read, of: Some(of), unit: super::SyncUnit::Files }));
    Ok(())
}

/// Lets a browser's worker, whose one thread also plays and answers the page, do its other work every
/// few files read; natively a sync has a thread of its own.
async fn turn(read: u32) {
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    if read.is_multiple_of(16) {
        use nori_tasks::Tasks;
        nori_tasks::Local.sleep(nori_time::Duration::ZERO).await;
    }
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    let _ = read;
}

/// What reading a file came to.
enum FileRead {
    Music(Box<tags::Read>),
    /// No music nori plays, or a file its reader panics on: one damaged file would end every scan before
    /// the rest.
    NoMusic,
    /// The file could not be opened or read to its end: a drive that went, a permission. What it holds is
    /// not known.
    Failed,
}

/// A file that notes when reading it failed, which its readers take for the end of it.
struct Noted {
    source: Box<dyn MediaSource>,
    failed: Arc<AtomicBool>,
}

impl Noted {
    fn note<T>(&self, done: io::Result<T>) -> io::Result<T> {
        if let Err(e) = &done {
            // Asked for a place outside it, as a damaged file has its reader do: no failure of the drive.
            if !matches!(e.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof | io::ErrorKind::Interrupted) {
                self.failed.store(true, Ordering::Relaxed);
            }
        }
        done
    }
}

impl io::Read for Noted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.source.read(buf);
        self.note(read)
    }
}

impl io::Seek for Noted {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let at = self.source.seek(to);
        self.note(at)
    }
}

impl MediaSource for Noted {
    fn is_seekable(&self) -> bool {
        self.source.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.source.byte_len()
    }
}

/// The file at `path` read.
fn read_file(files: &dyn Files, path: &str) -> FileRead {
    let Ok(source) = files.open(path) else { return FileRead::Failed };
    let failed = Arc::new(AtomicBool::new(false));
    let source = Box::new(Noted { source, failed: failed.clone() });
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tags::read(source, &nori_local::extension(path)).ok()));
    if failed.load(Ordering::Relaxed) {
        return FileRead::Failed;
    }
    match read {
        Ok(Some(read)) => FileRead::Music(Box::new(read)),
        Ok(None) => FileRead::NoMusic,
        Err(_) => {
            crate::alog::info("local files: a damaged file could not be read, and is left out");
            FileRead::NoMusic
        }
    }
}

/// The text of the file at `path`.
fn text(files: &dyn Files, path: &str) -> Option<String> {
    let mut bytes = Vec::new();
    files.open(path).ok()?.read_to_end(&mut bytes).ok()?;
    Some(nori_library::m3u::playlist_text(bytes))
}

/// Follows the device's folder where it moved ([`Files::moved`]): its files are kept at their paths of
/// now, none to be read again. Once, what was named by a whole path takes its id of now
/// ([`Files::root`]): the seals of albums known by their folder, and the playlists changed in nori.
fn follow_folder(c: &mut Connection, files: &dyn Files) -> Result<Vec<Known>> {
    let tx = c.transaction()?;
    if db::kv_get(&tx, ROOTED)?.is_none() {
        let sealed = sealed(&tx)?.remove(&(db::ItemKind::Album as i64)).unwrap_or_default();
        if !sealed.is_empty() {
            for e in entries(&tx)?.0 {
                let then = group::album_of(&e, "");
                if sealed.contains(&then) {
                    let path = files.moved(&e.path).unwrap_or_else(|| e.path.clone());
                    let now = group::album_of(&Entry { path, ..e }, files.root());
                    tx.execute("INSERT OR IGNORE INTO local_sealed(server, kind, id) VALUES(sid(), ?1, ?2)", params![db::ItemKind::Album, now])?;
                }
            }
        }
        let lists: Vec<Playlist> = db::kv_cached(&tx, PLAYLISTS)?.unwrap_or_default();
        for list in lists {
            let path = files.moved(&list.path).unwrap_or_else(|| list.path.clone());
            playlists::renamed(&tx, &nori_local::playlist::id(&list.path), &nori_local::playlist::id(rooted(files, &path)))?;
        }
        db::kv_put(&tx, ROOTED, "1")?;
        db::kv_delete(&tx, OTHERS)?;
    }
    let kept = known(&tx)?;
    let mut moved = kept.iter().filter_map(|k| Some((k.row, files.moved(&k.path)?))).peekable();
    if moved.peek().is_none() {
        tx.commit()?;
        return Ok(kept);
    }
    {
        let mut st = tx.prepare("UPDATE OR REPLACE local_files SET path=?2 WHERE rowid=?1")?;
        for (row, path) in moved {
            st.execute(params![row, path])?;
        }
        db::kv_delete(&tx, OTHERS)?;
    }
    tx.commit()?;
    // A replacement may have removed a conflicting row. Reload only after a move.
    drop(kept);
    Ok(known(c)?)
}

/// `path` as an id is made of it: within the device's folder.
fn rooted<'a>(files: &dyn Files, path: &'a str) -> &'a str {
    let root = files.root();
    if root.is_empty() { path } else { path.strip_prefix(root).unwrap_or(path) }
}

/// The music files the last sync kept.
fn known(c: &Connection) -> rusqlite::Result<Vec<Known>> {
    let mut st = c.prepare_cached("SELECT rowid, path, size, modified, fingerprint, gone IS NOT NULL FROM local_files WHERE server=sid()")?;
    let rows = st.query_map([], |r| Ok(Known { row: r.get(0)?, path: r.get(1)?, size: r.get::<_, i64>(2)? as u64, modified_ms: r.get(3)?, fingerprint: r.get::<_, Option<i64>>(4)?.map(|f| f as u64), gone: r.get(5)? }))?;
    rows.collect()
}

/// Writes what reading files changed of their rows.
fn keep(core: &Core, batch: Vec<Kept>) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let now = db::now_ms();
    let mut c = core.db.lock();
    let tx = c.transaction()?;
    let mut last = last_row(&tx)?;
    let mut tags = Vec::new();
    for k in batch {
        if let Kept::Moved { read, .. } | Kept::New { read, .. } = &k {
            tags.clear();
            nori_pack::write_named(&mut tags, &read.tags).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        }
        match k {
            Kept::Moved { row, found, read } => {
                // A path another row still holds (two files swapped) is that row's no longer.
                tx.execute("DELETE FROM local_files WHERE server=sid() AND path=?1 AND rowid<>?2", params![found.path, row])?;
                tx.prepare_cached("UPDATE local_files SET path=?2, size=?3, modified=?4, fingerprint=?5, tags=?6, gone=NULL WHERE rowid=?1")?
                    .execute(params![row, found.path, found.size as i64, found.modified_ms, read.fingerprint as i64, tags])?;
            }
            Kept::New { found, read } => {
                last += 1;
                tx.prepare_cached("INSERT OR REPLACE INTO local_files(rowid, server, path, size, modified, fingerprint, added, tags) VALUES(?7, sid(), ?1, ?2, ?3, ?4, ?5, ?6)")?
                    .execute(params![found.path, found.size as i64, found.modified_ms, read.fingerprint as i64, now, tags, last])?;
            }
            Kept::Left { found } => {
                last += 1;
                tx.prepare_cached("INSERT INTO local_files(rowid, server, path, size, modified, fingerprint, added, tags) VALUES(?5, sid(), ?1, ?2, ?3, NULL, ?4, NULL)
                     ON CONFLICT(server, path) DO UPDATE SET size=?2, modified=?3, fingerprint=NULL, tags=NULL, gone=NULL")?
                    .execute(params![found.path, found.size as i64, found.modified_ms, now, last])?;
            }
            Kept::Back { row } => {
                tx.prepare_cached("UPDATE local_files SET gone=NULL WHERE rowid=?1")?.execute([row])?;
            }
            Kept::Gone { row } => {
                // One that was no music has nothing to be known again by.
                if tx.prepare_cached("DELETE FROM local_files WHERE rowid=?1 AND tags IS NULL")?.execute([row])? == 0 {
                    tx.prepare_cached("UPDATE local_files SET gone=?2 WHERE rowid=?1")?.execute(params![row, now])?;
                }
            }
        }
    }
    tx.execute("DELETE FROM local_files WHERE server=sid() AND gone<?1", [now - GONE_MS])?;
    db::kv_put(&tx, ROWS, &last.to_string())?;
    // The index is behind the files until it is made again: a sync stopped before then makes it.
    tx.execute("DELETE FROM kv WHERE server=sid() AND key=?1", [OTHERS])?;
    tx.commit()?;
    Ok(())
}

/// The highest row a file of the profile was kept as ([`ROWS`]), and at least the table's highest. A
/// database from before the note (1.2.1) gave the rows SQLite gives, the highest again once its file was
/// gone: its highest is the highest song the profile's plays, counts, analyses, mix exclusions, cached
/// lyrics, saved queues and playlists name.
fn last_row(c: &Connection) -> rusqlite::Result<i64> {
    let noted: Option<i64> = db::kv_get(c, ROWS)?.and_then(|n| n.parse().ok());
    let named = match noted {
        Some(n) => n,
        None => c.query_row(
            "SELECT coalesce(max(CAST(substr(id, 7) AS INTEGER)), 0) FROM (
               SELECT song_id id FROM plays WHERE server=sid() UNION ALL SELECT song_id FROM song_stats WHERE server=sid()
               UNION ALL SELECT song_id FROM track_analysis WHERE server=sid() UNION ALL SELECT song_id FROM vocal_curve WHERE server=sid() UNION ALL SELECT song_id FROM song_loudness WHERE server=sid()
               UNION ALL SELECT song_id FROM mix_excluded WHERE server=sid()
               UNION ALL SELECT substr(key, 13) FROM cache WHERE server=sid() AND key GLOB 'page:lyrics/*'
               UNION ALL SELECT song_id FROM queue_songs WHERE coalesce(source, server)=sid()
               UNION ALL SELECT song_id FROM mixed_playlist_songs WHERE coalesce(source, server)=sid()
             ) WHERE id GLOB 'local-[0-9]*'",
            [],
            |r| r.get(0),
        )?,
    };
    let kept: i64 = c.query_row("SELECT coalesce(max(rowid), 0) FROM local_files", [], |r| r.get(0))?;
    Ok(named.max(kept))
}

/// Makes the songs, albums and artists of every kept file, covers among `pictures` or else found by
/// `files`, and indexes them in place of what the index held; the `playlists` listing them are kept too.
/// Returns how many albums' pictures the platform failed to find: those are indexed without one.
fn index(core: &Core, files: &dyn Files, pictures: &[String], playlists: &[DevicePlaylist]) -> Result<u32> {
    let (entries, files_at, found_then) = {
        let c = core.db.lock();
        let (entries, files_at) = entries(&c)?;
        let found_then: HashMap<String, Asked> = db::kv_cached(&c, FOUND)?.unwrap_or_default();
        (entries, files_at, found_then)
    };
    let as_kept: HashMap<&str, (u64, i64)> = entries.iter().zip(files_at).map(|(e, at)| (e.path.as_str(), (e.size, at))).collect();
    let found_now = RefCell::new(HashMap::new());
    let (failed, first_failure) = (Cell::new(0u32), RefCell::new(None));
    let mut lib = group::group(&entries, pictures, files.root(), &|music| {
        let (size, modified_ms) = as_kept.get(music).copied().unwrap_or_default();
        let asked = match found_then.get(music) {
            Some(a) if a.size == size && a.modified_ms == modified_ms => a.clone(),
            _ => match files.album_art(music) {
                Ok(picture) => Asked { size, modified_ms, picture },
                Err(e) => {
                    failed.set(failed.get() + 1);
                    first_failure.borrow_mut().get_or_insert_with(|| e.to_string());
                    return None;
                }
            },
        };
        let picture = asked.picture.clone();
        found_now.borrow_mut().insert(music.to_string(), asked);
        picture
    });
    if let Some(e) = first_failure.into_inner() {
        crate::alog::info(&format!("local: {} album pictures could not be kept, the first: {e}", failed.get()));
    }
    drop((as_kept, found_then));
    let lists = scanned_playlists(core, files, playlists, &entries)?;
    // Every file's tags: the songs made of them are held from here on.
    drop(entries);
    let sealed = sealed(&core.db.lock())?;
    let has = |kind: db::ItemKind, id: &str| sealed.get(&(kind as i64)).is_some_and(|ids| ids.contains(id));
    lib.songs.iter_mut().for_each(|s| s.starred = has(db::ItemKind::Song, &s.id));
    lib.albums.iter_mut().for_each(|a| a.starred = has(db::ItemKind::Album, &a.id));
    lib.artists.iter_mut().for_each(|a| a.starred = has(db::ItemKind::Artist, &a.id));
    // A part at a time, as a server's library is: pages read meanwhile, and other connections write.
    let mut kept: HashSet<i64> = HashSet::with_capacity(lib.artists.len() + lib.albums.len() + lib.songs.len());
    for artists in lib.artists.chunks(INDEXED) {
        kept.extend(core.index_page(&mut core.db.lock(), artists, &[], &[])?);
    }
    for albums in lib.albums.chunks(INDEXED) {
        kept.extend(core.index_page(&mut core.db.lock(), &[], albums, &[])?);
    }
    for songs in lib.songs.chunks(INDEXED) {
        kept.extend(core.index_page(&mut core.db.lock(), &[], &[], songs)?);
    }
    drop(lib);
    let mut c = core.db.lock();
    core.index_write(&mut c, |c| db::prune(c, &kept))?;
    // What was sealed or let go while the parts were written.
    c.execute("UPDATE items SET starred=1-starred WHERE server=sid() AND starred<>EXISTS(SELECT 1 FROM local_sealed s WHERE s.server=items.server AND s.kind=items.kind AND s.id=items.id)", [])?;
    // A seal goes with its item for good only once no file it may be of can come back.
    let gone: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM local_files WHERE server=sid() AND gone IS NOT NULL)", [], |r| r.get(0))?;
    if !gone {
        c.execute("DELETE FROM local_sealed WHERE server=sid() AND NOT EXISTS (SELECT 1 FROM items i WHERE i.server=local_sealed.server AND i.kind=local_sealed.kind AND i.id=local_sealed.id)", [])?;
    }
    db::kv_store(&c, PLAYLISTS, &lists)?;
    db::kv_store(&c, FOUND, &found_now.into_inner())?;
    Ok(failed.get())
}

/// Show a playlist only if at least one song is available. The first edit saves a copy,
/// so keep the IDs of songs hidden until their drive comes back.
fn scanned_playlists(core: &Core, files: &dyn Files, playlists: &[DevicePlaylist], entries: &[Entry]) -> Result<Vec<Playlist>> {
    if playlists.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_path: HashMap<&str, i64> = entries.iter().map(|e| (e.path.as_str(), e.row)).collect();
    let listed: Vec<_> = playlists.iter().filter(|p| p.songs.iter().any(|s| by_path.contains_key(s.as_str()))).collect();
    let missing: HashSet<_> = listed.iter().flat_map(|p| &p.songs).map(String::as_str).filter(|s| !by_path.contains_key(s)).collect();
    if !missing.is_empty() {
        let c = core.db.lock();
        let mut st = c.prepare_cached("SELECT rowid FROM local_files WHERE server=sid() AND path=?1 AND gone IS NOT NULL AND fingerprint IS NOT NULL")?;
        for path in missing {
            if let Some(row) = st.query_row([path], |r| r.get(0)).optional()? {
                by_path.insert(path, row);
            }
        }
    }
    Ok(listed.into_iter().map(|p| Playlist {
        path: p.path.clone(),
        id: Some(nori_local::playlist::id(rooted(files, &p.path))),
        name: p.name.clone(),
        songs: p.songs.iter().filter_map(|s| by_path.get(s.as_str()).copied().map(group::song_id)).collect(),
    }).collect())
}

/// The music files in the library and their modification times in the same order.
fn entries(c: &Connection) -> rusqlite::Result<(Vec<Entry>, Vec<i64>)> {
    let mut st = c.prepare_cached("SELECT rowid, path, size, added, tags, modified FROM local_files WHERE server=sid() AND tags IS NOT NULL AND gone IS NULL")?;
    let mut modified = Vec::new();
    let mut decoded = db::Undecodable::new("local file tags");
    let rows = st.query_map([], |r| {
        modified.push(r.get(5)?);
        let tags = decoded.kept(db::unpack::<Tags>(r, 4))?.unwrap_or_default();
        Ok(Entry { row: r.get(0)?, path: r.get(1)?, size: r.get::<_, i64>(2)? as u64, added: nori_library::smart::iso_from_ms(r.get(3)?), tags })
    })?;
    Ok((rows.collect::<rusqlite::Result<_>>()?, modified))
}

/// The items sealed now, grouped by kind.
fn sealed(c: &Connection) -> rusqlite::Result<HashMap<i64, HashSet<String>>> {
    let mut st = c.prepare_cached("SELECT kind, id FROM local_sealed WHERE server=sid()")?;
    let mut out: HashMap<i64, HashSet<String>> = HashMap::new();
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (kind, id) = row?;
        out.entry(kind).or_default().insert(id);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrading_local_files_keeps_edits_deletions_and_unreadable_rows() {
        let dir = nori_testdir::TempDir::new("local-upgrade");
        let path = dir.join("profile.db");
        let open = || db::open(path.to_str().unwrap(), "l").unwrap();
        open().execute_batch(r#"
            PRAGMA user_version=0;
            INSERT INTO kv(server,key,value) VALUES
              ('l','local_playlists','[{"path":"a","id":"a","name":"A","songs":[]},{"path":"b","id":"b","name":"B","songs":[]},{"path":"c","id":"c","name":"C","songs":[]}]'),
              ('l','local_list/a','{"name":"Edited","songs":["local-1","local-1"]}'),
              ('l','local_list/b','null'),
              ('l','local_list/c','{bad'),
              ('l','local_lists_unread','["d"]'),
              ('l','local_found','{"one":{"size":1,"modified_ms":2,"picture":"art"}}');
            INSERT INTO local_files(server,path,size,modified,added,tags) VALUES
              ('l','one',1,2,3,'{"title":"One","artists":["A","B"]}'),
              ('l','two',1,2,3,'{bad');
        "#).unwrap();
        let c = open();
        let lists = playlists::all(&c).unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].1.name, "Edited");
        assert_eq!(playlists::get(&c, "a").unwrap().unwrap().songs, ["local-1", "local-1"]);
        assert!(playlists::get(&c, "b").unwrap().is_none());
        assert!(playlists::get(&c, "c").is_err());
        assert_eq!(db::kv_get(&c, "local_list/c").unwrap().as_deref(), Some("{bad"));
        assert_eq!(db::kv_read::<Vec<String>>(&c, LISTS_UNREAD).unwrap().unwrap(), ["d"]);
        assert_eq!(db::kv_read::<HashMap<String, Asked>>(&c, FOUND).unwrap().unwrap()["one"].picture.as_deref(), Some("art"));
        let (files, _) = entries(&c).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files.iter().find(|f| f.path == "one").unwrap().tags.artists, ["A", "B"]);
        assert_eq!(c.query_row("SELECT tags FROM local_files WHERE path='two'", [], |r| r.get::<_, String>(0)).unwrap(), "{bad");
    }
}
