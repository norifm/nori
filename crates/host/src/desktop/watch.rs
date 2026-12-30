//! A client that starts again after a crash. The run after a crash skips the step it ended in
//! ([`nori_core::recovery`]).
//!
//! [`watched`]: the app run under a watcher, a process of the same binary that starts it, waits, and starts
//! it again when it crashes. The watcher only waits on its child: no thread, no timer. On Linux the app is a
//! fork of it, so the two share the program's relocated pointers, megabytes that a second start of the binary
//! writes again.
//!
//! [`restart_on_crash`]: on macOS the desktop app starts itself again in its own process instead (exec
//! from the crash's signal), as Launch Services hands an app's events (the files and links it opens) to
//! the process it started, which would be a watcher.

#[cfg(any(test, not(target_os = "linux")))]
use std::process::Command;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Set in the app's own process: the times it was started again after a crash in a row. Set to 0 by hand,
/// the app runs unwatched (a test rig that ends it by its process id).
const WATCHED: &str = "NORI_WATCHED";

/// Crashes this close together end the watch: the app crashes before it can recover.
const CRASHES: usize = 3;
const WITHIN: Duration = Duration::from_secs(120);

/// In the watcher, runs the app until it ends other than by a crash and returns the code to end with,
/// calling `after_crash` after each crash (the terminal's settings put back); in the app, None. Called
/// before the process has a second thread, as a fork keeps only the one that called.
pub fn watched(after_crash: &mut dyn FnMut()) -> Option<i32> {
    if std::env::var_os(WATCHED).is_some() {
        return None;
    }
    let mut crashes: Vec<Instant> = Vec::new();
    loop {
        // In the app; and a watcher that cannot start the app runs it itself.
        let status = run_app(crashes.len())?;
        if !crashed(&status) {
            // Ended from outside (`kill`, out of memory), it put nothing back itself.
            #[cfg(unix)]
            if std::os::unix::process::ExitStatusExt::signal(&status).is_some() {
                after_crash();
            }
            return Some(status.code().unwrap_or(1));
        }
        after_crash();
        let now = Instant::now();
        crashes.retain(|at| now.duration_since(*at) < WITHIN);
        crashes.push(now);
        if crashes.len() >= CRASHES {
            return Some(status.code().unwrap_or(1));
        }
    }
}

/// Runs the app as a child, told it was started again `restarts` times, and returns how it ended; None in the
/// app itself, and when no child can be made.
#[cfg(target_os = "linux")]
fn run_app(restarts: usize) -> Option<ExitStatus> {
    // SAFETY: the process has one thread (`watched`), so the child can go on as the app.
    match unsafe { libc::fork() } {
        -1 => None,
        0 => {
            // The app ends with its watcher, as when a script ends the process it started.
            // SAFETY: plain integers.
            unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) };
            std::env::set_var(WATCHED, restarts.to_string());
            None
        }
        app => {
            let mut status = 0;
            loop {
                // SAFETY: `status` outlives the call, and `app` is this process's child.
                if unsafe { libc::waitpid(app, &mut status, 0) } == app {
                    return Some(std::os::unix::process::ExitStatusExt::from_raw(status));
                }
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    // Its end can't be known: ended as the app is.
                    std::process::exit(1);
                }
            }
        }
    }
}

/// Runs the app as a child, told it was started again `restarts` times, and returns how it ended; None when
/// it can't be started.
#[cfg(not(target_os = "linux"))]
fn run_app(restarts: usize) -> Option<ExitStatus> {
    let mut app = Command::new(std::env::current_exe().ok()?);
    #[cfg(windows)]
    app.env("NORI_WATCHER_PID", std::process::id().to_string());
    app.args(std::env::args_os().skip(1)).env(WATCHED, restarts.to_string()).status().ok()
}

