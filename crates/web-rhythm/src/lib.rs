//! Nori's rhythm model in the browser, beside the player and not in it: ten megabytes of weights nobody needs before
//! AutoMix does, and a second of work that would hold up the sound in the player's worker (`web/src/rhythm.ts`).
#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

use nori_player::automix::beats::{self, MixEnd};
use nori_player::automix::neural::RhythmModel;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Rhythm(RhythmModel);

#[wasm_bindgen]
impl Rhythm {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Rhythm {
        Rhythm(RhythmModel::bundled())
    }

    /// The beats, bars, parts and singing of one end of a song, `x` its mono samples from `from_ms` on: a `beats::EndRead`
    /// as MessagePack, for the player's `end_read`.
    pub fn read(&self, x: &[f32], rate: u32, intro: bool, from_ms: f64, coda: usize) -> Vec<u8> {
        let end = if intro { MixEnd::Intro } else { MixEnd::Outro };
        rmp_serde::to_vec_named(&beats::read_with_coda(&self.0, x, rate, end, from_ms as i64, coda)).unwrap_or_default()
    }
}
