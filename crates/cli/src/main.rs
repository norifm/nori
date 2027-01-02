//! nori's terminal client: a full-screen player (ratatui over crossterm), or with `--script` (or
//! `--search`, `--play`, `--wav`, `--devices`) a non-interactive player for scripts and renders.

mod app;
mod art;
mod backend;
mod chrome;
mod keys;
mod lyrics;
mod menu;
mod pairing;
mod runner;
mod script;
mod settings_view;
mod support;
mod sync_control;
mod term;
mod text;
mod ui;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use nori_host::desktop::folder;
use nori_host::desktop::Output;

/// Command-line options of the full-screen client.
pub struct Options {
    /// The terminal's data folder: its database, covers, downloads and stream cache.
    pub data: PathBuf,
    /// The output device by name, as `--devices` lists them, or the silent output; None uses the stored
    /// setting.
    pub output: Option<Output>,
    /// Covers on or off; None uses the stored setting.
    pub images: Option<bool>,
    /// Mouse capture on or off; None uses the stored setting.
    pub mouse: Option<bool>,
    /// (url, user, password) of a server to add and use.
    pub login: Option<(String, String, String)>,
    /// The server kind, or a provider whose saved profile to use.
    pub provider: Option<nori_core::settings::ServerKind>,
    /// A `.noriplugin` package or plugin folder to install (or update) and turn on before starting.
    pub install_plugin: Option<PathBuf>,
    /// Plays downloads only; no network requests.
    pub offline: bool,
    /// Serve MPRIS media controls.
    pub mpris: bool,
    /// Paint the page in the season's colors; None uses the stored setting.
    pub paint: Option<bool>,
    /// What the run before left of its crash, when this run was started again after it
    /// ([`nori_host::keep_log`]), offered for a report.
    pub crashed: Option<String>,
}

fn usage() -> ! {
    eprintln!(
        "usage: nori-cli [--data DIR] [--device NAME | --silent-output] [--no-images] [--no-mouse] [--no-paint] [--no-mpris] [--offline] [--debug]\n\
         \x20               [--provider KIND] [--url URL --user USER --password PASSWORD] [--install-plugin FILE]\n\
         \x20      nori-cli --script ... (the non-interactive player; nori-cli --script --help)\n\
         \x20      nori-cli --devices\n\
         \x20      nori-cli --sync [--data DIR] [--name NAME] [--phone] [--fifo PATH] (pairing and sync; commands on stdin)\n\
         The url, user and password may also come from NORI_URL, NORI_USER and NORI_PASSWORD.\n\
         KIND is subsonic (default), jellyfin, or a plugin’s id.\n\
         --install-plugin installs (or updates) a .noriplugin package or plugin folder and turns it on.\n\
         --fifo writes raw 48000 Hz stereo S16LE to an existing Unix named pipe during sync playback.\n\
         --silent-output plays into nothing at real time and opens no sound card (a device test's peer).\n\
         --no-paint leaves the terminal's own background and text colors; NO_COLOR shows no colors at all.\n\
         --debug (or NORI_DEBUG=1) saves detailed diagnostics to a private nori.log in the data directory."
    );
    std::process::exit(2)
}

fn main() {
    nori_core::set_app_version(env!("CARGO_PKG_VERSION").into());
    // The sign-in window, started by the terminal as a process of its own (runner.rs `SignInWindow`).
    #[cfg(all(feature = "sign-in-window", not(target_os = "linux")))]
    nori_sign_in_window::serve_if_asked(nori_sign_in_page::run);
    // Headphones' Bluetooth needs the main thread's run loop.
    #[cfg(target_os = "macos")]
    nori_host::beside_main_run_loop(run);
    #[cfg(not(target_os = "macos"))]
    run();
}

/// The folder `opened` holds; or, said why there is none, the terminal ends.
pub(crate) fn held_or_said(opened: Result<folder::Opened, folder::FolderError>) -> folder::Opened {
    match opened {
        Ok(opened) => opened,
        Err(e) => {
            eprintln!("{}", text::no_folder(&e));
            std::process::exit(1)
        }
    }
}

fn run() {
    // The settings' language comes once they are read; the terminal may end before.
    nori_words::set_language(nori_core::settings::Language::System.resolve(&nori_core::settings::system_locale_from_env()));
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--sync") {
        sync_control::main(args);
        return;
    }
    let script = args.iter().any(|a| matches!(a.as_str(), "--script" | "--search" | "--play" | "--radio" | "--wav" | "--devices" | "--songs" | "--download"));
    if script {
        let rest = args.into_iter().filter(|a| a != "--script").collect();
        script::main(rest);
        return;
    }
    // Started again after a crash by a watcher of the same binary, which puts the terminal back first.
    let before = term::Before::now();
    if let Some(code) = nori_host::desktop::watch::watched(&mut || before.put_back()) {
        std::process::exit(code);
    }
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut data = None;
    let mut o = Options { data: PathBuf::new(), output: None, images: None, mouse: None, login: None, provider: None, install_plugin: None, offline: false, mpris: true, paint: None, crashed: None };
    let (mut url, mut user, mut password) = (env("NORI_URL"), env("NORI_USER"), env("NORI_PASSWORD"));
    if env("NORI_DEBUG").is_some_and(|v| v != "0") {
        term::set_debug(true);
    }
    let mut it = args.into_iter();
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| usage());
        match k.as_str() {
            "--data" => data = Some(PathBuf::from(v())),
            "--device" if o.output.is_none() => o.output = Some(Output::Card(Some(v()))),
            "--silent-output" if o.output.is_none() => o.output = Some(Output::Silent),
            "--no-images" => o.images = Some(false),
            "--images" => o.images = Some(true),
            "--no-mouse" => o.mouse = Some(false),
            "--mouse" => o.mouse = Some(true),
            "--no-mpris" => o.mpris = false,
            "--no-paint" => o.paint = Some(false),
            "--paint" => o.paint = Some(true),
            "--offline" => o.offline = true,
            "--debug" => term::set_debug(true),
            "--url" => url = Some(v()),
            "--user" => user = Some(v()),
            "--password" => password = Some(v()),
            "--provider" => o.provider = Some(nori_core::settings::ServerKind::from_id(&v()).unwrap_or_else(|| usage())),
            "--install-plugin" => o.install_plugin = Some(v().into()),
            _ => usage(),
        }
    }
    if o.provider == Some(nori_core::settings::ServerKind::Jellyfin) && (url.is_some() || user.is_some() || password.is_some())
        && (url.as_deref().is_none_or(|v| v.trim().is_empty()) || user.as_deref().is_none_or(|v| v.trim().is_empty())) {
        usage();
    }
    if let (Some(u), Some(n)) = (url, user) {
        o.login = Some((u, n, password.unwrap_or_default()));
    }
    // The terminal's own folder, held until the client ends.
    let opened = held_or_said(folder::terminal(data));
    o.data = opened.data.clone();
    o.crashed = nori_host::keep_log(&o.data);
    nori_core::alog::crash(nori_core::alog::CrashEvent::TerminalStarted);
    if let Some(e) = &opened.unlocked {
        nori_core::alog::info(&format!("terminal: {} locks no files, so a second app may open on it: {e}", o.data.display()));
    }
    let ran = runner::run(o);
    nori_core::recovery::ended();
    if let Err(e) = ran {
        term::to_terminal(&format!("nori: {e}\n"));
        std::process::exit(1);
    }
}
