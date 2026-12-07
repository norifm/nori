//! The desktop app run under a watcher: a process of the same binary that starts it, waits, and starts it
//! again when it crashes. The run after a crash skips the step it ended in ([`nori_core::recovery`]).
//! The watcher only waits on its child: no thread, no timer.
//!
//! Not on macOS: Launch Services hands the app's events (the files and links it opens) to the process
//! it started, which would be the watcher.

use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

/// Set in the app's own process: the times it was started again after a crash in a row. Set to 0 by hand,
/// the app runs unwatched (a test rig that ends it by its process id).
const WATCHED: &str = "NORI_WATCHED";

/// Crashes this close together end the watch: the app crashes before it can recover.
const CRASHES: usize = 3;
const WITHIN: Duration = Duration::from_secs(120);

/// In the watcher, runs the app until it ends other than by a crash and returns the code to end with;
/// in the app, None.
pub fn watched() -> Option<i32> {
    if cfg!(target_os = "macos") {
        return None;
    }
    watch()
}

fn watch() -> Option<i32> {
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
        let now = Instant::now();
        crashes.retain(|at| now.duration_since(*at) < WITHIN);
        crashes.push(now);
        if crashes.len() >= CRASHES {
            return Some(status.code().unwrap_or(1));
        }
    }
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
                    std::process::abort();
                }
                std::process::exit(7);
            }
            std::process::exit(watch().expect("the watcher"));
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
            match want_code {
                Some(code) => assert_eq!(status.code(), Some(code)),
                None => assert_ne!(status.code(), Some(7), "given up on: it crashed each time"),
            }
        }
    }
}
