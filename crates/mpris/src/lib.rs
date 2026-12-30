//! The system's media controls: MPRIS (`org.mpris.MediaPlayer2`) on the Linux session bus (zbus), served on
//! one thread with async-io's poller beside it, its position read on request; on macOS, Now Playing and the
//! media keys (MediaPlayer's info and command centers), told the position and rate at each change and running
//! on from there by themselves; on Windows, System Media Transport Controls (SMTC), `WM_APPCOMMAND`, and
//! taskbar thumbnail toolbar buttons (`ITaskbarList3`). Nothing ticks.
//!
//! And the app's icon in the system tray ([`Mpris::tray`]): a StatusNotifierItem on Linux (sni.rs), an icon
//! in the notification area on Windows, a status item in the menu bar on macOS, with one menu on each.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

#[cfg(any(target_os = "linux", all(test, unix)))]
mod sni;
#[cfg(any(target_os = "windows", test))]
mod win;

/// Client callbacks, called on the bus thread.
pub trait Controls: Send + Sync + 'static {
    fn play(&self);
    fn pause(&self);
    fn toggle(&self);
    fn next(&self);
    fn previous(&self);
    /// Seeks the current song to `ms`.
    fn seek(&self, ms: i64);
    /// A paused MPRIS seek crossed the end. Select the song after the one shown without starting it.
    fn park_next(&self, _shown: &Now) {}
    /// MPRIS Seek acts like Next past the end, preserving the playback state.
    fn seek_by(&self, offset_us: i64) {
        let now = self.now();
        if !can_seek(&now) {
            return;
        }
        let position = now.position_ms.saturating_mul(1000).saturating_add(offset_us);
        if !past_end(&now, position) {
            self.seek(position.max(0) / 1000);
        } else if now.playing {
            self.next();
        } else if now.loaded {
            self.park_next(&now);
        }
    }
    /// Hearts the song playing, or takes its heart away; controls that cannot star leave it.
    fn like(&self) {}
    fn now(&self) -> Now;
}

/// The app's window, for the system's controls that show it or quit the app, called on their thread.
pub trait Window: Send + Sync + 'static {
    /// Shows the window, raised and focused, with the system's `activation` token where it gave one.
    fn show(&self, activation: Option<String>);
    /// Hides the window if it is in front, else shows it as [`Window::show`] does.
    fn toggle(&self, activation: Option<String>);
    fn quit(&self);
    /// The desktop's preference, or None when it leaves the choice to the app.
    #[cfg(target_os = "linux")]
    fn color_scheme(&self, _dark: Option<bool>) {}
}

/// The tray menu's words, in the client's language.
pub struct TrayWords {
    pub show: String,
    pub play_pause: String,
    pub next: String,
    pub previous: String,
    pub quit: String,
}

/// The tray's icon: its name in the icon theme (the app id, on Linux), and its picture, `side` by
/// `side` straight RGBA: on Linux for a theme without the icon, on macOS a template (its alpha alone is
/// drawn). Windows draws the program's own icon.
pub struct TrayIcon {
    pub name: String,
    pub rgba: Vec<u8>,
    pub side: u32,
}

/// What a tray menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Show,
    /// Plays or pauses.
    Toggle,
    Next,
    Previous,
    Quit,
}

/// The tray's menu in order, a separator as None; an item's id is its place from 1.
const TRAY_MENU: [Option<Act>; 7] = [Some(Act::Show), None, Some(Act::Toggle), Some(Act::Next), Some(Act::Previous), None, Some(Act::Quit)];

/// What tray menu item `id` does; None for a separator or no item.
fn tray_act(id: i32) -> Option<Act> {
    usize::try_from(id - 1).ok().and_then(|i| TRAY_MENU.get(i).copied().flatten())
}

impl TrayWords {
    fn of(&self, act: Act) -> &str {
        match act {
            Act::Show => &self.show,
            Act::Toggle => &self.play_pause,
            Act::Next => &self.next,
            Act::Previous => &self.previous,
            Act::Quit => &self.quit,
        }
    }
}

/// What the tray's clicks and menu reach, from the system's thread.
struct TrayReach {
    controls: Arc<dyn Controls>,
    window: Arc<dyn Window>,
    words: TrayWords,
    /// The token the system gave for the next click to bring the window forward with.
    activation: std::sync::Mutex<Option<String>>,
}

impl TrayReach {
    fn new(controls: Arc<dyn Controls>, window: Arc<dyn Window>, words: TrayWords) -> TrayReach {
        TrayReach { controls, window, words, activation: Default::default() }
    }

    fn activation(&self) -> Option<String> {
        self.activation.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn act(&self, act: Act) {
        match act {
            Act::Show => self.window.show(self.activation()),
            Act::Toggle => self.controls.toggle(),
            Act::Next => self.controls.next(),
            Act::Previous => self.controls.previous(),
            Act::Quit => self.window.quit(),
        }
    }

    /// A click on the icon itself; on macOS it opens the menu.
    #[cfg(any(target_os = "linux", target_os = "windows", all(test, unix)))]
    fn clicked(&self) {
        self.window.toggle(self.activation());
    }
}

/// The app's icon in the system tray, there while this lives.
pub struct Tray {
    #[cfg(target_os = "linux")]
    _item: sni::Tray,
    /// The media controls whose window shows the icon.
    #[cfg(target_os = "windows")]
    win: Arc<win::Handle>,
    #[cfg(target_os = "macos")]
    _item: status_item::Item,
}

#[cfg(target_os = "windows")]
impl Drop for Tray {
    fn drop(&mut self) {
        self.win.set_tray(None);
    }
}

/// Playback state and current song.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Now {
    pub playing: bool,
    /// A song is loaded: paused rather than stopped.
    pub loaded: bool,
    /// Queue index; with `queue`, the track id.
    pub index: Option<usize>,
    /// The queue's revision: changes when the songs `index` counts in do.
    pub queue: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub length_ms: i64,
    pub position_ms: i64,
    pub starred: bool,
    /// The cover's file (JPEG, PNG, GIF, and WebP where [`DRAWS_WEBP`]), once read, where [`DRAWS_ART`].
    pub art: Option<Arc<[u8]>>,
    /// Where the cover's file lies on disk, once read; MPRIS hands it out as `mpris:artUrl`.
    pub art_file: Option<PathBuf>,
}

/// Whether the system's controls draw [`Now::art`]: Now Playing (macOS) and SMTC (Windows) do; MPRIS
/// (Linux) hands out [`Now::art_file`].
pub const DRAWS_ART: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Whether the system's controls draw a WebP [`Now::art`]: Windows decodes WebP only with an optional
/// extension, so there a WebP cover is handed over as PNG.
pub const DRAWS_WEBP: bool = cfg!(not(target_os = "windows"));

/// What the system's controls show.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Playing,
    Paused,
    Stopped,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
impl Now {
    /// By the state alone: a song whose details are still on their way (another device's queue) plays.
    fn status(&self) -> Status {
        match (self.playing, self.loaded) {
            (true, _) => Status::Playing,
            (false, true) => Status::Paused,
            _ => Status::Stopped,
        }
    }
}

