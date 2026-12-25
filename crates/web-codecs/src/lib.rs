//! The Rust decoders a browser may lack (Vorbis, ALAC, Opus), as `codecs.wasm`, which the web player loads beside
//! itself (`web/src/decoder.ts`). Apart from the player, which is then built once.
#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

use nori_player::decode::{Codec, Decoder, Fault};
use wasm_bindgen::prelude::*;

/// A panic, said to the page for the crash's report as the player's own are (crates/web's `said_panic`).
#[wasm_bindgen(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| {
        let message = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&message, &"panicked".into(), &format!("Rust panic in codecs.wasm: {info}").into());
        post(&message);
    }));
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = postMessage)]
    fn post(message: &js_sys::Object);
}

/// The decoder of one stream: a packet in, its samples out, interleaved.
#[wasm_bindgen]
pub struct Codecs {
    dec: Decoder,
    /// The last packet's shape.
    channels: u32,
    rate: u32,
    /// The last packet could not be decoded.
    bad: bool,
}

#[wasm_bindgen]
impl Codecs {
    /// A decoder for `codec` (as crates/web/src/later.rs names them), or None.
    pub fn make(codec: &str, rate: u32, channels: u32, config: Option<Box<[u8]>>) -> Option<Codecs> {
        let codec = match codec {
            "vorbis" => Codec::Vorbis,
            "alac" => Codec::Alac,
            "opus" => Codec::Opus,
            _ => return None,
        };
        let dec = Decoder::new(codec, rate, channels as usize, config.as_deref(), false).ok()?;
        Some(Codecs { channels: dec.channels() as u32, rate: dec.rate(), bad: false, dec })
    }

    /// One packet's samples (none for a bad packet); None once the decoder broke.
    pub fn decode(&mut self, unit: &[u8]) -> Option<Box<[f32]>> {
        self.bad = false;
        match self.dec.decode_lent(unit) {
            Ok(lent) => {
                (self.channels, self.rate) = (lent.channels as u32, lent.rate);
                Some(lent.samples.into())
            }
            Err(Fault::Broken) => None,
            Err(Fault::BadPacket) => {
                self.bad = true;
                Some(Box::new([]))
            }
        }
    }

    pub fn bad(&self) -> bool {
        self.bad
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// A seek: the decoder starts afresh, as `Decoder::reset`.
    pub fn reset(&mut self, at_start: bool) {
        self.dec.reset(at_start);
    }
}
