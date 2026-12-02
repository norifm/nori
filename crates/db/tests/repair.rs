//! Database files damaged in each way they are found damaged, opened as the app opens them: which rows
//! come back, and what the app is told. Every test reaches SQLite through nori-db, which starts the
//! damage log before SQLite's first use in the process.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use nori_db::repair::{now, ready, Disk, Files, Repair, UserData};
use rusqlite::Connection;

const DOWNLOADS: usize = 600;
const PLAYS: usize = 3000;

/// A database as the app leaves it: settings, a saved queue, downloads and plays, and a library index
/// written after them, everything checkpointed into the file.
fn fixture(dir: &nori_testdir::TempDir) -> String {
    fixture_paged(dir, 4096)
}

/// [`fixture`] in pages of `page_size` bytes.
fn fixture_paged(dir: &nori_testdir::TempDir, page_size: u32) -> String {
    let path = dir.join("nori.db").to_string_lossy().into_owned();
    // nori-db first: SQLite's damage log starts only before SQLite's first use.
    drop(nori_db::open_app("").unwrap());
    Connection::open(&path).unwrap().execute_batch(&format!("PRAGMA page_size={page_size}; VACUUM;")).unwrap();
    let mut c = nori_db::open(&path, "s").unwrap();
    c.execute_batch(r#"INSERT INTO settings VALUES('themeMode', '{"s":"night"}'), ('servers', '{"s":"[home]"}'); INSERT INTO kv VALUES('s', 'queue', '{"songs":["a","b"]}');"#).unwrap();
    let tx = c.transaction().unwrap();
    for i in 0..DOWNLOADS {
        tx.execute("INSERT INTO downloads(server, id, ts, done, title) VALUES('s', ?1, ?2, 1, ?3)", rusqlite::params![format!("song-{i:04}"), i as i64, "a title long enough to fill pages ".repeat(3)]).unwrap();
    }
    tx.commit().unwrap();
    let songs: Vec<nori_model::Song> = (0..3000).map(|i| nori_model::Song { id: format!("i{i}"), title: format!("indexed {i}"), ..Default::default() }).collect();
    nori_db::index(&mut c, &[], &[], &songs).unwrap();
    let tx = c.transaction().unwrap();
    for i in 0..PLAYS {
        tx.execute("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('s', ?1, ?2, 1, 1, 1, 0, 1, 1)", rusqlite::params![format!("p{i}"), i as i64]).unwrap();
    }
    tx.commit().unwrap();
    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    path
}

/// Held by each test: SQLite's damage log is the process's, so damage one test meets marks the files
/// of every other running beside it.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ALONE.lock().unwrap_or_else(|failed| failed.into_inner())
}

fn texts(c: &Connection, sql: &str) -> BTreeSet<String> {
    c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

fn downloads(c: &Connection) -> BTreeSet<String> {
    texts(c, "SELECT id FROM downloads")
}

fn plays(c: &Connection) -> BTreeSet<String> {
    texts(c, "SELECT song_id FROM plays")
}

fn all(prefix: &str, n: usize) -> BTreeSet<String> {
    (0..n).map(|i| if prefix == "song-" { format!("song-{i:04}") } else { format!("{prefix}{i}") }).collect()
}

/// What the repair said, as the settings read it from the app database.
fn said(c: &Connection) -> Option<Repair> {
    c.query_row("SELECT value FROM app_kv WHERE key=?1", [nori_db::repair::REPAIR_KEY], |r| r.get::<_, String>(0)).ok().map(|j| serde_json::from_str(&j).unwrap())
}

/// The leaf pages of `table`, in key order.
fn leaves(path: &str, table: &str) -> Vec<u64> {
    let c = nori_db::open_app(path).unwrap();
    let pages = c.prepare("SELECT pageno FROM dbstat WHERE name=?1 AND pagetype='leaf' ORDER BY path").unwrap().query_map([table], |r| r.get::<_, i64>(0)).unwrap().map(|p| p.unwrap() as u64).collect();
    pages
}

fn scribble(path: &str, at: u64, len: usize) {
    let mut f = OpenOptions::new().write(true).open(path).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(&(0..len).map(|i| (i * 7 + 13) as u8).collect::<Vec<_>>()).unwrap();
}

fn aside(dir: &nori_testdir::TempDir) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".damaged-")).collect();
    names.sort();
    names
}