// NoTrack can hide another device's playback. Seeking from zero would move that device.
fn can_seek(n: &Now) -> bool {
    n.index.is_some()
}

// Compare in MPRIS microseconds before rounding. A zero length means unknown.
fn past_end(n: &Now, position_us: i64) -> bool {
    n.length_ms > 0 && position_us > n.length_ms * 1000
}

#[cfg(target_os = "linux")]
pub use bus::{Commands, Run};

#[cfg(any(target_os = "linux", all(test, unix)))]
mod bus {
    use std::collections::HashMap;
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::{mpsc, Arc};

    use futures_lite::future::block_on;
    use zbus::connection::Builder;
    use zbus::interface;
    use zbus::names::BusName;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};
    use zbus::Connection;

    use super::{can_seek, past_end, Controls, Now, Status, Window};

    const OBJECT: &str = "/org/mpris/MediaPlayer2";
    const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

    fn status(n: &Now) -> &'static str {
        match n.status() {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
        }
    }

    fn track_path(n: &Now) -> OwnedObjectPath {
        let path = match n.index {
            Some(i) => format!("/org/nori/track/{}_{i}", n.queue),
            None => "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
        };
        OwnedObjectPath::try_from(path).expect("a valid path")
    }

    fn metadata(n: &Now) -> HashMap<&'static str, Value<'static>> {
        let mut m = HashMap::from([("mpris:trackid", Value::from(track_path(n).into_inner()))]);
        if n.index.is_some() {
            m.insert("mpris:length", Value::from(n.length_ms * 1000));
            m.insert("xesam:title", Value::from(n.title.clone()));
            m.insert("xesam:artist", Value::from(vec![n.artist.clone()]));
            m.insert("xesam:album", Value::from(n.album.clone()));
            if let Some(file) = &n.art_file {
                m.insert("mpris:artUrl", Value::from(file_url(file)));
            }
        }
        m
    }

    /// `path` as a `file://` URL, its bytes outside the unreserved set percent-encoded.
    fn file_url(path: &Path) -> String {
        let mut url = String::from("file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                url.push(b as char);
            } else {
                let _ = write!(url, "%{b:02X}");
            }
        }
        url
    }

    /// The bus name: one per process, `.instance<pid>` as the spec names a second instance, which is how
    /// Plasma ties a player to its window. Using the app id lets Flatpak grant the name without an
    /// explicit `--own-name` permission.
    fn bus_name_for(desktop_entry: &str, flatpak_id: Option<&str>, pid: u32) -> String {
        let name = Some(desktop_entry)
            .filter(|s| !s.is_empty())
            .or_else(|| flatpak_id.filter(|id| !id.is_empty()))
            .unwrap_or("nori");
        format!("org.mpris.MediaPlayer2.{name}.instance{pid}")
    }

    #[cfg(target_os = "linux")]
    fn bus_name(desktop_entry: &str) -> String {
        let flatpak_id = std::env::var("FLATPAK_ID").ok();
        bus_name_for(desktop_entry, flatpak_id.as_deref(), std::process::id())
    }

    struct Root {
        /// The app's .desktop file, without `.desktop`: its name and icon in the desktop's controls.
        desktop_entry: String,
        /// A windowed app's window: Raise shows it and Quit quits.
        window: Option<Arc<dyn Window>>,
    }

    #[interface(name = "org.mpris.MediaPlayer2")]
    impl Root {
        fn raise(&self) {
            if let Some(w) = &self.window {
                w.show(None);
            }
        }
        fn quit(&self) {
            if let Some(w) = &self.window {
                w.quit();
            }
        }
        #[zbus(property)]
        fn identity(&self) -> String {
            "nori".into()
        }
        #[zbus(property)]
        fn desktop_entry(&self) -> String {
            self.desktop_entry.clone()
        }
        #[zbus(property)]
        fn can_quit(&self) -> bool {
            self.window.is_some()
        }
        #[zbus(property)]
        fn can_raise(&self) -> bool {
            self.window.is_some()
        }
        #[zbus(property)]
        fn has_track_list(&self) -> bool {
            false
        }
        #[zbus(property)]
        fn supported_uri_schemes(&self) -> Vec<String> {
            Vec::new()
        }
        #[zbus(property)]
        fn supported_mime_types(&self) -> Vec<String> {
            Vec::new()
        }
    }

    struct Player(Arc<dyn Controls>);

    #[interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Player {
        fn play(&self) {
            self.0.play();
        }
        fn pause(&self) {
            self.0.pause();
        }
        fn play_pause(&self) {
            self.0.toggle();
        }
        fn stop(&self) {
            self.0.pause();
        }
        fn next(&self) {
            self.0.next();
        }
        fn previous(&self) {
            self.0.previous();
        }
        fn seek(&self, offset: i64) {
            self.0.seek_by(offset);
        }
        fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
            let now = self.0.now();
            if can_seek(&now) && position >= 0 && !past_end(&now, position) && track_id == *track_path(&now) {
                self.0.seek(position / 1000);
            }
        }
        #[zbus(property)]
        fn playback_status(&self) -> String {
            status(&self.0.now()).into()
        }
        #[zbus(property)]
        fn metadata(&self) -> HashMap<&'static str, Value<'static>> {
            metadata(&self.0.now())
        }
        #[zbus(property(emits_changed_signal = "false"))]
        fn position(&self) -> i64 {
            self.0.now().position_ms * 1000
        }
        #[zbus(property)]
        fn rate(&self) -> f64 {
            1.0
        }
        #[zbus(property)]
        fn minimum_rate(&self) -> f64 {
            1.0
        }
        #[zbus(property)]
        fn maximum_rate(&self) -> f64 {
            1.0
        }
        #[zbus(property)]
        fn volume(&self) -> f64 {
            1.0
        }
        #[zbus(property)]
        fn can_go_next(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_go_previous(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_play(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_pause(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_seek(&self) -> bool {
            can_seek(&self.0.now())
        }
        #[zbus(property)]
        fn can_control(&self) -> bool {
            true
        }
    }

    /// The session bus. Its Unix socket is connected here: zbus would connect it on the `blocking` crate's
    /// pool, whose thread then stays and wakes twice a second.
    #[cfg(target_os = "linux")]
    pub(crate) fn session() -> zbus::Result<Builder<'static>> {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixStream};
        use zbus::address::transport::{Transport, UnixSocket};

        let address = zbus::Address::session()?;
        let Transport::Unix(unix) = address.transport() else { return Builder::address(address) };
        let stream = match unix.path() {
            UnixSocket::File(path) => UnixStream::connect(path)?,
            UnixSocket::Abstract(name) => UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_encoded_bytes())?)?,
            _ => return Builder::address(address),
        };
        Ok(Builder::async_io_unix_stream(stream))
    }

    /// `builder`'s connection, its executor run on a thread of its own named `name`, where its objects
    /// are called.
    pub(crate) fn running(builder: Builder<'static>, name: &str) -> Result<Connection, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // futures-lite's block_on leaves the socket to async-io's thread, which sleeps in the
                // poller between messages; async-io's own block_on would have it nap in a backoff loop.
                block_on(async move {
                    let conn = match builder.build().await {
                        Ok(conn) => conn,
                        Err(e) => return drop(tx.send(Err(e.to_string()))),
                    };
                    let executor = conn.executor().clone();
                    let _ = tx.send(Ok(conn));
                    while !executor.is_empty() {
                        executor.tick().await;
                    }
                })
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    /// What another app's `Run(plugin, command)` reaches.
    pub type Run = Box<dyn Fn(String, String) + Send + Sync>;

    struct Runner(Run);

    #[interface(name = "fm.nori.Commands")]
    impl Runner {
        fn run(&self, plugin: String, command: String) {
            (self.0)(plugin, command);
        }
    }

    const COMMANDS: &str = "/fm/nori/Commands";

    /// The session bus name for plugin commands: `<FLATPAK_ID>.Commands` inside Flatpak (owned
    /// automatically by the sandbox), else `fm.nori.Commands`.
    fn commands_bus_name_for(flatpak_id: Option<&str>) -> String {
        match flatpak_id.filter(|id| !id.is_empty()) {
            Some(id) => format!("{id}.Commands"),
            None => "fm.nori.Commands".into(),
        }
    }

    /// Plugins' commands other apps run: `fm.nori.Commands` (or `<FLATPAK_ID>.Commands` in Flatpak) on
    /// the session bus, `Run(plugin, command)` at `/fm/nori/Commands`. The name is let go when dropped.
    pub struct Commands {
        conn: Connection,
        name: String,
    }

    impl Commands {
        #[cfg(target_os = "linux")]
        pub fn start(run: Run) -> Result<Commands, String> {
            Commands::on(session().map_err(|e| e.to_string())?, run, true)
        }

        fn on(builder: Builder<'static>, run: Run, named: bool) -> Result<Commands, String> {
            let builder = builder.internal_executor(false).serve_at(COMMANDS, Runner(run)).map_err(|e| e.to_string())?;
            let conn = running(builder, "nori-commands")?;
            let name = commands_bus_name_for(std::env::var("FLATPAK_ID").ok().as_deref());
            if named {
                block_on(conn.request_name(name.as_str())).map_err(|e| e.to_string())?;
            }
            Ok(Commands { conn, name })
        }
    }

    impl Drop for Commands {
        fn drop(&mut self) {
            let _ = block_on(self.conn.object_server().remove::<Runner, _>(COMMANDS));
            let _ = block_on(self.conn.release_name(self.name.as_str()));
        }
    }

    /// Watch on the existing bus thread. Only the windowed client needs the desktop's preference.
    #[cfg(target_os = "linux")]
    async fn watch_scheme(conn: Connection, window: Arc<dyn Window>) {
        use futures_lite::StreamExt;
        use zbus::zvariant::OwnedValue;

        const GROUP: &str = "org.freedesktop.appearance";
        const KEY: &str = "color-scheme";
        let Ok(settings) = zbus::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await else { return };
        // Subscribe first so a change during the initial read cannot be lost.
        let changes = settings.receive_signal_with_args("SettingChanged", &[(0, GROUP), (1, KEY)]).await;
        let update = |value: OwnedValue| {
            // The older Read wraps the value in one more variant than ReadOne and SettingChanged.
            window.color_scheme(match value.downcast_ref::<u32>() {
                Ok(1) => Some(true),
                Ok(2) => Some(false),
                _ => None,
            });
        };
        let initial = match settings.call("ReadOne", &(GROUP, KEY)).await {
            Err(zbus::Error::MethodError(name, ..)) if name == "org.freedesktop.DBus.Error.UnknownMethod" => settings.call("Read", &(GROUP, KEY)).await,
            result => result,
        };
        if let Ok(value) = initial {
            update(value);
        }
        let Ok(mut changes) = changes else { return };
        while let Some(message) = changes.next().await {
            if let Ok((GROUP, KEY, value)) = message.body().deserialize::<(&str, &str, OwnedValue)>() {
                update(value);
            }
        }
        window.color_scheme(None);
    }

    /// The objects on a connection whose executor runs on the "nori-mpris" thread, where the controls are called.
    pub struct Served {
        // Cancel the watch before dropping the connection it borrows through its proxy.
        _scheme: Option<zbus::Task<()>>,
        conn: Connection,
        controls: Arc<dyn Controls>,
    }

    impl Served {
        #[cfg(target_os = "linux")]
        pub fn start(desktop_entry: &str, controls: Arc<dyn Controls>, window: Option<Arc<dyn Window>>) -> Result<Served, String> {
            let mut served = Served::on(session().map_err(|e| e.to_string())?, desktop_entry, controls, window.clone())?;
            block_on(served.conn.request_name(bus_name(desktop_entry))).map_err(|e| e.to_string())?;
            if let Some(window) = window {
                served._scheme = Some(served.conn.executor().spawn(watch_scheme(served.conn.clone(), window), "nori-color-scheme"));
            }
            Ok(served)
        }

        fn on(builder: Builder<'static>, desktop_entry: &str, controls: Arc<dyn Controls>, window: Option<Arc<dyn Window>>) -> Result<Served, String> {
            let builder = builder
                .internal_executor(false)
                .serve_at(OBJECT, Root { desktop_entry: desktop_entry.to_string(), window })
                .and_then(|b| b.serve_at(OBJECT, Player(controls.clone())))
                .map_err(|e| e.to_string())?;
            Ok(Served { _scheme: None, conn: running(builder, "nori-mpris")?, controls })
        }

        pub fn changed(&self) {
            let n = self.controls.now();
            let changed = HashMap::from([
                ("PlaybackStatus", Value::from(status(&n))),
                ("Metadata", Value::from(metadata(&n))),
                ("CanSeek", Value::from(can_seek(&n))),
            ]);
            let body = (PLAYER, changed, Vec::<&str>::new());
            let _ = block_on(self.conn.emit_signal(None::<BusName>, OBJECT, "org.freedesktop.DBus.Properties", "PropertiesChanged", &body));
        }

        /// Emits Seeked with the position now, µs.
        pub fn seeked(&self) {
            let us = self.controls.now().position_ms * 1000;
            let _ = block_on(self.conn.emit_signal(None::<BusName>, OBJECT, PLAYER, "Seeked", &us));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::net::UnixStream;
        use std::sync::Mutex;

        use futures_lite::StreamExt;
        use zbus::message::Type;
        use zbus::zvariant::OwnedValue;
        use zbus::{Guid, Message, MessageStream};

        #[derive(Default)]
        struct Asked {
            now: Mutex<Now>,
            asked: Mutex<Vec<String>>,
        }

        impl Asked {
            fn ask(&self, what: String) {
                self.asked.lock().unwrap_or_else(|e| e.into_inner()).push(what);
            }
        }

        impl Controls for Asked {
            fn play(&self) {
                self.ask("play".into());
            }
            fn pause(&self) {
                self.ask("pause".into());
            }
            fn toggle(&self) {
                self.ask("toggle".into());
            }
            fn next(&self) {
                self.ask("next".into());
            }
            fn previous(&self) {
                self.ask("previous".into());
            }
            fn seek(&self, ms: i64) {
                self.ask(format!("seek {ms}"));
            }
            fn park_next(&self, shown: &Now) {
                self.ask(format!("park after {}", shown.index.unwrap()));
            }
            fn now(&self) -> Now {
                self.now.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
        }

        fn song() -> Now {
            Now { playing: true, loaded: true, index: Some(2), title: "T".into(), artist: "A".into(), album: "B".into(), length_ms: 200_000, position_ms: 30_000, ..Now::default() }
        }

        impl Window for Asked {
            fn show(&self, _: Option<String>) {
                self.ask("show".into());
            }
            fn toggle(&self, _: Option<String>) {
                self.ask("toggle window".into());
            }
            fn quit(&self) {
                self.ask("quit".into());
            }
        }

        /// `controls` served over a socket pair, and the client on its other end.
        fn served(controls: Arc<Asked>) -> (Served, Connection) {
            served_with(controls, None)
        }

        /// As [`served`], for an app with `window`.
        fn served_with(controls: Arc<dyn Controls>, window: Option<Arc<dyn Window>>) -> (Served, Connection) {
            let (server, client) = UnixStream::pair().unwrap();
            let guid = Guid::generate();
            let served = std::thread::spawn(move || Served::on(Builder::async_io_unix_stream(server).server(guid).unwrap().p2p(), "dev.nori.test", controls, window));
            let client = block_on(Builder::async_io_unix_stream(client).p2p().method_timeout(nori_testdir::STUCK).build()).unwrap();
            (served.join().unwrap().unwrap(), client)
        }

        fn call<B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType>(client: &Connection, interface: &str, method: &str, body: &B) -> zbus::Result<Message> {
            block_on(client.call_method(None::<BusName>, OBJECT, Some(interface), method, body))
        }

        fn get(client: &Connection, interface: &str, property: &str) -> OwnedValue {
            call(client, "org.freedesktop.DBus.Properties", "Get", &(interface, property)).unwrap().body().deserialize().unwrap()
        }

        fn metadata_of(value: OwnedValue) -> HashMap<String, OwnedValue> {
            value.try_into().unwrap()
        }

        fn path(p: &str) -> ObjectPath<'_> {
            ObjectPath::try_from(p).unwrap()
        }

        #[test]
        fn another_apps_command_reaches_its_plugin() {
            let (server, client) = UnixStream::pair().unwrap();
            let guid = Guid::generate();
            let ran = Arc::new(Mutex::new(Vec::new()));
            let into = ran.clone();
            let run: Run = Box::new(move |plugin, command| into.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{plugin} {command}")));
            let served = std::thread::spawn(move || Commands::on(Builder::async_io_unix_stream(server).server(guid).unwrap().p2p(), run, false));
            let client = block_on(Builder::async_io_unix_stream(client).p2p().method_timeout(nori_testdir::STUCK).build()).unwrap();
            let _commands = served.join().unwrap().unwrap();
            block_on(client.call_method(None::<BusName>, COMMANDS, Some("fm.nori.Commands"), "Run", &("fm.nori.test", "ping"))).unwrap();
            assert_eq!(*ran.lock().unwrap_or_else(|e| e.into_inner()), ["fm.nori.test ping"]);
        }

        #[test]
        fn calls_reach_the_controls() {
            let asked = Arc::new(Asked { now: Mutex::new(song()), ..Asked::default() });
            let (_served, client) = served(asked.clone());
            for method in ["Play", "Pause", "PlayPause", "Stop", "Next", "Previous"] {
                call(&client, PLAYER, method, &()).unwrap();
            }
            call(&client, PLAYER, "Seek", &5_000_000i64).unwrap();
            call(&client, PLAYER, "Seek", &-60_000_000i64).unwrap();
            call(&client, PLAYER, "SetPosition", &(path("/org/nori/track/0_2"), 90_000_000i64)).unwrap();
            call(&client, PLAYER, "SetPosition", &(path("/org/nori/track/0_1"), 10_000_000i64)).unwrap();
            let asked = asked.asked.lock().unwrap_or_else(|e| e.into_inner()).clone();
            assert_eq!(asked, ["play", "pause", "toggle", "pause", "next", "previous", "seek 35000", "seek 0", "seek 90000"]);
        }

        #[test]
        fn only_a_relative_seek_past_the_end_skips() {
            let now = Now { playing: false, position_ms: 195_000, ..song() };
            let track = track_path(&now);
            let asked = Arc::new(Asked { now: Mutex::new(now), ..Asked::default() });
            let current = Arc::new(crate::Current::default());
            *current.0.write().unwrap() = Some(asked.clone());
            let (_served, client) = served_with(current, None);
            let seek = |us: i64| call(&client, PLAYER, "Seek", &us).unwrap();
            let set = |us: i64| call(&client, PLAYER, "SetPosition", &(track.clone(), us)).unwrap();
            seek(5_000_000);
            set(-1);
            set(200_000_001);
            seek(10_000_000);
            set(200_000_000);

            asked.now.lock().unwrap_or_else(|e| e.into_inner()).playing = true;
            seek(10_000_000);
            asked.now.lock().unwrap_or_else(|e| e.into_inner()).length_ms = 0;
            seek(10_000_000);
            set(90_000_000);
            let calls = asked.asked.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(*calls, ["seek 200000", "park after 2", "seek 200000", "next", "seek 205000", "seek 90000"]);
        }

        #[test]
        fn no_track_ignores_both_kinds_of_seek() {
            let asked = Arc::new(Asked { now: Mutex::new(song()), ..Asked::default() });
            let (served, client) = served(asked.clone());
            assert!(bool::try_from(get(&client, PLAYER, "CanSeek")).unwrap());

            *asked.now.lock().unwrap_or_else(|e| e.into_inner()) = Now::default();
            let [signal] = signals(&client, || served.changed());
            let (_, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) = signal.body().deserialize().unwrap();
            assert!(!bool::try_from(changed["CanSeek"].clone()).unwrap());
            assert!(!bool::try_from(get(&client, PLAYER, "CanSeek")).unwrap());

            let track = metadata_of(changed["Metadata"].clone()).remove("mpris:trackid").unwrap();
            call(&client, PLAYER, "Seek", &10_000_000i64).unwrap();
            call(&client, PLAYER, "SetPosition", &(OwnedObjectPath::try_from(track).unwrap(), 25_000_000i64)).unwrap();
            let calls = asked.asked.lock().unwrap_or_else(|e| e.into_inner());
            assert!(calls.is_empty(), "{calls:?}");
        }

        #[test]
        fn raise_and_quit_reach_a_windowed_apps_window() {
            for windowed in [false, true] {
                let asked = Arc::new(Asked::default());
                let (_served, client) = served_with(asked.clone(), windowed.then(|| asked.clone() as Arc<dyn Window>));
                for property in ["CanRaise", "CanQuit"] {
                    assert_eq!(bool::try_from(get(&client, "org.mpris.MediaPlayer2", property)).unwrap(), windowed, "{property}");
                }
                call(&client, "org.mpris.MediaPlayer2", "Raise", &()).unwrap();
                call(&client, "org.mpris.MediaPlayer2", "Quit", &()).unwrap();
                let heard = asked.asked.lock().unwrap_or_else(|e| e.into_inner()).clone();
                assert_eq!(heard, if windowed { vec!["show", "quit"] } else { vec![] }, "windowed: {windowed}");
            }
        }

        #[test]
        fn a_replaced_queues_position_is_ignored() {
            let asked = Arc::new(Asked { now: Mutex::new(Now { queue: 5, ..song() }), ..Asked::default() });
            let (_served, client) = served(asked.clone());
            let track = || {
                let mut m = metadata_of(get(&client, PLAYER, "Metadata"));
                OwnedObjectPath::try_from(m.remove("mpris:trackid").unwrap()).unwrap()
            };
            let old = track();
            asked.now.lock().unwrap_or_else(|e| e.into_inner()).queue = 6;
            let new = track();
            call(&client, PLAYER, "SetPosition", &(old, 10_000_000i64)).unwrap();
            call(&client, PLAYER, "SetPosition", &(new, 90_000_000i64)).unwrap();
            assert_eq!(*asked.asked.lock().unwrap_or_else(|e| e.into_inner()), ["seek 90000"]);
        }

        #[test]
        fn properties_read_the_song_now() {
            let asked = Arc::new(Asked { now: Mutex::new(song()), ..Asked::default() });
            let (_served, client) = served(asked.clone());
            assert_eq!(String::try_from(get(&client, "org.mpris.MediaPlayer2", "Identity")).unwrap(), "nori");
            assert_eq!(String::try_from(get(&client, "org.mpris.MediaPlayer2", "DesktopEntry")).unwrap(), "dev.nori.test", "the desktop finds the app's name and icon by it");
            assert_eq!(i64::try_from(get(&client, PLAYER, "Position")).unwrap(), 30_000_000, "µs");
            let m = metadata_of(get(&client, PLAYER, "Metadata"));
            assert_eq!(ObjectPath::try_from(m["mpris:trackid"].clone()).unwrap().as_str(), "/org/nori/track/0_2");
            assert_eq!(i64::try_from(m["mpris:length"].clone()).unwrap(), 200_000_000);
            assert_eq!(String::try_from(m["xesam:title"].clone()).unwrap(), "T");
            assert_eq!(Vec::<String>::try_from(m["xesam:artist"].clone()).unwrap(), ["A"]);
            assert_eq!(String::try_from(m["xesam:album"].clone()).unwrap(), "B");
            for (playing, loaded, index, status) in [(true, true, Some(2), "Playing"), (false, true, Some(2), "Paused"), (false, false, None, "Stopped")] {
                *asked.now.lock().unwrap_or_else(|e| e.into_inner()) = Now { playing, loaded, index, ..song() };
                assert_eq!(String::try_from(get(&client, PLAYER, "PlaybackStatus")).unwrap(), status);
            }
            let m = metadata_of(get(&client, PLAYER, "Metadata"));
            assert_eq!(m.keys().collect::<Vec<_>>(), ["mpris:trackid"], "no song, no tags");
            assert_eq!(ObjectPath::try_from(m["mpris:trackid"].clone()).unwrap().as_str(), "/org/mpris/MediaPlayer2/TrackList/NoTrack");
        }

        #[test]
        fn changed_signals_status_and_metadata() {
            let asked = Arc::new(Asked { now: Mutex::new(Now { playing: false, ..song() }), ..Asked::default() });
            let (served, client) = served(asked);
            let [signal] = signals(&client, || served.changed());
            let header = signal.header();
            assert_eq!((header.path().unwrap().as_str(), header.member().unwrap().as_str()), (OBJECT, "PropertiesChanged"));
            let (interface, changed, invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) = signal.body().deserialize().unwrap();
            assert_eq!((interface.as_str(), invalidated.len()), (PLAYER, 0));
            assert_eq!(String::try_from(changed["PlaybackStatus"].clone()).unwrap(), "Paused");
            let m = metadata_of(changed["Metadata"].clone());
            assert_eq!(String::try_from(m["xesam:title"].clone()).unwrap(), "T");
            assert!(bool::try_from(changed["CanSeek"].clone()).unwrap());
            assert_eq!(changed.len(), 3);
        }

        // The reply follows all signals sent on this socket. A missing signal fails at the
        // reply instead of hanging the test, and an extra one fails the same count check.
        fn signals<const N: usize>(client: &Connection, emit: impl FnOnce()) -> [Message; N] {
            let mut stream = MessageStream::from(client);
            emit();
            let reply = call(client, "org.freedesktop.DBus.Peer", "Ping", &()).unwrap();
            let mut seen = Vec::new();
            loop {
                let message = block_on(stream.next()).unwrap().unwrap();
                if message.recv_position() == reply.recv_position() {
                    break;
                }
                if message.message_type() == Type::Signal {
                    seen.push(message);
                }
            }
            seen.try_into().unwrap_or_else(|seen: Vec<Message>| panic!("expected {N} signals, got {seen:?}"))
        }

        /// `url`'s path with its percent escapes decoded.
        fn path_of(url: &str) -> std::path::PathBuf {
            let bytes = url.strip_prefix("file://").expect("a file URL").as_bytes();
            let (mut out, mut i) = (Vec::new(), 0);
            while i < bytes.len() {
                if bytes[i] == b'%' {
                    out.push(u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap(), 16).unwrap());
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            std::path::PathBuf::from(String::from_utf8(out).unwrap())
        }

        #[test]
        fn art_url_is_the_cover_file_and_follows_the_song() {
            let dir = nori_testdir::TempDir::new("mpris-art");
            let (first, second) = (dir.path().join("cover one%.jpg"), dir.path().join("two.png"));
            std::fs::write(&first, b"jpeg").unwrap();
            std::fs::write(&second, b"png").unwrap();
            let asked = Arc::new(Asked { now: Mutex::new(Now { art_file: Some(first.clone()), ..song() }), ..Asked::default() });
            let (served, client) = served(asked.clone());
            let url = String::try_from(metadata_of(get(&client, PLAYER, "Metadata"))["mpris:artUrl"].clone()).unwrap();
            assert!(!url.contains(' '), "{url}");
            assert_eq!(std::fs::read(path_of(&url)).unwrap(), b"jpeg");

            *asked.now.lock().unwrap_or_else(|e| e.into_inner()) = Now { index: Some(3), art_file: Some(second), ..song() };
            let [signal] = signals(&client, || served.changed());
            let (_, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) = signal.body().deserialize().unwrap();
            let url = String::try_from(metadata_of(changed["Metadata"].clone())["mpris:artUrl"].clone()).unwrap();
            assert_eq!(std::fs::read(path_of(&url)).unwrap(), b"png");

            *asked.now.lock().unwrap_or_else(|e| e.into_inner()) = Now { index: Some(4), ..song() };
            assert!(!metadata_of(get(&client, PLAYER, "Metadata")).contains_key("mpris:artUrl"), "a song whose cover is not read yet");
        }

        #[test]
        fn seeked_signals_each_jump_in_microseconds() {
            let asked = Arc::new(Asked { now: Mutex::new(song()), ..Asked::default() });
            let (served, client) = served(asked.clone());
            let jumps = signals::<3>(&client, || {
                served.seeked();
                asked.now.lock().unwrap_or_else(|e| e.into_inner()).position_ms = 0;
                served.changed();
                served.seeked();
            });
            let mut seen = Vec::new();
            for signal in jumps {
                let header = signal.header();
                let member = header.member().unwrap().to_string();
                let us = (member == "Seeked").then(|| signal.body().deserialize::<i64>().unwrap());
                assert_eq!(header.interface().unwrap().as_str(), if us.is_some() { PLAYER } else { "org.freedesktop.DBus.Properties" });
                seen.push((member, us));
            }
            let seeked = |us| ("Seeked".to_string(), Some(us));
            assert_eq!(seen, [seeked(30_000_000), ("PropertiesChanged".into(), None), seeked(0)]);
        }

        #[test]
        fn bus_name_uses_app_id_for_flatpak_and_desktop() {
            let cases = [
                ("fm.nori.nori", None, "org.mpris.MediaPlayer2.fm.nori.nori.instance42"),
                ("fm.nori.nori", Some("com.example.other"), "org.mpris.MediaPlayer2.fm.nori.nori.instance42"),
                ("", Some("fm.nori.nori"), "org.mpris.MediaPlayer2.fm.nori.nori.instance42"),
                ("", Some(""), "org.mpris.MediaPlayer2.nori.instance42"),
                ("", None, "org.mpris.MediaPlayer2.nori.instance42"),
            ];
            for (entry, flatpak, expected) in cases {
                let got = bus_name_for(entry, flatpak, 42);
                assert_eq!(got, expected);
                assert!(BusName::try_from(got.as_str()).is_ok(), "valid D-Bus name: {got}");
            }
            for (flatpak, expected) in [
                (None, "fm.nori.Commands"),
                (Some(""), "fm.nori.Commands"),
                (Some("fm.nori.nori"), "fm.nori.nori.Commands"),
            ] {
                let got = commands_bus_name_for(flatpak);
                assert_eq!(got, expected);
                assert!(BusName::try_from(got.as_str()).is_ok(), "valid D-Bus name: {got}");
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::AnyThread;
    use objc2_app_kit::NSImage;
    use objc2_core_foundation::CGSize;
    use objc2_foundation::{NSData, NSMutableDictionary, NSNumber, NSString};
    use objc2_media_player::{
        MPChangePlaybackPositionCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle, MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
        MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
        MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
    };

    use super::{Controls, Current, Now, Status};

    /// A cover's file and the artwork made of it.
    type Made = (Arc<[u8]>, Retained<MPMediaItemArtwork>);

    thread_local! {
        /// The cover Now Playing shows, made once per song. On the main thread: AppKit's objects stay there.
        static ART: RefCell<Option<Made>> = const { RefCell::new(None) };
    }

    type Act = fn(&Current, NonNull<MPRemoteCommandEvent>);

    /// Hands the media keys and Now Playing's buttons to `current`. On the main thread, once.
    pub fn listen(current: Arc<Current>) {
        // SAFETY: the shared command center lives for the process, and copies each handler block.
        unsafe {
            let center = MPRemoteCommandCenter::sharedCommandCenter();
            let on = |command: &MPRemoteCommand, act: Act| {
                let current = current.clone();
                let block = RcBlock::new(move |e: NonNull<MPRemoteCommandEvent>| {
                    super::from_system("a command", || act(&current, e));
                    MPRemoteCommandHandlerStatus::Success
                });
                command.setEnabled(true);
                command.addTargetWithHandler(&block);
            };
            on(&center.playCommand(), |c, _| c.play());
            on(&center.pauseCommand(), |c, _| c.pause());
            on(&center.togglePlayPauseCommand(), |c, _| c.toggle());
            on(&center.nextTrackCommand(), |c, _| c.next());
            on(&center.previousTrackCommand(), |c, _| c.previous());
            on(&center.changePlaybackPositionCommand(), |c, e| {
                // This command's events are position changes.
                let at = e.cast::<MPChangePlaybackPositionCommandEvent>().as_ref().positionTime();
                c.seek((at * 1000.0) as i64);
            });
            on(&center.likeCommand(), |c, _| c.like());
        }
    }

    /// Tells Now Playing what `current` plays now, on the main thread.
    pub fn show(current: Arc<Current>) {
        DispatchQueue::main().exec_async(move || set(&current.now()));
    }

    fn set(n: &Now) {
        // SAFETY: on the main thread; the keys are MediaPlayer's constants, each with a value of its type.
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            MPRemoteCommandCenter::sharedCommandCenter().likeCommand().setActive(n.starred);
            if n.status() == Status::Stopped {
                ART.with(|a| a.borrow_mut().take());
                center.setNowPlayingInfo(None);
                center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
                return;
            }
            let info = NSMutableDictionary::<NSString, AnyObject>::new();
            let text = |key: &NSString, v: &str| info.insert(key, AsRef::<AnyObject>::as_ref(&*NSString::from_str(v)));
            let number = |key: &NSString, v: f64| info.insert(key, AsRef::<AnyObject>::as_ref(&*NSNumber::new_f64(v)));
            text(MPMediaItemPropertyTitle, &n.title);
            text(MPMediaItemPropertyArtist, &n.artist);
            text(MPMediaItemPropertyAlbumTitle, &n.album);
            number(MPMediaItemPropertyPlaybackDuration, n.length_ms as f64 / 1000.0);
            number(MPNowPlayingInfoPropertyElapsedPlaybackTime, n.position_ms.max(0) as f64 / 1000.0);
            number(MPNowPlayingInfoPropertyPlaybackRate, if n.playing { 1.0 } else { 0.0 });
            let running = n.art.as_ref().and_then(|_| nori_model::recovery::step(nori_model::recovery::Step::MediaCover));
            if let Some(art) = n.art.as_ref().filter(|_| running.is_some()).and_then(artwork) {
                info.insert(MPMediaItemPropertyArtwork, AsRef::<AnyObject>::as_ref(&*art));
            }
            center.setNowPlayingInfo(Some(&info));
            drop(running);
            center.setPlaybackState(if n.status() == Status::Playing { MPNowPlayingPlaybackState::Playing } else { MPNowPlayingPlaybackState::Paused });
        }
    }

    /// The cover `file` as Now Playing's artwork, made again only for another cover.
    fn artwork(file: &Arc<[u8]>) -> Option<Retained<MPMediaItemArtwork>> {
        ART.with(|a| {
            let mut a = a.borrow_mut();
            if let Some((_, art)) = a.as_ref().filter(|(made, _)| Arc::ptr_eq(made, file)) {
                return Some(art.clone());
            }
            // SAFETY: on the main thread; the block hands back the image it holds, alive as long as the block.
            let art = unsafe {
                let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(file))?;
                let size = image.size();
                let block = RcBlock::new(move |_: CGSize| NonNull::from(&*image));
                MPMediaItemArtwork::initWithBoundsSize_requestHandler(MPMediaItemArtwork::alloc(), size, &block)
            };
            *a = Some((file.clone(), art.clone()));
            Some(art)
        })
    }
}

/// The tray icon on macOS: a status item in the menu bar, whose click opens its menu.
#[cfg(target_os = "macos")]
mod status_item {
    use std::sync::Arc;

    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
    use objc2_foundation::{NSSize, NSString};

    use super::{tray_act, TrayIcon, TrayReach, TRAY_MENU};

    /// The menu bar's height for an icon, points.
    const SIDE: f64 = 18.0;

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and `Target` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "NoriTrayTarget"]
        #[ivars = Arc<TrayReach>]
        struct Target;

        impl Target {
            /// A menu item chosen: its tag is its place in [`TRAY_MENU`].
            #[unsafe(method(act:))]
            fn act(&self, item: &NSMenuItem) {
                let id = item.tag() as i32;
                super::from_system("the tray", || {
                    if let Some(act) = tray_act(id) {
                        self.ivars().act(act);
                    }
                });
            }
        }
    );

    pub(super) struct Item {
        item: Retained<NSStatusItem>,
        _target: Retained<Target>,
    }

    impl Item {
        pub(super) fn new(reach: TrayReach, icon: &TrayIcon) -> Result<Item, String> {
            let mtm = MainThreadMarker::new().ok_or("the tray is made on the main thread")?;
            let target = Target::alloc(mtm).set_ivars(Arc::new(reach));
            // SAFETY: NSObject's init on a freshly allocated object.
            let target: Retained<Target> = unsafe { msg_send![super(target), init] };
            let menu = NSMenu::new(mtm);
            for (place, act) in TRAY_MENU.iter().enumerate() {
                let entry = match act {
                    Some(act) => {
                        let title = NSString::from_str(target.ivars().words.of(*act));
                        // SAFETY: `act:` is the target's method, taking the item; the target lives as long as the menu.
                        let entry = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &title, Some(sel!(act:)), &NSString::new()) };
                        // SAFETY: as above.
                        unsafe { entry.setTarget(Some(&target)) };
                        entry.setTag(place as isize + 1);
                        entry
                    }
                    None => NSMenuItem::separatorItem(mtm),
                };
                menu.addItem(&entry);
            }
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            if let (Some(button), Some(image)) = (item.button(mtm), template(icon)) {
                button.setImage(Some(&image));
            }
            item.setMenu(Some(&menu));
            Ok(Item { item, _target: target })
        }
    }

    impl Drop for Item {
        fn drop(&mut self) {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }

    /// `icon` as a template image: the menu bar draws its alpha in the bar's own colour.
    fn template(icon: &TrayIcon) -> Option<Retained<NSImage>> {
        let side = icon.side as isize;
        let bytes = icon.side as usize * icon.side as usize * 4;
        if icon.rgba.len() != bytes {
            return None;
        }
        // SAFETY: a null plane makes the rep allocate its own pixels, `bytes` long by its size and layout,
        // into which the icon's are copied.
        let rep = unsafe {
            let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                side,
                side,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                side * 4,
                32,
            )?;
            std::ptr::copy_nonoverlapping(icon.rgba.as_ptr(), rep.bitmapData(), bytes);
            rep
        };
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(SIDE, SIDE));
        image.addRepresentation(&rep);
        image.setTemplate(true);
        Some(image)
    }
}

