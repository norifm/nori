//! Terminal setup and teardown (raw mode, alternate screen), restored on exit, error and panic. While the
//! screen is ours, stderr is redirected so log lines cannot corrupt it.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::event::{DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange};
use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::crossterm::{cursor, execute};
use ratatui::layout::{Position, Rect};
use ratatui::{Frame, Terminal};

/// Frames are buffered so each reaches the terminal in one write; ratatui flushes after every draw.
pub type Term = Terminal<CrosstermBackend<BufWriter<io::Stdout>>>;

// Globals because the panic hook has no handle to the terminal state.
/// The original stderr, kept once stderr is redirected.
static STDERR: OnceLock<File> = OnceLock::new();
/// Whether `enter` ran and `leave` has not.
static ON: AtomicBool = AtomicBool::new(false);
/// Verbose logging (`--debug` or NORI_DEBUG=1), process-wide like a logger level.
static DEBUG: AtomicBool = AtomicBool::new(false);

pub fn set_debug(on: bool) {
    DEBUG.store(on, Ordering::Relaxed);
}

pub fn debugging() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

/// Logs a line to nori.log when debugging; the message is formatted only then.
macro_rules! debug {
    ($($t:tt)*) => {
        if $crate::term::debugging() {
            // Not `eprintln!`, which panics when the log's disk is full.
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "nori debug {:?}: {}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() % 100_000), format!($($t)*));
        }
    };
}
pub(crate) use debug;

/// Redirects stderr, with a private log file when debugging is on.
pub fn stderr_to(log: &Path) {
    let file = if debugging() {
        File::create(log)
    } else {
        File::options().write(true).open(if cfg!(windows) { "NUL" } else { "/dev/null" })
    };
    let Ok(file) = file else { return };
    if let Some(original) = redirect_stderr(file) {
        let _ = STDERR.set(original);
    }
}

/// Makes `file` the process's stderr (fd 2), handing back the one it replaces.
#[cfg(unix)]
fn redirect_stderr(file: File) -> Option<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    // SAFETY: plain descriptor calls on descriptors this process owns; the file stays open as fd 2.
    unsafe {
        let saved = libc::dup(2);
        if saved < 0 {
            return None;
        }
        let original = File::from_raw_fd(saved);
        (libc::dup2(file.as_raw_fd(), 2) >= 0).then_some(original)
    }
}

/// Makes `file` the process's standard error handle, which Rust's stderr looks up on each write, handing
/// back the one it replaces.
#[cfg(windows)]
fn redirect_stderr(file: File) -> Option<File> {
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};
    use windows_sys::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE};
    // SAFETY: the standard handles belong to this process; the log's handle stays open as stderr.
    unsafe {
        let saved = GetStdHandle(STD_ERROR_HANDLE);
        if saved.is_null() || saved as isize == -1 {
            return None;
        }
        let log = file.into_raw_handle();
        (SetStdHandle(STD_ERROR_HANDLE, log) != 0).then(|| File::from_raw_handle(saved))
    }
}

/// The terminal's settings as they were before the client started, put back after a crash left it raw,
/// on the alternate screen, with the mouse captured.
pub struct Before {
    #[cfg(unix)]
    termios: Option<libc::termios>,
    #[cfg(windows)]
    modes: [Option<u32>; 2],
}

#[cfg(windows)]
const STANDARD: [u32; 2] = [windows_sys::Win32::System::Console::STD_INPUT_HANDLE, windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE];

