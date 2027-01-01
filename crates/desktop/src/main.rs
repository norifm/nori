//! nori's Slint desktop client over the core and nori-engine; this crate only draws and forwards input.
// A window of its own on Windows, with no console behind it.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod compositor;
#[cfg(all(feature = "test-control", unix))]
mod control;
mod eq;
mod form;
mod icon;
mod import;
mod jam;
mod keyed;
mod keys;
mod launch;
#[cfg(unix)]
mod local_api;
#[cfg(test)]
mod long_lists;
mod look;
mod lyrics;
#[cfg(target_os = "macos")]
mod macos_links;
#[cfg(target_os = "macos")]
mod macos_widgets;
mod menu;
mod mix_view;
mod motion;
mod pairing;
mod picker;
mod session;
mod settings;
mod setup;
mod song_rows;
mod support;
mod sung;
mod update;
mod words;

use nori_core::alog::{self, CrashEvent};
use nori_host::desktop::folder::Client;
use nori_host::desktop::instance::Claim;
use nori_host::desktop::watch;

use nori_desktop_ui::*;

/// The app's id on Linux: its .desktop file's name (packaging/linux/fm.nori.nori.desktop), its
/// window's class and Wayland app id, and its media controls' `DesktopEntry` and MPRIS bus name.
const APP_ID: &str = "fm.nori.nori";

fn main() -> Result<(), String> {
    nori_core::set_app_version(env!("CARGO_PKG_VERSION").into());
    // The writer of the app's dump, started by the app as a process of its own (`watch::dump_now`).
    nori_host::desktop::watch::dump_if_asked();
    // The sign-in window, started by the app as a process of its own (app.rs `sign_in_window`); on Linux
    // that is nori-gtk's.
    #[cfg(not(target_os = "linux"))]
    nori_sign_in_window::serve_if_asked(nori_sign_in_page::run);
    // Started again after a crash: by a watcher of the same binary, on macOS in its own process. A test
    // build is ended by its process id, so it runs unwatched.
    #[cfg(all(not(feature = "test-control"), not(target_os = "macos")))]
    if let Some(code) = nori_host::desktop::watch::watched(&mut || {}) {
        #[cfg(target_os = "linux")]
        update::restart_image(code);
        std::process::exit(code);
    }
    #[cfg(all(not(feature = "test-control"), target_os = "macos"))]
    nori_host::desktop::watch::restart_on_crash();
    finish(run).inspect_err(|e| unopened(e))
}

/// Says why nori does not open, where it was started with no terminal to read it in: opened from a menu it
/// would just not appear.
fn unopened(why: &str) {
    use std::io::IsTerminal;
    if cfg!(feature = "test-control") || std::io::stderr().is_terminal() {
        return;
    }
    picker::error(why);
}

/// Runs `body`; on macOS a panic starts the process again in place, elsewhere it unwinds so the
/// watcher sees the panic exit code (101).
fn finish(body: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    #[cfg(all(not(feature = "test-control"), target_os = "macos"))]
    let body = || {
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        if ran.is_err() {
            nori_host::desktop::watch::restart_now();
        }
        ran.unwrap_or_else(|_| Err("nori stopped at a panic".into()))
    };
    body()
}

