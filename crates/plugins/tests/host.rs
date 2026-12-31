//! The host over a real plugin (fixture/, built to wasm by nori_plugins::testing): installing, its sound stage and
//! the state nori keeps of it, its lifecycle's overrides and HTTP, and refusing what it can't link.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use nori_model::companions::Companions;
use nori_net::transport::{Exchange, HttpHeader, HttpMethod, Network, Transport, TransportError, TransportResponse};
use nori_plugins::testing::{fixture, FIXTURE, SECOND};
use nori_plugins::{LastExit, Looked, Plugins, Refusal, SafeStart, Side, Stopped, Value};

nori_testdir::count_allocations!();

/// Answers each URL it serves with its body, any other with 200 "ok", noting each URL. A `/together/`
/// URL is answered only once both requests are in flight. Yield like the platform HTTP clients.
#[derive(Default)]
struct Web {
    asked: Mutex<Vec<String>>,
    serves: Mutex<Vec<(String, Vec<u8>)>>,
    together: (Mutex<Vec<std::thread::ThreadId>>, nori_tasks::Notify),
    panic_on_get: bool,
    /// The requests sent with a method and body of their own.
    sent: Mutex<Vec<Exchange>>,
    /// Run once, when a package is first asked for.
    on_package: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl Transport for Web {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        self.asked.lock().unwrap().push(url.clone());
        assert!(!self.panic_on_get, "host panicked during startup");
        if url.ends_with(".noriplugin") {
            let hook = self.on_package.lock().unwrap().take();
            hook.into_iter().for_each(|run| run());
        }
        if let Some(name) = url.split("/together/").nth(1) {
            let (waiting, both) = &self.together;
            waiting.lock().unwrap().push(std::thread::current().id());
            both.notify();
            both.until(|| waiting.lock().unwrap().len() >= 2).await;
            return Ok(TransportResponse { status: 200, body: name.as_bytes().to_vec(), headers: Vec::new() });
        }
        let body = self.serves.lock().unwrap().iter().find(|(u, _)| *u == url).map_or(b"ok".to_vec(), |(_, b)| b.clone());
        Ok(TransportResponse { status: 200, body, headers: Vec::new() })
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        if e.url.ends_with("/put") {
            self.sent.lock().unwrap().push(e);
            return Ok(TransportResponse { status: 204, body: Vec::new(), headers: vec![HttpHeader { name: "etag".into(), value: "\"7\"".into() }] });
        }
        self.get(e.url, e.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}

/// What a test hears with, called with a plugin's id.
type Told = Box<dyn Fn(&str) + Send>;

#[derive(Default)]
struct Session {
    web: Arc<Web>,
    /// Notices shown: words and args.
    notices: Mutex<Vec<(String, Vec<String>)>>,
    laid: Mutex<Vec<String>>,
    /// Told each time a plugin's layer is laid again, as what then asks the plugin something.
    on_laid: Mutex<Option<Told>>,
    all_off: Mutex<bool>,
    last_exit: Option<nori_plugins::LastExit>,
    asks_before_updates: bool,
}

impl Side for Session {
    fn stored(&self, _: &str) -> Option<Value> {
        None
    }
    fn effective(&self, _: &str) -> Option<Value> {
        None
    }
    fn laid(&self, id: &str) {
        self.laid.lock().unwrap().push(id.to_string());
        if let Some(told) = self.on_laid.lock().unwrap().as_ref() {
            told(id);
        }
    }
    fn status(&self, _: &str, _: &str, _: &str, _: &[String]) {}
    fn shown(&self, _: &str, _: &str, _: bool, _: bool) {}
    fn notice(&self, _: &str, _: bool, words: &str, args: &[String]) {
        self.notices.lock().unwrap().push((words.to_string(), args.to_vec()));
    }
    fn all_off(&self) -> bool {
        *self.all_off.lock().unwrap()
    }
    fn last_exit(&self) -> nori_plugins::LastExit {
        self.last_exit.unwrap_or(nori_plugins::LastExit::Unknown)
    }
    fn asks_before_updates(&self) -> bool {
        self.asks_before_updates
    }
}

const ID: &str = FIXTURE;

/// Adds the repo at `url`, which answers an empty index until the test serves its own.
fn add_repo(session: &Session, plugins: &Plugins, url: &str) {
    session.web.serves.lock().unwrap().push((url.into(), br#"{"plugins": []}"#.to_vec()));
    assert!(matches!(nori_tasks::block_on(plugins.add_repo(url.into())), nori_plugins::RepoAdd::Added { .. }));
}

#[test]
fn a_new_install_turns_on_and_an_update_keeps_its_switch() {
    let dir = nori_testdir::TempDir::new("plugins-on");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let enabled = || plugins.installed().iter().map(|i| (i.manifest.id.clone(), i.enabled)).collect::<Vec<_>>();
    let package = fixture("");
    plugins.install(&package).unwrap();
    assert_eq!(enabled(), vec![(ID.to_string(), true)]);
    assert_eq!(plugins.stages().len(), 1, "its stage is in at once");
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    assert!(session.web.asked.lock().unwrap().iter().any(|u| u == "https://allowed.example/a"), "its lifecycle started");
    assert_eq!(allocations(|| assert!(plugins.worker(ID).is_some())), 0, "looking up a running worker copied the install list");

    plugins.install(&package).unwrap();
    assert_eq!(enabled(), vec![(ID.to_string(), true)], "an update of one on");
    plugins.turn(ID.into(), false);
    plugins.install(&package).unwrap();
    assert_eq!(enabled(), vec![(ID.to_string(), false)], "an update of one off");
    assert!(plugins.stages().is_empty());
}

#[test]
fn a_first_start_that_fails_keeps_the_install() {
    let dir = nori_testdir::TempDir::new("plugins-failed-start");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("fails-to-start")).unwrap();
    let worker = plugins.worker(ID).unwrap();
    assert!(worker.provider_info().is_none());
    assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(1))), None, "it never started");
    drop(worker);
    assert_eq!(plugins.installed().iter().map(|i| (i.manifest.id.as_str(), i.enabled)).collect::<Vec<_>>(), vec![(ID, true)]);
    drop(plugins);
    nori_plugins::testing::marks_released(dir.path());
    let again = Plugins::open(dir.path().to_path_buf(), session);
    assert_eq!(again.installed().len(), 1, "kept in the index");
}

/// Two versions of one plugin installed at once, either started first: what nori lists is the version on
/// disk, as the next start reads it.
#[test]
fn two_versions_installed_at_once_list_the_one_installed() {
    let versions = [fixture(""), fixture("rows-only")];
    for first in [0, 1] {
        let dir = nori_testdir::TempDir::new("plugins-two-versions");
        let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
        std::thread::scope(|s| {
            for k in [first, 1 - first] {
                let (plugins, from) = (&plugins, &versions[k]);
                s.spawn(move || plugins.install(from).unwrap());
            }
        });
        let listed = plugins.installed().into_iter().map(|i| i.manifest).collect::<Vec<_>>();
        let on_disk = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default())).installed().into_iter().map(|i| i.manifest).collect::<Vec<_>>();
        assert_eq!(listed, on_disk, "{} started first", ["the plain one", "rows-only"][first]);
    }
}

/// A provider that couldn't start (its store unwritable for a moment) is asked its info again: its add
/// form isn't left empty for the instance's life, nor kept waiting behind the plugin's other calls.
#[test]
fn a_provider_that_could_not_start_is_asked_its_info_again() {
    let dir = nori_testdir::TempDir::new("plugins-info-again");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    // Started, so its thread writes nothing more as it ends.
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    plugins.turn(ID.into(), false);
    let store = dir.path().join(ID).join("store");
    std::fs::remove_dir_all(&store).unwrap();
    std::fs::write(&store, b"").unwrap();
    plugins.turn(ID.into(), true);
    let worker = plugins.worker(ID).unwrap();
    assert!(worker.provider_info().is_none(), "its start fails writing its store");
    // The info wait alone can expire while the plugin is still starting.
    assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(()))), None);
    std::fs::remove_file(&store).unwrap();
    assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(1))), Some(1), "it starts now");

    // A call holds its thread in a request.
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    let mut busy = Box::pin(worker.call(|s, p| p.nori_plugin_lifecycle().call_action(s, "put")));
    assert!(std::future::Future::poll(busy.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
    assert_eq!(held.until(|w| w.asked == 1).asked, 1);
    let (reply, answer) = std::sync::mpsc::channel();
    let reading = worker.clone();
    std::thread::spawn(move || reply.send(reading.provider_info().is_none()));
    assert_eq!(answer.recv_timeout(nori_testdir::STUCK), Ok(true), "the empty form while it is busy");

    drop(busy);
    assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(2))), Some(2));
    assert!(worker.provider_info().is_some_and(|said| said.is_some()), "asked again, it answered");
}

/// A provider still starting (compiling after an update, its start on the network) leaves its info
/// unanswered for now: whoever asks (the window drawing the profiles) isn't held until it starts.
#[test]
fn a_provider_still_starting_answers_its_info_later() {
    let dir = nori_testdir::TempDir::new("plugins-info-starting");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    plugins.install(&fixture("")).unwrap();
    let worker = plugins.worker(ID).unwrap();
    assert_eq!(held.until(|w| w.asked == 1).asked, 1, "its start is on the network");
    let (reply, answer) = std::sync::mpsc::channel();
    let reading = worker.clone();
    std::thread::spawn(move || reply.send(reading.provider_info().is_none()));
    assert_eq!(answer.recv_timeout(nori_testdir::STUCK), Ok(true));
    held.release.notify();
    assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(()))), Some(()));
    let info = worker.provider_info().expect("started").expect("the provider answered");
    assert!(matches!(info.identities, Some(nori_plugins::wit::provider::IdentityKind::Channel)));
}

