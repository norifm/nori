//! Pipes to another program, each step run by an action `<what>:<arg>`; what it heard comes back as a
//! notice named `<what>`. The pipes it opens stay open until `pipe-close`.

use std::cell::RefCell;

use nori_plugin_sdk::notices::{show, Tone};
use nori_plugin_sdk::pipes::Pipe;

use crate::lan::said;

/// The names it may open; with `fewer-pipes`, Discord's first alone, as an older version that named less.
pub const PIPES: &[&str] = if cfg!(feature = "fewer-pipes") { &["discord-ipc-0"] } else { &["discord-ipc-*"] };

/// How long it waits on the test's program: it has written what is read before the read starts, so only a
/// test that is stuck runs this out.
const WAIT_MS: u32 = 120_000;

thread_local! {
    /// The pipes open, the last opened last.
    static OPEN: RefCell<Vec<Pipe>> = const { RefCell::new(Vec::new()) };
}

/// `f` on the pipe opened last.
fn last(f: impl FnOnce(&Pipe) -> String) -> String {
    OPEN.with(|o| o.borrow().last().map_or_else(|| "none open".to_string(), f))
}

pub fn action(id: &str) {
    let Some((what, arg)) = id.split_once(':') else { return };
    let heard = match what {
        "pipe-open" => said(Pipe::connect(arg, WAIT_MS), |p| {
            OPEN.with(|o| o.borrow_mut().push(p));
            "open".to_string()
        }),
        "pipe-say" => last(|p| said(p.write(arg.as_bytes()), |()| "said".to_string())),
        // Reads until `arg` bytes came, or the stream ended.
        "pipe-hear" => last(|p| {
            let want: usize = arg.parse().unwrap_or(0);
            let mut got = Vec::new();
            while got.len() < want {
                match p.read((want - got.len()) as u32, WAIT_MS) {
                    Ok(b) if b.is_empty() => break,
                    Ok(b) => got.extend(b),
                    Err(e) => return format!("{:?}", e.kind),
                }
            }
            String::from_utf8_lossy(&got).into_owned()
        }),
        // One read of up to 64 bytes, waiting `arg` ms.
        "pipe-wait" => last(|p| said(p.read(64, arg.parse().unwrap_or(0)), |b| format!("{} bytes", b.len()))),
        "pipe-read" => last(|p| said(p.read(arg.parse().unwrap_or(0), WAIT_MS), |b| format!("{} bytes", b.len()))),
        // Writes `arg` bytes at once.
        "pipe-write" => last(|p| said(p.write(&vec![0; arg.parse().unwrap_or(0)]), |()| "said".to_string())),
        // Writes 64 KiB at a time until a write fails.
        "pipe-flood" => last(|p| loop {
            if let Err(e) = p.write(&[0; 64 << 10]) {
                break format!("{:?}", e.kind);
            }
        }),
        "pipe-close" => {
            OPEN.with(|o| o.borrow_mut().clear());
            "closed".to_string()
        }
        _ => return,
    };
    show(Tone::Info, what, &[heard]);
}
