//! How the core's calls grow with what an account holds: each timed over a library of 1,000, 10,000 and
//! 100,000 songs, all of them played, downloaded, queued and on one playlist. Not a check; it prints a
//! table of milliseconds and allocations. `x` is the last tenfold's growth: 10 is one step a song, 1 a
//! call that does not notice.
//!
//!   cargo test --release -p nori-core --lib scale:: -- --ignored --nocapture
//!   NORI_SCALE=1000,30000 NORI_SCALE_ONLY=queue ...

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::time::Instant;

use nori_model::{ItemKey, Keyed};

use crate::browse::{AlbumSort, LibraryFilter, LibrarySort, StatsPeriod, StatsSource};
use crate::cache_policy::{Page, Read};
use crate::client::tests::{block, client};
use crate::playlist::Hand;
use crate::{db, Album, Artist, Song};

struct Counting;

thread_local! {
    static MADE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

fn note(bytes: usize) {
    let _ = MADE.try_with(|m| m.set((m.get().0 + 1, m.get().1 + bytes as u64)));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size());
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note(n);
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const WORDS: [&str; 12] = ["blue", "night", "river", "fire", "glass", "ocean", "paper", "summer", "winter", "light", "echo", "gold"];

fn word(k: usize) -> &'static str {
    WORDS[k % WORDS.len()]
}

fn library(n: usize) -> (Vec<Artist>, Vec<Album>, Vec<Song>) {
    let (albums, artists) = (n / 10, n / 30 + 1);
    let artist_name = |a: usize| format!("{} {} {a}", word(a), word(a / 7));
    let album_name = |a: usize| format!("{} {} {a}", word(a / 3), word(a));
    (
        (0..artists).map(|a| Artist { id: format!("ar{a}"), name: artist_name(a), album_count: Some(3), ..Artist::default() }).collect(),
        (0..albums)
            .map(|a| Album {
                id: format!("al{a}"),
                name: album_name(a),
                artist: artist_name(a % artists),
                artist_id: Some(format!("ar{}", a % artists)),
                cover_art: Some(format!("al-{a}")),
                song_count: 10,
                year: 1970 + (a % 50) as u32,
                genre: Some(word(a / 3).to_string()),
                created: Some(format!("20{:02}-0{}-1{}T00:00:00Z", 10 + a % 15, 1 + a % 9, a % 9)),
                starred: a % 40 == 0,
                ..Album::default()
            })
            .collect(),
        (0..n)
            .map(|s| Song {
                // In no relation to the order the songs came in, as Navidrome's are.
                id: format!("{:016x}aBcDeF", (s as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)),
                title: format!("{} {} {} {s}", word(s), word(s / 5), word(s / 11)),
                album: album_name(s % albums),
                artist: artist_name(s % albums % artists),
                album_id: Some(format!("al{}", s % albums)),
                artist_id: Some(format!("ar{}", s % albums % artists)),
                cover_art: Some(format!("mf-{s}")),
                duration: 180 + (s % 120) as u32,
                track: (s % 12) as u32 + 1,
                year: 1970 + (s % albums % 50) as u32,
                genre: Some(word(s % albums / 3).to_string()),
                created: Some(format!("20{:02}-0{}-1{}T00:00:00Z", 10 + s % 15, 1 + s % 9, s % 9)),
                suffix: "flac".into(),
                size: 30_000_000,
                bit_rate: 900,
                play_count: (s % 17) as u32,
                starred: s % 40 == 0,
                ..Song::default()
            })
            .collect(),
    )
}

/// One call's cost: ms, allocations, bytes.
type Cost = (f64, u64, u64);

struct Table {
    rows: Vec<(String, Vec<Cost>)>,
    only: Option<String>,
    size: usize,
}

impl Table {
    /// Times `f`, the median of up to nine runs (fewer when slow), after one that warms it.
    fn row<R>(&mut self, name: &str, mut f: impl FnMut() -> R) {
        if self.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            return;
        }
        let started = Instant::now();
        black_box(f());
        let first = started.elapsed().as_secs_f64();
        let runs = if first > 0.5 { 1 } else if first > 0.05 { 3 } else { 9 };
        let mut costs: Vec<Cost> = (0..runs)
            .map(|_| {
                let before = MADE.with(Cell::get);
                let t = Instant::now();
                let r = black_box(f());
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let after = MADE.with(Cell::get);
                drop(r);
                (ms, after.0 - before.0, after.1 - before.1)
            })
            .collect();
        costs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let cost = costs[costs.len() / 2];
        match self.rows.iter_mut().find(|r| r.0 == name) {
            Some(r) => r.1.push(cost),
            None => {
                let mut v = vec![(f64::NAN, 0, 0); self.size];
                v.push(cost);
                self.rows.push((name.into(), v));
            }
        }
    }
}

