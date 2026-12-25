//! The browser's own decoders (WebCodecs, through `web/src/decoder.ts`) as the engine's decoders that
//! answer later: a song's packets are fed ahead, and each one's samples taken back once decoded. A codec
//! the browser lacks and this module does not decode (Vorbis, ALAC, Opus) is decoded by the Rust decoders
//! of `codecs.wasm` (crates/web-codecs), which the worker loads with the player: at once, as this module's own
//! would, so they measure songs too. A song asked for before they came (the network was away) waits for them.

use nori_player::decode::{BesideDecoder, Codec, Fault, LaterDecoder, Setup};
use nori_tasks::OneThread;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(raw_module = "../decoder.js")]
extern "C" {
    type Decoding;

    #[wasm_bindgen(static_method_of = Decoding)]
    fn make(codec: &str, rate: u32, channels: u32, config: Option<Box<[u8]>>) -> Option<Decoding>;
    /// Whether `codecs.wasm` is loaded.
    #[wasm_bindgen(static_method_of = Decoding)]
    fn loaded() -> bool;
    /// `codecs.wasm`'s decoder, once that is loaded.
    #[wasm_bindgen(static_method_of = Decoding)]
    fn beside(codec: &str, rate: u32, channels: u32, config: Option<Box<[u8]>>) -> Option<Codecs>;
    /// The same as a decoder that answers later, loading it first.
    #[wasm_bindgen(static_method_of = Decoding)]
    fn rust(codec: &str, rate: u32, channels: u32, config: Option<Box<[u8]>>) -> Decoding;
    #[wasm_bindgen(method)]
    fn feed(this: &Decoding, unit: &[u8], at_us: f64);
    #[wasm_bindgen(method)]
    fn ready(this: &Decoding) -> bool;
    #[wasm_bindgen(method)]
    fn samples(this: &Decoding) -> i32;
    #[wasm_bindgen(method)]
    fn channels(this: &Decoding) -> u32;
    #[wasm_bindgen(method)]
    fn rate(this: &Decoding) -> u32;
    #[wasm_bindgen(method)]
    fn take(this: &Decoding, out: &mut [f32]);
    #[wasm_bindgen(method)]
    fn finish(this: &Decoding);
    #[wasm_bindgen(method)]
    fn reset(this: &Decoding);
    #[wasm_bindgen(method)]
    fn free(this: &Decoding);
}

#[wasm_bindgen]
extern "C" {
    /// crates/web-codecs' `Codecs`.
    type Codecs;

    #[wasm_bindgen(method)]
    fn decode(this: &Codecs, unit: &[u8]) -> Option<js_sys::Float32Array>;
    #[wasm_bindgen(method)]
    fn bad(this: &Codecs) -> bool;
    #[wasm_bindgen(method)]
    fn channels(this: &Codecs) -> u32;
    #[wasm_bindgen(method)]
    fn rate(this: &Codecs) -> u32;
    #[wasm_bindgen(method)]
    fn reset(this: &Codecs, at_start: bool);
    #[wasm_bindgen(method)]
    fn free(this: &Codecs);
}

struct Rust(OneThread<Codecs>);

impl BesideDecoder for Rust {
    fn decode(&mut self, unit: &[u8], out: &mut Vec<f32>) -> Result<(usize, u32), Fault> {
        let samples = self.0.decode(unit).ok_or(Fault::Broken)?;
        if self.0.bad() {
            return Err(Fault::BadPacket);
        }
        let at = out.len();
        out.resize(at + samples.length() as usize, 0.0);
        samples.copy_to(&mut out[at..]);
        Ok((self.0.channels() as usize, self.0.rate()))
    }

    fn reset(&mut self, at_start: bool) {
        self.0.reset(at_start);
    }
}

impl Drop for Rust {
    fn drop(&mut self) {
        self.0.free();
    }
}

/// `codecs.wasm`'s decoder for `setup`'s stream, once it is loaded ([`nori_player::decode::lend`]).
pub fn beside(setup: &Setup) -> Option<Box<dyn BesideDecoder>> {
    let d = Decoding::beside(name(setup.codec), setup.rate, setup.channels as u32, setup.config.map(Box::from))?;
    Some(Box::new(Rust(OneThread(d))))
}

struct Web(OneThread<Decoding>);

impl LaterDecoder for Web {
    fn feed(&mut self, unit: &[u8], at_us: i64) {
        self.0.feed(unit, at_us as f64);
    }

    fn ready(&self) -> bool {
        self.0.ready()
    }

    fn take(&mut self, out: &mut Vec<f32>) -> Option<Result<(usize, u32), Fault>> {
        if !self.0.ready() {
            return None;
        }
        let shape = (self.0.channels() as usize, self.0.rate());
        let Ok(n) = usize::try_from(self.0.samples()) else { return Some(Err(Fault::Broken)) };
        let at = out.len();
        out.resize(at + n, 0.0);
        self.0.take(&mut out[at..]);
        Some(Ok(shape))
    }

    fn finish(&mut self) {
        self.0.finish();
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.0.free();
    }
}

fn name(codec: Codec) -> &'static str {
    match codec {
        Codec::Mp3 => "mp3",
        Codec::Flac => "flac",
        Codec::Aac => "aac",
        Codec::Vorbis => "vorbis",
        Codec::Opus => "opus",
        Codec::Alac => "alac",
    }
}

/// The browser's decoder for `setup`'s stream ([`nori_player::decode::PlatformLater`]); None where this module
/// decodes the stream itself, or with `codecs.wasm`.
pub fn decoder(setup: &Setup) -> Option<Box<dyn LaterDecoder>> {
    let (codec, rate, channels, config) = (name(setup.codec), setup.rate, setup.channels as u32, setup.config.map(Box::from));
    let d = match Decoding::make(codec, rate, channels, config.clone()) {
        Some(d) => d,
        None if matches!(setup.codec, Codec::Vorbis | Codec::Alac | Codec::Opus) && !Decoding::loaded() => Decoding::rust(codec, rate, channels, config),
        None => return None,
    };
    Some(Box::new(Web(OneThread(d))))
}
