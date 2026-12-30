//! A profile of two sources whose songs share an id: each queued entry streams from its own source, as
//! that source's account, and plays its own bytes. Runs over the test's own core and a second account of
//! its server.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use common::card::{Card, Pull};
use common::{NoApi, Stepper, Virtual};
use crate::common;
use nori_core::client::Client;
use nori_core::settings::{SavedServer, ServerKind};
use nori_core::transfers::HeldState;
use nori_core::{Core, ItemKey, Keyed, Song};
use nori_engine::core::{settings, Analyses, CoreApp, CoreLibrary, CoreQueue, Downloader, MobileData};
use nori_engine::{Body, ByteSource, Config, Engine, Library, Source, State, Store};
use parking_lot::Mutex;

const RATE: u32 = 44_100;
const SECS: usize = 3;

/// A 16-bit stereo song of `hz`.
fn tone(hz: f64) -> Vec<u8> {
    let samples: Vec<i16> = (0..RATE as usize * SECS).flat_map(|i| {
        let v = ((i as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() * 12_000.0) as i16;
        [v, v]
    }).collect();
    common::wav(RATE, &samples)
}

/// The server: song `1` as each account (`u=`) has it, and every stream address asked for.
struct Server {
    songs: Vec<(&'static str, Arc<Vec<u8>>)>,
    asked: Mutex<Vec<String>>,
}

impl ByteSource for Server {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push(url.to_string());
        let file = self.songs.iter().find(|(user, _)| url.contains(&format!("u={user}&"))).map(|(_, f)| f.clone()).ok_or("no such account")?;
        let mut c = Cursor::new(file.as_ref().clone());
        c.set_position(from);
        Ok(Body { start: from, len: Some(file.len() as u64), reader: Box::new(c) })
    }
}

/// The frequency of `seconds` of the left channel of `heard` from `from` (s), from its zero crossings.
fn hz(heard: &[f32], from: f64, seconds: f64) -> f64 {
    let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
    let w = &left[(from * RATE as f64) as usize..((from + seconds) * RATE as f64) as usize];
    w.windows(2).filter(|p| (p[0] < 0.0) != (p[1] < 0.0)).count() as f64 / 2.0 / seconds
}

/// Both entries of song `1`, the profile's own and the second account's, are queued and played: each
/// asked of its own account, each heard as its own source has it, the second after the first. Different
/// songs under one id (two servers numbering their songs) and the same song on two accounts.
#[test]
fn one_id_in_two_sources_plays_twice_each_from_its_source() {
    // (what, the own account's song, the second account's)
    let cases = [("different songs under one id", 330.0, 880.0), ("the same song on two accounts", 440.0, 440.0)];
    for (what, own_hz, theirs_hz) in cases {
        let dir = nori_testdir::TempDir::new("sources-engine");
        let (core, client) = common::own_core(&dir, |p| (p.auto_mix, p.crossfade_sec, p.replay_gain) = (nori_core::settings::AutoMixMode::Off, 0, nori_core::settings::GainMode::Off));
        let second = SavedServer { id: "acct2".into(), url: "http://music.test".into(), user: "v".into(), password: "q".into(), ..Default::default() };
        core.clone().open_source(dir.join("nori.db").to_string_lossy().into_owned(), second, Arc::new(NoApi::default()), nori_core::covers::CoverNet::new()).unwrap();
        let own = Song { id: "1".into(), title: "Mine".into(), duration: SECS as u32, suffix: "wav".into(), ..Default::default() };
        let theirs = Song { title: "Theirs".into(), source: Some("acct2".into()), ..own.clone() };
        core.session.register(vec![own.clone(), theirs.clone()]);
        core.session.set(vec![own.key(), theirs.key()], Some(0), false, None);

        let server = Arc::new(Server { songs: vec![("u", Arc::new(tone(own_hz))), ("v", Arc::new(tone(theirs_hz)))], asked: Mutex::default() });
        let analyses = Analyses::of(client.clone());
        let library = CoreLibrary { client, bytes: server.clone(), store: None, analyses: analyses.clone() };
        let prefs = core.session.settings.current().unwrap();
        let card = Card::new();
        let clock = Virtual::default();
        let events = Arc::new(Mutex::new(Vec::new()));
        let said = events.clone();
        let engine = common::Running(Engine::start_on(library, CoreApp::new(core.session.clone(), analyses), CoreQueue(core.session.clone()), Box::new(card.clone()), None, Config { memory_mb: 64, settings: settings(&prefs, Default::default()), ..Config::default() }, clock.clone(), move |e| said.lock().push(e)));
        let time: Stepper<Pull> = Stepper::new(clock, card.pull.clone());
        engine.queue_changed();
        engine.play_at(0, 0);
        assert!(time.until(Duration::from_secs(20), || engine.status().state == State::Ended), "{what}: {:?}", engine.status());

        let songs: Vec<ItemKey> = events.lock().iter().filter_map(|e| match e { nori_engine::Event::Song { id, .. } => Some(id.clone()), _ => None }).collect();
        assert_eq!(songs, [own.key(), theirs.key()], "{what}: each entry is said as its own");
        let asked = server.asked.lock().clone();
        assert!(asked.len() == 2 && asked[0].contains("u=u&") && asked[1].contains("u=v&"), "{what}: each asked of its own account: {asked:?}");
        let heard = card.heard.lock().clone();
        let (first, second) = (hz(&heard, 0.5, 2.0), hz(&heard, SECS as f64 + 0.5, 2.0));
        assert!((first - own_hz).abs() < 5.0 && (second - theirs_hz).abs() < 5.0, "{what}: heard {first} Hz then {second} Hz");
    }
}

/// The network off: every address asked for is noted and fails.
#[derive(Default)]
struct Offline {
    asked: Mutex<Vec<String>>,
}

impl ByteSource for Offline {
    fn open(&self, url: &str, _from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push(url.to_string());
        Err("the network is off".into())
    }
}

/// Saved profile `id` on the test's server, as account `u`.
fn account(id: &str) -> SavedServer {
    SavedServer { id: id.into(), url: "http://music.test".into(), user: "u".into(), password: "p".into(), ..Default::default() }
}

#[test]
fn an_unreadable_copy_plays_the_original_server_song() {
    let dir = nori_testdir::TempDir::new("copy-fallback");
    let db = dir.join("nori.db").to_string_lossy().into_owned();
    let music = dir.join("music");
    std::fs::create_dir(&music).unwrap();
    let path = music.join("tone.wav");
    let bytes = tone(440.0);
    std::fs::write(&path, &bytes).unwrap();
    let (core, client) = common::own_core(&dir, |_| {});
    let kinds = nori_core::providers::Kinds::builtin();
    kinds.set_files(Arc::new(nori_local::Disk::folders()));
    core.use_kinds(kinds);
    core.configure_profile(SavedServer { id: "test".into(), kind: ServerKind::Group, members: vec!["nd".into(), "local".into()], ..Default::default() }).unwrap();
    let local = SavedServer { id: "local".into(), kind: ServerKind::Local, folders: vec![music.to_string_lossy().into_owned()], ..Default::default() };
    for member in [account("nd"), local] {
        core.clone().open_source(db.clone(), member, Arc::new(NoApi::default()), Default::default()).unwrap();
    }
    let song = Song { id: "1".into(), title: "Tone".into(), duration: SECS as u32, suffix: "wav".into(), path: Some("tone.wav".into()), size: bytes.len() as u64, ..Default::default() };
    nori_core::db::index(&mut nori_core::db::open(&db, "nd").unwrap(), &[], &[], &[song]).unwrap();
    nori_core::transport::block_on(client.sync_automatic(true)).unwrap();
    let song = core.songs_page("title".into(), false, false, 0, 0, 0).unwrap().songs.remove(0);
    assert_eq!(song.source.as_deref(), Some("nd"));
    std::fs::write(&path, b"damaged since the scan").unwrap();
    assert!(client.file_of(&song.key()).is_some(), "the file is still present");
    core.session.register(vec![song.clone()]);
    core.session.set(vec![song.key()], Some(0), false, None);
    let server = Arc::new(Server { songs: vec![("u", Arc::new(bytes))], asked: Mutex::default() });
    let analyses = Analyses::of(client.clone());
    let library = CoreLibrary { client, bytes: server.clone(), store: None, analyses: analyses.clone() };
    let card = Card::new();
    let clock = Virtual::default();
    let engine = common::Running(Engine::start_on(library, CoreApp::new(core.session.clone(), analyses), CoreQueue(core.session.clone()), Box::new(card.clone()), None, Config::default(), clock.clone(), |_| {}));
    let time = Stepper::new(clock, card.pull.clone());
    engine.play_at(0, 0);
    assert!(time.until(Duration::from_secs(20), || engine.status().state == State::Ended), "{:?}", engine.status());
    let asked = server.asked.lock();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("/rest/stream?") && asked[0].contains("&id=1"));
    assert!((card.last_second_hz() - 440.0).abs() < 5.0);
}

