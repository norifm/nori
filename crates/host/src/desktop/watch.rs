//! A client that starts again after a crash. The run after a crash skips the step it ended in
//! ([`nori_core::recovery`]).
//!
//! [`watched`]: the app run under a watcher, a process of the same binary that starts it, waits, and starts
//! it again when it crashes. The watcher only waits on its child: no thread, no timer.
//!
//! [`restart_on_crash`]: on macOS the desktop app starts itself again in its own process instead (exec
//! from the crash's signal), as Launch Services hands an app's events (the files and links it opens) to
//! the process it started, which would be a watcher.

use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

/// Set in the app's own process: the times it was started again after a crash in a row. Set to 0 by hand,
/// the app runs unwatched (a test rig that ends it by its process id).
const WATCHED: &str = "NORI_WATCHED";

/// Crashes this close together end the watch: the app crashes before it can recover.
const CRASHES: usize = 3;
const WITHIN: Duration = Duration::from_secs(120);

/// In the watcher, runs the app until it ends other than by a crash and returns the code to end with,
/// calling `after_crash` after each crash (the terminal's settings put back); in the app, None.
pub fn watched(after_crash: &mut dyn FnMut()) -> Option<i32> {
    if std::env::var_os(WATCHED).is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let mut crashes: Vec<Instant> = Vec::new();
    loop {
        let mut app = Command::new(&exe);
        app.args(std::env::args_os().skip(1)).env(WATCHED, crashes.len().to_string());
        #[cfg(target_os = "linux")]
        // SAFETY: only an async-signal-safe call between fork and exec.
        unsafe {
            use std::os::unix::process::CommandExt;
            // The app ends with its watcher, as when a script ends the process it started.
            app.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        // A watcher that cannot start the app runs it itself.
        let status = app.status().ok()?;
        if !crashed(&status) {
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
            dump_threads(&dump);
        }
        nori_core::recovery::Hang::Stuck(_) => end_hung(),
    });
}

/// Writes a minidump of this process (every thread's stack) to `path`, on a thread of its own: the
/// dump suspends the hung thread, and must not hold up the watch if it hangs too.
#[cfg(windows)]
fn dump_threads(path: &std::path::Path) {
    let path = path.to_owned();
    let _ = std::thread::Builder::new().name("nori-hang-dump".into()).spawn(move || {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Diagnostics::Debug::{MiniDumpWithThreadInfo, MiniDumpWriteDump};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
        let file = match std::fs::File::create(&path) {
            Ok(f) => f,
            Err(e) => return nori_core::alog::crash(nori_core::alog::CrashEvent::HangDumpFailed(e.raw_os_error().unwrap_or(0) as u32)),
        };
        // SAFETY: this process's own pseudo handle and id, and a file opened for writing that outlives the
        // call; no exception or callbacks.
        let written = unsafe {
            MiniDumpWriteDump(GetCurrentProcess(), GetCurrentProcessId(), file.as_raw_handle(), MiniDumpWithThreadInfo, std::ptr::null(), std::ptr::null(), std::ptr::null())
        } != 0;
        if written {
            nori_core::alog::crash(nori_core::alog::CrashEvent::HangDumped(HANG_DUMP));
        } else {
            nori_core::alog::crash(nori_core::alog::CrashEvent::HangDumpFailed(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32));
        }
    });
}

/// Ends this process at once, as a crash its watcher starts again after. No exit handlers or library
/// unloading run: those would wait on the hung thread's locks.
fn end_hung() -> ! {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: this process's own pseudo handle.
        unsafe { TerminateProcess(GetCurrentProcess(), ENDED_HUNG) };
    }
    // A signal the watcher (Linux) or the in-place restart (macOS) takes for a crash.
    std::process::abort()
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

    /// A watched app that crashes is started again, told how many times; one that ends as it should, or
    /// crashes again and again, ends its watcher with its code.
    #[test]
    fn a_crashed_app_is_started_again() {
        const CRASH_FIRST: &str = "NORI_WATCH_CRASH_FIRST";
        const LOG: &str = "NORI_WATCH_LOG";
        if let Some(log) = std::env::var_os(LOG) {
            if std::env::var_os(WATCHED).is_some() {
                let run = restarts();
                let mut runs = std::fs::read_to_string(&log).unwrap_or_default();
                runs.push_str(&format!("{run}\n"));
                std::fs::write(&log, runs).unwrap();
                let crash_until: u32 = std::env::var(CRASH_FIRST).unwrap().parse().unwrap();
                if run < crash_until {
                    if run == 0 {
                        panic!("on purpose");
                    }
                    std::process::abort();
                }
                std::process::exit(7);
            }
            let restored = log.to_string_lossy().into_owned() + ".restored";
            let mut after_crash = || {
                let times = std::fs::read_to_string(&restored).unwrap_or_default();
                std::fs::write(&restored, times + "x").unwrap();
            };
            std::process::exit(watched(&mut after_crash).expect("the watcher"));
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
