//! A local profile's sync: what the platform lists against the files kept in `local_files`. Only files
//! new or changed are read; a new file whose audio is a gone file's takes that file's row, so its song
//! keeps its id, plays and seal. When anything changed, or the index is gone, the songs, albums and
//! artists are made again from every kept file and indexed, the seals carried over; nothing changed,
//! nothing is written. The platform is asked for an album's picture only while the file it is asked of
//! is new or changed: the picture it gave is kept with that file's identity.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Read as _;

use nori_local::group::{self, Entry};
use nori_local::scan::{self, Known};
use nori_local::tags::{self, Tags};
use nori_local::{DevicePlaylist, FileKind, Files, FoundFile};
use rusqlite::{params, Connection};

use super::SyncProgress;
use crate::client::NetResult;
use crate::transport::NetError;
use crate::{db, Core, IngestStats, Result};

/// Files read between writes of what was read: a first sync of a large library fills in parts.
const BATCH: usize = 256;

/// The `kv` key of the playlists found ([`Playlists`]).
pub(super) const PLAYLISTS: &str = "local_playlists";
/// The `kv` key of what the pictures and playlists listed were, to tell when they changed.
const OTHERS: &str = "local_others";
/// The `kv` key of the pictures the platform found for albums ([`Asked`]), by the music file asked of.
const FOUND: &str = "local_found";
/// The `kv` key of the highest row a file of the profile was kept as: a song's id is its file's row, so
/// no row is given again once its file is gone.
pub(super) const ROWS: &str = "local_rows";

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
    /// Row `row`'s file is gone.
    Dropped { row: i64 },
}

/// Syncs `core`'s library with what `files` lists under `folders`, telling `progress` how far it is;
/// what the index holds after. While the files can't be read, the library stays as it is.
pub(super) async fn scan(core: &Core, files: &dyn Files, folders: &[String], mut progress: impl FnMut(Option<SyncProgress>)) -> NetResult<IngestStats> {
    let listed = files.list(folders).ok_or_else(|| NetError::LocalScan { reason: "Could not list the music folders".into() })?;
    let of_kind = |kind| listed.iter().filter(move |f| nori_local::kind_of(&f.path) == Some(kind));
    let music: Vec<FoundFile> = of_kind(FileKind::Music).cloned().collect();
    let mut others: Vec<&FoundFile> = of_kind(FileKind::Picture).chain(of_kind(FileKind::Playlist)).collect();
    others.sort_by(|a, b| a.path.cmp(&b.path));
    let kept_lists = files.playlists().map_err(|e| {
        crate::alog::info(&format!("local: the device's playlists could not be read: {e}"));
        NetError::LocalScan { reason: "Could not read the device's playlists".into() }
    })?;
    let others_now = others
        .iter()
        .map(|f| format!("{}\u{1f}{}\u{1f}{}", f.path, f.size, f.modified_ms))
        .chain(kept_lists.iter().map(|p| format!("{}\u{1f}{}\u{1f}{}", p.path, p.name, p.songs.join("\u{1f}"))))
        .collect::<Vec<_>>()
        .join("\u{1e}");
    let (known, others_then) = {
        let c = core.db.lock();
        (known(&c)?, db::kv_get(&c, OTHERS)?)
    };
    // A file kept with its tags is a song.
    let songs_kept = known.iter().any(|k| k.fingerprint.is_some());
    let mut plan = scan::plan(known, &music);
    if plan.is_empty() && others_then.as_deref() == Some(others_now.as_str()) {
        let size = core.index_size()?;
        // An index without them was dropped (a repaired database leaves it to fill again): it is made
        // again below from the files kept, none read.
        if size.songs > 0 || !songs_kept {
            return Ok(size);
        }
    }
    let of = plan.to_read() as u32;
    let mut read = 0;
    let mut skipped_files = 0;
    progress(Some(SyncProgress { read, of: Some(of), unit: super::SyncUnit::Files }));
    let mut batch = Vec::new();
    let changed = std::mem::take(&mut plan.changed);
    for (row, found) in changed {
        batch.push(match read_file(files, &found.path) {
            Some(r) => Kept::Moved { row, found, read: r },
            None => {
                skipped_files += 1;
                Kept::Left { found }
            }
        });
        read += 1;
        flush(core, &mut batch, read, of, &mut progress)?;
        turn(read).await;
    }
    let mut rematcher = scan::Rematcher::new(std::mem::take(&mut plan.gone));
    for found in std::mem::take(&mut plan.new) {
        batch.push(match read_file(files, &found.path) {
            Some(r) => match rematcher.take(r.fingerprint) {
                Some(row) => Kept::Moved { row, found, read: r },
                None => Kept::New { found, read: r },
            },
            None => {
                skipped_files += 1;
                Kept::Left { found }
            }
        });
        read += 1;
        flush(core, &mut batch, read, of, &mut progress)?;
        turn(read).await;
    }
    batch.extend(rematcher.into_remaining().map(|k| Kept::Dropped { row: k.row }));
    keep(core, std::mem::take(&mut batch))?;
    let pictures: Vec<String> = of_kind(FileKind::Picture).map(|f| f.path.clone()).collect();
    let mut playlists: Vec<DevicePlaylist> = of_kind(FileKind::Playlist)
        .filter_map(|f| {
            let Some(text) = text(files, &f.path) else {
                skipped_files += 1;
                return None;
            };
            let m = nori_local::playlist::parse(&f.path, &text);
            Some(DevicePlaylist { path: f.path.clone(), name: m.name, songs: m.paths })
        })
        .collect();
    playlists.extend(kept_lists);
    let pictures_failed = index(core, files, &pictures, &playlists)?;
    // An index missing pictures that failed is made again at the next sync, which asks for those again.
    match pictures_failed {
        0 => db::kv_put(&core.db.lock(), OTHERS, &others_now)?,
        _ => db::kv_delete(&core.db.lock(), OTHERS)?,
    }
    core.cache_stale("page:")?;
    if skipped_files > 0 {
        crate::alog::info(&format!("Local music scan skipped {skipped_files} unreadable or unsupported files"));
    }
    Ok(IngestStats { skipped_files, pictures_failed, ..core.index_size()? })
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

/// The file at `path` read; None for one that is no music nori plays, or that its reader panics on: one
/// damaged file would end every scan before the rest.
fn read_file(files: &dyn Files, path: &str) -> Option<tags::Read> {
    let source = files.open(path).ok()?;
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tags::read(source, &nori_local::extension(path)).ok()));
    read.unwrap_or_else(|_| {
        crate::alog::info("local files: a damaged file could not be read, and is left out");
        None
    })
}

