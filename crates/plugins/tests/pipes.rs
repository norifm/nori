//! Pipes over the test plugin (fixture/src/pipes.rs): the Unix sockets of other programs, by the names
//! its manifest lists and the user allowed, in the folders the host looks in. Windows' named pipes are
//! checked in pipes.rs.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use nori_plugins::testing::{fixture, FIXTURE as ID};
use nori_plugins::{PipeGrant, Plugins, Side, Value};
use nori_testdir::STUCK;

/// What runs once, when a plugin stops browsing the LAN.
type OnBrowse = Mutex<Option<Box<dyn FnOnce() + Send>>>;

/// Looks for pipes in `folders`, and keeps the notices; `all_off` is the switch over every plugin.
struct Session {
    folders: Vec<PathBuf>,
    notices: Mutex<Vec<(String, String)>>,
    noticed: Condvar,
    all_off: AtomicBool,
    stopped_browsing: OnBrowse,
}

impl Session {
    fn new(folders: Vec<PathBuf>) -> Arc<Session> {
        Arc::new(Session { folders, notices: Mutex::default(), noticed: Condvar::new(), all_off: AtomicBool::new(false), stopped_browsing: Mutex::default() })
    }

    /// The notice named `what`, once it comes; the one it takes is gone after.
    fn heard(&self, what: &str) -> String {
        let notices = self.notices.lock().unwrap();
        let (mut notices, waited) = self.noticed.wait_timeout_while(notices, STUCK, |n| !n.iter().any(|(w, _)| w == what)).unwrap();
        assert!(!waited.timed_out(), "no {what} notice");
        let at = notices.iter().position(|(w, _)| w == what).unwrap();
        notices.remove(at).1
    }
}

impl Side for Session {
    fn stored(&self, _: &str) -> Option<Value> {
        None
    }
    fn effective(&self, _: &str) -> Option<Value> {
        None
    }
    fn laid(&self, _: &str) {}
    fn status(&self, _: &str, _: &str, _: &str, _: &[String]) {}
    fn shown(&self, _: &str, _: &str, _: bool, _: bool) {}
    fn notice(&self, _: &str, _: bool, words: &str, args: &[String]) {
        self.notices.lock().unwrap().push((words.to_string(), args[0].clone()));
        self.noticed.notify_all();
    }
    fn pipe_folders(&self) -> Vec<PathBuf> {
        self.folders.clone()
    }
    fn all_off(&self) -> bool {
        self.all_off.load(Ordering::Relaxed)
    }
    fn browse(&self, _: &str, on: bool) {
        let then = if on { None } else { self.stopped_browsing.lock().unwrap().take() };
        then.into_iter().for_each(|run| run());
    }
}

/// Runs `<what>:<arg>`, waits for it, and answers what it said: its own notice, none an action before
/// left.
fn act(plugins: &Plugins, session: &Session, what: &str, arg: &str) -> String {
    session.notices.lock().unwrap().clear();
    plugins.act(ID.into(), format!("{what}:{arg}"));
    let w = plugins.worker(ID).unwrap();
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    let notices = session.notices.lock().unwrap();
    let said: Vec<&String> = notices.iter().filter(|(w, _)| w == what).map(|(_, a)| a).collect();
    assert_eq!(said.len(), 1, "{what}:{arg} says once");
    said[0].clone()
}

/// A socket listening at `path`, none there before.
fn listen(path: &Path) -> UnixListener {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path).unwrap()
}

/// A program at `path` taking one connection: it reads "ping", writes `answer` (or, with none, closes),
/// tells `answered`, then holds the connection until the plugin lets it go.
struct Program {
    thread: JoinHandle<()>,
    answered: Receiver<()>,
}

impl Program {
    fn at(path: &Path, answer: Option<&'static str>) -> Program {
        let listener = listen(path);
        let (tx, answered) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut ping = [0; 4];
            conn.read_exact(&mut ping).unwrap();
            assert_eq!(&ping, b"ping");
            match answer {
                Some(words) => conn.write_all(words.as_bytes()).unwrap(),
                None => conn.shutdown(std::net::Shutdown::Both).unwrap(),
            }
            tx.send(()).unwrap();
            ended(&mut conn);
        });
        Program { thread, answered }
    }
}

/// Reads `conn` to its end.
fn ended(conn: &mut UnixStream) {
    let mut rest = Vec::new();
    let _ = conn.read_to_end(&mut rest);
}

