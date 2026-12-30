use nori_core::ItemKey;
use super::*;
use nori_core::remote::RemotePlayer;
use nori_engine::testing::{sine, wav, Stepper, Virtual};
use super::test_card::Card;
use std::io::{BufRead, BufReader};
use std::time::Duration;

/// Read through the end of the headers. A single TCP read can return only part of the path.
fn request_line(socket: &std::net::TcpStream) -> Option<String> {
    let mut lines = BufReader::new(socket).lines();
    let request = lines.next()?.ok()?;
    for line in lines {
        if line.ok()?.is_empty() {
            return Some(request);
        }
    }
    None
}

/// A server that holds every autofill request (similar songs) unanswered and turns the rest away; the
/// paths of the held ones come out of the receiver.
fn holding_server() -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::Write as _;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (asked, paths) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for mut c in listener.incoming().flatten() {
            let Some(line) = request_line(&c) else { continue };
            if !line.contains("getSimilarSongs?") {
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                continue;
            }
            held.push(c);
            if asked.send(line).is_err() {
                return;
            }
        }
    });
    (url, paths)
}

/// Waits until the session's tasks ran what was spawned before: the engine's events, which the
/// session hears among its tasks, off the virtual clock.
fn caught_up(s: &Session) {
    let (done, ran) = std::sync::mpsc::channel();
    s.run(async move { done.send(()).unwrap() });
    ran.recv_timeout(nori_testdir::STUCK).expect("the session handled its pending tasks");
}

#[test]
fn late_autofill_respects_playback_and_new_queues() {
    for action in ["ended", "paused", "next_then_pause", "repeat", "replaced", "stale_resume", "canceled", "sleep", "next_then_sleep", "replay"] {
        let dir = nori_testdir::TempDir::new("host-refill");
        let prefs = nori_core::settings_store::Settings::new();
        let mut p = prefs.open(&dir.join("app.db").to_string_lossy()).unwrap();
        p.remote_control = false;
        p.auto_fill = Some(nori_core::settings::AutoFillKind::Songs);
        p.auto_mix = nori_core::settings::AutoMixMode::Off;
        p.third_party_lookups = false;
        prefs.put(p);
        let queue = Arc::new(nori_core::queue::Session::new(prefs));
        let card = Card::new();
        let clock = Virtual::default();
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let (url, asked) = holding_server();
        let profile = SavedServer { id: "test".into(), url, user: "ann".into(), password: "pw".into(), ..Default::default() };
        // The held request is answered by the test alone (`filled`), never by a timeout.
        let s = Session::open_on(Open { http: super::patient::Patient::new(), ..test_open(queue, dir.path(), profile, Box::new(card.clone())) }, clock).unwrap();
        let songs: Vec<_> = ["a", "b", "c", "d"].into_iter().enumerate().map(|(i, id)| Song {
            id: id.into(), title: id.into(), duration: 1, suffix: "wav".into(), album_id: Some(if i < 2 { "album" } else { id }.into()), ..Default::default()
        }).collect();
        keep_downloads(&s, &songs);
        s.core.session.register(songs.clone());
        s.play(songs[..2].to_vec(), 0, false, Some(PageOrigin::new(nori_core::OriginKind::Album, "album")));
        time.clock.settle();
        // The session's own request, which this test answers itself (`filled`) once the queue has moved on.
        assert!(asked.recv_timeout(nori_testdir::STUCK).is_ok(), "the album begins its autofill request");
        let end = s.core.session.queue_end();
        let previous_end = end.after.unwrap();
        if action == "repeat" {
            s.repeat(nori_core::rules::REPEAT_ALL);
        } else if matches!(action, "paused" | "next_then_pause") {
            assert!(time.until(Duration::from_secs(3), || card.secs() >= 1.2 && s.core.session.playlist(|p| p.current()) == Some(1)));
            if action == "next_then_pause" {
                s.next();
            }
            s.engine.pause();
            assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Paused));
            // The pause fades out before the sound stops.
            time.run(Duration::from_millis(500));
        } else {
            if matches!(action, "sleep" | "next_then_sleep" | "canceled" | "replay") {
                assert!(time.until(Duration::from_secs(3), || card.secs() >= 1.3));
                if action == "next_then_sleep" {
                    s.next();
                }
                let timer = nori_core::menus::SleepChoice { minutes: 0, end_of_track: true, songs: 0 };
                s.sleep_pick(timer);
                if action == "canceled" {
                    s.sleep_pick(nori_core::menus::SleepChoice { end_of_track: false, ..timer });
                }
            }
            assert!(time.until(Duration::from_secs(5), || s.engine.status().state == State::Ended));
        }
        if action == "replay" {
            // Seeking back after the timer replays the last song. Its next end is natural.
            let before = card.heard.lock().len();
            s.engine.go_to(1, 0);
            assert!(time.until(Duration::from_secs(3), || card.heard.lock().len() >= before + 88_200));
            assert!((card.last_second_hz() - 440.0).abs() <= 1.0);
            assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Ended));
        }
        if action == "replaced" {
            let before = card.heard.lock().len();
            crate::remote::HostPlayer((*s).clone()).apply(nori_remote::wire::Op::Replace {
                songs: vec![songs[3].clone()], index: 0, position_ms: 0, play: true, order: None, shuffle: false, repeat: 0, transfer: None, listen: None, mix: None, marks: None, jam: None,
            });
            assert!(time.until(Duration::from_secs(3), || card.heard.lock().len() >= before + 88_200), "a remote play starts without local playback");
            assert!((card.last_second_hz() - 880.0).abs() <= 1.0);
        }
        if action == "stale_resume" {
            crate::remote::HostPlayer((*s).clone()).apply(nori_remote::wire::Op::Replace {
                songs: vec![songs[3].clone(), songs[1].clone()], index: 0, position_ms: 0, play: true, order: None, shuffle: false, repeat: 0, transfer: None, listen: None, mix: None, marks: None, jam: None,
            });
            assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Playing));
            assert!(time.until(Duration::from_secs(5), || s.engine.status().state == State::Ended));
            let len = s.core.session.playlist(|p| p.len());
            s.core.session.take(len as u32, vec![ItemKey::own("c")], vec![Hand::No]);
            s.engine.queue_changed();
            s.engine.resume_after_refill(previous_end);
        }
        caught_up(&s);
        let before = card.heard.lock().len();
        s.filled(end, Arc::new(nori_core::autofill::Refill { songs: vec![songs[2].clone()], ..Default::default() }));
        time.run(Duration::from_secs(2));
        let heard = card.heard.lock().len() - before;
        let ids = s.core.session.playlist(|p| p.ids().to_vec());
        match action {
            "ended" | "canceled" | "replay" => {
                assert!(heard >= 88_200, "{action}: heard {heard} samples");
                let hz = card.last_second_hz();
                assert!((hz - 660.0).abs() <= 1.0, "{action}: expected the appended song, heard {hz} Hz");
            }
            "sleep" | "next_then_sleep" => {
                assert_eq!(s.sleep(), nori_core::sleep::Sleep::Off);
                assert_eq!(heard, 0, "a late refill must not undo the sleep timer");
                s.next();
                assert!(time.until(Duration::from_secs(2), || card.heard.lock().len() >= before + 88_200));
                assert!((card.last_second_hz() - 660.0).abs() <= 1.0, "Next plays the appended song");
            }
            "paused" | "next_then_pause" => {
                assert_eq!(ids, [ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("c")]);
                assert_eq!(heard, 0, "{action}: autoplay preserves an explicit pause");
            }
            "repeat" => assert_eq!(ids, [ItemKey::own("a"), ItemKey::own("b")], "repeat all keeps the original album"),
            "replaced" => assert_eq!(ids, [nori_core::ItemKey::own("d")], "the old album's refill leaves the new queue alone"),
            "stale_resume" => assert_eq!(heard, 0, "the same song in a new queue has a different entry"),
            _ => unreachable!(),
        }
        s.close();
    }
}

