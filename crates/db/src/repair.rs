//! A database file found damaged as the app opens it is set aside, never deleted, and built again from
//! what of it still reads ([`crate::salvage`]). The tables that refill themselves are left to refill.
//! Where no file can be written, what reads is kept in memory for the run. What happened waits in
//! `app_kv` as a [`Repair`] until the client has said it.
//!
//! Damage is looked for where it costs little: the schema and the tables read as the app opens. A read
//! that meets damage later marks the file (`<file>-check`), and the next open checks all of it: the settings'
//! at once ([`ready`]) or, as an app starts with its main thread waiting ([`first`]), the first profile's core
//! beside them ([`sound`]). A profile's core that meets it as it opens has it repaired then ([`now`]). Either way a file is
//! repaired only while no connection holds it.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};

use nori_model::alog;
use parking_lot::Mutex;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::salvage::{self, Salvage};

/// The user's data a repair may not have read back whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum UserData {
    /// The settings, the server profiles and their passwords among them.
    Settings,
    SoundProfiles,
    /// Favorites kept on this device, a local profile's seals among them.
    Favorites,
    /// nori's own and smart playlists.
    Playlists,
    Searches,
    /// Plays and their counts.
    History,
    /// Songs left out of mixes.
    MixExclusions,
    /// Changes and scrobbles not yet sent.
    Unsent,
    /// Which songs are downloaded.
    Downloads,
    /// The saved queue.
    Queue,
}

impl UserData {
    const ALL: [UserData; 10] = [Self::Settings, Self::SoundProfiles, Self::Favorites, Self::Playlists, Self::Searches, Self::History, Self::MixExclusions, Self::Unsent, Self::Downloads, Self::Queue];

    /// The tables it is kept in.
    fn tables(self) -> &'static [&'static str] {
        match self {
            Self::Settings => &["settings", "app_kv"],
            Self::SoundProfiles => &["profiles"],
            // A local profile's seals, in the index (`items`) in a file from before `local_sealed`; they
            // name its songs by their rows in `local_files`, and are only its seals with those rows.
            Self::Favorites => &["favorites_here", "local_sealed", "items", "local_files"],
            Self::Playlists => &["smart_playlists", "mixed_playlists", "mixed_playlist_songs", "imported_playlists"],
            Self::Searches => &["searches"],
            Self::History => &["plays", "song_stats", "playlist_played", "autofill_picks"],
            Self::MixExclusions => &["mix_excluded"],
            Self::Unsent => &["pending", "scrobbles_waiting"],
            Self::Downloads => &["downloads", "kept_playlists", "kept_songs", "kept_brought"],
            Self::Queue => &["kv", "queue_songs", "queue_place"],
        }
    }
}

/// What the app database's repair did, for the client to say once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Repair {
    /// What could not all be read back.
    pub lost: Vec<UserData>,
    /// False: nothing could be written, so what was read is kept in memory and goes when the app does.
    pub saved: bool,
}

/// The `app_kv` key a [`Repair`] waits under until said.
pub const REPAIR_KEY: &str = "repair";

/// A repair may have recovered the notice but lost the old settings table. Check the
/// notice's own format before reading it on startup.
pub fn upgrade_notice(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    let old = tx.query_row("SELECT value FROM app_kv WHERE key=?1 AND typeof(value)='text'", [REPAIR_KEY], |row| {
        Ok(serde_json::from_slice::<Repair>(row.get_ref(0)?.as_bytes()?).ok())
    }).optional()?.flatten();
    if let Some(repair) = old {
        tx.execute("UPDATE app_kv SET value=?2 WHERE key=?1", rusqlite::params![REPAIR_KEY, crate::pack(&repair)?])?;
    }
    Ok(())
}

/// The repair that has yet to be acknowledged.
pub fn notice(c: &Connection) -> rusqlite::Result<Option<Repair>> {
    c.prepare_cached("SELECT value FROM app_kv WHERE key=?1")?.query_row([REPAIR_KEY], |row| crate::unpack(row, 0)).optional()
}

/// The `app_kv` key, in a repair's new file until it takes the damaged file's place, of the name the
/// damaged file and its log are set aside under: one name, however many starts the moves take.
const ASIDE_KEY: &str = "repair.aside";

/// Tables a sync, a scan or playing fills again: the library index and its search, cached reads, song
/// analysis, the server's play history, the songs in the stream cache and the AutoEQ list.
const REFILLS: [&str; 11] = ["items", "copy_matches", "copy_rows", "cache", "track_analysis", "vocal_curve", "song_loudness", "server_plays", "autoeq", "autoeq_missing", "stream_cached"];

