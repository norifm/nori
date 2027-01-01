//! The weights of Nori's AutoMix models. Keep each file behind a function so rustc can leave the bytes
//! out of the crate metadata and the linker can drop models the client never reads.
#![no_std]

/// The beats, bars, parts and singing at a song's ends.
#[inline(never)]
pub fn ends() -> &'static [u8; 7_596_618] {
    include_bytes!("../tracker.weights")
}

/// The singer told from the band.
#[inline(never)]
pub fn solo() -> &'static [u8] {
    include_bytes!("../solo.weights")
}

/// The letters sung in a song, for its lyrics.
#[inline(never)]
pub fn letters() -> &'static [u8; 2_468_071] {
    include_bytes!("../letters.weights")
}
