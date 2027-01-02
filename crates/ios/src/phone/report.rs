//! What a problem or crash report holds, and the app's own updates: AltStore installs them, nori only finds them.

use nori_core::transport::block_on;
use nori_core::update::{AppUpdate, UpdateCheck, IPHONE};
use serde_json::{json, Value};
use std::fmt::Write;
use std::path::Path;

use super::{open, plugged, Answer, Failed};

/// The last tap's or the last check's newer release, whose notes are kept as AltStore is asked for it.
static FOUND: std::sync::Mutex<Option<AppUpdate>> = std::sync::Mutex::new(None);

/// Writes the whole report under `header`, the app's own facts of its build and phone, to a file in `dir`; its path.
pub(super) fn whole(dir: &Path, header: &str) -> Answer {
    let mut out = format!("{}\n\n## Playing\n", header.trim_end());
    let read = open(|s| {
        let n = s.now();
        let _ = match &n.song {
            None => writeln!(out, "nothing"),
            Some(song) => writeln!(
                out, "{} {} \"{}\" - {}, {} {} kbps {} Hz {} bit, at {} s of {} s{}", if n.playing { "playing" } else { "paused" }, song.id, song.title, song.artist,
                song.suffix, song.bit_rate, song.sampling_rate, song.bit_depth, n.position_now() / 1000, song.duration, if n.buffering { ", buffering" } else { "" },
            ),
        };
        let _ = writeln!(out, "queue {} songs, at {}, shuffle {}, repeat {}", n.len, n.index.map_or(0, |i| i + 1), n.shuffle, n.repeat);
        let changed = s.core.session.settings.settings_changed();
        let _ = write!(out, "\n## Source\n{}\n## Settings changed\n{}", s.core.source_report(), if changed.is_empty() { "none\n" } else { &changed });
    });
    if read.is_err() {
        out.push_str("no profile open\n");
    }
    let plugins = plugged().map(|p| p.host.report()).unwrap_or_default();
    let log = nori_core::alog::alog_journal();
    let _ = write!(out, "\n## Plugins\n{}\n## Log\n{}", if plugins.is_empty() { "none\n" } else { &plugins }, if log.is_empty() { "(empty)\n" } else { &log });
    let file = dir.join("nori-report.txt");
    std::fs::write(&file, out).map_err(|e| Failed::Refused("File".into(), Some(e.to_string())))?;
    Ok(json!(file.to_string_lossy()))
}

/// Whether the crash at `at` (ms since 1970) is still to be offered for a report, once.
pub(super) fn first(dir: &Path, at: i64) -> Value {
    json!(nori_core::report::crash_first_offer(dir.join("crash-offered").to_string_lossy().into_owned(), at))
}

/// The address of a new issue about `crash`, its form filled in, and the whole of it for the clipboard: the link
/// carries only what fits.
pub(super) fn crash(version: String, platform: String, crash: String) -> Value {
    let source = open(|s| s.core.source_report()).unwrap_or_default();
    let whole = format!("nori {version}\n{platform}\n\n## Source\n{}\n\n## Crash\n{crash}", source.trim());
    json!({ "link": nori_core::report::crash_issue_link(version, platform, source, crash), "whole": whole })
}

/// Looks for a newer nori, when a day has passed or `asked`: `{state: NotDue|UpToDate|NoFile|Available, version, notes,
/// page, file, bytes, skipped}`.
pub(super) fn check(asked: bool) -> Answer {
    let client = open(|s| s.client.clone())?;
    let found = block_on(client.update_check(asked, nori_core::app_version().into(), vec![IPHONE.into()])).map_err(Failed::Net)?;
    Ok(match found {
        UpdateCheck::NotDue => json!({ "state": "NotDue" }),
        UpdateCheck::UpToDate { latest } => json!({ "state": "UpToDate", "version": latest }),
        UpdateCheck::NoApk { version, page } => json!({ "state": "NoFile", "version": version, "page": page }),
        UpdateCheck::Available { update, skipped } => {
            let v = json!({ "state": "Available", "version": update.version, "notes": update.notes, "page": update.page, "file": update.apk_url, "bytes": update.apk_bytes, "skipped": skipped });
            *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
            v
        }
    })
}

/// `version` was put off: it is not offered by itself again.
pub(super) fn later(version: String) -> Answer {
    open(|s| s.client.update_skip(version))?;
    Ok(Value::Null)
}

/// AltStore is asked for the update found last: its notes are kept to be shown once it runs.
pub(super) fn installing() -> Answer {
    if let Some(update) = FOUND.lock().unwrap_or_else(|e| e.into_inner()).take() {
        open(|s| s.client.update_installing(update))?;
    }
    Ok(Value::Null)
}

/// The notes of the update that brought this version, once.
pub(super) fn changelog() -> Answer {
    let version = nori_core::app_version();
    Ok(json!({ "version": version, "notes": open(|s| s.client.update_changelog(version.into()))? }))
}