impl Before {
    pub fn now() -> Before {
        #[cfg(unix)]
        // SAFETY: reads the settings of descriptor 0 into a value it owns.
        let before = unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            Before { termios: (libc::tcgetattr(0, &mut t) == 0).then_some(t) }
        };
        #[cfg(windows)]
        // SAFETY: reads the modes of this process's standard handles.
        let before = Before {
            modes: STANDARD.map(|which| unsafe {
                use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle};
                let mut mode = 0;
                (GetConsoleMode(GetStdHandle(which), &mut mode) != 0).then_some(mode)
            }),
        };
        before
    }

    pub fn put_back(&self) {
        use std::io::IsTerminal;
        if io::stdout().is_terminal() {
            // The mouse modes, focus reports and bracketed paste off, the main screen and the cursor back.
            let mut out = io::stdout();
            let _ = out.write_all(b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1049l\x1b[?25h");
            let _ = out.flush();
        }
        #[cfg(unix)]
        if let Some(t) = &self.termios {
            // SAFETY: settings read from the same descriptor.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, t) };
        }
        #[cfg(windows)]
        for (which, mode) in STANDARD.into_iter().zip(self.modes) {
            if let Some(mode) = mode {
                // SAFETY: a mode read from the same standard handle.
                unsafe {
                    use windows_sys::Win32::System::Console::{GetStdHandle, SetConsoleMode};
                    SetConsoleMode(GetStdHandle(which), mode);
                }
            }
        }
    }
}

/// Writes to the original stderr.
pub(crate) fn to_terminal(text: &str) {
    let _ = match STDERR.get() {
        Some(mut original) => original.write_all(text.as_bytes()),
        None => io::stderr().write_all(text.as_bytes()),
    };
}

/// Enables raw mode, the alternate screen, bracketed paste, focus reports and optionally the mouse.
pub fn enter(mouse: bool) -> io::Result<Term> {
    enable_raw_mode()?;
    let mut out = io::stdout();
    // Focus reports let the runner redraw everything, pictures included, when the terminal comes back.
    execute!(out, EnterAlternateScreen, EnableBracketedPaste, EnableFocusChange, cursor::Hide)?;
    ON.store(true, Ordering::SeqCst);
    set_mouse(mouse);
    let mut t = Terminal::new(CrosstermBackend::new(BufWriter::with_capacity(64 << 10, io::stdout())))?;
    t.clear()?;
    Ok(t)
}

/// The clock written over the last frame each second. ratatui draws and compares the whole screen for any
/// change; this writes the clock's cells alone, and puts the frame's own back before the next one, which
/// ratatui compares with what it drew itself.
#[derive(Default)]
pub struct Clock {
    /// The clock's cells as the last frame drew them, and as the terminal shows them since.
    cells: Vec<(Position, Cell, Cell)>,
}

impl Clock {
    /// Remembers the cells of `at` in the frame just drawn.
    pub fn framed(&mut self, frame: &Buffer, at: Option<[Rect; 3]>) {
        self.cells.clear();
        let cells = at.into_iter().flatten().flat_map(|r| r.intersection(frame.area).positions());
        self.cells.extend(cells.map(|p| (p, frame[p].clone(), frame[p].clone())));
    }

    /// Writes what `draw` changes of the clock.
    pub fn tick<B: Backend>(&mut self, t: &mut Terminal<B>, draw: impl FnOnce(&mut Frame)) -> Result<(), B::Error> {
        for (p, own, _) in &self.cells {
            t.current_buffer_mut()[*p] = own.clone();
        }
        draw(&mut t.get_frame());
        let mut changed = Vec::new();
        for (p, _, shown) in &mut self.cells {
            // The buffer the next frame is drawn into starts out blank.
            let new = std::mem::take(&mut t.current_buffer_mut()[*p]);
            if new != *shown {
                *shown = new;
                changed.push((p.x, p.y, &*shown));
            }
        }
        t.backend_mut().draw(changed.into_iter())?;
        t.backend_mut().flush()
    }

    /// Puts the last frame's own cells back, to be written along with the next.
    pub fn undo<B: Backend>(&mut self, t: &mut Terminal<B>) -> Result<(), B::Error> {
        t.backend_mut().draw(self.cells.iter().filter(|(_, own, shown)| own != shown).map(|(p, own, _)| (p.x, p.y, own)))?;
        self.cells.clear();
        Ok(())
    }
}

/// Makes the next draw write every cell. Not `Terminal::clear`: it queries the cursor position, and the
/// input thread would eat the reply as a key. A blank frame, then an erase, so the next diff is complete.
pub fn repaint(t: &mut Term) -> io::Result<()> {
    t.draw(|_| {})?;
    t.backend_mut().clear_region(ratatui::backend::ClearType::All)?;
    Ok(())
}

/// Whether the program runs inside tmux.
pub fn in_tmux() -> bool {
    std::env::var_os("TMUX").is_some_and(|v| !v.is_empty())
}

/// A tmux command's answer, if tmux ran.
fn tmux(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("tmux").args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim_end_matches('\n').to_string())
}

