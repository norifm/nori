//! The engine run by its caller on one thread, as the web runs it: no thread of its own, its songs'
//! bytes pushed as the platform's requests answer, the caller turning it when its timer is due and
//! pulling the card.

use nori_player::key::ItemKey;
use crate::common;

use std::io::Read;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use common::card::Card;
use common::{Device, Virtual};
use nori_engine::{Body, ByteSource, Config, Engine, Filling, Library, Located, Next, OpenError, Settings, SharedQueue, Source, State};
use nori_player::sim;
use nori_player::transitions::WindowSong;
use parking_lot::Mutex;

const RATE: u32 = 44_100;
const SECS: f64 = 3.0;

/// Takes every loader's fetching, for the test to answer as its network.
#[derive(Default)]
struct Pushes(Mutex<Vec<Filling>>);

impl ByteSource for Pushes {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        unreachable!("nothing blocks where the engine is driven")
    }

    fn push(&self, fill: Filling) -> Option<Filling> {
        self.0.lock().push(fill);
        None
    }
}

struct Songs {
    bytes: Arc<Pushes>,
}

impl Library for Songs {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        Ok(Located { source: Source::Url { url: id.into(), bytes: self.bytes.clone() }, hint: Some("wav".into()), duration_ms: Some((SECS * 1000.0) as i64), estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: (SECS * 1000.0) as i64, ..Default::default() }
    }
}

/// Answers each request with `songs[url]`, `chunk` bytes per step; drops fetchings that stopped.
fn answer(fills: &mut Vec<Filling>, songs: &[(&str, &[u8])], chunk: usize) {
    fills.retain_mut(|f| {
        let song = songs.iter().find(|(id, _)| *id == f.url()).expect("a song of the test's").1;
        match f.poll_next(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Next::Open(from)) => {
                f.opened(from, Ok((from, Some(song.len() as u64))));
                true
            }
            Poll::Ready(Next::Read(from)) => {
                let end = (from as usize + chunk).min(song.len());
                f.took(from, Ok(&song[from as usize..end]));
                true
            }
            Poll::Ready(Next::Stop) => false,
            Poll::Ready(Next::Wait) | Poll::Pending => true,
        }
    });
}

#[test]
fn a_driven_engine_plays_songs_as_their_bytes_come() {
    let (a, b) = (common::sine(RATE, 440.0, SECS, 8000.0), common::sine(RATE, 660.0, SECS, 8000.0));
    let (wav_a, wav_b) = (common::wav(RATE, &a), common::wav(RATE, &b));
    let songs: [(&str, &[u8]); 2] = [("a", &wav_a), ("b", &wav_b)];
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let (clock, card, bytes) = (Virtual::default(), Card::new(), Arc::new(Pushes::default()));
    let (engine, mut driven) = Engine::driven(Songs { bytes: bytes.clone() }, sim::App::new(), queue, Box::new(card.clone()), Config::default(), clock.clone(), || {}, |_| {});
    engine.play_at(0, 0);
    let mut fills = Vec::new();
    let mut turns = 0;
    let mut beside = None;
    while card.secs() < 2.0 * SECS && clock.now_ns() < 20_000_000_000 {
        fills.append(&mut bytes.0.lock());
        // A 64 kB answer each turn: a few turns per second of music.
        answer(&mut fills, &songs, 64 * 1024);
        let wake = driven.turn().expect("the engine runs");
        turns += 1;
        // Read beside the player once all of it is here, which takes nothing from what is played.
        beside = beside.or_else(|| {
            let mut held = Vec::new();
            driven.held(&ItemKey::own("a"))?.read_to_end(&mut held).unwrap();
            Some((turns, held))
        });
        let pull = card.pull.lock().due_ns();
        let at = wake.map_or(pull, |ms| (clock.now_ns() + ms * 1_000_000).min(pull));
        clock.move_to(at);
        if at >= pull {
            card.pull.lock().tick(at);
        }
    }
    let heard: Vec<f32> = card.heard.lock().clone();
    let want: Vec<f32> = a.iter().chain(&b).map(|&v| v as f32 / 32768.0).collect();
    assert_eq!(heard.len(), want.len(), "both songs whole, after {turns} turns");
    assert!(heard.iter().zip(&want).all(|(h, w)| (h - w).abs() < 1e-4), "the songs as they are, gaplessly");
    assert_eq!(card.pull.lock().dry, 0, "the card never ran dry");
    let (turn, held) = beside.expect("the first song is held while it plays");
    assert!(turn > 1 && held == wav_a, "whole, from turn {turn} on");
}

/// A queue refresh behind a jump in the same turn must not hide a replacement at the same index.
#[test]
fn an_edit_after_a_jump_still_reports_the_new_entry() {
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("a"); 2], Some(0), false, 0);
    let seqs = queue.0.lock().seqs().clone();
    let songs = Songs { bytes: Arc::default() };
    let said = Arc::new(Mutex::new(Vec::new()));
    let heard = said.clone();
    let (engine, mut driven) = Engine::driven(songs, sim::App::new(), queue.clone(), Box::new(Card::new()), Config::default(), Virtual::default(), || {}, move |event| {
        if let nori_engine::Event::Song { seq, .. } = event {
            heard.lock().push(seq);
        }
    });
    engine.play_at(0, 0);
    driven.turn();
    assert_eq!(engine.status().seq, Some(seqs[0]));
    queue.0.lock().remove(0, 1);
    engine.queue_changed();
    // A skip with no fade lands immediately, before the next refresh in the same turn.
    engine.skip_to(0, 0);
    engine.queue_changed();
    driven.turn();
    assert_eq!(engine.status().seq, Some(seqs[1]));
    assert_eq!(*said.lock(), [Some(seqs[0]), Some(seqs[1])]);
}

