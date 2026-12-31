//! Database files damaged in each way they are found damaged, opened as the app opens them: which rows
//! come back, and what the app is told. Every test reaches SQLite through nori-db, which starts the
//! damage log before SQLite's first use in the process.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use nori_db::repair::{first, marked, now, ready, sound, Disk, Files, Repair, UserData};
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
    c.execute_batch("INSERT INTO settings VALUES('themeMode', 's', 'night'), ('servers', 's', '[home]');
                     INSERT INTO queue_place VALUES('s', 'stamp', 1, 1500);").unwrap();
    nori_db::kv_put(&c, "queue", &queue_data()).unwrap();
    nori_db::items::put_queued(&c, &[(0, &nori_model::Song::only_id("a".into())), (1, &nori_model::Song::only_id("b".into()))]).unwrap();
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

fn queue_data() -> Vec<u8> {
    nori_db::pack(&serde_json::json!({"rows":[[0,2]], "stamp":"stamp"})).unwrap()
}

fn check_queue(c: &Connection) {
    assert_eq!(c.query_row("SELECT value FROM kv WHERE key='queue'", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), queue_data());
    assert_eq!(c.query_row("SELECT position FROM queue_place WHERE stamp='stamp' AND song_index=1", [], |r| r.get::<_, i64>(0)).unwrap(), 1500);
    assert_eq!(texts(c, "SELECT song_id FROM queue_songs"), ["a".to_string(), "b".to_string()].into());
}

fn all(prefix: &str, n: usize) -> BTreeSet<String> {
    (0..n).map(|i| if prefix == "song-" { format!("song-{i:04}") } else { format!("{prefix}{i}") }).collect()
}

/// What the repair said, as the settings read it from the app database.
fn said(c: &Connection) -> Option<Repair> {
    nori_db::repair::notice(c).unwrap()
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

/// The damaged copies set aside, one name each, whatever of its log and shared memory went with it.
fn copies(dir: &nori_testdir::TempDir) -> BTreeSet<String> {
    aside(dir).into_iter().map(|n| n.strip_suffix("-wal").or(n.strip_suffix("-shm")).map_or(n.clone(), str::to_string)).collect()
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
        check_queue(&ready.connection);
        assert_eq!(texts(&ready.connection, "SELECT key FROM settings"), ["servers".to_string(), "themeMode".to_string()].into());
        // The library refills: its rows are not carried over, and the app's schema is whole again.
        drop(ready);
        let c = nori_db::open(&path, "s").unwrap();
        assert_eq!(nori_db::count(&c, nori_db::ItemKind::Song).unwrap(), 0);
        assert_eq!(copies(&dir).len(), 1, "the damaged file is kept aside");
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
        c.execute("UPDATE settings SET data=?1 WHERE key='servers'", ["p".repeat(3000)]).unwrap();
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
    let log = fs::read(format!("{copy}-wal")).unwrap();
    let ready = ready(&copy, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Downloads], saved: true }));
    assert_eq!(texts(&ready.connection, "SELECT query FROM searches"), ["only in the log".to_string()].into());
    assert!(fs::metadata(format!("{copy}-wal")).map_or(true, |m| m.len() == 0), "the old log went aside with its file");
    // As it was: neither folded into the damaged file nor deleted by the check that found the damage.
    let set_aside = aside(&dir).into_iter().find(|n| n.starts_with("copy.db.damaged-") && n.ends_with("-wal")).expect("the log set aside");
    assert!(fs::read(dir.join(set_aside)).unwrap() == log, "the log set aside is the log as it was");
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