/// The controls of the session open now; nothing while none is.
#[derive(Default)]
struct Current(RwLock<Option<Arc<dyn Controls>>>);

impl Current {
    /// `f` on the session's controls. Called from the system's callbacks (a window procedure, an SMTC
    /// handler, a Now Playing block), where a panic unwinding aborts: one is dropped here, logged by the
    /// panic hook.
    fn with(&self, f: impl FnOnce(&dyn Controls)) {
        if let Some(c) = self.0.read().unwrap_or_else(|p| p.into_inner()).as_deref() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(c)));
        }
    }
}

impl Controls for Current {
    fn play(&self) {
        self.with(|c| c.play());
    }
    fn pause(&self) {
        self.with(|c| c.pause());
    }
    fn toggle(&self) {
        self.with(|c| c.toggle());
    }
    fn next(&self) {
        self.with(|c| c.next());
    }
    fn previous(&self) {
        self.with(|c| c.previous());
    }
    fn seek(&self, ms: i64) {
        self.with(|c| c.seek(ms));
    }
    fn seek_by(&self, offset_us: i64) {
        self.with(|c| c.seek_by(offset_us));
    }
    fn like(&self) {
        self.with(|c| c.like());
    }
    fn now(&self) -> Now {
        let mut now = Now::default();
        self.with(|c| now = c.now());
        now
    }
}

