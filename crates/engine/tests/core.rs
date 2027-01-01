//! The engine's core pieces: downloads into the store, songs found on disk before the network, and
//! measuring ahead, over a core of the test's own.

use crate::common;

use nori_core::ItemKey;
use nori_engine::core::{Analyses, CoreLibrary, Downloader, Measurer, Shelf, Whole};
use nori_engine::{Body, ByteSource, Library, Source, Store};
use nori_core::client::{Client, NetProfile};
use nori_core::{Core, ServerConfig, Song};
use parking_lot::Mutex;
use std::future::Future;
use std::io::{Cursor, Read};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use common::{measurement_wav, NoApi, MEASUREMENT_SECONDS};

/// Songs made up from their ids, requests counted; each song's first connection breaks half way.
#[derive(Default)]
struct Audio {
    requests: Mutex<Vec<(String, u64)>>,
}

const LEN: usize = 300_000;

fn bytes_of(url: &str) -> Vec<u8> {
    let seed = url.bytes().fold(7u8, |a, b| a.wrapping_mul(31).wrapping_add(b));
    (0..LEN).map(|i| (i as u8).wrapping_add(seed)).collect()
}

/// Reads up to `stop`, then fails.
struct Breaks(Cursor<Vec<u8>>, u64);

impl std::io::Read for Breaks {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.1.saturating_sub(self.0.position()) as usize;
        if left == 0 {
            return Err(std::io::Error::other("reset"));
        }
        let n = buf.len().min(left);
        self.0.read(&mut buf[..n])
    }
}

impl ByteSource for Audio {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        let first = !self.requests.lock().iter().any(|(u, _)| u == url);
        self.requests.lock().push((url.to_string(), from));
        let mut c = Cursor::new(bytes_of(url));
        c.set_position(from);
        let reader: Box<dyn std::io::Read + Send> = if first { Box::new(Breaks(c, LEN as u64 / 2)) } else { Box::new(c) };
        Ok(Body { start: from, len: Some(LEN as u64), reader })
    }
}

/// A client's disk: which songs are whole and in which files, and what it was asked about.
#[derive(Default)]
struct Disk {
    whole: Mutex<std::collections::HashMap<String, Vec<std::path::PathBuf>>>,
    asked: Mutex<Vec<String>>,
}

struct OnDisk(Arc<Disk>);

impl Shelf for OnDisk {
    fn whole(&self, id_key: &ItemKey) -> Option<Whole> {
        let id = id_key.id.as_str();
        self.0.asked.lock().push(id.to_string());
        let files = self.0.whole.lock().get(id).cloned()?;
        Some(Whole { files, hint: Some("wav".into()) })
    }
}

fn beat_wav() -> Vec<u8> {
    common::wav(44_100, &common::beat(220.0))
}

#[test]
fn webm_arrivals_keep_analysis_and_voice() {
    let dir = nori_testdir::TempDir::new("webm-analysis");
    let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Dj);
    let songs: Vec<Song> = ["yt-a", "yt-b"].map(|id| Song { id: id.into(), duration: 40, ..Default::default() }).into();
    core.session.register(songs.clone());
    core.session.set(songs.iter().map(nori_core::Keyed::key).collect(), Some(0), false, None);
    // Lyrics in sight read the songs with AutoMix off too.
    core.session.lyrics_viewed(true);
    let bytes = common::ffmpeg_cached("webm", &["-i"], Some(&beat_wav()), &["-c:a", "libopus", "-b:a", "128k"]).expect("ffmpeg made the song");
    let analyses = Analyses::of(client.clone());
    let store = Store::open(dir.join("cache"), 16 << 20).unwrap();
    let measurer = Measurer::new(analyses.clone(), store.clone());
    for song in &songs {
        let id = nori_core::Keyed::key(song);
        let mut listening = analyses.measure_as_it_comes(&id, None, true).expect("measuring the playback bytes");
        // The last cache event comes while the streaming analyzer is still busy. No further
        // queue or cache event should be needed to read the beats of either side of the mix.
        let (stored, notice) = std::sync::mpsc::channel();
        measurer.update(core.session.measure(), Arc::new(move || { let _ = stored.send(()); }));
        let key = client.resolve_now(&id).unwrap().key;
        let mut writer = store.writer(&key).unwrap();
        assert!(writer.write(0, &bytes));
        assert!(writer.finish(bytes.len() as u64));
        measurer.wait();
        // On the second song Android delivers only the final setting, after streaming ends.
        let interrupted = cfg!(feature = "neural-beats") && song.id == "yt-b";
        if interrupted {
            core.session.settings.edit_by_name("autoMix", "OFF").unwrap();
        }
        for piece in bytes.chunks(256 << 10) { listening.take(piece); }
        listening.end(true);
        let timeout = std::time::Duration::from_secs(30);
        notice.recv_timeout(timeout).expect("the stored analysis wakes the planner");
        // The beat reader runs at low priority and can outlast the notification timeout.
        measurer.wait();
        if cfg!(feature = "neural-beats") && !interrupted {
            notice.recv_timeout(timeout).expect("the beat grids also wake the planner");
        }
        if interrupted {
            assert_eq!(core.analysis_neural_missing(vec![id.clone()]).unwrap(), vec![id.clone()]);
            assert_eq!(measurer.decoded(), 0, "no beat decode while off, and none for the song before, whose ends were kept as it came");
            let unchanged = core.session.measure();
            core.session.settings.edit_by_name("autoMix", "DJ").unwrap();
            assert_eq!(core.session.measure(), unchanged);
            measurer.ask(unchanged);
            measurer.wait();
        }
        let found = core.analysis_get(id.clone()).unwrap().expect("a whole WebM song is analyzed");
        #[cfg(feature = "neural-beats")]
        assert!(core.analysis_neural_missing(vec![id]).unwrap().is_empty(), "the model read the cached song");
        assert!((found.duration_ms - 40_000).abs() < 100, "{} ms", found.duration_ms);
        assert!(nori_core::race::LyricsCache::voice(&*core, song).is_some(), "the same pass keeps the vocal curve for lyrics sync");
    }
    core.session.window();
    let seq = core.session.playlist(|p| p.seqs()[0]);
    let plan = core.session.planner.plan_for(&ItemKey::own("yt-a"), seq).expect("a transition from the two analyses");
    assert_eq!(plan.incoming_id, ItemKey::own("yt-b"));
    assert!(plan.mixer.duration_ms > 0);
    #[cfg(feature = "neural-beats")]
    assert!(!plan.awaits_analysis, "both beat grids are ready before the transition");
}

/// One analysis a song: the one made as its bytes arrive, which ends in time to plan the song's way out,
/// not a second one as it plays.
#[test]
fn a_song_measured_as_it_arrives_is_not_measured_again_as_it_plays() {
    use nori_player::engine::Host;
    let dir = nori_testdir::TempDir::new("arrives-once");
    let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Dj);
    let song = Song { id: "a".into(), duration: 5, ..Default::default() };
    core.session.register(vec![song.clone()]);
    core.session.set(vec![ItemKey::own(song.id.clone())], Some(0), false, None);
    let analyses = Analyses::new(move || Some(client.clone()));
    let mut app = nori_engine::core::CoreApp::new(core.session.clone(), analyses.clone());
    assert!(app.wants_analysis(&ItemKey::own("a")).is_some(), "unmeasured, it is measured as it plays");
    let mut listening = analyses.measure_as_it_comes(&ItemKey::own("a"), Some("wav"), true).expect("measured as it arrives");
    assert_eq!(app.wants_analysis(&ItemKey::own("a")), None, "not while it is measured as it arrives");
    listening.take(&beat_wav()[..1000]);
    listening.end(false);
    analyses.wait_arrivals();
    assert!(app.wants_analysis(&ItemKey::own("a")).is_some(), "its bytes not all come, it is measured as it plays");
}