/// As the app starts, a marked file opens with what is read then checked alone; the rest is checked beside the
/// connections open: a sound file loses its mark, a damaged one keeps it for a repair.
#[test]
fn a_marked_file_opens_at_once_and_is_checked_beside_it() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-beside");
    let path = fixture(&dir);
    let pages = leaves(&path, "plays");
    let mark = format!("{path}-check");
    fs::File::create(&mark).unwrap();
    let open = first(&path, &Disk::default()).unwrap();
    assert!(marked(&path, &Disk::default()), "opening did not look at all of it");
    assert!(sound(&path, &Disk::default()) && !marked(&path, &Disk::default()));
    drop(open);

    scribble(&path, (pages[pages.len() / 2] - 1) * 4096, 4096);
    fs::File::create(&mark).unwrap();
    let open = first(&path, &Disk::default()).unwrap();
    assert_eq!((said(&open.connection), aside(&dir).len()), (None, 0), "it opens as it is");
    assert!(!sound(&path, &Disk::default()) && marked(&path, &Disk::default()));
    drop(open);
    let repaired = now(&path, &Disk::default()).unwrap().unwrap();
    assert_eq!(said(&repaired.connection), Some(Repair { lost: vec![UserData::History], saved: true }));
}

#[test]
fn a_repair_that_cannot_be_written_is_kept_in_memory() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-readonly");
    let path = fixture(&dir);
    scribble(&path, 0, 100);
    // Block the replacement file even when the test can write through read-only permissions.
    fs::create_dir(format!("{path}-repair")).unwrap();
    let ready = ready(&path, &Disk::default()).unwrap();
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
    for (files, kept) in [(Storage::new(true), 2), (Storage::new(false), 1)] {
        let dir = nori_testdir::TempDir::new("repair-copies");
        let path = fixture(&dir);
        scribble(&path, 0, 100);
        drop(ready(&path, &files).unwrap());
        let first = copies(&dir);
        assert_eq!(first.len(), 1);
        // Give the first repair and its sidecars an older timestamp even on a coarse clock.
        let older = "nori.db.damaged-1";
        for name in aside(&dir) {
            let suffix = name.strip_prefix(first.first().unwrap().as_str()).unwrap();
            fs::rename(dir.join(&name), dir.join(format!("{older}{suffix}"))).unwrap();
        }
        scribble(&path, 0, 100);
        drop(ready(&path, &files).unwrap());
        let left = copies(&dir);
        assert_eq!(left.len(), kept, "{left:?}");
        assert_eq!(left.contains(older), files.reachable(), "{left:?}");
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
    assert_eq!(copies(&dir).len(), 1);
}

/// Another process holding the file (the terminal beside the desktop, both on one folder) keeps it from
/// being repaired, and from being read for a repair: it opens as it is, and is repaired once that
/// process lets go. The other process's hold is its shared lock on the file's lease, as nori-db takes it.
#[test]
fn a_file_another_process_holds_is_repaired_once_it_lets_go() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-other-process");
    let path = fixture(&dir);
    let pages = leaves(&path, "downloads");
    let other = OpenOptions::new().read(true).write(true).open(format!("{path}-lease")).expect("nori-db made the lease");
    other.lock_shared().unwrap();
    scribble(&path, (pages[1] - 1) * 4096, 4096);
    fs::File::create(format!("{path}-check")).unwrap();
    let files = Storage::new(true);
    let opened = ready(&path, &files).unwrap();
    assert_eq!((opened.path.as_str(), said(&opened.connection)), (path.as_str(), None), "opened as it is");
    assert!(aside(&dir).is_empty(), "nothing moved");
    assert_eq!(files.read.load(Ordering::Relaxed), 0, "no page read for a repair");
    assert!(now(&path, &Disk::default()).unwrap().is_none());
    drop(opened);
    drop(other);
    let repaired = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&repaired.connection), Some(Repair { lost: vec![UserData::Downloads], saved: true }));
    assert_eq!(copies(&dir).len(), 1);
}

/// `f`'s answer, or a failure once it is stuck: a lock waited for for good.
fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(f());
    });
    answer.recv_timeout(nori_testdir::STUCK).expect("it waited on a lock")
}

