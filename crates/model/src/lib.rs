//! Shared types: library records (model.rs), derived display lines (lines.rs), numbers as every client
//! writes them (numbers.rs), what plugins decide in nori's place (deciders.rs), `CoreError`, the log
//! (alog.rs), the heap counter (heap.rs), the doors other languages call (door.rs) and a locked file
//! (locked.rs). Without `std`, the records and their JSON only.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(feature = "std")]
pub mod alog;
#[cfg(feature = "std")]
pub mod deciders;
#[cfg(feature = "std")]
pub mod door;
#[cfg(feature = "std")]
mod error;
#[cfg(feature = "std")]
pub mod heap;
pub mod lines;
#[cfg(feature = "std")]
pub mod locked;
pub mod model;
#[cfg(feature = "std")]
pub mod numbers;

pub use model::*;
#[cfg(feature = "std")]
pub use error::*;
