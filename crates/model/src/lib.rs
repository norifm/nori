//! Shared types: library records (model.rs), derived display lines (lines.rs), numbers as every client
//! writes them (numbers.rs), letters compared as read (letters.rs), what plugins decide in nori's place
//! (deciders.rs) and add to its screens (companions.rs), `CoreError`, the log (alog.rs), the steps a crash
//! makes the next run skip (recovery.rs), the heap counter (heap.rs), the doors other languages call
//! (door.rs) and a locked file (locked.rs). Without `std`, the records and their JSON only.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

/// One version per process. Only the app embeds it, so a release can reuse the
/// compiled libraries for logging, recovery, update checks and server requests.
#[cfg(feature = "std")]
static APP_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Called once at startup, before opening any profiles.
#[cfg(feature = "std")]
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn set_app_version(version: String) {
    // The package metadata also goes into a quoted Jellyfin header and the recovery file.
    if !version.is_empty() && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)) {
        let _ = APP_VERSION.set(version);
    }
}

/// Standalone tools and library tests run without an app.
#[cfg(feature = "std")]
pub fn app_version() -> &'static str {
    APP_VERSION.get().map_or("0.0.0", String::as_str)
}

#[cfg(feature = "std")]
pub mod alog;
#[cfg(feature = "std")]
pub mod companions;
#[cfg(feature = "std")]
pub mod deciders;
#[cfg(feature = "std")]
pub mod door;
#[cfg(feature = "std")]
mod error;
#[cfg(feature = "std")]
pub mod heap;
pub mod letters;
pub mod lines;
pub mod live;
#[cfg(feature = "std")]
pub mod locked;
pub mod model;
#[cfg(feature = "std")]
pub mod numbers;
#[cfg(feature = "std")]
pub mod recovery;

pub use model::*;
#[cfg(feature = "std")]
pub use error::*;