#[test]
fn provider_info_returns_after_a_host_panic() {
    let dir = nori_testdir::TempDir::new("plugins-start-panic");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    let web = Arc::new(Web { panic_on_get: true, ..Web::default() });
    plugins.set_transport(Some(web.clone()));
    plugins.install(&fixture("")).unwrap();
    let worker = plugins.worker(ID).unwrap();
    let (reply, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let empty = worker.provider_info().is_none();
        let stopped = nori_tasks::block_on(worker.call(|_, _| Ok(()))).is_none();
        reply.send(empty && stopped)
    });
    assert_eq!(answer.recv_timeout(nori_testdir::STUCK), Ok(true));
    assert_eq!(*web.asked.lock().unwrap(), ["https://allowed.example/a"]);
}

#[test]
fn a_panic_while_a_worker_started_leaves_the_others_reachable() {
    let dir = nori_testdir::TempDir::new("plugins-workers-poisoned");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    plugins.install(&fixture("")).unwrap();
    nori_plugins::testing::poison_workers(&plugins);
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    plugins.turn(ID.into(), false);
    assert!(plugins.worker(ID).is_none());
}

#[test]
fn a_stage_runs_and_its_state_is_kept() {
    let dir = nori_testdir::TempDir::new("plugins-stage");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    plugins.install(&fixture("")).unwrap();
    plugins.set(ID.into(), "gain".into(), Value::Level(0.25));
    let specs = plugins.stages();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].rows, vec![0.25], "its rows are its inputs");
    let inputs = |rows: Vec<f64>| nori_player::stage::Inputs { rows, around: Default::default(), song: nori_player::stage::no_facts() };
    let mut stage = specs[0].maker.make(48_000, 2, &inputs(specs[0].rows.clone())).unwrap();
    let block = |stage: &mut Box<dyn nori_player::stage::SoundStage>| {
        let mut b = vec![1.0f32; 16];
        stage.process(&mut b);
        b[0]
    };
    assert_eq!(block(&mut stage), 0.25);
    assert_eq!(block(&mut stage), 0.5);
    assert_eq!(block(&mut stage), 0.75);
    stage.inputs(&inputs(vec![1.0]));
    assert_eq!(block(&mut stage), 4.0, "new inputs, the same state");
    stage.reset();
    assert_eq!(block(&mut stage), 1.0, "a reset keeps the inputs");

    // On the audio path, once its buffers have grown, nothing is allocated.
    let mut b = vec![0.1f32; 16_384];
    stage.process(&mut b);
    assert_eq!(allocations(|| for _ in 0..20 {
        stage.process(&mut b);
    }), 0);
}

#[test]
fn requests_started_together_are_on_their_way_at_once() {
    let dir = nori_testdir::TempDir::new("plugins-together");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    plugins.act(ID.into(), "together".into());
    let w = plugins.worker(ID).unwrap();
    let mut worker = None;
    assert!(nori_tasks::block_within(nori_testdir::STUCK, async {
        worker = w.call(|_, _| Ok(std::thread::current().id())).await;
    }));
    let worker = worker.unwrap();
    assert_eq!(*session.web.together.0.lock().unwrap(), [worker, worker]);
    let said = session.notices.lock().unwrap().iter().find(|(w, _)| w == "together").map(|(_, a)| a.clone());
    assert_eq!(said, Some(vec!["200 one|200 two".to_string()]), "each answered, in order, neither waiting on the other");
}

#[test]
fn a_request_never_taken_frees_its_place_when_its_call_ends() {
    let dir = nori_testdir::TempDir::new("plugins-unclaimed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    for _ in 0..20 {
        plugins.act(ID.into(), "unclaimed".into());
    }
    plugins.act(ID.into(), "together".into());
    let w = plugins.worker(ID).unwrap();
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    let said = |what: &str| session.notices.lock().unwrap().iter().filter(|(w, _)| w == what).map(|(_, a)| a.join(" ")).collect::<Vec<_>>();
    assert_eq!(said("unclaimed"), vec!["started"; 20]);
    assert_eq!(said("together"), ["200 one|200 two"]);
}

/// Requests a plugin's start left on their way free their places before its first call.
#[test]
fn requests_left_unclaimed_by_a_start_are_no_first_calls() {
    let dir = nori_testdir::TempDir::new("plugins-start-unclaimed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.set(ID.into(), "start-unclaimed".into(), Value::Switch(true));
    let w = plugins.worker(ID).unwrap();
    // A failed call: the next one makes a fresh instance, whose start leaves every place taken.
    assert_eq!(nori_tasks::block_on(w.call(|_, _| -> wasmtime::Result<()> { Err(wasmtime::Error::msg("failed")) })), None);
    plugins.act(ID.into(), "together".into());
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    let said = session.notices.lock().unwrap().iter().find(|(w, _)| w == "together").map(|(_, a)| a.clone());
    assert_eq!(said, Some(vec!["200 one|200 two".to_string()]));
}

/// A plugin's request goes with its own method, headers and bytes, and its answer's headers come back.
#[test]
fn a_request_keeps_its_method_body_and_answers_headers() {
    let dir = nori_testdir::TempDir::new("plugins-put");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    plugins.act(ID.into(), "put".into());
    let w = plugins.worker(ID).unwrap();
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    let sent = session.web.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].method(), sent[0].payload()), (HttpMethod::Put, Some((&[0u8, 159, 146, 150][..], None))));
    assert_eq!(sent[0].headers.get("content-type").map(String::as_str), Some("application/x-protobuf"));
    let said = session.notices.lock().unwrap().iter().find(|(w, _)| w == "put").map(|(_, a)| a.clone());
    assert_eq!(said, Some(vec!["etag=\"7\"".to_string()]));
}

#[test]
fn its_lifecycle_overrides_and_reaches_only_its_hosts() {
    let dir = nori_testdir::TempDir::new("plugins-lifecycle");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    // New, it is on and starts at once.
    plugins.install(&fixture("")).unwrap();
    let w = plugins.worker(ID).unwrap();
    // Calls run in order: once this one answers, `start` has run.
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    assert_eq!(plugins.overrides(), vec![("playback.speed".to_string(), "1.25".to_string())], "only the key it may override");
    assert_eq!(*session.web.asked.lock().unwrap(), vec!["https://allowed.example/a".to_string()], "the other host is refused before any request");
    plugins.turn(ID.into(), false);
    assert!(plugins.overrides().is_empty(), "off, it overrides nothing");
    assert!(session.laid.lock().unwrap().len() >= 2, "each change is laid over the settings again");

    // Reopened, the folder keeps what was installed and set.
    let again = Plugins::open(dir.path().to_path_buf(), session);
    assert_eq!(again.installed().iter().map(|i| (i.manifest.id.as_str(), i.enabled)).collect::<Vec<_>>(), vec![(ID, false)]);
}

#[test]
fn a_plugin_needing_what_this_host_lacks_is_refused() {
    let dir = nori_testdir::TempDir::new("plugins-refused");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    assert_eq!(plugins.install(&fixture("unlinked")), Err(Refusal::Needs(vec!["made-up".to_string()])));
    assert!(plugins.installed().is_empty());
}

/// The fixture as a `.noriplugin`.
fn package() -> Vec<u8> {
    nori_plugins::testing::package("")
}

#[test]
fn a_repo_offers_and_installs_the_version_asked() {
    use sha2::Digest;
    let dir = nori_testdir::TempDir::new("plugins-repo");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/nori/index.json";
    add_repo(&session, &plugins, repo);
    assert_eq!(plugins.repos().iter().map(|r| (r.url.as_str(), r.official)).collect::<Vec<_>>(), vec![(nori_plugins::OFFICIAL, true), (repo, false)]);
    let pkg = package();
    let sha: String = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    // Two versions: the newer one's package is not the one listed.
    let index = format!(
        r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [
            {{"version": "0.2.0", "api": 10, "url": "test-0.2.0.noriplugin", "sha256": "{}"}},
            {{"version": "0.1.0", "api": 10, "url": "test-0.1.0.noriplugin", "sha256": "{sha}"}}]}}]}}"#,
        "0".repeat(64)
    );
    *session.web.serves.lock().unwrap() = vec![(repo.into(), index.into_bytes()), ("https://friend.example/nori/test-0.2.0.noriplugin".into(), pkg.clone()), ("https://friend.example/nori/test-0.1.0.noriplugin".into(), pkg)];
    let got = nori_tasks::block_on(plugins.offers());
    assert_eq!(got.failed.len(), 1, "nori's own answers no index here: {:?}", got.failed);
    let offer = got.offers.into_iter().find(|o| o.id == ID).unwrap();
    assert_eq!((offer.installed.as_deref(), offer.versions.iter().map(|v| v.version.as_str()).collect::<Vec<_>>()), (None, vec!["0.2.0", "0.1.0"]));
    assert!(matches!(nori_tasks::block_on(plugins.install_version(offer.versions[0].clone())), Err(Refusal::Unreadable(_))), "a package that isn't the one listed");
    assert!(plugins.installed().is_empty());
    assert_eq!(nori_tasks::block_on(plugins.install_version(offer.versions[1].clone())), Ok(ID.to_string()), "an older version");
    let again = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    assert_eq!(again.installed.as_deref(), Some("0.1.0"), "listed with what is installed");
    plugins.remove_repo(repo.into());
    assert_eq!(Plugins::open(dir.path().to_path_buf(), session).repos().len(), 1, "kept in the index");
}