/// Keeps `songs` as downloads of `s`, a second of a tone each.
fn keep_downloads(s: &Session, songs: &[Song]) {
    s.core.download_queue(songs.to_vec()).unwrap();
    s.core.download_settle(songs.iter().map(nori_core::Keyed::key).collect(), vec![true; songs.len()]).unwrap();
    for (i, song) in songs.iter().enumerate() {
        let path = s.store.as_ref().expect("a store").download_path(&s.core.download_name(&nori_core::Keyed::key(song)));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, wav(44_100, &sine(44_100, 220.0 * (i + 1) as f64, 1.0, 16_000.0))).unwrap();
    }
}

/// A session of the server at `url` over four one-second songs, kept as downloads under `dir`.
fn session_of_songs(dir: &nori_testdir::TempDir, url: &str, card: &Card, clock: Virtual) -> (Session, Vec<Song>) {
    session_opening(dir, url, card, clock, nori_core::providers::Kinds::builtin())
}

/// [`session_of_songs`], opening `kinds`.
fn session_opening(dir: &nori_testdir::TempDir, url: &str, card: &Card, clock: Virtual, kinds: Arc<nori_core::providers::Kinds>) -> (Session, Vec<Song>) {
    let prefs = nori_core::settings_store::Settings::new();
    let mut p = prefs.open(&db_path(dir.path())).unwrap();
    p.remote_control = false;
    p.auto_fill = None;
    p.auto_mix = nori_core::settings::AutoMixMode::Off;
    prefs.put(p);
    let queue = Arc::new(nori_core::queue::Session::new(prefs));
    let profile = SavedServer { id: "test".into(), url: url.into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
    let tasks = Arc::new(nori_tasks::Native::new("host-test").unwrap());
    let s = Session::open_on(Open { kinds, tasks: tasks.clone(), ..test_open(queue, dir.path(), profile, Box::new(card.clone())) }, clock).unwrap();
    // The opening's look at kept playlists is over before a test keeps one.
    tasks.settle();
    let songs: Vec<Song> = ["a", "b", "c", "d"].into_iter().map(|id| Song { id: id.into(), title: id.into(), duration: 1, suffix: "wav".into(), album_id: Some("album".into()), ..Default::default() }).collect();
    keep_downloads(&s, &songs);
    s.core.session.register(songs.clone());
    (s, songs)
}

/// Hold the plugin worker until the session has handled the end event and run the task it spawned
/// (one `caught_up` for each). The next worker call completes only after the plugin's answer.
#[test]
fn a_late_plugin_pick_plays_only_after_the_queue_that_ended() {
    use nori_core::rules::{REPEAT_ALL, REPEAT_OFF, REPEAT_ONE};
    enum Action {
        Unchanged,
        Replace(usize),
        Repeat(u8),
        OffAgain,
    }
    use Action::*;

    for action in [Unchanged, Replace(0), Replace(1), Repeat(REPEAT_ALL), Repeat(REPEAT_ONE), OffAgain] {
        let dir = nori_testdir::TempDir::new("host-plugin-end");
        let (card, clock) = (Card::new(), Virtual::default());
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("")).unwrap();
        plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
        let worker = plugins.worker(nori_plugins::testing::FIXTURE).unwrap();
        let (s, songs) = session_opening(&dir, "http://127.0.0.1:1", &card, clock, nori_core::providers::Kinds::with_plugins(plugins));
        let pick = Song { id: "fx-end".into(), ..songs[2].clone() };
        keep_downloads(&s, &[songs[0].clone(), songs[1].clone(), pick.clone()]);
        s.core.session.register(vec![pick]);
        let album = vec![songs[0].clone(), Song { title: "fixture end".into(), ..songs[1].clone() }];
        s.play(album, 0, false, Some(PageOrigin::new(nori_core::OriginKind::Album, "album")));
        assert!(time.until(Duration::from_secs(3), || card.secs() >= 1.3));

        let (release, held) = std::sync::mpsc::channel::<()>();
        worker.post(move |_, _| {
            let _ = held.recv_timeout(nori_testdir::STUCK);
            Ok(())
        });
        assert!(time.until(Duration::from_secs(3), || s.engine.status().state == State::Ended));
        caught_up(&s);
        caught_up(&s);
        card.heard.lock().clear();
        match action {
            Unchanged => {}
            Replace(index) => s.play(vec![songs[index].clone()], 0, false, None),
            Repeat(mode) => s.repeat(mode),
            OffAgain => {
                s.repeat(REPEAT_ALL);
                s.repeat(REPEAT_OFF);
            }
        }
        release.send(()).unwrap();
        assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(1))), Some(1));
        caught_up(&s);
        time.clock.woke_engine();
        time.run(Duration::from_secs(2));
        let ids = s.core.session.playlist(|p| p.ids().to_vec());
        if let Repeat(mode) = action {
            assert_eq!(card.secs(), 0.0, "changing repeat leaves the ended queue stopped");
            s.resume();
            let next = if mode == REPEAT_ALL { 220.0 } else { 440.0 };
            for (i, expected) in [440.0, next, 440.0, next].into_iter().enumerate() {
                assert!(time.until(Duration::from_secs(2), || card.secs() >= (i + 1) as f64));
                // A pull can cross into the next tone by part of a block.
                let heard = card.last_second_hz();
                assert!((heard - expected).abs() <= 4.0, "expected {expected} Hz, heard {heard} Hz");
            }
            s.close();
            assert_eq!(ids, [songs[0].key(), songs[1].key()], "repeat keeps the original album");
            continue;
        }
        let heard = card.last_second_hz();
        s.close();
        let expected = if let Replace(index) = action {
            assert_eq!(ids, [songs[index].key()]);
            220.0 * (index + 1) as f64
        } else {
            assert_eq!(ids, [songs[0].key(), songs[1].key(), ItemKey::own("fx-end")]);
            660.0
        };
        assert!((heard - expected).abs() <= 1.0, "expected {expected} Hz, heard {heard} Hz");
    }
}