#[test]
fn downloads_and_measuring_over_core() {
    let dir = nori_testdir::TempDir::new("core");
    let settings = Arc::new(nori_core::settings_store::Settings::default());
    settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
    let session = Arc::new(nori_core::queue::Session::new(settings.clone()));
    let core = Core::new(dir.join("nori.db").to_string_lossy().into_owned(), "test".into(), session).unwrap();
    let config = ServerConfig { url: "http://music.test".into(), user: "u".into(), password: "p".into(), api_key: None, legacy_auth: false };
    core.configure(config).unwrap();
    let net = Arc::new(NoApi::default());
    let client = Client::new(core.clone(), net.clone(), Default::default());
    client.set_profile(NetProfile { url: "http://music.test".into(), ..Default::default() });
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let audio = Arc::new(Audio::default());
    let through = client.clone();
    let analyses = Analyses::new(move || Some(through.clone()));

    let song = Song { id: "dl-1".into(), title: "One".into(), duration: 3, suffix: "mp3".into(), ..Default::default() };
    core.download_queue(vec![song.clone()]).unwrap();
    for key in ["dl-1\u{1f}test:0", "dl-1\u{1f}test:192opus", "dl-1\u{1f}other:0"] {
        let mut writer = store.writer(key).unwrap();
        assert!(writer.write(0, b"song"));
        assert!(writer.finish(4));
    }
    let d = Downloader::new(client.clone(), audio.clone(), store.clone(), analyses.clone());
    d.start(2);
    d.wait();
    assert!(store.peek("dl-1\u{1f}test:0").is_none() && store.peek("dl-1\u{1f}test:192opus").is_none());
    assert!(store.peek("dl-1\u{1f}other:0").is_some());

    let path = store.downloaded(&core.download_name(&ItemKey::own("dl-1"))).expect("downloaded");
    let url = client.resolve(ItemKey::own("dl-1"), true, nori_core::transport::Network::Unmetered).unwrap().url;
    assert_eq!(std::fs::read(&path).unwrap(), bytes_of(&url), "the whole song, byte for byte");
    let asked: Vec<u64> = audio.requests.lock().iter().map(|r| r.1).collect();
    assert_eq!(asked, [0, LEN as u64 / 2], "taken up where the connection broke");
    assert_eq!(core.transfers().held().state(&ItemKey::own("dl-1")), nori_core::transfers::HeldState::Done, "the core has it as finished");
    assert_eq!(core.transfers().with(|t| t.phase(&ItemKey::own("dl-1"))), Some(nori_core::DownloadPhase::Done));

    core.session.register(vec![song]);
    let mut library = CoreLibrary { client: client.clone(), bytes: audio.clone(), store: Some(store.clone()), analyses: analyses.clone() };
    match library.locate(&ItemKey::own("dl-1")).unwrap().source {
        Source::File(p) => assert_eq!(p, [path], "the download, not the network"),
        _ => panic!("a downloaded song is read from the disk"),
    }
    match library.locate(&ItemKey::own("other")).unwrap().source {
        Source::Cached { key, .. } => assert_eq!(key, "other\u{1f}test:0", "streamed, and kept in the cache"),
        _ => panic!("a song that is not downloaded streams"),
    }
    metered_and_ahead(&client, &net, &store, &analyses);
    provider_next_fetched_ahead(&client, &store, &analyses);
    downloads_read_back(&core, &dir.join("nori.db"), &net, &store, &analyses);

    // AutoMix on: upcoming songs on disk are measured.
    let mut prefs = settings.current().unwrap();
    prefs.auto_mix = nori_core::settings::AutoMixMode::Dj;
    settings.put(prefs);
    let on_disk = Song { id: "m-1".into(), title: "Beat".into(), duration: 40, suffix: "wav".into(), ..Default::default() };
    let elsewhere = Song { id: "m-2".into(), title: "Not here".into(), duration: 40, suffix: "wav".into(), ..Default::default() };
    core.download_queue(vec![on_disk.clone()]).unwrap();
    core.download_settle(vec![ItemKey::own("m-1")], vec![true]).unwrap();
    let beat = beat_wav();
    std::fs::write(store.download_path(&core.download_name(&ItemKey::own("m-1"))), &beat).unwrap();
    core.session.register(vec![on_disk, elsewhere]);
    core.session.set(vec![ItemKey::own("m-1"), ItemKey::own("m-2"), ItemKey::own("ext-3")], Some(0), false, None);
    let ahead = core.session.measure();
    assert!(ahead.contains(&ItemKey::own("ext-3")), "a provider's song is measured once on the disk: {ahead:?}");
    let measurer = Measurer::new(analyses.clone(), store.clone());
    measurer.ask(ahead);
    measurer.wait();
    let a = core.analysis_get(ItemKey::own("m-1")).unwrap().expect("m-1 was measured");
    assert!((a.bpm - 120.0).abs() < 2.0 || (a.bpm - 60.0).abs() < 1.0 || (a.bpm - 240.0).abs() < 4.0, "the beat heard: {}", a.bpm);
    assert!(core.analysis_get(ItemKey::own("m-2")).unwrap().is_none(), "not on the disk: left for later");
    assert!(audio.requests.lock().iter().all(|(u, _)| !u.contains("m-2") && !u.contains("ext-3")), "and never fetched for it");
    // Fetched by the player: measured once whole.
    let key = client.resolve(ItemKey::own("m-2"), false, client.network()).unwrap().key;
    let mut w = store.writer(&key).unwrap();
    assert!(w.write(0, &beat));
    assert!(w.finish(beat.len() as u64));
    measurer.wait();
    assert!(core.analysis_get(ItemKey::own("m-2")).unwrap().is_some(), "m-2 was measured once it was whole in the cache");
    drop(measurer);

    let mut prefs = settings.current().unwrap();
    prefs.auto_mix = nori_core::settings::AutoMixMode::Off;
    settings.put(prefs);
    // The lyrics alone read them now.
    core.session.lyrics_viewed(true);
    // From a client's disk in pieces: decoded once when whole; a failure is not retried per look.
    let beat = measurement_wav(220.0);
    let pieces = dir.join("pieces");
    std::fs::create_dir_all(&pieces).unwrap();
    let put = |name: &str, bytes: &[u8]| {
        let p = pieces.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let whole_3 = vec![put("m-3.0", &beat[..1_000_000]), put("m-3.1", &beat[1_000_000..])];
    let broken = vec![put("m-5.0", &[0u8; 100_000])];
    let disk = Arc::new(Disk::default());
    disk.whole.lock().insert("m-3".into(), whole_3);
    disk.whole.lock().insert("m-5".into(), broken);
    let songs: Vec<Song> = ["m-3", "m-4", "m-5"].iter().map(|id| Song { id: id.to_string(), title: id.to_string(), duration: MEASUREMENT_SECONDS, suffix: "wav".into(), ..Default::default() }).collect();
    core.session.register(songs);
    core.session.set(vec![ItemKey::own("m-3"), ItemKey::own("m-4"), ItemKey::own("m-5")], Some(0), false, None);
    let told = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let heard = told.clone();
    let measurer = Measurer::on_shelf(analyses.clone(), Box::new(OnDisk(disk.clone())), Some(Box::new(move || {
        heard.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    })));
    let settle = |m: &Measurer| m.wait();
    measurer.ask(core.session.measure());
    settle(&measurer);
    assert!(core.analysis_get(ItemKey::own("m-3")).unwrap().is_some(), "a song whole in two pieces is measured");
    assert!(core.analysis_get(ItemKey::own("m-4")).unwrap().is_none(), "one still coming is not");
    assert_eq!(measurer.decoded(), 2, "m-3, and m-5 which could not be");
    let looked = disk.asked.lock().len();
    // Repeated asks with nothing changed run nothing.
    for _ in 0..50 {
        measurer.ask(core.session.measure());
        assert!(!measurer.busy(), "no thread for the same songs");
    }
    assert_eq!(disk.asked.lock().len(), looked, "and nothing is looked at");
    // An arrival triggers a look; the failed song is not decoded again.
    measurer.arrived();
    settle(&measurer);
    assert_eq!(measurer.decoded(), 2, "m-5 is not tried again with the same bytes, m-4 is not whole");
    assert!(disk.asked.lock()[looked..].iter().all(|id| id != "m-3"), "a measured song is not even looked for");
    disk.whole.lock().insert("m-4".into(), vec![put("m-4.0", &beat)]);
    measurer.arrived();
    settle(&measurer);
    assert!(core.analysis_get(ItemKey::own("m-4")).unwrap().is_some(), "measured as soon as it is whole");
    assert_eq!(measurer.decoded(), 3, "once");
    assert_eq!(told.load(std::sync::atomic::Ordering::Relaxed), 2, "told of each song stored, to plan again");

    // Turning AutoMix on checks the ends without a queue change, cache event or model download.
    let unchanged = core.session.measure();
    disk.asked.lock().clear();
    let before = net.asked.lock().clone();
    let mut prefs = settings.current().unwrap();
    prefs.auto_mix = nori_core::settings::AutoMixMode::Dj;
    settings.put(prefs);
    assert_eq!(core.session.measure(), unchanged);
    measurer.ask(core.session.measure());
    settle(&measurer);
    assert_eq!(*net.asked.lock(), before, "no model download");
    assert!(!dir.join("models").exists());
    measurer.ask(Vec::new());
    assert!(!measurer.busy(), "nothing asked: nothing to measure");
    #[cfg(not(feature = "neural-beats"))]
    {
        assert_eq!(measurer.decoded(), 3, "without the model no song needs a second decode");
        assert!(disk.asked.lock().is_empty());
    }
    #[cfg(feature = "neural-beats")]
    {
        use nori_core::automix::beats::GRID_CHECKED;
        assert_eq!(measurer.decoded(), 5);
        assert_eq!(disk.asked.lock().as_slice(), ["m-3", "m-4"], "only the current and next song need the model");
        for id in ["m-3", "m-4"] {
            let a = core.analysis_get(ItemKey::own(id)).unwrap().unwrap();
            assert!(a.intro_grid_source >= GRID_CHECKED && a.outro_grid_source >= GRID_CHECKED, "{id}: both ends read");
        }
        assert!(core.analysis_neural_missing(vec![ItemKey::own("m-3"), ItemKey::own("m-4")]).unwrap().is_empty());
        measurer.ask(core.session.measure());
        settle(&measurer);
        assert_eq!(measurer.decoded(), 5, "a completed grid survives a repeat request");
    }
    downloads_take_up_rightly(&core, &client, &store, &analyses);
}

/// Songs `ids` of a queue, all on the disk, with what is measured of them.
struct Shelved {
    core: Arc<Core>,
    client: Arc<Client>,
    analyses: Arc<Analyses>,
    measurer: Arc<Measurer>,
    ids: Vec<ItemKey>,
    _dir: nori_testdir::TempDir,
}

impl Shelved {
    fn new(name: &str, songs: Vec<Song>, prefs: impl FnOnce(&mut nori_core::settings::StoredPrefs)) -> Shelved {
        let dir = nori_testdir::TempDir::new(name);
        let (core, client) = common::own_core(&dir, prefs);
        let disk = Arc::new(Disk::default());
        let file = dir.join("song.wav");
        std::fs::write(&file, measurement_wav(220.0)).unwrap();
        for song in &songs {
            disk.whole.lock().insert(song.id.clone(), vec![file.clone()]);
        }
        let ids: Vec<ItemKey> = songs.iter().map(nori_core::Keyed::key).collect();
        core.session.register(songs);
        core.session.set(ids.clone(), Some(0), false, None);
        core.session.window();
        let analyses = Analyses::of(client.clone());
        let measurer = Measurer::on_shelf(analyses.clone(), Box::new(OnDisk(disk)), None);
        Shelved { core, client, analyses, measurer, ids, _dir: dir }
    }

    // Clients with plugin support connect the planner even on an empty installation.
    fn connect_plugins(&self) -> Arc<nori_plugins::Plugins> {
        let plugins = nori_plugins::open(self._dir.join("plugins"), self.core.session.settings.clone(), Arc::new(nori_plugins::testing::Quiet));
        self.core.session.planner.set_mixing(Some(plugins.mixing()));
        plugins
    }

    /// Songs decoded once those reading them are as they are now.
    fn decoded(&self) -> u64 {
        self.core.session.needs_changed();
        self.measurer.wait();
        self.measurer.decoded()
    }

    /// Whether each song's analysis, its loudness and its beats are known.
    fn known(&self, k: usize) -> (bool, bool, bool) {
        let one = || vec![self.ids[k].clone()];
        let whole = self.core.analysis_missing(one()).unwrap().is_empty();
        (whole, self.core.session.loudness(&self.ids[k]).is_some(), whole && self.core.analysis_neural_missing(one()).unwrap().is_empty())
    }
}

/// With AutoMix off a song is measured for lyrics in sight, or its loudness for leveling, and for nobody else; whoever
/// comes later has what is missing measured at once, without the queue moving.
#[test]
fn songs_are_measured_only_as_far_as_they_are_read() {
    use nori_core::settings::{AutoMixMode, GainMode};
    let song = |id: &str, gain| Song { id: id.into(), duration: MEASUREMENT_SECONDS, suffix: "wav".into(), replay_gain: Some(nori_core::ReplayGain { track_gain: gain, ..Default::default() }), ..Default::default() };
    let songs = || vec![song("bare", None), song("tagged", Some(-3.0))];
    let off = |p: &mut nori_core::settings::StoredPrefs| (p.auto_mix, p.replay_gain, p.songs_ahead_wifi) = (AutoMixMode::Off, GainMode::Off, 1);
    let model = cfg!(feature = "neural-beats");

    let s = Shelved::new("read-for", songs(), off);
    let _plugins = s.connect_plugins();
    let comes = |k: usize| {
        let listening = s.analyses.measure_as_it_comes(&s.ids[k], Some("wav"), true);
        let measured = listening.is_some();
        drop(listening);
        s.analyses.wait_arrivals();
        measured
    };
    assert_eq!((s.decoded(), comes(0), comes(1)), (0, false, false), "nobody reads them");
    let mut app = nori_engine::core::CoreApp::new(s.core.session.clone(), s.analyses.clone());
    use nori_player::engine::Host;
    assert_eq!(app.wants_analysis(&s.ids[0]), None, "nor as they play");

    // Leveled by ear: the loudness of the one without tags, and no more.
    s.core.session.settings.edit_by_name("replayGain", "AUTO").unwrap();
    assert_eq!((comes(0), comes(1)), (true, false));
    assert_eq!((s.decoded(), s.known(0), s.known(1)), (1, (false, true, false), (false, false, false)));
    let gain = s.core.session.gain(false);
    assert_ne!(gain, 1.0);
    assert_eq!(s.decoded(), 1, "once");

    // Lyrics opened: all of both, and the level stays to the bit.
    s.client.lyrics_view(true);
    s.measurer.wait();
    assert_eq!((s.measurer.decoded(), s.known(0), s.known(1)), (3, (true, true, false), (true, true, false)));
    assert!(nori_core::race::LyricsCache::voice(&*s.core, &song("bare", None)).is_some());
    assert_eq!(s.core.session.gain(false), gain);
    s.client.lyrics_view(false);
    assert_eq!(s.decoded(), 3);

    // AutoMix on: the beats, which only it reads.
    s.core.session.settings.edit_by_name("autoMix", "DJ").unwrap();
    let decoded = s.decoded();
    assert_eq!((decoded, s.known(0).2, s.known(1).2), (3 + 2 * u64::from(model), model, model));
    assert_eq!(s.decoded(), decoded);

    // AutoMix on first: one decoding a song for everything.
    let s = Shelved::new("read-by-automix", songs(), off);
    assert_eq!(s.decoded(), 0);
    s.core.session.settings.edit_by_name("autoMix", "DJ").unwrap();
    assert_eq!((s.decoded(), s.known(0), s.known(1)), (2, (true, true, model), (true, true, model)));

    // Only the song playing, while the player is in sight.
    let s = Shelved::new("read-in-sight", songs(), off);
    s.client.player_view(true);
    s.measurer.wait();
    assert_eq!((s.measurer.decoded(), s.known(0).0, s.known(1).0), (1, true, false));
}

/// The beat model leaves songs no mix is made of, until the queue or the settings make one of them.
#[cfg(feature = "neural-beats")]
#[test]
fn beats_are_read_only_of_songs_that_mix() {
    let on = |id: &str, album: &str, track| Song { id: id.into(), duration: MEASUREMENT_SECONDS, track, album_id: Some(album.into()), suffix: "wav".into(), ..Default::default() };
    let songs = || vec![on("a1", "a", 1), on("a2", "a", 2), on("a3", "a", 3), on("b1", "b", 1)];
    let dj = |p: &mut nori_core::settings::StoredPrefs| (p.auto_mix, p.crossfade_keep_albums, p.songs_ahead_wifi) = (nori_core::settings::AutoMixMode::Dj, true, 1);
    let read = |s: &Shelved| (s.known(0).2, s.known(1).2);

    let s = Shelved::new("album-gapless", songs(), dj);
    let _plugins = s.connect_plugins();
    assert_eq!((s.decoded(), read(&s)), (2, (false, false)), "an album played gapless is measured, its beats are not read");
    // The two songs measured stay, but the second one mixes now.
    s.core.session.move_range(3, 4, 2);
    assert_eq!((s.decoded(), read(&s)), (3, (false, true)));
    s.core.session.settings.edit_by_name("crossfadeKeepAlbums", "false").unwrap();
    assert_eq!((s.decoded(), read(&s)), (4, (true, true)), "and so does the first");
    assert_eq!(s.decoded(), 4);

    let s = Shelved::new("last-song", vec![on("b1", "b", 1)], dj);
    assert_eq!((s.decoded(), s.known(0).2), (1, false), "nothing follows it");
    s.core.session.repeat(nori_player::playlist::REPEAT_ONE);
    assert_eq!((s.decoded(), s.known(0).2), (2, true));

    // Bit-perfect output mixes nothing.
    let s = Shelved::new("untouched", songs(), dj);
    s.core.session.planner.transition_setup(true);
    assert_eq!(s.decoded(), 0);
    s.core.session.shuffle(true);
    s.core.session.planner.transition_setup(false);
    assert_eq!((s.decoded(), s.known(0).2), (2, true), "an album shuffled is mixed");
}

#[cfg(feature = "neural-beats")]
#[test]
fn moving_a_song_to_play_next_reads_it_once() {
    let dir = nori_testdir::TempDir::new("move-next");
    let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Dj);
    let disk = Arc::new(Disk::default());
    let file = dir.join("song.wav");
    std::fs::write(&file, measurement_wav(220.0)).unwrap();
    let ids = ["a", "b", "c"].map(ItemKey::own).to_vec();
    for id in &ids {
        disk.whole.lock().insert(id.id.clone(), vec![file.clone()]);
    }
    core.session.register(ids.iter().map(|id| Song { id: id.id.clone(), duration: MEASUREMENT_SECONDS, ..Default::default() }).collect());
    core.session.set(ids.clone(), Some(0), false, None);
    let measurer = Measurer::on_shelf(Analyses::of(client), Box::new(OnDisk(disk.clone())), None);

    // Deliver the queue edit as soon as the worker finishes A, before it opens B.
    let edit = std::sync::Once::new();
    let session = core.session.clone();
    let worker = Arc::downgrade(&measurer);
    measurer.update(session.measure(), Arc::new(move || edit.call_once(|| {
        session.move_range(2, 3, 1);
        worker.upgrade().unwrap().ask(session.measure());
    })));
    measurer.wait();
    assert_eq!(disk.asked.lock().as_slice(), ["a", "c", "b"], "read the new pair first, then B for lyrics");
    assert_eq!(measurer.decoded(), 3);
    assert_eq!(core.analysis_neural_missing(ids.clone()).unwrap(), [ItemKey::own("b")]);

    core.session.move_range(2, 3, 1);
    measurer.ask(core.session.measure());
    measurer.wait();
    assert_eq!(measurer.decoded(), 4, "only B still needed its beats");
    assert!(core.analysis_neural_missing(ids).unwrap().is_empty());
}