#[test]
fn an_offer_says_where_it_stands_and_shows_its_readme() {
    use nori_plugins::{offers_found, OfferState};
    use sha2::Digest;
    let dir = nori_testdir::TempDir::new("plugins-offer-state");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let (own, other) = ("https://own.example/index.json", "https://other.example/index.json");
    add_repo(&session, &plugins, own);
    add_repo(&session, &plugins, other);
    let pkg = package();
    let sha: String = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    let index = |v: &str| format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "about": "Loud covers", "readme": "t.md", "icon": "t.png", "points": ["provider"], "versions": [{{"version": "{v}", "api": 10, "url": "t-{v}.noriplugin", "sha256": "{sha}"}}]}}]}}"#).into_bytes();
    let serve = |mine: &str| {
        *session.web.serves.lock().unwrap() = vec![
            (own.to_string(), index(mine)),
            (other.to_string(), index("9.0.0")),
            (format!("https://own.example/t-{mine}.noriplugin"), pkg.clone()),
            ("https://own.example/t.md".to_string(), b"# Test\n\nHello".to_vec()),
            ("https://own.example/t.png".to_string(), b"\x89PNG\r\n\x1a\nimage".to_vec()),
            ("https://other.example/t.png".to_string(), b"<html>not an icon".to_vec()),
        ];
    };
    let states = || nori_tasks::block_on(plugins.offers()).offers.into_iter().map(|o| (o.repo.url.clone(), o.state)).collect::<Vec<_>>();

    serve("0.1.0");
    assert_eq!(states(), [(own.to_string(), OfferState::New), (other.to_string(), OfferState::New)]);
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.repo.url == own).unwrap();
    let name = |id: &str| nori_plugins::plugin_display_name(id.into(), plugins.cards("en".into()), vec![offer.clone()]);
    assert_eq!([name(ID), name("fm.nori.elsewhere")], ["Test", "fm.nori.elsewhere"], "not installed: as its repo names it, else its id");
    let said = vec![nori_plugins::ReadmeBlock::Text { text: "Hello".into() }];
    assert_eq!(nori_tasks::block_on(plugins.readme(ID.into(), Some(offer.clone()))), said, "before it is installed, from its repo");
    assert_eq!(nori_tasks::block_on(plugins.icon(ID.into(), Some(offer.clone()))).as_deref(), Some(&b"\x89PNG\r\n\x1a\nimage"[..]));
    let other_offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.repo.url == other);
    assert_eq!(nori_tasks::block_on(plugins.icon(ID.into(), other_offer)), None, "what isn't a PNG is no icon");
    nori_tasks::block_on(plugins.install_version(offer.versions[0].clone())).unwrap();
    assert_eq!(states(), [(own.to_string(), OfferState::Installed), (other.to_string(), OfferState::Installed)], "another repo's newer version is no update");
    serve("0.2.0");
    assert_eq!(states()[0], (own.to_string(), OfferState::Update));

    plugins.turn(ID.into(), false);
    let offers = nori_tasks::block_on(plugins.offers()).offers;
    let providers = |cards| nori_plugins::provider_offers(offers.clone(), cards, false).len();
    assert_eq!(providers(plugins.cards("en".into())), 1, "off, it is offered, once of its two repos");
    assert_eq!(nori_plugins::provider_offers(offers.clone(), plugins.cards("en".into()), true).len(), 1, "with every plugin off, one that is on is listed, quiet");
    plugins.turn(ID.into(), true);
    assert_eq!(providers(plugins.cards("en".into())), 0, "on, it is a kind of profile already");
    let found = |query: &str, repo: Option<&str>| offers_found(offers.clone(), query.into(), repo.map(String::from)).len();
    assert_eq!((found("  LOUD ", None), found("loud", Some(own)), found("quiet", None)), (2, 1, 0));
}

/// Offers read before a plugin was installed, updated or removed stand as it stands now, and a page
/// finds an installed plugin's offer in the repo it came from.
#[test]
fn offers_read_earlier_follow_what_is_installed() {
    use nori_plugins::{offer_of, updates_waiting, OfferState};
    use sha2::Digest;
    let dir = nori_testdir::TempDir::new("plugins-offers-stand");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let (own, other) = ("https://own.example/index.json", "https://other.example/index.json");
    add_repo(&session, &plugins, other);
    add_repo(&session, &plugins, own);
    let pkg = package();
    let sha: String = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    let index = |v: &str| format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{{"version": "{v}", "api": 10, "url": "t.noriplugin", "sha256": "{sha}"}}]}}]}}"#).into_bytes();
    *session.web.serves.lock().unwrap() = vec![(other.to_string(), index("9.0.0")), (own.to_string(), index("9.0.0")), ("https://own.example/t.noriplugin".to_string(), pkg.clone())];

    let mut offers = nori_tasks::block_on(plugins.offers()).offers;
    let states = |o: &[nori_plugins::Offer]| o.iter().map(|o| o.state).collect::<Vec<_>>();
    assert_eq!(states(&offers), [OfferState::New, OfferState::New]);
    let (_, first) = offer_of(&offers, ID, None).unwrap();
    assert_eq!(first.repo.url, other, "before it is installed, the first repo listing it");
    let from_own = offers.iter().find(|o| o.repo.url == own).unwrap().versions[0].clone();
    nori_tasks::block_on(plugins.install_version(from_own)).unwrap();

    plugins.offers_stand(&mut offers);
    assert_eq!(states(&offers), [OfferState::Installed, OfferState::Update], "only its own repo updates it");
    let cards = plugins.cards("en".into());
    assert_eq!(offer_of(&offers, ID, cards.first()).map(|(at, _)| at), Some(1), "its own repo's offer");
    assert_eq!(updates_waiting(&offers, &cards).len(), 1);
    plugins.hold(ID.into(), true);
    assert!(updates_waiting(&offers, &plugins.cards("en".into())).is_empty(), "kept at its version");

    plugins.uninstall(ID.into());
    plugins.offers_stand(&mut offers);
    assert_eq!(states(&offers), [OfferState::New, OfferState::New]);
    assert!(offers.iter().all(|o| o.installed.is_none()));
}

/// A plugin an older nori installed, built for its API (the real build, `testing::older_api_package`),
/// stays listed with its store but runs nothing: no instance of it is tried. Its update is looked for at
/// once and replaces it, though it is held, with the newest version its repo has for this API, even one
/// numbered as it is; then it runs.
#[test]
fn a_plugin_built_for_an_older_api_runs_nothing_until_its_update_replaces_it() {
    let dir = nori_testdir::TempDir::new("plugins-old-api");
    let repo = "https://own.example/index.json";
    nori_plugins::testing::installed_by_an_older_nori(dir.path(), Some(repo), true);
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let listed = plugins.installed();
    assert_eq!(listed.iter().map(|i| (i.manifest.id.as_str(), i.manifest.api, i.enabled, i.held)).collect::<Vec<_>>(), [(ID, 3, true, true)], "listed as it was");
    assert!(!listed[0].runs_here());
    assert!(plugins.running().is_empty() && plugins.worker(ID).is_none(), "it runs nothing");
    let devices = plugins.device_cards("en".into());
    assert_eq!(devices.len(), 1, "the enabled plugin explains its missing controls on Playing on");
    assert_eq!(devices[0].stopped, Some(Stopped::Incompatible));
    assert!(devices[0].rows.is_empty());
    assert_eq!(plugins.cards("en".into())[0].stopped, Some(Stopped::Incompatible));
    *session.all_off.lock().unwrap() = true;
    assert!(plugins.device_cards("en".into()).is_empty());
    *session.all_off.lock().unwrap() = false;
    assert!(plugins.updates_due(0), "looked for at once, not within a day");

    let version = listed[0].manifest.version.clone();
    *session.web.serves.lock().unwrap() = nori_plugins::testing::repo_offering(repo, &version);
    plugins.set_transport(Some(session.web.clone()));
    let updated = nori_tasks::block_on(plugins.update(0)).updated;
    assert_eq!(updated.iter().map(|u| (u.id.as_str(), u.to.as_str())).collect::<Vec<_>>(), [(ID, version.as_str())]);
    let now = plugins.installed();
    assert!(now[0].runs_here() && now[0].held && now[0].enabled, "still held, still on");
    let devices = plugins.device_cards("en".into());
    assert!(devices[0].stopped.is_none() && !devices[0].rows.is_empty(), "the update restores its controls");
    assert_eq!(plugins.kept().plugins[0].store["kept"], b"yes", "its store kept");
    assert_eq!(plugins.running().len(), 1);
    let w = plugins.worker(ID).expect("it runs");
    let page = nori_tasks::block_on(w.call(|s, x| x.nori_plugin_provider().call_read(s, &nori_plugins::wit::provider::Request::Artists)));
    assert!(matches!(page, Some(Ok(nori_plugins::wit::provider::Page::Artists(a))) if a.len() == 2), "it answers");
    assert!(!plugins.updates_due(0), "nothing waits now");
}

/// A plugin installed from a file comes from no repo. Built for an older API, it can't run, so the first
/// repo that lists it offers its update (else its profile waits for one forever); once it runs, a file's
/// plugin is offered nothing from a repo.
#[test]
fn a_plugin_from_a_file_built_for_an_older_api_updates_from_the_first_repo_listing_it() {
    use nori_plugins::{offer_of, OfferState};
    let dir = nori_testdir::TempDir::new("plugins-old-api-file");
    nori_plugins::testing::installed_by_an_older_nori(dir.path(), None, false);
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let (first, second) = ("https://first.example/index.json", "https://second.example/index.json");
    let version = plugins.installed()[0].manifest.version.clone();
    *session.web.serves.lock().unwrap() = [nori_plugins::testing::repo_offering(first, &version), nori_plugins::testing::repo_offering(second, &version)].concat();
    add_repo(&session, &plugins, first);
    add_repo(&session, &plugins, second);

    let mut offers = nori_tasks::block_on(plugins.offers()).offers;
    let states: Vec<_> = offers.iter().map(|o| (o.repo.url.as_str(), o.state)).collect();
    assert_eq!(states, [(first, OfferState::Update), (second, OfferState::Installed)], "one repo offers its update");
    let cards = plugins.cards("en".into());
    assert_eq!(offer_of(&offers, ID, cards.first()).map(|(_, o)| o.repo.url.as_str()), Some(first), "its page offers it");

    let updated = nori_tasks::block_on(plugins.update(0)).updated;
    assert_eq!(updated.iter().map(|u| u.id.as_str()).collect::<Vec<_>>(), [ID]);
    let now = plugins.installed();
    assert!(now[0].runs_here() && now[0].enabled, "it runs, still on");
    assert_eq!(now[0].repo.as_deref(), Some(first), "and updates from that repo from now on");

    plugins.install(&fixture("")).unwrap();
    assert_eq!(plugins.installed()[0].repo, None, "a file's again");
    plugins.offers_stand(&mut offers);
    assert!(offers.iter().all(|o| o.state == OfferState::Installed));
    assert!(offer_of(&offers, ID, plugins.cards("en".into()).first()).is_none(), "one that runs is offered nothing");
    assert!(nori_tasks::block_on(plugins.update(0)).updated.is_empty());
}