/// The tables read as the app opens: damage in them would stop it opening.
const READ_AT_OPEN: [&str; 8] = ["settings", "app_kv", "profiles", "favorites_here", "kv", "queue_songs", "queue_place", "downloads"];

/// Whether `table`, among the `named` tables of its file, is read back. The index is, in a file from
/// before `local_sealed` (1.2.1), for the local profiles' seals it alone keeps there ([`write`]).
fn salvaged(table: &str, named: &[String]) -> bool {
    let legacy_seals = table == "items" && !named.iter().any(|n| n == "local_sealed");
    legacy_seals || !REFILLS.contains(&table) && table != "fts" && !table.starts_with("fts_") && !table.starts_with("sqlite_")
}

/// Where a database's files are kept: the file system natively, the browser's private storage on the web.
pub trait Files: Send + Sync {
    /// Reads file `name` from byte `at` into `buf`, short at its end; 0 for no such file.
    fn read_at(&self, name: &str, at: u64, buf: &mut [u8]) -> io::Result<usize>;
    fn rename(&self, from: &str, to: &str) -> io::Result<()>;
    /// Removes file `name`, if there is one.
    fn remove(&self, name: &str) -> io::Result<()>;
    fn exists(&self, name: &str) -> bool;
    /// The files beside `name`, itself among them.
    fn beside(&self, name: &str) -> io::Result<Vec<String>>;
    /// Whether the user can reach these files, to remove the damaged copies set aside. Where not, only
    /// the newest is kept: each would hold its room for good.
    fn reachable(&self) -> bool;
    /// Lets go of the files it holds open and what it read of them. Closing a file a connection has open
    /// would drop that connection's locks.
    fn release(&self);
}

/// The file system.
#[derive(Default)]
pub struct Disk {
    open: Mutex<HashMap<String, std::fs::File>>,
}

