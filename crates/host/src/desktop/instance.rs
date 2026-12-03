//! One desktop app per data directory. The first launch holds a lock in the directory for its whole run
//! and listens on a loopback port; a later launch with the same directory asks it to show its window
//! and ends, before it opens anything there. The running app answers [`SHOWN`] or [`ENDING`]; a launch
//! hung up on without either opens nothing.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Locked for the app's whole run; the system frees it when the process ends, however it ends.
const LOCK: &str = "desktop.lock";
/// The holder's port, process id and token. Every launch locks it before it tries `LOCK`, and the holder
/// keeps it locked until it is written, so a later launch never reads it half written.
const PORT: &str = "desktop.port";
/// How long a later launch waits for the running app to show its window, covering the app still
/// starting; the running app waits as long for a connection's ask line.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// Connections the running app reads asks from at once, each on a thread of its own; later ones are
/// hung up on.
const MOST_ASKING: usize = 8;
/// The running app's answer: its window shows.
const SHOWN: u8 = b'\n';
/// The running app's answer: it is ending and shows no window.
const ENDING: u8 = b'e';

/// What a launch found in its data directory.
pub enum Claim {
    /// This process is the directory's app until it ends.
    Held(Held),
    /// The app already running on the directory showed its window.
    Shown,
    /// The app already running on the directory is ending and shows no window.
    Ending,
    /// The app already running on the directory did not answer.
    Unanswered,
}

/// The directory's app lock and the port later launches ask on.
pub struct Held {
    listener: TcpListener,
    token: String,
    /// How long a connection has to send its ask line.
    wait: Duration,
    /// Connections being read now, at most [`MOST_ASKING`].
    asking: Arc<AtomicUsize>,
    _lock: Locked,
}

/// A file this process locked. Dropped, it unlocks, which frees it at once: a process spawned meanwhile
/// holds a copy of the descriptor until its exec closes it, and a lock otherwise lasts while any copy is open.
struct Locked(File);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// A later launch's ask to show the window. It waits for `answer`; dropped unanswered, as an app that is
/// ending drops it, it is told the app is ending.
pub struct Ask(Option<TcpStream>);

/// Takes `data` for this process, or asks the app that holds it to show its window.
pub fn claim(data: &Path) -> io::Result<Claim> {
    claim_waiting(data, ANSWER_WAIT)
}