/// The media keys are the session's controls: play on a queue restored but never started starts it
/// where it was, and next at the queue's end asks for autofill songs.
#[cfg(feature = "desktop")]
#[test]
fn media_keys_start_a_restored_queue_and_fill_at_its_end() {
    let dir = nori_testdir::TempDir::new("host-keys");
    let (url, asked) = holding_server();
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, &url, &card, clock);
    s.play(songs[..2].to_vec(), 1, false, None);
    s.engine.pause();
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Paused));
    s.close();

    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, _) = session_of_songs(&dir, &url, &card, clock);
    nori_mpris::Controls::toggle(&*s);
    assert!(time.until(Duration::from_secs(3), || card.heard.lock().len() >= 88_200), "the restored queue plays");
    assert!((card.last_second_hz() - 440.0).abs() <= 1.0, "from its own song: {} Hz", card.last_second_hz());

    // Switched on only now: the songs arriving asked for nothing, so the press is what asks.
    s.setting("autoFill", "songs").expect("a setting");
    nori_mpris::Controls::next(&*s);
    assert!(asked.recv_timeout(nori_testdir::STUCK).is_ok(), "next at the end asks for more songs");
    s.close();
}

#[cfg(feature = "desktop")]
#[test]
fn a_paused_seek_to_the_next_song_waits_for_play() {
    let dir = nori_testdir::TempDir::new("host-paused-seek");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    s.replace(songs[..2].to_vec(), 0, 950, false, None, false, 0, None);
    time.clock.settle();
    nori_mpris::Controls::seek_by(&*s, 100_000);
    time.run(Duration::from_secs(2));
    let st = s.engine.status();
    assert_eq!((st.state, st.index, st.position_ms), (State::Paused, Some(1), 0));
    assert!(card.heard.lock().is_empty());

    nori_mpris::Controls::play(&*s);
    assert!(time.until(Duration::from_secs(3), || card.secs() >= 1.0));
    assert!((card.last_second_hz() - 440.0).abs() <= 1.0);
    s.close();
}

/// The player takes an edit a moment later: the queue shown right after it still marks the song heard.
#[cfg(feature = "desktop")]
#[test]
fn an_edit_before_the_song_heard_keeps_its_mark() {
    let dir = nori_testdir::TempDir::new("host-edit-mark");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    s.play([&songs[..2], &songs[..2]].concat(), 2, false, None);
    assert!(time.until(Duration::from_secs(3), || card.secs() >= 0.5));
    s.core.session.move_range(0, 1, 3);
    assert_eq!(s.engine.status().index, Some(2), "not taken yet");
    assert_eq!((s.now().index, s.queue_shown(None).heard()), (Some(1), Some(1)));
    s.close();
}

#[cfg(feature = "desktop")]
#[test]
fn a_paused_seek_before_crossfade_takeover_skips_from_the_song_shown() {
    let dir = nori_testdir::TempDir::new("host-crossfade-seek");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, mut songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    s.setting("crossfadeSec", "6").unwrap();
    s.setting("crossfadeKeepAlbums", "0").unwrap();
    for (song, hz) in songs.iter_mut().zip([220.0, 440.0]) {
        song.duration = 20;
        let path = s.store.as_ref().unwrap().download_path(&s.core.download_name(&song.key()));
        std::fs::write(path, wav(44_100, &sine(44_100, hz, 20.0, 16_000.0))).unwrap();
    }
    s.play(songs[..3].to_vec(), 0, false, None);
    assert!(time.until(Duration::from_secs(22), || {
        s.engine.status_with(|st| st.mixing && st.index == Some(0)) && s.core.session.playlist(|p| p.current()) == Some(1)
    }));
    s.engine.pause_now();
    time.clock.settle();
    assert_eq!(nori_mpris::Controls::now(&*s).index, Some(0));
    assert_eq!(s.core.session.playlist(|p| p.current()), Some(1));
    // Closing here must not seek the second song to the end of the first.
    let saved = || {
        s.keep(QueueMoment::Closing);
        let q = s.core.load_queue().unwrap();
        (q.index, q.position_ms)
    };
    assert_eq!(saved(), (0, s.engine.status().position_ms as u64));
    let heard = card.heard.lock().len();
    nori_mpris::Controls::seek_by(&*s, 10_000_000);
    time.run(Duration::from_secs(1));
    let st = s.engine.status();
    assert_eq!((st.state, st.index, st.position_ms), (State::Paused, Some(1), 0));
    assert_eq!(saved(), (1, 0));
    assert_eq!(card.heard.lock().len(), heard);

    nori_mpris::Controls::play(&*s);
    time.run(Duration::from_secs(2));
    assert!((card.last_second_hz() - 440.0).abs() <= 1.0, "the second song plays");
    s.close();
}

/// Five songs of each of two tempos in turn, analyzed and kept as downloads: each can be read, so none is skipped
/// before the look at the order.
fn songs_of_two_tempos(s: &Session) -> Vec<Song> {
    let songs: Vec<Song> = (0..5).flat_map(|i| [("fast", 120.0), ("slow", 90.0)].map(|(kind, bpm)| {
        let song = Song { id: format!("{kind}{i}"), duration: 200, suffix: "wav".into(), ..Default::default() };
        let rows = s.core.session.db.rows(&None).expect("the profile's rows");
        nori_core::automix::store::put(&rows.lock(), &nori_core::TrackAnalysis {
            song_id: song.id.clone(), analysis_version: nori_core::automix::ANALYSIS_VERSION, duration_ms: 200_000, silence_end_ms: 200_000,
            bpm, bpm_confidence: 0.9, stability: 0.95, beats_per_bar: 4, ..Default::default()
        }).unwrap();
        song
    })).collect();
    keep_downloads(s, &songs);
    songs
}

