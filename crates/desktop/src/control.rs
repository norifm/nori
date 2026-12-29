//! Opt-in developer control socket; actions enter the same callbacks as UI gestures.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model};

use crate::AppWindow;

#[derive(Deserialize)]
#[serde(tag = "command", content = "arg", rename_all = "snake_case")]
enum Command {
    State,
    Open(View),
    Do(Action),
    Panel(Panel),
    /// Plays the album with this id, of the profile's own source, from its first song.
    PlayAlbum(String),
    /// Searches for this, as typing it into the search field does.
    Find(String),
    /// Makes a new playlist of this name from the playlist picker open, as its Create does.
    NewPlaylist(String),
    /// Opens Settings at its tab with this index.
    Tab(i32),
    /// Saves the window as a PNG at this path.
    Shot(PathBuf),
    /// Opens the profiles menu under the top pill.
    Profiles,
    /// Fills the sign-in form shown with a server's address, user and password, and the proxy's address,
    /// user and password (empty when not given), and sends it.
    Login {
        url: String,
        user: String,
        password: String,
        #[serde(default)]
        proxy: String,
        #[serde(default)]
        proxy_user: String,
        #[serde(default)]
        proxy_password: String,
    },
    /// Picks the welcome's row at this index, or opens that sign-in.
    WelcomePick(i32),
    WelcomeContinue,
    /// Gives the answer at this index to the first-run question shown.
    SetupAnswer(i32),
    SetupBack,
    /// Picks the appearance at this index (System, Day, Night, Midnight), as its tile or chip does.
    Appearance(i32),
    /// Picks an entry in the Language menu.
    Language(i32),
    /// Presses and releases the left button at this point of the window, in logical pixels.
    Click(f32, f32),
    /// Settings › Your devices, as its row opens it.
    DevicesPage,
    /// Pair a device, as its button opens it.
    PairOpen,
    /// The sheet's role: 0 shows this computer's code, 1 takes another's.
    PairRole(i32),
    /// Pastes a link on the sheet and presses Pair.
    PairPaste(String),
    /// Presses Pair on the confirmation; true keeps an encrypted copy where it is asked.
    PairConfirm(bool),
    PairClose,
    /// Presses a settings row's switch, button or link by its name (`sync`, `sync-reset`, `your-devices`).
    SettingToggle(String, bool),
    SettingAction(String),
    /// Types this in a settings row's field and presses Enter.
    SettingTyped(String, String),
    /// Presses Pair a device in the dialog after the update; false presses Later.
    Upgrade(bool),
    /// Types this in the ask sheet's field.
    AskText(String),
    /// Presses the ask sheet's button, or its other answer.
    AskAnswer(bool),
}

/// A line on the socket: a command for the window, or one straight to sync, answered off the UI thread
/// (`{"sync": {"do": "take", "arg": "nori://pair#…"}}`).
#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Sync { sync: SyncAsk },
    Window(Command),
}

#[derive(Deserialize)]
#[serde(tag = "do", content = "arg", rename_all = "snake_case")]
enum SyncAsk {
    State,
    /// Shows a code to pair this computer into a group.
    Code,
    /// Takes another device's code.
    Take(String),
    /// Confirms the pairing asked; true keeps a copy on the server at a group's first pairing.
    Confirm(bool),
    /// Yes to joining the group whose device took this computer's code.
    Join,
    MergeGroups(String),
    Cancel,
    Reset,
}