#[test]
fn a_sound_database_opens_as_it_is() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-sound");
    let path = fixture(&dir);
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!((ready.path.as_str(), said(&ready.connection)), (path.as_str(), None));
    assert!(aside(&dir).is_empty());
}

/// Whatever the page size: the browser's SQLite writes pages of 8192 bytes.
#[test]
fn a_garbage_header_loses_nothing() {
    let _alone = alone();
    for page_size in [4096, 8192] {
        let dir = nori_testdir::TempDir::new("repair-header");
        let path = fixture_paged(&dir, page_size);
        scribble(&path, 0, 100);
        let ready = ready(&path, &Disk::default()).unwrap();
        assert_eq!(said(&ready.connection), Some(Repair { lost: vec![], saved: true }), "pages of {page_size}");
        assert_eq!(downloads(&ready.connection), all("song-", DOWNLOADS));
        assert_eq!(plays(&ready.connection), all("p", PLAYS));
        let queue: String = ready.connection.query_row("SELECT value FROM kv WHERE key='queue'", [], |r| r.get(0)).unwrap();
        assert_eq!(queue, r#"{"songs":["a","b"]}"#);
        assert_eq!(texts(&ready.connection, "SELECT key FROM settings"), ["servers".to_string(), "themeMode".to_string()].into());
        // The library refills: its rows are not carried over, and the app's schema is whole again.
        drop(ready);
        let c = nori_db::open(&path, "s").unwrap();
        assert_eq!(nori_db::count(&c, nori_db::ItemKind::Song).unwrap(), 0);
        assert_eq!(aside(&dir).len(), 1, "the damaged file is kept aside");
    }
}

#[test]
fn a_damaged_page_loses_only_its_rows() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-page");
    let path = fixture(&dir);
    let pages = leaves(&path, "downloads");
    assert!(pages.len() > 4, "downloads span pages: {pages:?}");
    let hit = pages[pages.len() / 2];
    scribble(&path, (hit - 1) * 4096, 4096);
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Downloads], saved: true }));
    let back = downloads(&ready.connection);
    let missing = all("song-", DOWNLOADS).len() - back.len();
    assert!(missing > 0 && missing < DOWNLOADS / pages.len() * 2, "about one page's rows are lost: {missing}");
    assert!(back.contains("song-0000") && back.contains(&format!("song-{:04}", DOWNLOADS - 1)), "rows on either side of the page are back");
    assert_eq!(plays(&ready.connection), all("p", PLAYS));
    let kept: (i64, String) = ready.connection.query_row("SELECT ts, title FROM downloads WHERE id='song-0001'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(kept, (1, "a title long enough to fill pages ".repeat(3)), "each value in its column");
}

#[test]
fn a_cut_off_file_keeps_what_came_before_the_cut() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-cut");
    let path = fixture(&dir);
    // The plays were written last; the cut takes the end of them.
    let cut = *leaves(&path, "plays").last().unwrap() - 2;
    OpenOptions::new().write(true).open(&path).unwrap().set_len(cut * 4096).unwrap();
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::History], saved: true }));
    assert_eq!(downloads(&ready.connection), all("song-", DOWNLOADS));
    let back = plays(&ready.connection);
    assert!(!back.is_empty() && back.len() < PLAYS, "{} plays", back.len());
}