/// Profile `id`'s own view of the database at `db`, opened as a client opens it: its core and client.
fn profile(db: &str, id: &str) -> (Arc<Core>, Arc<Client>) {
    let core = Core::new(db.into(), id.into(), Default::default()).unwrap();
    core.configure_profile(account(id)).unwrap();
    let client = Client::new(core.clone(), Arc::new(NoApi::default()), Default::default());
    client.set_profile(nori_core::net_profile(&account(id)));
    (core, client)
}

/// Group `id` of `members` over the database at `db`, each member opened as its source: its core and
/// client.
fn group(db: &str, id: &str, members: &[&str]) -> (Arc<Core>, Arc<Client>) {
    let core = Core::new(db.into(), id.into(), Default::default()).unwrap();
    core.configure_profile(SavedServer { id: id.into(), kind: ServerKind::Group, members: members.iter().map(|m| m.to_string()).collect(), ..Default::default() }).unwrap();
    for member in members {
        core.clone().open_source(db.into(), account(member), Arc::new(NoApi::default()), nori_core::covers::CoverNet::new()).unwrap();
    }
    let client = Client::new(core.clone(), Arc::new(NoApi::default()), Default::default());
    (core, client)
}

/// Where `library` plays `id` from: its download's file, else a panic saying `what`.
fn played_from_file(library: &mut CoreLibrary, id: &ItemKey, what: &str) -> std::path::PathBuf {
    match library.locate(id).unwrap().source {
        Source::File(files) if files.len() == 1 => files[0].clone(),
        _ => panic!("{what}: {id} does not play from its download"),
    }
}

#[test]
fn a_custom_download_reopens_offline_without_taking_a_matching_music_file() {
    let dir = nori_testdir::TempDir::new("visible-download");
    let db = dir.join("nori.db").to_string_lossy().into_owned();
    let (core, client) = profile(&db, "nd");
    let music = dir.join("music");
    let card = dir.join("card");
    let album = card.join("Band").join("Album");
    std::fs::create_dir_all(&album).unwrap();
    let other = album.join("01 - One.wav");
    std::fs::write(&other, b"mine").unwrap();
    nori_engine::store::prepare_download_folder(&music, &card).unwrap();
    let settings = core.session.settings.clone();
    settings.open(&db).unwrap();
    settings.edit_by_name("downloadFolder", card.to_str().unwrap()).unwrap();
    let open = || Store::open_for(music.clone(), settings.clone()).unwrap();
    let id = ItemKey::own("1");
    let song = tone(440.0);
    let server = Arc::new(Server { songs: vec![("u", Arc::new(song.clone()))], asked: Mutex::default() });
    let queued = Song { id: "1".into(), artist: "Band".into(), album: "Album".into(), title: "One".into(), track: 1, duration: SECS as u32, suffix: "flac".into(), ..Default::default() };
    core.download_queue(vec![queued]).unwrap();
    // Let publication and the quality probe succeed, then fail settlement.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER interrupt_settlement BEFORE UPDATE OF done ON downloads
        WHEN new.done=1 BEGIN SELECT raise(ABORT, 'interrupted'); END;").unwrap();
    let run = |bytes: Arc<dyn ByteSource>| {
        let d = Downloader::new(client.clone(), bytes, open(), Analyses::of(client.clone()));
        d.start(1);
        d.wait();
    };
    run(server.clone());
    assert!(!core.download_finished(&id).unwrap());
    let store = open();
    let name = core.download_name(&id);
    let saved = album.join("01 - One (2).wav");
    assert_eq!(store.downloaded(&name), Some(saved.clone()));
    assert!(store.saved_downloads().has(&name, true));
    assert_eq!(store.download_bytes_of(std::slice::from_ref(&name)), song.len() as u64);
    let offline = Arc::new(Offline::default());
    run(offline.clone());
    assert!(offline.asked.lock().is_empty());
    assert!(!core.download_finished(&id).unwrap());

    // A changed target must actually replace the previous encoding.
    let mut prefs = settings.current().unwrap();
    let original = prefs.clone();
    prefs.download = nori_core::settings::SavedQuality { bit_rate: if prefs.download.bit_rate == 128 { 192 } else { 128 }, format: "opus".into() };
    settings.put(prefs);
    let replacement = tone(880.0);
    let second = Arc::new(Server { songs: vec![("u", Arc::new(replacement.clone()))], asked: Mutex::default() });
    run(second.clone());
    assert_eq!(second.asked.lock().len(), 1);
    assert!(std::fs::read(&saved).unwrap() == replacement);

    // Replacing a managed file must leave the user's copy alone.
    std::fs::write(&saved, b"changed").unwrap();
    run(server.clone());
    assert_eq!(server.asked.lock().len(), 2);
    assert_eq!(std::fs::read(&saved).unwrap(), b"changed");
    let changed = saved;
    let saved = album.join("01 - One (3).wav");
    assert_eq!(store.downloaded(&name), Some(saved.clone()));
    sql.execute_batch("DROP TRIGGER interrupt_settlement").unwrap();
    run(offline.clone());
    assert!(core.download_finished(&id).unwrap());
    settings.put(original);
    assert!(offline.asked.lock().is_empty());
    let mut library = CoreLibrary { client: client.clone(), bytes: offline.clone(), store: Some(store.clone()), analyses: Analyses::of(client.clone()) };
    assert_eq!(played_from_file(&mut library, &id, "custom folder"), saved);
    assert!(offline.asked.lock().is_empty());
    assert!(std::fs::read(&saved).unwrap() == song);
    store.delete_downloads(&[name]).unwrap();
    assert!(!saved.exists());
    assert_eq!(std::fs::read(&changed).unwrap(), b"changed");
    assert_eq!(std::fs::read(&other).unwrap(), b"mine");
}

