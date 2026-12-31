//! The places in nori's screens plugins fill: the player's sleeve and the lines under its output, the menus of
//! songs and collections, a song's info and the devices sheet.

use std::path::Path;

use nori_core::transport::block_on;
use nori_core::{Album, Artist, ItemKey, Playlist, Song};
use nori_plugins::{menu_entry_shown, Artwork, ItemKind, Items, MenuEntry};
use serde::Deserialize;
use serde_json::{json, Value};

use super::loops::{bring, Loop, TIMEOUT_MS};
use super::plugins::{card_json, Plugged};
use super::{open, Answer, Failed};
use crate::pages::{list_song, ItemRef};

/// What a menu is of: song `index` of the kept list `list`, or a collection by its item's `ref`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Thing {
    Song { list: u64, index: usize },
    Album { id: String, external: bool },
    Artist { id: String, external: bool },
    Playlist { id: String },
}

impl Thing {
    fn kind(&self) -> ItemKind {
        match self {
            Thing::Song { .. } => ItemKind::Song,
            Thing::Album { .. } => ItemKind::Album,
            Thing::Artist { .. } => ItemKind::Artist,
            Thing::Playlist { .. } => ItemKind::Playlist,
        }
    }

    /// The item as far as it is known without its record: enough to tell which entries show on it.
    fn named(&self) -> Option<Items> {
        Some(match self {
            Thing::Song { list, index } => Items::Songs(vec![list_song(*list, *index)?]),
            Thing::Album { id, external } => {
                let it = ItemRef::taken(id);
                Items::Albums(vec![Album { id: it.id, source: it.source, is_external: *external, ..Default::default() }])
            }
            Thing::Artist { id, external } => {
                let it = ItemRef::taken(id);
                Items::Artists(vec![Artist { id: it.id, source: it.source, is_external: *external, ..Default::default() }])
            }
            Thing::Playlist { id } => {
                let it = ItemRef::taken(id);
                Items::Playlists(vec![Playlist { id: it.id, source: it.source, mixed: it.mixed, ..Default::default() }])
            }
        })
    }

    /// The item with its record, as the plugin is handed it: the one stored, else its source's. Blocks.
    fn whole(&self) -> Result<Items, Failed> {
        use nori_core::cache_policy::{Page, Read};
        if let Thing::Song { .. } = self {
            return self.named().ok_or_else(gone);
        }
        let client = open(|s| s.client.clone())?;
        let mut found = None;
        let mut take = |p: Page| match p {
            Page::AlbumPage { v } => found = Some(Items::Albums(vec![v.album])),
            Page::ArtistPage { v } => found = Some(Items::Artists(vec![v.artist])),
            Page::PlaylistPage { v } => found = Some(Items::Playlists(vec![v.playlist])),
            _ => {}
        };
        match self {
            Thing::Song { .. } => {}
            Thing::Album { id, .. } => {
                let it = ItemRef::taken(id);
                nori_host::session::read_pages_in(&client, it.source, Read::AlbumById { id: it.id }, &mut take)?;
            }
            Thing::Artist { id, .. } => {
                let it = ItemRef::taken(id);
                block_on(client.read_each_artist(it.source, it.id, &mut take))?;
            }
            Thing::Playlist { id } => {
                let it = ItemRef::taken(id);
                block_on(client.read_each_playlist(it.id.clone(), it.at(), &mut take))?;
            }
        }
        found.or_else(|| self.named()).ok_or_else(gone)
    }
}

fn gone() -> Failed {
    Failed::Refused("gone".into(), None)
}

/// Keep only the key and listed rating when handing the item to a plugin.
fn rated(items: &Items) -> Option<(String, u8)> {
    match items {
        Items::Songs(v) => v.first().map(|s| (s.id.clone(), s.user_rating)),
        Items::Albums(v) => v.first().map(|a| (a.id.clone(), a.user_rating)),
        _ => None,
    }
}

fn rating((id, listed): (String, u8)) -> u8 {
    open(|s| s.core.item_rating(id, listed)).unwrap_or(listed)
}

fn entries(p: &Plugged, thing: &Thing, lang: String) -> Vec<MenuEntry> {
    let Some(items) = thing.named() else { return Vec::new() };
    let subsonic = open(|s| s.rules().subsonic).unwrap_or(false);
    p.host.menu_entries(thing.kind(), lang).into_iter().filter(|e| menu_entry_shown(e, &items, subsonic)).collect()
}

