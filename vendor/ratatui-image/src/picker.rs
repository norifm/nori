//! Helper module to build a protocol from what the terminal supports.

#[cfg(not(windows))]
use std::os::fd::BorrowedFd;
use std::{
    env,
    hash::{BuildHasher, Hasher, RandomState},
    io,
    time::{Duration, Instant},
};

use crate::{
    FontSize, Result,
    errors::Errors,
    pixels::Pixels,
    protocol::{
        StatefulProtocol, StatefulProtocolType, halfblocks::Halfblocks, iterm2::Iterm2,
        kitty::StatefulKitty, sixel::Sixel,
    },
};
use cap_parser::{Parser, Response};

mod cap_parser;

#[derive(Clone, Debug)]
pub struct Picker {
    font_size: FontSize,
    protocol_type: ProtocolType,
    is_tmux: bool,
}

#[derive(PartialEq, Eq, Clone, Debug, Copy)]
pub enum ProtocolType {
    Halfblocks,
    Sixel,
    Kitty,
    Iterm2,
}

/// Helper for building widgets
impl Picker {
    /// Query terminal stdio for graphics capabilities and font-size with some escape sequences, waiting
    /// up to `timeout_ms` for the reply.
    ///
    /// Must be called before reading events from stdin: whoever reads them takes the reply.
    pub fn from_query_stdio(timeout_ms: u32) -> Result<Self> {
        // Detect tmux, and only if positive then take some risky guess for iTerm2 support.
        let (is_tmux, tmux_proto) = detect_tmux_and_outer_protocol_from_env();

        let is_wezterm = env::var("WEZTERM_EXECUTABLE").is_ok_and(|s| !s.is_empty());
        let is_konsole = env::var("KONSOLE_VERSION").is_ok_and(|s| !s.is_empty());
        // WezTerm could use Sixel, but iTerm2 (detected later is better).
        // Konsole's Sixel implementation is buggy: https://github.com/ratatui/ratatui-image?tab=readme-ov-file#compatibility-matrix
        // Neither implement the placeholder part of kitty correctly.
        let ask_graphics = !(is_wezterm || is_konsole);

        // Write and read to stdin to query protocol capabilities and font-size.
        match query_with_timeout(is_tmux, ask_graphics, timeout_ms) {
            Ok((capability_proto, Some(font_size))) => {
                // IO-based detection is authoritative; env-based hints are fallbacks
                // (env vars like KITTY_WINDOW_ID can be stale in tmux sessions).
                let protocol_type = capability_proto
                    .or(tmux_proto)
                    .or_else(iterm2_from_env)
                    .unwrap_or(ProtocolType::Halfblocks);

                Ok(Self { font_size, protocol_type, is_tmux })
            }
            // No font-size, cannot operate with any graphics protocol. This happens for example on
            // Windows ConPTY, which does not reliably deliver the responses to the child process.
            Ok((_, None)) | Err(Errors::NoStdinResponse) => {
                let picker = Picker::with_halfblocks(is_tmux);
                // We can only allow ioctl tcgetwinsize for font-size for halfblocks, where it
                // doesn't matter if it's not precise.
                #[cfg(not(windows))]
                if let Some(font_size) = font_size_fallback() {
                    return Ok(Picker { font_size, ..picker });
                }
                Ok(picker)
            }
            Err(err) => Err(err),
        }
    }

    /// Create a picker that is guaranteed to only work with Halfblocks.
    pub fn halfblocks() -> Self {
        // Detect tmux, ignore iTerm2 as we don't have font-size.
        let (is_tmux, _tmux_proto) = detect_tmux_and_outer_protocol_from_env();
        Picker::with_halfblocks(is_tmux)
    }

    fn with_halfblocks(is_tmux: bool) -> Self {
        // The size is completely arbitrary. For halfblocks, it doesn't have to be precise
        // since we're not rendering pixels. It should be roughly 1:2 ratio, and some
        // reasonable size.
        Self { font_size: FontSize::new(10, 20), protocol_type: ProtocolType::Halfblocks, is_tmux }
    }

    /// Returns the current protocol type.
    pub fn protocol_type(&self) -> ProtocolType {
        self.protocol_type
    }

    /// Force a protocol type.
    pub fn set_protocol_type(&mut self, protocol_type: ProtocolType) {
        self.protocol_type = protocol_type;
    }

    /// Returns the [FontSize] detected by [Picker::from_query_stdio].
    pub fn font_size(&self) -> FontSize {
        self.font_size
    }

