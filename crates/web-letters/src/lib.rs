//! Where the words of a song's lyrics are sung, in the browser: beside the player and not in it, as the network's weights
//! and its seconds of work are for the few songs whose words nobody timed (`web/src/letters.ts`).
#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

use std::sync::Arc;

use nori_lyrics::formats::{from_cache, to_cache};
use nori_player::automix::neural::{LetterListener, LetterModel};
use wasm_bindgen::prelude::*;

/// The network, and the song it hears now.
#[wasm_bindgen]
pub struct Letters {
    model: Arc<LetterModel>,
    song: Option<LetterListener>,
}

#[wasm_bindgen]
impl Letters {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Letters {
        Letters { model: Arc::new(LetterModel::bundled()), song: None }
    }

    /// The song's next samples, of one channel.
    pub fn feed(&mut self, x: &[f32], rate: u32) {
        self.song.get_or_insert_with(|| LetterListener::new(self.model.clone(), rate, 1)).feed(x);
    }

    /// The rest of the song does not come.
    pub fn forget(&mut self) {
        self.song = None;
    }

    /// `lyrics` (the core's `Wanted::encoded`) with each word where it is sung in the song fed, empty when they are not what
    /// is sung.
    pub fn place(&mut self, lyrics: &[u8]) -> Result<Vec<u8>, JsError> {
        let Some(song) = self.song.take() else { return Ok(Vec::new()) };
        let placed = nori_lyrics::place::placed(&from_cache(lyrics)?, &song.finish());
        Ok(placed.as_ref().map(to_cache).transpose()?.unwrap_or_default())
    }
}