#[test]
fn updates_come_daily_from_a_plugins_own_repo_unless_held() {
    use sha2::Digest;
    let dir = nori_testdir::TempDir::new("plugins-update");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let (own, other) = ("https://own.example/index.json", "https://other.example/index.json");
    add_repo(&session, &plugins, own);
    add_repo(&session, &plugins, other);
    let pkg = package();
    let sha: String = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    let index = |versions: &[&str]| {
        let v: Vec<String> = versions.iter().map(|v| format!(r#"{{"version": "{v}", "api": 10, "url": "t-{v}.noriplugin", "sha256": "{sha}"}}"#)).collect();
        format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}]}}]}}"#, v.join(",")).into_bytes()
    };
    let serve = |own_versions: &[&str]| {
        let mut s = vec![(own.to_string(), index(own_versions)), (other.to_string(), index(&["9.0.0"]))];
        for (host, v) in own_versions.iter().map(|v| ("own", *v)).chain([("other", "9.0.0")]) {
            s.push((format!("https://{host}.example/t-{v}.noriplugin"), pkg.clone()));
        }
        *session.web.serves.lock().unwrap() = s;
    };
    serve(&["0.1.0"]);
    let from_own = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.repo.url == own).unwrap();
    nori_tasks::block_on(plugins.install_version(from_own.versions[0].clone())).unwrap();
    assert_eq!(plugins.installed()[0].repo.as_deref(), Some(own));

    let day = 24 * 60 * 60 * 1000;
    assert!(plugins.updates_due(day), "never looked");
    assert_eq!(nori_tasks::block_on(plugins.update(day)), Looked::default(), "nothing newer from its own repo; the other's 9.0.0 is not its");
    assert!(!plugins.updates_due(day + day / 2), "looked within the day");
    assert!(plugins.updates_due(2 * day));

    serve(&["0.3.0", "0.1.0"]);
    plugins.hold(ID.into(), true);
    assert_eq!(nori_tasks::block_on(plugins.update(2 * day)), Looked::default(), "held");
    plugins.hold(ID.into(), false);
    session.web.asked.lock().unwrap().clear();
    let done = nori_tasks::block_on(plugins.update(3 * day)).updated;
    assert_eq!(done.iter().map(|u| (u.from.as_str(), u.to.as_str())).collect::<Vec<_>>(), vec![("0.1.0", "0.3.0")]);
    let asked = session.web.asked.lock().unwrap();
    assert!(asked.iter().any(|u| u == "https://own.example/t-0.3.0.noriplugin") && !asked.iter().any(|u| u.contains("other.example/t-")), "{asked:?}");
}

/// A build a store installed downloads no plugin code the user didn't choose: an update, even one a
/// plugin built for an older API needs to run, waits for them, and the latter is looked for daily.
#[test]
fn where_updates_ask_the_user_they_wait_uninstalled() {
    let dir = nori_testdir::TempDir::new("plugins-ask");
    let repo = "https://own.example/index.json";
    nori_plugins::testing::installed_by_an_older_nori(dir.path(), Some(repo), false);
    let session = Arc::new(Session { asks_before_updates: true, ..Session::default() });
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let version = plugins.installed()[0].manifest.version.clone();
    *session.web.serves.lock().unwrap() = nori_plugins::testing::repo_offering(repo, &version);
    plugins.set_transport(Some(session.web.clone()));
    let day = 24 * 60 * 60 * 1000;
    assert!(plugins.updates_due(day), "never looked");

    let looked = nori_tasks::block_on(plugins.update(day));
    assert_eq!((looked.updated.len(), looked.waiting.iter().map(|u| (u.id.as_str(), u.to.as_str())).collect::<Vec<_>>()), (0, vec![(ID, version.as_str())]));
    assert!(!session.web.asked.lock().unwrap().iter().any(|u| u.ends_with(".noriplugin")), "no package fetched");
    assert!(!plugins.installed()[0].runs_here(), "the old one stays");
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    assert_eq!(offer.state, nori_plugins::OfferState::Update, "offered as its update, though numbered as it is");
    assert!(!plugins.updates_due(day + 1), "looked for daily, not at each start");
}

#[test]
fn a_call_no_one_waits_for_is_skipped() {
    use std::future::Future;
    let dir = nori_testdir::TempDir::new("plugins-skip");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    let w = plugins.worker(ID).unwrap();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let (go, held) = std::sync::mpsc::channel::<()>();
    // The first call holds the plugin's thread until the second has been dropped.
    let first = {
        let ran = ran.clone();
        w.call(move |_, _| {
            held.recv().unwrap();
            ran.lock().unwrap().push(1);
            Ok(1)
        })
    };
    let second = {
        let ran = ran.clone();
        w.call(move |_, _| {
            ran.lock().unwrap().push(2);
            Ok(2)
        })
    };
    // A call's job is queued at its first poll.
    let (mut first, mut second) = (Box::pin(first), Box::pin(second));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let _ = first.as_mut().poll(&mut cx);
    let _ = second.as_mut().poll(&mut cx);
    drop(second);
    go.send(()).unwrap();
    assert_eq!(nori_tasks::block_on(first), Some(1));
    let third = w.call(|_, _| Ok(3));
    assert_eq!(nori_tasks::block_on(third), Some(3));
    assert_eq!(*ran.lock().unwrap(), vec![1], "the dropped call never ran");
}

#[test]
fn a_preview_shows_a_plugin_without_installing_it() {
    let dir = nori_testdir::TempDir::new("plugins-preview");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    let p = plugins.preview_file(fixture("").to_string_lossy().into_owned(), "en".into()).unwrap();
    assert_eq!((p.card.id.as_str(), p.card.name.as_str(), p.card.enabled, p.card.net.as_slice(), p.card.lan), (ID, "Test", false, &["allowed.example".to_string()][..], true));
    assert_eq!((p.card.rows[0].label.as_str(), p.card.rows[0].value.clone()), ("Gain", Some(Value::Level(0.5))));
    assert!(plugins.installed().is_empty(), "nothing installed by a preview");
    assert_eq!(plugins.install_preview(p), Ok(ID.to_string()));
    assert_eq!(plugins.installed().len(), 1);
    assert!(matches!(plugins.preview_file("/no/such/plugin".into(), "en".into()), Err(Refusal::Unreadable(_))));
}

/// Install installs the bytes its sheet showed: a package changed meanwhile is refused.
#[test]
fn a_preview_installs_only_what_it_showed() {
    let dir = nori_testdir::TempDir::new("plugins-preview-changed");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    let folder = fixture("fewer-pipes");
    let p = plugins.preview_file(folder.to_string_lossy().into_owned(), "en".into()).unwrap();
    std::fs::copy(fixture("").join("plugin.wasm"), folder.join("plugin.wasm")).unwrap();
    assert!(matches!(plugins.install_preview(p), Err(Refusal::Unreadable(_))), "its wasm replaced, naming more pipes");
    assert!(plugins.installed().is_empty());
}

/// The test plugin's folder, as another build of the same version: the same manifest, other bytes.
fn rebuilt() -> std::path::PathBuf {
    let folder = fixture("");
    std::fs::write(folder.join("README.md"), "another build").unwrap();
    folder
}

/// The plugin folder `folder` as a `.noriplugin`.
fn zipped(folder: std::path::PathBuf) -> Vec<u8> {
    use std::io::Write;
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["plugin.wasm", "strings/en.toml", "README.md"] {
        if let Ok(bytes) = std::fs::read(folder.join(name)) {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(&bytes).unwrap();
        }
    }
    z.finish().unwrap().into_inner()
}