/// A file another process is repairing is waited for only a moment: then an open fails for now, busy,
/// moving nothing. Never a copy in memory in its place, which would say the user has no profiles.
#[test]
fn a_file_another_process_repairs_is_not_opened_for_now() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-other-repairs");
    let path = fixture(&dir);
    let other = OpenOptions::new().read(true).write(true).open(format!("{path}-lease")).expect("nori-db made the lease");
    other.try_lock().unwrap();
    let p = path.clone();
    let opened = within(move || ready(&p, &Disk::default()).map(|r| r.path));
    assert!(matches!(&opened, Err(rusqlite::Error::SqliteFailure(code, Some(said)))
        if code.code == rusqlite::ErrorCode::DatabaseBusy && said == nori_model::REPAIRING), "{opened:?}");
    assert!(aside(&dir).is_empty(), "nothing moved");
    drop(other);
    assert_eq!(ready(&path, &Disk::default()).unwrap().path, path, "opened once the other process is done");
}

/// A database reached through a link is repaired under one name, the link's, whether the file there is
/// the link or the new file that took its place: the repair never waits on its own lease.
#[cfg(unix)]
#[test]
fn a_database_reached_through_a_link_is_repaired() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-link");
    let path = fixture(&dir);
    let link = dir.join("link.db").to_string_lossy().into_owned();
    std::os::unix::fs::symlink(&path, &link).unwrap();
    scribble(&path, 0, 100);
    let l = link.clone();
    let (at, repair) = within(move || ready(&l, &Disk::default()).map(|r| (r.path.clone(), said(&r.connection)))).unwrap();
    assert_eq!((at, repair), (link.clone(), Some(Repair { lost: vec![], saved: true })));
    assert_eq!(downloads(&nori_db::open_app(&link).unwrap()), all("song-", DOWNLOADS));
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
    assert_eq!(copies(&dir).len(), 1);
}

/// The app dies while a repair moves its files, before the damaged file is set aside (its log already
/// is) or before the new one takes its place: the next open finishes the repair, with the profiles and
/// the queue, and the damaged file stays set aside with its log, under one name.
#[test]
fn a_repair_the_app_died_in_is_finished_at_the_next_open() {
    let _alone = alone();
    let before_file_aside: fn(&str, &str) -> bool = |from, _| from.ends_with("nori.db");
    let before_new_file: fn(&str, &str) -> bool = |_, to| to.ends_with("nori.db");
    for fails in [before_file_aside, before_new_file] {
        let dir = nori_testdir::TempDir::new("repair-died");
        let path = fixture(&dir);
        scribble(&path, 0, 100);
        fs::write(format!("{path}-wal"), vec![7u8; 8192]).unwrap();
        let whole = |c: &Connection| {
            assert_eq!(texts(c, "SELECT key FROM settings"), ["servers".to_string(), "themeMode".to_string()].into());
            check_queue(c);
            assert_eq!(downloads(c), all("song-", DOWNLOADS));
        };
        let dying = Storage { fails, ..Storage::new(true) };
        // Twice: where the files still can't move at the next open, what the repair read is held in memory.
        for _ in 0..2 {
            let unsaved = ready(&path, &dying).unwrap();
            assert!(unsaved.path.ends_with("vfs=memdb"), "{}", unsaved.path);
            whole(&unsaved.connection);
        }

        // Where the user can't reach the copies, only the newest stays: this repair's, whole.
        let next = ready(&path, &Storage::new(false)).unwrap();
        assert_eq!((next.path.as_str(), said(&next.connection)), (path.as_str(), Some(Repair { lost: vec![], saved: true })));
        whole(&next.connection);
        let copies = aside(&dir);
        assert_eq!(copies, [copies[0].clone(), format!("{}-wal", copies[0])], "the damaged file and its log, under one name");
        assert!(!std::path::Path::new(&format!("{path}-repair")).exists());
    }
}