/// The process's media controls: one bus name on Linux (`org.mpris.MediaPlayer2.<name>`), Now Playing
/// on macOS, SMTC and taskbar thumbnail buttons on Windows, whichever session is open.
pub struct Mpris {
    current: Arc<Current>,
    #[cfg(target_os = "linux")]
    served: bus::Served,
    #[cfg(target_os = "windows")]
    win: Arc<win::Handle>,
}

/// Runs a handler the system calls (a media key, a button on its controls); a panic in it is logged here,
/// as one unwinding into the system's code would end the process.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn from_system(what: &str, handle: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(handle)).is_err() {
        nori_model::alog::info(&format!("media controls: {what} panicked"));
    }
}

/// The media controls starting, unless the last run ended while they did.
fn running() -> Result<nori_model::recovery::Running, String> {
    nori_model::recovery::step(nori_model::recovery::Step::MediaControls).ok_or_else(|| "skipped: the last run ended while they started".into())
}

impl Mpris {
    /// `desktop_entry`: the app's .desktop file without `.desktop`, empty for one without (the terminal's).
    /// On macOS, Now Playing and the media keys, for a program whose main thread runs its run loop
    /// (`nori_host::beside_main_run_loop`): they start there, and their commands arrive on it.
    /// Errors without a session bus, or on Windows.
    pub fn start(desktop_entry: &str) -> Result<Mpris, String> {
        Mpris::started(desktop_entry, None)
    }

