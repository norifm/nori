//! Database files damaged in each way they are found damaged, opened as the app opens them: which rows
//! come back, and what the app is told. Every test reaches SQLite through nori-db, which starts the
//! damage log before SQLite's first use in the process.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};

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
    let dir = nori_testdir::TempDir::new("repair-sound");
    let path = fixture(&dir);
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!((ready.path.as_str(), said(&ready.connection)), (path.as_str(), None));
    assert!(aside(&dir).is_empty());
}

/// Whatever the page size: the browser's SQLite writes pages of 8192 bytes.
#[test]
fn a_garbage_header_loses_nothing() {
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

#[test]
fn rows_still_in_the_log_come_back() {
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

/// The files as the browser's private storage keeps them, where the user can't reach them.
struct Unreachable(Disk);

impl Files for Unreachable {
    fn read_at(&self, name: &str, at: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read_at(name, at, buf)
    }
    fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        self.0.rename(from, to)
    }
    fn remove(&self, name: &str) -> std::io::Result<()> {
        self.0.remove(name)
    }
    fn exists(&self, name: &str) -> bool {
        self.0.exists(name)
    }
    fn beside(&self, name: &str) -> std::io::Result<Vec<String>> {
        self.0.beside(name)
    }
    fn reachable(&self) -> bool {
        false
    }
    fn release(&self) {
        self.0.release()
    }
}

#[test]
fn only_the_newest_damaged_copy_stays_where_the_user_cannot_reach_them() {
    for (files, copies) in [(Box::new(Disk::default()) as Box<dyn Files>, 2), (Box::new(Unreachable(Disk::default())), 1)] {
        let dir = nori_testdir::TempDir::new("repair-copies");
        let path = fixture(&dir);
        scribble(&path, 0, 100);
        drop(ready(&path, &*files).unwrap());
        let first = aside(&dir);
        scribble(&path, 0, 100);
        drop(ready(&path, &*files).unwrap());
        let left = aside(&dir);
        assert_eq!(left.len(), copies, "{left:?}");
        assert!(left.iter().any(|n| !first.contains(n)), "the newest stays: {left:?}");
    }
}

#[test]
fn a_file_held_open_is_repaired_once_closed() {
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