    /// Returns a new *stateful* protocol for the [`crate::StatefulImage`] widget.
    pub fn new_resize_protocol(&self, image: Pixels) -> StatefulProtocol {
        let is_tmux = self.is_tmux;
        let protocol_type = match self.protocol_type {
            ProtocolType::Halfblocks => StatefulProtocolType::Halfblocks(Halfblocks::default()),
            ProtocolType::Sixel => StatefulProtocolType::Sixel(Sixel { is_tmux, ..Sixel::default() }),
            ProtocolType::Kitty => {
                // A random image id: every `RandomState` is keyed differently, at random per process.
                let id = RandomState::new().build_hasher().finish() as u32;
                StatefulProtocolType::Kitty(StatefulKitty::new(id, is_tmux))
            }
            ProtocolType::Iterm2 => StatefulProtocolType::ITerm2(Iterm2 { is_tmux, ..Iterm2::default() }),
        };
        StatefulProtocol::new(image, self.font_size, protocol_type)
    }
}

fn detect_tmux_and_outer_protocol_from_env() -> (bool, Option<ProtocolType>) {
    // Check if we're inside tmux.
    if !env::var("TERM").is_ok_and(|term| term.starts_with("tmux"))
        && !env::var("TERM_PROGRAM").is_ok_and(|term_program| term_program == "tmux")
    {
        return (false, None);
    }

    let _ = std::process::Command::new("tmux")
        .args(["set", "-p", "allow-passthrough", "on"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .and_then(|mut child| child.wait()); // wait(), for check_device_attrs.

    // Crude guess based on the *existence* of some magic program specific env vars.
    // Note: kitty is detected via io query (which works through tmux passthrough),
    // not env vars, since KITTY_WINDOW_ID is often stale in tmux sessions.
    const OUTER_TERM_HINTS: [(&str, ProtocolType); 2] = [
        ("ITERM_SESSION_ID", ProtocolType::Iterm2),
        ("WEZTERM_EXECUTABLE", ProtocolType::Iterm2),
    ];
    for (hint, proto) in OUTER_TERM_HINTS {
        if env::var(hint).is_ok_and(|s| !s.is_empty()) {
            return (true, Some(proto));
        }
    }
    (true, None)
}

fn iterm2_from_env() -> Option<ProtocolType> {
    if env::var("TERM_PROGRAM").is_ok_and(|term_program| {
        term_program.contains("iTerm")
            || term_program.contains("WezTerm")
            || term_program.contains("mintty")
            || term_program.contains("vscode")
            || term_program.contains("Tabby")
            || term_program.contains("Hyper")
            || term_program.contains("rio")
            || term_program.contains("Bobcat")
            || term_program.contains("WarpTerminal")
    }) {
        return Some(ProtocolType::Iterm2);
    }
    if env::var("LC_TERMINAL").is_ok_and(|lc_term| lc_term.contains("iTerm")) {
        return Some(ProtocolType::Iterm2);
    }
    None
}

#[cfg(not(windows))]
fn enable_raw_mode(stdin: BorrowedFd) -> Result<impl FnOnce() -> Result<()>> {
    use rustix::termios::{self, LocalModes, OptionalActions};

    let mut termios = termios::tcgetattr(stdin)?;
    let termios_original = termios.clone();

    // Disable canonical mode to read without waiting for Enter, disable echoing.
    termios.local_modes &= !LocalModes::ICANON;
    termios.local_modes &= !LocalModes::ECHO;
    termios::tcsetattr(stdin, OptionalActions::Drain, &termios)?;

    Ok(move || {
        Ok(termios::tcsetattr(
            stdin,
            OptionalActions::Now,
            &termios_original,
        )?)
    })
}

/// The console's input, as `CreateFileW("CONIN$")` opens it.
#[cfg(windows)]
fn console_input() -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).write(true).open("CONIN$")
}

#[cfg(windows)]
fn enable_raw_mode(stdin: &std::fs::File) -> Result<impl FnOnce() -> Result<()>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode, SetConsoleMode,
    };

    let handle = stdin.as_raw_handle();
    let set_mode = move |mode| {
        // SAFETY: `stdin` outlives the query, and with it the closure.
        match unsafe { SetConsoleMode(handle, mode) } {
            0 => Err(Errors::Io(io::Error::last_os_error())),
            _ => Ok(()),
        }
    };
    let mut original = 0;
    // SAFETY: an open handle and a place for the mode.
    if unsafe { GetConsoleMode(handle, &mut original) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    set_mode(original & !ENABLE_ECHO_INPUT & !ENABLE_LINE_INPUT & !ENABLE_PROCESSED_INPUT)?;
    Ok(move || set_mode(original))
}

#[cfg(not(windows))]
fn font_size_fallback() -> Option<FontSize> {
    let size = rustix::termios::tcgetwinsize(io::stdout()).ok()?;
    let font_size = FontSize::new(size.ws_xpixel.checked_div(size.ws_col)?, size.ws_ypixel.checked_div(size.ws_row)?);
    (font_size.width > 0 && font_size.height > 0).then_some(font_size)
}