/// Song `1` of member `nd`, downloaded in one view of `nd`'s rows, plays from that file in the other
/// with the network off, whichever view saved it: `nd`'s own profile or group `g` of it. Removed there as
/// the host removes it, its file goes and the view that saved it no longer has it.
#[test]
fn a_download_plays_from_its_profile_and_from_its_group() {
    let key = |in_group: bool| ItemKey { source: in_group.then(|| "nd".to_string()), id: "1".into() };
    for saved_in_group in [false, true] {
        let what = if saved_in_group { "saved in the group" } else { "saved in the profile" };
        let dir = nori_testdir::TempDir::new("sources-download");
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let open = |in_group: bool| if in_group { group(&db, "g", &["nd"]) } else { profile(&db, "nd") };
        let store = Store::open(dir.join("music"), 64 << 20).unwrap();
        let song = tone(440.0);

        let saved = {
            let (core, client) = open(saved_in_group);
            let server = Arc::new(Server { songs: vec![("u", Arc::new(song.clone()))], asked: Mutex::default() });
            let queued = Song { id: "1".into(), title: "One".into(), duration: SECS as u32, suffix: "wav".into(), source: key(saved_in_group).source, ..Default::default() };
            core.download_queue(vec![queued]).unwrap();
            let d = Downloader::new(client.clone(), server.clone(), store.clone(), Analyses::of(client.clone()));
            d.start(1);
            d.wait();
            assert_eq!(server.asked.lock().len(), 1, "{what}: fetched");
            store.downloaded(&core.download_name(&key(saved_in_group))).unwrap_or_else(|| panic!("{what}: saved"))
        };

        let played_in_group = !saved_in_group;
        let (core, client) = open(played_in_group);
        let offline = Arc::new(Offline::default());
        let mut library = CoreLibrary { client: client.clone(), bytes: offline.clone(), store: Some(store.clone()), analyses: Analyses::of(client.clone()) };
        let file = played_from_file(&mut library, &key(played_in_group), what);
        assert_eq!(file, saved, "{what}: the file the other view saved");
        assert!(std::fs::read(&file).unwrap() == song, "{what}: its bytes");
        assert!(offline.asked.lock().is_empty(), "{what}: nothing asked of the network: {:?}", offline.asked.lock());

        let name = core.download_name(&key(played_in_group));
        core.download_remove(key(played_in_group)).unwrap();
        let _ = std::fs::remove_file(store.download_path(&name));
        assert!(!saved.exists(), "{what}: removed in the other view, its file is gone");
        drop((library, client, core));
        let (core, _) = open(saved_in_group);
        assert_eq!(core.transfers().held().state(&key(saved_in_group)), HeldState::Absent, "{what}: no longer downloaded where it was saved");
    }
}

/// The server holding back every song it is asked for until let go: how many times it was asked.
#[derive(Default)]
struct Held {
    song: Vec<u8>,
    asked: std::sync::atomic::AtomicUsize,
    gate: common::Gate,
}

impl ByteSource for Held {
    fn open(&self, _url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.gate.wait();
        let mut c = Cursor::new(self.song.clone());
        c.set_position(from);
        Ok(Body { start: from, len: Some(self.song.len() as u64), reader: Box::new(c) })
    }
}

/// A slow download in member `nd`'s own profile goes on as its group `g` opens over the same rows (the
/// session closed for it lets its download run): the song is fetched once, by the one writer, and the
/// group takes it as done.
#[test]
fn a_download_running_as_its_group_opens_is_written_once() {
    let dir = nori_testdir::TempDir::new("sources-one-writer");
    let db = dir.join("nori.db").to_string_lossy().into_owned();
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let server = Arc::new(Held { song: tone(440.0), ..Held::default() });
    let (own, own_client) = profile(&db, "nd");
    own.download_queue(vec![Song { id: "1".into(), title: "One".into(), duration: SECS as u32, suffix: "wav".into(), ..Default::default() }]).unwrap();
    let first = Downloader::new(own_client.clone(), server.clone(), store.clone(), Analyses::of(own_client.clone()));
    first.start(1);
    while server.asked.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }

    let in_group = ItemKey { source: Some("nd".into()), id: "1".into() };
    let (group_core, group_client) = group(&db, "g", &["nd"]);
    let second = Downloader::new(group_client.clone(), server.clone(), store.clone(), Analyses::of(group_client.clone()));
    second.start(1);
    // The group's downloader has taken the song up before the first is let go.
    while group_core.transfers().with(|t| t.phase(&in_group)) != Some(nori_core::DownloadPhase::Downloading) {
        std::thread::yield_now();
    }
    server.gate.open();
    first.wait();
    second.wait();

    assert_eq!(server.asked.load(std::sync::atomic::Ordering::SeqCst), 1, "fetched once");
    let file = store.downloaded(&group_core.download_name(&in_group)).expect("saved");
    assert!(std::fs::read(file).unwrap() == server.song, "the song whole, once");
    assert_eq!(group_core.transfers().held().state(&in_group), HeldState::Done, "done in the group too");
}

