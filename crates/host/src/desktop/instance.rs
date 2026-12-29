//! One app per data directory: the desktop app or a terminal holds the directory's one lock, [`LOCK`],
//! for its whole run, and a launch that finds it held is told which app holds it, from the holder's note
//! ([`NOTE`]). Of launches at once, one takes it.
//!
//! A later desktop launch with the same directory as a running desktop app asks it to show its window
//! (and to open the server its command line names) over a loopback port and ends. The launch's
//! activation token, which the system gave it to bring a window forward, goes along.
//!
//! The launch sends `show <ask token>` and waits for the holder's answer token before sending the
//! server and activation token. The holder replies `shown`, `busy` if it cannot show the window, or
//! `ending` if it is shutting down. Only an ending or missing holder should release its lock. A launch
//! that waits longer than [`LET_GO_WAIT`] for that lock reports [`Claim::Stuck`]. Only a file system
//! that locks nothing lets the app run without a lock.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nori_core::locked::Locked;

use super::folder::Client;
use crate::GivenServer;

/// Locked for the whole run of the app on the directory; the system frees it when the process ends,
/// however it ends. Named for the desktop app, which alone took it in 1.3.0: a 1.3.0 desktop app is kept
/// out too.
const LOCK: &str = "desktop.lock";
/// The holder's note: a desktop app's port, process id, ask token and answer token; a terminal's
/// [`TERMINAL`]. A launch locks it before it tries `LOCK` and keeps it locked until it holds `LOCK` or
/// gives up, so while one launch asks or waits, no other reads the file or takes the directory. A file
/// apart from `LOCK`, which Windows lets no other process read while it is locked.
const NOTE: &str = "desktop.port";
/// A terminal's note.
const TERMINAL: &str = "terminal";
/// How long a later launch waits for the running app to show its window, covering the app still
/// starting; the running app waits as long for a connection's ask line.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// Connections the running app reads asks from at once, each on a thread of its own; later ones are
/// told it is busy.
const MOST_ASKING: usize = 8;
/// How long a launch waits for an ending app to let go of the directory, or for another launch to finish
/// asking, before it calls the app stuck: past the ending app's own limit (`watch::ending`).
const LET_GO_WAIT: Duration = Duration::from_secs(30);
/// How often a waiting launch tries the lock again.
const LOCK_TRY: Duration = Duration::from_millis(50);
/// The running app's answer that its window shows. Nightlies before 1.3.0 read any first byte, the answer
/// token's first, as this answer.
const SHOWN: &[u8] = b"shown\n";
/// The running app's answer that it is ending and shows no window.
const ENDING: &[u8] = b"ending\n";
/// The app is still running but cannot take the request or show its window.
const BUSY: &[u8] = b"busy\n";
/// The longest line a server's fields make, hex coded: longer is no server.
const GIVEN_MOST: u64 = 16 << 10;

/// What a launch found in its data directory.
pub enum Claim {
    /// This process is the directory's app until the value is dropped.
    Held(Held),
    /// The desktop app already running on the directory showed its window.
    Shown,
    /// The desktop app running on the directory did not show its window: it is busy.
    Unanswered,
    /// The app on the directory neither answers nor lets go of it, or another launch holds the directory's
    /// note that long: hung ([`LET_GO_WAIT`]).
    Stuck,
    /// Another client runs on the directory: a terminal, or, to a terminal, the desktop app.
    Running(Client),
    /// The directory's file system locks no files (some network shares): the app runs without the lock,
    /// as before 1.3.0.
    Unlocked(io::Error),
}

/// The directory's lock, and a desktop app's door later launches ask at.
pub struct Held {
    door: Option<Door>,
    _lock: Locked,
}

/// The port later desktop launches ask on.
struct Door {
    listener: TcpListener,
    /// What an ask carries.
    ask: String,
    /// The answer to `ask`: never sent before it, so another program on a stale port cannot say it.
    proof: String,
    /// How long a connection has to send its ask line.
    wait: Duration,
    /// Connections being read now, at most [`MOST_ASKING`].
    asking: Arc<AtomicUsize>,
}

/// A later launch's ask to show the window. It waits for `answer`; dropped unanswered, as an app that is
/// ending drops it, it is told the app is ending.
pub struct Ask {
    stream: Option<TcpStream>,
    given: Given,
}

