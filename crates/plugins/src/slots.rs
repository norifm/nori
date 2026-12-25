//! The places in nori's screens plugins fill, as a client asks for them: the actions a plugin adds to
//! its menus, lines in a song's info, the player's sleeve, a line under the player's output, and the
//! rows it shows on the devices sheet ("Playing on"), shelves on Home and groups in Search. nori draws
//! them all; a plugin only answers. Each asks only the enabled plugins whose manifest names that place, in
//! their order, and never makes one's instance before a screen asks.

use nori_model::{is_provider_id, Album, Artist, Playlist, Song};

use crate::convert::{album_out, artist_out, playlist_out, song_out};
use crate::manifest::{Glyph, ItemKind, Manifest, Permission, Place};
use crate::runtime::points::slots as w;
use crate::runtime::{types as t, Exports};
use crate::session::{item_in, Found};
use crate::view::PluginCard;
use crate::{CallResult, Plugins, Store};

/// An action a plugin adds to the menus of an item kind.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MenuEntry {
    pub plugin: String,
    pub action: String,
    /// In the plugin's words.
    pub label: String,
    pub glyph: Glyph,
    /// 0 for a plain action button, or 1..=5 for an inline scale on the row.
    pub scale: u8,
    /// Requires a Subsonic server account (hidden on other profiles and external items).
    pub subsonic: bool,
}

/// The items a menu action runs on.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Items {
    Songs(Vec<Song>),
    Albums(Vec<Album>),
    Artists(Vec<Artist>),
    Playlists(Vec<Playlist>),
}

impl Items {
    /// Their ids, each with the source it came from: a group's plugin calls about one go to its member.
    fn subjects(&self) -> Vec<(String, Option<String>)> {
        match self {
            Items::Songs(v) => v.iter().map(|s| (s.id.clone(), s.source.clone())).collect(),
            Items::Albums(v) => v.iter().map(|a| (a.id.clone(), a.source.clone())).collect(),
            Items::Artists(v) => v.iter().map(|a| (a.id.clone(), a.source.clone())).collect(),
            Items::Playlists(v) => v.iter().map(|p| (p.id.clone(), p.source.clone())).collect(),
        }
    }

    /// Whether any of them is a provider's rather than the account's.
    fn any_from_provider(&self) -> bool {
        match self {
            Items::Songs(v) => v.iter().any(Song::is_provider),
            Items::Albums(v) => v.iter().any(Album::is_provider),
            Items::Artists(v) => v.iter().any(Artist::is_provider),
            Items::Playlists(v) => v.iter().any(|p| is_provider_id(&p.id)),
        }
    }
}

/// Whether `entry` shows on the menu of `items` on a profile with a Subsonic account (`account`) or
/// without: an action of a plugin that may call the Subsonic API shows only on the account's own items.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn menu_entry_shown(entry: &MenuEntry, items: &Items, account: bool) -> bool {
    !entry.subsonic || (account && !items.any_from_provider())
}

/// Why a plugin menu action could not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error), uniffi::export(Display))]
pub enum MenuError {
    Unavailable,
    ActionFailed,
}

impl std::fmt::Display for MenuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "The plugin is unavailable",
            Self::ActionFailed => "The plugin could not complete the menu action",
        })
    }
}

impl std::error::Error for MenuError {}

/// A plugin's lines in a song's info.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct InfoGroup {
    pub plugin: String,
    /// The plugin's name, over its lines.
    pub name: String,
    pub lines: Vec<InfoLine>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct InfoLine {
    pub words: String,
    pub link: Option<String>,
}

/// The player's sleeve from a plugin.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Artwork {
    pub plugin: String,
    /// A muted looping video (HLS or MP4) when true, else a still image.
    pub looping: bool,
    pub url: String,
    /// A loop's first frame: an image URL with `{size}` where the pixels go.
    pub poster: Option<String>,
}

/// A shelf a plugin puts on Home ([`Plugins::shelf`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ShelfEntry {
    pub plugin: String,
    pub id: String,
    /// In the plugin's words.
    pub title: String,
    /// The plugin may call the Subsonic API: what it gives is the account's.
    pub subsonic: bool,
}

/// A plugin's group in Search ([`Plugins::search_slot`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchEntry {
    pub plugin: String,
    /// The plugin's name, over its results.
    pub name: String,
    /// The plugin may call the Subsonic API: what it gives is the account's.
    pub subsonic: bool,
}

impl Plugins {
    /// The items on plugin `plugin`'s shelf `id`, in its order. None when it doesn't run, has no such shelf
    /// or its call failed: what was shown before may stay, where an empty shelf goes.
    ///
    /// Dropped before its answer, the call is given up as [`Plugins::search_slot`]'s is.
    pub async fn shelf(&self, plugin: &str, id: &str) -> Option<Vec<Found>> {
        let asked = id.to_string();
        self.items(plugin, |m| m.shelves.iter().any(|s| s == id), move |s, p| p.nori_plugin_slots().call_shelf(s, &asked)).await
    }