#[cfg(feature = "neural-beats")]
#[test]
fn interrupted_beat_read_retries_on_the_same_queue() {
    use nori_core::automix::mixing::{Mixing, Proposal, Refined};
    use nori_player::types::{TrackAnalysis, TransitionPlan};

    // The model is ready and the song decoded. Switch off just as the classical result is stored.
    struct SwitchOff(Arc<nori_core::settings_store::Settings>);
    impl Mixing for SwitchOff {
        fn mixes(&self, _: &ItemKey, _: &ItemKey, _: bool) -> Option<bool> { None }
        fn plan(&self, _: &ItemKey, _: &ItemKey, _: Option<&TrackAnalysis>, _: Option<&TrackAnalysis>, _: &TransitionPlan) -> Option<Proposal> { None }
        fn refine(&self, _: &ItemKey, _: &TrackAnalysis) -> Option<Refined> {
            self.0.edit_by_name("autoMix", "OFF").unwrap();
            None
        }
    }

    // And just as the song is opened for its beats alone.
    struct SwitchingOff(OnDisk, Arc<std::sync::atomic::AtomicBool>, Arc<nori_core::settings_store::Settings>);
    impl Shelf for SwitchingOff {
        fn whole(&self, id: &ItemKey) -> Option<Whole> {
            if self.1.swap(false, std::sync::atomic::Ordering::Relaxed) {
                self.2.edit_by_name("autoMix", "OFF").unwrap();
            }
            self.0.whole(id)
        }
    }

    let dir = nori_testdir::TempDir::new("beat-retry");
    let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Dj);
    let song = dir.join("song.wav");
    std::fs::write(&song, measurement_wav(220.0)).unwrap();
    let disk = Arc::new(Disk::default());
    disk.whole.lock().insert("a".into(), vec![song]);
    let ids = vec![ItemKey::own("a")];
    core.session.register(vec![Song { id: "a".into(), duration: MEASUREMENT_SECONDS, ..Default::default() }]);
    core.session.set(ids.clone(), Some(0), false, None);
    // Mixed into itself.
    core.session.repeat(nori_player::playlist::REPEAT_ONE);
    let once_more = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shelf = SwitchingOff(OnDisk(disk.clone()), once_more.clone(), core.session.settings.clone());
    let measurer = Measurer::on_shelf(Analyses::of(client), Box::new(shelf), None);
    core.session.planner.set_mixing(Some(Arc::new(SwitchOff(core.session.settings.clone()))));
    let (wake, wakes) = std::sync::mpsc::channel();
    measurer.update(core.session.measure(), Arc::new(move || wake.send(()).unwrap()));
    measurer.wait();
    assert_eq!(wakes.try_iter().count(), 1, "the new analysis wakes the planner");
    assert_eq!(core.analysis_neural_missing(ids.clone()).unwrap(), ids, "only the classical analysis was stored");

    // Android can coalesce the two settings notifications into one update.
    core.session.planner.set_mixing(None);
    once_more.store(true, std::sync::atomic::Ordering::Relaxed);
    core.session.settings.edit_by_name("autoMix", "DJ").unwrap();
    measurer.ask(core.session.measure());
    measurer.wait();
    assert_eq!(measurer.decoded(), 1, "not decoded for nothing");
    assert_eq!(wakes.try_iter().count(), 0, "canceling the beat-only pass needs no replan");

    core.session.settings.edit_by_name("autoMix", "DJ").unwrap();
    measurer.ask(core.session.measure());
    measurer.wait();
    assert!(core.analysis_neural_missing(ids).unwrap().is_empty(), "both ends were checked on retry");
    assert_eq!(measurer.decoded(), 2);
    assert_eq!(wakes.try_iter().count(), 1, "the grids wake the planner");
    let looked = disk.asked.lock().len();
    for mode in ["DJ", "OFF", "DJ"] {
        core.session.settings.edit_by_name("autoMix", mode).unwrap();
        measurer.ask(core.session.measure());
        measurer.wait();
    }
    assert_eq!(disk.asked.lock().len(), looked, "toggling AutoMix with completed grids needs no disk lookups");
}

/// Songs' lyrics, as a server that times only their lines has them.
struct Verses;

#[async_trait::async_trait]
impl nori_core::transport::Transport for Verses {
    async fn get(&self, url: String, _: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        let lyrics = r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":true,"line":[
            {"start":1000,"value":"I walked along the river bend"},{"start":3000,"value":"my shadow was my only friend"}]}]}}}"#;
        let found = url.contains("getLyricsBySongId");
        Ok(nori_core::transport::TransportResponse { status: if found { 200 } else { 404 }, body: if found { lyrics.into() } else { Vec::new() }, headers: Vec::new() })
    }

    async fn send(&self, request: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        self.get(request.url, request.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Unmetered
    }
}

struct Seen;

impl nori_core::race::LyricsShown for Seen {
    fn show(&self, _: nori_core::race::LyricsPick) {}
}

/// A core with AutoMix off and the songs `w-1` and `w-2`, of five seconds, whose lyrics come from [`Verses`].
fn with_verses(dir: &nori_testdir::TempDir) -> (Arc<Core>, Arc<Client>) {
    let (core, _) = common::own_core(dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Off);
    let client = Client::new(core.clone(), Arc::new(Verses), Default::default());
    client.set_profile(NetProfile { url: "http://music.test".into(), ..Default::default() });
    core.session.register(["w-1", "w-2"].map(|id| Song { id: id.into(), title: id.into(), duration: 5, suffix: "wav".into(), ..Default::default() }).into());
    (core, client)
}

/// The lyrics view of `id`, opened, and whether it waits for anything.
fn viewed(client: &Arc<Client>, id: &str) -> (Pin<Box<dyn Future<Output = ()>>>, bool) {
    client.lyrics_view(true);
    let (client, id) = (client.clone(), ItemKey::own(id));
    let mut view: Pin<Box<dyn Future<Output = ()>>> = Box::pin(async move { client.lyrics_for(id, Arc::new(Seen)).await.unwrap() });
    let waits = view.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending();
    (view, waits)
}

/// Five seconds of [`common::beat`].
fn five_seconds() -> Vec<u8> {
    let samples = common::beat(220.0);
    common::wav(44_100, &samples[..samples.len() / 8])
}

/// The song of an open lyrics view is heard for its words once it is on this device, with AutoMix off as well,
/// and no longer than the view is open.
#[cfg(feature = "neural-beats")]
#[test]
fn a_song_is_heard_for_its_lyrics_while_they_are_shown() {
    use std::time::{Duration, Instant};

    let dir = nori_testdir::TempDir::new("words");
    let (core, client) = with_verses(&dir);
    let through = client.clone();
    let disk = Arc::new(Disk::default());
    let measurer = Measurer::on_shelf(Analyses::new(move || Some(through.clone())), Box::new(OnDisk(disk.clone())), None);
    let view = |id: &str| viewed(&client, id);
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < Duration::from_secs(60), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let (open, waits) = view("w-1");
    assert!(waits);
    until("looked for", &|| disk.asked.lock().iter().any(|s| s == "w-1") && !measurer.hearing());
    assert_eq!(core.words_wanted().len(), 1, "not here yet: still wanted");
    let song = dir.join("song.wav");
    std::fs::write(&song, five_seconds()).unwrap();
    disk.whole.lock().insert("w-1".into(), vec![song.clone()]);
    measurer.arrived();
    until("heard once it is", &|| core.words_wanted().is_empty() && !measurer.hearing());
    drop(open);
    let looked = disk.asked.lock().len();
    assert!(!view("w-1").1, "what came of it is kept");
    measurer.arrived();
    assert!(!measurer.hearing(), "nothing wanted, nothing runs");
    assert_eq!(disk.asked.lock().len(), looked);

    drop(view("w-2"));
    disk.whole.lock().insert("w-2".into(), vec![song]);
    measurer.arrived();
    until("at rest", &|| !measurer.hearing());
    let (open, _) = view("w-2");
    assert_eq!(core.words_wanted().len(), 1, "not heard for a view that is closed");
    until("heard for the next", &|| core.words_wanted().is_empty());
    drop(open);
}

/// Where the network runs outside (the web's own worker), it is handed the song of an open lyrics view from the player's
/// memory, once it is whole there, only while the view is open and no faster than it hears.
#[test]
fn a_worker_is_handed_the_song_for_its_words() {
    use nori_engine::words_elsewhere::{Elsewhere, ForWords};

    #[derive(Default)]
    struct Handed {
        song: u32,
        parts: u32,
        samples: usize,
        asked: Vec<Vec<u8>>,
        dropped: usize,
    }
    let dir = nori_testdir::TempDir::new("words-elsewhere");
    let (core, client) = with_verses(&dir);
    let through = client.clone();
    let analyses = Analyses::on_turns(through);
    let handed = Arc::new(Mutex::new(Handed::default()));
    let worker = |to: Arc<Mutex<Handed>>| Box::new(move |song, part| {
        let mut h = to.lock();
        h.song = song;
        match part {
            ForWords::Samples { rate, x } => {
                assert_eq!(rate, 44_100);
                h.parts += 1;
                h.samples += x.len();
            }
            ForWords::Place { lyrics } => h.asked.push(lyrics),
            ForWords::Dropped => h.dropped += 1,
        }
    });
    let words = Elsewhere::new(analyses.clone(), worker(handed.clone()), Box::new(|| {}));
    let samples = common::beat(220.0);
    let wav = five_seconds();
    let source = |wav: Vec<u8>| Box::new(Cursor::new(wav)) as Box<dyn symphonia::core::io::MediaSource>;
    let held = |id: &ItemKey| (id.id == "w-1").then(|| source(wav.clone()));
    let on = || {
        while let Some(ms) = analyses.turn() {
            std::thread::sleep(std::time::Duration::from_millis(ms as u64));
        }
    };
    let decoded = || {
        words.turn(held);
        on();
    };

    let (elsewhere, _) = viewed(&client, "w-2");
    decoded();
    assert_eq!(handed.lock().samples, 0, "not in memory: nothing to decode");
    let (open, waits) = viewed(&client, "w-1");
    assert!(waits);
    decoded();
    {
        let h = handed.lock();
        assert_eq!((h.samples, h.dropped), (5 * 44_100, 0), "all of the one that is, of one channel");
        assert_eq!(h.asked.len(), 1);
        let lyrics = nori_core::formats::from_cache(&h.asked[0]).unwrap();
        assert_eq!(lyrics.lines[0].text, "I walked along the river bend");
    }
    decoded();
    assert_eq!(handed.lock().samples, 5 * 44_100, "nothing more until it answered");
    let song = handed.lock().song;
    words.answered(song.wrapping_sub(1), Some(Vec::new()));
    assert_eq!(core.words_wanted().len(), 2, "an answer for the profile before is nobody's here");
    words.answered(song, Some(Vec::new()));
    assert_eq!(core.words_wanted().len(), 1, "the other song still waits");
    drop((open, elsewhere));
    assert!(!viewed(&client, "w-1").1, "what came of it is kept");

    // Closed with the song half decoded: the worker is told, and the next view hears it from the start.
    core.lyrics_cache_clear();
    let (open, _) = viewed(&client, "w-1");
    words.turn(held);
    drop(open);
    decoded();
    let h = std::mem::take(&mut *handed.lock());
    assert_eq!((h.asked.len(), h.dropped), (1, 1));
    let (open, _) = viewed(&client, "w-1");
    decoded();
    let h = std::mem::take(&mut *handed.lock());
    assert_eq!((h.samples, h.asked.len()), (5 * 44_100, 1));
    words.answered(h.song, None);
    drop(open);

    // A longer song than the worker is ahead of waits for it.
    let long = common::wav(44_100, &samples);
    let frames = samples.len() / 2;
    assert!(frames > 35 * 44_100);
    let (_open, _) = viewed(&client, "w-2");
    words.turn(|id: &ItemKey| (id.id == "w-2").then(|| source(long.clone())));
    on();
    let so_far = || {
        let h = handed.lock();
        (h.song, h.parts, h.samples, h.asked.len(), h.dropped)
    };
    let (song, parts, ..) = so_far();
    on();
    assert!((25..35).contains(&parts) && so_far().1 == parts, "{parts}");
    (0..parts).for_each(|_| words.taken(song));
    on();
    let (_, all, samples, asked, _) = so_far();
    assert_eq!((samples, asked), (frames, 1));
    // The profile is left before the answer: what the worker holds is let go.
    drop(words);
    assert_eq!(so_far(), (song, all, frames, 1, 1));
}

/// What a [`Flaky`] request gets: the song breaking at a byte, or a refusal.
#[derive(Clone, Copy)]
enum Answer {
    BreaksAt(u64),
    /// Sends the song from its start, whatever was asked, and breaks there.
    FromStartBreaksAt(u64),
    /// Ignores the range and answers successfully with no bytes.
    Empty(Option<u64>),
    /// Claims to resume at the requested offset but sends no bytes.
    EmptyRange(Option<u64>),
    Shorter,
    Refused,
    Status(u16),
}

/// Songs made up from their URLs, each request answered as planned (the whole song once the plan is
/// through); while shut, requests wait at the gate.
#[derive(Default)]
struct Flaky {
    requests: Mutex<Vec<(String, u64)>>,
    plan: Mutex<std::collections::VecDeque<Answer>>,
    shut: Mutex<bool>,
    opened: parking_lot::Condvar,
    waiting: std::sync::atomic::AtomicU32,
}

impl ByteSource for Flaky {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        let mut shut = self.shut.lock();
        self.waiting.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.opened.notify_all();
        while *shut {
            self.opened.wait(&mut shut);
        }
        drop(shut);
        self.requests.lock().push((url.to_string(), from));
        let mut c = Cursor::new(bytes_of(url));
        c.set_position(from);
        match self.plan.lock().pop_front() {
            Some(Answer::Refused) => Err("the network is gone".into()),
            Some(Answer::Status(status)) => Err(nori_engine::OpenError::Status(status)),
            Some(Answer::Shorter) => Err(nori_engine::OpenError::PastEnd { len: Some(from / 2) }),
            Some(Answer::EmptyRange(len)) => Ok(Body { start: from, len, reader: Box::new(std::io::empty()) }),
            Some(Answer::Empty(len)) => Ok(Body { start: 0, len, reader: Box::new(std::io::empty()) }),
            Some(Answer::BreaksAt(at)) => Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(Breaks(c, at)) }),
            Some(Answer::FromStartBreaksAt(at)) => Ok(Body { start: 0, len: Some(LEN as u64), reader: Box::new(Breaks(Cursor::new(bytes_of(url)), at)) }),
            None => Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(c) }),
        }
    }
}

impl Flaky {
    fn gate(&self, shut: bool) {
        *self.shut.lock() = shut;
        self.opened.notify_all();
    }

    fn answer(&self, plan: &[Answer]) {
        *self.plan.lock() = plan.iter().copied().collect();
        self.requests.lock().clear();
    }
}

fn download_quality(core: &Core, bit_rate: i32, format: &str) {
    let settings = &core.session.settings;
    let mut prefs = settings.current().unwrap();
    prefs.download = nori_core::settings::SavedQuality { bit_rate, format: format.into() };
    settings.put(prefs);
}

