//! Run against a disposable Music Assistant server with two distinct 60-second tracks.
//! Set NORI_MA_URL, NORI_MA_TOKEN and NORI_MA_PLUGIN (absolute path to the packed .noriplugin), then run
//! cargo test -p nori-host --test host receiver::music_assistant_plays_here -- --ignored --nocapture
//! Set NORI_MA_PLAYER to the name of a disposable speaker to run the switching test too.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nori_core::cache_policy::{Page, Read};
use nori_core::remote::RemoteMe;
use nori_core::settings::{SavedServer, ServerKind, StoredPrefs};
use nori_core::transport::block_on;
use nori_core::Keyed;
use nori_engine::{Event, State, WavOutput};
use nori_host::desktop::Root;
use nori_host::player::Now;
use nori_host::session::{Open, Said, Session};
use nori_remote::wire::DeviceKind;
use nori_testdir::{TempDir, STUCK};

// WavOutput fills in the data length only when the device closes.
fn finalized(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut header = [0; 44];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    let bytes = u32::from_le_bytes(header[40..44].try_into().unwrap());
    bytes > 0 && file.metadata().unwrap().len() == 44 + u64::from(bytes)
}

#[test]
#[ignore = "requires NORI_MA_URL, NORI_MA_TOKEN and NORI_MA_PLUGIN for a disposable Music Assistant fixture"]
fn music_assistant_plays_here() {
    let dir = TempDir::new("ma-receiver");
    let (root, profile, id) = fixture(dir.path());
    let plugins = root.plugins();
    let path = dir.join("heard.wav");
    let (tx, events) = mpsc::channel();
    let session = Session::open(Open {
        queue: root.app.clone(),
        data: dir.path(),
        http: root.http(),
        member_net: Arc::new(|_| None),
        retake: Arc::new(|_, _| {}),
        profile,
        kinds: plugins.kinds.clone(),
        output: Box::new(WavOutput::new(&path, 1.0)),
        volume: nori_host::Level::new(1.0, None),
        memory_mb: 16,
        covers: None,
        offline: false,
        mpris: None,
        device: RemoteMe { name: "Nori fixture".into(), kind: DeviceKind::Desktop },
        discovery: None,
        sync: None,
        tasks: nori_host::tasks(),
        keeps_music: true,
        decoders: Default::default(),
        out: Arc::new(move |said| {
            if let Said::Engine(event) = said {
                let _ = tx.send(event);
            }
        }),
    })
    .unwrap();

    let Page::Found { v } = block_on(session.client.read_now(Read::SongPage { offset: 0, count: 2 })).unwrap() else { panic!("expected library songs") };
    let [a, b] = v.songs.as_slice() else { panic!("expected two fixture tracks") };
    assert_ne!(a.id, b.id);
    let expected = [a.key(), b.key(), a.key()];
    let bytes = || path.metadata().map_or(0, |m| m.len());
    let wait = |label: &str, ready: &dyn Fn(&Now) -> bool| {
        let until = Instant::now() + STUCK.min(Duration::from_secs(30));
        loop {
            let now = session.now();
            if ready(&now) {
                break;
            }
            assert!(
                Instant::now() < until,
                "{label}: index={:?}/{} state={:?} at={} ms buffering={} wav={} bytes",
                now.index,
                now.len,
                now.state,
                now.position_ms,
                now.buffering,
                bytes()
            );
            // The WAV writer can progress without another engine event.
            if let Ok(Event::Error { kind, .. }) = events.recv_timeout(Duration::from_millis(50)) {
                eprintln!("{label}: engine error {kind:?}");
            }
        }
    };
    let playing = |label: &str, index: usize| {
        let current =
            |now: &Now| now.playing && !now.buffering && now.index == Some(index) && now.song.as_ref().is_some_and(|song| song.id == expected[index].id);
        wait(label, &current);
        // The output may reopen and truncate the file between streams.
        let before = bytes();
        wait(label, &|now| current(now) && bytes() > before + 8192);
        eprintln!("{label}: index={index} wav={} bytes", bytes());
    };

    // Ask for the second occurrence directly, then cross the same boundary both ways.
    session.play(vec![a.clone(), b.clone(), a.clone()], 2, false, None);
    playing("second occurrence", 2);
    assert_eq!(root.app.playlist(|p| p.ids().to_vec()), expected);
    session.previous();
    playing("previous", 1);
    session.next();
    playing("next", 2);

    // Normal playback must never satisfy the seek, even on a slow server.
    let before = session.now().position_now();
    let seek = Instant::now();
    session.seek(30_000);
    wait("seek", &|now| {
        let ms = now.position_now();
        now.index == Some(2) && now.playing && !now.buffering && ms >= 29_000 && ms > before + seek.elapsed().as_millis() as i64 + 10_000
    });
    session.halt();
    wait("pause", &|now| now.index == Some(2) && now.state == State::Paused);
    session.resume();
    playing("resume", 2);

    session.enqueue(vec![b.clone()], false);
    wait("enqueue", &|now| now.len == 4 && now.index == Some(2));
    session.repeat(2);
    wait("repeat all", &|now| now.repeat == 2);
    session.repeat(0);
    wait("repeat off", &|now| now.repeat == 0);

    // Stay on the same connection through the next track boundary.
    session.seek(55_000);
    wait("near end", &|now| now.index == Some(2) && now.position_now() >= 54_000 && !now.buffering);
    wait("natural advance", &|now| now.index == Some(3) && now.song.as_ref().is_some_and(|song| song.id == b.id) && now.playing && !now.buffering);
    eprintln!("natural advance: index=3 wav={} bytes", bytes());

    plugins.host.turn(id, false);
    wait("disable", &|now| now.state == State::Idle && finalized(&path));
    session.close();
    root.closed();
}

