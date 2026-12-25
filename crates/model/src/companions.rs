//! What plugins add to the open profile's own screens: their shelves on Home and their groups in Search.
//! Implemented by whatever runs a client's plugins (the plugin host; the page, on the web); the core holds
//! it as a trait object, so it never depends on it.

use serde::{Deserialize, Serialize};

use crate::deciders::Later;

/// What an item a plugin names is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Song,
    Album,
    Artist,
    Playlist,
}

/// The items a plugin answers with, in its order, by all that is taken of them: kind and id. None when it
/// doesn't run, adds no such thing or its call failed.
pub type Named = Option<Vec<(Kind, String)>>;

/// A shelf a plugin puts on Home.
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfEntry {
    pub plugin: String,
    pub id: String,
    /// In the plugin's words.
    pub title: String,
    /// The plugin may call the Subsonic API: what it gives is the account's.
    pub subsonic: bool,
}

/// A plugin's group in Search.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchEntry {
    pub plugin: String,
    /// The plugin's name, over its results.
    pub name: String,
    /// The plugin may call the Subsonic API: what it gives is the account's.
    pub subsonic: bool,
}

/// The plugins that add to Home and Search. The entries are read from their manifests, with no call; of a
/// call, dropping the future gives it up.
pub trait Companions: Send + Sync {
    /// The shelves the running plugins put on Home, in their order and in `lang`.
    fn shelf_entries(&self, lang: &str) -> Vec<ShelfEntry>;
    /// The running plugins with a group in Search, in their order and in `lang`.
    fn search_entries(&self, lang: &str) -> Vec<SearchEntry>;
    /// The ids of the plugins installed, running or not.
    fn installed(&self) -> Vec<String>;
    /// Moves each time what plugins put on Home does.
    fn home_rev(&self) -> u64;
    /// The items on `plugin`'s shelf `id`.
    fn shelf(&self, plugin: &str, id: &str) -> Later<Named>;
    /// What `plugin` finds for `query`.
    fn search(&self, plugin: &str, query: &str) -> Later<Named>;
}