/// A row that can't be written back is left out and said lost, each way it can't: a record without a
/// value, and one that reads whole but holds a NULL where its table allows none. The rows beside it and
/// every other table are kept.
#[test]
fn a_row_that_cannot_be_written_back_is_left_out() {
    let _alone = alone();
    // Beta's time, and how its record is broken on the leaf: what is found there, what goes at it.
    type Broken = (i64, &'static [u8], fn(&mut [u8], usize));
    let no_value: Broken = (2, b"\x04\x0f\x15\x01sbeta", |page, at| page[at - 1..at + 1].copy_from_slice(&[1, 1]));
    // The constant 1 (type 9) as NULL (type 0), which takes no byte either.
    let null: Broken = (1, b"\x04\x0f\x15\x09sbeta", |page, at| page[at + 3] = 0);
    for (ts, found, broken) in [no_value, null] {
        let dir = nori_testdir::TempDir::new("repair-row");
        let path = fixture(&dir);
        let root = {
            let c = nori_db::open(&path, "s").unwrap();
            c.execute("INSERT INTO searches VALUES('s', 'alpha', 3), ('s', 'beta', ?1), ('s', 'gamma', 3)", [ts]).unwrap();
            c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
            c.query_row("SELECT rootpage FROM sqlite_master WHERE name='searches'", [], |r| r.get::<_, i64>(0)).unwrap() as u64
        };
        let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut page = [0u8; 4096];
        file.seek(SeekFrom::Start((root - 1) * 4096)).unwrap();
        file.read_exact(&mut page).unwrap();
        assert_eq!((page[0], u16::from_be_bytes([page[3], page[4]])), (10, 3), "the three rows are on one leaf");
        let at = page.windows(found.len()).position(|w| w == found).expect("beta's record on the leaf");
        broken(&mut page, at);
        file.seek(SeekFrom::Start((root - 1) * 4096)).unwrap();
        file.write_all(&page).unwrap();
        drop(file);
        scribble(&path, 0, 100);

        let ready = ready(&path, &Disk::default()).unwrap();
        assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Searches], saved: true }), "beta's time {ts}");
        assert_eq!(texts(&ready.connection, "SELECT query FROM searches"), ["alpha".to_string(), "gamma".to_string()].into());
        assert_eq!(downloads(&ready.connection), all("song-", DOWNLOADS));
    }
}

/// A local profile's files that don't read back take its favorites with them, in a file from 1.2.1 or
/// one of now: its songs are those rows. The repair says so.
#[test]
fn local_files_that_dont_read_take_the_favorites() {
    let _alone = alone();
    for legacy in [true, false] {
        let dir = nori_testdir::TempDir::new("repair-local-files");
        let path = fixture(&dir);
        {
            let c = nori_db::open(&path, "l").unwrap();
            c.execute_batch(
                "INSERT INTO local_files(server, path, size, modified, added) VALUES('l', '/m/a.flac', 1, 1, 1);
                 INSERT INTO items(server, kind, id, title, starred) VALUES('l', 2, 'local-1', 'A', 1);
                 INSERT INTO local_sealed VALUES('l', 2, 'local-1');",
            )
            .unwrap();
            if legacy {
                c.execute_batch("DROP TABLE local_sealed").unwrap();
            }
            c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        }
        let pages = leaves(&path, "local_files");
        assert_eq!(pages.len(), 1);
        scribble(&path, (pages[0] - 1) * 4096, 4096);
        scribble(&path, 0, 100);
        let ready = ready(&path, &Disk::default()).unwrap();
        assert_eq!(said(&ready.connection), Some(Repair { lost: vec![UserData::Favorites], saved: true }), "from 1.2.1: {legacy}");
    }
}

/// A file from before `local_sealed` (1.2.1) keeps a local profile's seals in the library index alone,
/// which a repair doesn't keep: they come back kept apart, and the index fills again.
#[test]
fn a_repaired_file_of_1_2_1_keeps_the_local_seals() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-legacy-seals");
    let path = fixture(&dir);
    {
        let c = nori_db::open(&path, "l").unwrap();
        c.execute_batch(
            "DROP TABLE local_sealed;
             INSERT INTO local_files(server, path, size, modified, added) VALUES('l', '/m/a.flac', 1, 1, 1);
             INSERT INTO items(server, kind, id, title, starred) VALUES('l', 2, 'local-1', 'A', 1), ('l', 2, 'local-2', 'B', 0);
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
    }
    scribble(&path, 0, 100);
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![], saved: true }));
    assert_eq!(texts(&ready.connection, "SELECT server || '/' || id FROM local_sealed"), ["l/local-1".to_string()].into());
    drop(ready);
    let c = nori_db::open(&path, "l").unwrap();
    assert_eq!(nori_db::count(&c, nori_db::ItemKind::Song).unwrap(), 0, "the index fills again");
    assert_eq!(texts(&c, "SELECT id FROM local_sealed"), ["local-1".to_string()].into(), "kept as the app opens it");
}

