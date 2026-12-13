//! The analysis store and transition planner. The player runs the analysis and mixes the audio.

pub mod mixing;
pub mod planner;
pub mod store;

pub use nori_player::automix::*;