/// Has the signals that end the app (`kill`, the session's end, the terminal closed, Ctrl+C) say so in the
/// marks first ([`nori_core::recovery::ended`]): the step they end it in is no crash. Those the app was
/// started to ignore, or that something handles already, are left as they are.
#[cfg(unix)]
pub(crate) fn mark_ending_signals() {
    use std::sync::OnceLock;
    static MARK: OnceLock<(libc::c_int, &'static [u8])> = OnceLock::new();
    extern "C" fn ending(signal: libc::c_int) {
        // SAFETY: async-signal-safe calls. The signal's own end follows as this returns.
        unsafe {
            if let Some((to, mark)) = MARK.get() {
                libc::write(*to, mark.as_ptr().cast(), mark.len());
            }
            libc::raise(signal);
        }
    }
    let Some(mark) = nori_core::recovery::ended_by_signal() else { return };
    if MARK.set(mark).is_err() {
        return;
    }
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: a handler that only makes async-signal-safe calls, gone once it runs.
        unsafe {
            let mut now: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(signal, std::ptr::null(), &mut now) != 0 || now.sa_sigaction != libc::SIG_DFL {
                continue;
            }
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ending as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_ONSTACK | libc::SA_RESETHAND;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

#[cfg(unix)]
pub use again::{restart_now, restart_on_crash};

/// Starting this process again in place: `execve` of the same binary, arguments and environment, but for
/// the count of restarts and when they began.
#[cfg(unix)]
mod again {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::OnceLock;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{CRASHES, WATCHED, WITHIN};

    /// When the first run of this row of restarts started, seconds since 1970.
    const SINCE: &str = "NORI_WATCHED_SINCE";

    /// The `execve` arguments, made before any crash: a signal handler may not allocate.
    struct Exec {
        exe: CString,
        _strings: Vec<CString>,
        argv: Vec<*const c_char>,
        envp: Vec<*const c_char>,
    }

    // SAFETY: the pointers point into `_strings` and `exe`, which are never changed or freed.
    unsafe impl Send for Exec {}
    unsafe impl Sync for Exec {}

    static EXEC: OnceLock<Exec> = OnceLock::new();

    /// Starts this process again when it crashes (a fault, an abort, a stack overflow): up to [`CRASHES`]
    /// times within [`WITHIN`]. Call once, early, on the main thread.
    pub fn restart_on_crash() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let read = |key| std::env::var(key).ok().and_then(|v| v.parse::<u64>().ok());
        let (restarts, since) = match (read(WATCHED), read(SINCE)) {
            (Some(n), Some(since)) if now.saturating_sub(since) < WITHIN.as_secs() => (n, since),
            _ => (0, now),
        };
        if restarts + 1 >= CRASHES as u64 {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let Ok(exe) = CString::new(exe.as_os_str().as_bytes()) else { return };
        let args: Vec<CString> = std::env::args_os().filter_map(|a| CString::new(a.as_bytes()).ok()).collect();
        let mut env: Vec<CString> = std::env::vars_os()
            .filter(|(k, _)| k != WATCHED && k != SINCE)
            .filter_map(|(k, v)| CString::new([k.as_bytes(), b"=", v.as_bytes()].concat()).ok())
            .collect();
        env.extend([format!("{WATCHED}={}", restarts + 1), format!("{SINCE}={since}")].map(|e| CString::new(e).expect("no NUL")));
        let pointers = |strings: &[CString]| strings.iter().map(|s| s.as_ptr()).chain([std::ptr::null()]).collect::<Vec<_>>();
        let (argv, envp) = (pointers(&args), pointers(&env));
        let strings = args.into_iter().chain(env).collect();
        if EXEC.set(Exec { exe, _strings: strings, argv, envp }).is_err() {
            return;
        }
        for signal in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT, libc::SIGTRAP, libc::SIGSYS] {
            // SAFETY: a handler that only makes async-signal-safe calls, on the thread's signal stack (Rust
            // gives each thread one), so a stack overflow can run it.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = crashed as extern "C" fn(c_int) as usize;
                action.sa_flags = libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }

    /// Starts this process again now, after a crash that is not a signal (a panic out of `main`); returns
    /// only where [`restart_on_crash`] did not arm it.
    pub fn restart_now() {
        exec();
    }

    fn exec() {
        let Some(e) = EXEC.get() else { return };
        // SAFETY: async-signal-safe calls on arguments made before; the signals blocked while handling this
        // one would stay blocked in the new image.
        unsafe {
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            libc::execve(e.exe.as_ptr(), e.argv.as_ptr(), e.envp.as_ptr());
        }
    }

    extern "C" fn crashed(signal: c_int) {
        exec();
        // Not started again: the signal's own end.
        // SAFETY: async-signal-safe calls.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
}

/// The file a hang's threads are dumped to, in the crash journal's folder.
#[cfg(windows)]
const HANG_DUMP: &str = "nori-hang.dmp";
/// Exit code of an app ended hung: Windows' `STATUS_POSSIBLE_DEADLOCK`, a crash to [`crashed`].
#[cfg(windows)]
const ENDED_HUNG: u32 = 0xC000_0194;
/// Exit code of an app ended with its GPU lost: Windows' `STATUS_DEVICE_REMOVED`, a crash to [`crashed`].
#[cfg(windows)]
const ENDED_GPU_LOST: u32 = 0xC000_02B6;

/// Ends the app when a drawing step hangs ([`nori_core::recovery::watch_hangs`]), as a crash, so its
/// watcher starts it again and the next run draws another way. On Windows the hang's threads are dumped
/// to `logs` first, once the step is slow, for a report.
pub fn end_hangs(logs: &std::path::Path) {
    #[cfg(windows)]
    let dump = logs.join(HANG_DUMP);
    #[cfg(not(windows))]
    let _ = logs;
    nori_core::recovery::watch_hangs(move |hang| match hang {
        nori_core::recovery::Hang::Slow(_) => {
            #[cfg(windows)]
            dump_threads(&dump, HANG_DUMP);
        }
        nori_core::recovery::Hang::Stuck(_) => end_hung(),
    });
}

/// The argument that runs this binary as the writer of another process's dump ([`dump_if_asked`]).
#[cfg(windows)]
const DUMP_ARG: &str = "--dump-threads";
/// The process the dump writer dumps, and the file it writes.
#[cfg(windows)]
const DUMP_PID: &str = "NORI_DUMP_PID";
#[cfg(windows)]
const DUMP_TO: &str = "NORI_DUMP_TO";
/// How long a dump may take before the app goes on without it.
#[cfg(windows)]
const DUMP_WAIT: Duration = Duration::from_secs(10);

/// In a process the app started to write its dump ([`DUMP_ARG`]), writes it and ends with 0 or Windows'
/// error code; elsewhere returns. Call first thing in `main`.
pub fn dump_if_asked() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|a| a == DUMP_ARG) {
        std::process::exit(write_asked().unwrap_or(2));
    }
}

/// The dump asked through [`DUMP_PID`] and [`DUMP_TO`] written: 0, or Windows' error code; None when none
/// is asked.
#[cfg(windows)]
fn write_asked() -> Option<i32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{MiniDumpWithThreadInfo, MiniDumpWriteDump};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
    let pid: u32 = std::env::var(DUMP_PID).ok()?.parse().ok()?;
    let path = std::env::var_os(DUMP_TO)?;
    let error = || std::io::Error::last_os_error().raw_os_error().unwrap_or(1);
    let file = match std::fs::File::create(&path) {
        Ok(f) => f,
        Err(e) => return Some(e.raw_os_error().unwrap_or(1)),
    };
    // SAFETY: a handle opened here and closed, and a file opened for writing that outlives the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if process.is_null() {
            return Some(error());
        }
        let written = MiniDumpWriteDump(process, pid, file.as_raw_handle(), MiniDumpWithThreadInfo, std::ptr::null(), std::ptr::null(), std::ptr::null()) != 0;
        let code = if written { 0 } else { error() };
        CloseHandle(process);
        Some(code)
    }
}