/// The server's songs by id, each its own bytes, and every address asked for.
struct BySong {
    songs: Vec<(&'static str, Vec<u8>)>,
    asked: Mutex<Vec<String>>,
}

impl ByteSource for BySong {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push(url.to_string());
        let song = self.songs.iter().find(|(id, _)| url.split(['?', '&']).any(|p| p == format!("id={id}"))).map(|(_, b)| b.clone()).ok_or("no such song")?;
        let mut c = Cursor::new(song);
        c.set_position(from);
        Ok(Body { start: from, len: Some(c.get_ref().len() as u64), reader: Box::new(c) })
    }
}

/// Every row of `db`'s downloads named as `named` holds it (NULL: from before 1.3, 0: by its song).
fn rows_named(db: &str, named: Option<i64>) {
    rusqlite::Connection::open(db).unwrap().execute("UPDATE downloads SET named=?1", [named]).unwrap();
}

/// Two downloads named by their songs, `x` and `x.lock`, the one written first: each is saved as its own
/// song, `x.lock` never taken as done for a file of that name it did not write.
#[test]
fn a_download_named_as_a_lock_is_saved_as_itself() {
    let dir = nori_testdir::TempDir::new("sources-lock-name");
    let db = dir.join("nori.db").to_string_lossy().into_owned();
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let ids = ["x", "x.lock"];
    {
        let (core, _) = profile(&db, "p");
        core.download_queue(ids.map(|id| Song { id: id.into(), title: id.into(), duration: SECS as u32, suffix: "wav".into(), ..Default::default() }).to_vec()).unwrap();
    }
    rows_named(&db, Some(0));
    let server = Arc::new(BySong { songs: vec![("x", tone(330.0)), ("x.lock", tone(880.0))], asked: Mutex::default() });
    let (core, client) = profile(&db, "p");
    let d = Downloader::new(client.clone(), server.clone(), store.clone(), Analyses::of(client.clone()));
    d.start(1);
    d.wait();
    for (id, song) in &server.songs {
        let key = ItemKey::own(*id);
        assert_eq!(core.transfers().held().state(&key), HeldState::Done, "{id}");
        let file = store.downloaded(&core.download_name(&key)).unwrap_or_else(|| panic!("{id}: saved"));
        assert!(std::fs::read(file).unwrap() == *song, "{id}: its own bytes");
    }
    assert_eq!(server.asked.lock().len(), 2, "each fetched");
}

/// From before 1.3, account `b` downloaded song `y` and account `a` was still waiting for its own song `y`,
/// both named by the song: `a`'s download is fetched and saved apart, and `b`'s file stays `b`'s.
#[test]
fn a_waiting_download_takes_no_file_of_another_account() {
    let dir = nori_testdir::TempDir::new("sources-other-account");
    let db = dir.join("nori.db").to_string_lossy().into_owned();
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let song = Song { id: "y".into(), title: "Y".into(), duration: SECS as u32, suffix: "wav".into(), ..Default::default() };
    {
        let (b, _) = profile(&db, "b");
        b.download_queue(vec![song.clone()]).unwrap();
        b.download_settle(vec![song.key()], vec![true]).unwrap();
        let (a, _) = profile(&db, "a");
        a.download_queue(vec![song.clone()]).unwrap();
    }
    rows_named(&db, None);
    let theirs = vec![7u8; 500];
    std::fs::write(store.download_path("y"), &theirs).unwrap();

    let server = Arc::new(BySong { songs: vec![("y", tone(440.0))], asked: Mutex::default() });
    let (a, client) = profile(&db, "a");
    let d = Downloader::new(client.clone(), server.clone(), store.clone(), Analyses::of(client.clone()));
    d.start(1);
    d.wait();
    assert_eq!(a.transfers().held().state(&song.key()), HeldState::Done);
    let mine = store.downloaded(&a.download_name(&song.key())).expect("saved");
    assert!(std::fs::read(mine).unwrap() == server.songs[0].1, "its own bytes, fetched");
    assert_eq!(std::fs::read(store.download_path("y")).unwrap(), theirs, "the other account's file as it was");
}

/// The downloads table as 1.2.1 made it: no `named` column.
const DOWNLOADS_1_2_1: &str = "
CREATE TABLE IF NOT EXISTS downloads(server TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0,
  title TEXT, album TEXT, artist TEXT, album_id TEXT, artist_id TEXT, cover_art TEXT, duration INTEGER, track INTEGER, disc_number INTEGER,
  year INTEGER, genre TEXT, suffix TEXT, content_type TEXT, bit_rate INTEGER, size INTEGER, sampling_rate INTEGER, bit_depth INTEGER,
  user_rating INTEGER, starred INTEGER, is_external INTEGER, replay_gain BLOB, artists TEXT, created TEXT, play_count INTEGER, played TEXT,
  path TEXT, explicit_status INTEGER, channel_count INTEGER, music_brainz_id TEXT, bpm INTEGER, comment TEXT, grouping TEXT, moods TEXT,
  PRIMARY KEY(server, id)) WITHOUT ROWID;
";

