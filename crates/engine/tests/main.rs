//! The engine's virtual-clock tests as one binary, so they run side by side. Each file keeps its own
//! helpers; `cargo test -p nori-engine --test engine <name>` picks any test.

mod common;

#[path = "along.rs"]
mod along;
#[path = "perf_alloc.rs"]
mod perf_alloc;
#[path = "engine.rs"]
mod engine;
#[path = "apart.rs"]
mod apart;
#[path = "driven.rs"]
mod driven;
#[path = "paths.rs"]
mod paths;
#[path = "radio.rs"]
mod radio;
#[path = "tempo.rs"]
mod tempo;
#[path = "estimated.rs"]
mod estimated;
#[path = "hung.rs"]
mod hung;
#[path = "stretch.rs"]
mod stretch;
#[path = "silent.rs"]
mod silent;
#[path = "paced.rs"]
mod paced;
#[path = "mp4.rs"]
mod mp4;
#[path = "surround.rs"]
mod surround;
#[cfg(feature = "core")]
#[path = "core.rs"]
mod core_pieces;
#[cfg(feature = "core")]
#[path = "replan.rs"]
mod replan;
#[cfg(feature = "core")]
#[path = "album.rs"]
mod album;
#[cfg(feature = "core")]
#[path = "transcode.rs"]
mod transcode;
#[cfg(feature = "core")]
#[path = "entered.rs"]
mod entered;
#[cfg(feature = "core")]
#[path = "sources.rs"]
mod sources;
#[cfg(feature = "core")]
#[path = "one_fetch.rs"]
mod one_fetch;
#[path = "pushed.rs"]
mod pushed;
#[path = "on_disk.rs"]
mod on_disk;
#[path = "later.rs"]
mod later;
#[path = "cast.rs"]
mod cast;
#[path = "decoders.rs"]
mod decoders;
#[path = "fixtures.rs"]
mod fixtures;
