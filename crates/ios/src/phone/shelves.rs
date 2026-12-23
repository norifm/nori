//! What the shelves on the home screen show: the day's mixes, and albums drawn at random.

use nori_core::transport::block_on;
use serde_json::{json, Value};

use super::{Answer, Failed};
use crate::pages::{album_json, mix_json, playlist_json};
use crate::session::server;

/// "For you" as Home's row has it: favorites and the mixes from what this device keeps, each with its tile's
/// colors (`mix_tile_colours`), or what the source's own Home features.
pub(super) fn mixes() -> Answer {
    let (client, core) = server().ok_or(Failed::Closed)?;
    if core.rules().feed {
        return Ok(block_on(client.featured_playlists())?.iter().map(playlist_json).collect());
    }
    let tiles = client.home_kept(Vec::new(), true)?.mixes;
    Ok(tiles.iter().map(|t| {
        let mut v = mix_json(t);
        v["tile"] = json!(nori_core::mixes::board::mix_tile_colours(t.id.clone()));
        v["favorites"] = json!(t.favourites);
        v
    }).collect())
}

/// `limit` albums at random, or what the source's own Home features.
pub(super) fn albums(limit: u32) -> Answer {
    let (client, _) = server().ok_or(Failed::Closed)?;
    Ok(block_on(client.featured_albums(limit))?.iter().map(album_json).collect::<Value>())
}