/// Downloads as 1.2.1 left them: profile `p`'s song `s1`; member `s`'s `s2`, `s3` and a waiting `s4`.
/// Each file is named by the key of the view that saved it: `s1` by `p` (alone or as 1.2.1's merged
/// profile of `p` and `s`), `s2` and the part of `s4` by the merged profile (`<id>\u{1f}s`), `s3` by `s`
/// alone.
/// 1.3 opens them with the network off as the group the merged profile became, and as `p` and `s` alone,
/// each of them first in turn: every finished song plays from its own file, the waiting one takes up its
/// part, and no file is removed or renamed.
#[test]
fn downloads_saved_by_1_2_1_play_after_the_update() {
    let quality = {
        let q = nori_core::settings::StoredPrefs::default().download;
        format!("{}{}", q.bit_rate.max(0), q.format)
    };
    // The files 1.2.1 saved, by its names (`file_name` of the key's text: `\u{1f}` as `%1F`): (name, bytes).
    let files: [(String, Vec<u8>); 4] = [
        ("s1".into(), vec![1; 100]),
        ("s2%1Fs".into(), vec![2; 100]),
        ("s3".into(), vec![3; 100]),
        (format!("s4%1Fs.{quality}.part"), vec![4; 40]),
    ];
    let of = |source: Option<&str>, id: &str| ItemKey { source: source.map(str::to_string), id: id.into() };
    // (view, its songs: the key it gives each and the file's bytes, None for the waiting one)
    let views = [
        ("p-group", vec![(of(Some("p"), "s1"), Some(1)), (of(Some("s"), "s2"), Some(2)), (of(Some("s"), "s3"), Some(3)), (of(Some("s"), "s4"), None)]),
        ("p", vec![(of(None, "s1"), Some(1))]),
        ("s", vec![(of(None, "s2"), Some(2)), (of(None, "s3"), Some(3)), (of(None, "s4"), None)]),
    ];
    for first in 0..views.len() {
        let dir = nori_testdir::TempDir::new("sources-1-2-1");
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch(DOWNLOADS_1_2_1).unwrap();
            for (server, id, done) in [("p", "s1", true), ("s", "s2", true), ("s", "s3", true), ("s", "s4", false)] {
                c.execute("INSERT INTO downloads(server, id, ts, done, title, duration, suffix) VALUES(?1, ?2, 0, ?3, ?2, 3, 'wav')", rusqlite::params![server, id, done]).unwrap();
            }
        }
        let folder = dir.join("music").join("downloads");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, bytes) in &files {
            std::fs::write(folder.join(name), bytes).unwrap();
        }
        let listed = || {
            let mut l: Vec<(String, Vec<u8>)> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap()).map(|e| (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap())).collect();
            l.sort();
            l
        };
        let before = listed();
        let store = Store::open(dir.join("music"), 64 << 20).unwrap();

        for (view, songs) in views.iter().cycle().skip(first).take(views.len()) {
            let what = format!("{view}, after {} opened first", views[first].0);
            let (core, client) = if *view == "p-group" { group(&db, view, &["p", "s"]) } else { profile(&db, view) };
            let offline = Arc::new(Offline::default());
            let analyses = Analyses::of(client.clone());
            let _downloader = Downloader::new(client.clone(), offline.clone(), store.clone(), analyses.clone());
            let mut library = CoreLibrary { client: client.clone(), bytes: offline.clone(), store: Some(store.clone()), analyses };
            for (key, bytes) in songs {
                match bytes {
                    Some(b) => {
                        let file = played_from_file(&mut library, key, &what);
                        assert!(std::fs::read(&file).unwrap() == [*b; 100], "{what}: {key} plays its own file, {file:?}");
                    }
                    None => {
                        assert_eq!(core.transfers().held().state(key), HeldState::Pending, "{what}: {key} waits");
                        let part = store.download_part(&core.download_name(key), &quality);
                        assert_eq!(std::fs::read(&part).ok(), Some(vec![4; 40]), "{what}: {key} takes up its part, {part:?}");
                    }
                }
            }
            assert!(offline.asked.lock().is_empty(), "{what}: nothing asked of the network: {:?}", offline.asked.lock());
            assert_eq!(listed(), before, "{what}: no file removed or renamed");
        }
    }
}

/// Servers over a network that comes and goes: song `id` is its own bytes, each server is reached or not, and
/// what is asked while one is out of reach is counted.
#[derive(Default)]
struct Roaming {
    /// A recognizable audio file for tests that save to a visible folder.
    audio: Option<Vec<u8>>,
    /// Hosts nothing reaches now.
    unreached: Mutex<Vec<&'static str>>,
    /// The device has no network.
    gone: std::sync::atomic::AtomicBool,
    /// Tries that fail yet, the network being back.
    late: Mutex<usize>,
    /// The next body breaks after this many bytes.
    breaks: Mutex<Option<usize>>,
    lost: Mutex<Vec<String>>,
    /// Run as the next song is asked for.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Requests a server got: song and first byte.
    served: Mutex<Vec<(String, u64)>>,
}

const ROAMING_LEN: usize = 200_000;

fn roaming_song(id: &str) -> Vec<u8> {
    let seed = id.bytes().fold(7u8, |a, b| a.wrapping_mul(31).wrapping_add(b));
    (0..ROAMING_LEN).map(|i| (i as u8).wrapping_add(seed)).collect()
}