/// Version `v` of the test plugin as a repo's index lists it, its package `pkg` signed by the key made
/// from `seed`, or unsigned.
fn listed(v: &str, pkg: &[u8], seed: Option<u8>) -> String {
    let (sha, key, signature) = signed(pkg, seed.unwrap_or(0));
    let signed = seed.map(|_| format!(r#", "key": "{key}", "signature": "{signature}""#)).unwrap_or_default();
    format!(r#"{{"version": "{v}", "api": {}, "url": "t-{v}.noriplugin", "sha256": "{sha}"{signed}}}"#, nori_plugins::API)
}

/// A restore allows no pipe: the user allows them again, even for the very package backed up.
#[test]
fn a_restore_allows_no_pipes() {
    let dir = nori_testdir::TempDir::new("plugins-pipes-kept");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let p = plugins.preview_file(fixture("").to_string_lossy().into_owned(), "en".into()).unwrap();
    plugins.install_preview(p).unwrap();
    assert!(!plugins.cards("en".into())[0].pipes.is_empty(), "allowed by its sheet");
    let kept = plugins.kept();
    let elsewhere = nori_testdir::TempDir::new("plugins-pipes-restored");
    let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    restored.install(&fixture("")).unwrap();
    let back = nori_tasks::block_on(restored.restore(kept));
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::AsKept);
    assert_eq!(restored.cards("en".into())[0].pipes, vec![]);
}

/// A restore of a plugin kept off never starts it, though it was on here.
#[test]
fn a_restore_starts_no_plugin_kept_off() {
    let dir = nori_testdir::TempDir::new("plugins-pipes-off");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let p = plugins.preview_file(fixture("").to_string_lossy().into_owned(), "en".into()).unwrap();
    plugins.install_preview(p).unwrap();
    let mut kept = plugins.kept();
    (kept.plugins[0].enabled, kept.plugins[0].store) = (false, Default::default());
    drop(plugins);

    let elsewhere = nori_testdir::TempDir::new("plugins-pipes-off-restored");
    let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    restored.install(&fixture("")).unwrap();
    assert_eq!(nori_tasks::block_on(restored.worker(ID).unwrap().call(|_, _| Ok(()))), Some(()), "on here, started");
    nori_tasks::block_on(restored.restore(kept));
    drop(restored);
    nori_plugins::testing::marks_released(elsewhere.path());
    let reopened = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    let back = reopened.kept().plugins.remove(0);
    assert!(!back.enabled);
    assert!(!back.store.contains_key("heard"), "its lifecycle never started over the store restored");
}

/// An update signed by the key pinned keeps the pipes allowed that it still names: the same author made it.
#[test]
fn an_update_signed_by_the_pinned_key_keeps_its_pipes() {
    let dir = nori_testdir::TempDir::new("plugins-pipes-signed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let (first, second) = (zipped(fixture("")), zipped(rebuilt()));
    let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}, {}]}}]}}"#, listed("0.1.0", &first, Some(1)), listed("0.2.0", &second, Some(1)));
    *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index.into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), first), ("https://friend.example/t-0.2.0.noriplugin".into(), second)];
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    let version = |v: &str| offer.versions.iter().find(|x| x.version == v).unwrap().clone();
    let sheet = nori_tasks::block_on(plugins.preview_version(version("0.1.0"), "en".into())).unwrap();
    plugins.install_preview(sheet).unwrap();
    let discord = vec![nori_plugins::PipeGrant { name: "discord-ipc-".into(), prefix: true }];
    assert_eq!(plugins.cards("en".into())[0].pipes, discord);
    nori_tasks::block_on(plugins.install_version(version("0.2.0"))).unwrap();
    let card = plugins.cards("en".into()).remove(0);
    assert_eq!((card.pipes, card.pipes_asked), (discord, vec![]));
}

/// A folder whose files can't all be removed (Windows keeps a mapped compiled module) still loses its
/// record: the same signed plugin installed again without its sheet opens none of the pipes allowed before.
#[cfg(unix)]
#[test]
fn an_uninstall_that_leaves_files_behind_forgets_the_allowed_pipes() {
    let dir = nori_testdir::TempDir::new("plugins-pipes-left");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let pkg = zipped(fixture(""));
    let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}]}}]}}"#, listed("0.1.0", &pkg, Some(1)));
    *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index.into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), pkg)];
    let offered = || nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap().versions.remove(0);
    plugins.install_preview(nori_tasks::block_on(plugins.preview_version(offered(), "en".into())).unwrap()).unwrap();
    assert_ne!(plugins.cards("en".into())[0].pipes, vec![], "its sheet allowed them");
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(()))), Some(()));
    // Removing the link leaves the package files behind even as root. The explicit
    // removal of the grants must still reach the record before the link goes.
    let folder = dir.join(ID);
    let held = dir.join("held");
    std::fs::rename(&folder, &held).unwrap();
    std::os::unix::fs::symlink("held", &folder).unwrap();

    plugins.uninstall(ID.into());
    assert!(held.join("plugin.wasm").is_file());
    assert!(!held.join("package.msgpack").exists(), "uninstall left the grants behind");
    std::fs::rename(held, folder).unwrap();
    nori_tasks::block_on(plugins.install_version(offered())).unwrap();
    assert_eq!(plugins.cards("en".into())[0].pipes, vec![], "installed again without its sheet, it opens none");
}

/// A restore puts a plugin's store back only over a package of the author it was backed up from: the same
/// files signed by another key don't take it.
#[test]
fn a_restore_gives_another_authors_package_no_store() {
    let dir = nori_testdir::TempDir::new("plugins-pipes-author");
    let session = Arc::new(Session::default());
    let repo = "https://friend.example/index.json";
    let pkg = zipped(fixture(""));
    let serve = |seed: u8| {
        let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}]}}]}}"#, listed("0.1.0", &pkg, Some(seed)));
        *session.web.serves.lock().unwrap() = vec![(repo.into(), index.into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), pkg.clone())];
    };
    let offered = |plugins: &Plugins| nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap().versions.remove(0);
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    add_repo(&session, &plugins, repo);
    serve(1);
    let sheet = nori_tasks::block_on(plugins.preview_version(offered(&plugins), "en".into())).unwrap();
    plugins.install_preview(sheet).unwrap();
    plugins.set(ID.into(), "gain".into(), Value::Level(0.9));
    let kept = plugins.kept();

    let elsewhere = nori_testdir::TempDir::new("plugins-pipes-author-restored");
    let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    restored.set_transport(Some(session.web.clone()));
    add_repo(&session, &restored, repo);
    serve(2);
    nori_tasks::block_on(restored.install_version(offered(&restored))).unwrap();
    serve(1);
    let back = nori_tasks::block_on(restored.restore(kept));
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::Unavailable { reason: Refusal::OtherKey.to_string() });
    assert_eq!(restored.rows(ID).get("gain"), None);
}

/// A restore that brings a plugin back off at another version than the one on here never lets it run:
/// what asks the plugins something while its package is replaced finds it off.
#[test]
fn a_restore_replacing_a_plugin_kept_off_never_lets_it_run() {
    let dir = nori_testdir::TempDir::new("plugins-restore-replacing");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let (first, second) = (zipped(fixture("")), zipped(rebuilt()));
    let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}, {}]}}]}}"#, listed("0.1.0", &first, None), listed("0.2.0", &second, None));
    *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index.into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), first), ("https://friend.example/t-0.2.0.noriplugin".into(), second)];
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    nori_tasks::block_on(plugins.install_version(offer.versions.iter().find(|v| v.version == "0.1.0").unwrap().clone())).unwrap();
    // Its start, which lays its overrides, over before the restore.
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    let mut kept = plugins.kept();
    (kept.plugins[0].version, kept.plugins[0].enabled) = ("0.2.0".into(), false);
    let ran = Arc::new(Mutex::new(Vec::new()));
    let (me, running) = (Arc::downgrade(&plugins), ran.clone());
    *session.on_laid.lock().unwrap() = Some(Box::new(move |id| running.lock().unwrap().extend(me.upgrade().and_then(|p| p.worker(id)).map(|_| id.to_string()))));
    let back = nori_tasks::block_on(plugins.restore(kept));
    *session.on_laid.lock().unwrap() = None;
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::Other { version: "0.1.0".into() }, "fetched again: the package says its version");
    assert_eq!(*ran.lock().unwrap(), Vec::<String>::new());
    assert!(!plugins.installed()[0].enabled);
}

#[test]
fn slots_ask_the_plugins_that_fill_them() {
    use nori_plugins::{Items, ItemKind, MenuEntry};
    let dir = nori_testdir::TempDir::new("plugins-slots");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), false);
    let song = |title: &str| nori_model::Song { id: "s".into(), title: title.into(), ..Default::default() };
    assert!(plugins.menu_entries(ItemKind::Song, "en".into()).is_empty(), "off, it fills nothing");
    assert_eq!(nori_tasks::block_on(plugins.artwork(song("loop"))), None);
    plugins.turn(ID.into(), true);

    let entries = plugins.menu_entries(ItemKind::Song, "en".into());
    assert_eq!(entries, vec![MenuEntry { plugin: ID.into(), action: "count".into(), label: "Count letters".into(), glyph: nori_plugins::Glyph::Info, scale: 0, subsonic: true }]);
    assert!(plugins.menu_entries(ItemKind::Album, "en".into()).is_empty(), "only the kinds it names");
    nori_tasks::block_on(plugins.run_menu(entries[0].clone(), Items::Songs(vec![song("a"), song("bc")]))).unwrap();
    assert_eq!(*session.notices.lock().unwrap(), vec![("count".to_string(), vec!["a".to_string(), "bc".to_string()])], "it ran on the songs given");

    let art = nori_tasks::block_on(plugins.artwork(song("loop"))).unwrap();
    assert_eq!((art.plugin.as_str(), art.looping, art.url.as_str()), (ID, true, "https://allowed.example/loop.m3u8"));
    assert_eq!(art.poster.as_deref(), Some("https://allowed.example/first/{size}.jpg"), "a loop carries its first frame");
    assert_eq!(nori_tasks::block_on(plugins.artwork(song("still"))), None, "none: nori's cover");
    let info = nori_tasks::block_on(plugins.song_info(song("four"), "en".into()));
    assert_eq!((info[0].name.as_str(), info[0].lines[0].words.as_str()), ("Test", "4 letters"));
    assert_eq!(nori_tasks::block_on(plugins.player_status()), vec!["Testing".to_string()]);
    assert_eq!(plugins.device_cards("en".into()).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec![ID]);
}

/// The ids of what a slot gave, in its order; None as it gave it.
fn ids(found: nori_model::companions::Named) -> Option<Vec<String>> {
    Some(found?.into_iter().map(|(_, id)| id).collect())
}