/// With AutoMix on, a shuffled queue is put in an order that mixes, whether it starts shuffled or shuffle comes on
/// while it plays; without, the shuffled order stands.
#[test]
fn a_shuffled_queue_is_arranged_for_automix() {
    let dir = nori_testdir::TempDir::new("host-arrange");
    let url = format!("http://{}", super::patient::nowhere());
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let s = session_of_songs(&dir, &url, &card, clock).0;
    let songs = songs_of_two_tempos(&s);
    let order = || {
        caught_up(&s);
        s.core.session.playlist(|p| p.upcoming().map(|i| p.ids()[i].id.clone()).collect::<Vec<_>>())
    };
    let original: Vec<_> = songs.iter().map(|s| s.id.clone()).collect();
    let arranged = || {
        let mut ids = order();
        let changes = ids.windows(2).filter(|pair| pair[0].starts_with("fast") != pair[1].starts_with("fast")).count();
        assert_eq!(changes, 1, "all of one tempo, then all of the other: {ids:?}");
        ids.sort();
        let mut expected = original.clone();
        expected.sort();
        assert_eq!(ids, expected, "every song exactly once");
    };
    // The player starts each before the next comes, or it marks its place in that one.
    let play = |shuffle| {
        s.play(songs.clone(), 0, shuffle, None);
        let current = s.core.session.playlist(|p| p.current().map(|i| p.ids()[i].clone()));
        assert!(time.until(Duration::from_secs(3), || s.engine.status().id == current), "it plays");
    };
    s.setting("autoMix", "DJ").expect("a setting");
    play(true);
    arranged();
    play(false);
    assert_eq!(order(), original, "a list in its own order");
    s.shuffle(true);
    arranged();
    s.close();
}

/// The arrangement a shuffle asked for ends after the user moved a song and added another copy of one. Both stay, and
/// the player goes on into them.
#[test]
fn a_song_moved_while_automix_arranges_stays() {
    let dir = nori_testdir::TempDir::new("host-arrange-moved");
    let url = format!("http://{}", super::patient::nowhere());
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let s = session_of_songs(&dir, &url, &card, clock).0;
    let songs = songs_of_two_tempos(&s);
    s.setting("autoMix", "DJ").expect("a setting");
    // Each song twice.
    s.play([songs.clone(), songs.clone()].concat(), 0, false, None);
    assert!(time.until(Duration::from_secs(3), || s.engine.status().index == Some(0)), "it plays");
    let entries = || s.core.session.playlist(|p| p.upcoming().map(|i| p.seqs()[i]).collect::<Vec<_>>());
    let index = |turn: usize| s.core.session.playlist(|p| p.upcoming().nth(turn).unwrap());

    let rows = s.core.session.db.rows(&None).expect("the profile's rows");
    // Planning waits for the analyses.
    let held = rows.lock();
    s.shuffle(true);
    s.move_song(index(15), index(3));
    s.enqueue(vec![songs[0].clone()], true);
    let put = entries();
    drop(held);
    caught_up(&s);
    caught_up(&s);
    let now = entries();
    assert_eq!(now[..=4], put[..=4], "the song added, and those up to the one moved");
    let sorted = |mut v: Vec<u64>| { v.sort_unstable(); v };
    assert_eq!(sorted(now), sorted(put.clone()), "every entry once");
    let next = index(1);
    s.engine.next();
    assert!(time.until(Duration::from_secs(3), || s.engine.status().index == Some(next)), "the copy added plays next");
    caught_up(&s);
    assert_eq!(entries()[..=3], put[1..=4], "played on");
    s.close();
}

/// A queue left shuffled and repeating comes back so after a restart: same play order, same song, repeat
/// on, the song added by hand still marked so.
#[test]
fn a_restart_keeps_shuffle_repeat_and_marks() {
    let dir = nori_testdir::TempDir::new("host-shuffle-kept");
    let url = format!("http://{}", super::patient::nowhere());
    let (s, songs) = session_of_songs(&dir, &url, &Card::new(), Virtual::default());
    s.play(songs[..3].to_vec(), 2, true, None);
    s.enqueue(vec![songs[3].clone()], true);
    s.repeat(nori_core::rules::REPEAT_ALL);
    let state = |s: &Session| s.core.session.playlist(|p| (p.shuffle_order().map(<[usize]>::to_vec), p.current(), p.repeat(), (0..p.len()).map(|i| p.hand(i).by_user()).collect::<Vec<_>>()));
    let left = state(&s);
    s.close();

    let (s, _) = session_of_songs(&dir, &url, &Card::new(), Virtual::default());
    let back = state(&s);
    assert!(left.0.is_some() && left.3.contains(&true), "shuffled, one song added by hand, before the restart");
    assert_eq!(back, left);
    assert!(s.core.session.shuffle_shown());

    // Another copy queued after reopening follows the restored pick, before the shuffled album.
    s.enqueue(vec![songs[3].clone()], false);
    assert_eq!(s.core.session.upcoming(3)[1..], [ItemKey::own("d"), ItemKey::own("d")]);
    s.close();
}

/// The platform's Bluetooth with nothing connected: each watch asked of it.
#[cfg(feature = "desktop")]
#[derive(Default)]
struct Radio(std::sync::Mutex<Vec<bool>>);

#[cfg(feature = "desktop")]
impl nori_plugins::Bluetooth for Radio {
    fn watch(&self, on: bool) {
        self.0.lock().unwrap().push(on);
    }
    fn connected(&self) -> Vec<nori_plugins::BtDevice> {
        Vec::new()
    }
    fn rfcomm(&self, _: u64, _: String, _: String) -> Result<(), nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn rfcomm_write(&self, _: u64, _: Vec<u8>) -> Result<(), nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn gatt(&self, _: u64, _: String) -> Result<(), nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn gatt_mtu(&self, _: u64) -> u16 {
        0
    }
    fn gatt_services(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn gatt_read(&self, _: u64, _: String, _: String) -> Result<Vec<u8>, nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn gatt_write(&self, _: u64, _: String, _: String, _: Vec<u8>, _: bool) -> Result<(), nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn gatt_notify(&self, _: u64, _: String, _: String, _: bool) -> Result<(), nori_plugins::BtFailure> {
        Err(nori_plugins::BtFailure::Unsupported)
    }
    fn close(&self, _: u64) {}
}

/// With `playOnBluetooth` on, an audio device connecting plays the queue as a play press does; only
/// then is Bluetooth watched for it.
#[cfg(feature = "desktop")]
#[test]
fn an_audio_device_connecting_plays_while_the_switch_is_on() {
    let dir = nori_testdir::TempDir::new("host-play-on-bluetooth");
    let url = format!("http://{}", super::patient::nowhere());
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_plugins::testing::Quiet));
    let radio = Arc::new(Radio::default());
    plugins.use_bluetooth(radio.clone(), true);
    let (s, songs) = session_opening(&dir, &url, &card, clock, nori_core::providers::Kinds::with_plugins(plugins.clone()));
    s.play(songs[..2].to_vec(), 0, false, None);
    s.engine.pause();
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Paused));
    assert!(radio.0.lock().unwrap().is_empty(), "off, Bluetooth is not watched");
    s.setting("playOnBluetooth", "true").expect("a setting");
    assert_eq!(*radio.0.lock().unwrap(), [true]);
    let speaker = nori_plugins::BtDevice { id: "CAR".into(), name: "Car".into(), services: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()], vendor: None, product: None };
    plugins.bluetooth_connected(speaker.clone());
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Playing), "the queue plays");
    plugins.bluetooth_disconnected(speaker.id.clone());
    s.engine.pause();
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Paused));
    plugins.bluetooth_connected(nori_plugins::BtDevice { services: Vec::new(), ..speaker.clone() });
    plugins.bluetooth_connected(speaker);
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Playing), "the queue plays with late audio services");
    s.setting("playOnBluetooth", "false").expect("a setting");
    assert_eq!(*radio.0.lock().unwrap(), [true, false]);
    s.close();
}