impl Roaming {
    fn lose(&self, host: &'static str) {
        self.unreached.lock().push(host);
        self.gone.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn regain(&self) {
        self.unreached.lock().clear();
        self.gone.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn lost(&self) -> usize {
        self.lost.lock().len()
    }
}

impl ByteSource for Roaming {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.open_cancellable(url, None, from, &nori_engine::Cancel::new())
    }

    fn open_cancellable(&self, url: &str, _: Option<&str>, from: u64, cancel: &nori_engine::Cancel) -> Result<Body, nori_engine::OpenError> {
        let id = url.split(['?', '&']).find_map(|p| p.strip_prefix("id=")).unwrap().to_string();
        let late = {
            let mut left = self.late.lock();
            let late = *left > 0;
            *left = left.saturating_sub(1);
            late
        };
        if late || self.unreached.lock().iter().any(|h| url.contains(h)) {
            self.lost.lock().push(id);
            return Err("no route to host".into());
        }
        // The network may have come back after this request was called off.
        if cancel.cancelled() {
            return Err("called off".into());
        }
        self.served.lock().push((id.clone(), from));
        if let Some(meanwhile) = self.meanwhile.lock().take() {
            meanwhile();
        }
        if id.starts_with("missing") {
            return Err(nori_engine::OpenError::Status(404));
        }
        let mut song = self.audio.clone().unwrap_or_else(|| roaming_song(&id));
        let len = song.len() as u64;
        if let Some(at) = self.breaks.lock().take() {
            song.truncate(at);
        }
        let mut c = Cursor::new(song);
        c.set_position(from);
        Ok(Body { start: from, len: Some(len), reader: Box::new(c) })
    }

    fn network_gone(&self, _url: &str) -> bool {
        self.gone.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn changing_folders_during_a_download_moves_only_the_finished_song() {
    for (case, interrupted, move_files) in [("active", false, true), ("interrupted", true, true), ("keep", true, false)] {
        let dir = nori_testdir::TempDir::new("sources-change-folder");
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let (core, client) = profile(&db, "nd");
        let settings = core.session.settings.clone();
        settings.open(&db).unwrap();
        let music = dir.join("music");
        let card = dir.join("card");
        std::fs::create_dir(&card).unwrap();
        nori_engine::store::prepare_download_folder(&music, &card).unwrap();
        let store = Store::open_for(music, settings.clone()).unwrap();
        let id = ItemKey::own("1");
        let visible = card.join("Band").join("Album").join("One.wav");
        let song = Song { id: "1".into(), artist: "Band".into(), album: "Album".into(), title: "One".into(), duration: SECS as u32, suffix: "wav".into(), ..Default::default() };
        core.download_queue(vec![song]).unwrap();
        let name = core.download_name(&id);
        let original = store.download_path(&name);
        let audio = tone(440.0);
        let half = audio.len() / 2;
        let net = Arc::new(Roaming { audio: Some(audio.clone()), ..Default::default() });
        let d = Downloader::new(client.clone(), net.clone(), store.clone(), Analyses::of(client));
        let change_folder = {
            let core = core.clone();
            move || {
                let path = card.to_str().unwrap();
                settings.select_download_folder(path, move_files).unwrap().unwrap();
                assert!(core.pending_download_moves(path.to_owned()).unwrap().is_empty(), "{case}: still unfinished");
            }
        };
        let mut requests = vec![("1".to_owned(), 0)];
        if interrupted {
            *net.breaks.lock() = Some(half);
            let offline = net.clone();
            *net.meanwhile.lock() = Some(Box::new(move || offline.lose("music.test")));
            d.start(1);
            d.wait();
            assert!(d.waiting());
            let q = nori_core::settings::StoredPrefs::default().download;
            let part = store.download_part(&name, &format!("{}{}", q.bit_rate.max(0), q.format));
            assert!(std::fs::read(&part).unwrap() == audio[..half], "{case}: saved first half");
            change_folder();
            net.regain();
            assert!(d.network_back());
            d.wait();
            assert!(!part.exists(), "{case}: old partial remains");
            requests.push(("1".to_owned(), half as u64));
        } else {
            *net.meanwhile.lock() = Some(Box::new(change_folder));
            d.start(1);
            d.wait();
        }
        assert_eq!(*net.served.lock(), requests, "{case}");
        assert_eq!(core.transfers().held().state(&id), HeldState::Done, "{case}");
        let (saved, absent) = if move_files { (visible, original) } else { (original, visible) };
        assert_eq!(store.downloaded(&name).as_ref(), Some(&saved), "{case}");
        assert!(std::fs::read(saved).unwrap() == audio, "{case}: complete song");
        assert!(!absent.exists(), "{case}: unexpected second copy");
    }
}

/// A group of members `home` and `away`, each on a server of its own, with `ids` of each queued.
struct Roamer {
    core: Arc<Core>,
    api: Arc<NoApi>,
    net: Arc<Roaming>,
    store: Arc<Store>,
    d: Arc<Downloader>,
    _dir: nori_testdir::TempDir,
}

impl Roamer {
    fn new(name: &str, home: &[&str], away: &[&str]) -> Roamer {
        let dir = nori_testdir::TempDir::new(name);
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let core = Core::new(db.clone(), "g".into(), Default::default()).unwrap();
        core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["home".into(), "away".into()], ..Default::default() }).unwrap();
        for member in ["home", "away"] {
            core.clone().open_source(db.clone(), SavedServer { url: format!("http://{member}.test"), ..account(member) }, Arc::new(NoApi::default()), nori_core::covers::CoverNet::new()).unwrap();
        }
        let api = Arc::new(NoApi::default());
        let client = Client::new(core.clone(), api.clone(), Default::default());
        let store = Store::open(dir.join("music"), 64 << 20).unwrap();
        let net = Arc::new(Roaming::default());
        let song = |source: &str, id: &str| Song { id: id.into(), title: id.into(), duration: 1, suffix: "mp3".into(), source: Some(source.into()), ..Default::default() };
        core.download_queue(home.iter().map(|id| song("home", id)).chain(away.iter().map(|id| song("away", id))).collect()).unwrap();
        let d = Downloader::new(client.clone(), net.clone(), store.clone(), Analyses::of(client));
        Roamer { core, api, net, store, d, _dir: dir }
    }

    /// Still to come, and failed.
    fn counts(&self) -> (usize, u32) {
        let failed = self.core.download_queue_counts().unwrap().failed;
        (self.core.download_ids(false).unwrap().len() - failed as usize, failed)
    }

    fn whole(&self, source: &str, id: &str) -> bool {
        let key = ItemKey { source: Some(source.into()), id: id.into() };
        self.store.downloaded(&self.core.download_name(&key)).is_some_and(|f| std::fs::read(f).unwrap() == roaming_song(id))
    }

    fn held(&self) -> bool {
        self.core.download_progress(self.d.waiting(), nori_core::db::now_ms()).is_some_and(|p| p.held())
    }
}

/// The network goes in the middle of a song: that song and the rest wait, none failed, after no more tries
/// than run at once. The other member's server, on this computer, needs no network and brings all of its songs.
/// Back, everything goes on by itself, the broken song from its byte, though the first tries come before the
/// name servers do. A song the server does not have failed and is not asked for again.
#[test]
fn downloads_wait_for_the_network_and_go_on_where_they_broke() {
    let away: Vec<String> = (0..40).map(|i| format!("a{i}")).collect();
    let ids: Vec<&str> = std::iter::once("missing").chain(away.iter().map(String::as_str)).collect();
    let r = Roamer::new("sources-roaming", &["h0", "h1", "h2"], &ids);
    r.net.lose("away.test");
    r.d.start(1);
    r.d.wait();
    assert_eq!(r.net.lost(), 1, "one try finds no network");
    assert!(["h0", "h1", "h2"].iter().all(|id| r.whole("home", id)), "the other server's songs all came");
    assert_eq!(r.counts(), (41, 0));
    assert!(r.held(), "waiting for a network");

    r.net.regain();
    assert!(r.d.network_back());
    r.d.wait();
    assert_eq!(r.counts(), (0, 1), "all came, the missing one failed");
    assert!(away.iter().all(|id| r.whole("away", id)));
    assert!(!r.held());

    let r = Roamer::new("sources-roaming-break", &[], &ids[1..]);
    *r.net.breaks.lock() = Some(ROAMING_LEN / 2);
    let net = r.net.clone();
    *r.net.meanwhile.lock() = Some(Box::new(move || net.lose("away.test")));
    r.d.start(4);
    r.d.wait();
    assert!(r.counts().0 > 0 && r.counts().1 == 0, "they wait, none failed: {:?}", r.counts());
    let tries = r.net.lost();
    assert!((1..=8).contains(&tries), "{tries} tries with no network");
    r.net.regain();
    *r.net.late.lock() = 2;
    r.net.served.lock().clear();
    assert!(r.d.network_back());
    r.d.wait();
    assert_eq!(r.net.lost() - tries, 2, "both attempts before the name servers came back failed");
    assert_eq!(r.counts(), (0, 0), "all came, with nobody asking");
    assert!(away.iter().all(|id| r.whole("away", id)));
    let served = r.net.served.lock().clone();
    let resumed: Vec<u64> = served.iter().map(|s| s.1).filter(|from| *from > 0).collect();
    assert_eq!(resumed, [ROAMING_LEN as u64 / 2], "the broken song alone is taken up, at its byte: {served:?}");
    assert_eq!(served.iter().map(|s| &s.0).collect::<std::collections::HashSet<_>>().len(), served.len(), "each asked for once");
    assert!(!r.d.network_back(), "nothing waits any more");
}

/// The first connection after a network change brings half the song. The immediate range request
/// fails, so the delayed retry has to find the part created since the workers started.
#[test]
fn a_reconnect_retry_resumes_the_bytes_it_already_got() {
    let r = Roamer::new("sources-reconnect-retry", &[], &["a"]);
    r.net.lose("away.test");
    r.d.start(1);
    r.d.wait();
    assert!(r.held());

    r.net.regain();
    *r.net.breaks.lock() = Some(ROAMING_LEN / 2);
    let net = r.net.clone();
    *r.net.meanwhile.lock() = Some(Box::new(move || *net.late.lock() = 1));
    assert!(r.d.network_back());
    r.d.wait();

    assert_eq!(r.net.lost(), 2, "the offline request and the first range request failed");
    assert_eq!(r.counts(), (0, 0));
    assert!(r.whole("away", "a"), "the saved song must contain its first half exactly once");
    assert_eq!(*r.net.served.lock(), [("a".into(), 0), ("a".into(), ROAMING_LEN as u64 / 2)]);
}

/// One server out of reach while there is a network: its songs are tried once each and fail, as ever, the other
/// server's come, and a change of network asks for none of them again: pressing Retry does.
#[test]
fn a_dead_server_fails_its_own_songs_once() {
    let r = Roamer::new("sources-dead", &["h0", "h1", "h2"], &["a0", "a1", "a2"]);
    r.net.unreached.lock().push("away.test");
    r.d.start(2);
    r.d.wait();
    assert_eq!((r.net.lost(), r.counts()), (3, (0, 3)));
    assert!(["h0", "h1", "h2"].iter().all(|id| r.whole("home", id)));
    assert!(!r.d.network_back() && !r.held());
    assert_eq!(r.net.lost(), 3);
    r.net.regain();
    r.d.start(2);
    r.d.wait();
    assert_eq!(r.counts(), (0, 0));
}

/// Waiting songs through what may happen meanwhile: started by hand with no network, the network flapping, a
/// metered network they were not begun on, stopped one by one and all.
#[test]
fn waiting_downloads_bear_with_the_meantime() {
    use std::sync::atomic::Ordering::SeqCst;
    let ids: Vec<String> = (0..20).map(|i| format!("ext-{i}")).collect();
    let r = Roamer::new("sources-meantime", &[], &ids.iter().map(String::as_str).collect::<Vec<_>>());
    r.net.lose("away.test");
    for _ in 0..3 {
        let before = r.net.lost();
        r.d.start(4);
        r.d.wait();
        assert!(r.net.lost() - before <= 4, "started by hand: a try for each slot");
        assert_eq!(r.counts(), (20, 0));
    }

    // Back on mobile data alone: begun on Wi-Fi, they wait on.
    r.net.regain();
    r.api.metered.store(true, SeqCst);
    let before = r.net.lost();
    assert!(!r.d.network_back());
    r.d.wait();
    assert!(r.held() && r.net.served.lock().is_empty() && r.net.lost() == before, "nothing asked over mobile data");
    r.api.metered.store(false, SeqCst);

    // Changes in a row, still without a way out: one song is tried, once for each change at most and at its waits.
    r.net.lose("away.test");
    let before = r.net.lost();
    for _ in 0..10 {
        assert!(r.d.network_back());
    }
    assert!(r.net.lost() - before <= 11, "no burst");
    // Stopped while it is tried and while they wait: out of the queue and the progress.
    let stop = |ids: &[ItemKey]| {
        ids.iter().for_each(|id| r.core.download_remove(id.clone()).unwrap());
        r.core.transfers().with(|t| ids.iter().for_each(|id| _ = t.removed(id)));
        r.d.stop(ids);
    };
    let key = |i: usize| ItemKey { source: Some("away".into()), id: format!("ext-{i}") };
    stop(&[key(0), key(7)]);

    // And changes in a row with it there: each song is asked for once, by one writer.
    r.net.regain();
    for _ in 0..10 {
        r.d.network_back();
    }
    r.d.wait();
    assert_eq!(r.counts(), (0, 0));
    let mut served: Vec<String> = r.net.served.lock().iter().map(|s| s.0.clone()).collect();
    served.sort();
    let mut wanted: Vec<String> = (0..20).filter(|i| ![0, 7].contains(i)).map(|i| format!("ext-{i}")).collect();
    wanted.sort();
    assert_eq!(served, wanted, "a provider's song is asked of its server once");
    assert!(wanted.iter().all(|id| r.whole("away", id)));

    let r = Roamer::new("sources-stopped", &[], &["a0", "a1", "a2"]);
    r.net.lose("away.test");
    r.d.start(2);
    r.d.wait();
    assert!(r.held());
    let all = r.core.download_cancel_all().unwrap();
    r.core.transfers().with(|t| all.iter().for_each(|id| _ = t.removed(id)));
    r.d.stop(&all);
    assert!(!r.held(), "nothing waits");
    r.net.regain();
    assert!(!r.d.network_back(), "none left to go on");
    r.d.wait();
    assert!(r.net.served.lock().is_empty(), "nor is asked for");
}

/// A stopped song tells us nothing about whether the server is reachable again.
#[test]
fn stopping_the_first_download_after_reconnect_leaves_the_next_one_its_retries() {
    let r = Roamer::new("sources-stop-on-return", &[], &["ext-stop", "ext-keep"]);
    r.net.lose("away.test");
    r.d.start(1);
    r.d.wait();
    assert!(r.held());

    // Hold the first worker before it has a request that Stop can cancel.
    let id = ItemKey { source: Some("away".into()), id: "ext-stop".into() };
    let writing = r.store.download_writing(&r.core.download_name(&id)).unwrap();
    r.net.regain();
    r.net.lost.lock().clear();
    *r.net.late.lock() = 1;
    assert!(r.d.network_back());
    let deadline = std::time::Instant::now() + nori_testdir::STUCK;
    while r.core.transfers().with(|t| t.phase(&id)) != Some(nori_core::DownloadPhase::Downloading) {
        assert!(std::time::Instant::now() < deadline, "the first worker takes the song");
        std::thread::yield_now();
    }
    r.core.download_remove(id.clone()).unwrap();
    r.core.transfers().with(|t| _ = t.removed(&id));
    r.d.stop(&[id]);
    drop(writing);
    r.d.wait();

    assert_eq!(r.counts(), (0, 0));
    assert!(r.whole("away", "ext-keep"));
    assert_eq!(*r.net.lost.lock(), ["ext-keep"], "the first request after Stop came from the remaining song");
    assert_eq!(*r.net.served.lock(), [("ext-keep".into(), 0)]);
}

/// From Wi-Fi straight to mobile data, with no moment without a network between: what was begun on Wi-Fi waits
/// for the next one, and started by hand it goes on.
#[test]
fn downloads_begun_on_wifi_stop_at_mobile_data() {
    use std::sync::atomic::Ordering::SeqCst;
    let ids: Vec<String> = (0..12).map(|i| format!("a{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    for by_hand in [false, true] {
        let r = Roamer::new("sources-handoff", &[], &ids);
        let (api, d) = (r.api.clone(), r.d.clone());
        *r.net.meanwhile.lock() = Some(Box::new(move || {
            api.metered.store(true, SeqCst);
            assert!(!d.network_back(), "none go on");
        }));
        r.d.start(2);
        r.d.wait();
        assert!(r.net.served.lock().len() <= 2, "no more than were being fetched: {:?}", r.net.served.lock());
        assert!(r.held() && r.counts().0 >= 10 && r.counts().1 == 0, "they wait, none failed: {:?}", r.counts());
        if by_hand {
            r.d.start(2);
        } else {
            r.api.metered.store(false, SeqCst);
            assert!(r.d.network_back());
        }
        r.d.wait();
        assert_eq!(r.counts(), (0, 0));
        assert!(ids.iter().all(|id| r.whole("away", id)));
    }
}

/// A worker left running as another profile opens no longer receives the phone's network callbacks.
#[test]
fn a_download_that_misses_the_handoff_still_waits_for_wifi() {
    use std::sync::atomic::Ordering::SeqCst;
    let r = Roamer::new("sources-missed-handoff", &[], &["a", "b"]);
    let api = r.api.clone();
    *r.net.meanwhile.lock() = Some(Box::new(move || api.metered.store(true, SeqCst)));
    r.d.start(1);
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("a".to_string(), 0)]);
    assert_eq!(r.counts(), (2, 0), "the first request stopped and the second never started");
    assert!(r.held());