/// Where sync stands: its state, the pairing and the group's other devices.
fn sync_answer(sync: &nori_core::sync::Syncing, ask: SyncAsk) -> serde_json::Value {
    let name = nori_host::device_name();
    match ask {
        SyncAsk::State => {}
        SyncAsk::Code => sync.pair_show(name),
        SyncAsk::Take(link) => {
            sync.pair_take(link, nori_core::sync::Came::Link, name);
        }
        SyncAsk::Confirm(keep) => sync.pair_confirm(keep),
        SyncAsk::Join => sync.pair_join(),
        SyncAsk::MergeGroups(words) => sync.pair_merge(words),
        SyncAsk::Cancel => sync.pair_cancel(),
        SyncAsk::Reset => sync.reset(),
    }
    let devices: Vec<serde_json::Value> = sync.devices().iter().map(|d| serde_json::json!({"name": d.name, "online": d.online})).collect();
    serde_json::json!({"state": format!("{:?}", sync.state()), "pairing": format!("{:?}", sync.pairing()), "devices": devices})
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum View { Home, Search, All, Albums, Artists, Playlists, Songs, Favorites, Genres, Decades, Radio, Settings, Equalizer, Fullscreen }

impl View {
    fn shown(self) -> crate::View {
        match self {
            View::Home => crate::View::Home, View::Search => crate::View::Search, View::All => crate::View::All, View::Albums => crate::View::Albums,
            View::Artists => crate::View::Artists, View::Playlists => crate::View::Playlists, View::Songs => crate::View::Songs, View::Favorites => crate::View::Favorites,
            View::Genres => crate::View::Genres, View::Decades => crate::View::Decades, View::Radio => crate::View::Radio,
            View::Settings => crate::View::Settings, View::Equalizer => crate::View::Equalizer,
            View::Fullscreen => unreachable!("the full player is no view"),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action { Play, Pause, Toggle, Next, Previous, Star, CloseFullscreen }

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Panel { None, Queue, Lyrics, Devices }

#[derive(Serialize)]
struct State {
    view: String,
    fullscreen: bool,
    panel: String,
    playing: bool,
    buffering: bool,
    animating: bool,
    position_ms: i32,
    duration_ms: i32,
    title: String,
    artist: String,
    note: String,
    note_error: bool,
    /// The first-run question shown, -1 outside the questions.
    setup: i32,
    /// The welcome's sign-ins show.
    welcome_signing: bool,
    /// Your devices is open; the Pair a device sheet and what it shows.
    devices_page: bool,
    upgrade_open: bool,
    pair_open: bool,
    pair_stage: i32,
    pair_line: String,
    pair_error: String,
    pair_link: String,
    pair_words: String,
    pair_question: String,
    pair_leaves: String,
    /// The ask sheet: its title and note.
    ask: String,
    /// The settings rows shown, as title · detail.
    settings: Vec<String>,
    /// Number of albums shown on Albums (after Find) or Search.
    albums: usize,
    search_query: String,
    search_busy: bool,
    /// How far the page shown is scrolled down, in logical pixels.
    scroll: f32,
    /// The item of the page's list chosen with the keys (-1 for none), and its section on a page of them.
    chosen: i32,
    section: i32,
}

fn dispatch(ui: &AppWindow, command: Command) -> State {
    match command {
        Command::State => {}
        Command::Open(View::Fullscreen) => {
            if ui.get_has_song() {
                ui.set_full_player(true);
                ui.invoke_player_changed();
            }
        }
        Command::Open(view) => {
            ui.set_full_player(false);
            ui.invoke_go(view.shown());
        }
        Command::Panel(panel) => {
            ui.set_inspector(match panel {
                Panel::None => crate::Panel::None, Panel::Queue => crate::Panel::Queue,
                Panel::Lyrics => crate::Panel::Lyrics, Panel::Devices => crate::Panel::Devices,
            });
            ui.invoke_player_changed();
        }
        Command::PlayAlbum(id) => ui.invoke_play_album(id.into(), "".into()),
        Command::NewPlaylist(name) => ui.invoke_add_to_new_playlist(name.into()),
        Command::Find(text) => {
            ui.set_full_player(false);
            ui.invoke_go(crate::View::Search);
            ui.invoke_search_again(text.into());
        }
        Command::Tab(t) => {
            ui.set_full_player(false);
            ui.invoke_go(crate::View::Settings);
            ui.invoke_settings_tab_chosen(t);
        }
        Command::Profiles => ui.invoke_show_profiles(),
        Command::Login { url, user, password, proxy, proxy_user, proxy_password } => {
            ui.set_login_url(url.into());
            ui.set_login_user(user.into());
            ui.set_login_password(password.into());
            ui.set_login_advanced_open(!proxy.is_empty());
            ui.invoke_proxy_saved(proxy.into(), proxy_user.into(), proxy_password.into());
            ui.invoke_login();
        }
        Command::WelcomePick(i) => ui.invoke_welcome_picked(i),
        Command::WelcomeContinue => ui.invoke_welcome_continue(),
        Command::SetupAnswer(i) => ui.invoke_setup_answer(i),
        Command::SetupBack => ui.invoke_setup_back(),
        Command::Appearance(i) => ui.invoke_setting_chosen(crate::settings::APPEARANCE.into(), i),
        Command::Language(i) => ui.invoke_setting_chosen("language".into(), i),
        Command::Click(x, y) => {
            use slint::platform::{PointerEventButton, WindowEvent};
            let position = slint::LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
                ui.window().dispatch_event(event);
            }
        }
        Command::DevicesPage => ui.invoke_setting_action("your-devices".into()),
        Command::PairOpen => ui.invoke_setting_action("sync-pair".into()),
        Command::PairRole(i) => ui.global::<crate::PairSheet>().invoke_role_chosen(i),
        Command::PairPaste(link) => {
            let sheet = ui.global::<crate::PairSheet>();
            sheet.set_pasted(link.as_str().into());
            sheet.invoke_take(link.into());
        }
        Command::PairConfirm(keep) => {
            let sheet = ui.global::<crate::PairSheet>();
            sheet.set_keep(keep);
            sheet.invoke_confirm(keep);
        }
        Command::PairClose => ui.global::<crate::PairSheet>().invoke_close(),
        Command::SettingToggle(name, on) => ui.invoke_setting_toggled(name.into(), on),
        Command::SettingAction(name) => ui.invoke_setting_action(name.into()),
        Command::SettingTyped(name, text) => ui.invoke_setting_typed(name.into(), text.into()),
        Command::Upgrade(true) => ui.global::<crate::YourDevices>().invoke_upgrade_pair(),
        Command::Upgrade(false) => ui.global::<crate::YourDevices>().invoke_upgrade_later(),
        Command::AskText(text) => ui.set_ask_text(text.into()),
        Command::AskAnswer(main) => {
            ui.set_ask_open(false);
            let name = if main { ui.get_ask_name() } else { ui.get_ask_other_name() };
            ui.invoke_setting_typed(name, ui.get_ask_text());
        }
        Command::Shot(path) => {
            if let Err(e) = shot(ui, &path) {
                eprintln!("nori: shot {}: {e}", path.display());
            }
        }
        Command::Do(action) => match action {
            Action::Play if !ui.get_playing() => ui.invoke_toggle(),
            Action::Pause if ui.get_playing() => ui.invoke_toggle(),
            Action::Play | Action::Pause => {}
            Action::Toggle => ui.invoke_toggle(),
            Action::Next => ui.invoke_next(),
            Action::Previous => ui.invoke_previous(),
            Action::Star => ui.invoke_star(),
            Action::CloseFullscreen => {
                ui.set_full_player(false);
                ui.invoke_player_changed();
            }
        },
    }
    State {
        view: format!("{:?}", ui.get_view()), fullscreen: ui.get_full_player(), panel: format!("{:?}", ui.get_inspector()),
        playing: ui.get_playing(), buffering: ui.get_buffering(), animating: ui.window().has_active_animations(), position_ms: ui.get_position_ms(),
        duration_ms: ui.get_duration_ms(), title: ui.get_now_title().to_string(),
        artist: ui.get_now_artist().to_string(), note: ui.get_note().to_string(), note_error: ui.get_note_error(),
        setup: if ui.get_setup_open() { ui.get_setup_at() } else { -1 },
        welcome_signing: ui.get_welcome_signing(),
        devices_page: ui.global::<crate::YourDevices>().get_open(),
        upgrade_open: ui.global::<crate::YourDevices>().get_upgrade_open(),
        pair_open: ui.global::<crate::PairSheet>().get_open(),
        pair_stage: ui.global::<crate::PairSheet>().get_stage(),
        pair_line: ui.global::<crate::PairSheet>().get_line().into(),
        pair_error: ui.global::<crate::PairSheet>().get_error().into(),
        pair_link: ui.global::<crate::PairSheet>().get_link().into(),
        pair_words: ui.global::<crate::PairSheet>().get_code_words().into(),
        pair_question: ui.global::<crate::PairSheet>().get_question().into(),
        pair_leaves: ui.global::<crate::PairSheet>().get_leaves().into(),
        ask: if ui.get_ask_open() { format!("{} · {}", ui.get_ask_title(), ui.get_ask_note()) } else { String::new() },
        settings: ui.get_settings().iter().map(|r| format!("{} · {}", r.title, r.detail)).collect(),
        albums: match ui.get_view() {
            crate::View::Albums => ui.get_albums().row_count(),
            crate::View::Search => ui.get_search_albums().row_count(),
            _ => 0,
        },
        search_query: ui.get_search_query().into(),
        search_busy: ui.get_search_busy(),
        scroll: ui.global::<crate::Scroll>().get_at(),
        chosen: ui.global::<crate::KeyPick>().get_at(),
        section: ui.global::<crate::KeyPick>().get_section(),
    }
}

fn shot(ui: &AppWindow, path: &std::path::Path) -> Result<(), String> {
    let pixels = ui.window().take_snapshot().map_err(|e| e.to_string())?;
    let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    let mut png = png::Encoder::new(file, pixels.width(), pixels.height());
    png.set_color(png::ColorType::Rgba);
    png.write_header().and_then(|mut w| w.write_image_data(pixels.as_bytes())).map_err(|e| e.to_string())
}

pub struct Control {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

pub fn start(path: PathBuf, ui: slint::Weak<AppWindow>, sync: Arc<nori_core::sync::Syncing>) -> Result<Control, String> {
    let listener = UnixListener::bind(&path).map_err(|e| format!("control socket: {e}"))?;
    if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("control socket permissions: {e}"));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stopped.load(Ordering::Acquire) { break; }
            let Ok(mut stream) = stream else { break };
            let timeout = Some(Duration::from_secs(2));
            let _ = stream.set_read_timeout(timeout);
            let _ = stream.set_write_timeout(timeout);
            let reply = request(&mut stream, &ui, &sync).unwrap_or_else(|e| serde_json::json!({"error": e}));
            let _ = writeln!(stream, "{reply}");
        }
    });
    Ok(Control { path, stop, thread: Some(thread) })
}

