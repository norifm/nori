//! The app's SQLite database: the FTS5 library index, the response cache and the other per-server and
//! app-wide tables. Background writes go through background.rs.

pub mod background;
pub mod repair;
mod salvage;
mod upgrade;
pub mod items;
pub mod favorites;

use std::collections::HashSet;
use std::sync::{Arc, Weak};

use nori_model::*;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};

/// What an index row holds, stored as its number (`kind`); SQL text names songs as `kind=2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Artist = 0,
    Album = 1,
    Song = 2,
}

impl rusqlite::ToSql for ItemKind {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok((*self as i64).into())
    }
}

/// One database for the app. Per-server rows carry the profile id in `server`; a connection filters by
/// `sid()`, the id it was opened for. Profiles, AutoEQ and settings are app-wide. Pages are read
/// into a cache, never mapped: a page the disk can't give is an error then, not a signal that ends the app, and
/// with this cache a library of 100,000 songs is read and searched as fast (`page_cache_read_perf`: four times as
/// much saves a tenth of the widest searches). The connections share the sum of theirs, so each one open adds to it.
/// 8 KiB leaf pages reduce index page splits during imports. Existing databases retain their original page size.
const PRAGMAS: &str = "
PRAGMA page_size=8192;
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
PRAGMA temp_store=MEMORY;
PRAGMA busy_timeout=5000;
PRAGMA mmap_size=0;
PRAGMA cache_size=-4000;
";