    fn started(desktop_entry: &str, window: Option<Arc<dyn Window>>) -> Result<Mpris, String> {
        let _running = running()?;
        let current = Arc::new(Current::default());
        #[cfg(target_os = "linux")]
        return Ok(Mpris { served: bus::Served::start(desktop_entry, current.clone(), window)?, current });
        #[cfg(target_os = "macos")]
        {
            let _ = (desktop_entry, window);
            let listening = current.clone();
            dispatch2::DispatchQueue::main().exec_async(move || {
                let _running = _running;
                mac::listen(listening);
            });
            Ok(Mpris { current })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (desktop_entry, current, window);
            Err("no media controls without a window".into())
        }
    }

    /// [`Mpris::start`] for a windowed app, whose main thread runs the system's event loop: on macOS, Now
    /// Playing and the media keys (their commands arrive on that loop); on Windows, call [`Mpris::attach`]
    /// once the main window's HWND is created; on Linux, MPRIS with `window` raised and quit through it.
    /// Called on the main thread.
    pub fn for_app(desktop_entry: &str, window: Arc<dyn Window>) -> Result<Mpris, String> {
        #[cfg(target_os = "macos")]
        {
            let _running = running()?;
            let _ = (desktop_entry, window);
            let current = Arc::new(Current::default());
            mac::listen(current.clone());
            Ok(Mpris { current })
        }
        #[cfg(target_os = "windows")]
        {
            let _ = (desktop_entry, window);
            Ok(Mpris { current: Arc::new(Current::default()), win: Arc::new(win::Handle::new()) })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        Mpris::started(desktop_entry, Some(window))
    }

    /// Puts the app's icon in the system tray (the menu bar on macOS): a click shows or hides `window`
    /// (on macOS opens the menu), a middle click plays or pauses, and its menu shows the window, plays,
    /// skips and quits. On macOS, on the main thread.
    pub fn tray(&self, window: Arc<dyn Window>, icon: TrayIcon, words: TrayWords) -> Result<Tray, String> {
        #[cfg(target_os = "linux")]
        return Ok(Tray { _item: sni::Tray::start(bus::session().map_err(|e| e.to_string())?, self.current.clone(), window, icon, words)? });
        #[cfg(target_os = "windows")]
        {
            let _ = icon;
            self.win.set_tray(Some(TrayReach::new(self.current.clone(), window, words)));
            Ok(Tray { win: self.win.clone() })
        }
        #[cfg(target_os = "macos")]
        return Ok(Tray { _item: status_item::Item::new(TrayReach::new(self.current.clone(), window, words), &icon)? });
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            let _ = (window, icon, words);
            Err("no system tray".into())
        }
    }