fn run() -> Result<(), String> {
    // Return large freed cover/analysis buffers to Linux.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
    let usage = || {
        let control = if cfg!(all(feature = "test-control", unix)) { " [--control-socket PATH]" } else { "" };
        format!("usage: nori-desktop [--data DIR] [--url URL --user USER --password PASSWORD] [--silent-output]{control} [LINK]")
    };
    let mut data = None;
    // Plays into nothing at real time and opens no sound card: a test on the computer it runs on.
    let mut output = None;
    #[cfg(all(feature = "test-control", unix))]
    let mut control_socket = None;
    let (mut url, mut user, mut password) = (None, None, String::new());
    // A pairing code or jam invitation clicked outside nori: the system starts nori with it (the `nori`
    // scheme its package registers).
    let mut link = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut v = || args.next().ok_or_else(usage);
        match a.as_str() {
            #[cfg(all(feature = "test-control", unix))]
            "--control-socket" => control_socket = Some(std::path::PathBuf::from(v()?)),
            "--data" => data = Some(std::path::PathBuf::from(v()?)),
            "--url" => url = Some(v()?),
            "--user" => user = Some(v()?),
            "--password" => password = v()?,
            "--silent-output" => output = Some(nori_host::desktop::Output::Silent),
            given if app::takes_link(given) => link = Some(a),
            // A link of a kind a newer nori takes: the app opens without it.
            given if given.starts_with("nori:") => {}
            // Asked for, so no error: one opens a dialog where there is no terminal (`unopened`), and a script waits on it.
            "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            _ => return Err(usage()),
        }
    }
    let data = match data {
        Some(data) => {
            std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
            data
        }
        None => nori_host::desktop::folder::desktop().map_err(|e| e.to_string())?,
    };
    // A UI thread that stops answering, from here on, is journaled with what it was doing (and on Windows
    // its threads dumped): a report then says where it hung. A test build runs unwatched.
    #[cfg(not(feature = "test-control"))]
    nori_host::desktop::watch::watch_stalls(&data.join("logs"));
    // One app per data directory, holding its lock: a later launch shows the running app's window and
    // ends. `held` keeps the directory until main returns; where files cannot be locked, nothing does.
    // A server given on the command line is added if new, and made active, here or in the running app.
    let given = url.zip(user).map(|(url, user)| nori_host::GivenServer { url, user, password });
    // A running app's window comes forward with this launch's token; this one's own takes it at its making.
    let handed = nori_host::desktop::instance::Given { server: given.clone(), link: link.clone(), activation: std::env::var("XDG_ACTIVATION_TOKEN").ok() };
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut claimed = nori_host::desktop::instance::claim(&data, Client::Desktop, &handed);
    // A nori that holds the folder but is hung: on Windows the user may end it, and this launch goes on.
    #[cfg(windows)]
    if matches!(claimed, Ok(Claim::Unanswered | Claim::Stuck)) && nori_host::desktop::instance::end_stuck_if_asked() {
        claimed = nori_host::desktop::instance::claim(&data, Client::Desktop, &handed);
    }
    let (held, unlocked) = match claimed {
        Ok(Claim::Held(held)) => (Some(held), None),
        Ok(Claim::Unlocked(e)) => (None, Some(e)),
        Ok(Claim::Shown) => return Ok(()),
        Ok(Claim::Unanswered) => return Err(format!("nori is running on {} and did not answer", data.display())),
        Ok(Claim::Stuck) => return Err(format!("nori is running on {} and does not let go of it", data.display())),
        Ok(Claim::Running(_)) => return Err(format!("nori is running in a terminal on {}", data.display())),
        Err(e) => return Err(format!("{}: {e}", data.display())),
    };
    let crashed = nori_host::keep_log(&data);
    alog::crash(CrashEvent::DesktopStarted);
    // After a run that crashed in the GPU's OpenGL driver, Mesa draws on the CPU. Set before the driver
    // loads; SAFETY: the only other thread, the launch listener, waits in accept and reads no environment.
    #[cfg(target_os = "linux")]
    if nori_core::recovery::skips(nori_core::recovery::Step::OpenGl) {
        unsafe { std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1") };
    }
    // A drawing step that hangs ends the app, which its watcher starts again to draw another way. A test
    // build runs unwatched.
    #[cfg(not(feature = "test-control"))]
    nori_host::desktop::watch::end_hangs(&data.join("logs"));
    if let Some(e) = unlocked {
        nori_core::alog::info(&format!("desktop: {} locks no files, so a second app may open on it: {e}", data.display()));
    }
    watch::phase(watch::Phase::Settings);
    let root = std::sync::Arc::new(nori_host::desktop::Root::new(&data));
    let prefs = root.open_settings().inspect_err(|_| alog::crash(CrashEvent::SettingsOpenFailed)).map_err(|e| format!("the settings: {e}"))?;
    nori_words::set_language(prefs.language.resolve(&nori_core::settings::system_locale_from_env()));
    if let Some(given) = &given {
        nori_host::server_given(&root.app.settings, given);
    }
    watch::phase(watch::Phase::Gpu);
    let compositor = compositor::install(&data).inspect_err(|_| alog::crash(CrashEvent::RendererStartFailed))?;
    let shower = compositor.shower();
    let pinger = compositor.pinger();
    watch::phase(watch::Phase::Window);
    let ui = AppWindow::new().inspect_err(|_| alog::crash(CrashEvent::WindowStartFailed)).map_err(|e| e.to_string())?;
    watch::phase(watch::Phase::App);
    #[cfg(target_os = "macos")]
    macos_widgets::register_host();
    // Held for the whole run: the exit hook only has a weak handle.
    let _app = app::start(&ui, root, compositor, crashed, output);
    if let Some(held) = &held {
        app::serve_launches(&_app, held, shower);
    }
    if let Some(link) = link {
        app::link_taker(&_app)(link);
    }
    #[cfg(target_os = "macos")]
    macos_links::take(app::link_taker(&_app));
    #[cfg(all(feature = "test-control", unix))]
    let _control = control_socket.map(|path| control::start(path, ui.as_weak(), _app.borrow().sync.clone())).transpose()?;
    watch::running(pinger);
    ui.run().inspect_err(|_| alog::crash(CrashEvent::EventLoopFailed)).map_err(|e| format!("the event loop: {e}"))
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    /// A panic out of `run` unwinds out of `main` so the watcher sees exit code 101, not 1.
    #[test]
    fn a_startup_panic_unwinds_for_the_watcher() {
        assert!(std::panic::catch_unwind(|| super::finish(|| panic!("boom"))).is_err());
    }
}
