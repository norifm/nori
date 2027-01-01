//! A Jam's reliable data channel. The core decides who may connect and which ranges they can read.
//! Keep the WebRTC implementation independent of changes to the core and its playback dependencies.
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::Link;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
pub use browser::Link;

/// Maximum bytes in one data channel message on either transport.
pub const FRAME: usize = 16 * 1024;
/// Maximum audio bytes in one reply, which can span several frames.
pub const PART: usize = 256 * 1024;

pub enum Event {
    Description(String),
    Ready,
    Data(Vec<u8>),
}