/// As [`claim`], a launch waiting `wait` for its answer and, holding the directory, giving each later
/// launch as long to ask.
fn claim_waiting(data: &Path, wait: Duration) -> io::Result<Claim> {
    let port = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(data.join(PORT))?;
    port.lock()?;
    // Unlocked when this returns, however it returns.
    let mut port = Locked(port);
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(data.join(LOCK))?;
    match lock.try_lock() {
        Ok(()) => {
            let lock = Locked(lock);
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let token = token();
            port.0.set_len(0)?;
            write!(port.0, "{} {} {token}", listener.local_addr()?.port(), std::process::id())?;
            Ok(Claim::Held(Held { listener, token, wait, asking: Arc::default(), _lock: lock }))
        }
        Err(TryLockError::WouldBlock) => {
            let mut said = String::new();
            port.0.read_to_string(&mut said)?;
            drop(port);
            Ok(ask(&said, wait))
        }
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Asks the holder that wrote `said` (its port file) to show its window.
fn ask(said: &str, wait: Duration) -> Claim {
    let mut parts = said.split(' ');
    let (Some(Ok(port)), Some(Ok(pid)), Some(token)) = (parts.next().map(str::parse::<u16>), parts.next().map(str::parse::<u32>), parts.next()) else {
        return Claim::Unanswered;
    };
    allow_foreground(pid);
    let answer = || -> io::Result<u8> {
        let mut stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), wait)?;
        stream.set_read_timeout(Some(wait))?;
        stream.write_all(format!("show {token}\n").as_bytes())?;
        let mut said = [0];
        stream.read_exact(&mut said)?;
        Ok(said[0])
    };
    match answer() {
        Ok(SHOWN) => Claim::Shown,
        Ok(ENDING) => Claim::Ending,
        // Its port closed: the app holds the directory only until it has ended.
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => Claim::Ending,
        // Hung up on without a word, or no answer: the app may run on, so this launch opens nothing.
        _ => Claim::Unanswered,
    }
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
    /// Hands each later launch's ask to `show`, from a thread that waits in `accept`. Each connection
    /// is read on a thread of its own, up to [`MOST_ASKING`] at once, so one that stays silent holds up
    /// no other launch. The lock stays with `self`.
    pub fn serve(&self, show: impl Fn(Ask) + Send + 'static) {
        let listener = match self.listener.try_clone() {
            Ok(l) => l,
            Err(e) => return nori_core::alog::info(&format!("desktop: later launches cannot reach this one: {e}")),
        };
        let token = Arc::new(format!("show {}", self.token));
        let (show, wait, asking) = (Arc::new(parking_lot::Mutex::new(show)), self.wait, self.asking.clone());
        crate::spawn("nori-instance", move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        // Over the cap, hung up on at once: that launch opens nothing.
                        let Some(reading) = Reading::of(&asking) else { continue };
                        let (token, show) = (token.clone(), show.clone());
                        crate::spawn("nori-instance-ask", move || {
                            let _reading = reading;
                            if asked(&stream, &token, wait) {
                                nori_core::alog::info("desktop: another launch asked to show the window");
                                (show.lock())(Ask(Some(stream)));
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

/// Whether `stream` says `line` within `wait`.
fn asked(stream: &TcpStream, line: &str, wait: Duration) -> bool {
    let mut said = String::new();
    let read = stream.set_read_timeout(Some(wait)).and_then(|()| BufReader::new(stream).take(line.len() as u64 + 1).read_line(&mut said));
    read.is_ok() && said.trim_end() == line
}

impl Ask {
    /// Tells the launch that asked that the window shows, so it ends.
    pub fn answer(mut self) {
        self.tell(SHOWN);
    }

    fn tell(&mut self, answer: u8) {
        if let Some(mut stream) = self.0.take() {
            let _ = stream.write_all(&[answer]);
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
        claim_waiting(data, nori_testdir::STUCK)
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
            Claim::Ending => "ending",
            Claim::Unanswered => "unanswered",
        }
    }

    /// The port and token the holder of `data` wrote.
    fn written(data: &Path) -> (u16, String) {
        let said = std::fs::read_to_string(data.join(PORT)).unwrap();
        let parts: Vec<&str> = said.split(' ').collect();
        (parts[0].parse().unwrap(), parts[2].to_string())
    }

    /// Waits until `h` reads `connections`, which its accepting thread makes so.
    fn reading(h: &Held, connections: usize) {
        let until = std::time::Instant::now() + nori_testdir::STUCK;
        while h.asking.load(Ordering::Acquire) != connections {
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

    #[test]
    fn a_second_launch_shows_the_first() {
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }

    #[test]
    fn another_directory_is_its_own() {
        let (a, b) = (nori_testdir::TempDir::new("instance"), nori_testdir::TempDir::new("instance"));
        let _first = held(&a);
        assert_eq!(outcome(launch(&b)), "held");
    }

    #[test]
    fn the_holder_gone_frees_the_directory() {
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
        let data = nori_testdir::TempDir::new("instance");
        let _first = held(&data);
        assert_eq!(outcome(claim_waiting(&data, Duration::from_millis(200))), "unanswered");
    }

    #[test]
    fn a_holder_that_is_ending_says_so() {
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        // An app whose window is gone drops the asks it still gets.
        let (tx, dropped) = mpsc::channel();
        first.serve(move |ask| {
            let _ = tx.send(());
            drop(ask);
        });
        assert_eq!(outcome(launch(&data)), "ending");
        assert_eq!(dropped.try_iter().count(), 1);
    }

    #[test]
    fn a_holder_whose_port_is_closed_is_ending() {
        let data = nori_testdir::TempDir::new("instance");
        let Held { listener, _lock, .. } = held(&data);
        drop(listener);
        assert_eq!(outcome(launch(&data)), "ending");
    }

    /// A launch that asks only after the running app took its connection is answered.
    #[test]
    fn a_launch_slow_to_ask_is_answered() {
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, token) = written(&data);
        let mut launch = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        reading(&first, 1);
        launch.write_all(format!("show {token}\n").as_bytes()).unwrap();
        launch.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let mut said = [0];
        launch.read_exact(&mut said).unwrap();
        assert_eq!(said, [SHOWN], "answered");
        assert_eq!(asks.try_iter().count(), 1);
    }

    /// Connections past the cap are hung up on at once, and a launch among them opens nothing; once they
    /// go, launches are answered again.
    #[test]
    fn asks_past_the_cap_are_hung_up_on() {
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

    /// A launch hung up on without a word (its holder busy, or gone mid-ask) is not told the app is
    /// ending: it would open a second app on the directory.
    #[test]
    fn a_launch_hung_up_on_is_not_told_the_app_ends() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hanging_up = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let claim = ask(&format!("{port} {} {}", std::process::id(), token()), nori_testdir::STUCK);
        hanging_up.join().unwrap();
        assert_eq!(outcome(Ok(claim)), "unanswered");
    }

    #[test]
    fn an_ask_without_the_token_is_ignored() {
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
        let data = nori_testdir::TempDir::new("instance");
        let first = held(&data);
        let asks = answering(&first);
        let (port, _) = written(&data);
        let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        assert_eq!(outcome(launch(&data)), "shown");
        assert_eq!(asks.try_iter().count(), 1);
    }
}