/// The best protocol the terminal reported, and its font size.
fn interpret_parser_responses(responses: &[Response]) -> (Option<ProtocolType>, Option<FontSize>) {
    let mut proto = None;
    let mut font_size = None;
    for response in responses {
        match response {
            Response::Kitty => proto = Some(ProtocolType::Kitty),
            // Only if kitty is not supported.
            Response::Sixel => proto = proto.or(Some(ProtocolType::Sixel)),
            Response::CellSize(size) => font_size = Some(*size),
            Response::Status => {}
        }
    }
    (proto, font_size)
}

fn query_with_timeout(
    is_tmux: bool,
    ask_graphics: bool,
    timeout_ms: u32,
) -> Result<(Option<ProtocolType>, Option<FontSize>)> {
    let query = Parser::query(is_tmux, ask_graphics);

    #[cfg(not(windows))]
    let (stdin, disable_raw_mode) = {
        let stdin = rustix::stdio::stdin();
        (stdin, enable_raw_mode(stdin)?)
    };
    #[cfg(windows)]
    let console = console_input()?;
    #[cfg(windows)]
    let (stdin, disable_raw_mode) = (&console, enable_raw_mode(&console)?);

    let responses = write_query(&query).and_then(|()| poll_and_parse(stdin, timeout_ms));
    disable_raw_mode()?;
    Ok(interpret_parser_responses(&responses?))
}

fn write_query(query: &str) -> Result<()> {
    use std::io::Write as _;
    let mut stdout = io::stdout();
    stdout.write_all(query.as_bytes())?;
    Ok(stdout.flush()?)
}

// The important thing is that stdin reading must work with any size.
const STDIN_READ_SIZE: usize = 64;

fn poll_and_parse(
    #[cfg(not(windows))] stdin: BorrowedFd,
    #[cfg(windows)] stdin: &std::fs::File,
    timeout_ms: u32,
) -> Result<Vec<Response>> {
    let mut parser = Parser::new();
    let mut responses = vec![];
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.into());
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Errors::NoStdinResponse);
        }
        let mut charbuf: [u8; STDIN_READ_SIZE] = [0; STDIN_READ_SIZE];
        let read_count = poll_stdin(stdin, remaining, &mut charbuf)?;
        for ch in charbuf.iter().take(read_count) {
            let mut more_caps = parser.push(char::from(*ch));
            match more_caps[..] {
                [Response::Status] => return Ok(responses),
                _ => responses.append(&mut more_caps),
            }
        }
    }
}

#[cfg(not(windows))]
fn poll_stdin(
    stdin_fd: BorrowedFd,
    timeout: Duration,
    charbuf: &mut [u8; STDIN_READ_SIZE],
) -> Result<usize> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let timeout = Timespec { tv_sec: timeout.as_secs() as _, tv_nsec: timeout.subsec_nanos() as _ };
    let mut pollfds = [PollFd::new(&stdin_fd, PollFlags::IN)];
    let ready = poll(&mut pollfds, Some(&timeout)).map_err(|_| Errors::NoStdinResponse)?;
    if ready == 0 {
        return Err(Errors::NoStdinResponse);
    }

    let revents = pollfds[0].revents();

    // https://man7.org/linux/man-pages/man2/poll.2.html
    // POLLIN - There is data to read.
    // POLLHUP - Hung up but there may still be data to read.
    // The remaining events mean that something's wrong.
    let readable = revents == PollFlags::IN || revents == (PollFlags::IN | PollFlags::HUP);

    if !readable {
        return Err(Errors::NoStdinResponse);
    }

    // Important to use rustix::io::read and not std::io::read, which can do its userspace
    // buffering, where poll() would return 0 on next read.
    Ok(rustix::io::read(stdin_fd, charbuf)?)
}

#[cfg(windows)]
fn poll_stdin(
    stdin: &std::fs::File,
    timeout: Duration,
    charbuf: &mut [u8; STDIN_READ_SIZE],
) -> Result<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::Console::{INPUT_RECORD, KEY_EVENT, ReadConsoleInputA};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let handle = stdin.as_raw_handle();
    let deadline = Instant::now() + timeout;

    loop {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        // SAFETY: `stdin` keeps the handle open.
        if remaining == 0 || unsafe { WaitForSingleObject(handle, remaining) } == WAIT_TIMEOUT {
            return Err(Errors::NoStdinResponse);
        }
        let mut record = INPUT_RECORD::default();
        let mut count = 0u32;
        // SAFETY: room for the one record asked for.
        if unsafe { ReadConsoleInputA(handle, &mut record, 1, &mut count) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if count == 1 && u32::from(record.EventType) == KEY_EVENT {
            // SAFETY: the event type says which member of the union is set.
            let key = unsafe { record.Event.KeyEvent };
            if key.bKeyDown != 0 {
                // SAFETY: the `A` function fills in the ANSI character.
                charbuf[0] = unsafe { key.uChar.AsciiChar } as u8;
                return Ok(1);
            }
        }
        // Non-key event or key-up: discard and loop with remaining timeout.
    }
}