/// What a later launch hands the running app.
#[derive(Debug, Default, PartialEq)]
pub struct Given {
    /// The server its command line names.
    pub server: Option<GivenServer>,
    /// The pairing code or jam invitation it was opened with (a `nori://` link clicked anywhere).
    pub link: Option<String>,
    /// The token the system gave it to bring a window forward (Wayland's `XDG_ACTIVATION_TOKEN`).
    pub activation: Option<String>,
}

/// Takes `data` for `client`, this process; a desktop launch finding the desktop app there asks it to
/// show its window, with `given`.
pub fn claim(data: &Path, client: Client, given: &Given) -> io::Result<Claim> {
    match claim_waiting(data, client, given, ANSWER_WAIT, LET_GO_WAIT) {
        // A folder or files another user owns (nori started once with sudo), a read-only home, a full disk:
        // the app opens and says nothing is saved, rather than end with no window.
        Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::StorageFull) => Ok(Claim::Unlocked(e)),
        claimed => claimed,
    }
}

/// As [`claim`], a launch waiting `answer` for each answer and `let_go` for a lock; a desktop app holding
/// the directory gives each later launch `answer` to ask.
fn claim_waiting(data: &Path, client: Client, given: &Given, answer: Duration, let_go: Duration) -> io::Result<Claim> {
    let note = note_file(data)?;
    // Another launch holds it while it asks the app or waits for it: an answer and a let-go at most.
    match lock_within(&note, answer + let_go) {
        Ok(true) => {}
        Ok(false) => return Ok(Claim::Stuck),
        Err(e) if locks_nothing(&e) => return Ok(Claim::Unlocked(e)),
        Err(e) => return Err(e),
    }
    // Unlocked when this returns, however it returns.
    let mut note = Locked(note);
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(data.join(LOCK))?;
    let lock = match lock.try_lock() {
        Ok(()) => Locked(lock),
        Err(TryLockError::WouldBlock) => {
            let mut said = String::new();
            note.0.read_to_string(&mut said)?;
            let running = if said.starts_with(TERMINAL) { Client::Terminal } else { Client::Desktop };
            if (client, running) != (Client::Desktop, Client::Desktop) {
                return Ok(Claim::Running(running));
            }
            match ask(&said, given, answer) {
                Asked::Shown => return Ok(Claim::Shown),
                Asked::Silent => return Ok(Claim::Unanswered),
                Asked::Gone => {
                    if !lock_within(&lock, let_go)? {
                        return Ok(Claim::Stuck);
                    }
                    Locked(lock)
                }
            }
        }
        Err(TryLockError::Error(e)) if locks_nothing(&e) => return Ok(Claim::Unlocked(e)),
        Err(TryLockError::Error(e)) => return Err(e),
    };
    #[cfg(unix)]
    note.0.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    note.0.set_len(0)?;
    note.0.rewind()?;
    let door = match client {
        Client::Terminal => {
            note.0.write_all(TERMINAL.as_bytes())?;
            None
        }
        Client::Desktop => {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let (ask, proof) = (token(), token());
            write!(note.0, "{} {} {ask} {proof}", listener.local_addr()?.port(), std::process::id())?;
            Some(Door { listener, ask, proof, wait: answer, asking: Arc::default() })
        }
    };
    Ok(Claim::Held(Held { door, _lock: lock }))
}

/// Locks `file` once it comes free within `wait`: whether it did.
fn lock_within(file: &File, wait: Duration) -> io::Result<bool> {
    let until = std::time::Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if std::time::Instant::now() < until => std::thread::sleep(LOCK_TRY),
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Whether locking failed with `e` because the file system locks no files.
fn locks_nothing(e: &io::Error) -> bool {
    #[cfg(unix)]
    let code = e.raw_os_error() == Some(libc::ENOLCK);
    #[cfg(windows)]
    let code = e.raw_os_error().is_some_and(|c| [windows_sys::Win32::Foundation::ERROR_NOT_SUPPORTED, windows_sys::Win32::Foundation::ERROR_INVALID_FUNCTION].contains(&(c as u32)));
    #[cfg(not(any(unix, windows)))]
    let code = false;
    code || e.kind() == io::ErrorKind::Unsupported
}

/// The note file of `data`. A desktop app's tokens let whoever reads them open a server in it: on Unix
/// only this user may read it; on Windows it takes the folder's access list, which in %LOCALAPPDATA% is
/// the user's.
fn note_file(data: &Path) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(data.join(NOTE))
}

