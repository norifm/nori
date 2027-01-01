//! Records and signal processing shared by playback, devices and settings.
//! A library or remote client can use the records without compiling the streaming engine or AutoMix.

#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;
// Cargo cannot make libm conditional on the absence of the std feature.
#[cfg(feature = "std")]
use libm as _;
#[cfg(not(feature = "std"))]
mod math;
mod prelude;

pub mod compressor;
pub mod dac;
pub mod device;
pub mod dither;
pub mod dsp;
pub mod eqfit;
pub mod focus;
pub mod gain;
pub mod graphic;
pub mod heap;
pub mod key;
pub mod outputs;
pub mod policy;
pub mod spatial;
pub mod transport;
pub mod types;
#[cfg(feature = "std")]
pub mod heard;
#[cfg(feature = "std")]
pub mod mixing;
#[cfg(feature = "std")]
pub mod playlist;
#[cfg(feature = "std")]
pub mod progress;
#[cfg(feature = "std")]
pub mod pcm;
#[cfg(feature = "std")]
pub mod queue;
#[cfg(feature = "std")]
pub mod stage;
#[cfg(feature = "std")]
pub mod sung;
#[cfg(feature = "std")]
pub mod transitions;

/// The build includes the bundled rhythm model.
pub const NEURAL_BEATS: bool = cfg!(feature = "neural-beats");