#[test]
fn an_empty_restart_keeps_the_partial_download_and_cached_stream() {
    use nori_core::transfers::DownloadQueued;
    use nori_engine::core::MobileData;

    let dir = nori_testdir::TempDir::new("empty-restart");
    let net = Arc::new(Flaky::default());
    let open = || {
        let (core, client) = common::own_core(&dir, |_| {});
        let store = Store::open(dir.join("music"), 64 << 20).unwrap();
        let d = Downloader::new(client.clone(), net.clone(), store.clone(), Analyses::of(client));
        (core, store, d)
    };
    let id = ItemKey::own("one");
    let cache = "one\u{1f}test:0";
    let half = LEN as u64 / 2;
    {
        let (core, store, d) = open();
        let mut writer = store.writer(cache).unwrap();
        assert!(writer.write(0, b"cached") && writer.finish(6));
        let queued = core.download_queue(vec![Song { id: id.id.clone(), title: "One".into(), ..Default::default() }]).unwrap();
        net.answer(&[Answer::BreaksAt(half), Answer::Refused]);
        d.start_queued(1, &queued, MobileData::Unapproved);
        d.wait();
    }

    let (core, store, d) = open();
    let name = core.download_name(&id);
    net.answer(&[Answer::Empty(None), Answer::Empty(Some(0)), Answer::Empty(None)]);
    d.start_queued(1, &DownloadQueued::default(), MobileData::Unapproved);
    d.wait();
    assert!(core.download_failed_song(&id).unwrap().is_some(), "the song can still be retried");
    assert_eq!(net.requests.lock().iter().map(|r| r.1).collect::<Vec<_>>(), [half; 3]);
    assert!(store.downloaded(&name).is_none());
    assert_eq!(std::fs::read(store.peek(cache).unwrap()).unwrap(), b"cached");

    let retry = DownloadQueued { again: vec![id.clone()], fresh: Vec::new() };
    net.answer(&[Answer::Empty(Some(LEN as u64 + 1)), Answer::EmptyRange(None), Answer::EmptyRange(None)]);
    d.start_queued(1, &retry, MobileData::Unapproved);
    d.wait();
    assert!(core.download_failed_song(&id).unwrap().is_some());
    assert_eq!(net.requests.lock().iter().map(|r| r.1).collect::<Vec<_>>(), [half; 3]);
    assert!(store.downloaded(&name).is_none());
    assert_eq!(std::fs::read(store.peek(cache).unwrap()).unwrap(), b"cached");

    // A changed total or a rejected range needs a full restart. An empty
    // restart still cannot replace the partial file.
    for changed in [Answer::EmptyRange(Some(LEN as u64 + 1)), Answer::Shorter] {
        net.answer(&[changed, Answer::Empty(None), Answer::Empty(None)]);
        d.start_queued(1, &retry, MobileData::Unapproved);
        d.wait();
        assert!(core.download_failed_song(&id).unwrap().is_some());
        assert_eq!(net.requests.lock().iter().map(|r| r.1).collect::<Vec<_>>(), [half, 0, 0]);
        assert_eq!(std::fs::read(store.peek(cache).unwrap()).unwrap(), b"cached");
    }

    net.answer(&[]);
    d.start_queued(1, &retry, MobileData::Unapproved);
    d.wait();
    let requests = net.requests.lock();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1, half);
    assert!(std::fs::read(store.downloaded(&name).unwrap()).unwrap() == bytes_of(&requests[0].0));
    assert!(store.peek(cache).is_none());
}

/// A download taken up keeps to its quality, a connection that keeps bringing bytes is taken up however
/// often it breaks, and a song being fetched stays "downloading" when the queue is started again.
fn downloads_take_up_rightly(core: &Arc<Core>, client: &Arc<Client>, store: &Arc<Store>, analyses: &Arc<Analyses>) {
    use nori_core::DownloadPhase;
    let download_phase = |id: String| core.transfers().with(|t| t.phase(&ItemKey::own(id)));
    let net = Arc::new(Flaky::default());
    let d = Downloader::new(client.clone(), net.clone(), store.clone(), analyses.clone());
    let queue = |id: &str| core.download_queue(vec![Song { id: id.into(), title: id.into(), duration: 3, suffix: "mp3".into(), ..Default::default() }]).unwrap();
    let url = |id: &str| client.resolve(ItemKey::own(id), true, nori_core::transport::Network::Unmetered).unwrap().url;

    // Half of it at 320 kbps MP3, then the network gone.
    download_quality(core, 320, "mp3");
    queue("q-1");
    net.answer(&[Answer::BreaksAt(LEN as u64 / 2), Answer::Refused, Answer::Refused, Answer::Refused, Answer::Refused]);
    d.start(1);
    d.wait();
    assert_eq!(download_phase("q-1".into()), Some(DownloadPhase::Failed), "{:?}", net.requests.lock());
    let failure = |id: &str| {
        let marks = core.download_marks_changed();
        marks.ids.iter().position(|key| key.id == id).and_then(|i| marks.failures[i])
    };
    use nori_core::transfers::DownloadFailure;
    assert_eq!(failure("q-1"), Some(DownloadFailure::Network));
    // Taken up at 128 kbps Opus: from its start, not after the MP3's half.
    download_quality(core, 128, "opus");
    let opus = url("q-1");
    net.answer(&[]);
    d.start(1);
    d.wait();
    assert_eq!(*net.requests.lock(), [(opus.clone(), 0)], "another quality starts over");
    assert!(std::fs::read(store.downloaded(&core.download_name(&ItemKey::own("q-1"))).expect("downloaded")).unwrap() == bytes_of(&opus), "one encoding, whole");

    // Breaking every fifth of the song, and brought whole.
    queue("r-1");
    let fifth = LEN as u64 / 5;
    net.answer(&[Answer::BreaksAt(fifth), Answer::BreaksAt(2 * fifth), Answer::BreaksAt(3 * fifth), Answer::BreaksAt(4 * fifth)]);
    d.start(1);
    d.wait();
    let asked: Vec<u64> = net.requests.lock().iter().map(|r| r.1).collect();
    assert_eq!(asked, [0, fifth, 2 * fifth, 3 * fifth, 4 * fifth], "taken up where each break left it");
    assert!(std::fs::read(store.downloaded(&core.download_name(&ItemKey::own("r-1"))).expect("downloaded")).unwrap() == bytes_of(&url("r-1")));
    // Started again while fetching.
    queue("b-1");
    net.answer(&[]);
    net.gate(true);
    let waiting = net.waiting.load(std::sync::atomic::Ordering::Acquire);
    d.start(1);
    let mut shut = net.shut.lock();
    while net.waiting.load(std::sync::atomic::Ordering::Acquire) == waiting {
        net.opened.wait(&mut shut);
    }
    drop(shut);
    d.start(1);
    assert_eq!(download_phase("b-1".into()), Some(DownloadPhase::Downloading), "not queued again");
    net.gate(false);
    d.wait();
    assert_eq!(download_phase("b-1".into()), Some(DownloadPhase::Done));

    // Stopped while it arrives: it ends there, neither saved nor failed.
    queue("x-1");
    let name = core.download_name(&ItemKey::own("x-1"));
    net.answer(&[]);
    net.gate(true);
    let waiting = net.waiting.load(std::sync::atomic::Ordering::Acquire);
    d.start(1);
    let mut shut = net.shut.lock();
    while net.waiting.load(std::sync::atomic::Ordering::Acquire) == waiting {
        net.opened.wait(&mut shut);
    }
    drop(shut);
    core.download_remove(ItemKey::own("x-1")).unwrap();
    d.stop(&[ItemKey::own("x-1")]);
    net.gate(false);
    d.wait();
    assert_eq!(download_phase("x-1".into()), None, "not failed");
    assert!(store.downloaded(&name).is_none(), "not saved");

    // Three connections in a row that bring nothing fail it.
    queue("n-1");
    net.answer(&[Answer::BreaksAt(0), Answer::BreaksAt(0), Answer::BreaksAt(0)]);
    d.start(1);
    d.wait();
    assert_eq!(download_phase("n-1".into()), Some(DownloadPhase::Failed));
    assert_eq!(net.requests.lock().len(), 3);
    // So do connections that start over and break before what is on disk already.
    queue("s-1");
    net.answer(&[Answer::FromStartBreaksAt(fifth); 16]);
    d.start(1);
    d.wait();
    assert_eq!(download_phase("s-1".into()), Some(DownloadPhase::Failed));
    let asked = net.requests.lock().iter().filter(|(u, _)| u.contains("id=s-1&")).count();
    assert_eq!(asked, 4, "one that brought bytes, three that did not");
    // Nor does one that gets further than the last but not than the furthest count as getting on.
    core.download_settle(vec![ItemKey::own("n-1"), ItemKey::own("s-1")], vec![false, false]).unwrap();
    queue("z-1");
    net.answer(&[Answer::FromStartBreaksAt(3 * fifth), Answer::FromStartBreaksAt(fifth), Answer::FromStartBreaksAt(2 * fifth), Answer::FromStartBreaksAt(3 * fifth), Answer::FromStartBreaksAt(fifth), Answer::FromStartBreaksAt(2 * fifth)]);
    d.start(1);
    d.wait();
    assert_eq!(download_phase("z-1".into()), Some(DownloadPhase::Failed));
    assert_eq!(net.requests.lock().iter().filter(|(u, _)| u.contains("id=z-1&")).count(), 4);

    // The refusals remain attached to their own songs after the batch advances.
    core.download_settle(vec![ItemKey::own("z-1")], vec![false]).unwrap();
    for (status, expected) in [(401, DownloadFailure::Authentication), (403, DownloadFailure::Forbidden), (404, DownloadFailure::NotFound), (504, DownloadFailure::Timeout)] {
        let id = format!("http-{status}");
        queue(&id);
        net.answer(&[Answer::Status(status)]);
        d.start(1);
        d.wait();
        assert_eq!(failure(&id), Some(expected));
        assert_eq!(core.download_failures(vec![ItemKey::own(&id)]), [Some(expected)]);
        core.download_settle(vec![ItemKey::own(id)], vec![false]).unwrap();
    }
}

/// Unmeasured downloads are read back from disk once saved, one at a time, and their lyrics looked up,
/// a provider's song's too; the analysis offer's yes does the same for existing ones (`db`: the core's file).
fn downloads_read_back(core: &Arc<Core>, db: &std::path::Path, net: &NoApi, store: &Arc<Store>, analyses: &Arc<Analyses>) {
    use nori_core::transfers::COMPLETED;
    let download_phase = |id: String| core.transfers().with(|t| t.phase(&ItemKey::own(id)));
    assert!(!core.session.settings.prefs(|p| p.auto_mix.on()), "AutoMix is off");
    let ids = ["rb-1", "ext-rb-2"];
    let songs: Vec<Song> = ids.iter().map(|id| Song { id: id.to_string(), title: id.to_string(), duration: 40, suffix: "wav".into(), ..Default::default() }).collect();
    core.download_queue(songs).unwrap();
    for id in ids {
        std::fs::write(store.download_path(&core.download_name(&ItemKey::own(id))), beat_wav()).unwrap();
    }
    core.download_settle(ids.map(ItemKey::own).into(), vec![true, true]).unwrap();
    for id in ids {
        core.transfers().with(|t| t.followed(&ItemKey::own(id), COMPLETED, 0));
        assert_eq!(download_phase(id.into()), Some(nori_core::DownloadPhase::FindingLyrics));
    }
    analyses.saved(ids.map(ItemKey::own).into());
    analyses.wait();
    for id in ids {
        let a = core.analysis_get(ItemKey::own(id)).unwrap().expect("analysed from the disk");
        assert!((a.bpm - 120.0).abs() < 2.0 || (a.bpm - 60.0).abs() < 1.0 || (a.bpm - 240.0).abs() < 4.0, "the beat heard: {}", a.bpm);
        assert!(nori_core::race::LyricsCache::voice(&**core, &Song { id: id.into(), ..Default::default() }).is_some(), "{id}: its vocal curve, for the lyrics' timing");
        assert!(net.asked.lock().iter().any(|u| u.contains("getLyricsBySongId") && u.contains(&format!("id={id}&"))), "{id}: its lyrics looked up");
        assert_eq!(download_phase(id.into()), Some(nori_core::DownloadPhase::Done), "done with it");
    }
    // Already analysed: nothing to read back.
    assert!(!core.download_unanalysed().unwrap().iter().any(|id| ids.contains(&id.id.as_str())));
    // Version 39 measured these songs through the end. Version 38
    // predates the whole-song analysis and needs a fresh read.
    let saved_as = |version: i32| {
        nori_core::db::open(&db.to_string_lossy(), "").unwrap()
            .execute("UPDATE track_analysis SET analysis_version = ?1", [version]).unwrap();
        core.download_unanalysed().unwrap().into_iter().filter(|id| ids.contains(&id.id.as_str())).collect::<Vec<_>>()
    };
    assert!(saved_as(39).is_empty());
    let again = saved_as(38);
    assert_eq!(again.len(), 2);
    assert_eq!(analyses.analyse(again), 2);
    analyses.wait();
    for id in ids {
        assert!(core.analysis_get(ItemKey::own(id)).unwrap().is_some());
        assert_eq!(download_phase(id.into()), Some(nori_core::DownloadPhase::Done));
    }
    assert!(core.transfers().with(|t| t.processing_at(0)).is_none_or(|p| p.analysing == 0), "nothing left waiting");
}

/// Whole songs, requests counted and signalled.
#[derive(Default)]
struct Plain(Mutex<Vec<String>>, parking_lot::Condvar);

impl Plain {
    /// Wait for the loader's requests, keeping the snapshot that satisfied the check.
    #[track_caller]
    fn wait_for(&self, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = std::time::Instant::now() + nori_testdir::STUCK;
        let mut asked = self.0.lock();
        while !done(&asked) {
            assert!(!self.1.wait_until(&mut asked, deadline).timed_out() || done(&asked), "missing request: {asked:?}");
        }
        asked.clone()
    }
}

impl ByteSource for Plain {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.0.lock().push(url.to_string());
        self.1.notify_all();
        let mut c = Cursor::new(bytes_of(url));
        c.set_position(from);
        Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(c) })
    }
}