/// Whether tmux itself renders sixel: only when its client terminal has the `sixel` feature. tmux claims
/// sixel support regardless, and on a terminal without it shows a "SIXEL IMAGE" placeholder box.
pub fn tmux_draws_sixel() -> bool {
    let features = tmux(&["display", "-p", "#{client_termfeatures}"]);
    let _ = writeln!(std::io::stderr(), "nori: tmux's terminal features: {}", features.as_deref().unwrap_or("(tmux did not say)"));
    features.is_some_and(|f| sixel_feature(&f))
}

/// Whether `sixel` is in tmux's comma-separated terminal features.
pub fn sixel_feature(features: &str) -> bool {
    features.split(',').any(|f| f.trim() == "sixel")
}

/// Runs `f` with TERM/TERM_PROGRAM hiding tmux, so ratatui-image queries tmux itself instead of passing
/// through. Must run before other threads read the environment. tmux takes the kitty query (an APC
/// sequence) as a pane title, so the title is restored afterwards.
pub fn not_tmux<R>(f: impl FnOnce() -> R) -> R {
    let pane = std::env::var("TMUX_PANE").unwrap_or_default();
    let title = tmux(&["display", "-p", "-t", &pane, "#{pane_title}"]);
    let (term, program) = (std::env::var_os("TERM"), std::env::var_os("TERM_PROGRAM"));
    std::env::set_var("TERM", "xterm-256color");
    std::env::remove_var("TERM_PROGRAM");
    let r = f();
    match term {
        Some(t) => std::env::set_var("TERM", t),
        None => std::env::remove_var("TERM"),
    }
    if let Some(p) = program {
        std::env::set_var("TERM_PROGRAM", p);
    }
    if let Some(t) = title {
        tmux(&["select-pane", "-t", &pane, "-T", &t]);
    }
    r
}

/// Turns on tmux `focus-events`. Passed-through pictures are not kept by tmux, so they must be resent when
/// the pane's window returns, and tmux only reports that with focus-events on.
pub fn tmux_focus_events() {
    if !in_tmux() {
        return;
    }
    if tmux(&["show", "-sv", "focus-events"]).is_some_and(|v| v.trim() != "on") {
        let set = tmux(&["set", "-s", "focus-events", "on"]).is_some();
        let _ = writeln!(std::io::stderr(), "nori: tmux focus-events switched on ({set}), so covers are sent again when the window comes back");
    }
}