/// Writes a minidump of this process (every thread's stack) to `path`, named `name` in the journal, on a
/// thread of its own; [`dump_now`] writes it.
#[cfg(windows)]
fn dump_threads(path: &std::path::Path, name: &'static str) {
    let path = path.to_owned();
    let _ = std::thread::Builder::new().name("nori-hang-dump".into()).spawn(move || dump_now(&path, name));
}

/// Has another process of this binary write a minidump of this one to `path`, waiting [`DUMP_WAIT`] at
/// most, and journals it as `name`. Never written from inside: Windows suspends every other thread for
/// it, and one holding a lock the dump needs (the heap's, the loader's) would leave the process frozen
/// for good, its watches with it.
#[cfg(windows)]
fn dump_now(path: &std::path::Path, name: &'static str) {
    let mut writer = match std::env::current_exe() {
        Ok(exe) => Command::new(exe),
        Err(e) => return nori_core::alog::crash(nori_core::alog::CrashEvent::HangDumpFailed(e.raw_os_error().unwrap_or(0) as u32)),
    };
    writer.arg(DUMP_ARG);
    dump_by(writer, path, name);
}

/// [`dump_now`] with `writer`, a command that runs [`write_asked`].
#[cfg(windows)]
fn dump_by(mut writer: Command, path: &std::path::Path, name: &'static str) {
    use nori_core::alog::{crash, CrashEvent};
    // A stall before the journal starts has no logs folder yet.
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    writer.env(DUMP_PID, std::process::id().to_string()).env(DUMP_TO, path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let ended = writer.spawn().map_err(|e| e.raw_os_error().unwrap_or(0) as u32).and_then(|mut child| {
        // One still writing goes on without the app waiting.
        wait_within(&child, DUMP_WAIT).then(|| child.wait().ok()).flatten().ok_or(windows_sys::Win32::Foundation::ERROR_TIMEOUT)
    });
    match ended {
        Ok(status) if status.success() => crash(CrashEvent::HangDumped(name)),
        Ok(status) => crash(CrashEvent::HangDumpFailed(status.code().unwrap_or(0) as u32)),
        Err(code) => crash(CrashEvent::HangDumpFailed(code)),
    }
}

/// Whether `child` ended within `wait`.
#[cfg(windows)]
fn wait_within(child: &std::process::Child, wait: Duration) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: the child's own process handle, alive while it is borrowed.
    unsafe { WaitForSingleObject(child.as_raw_handle(), wait.as_millis().min(u32::MAX as u128 - 1) as u32) == WAIT_OBJECT_0 }
}

