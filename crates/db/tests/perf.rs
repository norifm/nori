//! Host perf of the library index: a large library indexed, synced again unchanged and with some songs
//! changed, searched and pruned. Not a check; prints one "perf:" line per step.
//!
//!   cargo test --release -p nori-db --test db perf:: -- --ignored --nocapture
//!   python3 tools/flame.py -- <test binary> perf:: --ignored --nocapture      (a flamegraph of it)

use std::collections::HashSet;
use std::time::Instant;

use nori_model::{Album, Artist, Song};

const SONGS: usize = 30_000;
const ALBUMS: usize = 3_000;
const ARTISTS: usize = 1_000;

fn library(changed_every: Option<usize>) -> (Vec<Artist>, Vec<Album>, Vec<Song>) {
    let words = ["blue", "night", "river", "fire", "glass", "ocean", "paper", "summer", "winter", "light", "echo", "gold"];
    let word = |k: usize| words[k % words.len()];
    let artists = (0..ARTISTS).map(|a| Artist { id: format!("ar{a}"), name: format!("{} {} {a}", word(a), word(a / 7)), ..Artist::default() }).collect();
    let albums = (0..ALBUMS)
        .map(|a| Album { id: format!("al{a}"), name: format!("{} {} {a}", word(a / 3), word(a)), artist: format!("artist {}", a % ARTISTS), artist_id: Some(format!("ar{}", a % ARTISTS)), ..Album::default() })
        .collect();
    let songs = (0..SONGS)
        .map(|s| {
            let plays = changed_every.filter(|e| s % e == 0).map_or(0, |_| 1);
            Song {
                id: format!("so{s}"),
                title: format!("{} {} {} {s}", word(s), word(s / 5), word(s / 11)),
                album: format!("album {}", s % ALBUMS),
                artist: format!("artist {}", s % ARTISTS),
                album_id: Some(format!("al{}", s % ALBUMS)),
                artist_id: Some(format!("ar{}", s % ARTISTS)),
                duration: 180 + (s % 120) as u32,
                track: (s % 12) as u32 + 1,
                year: 1970 + (s % 50) as u32,
                genre: Some(word(s / 3).to_string()),
                suffix: "flac".into(),
                play_count: plays,
                ..Song::default()
            }
        })
        .collect();
    (artists, albums, songs)
}

fn step(name: &str, f: impl FnOnce()) {
    let t = Instant::now();
    f();
    println!("perf: {name:<34} {:8.1} ms", t.elapsed().as_secs_f64() * 1000.0);
}

/// Server sync commits each page separately and may see the same page again.
#[test]
#[ignore]
fn paged_index_perf() {
    let dir = nori_testdir::TempDir::new("db-pages-perf");
    let path = dir.join("pages.db").to_string_lossy().into_owned();
    let mut c = nori_db::open(&path, "s").unwrap();
    let (_, _, songs) = library(None);
    for label in ["paged index", "paged unchanged"] {
        step(label, || {
            for page in songs.chunks(500) {
                nori_db::index(&mut c, &[], &[], page).unwrap();
            }
        });
        assert_eq!(nori_db::count(&c, nori_db::ItemKind::Song).unwrap() as usize, songs.len());
    }
}

#[test]
#[ignore]
fn index_perf() {
    let dir = nori_testdir::TempDir::new("db-perf");
    let path = dir.join("perf.db").to_string_lossy().into_owned();
    let mut c = nori_db::open(&path, "s").unwrap();
    let (artists, albums, songs) = library(None);
    let mut kept = Vec::new();
    step("index", || kept = nori_db::index(&mut c, &artists, &albums, &songs).unwrap());
    step("sync unchanged", || kept = nori_db::index(&mut c, &artists, &albums, &songs).unwrap());
    let (artists, albums, songs) = library(Some(20));
    step("sync 5% changed", || kept = nori_db::index(&mut c, &artists, &albums, &songs).unwrap());
    step("search x100", || {
        for q in ["blu", "night riv", "gold 12", "ocean", "pa", "summer light", "echo fire 3", "wi", "glass", "river 2"].iter().cycle().take(100) {
            nori_db::search(&c, q, 20).unwrap();
        }
    });
    let half: HashSet<i64> = kept.iter().copied().step_by(2).collect();
    step("prune half", || nori_db::prune(&mut c, &half).unwrap());
}

/// What the damage check adds to opening the app database: a library, cached pages, a long history and
/// downloads, against opening it with no check.
#[test]
#[ignore]
fn open_check_perf() {
    let dir = nori_testdir::TempDir::new("db-check-perf");
    let path = dir.join("perf.db").to_string_lossy().into_owned();
    {
        let mut c = nori_db::open(&path, "s").unwrap();
        let (artists, albums, songs) = library(None);
        nori_db::index(&mut c, &artists, &albums, &songs).unwrap();
        let tx = c.transaction().unwrap();
        for k in 0..3000i64 {
            tx.execute("INSERT INTO cache VALUES('s', ?1, ?2, 0)", rusqlite::params![format!("k{k}"), vec![7u8; 10_000]]).unwrap();
        }
        for k in 0..20_000i64 {
            tx.execute("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('s', ?1, ?2, 1, 1, 1, 0, 1, 1)", rusqlite::params![format!("so{}", k % SONGS as i64), k]).unwrap();
        }
        for k in 0..2000i64 {
            tx.execute("INSERT INTO downloads(server, id, ts, done, title) VALUES('s', ?1, ?2, 1, 'a title')", rusqlite::params![format!("so{k}"), k]).unwrap();
        }
        tx.commit().unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    }
    println!("perf: database {:5} MB", std::fs::metadata(&path).unwrap().len() / 1_000_000);
    let files = nori_db::repair::Disk::default();
    for _ in 0..3 {
        step("open", || drop(nori_db::open_app(&path).unwrap()));
        step("open checked", || drop(nori_db::repair::ready(&path, &files).unwrap()));
    }
    step("open checked, marked, as the app starts", || drop(nori_db::repair::first(&path, &files).unwrap()));
    std::fs::File::create(format!("{path}-check")).unwrap();
    step("whole check beside it", || assert!(nori_db::repair::sound(&path, &files)));
    std::fs::File::create(format!("{path}-check")).unwrap();
    step("open, whole check", || drop(nori_db::repair::ready(&path, &files).unwrap()));
}

