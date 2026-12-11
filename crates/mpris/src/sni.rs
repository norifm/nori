//! The tray icon on Linux: a StatusNotifierItem (`org.kde.StatusNotifierItem`) with its menu
//! (`com.canonical.dbusmenu`), on a session bus connection of its own, registered with the desktop's
//! StatusNotifierWatcher by the connection's unique name, again whenever a watcher starts (a panel
//! restarted). Closing the connection takes it away: a sandbox lets an app own no item name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_lite::StreamExt;
use zbus::connection::Builder;
use zbus::fdo::DBusProxy;
use zbus::interface;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};
use zbus::{Connection, Task};

use super::{Act, Controls, TrayIcon, TrayWords, Window};

const ITEM: &str = "/StatusNotifierItem";
const MENU: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// The menu's items from dbusmenu id 1, a separator as None; 0 is the menu itself.
const ITEMS: [Option<Act>; 7] = [Some(Act::Show), None, Some(Act::Toggle), Some(Act::Next), Some(Act::Previous), None, Some(Act::Quit)];

/// What item `id` does; None for the menu, a separator or no item.
fn act(id: i32) -> Option<Act> {
    usize::try_from(id - 1).ok().and_then(|i| ITEMS.get(i).copied().flatten())
}

/// What the tray's clicks and menu reach.
struct Reach {
    controls: Arc<dyn Controls>,
    window: Arc<dyn Window>,
    /// The token the panel gave for the next click to bring the window forward with.
    activation: Mutex<Option<String>>,
}

impl Reach {
    fn act(&self, act: Act) {
        match act {
            Act::Show => self.window.show(self.activation.lock().unwrap_or_else(|p| p.into_inner()).take()),
            Act::Toggle => self.controls.toggle(),
            Act::Next => self.controls.next(),
            Act::Previous => self.controls.previous(),
            Act::Quit => self.window.quit(),
        }
    }
}

struct Item {
    reach: Arc<Reach>,
    icon: TrayIcon,
}

/// A picture: width, height and ARGB pixels.
type Pixmap = (i32, i32, Vec<u8>);

#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, _x: i32, _y: i32) {
        let activation = self.reach.activation.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.reach.window.toggle(activation);
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.reach.act(Act::Toggle);
    }
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: String) {}
    /// Plasma's: the token the next activation comes with.
    fn provide_xdg_activation_token(&self, token: String) {
        *self.reach.activation.lock().unwrap_or_else(|p| p.into_inner()) = Some(token);
    }
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        &self.icon.name
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "nori"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        &self.icon.name
    }
    /// The picture for a panel without the icon in its theme: ARGB, big endian.
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Pixmap> {
        let argb = self.icon.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
        vec![(self.icon.side as i32, self.icon.side as i32, argb)]
    }
    /// Its theme icon, pictures, title and text.
    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<Pixmap>, String, String) {
        (String::new(), Vec::new(), "nori".into(), String::new())
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(MENU).expect("a valid path")
    }
}

struct Menu {
    reach: Arc<Reach>,
    words: TrayWords,
}

/// A menu item: its id, properties and children, as dbusmenu lays them out.
type Layout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

impl Menu {
    fn properties(&self, id: i32) -> HashMap<String, OwnedValue> {
        let value = |v: Value<'_>| OwnedValue::try_from(v).expect("a plain value");
        let label = |label: &str| HashMap::from([("label".to_string(), value(label.into()))]);
        if id == 0 {
            return HashMap::from([("children-display".to_string(), value("submenu".into()))]);
        }
        match act(id) {
            Some(Act::Show) => label(&self.words.show),
            Some(Act::Toggle) => label(&self.words.play_pause),
            Some(Act::Next) => label(&self.words.next),
            Some(Act::Previous) => label(&self.words.previous),
            Some(Act::Quit) => label(&self.words.quit),
            None => HashMap::from([("type".to_string(), value("separator".into()))]),
        }
    }

    fn known(id: i32) -> bool {
        (0..=ITEMS.len() as i32).contains(&id)
    }

    fn item(&self, id: i32) -> OwnedValue {
        let structure = StructureBuilder::new().add_field(id).add_field(self.properties(id)).add_field(Vec::<Value>::new()).build().expect("an item");
        OwnedValue::try_from(Value::from(structure)).expect("a plain value")
    }

    fn clicked(&self, id: i32, event: &str) {
        if let Some(act) = act(id).filter(|_| event == "clicked") {
            self.reach.act(act);
        }
    }
}