/// A file cut short with its log beside it. Rows whose pages are gone are said lost, never read with
/// the zeroes SQLite puts where the file ends; a file short only by pages its log still holds, as a
/// checkpoint the app died in leaves it, is whole.
#[test]
fn a_cut_off_file_beside_its_log_loses_only_the_pages_the_log_lacks() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-cut-log");
    let path = fixture(&dir);
    let whole = fs::metadata(&path).unwrap().len();
    let (cut, held) = (dir.join("cut.db").to_string_lossy().into_owned(), dir.join("held.db").to_string_lossy().into_owned());
    {
        let c = nori_db::open(&path, "s").unwrap();
        // The profiles, grown onto one overflow page past the old end of the file and checkpointed there;
        // then rows that only the log has.
        c.execute("UPDATE settings SET value=?1 WHERE key='servers'", ["p".repeat(3000)]).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint=0; INSERT INTO searches VALUES('s', 'only in the log', 1);").unwrap();
        fs::copy(&path, &cut).unwrap();
        fs::copy(format!("{path}-wal"), format!("{cut}-wal")).unwrap();
        // More pages, checkpointed with the log left as it is.
        let tx = c.unchecked_transaction().unwrap();
        for i in 0..400 {
            tx.execute("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('s', ?1, 1, 1, 1, 1, 0, 1, 1)", [format!("late{i}")]).unwrap();
        }
        tx.commit().unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(PASSIVE)").unwrap();
        fs::copy(&path, &held).unwrap();
        fs::copy(format!("{path}-wal"), format!("{held}-wal")).unwrap();
    }
    let grown = fs::metadata(&cut).unwrap().len();
    assert!(grown > whole && fs::metadata(&held).unwrap().len() > grown, "each step added pages");

    OpenOptions::new().write(true).open(&cut).unwrap().set_len(whole).unwrap();
    let ready_cut = ready(&cut, &Disk::default()).unwrap();
    assert_eq!(said(&ready_cut.connection), Some(Repair { lost: vec![UserData::Settings], saved: true }));
    assert_eq!(texts(&ready_cut.connection, "SELECT key FROM settings"), ["themeMode".to_string()].into(), "the profiles are gone, not half read");
    assert_eq!(texts(&ready_cut.connection, "SELECT query FROM searches"), ["only in the log".to_string()].into());
    assert_eq!(downloads(&ready_cut.connection), all("song-", DOWNLOADS));

    OpenOptions::new().write(true).open(&held).unwrap().set_len(grown).unwrap();
    let ready_held = ready(&held, &Disk::default()).unwrap();
    assert_eq!(said(&ready_held.connection), None, "the log holds every page past the end");
    assert_eq!(plays(&ready_held.connection).len(), PLAYS + 400);
}

#[test]
fn rows_still_in_the_log_come_back() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-log");
    let path = fixture(&dir);
    let copy = dir.join("copy.db").to_string_lossy().into_owned();
    {
        let c = nori_db::open(&path, "s").unwrap();
        c.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO searches VALUES('s', 'only in the log', 1);").unwrap();
        // The files as a crash leaves them: the newest rows only in the log.
        fs::copy(&path, &copy).unwrap();
        fs::copy(format!("{path}-wal"), format!("{copy}-wal")).unwrap();
    }
    let pages = leaves(&path, "downloads");
    scribble(&copy, (pages[1] - 1) * 4096, 4096);
    let ready = ready(&copy, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Downloads], saved: true }));
    assert_eq!(texts(&ready.connection, "SELECT query FROM searches"), ["only in the log".to_string()].into());
    assert!(fs::metadata(format!("{copy}-wal")).map_or(true, |m| m.len() == 0), "the old log went aside with its file");
}

#[test]
fn a_lost_log_leaves_the_file_as_last_checkpointed() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-no-log");
    let path = fixture(&dir);
    let copy = dir.join("copy.db").to_string_lossy().into_owned();
    {
        let c = nori_db::open(&path, "s").unwrap();
        c.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO searches VALUES('s', 'only in the log', 1);").unwrap();
        fs::copy(&path, &copy).unwrap();
    }
    let ready = ready(&copy, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), None, "nothing is damaged");
    assert_eq!((downloads(&ready.connection).len(), texts(&ready.connection, "SELECT query FROM searches").len()), (DOWNLOADS, 0));
}