pub(crate) const SCHEMA: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(text, tokenize='unicode61 remove_diacritics 2', prefix='2 3', content='', contentless_delete=1);
CREATE TABLE IF NOT EXISTS cache(server TEXT NOT NULL, key TEXT NOT NULL, body BLOB NOT NULL, ts INTEGER NOT NULL, PRIMARY KEY(server, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS kv(server TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(server, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS queue_songs(server TEXT NOT NULL, id INTEGER NOT NULL, song TEXT NOT NULL, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS pending(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, endpoint TEXT NOT NULL, params TEXT NOT NULL, queued_ms INTEGER NOT NULL DEFAULT 0, tries INTEGER NOT NULL DEFAULT 0, tried_ms INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS autoeq(rowid INTEGER PRIMARY KEY, name TEXT NOT NULL, source TEXT NOT NULL, form TEXT NOT NULL, target TEXT NOT NULL, path TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS autoeq_missing(path TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS searches(server TEXT NOT NULL, query TEXT NOT NULL, ts INTEGER NOT NULL, PRIMARY KEY(server, query)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS plays(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, song_id TEXT NOT NULL, started_ms INTEGER NOT NULL, heard_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL, completed INTEGER NOT NULL, skipped INTEGER NOT NULL, hour INTEGER NOT NULL, day INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS plays_started ON plays(server, started_ms);
CREATE TABLE IF NOT EXISTS song_stats(server TEXT NOT NULL, song_id TEXT NOT NULL, plays INTEGER NOT NULL DEFAULT 0, skips INTEGER NOT NULL DEFAULT 0, last_played_ms INTEGER NOT NULL DEFAULT 0, heard_ms_total INTEGER NOT NULL DEFAULT 0, taste REAL NOT NULL DEFAULT 0, PRIMARY KEY(server, song_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS playlist_played(server TEXT NOT NULL, id TEXT NOT NULL, last_played_ms INTEGER NOT NULL, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS server_plays(server TEXT NOT NULL, id INTEGER NOT NULL, song_id TEXT NOT NULL, at_ms INTEGER NOT NULL, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS server_plays_at ON server_plays(server, at_ms);
CREATE INDEX IF NOT EXISTS server_plays_song ON server_plays(server, song_id, at_ms);
CREATE TABLE IF NOT EXISTS mix_excluded(server TEXT NOT NULL, song_id TEXT NOT NULL, PRIMARY KEY(server, song_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS autofill_picks(server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL, picked_ms INTEGER NOT NULL, PRIMARY KEY(server, kind, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS smart_playlists(server TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL, updated_ms INTEGER NOT NULL, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS track_analysis(server TEXT NOT NULL, song_id TEXT NOT NULL, analysis_version INTEGER NOT NULL, duration_ms INTEGER NOT NULL, bpm REAL NOT NULL, bpm_confidence REAL NOT NULL, beat_offset_ms REAL NOT NULL, stability REAL NOT NULL, downbeat_phase INTEGER NOT NULL, downbeat_confidence REAL NOT NULL, lufs REAL NOT NULL, key INTEGER NOT NULL, key_confidence REAL NOT NULL, silence_start_ms INTEGER NOT NULL, silence_end_ms INTEGER NOT NULL, mixramp_start_ms INTEGER NOT NULL, mixramp_end_ms INTEGER NOT NULL, intro_end_ms INTEGER NOT NULL, outro_start_ms INTEGER NOT NULL, outro_centroid REAL NOT NULL, intro_centroid REAL NOT NULL, outro_bpm REAL NOT NULL, outro_bpm_confidence REAL NOT NULL, outro_beat_offset_ms REAL NOT NULL, outro_stability REAL NOT NULL, outro_downbeat_phase INTEGER NOT NULL, intro_bpm REAL NOT NULL, intro_bpm_confidence REAL NOT NULL, intro_beat_offset_ms REAL NOT NULL, intro_stability REAL NOT NULL, intro_downbeat_phase INTEGER NOT NULL, beats_per_bar INTEGER NOT NULL DEFAULT 0, drop_ms INTEGER NOT NULL DEFAULT 0, exit_ms INTEGER NOT NULL DEFAULT 0, gap_ms INTEGER NOT NULL DEFAULT 0, gap_end_ms INTEGER NOT NULL DEFAULT 0, drop_runup_tonal_db REAL NOT NULL DEFAULT 0, intro_beats_per_bar INTEGER NOT NULL DEFAULT 0, outro_beats_per_bar INTEGER NOT NULL DEFAULT 0, intro_grid_source INTEGER NOT NULL DEFAULT 0, outro_grid_source INTEGER NOT NULL DEFAULT 0, last_drop_ms INTEGER NOT NULL DEFAULT 0, vocal_start_ms INTEGER NOT NULL DEFAULT 0, vocal_end_ms INTEGER NOT NULL DEFAULT 0, steady_intro_ms INTEGER NOT NULL DEFAULT 0, intro_grid_from_ms INTEGER NOT NULL DEFAULT 0, intro_grid_to_ms INTEGER NOT NULL DEFAULT 0, outro_grid_from_ms INTEGER NOT NULL DEFAULT 0, outro_grid_to_ms INTEGER NOT NULL DEFAULT 0, stop_ms INTEGER NOT NULL DEFAULT 0, analysed_ms INTEGER NOT NULL, intro_bars BLOB, outro_bars BLOB, intro_beats BLOB, outro_beats BLOB, edges BLOB, PRIMARY KEY(server, song_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS vocal_curve(server TEXT NOT NULL, song_id TEXT NOT NULL, curve BLOB NOT NULL, PRIMARY KEY(server, song_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS song_loudness(server TEXT NOT NULL, song_id TEXT NOT NULL, version INTEGER NOT NULL, duration_ms INTEGER NOT NULL, lufs REAL NOT NULL, PRIMARY KEY(server, song_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS kept_playlists(server TEXT NOT NULL, id TEXT NOT NULL, name TEXT, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS kept_songs(server TEXT NOT NULL, playlist TEXT NOT NULL, song TEXT NOT NULL, at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(server, playlist, song)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS kept_songs_song ON kept_songs(server, song);
CREATE TABLE IF NOT EXISTS kept_brought(server TEXT NOT NULL, song TEXT NOT NULL, PRIMARY KEY(server, song)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS local_files(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, modified INTEGER NOT NULL, fingerprint INTEGER, added INTEGER NOT NULL, tags TEXT, gone INTEGER, UNIQUE(server, path));
CREATE INDEX IF NOT EXISTS local_paths ON local_files(server, path, size, modified, fingerprint, gone);
CREATE INDEX IF NOT EXISTS local_gone ON local_files(server, gone) WHERE gone IS NOT NULL;
CREATE TABLE IF NOT EXISTS mixed_playlists(server TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, changed_ms INTEGER NOT NULL, PRIMARY KEY(server, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS mixed_playlist_songs(server TEXT NOT NULL, playlist TEXT NOT NULL, at INTEGER NOT NULL, song TEXT NOT NULL, PRIMARY KEY(server, playlist, at)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS copy_matches(server TEXT NOT NULL, song_source TEXT NOT NULL, song_id TEXT NOT NULL, file_source TEXT NOT NULL, file_id TEXT NOT NULL, PRIMARY KEY(server, song_source, song_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS copy_by_file ON copy_matches(server, file_source, file_id);
CREATE TABLE IF NOT EXISTS copy_rows(server TEXT NOT NULL, item INTEGER NOT NULL, PRIMARY KEY(server, item)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS imported_playlists(server TEXT NOT NULL, mixed INTEGER NOT NULL, id TEXT NOT NULL, link TEXT NOT NULL, songs TEXT NOT NULL, checked_ms INTEGER NOT NULL, PRIMARY KEY(server, mixed, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS scrobbles_waiting(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, account TEXT NOT NULL, artist TEXT NOT NULL, title TEXT NOT NULL, album TEXT NOT NULL, duration INTEGER NOT NULL, track INTEGER NOT NULL, at_ms INTEGER NOT NULL);
";

/// The profile's other sources, whose rows it reads with its own ([`IN_PROFILE`]), and whether each
/// takes part in its mixes; this connection's alone.
const SOURCES: &str = "CREATE TEMP TABLE IF NOT EXISTS sources(server TEXT PRIMARY KEY, mixes INTEGER NOT NULL) WITHOUT ROWID;";

/// [`IN_PROFILE`], for `concat!`.
#[macro_export]
macro_rules! in_profile {
    () => {
        "IN (SELECT sid() UNION ALL SELECT server FROM temp.sources)"
    };
}

/// [`IN_MIXES`], for `concat!`.
#[macro_export]
macro_rules! in_mixes {
    () => {
        "IN (SELECT sid() UNION ALL SELECT server FROM temp.sources WHERE mixes)"
    };
}

/// Where a `server` column is one of the profile's: its own rows (`sid()`) or one of its other sources'.
pub const IN_PROFILE: &str = in_profile!();

/// Where a row is item `?2` of source `?1` (NULL: the profile's own), as [`key_params`] gives them;
/// for `concat!`.
#[macro_export]
macro_rules! of_key {
    () => {
        "server=coalesce(?1, sid()) AND id=?2"
    };
}

/// [`of_key!`]'s parameters for `key`.
pub fn key_params(key: &nori_model::ItemKey) -> (Option<&str>, &str) {
    (key.source.as_deref(), &key.id)
}

/// The key of a row read as `nullif(server, sid()), id` from column `at`.
pub fn key_of(r: &rusqlite::Row, at: usize) -> rusqlite::Result<nori_model::ItemKey> {
    Ok(nori_model::ItemKey { source: r.get(at)?, id: r.get(at + 1)? })
}

/// The rows of a read of stored data that don't decode: a value not of its column's kind, which a
/// damaged file SQLite still reads (or an older version) left. Such a row is left out and the rest read
/// on; any other error ends the read. Said once, as the read ends.
pub struct Undecodable {
    what: &'static str,
    count: usize,
}

impl Undecodable {
    /// For a read of `what`, for the log.
    pub fn new(what: &'static str) -> Undecodable {
        Undecodable { what, count: 0 }
    }

    /// `row` when it decodes, None when it is left out; another error as it is.
    pub fn kept<T>(&mut self, row: rusqlite::Result<T>) -> rusqlite::Result<Option<T>> {
        match row {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::FromSqlConversionFailure(..) | rusqlite::Error::InvalidColumnType(..) | rusqlite::Error::IntegralValueOutOfRange(..) | rusqlite::Error::Utf8Error(..)) => {
                self.count += 1;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

impl Drop for Undecodable {
    fn drop(&mut self) {
        if self.count > 0 {
            alog::info(&format!("db: {} rows of {} don't read, left out", self.count, self.what));
        }
    }
}

/// The rows of `rows`, a read of `what`, that decode ([`Undecodable`]).
pub fn decoded<T>(rows: impl IntoIterator<Item = rusqlite::Result<T>>, what: &'static str) -> rusqlite::Result<Vec<T>> {
    let mut left = Undecodable::new(what);
    rows.into_iter().filter_map(|r| left.kept(r).transpose()).collect()
}

/// Where a `server` column is one of the profile's whose songs its mixes draw from: its own, and the
/// sources whose rules have mixes.
pub const IN_MIXES: &str = in_mixes!();

/// The app-wide tables.
pub(crate) const APP_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS app_kv(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS profiles(name TEXT PRIMARY KEY, json TEXT NOT NULL, outputs TEXT NOT NULL DEFAULT '') WITHOUT ROWID;
";

/// Per-server tables, cleared when a profile is removed.
const SERVER_TABLES: [&str; 30] = [
    "items", "cache", "kv", "queue_songs", "pending", "downloads", "searches", "plays", "song_stats", "playlist_played", "server_plays", "mix_excluded", "autofill_picks", "smart_playlists", "track_analysis",
    "vocal_curve", "favorites_here", "kept_playlists", "kept_songs", "kept_brought", "scrobbles_waiting", "local_files", "mixed_playlists", "mixed_playlist_songs", "local_sealed", "imported_playlists", "copy_matches", "copy_rows",
    "stream_cached", "song_loudness",
];

/// With STAT4 samples SQLite can call `sid()` while planning, with a null argument array.
/// rusqlite 0.40.2 makes a slice from it even for zero arguments. Ignore the array here
/// and keep `sid()` deterministic so scans can read the id once for all rows.
fn register_sid(c: &Connection, server: &str) -> rusqlite::Result<()> {
    use rusqlite::ffi;
    use std::ffi::{c_int, c_void};

    unsafe extern "C" fn sid(ctx: *mut ffi::sqlite3_context, _: c_int, _: *mut *mut ffi::sqlite3_value) {
        // SAFETY: SQLite keeps the boxed String alive through this call. TRANSIENT copies its bytes before returning.
        unsafe {
            let server = &*ffi::sqlite3_user_data(ctx).cast::<String>();
            let text = if server.is_empty() { c"".as_ptr() } else { server.as_ptr().cast() };
            ffi::sqlite3_result_text64(ctx, text, server.len() as u64, ffi::SQLITE_TRANSIENT(), ffi::SQLITE_UTF8 as u8);
        }
    }

    unsafe extern "C" fn free_server(data: *mut c_void) {
        // SAFETY: create_function_v2 calls this once with the original pointer, even if registration fails.
        unsafe { drop(Box::from_raw(data.cast::<String>())) }
    }

    let data = Box::into_raw(Box::new(server.to_owned()));
    // SAFETY: the connection is open and SQLite takes ownership of data with its matching destructor.
    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            c.handle(), c"sid".as_ptr(), 0, ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC,
            data.cast(), Some(sid), None, None, Some(free_server),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(rc), Some("registering sid()".into())));
    }
    Ok(())
}

/// Opens the database for `server`'s rows (in memory for an empty `path`).
pub fn open(path: &str, server: &str) -> rusqlite::Result<Connection> {
    let mut c = connect(path)?;
    register_sid(&c, server)?;
    // Unicode lower-casing as Rust does it; SQLite's own `lower` and LIKE fold ASCII only.
    c.create_scalar_function("lower_text", 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        Ok(ctx.get::<String>(0)?.to_lowercase())
    })?;
    c.create_scalar_function("iso_ms", 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        Ok(ctx.get::<Option<String>>(0)?.as_deref().map_or(0, iso_ms))
    })?;
    let flags = rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC;
    c.create_scalar_function("same_leaf", 2, flags, |ctx| {
        fn name(path: &str) -> Option<&[u8]> {
            path.as_bytes().rsplit(|&b| b == b'/' || b == b'\\').find(|s| !s.is_empty())
        }
        let a = ctx.get_raw(0).as_str_or_null()?.and_then(name);
        let b = ctx.get_raw(1).as_str_or_null()?.and_then(name);
        Ok(a.is_some() && a == b)
    })?;
    c.create_scalar_function("compatible_ids", 2, flags, |ctx| {
        let a = ctx.get_raw(0).as_str()?.trim();
        let b = ctx.get_raw(1).as_str()?.trim();
        Ok(a.is_empty() || b.is_empty() || a.eq_ignore_ascii_case(b))
    })?;
    c.create_collation("natural_order", natural_cmp)?;
    drop_old_analysis(&c)?;
    c.execute_batch(APP_SCHEMA)?;
    upgrade::items(&c)?;
    upgrade::downloads(&c)?;
    c.execute_batch(items::TABLE)?;
    c.execute_batch(items::DOWNLOADS)?;
    c.execute_batch(items::STREAM_CACHED)?;
    add_metadata_columns(&c)?;
    add_download_columns(&c)?;
    // Older downloads acquire `named` above. Only pre-1.3 names can collide across profiles.
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS downloads_legacy ON downloads(id) WHERE coalesce(named, 0)=0;
         CREATE INDEX IF NOT EXISTS downloads_album ON downloads(album_id, server, ts DESC) WHERE done=1;
         CREATE INDEX IF NOT EXISTS downloads_artist ON downloads(artist_id, server, ts DESC) WHERE done=1;
         CREATE INDEX IF NOT EXISTS downloads_waiting ON downloads(server, ts DESC) WHERE done=0;
         CREATE INDEX IF NOT EXISTS downloads_moving ON downloads(id,server) WHERE move_folder IS NOT NULL;",
    )?;
    add_gone_files(&c)?;
    let new_search = !has_table(&c, "fts")?;
    c.execute_batch(SCHEMA)?;
    if new_search {
        // Write larger search blocks and merge less often during paged imports.
        c.execute_batch("INSERT INTO fts(fts, rank) VALUES('pgsz', 8000), ('automerge', 8)")?;
    }
    add_kept_columns(&c)?;
    if !has_table(&c, "local_sealed")? {
        let tx = c.transaction()?;
        keep_local_seals(&tx)?;
        tx.commit()?;
    }
    c.execute_batch(SOURCES)?;
    c.execute_batch(favorites::TABLE)?;
    add_pending_tries(&c)?;
    update_analysis_columns(&c)?;
    drop_old_lyrics(&c)?;
    drop_old_pages(&c)?;
    // The obsolete table of downloads marked for the beat model.
    c.execute_batch("DROP TABLE IF EXISTS download_beats")?;
    Ok(c)
}

/// The database at `path` (in memory for an empty one), set up.
pub(crate) fn connect(path: &str) -> rusqlite::Result<Connection> {
    set_up(opened(path)?)
}

/// The database at `path` (in memory for an empty one), not yet read.
pub(crate) fn opened(path: &str) -> rusqlite::Result<Connection> {
    repair::watch::start();
    if path.is_empty() {
        Connection::open_in_memory()
    } else {
        repair::held::open_counted(path)
    }
}

/// `c` with the app's pragmas and transactions.
pub(crate) fn set_up(mut c: Connection) -> rusqlite::Result<Connection> {
    c.execute_batch(PRAGMAS)?;
    // Several connections write the one file: a transaction takes the write lock as it begins, so one
    // that reads before it writes waits its turn (busy_timeout) instead of failing on a write meanwhile.
    c.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    Ok(c)
}

/// Keep existing names and probe results. Unfinished downloads may already have bytes on disk.
fn add_download_columns(c: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = c.prepare("PRAGMA table_info(downloads)")?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
    if !have.iter().any(|h| h == "named") {
        c.execute_batch("ALTER TABLE downloads ADD COLUMN named INTEGER;")?;
    }
    if !have.iter().any(|h| h == "probed") {
        c.execute_batch("ALTER TABLE downloads ADD COLUMN probed INTEGER NOT NULL DEFAULT 0;")?;
    }
    if !have.iter().any(|h| h == "partial_folder") {
        c.execute_batch("ALTER TABLE downloads ADD COLUMN partial_folder TEXT;")?;
    }
    if !have.iter().any(|h| h == "move_folder") {
        c.execute_batch("ALTER TABLE downloads ADD COLUMN move_folder TEXT;")?;
    }
    if !have.iter().any(|h| h == "dl_quality") {
        c.execute_batch("ALTER TABLE downloads ADD COLUMN dl_quality TEXT;")?;
    }
    Ok(())
}

/// Local files kept once they are gone, by when they went: one that comes back is the song it was.
fn add_gone_files(c: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = c.prepare("PRAGMA table_info(local_files)")?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
    if !have.is_empty() && !have.iter().any(|h| h == "gone") {
        c.execute_batch("ALTER TABLE local_files ADD COLUMN gone INTEGER; DROP INDEX IF EXISTS local_scan;")?;
    }
    Ok(())
}

/// Adds `grouping`, `moods` and `genres` columns to `items` and `downloads`, and the albums' dates to `items`, on
/// databases created before they existed.
fn add_metadata_columns(c: &Connection) -> rusqlite::Result<()> {
    for table in ["items", "downloads"] {
        let have: Vec<String> = c.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
        if !have.iter().any(|h| h == "grouping") {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN grouping TEXT;"))?;
        }
        if !have.iter().any(|h| h == "moods") {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN moods TEXT;"))?;
        }
        if !have.iter().any(|h| h == "genres") {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN genres TEXT;"))?;
        }
        // Empty until the albums are read again (nori-core's `Client::index_release_dates`).
        for date in ["release_date", "original_release_date"] {
            if table == "items" && !have.iter().any(|h| h == date) {
                c.execute_batch(&format!("ALTER TABLE items ADD COLUMN {date} INTEGER;"))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn has_table(c: &Connection, name: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [name], |r| r.get(0))
}

/// Makes `local_sealed` with the seals of local profiles from before it (1.2.1), which the index alone
/// held: a local profile is one that keeps files. The table is made only here, with its rows, in the
/// caller's transaction: that it exists says they were kept.
pub(crate) fn keep_local_seals(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_sealed(server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL, PRIMARY KEY(server, kind, id)) WITHOUT ROWID;
         INSERT OR IGNORE INTO local_sealed(server, kind, id) SELECT server, kind, id FROM items WHERE starred=1 AND server IN (SELECT server FROM local_files);",
    )
}

/// Deletes this server's obsolete LRC lyrics cache (`lrclib2|` keys), via an index range scan.
fn drop_old_lyrics(c: &Connection) -> rusqlite::Result<()> {
    c.execute("DELETE FROM cache WHERE server=sid() AND key >= 'lrclib2|' AND key < 'lrclib2|' || x'ff'", [])?;
    Ok(())
}

/// Deletes this server's pages kept under the Subsonic request keys used before pages had keys of
/// their own (`getAlbum&id=…`, `homeFeed`).
fn drop_old_pages(c: &Connection) -> rusqlite::Result<()> {
    c.execute("DELETE FROM cache WHERE server=sid() AND ((key >= 'get' AND key < 'geu') OR key = 'homeFeed')", [])?;
    Ok(())
}

/// Drops an outdated `track_analysis` table (a cache: songs are re-analysed). The newest column marks
/// the current layout.
fn drop_old_analysis(c: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = c.prepare("PRAGMA table_info(track_analysis)")?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
    if !have.is_empty() && !have.iter().any(|h| h == "outro_grid_source") {
        c.execute_batch("DROP TABLE track_analysis")?;
    }
    Ok(())
}

/// Parses an ISO-8601 / RFC 3339 timestamp (as Subsonic `played` sends) into epoch milliseconds; 0 on invalid.
pub fn iso_ms(s: &str) -> i64 {
    let b = s.trim().as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return 0;
    }
    let num = |from: usize, len: usize| -> Option<i64> { std::str::from_utf8(b.get(from..from + len)?).ok()?.parse().ok() };
    let (Some(y), Some(m), Some(d), Some(hh), Some(mm), Some(ss)) = (num(0, 4), num(5, 2), num(8, 2), num(11, 2), num(14, 2), num(17, 2)) else { return 0 };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return 0;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let mut scale = 100i64;
        while let Some(&c) = b.get(i).filter(|c| c.is_ascii_digit()) {
            ms += (c - b'0') as i64 * scale;
            scale /= 10;
            i += 1;
        }
    }
    let mut tz_secs = 0i64;
    if let Some(&sign) = b.get(i).filter(|c| matches!(c, b'+' | b'-')) {
        if let (Some(oh), Some(om)) = (num(i + 1, 2), if b.get(i + 3) == Some(&b':') { num(i + 4, 2) } else { num(i + 3, 2) }) {
            let off = (oh * 60 + om) * 60;
            tz_secs = if sign == b'+' { off } else { -off };
        }
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3_600 + mm * 60 + ss - tz_secs;
    secs.saturating_mul(1000).saturating_add(ms).max(0)
}

/// Text in the order people read it, SQL's `natural_order` collation: case aside, and a run of digits by its
/// number, so "#2" comes before "#10". The order of [`natural_key`]s.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    key_bytes(a).cmp(key_bytes(b))
}

/// `text`'s key in natural order: keys compare byte by byte as their texts do, so an index on them orders
/// without calling back into Rust.
pub fn natural_key(text: &str) -> Vec<u8> {
    let mut key = Vec::new();
    natural_key_into(text, &mut key);
    key
}

/// [`natural_key`] written into `out`, reusing its allocation.
pub(crate) fn natural_key_into(text: &str, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(text.len() + 2);
    out.extend(key_bytes(text));
}

/// The bytes of `text`'s natural key: each character lowercased in UTF-8 (whose bytes keep code point
/// order), each run of digits as `0`, its length without leading zeros, then those digits. No character
/// but a digit starts with a byte from `0` to `9`, so a number sits where its first digit would.
fn key_bytes(text: &str) -> impl Iterator<Item = u8> + '_ {
    let mut rest = text;
    // A lowercased character is at most three of at most four bytes.
    let mut pending = [0u8; 12];
    let (mut at, mut len) = (0, 0);
    let mut digits: &[u8] = &[];
    std::iter::from_fn(move || loop {
        if at < len {
            at += 1;
            return Some(pending[at - 1]);
        }
        if let Some((&d, more)) = digits.split_first() {
            digits = more;
            return Some(d);
        }
        let c = rest.chars().next()?;
        (at, len) = (0, 1);
        if c.is_ascii_digit() {
            let run = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let number = rest[..run].trim_start_matches('0');
            pending[0] = b'0';
            // One byte up to 254 digits; past that 255 and four more, which still sorts after.
            match u8::try_from(number.len()).ok().filter(|&n| n < u8::MAX) {
                Some(n) => (pending[1], len) = (n, 2),
                None => {
                    pending[1] = u8::MAX;
                    pending[2..6].copy_from_slice(&u32::try_from(number.len()).unwrap_or(u32::MAX).to_be_bytes());
                    len = 6;
                }
            }
            digits = number.as_bytes();
            rest = &rest[run..];
        } else if c.is_ascii() {
            pending[0] = c.to_ascii_lowercase() as u8;
            rest = &rest[1..];
        } else {
            len = 0;
            for l in c.to_lowercase() {
                len += l.encode_utf8(&mut pending[len..]).len();
            }
            rest = &rest[c.len_utf8()..];
        }
    })
}

/// Adds playlist name and track order columns to kept-playlist tables from earlier versions.
fn add_kept_columns(c: &Connection) -> rusqlite::Result<()> {
    let cols = |table: &str| -> rusqlite::Result<Vec<String>> {
        c.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get(1))?.collect()
    };
    if !cols("kept_playlists")?.iter().any(|h| h == "name") {
        c.execute_batch("ALTER TABLE kept_playlists ADD COLUMN name TEXT;")?;
    }
    if !cols("kept_songs")?.iter().any(|h| h == "at") {
        c.execute_batch("ALTER TABLE kept_songs ADD COLUMN at INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// Adds the replay bookkeeping to a `pending` table from before it; its rows count as queued now.
fn add_pending_tries(c: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = c.prepare("PRAGMA table_info(pending)")?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
    if !have.iter().any(|h| h == "queued_ms") {
        c.execute_batch(&format!(
            "ALTER TABLE pending ADD COLUMN queued_ms INTEGER NOT NULL DEFAULT 0; ALTER TABLE pending ADD COLUMN tries INTEGER NOT NULL DEFAULT 0; ALTER TABLE pending ADD COLUMN tried_ms INTEGER NOT NULL DEFAULT 0; UPDATE pending SET queued_ms={};",
            now_ms()
        ))?;
    }
    Ok(())
}

/// Brings a `track_analysis` table from before them to the last drop, the singing's start and end, the steady
/// opening, where the end grids hold, the ends' bar profiles, beats and edges and the stop, and drops the voice-band shares
/// and the steady ends once measured, keeping its rows (they plan as before until the song is measured again).
fn update_analysis_columns(c: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = c.prepare("PRAGMA table_info(track_analysis)")?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
    for col in ["last_drop_ms", "vocal_start_ms", "vocal_end_ms", "steady_intro_ms", "intro_grid_from_ms", "intro_grid_to_ms", "outro_grid_from_ms", "outro_grid_to_ms", "stop_ms"] {
        if !have.iter().any(|h| h == col) {
            c.execute_batch(&format!("ALTER TABLE track_analysis ADD COLUMN {col} INTEGER NOT NULL DEFAULT 0;"))?;
        }
    }
    for col in ["intro_bars", "outro_bars", "intro_beats", "outro_beats", "edges"] {
        if !have.iter().any(|h| h == col) {
            c.execute_batch(&format!("ALTER TABLE track_analysis ADD COLUMN {col} BLOB;"))?;
        }
    }
    for col in ["outro_vocal", "intro_vocal", "drop_runup_vocal", "drop_vocal", "exit_vocal", "last_drop_vocal", "steady_end_ms", "steady_exit_ms"] {
        if have.iter().any(|h| h == col) {
            c.execute_batch(&format!("ALTER TABLE track_analysis DROP COLUMN {col};"))?;
        }
    }
    Ok(())
}

/// Opens the database for app-wide tables only (settings, app_kv, sound profiles).
pub fn open_app(path: &str) -> rusqlite::Result<Connection> {
    let c = connect(path)?;
    // The caches are one pool the size of all their limits: the library's is what the library's connection asks for.
    c.execute_batch("PRAGMA cache_size=-500")?;
    app_tables(&c)?;
    Ok(c)
}

/// Makes the app-wide tables where they are missing.
pub(crate) fn app_tables(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(APP_SCHEMA)?;
    // A backup and a removed profile's rows reach it here.
    c.execute_batch(favorites::TABLE)
}

/// The profile's database in use, for the planner and the queue, and the connections of its other
/// sources; replaced when another core opens. Weak: the cores own them.
#[derive(Default)]
pub struct Profile {
    own: Mutex<Weak<Mutex<Connection>>>,
    /// By source id ([`Profile::source_opened`]).
    sources: Mutex<std::collections::HashMap<String, Weak<Mutex<Connection>>>>,
}

impl Profile {
    pub fn set(&self, db: &Arc<Mutex<Connection>>) {
        *self.own.lock() = Arc::downgrade(db);
        self.sources.lock().clear();
    }

    /// The database, if its core is alive.
    pub fn get(&self) -> Option<Arc<Mutex<Connection>>> {
        self.own.lock().upgrade()
    }

    pub fn weak(&self) -> Weak<Mutex<Connection>> {
        self.own.lock().clone()
    }

    /// The profile's other source `id` keeps its rows through `db`, that source's own profile.
    pub fn source_opened(&self, id: String, db: &Profile) {
        self.sources.lock().insert(id, db.weak());
    }

    /// The connection whose rows are an item's of `source` (None: the profile's own); none for a
    /// source the profile does not have.
    pub fn rows_weak(&self, source: &Option<String>) -> Weak<Mutex<Connection>> {
        match source {
            None => self.weak(),
            Some(id) => self.sources.lock().get(id).cloned().unwrap_or_default(),
        }
    }

    /// [`Profile::rows_weak`], if its core is alive.
    pub fn rows(&self, source: &Option<String>) -> Option<Arc<Mutex<Connection>>> {
        self.rows_weak(source).upgrade()
    }
}

/// The rows of the profile's other source `server` read with this connection's own ([`IN_PROFILE`]), and
/// in its mixes where `mixes` ([`IN_MIXES`]).
pub fn source_read(c: &Connection, server: &str, mixes: bool) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO temp.sources(server, mixes) VALUES(?1, ?2)")?.execute(params![server, mixes]).map(drop)
}

/// The database file name.
pub const DB_FILE: &str = "nori.db";

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn db_file_name() -> String {
    DB_FILE.into()
}

/// Deletes a removed profile's rows from the database at `db_path`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn db_forget_server(db_path: String, server: String) -> nori_model::Result<()> {
    Ok(forget_server(&open_app(&db_path)?, &server)?)
}

/// How many of a removed profile's items go in one write, and the pause after it: a library's all at once
/// would keep the open profile's writes waiting past their patience.
const FORGET_BATCH: i64 = if cfg!(test) { 1 } else { 1_000 };
#[cfg(not(target_arch = "wasm32"))]
const FORGET_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

/// What the user did in a profile, which no server gives back.
const OWN_TABLES: [&str; 8] = [
    "pending", "plays", "searches", "playlist_played", "mix_excluded", "smart_playlists", "favorites_here", "imported_playlists",
];

/// Gives what the user did in profile `old` to `into`, a profile of the same account: history, favorites,
/// playlists made here. Listening totals add up. Other conflicts keep the row in `into`. Returns whether
/// `old` still holds files: its downloads, named after it, stay with it.
pub fn merge_server(c: &mut Connection, old: &str, into: &str) -> rusqlite::Result<bool> {
    let tx = c.transaction()?;
    // The settings are open before the first library made its tables.
    let there = |t: &str| tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [t], |r| r.get::<_, bool>(0));
    // Only legacy numeric ids need an offset. New playlists keep their unique suffix and all
    // references to them, including the saved song order.
    if there("mixed_playlists")? && there("mixed_playlist_songs")? && there("imported_playlists")? {
        let after: i64 = tx.query_row("SELECT coalesce(max(CAST(id AS INTEGER)), 0) FROM mixed_playlists WHERE server=?1", [into], |r| r.get(0))?;
        for (t, id, only) in [("mixed_playlists", "id", ""), ("mixed_playlist_songs", "playlist", ""), ("imported_playlists", "id", " AND mixed=1")] {
            tx.execute(
                &format!("UPDATE {t} SET server=?2, {id}=CASE WHEN {id} GLOB '*[^0-9]*' THEN {id} ELSE CAST({id} AS INTEGER) + ?3 END WHERE server=?1{only}"),
                params![old, into, after],
            )?;
        }
    }
    for t in OWN_TABLES.into_iter().chain(["scrobbles_waiting"]) {
        if there(t)? {
            tx.execute(&format!("UPDATE OR IGNORE {t} SET server=?2 WHERE server=?1"), [old, into])?;
        }
    }
    if there("song_stats")? {
        tx.execute(
            "INSERT INTO song_stats SELECT ?2, song_id, plays, skips, last_played_ms, heard_ms_total, taste FROM song_stats WHERE server=?1
             ON CONFLICT(server, song_id) DO UPDATE SET plays=plays+excluded.plays, skips=skips+excluded.skips,
               last_played_ms=max(last_played_ms, excluded.last_played_ms), heard_ms_total=heard_ms_total+excluded.heard_ms_total,
               taste=taste+excluded.taste",
            [old, into],
        )?;
        tx.execute("DELETE FROM song_stats WHERE server=?1", [old])?;
    }
    let mut files = false;
    for t in ["downloads", "local_files"] {
        files |= there(t)? && tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {t} WHERE server=?1)"), [old], |r| r.get(0))?;
    }
    tx.commit()?;
    Ok(files)
}

/// Deletes all rows of `server`.
pub fn forget_server(c: &Connection, server: &str) -> rusqlite::Result<()> {
    loop {
        let alone = c.is_autocommit();
        if alone {
            c.execute_batch("BEGIN IMMEDIATE")?;
        }
        let gone = c
            .execute("DELETE FROM fts WHERE rowid IN (SELECT rowid FROM items WHERE server=?1 ORDER BY rowid LIMIT ?2)", params![server, FORGET_BATCH])
            .and_then(|_| c.execute("DELETE FROM items WHERE rowid IN (SELECT rowid FROM items WHERE server=?1 ORDER BY rowid LIMIT ?2)", params![server, FORGET_BATCH]));
        if alone {
            c.execute_batch(if gone.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        }
        if gone? < FORGET_BATCH as usize {
            break;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if alone {
            std::thread::sleep(FORGET_PAUSE);
        }
    }
    for t in SERVER_TABLES {
        c.execute(&format!("DELETE FROM {t} WHERE server=?1"), [server])?;
    }
    Ok(())
}

pub fn now_ms() -> i64 {
    nori_time::unix_ms()
}

/// Raises SQLite's page cache for a large bulk write (`index`, `prune`) so dirty index and search pages
/// stay in memory instead of spilling to the WAL mid-transaction; the limit to restore, none when it was
/// already as high. Importing 40,000 songs writes as much as with 32 MB, pruning half of them 8 %
/// more; with 4 MB it is a tenth more and ten times as much (`page_cache_import_perf`).
fn raise_cache(c: &Connection) -> rusqlite::Result<Option<i64>> {
    let cur: i64 = c.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
    if cur <= -8_000 {
        return Ok(None);
    }
    c.execute_batch("PRAGMA cache_size = -8000")?;
    Ok(Some(cur))
}

/// Restoring the limit evicts excess pages. Keep the remaining hot index
/// pages for the next sync batch instead of flushing the entire cache.
fn restore_cache(c: &Connection, raised: Option<i64>) {
    if let Some(cur) = raised {
        if let Err(e) = c.execute_batch(&format!("PRAGMA cache_size = {cur};")) {
            alog::info(&format!("db: page cache not restored: {e}"));
        }
    }
}

/// A batch changes many sort-index pages. Avoid checkpointing the same
/// pages on nearly every commit. Keep the larger threshold local to imports
/// and target at most 32 MiB, accounting for the existing file's page size.
fn bulk_checkpoint(c: &Connection) -> rusqlite::Result<Option<i64>> {
    let current: i64 = c.prepare_cached("PRAGMA wal_autocheckpoint")?.query_row([], |r| r.get(0))?;
    let size: i64 = c.prepare_cached("PRAGMA page_size")?.query_row([], |r| r.get(0))?;
    let pages = 32 * 1024 * 1024 / size;
    if current != 1000 || pages <= current {
        return Ok(None);
    }
    c.execute_batch(&format!("PRAGMA wal_autocheckpoint={pages}"))?;
    Ok(Some(current))
}

/// An opaque revision for file matching. Change it in the same transaction as the rows,
/// including changes made while a group is closed. An old index starts with no revision.
pub const SONG_REVISION: &str = "index.song_revision";

fn songs_changed(c: &Connection, bounds: Option<(u32, i64, i64)>) -> rusqlite::Result<()> {
    // Rotate the generation, but leave a starting point for the next append.
    let generation = c.query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
    let (totals, last) = match bounds {
        Some((count, start, end)) => (Some(SongTotals { start, count }), end),
        None => (None, c.query_row("SELECT coalesce(max(rowid),0) FROM items", [], |r| r.get(0))?),
    };
    SongAppend { generation, previous: None, first: last, last, totals }.save(c)
}

/// The latest append range lets a mirror skip other profiles' rows inserted
/// since the last scan. Across multiple batches, start after the previous high
/// water mark. Any edit or prune replaces the cursor with a fresh revision.
#[derive(serde::Serialize, serde::Deserialize)]
struct SongAppend {
    generation: String,
    previous: Option<i64>,
    first: i64,
    last: i64,
    // Known from the first import or the walk at the end of a sync.
    // Other profiles and non-song rows can leave holes in the range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    totals: Option<SongTotals>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SongTotals {
    start: i64,
    count: u32,
}

impl SongAppend {
    fn totals(&self) -> Option<&SongTotals> {
        self.totals.as_ref().filter(|t| t.start > 0 && t.start <= self.first && self.first <= self.last
            && t.count > 0 && i64::from(t.count) <= self.last - t.start + 1)
    }

    fn save(&self, c: &Connection) -> rusqlite::Result<()> {
        kv_put(c, SONG_REVISION, &serde_json::to_string(self).expect("append bounds are plain data"))
    }
}

/// Exact song count and enclosing row range. Older indexes and edits
/// fall back to the stored rows until the next complete sync.
pub fn song_bounds(revision: &str) -> Option<(u32, i64, i64)> {
    let cursor: SongAppend = serde_json::from_str(revision).ok()?;
    let totals = cursor.totals()?;
    Some((totals.count, totals.start, cursor.last))
}

pub fn appended_after(previous: &str, current: &str) -> Option<i64> {
    let old: SongAppend = serde_json::from_str(previous).ok()?;
    let new: SongAppend = serde_json::from_str(current).ok()?;
    if old.generation != new.generation || new.last < old.last {
        return None;
    }
    if new.previous == Some(old.last) && old.last < new.first && new.first <= new.last {
        return Some(new.first - 1);
    }
    Some(old.last)
}

/// Stores the items in the index; the rowids of those it keeps.
pub fn index(c: &mut Connection, artists: &[Artist], albums: &[Album], songs: &[Song]) -> rusqlite::Result<Vec<i64>> {
    index_batch(c, artists, albums, songs, |_, _| {})
}

/// Notify the initial mirror check only about a complete, newly inserted page.
/// A missing predecessor means this page started an empty song index. The
/// revision chain excludes edits, partial pages and writes from other sessions.
pub fn index_batch(
    c: &mut Connection, artists: &[Artist], albums: &[Album], songs: &[Song],
    appended: impl FnOnce(Option<&str>, String),
) -> rusqlite::Result<Vec<i64>> {
    let total = artists.len() + albums.len() + songs.len();
    let mut batch = None;
    let raised = if total >= 256 { raise_cache(c)? } else { None };
    let mut checkpoint = None;
    let stored = c.transaction().and_then(|tx| {
        let mut rows = Vec::with_capacity(total);
        let mut scratch = items::IndexScratch::default();
        items::upsert_all(&tx, artists, &mut rows, &mut scratch)?;
        items::upsert_all(&tx, albums.iter().filter(|a| !a.is_external), &mut rows, &mut scratch)?;
        items::upsert_all(&tx, songs.iter().filter(|s| !s.is_external), &mut rows, &mut scratch)?;
        if scratch.matching_changed {
            songs_changed(&tx, None)?;
        } else if let Some((first, last)) = scratch.added {
            let before = kv_get(&tx, SONG_REVISION)?;
            let prior = before.as_deref().and_then(|v| serde_json::from_str::<SongAppend>(v).ok());
            let totals = u32::try_from(scratch.inserted_songs).ok().and_then(|added| {
                if scratch.first_songs {
                    return Some(SongTotals { start: first, count: added });
                }
                let old = prior.as_ref().filter(|old| old.last < first)?.totals()?;
                Some(SongTotals { start: old.start, count: old.count.checked_add(added)? })
            });
            let (generation, previous) = match prior {
                Some(old) if old.last < first => (old.generation, Some(old.last)),
                _ => (tx.query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?, None),
            };
            let cursor = SongAppend { generation, previous, first, last, totals };
            let revision = serde_json::to_string(&cursor).expect("append bounds are plain data");
            kv_put(&tx, SONG_REVISION, &revision)?;
            if scratch.inserted_songs == songs.len() && (scratch.first_songs || before.is_some()) {
                batch = Some((if scratch.first_songs { None } else { before }, revision));
            }
        }
        if scratch.inserted_songs >= 256 {
            checkpoint = bulk_checkpoint(&tx)?;
        }
        tx.commit()?;
        Ok(rows)
    });
    if let Some(pages) = checkpoint {
        if let Err(e) = c.execute_batch(&format!("PRAGMA wal_autocheckpoint={pages}")) {
            alog::info(&format!("db: checkpoint limit not restored: {e}"));
        }
    }
    restore_cache(c, raised);
    if let Some((before, revision)) = batch.filter(|_| stored.is_ok()) {
        appended(before.as_deref(), revision);
    }
    stored
}

/// Apply a complete snapshot and its sync markers in the caller's transaction.
/// A duplicate or unindexable row invalidates the walk. Roll back on false.
pub fn replace_index(tx: &rusqlite::Transaction<'_>, pages: impl Iterator<Item = rusqlite::Result<SearchResult>>) -> rusqlite::Result<bool> {
    let mut scratch = items::IndexScratch::default();
    let mut kept = HashSet::new();
    let mut rows = Vec::new();
    for page in pages {
        let page = page?;
        items::upsert_all(tx, &page.artists, &mut rows, &mut scratch)?;
        items::upsert_all(tx, &page.albums, &mut rows, &mut scratch)?;
        items::upsert_all(tx, &page.songs, &mut rows, &mut scratch)?;
        if rows.len() != page.artists.len() + page.albums.len() + page.songs.len() || rows.drain(..).any(|id| !kept.insert(id)) {
            return Ok(false);
        }
    }
    prune_rows(tx, &kept, scratch.matching_changed || scratch.added.is_some())?;
    Ok(true)
}

/// Deletes this server's index rows other than `kept`.
pub fn prune(c: &mut Connection, kept: &HashSet<i64>) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    prune_rows(&tx, kept, false)?;
    tx.commit()
}

fn prune_rows(tx: &Connection, kept: &HashSet<i64>, changed: bool) -> rusqlite::Result<()> {
    // Already walking the covering index. Recover bounds for older libraries
    // and edited songs here, without allocating a row list for retained items.
    let mut stale = Vec::new();
    let (mut start, mut end) = (i64::MAX, i64::MIN);
    let mut count = 0usize;
    {
        let mut st = tx.prepare("SELECT rowid, kind FROM items WHERE server=sid()")?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            if !kept.contains(&id) {
                stale.push(id);
            } else if row.get::<_, i64>(1)? == ItemKind::Song as i64 {
                start = start.min(id);
                end = end.max(id);
                count += 1;
            }
        }
    }
    stale.sort_unstable();
    let raised = if stale.len() >= 256 { raise_cache(tx)? } else { None };
    // The search rows first, then the items, so their B-trees' working sets don't evict each other.
    let deleted = ["DELETE FROM fts WHERE rowid=?1", "DELETE FROM items WHERE rowid=?1"].iter().try_for_each(|sql| {
        let mut delete = tx.prepare(sql)?;
        stale.iter().try_for_each(|&rowid| delete.execute([rowid]).map(drop))
    });
    let pruned = deleted.and_then(|()| {
        let bounds = u32::try_from(count).ok().filter(|&n| n != 0).map(|n| (n, start, end));
        if changed || !stale.is_empty() || kv_get(tx, SONG_REVISION)?.as_deref().and_then(song_bounds) != bounds {
            songs_changed(tx, bounds)?;
        }
        Ok(())
    });
    restore_cache(tx, raised);
    pruned
}

/// An FTS query where every token must prefix-match: "pin flo" finds Pink Floyd.
fn fts_query(q: &str) -> Option<String> {
    let mut out = String::with_capacity(q.len() + 8);
    for t in q.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push('"');
        out.push_str(t);
        out.push_str("\"*");
    }
    (!out.is_empty()).then_some(out)
}

/// The most spellings of one word the index is asked for.
const SPELLINGS: usize = 24;

/// An FTS query for words the index does not hold as typed: without those that do not tell the song
/// ([`nori_model::letters::song_words`]), each word as any the index has that is a slip of the finger away or differs by a letter the
/// tokenizer keeps ("podsiadlo", "Podsiadło"), and words run together or apart ("acdc", "AC/DC").
/// It reads the index's whole vocabulary, 30 ms for 100,000 songs on a laptop: only for a search that found
/// nothing.
fn forgiving_query(c: &Connection, query: &str) -> rusqlite::Result<Option<String>> {
    use nori_model::letters::{fold, misspelled, song_words};
    let words = song_words(query);
    if words.is_empty() {
        return Ok(None);
    }
    c.execute_batch("CREATE VIRTUAL TABLE IF NOT EXISTS temp.fts_words USING fts5vocab(main, fts, row)")?;
    // How far from what was typed, and the index's word.
    let mut near: Vec<Vec<(usize, String)>> = vec![Vec::new(); words.len()];
    let last = words.len() - 1;
    let mut st = c.prepare_cached("SELECT term FROM temp.fts_words")?;
    let mut rows = st.query([])?;
    let mut folded = String::new();
    while let Some(r) = rows.next()? {
        // The tokenizer cuts no letter in two, but a damaged file can.
        let Ok(term) = r.get_ref(0)?.as_str() else { continue };
        folded.clear();
        folded.extend(term.chars().map(fold));
        for (i, w) in words.iter().enumerate() {
            let apart = match folded.starts_with(w.as_str()) {
                // Found as typed.
                true if term.starts_with(w.as_str()) => None,
                true => Some(0),
                false => misspelled(w, &folded, i == last),
            };
            if let Some(apart) = apart {
                near[i].push((apart, term.to_string()));
            }
        }
    }
    let any_of = |i: usize, w: &str| {
        let mut any = format!("\"{w}\"*");
        for (at, _) in w.char_indices().skip(1) {
            any.push_str(&format!(" OR \"{} {}\"", &w[..at], &w[at..]));
        }
        let mut spelled = near[i].clone();
        spelled.sort();
        spelled.iter().take(SPELLINGS).for_each(|(_, term)| any.push_str(&format!(" OR \"{term}\"")));
        format!("({any})")
    };
    let each: Vec<String> = words.iter().enumerate().map(|(i, w)| any_of(i, w)).collect();
    let mut all = format!("({})", each.join(" AND "));
    // "black pink" for "BLACKPINK".
    for i in 0..last {
        let joined = format!("\"{}{}\"*", words[i], words[i + 1]);
        let with: Vec<&str> = each[..i].iter().map(String::as_str).chain([joined.as_str()]).chain(each[i + 2..].iter().map(String::as_str)).collect();
        all.push_str(&format!(" OR ({})", with.join(" AND ")));
    }
    Ok(Some(all))
}

/// The best `limit` matches of each kind: what holds every word, what is played often before what only holds
/// them as well. When nothing does, what the words may have been meant for ([`forgiving_query`]).
pub fn search(c: &Connection, query: &str, limit: u32) -> rusqlite::Result<SearchResult> {
    let Some(q) = fts_query(query).filter(|_| limit > 0) else { return Ok(SearchResult::default()) };
    let kept = hits(c, &q, limit)?;
    if !kept.is_empty() {
        return kept.load(c, limit);
    }
    match forgiving_query(c, query)? {
        Some(q) => hits(c, &q, limit)?.load(c, limit),
        None => Ok(SearchResult::default()),
    }
}

/// The candidates of each kind for the FTS query `q`, in one ranked pass over all kinds.
fn hits(c: &Connection, q: &str, limit: u32) -> rusqlite::Result<SearchHits> {
    let mut kept = SearchHits::default();
    let mut st = c.prepare_cached("SELECT i.rowid, i.kind, rank, i.play_count FROM fts JOIN items i ON i.rowid = fts.rowid WHERE fts MATCH ?1 AND i.server = sid() ORDER BY rank")?;
    let mut rows = st.query([q])?;
    let mut left = Undecodable::new("search");
    while let Some(r) = rows.next()? {
        if left.kept(kept.keep(r, limit))? == Some(true) {
            break;
        }
    }
    Ok(kept)
}

/// One result per indexed source, in `sources` order. None when the sources must be searched separately.
pub fn search_sources(c: &mut Connection, sources: &[&str], query: &str, limit: u32) -> rusqlite::Result<Option<Vec<SearchResult>>> {
    let Some(q) = fts_query(query).filter(|_| limit > 0) else { return Ok(Some(vec![SearchResult::default(); sources.len()])) };
    // Keep the rowids and their contents in one read snapshot even if a member reindexes meanwhile.
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
    // Normally FTS ranks the whole file before the server filter. After ANALYZE a member's
    // query can start from the items index instead, breaking rank ties in a different order.
    if tx.prepare_cached("SELECT 1 FROM sqlite_schema WHERE name='sqlite_stat1'")?.exists([])? {
        return Ok(None);
    }
    let mut kept = source_hits(&tx, sources, &q, limit)?;
    // A source that holds the words as typed answers for all of them.
    if kept.iter().all(SearchHits::is_empty) {
        if let Some(q) = forgiving_query(&tx, query)? {
            kept = source_hits(&tx, sources, &q, limit)?;
        }
    }
    let found = kept.into_iter().map(|hits| hits.load(&tx, limit)).collect::<rusqlite::Result<_>>()?;
    tx.commit()?;
    Ok(Some(found))
}

/// [`hits`] of each of `sources`.
fn source_hits(c: &Connection, sources: &[&str], q: &str, limit: u32) -> rusqlite::Result<Vec<SearchHits>> {
    let mut kept = vec![SearchHits::default(); sources.len()];
    let mut remaining = sources.len();
    let mut st = c.prepare_cached(
        "WITH members AS MATERIALIZED (SELECT key, value FROM json_each(?2))
         SELECT i.rowid, i.kind, rank, i.play_count, m.key FROM fts JOIN items i ON i.rowid = fts.rowid
         CROSS JOIN members m ON m.value = i.server WHERE fts MATCH ?1 ORDER BY rank",
    )?;
    let mut rows = st.query(params![q, serde_json::to_string(sources).expect("profile ids are strings")])?;
    let mut left = Undecodable::new("search");
    while let Some(r) = rows.next()? {
        let member = r.get::<_, i64>(4)? as usize;
        if left.kept(kept[member].keep(r, limit))? == Some(true) {
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }
    Ok(kept)
}

/// How many candidates of a kind are weighed for each one kept.
const CANDIDATES: usize = 4;

/// The rows of each kind that match, by how well (lower is better).
#[derive(Clone, Default)]
struct SearchHits {
    kinds: [Vec<(f64, i64)>; 3],
}

impl SearchHits {
    fn is_empty(&self) -> bool {
        self.kinds.iter().all(Vec::is_empty)
    }

    /// True only on the row that fills the last kind.
    fn keep(&mut self, r: &rusqlite::Row, limit: u32) -> rusqlite::Result<bool> {
        let kind: i64 = r.get(1)?;
        let most = limit as usize * CANDIDATES;
        let Some(rows) = self.kinds.get_mut(kind as usize).filter(|k| k.len() < most) else { return Ok(false) };
        // Text alone cannot tell the song everyone means from one that repeats its words.
        let plays = r.get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0).max(0);
        rows.push((r.get::<_, f64>(2)? - f64::from((plays + 1).ilog2().min(8)) / 2.0, r.get(0)?));
        Ok(rows.len() == most && self.kinds.iter().all(|k| k.len() == most))
    }

    fn load(self, c: &Connection, limit: u32) -> rusqlite::Result<SearchResult> {
        let [artists, albums, songs] = self.kinds.map(|mut rows| {
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            rows.into_iter().take(limit as usize).map(|(_, rowid)| rowid).collect::<Vec<i64>>()
        });
        Ok(SearchResult {
            artists: load(c, items::LOAD_ARTIST, &artists, items::artist)?,
            albums: load(c, items::LOAD_ALBUM, &albums, items::album)?,
            songs: load(c, items::LOAD_SONG, &songs, items::song)?,
            playlists: Vec::new(),
        })
    }
}

/// The items at `rowids`, in that order, read by `sql` and `read`.
fn load<T>(c: &Connection, sql: &str, rowids: &[i64], read: fn(&rusqlite::Row, usize) -> rusqlite::Result<T>) -> rusqlite::Result<Vec<T>> {
    if rowids.is_empty() {
        return Ok(Vec::new());
    }
    let mut st = c.prepare_cached(sql)?;
    decoded(rowids.iter().map(|rowid| st.query_row([rowid], |r| read(r, 0))), "search")
}

pub fn count(c: &Connection, kind: ItemKind) -> rusqlite::Result<u32> {
    if kind == ItemKind::Song {
        if let Some((count, _, _)) = kv_get(c, SONG_REVISION)?.as_deref().and_then(song_bounds) {
            return Ok(count);
        }
    }
    c.prepare_cached("SELECT count(*) FROM items WHERE server=sid() AND kind=?1")?.query_row([kind], |r| r.get(0))
}

/// Drops what came from the server account: the index, cached reads, queued writes, the saved queue and
/// the account's play history; for local files, what the scans kept of them and their seals.
pub fn clear_library(c: &Connection) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    // Neither a queued delete nor a direct request still awaiting a reply should leave
    // the old link for the new account's playlist of the same ID.
    tx.execute(
        "DELETE FROM imported_playlists WHERE server=sid() AND mixed=0 AND (
             json_array(json_array('id', id)) IN (SELECT params FROM pending WHERE server=sid() AND endpoint='deletePlaylist')
             OR id IN (SELECT value FROM kv WHERE server=sid() AND key GLOB 'import.deleting.*'))",
        [],
    )?;
    tx.execute("DELETE FROM kv WHERE server=sid() AND key GLOB 'import.deleting.*'", [])?;
    tx.execute_batch(
        "DELETE FROM fts WHERE rowid IN (SELECT rowid FROM items WHERE server=sid()); DELETE FROM items WHERE server=sid();
         DELETE FROM cache WHERE server=sid(); DELETE FROM pending WHERE server=sid(); DELETE FROM kv WHERE server=sid() AND key IN ('pending.unsure', 'queue', 'queue_place', 'queue_previous', 'queue_previous_songs', 'mix_draws', 'discover_learned', 'index.synced_state', 'index.state_checked_ms', 'index.plugin_scope');
         DELETE FROM queue_songs WHERE server=sid();
         DELETE FROM server_plays WHERE server=sid(); DELETE FROM local_files WHERE server=sid(); DELETE FROM local_sealed WHERE server=sid();",
    )?;
    songs_changed(&tx, None)?;
    tx.commit()
}

fn source_group_song(from: &str, song: &mut serde_json::Value) {
    let Some(song) = song.as_object_mut().filter(|s| !s.contains_key("source")) else { return };
    song.insert("source".into(), from.into());
    if let Some(serde_json::Value::String(cover)) = song.get_mut("coverArt") {
        *cover = ItemKey { source: Some(from.into()), id: std::mem::take(cover) }.text().into_owned();
    }
}

fn group_song_text(from: &str, song: String) -> String {
    serde_json::from_str::<serde_json::Value>(&song).map_or(song, |mut v| {
        source_group_song(from, &mut v);
        v.to_string()
    })
}

/// Copy the library's saved queue into a newly active group. Keep row ids,
/// including separate occurrences of the same track, and the matching position.
pub fn copy_group_queue(tx: &Connection, from: &str, group: &str) -> rusqlite::Result<()> {
    // An app which has only added profiles has no library tables yet.
    if !has_table(tx, "kv")? { return Ok(()) }
    for key in ["queue", "queue_previous", "queue_previous_songs"] {
        let queue: Option<String> = tx.query_row("SELECT value FROM kv WHERE server=?1 AND key=?2", [from, key], |r| r.get(0)).optional()?;
        let Some(queue) = queue else { continue };
        let mut v = serde_json::from_str::<serde_json::Value>(&queue).unwrap_or_default();
        if key == "queue_previous" {
            let Some(header) = v.as_object_mut() else { continue };
            header.insert("account".into(), format!("group:{group}").into());
            if let Some(counts) = header.get_mut("songs").and_then(serde_json::Value::as_array_mut) {
                for source in counts.iter_mut().filter_map(|pair| pair.get_mut(0)).filter(|s| s.is_null()) {
                    *source = from.into();
                }
            }
            if let Some(covers) = header.get_mut("covers").and_then(serde_json::Value::as_array_mut) {
                for cover in covers.iter_mut().filter_map(serde_json::Value::as_object_mut) {
                    if cover.get("source").is_none_or(|s| s.is_null()) {
                        cover.insert("source".into(), from.into());
                        if let Some(serde_json::Value::String(art)) = cover.get_mut("cover_art") {
                            *art = ItemKey { source: Some(from.into()), id: std::mem::take(art) }.text().into_owned();
                        }
                    }
                }
            }
        } else {
            if let Some(songs) = v.get_mut("songs").and_then(serde_json::Value::as_array_mut) {
                songs.iter_mut().for_each(|s| source_group_song(from, s));
            }
            if let Some(origin) = v.get_mut("origin") {
                if let Ok(mut page) = serde_json::from_value::<PageOrigin>(origin.clone()) {
                    if page.kind.of_item() && page.source.is_none() {
                        page.source = Some(from.into());
                        *origin = serde_json::json!(page);
                    }
                }
            }
            if let Some(given) = v.get_mut("given").and_then(serde_json::Value::as_array_mut) {
                for key in given {
                    if let Some(id) = key.as_str() {
                        let mut item = ItemKey::from_text(id);
                        item.source.get_or_insert_with(|| from.into());
                        *key = item.text().into_owned().into();
                    }
                }
            }
        }
        tx.execute("INSERT OR REPLACE INTO kv(server, key, value) VALUES(?1, ?2, ?3)", params![group, key, v.to_string()])?;
    }
    tx.execute("INSERT OR REPLACE INTO kv(server, key, value) SELECT ?2, key, value FROM kv WHERE server=?1 AND key='queue_place'", params![from, group])?;
    let queued: Vec<(i64, String)> = {
        let mut st = tx.prepare("SELECT id, song FROM queue_songs WHERE server=?1")?;
        let rows = st.query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?;
        decoded(rows, "the queue's songs")?
    };
    tx.execute("DELETE FROM queue_songs WHERE server=?1", [group])?;
    for (id, song) in queued {
        tx.execute("INSERT INTO queue_songs(server, id, song) VALUES(?1, ?2, ?3)", params![group, id, group_song_text(from, song)])?;
    }
    tx.execute("INSERT OR REPLACE INTO kv(server, key, value) VALUES(?1, 'server', ?2)", params![group, format!("group:{group}")])?;
    Ok(())
}

/// What a profile that merged others in as its sources (1.2.1) kept of listening, moved to the group it
/// became (`settings::grouped`), which reads them under its own id: its saved queue and place, the
/// playlists of nori's own and the smart ones, the plays waiting for its scrobbling accounts; its
/// searches and the lyric timings it set are the group's too. A group holds no songs of its own, so
/// each song kept there that was the profile's own now names the profile as its source, as does its
/// cover (`Keyed::of_source`). The group is marked as served, so opening it keeps them. In the
/// caller's transaction, the one that stores the profile as a group.
pub fn rows_grouped(tx: &Connection, from: &str, group: &str) -> rusqlite::Result<()> {
    tx.execute_batch(SCHEMA)?;
    copy_group_queue(tx, from, group)?;
    tx.execute("DELETE FROM kv WHERE server=?1 AND key IN ('queue', 'queue_place', 'queue_previous', 'queue_previous_songs')", [from])?;
    tx.execute("DELETE FROM queue_songs WHERE server=?1", [from])?;
    tx.execute("UPDATE OR REPLACE mixed_playlists SET server=?2 WHERE server=?1", params![from, group])?;
    let songs: Vec<(String, i64, String)> = {
        let mut st = tx.prepare("SELECT playlist, at, song FROM mixed_playlist_songs WHERE server=?1")?;
        let rows = st.query_map([from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        decoded(rows, "nori's playlists")?
    };
    tx.execute("DELETE FROM mixed_playlist_songs WHERE server=?1", [from])?;
    for (playlist, at, song) in songs {
        tx.execute("INSERT OR REPLACE INTO mixed_playlist_songs(server, playlist, at, song) VALUES(?1, ?2, ?3, ?4)", params![group, playlist, at, group_song_text(from, song)])?;
    }
    tx.execute("UPDATE OR REPLACE smart_playlists SET server=?2 WHERE server=?1", params![from, group])?;
    tx.execute("UPDATE scrobbles_waiting SET server=?2 WHERE server=?1", params![from, group])?;
    // A timing is kept under the song's key, which names the profile in the group (`lyrics_timing:<key>:<hash>`).
    let timings: Vec<(String, String)> = {
        let mut st = tx.prepare("SELECT key, value FROM kv WHERE server=?1 AND key >= 'lyrics_timing:' AND key < 'lyrics_timing;'")?;
        let rows = st.query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?;
        decoded(rows, "lyric timings")?
    };
    for (key, value) in timings {
        let Some((song, hash)) = key["lyrics_timing:".len()..].rsplit_once(':') else { continue };
        let song = ItemKey::from_text(song);
        let song = ItemKey { source: song.source.or_else(|| Some(from.into())), id: song.id };
        tx.execute("INSERT OR IGNORE INTO kv(server, key, value) VALUES(?1, ?2, ?3)", params![group, format!("lyrics_timing:{}:{hash}", song.text()), value])?;
    }
    tx.execute("INSERT OR IGNORE INTO searches(server, query, ts) SELECT ?2, query, ts FROM searches WHERE server=?1", params![from, group]).map(drop)
}

pub fn kv_get(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached("SELECT value FROM kv WHERE server=sid() AND key=?1")?.query_row([key], |r| r.get(0)).optional()
}

pub fn kv_put(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO kv(server, key, value) VALUES(sid(), ?1, ?2)")?.execute(params![key, value]).map(|_| ())
}

pub fn kv_delete(c: &Connection, key: &str) -> rusqlite::Result<()> {
    c.prepare_cached("DELETE FROM kv WHERE server=sid() AND key=?1")?.execute([key]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(c: &mut Connection, id: &str, title: &str) {
        let s: Song = serde_json::from_str(&format!(r#"{{"id":"{id}","title":"{title}"}}"#)).unwrap();
        index(c, &[], &[], &[s]).unwrap();
    }

    /// Where the transaction test is: the other write found the database held, the transaction
    /// committed, the other write ended.
    #[derive(Default)]
    struct Turn {
        at: std::sync::Mutex<Steps>,
        moved: std::sync::Condvar,
    }

    #[derive(Default)]
    struct Steps {
        held: bool,
        committed: bool,
        ended: bool,
    }

    impl Turn {
        fn mark(&self, step: impl FnOnce(&mut Steps)) {
            step(&mut self.at.lock().unwrap());
            self.moved.notify_all();
        }

        /// Waits until `done`, STUCK at most; the steps then.
        fn until(&self, done: impl Fn(&Steps) -> bool) -> std::sync::MutexGuard<'_, Steps> {
            self.moved.wait_timeout_while(self.at.lock().unwrap(), nori_testdir::STUCK, |s| !done(s)).unwrap().0
        }
    }

    thread_local! {
        /// The transaction test's turn, on the other write's thread (a busy handler takes no state).
        static OTHERS_TURN: std::cell::RefCell<Option<std::sync::Arc<Turn>>> = const { std::cell::RefCell::new(None) };
    }

    /// The other connection's busy handler: says it waits, then tries again once the transaction committed.
    fn after_the_transaction(_: i32) -> bool {
        let turn = OTHERS_TURN.with_borrow(|t| t.clone()).expect("the test's turn");
        turn.mark(|s| s.held = true);
        let committed = turn.until(|s| s.committed).committed;
        committed
    }

    /// A transaction that reads before it writes holds the database from its start: another
    /// connection's write waits for it, rather than making its own write fail as "database is locked".
    #[test]
    fn a_transaction_is_not_refused_by_a_write_meanwhile() {
        let dir = nori_testdir::TempDir::new("db-busy");
        let path = dir.join("busy.db").to_string_lossy().into_owned();
        let mut a = open(&path, "s").unwrap();
        let b = open(&path, "s").unwrap();
        // The app's own wait, replaced below by one the test steers.
        assert_eq!(b.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0)).unwrap(), 5000);
        b.busy_handler(Some(after_the_transaction)).unwrap();
        let tx = a.transaction().unwrap();
        let n: i64 = tx.query_row("SELECT count(*) FROM kv", [], |r| r.get(0)).unwrap();
        let turn = std::sync::Arc::new(Turn::default());
        let others = turn.clone();
        let other = std::thread::spawn(move || {
            OTHERS_TURN.set(Some(others.clone()));
            let r = b.execute("INSERT INTO kv VALUES('s','b','1')", []);
            others.mark(|s| s.ended = true);
            r
        });
        let waited = turn.until(|s| s.held || s.ended).held;
        assert!(waited, "the other write went ahead of the transaction");
        tx.execute("INSERT INTO kv VALUES('s','a',?1)", [n.to_string()]).unwrap();
        tx.commit().unwrap();
        turn.mark(|s| s.committed = true);
        assert_eq!(other.join().unwrap().unwrap(), 1, "the other write lands after");
    }

    #[test]
    fn natural_order() {
        let mut titles = ["#10", "track 2", "#2", "B", "Track 10", "a", "#1", "", "#01b", "a1", "A01"];
        titles.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(titles, ["", "#1", "#01b", "#2", "#10", "a", "a1", "A01", "B", "track 2", "Track 10"]);
        let mut mixed = ["Éclair", "eclair", "zebra", "émile", "Zoë", "zoe", "ÄB", "äa", "Ab"];
        mixed.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(mixed, ["Ab", "eclair", "zebra", "zoe", "Zoë", "äa", "ÄB", "Éclair", "émile"]);
        // A number of 300 digits after one of 254, and a character whose lowercase is two.
        let (short, long) = ("9".repeat(254), "1".repeat(300));
        assert_eq!(natural_cmp(&short, &long), std::cmp::Ordering::Less);
        assert_eq!(natural_cmp("\u{130}z", "iz"), std::cmp::Ordering::Greater);
        for (a, b) in [("#2", "#10"), ("a1", "A01"), ("ÄB", "äa"), (short.as_str(), long.as_str())] {
            assert_eq!(natural_key(a).cmp(&natural_key(b)), natural_cmp(a, b), "{a} against {b}");
        }
    }

    /// The seals a local profile's index alone held (1.2.1) are kept apart from it, once; a server
    /// account's stay the server's.
    #[test]
    fn a_local_profiles_seals_move_out_of_the_index() {
        let dir = nori_testdir::TempDir::new("db-local-seals");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let sealed = |c: &Connection| -> Vec<(String, i64, String)> {
            c.prepare("SELECT server, kind, id FROM local_sealed ORDER BY server, kind").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        {
            let c = open(&path, "l").unwrap();
            c.execute_batch(
                "INSERT INTO local_files(server, path, size, modified, added) VALUES('l', '/m/a.flac', 1, 1, 1);
                 INSERT INTO items(server, kind, id, title, starred) VALUES('l', 2, 'local-1', 'A', 1), ('l', 2, 'local-2', 'B', 0), ('l', 1, 'local-al-1', NULL, 1), ('home', 2, 's1', 'C', 1);
                 DROP TABLE local_sealed;",
            )
            .unwrap();
        }
        let c = open(&path, "l").unwrap();
        assert_eq!(sealed(&c), [("l".to_string(), 1, "local-al-1".to_string()), ("l".to_string(), 2, "local-1".to_string())]);
        // Taken off since: the index's seal, still there, does not bring it back.
        c.execute("DELETE FROM local_sealed WHERE id='local-1'", []).unwrap();
        assert_eq!(sealed(&open(&path, "l").unwrap()).len(), 1);
    }

    #[test]
    fn migrations() {
        let dir = nori_testdir::TempDir::new("db-old");
        let path = dir.join("old.db").to_string_lossy().into_owned();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE track_analysis(server TEXT NOT NULL, song_id TEXT NOT NULL, bpm REAL NOT NULL, PRIMARY KEY(server, song_id)) WITHOUT ROWID; INSERT INTO track_analysis VALUES('s','a',120);").unwrap();
        }
        let c = open(&path, "s").unwrap();
        let cols: Vec<String> = c.prepare("PRAGMA table_info(track_analysis)").unwrap().query_map([], |r| r.get::<_, String>(1)).unwrap().map(|c| c.unwrap()).collect();
        assert!(cols.iter().any(|c| c == "outro_grid_source"));
        let rows: i64 = c.query_row("SELECT count(*) FROM track_analysis", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);

        // An analysis table from before the last drop, the singing's start and end and the steady ends, with the
        // voice-band shares, keeps its rows and loses the shares (a row written without them goes in).
        let dir = nori_testdir::TempDir::new("db-last-drop");
        let path = dir.join("drop.db").to_string_lossy().into_owned();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE track_analysis(server TEXT NOT NULL, song_id TEXT NOT NULL, analysis_version INTEGER NOT NULL, duration_ms INTEGER NOT NULL, bpm REAL NOT NULL, bpm_confidence REAL NOT NULL, beat_offset_ms REAL NOT NULL, stability REAL NOT NULL, downbeat_phase INTEGER NOT NULL, downbeat_confidence REAL NOT NULL, lufs REAL NOT NULL, key INTEGER NOT NULL, key_confidence REAL NOT NULL, silence_start_ms INTEGER NOT NULL, silence_end_ms INTEGER NOT NULL, mixramp_start_ms INTEGER NOT NULL, mixramp_end_ms INTEGER NOT NULL, intro_end_ms INTEGER NOT NULL, outro_start_ms INTEGER NOT NULL, outro_vocal REAL NOT NULL, intro_vocal REAL NOT NULL, outro_centroid REAL NOT NULL, intro_centroid REAL NOT NULL, outro_bpm REAL NOT NULL, outro_bpm_confidence REAL NOT NULL, outro_beat_offset_ms REAL NOT NULL, outro_stability REAL NOT NULL, outro_downbeat_phase INTEGER NOT NULL, intro_bpm REAL NOT NULL, intro_bpm_confidence REAL NOT NULL, intro_beat_offset_ms REAL NOT NULL, intro_stability REAL NOT NULL, intro_downbeat_phase INTEGER NOT NULL, beats_per_bar INTEGER NOT NULL DEFAULT 0, drop_ms INTEGER NOT NULL DEFAULT 0, drop_runup_vocal REAL NOT NULL DEFAULT 0, drop_vocal REAL NOT NULL DEFAULT 0, exit_ms INTEGER NOT NULL DEFAULT 0, gap_ms INTEGER NOT NULL DEFAULT 0, gap_end_ms INTEGER NOT NULL DEFAULT 0, exit_vocal REAL NOT NULL DEFAULT 0, drop_runup_tonal_db REAL NOT NULL DEFAULT 0, intro_beats_per_bar INTEGER NOT NULL DEFAULT 0, outro_beats_per_bar INTEGER NOT NULL DEFAULT 0, intro_grid_source INTEGER NOT NULL DEFAULT 0, outro_grid_source INTEGER NOT NULL DEFAULT 0, analysed_ms INTEGER NOT NULL, PRIMARY KEY(server, song_id)) WITHOUT ROWID; INSERT INTO track_analysis(server, song_id, analysis_version, duration_ms, bpm, bpm_confidence, beat_offset_ms, stability, downbeat_phase, downbeat_confidence, lufs, key, key_confidence, silence_start_ms, silence_end_ms, mixramp_start_ms, mixramp_end_ms, intro_end_ms, outro_start_ms, outro_vocal, intro_vocal, outro_centroid, intro_centroid, outro_bpm, outro_bpm_confidence, outro_beat_offset_ms, outro_stability, outro_downbeat_phase, intro_bpm, intro_bpm_confidence, intro_beat_offset_ms, intro_stability, intro_downbeat_phase, analysed_ms) VALUES('s','a',13,1,120,1,0,1,0,1,-9,0,1,0,0,0,0,0,0,0.5,0.5,0,0,0,0,0,0,0,0,0,0,0,0,0);").unwrap();
        }
        let c = open(&path, "s").unwrap();
        let (rows, last): (i64, i64) = c.query_row("SELECT count(*), sum(last_drop_ms) + sum(vocal_start_ms) + sum(vocal_end_ms) + sum(steady_intro_ms) + sum(intro_grid_from_ms) + sum(intro_grid_to_ms) + sum(outro_grid_from_ms) + sum(outro_grid_to_ms) FROM track_analysis", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((rows, last), (1, 0));
        let cols: Vec<String> = c.prepare("PRAGMA table_info(track_analysis)").unwrap().query_map([], |r| r.get::<_, String>(1)).unwrap().map(|c| c.unwrap()).collect();
        assert!(!cols.iter().any(|c| c.ends_with("_vocal") || c.starts_with("steady_e")), "{cols:?}");
        c.execute_batch("INSERT INTO track_analysis(server, song_id, analysis_version, duration_ms, bpm, bpm_confidence, beat_offset_ms, stability, downbeat_phase, downbeat_confidence, lufs, key, key_confidence, silence_start_ms, silence_end_ms, mixramp_start_ms, mixramp_end_ms, intro_end_ms, outro_start_ms, outro_centroid, intro_centroid, outro_bpm, outro_bpm_confidence, outro_beat_offset_ms, outro_stability, outro_downbeat_phase, intro_bpm, intro_bpm_confidence, intro_beat_offset_ms, intro_stability, intro_downbeat_phase, analysed_ms) VALUES('s','b',17,1,120,1,0,1,0,1,-9,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0);").unwrap();

        // Queued writes from before the replay bookkeeping count as queued now, untried.
        let dir = nori_testdir::TempDir::new("db-pending");
        let path = dir.join("pending.db").to_string_lossy().into_owned();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE pending(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, endpoint TEXT NOT NULL, params TEXT NOT NULL); INSERT INTO pending VALUES(1,'s','star','[]');").unwrap();
        }
        let before = now_ms();
        let c = open(&path, "s").unwrap();
        let (queued, tries): (i64, i64) = c.query_row("SELECT queued_ms, tries FROM pending", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(queued >= before && tries == 0);

        // Old lyrics keys are dropped for this server only.
        let dir = nori_testdir::TempDir::new("db-lyrics");
        let path = dir.join("lyrics.db").to_string_lossy().into_owned();
        {
            let c = open(&path, "s").unwrap();
            c.execute_batch(
                "INSERT INTO cache VALUES('s','lrclib2|a',x'00',0), ('s','lrclib3|a',x'00',0), ('s','lrclib2',x'00',0), ('t','lrclib2|a',x'00',0);",
            )
            .unwrap();
        }
        let c = open(&path, "s").unwrap();
        let keys: Vec<(String, String)> = c.prepare("SELECT server, key FROM cache ORDER BY server, key").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        let kept = |s: &str, k: &str| (s.to_string(), k.to_string());
        assert_eq!(keys, [kept("s", "lrclib2"), kept("s", "lrclib3|a"), kept("t", "lrclib2|a")]);

        // The song sort indexes from before the natural order give way to it.
        let dir = nori_testdir::TempDir::new("db-sort");
        let path = dir.join("sort.db").to_string_lossy().into_owned();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE items(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, UNIQUE(server, kind, id)); CREATE INDEX items_title ON items(server, json_extract(json,'$.title') COLLATE NOCASE) WHERE kind=2; CREATE INDEX items_album ON items(server, json_extract(json,'$.album') COLLATE NOCASE) WHERE kind=2;").unwrap();
        }
        let c = open(&path, "s").unwrap();
        let indexes: Vec<String> = c.prepare("SELECT name FROM sqlite_master WHERE type='index' AND name LIKE 'items_title%'").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(indexes, ["items_title_key"]);
        let schema = |c: &Connection| c.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0)).unwrap();
        let column: String = c.query_row("SELECT name FROM pragma_index_info('items_album') WHERE seqno=1", [], |r| r.get(0)).unwrap();
        assert_eq!(column, "album_id");
        let before = schema(&c);
        let reopened = open(&path, "other").unwrap();
        assert_eq!(schema(&reopened), before, "opening another profile must not rebuild indexes");
    }

    /// A profile reads its other sources' rows with its own once told of them, each row saying its source;
    /// a profile of one source reads only its own.
    #[test]
    fn a_profile_reads_its_sources_rows_with_their_source() {
        let dir = nori_testdir::TempDir::new("db-sources");
        let path = dir.join("nori.db").display().to_string();
        let (mut home, mut yt) = (open(&path, "home").unwrap(), open(&path, "yt").unwrap());
        song(&mut home, "a", "Airbag");
        song(&mut yt, "b", "Bones");
        let read = |c: &Connection| -> Vec<(String, Option<String>)> {
            let sql = format!("SELECT {} FROM items i WHERE i.server {IN_PROFILE} AND i.kind=2 ORDER BY i.id", items::SONG);
            c.prepare(&sql).unwrap().query_map([], |r| items::song(r, 0)).unwrap().map(|s| s.map(|s| (s.id, s.source)).unwrap()).collect()
        };
        assert_eq!(read(&home), [("a".to_string(), None)]);
        source_read(&home, "yt", false).unwrap();
        assert_eq!(read(&home), [("a".to_string(), None), ("b".to_string(), Some("yt".to_string()))]);
        assert_eq!(read(&yt), [("b".to_string(), None)], "the source's own connection reads its rows as its own");
    }

    /// A source's song read by the profile has a cover that names the source, the profile's own keeps
    /// its cover's id, and a download of the source's song keeps the cover's own id in its row and
    /// reads back as it was written.
    #[test]
    fn a_sources_cover_names_the_source_and_its_row_keeps_the_id() {
        let dir = nori_testdir::TempDir::new("db-source-covers");
        let path = dir.join("nori.db").display().to_string();
        let (mut home, mut yt) = (open(&path, "home").unwrap(), open(&path, "yt").unwrap());
        let covered = |id: &str| -> Song { serde_json::from_str(&format!(r#"{{"id":"{id}","title":"{id}","coverArt":"al-1"}}"#)).unwrap() };
        index(&mut home, &[], &[], &[covered("a")]).unwrap();
        index(&mut yt, &[], &[], &[covered("b")]).unwrap();
        source_read(&home, "yt", false).unwrap();
        let read = |sql: String| -> Vec<(String, Option<String>)> {
            home.prepare(&sql).unwrap().query_map([], |r| items::song(r, 0)).unwrap().map(|s| s.map(|s| (s.id, s.cover_art)).unwrap()).collect()
        };
        let theirs = Some(format!("al-1{}yt", nori_model::ItemKey::SOURCE_MARK));
        let indexed = read(format!("SELECT {} FROM items i WHERE i.server {IN_PROFILE} AND i.kind=2 ORDER BY i.id", items::SONG));
        assert_eq!(indexed, [("a".to_string(), Some("al-1".to_string())), ("b".to_string(), theirs.clone())]);

        let song = home.prepare(&format!("SELECT {} FROM items i WHERE i.id='b'", items::SONG)).unwrap().query_row([], |r| items::song(r, 0)).unwrap();
        home.execute(&items::add_download_sql(), rusqlite::params_from_iter(items::download_params(&song, 1, None))).unwrap();
        let kept: String = home.query_row("SELECT cover_art FROM downloads WHERE server='yt' AND id='b'", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, "al-1", "the row keeps the cover's own id");
        assert_eq!(read(format!("SELECT {} FROM downloads i", items::SONG)), [("b".to_string(), theirs)]);
    }

    /// Profiles found to be one account: what the user did in either is in the one left.
    #[test]
    fn a_merged_profile_hands_over_what_the_user_did_in_it() {
        let dir = nori_testdir::TempDir::new("nori-merge");
        let mut c = open(dir.join("nori.db").to_str().unwrap(), "old").unwrap();
        c.execute_batch(
            r#"INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('old','s',1,1,1,1,0,0,0), ('new','s',2,1,1,1,0,0,0);
               INSERT INTO song_stats VALUES('old','s',2,1,5,10,1.5), ('new','s',3,0,4,20,2), ('old','t',1,0,1,1,0);
               INSERT INTO searches VALUES('old','blue',1), ('new','blue',2);
               INSERT INTO mixed_playlists VALUES('old','1','Old',1), ('new','1','New',1), ('old','2-ABC','Mix',1);
               INSERT INTO mixed_playlist_songs VALUES('old','1',0,'a'), ('new','1',0,'b'), ('old','2-ABC',0,'c');
               INSERT INTO imported_playlists VALUES('old',1,'1','link','[]',0), ('old',0,'1','other','[]',0), ('old',1,'2-ABC','mix','[]',0);
               INSERT INTO cache(server, key, body, ts) VALUES('old','home',x'00',1);"#,
        )
        .unwrap();
        assert!(!merge_server(&mut c, "old", "new").unwrap(), "a cached page is no file");
        let one = |sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(one("SELECT count(*) || '' FROM plays WHERE server='new'"), "2");
        let sql = "SELECT song_id, plays, skips, last_played_ms, heard_ms_total, taste FROM song_stats WHERE server='new' ORDER BY song_id";
        let stats: Vec<(String, i64, i64, i64, i64, f64)> = c.prepare(sql).unwrap().query_map([], |r| r.try_into()).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(stats, [("s".into(), 5, 1, 5, 30, 3.5), ("t".into(), 1, 0, 1, 1, 0.0)]);
        assert_eq!(one("SELECT group_concat(ts) || '' FROM searches WHERE server='new'"), "2");
        assert_eq!(one("SELECT group_concat(p.id || '/' || p.name || '/' || s.song ORDER BY p.id)
                        FROM mixed_playlists p JOIN mixed_playlist_songs s ON s.server=p.server AND s.playlist=p.id WHERE p.server='new'"),
                   "1/New/b,2/Old/a,2-ABC/Mix/c");
        assert_eq!(one("SELECT group_concat(id || '/' || link ORDER BY mixed, id) FROM imported_playlists WHERE server='new'"), "1/other,2/link,2-ABC/mix");
        c.execute("INSERT INTO downloads(server, id, ts, done) VALUES('old', 's', 1, 0)", []).unwrap();
        assert!(merge_server(&mut c, "old", "new").unwrap(), "a download, whole or in part, stays reachable");
    }

    #[test]
    fn servers_isolated_and_forgotten() {
        let dir = nori_testdir::TempDir::new("one-db");
        let path = dir.join("nori.db").display().to_string();

        let mut def = open(&path, "default").unwrap();
        let mut x1 = open(&path, "x1").unwrap();
        song(&mut def, "a1", "Airbag");
        song(&mut x1, "b1", "Bones");
        assert_eq!(search(&def, "airbag", 10).unwrap().songs.len(), 1);
        assert!(search(&def, "bones", 10).unwrap().songs.is_empty());
        assert_eq!(search(&x1, "bones", 10).unwrap().songs[0].id, "b1");

        forget_server(&def, "x1").unwrap();
        assert!(search(&x1, "bones", 10).unwrap().songs.is_empty());
        assert_eq!(search(&def, "airbag", 10).unwrap().songs.len(), 1);
        drop((def, x1));
        assert_eq!(search(&open(&path, "default").unwrap(), "airbag", 10).unwrap().songs.len(), 1, "persisted");
    }

    fn full_song() -> Song {
        Song {
            id: "s1".into(),
            title: "Teardrop".into(),
            album: "Mezzanine".into(),
            artist: "Massive Attack".into(),
            album_id: Some("al1".into()),
            artist_id: Some("ar1".into()),
            cover_art: Some("c1".into()),
            duration: 329,
            track: 3,
            disc_number: 1,
            year: 1998,
            genre: Some("Trip Hop".into()),
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 900,
            size: 40_000_000_000,
            sampling_rate: 44_100,
            bit_depth: 16,
            user_rating: 5,
            starred: true,
            replay_gain: Some(ReplayGain { track_gain: Some(-6.5), album_peak: Some(0.98), ..ReplayGain::default() }),
            artists: vec![ArtistRef { id: "ar1".into(), name: "Massive Attack".into() }, ArtistRef { id: "ar2".into(), name: "Elizabeth Fraser".into() }],
            created: Some("2020-01-01T00:00:00Z".into()),
            play_count: 12,
            played: Some("2026-01-01T00:00:00Z".into()),
            path: Some("m/t.flac".into()),
            explicit_status: ExplicitStatus::Clean,
            channel_count: 2,
            music_brainz_id: Some("mb".into()),
            bpm: 77,
            comment: Some("a note".into()),
            ..Song::default()
        }
        .dressed()
    }

    fn full_album() -> Album {
        Album {
            id: "al1".into(),
            name: "Mezzanine".into(),
            artist: "Massive Attack".into(),
            artist_id: Some("ar1".into()),
            cover_art: Some("c1".into()),
            song_count: 11,
            duration: 3800,
            year: 1998,
            genre: Some("Trip Hop".into()),
            starred: true,
            release_types: vec!["Album".into(), "Remastered".into()],
            is_compilation: true,
            user_rating: 4,
            play_count: 3,
            created: Some("2020".into()),
            explicit_status: ExplicitStatus::Explicit,
            music_brainz_id: Some("mb".into()),
            release_date: Some(ReleaseDate { year: 2019, month: Some(11), day: None }),
            original_release_date: Some(ReleaseDate { year: 1998, month: Some(4), day: Some(20) }),
            ..Album::default()
        }
        .dressed()
    }

    fn full_artist() -> Artist {
        Artist { id: "ar1".into(), name: "Massive Attack".into(), cover_art: Some("c".into()), artist_image_url: Some("u".into()), album_count: Some(5), starred: true, is_external: false, ..Default::default() }
    }

    #[test]
    fn every_field_comes_back_from_its_column() {
        let mut c = open("", "s").unwrap();
        let bare = Song { id: "s2".into(), title: "Angel".into(), ..Song::default() }.dressed();
        let (song, album, artist) = (full_song(), full_album(), full_artist());
        index(&mut c, std::slice::from_ref(&artist), std::slice::from_ref(&album), &[song.clone(), bare.clone()]).unwrap();
        let r = search(&c, "massive", 5).unwrap();
        assert_eq!(r.songs, [song]);
        assert_eq!(r.albums, [album]);
        assert_eq!(r.artists, [artist]);
        assert_eq!(search(&c, "angel", 5).unwrap().songs, [bare]);
    }

    #[test]
    fn a_sync_that_changes_nothing_writes_nothing() {
        let mut c = open("", "s").unwrap();
        let bare = Song { id: "s2".into(), title: "Angel".into(), ..Song::default() }.dressed();
        let (song, album, artist) = (full_song(), full_album(), full_artist());
        let sync = |c: &mut Connection, songs: &[Song]| index(c, std::slice::from_ref(&artist), std::slice::from_ref(&album), songs).unwrap();
        sync(&mut c, &[song.clone(), bare.clone()]);
        let before = c.total_changes();
        sync(&mut c, &[song.clone(), bare.clone()]);
        assert_eq!(c.total_changes() - before, 0, "nothing written again");
        sync(&mut c, &[song, Song { title: "Angels".into(), ..bare }]);
        assert!(c.total_changes() > before, "a changed song is written");
        assert_eq!(search(&c, "angels", 5).unwrap().songs.len(), 1);
        let key: Vec<u8> = c.query_row("SELECT title_key FROM items WHERE id='s2'", [], |r| r.get(0)).unwrap();
        assert_eq!(key, natural_key("Angels"));
    }

    #[test]
    fn bulk_sync_handles_unchanged_updates_inserts_and_duplicates() {
        let mut c = open("", "s").unwrap();
        let make = |n: usize, plays: u32| -> Vec<Song> {
            (0..n).map(|i| Song { id: format!("s{i}"), title: format!("Track {i}"), artist: "Band".into(), play_count: plays, ..Song::default() }.dressed()).collect()
        };
        let initial = make(80, 0);
        let r1 = index(&mut c, &[], &[], &initial).unwrap();
        assert_eq!(r1.len(), 80);

        // Unchanged bulk sync writes nothing.
        let before = c.total_changes();
        let r2 = index(&mut c, &[], &[], &initial).unwrap();
        assert_eq!(r2, r1);
        assert_eq!(c.total_changes(), before);

        // Mix of unchanged, non-FTS update, FTS update, and new insert.
        let mut next = make(82, 0);
        next[5].play_count = 9;
        next[10].title = "Renamed Ten".into();
        let r3 = index(&mut c, &[], &[], &next).unwrap();
        assert_eq!(r3.len(), 82);
        assert_eq!(&r3[..80], &r1[..80]);
        assert_eq!(search(&c, "Renamed Ten", 5).unwrap().songs[0].id, "s10");
        assert_eq!(search(&c, "Track 5", 5).unwrap().songs.iter().find(|s| s.id == "s5").unwrap().play_count, 9);

        // Duplicate IDs within one batch resolve to the last entry.
        let mut with_dup = make(70, 0);
        with_dup.push(Song { id: "s0".into(), title: "Duplicate Winner".into(), ..Song::default() }.dressed());
        index(&mut c, &[], &[], &with_dup).unwrap();
        assert_eq!(search(&c, "Duplicate Winner", 5).unwrap().songs[0].id, "s0");
    }

    /// A row written again for any change is whole again: its search text and sort keys come back though
    /// only the play count changed, in a small sync and in a large one, and the row keeps its rowid.
    #[test]
    fn a_rewritten_row_gets_its_search_text_and_keys_back() {
        for count in [2, 80] {
            let mut c = open("", "s").unwrap();
            let mut songs: Vec<Song> = (0..count).map(|i| Song { id: format!("s{i}"), title: format!("Track {}", [2, 10][i % 2] + 100 * (i / 2)), ..Song::default() }.dressed()).collect();
            let rows = index(&mut c, &[], &[], &songs).unwrap();
            c.execute("DELETE FROM fts WHERE rowid=?1", [rows[0]]).unwrap();
            c.execute("UPDATE items SET title_key=x'FF' WHERE rowid=?1", [rows[0]]).unwrap();
            songs[0].play_count = 3;
            assert_eq!(index(&mut c, &[], &[], &songs).unwrap(), rows, "{count} songs");
            assert!(search(&c, "track 2", 100).unwrap().songs.iter().any(|s| s.id == "s0" && s.play_count == 3), "{count} songs: found again");
            let order: Vec<String> = c.prepare("SELECT id FROM items WHERE kind=2 AND id IN ('s0', 's1') ORDER BY title_key").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            assert_eq!(order, ["s0", "s1"], "{count} songs: Track 2 before Track 10");
        }
    }

    #[test]
    fn append_bounds_skip_other_profiles_and_expire_on_edits_and_deletions() {
        let dir = nori_testdir::TempDir::new("index-append");
        let path = dir.join("library.db").to_string_lossy().into_owned();
        let mut c = open(&path, "local").unwrap();
        let mut other = open(&path, "server").unwrap();
        let revision = |c: &Connection| kv_get(c, SONG_REVISION).unwrap().unwrap();
        let add = |c: &mut Connection, id: &str, title: &str| {
            index(c, &[], &[], &[Song { id: id.into(), title: title.into(), ..Default::default() }]).unwrap()[0]
        };
        let one = add(&mut c, "one", "One");
        let first = revision(&c);
        add(&mut other, "remote", "Other");
        let two = add(&mut c, "two", "Two");
        assert_eq!(appended_after(&first, &revision(&c)), Some(two - 1));
        let three = add(&mut c, "three", "Three");
        let third = revision(&c);
        assert_eq!(song_bounds(&third), Some((3, one, three)));
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 3);
        assert_eq!(appended_after(&first, &third), Some(one));
        add(&mut c, "one", "Edited");
        let edited = revision(&c);
        assert_eq!(song_bounds(&edited), None);
        assert_eq!(appended_after(&third, &edited), None);
        let four = add(&mut c, "four", "Four");
        assert_eq!(appended_after(&edited, &revision(&c)), Some(four - 1));
        let fourth = revision(&c);
        prune(&mut c, &HashSet::from([one, two])).unwrap();
        add(&mut c, "five", "Five");
        assert_eq!(appended_after(&fourth, &revision(&c)), None);
        assert_eq!(song_bounds(&revision(&c)).unwrap().0, 3);
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 3);

        clear_library(&c).unwrap();
        let a = Song { id: "a".into(), ..Default::default() };
        let b = Song { id: "b".into(), ..Default::default() };
        let ignored = Song { id: "external".into(), is_external: true, ..Default::default() };
        let rows = index(&mut c, &[], &[], &[a.clone(), a.clone(), ignored]).unwrap();
        let more = index(&mut c, &[], &[], &[a, b]).unwrap();
        assert_eq!(song_bounds(&revision(&c)), Some((2, rows[0], more[1])));
        prune(&mut c, &HashSet::from([rows[0]])).unwrap();
        assert_eq!(song_bounds(&revision(&c)).unwrap().0, 1);
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 1);
        kv_delete(&c, SONG_REVISION).unwrap();
        let new = add(&mut c, "new", "New");
        assert_eq!(song_bounds(&revision(&c)), None, "an older index may have uncounted rows");
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 2);
        let kept = HashSet::from([rows[0], new]);
        add(&mut other, "remote2", "Another");
        prune(&mut c, &kept).unwrap();
        let recovered = revision(&c);
        assert_eq!(song_bounds(&recovered), Some((2, rows[0], new)));
        prune(&mut c, &kept).unwrap();
        assert_eq!(revision(&c), recovered);
        let mut bad: SongAppend = serde_json::from_str(&recovered).unwrap();
        bad.totals.as_mut().unwrap().count = u32::MAX;
        bad.save(&c).unwrap();
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 2);
        prune(&mut c, &kept).unwrap();
        assert_eq!(song_bounds(&revision(&c)), Some((2, rows[0], new)));
    }

    #[test]
    fn search_survives_tag_edits_and_reused_rowids_in_both_layouts() {
        for legacy in [false, true] {
            let dir = nori_testdir::TempDir::new("index-search");
            let path = dir.join("search.db").to_string_lossy().into_owned();
            if legacy {
                open_app(&path).unwrap().execute_batch(
                    "CREATE VIRTUAL TABLE fts USING fts5(text, tokenize='unicode61 remove_diacritics 2', prefix='2 3')"
                ).unwrap();
            }
            let mut c = open(&path, "s").unwrap();
            assert_eq!(has_table(&c, "fts_content").unwrap(), legacy);
            let mut song = Song { id: "s1".into(), title: "Rain".into(), artist: "Alice".into(), album: "Spring".into(), ..Song::default() };
            let rows = index(&mut c, &[], &[], std::slice::from_ref(&song)).unwrap();
            assert_eq!(search(&c, "ra ali spr", 5).unwrap().songs.len(), 1);
            song.artist = "Émile".into();
            song.album = "Winter".into();
            index(&mut c, &[], &[], std::slice::from_ref(&song)).unwrap();
            drop(c);

            let mut c = open(&path, "s").unwrap();
            assert!(search(&c, "ali", 5).unwrap().songs.is_empty());
            assert!(search(&c, "spr", 5).unwrap().songs.is_empty());
            assert_eq!(search(&c, "em win", 5).unwrap().songs[0].id, "s1");
            prune(&mut c, &HashSet::new()).unwrap();
            let next = Song { id: "s2".into(), title: "Sunrise".into(), ..Song::default() };
            assert_eq!(index(&mut c, &[], &[], &[next]).unwrap(), rows);
            assert!(search(&c, "ra", 5).unwrap().songs.is_empty());
            assert_eq!(search(&c, "sun", 5).unwrap().songs[0].id, "s2");
            c.execute_batch("INSERT INTO fts(fts) VALUES('integrity-check')").unwrap();
        }
    }

    #[test]
    fn bulk_append_preserves_ids_and_search_across_mixed_pages() {
        let mut c = open("", "s").unwrap();
        let make = |i| Song {
            id: format!("s{i}"), title: format!("Song {i}"), artist: "Band".into(),
            album: "Record".into(), ..Song::default()
        };
        let mut songs: Vec<_> = (0..205).map(make).collect();
        songs[3].path = Some("Disc/3.flac".into());
        songs[3].music_brainz_id = Some("abc".into());
        songs[3].genres = vec!["Jazz".into(), "Bop".into()];
        let first = index(&mut c, &[], &[], &songs).unwrap();
        assert_eq!(first.len(), songs.len());
        let empty: bool = c.query_row("SELECT path IS NULL AND music_brainz_id IS NULL AND genres IS NULL FROM items WHERE id='s103'", [], |r| r.get(0)).unwrap();
        assert!(empty, "a missing field must clear the previous chunk's binding");

        // One all-new chunk, then a collision with a stored ID and another
        // with an earlier song on the same page. Last value wins, in place.
        let mut page: Vec<_> = (205..420).map(make).collect();
        page[143] = Song { title: "Renamed".into(), ..make(3) };
        page[182] = Song { title: "Final".into(), ..make(211) };
        let rows = index(&mut c, &[], &[], &page).unwrap();
        assert_eq!(rows.len(), page.len());
        assert_eq!(rows[143], first[3]);
        assert_eq!(rows[182], rows[6]);
        assert_eq!(search(&c, "renamed", 10).unwrap().songs[0].id, "s3");
        assert_eq!(search(&c, "final", 10).unwrap().songs[0].id, "s211");
        assert!(search(&c, "song 211", 10).unwrap().songs.is_empty());
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 418);
        assert!(song_bounds(&kv_get(&c, SONG_REVISION).unwrap().unwrap()).is_none());
        let mut read = c.prepare("SELECT id FROM items WHERE rowid=?1").unwrap();
        for (row, song) in rows.iter().zip(page) {
            assert_eq!(read.query_row([row], |r| r.get::<_, String>(0)).unwrap(), song.id);
        }
    }

    #[test]
    fn failed_bulk_append_rolls_back_the_whole_page() {
        let mut c = open("", "s").unwrap();
        c.execute_batch("CREATE TEMP TRIGGER stop BEFORE INSERT ON items WHEN new.id='s150' BEGIN SELECT RAISE(ABORT, 'stop'); END;").unwrap();
        let page: Vec<_> = (0..250).map(|i| Song { id: format!("s{i}"), title: format!("Song {i}"), ..Song::default() }).collect();
        let error = index_batch(&mut c, &[], &[], &page, |_, _| panic!("uncommitted page")).unwrap_err();
        assert!(matches!(&error, rusqlite::Error::SqliteFailure(_, Some(message)) if message == "stop"), "{error}");
        assert_eq!(count(&c, ItemKind::Song).unwrap(), 0);
        assert_eq!(c.query_row("SELECT count(*) FROM fts", [], |r| r.get::<_, u32>(0)).unwrap(), 0);
        assert!(kv_get(&c, SONG_REVISION).unwrap().is_none());
    }

    /// Steps of SQLite's virtual machine `index` takes for `songs`.
    fn index_steps(c: &mut Connection, songs: &[Song]) -> (Vec<i64>, u64) {
        let steps = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = steps.clone();
        c.progress_handler(
            64,
            Some(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                false
            }),
        )
        .unwrap();
        let rows = index(c, &[], &[], songs).unwrap();
        c.progress_handler(0, None::<fn() -> bool>).unwrap();
        (rows, steps.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// A sync page costs what its songs do: 64 songs, or a 500-song page with some edited, take as many
    /// steps beside a large library and another profile's as beside a small one. Each profile keeps its own
    /// rows, search and prune.
    #[test]
    fn a_page_costs_what_its_songs_do() {
        let dir = nori_testdir::TempDir::new("db-pages");
        let songs = |range: std::ops::Range<usize>, plays: u32| -> Vec<Song> {
            range.map(|i| Song { id: format!("s{i}"), title: format!("Song {i}"), artist: "Band".into(), play_count: if i % 7 == 0 { plays } else { 0 }, ..Song::default() }.dressed()).collect()
        };
        let mut small = open(&dir.join("small.db").to_string_lossy(), "s").unwrap();
        index(&mut small, &[], &[], &songs(0..600, 0)).unwrap();
        let big_path = dir.join("big.db").to_string_lossy().into_owned();
        let mut big = open(&big_path, "s").unwrap();
        let mut other = open(&big_path, "t").unwrap();
        let mut rows = Vec::new();
        let checkpoint = |c: &Connection| c.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get::<_, i64>(0)).unwrap();
        let limit = checkpoint(&big);
        for page in (0..8000).step_by(500) {
            rows.extend(index(&mut big, &[], &[], &songs(page..page + 500, 0)).unwrap());
        }
        assert_eq!(checkpoint(&big), limit);
        other.execute_batch("PRAGMA wal_autocheckpoint=750").unwrap();
        let theirs = index(&mut other, &[], &[], &songs(0..8000, 0)).unwrap();
        assert_eq!(checkpoint(&other), 750);
        for (page, plays) in [(0..64, 0), (0..64, 4), (0..500, 0), (0..500, 9)] {
            let (_, few) = index_steps(&mut small, &songs(page.clone(), plays));
            let (got, many) = index_steps(&mut big, &songs(page.clone(), plays));
            assert_eq!(got, rows[page.clone()], "{page:?}: the rows stay");
            assert!(many < few * 3 / 2, "{page:?} with plays {plays}: {many} steps beside 16000 rows, {few} beside 600");
        }
        assert_eq!(search(&big, "song 77", 5).unwrap().songs[0].play_count, 9);
        assert_eq!(search(&other, "song 77", 5).unwrap().songs[0].play_count, 0, "the other profile's own row");
        prune(&mut big, &rows[..100].iter().copied().collect()).unwrap();
        let count = |c: &Connection| c.query_row("SELECT count(*) FROM items WHERE server=sid()", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((count(&big), count(&other)), (100, 8000));
        assert_eq!(index(&mut other, &[], &[], &songs(0..8000, 0)).unwrap(), theirs);
        assert_eq!(search(&other, "song 7777", 5).unwrap().songs.len(), 1);
    }

    /// A prune that fails part way leaves the rows, their search text and the page cache's limit as they
    /// were; once it can, it prunes this profile's rows alone.
    #[test]
    fn a_failed_prune_changes_nothing() {
        let dir = nori_testdir::TempDir::new("db-prune");
        let path = dir.join("db").to_string_lossy().into_owned();
        let (mut c, mut other) = (open(&path, "s").unwrap(), open(&path, "t").unwrap());
        let songs: Vec<Song> = (0..300).map(|i| Song { id: format!("s{i}"), title: format!("Song {i}"), ..Song::default() }.dressed()).collect();
        let rows = index(&mut c, &[], &[], &songs).unwrap();
        index(&mut other, &[], &[], &songs).unwrap();
        let kept: HashSet<i64> = rows[..44].iter().copied().collect();
        let counts = |c: &Connection| c.query_row("SELECT (SELECT count(*) FROM items WHERE server=sid()), (SELECT count(*) FROM fts)", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap();
        c.execute_batch("PRAGMA cache_size=-2000; CREATE TEMP TRIGGER stop BEFORE DELETE ON items WHEN old.id='s150' BEGIN SELECT RAISE(ABORT, 'held'); END;").unwrap();
        let error = prune(&mut c, &kept).unwrap_err();
        assert!(matches!(&error, rusqlite::Error::SqliteFailure(_, Some(message)) if message == "held"), "{error}");
        assert_eq!(counts(&c), (300, 600));
        assert_eq!(c.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0)).unwrap(), -2000);
        c.execute_batch("DROP TRIGGER stop").unwrap();
        prune(&mut c, &kept).unwrap();
        assert_eq!((counts(&c), counts(&other)), ((44, 344), (300, 344)));
        assert_eq!(c.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0)).unwrap(), -2000);
        assert_eq!(search(&other, "song 299", 5).unwrap().songs.len(), 1);
    }

    #[test]
    fn an_index_kept_as_json_moves_into_columns() {
        let dir = nori_testdir::TempDir::new("db-json");
        let path = dir.join("json.db").to_string_lossy().into_owned();
        let (song, album, artist) = (full_song(), full_album(), full_artist());
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE items(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, UNIQUE(server, kind, id));
                CREATE VIRTUAL TABLE fts USING fts5(text, tokenize='unicode61 remove_diacritics 2', prefix='2 3');").unwrap();
            for (rowid, kind, id, json, text) in [
                (7, 2, "s1", serde_json::to_string(&song).unwrap(), "teardrop massive"),
                (8, 1, "al1", serde_json::to_string(&album).unwrap(), "mezzanine massive"),
                (9, 0, "ar1", serde_json::to_string(&artist).unwrap(), "massive attack"),
            ] {
                c.execute("INSERT INTO items VALUES(?1, 's', ?2, ?3, ?4)", params![rowid, kind, id, json]).unwrap();
                c.execute("INSERT INTO fts(rowid, text) VALUES(?1, ?2)", params![rowid, text]).unwrap();
            }
        }
        let c = open(&path, "s").unwrap();
        let r = search(&c, "massive", 5).unwrap();
        let keys: (Vec<u8>, Vec<u8>) = c.query_row("SELECT title_key, artist_key FROM items WHERE id='s1'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(keys, (natural_key(&song.title), natural_key(&song.artist)), "the sort keys are made");
        assert_eq!((r.songs, r.albums, r.artists), (vec![song], vec![album], vec![artist]));
        let has_json: bool = c.prepare("PRAGMA table_info(items)").unwrap().query_map([], |r| r.get::<_, String>(1)).unwrap().any(|n| n.unwrap() == "json");
        assert!(!has_json);
    }

    /// An index from before it kept the albums' dates (#502) opens as it was, and takes them as the albums are read again.
    #[test]
    fn an_index_without_release_dates_keeps_its_albums() {
        let dir = nori_testdir::TempDir::new("db-undated");
        let path = dir.join("d.db").to_string_lossy().into_owned();
        let album = full_album();
        {
            let mut c = open(&path, "s").unwrap();
            index(&mut c, &[], std::slice::from_ref(&album), &[]).unwrap();
            c.execute_batch("ALTER TABLE items DROP COLUMN release_date; ALTER TABLE items DROP COLUMN original_release_date;").unwrap();
        }
        let mut c = open(&path, "s").unwrap();
        let undated = Album { release_date: None, original_release_date: None, ..album.clone() };
        assert_eq!(search(&c, "massive", 5).unwrap().albums, [undated]);
        index(&mut c, &[], std::slice::from_ref(&album), &[]).unwrap();
        assert_eq!(search(&c, "massive", 5).unwrap().albums, [album]);
    }

    #[test]
    fn downloads_kept_as_json_move_into_columns() {
        let dir = nori_testdir::TempDir::new("db-downloads-json");
        let path = dir.join("d.db").to_string_lossy().into_owned();
        let song = full_song();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE downloads(server TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, ts INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(server, id)) WITHOUT ROWID;").unwrap();
            c.execute("INSERT INTO downloads VALUES('s', 's1', ?1, 42, 1)", [serde_json::to_string(&song).unwrap()]).unwrap();
        }
        let c = open(&path, "s").unwrap();
        let sql = format!("SELECT ts, done, {} FROM downloads i", items::SONG);
        let (ts, done, back): (i64, bool, Song) = c.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, items::song(r, 2)?))).unwrap();
        assert_eq!((ts, done, back), (42, true, song));
    }

    #[test]
    fn profile_reads_after_analyze() {
        let dir = nori_testdir::TempDir::new("db-analyze");
        let path = dir.join("library.db").to_string_lossy().into_owned();
        {
            let mut c = open(&path, "Łódź").unwrap();
            let mut other = open(&path, "").unwrap();
            index(&mut c, &[], &[full_album()], &[]).unwrap();
            song(&mut c, "1", "Song one");
            song(&mut other, "1", "Song two");
        }
        Connection::open(&path).unwrap().execute_batch("PRAGMA analysis_limit=0; ANALYZE items;").unwrap();

        for (server, albums, title) in [("Łódź", 1, "Song one"), ("", 0, "Song two")] {
            let c = open(&path, server).unwrap();
            assert_eq!(count(&c, ItemKind::Album).unwrap(), albums);
            let found = search(&c, "song", 5).unwrap();
            assert_eq!(found.songs.len(), 1);
            assert_eq!(found.songs[0].title, title);
        }
    }

    #[test]
    fn search_ranks_each_kind() {
        let mut c = open("", "s").unwrap();
        let artists: Vec<Artist> = vec![serde_json::from_str(r#"{"id":"r1","name":"Lovers"}"#).unwrap()];
        let albums: Vec<Album> = vec![serde_json::from_str(r#"{"id":"l1","name":"Lovely","artist":"Lovers"}"#).unwrap()];
        let songs: Vec<Song> = ["a long song about other things and love", "love love", "lovesick and a few more words", "nothing here"]
            .iter()
            .enumerate()
            .map(|(i, t)| serde_json::from_str(&format!(r#"{{"id":"s{i}","title":"{t}"}}"#)).unwrap())
            .collect();
        index(&mut c, &artists, &albums, &songs).unwrap();

        let r = search(&c, "lov", 2).unwrap();
        assert_eq!(r.artists.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["r1"]);
        assert_eq!(r.albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["l1"]);
        assert_eq!(r.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s1", "s2"]);
    }

    /// Words the index does not hold as typed find what they were meant for; those it holds, only that.
    #[test]
    fn a_search_forgives_how_it_is_typed() {
        let mut c = open("", "s").unwrap();
        let songs: Vec<Song> = [
            ("Bohemian Rhapsody", "Queen"), ("Małomiasteczkowy", "Dawid Podsiadło"), ("Don't Stop Me Now", "Queen"), ("Back in Black", "AC/DC"),
            ("How You Like That", "BLACKPINK"), ("Rio - 2009 Remaster", "Duran Duran"), ("Love", "One"), ("Live", "Two"),
        ].iter().enumerate().map(|(i, (title, artist))| Song { id: format!("s{i}"), title: title.to_string(), artist: artist.to_string(), ..Default::default() }).collect();
        index(&mut c, &[], &[], &songs).unwrap();
        for (query, title) in [
            ("bohemian rhapsody by queen", "Bohemian Rhapsody"), ("bohemain rapsody", "Bohemian Rhapsody"), ("Bohemian Rhapsody - Remastered 2011", "Bohemian Rhapsody"),
            ("podsiadlo", "Małomiasteczkowy"), ("malomiasteczkowy dawid podsiadlo", "Małomiasteczkowy"), ("podsia", "Małomiasteczkowy"),
            ("dont stop me now", "Don't Stop Me Now"), ("acdc back in black", "Back in Black"), ("black pink how you like that", "How You Like That"), ("queen bohemian rahps", "Bohemian Rhapsody"),
            ("love", "Love"), ("live", "Live"),
        ] {
            let found: Vec<String> = search(&c, query, 5).unwrap().songs.into_iter().map(|s| s.title).collect();
            assert_eq!(found, [title], "{query}");
            let grouped = search_sources(&mut c, &["s", "other"], query, 5).unwrap().unwrap();
            let titles = grouped.iter().map(|r| r.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>()).collect::<Vec<_>>();
            assert_eq!(titles, [vec![title], vec![]], "{query}");
        }
        for nothing in ["metallica one", "zzzz", "\"", "the", "NEAR(a b)"] {
            assert!(search(&c, nothing, 5).unwrap().songs.is_empty(), "{nothing}");
        }
    }

    #[test]
    fn a_song_played_often_is_found_before_one_that_repeats_the_words() {
        let mut c = open("", "s").unwrap();
        let mut songs: Vec<Song> = (0..40).map(|i| Song { id: format!("s{i}"), title: "Queen Queen".into(), artist: "Queen".into(), ..Default::default() }).collect();
        songs.push(Song { id: "played".into(), title: "Under Pressure and other words".into(), artist: "Queen".into(), play_count: 40, ..Default::default() });
        index(&mut c, &[], &[], &songs).unwrap();
        assert_eq!(search(&c, "queen", 20).unwrap().songs[0].id, "played");
    }

    /// A row whose value is not of its column's kind (as a damaged file SQLite still reads leaves it) is
    /// left out, and the read goes on; another error ends the read.
    #[test]
    fn a_row_that_doesnt_decode_is_left_out() {
        let mut c = open("", "s").unwrap();
        for (id, title) in [("s1", "love one"), ("s2", "love two"), ("s3", "love three")] {
            song(&mut c, id, title);
        }
        c.execute("UPDATE items SET duration='long' WHERE id='s2'", []).unwrap();
        let mut found: Vec<String> = search(&c, "love", 10).unwrap().songs.into_iter().map(|s| s.id).collect();
        found.sort();
        assert_eq!(found, ["s1", "s3"]);
        assert!(decoded([Ok(1), Err(rusqlite::Error::QueryReturnedNoRows)], "numbers").is_err());
    }

    #[test]
    fn iso_ms_parses_timestamps() {
        assert_eq!(iso_ms("1970-01-01T00:00:00Z"), 0);
        assert_eq!(iso_ms("2025-03-01T12:30:45Z"), 1_740_832_245_000);
        assert_eq!(iso_ms("2025-03-01T12:30:45.25Z"), 1_740_832_245_250);
        assert_eq!(iso_ms("2025-03-01T14:30:45+02:00"), 1_740_832_245_000);
        assert_eq!(iso_ms("2025-03-01T10:30:45-02:00"), 1_740_832_245_000);
        assert_eq!(iso_ms("not a timestamp"), 0);
        let c = open("", "s").unwrap();
        let got: i64 = c.query_row("SELECT iso_ms('2025-03-01T12:30:45Z')", [], |r| r.get(0)).unwrap();
        assert_eq!(got, 1_740_832_245_000);
    }
}