/// Turning metered mid-queue: a song opened again (a seek in the one playing, the next) and the songs
/// after stream at the metered quality; fetching ahead follows the network's setting (none on metered by
/// default).
fn metered_and_ahead(client: &Arc<Client>, network: &NoApi, store: &Arc<Store>, analyses: &Arc<Analyses>) {
    use nori_player::pipeline::{Patience, Songs};
    let songs: Vec<Song> = (1..=6).map(|i| Song { id: format!("p-{i}"), title: format!("P{i}"), duration: 3, suffix: "mp3".into(), ..Default::default() }).collect();
    client.session().register(songs);
    let ids: Vec<ItemKey> = (1..=6).map(|i| ItemKey::own(format!("p-{i}"))).collect();
    client.session().set(ids, Some(0), false, None);

    let net = Arc::new(Plain::default());
    let library = CoreLibrary { client: client.clone(), bytes: net.clone(), store: Some(store.clone()), analyses: analyses.clone() };
    let load = nori_player::transport::load_control(256);
    let mut sources = nori_engine::Sources::new(library, load, Default::default(), Default::default(), std::thread::current(), Default::default());
    let q = client.streaming_quality(client.metered());
    assert_eq!((q.bit_rate, q.format.as_str()), (0, ""), "the original file on Wi-Fi");
    let _playing = sources.open(&ItemKey::own("p-1"), 0, Patience::Full).unwrap();
    sources.upcoming(&ItemKey::own("p-2"));
    store.wait_ahead();
    assert!(store.peek("p-3\u{1f}test:0").is_some() && store.peek("p-4\u{1f}test:0").is_some(), "the songs after the next, fetched whole ahead");
    assert!(store.peek("p-5\u{1f}test:0").is_none(), "three ahead on Wi-Fi: the next (the engine's own) and these two");
    assert_eq!(net.0.lock().iter().filter(|u| u.ends_with("&id=p-3")).count(), 1, "in one request");

    // A lower metered quality makes the switch visible.
    client.session().settings.edit_by_name("mobile", "192:opus");
    network.metered.store(true, std::sync::atomic::Ordering::Relaxed);
    let q = client.streaming_quality(client.metered());
    assert_eq!((q.bit_rate, q.format.as_str()), (192, "opus"), "the settings' quality for mobile data");
    let asked = net.0.lock().len();
    let _seek = sources.open(&ItemKey::own("p-1"), 1_000, Patience::Full).unwrap();
    let _next = sources.open(&ItemKey::own("p-2"), 0, Patience::Full).unwrap();
    // As a seek after the stream quality changed (engine.rs `a_seek_after_the_stream_moved_reads_the_new_one`).
    let reopened = |urls: &[String]| ["p-1", "p-2"].map(|id| urls.iter().find(|u| u.contains(&format!("&id={id}&"))).cloned());
    let asked_for = net.wait_for(|urls| reopened(&urls[asked..]).iter().all(Option::is_some));
    let urls = reopened(&asked_for[asked..]);
    assert!(urls.iter().all(|u| u.as_ref().is_some_and(|u| u.ends_with("&maxBitRate=192&format=opus"))), "the song playing and the one on its way, opened again, stream at the metered quality: {urls:?}");
    client.session().moved_to(1);
    sources.upcoming(&ItemKey::own("p-3"));
    store.wait_ahead();
    let _after = sources.open(&ItemKey::own("p-5"), 0, Patience::Full).unwrap();
    let asked_for = net.wait_for(|urls| urls[asked..].iter().any(|u| u.contains("&id=p-5")));
    let opened = &asked_for[asked..];
    assert!(opened.iter().any(|u| u.ends_with("&id=p-5&maxBitRate=192&format=opus")), "the next song fetched streams at the metered quality: {opened:?}");
    assert!(store.peek("p-6\u{1f}test:0").is_none() && store.peek("p-6\u{1f}test:192opus").is_none(), "one ahead on mobile data: the engine's own next song, none more");
    network.metered.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// A provider stream starts a server download. Only the next one may be opened early, even when
/// the cache fetches ordinary songs further ahead for a mix.
fn provider_next_fetched_ahead(client: &Arc<Client>, store: &Arc<Store>, analyses: &Arc<Analyses>) {
    use nori_player::pipeline::{Patience, Songs};
    fn requested(urls: &[String]) -> impl Iterator<Item = &str> {
        urls.iter().filter_map(|url| url.split('&').find_map(|part| part.strip_prefix("id=")))
    }

    let ids = ["q-1", "ext-deezer-song-2", "ext-deezer-song-3", "q-4"];
    client.session().register(ids.iter().map(|id| Song { id: (*id).into(), title: (*id).into(), duration: 3, suffix: "mp3".into(), ..Default::default() }).collect());
    client.session().set(ids.iter().map(|id| id.to_string()).map(ItemKey::own).collect(), Some(0), false, None);
    let net = Arc::new(Plain::default());
    let library = CoreLibrary { client: client.clone(), bytes: net.clone(), store: Some(store.clone()), analyses: analyses.clone() };
    let mut sources = nori_engine::Sources::new(library, nori_player::transport::load_control(256), Default::default(), Default::default(), std::thread::current(), Default::default());
    let _playing = sources.open(&ItemKey::own("q-1"), 0, Patience::Full).unwrap();
    for next in [1, 2] {
        sources.upcoming(&ItemKey::own(ids[next]));
        store.wait_ahead();
        let asked = net.wait_for(|urls| requested(urls).any(|id| id == ids[next]));
        assert!(requested(&asked).any(|id| id == ids[3]), "the cache reached the fourth song: {asked:?}");
        let providers: Vec<_> = requested(&asked).filter(|id| id.starts_with("ext-")).collect();
        assert_eq!(providers, &ids[1..=next], "only as each becomes next: {asked:?}");
        client.session().moved_to(next as i32);
    }
}

/// A jam guest's queue: the host's songs, set anew only when its song and the next are not in a row.
#[test]
fn a_guest_queues_the_host_songs_once() {
    let dir = nori_testdir::TempDir::new("guest");
    let (core, _client) = common::own_core(&dir, |p| p.auto_fill = Some(nori_core::settings::AutoFillKind::Songs));
    let song = |id: &str| Song { id: id.into(), title: id.into(), ..Default::default() };
    let lead = |ids: &[&str], index: usize| nori_core::remote::Lead {

        mix_place: None,
        songs: ids.iter().map(|id| song(id)).collect(),
        index,
        ms: 0.0,
        at_us: 0,
        there_us: 0,
        clock_rate: 1.0,
        preparing: false,
        fade_us: 0,
        rate: 1.0,
        playing: true,
        speed: 1.0,
        pitch: 1.0,
        mix: None,
    };
    let s = &core.session;
    assert_eq!(nori_engine::core::queued_for(s, &lead(&["a", "b", "c"], 0)), (0, true));
    // The host moved on and its window with it: the queue here already has b then c.
    assert_eq!(nori_engine::core::queued_for(s, &lead(&["a", "b", "c", "d"], 1)), (1, false));
    // A song put next there: queued anew.
    assert_eq!(nori_engine::core::queued_for(s, &lead(&["b", "x", "c"], 0)), (0, true));
    assert_eq!(s.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()), ["b", "x", "c"]);

    let mut mixing = lead(&["a", "b", "x", "c"], 1);
    mixing.mix_place = Some((0, 29_000.0, 1.0));
    assert_eq!(
        nori_engine::core::queued_for(s, &mixing),
        (1, true),
        "joining the mix needs its outgoing entry too"
    );
    assert_eq!(s.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()), ["a", "b", "x", "c"]);
    // Near its end, autofill on here: the host's queue is the host's to fill.
    s.moved_to(1);
    assert!(!s.song_arrived().fill, "nothing fetched for it here");
}

/// Addresses `addr:<name>` resolve to the URL `https://served/<name>?<n>`, `n` counting the resolves
/// since the last refusal; refusals counted.
#[derive(Default)]
struct Resolver {
    resolved: Mutex<u32>,
    refused: Mutex<Vec<String>>,
}

impl nori_core::providers::ResolveStream for Resolver {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        let name = address.strip_prefix("addr:")?;
        let mut n = self.resolved.lock();
        *n += 1;
        Some(Ok(format!("https://served/{name}?{n}")))
    }

    fn refused(&self, address: &str) -> bool {
        self.refused.lock().push(address.to_string());
        false
    }
}

/// The served bytes: refuses the first URL as an expired one would be, then serves.
#[derive(Default)]
struct Served {
    opened: Mutex<Vec<(String, u64)>>,
}

impl ByteSource for Served {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        let mut opened = self.opened.lock();
        opened.push((url.to_string(), from));
        if opened.len() == 1 {
            return Err(nori_engine::OpenError::Status(403));
        }
        Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(Cursor::new(vec![0; LEN - from as usize])) })
    }
}

/// A provider's stream address opens at the URL it resolves to, from the byte asked; a refused URL is
/// reported, so the next try resolves anew; a URL passes through untouched.
#[test]
fn addresses_open_at_the_resolved_url() {
    let (bytes, resolver) = (Arc::new(Served::default()), Arc::new(Resolver::default()));
    let resolving = nori_engine::core::Resolving::new(bytes.clone(), resolver.clone());
    assert!(matches!(resolving.open("addr:song", 0), Err(nori_engine::OpenError::Status(403))));
    assert_eq!(*resolver.refused.lock(), ["addr:song"]);
    assert!(resolving.open("addr:song", 1000).is_ok());
    assert!(resolving.open("http://nas/rest/stream?id=1", 0).is_ok());
    assert_eq!(*bytes.opened.lock(), [("https://served/song?1".to_string(), 0), ("https://served/song?2".to_string(), 1000), ("http://nas/rest/stream?id=1".to_string(), 0)]);
    assert_eq!(resolver.refused.lock().len(), 1, "a served URL is not refused");
}

/// Hands every loader's fetching to the test, as the web's fetch takes it.
#[derive(Default)]
struct Pushes(Mutex<Vec<nori_engine::Filling>>);

impl ByteSource for Pushes {
    fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
        Err(nori_engine::OpenError::Refused("nothing blocks: the bytes are pushed".into()))
    }

    fn push(&self, fill: nori_engine::Filling) -> Option<nori_engine::Filling> {
        self.0.lock().push(fill);
        None
    }
}

/// Where nothing blocks (the web), a provider's address is pushed still, and each open asks for the URL
/// it resolves to then; a refused one is resolved anew.
#[test]
fn a_pushed_address_resolves_at_each_open() {
    let (pushes, resolver) = (Arc::new(Pushes::default()), Arc::new(Resolver::default()));
    let resolving = Arc::new(nori_engine::core::Resolving::new(pushes.clone(), resolver.clone()));
    let _loader = nori_engine::Loader::start_within(&Arc::default(), resolving, "addr:song".into(), [5_000, 20_000, 0, 0, 1 << 30], Some(10_000), None, None, None, nori_engine::Waits::default(), nori_player::pipeline::Patience::Full, true);
    let mut fill = pushes.0.lock().pop().expect("pushed, not read on a thread");
    assert_eq!(fill.at().unwrap(), "https://served/song?1");
    fill.opened(0, Err(nori_engine::OpenError::Status(403)));
    assert_eq!(*resolver.refused.lock(), ["addr:song"]);
    assert_eq!(fill.at().unwrap(), "https://served/song?2");
}

/// A jam guest's ways to a song, as its resolver gives them: `way:<n>` resolves to the first way not
/// refused; a refusal leaves another while one of the three is left.
#[derive(Default)]
struct Ways(Mutex<u32>);

impl nori_core::providers::ResolveStream for Ways {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        address.strip_prefix("way:")?;
        Some(Ok(format!("https://way/{}", *self.0.lock() + 1)))
    }

    fn refused(&self, _: &str) -> bool {
        let mut refused = self.0.lock();
        *refused += 1;
        *refused < 3
    }

    fn unavailable(&self, address: &str) -> bool {
        self.refused(address)
    }
}

/// The first two ways refuse with the error it makes, the third serves.
struct ThirdServes(fn() -> nori_engine::OpenError);

impl ByteSource for ThirdServes {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        match url {
            "https://way/3" => Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(Cursor::new(vec![0; LEN - from as usize])) }),
            _ => Err((self.0)()),
        }
    }
}

/// Refused ways, by an error status or by an API error in place of audio, are no failure of the song's
/// while another is left: before any of its bytes came, each next way is opened at once.
#[test]
fn refused_ways_give_way_to_the_next_before_the_song_fails() {
    use nori_engine::OpenError;
    let refusals: [fn() -> OpenError; 5] = [
        || OpenError::Status(403), OpenError::stream_response, || OpenError::Status(503),
        || OpenError::Failed("offline".into()), || OpenError::TimedOut,
    ];
    for refusal in refusals {
        let resolving = nori_engine::core::Resolving::new(Arc::new(ThirdServes(refusal)), Arc::new(Ways::default()));
        for way in 1..=2 {
            assert!(matches!(resolving.open("way:song", 0), Err(nori_engine::OpenError::Moved)), "way {way}: another is left");
        }
        assert!(resolving.open("way:song", 0).is_ok(), "the third way");

        let (pushes, ways) = (Arc::new(Pushes::default()), Arc::new(Ways::default()));
        let resolving = Arc::new(nori_engine::core::Resolving::new(pushes.clone(), ways));
        let loader = nori_engine::Loader::start_within(&Arc::default(), resolving, "way:song".into(), [5_000, 20_000, 0, 0, 1 << 30], Some(10_000), None, None, None, nori_engine::Waits::default(), nori_player::pipeline::Patience::Full, true);
        let mut fill = pushes.0.lock().pop().expect("pushed");
        for way in 1..=3 {
            let next = fill.poll_next(&mut std::task::Context::from_waker(std::task::Waker::noop()));
            assert!(matches!(next, std::task::Poll::Ready(nori_engine::Next::Open(0))), "way {way} asked for at once");
            assert_eq!(fill.at().unwrap(), format!("https://way/{way}"));
            fill.opened(0, if way < 3 { Err(refusal()) } else { Ok((0, Some(LEN as u64))) });
        }
        assert!(matches!(fill.poll_next(&mut std::task::Context::from_waker(std::task::Waker::noop())), std::task::Poll::Ready(nori_engine::Next::Read(0))), "the third way read");
        assert!(!loader.moved());
    }
}

