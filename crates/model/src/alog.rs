//! The core's log: logcat (tag `nori`) on Android, stderr elsewhere. Events only, never per buffer.
//!
//! The last [`KEPT`] lines, and any of the last [`KEPT_MS`], are also kept in memory ([`recent`]), since
//! logcat's shared buffer rotates quickly. [`alog_persist`] keeps ordinary lines on disk on every
//! platform with one; [`start_crash_journal`] keeps typed crash events beside them, apart, for the
//! desktop's and the terminal's crash reports.
//!
//! The statics are global because every thread logs without a handle.

use std::borrow::Cow;
use std::backtrace::Backtrace;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::recovery::Step;

#[cfg(target_os = "android")]
mod sys {
    use std::ffi::{c_char, c_int};
    #[link(name = "log")]
    extern "C" {
        pub(crate) fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
}

/// Lines kept in memory: the last [`KEPT`], and besides them those of the last [`KEPT_MS`], up to
/// [`KEPT_MOST`].
pub const KEPT: usize = 500;
pub const KEPT_MS: i64 = 10 * 60_000;
const KEPT_MOST: usize = 5_000;

/// Latest lines, oldest first, with wall clock ms.
static LINES: Mutex<VecDeque<(i64, String)>> = Mutex::new(VecDeque::new());

/// Size at which a journal rotates: each kind keeps at most twice this on disk.
pub(crate) const JOURNAL_BYTES: u64 = 1 << 20;

/// The most of the journal a report attaches ([`alog_journal`]): its newest lines.
pub const REPORTED_BYTES: usize = 32 * 1024;

/// The on-disk log file.
struct Journal {
    dir: PathBuf,
    file: File,
    bytes: u64,
    /// Minutes east of UTC, for the lines' local time.
    offset_min: i64,
    kind: JournalKind,
}

/// The open journals, by [`JournalKind`].
static JOURNALS: Mutex<[Option<Journal>; 2]> = Mutex::new([None, None]);

#[derive(Clone, Copy, PartialEq, Eq)]
enum JournalKind {
    Full = 0,
    Crash = 1,
}

impl JournalKind {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Full => ("nori.log", "nori.log.1"),
            Self::Crash => ("nori-crash.log", "nori-crash.log.1"),
        }
    }
}

fn wall_ms() -> i64 {
    nori_time::unix_ms()
}

/// `ms` since the epoch, `offset_min` east of UTC, as `2026-09-28 13:22:05.123`.
pub(crate) fn local_time(ms: i64, offset_min: i64) -> String {
    let ms = ms + offset_min * 60_000;
    let (days, of_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let s = of_day / 1000;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, of_day % 1000)
}

fn open_journal(path: &Path) -> Option<(File, u64)> {
    let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
    let bytes = file.metadata().map_or(0, |m| m.len());
    Some((file, bytes))
}

/// Moves `active` to `previous` and opens a fresh `active`, closing `file` first so Windows allows the rename.
fn rotate(file: File, active: &Path, previous: &Path, rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> Option<(File, u64)> {
    #[allow(clippy::drop_non_drop, reason = "closes the file before the rename; wasm's File has no Drop")]
    drop(file);
    rename(active, previous).ok().and_then(|()| open_journal(active))
}

std::thread_local! {
    /// Whether this thread is writing the journal now.
    static JOURNALING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `write` as this thread's journal write, unless this thread is already in one: then a crash
/// recorded from inside it (a fault in a system hook on the file write, caught by the exception filter
/// on this thread) is dropped, as it would wait for good on the lock this thread holds.
fn journaling(write: impl FnOnce()) {
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            JOURNALING.set(false);
        }
    }
    if JOURNALING.replace(true) {
        return;
    }
    let _done = Done;
    write();
}

/// Appends to the journal if any, rotating when full; a journal that cannot rotate stops.
fn journal(kind: JournalKind, ms: i64, message: &str) {
    journaling(|| journal_now(kind, ms, message));
}

fn journal_now(kind: JournalKind, ms: i64, message: &str) {
    let mut journals = JOURNALS.lock().unwrap_or_else(|e| e.into_inner());
    let j = &mut journals[kind as usize];
    let Some(journal) = j.as_mut() else { return };
    let line = format!("{} {message}\n", local_time(ms, journal.offset_min));
    if journal.bytes + line.len() as u64 > JOURNAL_BYTES {
        let Journal { dir, file, offset_min, kind, .. } = j.take().expect("matched");
        let (active, previous) = kind.names();
        let active = dir.join(active);
        let Some((file, bytes)) = rotate(file, &active, &dir.join(previous), |from, to| std::fs::rename(from, to)) else {
            return;
        };
        *j = Some(Journal { dir, file, bytes, offset_min, kind });
    }
    let Some(journal) = j.as_mut() else { return };
    if journal.file.write_all(line.as_bytes()).is_ok() {
        journal.bytes += line.len() as u64;
    }
}