#[test]
fn shelves_and_search_come_from_the_plugins_that_declare_them() {
    use nori_model::companions::{SearchEntry, ShelfEntry};
    let dir = nori_testdir::TempDir::new("plugins-shelves");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    plugins.install(&fixture("companion")).unwrap();
    plugins.install(&fixture("second")).unwrap();
    let shelf = |id: &str, title: &str| ShelfEntry { plugin: ID.into(), id: id.into(), title: title.into(), subsonic: true };
    assert_eq!(plugins.shelf_entries("en"), [shelf("fresh", "Fresh picks"), shelf("empty", "empty"), shelf("broken", "broken")], "a shelf without a title is its id");
    assert_eq!(plugins.search_entries("en"), [SearchEntry { plugin: ID.into(), name: "Test".into(), subsonic: true }]);

    let shelf = |plugin: &str, id: &str| ids(nori_tasks::block_on(plugins.shelf(plugin, id)));
    let search = |plugin: &str, query: &str| ids(nori_tasks::block_on(plugins.search(plugin, query)));
    let said = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(shelf(ID, "fresh"), said(&["al", "test-one", "pl", "ar", "test-two"]), "in the plugin's order");
    assert_eq!(search(ID, "blue"), said(&["test-blue b", "test-blue a"]));
    assert_eq!((shelf(ID, "empty"), search(ID, "none")), (said(&[]), said(&[])), "nothing is an answer");
    assert_eq!((shelf(ID, "broken"), search(ID, "trap")), (None, None), "a failed call is none");
    assert_eq!(shelf(ID, "empty"), said(&[]), "and the next goes on");
    assert_eq!((shelf(ID, "undeclared"), shelf(SECOND, "fresh"), search(SECOND, "blue"), shelf("fm.nori.gone", "fresh")), (None, None, None, None));

    plugins.turn(ID.into(), false);
    assert!(plugins.shelf_entries("en").is_empty() && plugins.search_entries("en").is_empty());
    assert_eq!((shelf(ID, "fresh"), search(ID, "blue")), (None, None), "off, it fills nothing");
}

/// A client builds Home again when the plugins with shelves change, and only then.
#[test]
fn home_moves_with_the_plugins_that_put_shelves_on_it() {
    let dir = nori_testdir::TempDir::new("plugins-home-moves");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let seen = Cell::new(plugins.home_rev());
    let moved = || seen.replace(plugins.home_rev()) != plugins.home_rev();
    let (companion, other, plain) = (fixture("companion"), fixture("companion,second"), fixture("second"));

    plugins.install(&plain).unwrap();
    plugins.turn(SECOND.into(), false);
    plugins.turn(SECOND.into(), true);
    assert!(!plugins.set(SECOND.into(), "gain".into(), Value::Level(1.0)));
    assert!(!moved(), "one with no shelves");

    plugins.install(&companion).unwrap();
    assert!(moved(), "installed");
    plugins.install(&companion).unwrap();
    assert!(moved(), "updated");
    plugins.place(ID.into(), 0);
    assert!(!moved(), "the only one with shelves, wherever it is");
    plugins.turn(ID.into(), true);
    assert!(!moved(), "on already");

    assert!(!plugins.set(ID.into(), "gain".into(), Value::Level(0.5)), "its default");
    assert!(!moved());
    assert!(plugins.set(ID.into(), "gain".into(), Value::Level(1.0)));
    assert!(moved(), "a row set");
    assert!(!plugins.set(ID.into(), "gain".into(), Value::Level(1.0)), "the same again");
    assert!(!moved());

    plugins.install(&other).unwrap();
    assert!(moved(), "the other's update has shelves");
    plugins.place(ID.into(), 1);
    assert!(moved(), "reordered");
    assert_eq!(plugins.shelf_entries("en")[0].plugin, SECOND);

    *session.all_off.lock().unwrap() = true;
    plugins.switched();
    assert!(moved(), "every plugin off");
    plugins.turn(ID.into(), false);
    assert!(!moved() && !plugins.set(ID.into(), "gain".into(), Value::Level(2.0)), "none runs");
    *session.all_off.lock().unwrap() = false;
    plugins.switched();
    assert!(moved(), "and on again");
    plugins.turn(ID.into(), true);
    assert!(moved(), "turned on");
    plugins.turn(ID.into(), false);
    assert!(moved(), "turned off");
    plugins.uninstall(ID.into());
    assert!(!moved(), "removed while off");
    plugins.uninstall(SECOND.into());
    assert!(moved(), "removed");
}

#[test]
fn a_plugin_of_rows_alone_shows_them_on_the_devices_sheet() {
    let dir = nori_testdir::TempDir::new("plugins-devices-rows");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()));
    plugins.install(&fixture("rows-only")).unwrap();
    plugins.turn(ID.into(), true);
    assert_eq!(plugins.device_cards("en".into()).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec![ID]);
    assert_eq!(nori_tasks::block_on(plugins.player_status()), Vec::<String>::new(), "a place it is called for needs slots");
}

/// `pkg`'s sha256 (hex), the key made from `seed` (hex), and that key's signature over the sha256 (hex).
fn signed(pkg: &[u8], seed: u8) -> (String, String, String) {
    use ed25519_dalek::Signer;
    use sha2::Digest;
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let digest = sha2::Sha256::digest(pkg);
    let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    (hex(&digest), hex(key.verifying_key().as_bytes()), hex(&key.sign(&digest).to_bytes()))
}

#[test]
fn the_key_a_plugin_is_first_signed_by_signs_every_update() {
    let dir = nori_testdir::TempDir::new("plugins-signed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let pkg = package();
    let ((sha, a, by_a), (_, b, by_b)) = (signed(&pkg, 1), signed(&pkg, 2));
    let listed = |v: &str, key: &str, signature: &str| format!(r#"{{"version": "{v}", "api": 10, "url": "t-{v}.noriplugin", "sha256": "{sha}", "key": "{key}", "signature": "{signature}"}}"#);
    let versions = [listed("0.1.0", &a, &by_a), listed("0.2.0", &a, &by_b), listed("0.3.0", &b, &by_b), format!(r#"{{"version": "0.4.0", "api": 10, "url": "t-0.4.0.noriplugin", "sha256": "{sha}"}}"#)];
    let mut serves = vec![(repo.to_string(), format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}]}}]}}"#, versions.join(",")).into_bytes())];
    serves.extend(["0.1.0", "0.2.0", "0.3.0", "0.4.0"].map(|v| (format!("https://friend.example/t-{v}.noriplugin"), pkg.clone())));
    *session.web.serves.lock().unwrap() = serves;
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    let version = |v: &str| offer.versions.iter().find(|x| x.version == v).unwrap().clone();
    let install = |v: &str| nori_tasks::block_on(plugins.install_version(version(v)));

    assert_eq!(install("0.2.0"), Err(Refusal::Signature), "signed by another key than the one listed");
    let unsigned = nori_tasks::block_on(plugins.preview_version(version("0.4.0"), "en".into())).unwrap();
    assert_eq!(unsigned.key, None, "the sheet says it is unsigned");
    assert_eq!(plugins.install_preview(unsigned), Ok(ID.to_string()), "unsigned, while no key is pinned");
    assert_eq!(install("0.1.0"), Ok(ID.to_string()), "the first signed version");
    assert_eq!(plugins.installed()[0].key.as_deref(), Some(a.as_str()), "pins its key");
    assert_eq!(install("0.3.0"), Err(Refusal::OtherKey));
    assert_eq!(install("0.4.0"), Err(Refusal::OtherKey), "nor unsigned");
    assert_eq!(plugins.preview_file(fixture("").to_string_lossy().into_owned(), "en".into()).map(|p| p.card.id), Err(Refusal::OtherKey), "nor a file");
    assert_eq!(plugins.install(&fixture("")).map(|m| m.id.clone()), Err(Refusal::OtherKey));
    assert_eq!(plugins.installed()[0].manifest.version, "0.1.0", "what was refused left the plugin as it was");
    assert_eq!(Plugins::open(dir.path().to_path_buf(), session.clone()).installed()[0].key.as_deref(), Some(a.as_str()), "kept in the index");

    // A backup keeps the pin: a restore elsewhere passes over a version signed by another key.
    let mut kept = plugins.kept();
    kept.plugins[0].version = "0.3.0".into();
    let two = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}, {}]}}]}}"#, versions[2], versions[0]);
    session.web.serves.lock().unwrap()[0].1 = two.into_bytes();
    let elsewhere = nori_testdir::TempDir::new("plugins-signed-restore");
    let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    restored.set_transport(Some(session.web.clone()));
    let back = nori_tasks::block_on(restored.restore(kept));
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::Other { version: "0.1.0".into() }, "the newest its key signed");
    assert_eq!(restored.installed()[0].key.as_deref(), Some(a.as_str()));

    plugins.uninstall(ID.into());
    assert_eq!(install("0.3.0"), Ok(ID.to_string()), "removed, it installs again from another key");
    assert_eq!(plugins.installed()[0].key.as_deref(), Some(b.as_str()));
}