/// A server that answers every request with `body`.
fn answering_server(body: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut c in listener.incoming().flatten() {
            use std::io::Write as _;
            if request_line(&c).is_none() { continue; }
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    url
}

/// A server listing one playlist, `p`, of the songs `entries`.
fn playlist_server(entries: &'static [&'static str]) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut c in listener.incoming().flatten() {
            use std::io::Write as _;
            let Some(asked) = request_line(&c) else { continue };
            let songs: Vec<String> = entries.iter().map(|id| format!(r#"{{"id":"{id}","title":"{id}","duration":1,"suffix":"wav"}}"#)).collect();
            let page = if asked.contains("/getPlaylists") {
                r#""playlists":{"playlist":[{"id":"p","name":"P"}]}"#.to_string()
            } else {
                format!(r#""playlist":{{"id":"p","name":"P","entry":[{}]}}"#, songs.join(","))
            };
            let body = format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1",{page}}}}}"#);
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    url
}

#[test]
fn a_playlist_queued_while_filling_appends_every_row_in_the_picked_order() {
    use nori_core::browse::{PlaylistSongOrder, PlaylistSongSort};
    let dir = nori_testdir::TempDir::new("host-queue-playlist");
    let url = playlist_server(&["c", "a", "b", "a"]);
    let (card, clock) = (Card::new(), Virtual::default());
    let (s, songs) = session_of_songs(&dir, &url, &card, clock.clone());
    s.play(vec![songs[3].clone(), songs[2].clone()], 0, false, None);
    s.enqueue(vec![songs[1].clone()], false);
    let order = PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: false };
    s.enqueue_later(Fetch::SortedPlaylist("p".into(), crate::PlaylistAt::Source { source: None }, order), false);
    let core = s.core.clone();
    assert!(!clock.hang_while(move || core.session.playlist(|p| p.len()) != 7, nori_testdir::STUCK).held());
    assert_eq!(s.core.session.snapshot().1, ["d", "b", "a", "a", "b", "c", "c"].map(ItemKey::own));
    s.close();
}

/// The queue is shared across openings, even when the previous profile is immediately opened again.
#[test]
fn a_delayed_playlist_append_stays_with_its_opening() {
    use nori_core::browse::PlaylistSongOrder;
    use std::io::Write as _;
    for back in [false, true] {
        let dir = nori_testdir::TempDir::new("host-queue-switch");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (asked, held) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut c in listener.incoming().flatten() {
                let Some(line) = request_line(&c) else { continue };
                if line.contains("/getPlaylist?") {
                    let _ = asked.send(c);
                    break;
                }
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let (a, songs) = session_of_songs(&dir, &url, &Card::new(), Virtual::default());
        let order = PlaylistSongOrder { reversed: true, ..PlaylistSongOrder::OWN };
        a.enqueue_later(Fetch::SortedPlaylist("p".into(), crate::PlaylistAt::Source { source: None }, order), false);
        let mut reply = held.recv_timeout(nori_testdir::STUCK).unwrap();
        let queue = a.core.session.clone();
        let old = a.weak();
        let profile = |id: &str| SavedServer { id: id.into(), url: url.clone(), user: "ann".into(), password: "pw".into(), ..Default::default() };
        let open = |p, clock| Session::open_on(test_open(queue.clone(), dir.path(), p, Box::new(Card::new())), clock).unwrap();
        a.close_for(Some(&profile("other")));
        let clock = Virtual::default();
        if back {
            let b = open(profile("other"), Virtual::default());
            b.close_for(Some(&profile("test")));
        }
        let current = open(profile(if back { "test" } else { "other" }), clock.clone());
        current.enqueue(vec![songs[3].clone()], false);
        // A whole list may also finish copying while the session it belongs to closes.
        a.enqueue(vec![Song { title: "stale".into(), ..songs[3].clone() }], false);
        drop(a);
        let body = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","playlist":{"id":"p","name":"P","entry":[{"id":"x","title":"X"},{"id":"y","title":"Y"}]}}}"#;
        write!(reply, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        drop(reply);
        assert!(!clock.hang_while(move || old.strong_count() != 0, nori_testdir::STUCK).held());
        assert_eq!(queue.songs(vec![ItemKey::own("d")])[0].title, songs[3].title);
        assert_eq!(queue.snapshot().1, [ItemKey::own("d")]);
        current.close();
    }
}

#[test]
fn removing_a_download_waits_for_its_drive() {
    let dir = nori_testdir::TempDir::new("host-drive");
    let (s, _) = session_of_songs(&dir, "http://127.0.0.1:1", &Card::new(), Virtual::default());
    let store = s.store.as_ref().unwrap();
    let drive = dir.join("drive");
    let away = dir.join("away");
    let song = ItemKey::own("a");
    let name = s.core.download_name(&song);
    let internal = store.download_path(&name);
    s.setting("downloadFolder", &drive.to_string_lossy()).unwrap();
    let copy = store.download_path(&name);
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::rename(&internal, &copy).unwrap();
    std::fs::rename(&drive, &away).unwrap();
    s.downloads_remove(&[song]);
    s.setting("downloadFolder", "").unwrap();
    std::fs::write(&internal, b"saved again").unwrap();
    std::fs::rename(&away, &drive).unwrap();
    let reopened = nori_engine::Store::open_for(crate::music_dir(dir.path()), s.core.session.settings.clone()).unwrap();
    assert!(!copy.exists(), "the old drive still holds the removed download");
    assert_eq!(std::fs::read(reopened.downloaded(&name).unwrap()).unwrap(), b"saved again");
    s.close();
}

/// A song that left a kept playlist, taken out here, is deleted at once when keeping brought it; one
/// downloaded by itself stays.
#[test]
fn a_kept_playlist_deletes_what_left_it() {
    let dir = nori_testdir::TempDir::new("host-kept");
    let url = playlist_server(&["b", "c"]);
    let (card, clock) = (Card::new(), Virtual::default());
    let (s, songs) = session_of_songs(&dir, &url, &card, clock);
    s.downloads_remove(&[ItemKey::own("a")]);
    let change = s.core.download_playlist("p".into(), songs[..2].to_vec()).unwrap();
    assert_eq!(change.queued.fresh, [nori_core::ItemKey::own("a")], "keeping brings a; b was downloaded by itself");
    let a = s.store.as_ref().expect("a store").download_path(&s.core.download_name(&ItemKey::own("a")));
    std::fs::write(&a, wav(44_100, &sine(44_100, 220.0, 1.0, 16_000.0))).unwrap();
    s.core.download_settle(vec![ItemKey::own("a")], vec![true]).unwrap();

    let p = nori_core::Playlist { id: "p".into(), ..Default::default() };
    let ids = songs[..2].iter().map(|s| s.id.clone()).collect();
    s.playlist_change(p, crate::session::PlaylistChange::Edit { songs: ids, index: 0, edit: nori_core::menus::PlaylistEdit::Remove }).unwrap();
    assert!(!a.exists(), "a left the playlist");
    let state = |id| s.download_state(id);
    assert_eq!([state(&ItemKey::own("a")), state(&ItemKey::own("b")), state(&ItemKey::own("c"))], { use nori_core::menus::SongDownload::*; [None, Done, Done] });
    s.close();
}

#[test]
fn picking_the_playing_song_as_track_one_replaces_the_queue_without_restarting() {
    let dir = nori_testdir::TempDir::new("host-album");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, mut songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    songs[0].duration = 6;
    let path = s.store.as_ref().unwrap().download_path(&s.core.download_name(&ItemKey::own("a")));
    std::fs::write(path, wav(44_100, &sine(44_100, 220.0, 6.0, 16_000.0))).unwrap();
    s.play(vec![songs[3].clone(), songs[0].clone(), songs[2].clone()], 1, false, None);
    assert!(time.until(Duration::from_secs(5), || card.secs() >= 2.0));
    assert!(s.keep_playing(songs, 0, Some(Fetch::Album("album".into(), None).origin())));
    assert!(time.until(Duration::from_secs(10), || (card.last_second_hz() - 440.0).abs() <= 1.0), "album track two follows");
    let heard = card.secs();
    s.close();
    assert!(heard < 7.5, "track one restarted, heard {heard:.1} seconds through track two");
}

/// The device a queue came from has given it away: this one keeps it even if it dies right after.
#[test]
fn a_queue_handed_here_is_saved_at_once() {
    let dir = nori_testdir::TempDir::new("host-handed");
    let (s, songs) = session_of_songs(&dir, "http://127.0.0.1:1", &Card::new(), Virtual::default());
    s.replace(songs[..3].to_vec(), 1, 9_000, false, None, false, 0, None);
    caught_up(&s);
    let kept = s.core.load_queue().unwrap();
    assert_eq!((kept.songs.len(), kept.index, kept.position_ms), (3, 1, 9_000));
    s.close();
}

/// How far the user's order reaches comes with a queue handed over, and is there after a restart. Each song ten times.
#[test]
fn a_handoff_and_a_restart_keep_how_far_the_order_is_settled() {
    let dir = nori_testdir::TempDir::new("host-settled");
    let url = "http://127.0.0.1:1";
    let (s, songs) = session_of_songs(&dir, url, &Card::new(), Virtual::default());
    let order: Vec<u32> = (0..40).rev().collect();
    let last = order[25];
    let marks = nori_core::QueueMarks { arranged: Some(last), ..Default::default() };
    s.replace(songs.iter().cycle().take(40).cloned().collect(), order[0] as usize, 0, false, Some(order.clone()), true, 0, Some(marks));
    let settled = |s: &Session| (s.core.session.marks().arranged, s.core.session.playlist(|p| p.play_order().map(|i| i as u32).collect::<Vec<_>>()));
    assert_eq!(settled(&s), (Some(last), order.clone()));
    caught_up(&s);
    s.close();
    let (s, _) = session_of_songs(&dir, url, &Card::new(), Virtual::default());
    assert_eq!(settled(&s), (Some(last), order));
    s.close();
}

#[test]
fn picking_a_paused_song_keeps_its_place() {
    let dir = nori_testdir::TempDir::new("host-paused");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    s.play(vec![songs[1].clone()], 0, false, None);
    assert!(time.until(Duration::from_secs(2), || card.secs() >= 0.3));
    s.engine.pause();
    assert!(time.until(Duration::from_secs(2), || s.engine.status().state == State::Paused));
    time.run(Duration::from_millis(500));
    let heard = card.secs();
    assert!(s.keep_playing(songs, 1, Some(Fetch::Album("album".into(), None).origin())));
    time.run(Duration::from_secs(1));
    assert_eq!(card.secs(), heard);
    s.engine.play();
    time.run(Duration::from_secs(5));
    s.close();
    assert!((card.secs() - 3.0).abs() < 0.15, "heard {} s", card.secs());
}

#[test]
fn picking_an_ended_song_replays_it_and_continues_the_album() {
    let dir = nori_testdir::TempDir::new("host-replay");
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, "http://127.0.0.1:1", &card, clock);
    // Only track two is in the library at first. The server adds the rest before the second tap.
    let album = Fetch::Album("album".into(), None).origin();
    let first = vec![Song::only_id("ext-1".into()), songs[1].clone(), Song::only_id("ext-3".into()), Song::only_id("ext-4".into())];
    s.keep_playing(first, 1, Some(album.clone()));
    assert_eq!(s.core.session.snapshot().1, [ItemKey::own("b")]);
    assert!(time.until(Duration::from_secs(3), || s.engine.status().state == State::Ended));
    card.heard.lock().clear();
    let kept = s.keep_playing(songs, 1, Some(album));
    time.run(Duration::from_secs(5));
    s.close();
    assert!(!kept);
    assert!((card.secs() - 3.0).abs() < 0.02, "tracks two through four, heard {} s", card.secs());
    assert!((card.last_second_hz() - 880.0).abs() <= 1.0);
}

/// Play pressed on a page that answers late does not take over from what was picked after it.
#[test]
fn a_late_play_leaves_what_was_picked_after_it() {
    let dir = nori_testdir::TempDir::new("host-late");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (answer, answers) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        use std::io::Write as _;
        let body = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","album":{"id":"al","name":"al","song":[{"id":"x","title":"x","duration":1,"suffix":"wav"},{"id":"y","title":"y","duration":1,"suffix":"wav"}]}}}"#;
        let _ = answers.recv();
        for mut c in listener.incoming().flatten() {
            if request_line(&c).is_none() { continue; }
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, &url, &card, clock);
    let album = || Fetch::Album("al".into(), None);
    s.play_later(album(), false);
    s.play(vec![songs[1].clone()], 0, false, None);
    // Asked after the first press: once these songs are in, the first press has its own too.
    s.enqueue_later(album(), false);
    answer.send(()).unwrap();
    let core = s.core.clone();
    assert!(!time.clock.hang_while(move || core.session.playlist(|p| p.len()) != 3, nori_testdir::STUCK).held(), "the album is added");
    caught_up(&s);
    let ids: Vec<String> = s.core.session.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect());
    s.close();
    assert_eq!(ids, ["b", "x", "y"]);
}

/// A radio from the song playing goes on with it where it is; only the songs after it change.
#[test]
fn a_radio_from_the_song_playing_keeps_it_playing() {
    let dir = nori_testdir::TempDir::new("host-radio");
    let url = answering_server(r#"{"subsonic-response":{"status":"ok","version":"1.16.1","similarSongs":{"song":[{"id":"b","title":"b","duration":1,"suffix":"wav"},{"id":"c","title":"c","duration":1,"suffix":"wav"}]}}}"#);
    let (card, clock) = (Card::new(), Virtual::default());
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let (s, songs) = session_of_songs(&dir, &url, &card, clock);
    let a = Song { duration: 6, ..songs[0].clone() };
    let path = s.store.as_ref().expect("a store").download_path(&s.core.download_name(&ItemKey::own("a")));
    std::fs::write(path, wav(44_100, &sine(44_100, 220.0, 6.0, 16_000.0))).unwrap();
    s.core.session.register(vec![a.clone()]);
    s.play(vec![a], 0, false, None);
    assert!(time.until(Duration::from_secs(5), || card.secs() >= 2.0), "a plays");
    s.play_later(Fetch::Radio("a".into(), None), false);
    // The answer comes on the network's own time, with the card's clock held.
    let core = s.core.clone();
    assert!(!time.clock.hang_while(move || core.session.playlist(|p| p.len()) != 3, nori_testdir::STUCK).held(), "the radio is queued");
    assert!(time.until(Duration::from_secs(10), || (card.last_second_hz() - 440.0).abs() <= 1.0), "b follows a");
    let heard = card.secs();
    // The radio's songs come in any order.
    let before_b = s.core.session.playlist(|p| p.ids().iter().position(|k| k.id == "b")).expect("b is queued") as f64 - 1.0;
    s.close();
    assert!(heard < 7.5 + before_b, "a played once, not again from its start: {heard:.1} s before b's first second");
}

/// A session open on `open` of the `saved` profiles, over four one-second songs of `source`, kept as
/// downloads under `dir`.
fn session_of_saved(dir: &nori_testdir::TempDir, saved: Vec<SavedServer>, open: &str, source: Option<&str>, card: &Card, clock: Virtual) -> (Session, Vec<Song>) {
    let prefs = nori_core::settings_store::Settings::new();
    let mut p = prefs.open(&db_path(dir.path())).unwrap();
    p.remote_control = false;
    p.auto_fill = None;
    p.auto_mix = nori_core::settings::AutoMixMode::Off;
    p.active_server_id = open.into();
    p.servers = saved;
    let profile = p.active_server().cloned().expect("saved");
    prefs.put(p);
    let queue = Arc::new(nori_core::queue::Session::new(prefs));
    let s = Session::open_on(test_open(queue, dir.path(), profile, Box::new(card.clone())), clock).unwrap();
    let songs: Vec<Song> = ["a", "b", "c", "d"].into_iter().map(|id| Song { id: id.into(), title: id.into(), duration: 1, suffix: "wav".into(), source: source.map(str::to_string), ..Default::default() }).collect();
    keep_downloads(&s, &songs);
    s.core.session.register(songs.clone());
    (s, songs)
}

/// A saved profile signed in to again, or a profile put into a group, reaches the open session in place
/// where it is the profile open or one of its members: the music plays on, without a gap, and the
/// account or member is as saved now. Any other profile leaves the session as it was.
#[test]
fn a_profile_saved_is_taken_in_place_playing_on() {
    let server = |id: &str| SavedServer { id: id.into(), url: format!("http://{}", super::patient::nowhere()), user: id.into(), password: "pw".into(), ..Default::default() };
    let group = SavedServer { id: "g".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["a".into()], ..Default::default() };
    // (profile open, its songs' source, the profiles saved again: each with whether it reaches the session)
    type Case<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, bool)]);
    let cases: [Case; 4] = [
        ("a", None, &[("a", true)]),
        ("g", Some("a"), &[("a", true), ("c", true)]),
        ("b", None, &[("a", false)]),
        ("h", Some("b"), &[("a", false), ("c", false)]),
    ];
    for (open, source, saved) in cases {
        let dir = nori_testdir::TempDir::new("host-saved-in-place");
        let other_group = SavedServer { id: "h".into(), members: vec!["b".into()], ..group.clone() };
        let (card, clock) = (Card::new(), Virtual::default());
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let (s, songs) = session_of_saved(&dir, vec![group.clone(), other_group, server("a"), server("b")], open, source, &card, clock);
        s.play(songs.clone(), 0, false, None);
        assert!(time.until(Duration::from_secs(2), || card.secs() >= 0.5), "{open}: plays");
        let settings = s.core.session.settings.clone();
        for (id, reaches) in saved {
            let list = |p: &nori_core::settings::StoredPrefs| nori_core::settings::ServerList { servers: p.servers.clone(), active_server_id: p.active_server_id.clone() };
            let prefs = settings.current().unwrap();
            let after = nori_core::settings::servers_signed_in(list(&prefs), SavedServer { password: "new".into(), ..server(id) }, nori_core::settings::SignIn::Edited);
            // A new profile, c, goes into group g.
            let into = nori_core::settings::ProfilePlace::Group { group: "g".into(), before: None };
            let after = if *id == "c" { nori_core::settings::servers_profile_placed(after, "c".into(), into, Vec::new()).unwrap() } else { after };
            settings.put(nori_core::settings::StoredPrefs { servers: after.servers, active_server_id: after.active_server_id, ..prefs });
            let before = (card.secs(), s.client.in_source(&Some((*id).into())).ok());
            assert_eq!(s.profile_saved(id), *reaches, "{open} open, {id} saved");
            assert!(time.until(Duration::from_secs(1), || card.secs() >= before.0 + 0.5), "{open} open, {id} saved: the music goes on");
            let now = s.client.in_source(&Some((*id).into())).ok();
            if *reaches && *id != open {
                assert!(now.as_ref().is_some_and(|c| before.1.as_ref().is_none_or(|b| !Arc::ptr_eq(b, c))), "{open} open, {id} saved: the member as saved now");
            }
            if !*reaches {
                assert_eq!(now.is_some(), before.1.is_some(), "{open} open, {id} saved: untouched");
            }
        }
        assert_eq!(settings.current().unwrap().active_server_id, open, "still in use");
        assert!(s.engine.status().state == State::Playing, "{open}: playing");
        s.close();
    }
}