/// Opens `name`, says "ping" to `program` there and hears its answer, then closes the pipe; what it heard.
fn talk(plugins: &Plugins, session: &Session, name: &str, program: Program, answer_len: usize) -> String {
    assert_eq!(act(plugins, session, "pipe-open", name), "open", "{name}");
    assert_eq!(act(plugins, session, "pipe-say", "ping"), "said", "{name}");
    program.answered.recv_timeout(STUCK).unwrap();
    let heard = act(plugins, session, "pipe-hear", &answer_len.to_string());
    assert_eq!(act(plugins, session, "pipe-close", ""), "closed");
    program.thread.join().unwrap();
    heard
}

fn installed(dir: &Path, session: &Arc<Session>, features: &str) -> Arc<Plugins> {
    let plugins = Plugins::open(dir.join("plugins"), session.clone());
    let preview = plugins.preview_file(fixture(features).to_string_lossy().into_owned(), "en".into()).unwrap();
    plugins.install_preview(preview).unwrap();
    plugins
}

#[test]
fn a_plugin_opens_only_the_pipes_it_names_where_programs_keep_them() {
    // Short names: a socket's path takes at most 104 bytes on macOS.
    let dir = nori_testdir::TempDir::new("pp");
    let (run, tmp) = (dir.join("r"), dir.join("t"));
    let _shadowed = listen(&tmp.join("discord-ipc-2"));
    let _unlisted = listen(&run.join("other-ipc-0"));
    let _bus = listen(&run.join("bus"));
    let session = Session::new(vec![run.clone(), tmp.clone()]);
    let plugins = installed(&dir, &session, "");

    for (name, path, answer) in [
        ("discord-ipc-1", tmp.join("discord-ipc-1"), Some("later folder")),
        ("discord-ipc-2", run.join("discord-ipc-2"), Some("first folder")),
        ("discord-ipc-3", run.join("app/x/discord-ipc-3"), Some("flatpak")),
        ("discord-ipc-5", run.join("snap.x/discord-ipc-5"), Some("snap")),
        ("discord-ipc-4", run.join("discord-ipc-4"), None),
    ] {
        let program = Program::at(&path, answer);
        assert_eq!(talk(&plugins, &session, name, program, answer.map_or(1, str::len)), answer.unwrap_or(""), "{name}");
    }
    let absolute = run.join("discord-ipc-2");
    for (name, said) in [
        ("discord-ipc-9", "ErrorKind::NotFound"),
        ("other-ipc-0", "ErrorKind::Refused"),
        ("bus", "ErrorKind::Refused"),
        ("mpvsocket", "ErrorKind::Refused"),
        ("discord-ipc-../other-ipc-0", "ErrorKind::Refused"),
        ("app/x/discord-ipc-3", "ErrorKind::Refused"),
        (absolute.to_str().unwrap(), "ErrorKind::Refused"),
        ("discord-ipc-*", "ErrorKind::Refused"),
    ] {
        assert_eq!(act(&plugins, &session, "pipe-open", name), said, "{name}");
    }
}

/// A link, at the socket or at a folder above it, takes the name nowhere else; nor does a folder anyone
/// may write in.
#[test]
fn links_and_shared_folders_reach_no_other_socket() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = nori_testdir::TempDir::new("pl");
    let (run, elsewhere, shared) = (dir.join("r"), dir.join("e"), dir.join("w"));
    let _target = listen(&elsewhere.join("discord-ipc-6"));
    let _in_shared = listen(&shared.join("discord-ipc-7"));
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
    std::fs::create_dir_all(run.join("app")).unwrap();
    symlink(elsewhere.join("discord-ipc-6"), run.join("discord-ipc-5")).unwrap();
    symlink(&elsewhere, run.join("app/linked")).unwrap();
    let session = Session::new(vec![run, shared]);
    let plugins = installed(&dir, &session, "");
    for (name, said) in [("discord-ipc-5", "ErrorKind::Refused"), ("discord-ipc-6", "ErrorKind::NotFound"), ("discord-ipc-7", "ErrorKind::NotFound")] {
        assert_eq!(act(&plugins, &session, "pipe-open", name), said, "{name}");
    }
}

/// A way a plugin stops.
type Stopping = dyn Fn(&Plugins, &Session);