fn run(t: &mut Table, n: usize) {
    let dir = nori_testdir::TempDir::new("core-scale");
    let path = dir.join("nori.db").to_string_lossy().into_owned();
    let (artists, albums, songs) = library(n);
    let ids: Vec<ItemKey> = songs.iter().map(Keyed::key).collect();
    let now = db::now_ms();
    let opened = || {
        let core = crate::Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        core
    };
    // The account first: another one's first sign-in empties the index.
    drop(opened());
    {
        let mut c = db::open(&path, "t").unwrap();
        t.row("index: whole library, first", || db::clear_library(&c).unwrap());
        let started = Instant::now();
        db::index(&mut c, &artists, &albums, &songs).unwrap();
        println!("scale: {n} songs indexed in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
        let tx = c.transaction().unwrap();
        for (k, s) in songs.iter().enumerate() {
            tx.prepare_cached("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES('t', ?1, ?2, 200000, 200000, 1, 0, ?3, ?4)")
                .unwrap()
                .execute(rusqlite::params![s.id, now - k as i64 * 300_000, k as i64 % 24, (now / 86_400_000) - k as i64 / 288])
                .unwrap();
            tx.prepare_cached("INSERT INTO song_stats(server, song_id, plays, skips, last_played_ms, heard_ms_total, taste) VALUES('t', ?1, ?2, ?3, ?4, 200000, ?5)")
                .unwrap()
                .execute(rusqlite::params![s.id, 1 + k as i64 % 5, k as i64 % 3, now - k as i64 * 300_000, (k % 100) as f64])
                .unwrap();
            tx.prepare_cached(&db::items::add_download_sql()).unwrap().execute(rusqlite::params_from_iter(db::items::download_params(s, k as i64, None))).unwrap();
        }
        tx.execute("UPDATE downloads SET done=1", []).unwrap();
        tx.commit().unwrap();
    }
    t.row("open: core", || crate::Core::new(path.clone(), "t".into(), Default::default()).unwrap());
    let core = opened();
    assert_eq!(core.index_size().unwrap().songs, n as u32, "the whole library is listed");

    t.row("index: again, unchanged (500)", || db::index(&mut core.db.lock(), &[], &[], &songs[..500.min(n)]).unwrap());
    t.row("search: one letter", || core.local_search("n".into(), 20).unwrap());
    t.row("search: word", || core.local_search("night".into(), 20).unwrap());
    t.row("search: two words", || core.local_search("night riv".into(), 20).unwrap());
    t.row("search: ranked", || core.local_search_ranked("night riv".into(), 20).unwrap());
    t.row("search: one song", || core.local_search(format!("gold {}", n / 2), 20).unwrap());
    t.row("index: size", || core.index_size().unwrap());
    for sort in ["TITLE", "ARTIST", "ALBUM", "YEAR", "ADDED", "RECENT", "PLAYS", "LONGEST"] {
        // Past the page kept of the last list shown.
        t.row(&format!("songs: {sort} first page"), || {
            *core.first_songs.lock() = None;
            core.songs_page(sort.into(), false, false, 0, 0, 0).unwrap()
        });
        t.row(&format!("songs: {sort} last page"), || core.songs_page(sort.into(), false, false, 0, 0, n as u32 - 200).unwrap());
    }
    t.row("songs: starred first page", || {
        *core.first_songs.lock() = None;
        core.songs_page("TITLE".into(), false, true, 0, 0, 0).unwrap()
    });
    // Its releases alone are shown until the server answers; the whole page is for a server out of reach.
    let artist = Read::ArtistById { id: "ar7".into() };
    let (ahead, _) = client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
    db::index(&mut ahead.core.db.lock(), &artists, &albums, &songs).unwrap();
    t.row("artist: page ahead", || ahead.page_ahead(&artist).unwrap().unwrap());
    t.row("artist: page offline", || ahead.indexed_page(&artist).unwrap().unwrap());
    // Ten lists hold the whole library between them; "night" names none of them, "list" all.
    #[derive(serde::Serialize)]
    struct List<'a> {
        name: String,
        songs: Vec<&'a str>,
    }
    for (i, chunk) in songs.chunks(n / 10).enumerate() {
        let list = List { name: format!("List {i}"), songs: chunk.iter().map(|s| s.id.as_str()).collect() };
        db::kv_store(&ahead.core.db.lock(), &format!("local_list/l{i}"), &list).unwrap();
    }
    for (name, query) in [("none named", "night"), ("one named", "list 3"), ("all named", "list")] {
        let read = Read::Search { query: query.into(), songs: 20, albums: 20, artists: 20 };
        t.row(&format!("local search: playlists, {name}"), || crate::providers::local::reads::page(&ahead.core, read.clone(), &[]).unwrap().unwrap());
    }

    let genre = LibraryFilter { genre: Some("river".into()), ..Default::default() };
    let find = |words: &str| LibraryFilter { find: words.into(), ..Default::default() };
    t.row("songs: found by a letter", || core.songs_filtered("TITLE".into(), false, false, find("n"), 0).unwrap());
    t.row("songs: found by a word few have", || core.songs_filtered("TITLE".into(), false, false, find("zzyzx"), 0).unwrap());
    t.row("songs: one genre", || core.songs_filtered("TITLE".into(), false, false, genre.clone(), 0).unwrap());
    for sort in [AlbumSort::Newest, AlbumSort::Recent, AlbumSort::Frequent, AlbumSort::ByName, AlbumSort::ByArtist, AlbumSort::ByGenre] {
        t.row(&format!("albums: {sort:?} first page"), || core.albums_indexed(sort, false, 0, 100).unwrap());
    }
    t.row("albums: ByName last page", || core.albums_indexed(AlbumSort::ByName, false, (n / 10) as u32 - 50, 100).unwrap());
    t.row("albums: one genre", || core.albums_filtered(AlbumSort::ByName, false, false, genre.clone(), 0, 100).unwrap());
    t.row("artists: in order", || core.artists_in_order(artists.clone(), crate::browse::ArtistSort::Frequent, false).unwrap());
    t.row("facets: songs", || core.library_facets(false).unwrap());
    t.row("facets: albums", || core.library_facets(true).unwrap());
    t.row("genres: tiles", || core.genre_tiles(50).unwrap());
    t.row("genres: summary", || core.scope_summary(genre.clone()).unwrap());
    t.row("genres: artists", || core.artists_in(genre.clone()).unwrap());
    t.row("decades: tiles", || core.browse_decades().unwrap());
    for sort in [LibrarySort::Favorite, LibrarySort::Recent, LibrarySort::Frequent, LibrarySort::ByName, LibrarySort::Random] {
        // As after a song ended: nothing kept of the listens.
        t.row(&format!("overview: {sort:?}"), || {
            (*core.recent.lock(), *core.first_songs.lock()) = (None, None);
            core.library_overview(Vec::new(), sort, false, 7).unwrap()
        });
    }

    t.row("history: page", || core.history_page(None).unwrap());
    t.row("history: week", || core.stats_page(StatsPeriod::Week, StatsSource::Device, 0).unwrap());
    t.row("history: year", || core.stats_page(StatsPeriod::Year, StatsSource::Device, 0).unwrap());
    t.row("history: all time", || core.stats_page(StatsPeriod::AllTime, StatsSource::Device, 0).unwrap());
    t.row("history: one listen", || crate::history::record(&mut core.db.lock(), &songs[n / 2], now, 200_000, 0, now).unwrap());

    {
        use nori_library::mixes;
        t.row("mixes: quick picks", || mixes::quick_picks(&core.db.lock(), 50, 7, now).unwrap());
        t.row("mixes: listen again", || mixes::listen_again(&core.db.lock(), 50, 7, now).unwrap());
        t.row("mixes: rewind", || mixes::rewind(&core.db.lock(), 50, 7, now).unwrap());
        t.row("mixes: top", || mixes::top(&core.db.lock(), 50, now).unwrap());
        t.row("mixes: discover", || mixes::discover(&core.db.lock(), 50, 7, now, &Default::default()).unwrap());
        t.row("mixes: shuffle the library", || core.songs_drawn(("", false), false, &Default::default(), &Default::default(), 600, 7).unwrap());
        t.row("mixes: instant", || mixes::instant(&core.db.lock(), &songs[n / 2].id, 50, 7, now).unwrap());
        t.row("mixes: weighted shuffle", || mixes::weighted_shuffle_order(&songs, 7));
    }
    {
        use nori_library::mixes::radio::{songs_of, Recording};
        // What ListenBrainz answers for three seeds: the first half named by title, the rest not in the library.
        let said: Vec<Vec<Recording>> = (0..3)
            .map(|seed| {
                (0..50)
                    .map(|i| {
                        let s = &songs[(seed * 50 + i) % n];
                        let title = if i < 25 { s.title.clone() } else { format!("not here {seed} {i}") };
                        Recording { music_brainz_id: format!("mb-{seed}-{i}"), artist: s.artist.clone(), title }
                    })
                    .collect()
            })
            .collect();
        t.row("radio: named songs, three seeds", || {
            let found = songs_of(&core.db.lock(), &[&said[0], &said[1], &said[2]]).unwrap();
            assert!(found.iter().all(|f| f.len() == 25));
            found
        });
    }
    t.row("mixes: favourites", || core.mix_favourites(songs.clone()));
    core.mix_favourites(songs.clone());
    t.row("mixes: cards", || core.mix_cards(true));

    for s in crate::smart::smart_defaults() {
        t.row(&format!("smart: {}", s.id), || core.smart_page(s.id.clone(), 200).unwrap().unwrap());
    }

    t.row("downloads: list", || core.downloads(true).unwrap());
    t.row("downloads: ids", || core.download_ids(true).unwrap());
    t.row("downloads: counts", || core.download_counts());
    t.row("downloads: queue counts", || core.download_queue_counts().unwrap());
    t.row("downloads: screen", || core.download_sections().unwrap());
    // The whole library on its way, then all of it saved and waiting for its lyrics and analysis.
    let (coming, _) = client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
    coming.core.download_queue(songs.clone()).unwrap();
    t.row("downloads: screen, all waiting", || coming.core.download_sections().unwrap());
    // As many as a long evening's downloads: the songs worked on are listed whole.
    let some = &ids[..n / 10];
    coming.core.downloads.with(|d| some.iter().for_each(|id| _ = d.followed(id, crate::transfers::COMPLETED, 0)));
    coming.core.download_settle(some.to_vec(), vec![true; some.len()]).unwrap();
    assert_eq!(coming.core.download_sections().unwrap().saved as usize, some.len());
    t.row("downloads: screen, a tenth processing", || coming.core.download_sections().unwrap());
    t.row("downloads: library", || core.downloaded_library().unwrap());
    t.row("downloads: album", || core.downloaded_album("al7".into(), None).unwrap());
    t.row("downloads: artist", || core.downloaded_artist("ar7".into(), "x".into(), None).unwrap());
    t.row("downloads: by profile", || core.downloads_by_profile().unwrap());
    t.row("downloads: names unsettled", || core.download_names_unsettled());
    t.row("downloads: unanalysed", || core.download_unanalysed().unwrap());
    t.row("downloads: ask", || core.download_ask(songs.clone(), None));
    t.row("downloads: finished", || core.download_finished(&ids[n / 2]).unwrap());
    t.row("downloads: settle one", || core.download_settle(vec![ids[n / 2].clone()], vec![true]).unwrap());

    let s = &core.session;
    t.row("queue: register", || s.register(songs.clone()));
    t.row("queue: set", || s.set(ids.clone(), Some(0), false, None));
    t.row("queue: set shuffled", || s.set(ids.clone(), Some(0), true, None));
    t.row("queue: view, held", || s.view(s.view(0).list_rev));
    let rev = s.view(0).list_rev;
    t.row("queue: view of a held list", || s.view(rev));
    t.row("queue: view, whole", || s.view(0));
    let mut at = 0;
    t.row("queue: next song", || {
        at += 1;
        s.moved_to(at);
        (s.window(), s.gain(false), s.rev())
    });
    t.row("queue: rows", || core.queue_rows(n as u32, at));
    t.row("queue: play next", || s.take(1, vec![ids[5].clone()], vec![Hand::Next]));
    t.row("queue: remove one", || s.remove(1, 2));
    t.row("queue: move one", || s.move_range(2, 3, 10));
    t.row("queue: shuffle off and on", || (s.shuffle(false), s.shuffle(true)));
    t.row("queue: clear and put back", || (s.clear_upcoming(), s.restore_all()));
    t.row("queue: one song's record", || s.songs(vec![ids[3].clone()]));
    let mut ms = 0;
    t.row("queue: save, place only", || {
        ms += 1;
        core.playlist_save(ms).unwrap()
    });
    t.row("queue: save, song added", || {
        s.take(1, vec![ids[5].clone()], vec![Hand::Next]);
        core.playlist_save(1).unwrap()
    });
    t.row("queue: load", || core.load_queue().unwrap());
    t.row("queue: saved?", || core.queue_saved().unwrap());

    // Only the offer is read at startup, even when the previous queue held the whole library.
    s.register(songs.clone());
    s.set(ids.clone(), Some(0), false, None);
    s.take(1, vec![ids[5].clone()], vec![Hand::Next]);
    t.row("previous: capture", || core.queue_replaced_at(None, 1000, &[], false));
    core.queue_replaced_at(None, 1000, &[], false);
    s.set(vec![ids[0].clone()], Some(0), false, None);
    core.playlist_save(0).unwrap();
    let previous = core.previous_id().unwrap();
    t.row("previous: read header", || {
        *core.previous.lock() = Default::default();
        core.read_previous();
        core.previous_queue().unwrap()
    });
    t.row("previous: read songs", || assert!(core.previous_prepare(previous).unwrap()));

    // A playlist of the whole library, and as many playlists as albums, as the server answers them.
    let (c, fake) = client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
    let entry: Vec<String> = songs
        .iter()
        .map(|s| {
            format!(
                r#"{{"id":"{}","title":"{}","album":"{}","artist":"{}","albumId":"{}","artistId":"{}","coverArt":"{}","duration":{},"track":{},"year":{},"suffix":"flac","bitRate":900,"size":30000000,"isDir":false,"replayGain":{{"trackGain":-6.5,"albumGain":-6.1}}}}"#,
                s.id, s.title, s.album, s.artist, s.album_id.as_deref().unwrap(), s.artist_id.as_deref().unwrap(), s.cover_art.as_deref().unwrap(), s.duration, s.track, s.year
            )
        })
        .collect();
    let body = format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","playlist":{{"id":"p1","name":"All","owner":"u","songCount":{n},"duration":1,"entry":[{}]}}}}}}"#, entry.join(","));
    let read = Read::PlaylistById { id: "p1".into() };
    t.row("playlist: page asked", || {
        c.drop_cached(vec!["".into()]).unwrap();
        fake.answer(&body);
        block(c.read_fetch(read.clone(), None, None)).unwrap()
    });
    t.row("playlist: page kept", || c.read_stored(read.clone()).unwrap());
    let page = crate::PlaylistDetail { songs: songs.clone(), ..Default::default() };
    t.row("playlist: overlay", || c.overlaid(&read, Page::PlaylistPage { v: page.clone() }));
    t.row("playlist: clone alone", || page.clone());

    // Most of a library is never played: the mixes of what was go by the songs played.
    core.db.lock().execute("DELETE FROM song_stats WHERE song_id NOT IN (SELECT song_id FROM song_stats ORDER BY last_played_ms DESC LIMIT 1000)", []).unwrap();
    t.row("mixes: top, 1000 played", || nori_library::mixes::top(&core.db.lock(), 50, now).unwrap());
    t.row("mixes: quick picks, 1000 played", || nori_library::mixes::quick_picks(&core.db.lock(), 50, 7, now).unwrap());
}

#[test]
#[ignore]
fn scale() {
    let sizes: Vec<usize> = std::env::var("NORI_SCALE").unwrap_or("1000,10000,100000".into()).split(',').map(|s| s.parse().unwrap()).collect();
    let mut t = Table { rows: Vec::new(), only: std::env::var("NORI_SCALE_ONLY").ok(), size: 0 };
    for (i, &n) in sizes.iter().enumerate() {
        t.size = i;
        run(&mut t, n);
    }
    print!("{:<34}", "scale: ms (allocations, KB)");
    sizes.iter().for_each(|n| print!("{n:>28}"));
    println!("{:>8}", "x");
    for (name, costs) in &t.rows {
        print!("{name:<34}");
        costs.iter().for_each(|c| print!("{:>28}", format!("{:.3} ({}, {})", c.0, c.1, c.2 / 1024)));
        let grown = match costs[..] {
            [.., a, b] => b.0 / a.0,
            _ => f64::NAN,
        };
        println!("{grown:>8.1}");
    }
}