/// Records a line in memory and the journal, without writing it to logcat.
pub fn keep(message: &str) {
    record(&redact_urls(message));
}

fn record(message: &str) {
    let ms = wall_ms();
    journal(JournalKind::Full, ms, message);
    push_kept(&mut LINES.lock().unwrap_or_else(|e| e.into_inner()), (ms, message.to_string()));
}

// Drop the entire URL, including hosts, signed paths, and query parameters.
fn redact_urls(message: &str) -> Cow<'_, str> {
    if !message.contains("://") {
        return Cow::Borrowed(message);
    }
    let mut redacted = String::new();
    for word in message.split_inclusive(char::is_whitespace) {
        if word.contains("://") {
            redacted.push_str("[URL removed]");
            redacted.push_str(&word[word.trim_end_matches(char::is_whitespace).len()..]);
        } else {
            redacted.push_str(word);
        }
    }
    Cow::Owned(redacted)
}

fn push_kept(kept: &mut VecDeque<(i64, String)>, line: (i64, String)) {
    while kept.len() >= KEPT_MOST || (kept.len() >= KEPT && kept.front().is_some_and(|f| line.0 - f.0 > KEPT_MS)) {
        kept.pop_front();
    }
    kept.push_back(line);
}

/// Starts appending lines to `dir/nori.log` with local times at `utc_offset_min`. False if it can't open.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn alog_persist(dir: String, utc_offset_min: i32) -> bool {
    start_journal(PathBuf::from(dir), utc_offset_min.into(), JournalKind::Full)
}

/// Opens the shareable crash journal. Only typed diagnostic events can go into it.
pub fn start_crash_journal(dir: PathBuf) -> bool {
    start_journal(dir, 0, JournalKind::Crash)
}

fn start_journal(dir: PathBuf, offset_min: i64, kind: JournalKind) -> bool {
    let _ = std::fs::create_dir_all(&dir);
    let Some((file, bytes)) = open_journal(&dir.join(kind.names().0)) else { return false };
    JOURNALS.lock().unwrap_or_else(|e| e.into_inner())[kind as usize] = Some(Journal { dir, file, bytes, offset_min, kind });
    true
}