fn request(stream: &mut UnixStream, ui: &slint::Weak<AppWindow>, sync: &nori_core::sync::Syncing) -> Result<serde_json::Value, String> {
    let mut line = String::new();
    BufReader::new(stream.take(4097)).read_line(&mut line).map_err(|e| e.to_string())?;
    if line.len() > 4096 { return Err("command is too long".into()); }
    let command = match serde_json::from_str(&line).map_err(|e| e.to_string())? {
        Request::Sync { sync: ask } => return Ok(sync_answer(sync, ask)),
        Request::Window(command) => command,
    };
    let (tx, rx) = mpsc::sync_channel(1);
    ui.upgrade_in_event_loop(move |ui| { let _ = tx.send(dispatch(&ui, command)); }).map_err(|e| e.to_string())?;
    let state = rx.recv_timeout(Duration::from_secs(2)).map_err(|e| e.to_string())?;
    serde_json::to_value(state).map_err(|e| e.to_string())
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.path);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn actions_use_ui_callbacks_and_report_state() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let weak = ui.as_weak();
        ui.on_go(move |view| weak.unwrap().set_view(view));
        let weak = ui.as_weak();
        ui.on_toggle(move || { let ui = weak.unwrap(); ui.set_playing(!ui.get_playing()); });
        let skips = Rc::new(Cell::new(0));
        let next = skips.clone();
        ui.on_next(move || next.set(next.get() + 1));
        let previous = skips.clone();
        ui.on_previous(move || previous.set(previous.get() - 1));
        ui.set_has_song(true);
        ui.set_now_title("Silence".into());
        assert_eq!(dispatch(&ui, Command::Open(View::Albums)).view, "Albums");
        assert!(dispatch(&ui, Command::Open(View::Fullscreen)).fullscreen);
        assert_eq!(dispatch(&ui, Command::Panel(Panel::Queue)).panel, "Queue");
        assert!(dispatch(&ui, Command::Do(Action::Play)).playing);
        assert!(dispatch(&ui, Command::Do(Action::Play)).playing);
        dispatch(&ui, Command::Do(Action::Next));
        assert_eq!(skips.get(), 1);
        dispatch(&ui, Command::Do(Action::Previous));
        assert_eq!(skips.get(), 0);
        assert!(!dispatch(&ui, Command::Do(Action::Pause)).playing);
        assert!(!dispatch(&ui, Command::Do(Action::CloseFullscreen)).fullscreen);
        assert_eq!(dispatch(&ui, Command::State).title, "Silence");
        let query = Rc::new(Cell::new(String::new()));
        let shown = query.clone();
        ui.on_search_again(move |text| shown.set(text.to_string()));
        assert_eq!(dispatch(&ui, Command::Find("Long Track".into())).view, "Search");
        assert_eq!(query.take(), "Long Track");
    }
}
