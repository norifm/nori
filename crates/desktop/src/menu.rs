//! The macOS menu bar (muda), in the app's language as it starts. No Edit menu: ⌘C/⌘V reach the text fields as keys. Items run actions
//! registered by id ([`MenuBar::action`]); a shortcut's item takes its chord from the table in keys.rs.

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

    /// The id of the item that runs shortcut `a`.
    pub fn id(a: crate::keys::Action) -> String {
        format!("{a:?}")
    }

    /// Installs the menu bar once the app runs; later calls do nothing.
    #[cfg(target_os = "macos")]
    pub fn install(&self) {
        use crate::i18n_gen::tr;
        use muda::{accelerator::Accelerator, AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
        if self.menu.borrow().is_some() {
            return;
        }
        use crate::keys::{self, Action};
        let item = |id: &str, title: &str, keys: Option<&str>| MenuItem::with_id(id, title, true, keys.and_then(|k| k.parse::<Accelerator>().ok()));
        // An item for a shortcut: its chord is the table's (keys.rs), its id the action's (`MenuBar::id`).
        let shortcut = |a: Action, title: &str| item(&Self::id(a), title, keys::accelerator(a).as_deref());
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
                &shortcut(Action::Settings, tr("Settings…")),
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
                // Space has no item chord: it would take the space bar from the text fields.
                &item(&Self::id(Action::TogglePlay), tr("Play/Pause"), None),
                &shortcut(Action::Next, tr("Next")),
                &shortcut(Action::Previous, tr("Previous")),
                &PredefinedMenuItem::separator(),
                &shortcut(Action::VolumeUp, tr("Volume up")),
                &shortcut(Action::VolumeDown, tr("Volume down")),
                &PredefinedMenuItem::separator(),
                &item("shuffle", tr("Shuffle"), None),
                &item("repeat", tr("Repeat"), None),
                &PredefinedMenuItem::separator(),
                &item("join-jam", tr("Join a Jam…"), None),
            ],
        );
        // keys::GO's sections, ⌘1 … ⌘0.
        let sections = [tr("Home"), tr("All"), tr("Albums"), tr("Artists"), tr("Songs"), tr("Playlists"), tr("Genres"), tr("Decades"), tr("Folders"), tr("Favorites")];
        let sections: Vec<MenuItem> = sections.iter().enumerate().map(|(i, title)| shortcut(Action::Go(i as u8), title)).collect();
        let mut view: Vec<&dyn muda::IsMenuItem> = sections.iter().map(|i| i as &dyn muda::IsMenuItem).collect();
        let (search, back, forward) = (shortcut(Action::Search, tr("Search")), shortcut(Action::Back, tr("Back")), shortcut(Action::Forward, tr("Forward")));
        let (queue, lyrics, devices) = (shortcut(Action::Queue, tr("Playing Next")), shortcut(Action::Lyrics, tr("Lyrics")), shortcut(Action::Devices, tr("Devices")));
        let full = shortcut(Action::NowPlaying, tr("Now Playing"));
        let (gap, gap2, gap3) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
        view.extend([&search as &dyn muda::IsMenuItem, &gap, &back, &forward, &gap2, &queue, &lyrics, &devices, &full, &gap3]);
        let view = Submenu::with_items(tr("View"), true, &view);
        let help = Submenu::with_items(tr("Help"), true, &[&shortcut(Action::Shortcuts, tr("Keyboard shortcuts"))]);
        let window = Submenu::with_items(tr("Window"), true, &[&PredefinedMenuItem::minimize(None), &PredefinedMenuItem::maximize(None), &PredefinedMenuItem::close_window(None)]);
        let (Ok(app), Ok(controls), Ok(view), Ok(window), Ok(help)) = (app, controls, view, window, help) else { return };
        let menu = Menu::new();
        if menu.append_items(&[&app, &controls, &view, &window, &help]).is_err() {
            return;
        }
        menu.init_for_nsapp();
        crate::icon::dock();
        window.set_as_windows_menu_for_nsapp();
        help.set_as_help_menu_for_nsapp();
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