#[interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(&self, parent_id: i32, _recursion_depth: i32, _property_names: Vec<String>) -> zbus::fdo::Result<(u32, Layout)> {
        if !Menu::known(parent_id) {
            return Err(zbus::fdo::Error::InvalidArgs(format!("no item {parent_id}")));
        }
        let children = if parent_id == 0 { (1..=ITEMS.len() as i32).map(|id| self.item(id)).collect() } else { Vec::new() };
        Ok((1, (parent_id, self.properties(parent_id), children)))
    }
    fn get_group_properties(&self, ids: Vec<i32>, _property_names: Vec<String>) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        ids.into_iter().filter(|id| Menu::known(*id)).map(|id| (id, self.properties(id))).collect()
    }
    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let mut properties = if Menu::known(id) { self.properties(id) } else { HashMap::new() };
        properties.remove(&name).ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no {name} on item {id}")))
    }
    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        self.clicked(id, &event_id);
    }
    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        let mut unknown = Vec::new();
        for (id, event, _, _) in events {
            if Menu::known(id) {
                self.clicked(id, &event);
            } else {
                unknown.push(id);
            }
        }
        unknown
    }
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The tray icon while it lives: its connection, whose thread runs its objects, and the watch for
/// watchers, which holds the connection and goes first.
pub(crate) struct Tray {
    watch: Option<Task<()>>,
    _conn: Connection,
}

impl Tray {
    /// Serves the icon on `builder`'s connection and registers it with the watcher if there is one, and
    /// with each that starts later.
    pub(crate) fn start(builder: Builder<'static>, controls: Arc<dyn Controls>, window: Arc<dyn Window>, icon: TrayIcon, words: TrayWords) -> Result<Tray, String> {
        let reach = Arc::new(Reach { controls, window, activation: Mutex::new(None) });
        let builder = builder
            .internal_executor(false)
            .serve_at(ITEM, Item { reach: reach.clone(), icon })
            .and_then(|b| b.serve_at(MENU, Menu { reach, words }))
            .map_err(|e| e.to_string())?;
        let conn = super::bus::running(builder, "nori-tray")?;
        let watching = conn.clone();
        let watch = conn.executor().spawn(
            async move {
                let Ok(bus) = DBusProxy::new(&watching).await else { return };
                let Ok(mut started) = bus.receive_name_owner_changed_with_args(&[(0, WATCHER)]).await else { return };
                register(&watching).await;
                while let Some(change) = started.next().await {
                    if change.args().is_ok_and(|a| a.new_owner().is_some()) {
                        register(&watching).await;
                    }
                }
            },
            "nori-tray-watch",
        );
        Ok(Tray { watch: Some(watch), _conn: conn })
    }
}