impl Files for Disk {
    fn read_at(&self, name: &str, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut open = self.open.lock();
        let file = match open.entry(name.to_string()) {
            std::collections::hash_map::Entry::Occupied(f) => f.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match std::fs::File::open(name) {
                Ok(f) => v.insert(f),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
                Err(e) => return Err(e),
            },
        };
        file.seek(SeekFrom::Start(at))?;
        let mut read = 0;
        while read < buf.len() {
            match file.read(&mut buf[read..])? {
                0 => break,
                n => read += n,
            }
        }
        Ok(read)
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        // Some systems rename no file that is open.
        self.open.lock().clear();
        std::fs::rename(from, to)
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        self.open.lock().remove(name);
        match std::fs::remove_file(name) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn exists(&self, name: &str) -> bool {
        std::path::Path::new(name).exists()
    }

    fn beside(&self, name: &str) -> io::Result<Vec<String>> {
        let dir = std::path::Path::new(name).parent().unwrap_or(std::path::Path::new(""));
        let listed = std::fs::read_dir(if dir.as_os_str().is_empty() { std::path::Path::new(".") } else { dir })?;
        listed.map(|e| Ok(dir.join(e?.file_name()).to_string_lossy().into_owned())).collect()
    }

    fn reachable(&self) -> bool {
        true
    }

    fn release(&self) {
        self.open.lock().clear();
    }
}

/// The app database, ready: its connection, with the app-wide tables, and where it is (`path`, or the
/// in-memory database holding it for the run).
pub struct Ready {
    pub connection: Connection,
    pub path: String,
}

/// Opens the app database at `path` (empty: in memory), repairing it first if it is damaged. While a
/// connection holds it, it opens as that connection has it, and is repaired once none does. While another
/// process repairs it, it fails for the moment (busy, the repair under way), after a short wait.
pub fn ready(path: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    opened(path, files, marked(path, files))
}

/// [`ready`] that checks only what is read as the app opens, whatever the mark says: every page of a big
/// library takes seconds, and [`sound`] checks them elsewhere.
pub fn first(path: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    opened(path, files, false)
}

/// Whether a read of an earlier run met damage in the database at `path`, which was not all checked since.
pub fn marked(path: &str, files: &dyn Files) -> bool {
    !path.is_empty() && files.exists(&format!("{path}-check"))
}

/// Checks every page of the marked database at `path` beside the connections that have it open; true when it is
/// sound, its mark gone then. Not for the main thread.
pub fn sound(path: &str, files: &dyn Files) -> bool {
    let check = || -> rusqlite::Result<Vec<String>> {
        let c = crate::opened(path)?;
        c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        let said = c.prepare("PRAGMA quick_check")?.query_map([], |r| r.get(0))?.collect();
        said
    };
    match check() {
        Ok(said) if said == ["ok"] => {
            let _ = files.remove(&format!("{path}-check"));
            true
        }
        Ok(said) => {
            alog::info(&format!("db: quick_check: {}", said.join("; ")));
            false
        }
        // It could not be read for another reason: looked at again at the next start.
        Err(e) if !damaged(&e) => {
            alog::info(&format!("db: could not check: {e}"));
            true
        }
        Err(_) => false,
    }
}

fn opened(path: &str, files: &dyn Files, whole: bool) -> rusqlite::Result<Ready> {
    if path.is_empty() {
        return Ok(Ready { connection: crate::open_app("")?, path: String::new() });
    }
    if let Some(ready) = unheld(path, files, whole)? {
        return Ok(ready);
    }
    if whole {
        alog::info("db: marked damaged, and held open: repaired at the next start");
    }
    match crate::open_app(path) {
        Ok(connection) => Ok(Ready { connection, path: path.into() }),
        // Another process is repairing it: there in a moment, and no copy of it is the settings meanwhile.
        Err(e) if held::repairing(&e) => Err(e),
        Err(e) => {
            alog::info(&format!("db: cannot open: {e}"));
            unsaved(path, files)
        }
    }
}

/// Repairs the database at `path`, met damaged after it opened, while no connection holds it. None
/// while one holds it.
pub fn now(path: &str, files: &dyn Files) -> rusqlite::Result<Option<Ready>> {
    let repaired = unheld(path, files, true)?;
    if repaired.is_none() {
        alog::info("db: damaged, and held open: repaired at the next start");
    }
    Ok(repaired)
}

/// Opens the database at `path` once checked (`whole`: every page), repaired if it is damaged, while no
/// connection holds it, in this process or another (1.3.0's terminal, which held no folder lock): a file
/// moved from under a connection would keep that connection's writes, and the last connection to close
/// deletes the log by its name, by then the new file's. None while one holds it.
fn unheld(path: &str, files: &dyn Files, whole: bool) -> rusqlite::Result<Option<Ready>> {
    {
        let _moving = held::moving();
        if held::open(path) {
            return Ok(None);
        }
        let Some(_claim) = held::claim(path) else { return Ok(None) };
        let ready = settle(path, files, whole)?;
        if ready.path != path {
            // In memory: no file to hand over.
            return Ok(Some(ready));
        }
        // Closed before the claim ends: no connection of this process is open on the file while
        // another process could take it.
        drop(ready);
    }
    // Opened again under the lease, shared.
    match crate::open_app(path) {
        Ok(connection) => Ok(Some(Ready { connection, path: path.into() })),
        // Another process took the file between the two locks: there in a moment, as it is.
        Err(e) if held::repairing(&e) => Err(e),
        Err(e) => {
            alog::info(&format!("db: checked, but can't be opened again: {e}"));
            Ok(None)
        }
    }
}

/// Opens the database at `path` once checked (`whole`: every page), repaired if it is damaged. A repair
/// the app died in, its new file written whole, is finished first.
fn settle(path: &str, files: &dyn Files, whole: bool) -> rusqlite::Result<Ready> {
    let fresh = format!("{path}-repair");
    let ready = if written_whole(&fresh, files) {
        alog::info("db: finishing a repair the app died in");
        match replace(path, &fresh, files) {
            Ok(()) => replaced(path, files),
            Err(e) => {
                alog::info(&format!("db: a repair's file can't take its place, read into memory: {e}"));
                in_memory(path, &salvage::read(files, &fresh, salvaged))
            }
        }
    } else {
        match check(path, files, whole) {
            Ok(connection) => {
                if whole {
                    let _ = files.remove(&format!("{path}-check"));
                }
                watch::file(path);
                Ok(Ready { connection, path: path.into() })
            }
            Err(Found::Damaged) => rebuild(path, &fresh, files),
            Err(Found::Unusable(e)) => {
                alog::info(&format!("db: cannot open: {e}"));
                unsaved(path, files)
            }
        }
    };
    files.release();
    ready
}

/// What [`check`] found wrong.
enum Found {
    Damaged,
    /// It can't be opened or written for another reason (no space, no permission).
    Unusable(rusqlite::Error),
}

impl From<rusqlite::Error> for Found {
    fn from(e: rusqlite::Error) -> Self {
        if damaged(&e) {
            Found::Damaged
        } else {
            Found::Unusable(e)
        }
    }
}

/// Whether `e` says a database file is damaged.
pub fn damaged(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

/// Opens the database at `path` once its schema, and the tables read at open (or, `whole`, every page),
/// check sound.
fn check(path: &str, files: &dyn Files, whole: bool) -> Result<Connection, Found> {
    let truncated = salvage::truncated(files, path);
    // SQLite deletes the log beside a file without a header (an empty one) as it reads it: the log may
    // hold the only copy of the newest rows, so such a file is never opened.
    let headless = files.exists(&format!("{path}-wal")) && !salvage::headed(files, path);
    files.release();
    if truncated || headless {
        alog::info(if truncated { "db: the file is cut short" } else { "db: a log without its file" });
        return Err(Found::Damaged);
    }
    let c = crate::opened(path)?;
    // Damage found closes the connection, and the last one to close would fold the log into the
    // damaged file and delete it: the log goes aside with its file instead, as it is.
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    let c = crate::set_up(c)?;
    let tables: Vec<String> = c.prepare("SELECT name FROM sqlite_master WHERE type='table'")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let checks: Vec<String> = match whole {
        true => vec!["PRAGMA quick_check".into()],
        false => READ_AT_OPEN.iter().filter(|t| tables.iter().any(|n| n == *t)).map(|t| format!("PRAGMA quick_check({t})")).collect(),
    };
    for sql in checks {
        let said: Vec<String> = c.prepare(&sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        if said != ["ok"] {
            alog::info(&format!("db: {sql}: {}", said.join("; ")));
            return Err(Found::Damaged);
        }
    }
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    crate::app_tables(&c)?;
    Ok(c)
}

/// Builds the damaged database at `path` again, as `fresh`, from what of it reads, and puts it in its
/// place; in memory if no file can be written.
fn rebuild(path: &str, fresh: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    let salvage = salvage::read(files, path, salvaged);
    let written = (|| -> io::Result<Repair> {
        for leftover in [fresh.to_string(), format!("{fresh}-journal")] {
            files.remove(&leftover)?;
        }
        let aside = format!("{path}.damaged-{}", crate::now_ms());
        let repair = write(&Connection::open(fresh).map_err(io::Error::other)?, &salvage, Some(&aside)).map_err(io::Error::other)?;
        replace(path, fresh, files)?;
        Ok(repair)
    })();
    match written {
        Ok(repair) => {
            alog::info(&format!("db: repaired; lost {:?}", repair.lost));
            replaced(path, files)
        }
        Err(e) => {
            alog::info(&format!("db: repaired into memory, the file can't be written: {e}"));
            in_memory(path, &salvage)
        }
    }
}

/// Whether `fresh` is a repair's new file written whole: what the repair did is written with its last
/// row. One is left where the app died before it took the damaged file's place.
fn written_whole(fresh: &str, files: &dyn Files) -> bool {
    files.exists(fresh) && Connection::open(fresh).and_then(|c| c.query_row("SELECT 1 FROM app_kv WHERE key=?1", [REPAIR_KEY], |_| Ok(()))).is_ok()
}

/// Sets the damaged database at `path` aside, under the name `fresh` keeps, and puts `fresh` in its
/// place. Stopped after any step, doing them again finishes it.
fn replace(path: &str, fresh: &str, files: &dyn Files) -> io::Result<()> {
    let kept: Option<String> = Connection::open(fresh).and_then(|c| c.query_row("SELECT value FROM app_kv WHERE key=?1", [ASIDE_KEY], |r| r.get(0)).optional()).map_err(io::Error::other)?;
    // A file a build before the name was kept wrote.
    let aside = kept.unwrap_or_else(|| format!("{path}.damaged-{}", crate::now_ms()));
    // Its log first: a log left beside the new file would be laid over it.
    for end in ["-wal", "-shm", ""] {
        if files.exists(&format!("{path}{end}")) {
            files.rename(&format!("{path}{end}"), &format!("{aside}{end}"))?;
        }
    }
    // Nothing is left to set aside: the name goes before the file is the app's, which then starts with
    // no log of its own.
    Connection::open(fresh).and_then(|c| c.execute("DELETE FROM app_kv WHERE key=?1", [ASIDE_KEY])).map_err(io::Error::other)?;
    files.rename(fresh, path)?;
    if !files.reachable() {
        forget_older(path, files);
    }
    Ok(())
}

/// The database at `path`, a repair's new file now.
fn replaced(path: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    // Marked as the damaged file was checked.
    let _ = files.remove(&format!("{path}-check"));
    watch::file(path);
    Ok(Ready { connection: crate::open_app(path)?, path: path.into() })
}

/// Removes the damaged copies of `path` set aside before the newest.
fn forget_older(path: &str, files: &dyn Files) {
    let copy = format!("{path}.damaged-");
    let names = match files.beside(path) {
        Ok(names) => names,
        Err(e) => return alog::info(&format!("db: older damaged copies stay, unlisted: {e}")),
    };
    let made = |name: &str| name.strip_prefix(&copy)?.split('-').next()?.parse::<i64>().ok();
    let newest = names.iter().filter_map(|n| made(n)).max();
    for name in names.iter().filter(|n| made(n).is_some_and(|ms| Some(ms) < newest)) {
        if let Err(e) = files.remove(name) {
            alog::info(&format!("db: an older damaged copy stays: {e}"));
        }
    }
}

/// Holds what of the database at `path` reads in memory for this run, where it can't be opened or
/// written; nothing is lost from a file that isn't there.
pub fn unsaved(path: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    let salvage = if files.exists(path) { salvage::read(files, path, salvaged) } else { Salvage::default() };
    files.release();
    in_memory(path, &salvage)
}

fn in_memory(path: &str, salvage: &Salvage) -> rusqlite::Result<Ready> {
    // Named, so every connection of the process opens the same one while one is open.
    let uri = format!("file:/{}?vfs=memdb", path.trim_start_matches('/').bytes().map(|b| if b.is_ascii_alphanumeric() || b"/._-".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>());
    let connection = crate::connect(&uri)?;
    // Held by an earlier open of this run.
    let held: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master)", [], |r| r.get(0))?;
    if !held {
        write(&connection, salvage, None)?;
    }
    crate::app_tables(&connection)?;
    Ok(Ready { connection, path: uri })
}

/// Writes the tables `salvage` read into the empty database `c`, in their own schema (the app's
/// migrations bring it up to date as it opens), with the [`Repair`] to say; for a file, the name the
/// damaged file goes `aside` under (None: in memory, nothing saved).
fn write(c: &Connection, salvage: &Salvage, aside: Option<&str>) -> rusqlite::Result<Repair> {
    let tx = c.unchecked_transaction()?;
    // The tables not made again, or without some row read of them.
    let mut short = Vec::new();
    for t in &salvage.tables {
        if let Err(e) = tx.execute_batch(&t.sql) {
            alog::info(&format!("db: {} could not be made again: {e}", t.name));
            short.push(t.name.as_str());
            continue;
        }
        let left_out = put_rows(&tx, t)?;
        if left_out > 0 {
            alog::info(&format!("db: {left_out} rows of {} could not be written back", t.name));
            short.push(t.name.as_str());
        }
    }
    // File matches refer to rowids in the discarded index.
    if tx.column_exists(None, c"kv", c"key")? {
        tx.execute("DELETE FROM kv WHERE key IN (?1, ?2)", [crate::items::COPY_VIEW, crate::SONG_REVISION])?;
    }
    // The index of a file from before `local_sealed` (1.2.1) keeps a local profile's seals: they are
    // kept apart as the app keeps them now, and the index goes, to be filled again.
    let legacy_index = crate::has_table(&tx, "items")?;
    if legacy_index {
        tx.execute_batch(crate::SCHEMA)?;
        crate::keep_local_seals(&tx)?;
        tx.execute_batch("DROP TABLE items")?;
    }
    for (_, sql) in salvage.indexes.iter().filter(|(table, _)| !(legacy_index && table == "items")) {
        if let Err(e) = tx.execute_batch(sql) {
            alog::info(&format!("db: an index could not be made again: {e}"));
        }
    }
    let damaged = |name: &str| match salvage.tables.iter().find(|t| t.name == name) {
        Some(t) => t.tree.damaged || short.contains(&name),
        None => salvage.schema_damaged,
    };
    if damaged("queue_songs") && tx.table_exists(None, c"kv")? {
        incomplete_queues(&tx)?;
    }
    let lost = UserData::ALL.into_iter().filter(|d| d.tables().iter().any(|name| damaged(name))).collect();
    let repair = Repair { lost, saved: aside.is_some() };
    tx.execute_batch(crate::APP_SCHEMA)?;
    if let Some(aside) = aside {
        tx.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [ASIDE_KEY, aside])?;
    }
    tx.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", rusqlite::params![REPAIR_KEY, crate::pack(&repair)?])?;
    tx.commit()?;
    Ok(repair)
}

/// Keep the recovered rows, but don't offer to resume a queue across a missing page.
/// The other profiles in the same table can still have every song they named.
fn incomplete_queues(c: &Connection) -> rusqlite::Result<()> {
    #[derive(Deserialize)]
    struct List {
        rows: Vec<(u32, u32)>,
    }
    let mut count = c.table_exists(None, c"queue_songs")?
        .then(|| c.prepare("SELECT count(*) FROM queue_songs WHERE server=?1 AND id>=?2 AND id<?3")).transpose()?;
    let mut broken = Vec::new();
    let mut lists = c.prepare("SELECT server, value FROM kv WHERE key='queue'")?;
    let mut rows = lists.query([])?;
    while let Some(r) = rows.next()? {
        let Ok(server) = r.get_ref(0)?.as_str() else { continue };
        let list = match r.get_ref(1)? {
            rusqlite::types::ValueRef::Text(data) => serde_json::from_slice::<List>(data).ok(),
            rusqlite::types::ValueRef::Blob(data) => nori_pack::from_slice(data).ok(),
            _ => None,
        };
        let Some(list) = list else { continue };
        for (first, n) in list.rows {
            let end = i64::from(first) + i64::from(n);
            let kept = match &mut count {
                Some(st) => st.query_row(rusqlite::params![server, first, end], |r| r.get::<_, u32>(0))?,
                None => 0,
            };
            if kept != n {
                broken.push(server.to_owned());
                break;
            }
        }
    }
    for server in broken {
        c.execute("UPDATE OR REPLACE kv SET key='queue.incomplete' WHERE server=?1 AND key='queue'", [server])?;
    }
    Ok(())
}

/// Inserts table `t`'s rows into its new table, each record's values into their columns; how many
/// records it left out, no rows of this table.
fn put_rows(c: &Connection, t: &salvage::Table) -> rusqlite::Result<usize> {
    let quoted = |n: &str| format!("\"{}\"", n.replace('"', "\"\""));
    // name, type, position in the primary key (0: none)
    let columns: Vec<(String, String, i64)> = c.prepare(&format!("PRAGMA table_info({})", quoted(&t.name)))?.query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(5)?)))?.collect::<rusqlite::Result<_>>()?;
    // A table WITHOUT ROWID keeps its key's columns first, in the key's order.
    let mut order: Vec<usize> = (0..columns.len()).collect();
    if t.tree.keyed {
        order.sort_by_key(|&i| match columns[i].2 {
            0 => (1, i as i64),
            k => (0, k),
        });
    }
    let keys = columns.iter().filter(|c| c.2 > 0).count();
    let alias = (!t.tree.keyed && keys == 1).then(|| columns.iter().position(|c| c.2 > 0 && c.1.eq_ignore_ascii_case("INTEGER"))).flatten();
    let mut left_out = 0;
    for row in &t.tree.rows {
        // A record of no value, or of more than the table has columns, is no row of it.
        if row.values.is_empty() || row.values.len() > columns.len() {
            left_out += 1;
            continue;
        }
        let mut placed: Vec<(usize, rusqlite::types::Value)> = row.values.iter().enumerate().map(|(i, v)| (order[i], v.clone())).collect();
        if let (Some(a), Some(rowid)) = (alias, row.rowid) {
            placed.retain(|p| p.0 != a);
            placed.push((a, rowid.into()));
        }
        let names: Vec<String> = placed.iter().map(|p| quoted(&columns[p.0].0)).collect();
        let sql = format!("INSERT OR IGNORE INTO {}({}) VALUES({})", quoted(&t.name), names.join(", "), vec!["?"; names.len()].join(", "));
        // A row the table refuses (a NULL where it allows none, a key it has) is ignored, or fails a
        // check: either way it is left out.
        if !matches!(c.prepare_cached(&sql)?.execute(rusqlite::params_from_iter(placed.iter().map(|p| &p.1))), Ok(1)) {
            left_out += 1;
        }
    }
    Ok(left_out)
}