/// The entries plugins add to the menu of `thing`: `{plugin, action, label, glyph, steps, now}`, `steps` over 0 for
/// a scale on its row, standing at `now`.
pub(super) fn menu(p: &Plugged, thing: &Thing, lang: String) -> Answer {
    let all = entries(p, thing, lang);
    // A scale stands where the item's record says: read only for one.
    let now = if all.iter().any(|e| e.scale > 0) { rated(&thing.whole()?).map_or(0, rating) } else { 0 };
    Ok(all.iter().map(|e| json!({ "plugin": e.plugin, "action": e.action, "label": e.label, "glyph": format!("{:?}", e.glyph), "steps": e.scale, "now": now })).collect::<Vec<_>>().into())
}

/// Runs `plugin`'s `action` on `thing`, a scale's with the step picked (`to`, 0 none); where the scale stands after.
pub(super) fn run(p: &Plugged, thing: &Thing, plugin: &str, action: &str, to: Option<u8>) -> Answer {
    let mut entry = entries(p, thing, "en".into()).into_iter().find(|e| e.plugin == plugin && e.action == action).ok_or_else(gone)?;
    if let Some(step) = to {
        entry.action = format!("{action}:{step}");
    }
    let items = thing.whole()?;
    let item = rated(&items);
    block_on(p.host.run_menu(entry, items)).map_err(|e| Failed::Refused(format!("{e:?}"), None))?;
    Ok(item.map_or(0, rating).into())
}

/// The lines plugins add to the info of song `index` of list `list`: `[{name, lines: [{words, link}]}]`.
pub(super) fn info(p: &Plugged, list: u64, index: usize, lang: String) -> Answer {
    let mut song = list_song(list, index).ok_or_else(gone)?;
    song.user_rating = rating((song.id.clone(), song.user_rating));
    let line = |l: &nori_plugins::InfoLine| json!({ "words": l.words, "link": l.link });
    Ok(block_on(p.host.song_info(song, lang)).iter().map(|g| json!({ "name": g.name, "lines": g.lines.iter().map(line).collect::<Vec<_>>() })).collect::<Vec<_>>().into())
}

/// Song `key` of the queue.
fn queued(key: &str) -> Result<Song, Failed> {
    open(|s| s.core.session.song(&ItemKey::from_text(key)))?.ok_or_else(gone)
}

/// The sleeve a plugin gives song `key`, null for nori's own: `{looping, url, poster}`.
pub(super) fn artwork(p: &Plugged, key: &str) -> Answer {
    let found = block_on(p.host.artwork(queued(key)?));
    let shown = found.as_ref().map_or(Value::Null, |a| json!({ "looping": a.looping, "url": a.url, "poster": a.poster }));
    super::plugins::keep_artwork(p, key, found);
    Ok(shown)
}

/// The loop at `url`, song `key`'s: `{file}` kept on this device, or `{stream}`. One its address refuses is told to
/// its plugin, which may look it up again.
pub(super) fn looping(p: &Plugged, dir: &Path, key: &str, url: &str) -> Answer {
    let net = open(|s| s.client.transport())?;
    let get = |url: &str| match block_on(net.get(url.into(), TIMEOUT_MS)) {
        Ok(r) if (200..300).contains(&r.status) => Ok(r.body),
        Ok(r) => Err(Some(r.status)),
        Err(_) => Err(None),
    };
    match bring(&dir.join("loops"), &get, url) {
        Ok(Loop::File(file)) => Ok(json!({ "file": file })),
        Ok(Loop::Stream(url)) => Ok(json!({ "stream": url })),
        Err(status) => {
            if let (Some(status), Some(artwork), Ok(song)) = (status, super::plugins::kept_artwork(p, key).filter(|a: &Artwork| a.url == url), queued(key)) {
                p.host.artwork_failed(artwork, song, status);
            }
            Err(Failed::Refused("gone".into(), status.map(|s| s.to_string())))
        }
    }
}

pub(super) fn devices(p: &Plugged, lang: String) -> Value {
    p.host.device_cards(lang).iter().map(|c| card_json(c, Some(&p.told))).collect::<Vec<_>>().into()
}