/// A way refused after some of the song's bytes came from it is not spliced on at that byte: the
/// loader stops, and the song is to open again from scratch.
#[test]
fn a_way_refused_after_bytes_came_moves_the_song() {
    let (pushes, ways) = (Arc::new(Pushes::default()), Arc::new(Ways::default()));
    let resolving = Arc::new(nori_engine::core::Resolving::new(pushes.clone(), ways));
    let loader = nori_engine::Loader::start_within(&Arc::default(), resolving, "way:song".into(), [5_000, 20_000, 0, 0, 1 << 30], Some(10_000), None, None, None, nori_engine::Waits::default(), nori_player::pipeline::Patience::Full, true);
    let mut fill = pushes.0.lock().pop().expect("pushed");
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(matches!(fill.poll_next(&mut cx), std::task::Poll::Ready(nori_engine::Next::Open(0))));
    fill.opened(0, Ok((0, Some(LEN as u64))));
    fill.took(0, Ok(&[0; 1000]));
    fill.took(1000, Err("reset".into()));
    assert!(matches!(fill.poll_next(&mut cx), std::task::Poll::Ready(nori_engine::Next::Open(1000))), "asked again from where it broke");
    fill.opened(1000, Err(nori_engine::OpenError::Status(403)));
    assert!(loader.moved() && !loader.fetching(), "the song moves");
    assert!(matches!(fill.poll_next(&mut cx), std::task::Poll::Pending), "nothing more fetched");
}

/// Addresses `fails:<n>` resolve to the provider's failure `n`.
struct Failing;

impl nori_core::providers::ResolveStream for Failing {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        use nori_core::transport::NetError;
        let e = match address.strip_prefix("fails:")? {
            "network" => NetError::Transport { kind: nori_core::transport::FailureKind::Connect, detail: None },
            "gone" => NetError::Http { status: 404 },
            "account" => NetError::Http { status: 401 },
            _ => NetError::Api { code: 0, reason: "a preview only".into() },
        };
        Some(Err(e))
    }

    fn refused(&self, _: &str) -> bool {
        false
    }
}

/// Only a provider the network kept from answering fails as the network: a status or a refusal it
/// answered stays one, so the song is not waited for.
#[test]
fn a_providers_answer_is_not_the_networks_failure() {
    let resolving = nori_engine::core::Resolving::new(Arc::new(Served::default()), Arc::new(Failing));
    assert!(matches!(resolving.open("fails:network", 0), Err(nori_engine::OpenError::Failed(_))));
    assert_eq!(resolving.open("fails:gone", 0).err(), Some(nori_engine::OpenError::Status(404)));
    assert_eq!(resolving.open("fails:account", 0).err(), Some(nori_engine::OpenError::SignIn));
    assert_eq!(resolving.open("fails:preview", 0).err(), Some(nori_engine::OpenError::Refused("a preview only".into())));
}

/// A server's addresses are URLs: each opens as it is. A song it refuses for the login says so, one it refuses
/// for anything else stays the song's own failure.
#[test]
fn a_song_refused_for_the_login_says_so() {
    struct Login(&'static str);
    #[async_trait::async_trait]
    impl nori_core::transport::Transport for Login {
        async fn get(&self, url: String, _: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            let body = match self.0 {
                "locked" if url.ends_with("/auth/login") => r#"{"token":"t"}"#,
                _ if !url.contains("getMusicFolders") => panic!("{url}"),
                "takes" => r#"{"subsonic-response":{"status":"ok","musicFolders":{}}}"#,
                "refuses" => r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"no"}}}"#,
                _ => r#"{"subsonic-response":{"status":"failed","type":"navidrome","error":{"code":40,"message":"no"}}}"#,
            };
            Ok(nori_core::transport::TransportResponse { status: 200, body: body.into(), headers: Vec::new() })
        }

        async fn send(&self, request: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            self.get(request.url, request.timeout_ms).await
        }

        fn address_changed(&self) {}

        fn network(&self) -> nori_core::transport::Network {
            nori_core::transport::Network::Unmetered
        }
    }
    struct Json;
    impl ByteSource for Json {
        fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
            Err(nori_engine::OpenError::stream_response())
        }
    }
    for (login, meant) in [("takes", nori_engine::OpenError::stream_response()), ("refuses", nori_engine::OpenError::SignIn), ("locked", nori_engine::OpenError::Locked)] {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.configure(ServerConfig { url: "http://music.test".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let client = Client::new(core, Arc::new(Login(login)), Default::default());
        client.set_profile(NetProfile { url: "http://music.test".into(), ..Default::default() });
        let bytes = nori_engine::core::resolving(&client, Arc::new(Json));
        assert_eq!(bytes.open("http://music.test/rest/stream?id=1", 0).err(), Some(meant));
        assert_eq!(client.core().rules().signed_out.is_empty(), login != "refuses");
        let served = nori_engine::core::resolving(&client, Arc::new(Served { opened: Mutex::new(vec![(String::new(), 0)]) }));
        assert!(served.open("http://music.test/rest/stream?id=1", 0).is_ok());
    }
}

/// Addresses `parts:<name>` resolve to `https://served/<name>` and are asked for 1000 bytes at a time
/// of 2500; refusals kept.
#[derive(Default)]
struct InParts {
    refused: Mutex<Vec<String>>,
}

impl nori_core::providers::ResolveStream for InParts {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        address.strip_prefix("parts:").map(|name| Ok(format!("https://served/{name}")))
    }

    fn resolve_at(&self, address: &str, from: u64) -> Option<nori_core::client::NetResult<nori_core::providers::ResolvedRange>> {
        let mut parts = self.parts(address)?;
        let mut wait = std::time::Duration::ZERO;
        if address == "parts:opening" {
            parts.most = if from < 250 { 250 - from } else { 2500 };
        } else if address == "parts:closed" {
            wait = std::time::Duration::from_secs(7);
        }
        Some(self.resolve(address)?.map(|url| nori_core::providers::ResolvedRange { url, parts: Some(parts), wait }))
    }

    fn refused(&self, address: &str) -> bool {
        self.refused.lock().push(address.to_string());
        false
    }

    fn parts(&self, address: &str) -> Option<nori_core::providers::StreamParts> {
        address.starts_with("parts:").then_some(nori_core::providers::StreamParts { len: 2500, most: 1000 })
    }
}

/// A 2500-byte stream, byte `i` being `i % 251`; each request kept as (from, end asked, if any). A part
/// asked from `refuse` is refused as an expired URL is.
#[derive(Default)]
struct Ranged {
    ends: bool,
    refuse: Option<u64>,
    repeat_first: bool,
    asked: Mutex<Vec<(u64, Option<u64>)>>,
}

impl Ranged {
    fn body(from: u64, end: u64) -> Body {
        Body { start: from, len: Some(2500), reader: Box::new(Cursor::new((from..end).map(|i| (i % 251) as u8).collect::<Vec<_>>())) }
    }
}

impl ByteSource for Ranged {
    fn open(&self, _: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push((from, None));
        Ok(Ranged::body(from, 2500))
    }

    fn open_part(&self, url: &str, key: Option<&str>, from: u64, end: u64, cancel: &nori_engine::Cancel) -> Result<Body, nori_engine::OpenError> {
        if self.refuse == Some(from) {
            return Err(nori_engine::OpenError::Status(403));
        }
        if !self.ends {
            return self.open_cancellable(url, key, from, cancel);
        }
        self.asked.lock().push((from, Some(end)));
        if self.repeat_first { return Ok(Ranged::body(0, 1000)); }
        Ok(Ranged::body(from, end))
    }
}

/// A stream asked for in parts reads as one body from where it was opened: each part a request from
/// where the last ended, with its end where the source takes one, and cut there where it does not.
#[test]
fn a_stream_in_parts_reads_as_one_body() {
    for ends in [true, false] {
        let bytes = Arc::new(Ranged { ends, ..Default::default() });
        let resolving = nori_engine::core::Resolving::new(bytes.clone(), Arc::new(InParts::default()));
        let mut body = resolving.open("parts:song", 700).unwrap();
        assert_eq!((body.start, body.len), (700, Some(2500)));
        let mut got = Vec::new();
        body.reader.read_to_end(&mut got).unwrap();
        assert_eq!(got, (700..2500u64).map(|i| (i % 251) as u8).collect::<Vec<_>>(), "ends: {ends}");
        let want: Vec<(u64, Option<u64>)> = [(700, 1700), (1700, 2500)].iter().map(|&(f, e)| (f, ends.then_some(e))).collect();
        assert_eq!(*bytes.asked.lock(), want);
    }
}

/// A playback-only resolver wraps the group resolver. The CDN URL has already
/// been resolved when it reaches the inner layer.
#[test]
fn playback_only_preserves_the_end_of_each_range() {
    use nori_engine::core::Resolving;
    let bytes = Arc::new(Ranged { ends: true, ..Default::default() });
    let group = Arc::new(Resolving::new(bytes.clone(), Arc::new(InParts::default())));
    let lookup = Resolving::new(group, Arc::new(InParts::default()));
    let mut body = lookup.open("parts:song", 0).unwrap();
    let mut got = Vec::new();
    body.reader.read_to_end(&mut got).unwrap();
    assert_eq!(got, (0..2500u64).map(|i| (i % 251) as u8).collect::<Vec<_>>());
    assert_eq!(*bytes.asked.lock(), [(0, Some(1000)), (1000, Some(2000)), (2000, Some(2500))]);
}

#[test]
fn the_rest_of_a_song_uses_the_new_urls_range_limit() {
    let bytes = Arc::new(Ranged { ends: true, ..Default::default() });
    let resolving = nori_engine::core::Resolving::new(bytes.clone(), Arc::new(InParts::default()));
    let mut body = resolving.open("parts:opening", 0).unwrap();
    let mut got = Vec::new();
    body.reader.read_to_end(&mut got).unwrap();
    assert_eq!(got, (0..2500u64).map(|i| (i % 251) as u8).collect::<Vec<_>>());
    resolving.open("parts:opening", 200).unwrap();
    resolving.open("parts:opening", 1200).unwrap();
    assert_eq!(*bytes.asked.lock(), [(0, Some(250)), (250, Some(2500)), (200, Some(250)), (1200, Some(2500))]);
}

#[test]
fn canceling_a_delayed_range_never_opens_the_url() {
    let bytes = Arc::new(Ranged { ends: true, ..Default::default() });
    let resolving = nori_engine::core::Resolving::new(bytes.clone(), Arc::new(InParts::default()));
    let cancel = nori_engine::Cancel::new();
    cancel.close();
    assert!(resolving.open_cancellable("parts:closed", None, 1200, &cancel).is_err());
    assert!(bytes.asked.lock().is_empty());
}

#[test]
fn repeated_first_part_retires_the_mirror() {
    let bytes = Arc::new(Ranged { ends: true, repeat_first: true, ..Default::default() });
    let resolver = Arc::new(InParts::default());
    let resolving = nori_engine::core::Resolving::new(bytes, resolver.clone());
    let mut body = resolving.open("parts:song", 0).unwrap();
    let mut got = Vec::new();
    assert!(body.reader.read_to_end(&mut got).is_err());
    assert_eq!(got.len(), 1000);
    assert_eq!(*resolver.refused.lock(), ["parts:song"]);
    let mut resumed = resolving.open("parts:song", 1000).unwrap();
    let err = resumed.reader.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert_eq!(resolver.refused.lock().len(), 2);
}

/// A part refused on the way is an error of the body, and the address is reported refused, so the
/// loader's next open resolves it anew.
#[test]
fn a_part_refused_on_the_way_is_reported() {
    let bytes = Arc::new(Ranged { ends: true, refuse: Some(1700), ..Default::default() });
    let resolver = Arc::new(InParts::default());
    let resolving = nori_engine::core::Resolving::new(bytes, resolver.clone());
    let mut body = resolving.open("parts:song", 700).unwrap();
    assert!(body.reader.read_to_end(&mut Vec::new()).is_err());
    assert_eq!(*resolver.refused.lock(), ["parts:song"]);
}

/// Addresses `hls:<name>` resolve to `https://cdn/<name>/list.m3u8?<n>`, `n` counting the resolves, and
/// `unnamed:<name>` to `https://cdn/<name>/list?<n>`, a playlist whose path doesn't say so; refusals kept.
#[derive(Default)]
struct Hls {
    resolved: Mutex<u32>,
    refused: Mutex<Vec<String>>,
    file_after_refusal: bool,
}

impl nori_core::providers::ResolveStream for Hls {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        let (name, ext) = match address.split_once(':')? {
            ("hls", name) => (name, ".m3u8"),
            ("unnamed", name) => (name, ""),
            _ => return None,
        };
        if self.file_after_refusal && !self.refused.lock().is_empty() {
            return Some(Ok(format!("https://cdn/{name}/song.mp3")));
        }
        let mut n = self.resolved.lock();
        *n += 1;
        Some(Ok(format!("https://cdn/{name}/list{ext}?{n}")))
    }

    fn refused(&self, address: &str) -> bool {
        self.refused.lock().push(address.to_string());
        false
    }
}

/// A song as an HLS playlist of three segments, each led by an ID3 tag; any other URL a plain file.
/// Every request kept as (URL, from, through the cache), and a segment URL in `refuse` refused once; the
/// cached copies dropped kept.
#[derive(Default)]
struct Cdn {
    asked: Mutex<Vec<(String, u64, bool)>>,
    refuse: Mutex<Option<String>>,
    forgot: Mutex<Vec<String>>,
    /// The playlist's connection drops after its first bytes, once.
    cut: Mutex<bool>,
}

/// A connection reset.
struct Reset;

impl Read for Reset {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::ConnectionReset.into())
    }
}

/// The song's bytes: 300 + 200 + 100, byte `i` being `i % 251`.
const SEGMENTS: [(u64, u64); 3] = [(0, 300), (300, 500), (500, 600)];

fn song_bytes(from: u64, to: u64) -> Vec<u8> {
    (from..to).map(|i| (i % 251) as u8).collect()
}

impl Cdn {
    fn serve(&self, url: &str, from: u64, cached: bool) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push((url.to_string(), from, cached));
        if self.refuse.lock().as_deref() == Some(url) {
            self.refuse.lock().take();
            return Err(nori_engine::OpenError::Status(403));
        }
        let path = url.split('?').next().unwrap_or(url);
        let bytes = if path.ends_with("/list.m3u8") || path.ends_with("/list") {
            let n = url.rsplit('?').next().unwrap_or("");
            let mut text = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n".to_string();
            for k in 0..SEGMENTS.len() {
                text += &format!("#EXTINF:10.0,\nseg{k}.mp3?sig={n}&amp;k=1\n");
            }
            let text = (text + "#EXT-X-ENDLIST\n").into_bytes();
            if std::mem::take(&mut *self.cut.lock()) {
                return Ok(Body { start: 0, len: None, reader: Box::new(Cursor::new(text[..10].to_vec()).chain(Reset)) });
            }
            text
        } else if let Some(k) = path.strip_suffix(".mp3").and_then(|p| p.rsplit("seg").next()).and_then(|k| k.parse::<usize>().ok()) {
            // An ID3v2 tag of 6 bytes (syncsafe size), as an HLS segment's timestamp is carried.
            let mut b = b"ID3\x04\x00\x00\x00\x00\x00\x06PRIV!!".to_vec();
            b.extend(song_bytes(SEGMENTS[k].0, SEGMENTS[k].1));
            b
        } else {
            return Ok(Body { start: from, len: Some(1000), reader: Box::new(Cursor::new(song_bytes(from, 1000))) });
        };
        let len = Some(bytes.len() as u64);
        if from >= bytes.len() as u64 {
            return Err(nori_engine::OpenError::PastEnd { len });
        }
        let mut reader = Cursor::new(bytes);
        reader.set_position(from);
        Ok(Body { start: from, len, reader: Box::new(reader) })
    }
}