/// Repair writes each old table back in its own schema. Settings can read
/// the seals before a profile opens and upgrades the mixed playlists.
#[test]
fn repaired_legacy_favorites_and_mixed_songs_upgrade_on_open() {
    let _alone = alone();
    let dir = nori_testdir::TempDir::new("repair-snapshots");
    let path = fixture(&dir);
    let song = nori_model::Song {
        id: "ext-1".into(), source: Some("other".into()), cover_art: Some("c\u{1f}other".into()), starred: true, starred_at: Some(12),
        artists: vec![nori_model::ArtistRef { id: "one\u{1f}two".into(), name: "Ann\u{1e} & Cy\u{1f}".into() }],
        moods: vec!["a\u{1e}b".into()], genres: vec!["Rock".into(), "Folk".into()], size: u64::MAX, ..Default::default()
    }.dressed();
    {
        let c = nori_db::open(&path, "s").unwrap();
        c.execute_batch("DROP TABLE mixed_playlist_songs; DROP TABLE favorites_here;
                         CREATE TABLE mixed_playlist_songs(server TEXT, playlist TEXT, at INTEGER, song TEXT NOT NULL, PRIMARY KEY(server, playlist, at)) WITHOUT ROWID;
                         CREATE TABLE favorites_here(server TEXT, kind INTEGER, id TEXT, record TEXT NOT NULL, sealed_ms INTEGER, PRIMARY KEY(server, kind, id)) WITHOUT ROWID;").unwrap();
        let json = serde_json::to_string(&song).unwrap();
        c.execute("INSERT INTO mixed_playlist_songs VALUES('s', 'p', 0, ?1), ('s', 'p', 2, '{'), ('s', 'p', 5, ?1)", [&json]).unwrap();
        c.execute("INSERT INTO favorites_here VALUES('s', 2, 'ext-1', ?1, 12), ('other', 3, 'p', 'null', 8), ('s', 0, 'bad', '{', 1)", [&json]).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    }
    scribble(&path, 0, 100);
    let ready = ready(&path, &Disk::default()).unwrap();
    assert_eq!(said(&ready.connection), Some(Repair { lost: vec![], saved: true }));
    let all = nori_db::favorites::every(&ready.connection).unwrap();
    assert_eq!((all[0].0.as_str(), all[0].1.kind, all[0].1.sealed_ms), ("other", nori_model::Starrable::Playlist, 8));
    assert_eq!(all[1].1.record::<nori_model::Song>().as_ref(), Some(&song));
    assert_eq!(texts(&ready.connection, "SELECT CAST(unreadable AS TEXT) FROM favorites_here WHERE id='bad'"), ["{".into()].into());
    drop(ready);
    let c = nori_db::open(&path, "s").unwrap();
    assert_eq!(nori_db::items::mixed_songs(&c, "p").unwrap(), [song.clone(), song.clone()]);
    assert_eq!(nori_db::items::mixed_positions(&c, "p", 0, 1).unwrap(), [0, 5]);
    assert_eq!(texts(&c, "SELECT CAST(unreadable AS TEXT) FROM mixed_playlist_songs WHERE at=2"), ["{".into()].into());
    nori_db::items::put_queued(&c, &[(9, &song)]).unwrap();
    let mut queued = Vec::new();
    nori_db::items::queued(&c, |at, s| queued.push((at, s))).unwrap();
    assert!(queued.contains(&(9, song)));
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
