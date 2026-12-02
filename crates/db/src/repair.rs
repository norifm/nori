//! A database file found damaged as the app opens it is set aside, never deleted, and built again from
//! what of it still reads ([`crate::salvage`]). The tables that refill themselves are left to refill.
//! Where no file can be written, what reads is kept in memory for the run. What happened waits in
//! `app_kv` as a [`Repair`] until the client has said it.
//!
//! Damage is looked for where it costs little: the schema and the tables read as the app opens. A read
//! that meets damage later marks the file (`<file>-check`), and the next open checks all of it. A
//! profile's core that meets it as it opens has it repaired then ([`now`]). Either way a file is
//! repaired only while no connection holds it.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};

use nori_model::alog;
use parking_lot::Mutex;
use rusqlite::{Connection, ErrorCode};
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
            Self::Favorites => &["favorites_here", "local_sealed"],
            Self::Playlists => &["smart_playlists", "mixed_playlists", "mixed_playlist_songs"],
            Self::Searches => &["searches"],
            Self::History => &["plays", "song_stats", "autofill_picks"],
            Self::MixExclusions => &["mix_excluded"],
            Self::Unsent => &["pending", "scrobbles_waiting"],
            Self::Downloads => &["downloads", "kept_playlists", "kept_songs", "kept_brought"],
            Self::Queue => &["kv"],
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

/// Tables a sync, a scan or playing fills again: the library index and its search, cached reads, song
/// analysis, the server's play history and the AutoEQ list.
const REFILLS: [&str; 7] = ["items", "cache", "track_analysis", "vocal_curve", "server_plays", "autoeq", "autoeq_missing"];

/// The tables read as the app opens: damage in them would stop it opening.
const READ_AT_OPEN: [&str; 6] = ["settings", "app_kv", "profiles", "favorites_here", "kv", "downloads"];

fn salvaged(table: &str) -> bool {
    !REFILLS.contains(&table) && table != "fts" && !table.starts_with("fts_") && !table.starts_with("sqlite_")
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
/// connection holds it, it opens as that connection has it, and is repaired once none does.
pub fn ready(path: &str, files: &dyn Files) -> rusqlite::Result<Ready> {
    if path.is_empty() {
        return Ok(Ready { connection: crate::open_app("")?, path: String::new() });
    }
    let marked = files.exists(&format!("{path}-check"));
    if let Some(ready) = unheld(path, files, marked)? {
        return Ok(ready);
    }
    if marked {
        alog::info("db: marked damaged, and held open: repaired at the next start");
    }
    match crate::open_app(path) {
        Ok(connection) => Ok(Ready { connection, path: path.into() }),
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
/// connection holds it: a file moved from under a connection would keep that connection's writes, and
/// the last connection to close deletes the log by its name, by then the new file's. None while one
/// holds it.
fn unheld(path: &str, files: &dyn Files, whole: bool) -> rusqlite::Result<Option<Ready>> {
    let _moving = held::moving();
    if held::open(path) {
        return Ok(None);
    }
    settle(path, files, whole).map(Some)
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
    files.release();
    if truncated {
        alog::info("db: the file is cut short");
        return Err(Found::Damaged);
    }
    let c = crate::connect(path)?;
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
        let repair = write(&Connection::open(fresh).map_err(io::Error::other)?, &salvage, true).map_err(io::Error::other)?;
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

/// Sets the damaged database at `path` aside, as `<path>.damaged-<ms>`, and puts `fresh` in its place.
/// Stopped after any step, doing them again finishes it.
fn replace(path: &str, fresh: &str, files: &dyn Files) -> io::Result<()> {
    let aside = format!("{path}.damaged-{}", crate::now_ms());
    // Its log first: a log left beside the new file would be laid over it.
    for end in ["-wal", "-shm", ""] {
        if files.exists(&format!("{path}{end}")) {
            files.rename(&format!("{path}{end}"), &format!("{aside}{end}"))?;
        }
    }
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
        write(&connection, salvage, false)?;
    }
    crate::app_tables(&connection)?;
    Ok(Ready { connection, path: uri })
}

/// Writes the tables `salvage` read into the empty database `c`, in their own schema (the app's
/// migrations bring it up to date as it opens), with the [`Repair`] to say.
fn write(c: &Connection, salvage: &Salvage, saved: bool) -> rusqlite::Result<Repair> {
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
    for sql in &salvage.indexes {
        if let Err(e) = tx.execute_batch(sql) {
            alog::info(&format!("db: an index could not be made again: {e}"));
        }
    }
    let lost = UserData::ALL
        .into_iter()
        .filter(|d| {
            d.tables().iter().any(|name| match salvage.tables.iter().find(|t| t.name == *name) {
                Some(t) => t.tree.damaged || short.contains(name),
                None => salvage.schema_damaged,
            })
        })
        .collect();
    let repair = Repair { lost, saved };
    tx.execute_batch(crate::APP_SCHEMA)?;
    tx.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [REPAIR_KEY, &serde_json::to_string(&repair).expect("plain data")])?;
    tx.commit()?;
    Ok(repair)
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
        c.prepare_cached(&sql)?.execute(rusqlite::params_from_iter(placed.iter().map(|p| &p.1)))?;
    }
    Ok(left_out)
}

/// The connections open on each database file, so a repair moves no file one holds. Process-wide:
/// connections open all over the app, with no handle in common.
pub(crate) mod held {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
    use rusqlite::functions::FunctionFlags;
    use rusqlite::Connection;

    /// Each file and its connections open. Reentrant: a repair holds it while it opens its own.
    static OPEN: ReentrantMutex<RefCell<Vec<(PathBuf, usize)>>> = parking_lot::const_reentrant_mutex(RefCell::new(Vec::new()));

    fn key(path: &str) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
    }

    /// Opens the database at `path`, counted while it is open; no other thread opens one while
    /// [`moving`] is held.
    pub(crate) fn open_counted(path: &str) -> rusqlite::Result<Connection> {
        let open = OPEN.lock();
        let c = Connection::open(path)?;
        let key = key(path);
        let mut files = open.borrow_mut();
        match files.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => files.push((key.clone(), 1)),
        }
        drop(files);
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
            if let Some(at) = open.iter().position(|(k, _)| *k == self.0) {
                open[at].1 -= 1;
                if open[at].1 == 0 {
                    open.swap_remove(at);
                }
            }
        }
    }

    /// Whether a connection holds the file at `path`.
    pub(crate) fn open(path: &str) -> bool {
        let key = key(path);
        OPEN.lock().borrow().iter().any(|(k, _)| *k == key)
    }

    /// Held while a file moves: other threads open none meanwhile.
    pub(crate) fn moving() -> ReentrantMutexGuard<'static, RefCell<Vec<(PathBuf, usize)>>> {
        OPEN.lock()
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