/// A download of more than 200 songs waits for the user's answer: no queues nothing, yes all of them.
#[test]
fn a_big_download_waits_for_the_users_yes() {
    let dir = nori_testdir::TempDir::new("host-ask");
    let url = playlist_server(&["b"]);
    let (s, _) = session_of_songs(&dir, &url, &Card::new(), Virtual::default());
    let many: Vec<Song> = (0..201).map(|i| Song { id: format!("m{i}"), duration: 1, ..Default::default() }).collect();
    let pending = || s.core.download_counts().pending;
    s.download(many.clone());
    assert_eq!(pending(), 0, "asked first");
    let first = s.download_asked.lock().as_ref().unwrap().id;
    s.download_answered(first, false);
    s.download_answered(first, true);
    assert_eq!(pending(), 0, "no is the answer to that ask");
    s.download(many);
    let next = s.download_asked.lock().as_ref().unwrap().id;
    s.download_answered(next, true);
    assert_eq!(pending(), 201);
}

/// Mobile data is asked about whatever is downloaded over it, a big download saying its size too.
#[test]
fn mobile_data_is_asked_about_before_a_download() {
    let big = nori_core::transfers::DownloadAsk { songs: 300, bytes: 1, free_bytes: None, fits: true };
    assert!(download_question(1, None, false).is_none());
    assert!(matches!(download_question(1, Some(big.clone()), false), Some(Said::DownloadAsk(1, _))));
    assert!(matches!(download_question(1, None, true), Some(Said::DownloadMobile(1, None))));
    assert!(matches!(download_question(1, Some(big), true), Some(Said::DownloadMobile(1, Some(_)))));
}

