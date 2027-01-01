//! A profile's database damaged while the app runs: a call that meets the damage fails as any database
//! failure does, the core opening meets it and repairs it then, and the next start repairs what is left.

use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;

use nori_core::db::repair::{Repair, UserData};
use nori_core::queue::Session;
use nori_core::settings_store::Settings;
use nori_core::{Core, CoreError};

const PLAYS: usize = 2000;

/// A profile's database with a saved queue and plays, all of it in the file.
fn fixture(dir: &nori_testdir::TempDir) -> String {
    let path = dir.join("nori.db").to_string_lossy().into_owned();
    let core = Core::new(path.clone(), "s".into(), Default::default()).unwrap();
    let songs = (0..2).map(|i| nori_core::model::Song { id: format!("p{i}"), ..Default::default() }).collect();
    core.save_queue(nori_core::model::PlayQueue { songs, ..Default::default() }).unwrap();
    drop(core);
    let mut c = nori_core::db::open(&path, "s").unwrap();
    let tx = c.transaction().unwrap();
    for i in 0..PLAYS {
        tx.execute("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('s', ?1, ?2, 1, 1, 1, 0, 1, 1)", rusqlite::params![format!("p{i}"), i as i64]).unwrap();
    }
    tx.commit().unwrap();
    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    path
}

/// The first leaf page of `table` and its size in bytes.
fn leaf(path: &str, table: &str) -> (u64, u64) {
    let c = nori_core::db::open_app(path).unwrap();
    let sql = "SELECT pageno, pgsize FROM dbstat WHERE name=?1 AND pagetype='leaf' ORDER BY path";
    c.query_row(sql, [table], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))).unwrap()
}

fn scribble(path: &str, (page, size): (u64, u64)) {
    let mut f = OpenOptions::new().write(true).open(path).unwrap();
    f.seek(SeekFrom::Start((page - 1) * size)).unwrap();
    f.write_all(&(0..size).map(|i| (i * 7 + 13) as u8).collect::<Vec<_>>()).unwrap();
}

fn aside(dir: &nori_testdir::TempDir) -> usize {
    // The file itself: its log, kept as it was, goes aside beside it under the same name.
    fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".damaged-") && !n.ends_with("-wal") && !n.ends_with("-shm")).count()
}

fn session(path: &str) -> Arc<Session> {
    let settings = Settings::new();
    settings.open(path).unwrap();
    Arc::new(Session::new(settings))
}

/// What the next start's repair said, which may come as late as the core opens: the settings alone wait
/// for no check of the whole file.
fn next_start(path: &str) -> Option<Repair> {
    let session = session(path);
    drop(Core::new(path.into(), "s".into(), session.clone()).unwrap());
    session.settings.repair()
}

#[test]
fn a_call_meeting_damage_fails_and_the_next_start_repairs_it() {
    let dir = nori_testdir::TempDir::new("core-damaged-later");
    let path = fixture(&dir);
    let page = leaf(&path, "plays");
    let core = Core::new(path.clone(), "s".into(), session(&path)).unwrap();
    scribble(&path, page);
    assert!(matches!(core.history_clear(), Err(CoreError::Db { .. })));
    assert!(core.queue_saved().unwrap(), "what isn't damaged still reads");
    drop(core);
    assert_eq!(next_start(&path), Some(Repair { lost: vec![UserData::History], saved: true }));
}

#[test]
fn repair_does_not_resume_a_queue_with_a_missing_page() {
    let dir = nori_testdir::TempDir::new("core-damaged-queue");
    let path = fixture(&dir);
    {
        let core = Core::new(path.clone(), "a".into(), Default::default()).unwrap();
        let songs = (0..500).map(|i| nori_core::model::Song { id: format!("a{i}"), ..Default::default() }).collect();
        core.save_queue(nori_core::model::PlayQueue { songs, ..Default::default() }).unwrap();
    }
    scribble(&path, leaf(&path, "queue_songs"));
    let session = session(&path);
    let core = Core::new(path.clone(), "a".into(), session.clone()).unwrap();
    assert!(!core.queue_saved().unwrap());
    assert!(core.load_queue().unwrap().songs.is_empty());
    let c = nori_core::db::open(&path, "a").unwrap();
    let rows: i64 = c.query_row("SELECT count(*) FROM queue_songs WHERE server='a'", [], |r| r.get(0)).unwrap();
    assert!((1..500).contains(&rows), "{rows} songs survived");
    let intact = Core::new(path, "s".into(), session).unwrap();
    assert!(intact.queue_saved().unwrap());
    assert_eq!(intact.load_queue().unwrap().songs.len(), 2);
}

#[test]
fn a_core_meeting_damage_as_it_opens_repairs_it_then() {
    let dir = nori_testdir::TempDir::new("core-damaged-open");
    let path = fixture(&dir);
    let page = leaf(&path, "kv");
    let session = session(&path);
    scribble(&path, page);
    let core = Core::new(path.clone(), "s".into(), session.clone()).unwrap();
    assert_eq!(aside(&dir), 1, "the damaged file is set aside");
    assert_eq!(session.settings.repair(), Some(Repair { lost: vec![UserData::Queue], saved: true }));
    assert!(!core.queue_saved().unwrap());
    core.history_clear().unwrap();
    // The settings write to the repaired file.
    session.settings.edit_by_name("remoteControl", "false").unwrap();
    session.settings.writer.flush();
    drop(core);
    let settings = Settings::new();
    assert!(!settings.open(&path).unwrap().remote_control);
}

#[test]
fn a_core_meeting_damage_in_a_file_held_open_runs_on_a_copy() {
    let dir = nori_testdir::TempDir::new("core-damaged-held");
    let path = fixture(&dir);
    let page = leaf(&path, "kv");
    let session = session(&path);
    let holder = Core::new(path.clone(), "other".into(), session.clone()).unwrap();
    scribble(&path, page);
    let core = Core::new(path.clone(), "s".into(), session.clone()).unwrap();
    assert_eq!(aside(&dir), 0, "nothing moved");
    assert!(!core.queue_saved().unwrap());
    core.history_clear().unwrap();
    drop((core, holder, session));
    assert_eq!(next_start(&path), Some(Repair { lost: vec![UserData::Queue], saved: true }));
}