/// What the holder of a directory answered an ask.
#[derive(Debug, PartialEq)]
enum Asked {
    /// Its window shows: it said so with its proof.
    Shown,
    /// Nothing within the wait, or too busy to read the ask (told so, or hung up on with the ask unread,
    /// which resets the connection on Windows before the telling arrives): it runs on.
    Silent,
    /// Anything else: it is ending, its port is closed, or another program has the port. The directory
    /// is free once its lock is.
    Gone,
}

/// Asks the holder that wrote `said` (its port file) to show its window with `given`, which it is sent
/// only once the holder has proved itself.
fn ask(said: &str, given: &Given, wait: Duration) -> Asked {
    let mut parts = said.split(' ');
    let (Some(Ok(port)), Some(Ok(pid)), Some(ask)) = (parts.next().map(str::parse::<u16>), parts.next().map(str::parse::<u32>), parts.next()) else {
        return Asked::Gone;
    };
    // A nightly before 1.3.0 wrote no answer token: it is asked, but its answer proves nothing.
    let proof = parts.next().map(|proof| format!("{proof}\n"));
    allow_foreground(pid);
    let answer = || -> io::Result<Asked> {
        let mut stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), wait)?;
        stream.set_read_timeout(Some(wait))?;
        stream.write_all(format!("show {ask}\n").as_bytes())?;
        let mut heard = BufReader::new(stream.try_clone()?);
        let said = line(&mut heard, proof.as_ref().map_or(1, String::len))?;
        if said == BUSY {
            return Ok(Asked::Silent);
        }
        if proof.as_ref().is_none_or(|proof| said != proof.as_bytes()) {
            return Ok(Asked::Gone);
        }
        stream.write_all(&given_line(given))?;
        Ok(match line(&mut heard, ENDING.len())?.as_slice() {
            SHOWN => Asked::Shown,
            BUSY => Asked::Silent,
            _ => Asked::Gone,
        })
    };
    match answer() {
        Ok(reply) => reply,
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => Asked::Silent,
        _ => Asked::Gone,
    }
}

/// The next line `from` says, of at most `most` bytes with its newline.
fn line(from: &mut impl BufRead, most: usize) -> io::Result<Vec<u8>> {
    let mut said = Vec::new();
    from.take(most as u64).read_until(b'\n', &mut said)?;
    Ok(said)
}

/// `given` as a launch sends it: `server` and its fields, or `none`, then the activation token if any,
/// each field hex coded. An app before the token reads the server alone.
fn given_line(given: &Given) -> Vec<u8> {
    let hex = |field: &str| field.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    // A launch names a server or was opened with a link, not both. An app from before links reads a
    // link's line as nothing given, and shows its window.
    let mut line = match (&given.server, &given.link) {
        (Some(s), _) => format!("server {} {} {}", hex(&s.url), hex(&s.user), hex(&s.password)),
        (None, Some(link)) => format!("link {}", hex(link)),
        (None, None) => "none".into(),
    };
    if let Some(token) = &given.activation {
        line = format!("{line} {}", hex(token));
    }
    format!("{line}\n").into_bytes()
}

/// What a [`given_line`] says; nothing for anything else.
fn given_of(line: &str) -> Given {
    let unhex = |field: &str| -> Option<String> {
        let bytes = field.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect::<Option<Vec<u8>>>()?;
        String::from_utf8(bytes).ok()
    };
    let mut fields = line.trim_end().split(' ');
    let (server, link) = match fields.next() {
        Some("server") => {
            let mut field = || fields.next().and_then(unhex);
            let Some((url, user, password)) = field().zip(field()).zip(field()).map(|((u, n), p)| (u, n, p)) else { return Given::default() };
            (Some(GivenServer { url, user, password }), None)
        }
        Some("link") => match fields.next().and_then(unhex) {
            Some(link) => (None, Some(link)),
            None => return Given::default(),
        },
        Some("none") => (None, None),
        _ => return Given::default(),
    };
    Given { server, link, activation: fields.next().and_then(unhex) }
}

/// Asks whether to end the nori that holds the data folder but does not answer ([`Claim::Unanswered`],
/// [`Claim::Stuck`]); told yes, ends every other process of this executable but this one's watcher (the
/// hung app, its watcher, and launches stuck waiting for it), and says whether any ended. The launch then
/// claims the folder again.
#[cfg(windows)]
pub fn end_stuck_if_asked() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let text = wide("nori is already running but is not responding.\n\nEnd it and start nori again?");
    let title = wide("nori");
    // SAFETY: no owner window, and two NUL-terminated strings that outlive the call.
    let answer = unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND) };
    answer == IDYES && end_others() > 0
}