/// The connections open on each database file, so a repair moves no file one holds. Process-wide:
/// connections open all over the app, with no handle in common. Across processes, each one holding a
/// file holds a shared lock on its lease (`<file>-lease`) and a repair takes it exclusively. No lock
/// here is waited for: the process's own is held for moments, and the leases are only tried.
pub(crate) mod held {
    use std::cell::RefCell;
    use std::fs::{File, TryLockError};
    use std::path::{Path, PathBuf};

    use nori_model::alog;
    use nori_model::locked::Locked;
    use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
    use rusqlite::functions::FunctionFlags;
    use rusqlite::Connection;

    /// A file and its connections open in this process, and its lease while it has one.
    struct Held {
        key: PathBuf,
        count: usize,
        /// Held for its lock, shared, until the last connection closes.
        _lease: Option<Locked>,
    }

    pub(crate) struct Open {
        files: Vec<Held>,
        /// The file this process repairs, its lease taken exclusively: its connections meanwhile take
        /// no lease of their own.
        claimed: Option<PathBuf>,
    }

    /// Reentrant: a repair holds it while it opens its own.
    static OPEN: ReentrantMutex<RefCell<Open>> = ReentrantMutex::new(RefCell::new(Open { files: Vec::new(), claimed: None }));

    /// The one name of the database at `path`, whether the file is there, set aside or a link: its folder
    /// as the file system resolves it, and its own name. Its lease is beside it, `<name>-lease`.
    fn key(path: &str) -> PathBuf {
        let p = Path::new(path);
        let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        match (std::fs::canonicalize(dir), p.file_name()) {
            (Ok(dir), Some(name)) => dir.join(name),
            _ => path.into(),
        }
    }