/// The songs of a large library, their ids as random as a server's.
fn many(n: usize) -> Vec<Song> {
    let (_, _, some) = library(None);
    (0..n).map(|s| Song { id: format!("{:016x}", (s as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)), title: format!("{} {s}", some[s % SONGS].title), ..some[s % SONGS].clone() }).collect()
}

fn page_caches() -> Vec<i64> {
    std::env::var("NORI_CACHE_KB").unwrap_or("2000 4000 8000 16000".into()).split(' ').map(|k| k.parse().unwrap()).collect()
}

fn open_with(path: &str, kb: i64) -> rusqlite::Connection {
    let c = nori_db::open(path, "s").unwrap();
    c.execute_batch(&format!("PRAGMA cache_size=-{kb}")).unwrap();
    c
}

/// What the page cache's size costs an import in pages. `NORI_CACHE_KB` picks the sizes.
#[test]
#[ignore]
fn page_cache_import_perf() {
    let dir = nori_testdir::TempDir::new("db-cache-perf");
    let songs = many(40_000);
    for kb in page_caches() {
        let mut c = open_with(&dir.join(format!("{kb}.db")).to_string_lossy(), kb);
        let mut rows = HashSet::new();
        step(&format!("{kb} KB: import"), || songs.chunks(500).for_each(|page| drop(nori_db::index(&mut c, &[], &[], page).unwrap())));
        step(&format!("{kb} KB: unchanged"), || songs.chunks(500).for_each(|page| rows.extend(nori_db::index(&mut c, &[], &[], page).unwrap())));
        let half: HashSet<i64> = rows.iter().copied().filter(|r| r % 2 == 0).collect();
        let wrote = |c: &rusqlite::Connection| {
            let (mut now, mut high) = (0, 0);
            // SAFETY: reads a counter of an open connection.
            unsafe { rusqlite::ffi::sqlite3_db_status(c.handle(), rusqlite::ffi::SQLITE_DBSTATUS_CACHE_WRITE, &mut now, &mut high, 0) };
            now
        };
        let imported = wrote(&c);
        step(&format!("{kb} KB: prune half"), || nori_db::prune(&mut c, &half).unwrap());
        println!("perf: {kb} KB: {imported} pages written by the imports, {} by the prune", wrote(&c) - imported);
    }
}

/// What it costs a library of 100,000 songs to read: pages scrolled and jumped to, songs found by their ids, albums,
/// searches, a walk over every song; as the app opens, and again.
#[test]
#[ignore]
fn page_cache_read_perf() {
    let dir = nori_testdir::TempDir::new("db-cache-perf");
    let path = dir.join("perf.db").to_string_lossy().into_owned();
    let songs = many(100_000);
    {
        let mut c = open_with(&path, 32_000);
        songs.chunks(5_000).for_each(|page| drop(nori_db::index(&mut c, &[], &[], page).unwrap()));
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    }
    let read = |c: &rusqlite::Connection, sql: &str, args: &[&dyn rusqlite::ToSql]| {
        let mut st = c.prepare_cached(sql).unwrap();
        let mut rows = st.query(args).unwrap();
        while let Some(r) = rows.next().unwrap() {
            std::hint::black_box(nori_db::items::song(r, 0).unwrap());
        }
    };
    let select = |rest: &str| format!("SELECT {} FROM items i WHERE i.server=sid() AND i.kind=2 {rest}", nori_db::items::SONG);
    for kb in page_caches() {
        let c = open_with(&path, kb);
        for round in ["first", "again"] {
            let step = |name: &str, f: &dyn Fn()| step(&format!("{kb} KB, {round}: {name}"), f);
            let page = select("ORDER BY title_key LIMIT 100 OFFSET ?1");
            step("scroll x50", &|| (0..50).for_each(|p| read(&c, &page, &[&(p * 100)])));
            step("jump x20", &|| (0..20).for_each(|p| read(&c, &page, &[&(p * 4_900)])));
            step("ids x1000", &|| songs.iter().step_by(100).for_each(|s| read(&c, &select("AND i.id=?1"), &[&s.id])));
            step("album x100", &|| (0..100).for_each(|a| read(&c, &select("AND i.album_id=?1"), &[&format!("al{}", a * 7)])));
            for q in ["blu", "summer light", "echo fire 3", "river 2"] {
                step(&format!("search {q}"), &|| drop(nori_db::search(&c, q, 20).unwrap()));
            }
            step("every song", &|| {
                let from = nori_db::items::read_through(&c, "i.server=sid() AND i.kind=2").unwrap();
                read(&c, &format!("SELECT {} FROM {from} WHERE i.server=sid() AND i.kind=2", nori_db::items::SONG), &[]);
            });
        }
        let used = |c: &rusqlite::Connection| {
            let (mut now, mut high) = (0, 0);
            // SAFETY: reads a counter of an open connection.
            unsafe { rusqlite::ffi::sqlite3_db_status(c.handle(), rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED, &mut now, &mut high, 0) };
            now / 1024
        };
        let full = used(&c);
        c.execute_batch("PRAGMA shrink_memory").unwrap();
        println!("perf: {kb} KB: the cache holds {full} KB, {} KB once shrunk", used(&c));
    }
}