/// Ends the other processes run from this executable, but this one's parent (its watcher), waiting a few
/// seconds for each to end; how many ended.
#[cfg(windows)]
fn end_others() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };
    let Some(me) = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_lowercase()) else { return 0 };
    let own = std::process::id();
    // SAFETY: a snapshot of the processes, read with an entry sized as it asks, and closed.
    let processes: Vec<(u32, u32)> = unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut all = Vec::new();
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        all
    };
    let watcher = processes.iter().find(|(pid, _)| *pid == own).map(|(_, parent)| *parent);
    let mut ended = 0;
    for (pid, _) in processes.into_iter().filter(|(pid, _)| *pid != own && Some(*pid) != watcher) {
        // SAFETY: a handle opened, read, used and closed here; the name buffer's length is passed with it.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if process.is_null() {
                continue;
            }
            let mut name = [0u16; 1024];
            let mut length = name.len() as u32;
            let same = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut length) != 0
                && String::from_utf16_lossy(&name[..length as usize]).to_lowercase() == me;
            if same && TerminateProcess(process, 1) != 0 {
                WaitForSingleObject(process, 5000);
                ended += 1;
            }
            CloseHandle(process);
        }
    }
    nori_core::alog::info(&format!("desktop: ended {ended} stuck nori processes"));
    ended
}

/// Lets the running app take the foreground: this launch, started by the user, may; a process in the
/// background may not.
#[cfg(windows)]
fn allow_foreground(pid: u32) {
    // SAFETY: takes a process id and touches no memory of ours.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
}

#[cfg(not(windows))]
fn allow_foreground(_: u32) {}

/// A random 64-bit value as hex: an ask must carry it, so only who can read the port file asks.
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    format!("{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish())
}

impl Held {
    /// Hands each later desktop launch's ask to `show`, from a thread that waits in `accept`; a terminal
    /// is asked nothing. Each connection is read on a thread of its own, up to [`MOST_ASKING`] at once, so
    /// one that stays silent holds up no other launch. The lock stays with `self`.
    pub fn serve(&self, show: impl Fn(Ask) + Send + 'static) {
        let Some(door) = &self.door else { return };
        let listener = match door.listener.try_clone() {
            Ok(l) => l,
            Err(e) => return nori_core::alog::info(&format!("desktop: later launches cannot reach this one: {e}")),
        };
        let line = Arc::new(format!("show {}", door.ask));
        let proof = Arc::new(format!("{}\n", door.proof));
        let (show, wait, asking) = (Arc::new(parking_lot::Mutex::new(show)), door.wait, door.asking.clone());
        crate::spawn("nori-instance", move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        // Over the cap, told so at once: that launch ends.
                        let Some(reading) = Reading::of(&asking) else {
                            let _ = (&stream).write_all(BUSY);
                            continue;
                        };
                        let (line, proof, show) = (line.clone(), proof.clone(), show.clone());
                        crate::spawn("nori-instance-ask", move || {
                            let _reading = reading;
                            if let Some(given) = asked(&stream, &line, &proof, wait) {
                                nori_core::alog::info("desktop: another launch asked to show the window");
                                (show.lock())(Ask { stream: Some(stream), given });
                            }
                        });
                    }
                    Err(e) => return nori_core::alog::info(&format!("desktop: later launches cannot reach this one: {e}")),
                }
            }
        });
    }
}

/// One of [`Held::asking`], counted while it lives.
struct Reading(Arc<AtomicUsize>);