/// Stop takes the songs it names out of the queue and Stop all every one left.
#[test]
fn stopped_downloads_leave_the_queue() {
    let dir = nori_testdir::TempDir::new("host-stop");
    let url = playlist_server(&["b"]);
    let (s, _) = session_of_songs(&dir, &url, &Card::new(), Virtual::default());
    let songs: Vec<Song> = (0..3).map(|i| Song { id: format!("s{i}"), duration: 1, ..Default::default() }).collect();
    let unfinished = || s.core.download_ids(false).unwrap().len();
    s.download(songs);
    assert_eq!(unfinished(), 3);
    s.downloads_stop(&[nori_core::ItemKey { source: None, id: "s1".into() }]);
    assert_eq!(unfinished(), 2);
    // A song saved while its lyrics are still looked for is kept.
    let saved = nori_core::ItemKey { source: None, id: "s0".into() };
    s.core.download_settle(vec![saved.clone()], vec![true]).unwrap();
    s.downloads_stop(std::slice::from_ref(&saved));
    assert_eq!(s.core.transfers().held().state(&saved), nori_core::transfers::HeldState::Done);
    s.downloads_stop_all();
    assert_eq!(unfinished(), 0);
}

/// A door to the network that is there or not.
struct Roaming(Arc<super::patient::Patient>, std::sync::atomic::AtomicBool);