/// Turned off, or every plugin turned off by their switch, a plugin's pipes close at once: a read or a
/// write waiting on a program that says or takes nothing ends then, not at its deadline.
#[test]
fn turning_a_plugin_off_ends_what_waits_on_its_pipes() {
    let dir = nori_testdir::TempDir::new("ps");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let turned_off = |plugins: &Plugins, _: &Session| plugins.turn(ID.into(), false);
    let all_off = |plugins: &Plugins, session: &Session| {
        session.all_off.store(true, Ordering::Relaxed);
        plugins.switched();
    };
    // A write the stop cut fails, or the next one, refused.
    let flood: &[&str] = &["ErrorKind::Network", "ErrorKind::Refused"];
    let cases: [(&str, &str, &[&str], &Stopping); 4] = [
        ("discord-ipc-1", "pipe-wait:60000", &["ErrorKind::Refused"], &turned_off),
        ("discord-ipc-2", "pipe-flood:", flood, &turned_off),
        ("discord-ipc-3", "pipe-wait:60000", &["ErrorKind::Refused"], &all_off),
        ("discord-ipc-4", "pipe-flood:", flood, &all_off),
    ];
    for (name, waits, ended_with, stop) in cases {
        session.all_off.store(false, Ordering::Relaxed);
        plugins.switched();
        let listener = listen(&run.join(name));
        // Takes the connection and nothing from it until the test lets it go.
        let (release, released) = mpsc::channel::<()>();
        let program = std::thread::spawn(move || {
            let conn = listener.accept().unwrap();
            let _ = released.recv();
            drop(conn);
        });
        plugins.turn(ID.into(), true);
        assert_eq!(act(&plugins, &session, "pipe-open", name), "open");
        plugins.act(ID.into(), waits.into());
        // The read or write under way before the stop.
        let until = std::time::Instant::now() + STUCK;
        while !plugins.pipe_busy(ID) {
            assert!(std::time::Instant::now() < until, "{waits} never began");
            std::thread::yield_now();
        }
        stop(&plugins, &session);
        let what = waits.split_once(':').unwrap().0;
        let heard = session.heard(what);
        assert!(ended_with.contains(&heard.as_str()), "{what}: {heard}");
        drop(release);
        program.join().unwrap();
    }
}

/// A plugin holds a few pipes at once, reads at least a byte and writes at most 64 KiB at a time.
#[test]
fn a_plugin_holds_few_pipes_and_moves_bounded_bytes() {
    let dir = nori_testdir::TempDir::new("pq");
    let path = dir.join("r").join("discord-ipc-0");
    let listener = listen(&path);
    let session = Session::new(vec![dir.join("r")]);
    let plugins = installed(&dir, &session, "");
    // Takes each connection, and reads each to its end.
    let program = std::thread::spawn(move || {
        let mut conns: Vec<UnixStream> = (0..8).map(|_| listener.accept().unwrap().0).collect();
        conns.iter_mut().for_each(ended);
        ended(&mut listener.accept().unwrap().0);
    });
    for _ in 0..8 {
        assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    }
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused", "eight at once at most");
    assert_eq!(act(&plugins, &session, "pipe-read", "0"), "ErrorKind::Other", "a read of nothing");
    assert_eq!(act(&plugins, &session, "pipe-write", &(64 * 1024 + 1).to_string()), "ErrorKind::Other", "a write over 64 KiB");
    assert_eq!(act(&plugins, &session, "pipe-close", ""), "closed");
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open", "closed, they make room");
    assert_eq!(act(&plugins, &session, "pipe-close", ""), "closed");
    program.join().unwrap();
}

/// A version installed without its sheet and without its author's pinned key (a file, an unsigned
/// update) opens none of the pipes allowed before: they wait until the user allows them again.
#[test]
fn pipes_wait_to_be_allowed_after_an_unsigned_update() {
    let dir = nori_testdir::TempDir::new("pg");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "fewer-pipes");
    let grant = |name: &str, prefix| PipeGrant { name: name.into(), prefix };
    let card = |plugins: &Plugins| plugins.cards("en".into()).into_iter().find(|c| c.id == ID).unwrap();
    assert_eq!((card(&plugins).pipes, card(&plugins).pipes_asked), (vec![grant("discord-ipc-0", false)], vec![]), "its sheet showed one");
    let discord = Program::at(&run.join("discord-ipc-0"), Some("discord"));
    assert_eq!(talk(&plugins, &session, "discord-ipc-0", discord, 7), "discord");

    plugins.install(&fixture("")).unwrap();
    let c = card(&plugins);
    assert_eq!((c.pipes, c.pipes_asked.clone()), (vec![], vec![grant("discord-ipc-", true)]), "the update's pipes wait");
    let _discord = listen(&run.join("discord-ipc-0"));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");

    assert_eq!(plugins.allow_pipes(ID.into(), c.package_id.clone().unwrap(), c.pipes_asked), Ok(()));
    assert_eq!(card(&plugins).pipes_asked, vec![], "allowed");
    let reopened = Plugins::open(dir.join("plugins"), session.clone());
    assert_eq!(card(&reopened).pipes, vec![grant("discord-ipc-", true)], "kept beside the package");
    drop(reopened);
    let discord = Program::at(&run.join("discord-ipc-1"), Some("discord"));
    assert_eq!(talk(&plugins, &session, "discord-ipc-1", discord, 7), "discord");

    plugins.uninstall(ID.into());
    plugins.install(&fixture("")).unwrap();
    assert_eq!(card(&plugins).pipes, vec![], "installed new without a sheet, it opens none");
}