    /// Binds Windows SMTC, `WM_APPCOMMAND`, and taskbar thumbnail buttons to the main window's `hwnd`.
    #[cfg(target_os = "windows")]
    pub fn attach(&self, hwnd: isize) {
        self.win.attach(hwnd, self.current.clone());
    }

    /// Media keys drive `controls` from now on; None while no session is open.
    pub fn serve(&self, controls: Option<Arc<dyn Controls>>) {
        *self.current.0.write().unwrap_or_else(|p| p.into_inner()) = controls;
        self.changed();
    }

    /// The song or the playback changed: emits PropertiesChanged for status, metadata and CanSeek (Linux), tells
    /// Now Playing (macOS), or updates SMTC and the taskbar Play/Pause button (Windows).
    pub fn changed(&self) {
        #[cfg(target_os = "linux")]
        self.served.changed();
        #[cfg(target_os = "macos")]
        mac::show(self.current.clone());
        #[cfg(target_os = "windows")]
        self.win.notify();
    }

    /// The position jumped: emits Seeked (Linux), or tells Now Playing / SMTC the place (macOS / Windows).
    pub fn seeked(&self) {
        #[cfg(target_os = "linux")]
        self.served.seeked();
        #[cfg(target_os = "macos")]
        mac::show(self.current.clone());
        #[cfg(target_os = "windows")]
        self.win.notify();
    }
}