    /// What plugin `plugin` finds for `query`, in its order. None when it doesn't run, fills no group in
    /// Search or its call failed.
    ///
    /// Drop the future to give the call up, as the next keystroke does: one still waiting its turn never
    /// runs, and one begun has its requests dropped and starts no more, so the plugin answers the next.
    pub async fn search_slot(&self, plugin: &str, query: &str) -> Option<Vec<Found>> {
        let query = query.to_string();
        self.items(plugin, |m| m.places.contains(&Place::Search), move |s, p| p.nori_plugin_slots().call_search(s, &query)).await
    }

    /// The items `f` asks plugin `plugin` for, if its manifest `declares` them: else it isn't started.
    async fn items(&self, plugin: &str, declares: impl Fn(&Manifest) -> bool, f: impl FnOnce(&mut Store, &Exports) -> CallResult<Vec<t::Item>> + Send + 'static) -> Option<Vec<Found>> {
        if !self.running().iter().any(|i| i.manifest.id == plugin && i.manifest.extends("slots") && declares(&i.manifest)) {
            return None;
        }
        let w = self.worker(plugin)?;
        let items = w.call(move |s, p| {
            s.data_mut().only_reads = true;
            let items = f(&mut *s, p);
            s.data_mut().only_reads = false;
            items
        });
        Some(items.await?.into_iter().map(item_in).collect())
    }