/// What another nori sharing the plugins folder (the terminal beside the desktop) put in a plugin's place
/// opens none of the pipes allowed for the package it replaced, though this one's instances started
/// with them.
#[test]
fn a_package_replaced_beside_it_opens_no_pipes_allowed_for_the_one_before() {
    let dir = nori_testdir::TempDir::new("pr");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    // The instance is made first: one made after the replacement isn't made at all.
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    let other = Plugins::open(dir.join("plugins"), session.clone());
    other.install(&fixture("fewer-pipes")).unwrap();
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");
}

/// An instance of a stopped plugin opens no pipe, nor does a fresh one its worker makes after a failed
/// call: only a start after the stop takes the pipes allowed then.
#[test]
fn a_stopped_plugins_worker_opens_no_pipe_again() {
    let dir = nori_testdir::TempDir::new("pw");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    let w = plugins.worker(ID).unwrap();
    plugins.turn(ID.into(), false);
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Err::<(), _>(wasmtime::Error::msg("fails")))), None);
    session.notices.lock().unwrap().clear();
    assert_eq!(nori_tasks::block_on(w.call(|s, p| p.nori_plugin_lifecycle().call_action(s, "pipe-open:discord-ipc-0"))), Some(()));
    assert_eq!(session.heard("pipe-open"), "ErrorKind::Refused", "a fresh instance of the old worker");
    plugins.turn(ID.into(), true);
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open", "started again");
}

/// The test plugin's folder with one more file, as another build of it: the same manifest, other bytes.
fn rebuilt() -> PathBuf {
    let folder = fixture("");
    std::fs::write(folder.join("README.md"), "another build").unwrap();
    folder
}

/// A worker never runs a package another nori put in place after this one read the plugin's manifest: its
/// code would run with the reach of the manifest read.
#[test]
fn a_worker_runs_no_package_put_in_place_since_its_manifest_was_read() {
    let dir = nori_testdir::TempDir::new("pc");
    let session = Session::new(vec![dir.join("r")]);
    let plugins = installed(&dir, &session, "");
    plugins.turn(ID.into(), false);
    let other = Plugins::open(dir.join("plugins"), session.clone());
    other.install(&fixture("fewer-pipes")).unwrap();
    // Made now, from the manifest this nori read before.
    plugins.turn(ID.into(), true);
    let w = plugins.worker(ID).unwrap();
    assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), None);
}

/// A pipe open in one nori goes once another nori sharing the plugins folder puts another package in the
/// plugin's place: its next read or write is refused.
#[test]
fn a_pipe_open_ends_when_another_nori_replaces_the_package() {
    let dir = nori_testdir::TempDir::new("pe");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let listener = listen(&run.join("discord-ipc-0"));
    let program = std::thread::spawn(move || ended(&mut listener.accept().unwrap().0));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    Plugins::open(dir.join("plugins"), session.clone()).install(&fixture("fewer-pipes")).unwrap();
    assert_eq!(act(&plugins, &session, "pipe-say", "ping"), "ErrorKind::Refused");
    assert_eq!(act(&plugins, &session, "pipe-close", ""), "closed");
    program.join().unwrap();
}

/// The same bytes installed again without their sheet open none of the pipes allowed before, in any nori
/// sharing the plugins folder.
#[test]
fn the_same_bytes_installed_again_without_their_sheet_open_no_pipe_anywhere() {
    let dir = nori_testdir::TempDir::new("pi");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    Plugins::open(dir.join("plugins"), session.clone()).install(&fixture("")).unwrap();
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");
}