/// Mouse capture on or off; off lets the terminal select text. On reports presses, drags and the wheel
/// (1000, 1002, SGR 1006), not every pointer move (1003), which no screen uses.
pub fn set_mouse(on: bool) {
    let mut out = io::stdout();
    let _ = if on { out.write_all(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h").and_then(|()| out.flush()) } else { execute!(out, DisableMouseCapture) };
}

/// Undoes [`enter`]. Idempotent; called from the panic hook too.
pub fn leave() {
    if !ON.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    let _ = execute!(out, DisableMouseCapture, DisableFocusChange, DisableBracketedPaste, LeaveAlternateScreen, cursor::Show);
    let _ = disable_raw_mode();
    let _ = out.flush();
}

/// Restores the terminal on a main-thread panic and prints the message to the original stderr.
pub fn hook_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Worker panics (e.g. a cover that fails to decode, caught by the loader) are only logged.
        if std::thread::current().name() == Some("main") {
            leave();
            to_terminal(&format!("nori: {info}\n"));
        }
        default(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal a crashed run left raw gets its settings from before that run back. In a process of
    /// its own, its input a pseudo-terminal.
    #[test]
    #[cfg(unix)]
    fn a_raw_terminal_is_put_back() {
        const CHILD: &str = "NORI_TEST_RAW_TERMINAL";
        let read = || {
            // SAFETY: reads descriptor 0's settings into a value it owns.
            unsafe {
                let mut t: libc::termios = std::mem::zeroed();
                assert_eq!(libc::tcgetattr(0, &mut t), 0, "input is a terminal");
                t
            }
        };
        if std::env::var_os(CHILD).is_some() {
            let before = Before::now();
            let original = read();
            let mut raw = original;
            // SAFETY: sets descriptor 0 raw, as the crashed run would have.
            unsafe {
                libc::cfmakeraw(&mut raw);
                assert_eq!(libc::tcsetattr(0, libc::TCSANOW, &raw), 0);
            }
            assert_eq!(read().c_lflag & libc::ICANON, 0, "raw");
            before.put_back();
            let back = read();
            assert!(back.c_lflag & libc::ICANON != 0 && back.c_lflag & libc::ECHO != 0, "line editing and echo back");
            let settings = |t: libc::termios| {
                let local = t.c_lflag;
                // BSD terminals can mark pending input for retyping when ICANON returns.
                // PENDIN is kernel state, not a setting saved by the application.
                #[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
                let local = local & !libc::PENDIN;
                (t.c_iflag, t.c_oflag, t.c_cflag, local, t.c_cc)
            };
            assert_eq!(settings(back), settings(original), "terminal modes and control characters restored");
            return;
        }
        let (mut leader, mut follower) = (0, 0);
        // SAFETY: a new pseudo-terminal pair, each descriptor owned once here.
        let (_leader, follower) = unsafe {
            assert_eq!(libc::openpty(&mut leader, &mut follower, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
            use std::os::fd::{FromRawFd, OwnedFd};
            (OwnedFd::from_raw_fd(leader), OwnedFd::from_raw_fd(follower))
        };
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "term::tests::a_raw_terminal_is_put_back", "--nocapture"])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::from(follower))
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&run.stdout);
        assert!(run.status.success() && output.contains("1 passed"), "{output}{}", String::from_utf8_lossy(&run.stderr));
    }

    #[test]
    fn detailed_log_requires_debugging() {
        const LOG: &str = "NORI_TEST_STDERR_LOG";
        const DEBUG: &str = "NORI_TEST_STDERR_DEBUG";
        const LINE: &str = "a private diagnostic";
        const NOTICE: &str = "a message for the terminal";
        if let Some(log) = std::env::var_os(LOG) {
            set_debug(std::env::var_os(DEBUG).is_some());
            stderr_to(Path::new(&log));
            io::stderr().write_all(LINE.as_bytes()).unwrap();
            to_terminal(NOTICE);
            return;
        }
        let data = nori_testdir::TempDir::new("term-stderr");
        let log = data.join("nori.log");
        for debug in [false, true] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "term::tests::detailed_log_requires_debugging", "--nocapture"]).env(LOG, &log);
            if debug {
                child.env(DEBUG, "1");
            } else {
                child.env_remove(DEBUG);
            }
            let run = child.output().unwrap();
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert!(run.status.success() && stderr.contains(NOTICE) && !stderr.contains(LINE), "debug {debug}: {stderr}");
            if debug {
                assert_eq!(std::fs::read_to_string(&log).unwrap(), LINE);
            } else {
                assert!(!log.exists());
            }
        }
    }
}
