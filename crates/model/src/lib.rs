//! Shared types: library records (model.rs), derived display lines (lines.rs), numbers as every client
//! writes them (numbers.rs), letters compared as read (letters.rs), what plugins decide in nori's place
//! (deciders.rs) and add to its screens (companions.rs), `CoreError`, the log (alog.rs), the steps a crash
//! makes the next run skip (recovery.rs), the heap counter (heap.rs), the doors other languages call
//! (door.rs) and a locked file (locked.rs). Without `std`, the records and their JSON only.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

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