async fn register(conn: &Connection) {
    let Some(service) = conn.unique_name().map(|n| n.to_string()) else { return };
    let registered = conn.call_method(Some(WATCHER), "/StatusNotifierWatcher", Some(WATCHER), "RegisterStatusNotifierItem", &service).await;
    if let Err(e) = registered {
        nori_model::alog::info(&format!("tray: no watcher took the icon: {e}"));
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Its connection with it, then the last: the connection closes and its thread ends.
        drop(self.watch.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    use futures_lite::future::block_on;
    use zbus::names::BusName;
    use zbus::Guid;

    use crate::Now;

    #[derive(Default)]
    struct Asked(Mutex<Vec<String>>);

    impl Asked {
        fn ask(&self, what: impl Into<String>) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(what.into());
        }
        fn taken(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl Controls for Asked {
        fn play(&self) {
            self.ask("play");
        }
        fn pause(&self) {
            self.ask("pause");
        }
        fn toggle(&self) {
            self.ask("toggle");
        }
        fn next(&self) {
            self.ask("next");
        }
        fn previous(&self) {
            self.ask("previous");
        }
        fn seek(&self, _: i64) {}
        fn now(&self) -> Now {
            Now::default()
        }
    }

    impl Window for Asked {
        fn show(&self, activation: Option<String>) {
            self.ask(format!("show {activation:?}"));
        }
        fn toggle(&self, activation: Option<String>) {
            self.ask(format!("toggle window {activation:?}"));
        }
        fn quit(&self) {
            self.ask("quit");
        }
    }

    fn words() -> TrayWords {
        TrayWords { show: "Show nori".into(), play_pause: "Play/Pause".into(), next: "Next".into(), previous: "Previous".into(), quit: "Quit".into() }
    }

    /// The tray served over a socket pair, the client on its other end, and what reached the app.
    fn served() -> (Tray, Connection, Arc<Asked>) {
        let (server, client) = UnixStream::pair().unwrap();
        let guid = Guid::generate();
        let asked = Arc::new(Asked::default());
        let reach = asked.clone();
        let tray = std::thread::spawn(move || {
            let builder = Builder::async_io_unix_stream(server).server(guid).unwrap().p2p();
            Tray::start(builder, reach.clone(), reach, TrayIcon { name: "dev.nori.test".into(), rgba: vec![1, 2, 3, 4], side: 1 }, words()).unwrap()
        });
        let client = block_on(Builder::async_io_unix_stream(client).p2p().build()).unwrap();
        (tray.join().unwrap(), client, asked)
    }

    fn call<B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType>(client: &Connection, path: &str, interface: &str, method: &str, body: &B) -> zbus::Message {
        block_on(client.call_method(None::<BusName>, path, Some(interface), method, body)).unwrap()
    }

    fn get(client: &Connection, path: &str, interface: &str, property: &str) -> OwnedValue {
        call(client, path, "org.freedesktop.DBus.Properties", "Get", &(interface, property)).body().deserialize().unwrap()
    }

    #[test]
    fn the_menu_lists_its_items_in_the_apps_words() {
        let (_tray, client, _) = served();
        let (_, (root, _, children)): (u32, Layout) = call(&client, MENU, "com.canonical.dbusmenu", "GetLayout", &(0i32, -1i32, Vec::<String>::new())).body().deserialize().unwrap();
        assert_eq!(root, 0);
        let items: Vec<(i32, String)> = children
            .into_iter()
            .map(|child| {
                let (id, mut properties, _): Layout = child.try_into().unwrap();
                let shown = match properties.remove("label") {
                    Some(label) => String::try_from(label).unwrap(),
                    None => format!("<{}>", String::try_from(properties.remove("type").unwrap()).unwrap()),
                };
                (id, shown)
            })
            .collect();
        let expected = [(1, "Show nori"), (2, "<separator>"), (3, "Play/Pause"), (4, "Next"), (5, "Previous"), (6, "<separator>"), (7, "Quit")];
        assert_eq!(items, expected.map(|(id, s)| (id, s.to_string())));
    }

    #[test]
    fn clicks_reach_the_window_and_the_controls() {
        let (_tray, client, asked) = served();
        for id in [1i32, 3, 4, 5, 7, 2, 99] {
            call(&client, MENU, "com.canonical.dbusmenu", "Event", &(id, "clicked", Value::from(0i32), 0u32));
        }
        call(&client, MENU, "com.canonical.dbusmenu", "Event", &(4i32, "hovered", Value::from(0i32), 0u32));
        assert_eq!(asked.taken(), ["show None", "toggle", "next", "previous", "quit"]);
        let unknown: Vec<i32> = call(&client, MENU, "com.canonical.dbusmenu", "EventGroup", &vec![(4i32, "clicked", Value::from(0i32), 0u32), (42i32, "clicked", Value::from(0i32), 0u32)]).body().deserialize().unwrap();
        assert_eq!((unknown, asked.taken()), (vec![42], vec!["next".to_string()]));

        call(&client, ITEM, "org.kde.StatusNotifierItem", "Activate", &(0i32, 0i32));
        call(&client, ITEM, "org.kde.StatusNotifierItem", "ProvideXdgActivationToken", &"from the panel");
        call(&client, ITEM, "org.kde.StatusNotifierItem", "Activate", &(0i32, 0i32));
        call(&client, ITEM, "org.kde.StatusNotifierItem", "SecondaryActivate", &(0i32, 0i32));
        assert_eq!(asked.taken(), ["toggle window None", "toggle window Some(\"from the panel\")", "toggle"]);
    }

    /// A watcher drops an item whose connection closed.
    #[test]
    fn the_tray_gone_closes_its_connection() {
        let (tray, client, _) = served();
        drop(tray);
        let asked = block_on(client.call_method(None::<BusName>, ITEM, Some("org.freedesktop.DBus.Properties"), "Get", &("org.kde.StatusNotifierItem", "Id")));
        assert!(asked.is_err(), "the item still answers");
    }

    #[test]
    fn the_item_shows_the_apps_icon_and_menu() {
        let (_tray, client, _) = served();
        let item = |p| get(&client, ITEM, "org.kde.StatusNotifierItem", p);
        assert_eq!(String::try_from(item("IconName")).unwrap(), "dev.nori.test");
        assert_eq!(OwnedObjectPath::try_from(item("Menu")).unwrap().as_str(), MENU);
        let pixmaps: Vec<(i32, i32, Vec<u8>)> = item("IconPixmap").try_into().unwrap();
        assert_eq!(pixmaps, [(1, 1, vec![4, 1, 2, 3])], "ARGB");
    }
}