impl Reading {
    /// A connection read from now on; None when [`MOST_ASKING`] are.
    fn of(asking: &Arc<AtomicUsize>) -> Option<Reading> {
        let reading = Reading(asking.clone());
        // Over the cap, the guard dropped takes its count back.
        (asking.fetch_add(1, Ordering::AcqRel) < MOST_ASKING).then_some(reading)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Whether `stream` says `line` within `wait`, answered with `proof`; then what it hands over. A launch
/// that hangs up after the proof (a nightly before 1.3.0 reads one byte) hands over nothing.
fn asked(stream: &TcpStream, line: &str, proof: &str, wait: Duration) -> Option<Given> {
    stream.set_read_timeout(Some(wait)).ok()?;
    let mut heard = BufReader::new(stream);
    let mut said = String::new();
    (&mut heard).take(line.len() as u64 + 1).read_line(&mut said).ok()?;
    if said.trim_end() != line {
        return None;
    }
    let mut out = stream;
    out.write_all(proof.as_bytes()).ok()?;
    let mut named = String::new();
    let _ = (&mut heard).take(GIVEN_MOST).read_line(&mut named);
    Some(given_of(&named))
}

impl Ask {
    /// The server the launch named on its command line, for the app to open.
    pub fn take_server(&mut self) -> Option<GivenServer> {
        self.given.server.take()
    }

    /// The link the launch was opened with, for the app to take.
    pub fn take_link(&mut self) -> Option<String> {
        self.given.link.take()
    }

    /// The launch's activation token, for the window to come forward with.
    pub fn take_activation(&mut self) -> Option<String> {
        self.given.activation.take()
    }

    /// Tells the launch that asked that the window shows, so it ends.
    pub fn answer(mut self) {
        self.tell(SHOWN);
    }

    /// The window could not be shown. The app still holds the directory.
    pub fn decline(mut self) {
        self.tell(BUSY);
    }

    fn tell(&mut self, answer: &[u8]) {
        if let Some(mut stream) = self.stream.take() {
            let _ = stream.write_all(answer);
        }
    }
}

impl Drop for Ask {
    fn drop(&mut self) {
        self.tell(ENDING);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Barrier;

    /// A launch on `data` that waits for its answer, and as holder for each ask, as long as a busy
    /// machine may take.
    fn launch(data: &Path) -> io::Result<Claim> {
        claim_waiting(data, Client::Desktop, &Given::default(), nori_testdir::STUCK, nori_testdir::STUCK)
    }

    fn held(data: &Path) -> Held {
        match launch(data).unwrap() {
            Claim::Held(h) => h,
            other => panic!("another app holds {}: {}", data.display(), outcome(Ok(other))),
        }
    }

    fn outcome(c: io::Result<Claim>) -> &'static str {
        match c.unwrap() {
            Claim::Held(_) => "held",
            Claim::Shown => "shown",
            Claim::Unanswered => "unanswered",
            Claim::Stuck => "stuck",
            Claim::Running(Client::Terminal) => "terminal",
            Claim::Running(Client::Desktop) => "desktop",
            Claim::Unlocked(_) => "unlocked",
        }
    }

    /// A terminal launch on `data`: its hold, or the client it found there.
    fn terminal(data: &Path) -> Result<Held, Client> {
        match claim(data, Client::Terminal, &Given::default()).unwrap() {
            Claim::Held(h) => Ok(h),
            Claim::Running(c) => Err(c),
            other => panic!("a terminal on {}: {}", data.display(), outcome(Ok(other))),
        }
    }

    /// One app runs on a directory: a terminal, or the desktop app; whichever comes later is told which.
    #[test]
    fn a_directory_has_one_terminal_or_desktop_app() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = terminal(&data).unwrap();
        assert_eq!(terminal(&data).err(), Some(Client::Terminal));
        assert_eq!(outcome(launch(&data)), "terminal");
        drop(first);
        let desktop = held(&data);
        assert_eq!(terminal(&data).err(), Some(Client::Desktop));
        drop(desktop);
        assert!(terminal(&data).is_ok(), "the directory is free once each has gone");
    }

    /// Terminals and desktop launches at once on a free directory: exactly one runs.
    #[test]
    fn launches_of_both_clients_at_once_give_one_holder() {
        let _turn = crate::no_spawns();
        for _ in 0..16 {
            let data = Arc::new(nori_testdir::TempDir::new("instance"));
            let start = Arc::new(Barrier::new(4));
            let launches: Vec<_> = [Client::Desktop, Client::Terminal, Client::Terminal, Client::Desktop]
                .into_iter()
                .map(|client| {
                    let (data, start) = (data.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        let claim = claim_waiting(&data, client, &Given::default(), nori_testdir::STUCK, nori_testdir::STUCK).unwrap();
                        if let Claim::Held(h) = &claim {
                            drop(answering(h));
                        }
                        claim
                    })
                })
                .collect();
            let claims: Vec<_> = launches.into_iter().map(|l| l.join().unwrap()).collect();
            let held = claims.iter().filter(|c| matches!(c, Claim::Held(_))).count();
            assert_eq!(held, 1, "{:?}", claims.into_iter().map(|c| outcome(Ok(c))).collect::<Vec<_>>());
        }
    }