impl ByteSource for Cdn {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.serve(url, from, true)
    }

    fn open_plain(&self, url: &str, from: u64, _: &nori_engine::Cancel) -> Result<Body, nori_engine::OpenError> {
        self.serve(url, from, false)
    }

    fn forget(&self, url: &str) -> bool {
        self.forgot.lock().push(url.to_string());
        true
    }
}

fn read_all(body: Body) -> Vec<u8> {
    let mut got = Vec::new();
    let mut reader = body.reader;
    reader.read_to_end(&mut got).unwrap();
    got
}

/// An address served as an HLS playlist reads as its segments' stream, their ID3 tags left out, from any
/// byte: before the segments' sizes are known and after, the same bytes. Named by its path, the playlist
/// is asked for once, like the segments outside the cache.
#[test]
fn an_hls_playlist_reads_as_its_segments() {
    let cdn = Arc::new(Cdn::default());
    let resolving = nori_engine::core::Resolving::new(cdn.clone(), Arc::new(Hls::default()));
    let body = resolving.open("hls:song", 350).unwrap();
    assert_eq!((body.start, body.len), (350, None), "the length unknown until every segment is read");
    assert_eq!(read_all(body), song_bytes(350, 600));
    let body = resolving.open("hls:song", 0).unwrap();
    assert_eq!(body.len, Some(600));
    assert_eq!(read_all(body), song_bytes(0, 600));
    for from in [0, 299, 300, 450, 599, 600] {
        assert_eq!(read_all(resolving.open("hls:song", from).unwrap()), song_bytes(from, 600), "from {from}");
    }
    let asked = cdn.asked.lock();
    assert_eq!(asked.iter().filter(|(u, _, _)| u.contains(".m3u8")).collect::<Vec<_>>(), [&("https://cdn/song/list.m3u8?1".to_string(), 0, false)]);
    assert!(cdn.forgot.lock().is_empty(), "nothing of it was cached");
    assert!(asked.iter().filter(|(u, _, _)| u.contains(".mp3")).all(|(u, from, cached)| !cached && *from == 0 && u.ends_with("sig=1&k=1")), "{asked:?}");
}

/// A playlist whose path doesn't say so is known by its first bytes, asked for through the cache, whose
/// copy of it is then dropped; a file comes as it is, from any byte.
#[test]
fn a_playlist_is_known_by_its_first_bytes() {
    let cdn = Arc::new(Cdn::default());
    let resolving = nori_engine::core::Resolving::new(cdn.clone(), Arc::new(Hls::default()));
    assert_eq!(read_all(resolving.open("unnamed:song", 0).unwrap()), song_bytes(0, 600));
    assert_eq!(cdn.asked.lock()[0], ("https://cdn/song/list?1".to_string(), 0, true));
    assert_eq!(*cdn.forgot.lock(), ["unnamed:song"]);
    let resolving = nori_engine::core::Resolving::new(cdn.clone(), Arc::new(Resolver::default()));
    for from in [0, 400] {
        let body = resolving.open("addr:song", from).unwrap();
        assert_eq!((body.start, body.len), (from, Some(1000)));
        assert_eq!(read_all(body), song_bytes(from, 1000));
    }
}

/// A playlist whose connection drops after its first bytes is the network's failure: asked again, the
/// song plays.
#[test]
fn a_playlist_cut_off_is_asked_again() {
    use nori_engine::testing::Still;
    let cdn = Arc::new(Cdn::default());
    *cdn.cut.lock() = true;
    let resolving = Arc::new(nori_engine::core::Resolving::new(cdn.clone(), Arc::new(Hls::default())));
    let mut waits = nori_engine::Clock::waits(&Still);
    waits.retry_ms = 1;
    let fetching = Arc::new(nori_engine::Fetching::timed(Still));
    let loader = nori_engine::Loader::start_within(&fetching, resolving, "hls:song".into(), [1_000, 4_000, 0, 0, 1 << 30], None, None, None, None, waits, nori_player::pipeline::Patience::Full, false);
    let mut reader = loader.reader();
    let (read_to, read) = std::sync::mpsc::channel();
    // `Still` reads have no deadline: a retry that never comes would hang the read, not fail it.
    std::thread::spawn(move || {
        let mut got = Vec::new();
        let _ = read_to.send(reader.read_to_end(&mut got).map(|_| got).map_err(|e| e.to_string()));
    });
    assert_eq!(read.recv_timeout(nori_testdir::STUCK).expect("the read ends"), Ok(song_bytes(0, 600)));
}

/// The second segment's URL expired after the first 300 bytes of music.
fn after_refused_segment(address: &str, resolver: Hls) -> (nori_engine::core::Resolving, Arc<Cdn>) {
    let cdn = Arc::new(Cdn::default());
    let resolver = Arc::new(resolver);
    let resolving = nori_engine::core::Resolving::new(cdn.clone(), resolver.clone());
    *cdn.refuse.lock() = Some("https://cdn/song/seg1.mp3?sig=1&k=1".into());
    let mut body = resolving.open(address, 0).unwrap();
    let mut got = Vec::new();
    assert!(body.reader.read_to_end(&mut got).is_err());
    assert_eq!(got, song_bytes(0, 300), "up to the refused segment");
    assert_eq!(*resolver.refused.lock(), [address]);
    (resolving, cdn)
}

/// The next open reads the playlist from the start even when only its contents identified it as HLS.
#[test]
fn a_refused_segment_asks_for_the_playlist_anew() {
    for (address, fresh) in [("hls:song", "https://cdn/song/list.m3u8?2"), ("unnamed:song", "https://cdn/song/list?2")] {
        let (resolving, cdn) = after_refused_segment(address, Hls::default());
        let resumed = resolving.open(address, 300).unwrap();
        assert!(cdn.asked.lock().contains(&(fresh.to_string(), 0, false)), "a fresh playlist outside the song cache");
        assert_eq!(read_all(resumed), song_bytes(300, 600));
    }
}

#[test]
fn a_file_replacing_a_refused_playlist_starts_a_new_stream() {
    let (resolving, _) = after_refused_segment("unnamed:song", Hls { file_after_refusal: true, ..Default::default() });
    assert!(matches!(resolving.open("unnamed:song", 300), Err(nori_engine::OpenError::Moved)));
    let file = resolving.open("unnamed:song", 400).unwrap();
    assert_eq!(file.start, 400, "later opens can ask the file for a range again");
    assert_eq!(read_all(file), song_bytes(400, 1000));
}

/// A local profile's song plays from its file on the virtual clock: the card hears the file's tone, and
/// nothing is asked of the network.
#[test]
fn a_local_song_plays_from_its_file() {
    use nori_engine::testing::{Stepper, Virtual};
    let dir = nori_testdir::TempDir::new("engine-local");
    let music = dir.join("music");
    std::fs::create_dir_all(&music).unwrap();
    std::fs::write(music.join("tone.flac"), nori_local::testing::flac(440.0, &["TITLE=Tone"], None)).unwrap();
    let (core, client) = common::own_core(&dir, |_| {});
    let kinds = nori_core::providers::Kinds::builtin();
    kinds.set_files(Arc::new(nori_core::local::Disk::folders()));
    core.use_kinds(kinds);
    let profile = nori_core::settings::SavedServer { id: "test".into(), kind: nori_core::settings::ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
    core.configure_profile(profile).unwrap();
    nori_core::transport::block_on(client.sync_library()).unwrap();
    let song = core.songs_page("title".into(), false, false, 0, 0, 0).unwrap().songs.remove(0);
    let session = client.session().clone();
    session.register(vec![song.clone()]);
    session.set(vec![nori_core::Keyed::key(&song)], Some(0), false, None);
    let net = Arc::new(Plain::default());
    let analyses = Analyses::new({
        let client = client.clone();
        move || Some(client.clone())
    });
    let library = CoreLibrary { client: client.clone(), bytes: net.clone(), store: None, analyses: analyses.clone() };
    let card = common::card::Card::new();
    let clock = Virtual::default();
    let engine = nori_engine::Engine::start_on(library, nori_engine::core::CoreApp::new(session.clone(), analyses), nori_engine::core::CoreQueue(session), Box::new(card.clone()), None, Default::default(), clock.clone(), |_| {});
    let time = Stepper::new(clock, card.pull.clone());
    engine.play_at(0, 0);
    assert!(time.until(std::time::Duration::from_secs(20), || engine.status().state == nori_engine::State::Ended), "{:?}", engine.status());
    engine.stop();
    let f = card.format().expect("opened");
    let heard = card.heard.lock();
    let left: Vec<f32> = heard.chunks_exact(f.channels).map(|c| c[0]).collect();
    let secs = left.len() as f64 / f.rate as f64;
    let hz = left.windows(2).filter(|p| (p[0] < 0.0) != (p[1] < 0.0)).count() as f64 / 2.0 / secs;
    assert!((0.9..1.2).contains(&secs) && (hz - 440.0).abs() < 10.0, "{secs} s at {hz} Hz");
    assert!(net.0.lock().is_empty(), "nothing asked of the network: {:?}", net.0.lock());
}

/// A local profile's songs are whole on the device from the start, though neither a download nor the
/// stream cache holds them: they are measured ahead from their files.
#[test]
fn local_songs_are_measured_ahead_from_their_files() {
    use nori_player::pipeline::App;
    let dir = nori_testdir::TempDir::new("local-measure");
    let music = dir.join("music");
    std::fs::create_dir_all(&music).unwrap();
    for name in ["one.wav", "two.wav"] {
        std::fs::write(music.join(name), beat_wav()).unwrap();
    }
    let (core, client) = common::own_core(&dir, |_| {});
    let kinds = nori_core::providers::Kinds::builtin();
    kinds.set_files(Arc::new(nori_core::local::Disk::folders()));
    core.use_kinds(kinds);
    let profile = nori_core::settings::SavedServer { id: "test".into(), kind: nori_core::settings::ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
    core.configure_profile(profile).unwrap();
    nori_core::transport::block_on(client.sync_library()).unwrap();
    let songs = core.songs_page("title".into(), false, false, 0, 0, 0).unwrap().songs;
    assert_eq!(songs.len(), 2);
    let ids: Vec<ItemKey> = songs.iter().map(nori_core::Keyed::key).collect();
    let one = nori_core::Keyed::key(songs.iter().find(|s| s.title == "one").unwrap());
    core.session.register(songs);
    core.session.lyrics_viewed(true);
    let analyses = Analyses::of(client.clone());
    let measurer = Measurer::new(analyses.clone(), Store::open(dir.join("cache"), 64 << 20).unwrap());
    let mut app = nori_engine::core::CoreApp::new(core.session.clone(), analyses).measuring(measurer.clone());
    measurer.ask(ids.clone());
    measurer.wait();
    for id in &ids {
        assert!(core.analysis_get(id.clone()).unwrap().is_some(), "{id} is measured from its file");
    }
    measurer.arrived();
    measurer.wait();
    assert_eq!(measurer.decoded(), 2, "each once");

    // Requeue the current file after shortening it in place. Its id and queue entry both survive.
    let queue_one = || {
        core.session.set(vec![one.clone()], Some(0), false, None);
        core.session.playlist(|p| p.seqs()[0])
    };
    let seq = queue_one();
    assert!(core.session.window());
    measurer.ask(core.session.measure());
    measurer.wait();
    assert_eq!(measurer.decoded(), 2);
    std::fs::write(music.join("one.wav"), common::wav(44_100, &common::sine(44_100, 440.0, 32.0, 8_000.0))).unwrap();
    nori_core::transport::block_on(client.sync_library()).unwrap();
    let songs = core.songs_page("title".into(), false, false, 0, 0, 0).unwrap().songs;
    assert!(songs.iter().any(|s| nori_core::Keyed::key(s) == one && s.duration == 32));
    core.session.register(songs);
    assert_eq!(queue_one(), seq);
    app.window(&nori_player::sim::Tracks::default(), std::slice::from_ref(&one), &[seq], false);
    measurer.wait();
    assert_eq!(measurer.decoded(), 3, "the smaller file is measured again");
    let found = core.session.planner.analysis(&one).unwrap();
    assert!((found.duration_ms - 32_000).abs() < 100, "{} ms", found.duration_ms);
    assert!(!core.session.window());
    measurer.ask(core.session.measure());
    assert!(!measurer.busy());

    // Metadata for the other song arrives first. Trying the old file must not suppress the new one.
    let two = ids.iter().find(|id| **id != one).unwrap();
    let mut shorter = core.session.song(two).unwrap();
    shorter.duration = 32;
    core.session.register(vec![shorter]);
    measurer.ask(vec![two.clone()]);
    measurer.wait();
    assert_eq!(measurer.decoded(), 4);
    std::fs::copy(music.join("one.wav"), music.join("two.wav")).unwrap();
    measurer.arrived();
    measurer.wait();
    assert_eq!(measurer.decoded(), 5, "the newer whole file can be smaller");
    assert!(core.analysis_get(two.clone()).unwrap().unwrap().duration_ms.abs_diff(32_000) < 100);
    measurer.arrived();
    measurer.wait();
    assert_eq!(measurer.decoded(), 5, "no repeat decode for unchanged bytes");
}

/// A downloaded song transcoded by the server records the saved file's actual format, bitrate,
/// sample rate, bit depth and size; an older unprobed download is probed on demand, and the engine
/// reports the actual playing file quality too.
#[test]
fn transcoded_download_probes_actual_quality_and_playing_reports_it() {
    use nori_engine::testing::{Stepper, Virtual};
    const MP3: &[u8] = include_bytes!("../../player/testdata/tone440.mp3");

    struct FixedBytes(&'static [u8], bool);
    impl ByteSource for FixedBytes {
        fn open(&self, _url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
            let len = self.1.then_some(self.0.len() as u64);
            let slice = &self.0[(from as usize).min(self.0.len())..];
            Ok(Body { start: from, len, reader: Box::new(std::io::Cursor::new(slice.to_vec())) })
        }
    }

    let dir = nori_testdir::TempDir::new("download-quality");
    let (core, client) = common::own_core(&dir, |_| {});
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let analyses = Analyses::new({
        let client = client.clone();
        move || Some(client.clone())
    });

    let flac_song = |id: &str| Song {
        id: id.into(),
        title: id.into(),
        album_id: Some("al-1".into()),
        duration: 1,
        suffix: "flac".into(),
        content_type: "audio/flac".into(),
        bit_rate: 2900,
        size: 30_000_000,
        sampling_rate: 96_000,
        bit_depth: 24,
        channel_count: 2,
        ..Default::default()
    };

    // 1. Fresh download transcoded by the server to MP3: probed as it settles.
    download_quality(&core, 128, "mp3");
    let d = Downloader::new(client.clone(), Arc::new(FixedBytes(MP3, true)), store.clone(), analyses.clone());
    let original = flac_song("dl-1");
    core.download_queue(vec![original.clone()]).unwrap();
    d.start(1);
    d.wait();

    assert!(!core.download_needs_probe(ItemKey::own("dl-1")), "finished download is already probed");
    let saved = core.downloads(true).unwrap().into_iter().find(|s| s.id == "dl-1").unwrap();
    assert_eq!(saved.suffix, "mp3");
    assert_eq!(saved.content_type, "audio/mpeg");
    assert_eq!(saved.bit_depth, 0, "lossy transcode drops lossless bit depth");
    assert_eq!(saved.size, MP3.len() as u64);
    assert!(saved.sampling_rate > 0 && saved.bit_rate > 0, "probed rate and bitrate: {saved:?}");
    let shown = analyses.song_shown(original.clone(), None);
    assert_eq!(shown.file_quality(), saved.file_quality(), "menu/details overlay actual downloaded quality onto server record");
    let album = core.downloaded_album("al-1".into(), None).unwrap().unwrap();
    assert_eq!(album.songs[0].file_quality(), saved.file_quality());

    // 2. Legacy download settled before probing existed (probed=0): probed on demand when shown.
    let legacy = flac_song("dl-old");
    core.download_queue(vec![legacy.clone()]).unwrap();
    std::fs::write(store.download_path(&core.download_name(&ItemKey::own("dl-old"))), MP3).unwrap();
    core.download_settle(vec![ItemKey::own("dl-old")], vec![true]).unwrap();
    assert!(core.download_needs_probe(ItemKey::own("dl-old")));
    let _ = analyses.song_now(legacy.clone(), Some(legacy.file_quality()));
    assert!(core.download_needs_probe(ItemKey::own("dl-old")), "a playing stream does not probe the saved file");
    let legacy_shown = analyses.song_shown(legacy.clone(), None);
    assert_eq!(legacy_shown.suffix, "mp3");
    assert_eq!(legacy_shown.size, MP3.len() as u64);
    assert_eq!(legacy_shown.bit_depth, 0);
    assert!(!core.download_needs_probe(ItemKey::own("dl-old")), "persisted after on-demand probe");

    // 3. Playing a song reports the actual opened file's FileQuality on Engine::file_quality_of.
    let session = client.session().clone();
    let streamed = flac_song("st-1");
    session.register(vec![original.clone(), streamed.clone()]);
    session.set(vec![ItemKey::own("dl-1"), ItemKey::own("st-1")], Some(0), false, None);
    let mut prefs = core.session.settings.current().unwrap();
    prefs.wifi = nori_core::settings::SavedQuality { bit_rate: 128, format: "mp3".into() };
    core.session.settings.put(prefs);

    let library = CoreLibrary { client: client.clone(), bytes: Arc::new(FixedBytes(MP3, false)), store: Some(store), analyses: analyses.clone() };
    let card = common::card::Card::new();
    let clock = Virtual::default();
    let engine = nori_engine::Engine::start_on(
        library,
        nori_engine::core::CoreApp::new(session.clone(), analyses.clone()),
        nori_engine::core::CoreQueue(session),
        Box::new(card.clone()),
        None,
        Default::default(),
        clock.clone(),
        |_| {},
    );
    let time = Stepper::new(clock, card.pull.clone());
    engine.play_at(0, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("dl-1")).is_some()), "{:?}", engine.status());
    let dl_fq = engine.file_quality_of(&ItemKey::own("dl-1")).unwrap();
    assert_eq!((dl_fq.suffix.as_str(), dl_fq.size, dl_fq.bit_depth), ("mp3", MP3.len() as u64, 0));

    // Transcoded stream reports the actual MP3 bytes once loaded (not the server's FLAC metadata).
    engine.play_at(1, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("st-1")).is_some()), "{:?}", engine.status());
    let st_fq = engine.file_quality_of(&ItemKey::own("st-1")).unwrap();
    assert_eq!((st_fq.suffix.as_str(), st_fq.size, st_fq.bit_depth), ("mp3", MP3.len() as u64, 0));
    assert_eq!(st_fq.bit_rate, saved.bit_rate);
    engine.stop();
}