/// Ends the app, hung in a drawing step, as a crash its watcher starts again after.
fn end_hung() -> ! {
    #[cfg(windows)]
    end_crashed(ENDED_HUNG);
    #[cfg(not(windows))]
    end_crashed()
}

/// Ends the app as a crash, which its watcher starts again after: its GPU was lost (a driver reset, the
/// GPU removed), and nothing drawn on it shows again.
pub fn end_gpu_lost() -> ! {
    #[cfg(windows)]
    end_crashed(ENDED_GPU_LOST);
    #[cfg(not(windows))]
    end_crashed()
}

/// Ends this process at once with `code`, as a crash its watcher starts again after. No exit handlers or
/// library unloading run: those would wait on a stuck thread's locks.
#[cfg(windows)]
fn end_crashed(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: this process's own pseudo handle.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    std::process::abort()
}

/// Ends this process at once with a signal the watcher (Linux) or the in-place restart (macOS) takes for
/// a crash.
#[cfg(not(windows))]
fn end_crashed() -> ! {
    std::process::abort()
}

/// What the app's UI thread is doing, as a stall's journal line names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Taking the data folder, or asking the app that holds it to show its window.
    Claim,
    Settings,
    Gpu,
    Window,
    App,
    /// The event loop, which says when it works and when it waits.
    Running,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Claim => "taking the data folder",
            Phase::Settings => "opening the settings",
            Phase::Gpu => "opening the GPU",
            Phase::Window => "making the window",
            Phase::App => "starting the app",
            Phase::Running => "in the event loop",
        }
    }
}

/// How long the UI thread may go without getting back to its events before the stall is journaled.
const STALL: Duration = Duration::from_secs(10);
/// How often the watch looks at an app starting, or at a UI thread it asked whether it answers.
const LOOK: Duration = Duration::from_secs(1);
/// How long the UI thread has to answer the watch's ping.
const ANSWER: Duration = Duration::from_secs(2);
/// The file a stall's threads are dumped to, in the crash journal's folder.
#[cfg(windows)]
const STALL_DUMP: &str = "nori-stall.dmp";
/// Stalls dumped in one run at most: each dump overwrites the last.
#[cfg(windows)]
const STALL_DUMPS: u32 = 3;

/// What the watch knows of the UI thread.
struct Stalls {
    phase: Phase,
    /// When `phase` began.
    since: Instant,
    /// Has the UI thread call [`pong`]; set once the event loop runs.
    ping: Option<Box<dyn Fn() + Send>>,
    /// The [`TURN`] at the last look, and when the watch first saw it (or it last answered a ping).
    turn: (u32, Instant),
    /// When the unanswered ping was sent.
    sent: Option<Instant>,
    /// The stall journaled and not yet over: its phase, and when the UI thread last answered.
    stalled: Option<(Phase, Instant)>,
}

/// A change the watch journals.
#[derive(Debug, PartialEq, Eq)]
enum Report {
    Stalled { phase: Phase, seconds: u64 },
    Resumed { phase: Phase, seconds: u64 },
}

impl Stalls {
    fn new(now: Instant) -> Stalls {
        Stalls { phase: Phase::Claim, since: now, ping: None, turn: (0, now), sent: None, stalled: None }
    }

    /// One look at `now`, the event loop at `turn` ([`TURN`]): whether a stall began or ended, and when to
    /// look again (None: once the loop works again). Before the event loop runs, a phase lasting [`STALL`]
    /// is a stall. After, one turn of the loop lasting that long is, if a ping sent then goes unanswered too:
    /// a dialog or a window being resized runs a loop of its own inside a turn, and answers. A loop that
    /// waits for its next event is not asked anything: an idle app stays asleep.
    fn look(&mut self, now: Instant, turn: u32) -> (Option<Report>, Option<Duration>) {
        if self.phase != Phase::Running {
            return (self.judge(Some(self.since), now), Some(LOOK));
        }
        let (seen, since) = self.turn;
        if turn != seen {
            (self.turn, self.sent) = ((turn, now), None);
            return (self.judge(None, now), Some(STALL));
        }
        if !works(turn) {
            return (self.judge(None, now), None);
        }
        if self.sent.is_none() && now.duration_since(since) >= STALL {
            if let Some(ping) = &self.ping {
                ping();
            }
            self.sent = Some(now);
        }
        let unanswered = self.sent.is_some_and(|at| now.duration_since(at) >= ANSWER);
        let next = if self.sent.is_some() { LOOK } else { STALL };
        (self.judge(unanswered.then_some(since), now), Some(next))
    }