/// A press shows in the status before the engine takes it: read at once (a device answering a
/// transfer right after it was handed the music), the status says what was asked, not what was.
#[test]
fn a_press_shows_in_the_status_before_the_engine_takes_it() {
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let (clock, card, bytes) = (Virtual::default(), Card::new(), Arc::new(Pushes::default()));
    let (engine, mut driven) = Engine::driven(Songs { bytes }, sim::App::new(), queue, Box::new(card), Config::default(), clock, || {}, |_| {});
    let shown = |e: &Engine| e.status_with(|s| (s.state, s.index, s.position_ms));
    engine.play_at(1, 2_000);
    assert_eq!(shown(&engine), (State::Playing, Some(1), 2_000), "played");
    assert!(!engine.status().runs_now(), "the Jam must not start the new song on the press");
    driven.turn();
    engine.pause();
    assert_eq!(shown(&engine).0, State::Paused, "paused");
    engine.go_to(0, 500);
    assert_eq!(shown(&engine), (State::Paused, Some(0), 500), "moved, still paused");
    engine.play();
    assert_eq!(shown(&engine).0, State::Playing, "played again");
    driven.turn();
    assert_eq!(shown(&engine).1, Some(0), "the engine took them all");
}

/// Faded out by a pause, then played and moved twice in one turn (play opening the place chosen while
/// paused, then a seek): the music comes back up, not silent at the pause's level.
#[test]
fn played_and_moved_at_once_after_a_faded_pause_is_heard() {
    let a = common::sine(RATE, 440.0, SECS, 8000.0);
    let wav_a = common::wav(RATE, &a);
    let songs: [(&str, &[u8]); 1] = [("a", &wav_a)];
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
    let (clock, card, bytes) = (Virtual::default(), Card::new(), Arc::new(Pushes::default()));
    let (engine, mut driven) = Engine::driven(Songs { bytes: bytes.clone() }, sim::App::new(), queue, Box::new(card.clone()), Config::default(), clock.clone(), || {}, |_| {});
    let mut fills = Vec::new();
    let mut drive = |ms: i64| {
        let end = clock.now_ns() + ms * 1_000_000;
        while clock.now_ns() < end {
            fills.append(&mut bytes.0.lock());
            answer(&mut fills, &songs, 64 * 1024);
            let wake = driven.turn().expect("the engine runs");
            let pull = card.pull.lock().due_ns();
            let at = wake.map_or(pull, |ms| (clock.now_ns() + ms * 1_000_000).min(pull)).min(end);
            clock.move_to(at);
            if at >= pull {
                card.pull.lock().tick(at);
            }
        }
    };
    engine.set_settings(Settings { fade_ms: 200, ..Settings::default() });
    engine.play_at(0, 0);
    drive(500);
    engine.pause();
    drive(1_000);
    assert_eq!(engine.status().state, State::Paused);
    engine.set_settings(Settings::default());
    engine.go_to(0, 1_000);
    drive(100);
    let from = card.heard.lock().len();
    engine.play();
    engine.seek(2_000);
    drive(500);
    let heard = card.heard.lock()[from..].to_vec();
    let loudest = heard.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(heard.len() > RATE as usize / 4 && loudest > 0.1, "{} samples heard, the loudest {loudest}", heard.len());
}

/// A refill can land between a press and the worker's next turn. Only a newer Next may play it.
#[cfg(feature = "core")]
#[test]
fn only_a_newer_next_can_skip_after_an_interruption() {
    use nori_core::{autofill::FillNext, queue::Session, Song};
    use nori_player::focus::Focus;
    let mut skipped = Vec::new();
    for action in ["pause", "again", "sleep", "call", "loss", "duck"] {
        let session = Arc::new(Session::default());
        session.set(vec![ItemKey::own("last")], Some(0), false, None);
        let queue = nori_engine::core::CoreQueue(session.clone());
        let songs = Songs { bytes: Arc::default() };
        let (engine, mut driven) = Engine::driven(songs, sim::App::new(), queue, Box::new(Card::new()), Config::default(), Virtual::default(), || {}, |_| {});
        engine.play_at(0, 0);
        driven.turn();
        if matches!(action, "call" | "loss" | "duck") {
            engine.pause_now();
            driven.turn();
        }
        assert_eq!(session.autofill_next(), FillNext::Fetch);
        let end = session.queue_end();
        match action {
            "pause" => engine.pause(),
            "again" => {
                engine.pause_now();
                assert_eq!(session.autofill_next(), FillNext::Wait);
                driven.turn();
            }
            "sleep" => engine.pause_at_end(true),
            _ => {
                engine.focus(match action { "call" => Focus::LostTransient, "loss" => Focus::Lost, _ => Focus::Duck });
                driven.turn();
            }
        }
        let mut fresh = vec![Song::only_key(ItemKey::own("new"))];
        if session.append_refill(&end, &mut fresh, None).unwrap().1 {
            skipped.push(action);
        }
    }
    assert_eq!(skipped, ["again", "duck"]);
}