    /// The running plugins that fill `place`, in their order.
    fn filling(&self, place: Place) -> Vec<String> {
        self.running().into_iter().filter(|i| i.manifest.extends("slots") && i.manifest.places.contains(&place)).map(|i| i.manifest.id.clone()).collect()
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The actions plugins add to the menus of `kind`, in `lang`: from their manifests, with no call.
    pub fn menu_entries(&self, kind: ItemKind, lang: String) -> Vec<MenuEntry> {
        self.running()
            .into_iter()
            .filter(|i| i.manifest.extends("slots"))
            .flat_map(|i| {
                let words = crate::view::words(&self.folder(&i.manifest.id), &lang);
                let subsonic = i.manifest.may(Permission::Subsonic);
                i.manifest
                    .menu
                    .iter()
                    .filter(|a| a.kinds.contains(&kind))
                    .map(|a| MenuEntry { plugin: i.manifest.id.clone(), action: a.id.clone(), label: words.get(&a.id).cloned().unwrap_or_else(|| a.id.clone()), glyph: a.glyph, scale: a.scale, subsonic })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The shelves plugins put on Home, in `lang`: from their manifests, with no call.
    pub fn shelf_entries(&self, lang: String) -> Vec<ShelfEntry> {
        self.running()
            .into_iter()
            .filter(|i| i.manifest.puts_shelves())
            .flat_map(|i| {
                let words = crate::view::words(&self.folder(&i.manifest.id), &lang);
                let subsonic = i.manifest.may(Permission::Subsonic);
                i.manifest.shelves.iter().map(|id| ShelfEntry { plugin: i.manifest.id.clone(), id: id.clone(), title: words.get(id).unwrap_or(id).clone(), subsonic }).collect::<Vec<_>>()
            })
            .collect()
    }

    /// The plugins with a group in Search, in `lang`: from their manifests, with no call.
    pub fn search_entries(&self, lang: String) -> Vec<SearchEntry> {
        self.running()
            .into_iter()
            .filter(|i| i.manifest.extends("slots") && i.manifest.places.contains(&Place::Search))
            .map(|i| {
                let plugin = i.manifest.id.clone();
                let name = crate::view::words(&self.folder(&plugin), &lang).remove("name").unwrap_or_else(|| plugin.clone());
                SearchEntry { plugin, name, subsonic: i.manifest.may(Permission::Subsonic) }
            })
            .collect()
    }

    /// Runs `entry`'s action on `items`.
    pub async fn run_menu(&self, entry: MenuEntry, items: Items) -> Result<(), MenuError> {
        let w = self.worker(&entry.plugin).ok_or(MenuError::Unavailable)?;
        let subjects = items.subjects();
        let items: Vec<t::Item> = match items {
            Items::Songs(v) => v.iter().map(|s| t::Item::Song(song_out(s))).collect(),
            Items::Albums(v) => v.iter().map(|a| t::Item::Album(album_out(a))).collect(),
            Items::Artists(v) => v.iter().map(|a| t::Item::Artist(artist_out(a))).collect(),
            Items::Playlists(v) => v.iter().map(|p| t::Item::Playlist(playlist_out(p))).collect(),
        };
        w.call(move |s, p| {
            s.data_mut().subjects = subjects;
            let done = p.nori_plugin_slots().call_menu(&mut *s, &entry.action, &items);
            s.data_mut().subjects.clear();
            done
        })
        .await
        .ok_or(MenuError::ActionFailed)
    }

    /// The lines plugins add to `song`'s info, each plugin's under its name in `lang`.
    pub async fn song_info(&self, song: Song, lang: String) -> Vec<InfoGroup> {
        let mut out = Vec::new();
        for id in self.filling(Place::SongInfo) {
            let Some(w) = self.worker(&id) else { continue };
            let s = song_out(&song);
            let lines = w.call(move |st, p| p.nori_plugin_slots().call_song_info(st, &s)).await.unwrap_or_default();
            if !lines.is_empty() {
                let name = crate::view::words(&self.folder(&id), &lang).remove("name").unwrap_or_else(|| id.clone());
                out.push(InfoGroup { plugin: id, name, lines: lines.into_iter().map(|l| InfoLine { words: l.words, link: l.link }).collect() });
            }
        }
        out
    }

    /// The player's sleeve for `song` from the first plugin that has one; None keeps nori's cover.
    pub async fn artwork(&self, song: Song) -> Option<Artwork> {
        for id in self.filling(Place::Artwork) {
            let Some(w) = self.worker(&id) else { continue };
            let s = song_out(&song);
            if let Some(sleeve) = w.call(move |st, p| p.nori_plugin_slots().call_artwork(st, &s)).await.flatten() {
                return Some(match sleeve {
                    w::Sleeve::Still(url) => Artwork { plugin: id, looping: false, url, poster: None },
                    w::Sleeve::Loop(m) => Artwork { plugin: id, looping: true, url: m.video, poster: m.poster },
                });
            }
        }
        None
    }

    /// `artwork`'s address answered HTTP `status`: its plugin may look it up again.
    pub fn artwork_failed(&self, artwork: Artwork, song: Song, status: u16) {
        if let Some(w) = self.worker(&artwork.plugin) {
            let s = song_out(&song);
            w.post(move |st, p| p.nori_plugin_slots().call_artwork_failed(st, &s, status));
        }
    }

    /// The lines plugins say under the player's output row.
    pub async fn player_status(&self) -> Vec<String> {
        let mut out = Vec::new();
        for id in self.filling(Place::PlayerStatus) {
            let Some(w) = self.worker(&id) else { continue };
            out.extend(w.call(|s, p| p.nori_plugin_slots().call_player_status(s)).await.flatten());
        }
        out
    }

    /// The plugins whose rows show on the devices sheet ("Playing on") too, in `lang`. Nothing is called
    /// there, so it takes no slots.
    pub fn device_cards(&self, lang: String) -> Vec<PluginCard> {
        let shown: Vec<String> = self.running().into_iter().filter(|i| i.manifest.places.contains(&Place::Devices)).map(|i| i.manifest.id.clone()).collect();
        self.cards(lang).into_iter().filter(|c| shown.contains(&c.id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fixture, FIXTURE};

    /// What a plugin puts on Home and in Search is read from its manifest, and one asked for what it
    /// doesn't declare isn't started.
    #[test]
    fn only_a_declared_shelf_or_search_starts_a_plugin() {
        for (features, declares) in [("", false), ("companion", true)] {
            let root = nori_testdir::TempDir::new("plugins-slots-idle");
            let plugins = crate::open(root.path().to_path_buf(), nori_settings::settings_store::Settings::new(), std::sync::Arc::new(crate::testing::Quiet));
            plugins.install(&fixture(features)).unwrap();
            // Its lifecycle started it.
            plugins.stop(FIXTURE);
            let idle = || crate::held(&plugins.workers).is_empty();
            assert_eq!((plugins.shelf_entries("en".into()).is_empty(), plugins.search_entries("en".into()).is_empty()), (!declares, !declares));
            assert_eq!(nori_tasks::block_on(plugins.shelf(FIXTURE, "undeclared")), None);
            assert!(idle(), "{features}: no worker for its entries, or a shelf it hasn't");
            assert_eq!(nori_tasks::block_on(plugins.search_slot(FIXTURE, "none")).is_some(), declares);
            assert_eq!(idle(), !declares, "{features}");
        }
    }

    #[test]
    fn a_subsonic_action_shows_only_on_the_accounts_own_items() {
        let entry = |subsonic| MenuEntry { plugin: "p".into(), action: "rate".into(), label: "Rate".into(), glyph: Glyph::Sparkle, scale: 5, subsonic };
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        let own = Items::Songs(vec![song("s1")]);
        let cases = [
            (entry(true), own.clone(), true, true),
            (entry(true), own.clone(), false, false),
            (entry(true), Items::Songs(vec![song("ext-1")]), true, false),
            (entry(true), Items::Songs(vec![Song { is_external: true, ..song("s2") }]), true, false),
            (entry(true), Items::Albums(vec![Album { id: "ext-a".into(), ..Default::default() }]), true, false),
            (entry(true), Items::Artists(vec![Artist { is_external: true, ..Default::default() }]), true, false),
            (entry(true), Items::Playlists(vec![Playlist { id: "pl-deezer-1".into(), ..Default::default() }]), true, false),
            (entry(true), Items::Playlists(vec![Playlist { id: "7".into(), ..Default::default() }]), true, true),
            (entry(false), Items::Songs(vec![song("ext-1")]), false, true),
        ];
        for (entry, items, account, shown) in cases {
            assert_eq!(menu_entry_shown(&entry, &items, account), shown, "{items:?} account {account}");
        }
    }
}