#[cfg(test)]
mod current_tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Presses(Mutex<u32>);

    impl Controls for Presses {
        fn play(&self) {
            *self.0.lock().unwrap() += 1;
        }
        fn pause(&self) {}
        fn toggle(&self) {}
        fn next(&self) {}
        fn previous(&self) {}
        fn seek(&self, _: i64) {}
        fn now(&self) -> Now {
            Now { playing: true, ..Now::default() }
        }
    }

    #[test]
    fn keys_reach_the_session_open_now() {
        let current = Current::default();
        current.play();
        assert!(!current.now().playing, "no session");
        let (old, new) = (Arc::new(Presses::default()), Arc::new(Presses::default()));
        *current.0.write().unwrap() = Some(old.clone());
        current.play();
        *current.0.write().unwrap() = Some(new.clone());
        current.play();
        current.play();
        assert_eq!((*old.0.lock().unwrap(), *new.0.lock().unwrap()), (1, 2));
        assert!(current.now().playing);
    }

    struct Broken;

    impl Controls for Broken {
        fn play(&self) {
            panic!("a client's bug");
        }
        fn pause(&self) {}
        fn toggle(&self) {}
        fn next(&self) {}
        fn previous(&self) {}
        fn seek(&self, _: i64) {}
        fn now(&self) -> Now {
            panic!("a client's bug");
        }
    }

    #[test]
    fn a_panic_in_the_session_stays_out_of_the_systems_callback() {
        let current = Current::default();
        *current.0.write().unwrap() = Some(Arc::new(Broken));
        current.play();
        assert_eq!(current.now(), Now::default());
    }

    #[test]
    fn a_song_whose_details_are_on_their_way_still_plays() {
        assert_eq!(Now { playing: true, index: None, ..Now::default() }.status(), Status::Playing);
        assert_eq!(Now { loaded: true, ..Now::default() }.status(), Status::Paused);
        assert_eq!(Now::default().status(), Status::Stopped);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use futures_lite::future::block_on;
    use zbus::names::BusName;

    #[derive(Default)]
    struct Asked(Mutex<Vec<String>>);

    impl Controls for Asked {
        fn play(&self) {}
        fn pause(&self) {}
        fn toggle(&self) {
            self.0.lock().unwrap().push("toggle".into());
        }
        fn next(&self) {}
        fn previous(&self) {}
        fn seek(&self, _: i64) {}
        fn now(&self) -> Now {
            Now { playing: true, loaded: true, index: Some(2), ..Now::default() }
        }
    }

    #[test]
    #[ignore = "needs a D-Bus session bus"]
    fn owns_its_name_on_the_session_bus() {
        let client = block_on(zbus::Connection::session()).unwrap();
        let asked = Arc::new(Asked::default());
        let m = Mpris::start("").unwrap();
        m.serve(Some(asked.clone()));
        let to = BusName::try_from(format!("org.mpris.MediaPlayer2.nori.instance{}", std::process::id())).unwrap();
        block_on(client.call_method(Some(to), "/org/mpris/MediaPlayer2", Some("org.mpris.MediaPlayer2.Player"), "PlayPause", &())).unwrap();
        assert_eq!(*asked.0.lock().unwrap(), ["toggle"]);
    }
}
