//! Analysis, planning and rendering of transitions between songs.

use nori_audio::{dither, gain, stage};
pub use nori_audio::types;
pub mod automix;
pub mod pcm;
pub mod played;
pub mod transitions;