    r.api.metered.store(false, SeqCst);
    assert!(r.d.network_back());
    r.d.wait();
    assert!(r.whole("away", "a") && r.whole("away", "b"));
    assert_eq!(r.counts(), (0, 0));
}

/// A server's refusal still counts if the network changes while the request is open.
#[test]
fn a_missing_download_stays_failed_through_a_handoff() {
    use std::sync::atomic::Ordering::SeqCst;
    let r = Roamer::new("sources-handoff-missing", &[], &["missing-a", "b"]);
    let (api, d) = (r.api.clone(), r.d.clone());
    *r.net.meanwhile.lock() = Some(Box::new(move || {
        api.metered.store(true, SeqCst);
        assert!(!d.network_back());
    }));
    r.d.start(1);
    r.d.wait();
    let missing = ItemKey { source: Some("away".into()), id: "missing-a".into() };
    assert_eq!(r.core.download_failures(vec![missing]), [Some(nori_core::transfers::DownloadFailure::NotFound)]);
    assert_eq!(r.counts(), (1, 1));
    r.api.metered.store(false, SeqCst);
    assert!(r.d.network_back());
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("missing-a".to_string(), 0), ("b".to_string(), 0)]);
    assert_eq!(r.counts(), (0, 1));
}

/// Retry and Retry all on mobile data leave the rest of the same server's queue waiting for Wi-Fi.
#[test]
fn mobile_retries_only_start_the_approved_songs() {
    use std::sync::atomic::Ordering::SeqCst;
    let r = Roamer::new("sources-mobile-retry", &[], &["missing-a", "missing-b"]);
    r.d.start(1);
    r.d.wait();
    assert_eq!(r.counts(), (0, 2));

    let song = |id: &str| Song { source: Some("away".into()), id: id.into(), duration: 1, ..Default::default() };
    let start = |songs, mobile| r.d.start_queued(1, &r.core.download_queue(songs).unwrap(), mobile);
    let (api, d) = (r.api.clone(), r.d.clone());
    *r.net.meanwhile.lock() = Some(Box::new(move || {
        api.metered.store(true, SeqCst);
        assert!(!d.network_back());
    }));
    start(vec![song("b"), song("c")], MobileData::Unapproved);
    r.d.wait();
    assert!(r.held());
    assert_eq!(r.counts(), (2, 2));
    r.net.served.lock().clear();

    start(vec![song("missing-a")], MobileData::Approved);
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("missing-a".to_string(), 0)]);
    assert!(r.held());
    r.net.served.lock().clear();

    start(r.core.download_failed().unwrap(), MobileData::Approved);
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("missing-a".to_string(), 0), ("missing-b".to_string(), 0)]);
    assert!(r.held());
    assert!(!r.d.network_back(), "still on mobile data");

    // A fresh song approved on mobile data can recover there, even on the held songs' server.
    r.net.served.lock().clear();
    r.net.lose("away.test");
    start(vec![song("new")], MobileData::Approved);
    r.d.wait();
    assert_eq!(r.net.lost(), 1);
    r.net.regain();
    assert!(r.d.network_back());
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("new".to_string(), 0)]);
    assert_eq!(r.counts(), (2, 2));
    assert!(r.held());

    r.net.served.lock().clear();
    r.api.metered.store(false, SeqCst);
    assert!(r.d.network_back());
    r.d.wait();
    assert_eq!(*r.net.served.lock(), [("b".to_string(), 0), ("c".to_string(), 0)]);
    assert!(r.whole("away", "b") && r.whole("away", "c"));
    assert_eq!(r.counts(), (0, 2), "the failures stay failed");
    assert!(!r.held());
}