/// A song downloaded at lower quality streams the higher-quality server copy when online, plays
/// its local download when mobile quality matches (or when offline), falls back immediately to the
/// local download when the server is unreachable, and switches on the next track when the network
/// changes mid-song.
#[test]
fn higher_quality_stream_overrides_download_and_falls_back_offline() {
    use nori_engine::testing::{Stepper, Virtual};
    use std::sync::atomic::{AtomicBool, Ordering};

    const OPUS: &[u8] = include_bytes!("../../player/testdata/tone440.opus");
    const MP3: &[u8] = include_bytes!("../../player/testdata/tone440.mp3");

    // 15-second lossless 16-bit WAV (> 10s READ_AHEAD_US, at 8 kHz so it's small and fast) so
    // Wi-Fi Original is visibly lossless ("wav", 16-bit) while downloads are 128k Opus ("opus",
    // 0-bit) and 192k transcodes serve MP3 ("mp3").
    let pcm: Vec<i16> = (0..8_000 * 15)
        .flat_map(|i| {
            let s = ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / 8_000.0).sin() * 12_000.0) as i16;
            [s, s]
        })
        .collect();
    let wav: Arc<Vec<u8>> = Arc::new(common::wav(8_000, &pcm));

    struct ServerBytes {
        wav: Arc<Vec<u8>>,
        down: AtomicBool,
        portal: AtomicBool,
        requests: Mutex<Vec<String>>,
    }
    impl ByteSource for ServerBytes {
        fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
            self.requests.lock().push(url.to_string());
            if self.down.load(Ordering::Acquire) {
                return Err(nori_engine::OpenError::Failed("server unreachable".into()));
            }
            let bytes: &[u8] = if self.portal.load(Ordering::Acquire) {
                b"<html>Sign in to Wi-Fi</html>"
            } else if url.contains("maxBitRate=128") {
                OPUS
            } else if url.contains("maxBitRate=192") {
                MP3
            } else {
                &self.wav
            };
            let slice = &bytes[(from as usize).min(bytes.len())..];
            Ok(Body { start: from, len: Some(bytes.len() as u64), reader: Box::new(std::io::Cursor::new(slice.to_vec())) })
        }
    }

    let dir = nori_testdir::TempDir::new("prefer-server-engine");
    let settings = Arc::new(nori_core::settings_store::Settings::default());
    settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
    settings.edit_by_name("wifi", "0:");
    settings.edit_by_name("mobile", "128:opus");
    settings.edit_by_name("download", "128:opus");
    let session = Arc::new(nori_core::queue::Session::new(settings.clone()));
    let core = Core::new(dir.join("nori.db").to_string_lossy().into_owned(), "test".into(), session.clone()).unwrap();
    core.configure(ServerConfig { url: "http://music.test".into(), user: "u".into(), password: "p".into(), api_key: None, legacy_auth: false }).unwrap();
    let net = Arc::new(NoApi::default());
    let client = Client::new(core.clone(), net.clone(), Default::default());
    client.set_profile(NetProfile { url: "http://music.test".into(), ..Default::default() });
    let store = Store::open(dir.join("music"), 64 << 20).unwrap();
    let bytes = Arc::new(ServerBytes { wav: wav.clone(), down: AtomicBool::new(false), portal: AtomicBool::new(false), requests: Mutex::new(Vec::new()) });
    let analyses = Analyses::new({
        let client = client.clone();
        move || Some(client.clone())
    });

    // Download 4 songs at 128:opus while server holds lossless WAV originals.
    let songs: Vec<Song> = ["s1", "s2", "s3", "s4"]
        .into_iter()
        .map(|id| Song {
            id: id.into(),
            title: id.into(),
            duration: 15,
            suffix: "wav".into(),
            content_type: "audio/wav".into(),
            bit_rate: 256,
            size: wav.len() as u64,
            sampling_rate: 8_000,
            bit_depth: 16,
            channel_count: 2,
            ..Default::default()
        })
        .collect();
    core.download_queue(songs.clone()).unwrap();
    let d = Downloader::new(client.clone(), bytes.clone(), store.clone(), analyses.clone());
    d.start(2);
    d.wait();
    bytes.requests.lock().clear();

    // Register from downloads table (probed suffix is "opus") to prove original streaming sniffs WAV cleanly.
    session.register(core.downloads(true).unwrap());
    session.set(songs.iter().map(nori_core::Keyed::key).collect(), Some(0), false, None);

    let errors = Arc::new(Mutex::new(Vec::new()));
    let errs = errors.clone();
    let library = CoreLibrary { client: client.clone(), bytes: bytes.clone(), store: Some(store.clone()), analyses: analyses.clone() };
    let card = common::card::Card::new();
    let clock = Virtual::default();
    let engine = nori_engine::Engine::start_on(
        library,
        nori_engine::core::CoreApp::new(session.clone(), analyses.clone()),
        nori_engine::core::CoreQueue(session.clone()),
        Box::new(card.clone()),
        None,
        Default::default(),
        clock.clone(),
        move |e| {
            if let nori_engine::Event::Error { id, kind, message } = e {
                errs.lock().push((id, kind, message));
            }
        },
    );
    let time = Stepper::new(clock, card.pull.clone());

    // 1. Online Wi-Fi (Original > 128k Opus download): streams lossless WAV from server.
    engine.play_at(0, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s1")).is_some()), "{:?}", engine.status());
    let fq1 = engine.file_quality_of(&ItemKey::own("s1")).unwrap();
    assert_eq!((fq1.suffix.as_str(), fq1.bit_depth), ("wav", 16), "Wi-Fi streams server lossless WAV over 128k download");

    // 2. Switch to Mobile (mobile == 128:opus == download) mid-song: s1 finishes WAV cleanly,
    //    then s2 plays from its local Opus download without switching mid-song.
    net.metered.store(true, Ordering::Relaxed);
    assert!(time.until(std::time::Duration::from_secs(20), || engine.status().id == Some(ItemKey::own("s2"))), "{:?}", engine.status());
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s2")).is_some()), "{:?}", engine.status());
    let fq2 = engine.file_quality_of(&ItemKey::own("s2")).unwrap();
    assert_eq!((fq2.suffix.as_str(), fq2.bit_depth), ("opus", 0), "next track plays local Opus download on mobile");

    // 3. Intended edge case: Mobile quality set higher than download (192:opus > 128:opus) streams 192k from server.
    settings.edit_by_name("mobile", "192:opus");
    bytes.requests.lock().clear();
    engine.play_at(1, 0);
    assert!(
        time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s2")).is_some_and(|f| f.suffix == "mp3")),
        "{:?}",
        engine.file_quality_of(&ItemKey::own("s2"))
    );
    assert!(bytes.requests.lock().iter().any(|u| u.contains("id=s2") && u.contains("maxBitRate=192")));

    // 4. Platform reports Offline: plays local download directly with zero network requests.
    net.offline.store(true, Ordering::Relaxed);
    net.metered.store(false, Ordering::Relaxed);
    bytes.requests.lock().clear();
    engine.play_at(2, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s3")).is_some()), "{:?}", engine.status());
    assert_eq!(engine.file_quality_of(&ItemKey::own("s3")).unwrap().suffix, "opus");
    assert!(bytes.requests.lock().is_empty(), "offline opens download with zero network requests: {:?}", bytes.requests.lock());

    // 5. OS reports online Wi-Fi, but server is unreachable (and s4 is not in the stream cache):
    //    fails fast (1 attempt) and transparently falls back to the local Opus download without
    //    playback errors or Waiting state.
    store.clear_cache();
    net.offline.store(false, Ordering::Relaxed);
    bytes.down.store(true, Ordering::Release);
    bytes.requests.lock().clear();
    engine.play_at(3, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s4")).is_some()), "{:?}", engine.status());
    let fq4 = engine.file_quality_of(&ItemKey::own("s4")).unwrap();
    assert_eq!((fq4.suffix.as_str(), fq4.bit_depth), ("opus", 0), "unreachable server falls back to local Opus download");
    assert!(!engine.status().waiting, "did not stall in Waiting state");
    assert!(errors.lock().is_empty(), "transparent fallback emitted no playback errors: {:?}", errors.lock());
    let s4_reqs: Vec<String> = bytes.requests.lock().iter().filter(|u| u.contains("id=s4")).cloned().collect();
    assert_eq!(s4_reqs.len(), 1, "fail-fast tried server once before falling back: {s4_reqs:?}");

    // A captive portal returns HTTP 200 but the bytes are not playable. No transport error.
    bytes.down.store(false, Ordering::Release);
    bytes.portal.store(true, Ordering::Release);
    store.clear_cache();
    bytes.requests.lock().clear();
    engine.play_at(0, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s1")).is_some_and(|f| f.suffix == "opus")), "{:?}", engine.status());
    assert!(bytes.requests.lock().iter().any(|u| u.contains("id=s1")));
    assert!(errors.lock().is_empty(), "{:?}", errors.lock());

    // After sign-in, a replay must not reuse the portal response.
    bytes.portal.store(false, Ordering::Release);
    bytes.requests.lock().clear();
    engine.play_at(0, 0);
    assert!(time.until(std::time::Duration::from_secs(5), || engine.file_quality_of(&ItemKey::own("s1")).is_some_and(|f| f.suffix == "wav")), "{:?}", engine.status());
    assert!(bytes.requests.lock().iter().any(|u| u.contains("id=s1")));

    engine.stop();
}