    /// What there is to journal, the UI thread having gone without an answer since `waiting`.
    fn judge(&mut self, waiting: Option<Instant>, now: Instant) -> Option<Report> {
        if let Some((phase, began)) = self.stalled {
            if waiting == Some(began) {
                return None;
            }
            self.stalled = None;
            return Some(Report::Resumed { phase, seconds: now.duration_since(began).as_secs() });
        }
        let began = waiting?;
        let behind = now.duration_since(began);
        (behind >= STALL).then(|| {
            self.stalled = Some((self.phase, began));
            Report::Stalled { phase: self.phase, seconds: behind.as_secs() }
        })
    }

    fn enter(&mut self, phase: Phase, now: Instant) {
        (self.phase, self.since) = (phase, now);
    }
}

static STALLS: Mutex<Option<Stalls>> = Mutex::new(None);
/// Counts the event loop's waits and wakes: odd while it works ([`works`]), even while it waits.
static TURN: AtomicU32 = AtomicU32::new(0);
/// The watch sleeps until the event loop works again ([`woke`]).
static ASLEEP: AtomicBool = AtomicBool::new(false);
static WATCH: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

fn works(turn: u32) -> bool {
    turn % 2 == 1
}

/// The event loop woke, for an event or a timer.
pub fn woke() {
    if !works(TURN.load(Ordering::Relaxed)) {
        TURN.fetch_add(1, Ordering::SeqCst);
        if ASLEEP.load(Ordering::SeqCst) && ASLEEP.swap(false, Ordering::SeqCst) {
            if let Some(watch) = WATCH.get() {
                watch.unpark();
            }
        }
    }
}

/// The event loop has nothing left to do and waits.
pub fn waits() {
    if works(TURN.load(Ordering::Relaxed)) {
        TURN.fetch_add(1, Ordering::SeqCst);
    }
}
/// The crash journal's folder, once [`watch_stalls`] runs.
static LOGS: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
/// How long the app may take to end once its window closed (its queue kept, the audio stopped, the
/// database's log moved into its file).
const ENDING: Duration = Duration::from_secs(10);
/// The file an ending that took too long has its threads dumped to.
#[cfg(windows)]
const END_DUMP: &str = "nori-end.dmp";

fn stalls() -> MutexGuard<'static, Option<Stalls>> {
    STALLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The UI thread starts `phase` (not [`Phase::Running`]: [`running`]).
pub fn phase(phase: Phase) {
    if let Some(s) = stalls().as_mut() {
        s.enter(phase, Instant::now());
    }
}

/// The event loop is about to run, and calls [`woke`] and [`waits`]: from here the watch sends `ping`, which
/// has the UI thread call [`pong`] from its events, when a turn of it takes long.
pub fn running(ping: impl Fn() + Send + 'static) {
    if let Some(s) = stalls().as_mut() {
        s.enter(Phase::Running, Instant::now());
        s.ping = Some(Box::new(ping));
        (s.turn, s.sent) = ((TURN.load(Ordering::SeqCst), Instant::now()), None);
    }
}

/// The UI thread got the watch's ping.
pub fn pong() {
    if let Some(s) = stalls().as_mut() {
        (s.turn.1, s.sent) = (Instant::now(), None);
    }
}

/// Watches the app's UI thread for stalls, from now on (see [`Stalls::look`]): each is journaled with what
/// the thread was doing, and on Windows its threads are dumped to `logs` for a report. Nothing is ended:
/// a hung drawing step ends the app by its own watch ([`end_hangs`]). Call once, as the app starts.
pub fn watch_stalls(logs: &std::path::Path) {
    {
        let mut s = stalls();
        if s.is_some() {
            return;
        }
        *s = Some(Stalls::new(Instant::now()));
    }
    let _ = LOGS.set(logs.to_owned());
    #[cfg(windows)]
    let dump = logs.join(STALL_DUMP);
    let _ = std::thread::Builder::new().name("nori-ui-watch".into()).spawn(move || {
        #[cfg(windows)]
        let mut dumped = 0;
        let _ = WATCH.set(std::thread::current());
        let mut next = Some(LOOK);
        loop {
            match next {
                Some(wait) => std::thread::sleep(wait),
                None => {
                    // Asleep first, then the turn read: one begun in between is seen here, one begun later wakes this.
                    ASLEEP.store(true, Ordering::SeqCst);
                    while ASLEEP.load(Ordering::SeqCst) && !works(TURN.load(Ordering::SeqCst)) {
                        std::thread::park();
                    }
                    ASLEEP.store(false, Ordering::SeqCst);
                }
            }
            let turn = TURN.load(Ordering::SeqCst);
            let report;
            (report, next) = stalls().as_mut().map_or((None, Some(LOOK)), |s| s.look(Instant::now(), turn));
            let Some(report) = report else { continue };
            use nori_core::alog::{crash, CrashEvent};
            match report {
                Report::Stalled { phase, seconds } => {
                    crash(CrashEvent::UiStalled { phase: phase.name(), seconds });
                    #[cfg(windows)]
                    if dumped < STALL_DUMPS {
                        dumped += 1;
                        dump_threads(&dump, STALL_DUMP);
                    }
                }
                Report::Resumed { phase, seconds } => crash(CrashEvent::UiResumed { phase: phase.name(), seconds }),
            }
        }
    });
}

