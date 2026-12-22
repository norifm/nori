Based on symphonia-format-ogg 0.6.1 from crates.io. Its license is in LICENSE.

Changes marked NORI:

- `logical.rs`, `demuxer.rs`: a page's packets wait in buffers used again, and `next_packet_into` swaps the
  next one into the caller's `Vec<u8>`, instead of allocating each packet (50 a second for Opus).

The crate stays out of the workspace (`exclude` in the root Cargo.toml) and replaces the crates.io
one through `[patch.crates-io]`. `reading_allocates_only_container_packets` in `crates/engine/src/no_alloc.rs`
checks it.