impl Roaming {
    fn gone(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Transport for Roaming {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<nori_core::transport::TransportResponse, TransportError> {
        self.0.get(url, timeout_ms).await
    }

    async fn send(&self, e: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, TransportError> {
        self.0.send(e).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        self.0.network()
    }
}

impl ByteSource for Roaming {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        if self.gone() { Err("no route to host".into()) } else { self.0.open(url, from) }
    }

    fn network_gone(&self, _url: &str) -> bool {
        self.gone()
    }
}

/// With no network the queue waits for one, said so once and still from then on; the network's return brings
/// the songs and says the work goes on. Stop all leaves nothing waiting.
#[test]
fn downloads_wait_for_the_network_and_say_so() {
    let dir = nori_testdir::TempDir::new("host-roaming");
    let prefs = nori_core::settings_store::Settings::new();
    prefs.open(&db_path(dir.path())).unwrap();
    let queue = Arc::new(nori_core::queue::Session::new(prefs));
    let profile = SavedServer { id: "test".into(), url: playlist_server(&["b"]), user: "ann".into(), password: "pw".into(), ..Default::default() };
    let net = Arc::new(Roaming(super::patient::Patient::new(), true.into()));
    let working = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let heard = working.clone();
    let out: Out = Arc::new(move |said| {
        if matches!(said, Said::Working) {
            heard.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let s = Session::open_on(Open { http: net.clone(), out, ..test_open(queue, dir.path(), profile, Box::new(Card::new())) }, Virtual::default()).unwrap();
    let songs: Vec<Song> = (0..9).map(|i| Song { id: format!("s{i}"), duration: 1, ..Default::default() }).collect();
    let d = s.downloader.as_ref().unwrap();
    s.download(songs.clone());
    d.wait();
    assert!(s.progress().is_some_and(|p| p.held()), "{:?}", s.progress());
    let counts = s.core.download_queue_counts().unwrap();
    assert_eq!((counts.waiting, counts.failed), (9, 0));
    s.downloads_stop_all();
    assert_eq!(s.progress(), None, "nothing waits once stopped");

    s.download(songs);
    d.wait();
    assert!(s.progress().is_some_and(|p| p.held()));
    let said = working.load(std::sync::atomic::Ordering::SeqCst);
    net.1.store(false, std::sync::atomic::Ordering::SeqCst);
    s.network_back();
    assert_eq!(working.load(std::sync::atomic::Ordering::SeqCst), said + 1, "the clients follow them again");
    d.wait();
    assert!(!s.progress().is_some_and(|p| p.held()));
    let counts = s.core.download_queue_counts().unwrap();
    assert_eq!((counts.waiting, counts.failed), (0, 9), "each reached the server, which has none of them");
    s.network_back();
    assert_eq!(working.load(std::sync::atomic::Ordering::SeqCst), said + 1, "nothing waits, nothing is said");
}