/// The app's window closed and it is ending: if it has not ended in [`ENDING`], the end is journaled, on
/// Windows its threads dumped, and it ends at once with a clean exit (not a crash its watcher starts again).
/// Until it ends it holds its data folder, and a later launch waits for it; SQLite keeps its writes as it
/// would through a power cut. Does nothing in a run [`watch_stalls`] does not watch.
pub fn ending() {
    let Some(logs) = LOGS.get().cloned() else { return };
    let _ = std::thread::Builder::new().name("nori-end-watch".into()).spawn(move || {
        std::thread::sleep(ENDING);
        nori_core::alog::crash(nori_core::alog::CrashEvent::EndHung(ENDING.as_secs()));
        #[cfg(windows)]
        dump_now(&logs.join(END_DUMP), END_DUMP);
        #[cfg(not(windows))]
        let _ = logs;
        end_now();
    });
}

/// Ends this process at once with code 0: no exit handlers or library unloading, which would wait on the
/// stuck thread's locks.
fn end_now() -> ! {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: this process's own pseudo handle.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    }
    #[cfg(unix)]
    // SAFETY: ends the process; touches no memory of ours.
    unsafe {
        libc::_exit(0)
    }
    #[allow(unreachable_code)]
    std::process::exit(0)
}

/// The times this run was started again after a crash in a row; 0 for the first run or an unwatched app.
pub fn restarts() -> u32 {
    std::env::var(WATCHED).ok().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Whether `status` is a crash: a fault, an abort or a panic, not an end the user or the system asked for.
fn crashed(status: &ExitStatus) -> bool {
    const PANIC: i32 = 101;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT, libc::SIGTRAP, libc::SIGSYS].contains(&signal);
        }
        status.code() == Some(PANIC)
    }
    #[cfg(windows)]
    {
        // An NTSTATUS error (0xC…: an access violation, a stack overflow, a fail-fast abort), but not
        // Ctrl+C's; MinGW's abort ends with 3.
        const CONTROL_C_EXIT: u32 = 0xC000_013A;
        status.code().is_some_and(|code| {
            let ntstatus = code as u32;
            code == PANIC || code == 3 || (ntstatus >> 28 == 0xC && ntstatus != CONTROL_C_EXIT)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dump writer [`threads_are_dumped_while_another_holds_the_heap`] starts: this test binary run
    /// for this test alone, with a dump asked.
    #[cfg(windows)]
    #[test]
    fn writes_the_dump_asked() {
        let _turn = crate::spawning();
        if let Some(code) = write_asked() {
            std::process::exit(code);
        }
    }

    /// The app's threads are dumped while one holds the heap. Written from inside, the dump suspends that
    /// thread and waits for the heap: the app would freeze for good.
    #[cfg(windows)]
    #[test]
    fn threads_are_dumped_while_another_holds_the_heap() {
        let _turn = crate::spawning();
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapLock, HeapUnlock};
        let dir = nori_testdir::TempDir::new("watch-dump");
        let path = dir.join("held.dmp");
        let (locked, held) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            // SAFETY: this process's own heap, locked and unlocked on this thread.
            unsafe { HeapLock(GetProcessHeap()) };
            let _ = locked.send(());
            std::thread::sleep(Duration::from_millis(300));
            // SAFETY: as above.
            unsafe { HeapUnlock(GetProcessHeap()) };
        });
        held.recv().unwrap();
        let (done, dumped) = std::sync::mpsc::channel();
        let to = path.clone();
        std::thread::spawn(move || {
            let mut writer = Command::new(std::env::current_exe().unwrap());
            writer.args(["--exact", "desktop::watch::tests::writes_the_dump_asked"]);
            dump_by(writer, &to, "held.dmp");
            let _ = done.send(());
        });
        assert_eq!(dumped.recv_timeout(nori_testdir::STUCK), Ok(()));
        holder.join().unwrap();
        assert_eq!(std::fs::read(&path).unwrap().get(..4), Some(&b"MDMP"[..]));
    }

    #[test]
    fn a_long_phase_is_a_stall_until_the_next() {
        let t0 = Instant::now();
        let mut s = Stalls::new(t0);
        let look = |s: &mut Stalls, at| s.look(t0 + Duration::from_secs(at), 0).0;
        s.enter(Phase::Gpu, t0);
        assert_eq!(look(&mut s, 9), None);
        assert_eq!(look(&mut s, 10), Some(Report::Stalled { phase: Phase::Gpu, seconds: 10 }));
        assert_eq!(look(&mut s, 30), None, "journaled once");
        s.enter(Phase::Window, t0 + Duration::from_secs(31));
        assert_eq!(look(&mut s, 31), Some(Report::Resumed { phase: Phase::Gpu, seconds: 31 }));
        assert_eq!(look(&mut s, 32), None);
    }

    /// A running app is asked only once one turn of its loop takes long; idle or busy with many short
    /// turns, it is left alone, and the watch of an idle one sleeps.
    #[test]
    fn a_running_app_stalls_on_a_long_turn_that_answers_no_ping() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        let t0 = Instant::now();
        let mut s = Stalls::new(t0);
        let pings = Arc::new(AtomicUsize::new(0));
        let sent = pings.clone();
        s.enter(Phase::Running, t0);
        s.ping = Some(Box::new(move || {
            sent.fetch_add(1, Ordering::Relaxed);
        }));
        let at = |second| t0 + Duration::from_secs(second);
        // Works all along, a new turn at every look; then waits, and the watch goes to sleep.
        for k in 0..6 {
            assert_eq!(s.look(at(10 * k as u64), 2 * k + 1), (None, Some(STALL)));
        }
        assert_eq!(s.look(at(60), 12), (None, Some(STALL)));
        assert_eq!(s.look(at(70), 12), (None, None), "nothing since the last look: asleep");
        assert_eq!(pings.load(Ordering::Relaxed), 0);
        // A dialog open inside a turn: its own loop answers.
        assert_eq!(s.look(at(100), 13), (None, Some(STALL)));
        assert_eq!(s.look(at(110), 13), (None, Some(LOOK)));
        assert_eq!(pings.load(Ordering::Relaxed), 1);
        (s.turn.1, s.sent) = (at(110), None);
        assert_eq!(s.look(at(111), 13), (None, Some(STALL)));
        // Then it hangs.
        assert_eq!(s.look(at(121), 13), (None, Some(LOOK)));
        assert_eq!(s.look(at(122), 13), (None, Some(LOOK)), "a moment to answer");
        assert_eq!(s.look(at(123), 13), (Some(Report::Stalled { phase: Phase::Running, seconds: 13 }), Some(LOOK)));
        assert_eq!(s.look(at(140), 13), (None, Some(LOOK)));
        assert_eq!(pings.load(Ordering::Relaxed), 2, "no ping while one waits");
        assert_eq!(s.look(at(141), 14).0, Some(Report::Resumed { phase: Phase::Running, seconds: 31 }));
    }

    /// The loop's own marks: a wake is odd, a wait even, however often each is said.
    #[test]
    fn turns_count_wakes_and_waits() {
        waits();
        let rest = TURN.load(Ordering::SeqCst);
        woke();
        woke();
        assert!(works(TURN.load(Ordering::SeqCst)));
        waits();
        waits();
        assert_eq!(TURN.load(Ordering::SeqCst), rest + 2);
    }

    /// A run ended by a signal ends by it, and the next skips nothing; one that crashed in the same step
    /// does skip it.
    #[cfg(unix)]
    #[test]
    fn an_app_ended_by_a_signal_did_not_crash() {
        use nori_core::recovery::{self, Step};
        use std::os::unix::process::ExitStatusExt;
        let _turn = crate::spawning();
        const DIR: &str = "NORI_WATCH_ENDED_DIR";
        const BY: &str = "NORI_WATCH_ENDED_BY";
        if let Some(dir) = std::env::var_os(DIR) {
            recovery::start(std::path::Path::new(&dir), "1");
            mark_ending_signals();
            if recovery::skips(Step::OpenGl) {
                std::process::exit(7);
            }
            let _running = recovery::step(Step::OpenGl);
            let signal = std::env::var(BY).unwrap().parse().unwrap();
            // SAFETY: a signal to this process.
            unsafe { libc::raise(signal) };
            unreachable!("the signal ends it");
        }
        let dir = nori_testdir::TempDir::new("host-watch-ended");
        let run = |signal: libc::c_int| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "desktop::watch::tests::an_app_ended_by_a_signal_did_not_crash", "--nocapture"])
                .env(DIR, dir.path())
                .env(BY, signal.to_string())
                .status()
                .unwrap()
        };
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGTERM, libc::SIGABRT] {
            assert_eq!(run(signal).signal(), Some(signal), "it ran the step and ended by its signal");
        }
        assert_eq!(run(libc::SIGTERM).code(), Some(7), "skipped after the crash");
    }

    /// A watched app that crashes is started again, told how many times; one that ends as it should, or
    /// crashes again and again, ends its watcher with its code.
    #[test]
    fn a_crashed_app_is_started_again() {
        let _turn = crate::spawning();
        const CRASH_FIRST: &str = "NORI_WATCH_CRASH_FIRST";
        const LOG: &str = "NORI_WATCH_LOG";
        if let Some(log) = std::env::var_os(LOG) {
            let restored = log.to_string_lossy().into_owned() + ".restored";
            let mut after_crash = || {
                let times = std::fs::read_to_string(&restored).unwrap_or_default();
                std::fs::write(&restored, times + "x").unwrap();
            };
            if std::env::var_os(WATCHED).is_none() {
                if let Some(code) = watched(&mut after_crash) {
                    std::process::exit(code);
                }
            }
            // The app: a process of its own, or on Linux the watcher's fork.
            let run = restarts();
            let mut runs = std::fs::read_to_string(&log).unwrap_or_default();
            runs.push_str(&format!("{run}\n"));
            std::fs::write(&log, runs).unwrap();
            let crash_until: u32 = std::env::var(CRASH_FIRST).unwrap().parse().unwrap();
            if run < crash_until {
                if run == 0 {
                    // As a panic ends the app.
                    std::process::exit(101);
                }
                std::process::abort();
            }
            std::process::exit(7);
        }
        for (crash_first, want_runs, want_code) in [(0, "0\n", Some(7)), (2, "0\n1\n2\n", Some(7)), (5, "0\n1\n2\n", None)] {
            let dir = nori_testdir::TempDir::new("host-watch");
            let log = dir.join("runs");
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "desktop::watch::tests::a_crashed_app_is_started_again", "--nocapture"])
                .env(LOG, &log)
                .env(CRASH_FIRST, crash_first.to_string())
                .env_remove(WATCHED)
                .status()
                .unwrap();
            assert_eq!(std::fs::read_to_string(&log).unwrap(), want_runs, "crashing the first {crash_first}");
            let crashes = want_runs.lines().count() - usize::from(want_code.is_some());
            assert_eq!(std::fs::read_to_string(dir.join("runs.restored")).unwrap_or_default().len(), crashes, "put back after each crash");
            match want_code {
                Some(code) => assert_eq!(status.code(), Some(code)),
                None => assert_ne!(status.code(), Some(7), "given up on: it crashed each time"),
            }
        }
    }

    /// A process that aborts, or overflows its stack, starts again in place, told how many times; it gives
    /// up when it crashes again and again.
    #[cfg(unix)]
    #[test]
    fn a_crashed_process_starts_again_in_place() {
        let _turn = crate::spawning();
        const CRASHES_LEFT: &str = "NORI_AGAIN_CRASHES";
        const LOG: &str = "NORI_AGAIN_LOG";
        if let Some(log) = std::env::var_os(LOG) {
            restart_on_crash();
            let run = restarts();
            let mut runs = std::fs::read_to_string(&log).unwrap_or_default();
            runs.push_str(&format!("{run}\n"));
            std::fs::write(&log, runs).unwrap();
            let crashes: u32 = std::env::var(CRASHES_LEFT).unwrap().parse().unwrap();
            fn deeper(n: u64) -> u64 {
                let page = std::hint::black_box([n; 512]);
                if page[1] == u64::MAX { 0 } else { page[0] + deeper(n + 1) }
            }
            match run {
                _ if run >= crashes => std::process::exit(7),
                0 => std::process::abort(),
                _ => std::process::exit(deeper(0) as i32),
            }
        }
        for (crashes, want_runs, ends_well) in [(2, "0\n1\n2\n", true), (5, "0\n1\n2\n", false)] {
            let dir = nori_testdir::TempDir::new("host-again");
            let log = dir.join("runs");
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "desktop::watch::tests::a_crashed_process_starts_again_in_place", "--nocapture"])
                .env(LOG, &log)
                .env(CRASHES_LEFT, crashes.to_string())
                .env_remove(WATCHED)
                .output()
                .unwrap()
                .status;
            assert_eq!(std::fs::read_to_string(&log).unwrap(), want_runs, "crashing {crashes} times");
            assert_eq!(status.code() == Some(7), ends_well, "{status:?}");
        }
    }
}