    /// A lock the launch can't open or lock never leaves the directory found free: here a folder stands where
    /// the lock goes, which Windows calls a file this user may not open.
    #[test]
    fn a_lock_that_cant_be_taken_is_never_held() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        std::fs::create_dir(data.join(LOCK)).unwrap();
        for client in [Client::Desktop, Client::Terminal] {
            let claimed = claim(&data, client, &Given::default());
            let refused = if cfg!(windows) { matches!(claimed, Ok(Claim::Unlocked(_))) } else { claimed.is_err() };
            assert!(refused, "{client:?}: {}", outcome(claimed));
        }
    }

    /// The port and token the holder of `data` wrote.
    fn written(data: &Path) -> (u16, String) {
        let said = std::fs::read_to_string(data.join(NOTE)).unwrap();
        let parts: Vec<&str> = said.split(' ').collect();
        (parts[0].parse().unwrap(), parts[2].to_string())
    }

    /// Waits until `h` reads `connections`, which its accepting thread makes so.
    fn reading(h: &Held, connections: usize) {
        let until = std::time::Instant::now() + nori_testdir::STUCK;
        while h.door.as_ref().unwrap().asking.load(Ordering::Acquire) != connections {
            assert!(std::time::Instant::now() < until, "{connections} connections read");
            std::thread::yield_now();
        }
    }

    /// Serves `h`, answering every ask and counting them on the returned channel.
    fn answering(h: &Held) -> mpsc::Receiver<()> {
        let (tx, rx) = mpsc::channel();
        h.serve(move |ask| {
            let _ = tx.send(());
            ask.answer();
        });
        rx
    }

    /// A launch on `data` from a thread of its own; holding the directory, it answers every ask.
    fn launching(data: &Arc<nori_testdir::TempDir>) -> std::thread::JoinHandle<(Claim, Option<mpsc::Receiver<()>>)> {
        let data = data.clone();
        std::thread::spawn(move || {
            let claim = launch(&data).unwrap();
            let asks = if let Claim::Held(h) = &claim { Some(answering(h)) } else { None };
            (claim, asks)
        })
    }

    /// The app ends while a second launch, told so, waits; a third arrives meanwhile. The second takes the
    /// directory once the first has let it go, and shows its window to the third.
    #[test]
    fn a_launch_told_the_app_ends_takes_the_directory_once_it_has() {
        let _turn = crate::no_spawns();
        let data = Arc::new(nori_testdir::TempDir::new("instance"));
        let first = held(&data);
        let (tx, told) = mpsc::channel();
        first.serve(move |ask| {
            drop(ask);
            let _ = tx.send(());
        });
        let second = launching(&data);
        told.recv_timeout(nori_testdir::STUCK).unwrap();
        let third = launching(&data);
        drop(first);
        let (second, asks) = second.join().unwrap();
        let (third, _) = third.join().unwrap();
        assert_eq!([outcome(Ok(second)), outcome(Ok(third))], ["held", "shown"]);
        assert_eq!(asks.unwrap().try_iter().count(), 1);
    }

    /// The port file names a port another program listens on now: whatever it says, the launch takes the
    /// directory only once its holder has let it go.
    #[test]
    fn a_stranger_on_the_port_decides_nothing() {
        let _turn = crate::no_spawns();
        let says: [fn(&str) -> Vec<u8>; 4] = [
            // A running nightly's answer, and any program's newline.
            |_| b"\n".to_vec(),
            |_| b"e".to_vec(),
            |ask| ask.as_bytes().to_vec(),
            |_| Vec::new(),
        ];
        for (case, say) in says.into_iter().enumerate() {
            let data = Arc::new(nori_testdir::TempDir::new("instance"));
            let first = held(&data);
            let stranger = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let written = std::fs::read_to_string(data.join(NOTE)).unwrap();
            let rest = written.split_once(' ').unwrap().1;
            std::fs::write(data.join(NOTE), format!("{} {rest}", stranger.local_addr().unwrap().port())).unwrap();
            let launch = {
                let data = data.clone();
                std::thread::spawn(move || claim_waiting(&data, Client::Desktop, &Given { server: Some(given()), link: None, activation: None }, nori_testdir::STUCK, nori_testdir::STUCK).unwrap())
            };
            let (mut stream, _) = stranger.accept().unwrap();
            let mut heard = BufReader::new(stream.try_clone().unwrap());
            let mut ask = String::new();
            heard.read_line(&mut ask).unwrap();
            stream.write_all(&say(&ask)).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut rest = Vec::new();
            heard.read_to_end(&mut rest).unwrap();
            assert!(rest.is_empty(), "case {case}: the stranger heard {rest:?}");
            drop(first);
            assert_eq!(outcome(Ok(launch.join().unwrap())), "held", "case {case}");
        }
    }

    fn given() -> GivenServer {
        GivenServer { url: "https://music.example/a b".into(), user: "ann".into(), password: "pw with spaces".into() }
    }

    /// Only its user reads the port file's tokens, a wider one left from before too.
    #[cfg(unix)]
    #[test]
    fn only_its_user_reads_the_port_file() {
        let _turn = crate::no_spawns();
        use std::os::unix::fs::PermissionsExt;
        for wider in [None, Some(0o644)] {
            let data = nori_testdir::TempDir::new("instance");
            if let Some(mode) = wider {
                std::fs::write(data.join(NOTE), "").unwrap();
                std::fs::set_permissions(data.join(NOTE), std::fs::Permissions::from_mode(mode)).unwrap();
            }
            let _held = held(&data);
            let mode = std::fs::metadata(data.join(NOTE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{wider:?}");
        }
    }

    /// A later launch hands the running app the server its command line names, as a first launch
    /// naming it opens it, and its activation token, for the window to come forward with.
    #[test]
    fn a_second_launch_hands_over_its_server_and_activation() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let (tx, handed) = mpsc::channel();
        first.serve(move |mut ask| {
            let _ = tx.send(Given { server: ask.take_server(), link: ask.take_link(), activation: ask.take_activation() });
            ask.answer();
        });
        let launches = [
            Given { server: Some(given()), link: None, activation: Some("token from the system".into()) },
            Given { server: None, link: None, activation: Some("another".into()) },
            Given { server: Some(given()), link: None, activation: None },
            Given { server: None, link: Some("nori://jam?s=https%3A%2F%2Fsync.example&k=a b".into()), activation: Some("token".into()) },
            Given { server: None, link: Some("nori://pair#v=1".into()), activation: None },
            Given::default(),
        ];
        for g in &launches {
            assert_eq!(outcome(claim_waiting(&data, Client::Desktop, g, nori_testdir::STUCK, nori_testdir::STUCK)), "shown");
        }
        assert_eq!(handed.try_iter().collect::<Vec<_>>(), launches);
    }

    /// A launch from before the activation token sends its server alone; anything else is nothing.
    #[test]
    fn a_line_without_a_token_names_its_server_alone() {
        let _turn = crate::no_spawns();
        let named = Given { server: Some(given()), link: None, activation: None };
        // A launch from before activation tokens, independent of today's encoder.
        let old = "server 68747470733a2f2f6d757369632e6578616d706c652f612062 616e6e 7077207769746820737061636573\n";
        assert_eq!(given_of(old), named);
        assert_eq!(given_line(&named), old.as_bytes());
        assert_eq!(given_of("none\n"), Given::default());
        assert_eq!(given_of("link\n"), Given::default(), "a link's line without its link");
        for garbage in ["", "server zz\n", "server 61 62\n", "hello 6869\n"] {
            assert_eq!(given_of(garbage), Given::default(), "{garbage:?}");
        }
    }

    #[test]
    fn a_second_launch_shows_the_first() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }

    #[test]
    fn a_failed_show_leaves_the_running_app_available() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let fail = std::cell::Cell::new(true);
        first.serve(move |ask| {
            if fail.replace(false) {
                ask.decline();
            } else {
                ask.answer();
            }
        });
        let ask = || claim_waiting(&data, Client::Desktop, &Given::default(), nori_testdir::STUCK, Duration::ZERO);
        assert_eq!(outcome(ask()), "unanswered");
        assert_eq!(outcome(ask()), "shown");
    }

    #[test]
    fn another_directory_is_its_own() {
        let _turn = crate::no_spawns();
        let (a, b) = (nori_testdir::TempDir::new("instance"), nori_testdir::TempDir::new("instance"));
        let _first = held(&a);
        assert_eq!(outcome(launch(&b)), "held");
    }

    #[test]
    fn the_holder_gone_frees_the_directory() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        // A process spawned meanwhile holds a copy of the lock's descriptor until its exec closes it.
        #[cfg(unix)]
        let _spawned = first._lock.0.try_clone().unwrap();
        drop(first);
        let second = held(&data);
        let asks = answering(&second);
        // The ask reaches the new holder's port, not the old one's.
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }

    #[test]
    fn launches_at_once_give_one_holder() {
        let _turn = crate::no_spawns();
        let data = Arc::new(nori_testdir::TempDir::new("instance"));
        let start = Arc::new(Barrier::new(8));
        let launches: Vec<_> = (0..8)
            .map(|_| {
                let (data, start) = (data.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    let claim = launch(&data).unwrap();
                    if let Claim::Held(h) = &claim {
                        drop(answering(h));
                    }
                    claim
                })
            })
            .collect();
        // Every claim is kept until all have ended: a holder dropped early would free the directory.
        let claims: Vec<_> = launches.into_iter().map(|l| l.join().unwrap()).collect();
        let mut outcomes: Vec<_> = claims.into_iter().map(|c| outcome(Ok(c))).collect();
        outcomes.sort();
        assert_eq!(outcomes, ["held", "shown", "shown", "shown", "shown", "shown", "shown", "shown"]);
    }

    #[test]
    fn a_holder_that_does_not_answer_keeps_the_directory() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let _first = held(&data);
        assert_eq!(outcome(claim_waiting(&data, Client::Desktop, &Given::default(), Duration::from_millis(200), nori_testdir::STUCK)), "unanswered");
    }

    /// An app that is ending (its port closed) but holds on to the directory is stuck: the launch says so
    /// instead of waiting unseen.
    #[test]
    fn a_holder_that_never_lets_go_is_stuck() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let _first = held(&data);
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        std::fs::write(data.join(NOTE), format!("{closed} 1 ask proof")).unwrap();
        assert_eq!(outcome(claim_waiting(&data, Client::Desktop, &Given::default(), nori_testdir::STUCK, Duration::from_millis(200))), "stuck");
    }

    /// A launch that holds the note on (stuck asking, from a release that waited for ever) makes the next
    /// one stuck too, not wait.
    #[test]
    fn a_note_held_on_is_stuck() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let note = note_file(&data).unwrap();
        note.lock().unwrap();
        let short = Duration::from_millis(100);
        assert_eq!(outcome(claim_waiting(&data, Client::Desktop, &Given::default(), short, short)), "stuck");
    }

    /// A launch that asks only after the running app took its connection is answered.
    #[test]
    fn a_launch_slow_to_ask_is_answered() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, token) = written(&data);
        let mut launch = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        reading(&first, 1);
        launch.write_all(format!("show {token}\n").as_bytes()).unwrap();
        launch.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let mut heard = BufReader::new(launch.try_clone().unwrap());
        assert_eq!(line(&mut heard, 64).unwrap(), format!("{}\n", first.door.as_ref().unwrap().proof).into_bytes(), "proved");
        launch.write_all(b"none\n").unwrap();
        assert_eq!(line(&mut heard, 64).unwrap(), SHOWN, "answered");
        assert_eq!(asks.try_iter().count(), 1);
    }

    /// Connections past the cap are told at once that the app is busy, and a launch among them opens
    /// nothing; once they go, launches are answered again.
    #[test]
    fn asks_past_the_cap_are_told_the_app_is_busy() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, _) = written(&data);
        let silent: Vec<_> = (0..MOST_ASKING).map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()).collect();
        reading(&first, MOST_ASKING);
        assert_eq!(outcome(launch(&data)), "unanswered");
        drop(silent);
        reading(&first, 0);
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }

    /// A holder that hangs up with the ask unread resets the connection: that launch ends as one told the
    /// app is busy, rather than waiting on the lock of an app that runs on.
    #[test]
    fn an_ask_hung_up_on_unread_is_told_busy() {
        let _turn = crate::no_spawns();
        let data = Arc::new(nori_testdir::TempDir::new("instance"));
        let _first = held(&data);
        let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let written = std::fs::read_to_string(data.join(NOTE)).unwrap();
        std::fs::write(data.join(NOTE), format!("{} {}", busy.local_addr().unwrap().port(), written.split_once(' ').unwrap().1)).unwrap();
        let (told, outcome_of) = mpsc::channel();
        {
            let data = data.clone();
            std::thread::spawn(move || told.send(outcome(launch(&data))));
        }
        let (stream, _) = busy.accept().unwrap();
        // The ask has come; closed unread, the connection is reset.
        stream.peek(&mut [0]).unwrap();
        drop(stream);
        assert_eq!(outcome_of.recv_timeout(nori_testdir::STUCK).unwrap(), "unanswered");
    }

    #[test]
    fn an_ask_without_the_token_is_ignored() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, _) = written(&data);
        let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stranger.write_all(b"show 0000000000000000\n").unwrap();
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
        stranger.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        assert_eq!(stranger.read(&mut [0]).unwrap(), 0, "the stranger is hung up on");
    }

    /// A connection that never asks holds up no later launch.
    #[test]
    fn a_silent_connection_holds_up_no_launch() {
        let _turn = crate::no_spawns();
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, _) = written(&data);
        let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }
}