fn fixture(data: &Path) -> (Root, SavedServer, String) {
    let package = PathBuf::from(std::env::var_os("NORI_MA_PLUGIN").expect("NORI_MA_PLUGIN"));
    assert!(package.is_file(), "NORI_MA_PLUGIN must be a packed plugin");
    let root = Root::new(data);
    let prefs = root.open_settings().unwrap();
    let plugins = root.plugins();
    let id = plugins.host.install(&package).unwrap().id.clone();
    assert_eq!(id, "community.music-assistant");
    let profile = SavedServer {
        id: "ma-fixture".into(),
        kind: ServerKind::Plugin { id: id.clone() },
        url: std::env::var("NORI_MA_URL").expect("NORI_MA_URL"),
        api_key: std::env::var("NORI_MA_TOKEN").expect("NORI_MA_TOKEN"),
        ..Default::default()
    };
    let profile = block_on(plugins.kinds.check_profile(root.http(), profile)).expect("check Music Assistant profile");
    root.app.settings.put(StoredPrefs { active_server_id: profile.id.clone(), servers: vec![profile.clone()], ..prefs });

    (root, profile, id)
}

#[test]
#[ignore = "requires NORI_MA_URL, NORI_MA_TOKEN, NORI_MA_PLUGIN and NORI_MA_PLAYER, a disposable Music Assistant speaker"]
fn switching_to_a_speaker_and_back_restores_local_playback() {
    use nori_host::desktop::{open, DesktopOpen, Output};

    let speaker = std::env::var("NORI_MA_PLAYER").expect("NORI_MA_PLAYER");
    let dir = TempDir::new("ma-switch");
    let (root, profile, id) = fixture(dir.path());
    let host = &root.plugins().host;
    let (tx, events) = mpsc::channel();
    let session = open(DesktopOpen {
        root: &root,
        profile,
        output: Output::Silent,
        volume: 1.0,
        covers: None,
        offline: false,
        mpris: None,
        sync: None,
        device: RemoteMe { name: "Nori switching fixture".into(), kind: DeviceKind::Desktop },
        out: Arc::new(move |said| {
            if let Said::Engine(event) = said {
                let _ = tx.send(event);
            }
        }),
    })
    .unwrap();
    let wait = |label: &str, ready: &dyn Fn() -> bool| {
        let until = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(Instant::now() < until, "{label}: cast={:?}, playing={}", host.cast(), session.now().playing);
            let _ = events.recv_timeout(Duration::from_millis(50));
        }
    };
    let Page::Found { v } = block_on(session.client.read_now(Read::SongPage { offset: 0, count: 2 })).unwrap() else { panic!("expected library songs") };
    let [a, b] = v.songs.as_slice() else { panic!("expected two fixture tracks") };
    session.play(vec![a.clone()], 0, false, None);
    wait("local", &|| session.engine.status().output_playing);
    session.output_picker(true);
    let target = || host.cast_targets().into_iter().find(|t| t.plugin == id && t.name == speaker);
    wait("speaker discovery", &|| target().is_some());
    session.plugins_moment();
    host.cast_to(target().unwrap());
    wait("speaker takeover", &|| host.cast().is_some_and(|c| c.playing) && !matches!(session.engine.status().path, nori_engine::Path::Cpu { heard: true, .. }));
    session.output_picker(false);
    session.halt();
    wait("pause speaker", &|| host.cast().is_some_and(|c| !c.playing));
    assert!(host.cast_button(nori_plugins::CastButton::Stop));
    wait("disconnect speaker", &|| host.cast().is_none());
    session.play(vec![b.clone()], 0, false, None);
    wait("return here", &|| session.engine.status().output_playing && session.now().song.is_some_and(|song| song.id == b.id));
    session.close();
    root.closed();
}