/// The text of the file at `path`.
fn text(files: &dyn Files, path: &str) -> Option<String> {
    let mut bytes = Vec::new();
    files.open(path).ok()?.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The music files the last sync kept.
fn known(c: &Connection) -> rusqlite::Result<Vec<Known>> {
    let mut st = c.prepare_cached("SELECT rowid, path, size, modified, fingerprint FROM local_files WHERE server=sid()")?;
    let rows = st.query_map([], |r| Ok(Known { row: r.get(0)?, path: r.get(1)?, size: r.get::<_, i64>(2)? as u64, modified_ms: r.get(3)?, fingerprint: r.get::<_, Option<i64>>(4)?.map(|f| f as u64) }))?;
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
    for k in batch {
        match k {
            Kept::Moved { row, found, read } => {
                // A path another row still holds (two files swapped) is that row's no longer.
                tx.execute("DELETE FROM local_files WHERE server=sid() AND path=?1 AND rowid<>?2", params![found.path, row])?;
                let tags = serde_json::to_string(&read.tags).expect("tags are plain data");
                tx.prepare_cached("UPDATE local_files SET path=?2, size=?3, modified=?4, fingerprint=?5, tags=?6 WHERE rowid=?1")?
                    .execute(params![row, found.path, found.size as i64, found.modified_ms, read.fingerprint as i64, tags])?;
            }
            Kept::New { found, read } => {
                let tags = serde_json::to_string(&read.tags).expect("tags are plain data");
                last += 1;
                tx.prepare_cached("INSERT OR REPLACE INTO local_files(rowid, server, path, size, modified, fingerprint, added, tags) VALUES(?7, sid(), ?1, ?2, ?3, ?4, ?5, ?6)")?
                    .execute(params![found.path, found.size as i64, found.modified_ms, read.fingerprint as i64, now, tags, last])?;
            }
            Kept::Left { found } => {
                last += 1;
                tx.prepare_cached("INSERT INTO local_files(rowid, server, path, size, modified, fingerprint, added, tags) VALUES(?5, sid(), ?1, ?2, ?3, NULL, ?4, NULL)
                     ON CONFLICT(server, path) DO UPDATE SET size=?2, modified=?3, fingerprint=NULL, tags=NULL")?
                    .execute(params![found.path, found.size as i64, found.modified_ms, now, last])?;
            }
            Kept::Dropped { row } => {
                tx.prepare_cached("DELETE FROM local_files WHERE rowid=?1")?.execute([row])?;
            }
        }
    }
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
               UNION ALL SELECT song_id FROM track_analysis WHERE server=sid() UNION ALL SELECT song_id FROM vocal_curve WHERE server=sid()
               UNION ALL SELECT song_id FROM mix_excluded WHERE server=sid()
               UNION ALL SELECT substr(key, 13) FROM cache WHERE server=sid() AND key GLOB 'page:lyrics/*'
               UNION ALL SELECT json_extract(s.value, '$.id') FROM kv, json_each(kv.value, '$.songs') s
                 WHERE kv.key='queue' AND json_valid(kv.value) AND coalesce(json_extract(s.value, '$.source'), kv.server)=sid()
               UNION ALL SELECT json_extract(q.song, '$.id') FROM queue_songs q WHERE json_valid(q.song) AND coalesce(json_extract(q.song, '$.source'), q.server)=sid()
               UNION ALL SELECT json_extract(m.song, '$.id') FROM mixed_playlist_songs m WHERE json_valid(m.song) AND coalesce(json_extract(m.song, '$.source'), m.server)=sid()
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
    let (entries, modified, found_then) = {
        let c = core.db.lock();
        let mut st = c.prepare_cached("SELECT rowid, path, size, added, tags, modified FROM local_files WHERE server=sid() AND tags IS NOT NULL")?;
        let mut modified = HashMap::new();
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?)))?;
        let entries = rows
            .map(|r| {
                let (row, path, size, added, tags, at) = r?;
                modified.insert(path.clone(), at);
                Ok(Entry { row, path, size: size as u64, added: nori_library::smart::iso_from_ms(added), tags: serde_json::from_str::<Tags>(&tags).unwrap_or_default() })
            })
            .collect::<rusqlite::Result<Vec<Entry>>>()?;
        let found_then: HashMap<String, Asked> = db::kv_get(&c, FOUND)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        (entries, modified, found_then)
    };
    let sizes: HashMap<&str, u64> = entries.iter().map(|e| (e.path.as_str(), e.size)).collect();
    let found_now = RefCell::new(HashMap::new());
    let (failed, first_failure) = (Cell::new(0u32), RefCell::new(None));
    let mut lib = group::group(&entries, pictures, &|music| {
        let size = sizes.get(music).copied().unwrap_or_default();
        let modified_ms = modified.get(music).copied().unwrap_or_default();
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
    let mut c = core.db.lock();
    let sealed = sealed(&c)?;
    let has = |kind: db::ItemKind, id: &str| sealed.get(&(kind as i64)).is_some_and(|ids| ids.contains(id));
    lib.songs.iter_mut().for_each(|s| s.starred = has(db::ItemKind::Song, &s.id));
    lib.albums.iter_mut().for_each(|a| a.starred = has(db::ItemKind::Album, &a.id));
    lib.artists.iter_mut().for_each(|a| a.starred = has(db::ItemKind::Artist, &a.id));
    let kept: HashSet<i64> = core.index_page(&mut c, &lib.artists, &lib.albums, &lib.songs)?.into_iter().collect();
    db::prune(&mut c, &kept)?;
    // A seal goes with its item: a file's row number, a song's id, is given again once the file is gone.
    c.execute("DELETE FROM local_sealed WHERE server=sid() AND NOT EXISTS (SELECT 1 FROM items i WHERE i.server=local_sealed.server AND i.kind=local_sealed.kind AND i.id=local_sealed.id)", [])?;
    let by_path: HashMap<&str, &str> = lib.songs.iter().filter_map(|s| Some((s.path.as_deref()?, s.id.as_str()))).collect();
    let lists: Vec<Playlist> = playlists
        .iter()
        .map(|p| Playlist { path: p.path.clone(), name: p.name.clone(), songs: p.songs.iter().filter_map(|s| by_path.get(s.as_str()).map(|id| id.to_string())).collect() })
        .filter(|p| !p.songs.is_empty())
        .collect();
    db::kv_put(&c, PLAYLISTS, &serde_json::to_string(&lists).expect("playlists are plain data"))?;
    db::kv_put(&c, FOUND, &serde_json::to_string(&found_now.into_inner()).expect("pictures found are plain data"))?;
    Ok(failed.get())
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
