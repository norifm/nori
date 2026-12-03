//! The macOS menu bar (muda), in the app's language as it starts. No Edit menu: ⌘C/⌘V reach the text fields as keys. Items run actions
//! registered by id ([`MenuBar::action`]).

use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
pub struct MenuBar {
    actions: RefCell<HashMap<String, Box<dyn Fn()>>>,
    #[cfg(target_os = "macos")]
    menu: RefCell<Option<muda::Menu>>,
}

impl MenuBar {
    pub fn action(&self, id: &str, f: impl Fn() + 'static) {
        self.actions.borrow_mut().insert(id.to_string(), Box::new(f));
    }

    /// Installs the menu bar once the app runs; later calls do nothing.
    #[cfg(target_os = "macos")]
    pub fn install(&self) {
        use crate::i18n_gen::tr;
        use muda::{accelerator::Accelerator, AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
        if self.menu.borrow().is_some() {
            return;
        }
        let item = |id: &str, title: &str, keys: Option<&str>| MenuItem::with_id(id, title, true, keys.and_then(|k| k.parse::<Accelerator>().ok()));
        let app = Submenu::with_items(
            "nori",
            true,
            &[
                &PredefinedMenuItem::about(Some(tr("About nori")), Some(AboutMetadata {
                    name: Some("nori".into()),
                    version: Some(env!("CARGO_PKG_VERSION").into()),
                    icon: crate::icon::rgba().and_then(|px| muda::Icon::from_rgba(px, crate::icon::SIDE, crate::icon::SIDE).ok()),
                    comments: Some(tr("A beautiful, fast music player.").into()),
                    website: Some("https://norifm.com".into()),
                    website_label: Some("norifm.com".into()),
                    ..Default::default()
                })),
                &PredefinedMenuItem::separator(),
                &item("settings", tr("Settings…"), Some("CmdOrCtrl+Comma")),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::services(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(None),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(None),
            ],
        );
        let controls = Submenu::with_items(
            tr("Controls"),
            true,
            &[
                &item("toggle", tr("Play/Pause"), None),
                &item("next", tr("Next"), Some("CmdOrCtrl+Right")),
                &item("previous", tr("Previous"), Some("CmdOrCtrl+Left")),
                &PredefinedMenuItem::separator(),
                &item("shuffle", tr("Shuffle"), None),
                &item("repeat", tr("Repeat"), None),
                &PredefinedMenuItem::separator(),
                &item("join-jam", tr("Join a Jam…"), None),
            ],
        );
        let view = Submenu::with_items(
            tr("View"),
            true,
            &[
                &item("home", tr("Home"), Some("CmdOrCtrl+1")),
                &item("albums", tr("Albums"), Some("CmdOrCtrl+2")),
                &item("artists", tr("Artists"), Some("CmdOrCtrl+3")),
                &item("songs", tr("Songs"), Some("CmdOrCtrl+4")),
                &item("search", tr("Search"), Some("CmdOrCtrl+F")),
                &PredefinedMenuItem::separator(),
                &item("queue", tr("Playing Next"), Some("CmdOrCtrl+U")),
                &item("lyrics", tr("Lyrics"), Some("CmdOrCtrl+L")),
                &item("full", tr("Now Playing"), Some("CmdOrCtrl+Shift+F")),
            ],
        );
        let window = Submenu::with_items(tr("Window"), true, &[&PredefinedMenuItem::minimize(None), &PredefinedMenuItem::maximize(None), &PredefinedMenuItem::close_window(None)]);
        let (Ok(app), Ok(controls), Ok(view), Ok(window)) = (app, controls, view, window) else { return };
        let menu = Menu::new();
        if menu.append_items(&[&app, &controls, &view, &window]).is_err() {
            return;
        }
        menu.init_for_nsapp();
        crate::icon::dock();
        window.set_as_windows_menu_for_nsapp();
        *self.menu.borrow_mut() = Some(menu);
    }

    #[cfg(not(target_os = "macos"))]
    pub fn install(&self) {}

    /// Runs the actions of items chosen since the last poll.
    pub fn poll(&self) {
        #[cfg(target_os = "macos")]
        while let Ok(e) = muda::MenuEvent::receiver().try_recv() {
            if let Some(f) = self.actions.borrow().get(e.id().as_ref()) {
                f();
            }
        }
    }
}