#[test]
fn damage_met_later_is_repaired_at_the_next_open() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-later");
    let path = fixture(&dir);
    let pages = leaves(&path, "plays");
    drop(ready(&path, &Disk::default()).unwrap());
    scribble(&path, (pages[pages.len() / 2] - 1) * 4096, 4096);
    // Plays aren't read as the app opens: it opens, and the damage is met reading them.
    let first = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&first.connection), None);
    assert!(first.connection.prepare("SELECT song_id FROM plays").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().any(|r| r.is_err()));
    drop(first);
    let next = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&next.connection), Some(Repair { lost: vec![UserData::History], saved: true }));
    assert!(plays(&next.connection).len() > PLAYS / 2);
    drop(next);
    assert!(!std::path::Path::new(&format!("{path}-check")).exists(), "checked once");
}

#[cfg(unix)]
#[test]
fn a_repair_that_cannot_be_written_is_kept_in_memory() {
    let _alone = alone();
    use std::os::unix::fs::PermissionsExt;
    let dir = nori_testdir::TempDir::new("repair-readonly");
    let path = fixture(&dir);
    scribble(&path, 0, 100);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let opened = ready(&path, &Disk::default());
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let ready = opened.unwrap();
    assert!(ready.path.starts_with("file:/") && ready.path.ends_with("vfs=memdb"), "{}", ready.path);
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![], saved: false }));
    // Another connection of the run, as a profile's core opens it, reads the same rows.
    assert_eq!(downloads(&nori_db::open(&ready.path, "s").unwrap()), all("song-", DOWNLOADS));
    assert!(aside(&dir).is_empty(), "nothing moved");
}

/// The disk as a test needs it: counting the bytes read, where the user can't reach the files (as the
/// browser's private storage keeps them), and failing the renames `fails` names (from, to).
struct Storage {
    disk: Disk,
    reachable: bool,
    read: AtomicU64,
    fails: fn(&str, &str) -> bool,
}

impl Storage {
    fn new(reachable: bool) -> Storage {
        Storage { disk: Disk::default(), reachable, read: AtomicU64::new(0), fails: |_, _| false }
    }
}

impl Files for Storage {
    fn read_at(&self, name: &str, at: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.disk.read_at(name, at, buf)?;
        self.read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
    fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        if (self.fails)(from, to) {
            return Err(std::io::Error::other("the app dies here"));
        }
        self.disk.rename(from, to)
    }
    fn remove(&self, name: &str) -> std::io::Result<()> {
        self.disk.remove(name)
    }
    fn exists(&self, name: &str) -> bool {
        self.disk.exists(name)
    }
    fn beside(&self, name: &str) -> std::io::Result<Vec<String>> {
        self.disk.beside(name)
    }
    fn reachable(&self) -> bool {
        self.reachable
    }
    fn release(&self) {
        self.disk.release()
    }
}

#[test]
fn only_the_newest_damaged_copy_stays_where_the_user_cannot_reach_them() {
    let _alone = alone();
    for (files, copies) in [(Storage::new(true), 2), (Storage::new(false), 1)] {
        let dir = nori_testdir::TempDir::new("repair-copies");
        let path = fixture(&dir);
        scribble(&path, 0, 100);
        drop(ready(&path, &files).unwrap());
        let first = aside(&dir);
        scribble(&path, 0, 100);
        drop(ready(&path, &files).unwrap());
        let left = aside(&dir);
        assert_eq!(left.len(), copies, "{left:?}");
        assert!(left.iter().any(|n| !first.contains(n)), "the newest stays: {left:?}");
    }
}

#[test]
fn a_file_held_open_is_repaired_once_closed() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-held");
    let path = fixture(&dir);
    let pages = leaves(&path, "downloads");
    let held = nori_db::open_app(&path).unwrap();
    scribble(&path, (pages[1] - 1) * 4096, 4096);
    assert!(now(&path, &Disk::default()).unwrap().is_none());
    assert!(aside(&dir).is_empty(), "nothing moved");
    drop(held);
    let repaired = now(&path, &Disk::default()).unwrap().unwrap();
    assert_eq!(said(&repaired.connection), Some(Repair { lost: vec![UserData::Downloads], saved: true }));
    assert_eq!(aside(&dir).len(), 1);
}