/// Crash diagnostics contain only program events, build metadata, and panic locations and addresses.
pub enum CrashEvent<'a> {
    /// The page now shown, as the client names it from its own pages: their kind and the opaque id
    /// of what they show (`"Artist 58Zl..."`), never a title or a path.
    PageShown(&'a str),
    DesktopStarted,
    TerminalStarted,
    SettingsOpenFailed,
    RendererStartFailed,
    WindowStartFailed,
    EventLoopFailed,
    AlbumPlayRequested,
    AlbumPlaybackStarting,
    NoSavedQueue,
    SavedQueueReadFailed,
    StepStarted(Step),
    StepEnded(Step),
    /// The last run ended inside this step: this one goes without it.
    StepSkipped(Step),
    /// A drawing step has run this long: marked hung ([`crate::recovery::watch_hangs`]).
    StepHung { step: Step, seconds: u64 },
    /// A drawing step ran this long: the app ends, to be started again without it.
    StepEndedHung { step: Step, seconds: u64 },
    /// A dump of the hung app's threads was written to this file in the journal's folder.
    HangDumped(&'a str),
    /// The hung app's dump was not written: Windows' error code.
    HangDumpFailed(u32),
    /// The UI thread has not got back to its events for `seconds`, while `phase`
    /// ([`nori_host::desktop::watch::watch_stalls`]).
    UiStalled { phase: &'static str, seconds: u64 },
    /// The UI thread got back to its events after a stall of `seconds`, while `phase`.
    UiResumed { phase: &'static str, seconds: u64 },
    /// The app had not ended `seconds` after its window closed: it ends at once.
    EndHung(u64),
    /// The GPU chosen to draw on, as its driver names it.
    Gpu { name: &'a str, api: &'a str, kind: &'a str, driver: &'a str },
    /// The highest-performance GPU is the lowest-power one: one GPU, already tried.
    SameGpu,
    /// A stage of opening the GPU and drawing the first frame went by.
    GpuStage(GpuStage),
    /// Drawing failed at `what` (our words), with the graphics library's error.
    GpuFailed { what: &'static str, error: &'a str },
    /// Started again by the app's watcher after it crashed, this many times in a row.
    Restarted(u32),
    Panic { location: Option<&'a Location<'a>>, backtrace: &'a Backtrace },
    /// A fault the OS raised (Windows' exception code), at `offset` into the module `module` names.
    NativeException { code: u32, module: Option<&'a str>, offset: usize },
}

/// The stages of opening the GPU and drawing the first frame, journaled so a hang shows where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuStage {
    DeviceOpened,
    WindowMade,
    SurfaceMade,
    SurfaceConfigured,
    PipelinesMade,
    FrameAcquired,
    FrameRendered,
    FramePresented,
}

/// How a run's first line in the crash journal starts, the desktop's and the terminal's.
const STARTED: [&str; 2] = ["Desktop started, nori ", "Terminal started, nori "];
/// How a [`CrashEvent::PageShown`] line begins.
const PAGE_SHOWN: &str = "Page shown: ";
/// A crash's journal lines kept for its report, the last ones.
const CRASH_LINES: usize = 40;

pub fn crash(event: CrashEvent<'_>) {
    use CrashEvent::*;
    let message = match event {
        DesktopStarted | TerminalStarted => {
            let started = STARTED[usize::from(matches!(event, TerminalStarted))];
            return journal(JournalKind::Crash, wall_ms(), &format!("{started}{} (UTC)", env!("CARGO_PKG_VERSION")));
        }
        SettingsOpenFailed => "Settings could not be opened",
        RendererStartFailed => "The renderer could not start",
        WindowStartFailed => "The window could not open",
        EventLoopFailed => "The window event loop failed",
        AlbumPlayRequested => "Album playback requested",
        AlbumPlaybackStarting => "Starting playback from an album",
        NoSavedQueue => "There was no saved queue",
        SavedQueueReadFailed => "The saved queue could not be read",
        StepStarted(step) => return journal(JournalKind::Crash, wall_ms(), &format!("Started {step:?}")),
        StepEnded(step) => return journal(JournalKind::Crash, wall_ms(), &format!("Finished {step:?}")),
        StepSkipped(step) => return journal(JournalKind::Crash, wall_ms(), &format!("Skipped {step:?}: the last run ended in it")),
        StepHung { step, seconds } => return journal(JournalKind::Crash, wall_ms(), &format!("{step:?} still running after {seconds} s: marked hung")),
        StepEndedHung { step, seconds } => {
            return journal(JournalKind::Crash, wall_ms(), &format!("{step:?} hung for {seconds} s: the app ends to start again without it"));
        }
        HangDumped(file) => return journal(JournalKind::Crash, wall_ms(), &format!("The hang's threads were dumped to {file}")),
        HangDumpFailed(code) => return journal(JournalKind::Crash, wall_ms(), &format!("The hang could not be dumped: error {code}")),
        UiStalled { phase, seconds } => return journal(JournalKind::Crash, wall_ms(), &format!("The window has not answered for {seconds} s, {phase}")),
        UiResumed { phase, seconds } => return journal(JournalKind::Crash, wall_ms(), &format!("The window answers again after {seconds} s, {phase}")),
        EndHung(seconds) => return journal(JournalKind::Crash, wall_ms(), &format!("Still ending {seconds} s after the window closed: ended at once")),
        Gpu { name, api, kind, driver } => return journal(JournalKind::Crash, wall_ms(), &format!("GPU: {name} ({api}, {kind}, driver {driver})")),
        SameGpu => "The highest-performance GPU is the one already tried: skipped",
        GpuStage(stage) => return journal(JournalKind::Crash, wall_ms(), &format!("GPU: {stage:?}")),
        GpuFailed { what, error } => return journal(JournalKind::Crash, wall_ms(), &format!("GPU: {what}: {}", redact_urls(error))),
        Restarted(times) => return journal(JournalKind::Crash, wall_ms(), &format!("Restarted after a crash ({times} in a row)")),
        PageShown(page) => return journal(JournalKind::Crash, wall_ms(), &format!("{PAGE_SHOWN}{page}")),
        Panic { location, backtrace } => {
            use std::fmt::Write as _;
            let site = location.map(|site| {
                let file = site.file().replace('\\', "/");
                let name = if file.starts_with("crates/") { &file } else { file.rsplit('/').next().unwrap_or_default() };
                format!("{name}:{}:{}", site.line(), site.column())
            });
            let mut message = site.map_or_else(|| "Rust panic".to_owned(), |site| format!("Rust panic at {site}"));
            for line in format!("{backtrace:#}").lines() {
                let Some((frame, address)) = line.trim_start().split_once(": ") else { continue };
                if frame.parse::<u32>().is_err() {
                    continue;
                }
                let Some(address) = address.split_whitespace().next().and_then(|addr| addr.strip_prefix("0x")) else { continue };
                if let Ok(address) = u64::from_str_radix(address, 16) {
                    let _ = write!(message, "\nstack frame 0x{address:x}");
                }
            }
            journal(JournalKind::Crash, wall_ms(), &message);
            return;
        }
        NativeException { code, module, offset } => {
            let message = format!("Native exception 0x{code:08x} at {}+0x{offset:x}", module.unwrap_or("an unknown module"));
            journal(JournalKind::Crash, wall_ms(), &message);
            return;
        }
    };
    journal(JournalKind::Crash, wall_ms(), message);
}

/// What the crash journal says of the run before, which crashed: what ended it (its last panic or
/// fault, where it left one) on the first line, then its last lines. Read as a run starts, before it
/// journals its own start.
pub fn last_run_crash() -> String {
    run_crash(&journal_text(JournalKind::Crash))
}

/// [`last_run_crash`] of the crash journal's text `journal`.
fn run_crash(journal: &str) -> String {
    let lines: Vec<&str> = journal.lines().collect();
    let run = &lines[lines.iter().rposition(|l| STARTED.iter().any(|s| message(l).starts_with(s))).unwrap_or(0)..];
    let ended = run.iter().rev().map(|l| message(l)).find(|m| m.starts_with("Rust panic") || m.starts_with("Native exception"));
    let last = &run[run.len().saturating_sub(CRASH_LINES)..];
    let page = run.iter().rev().find_map(|l| message(l).strip_prefix(PAGE_SHOWN)).map(|p| format!("\n\n## Page open\n{p}")).unwrap_or_default();
    format!("{}{page}\n\n## Journal\n{}", ended.unwrap_or("nori stopped and was started again"), last.join("\n"))
}

/// A journal line's message: what follows its local time ("2026-09-28 13:22:05.123 "); a message's
/// later lines have none.
fn message(line: &str) -> &str {
    let b = line.as_bytes();
    if b.len() > 24 && b[4] == b'-' && b[23] == b' ' { &line[24..] } else { line }
}

/// The log's newest whole lines, at most [`REPORTED_BYTES`] of them, oldest first: what a report attaches.
/// Empty without a journal.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn alog_journal() -> String {
    newest(journal_text(JournalKind::Full), REPORTED_BYTES)
}

/// `text`'s last whole lines, at most `bytes` of them.
fn newest(text: String, bytes: usize) -> String {
    if text.len() <= bytes {
        return text;
    }
    let cut = text.len() - bytes;
    let from = text[cut..].find('\n').map_or(text.len(), |at| cut + at + 1);
    text[from..].to_string()
}

/// Both files of journal `kind`, oldest first; empty when it is not open. Read under the lock, so no
/// rotation comes between the two.
fn journal_text(kind: JournalKind) -> String {
    let journals = JOURNALS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(j) = journals[kind as usize].as_ref() else { return String::new() };
    let (active, previous) = kind.names();
    let read = |name: &str| std::fs::read(j.dir.join(name)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    read(previous) + &read(active)
}

/// The in-memory lines, oldest first, with wall clock ms.
pub fn recent() -> Vec<(i64, String)> {
    LINES.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
}

/// Logs one line at INFO.
pub fn info(message: &str) {
    let message = redact_urls(message);
    record(&message);
    #[cfg(target_os = "android")]
    {
        const INFO: std::ffi::c_int = 4;
        if let Ok(text) = std::ffi::CString::new(message.as_bytes()) {
            unsafe { sys::__android_log_write(INFO, c"nori".as_ptr(), text.as_ptr()) };
        }
    }
    // Not `eprintln!`, which panics when nobody reads stderr: a launcher that exited leaves it so.
    #[cfg(not(target_os = "android"))]
    let _ = writeln!(std::io::stderr(), "nori: {message}");
}

/// Keeps a line Kotlin already wrote to logcat.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn alog_keep(line: String) {
    keep(&line);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crash's report holds the run before's lines alone, what ended it first: its last panic, or a
    /// plain line where it left none (a signal).
    #[test]
    fn the_last_runs_crash_is_its_own_lines_and_what_ended_it() {
        let earlier = "2026-12-08 10:00:00.000 Desktop started, nori 1.3.1 (UTC)\n2026-12-08 10:00:01.000 Rust panic at crates/old.rs:1:1\n";
        let panicked = "2026-12-09 09:00:00.000 Desktop started, nori 1.3.2 (UTC)\n2026-12-09 09:00:01.000 Started Wgpu\n2026-12-09 09:00:02.000 Rust panic at crates/core/src/x.rs:4:2\nstack frame 0x1f\n";
        assert_eq!(
            run_crash(&format!("{earlier}{panicked}")),
            "Rust panic at crates/core/src/x.rs:4:2\n\n## Journal\n2026-12-09 09:00:00.000 Desktop started, nori 1.3.2 (UTC)\n2026-12-09 09:00:01.000 Started Wgpu\n2026-12-09 09:00:02.000 Rust panic at crates/core/src/x.rs:4:2\nstack frame 0x1f"
        );
        let signalled = "2026-12-09 09:00:00.000 Terminal started, nori 1.3.2 (UTC)\n2026-12-09 09:00:01.000 Started RestoreQueue\n";
        assert_eq!(
            run_crash(&format!("{earlier}{signalled}")),
            "nori stopped and was started again\n\n## Journal\n2026-12-09 09:00:00.000 Terminal started, nori 1.3.2 (UTC)\n2026-12-09 09:00:01.000 Started RestoreQueue"
        );
    }

    /// The page open when the run ended is said apart from the journal, the last one shown in that run.
    #[test]
    fn a_crash_says_the_page_it_happened_on() {
        let earlier = "2026-12-08 10:00:00.000 Desktop started, nori 1.3.1 (UTC)\n2026-12-08 10:00:01.000 Page shown: Album old\n";
        let run = "2026-12-09 09:00:00.000 Desktop started, nori 1.3.2 (UTC)\n2026-12-09 09:00:01.000 Page shown: Album a1\n2026-12-09 09:00:02.000 Page shown: Artist ar1\n2026-12-09 09:00:03.000 Rust panic at crates/x.rs:1:1\n";
        let crash = run_crash(&format!("{earlier}{run}"));
        assert!(crash.starts_with("Rust panic at crates/x.rs:1:1\n\n## Page open\nArtist ar1\n\n## Journal\n"), "{crash}");
        assert!(!run_crash(&format!("{earlier}2026-12-09 09:00:00.000 Desktop started, nori 1.3.2 (UTC)\n")).contains("## Page open"), "an earlier run's page is not this one's");
    }

    /// Held while a test spawns a process or holds a file lock it checks. A child holds copies of
    /// every open file until it executes, and with them their locks, so under `cargo test`'s
    /// threads a spawn in one test can keep another test's closed file locked.
    static SPAWNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A launcher that has exited leaves stderr a pipe nobody reads.
    #[test]
    fn a_line_with_nobody_reading_stderr_panics_nothing() {
        const CHILD: &str = "NORI_ALOG_NO_READER";
        if std::env::var_os(CHILD).is_some() {
            super::info("a line");
            println!("logged with stderr closed");
            return;
        }
        // Close the reader before the child can write even its first line.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let spawning = SPAWNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "alog::tests::a_line_with_nobody_reading_stderr_panics_nothing", "--nocapture"])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::piped())
            .stderr(writer)
            .spawn()
            .unwrap();
        drop(spawning);
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("logged with stderr closed"), "{stdout}");
    }

    #[test]
    fn logs() {
        let dir = nori_testdir::TempDir::new("alog-journal");
        assert!(alog_persist(dir.to_string_lossy().into_owned(), 120));
        let long = "x".repeat(1000);
        for k in 0..2500 {
            keep(&format!("journal-test {k} {long}"));
        }
        keep("stream https://user:password@private.example/track?apiKey=secret failed\nproxy socks5h://user:password@private.example:1080");
        // Other tests of this process log too, so this test finds its own lines rather than the newest.
        let last = recent().into_iter().rev().find(|(_, l)| l.starts_with("stream ")).unwrap().1;
        assert_eq!(last, "stream [URL removed] failed\nproxy [URL removed]");
        let all = journal_text(JournalKind::Full);
        assert!(all.contains(&last));
        assert!(!all.contains("private.example"));
        let mine: Vec<usize> = all.lines().filter_map(|l| l.split("journal-test ").nth(1)?.split(' ').next()?.parse().ok()).collect();
        assert_eq!(mine.last(), Some(&2499), "the newest line is there");
        assert!(mine.windows(2).all(|w| w[1] == w[0] + 1), "in order, across the two files");
        assert!(mine.len() > 1000 && !mine.contains(&0), "a full file's worth and more, the oldest gone: {}", mine.len());
        assert!(std::fs::metadata(dir.join("nori.log")).unwrap().len() <= JOURNAL_BYTES);
        assert!(all.lines().filter(|l| l.contains("journal-test")).all(|l| l.as_bytes().get(4) == Some(&b'-') && l.as_bytes().get(10) == Some(&b' ')), "each with its time");

        let reported = alog_journal();
        assert!(reported.len() <= REPORTED_BYTES && reported.contains(&format!("{last}\n")), "our newest lines");
        assert_eq!(newest("older\nnewer\nlast\n".into(), 13), "newer\nlast\n");
        assert!(reported.lines().next().is_some_and(|l| l.as_bytes().get(4) == Some(&b'-')), "whole lines only");

        // A rotation that cannot rename does not let the file grow.
        let stuck = nori_testdir::TempDir::new("alog-stuck");
        std::fs::create_dir_all(stuck.join("nori.log.1").join("in the way")).unwrap();
        assert!(alog_persist(stuck.to_string_lossy().into_owned(), 0));
        for k in 0..2500 {
            keep(&format!("journal-test {k} {long}"));
        }
        assert!(std::fs::metadata(stuck.join("nori.log")).unwrap().len() <= JOURNAL_BYTES);
        JOURNALS.lock().unwrap()[JournalKind::Full as usize] = None;

        // A crash on a thread inside the journal's write returns, unjournaled.
        let (wrote, returned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            journaling(|| {
                let _held = JOURNALS.lock().unwrap();
                crash(CrashEvent::NativeException { code: 0xC000_0005, module: None, offset: 0 });
            });
            let _ = wrote.send(());
        });
        assert_eq!(returned.recv_timeout(nori_testdir::STUCK), Ok(()));

        // Recent keeps the last lines in order: the last ten minutes' or the last 500, whichever are more,
        // and no more than 5000.
        info("alog-test line");
        assert!(recent().iter().rev().take(50).any(|(_, l)| l == "alog-test line"));
        for (every_ms, kept_from) in [(1_000, 1_000 - 601), (3_600_000, 1_000 - KEPT), (0, 0)] {
            let mut kept = VecDeque::new();
            let n = if every_ms == 0 { KEPT_MOST + 100 } else { 1_000 };
            for k in 0..n {
                push_kept(&mut kept, (k as i64 * every_ms, k.to_string()));
            }
            let numbers: Vec<usize> = kept.iter().map(|(_, l)| l.parse().unwrap()).collect();
            let first = if every_ms == 0 { n - KEPT_MOST } else { kept_from };
            assert_eq!((numbers[0], numbers.last().copied()), (first, Some(n - 1)), "a line every {every_ms} ms");
            assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "in order");
        }

        // Local time formats calendar date.
        // 2026-09-28 11:22:05.123 UTC, in CEST.
        assert_eq!(local_time(1_790_594_525_123, 120), "2026-09-28 13:22:05.123");
        assert_eq!(local_time(0, 0), "1970-01-01 00:00:00.000");
        assert_eq!(local_time(951_782_400_000, 0), "2000-02-29 00:00:00.000");
        assert_eq!(local_time(0, -60), "1969-12-31 23:00:00.000");
    }

    /// Rotation closes the active log file before renaming it, so Windows does not refuse the rename.
    /// Unix only: Windows locks no handle opened only to append.
    #[cfg(unix)]
    #[test]
    fn rotation_closes_the_log_before_renaming_it() {
        let _no_spawns = SPAWNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = nori_testdir::TempDir::new("alog-close-before-rename");
        let active = dir.join("nori-crash.log");
        let previous = dir.join("nori-crash.log.1");
        let (file, _) = open_journal(&active).unwrap();
        file.try_lock().unwrap();
        let rotated = rotate(file, &active, &previous, |from, to| {
            {
                let probe = OpenOptions::new().write(true).open(from).unwrap();
                assert!(probe.try_lock().is_ok(), "the active log handle must be closed before rename");
            }
            std::fs::rename(from, to)
        });
        assert!(rotated.is_some());
        assert!(previous.exists());
    }

}
