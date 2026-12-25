//! The weights of the beat model, in a crate of their own: rustc copies them into the library and the metadata of the
//! crate that includes them, so in nori-player every edit of the player stored them again in the compiler
//! cache and in each `target/`.
#![no_std]

/// Beat This! small0 as `tools/beat-this/export.py` writes it. A static, since a const is also copied into
/// each crate that names it.
pub static SMALL0: [u8; 4_229_216] = *include_bytes!("../beat-this-small0.weights");
