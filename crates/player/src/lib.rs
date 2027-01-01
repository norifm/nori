//! How Nori plays music, platform-free: decoding, the sound chain, AutoMix, transitions, the queue and
//! the player pipeline. Platforms hand in packets and settings and get PCM and decisions back.
//! Without `std`, only the sound chain's DSP and the records it is set with.

#![cfg_attr(not(feature = "std"), no_std)]

// Keep the player API stable for clients that also run playback.
pub use nori_audio::{compressor, dac, device, dither, dsp, eqfit, focus, gain, graphic, heap, key, outputs, policy, spatial, transport};
#[cfg(feature = "std")]
pub use nori_audio::{heard, playlist, queue, stage};

#[cfg(feature = "std")]
pub mod apart;
#[cfg(feature = "std")]
pub use nori_mix::{automix, pcm, played, transitions};
#[cfg(feature = "std")]
pub mod burst;
#[cfg(feature = "std")]
mod chain;
#[cfg(feature = "std")]
pub use nori_decode as decode;
#[cfg(feature = "std")]
pub mod engine;
#[cfg(test)]
mod plan_fuzz;
#[cfg(feature = "std")]
pub mod pipeline;
#[cfg(feature = "std")]
pub mod render;
#[cfg(feature = "std")]
pub mod silence;
#[cfg(feature = "std")]
pub mod sink;
#[cfg(any(test, feature = "synth"))]
pub use nori_decode::files;
#[cfg(any(test, feature = "synth"))]
pub mod sim;
#[cfg(feature = "std")]
pub mod sonic;
#[cfg(feature = "std")]
pub mod speed;
pub mod types;

/// Allocation checks for the audio path.
#[cfg(test)]
mod no_alloc;