    /// The lease file of the database named `key`; None for an in-memory database's name, in a browser
    /// (one tab holds its files at a time), or where it can't be made or read: a folder that takes no
    /// file, where a repair can't write its own either.
    fn lease_file(key: &Path) -> Option<File> {
        if cfg!(target_arch = "wasm32") || key.to_string_lossy().starts_with("file:") {
            return None;
        }
        let mut name = key.as_os_str().to_owned();
        name.push("-lease");
        // Its locks need it open, not written: one this user can't write (left by another user) still
        // locks, read only.
        let made = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&name);
        match made.or_else(|_| File::open(&name)) {
            Ok(f) => Some(f),
            Err(e) => {
                alog::info(&format!("db: no lease, other processes aren't kept out: {e}"));
                None
            }
        }
    }

    /// How long an open waits for another process's repair before it says one is under way ([`repairing`]):
    /// a repair is mostly done by then, and a client starting waits no longer than a start may.
    const REPAIR_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

    /// What an open says while another process repairs the file: a moment's failure, not damage.
    const REPAIRING: &str = nori_model::REPAIRING;

    /// Whether `e` says another process was repairing the file: it will be there in a moment, as it is.
    pub(crate) fn repairing(e: &rusqlite::Error) -> bool {
        matches!(e, rusqlite::Error::SqliteFailure(_, Some(said)) if said == REPAIRING)
    }

    /// `lease`, shared once another process's repair lets go of it, if that is within [`REPAIR_WAIT`].
    /// Waited for on a thread of its own, so the wait has an end; a lock it gets later goes with it.
    fn shared_soon(lease: File) -> Option<File> {
        let (got, shared) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if lease.lock_shared().is_ok() {
                let _ = got.send(lease);
            }
        });
        shared.recv_timeout(REPAIR_WAIT).ok()
    }

    /// Opens the database at `path`, counted while it is open; no other thread opens one while
    /// [`moving`] is held. The process's first connection to it shares the lease; while another process
    /// repairs the file it waits [`REPAIR_WAIT`] at most, then fails, [`repairing`].
    pub(crate) fn open_counted(path: &str) -> rusqlite::Result<Connection> {
        let open = OPEN.lock();
        let key = key(path);
        let known = open.borrow().files.iter().any(|h| h.key == key);
        if !known {
            let claimed = open.borrow().claimed.as_ref() == Some(&key);
            let lease = if claimed { None } else { lease_file(&key) };
            let lease = match lease.as_ref().map(File::try_lock_shared) {
                None | Some(Ok(())) => lease.map(Locked),
                Some(Err(TryLockError::WouldBlock)) => match lease.and_then(shared_soon) {
                    Some(lease) => Some(Locked(lease)),
                    None => {
                        alog::info("db: another process repairs it: not opened, for now");
                        return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), Some(REPAIRING.into())));
                    }
                },
                Some(Err(TryLockError::Error(e))) => {
                    alog::info(&format!("db: the lease can't be shared, opened without it: {e}"));
                    None
                }
            };
            open.borrow_mut().files.push(Held { key: key.clone(), count: 0, _lease: lease });
        }
        let c = Connection::open(path);
        let mut o = open.borrow_mut();
        let at = o.files.iter().position(|h| h.key == key).expect("pushed above");
        match c {
            Ok(_) => o.files[at].count += 1,
            Err(_) if o.files[at].count == 0 => drop(o.files.swap_remove(at)),
            Err(_) => {}
        }
        drop(o);
        let c = c?;
        let counted = Counted(key);
        // SQLite drops a connection's functions as it closes, and the count with them.
        c.create_scalar_function("nori_counted", 0, FunctionFlags::SQLITE_UTF8, move |_| Ok(counted.0.as_os_str().len() as i64))?;
        Ok(c)
    }

    struct Counted(PathBuf);

    impl Drop for Counted {
        fn drop(&mut self) {
            let open = OPEN.lock();
            let mut open = open.borrow_mut();
            if let Some(at) = open.files.iter().position(|h| h.key == self.0) {
                open.files[at].count -= 1;
                if open.files[at].count == 0 {
                    // Its lease goes with it.
                    open.files.swap_remove(at);
                }
            }
        }
    }

    /// Whether a connection of this process holds the file at `path`.
    pub(crate) fn open(path: &str) -> bool {
        let key = key(path);
        OPEN.lock().borrow().files.iter().any(|h| h.key == key)
    }

    /// Held while a file moves: other threads open none meanwhile.
    pub(crate) fn moving() -> ReentrantMutexGuard<'static, RefCell<Open>> {
        OPEN.lock()
    }

    /// The file at `path` taken for a repair while it lasts, its lease held exclusively until it is
    /// dropped; None while another process holds it.
    pub(crate) struct Claim {
        _lease: Option<Locked>,
    }

    /// Claims the file at `path`, which no connection of this process holds, for a repair. Where the
    /// lease can't be made or locked, no other process can be known of: it is repaired, since running on
    /// a damaged file is sure harm and a second nori process on such a file system rare, and the log
    /// says so.
    pub(crate) fn claim(path: &str) -> Option<Claim> {
        let key = key(path);
        let lease = lease_file(&key);
        let lease = match lease.as_ref().map(File::try_lock) {
            // A browser's tab holds its files alone.
            None if cfg!(target_arch = "wasm32") => None,
            None => {
                alog::info("db: repaired without knowing whether another process holds it");
                None
            }
            Some(Ok(())) => lease.map(Locked),
            Some(Err(TryLockError::WouldBlock)) => {
                alog::info("db: another process holds it: checked and repaired at a later start");
                return None;
            }
            Some(Err(TryLockError::Error(e))) => {
                alog::info(&format!("db: repaired without knowing whether another process holds it: {e}"));
                None
            }
        };
        OPEN.lock().borrow_mut().claimed = Some(key);
        Some(Claim { _lease: lease })
    }

    impl Drop for Claim {
        /// Its lease goes with it, after the process's mark.
        fn drop(&mut self) {
            OPEN.lock().borrow_mut().claimed = None;
        }
    }
}