#[test]
fn an_update_brings_back_no_plugin_removed_while_it_was_fetched() {
    let dir = nori_testdir::TempDir::new("plugins-update-removed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://own.example/index.json";
    add_repo(&session, &plugins, repo);
    *session.web.serves.lock().unwrap() = nori_plugins::testing::repo_offering(repo, "0.1.0");
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    nori_tasks::block_on(plugins.install_version(offer.versions[0].clone())).unwrap();
    *session.web.serves.lock().unwrap() = nori_plugins::testing::repo_offering(repo, "9.0.0");
    let removing = Arc::downgrade(&plugins);
    *session.web.on_package.lock().unwrap() = Some(Box::new(move || removing.upgrade().unwrap().uninstall(ID.into())));
    assert_eq!(nori_tasks::block_on(plugins.update(0)), Looked::default());
    assert!(plugins.installed().is_empty() && !dir.path().join(ID).exists(), "still removed");
}

#[test]
fn a_restore_leaves_another_authors_plugin_as_it_is() {
    let dir = nori_testdir::TempDir::new("plugins-restore-other-author");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let pkg = package();
    let ((sha, a, by_a), (_, b, by_b)) = (signed(&pkg, 1), signed(&pkg, 2));
    let listed = |v: &str, key: &str, signature: &str| format!(r#"{{"version": "{v}", "api": 10, "url": "t-{v}.noriplugin", "sha256": "{sha}", "key": "{key}", "signature": "{signature}"}}"#);
    let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}, {}]}}]}}"#, listed("0.3.0", &b, &by_b), listed("0.1.0", &a, &by_a));
    let mut serves = vec![(repo.to_string(), index.into_bytes())];
    serves.extend(["0.1.0", "0.3.0"].map(|v| (format!("https://friend.example/t-{v}.noriplugin"), pkg.clone())));
    *session.web.serves.lock().unwrap() = serves;
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    let install = |v: &str| nori_tasks::block_on(plugins.install_version(offer.versions.iter().find(|x| x.version == v).unwrap().clone())).unwrap();

    install("0.1.0");
    plugins.set(ID.into(), "gain".into(), Value::Level(1.5));
    plugins.turn(ID.into(), true);
    let kept = plugins.kept();
    plugins.uninstall(ID.into());
    install("0.3.0");
    plugins.turn(ID.into(), false);
    plugins.set(ID.into(), "gain".into(), Value::Level(-0.5));

    let back = nori_tasks::block_on(plugins.restore(kept));
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::Unavailable { reason: Refusal::OtherKey.to_string() });
    let i = &plugins.installed()[0];
    assert_eq!((i.key.as_deref(), i.enabled), (Some(b.as_str()), false), "the other author's, still off");
    assert_eq!(plugins.rows(ID).get("gain"), Some(&Value::Level(-0.5)), "with its own store");
}

/// A restore of a plugin from a repo fetches nothing over another author's unsigned plugin of the same id,
/// from a file: its package stays in place, with its own store.
#[test]
fn a_restore_fetches_nothing_over_another_authors_unsigned_plugin() {
    let dir = nori_testdir::TempDir::new("plugins-restore-over-file");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    let repo = "https://friend.example/index.json";
    add_repo(&session, &plugins, repo);
    let pkg = zipped(fixture(""));
    let index = format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}, {}]}}]}}"#, listed("0.1.0", &pkg, None), listed("0.2.0", &pkg, None));
    *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index.into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), pkg.clone()), ("https://friend.example/t-0.2.0.noriplugin".into(), pkg)];
    let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
    nori_tasks::block_on(plugins.install_version(offer.versions.iter().find(|v| v.version == "0.1.0").unwrap().clone())).unwrap();
    plugins.set(ID.into(), "gain".into(), Value::Level(1.5));
    let mut kept = plugins.kept();
    // Not the version here: a restore fetches it.
    kept.plugins[0].version = "0.2.0".into();

    let elsewhere = nori_testdir::TempDir::new("plugins-restore-over-file-here");
    let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
    restored.set_transport(Some(session.web.clone()));
    restored.install(&rebuilt()).unwrap();
    restored.set(ID.into(), "gain".into(), Value::Level(-0.5));
    let package = restored.cards("en".into())[0].package_id.clone();
    session.web.asked.lock().unwrap().clear();
    let back = nori_tasks::block_on(restored.restore(kept));
    assert_eq!(back[0].outcome, nori_plugins::PluginReturn::Unavailable { reason: Refusal::OtherKey.to_string() });
    assert!(!session.web.asked.lock().unwrap().iter().any(|u| u.ends_with(".noriplugin")), "nothing fetched");
    assert_eq!(restored.cards("en".into())[0].package_id, package, "its package in place");
    assert_eq!(restored.rows(ID).get("gain"), Some(&Value::Level(-0.5)), "with its own store");
}

/// A restore installs only a package the backup's plugin could be: never one naming another plugin, nor
/// one signed when the plugin kept was unsigned.
#[test]
fn a_restore_installs_no_package_but_the_kept_plugins_by_its_author() {
    use nori_plugins::testing::package as packaged;
    let pkg = zipped(fixture(""));
    for (case, served, seed) in [("another plugin", packaged("second"), None), ("signed", pkg.clone(), Some(1))] {
        let dir = nori_testdir::TempDir::new("plugins-restore-what");
        let session = Arc::new(Session::default());
        let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
        plugins.set_transport(Some(session.web.clone()));
        let repo = "https://friend.example/index.json";
        add_repo(&session, &plugins, repo);
        let index = |pkg: &[u8], seed| format!(r#"{{"plugins": [{{"id": "{ID}", "name": "Test", "versions": [{}]}}]}}"#, listed("0.1.0", pkg, seed));
        *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index(&pkg, None).into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), pkg.clone())];
        let offer = nori_tasks::block_on(plugins.offers()).offers.into_iter().find(|o| o.id == ID).unwrap();
        nori_tasks::block_on(plugins.install_version(offer.versions[0].clone())).unwrap();
        let kept = plugins.kept();
        *session.web.serves.lock().unwrap() = vec![(repo.to_string(), index(&served, seed).into_bytes()), ("https://friend.example/t-0.1.0.noriplugin".into(), served)];

        let elsewhere = nori_testdir::TempDir::new("plugins-restore-what-here");
        let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
        restored.set_transport(Some(session.web.clone()));
        let back = nori_tasks::block_on(restored.restore(kept));
        assert!(matches!(back[0].outcome, nori_plugins::PluginReturn::Unavailable { .. }), "{case}: {:?}", back[0].outcome);
        assert!(restored.installed().is_empty(), "{case}: nothing installed");
    }
}

/// An unsigned plugin's store goes back only to the package backed up, or one from its repo: another
/// unsigned plugin of the same id, from a file, takes neither the store nor its being on.
#[test]
fn a_restore_gives_an_unrelated_unsigned_plugin_nothing() {
    let dir = nori_testdir::TempDir::new("plugins-restore-unsigned");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("")).unwrap();
    plugins.set(ID.into(), "gain".into(), Value::Level(1.5));
    let kept = plugins.kept();
    for (here, back) in [(fixture(""), Some(Value::Level(1.5))), (rebuilt(), None)] {
        let elsewhere = nori_testdir::TempDir::new("plugins-restore-unsigned-here");
        let restored = Plugins::open(elsewhere.path().to_path_buf(), session.clone());
        restored.install(&here).unwrap();
        restored.turn(ID.into(), false);
        nori_tasks::block_on(restored.restore(kept.clone()));
        assert_eq!(restored.rows(ID).get("gain"), back.as_ref(), "{here:?}");
        assert_eq!(restored.installed()[0].enabled, back.is_some(), "{here:?}");
    }
}

/// Turns plugin `id` on in `dir`'s index without starting it, as a run before left it.
fn left_on(dir: &std::path::Path, id: &str) {
    let path = dir.join("index.msgpack");
    let mut index: serde_json::Value = rmp_serde::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    index["plugin"].as_array_mut().unwrap().iter_mut().filter(|p| p["id"] == id).for_each(|p| p["enabled"] = true.into());
    std::fs::write(path, rmp_serde::to_vec_named(&index).unwrap()).unwrap();
}

#[test]
fn a_plugin_nori_stopped_in_is_off_at_the_next_start() {
    let dir = nori_testdir::TempDir::new("plugins-crashed");
    let open = || {
        nori_plugins::testing::marks_released(dir.path());
        Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()))
    };
    let first = open();
    first.install(&fixture("")).unwrap();
    first.turn(ID.into(), false);
    drop(first);
    left_on(dir.path(), ID);
    let plugins = open();
    assert_eq!(plugins.take_safe_start(), None);
    plugins.started();
    nori_plugins::testing::stop_in_a_call(&plugins, ID);
    drop(plugins);

    let next = open();
    assert_eq!(next.take_safe_start(), Some(SafeStart::Crashed { plugins: vec![ID.to_string()] }));
    assert_eq!(next.take_safe_start(), None, "said once");
    assert!(!next.installed()[0].enabled && next.running().is_empty());
    drop(next);
    let after = open();
    assert_eq!((after.take_safe_start(), after.installed()[0].enabled), (None, false), "kept off");
    assert_eq!(after.cards("en".into())[0].stopped, Some(Stopped::Crashed), "its card says why, past the next start");
    assert!(after.report().contains("nori stopped while calling it"), "{}", after.report());

    after.turn(ID.into(), true);
    assert_eq!((after.cards("en".into())[0].stopped, after.running().len()), (None, 1), "started again");
    drop(after);
    assert_eq!(open().cards("en".into())[0].stopped, None);
}

#[test]
fn a_start_that_never_finished_starts_once_with_every_plugin_off() {
    let dir = nori_testdir::TempDir::new("plugins-start-crashed");
    let open = || {
        nori_plugins::testing::marks_released(dir.path());
        Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()))
    };
    let first = open();
    first.install(&fixture("")).unwrap();
    first.turn(ID.into(), false);
    drop(first);
    left_on(dir.path(), ID);
    drop(open());

    let safe = open();
    assert_eq!(safe.take_safe_start(), Some(SafeStart::AllOff));
    assert!(safe.running().is_empty() && safe.stages().is_empty() && safe.worker(ID).is_none(), "nothing runs");
    assert!(safe.installed()[0].enabled, "its own switch kept");
    assert_eq!(safe.cards("en".into())[0].stopped, Some(Stopped::ThisStart));
    assert!(safe.report().contains("safe mode"), "{}", safe.report());
    drop(safe);

    let again = open();
    assert_eq!(again.take_safe_start(), None, "once");
    assert_eq!(again.running().len(), 1);
    assert_eq!(again.cards("en".into())[0].stopped, None);
    again.started();
    drop(again);
    assert_eq!(open().take_safe_start(), None, "a start that finished");
}