/// A second open of a file a read marked damaged, while the app holds it: nothing moves from under the
/// connection, what it writes after is kept, and the open after it closes repairs the file.
#[test]
fn a_marked_file_held_open_stays_until_closed() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-marked-held");
    let path = fixture(&dir);
    let pages = leaves(&path, "plays");
    drop(ready(&path, &Disk::default()).unwrap());
    let writer = nori_db::open(&path, "s").unwrap();
    scribble(&path, (pages[pages.len() / 2] - 1) * 4096, 4096);
    assert!(writer.prepare("SELECT song_id FROM plays").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().any(|r| r.is_err()));
    assert!(std::path::Path::new(&format!("{path}-check")).exists(), "the read marked it");

    let second = ready(&path, &Disk::default()).unwrap();
    assert_eq!((second.path.as_str(), said(&second.connection)), (path.as_str(), None));
    assert!(aside(&dir).is_empty(), "nothing moved");
    writer.execute("INSERT INTO searches VALUES('s', 'written meanwhile', 1)", []).unwrap();
    drop((writer, second));

    let next = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&next.connection), Some(Repair { lost: vec![UserData::History], saved: true }));
    assert_eq!(texts(&next.connection, "SELECT query FROM searches"), ["written meanwhile".to_string()].into());
    assert_eq!(aside(&dir).len(), 1);
}

/// The app dies while a repair moves its files, before the damaged file is set aside or before the new
/// one takes its place: the next open finishes the repair, with the profiles and the queue, and the
/// damaged file stays set aside.
#[test]
fn a_repair_the_app_died_in_is_finished_at_the_next_open() {
    let _alone = alone();
    let before_file_aside: fn(&str, &str) -> bool = |from, _| from.ends_with("nori.db");
    let before_new_file: fn(&str, &str) -> bool = |_, to| to.ends_with("nori.db");
    for fails in [before_file_aside, before_new_file] {
        let dir = nori_testdir::TempDir::new("repair-died");
        let path = fixture(&dir);
        scribble(&path, 0, 100);
        let whole = |c: &Connection| {
            assert_eq!(texts(c, "SELECT key FROM settings"), ["servers".to_string(), "themeMode".to_string()].into());
            assert_eq!(texts(c, "SELECT value FROM kv WHERE key='queue'"), [r#"{"songs":["a","b"]}"#.to_string()].into());
            assert_eq!(downloads(c), all("song-", DOWNLOADS));
        };
        let dying = Storage { fails, ..Storage::new(true) };
        // Twice: where the files still can't move at the next open, what the repair read is held in memory.
        for _ in 0..2 {
            let unsaved = ready(&path, &dying).unwrap();
            assert!(unsaved.path.ends_with("vfs=memdb"), "{}", unsaved.path);
            whole(&unsaved.connection);
        }

        // Where the user can't reach the copies: the one this repair set aside is the newest still.
        let next = ready(&path, &Storage::new(false)).unwrap();
        assert_eq!((next.path.as_str(), said(&next.connection)), (path.as_str(), Some(Repair { lost: vec![], saved: true })));
        whole(&next.connection);
        assert_eq!(aside(&dir).len(), 1);
        assert!(!std::path::Path::new(&format!("{path}-repair")).exists());
    }
}

/// A row that can't be written back, its record without a value, is left out: the rows beside it and
/// every other table are kept.
#[test]
fn a_row_that_cannot_be_written_back_is_left_out() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-row");
    let path = fixture(&dir);
    let root = {
        let c = nori_db::open(&path, "s").unwrap();
        c.execute_batch("INSERT INTO searches VALUES('s', 'alpha', 1), ('s', 'beta', 2), ('s', 'gamma', 3); PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        c.query_row("SELECT rootpage FROM sqlite_master WHERE name='searches'", [], |r| r.get::<_, i64>(0)).unwrap() as u64
    };
    let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let mut page = [0u8; 4096];
    file.seek(SeekFrom::Start((root - 1) * 4096)).unwrap();
    file.read_exact(&mut page).unwrap();
    assert_eq!((page[0], u16::from_be_bytes([page[3], page[4]])), (10, 3), "the three rows are on one leaf");
    // The second cell: a payload of one byte, a record header that names no value.
    let cell = (root - 1) * 4096 + u16::from_be_bytes([page[10], page[11]]) as u64;
    file.seek(SeekFrom::Start(cell)).unwrap();
    file.write_all(&[1, 1]).unwrap();
    drop(file);
    scribble(&path, 0, 100);

    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Searches], saved: true }));
    assert_eq!(texts(&ready.connection, "SELECT query FROM searches"), ["alpha".to_string(), "gamma".to_string()].into());
    assert_eq!(downloads(&ready.connection), all("song-", DOWNLOADS));
}

