//! The settings: stored format, defaults and rules (settings.rs), the live copy in the app database
//! (settings_store.rs), the client settings model (settings_model.rs) and pages (settings_pages.rs), sound queries (dsp.rs), lyrics
//! services (lyrics_sources.rs), credits (credits.rs), the first run's questions (setup.rs), a profile's
//! proxy (proxy.rs) and the pictures picked for profiles (pictures.rs).

mod codec;
pub mod credits;
pub mod dsp;
pub mod lyrics_sources;
pub mod overrides;
pub mod pictures;
pub mod proxy;
pub mod settings_model;
pub mod settings_pages;
pub mod settings;
pub mod settings_store;
pub mod setup;