/// A worker opens no pipe for a later install of its package, though that install's sheet allowed them
/// again: it runs the install before.
#[test]
fn a_worker_opens_no_pipe_for_a_later_install_of_its_package() {
    let dir = nori_testdir::TempDir::new("pl");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    let other = Plugins::open(dir.join("plugins"), session.clone());
    let preview = other.preview_file(fixture("").to_string_lossy().into_owned(), "en".into()).unwrap();
    other.install_preview(preview).unwrap();
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");
}

/// A plugin another nori sharing the plugins folder turned off opens no pipe here.
#[test]
fn a_plugin_turned_off_in_another_nori_opens_no_pipe() {
    let dir = nori_testdir::TempDir::new("pf");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    Plugins::open(dir.join("plugins"), session.clone()).turn(ID.into(), false);
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");
}

/// With the switch over every plugin off, no instance opens a pipe, though nothing told the host yet (a
/// restore of the settings sets it).
#[test]
fn with_every_plugin_off_no_instance_opens_a_pipe() {
    let dir = nori_testdir::TempDir::new("po");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let _discord = listen(&run.join("discord-ipc-0"));
    let w = plugins.worker(ID).unwrap();
    session.all_off.store(true, Ordering::Relaxed);
    session.notices.lock().unwrap().clear();
    assert_eq!(nori_tasks::block_on(w.call(|s, p| p.nori_plugin_lifecycle().call_action(s, "pipe-open:discord-ipc-0"))), Some(()));
    assert_eq!(session.heard("pipe-open"), "ErrorKind::Refused");
}

/// A restore that comes back with every plugin off closes the pipes of the plugins it leaves alone too.
#[test]
fn a_restore_with_every_plugin_off_closes_every_pipe() {
    let dir = nori_testdir::TempDir::new("pb");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = installed(&dir, &session, "");
    let listener = listen(&run.join("discord-ipc-0"));
    let (release, released) = mpsc::channel::<()>();
    let program = std::thread::spawn(move || {
        let conn = listener.accept().unwrap();
        let _ = released.recv();
        drop(conn);
    });
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
    plugins.act(ID.into(), "pipe-wait:60000".into());
    session.all_off.store(true, Ordering::Relaxed);
    nori_tasks::block_on(plugins.restore(Default::default()));
    assert_eq!(session.heard("pipe-wait"), "ErrorKind::Refused");
    drop(release);
    program.join().unwrap();
}

/// Allowing the pipes a sheet showed is refused once another package is in the plugin's place: the
/// package that came meanwhile waits for a sheet of its own.
#[test]
fn allowing_pipes_after_the_package_changed_is_refused() {
    let dir = nori_testdir::TempDir::new("pa");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = Plugins::open(dir.join("plugins"), session.clone());
    plugins.install(&fixture("")).unwrap();
    let card = || plugins.cards("en".into()).into_iter().find(|c| c.id == ID).unwrap();
    let shown = card();
    assert_eq!(shown.pipes_asked, vec![PipeGrant { name: "discord-ipc-".into(), prefix: true }]);
    plugins.install(&rebuilt()).unwrap();
    assert!(plugins.allow_pipes(ID.into(), shown.package_id.clone().unwrap(), shown.pipes_asked.clone()).is_err(), "refused");
    assert_eq!((card().pipes, card().pipes_asked), (vec![], shown.pipes_asked), "still asked");
    let _discord = listen(&run.join("discord-ipc-0"));
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "ErrorKind::Refused");
}

/// A worker made while a stop is under way (allowing pipes restarts the plugin, and its stop lets go of
/// what it browses) opens the pipes allowed from then on.
#[test]
fn a_worker_made_during_a_stop_opens_the_pipes_allowed_then() {
    let dir = nori_testdir::TempDir::new("pv");
    let run = dir.join("r");
    let session = Session::new(vec![run.clone()]);
    let plugins = Plugins::open(dir.join("plugins"), session.clone());
    plugins.install(&fixture("")).unwrap();
    let _discord = listen(&run.join("discord-ipc-0"));
    plugins.act(ID.into(), "browse".into());
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    let me = Arc::downgrade(&plugins);
    *session.stopped_browsing.lock().unwrap() = Some(Box::new(move || drop(me.upgrade().unwrap().worker(ID))));
    let card = plugins.cards("en".into()).into_iter().find(|c| c.id == ID).unwrap();
    plugins.allow_pipes(ID.into(), card.package_id.unwrap(), card.pipes_asked).unwrap();
    assert!(session.stopped_browsing.lock().unwrap().is_none(), "a worker was made during the stop");
    assert_eq!(act(&plugins, &session, "pipe-open", "discord-ipc-0"), "open");
}