/// A record that says it is far larger than the file, its overflow pages a loop: read no further than
/// the loop, and left out, the rows beside it kept.
#[test]
fn a_record_whose_overflow_pages_loop_is_left_out() {
    let _alone = alone();
    const PAGE: u64 = 512;
    let dir = nori_testdir::TempDir::new("repair-loop");
    let path = dir.join("nori.db").to_string_lossy().into_owned();
    drop(nori_db::open_app("").unwrap());
    Connection::open(&path).unwrap().execute_batch(&format!("PRAGMA page_size={PAGE}; VACUUM;")).unwrap();
    let (root, over) = {
        let c = nori_db::open(&path, "s").unwrap();
        for (endpoint, params) in [("before", "[]".to_string()), ("looping", "x".repeat(20_000)), ("after", "[]".to_string())] {
            c.execute("INSERT INTO pending(server, endpoint, params) VALUES('s', ?1, ?2)", [endpoint, &params]).unwrap();
        }
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        let root: i64 = c.query_row("SELECT rootpage FROM sqlite_master WHERE name='pending'", [], |r| r.get(0)).unwrap();
        let over: i64 = c.query_row("SELECT pageno FROM dbstat WHERE name='pending' AND pagetype='overflow' ORDER BY path LIMIT 1", [], |r| r.get(0)).unwrap();
        (root as u64, over as u64)
    };
    let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let mut page = [0u8; PAGE as usize];
    file.seek(SeekFrom::Start((root - 1) * PAGE)).unwrap();
    file.read_exact(&mut page).unwrap();
    assert_eq!(page[0], 13, "the three rows are on one leaf");
    // The one cell whose size takes three bytes, 21 bits: the same bytes on its page, 4000 overflow
    // pages more.
    let cells = u16::from_be_bytes([page[3], page[4]]) as usize;
    let large: Vec<usize> = (0..cells).map(|i| u16::from_be_bytes([page[8 + 2 * i], page[9 + 2 * i]]) as usize).filter(|&cell| page[cell] & 0x80 != 0 && page[cell + 1] & 0x80 != 0).collect();
    assert_eq!(large.len(), 1);
    let size = &mut page[large[0]..large[0] + 3];
    let real = ((size[0] & 0x7f) as u64) << 14 | ((size[1] & 0x7f) as u64) << 7 | size[2] as u64;
    let says = real + (PAGE - 4) * 4000;
    size.copy_from_slice(&[0x80 | (says >> 14) as u8, 0x80 | (says >> 7) as u8, says as u8 & 0x7f]);
    file.seek(SeekFrom::Start((root - 1) * PAGE)).unwrap();
    file.write_all(&page).unwrap();
    // Its first overflow page names itself as the next.
    file.seek(SeekFrom::Start((over - 1) * PAGE)).unwrap();
    file.write_all(&(over as u32).to_be_bytes()).unwrap();
    let length = file.metadata().unwrap().len();
    assert!(says > 20 * length, "the record says {says} bytes in a file of {length}");
    drop(file);

    let files = Storage::new(true);
    let repaired = now(&path, &files).unwrap().unwrap();
    assert_eq!(said(&repaired.connection), Some(Repair { lost: vec![UserData::Unsent], saved: true }));
    assert_eq!(texts(&repaired.connection, "SELECT endpoint FROM pending"), ["after".to_string(), "before".to_string()].into());
    let read = files.read.load(Ordering::Relaxed);
    assert!(read < 2 * length, "{read} bytes read of a file of {length}");
}