#[test]
fn a_run_the_system_ended_crashed_in_nothing_it_left_unfinished() {
    let dir = nori_testdir::TempDir::new("plugins-killed");
    let open = |exit| {
        nori_plugins::testing::marks_released(dir.path());
        Plugins::open(dir.path().to_path_buf(), Arc::new(Session { last_exit: Some(exit), ..Session::default() }))
    };
    let first = open(LastExit::Unknown);
    first.install(&fixture("")).unwrap();
    first.turn(ID.into(), false);
    drop(first);
    left_on(dir.path(), ID);
    // Force stopped in its start, and in a call of the plugin's.
    let plugins = open(LastExit::Unknown);
    nori_plugins::testing::stop_in_a_call(&plugins, ID);
    drop(plugins);

    let next = open(LastExit::Killed);
    assert_eq!(next.take_safe_start(), None);
    assert!(next.installed()[0].enabled);
    assert_eq!(next.running().len(), 1);
}

#[test]
fn a_plugin_turned_on_in_a_safe_start_runs_and_the_others_wait() {
    let dir = nori_testdir::TempDir::new("plugins-start-turned-on");
    let open = || {
        nori_plugins::testing::marks_released(dir.path());
        Plugins::open(dir.path().to_path_buf(), Arc::new(Session::default()))
    };
    let first = open();
    first.install(&fixture("")).unwrap();
    first.install(&fixture("second")).unwrap();
    first.turn(ID.into(), false);
    first.turn(SECOND.into(), false);
    drop(first);
    left_on(dir.path(), ID);
    left_on(dir.path(), SECOND);
    drop(open());

    let safe = open();
    safe.turn(ID.into(), true);
    let running: Vec<String> = safe.running().into_iter().map(|i| i.manifest.id.clone()).collect();
    assert_eq!(running, vec![ID.to_string()]);
    let stopped: Vec<_> = safe.cards("en".into()).into_iter().map(|c| (c.id, c.stopped)).collect();
    assert_eq!(stopped, vec![(ID.to_string(), None), (SECOND.to_string(), Some(Stopped::ThisStart))]);
    safe.turn(SECOND.into(), true);
    assert_eq!(safe.running().len(), 2);
    assert_eq!(safe.take_safe_start(), None, "nothing is off to say");
    assert!(!safe.report().contains("safe mode"), "{}", safe.report());
}

#[test]
fn the_switch_turns_every_plugin_off_and_reports_say_so() {
    let dir = nori_testdir::TempDir::new("plugins-all-off");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    let w = plugins.worker(ID).unwrap();
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    let report = plugins.report();
    assert!(report.contains(&format!("{ID} 0.1.0, from a file, unsigned")) && report.contains("overrides playback.speed = 1.25"), "{report}");
    *session.all_off.lock().unwrap() = true;
    assert!(plugins.running().is_empty() && plugins.worker(ID).is_none() && plugins.menu_entries(nori_plugins::ItemKind::Song, "en".into()).is_empty());
    assert_eq!(plugins.overrides().len(), 1, "its layer is kept, left out by the settings, for when the switch goes back");
    assert!(plugins.report().starts_with("every plugin off (the switch)\n"));
    *session.all_off.lock().unwrap() = false;
    assert!(plugins.worker(ID).is_some());
}

/// Holds every request until the test lets them go, counting those asked and those dropped on their way.
#[derive(Default)]
struct Held {
    ways: Mutex<Ways>,
    changed: std::sync::Condvar,
    release: nori_tasks::Notify,
}

#[derive(Default, Clone, Copy)]
struct Ways {
    asked: u32,
    dropped: u32,
}

impl Held {
    fn count(&self, f: impl FnOnce(&mut Ways)) {
        f(&mut self.ways.lock().unwrap());
        self.changed.notify_all();
    }

    /// The counts once `done` holds of them, or once the test is stuck.
    fn until(&self, done: impl Fn(&Ways) -> bool) -> Ways {
        *self.changed.wait_timeout_while(self.ways.lock().unwrap(), nori_testdir::STUCK, |w| !done(w)).unwrap().0
    }
}

/// Counts its request as dropped unless it was answered.
struct OnItsWay<'a>(Option<&'a Held>);

impl Drop for OnItsWay<'_> {
    fn drop(&mut self) {
        if let Some(held) = self.0 {
            held.count(|w| w.dropped += 1);
        }
    }
}

#[async_trait::async_trait]
impl Transport for Held {
    async fn get(&self, _: String, _: u32) -> Result<TransportResponse, TransportError> {
        let mut way = OnItsWay(Some(self));
        let released = self.release.notified();
        self.count(|w| w.asked += 1);
        released.await;
        way.0 = None;
        Ok(TransportResponse { status: 200, body: b"ok".to_vec(), headers: Vec::new() })
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(e.url, e.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}

/// A hook or action has no waiting caller to cancel its unfinished requests.
#[test]
fn an_action_drops_unclaimed_requests_before_the_next_call() {
    let dir = nori_testdir::TempDir::new("plugins-drop-unclaimed");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(ID.into(), true);
    let worker = plugins.worker(ID).unwrap();
    let barrier = || assert_eq!(nori_tasks::block_on(worker.call(|_, _| Ok(()))), Some(()));
    barrier();
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    plugins.act(ID.into(), "unclaimed".into());
    barrier();
    let ways = held.until(|w| w.asked == 1);
    assert_eq!((ways.asked, ways.dropped), (1, 1));
}

#[test]
fn a_call_given_up_drops_its_requests() {
    let package = fixture("");
    // Two requests sent together, and one the plugin waits for in http.fetch.
    for (action, requests) in [("together", 2), ("put", 1)] {
        let dir = nori_testdir::TempDir::new("plugins-given-up");
        let session = Arc::new(Session::default());
        let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
        plugins.set_transport(Some(session.web.clone()));
        plugins.install(&package).unwrap();
        plugins.turn(ID.into(), true);
        let w = plugins.worker(ID).unwrap();
        assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1), "{action}: started over the web that answers");
        let held = Arc::new(Held::default());
        plugins.set_transport(Some(held.clone()));
        let mut given_up = Box::pin(w.call(move |s, p| p.nori_plugin_lifecycle().call_action(s, action)));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(given_up.as_mut(), &mut cx).is_pending(), "{action}");
        assert_eq!(held.until(|w| w.asked == requests).asked, requests, "{action}: requests on their way");
        drop(given_up);
        let (tx, rx) = std::sync::mpsc::channel();
        let next = w.clone();
        std::thread::spawn(move || tx.send(nori_tasks::block_on(next.call(|_, _| Ok(2)))));
        assert_eq!(rx.recv_timeout(nori_testdir::STUCK), Ok(Some(2)), "{action}: the next call goes on");
        assert_eq!(held.until(|w| w.dropped == requests).dropped, requests, "{action}: requests dropped");
    }
}

/// Each keystroke drops the search before it: its request goes, and the next is answered.
#[test]
fn a_search_typed_over_drops_its_request() {
    let dir = nori_testdir::TempDir::new("plugins-search-typed-over");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("companion")).unwrap();
    assert!(nori_tasks::block_on(plugins.search(ID, "web")).is_some(), "started over the web that answers");
    let held = Arc::new(Held::default());
    plugins.set_transport(Some(held.clone()));
    let mut typed_over = Box::pin(plugins.search(ID, "web"));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::future::Future::poll(typed_over.as_mut(), &mut cx).is_pending());
    assert_eq!(held.until(|w| w.asked == 1).asked, 1, "its request is on its way");
    drop(typed_over);
    assert_eq!(held.until(|w| w.dropped == 1).dropped, 1, "dropped with it");
    let (tx, rx) = std::sync::mpsc::channel();
    let next = plugins.clone();
    std::thread::spawn(move || tx.send(ids(nori_tasks::block_on(next.search(ID, "blue")))));
    assert_eq!(rx.recv_timeout(nori_testdir::STUCK), Ok(Some(vec!["test-blue b".into(), "test-blue a".into()])), "the next is answered");
}

#[test]
fn waiting_for_no_requests_answers_at_once() {
    let dir = nori_testdir::TempDir::new("plugins-wait-none");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.set_transport(Some(session.web.clone()));
    plugins.install(&fixture("")).unwrap();
    let w = plugins.worker(ID).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(nori_tasks::block_on(w.call(|s, p| p.nori_plugin_lifecycle().call_action(s, "wait-none")))));
    assert_eq!(rx.recv_timeout(nori_testdir::STUCK), Ok(Some(())), "its thread held for good");
    let said = session.notices.lock().unwrap().iter().find(|(w, _)| w == "waited").map(|(_, a)| a.clone());
    assert_eq!(said, Some(vec![u64::MAX.to_string()]));
}

#[test]
fn unsupported_or_disabled_progress_does_not_allocate_or_wake_worker() {
    use nori_plugins::wit::provider_progress::{Progress, State};
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let dir = nori_testdir::TempDir::new("plugins-progress-zero-cost");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    plugins.install(&fixture("rows-only")).unwrap();
    let worker = plugins.worker(ID).unwrap();
    assert!(!plugins.supports_progress(ID));
    assert!(!worker.supports_progress());

    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(allocations(|| {
        for _ in 0..100 {
            assert!(!plugins.supports_progress(ID));
            assert!(!worker.supports_progress());
            let mut save = std::pin::pin!(worker.save_progress(Progress { id: String::new(), position_ms: 1_000, state: State::Playing }));
            assert!(matches!(save.as_mut().poll(&mut cx), Poll::Ready(Some(None))));
            let mut resume = std::pin::pin!(worker.resume_position(String::new()));
            assert_eq!(resume.as_mut().poll(&mut cx), Poll::Ready(None));
        }
    }), 0);

    plugins.install(&fixture("")).unwrap();
    assert!(plugins.supports_progress(ID));
    *session.all_off.lock().unwrap() = true;
    assert_eq!(allocations(|| {
        for _ in 0..100 {
            assert!(!plugins.supports_progress(ID));
        }
    }), 0);
}