/// SQLite's error log, which reports damage wherever a read meets it, marks the app's database files
/// for a whole check at the next open.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod watch {
    use std::sync::Once;

    use parking_lot::Mutex;

    /// The files opened, which the log marks: SQLite's log is the process's and names no file, and
    /// it reaches no handle.
    static FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// Starts the log; SQLite takes it only before its first use in the process.
    pub(crate) fn start() {
        static START: Once = Once::new();
        START.call_once(|| {
            // SAFETY: the callback calls no SQLite function, and runs on any thread (it takes a lock).
            if let Err(e) = unsafe { rusqlite::trace::config_log(Some(heard)) } {
                nori_model::alog::info(&format!("db: damage found later won't be marked: {e}"));
            }
        });
    }

    pub(crate) fn file(path: &str) {
        let mut files = FILES.lock();
        if !files.iter().any(|f| f == path) {
            files.push(path.into());
        }
    }

    fn heard(code: std::ffi::c_int, _: &str) {
        if matches!(code & 0xff, rusqlite::ffi::SQLITE_CORRUPT | rusqlite::ffi::SQLITE_NOTADB) {
            for f in FILES.lock().iter() {
                let _ = std::fs::File::create(format!("{f}-check"));
            }
        }
    }
}

/// A browser's SQLite starts before the app can reach it: damage is found as the database opens only.
#[cfg(target_arch = "wasm32")]
pub(crate) mod watch {
    pub(crate) fn start() {}
    pub(crate) fn file(_: &str) {}
}
