//! nori's Slint desktop client over the core and nori-engine. Shares its data directory with the
//! terminal client; this crate only draws and forwards input.
// A window of its own on Windows, with no console behind it.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod compositor;
#[cfg(all(feature = "test-control", unix))]
mod control;
mod eq;
mod form;
mod i18n_gen;
mod icon;
mod jam;
mod look;
mod lyrics;
mod menu;
mod motion;
mod session;
mod settings;
mod setup;
mod support;
mod sung;
mod words;

use nori_core::settings::SavedServer;
use nori_host::desktop::instance::Claim;

use nori_desktop_ui::*;

/// The app's id on Linux: its .desktop file's name (packaging/linux/com.norifm.nori.desktop), its
/// window's class and Wayland app id, and its media controls' `DesktopEntry` and MPRIS bus name.
const APP_ID: &str = "com.norifm.nori";

fn main() -> Result<(), String> {
    // The sign-in window, started by the app as a process of its own (app.rs `sign_in_window`).
    nori_sign_in_window::serve_if_asked();
    // Return large freed cover/analysis buffers to Linux.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
    let usage = || {
        let control = if cfg!(all(feature = "test-control", unix)) { " [--control-socket PATH]" } else { "" };
        format!("usage: nori-desktop [--data DIR] [--url URL --user USER --password PASSWORD]{control}")
    };
    let mut data = nori_host::data_dir();
    #[cfg(all(feature = "test-control", unix))]
    let mut control_socket = None;
    let (mut url, mut user, mut password) = (None, None, String::new());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut v = || args.next().ok_or_else(usage);
        match a.as_str() {
            #[cfg(all(feature = "test-control", unix))]
            "--control-socket" => control_socket = Some(std::path::PathBuf::from(v()?)),
            "--data" => data = v()?.into(),
            "--url" => url = Some(v()?),
            "--user" => user = Some(v()?),
            "--password" => password = v()?,
            _ => return Err(usage()),
        }
    }
    std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
    // One app per data directory: a later launch shows the running app's window and ends. `held` keeps
    // the directory until main returns.
    let held = match nori_host::desktop::instance::claim(&data) {
        Ok(Claim::Held(held)) => Ok(held),
        Ok(Claim::Shown) => return Ok(()),
        Ok(Claim::Unanswered) => return Err(format!("nori is running on {} and did not answer", data.display())),
        // Quit and started again at once: this launch opens beside the old app's last moments.
        Ok(Claim::Ending) => Err(std::io::Error::other("the app that holds it is ending")),
        Err(e) => Err(e),
    };
    nori_host::keep_log(&data);
    if let Err(e) = &held {
        nori_core::alog::info(&format!("desktop: started without the one-app lock: {e}"));
    }
    let root = std::sync::Arc::new(nori_host::desktop::Root::new(&data));
    let mut prefs = root.open_settings().map_err(|e| format!("the settings: {e}"))?;
    i18n_gen::set_language(prefs.language.resolve(&nori_core::settings::system_locale_from_env()));
    // A server given on the command line is added if new, and made active.
    if let (Some(url), Some(user)) = (url, user) {
        let found = prefs.servers.iter().find(|s| s.url == url && s.user == user).map(|s| s.id.clone());
        let id = found.unwrap_or_else(|| {
            let s = SavedServer { id: nori_core::settings::new_server_id(), url: url.clone(), user: user.clone(), password: password.clone(), ..Default::default() };
            prefs.servers.push(s.clone());
            s.id
        });
        prefs.servers.iter_mut().filter(|s| s.id == id && !password.is_empty()).for_each(|s| s.password = password.clone());
        root.app.settings.put(prefs);
        nori_host::profile_picked(&root.app.settings, &id);
    }
    let compositor = compositor::install()?;
    if let Ok(held) = &held {
        held.serve(compositor.shower());
    }
    let ui = AppWindow::new().map_err(|e| e.to_string())?;
    // Held for the whole run: the exit hook only has a weak handle.
    let _app = app::start(&ui, root, compositor);
    #[cfg(all(feature = "test-control", unix))]
    let _control = control_socket.map(|path| control::start(path, ui.as_weak())).transpose()?;
    ui.run().map_err(|e| e.to_string())
}
