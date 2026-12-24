//! The Subsonic API below the client: request signing (api.rs), the platform's HTTP transport and its
//! failures (transport.rs), profiles and writes (requests.rs), stream cache keys (stream.rs), and a song
//! its server sends only whole (whole.rs).

pub mod api;
pub mod requests;
pub mod stream;
pub mod transport;
#[cfg(not(target_arch = "wasm32"))]
pub mod whole;
