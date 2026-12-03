//! The deciders point over the test plugin: each decider hands it nori's answer, takes its own only
//! where nori's check lets it, and keeps nori's past the budget.

use crate::common;

use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Instant;

use nori_model::deciders::{ButtonAct, Deciders, Focus, FocusAct, Press, Shown};
use nori_model::Song;
use nori_net::transport::{Exchange, Network, Transport, TransportError, TransportResponse};
use nori_player::outputs::OutputPort;
use nori_plugins::testing::FIXTURE;
use nori_tasks::Tasks;
use nori_testdir::STUCK;

fn song(id: &str, title: &str) -> Song {
    Song { id: id.into(), title: title.into(), artist: "A".into(), ..Default::default() }
}

fn anything<T: ?Sized>(_: &T) -> bool {
    true
}

#[test]
fn deciders_answer_for_what_they_mark_and_leave_the_rest_to_nori() {
    let dir = nori_testdir::TempDir::new("plugins-deciders");
    let (plugins, side) = common::plugged(&dir, "");
    assert!(plugins.deciding());

    let marked = [song("a", "x"), song("b", "fixture shuffle"), song("c", "y")];
    assert_eq!(plugins.shuffle(&marked, &[1, 0, 2], &|o| anything(o)), Some(vec![1, 2, 0]));
    assert_eq!(plugins.shuffle(&marked, &[1, 0, 2], &|o| o[0] == 0), None, "refused by nori's check");
    assert_eq!(plugins.shuffle(&[song("a", "x"), song("b", "y")], &[0, 1], &|o| anything(o)), None);

    assert_eq!(plugins.leveling(&song("l", "fixture level"), -2.0, &|_| true), Some(-5.0));
    assert_eq!(plugins.leveling(&song("l", "fixture loud"), -2.0, &|db| db < 6.0), None);
    assert_eq!(plugins.sound_profile(OutputPort::Other, "fixture output", "", &|n| n == "Fixture").as_deref(), Some("Fixture"));
    assert_eq!(plugins.sound_profile(OutputPort::Other, "fixture output", "", &|n| n.is_empty()), None);

    let nori = Shown { title: "t".into(), artist: "A".into(), album: "B".into() };
    assert_eq!(plugins.now_playing(&song("n", "fixture shown"), &nori, &|_| true), Some(Shown { title: "Shown by the fixture".into(), ..nori.clone() }));
    assert_eq!(plugins.now_playing(&song("n", "other"), &nori, &|_| true), None);

    assert_eq!(plugins.media_button(Press::Triple, ButtonAct::Previous), Some(ButtonAct::PlayPause));
    assert_eq!(plugins.media_button(Press::Next, ButtonAct::Next), None);
    assert_eq!(plugins.media_button(Press::Long, ButtonAct::Nothing), Some(ButtonAct::Nothing), "its own action instead");
    // Calls run in order: once one after the action is answered, the action has run.
    assert_eq!(nori_tasks::block_on(plugins.worker(FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1));
    assert!(side.notices.lock().unwrap().iter().any(|(w, _)| w == "pressed"), "its action ran");
    assert_eq!(plugins.audio_focus(Focus::Duck, FocusAct::Duck), Some(FocusAct::Pause));
    assert_eq!(plugins.audio_focus(Focus::Lost, FocusAct::Pause), None);

    let nori_look = [0xFFF3_F2F6, 0xFFFD_FDFE, 0xFF26_262A, 0xFFB1_4C66, 0xFF2C_7F8F];
    assert_eq!(plugins.look(Some(0x12_3456), true, nori_look, &|_| true), Some([0xFF0B_0D11, 0xFF16_181C, 0xFFEB_EDEF, 0xFF7F_B0E0, 0xFF9A_9FA6]));
    assert_eq!(plugins.look(Some(0x12_3456), false, nori_look, &|_| true), None);

    let fill = [song("q1", "x"), song("q2", "fixture fill")];
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(nori_tasks::block_on(plugins.autofill(&fill, &ids(&["n1"]), 15)), Some(ids(&["fx-1", "q2", "fx-2"])));
    assert_eq!(nori_tasks::block_on(plugins.autofill(&fill[..1], &ids(&["n1"]), 15)), None);
    assert_eq!(nori_tasks::block_on(plugins.queue_ended(Some(&song("e", "fixture end")))), Some(ids(&["fx-end"])));

    plugins.turn(FIXTURE.into(), false);
    assert!(!plugins.deciding(), "off: nothing is asked");
}

/// Holds the plugin's request to `/held` until the test lets it go; answers any other at once.
#[derive(Default)]
struct Held {
    /// Asked, let go.
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Held {
    fn set(&self, f: impl FnOnce(&mut (bool, bool))) {
        f(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }

    fn until(&self, done: impl Fn(&(bool, bool)) -> bool) {
        let (state, _) = self.changed.wait_timeout_while(self.state.lock().unwrap(), STUCK, |s| !done(s)).unwrap();
        assert!(done(&state), "stuck");
    }

    /// Asked, waits until let go, however long: the plugin's call never ends on the test's deadline.
    fn hold(&self) {
        self.set(|s| s.0 = true);
        drop(self.changed.wait_while(self.state.lock().unwrap(), |s| !s.1).unwrap());
    }
}

#[async_trait::async_trait]
impl Transport for Held {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        if url.ends_with("/held") {
            self.hold();
        }
        Ok(TransportResponse { status: 200, body: Vec::new(), headers: Vec::new() })
    }
    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(e.url, e.timeout_ms).await
    }
    fn address_changed(&self) {}
    fn network(&self) -> Network {
        Network::Unmetered
    }
}

#[test]
fn a_decider_past_its_budget_keeps_noris_answer() {
    let dir = nori_testdir::TempDir::new("plugins-deciders-slow");
    let clock = Arc::new(nori_tasks::Native::simulated("plugins-deciders-clock", 0).unwrap());
    let (plugins, _) = common::plugged_on(&dir, "", clock.clone());
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    let (tx, leveled) = mpsc::channel();
    let asking = plugins.clone();
    std::thread::spawn(move || tx.send(asking.leveling(&song("h", "fixture held"), -2.0, &|_| true)));
    // The plugin is answering, so its budget has begun.
    held.until(|s| s.0);
    clock.pass(nori_time::Duration::from_secs(1));
    assert_eq!(leveled.recv_timeout(STUCK), Ok(None), "nori's answer while the plugin's is still held");
    held.set(|s| s.1 = true);
    assert_eq!(plugins.leveling(&song("l", "fixture level"), -2.0, &|_| true), Some(-5.0), "its late answer dropped, it answers the next");
}

/// The caller keeps its budget itself: the plugin host's executor, held busy (compiling a plugin, a
/// device's retry), never keeps a decision past it.
#[test]
fn a_decider_past_its_budget_keeps_noris_answer_while_the_host_is_busy() {
    let dir = nori_testdir::TempDir::new("plugins-deciders-busy");
    let host = Arc::new(nori_tasks::Native::new("plugins-deciders-busy").unwrap());
    let (plugins, _) = common::plugged_on(&dir, "", host.clone());
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    let (busy, (free, freed)) = (Arc::new(Held::default()), mpsc::channel::<()>());
    let holding = busy.clone();
    host.spawn(Box::pin(async move {
        holding.set(|s| s.0 = true);
        let _ = freed.recv();
    }));
    busy.until(|s| s.0);
    let (tx, leveled) = mpsc::channel();
    let asking = plugins.clone();
    std::thread::spawn(move || {
        let at = Instant::now();
        tx.send((asking.leveling(&song("h", "fixture held"), -2.0, &|_| true), at.elapsed()))
    });
    let (answer, took) = leveled.recv_timeout(STUCK).expect("an answer within the budget");
    assert_eq!(answer, None, "nori's answer while the host and the plugin are busy");
    assert!(took >= LEVELING_BUDGET, "given at the budget's end, not as the plugin failed: {took:?}");
    drop(free);
    held.set(|s| s.1 = true);
    assert_eq!(nori_tasks::block_on(plugins.worker(FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1), "the plugin goes on");
}

/// Leveling's budget (deciders.rs).
const LEVELING_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

/// A decider whose plugin is still being compiled keeps nori's answer: nothing it asks for waits for the
/// compile. Its wasm is a pipe the test holds the plugin back with.
#[cfg(unix)]
#[test]
fn a_decider_still_being_compiled_keeps_noris_answer() {
    use std::io::Write;
    let dir = nori_testdir::TempDir::new("plugins-deciders-compiling");
    let (plugins, _) = common::plugged_on(&dir, "", Arc::new(nori_tasks::Native::new("plugins-deciders-compiling").unwrap()));
    // Its first instance made, so nothing of it reads the wasm again.
    assert_eq!(nori_tasks::block_on(plugins.worker(FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1));
    plugins.turn(FIXTURE.into(), false);
    let folder = dir.path().join(FIXTURE);
    let wasm = std::fs::read(folder.join("plugin.wasm")).unwrap();
    for f in std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()) {
        if f == "plugin.wasm" || f.starts_with("compiled") {
            std::fs::remove_file(folder.join(f)).unwrap();
        }
    }
    assert!(std::process::Command::new("mkfifo").arg(folder.join("plugin.wasm")).status().unwrap().success());
    let turning = plugins.clone();
    let on = std::thread::spawn(move || turning.turn(FIXTURE.into(), true));
    // Opens once the compile reads it.
    let mut compiling = std::fs::File::options().write(true).open(folder.join("plugin.wasm")).unwrap();
    let (tx, leveled) = mpsc::channel();
    let asking = plugins.clone();
    std::thread::spawn(move || tx.send(asking.leveling(&song("l", "fixture level"), -2.0, &|_| true)));
    assert_eq!(leveled.recv_timeout(STUCK), Ok(None), "nori's answer while the plugin compiles");
    compiling.write_all(&wasm).unwrap();
    drop(compiling);
    on.join().unwrap();
    assert_eq!(nori_tasks::block_on(plugins.worker(FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1), "compiled, it answers");
}

/// What a decider's call costs, from nori's side: a short one (the song shown) and a shuffle of a
/// thousand songs, which lowers every song into the plugin. `cargo test --release -p nori-plugins --test
/// deciders decider_calls_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn decider_calls_cost() {
    let dir = nori_testdir::TempDir::new("plugins-deciders-cost");
    let (plugins, _) = common::plugged(&dir, "");
    let nori = Shown { title: "t".into(), artist: "A".into(), album: "B".into() };
    let shown = song("n", "fixture shown");
    let calls = 2_000;
    let at = Instant::now();
    for _ in 0..calls {
        assert!(plugins.now_playing(&shown, &nori, &|_| true).is_some());
    }
    println!("now playing: {:.1} µs a call", at.elapsed().as_secs_f64() * 1e6 / calls as f64);
    let mut queue: Vec<Song> = (0..1_000).map(|i| Song { album: format!("Album {}", i / 10), duration: 200, ..song(&format!("song-{i}"), &format!("Title {i}")) }).collect();
    queue[0].title = "fixture shuffle".into();
    let order: Vec<u32> = (0..1_000).collect();
    let rounds = 50;
    let at = Instant::now();
    for _ in 0..rounds {
        assert!(plugins.shuffle(&queue, &order, &|_| true).is_some());
    }
    println!("shuffle of 1000 songs: {:.2} ms a call", at.elapsed().as_secs_f64() * 1e3 / rounds as f64);
}
