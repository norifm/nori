Based on symphonia-format-isomp4 0.6.1 from crates.io. Its license is in LICENSE.

Changes marked NORI:

- `atoms/mod.rs`, `demuxer.rs`: `next_packet_into` reads each sample into the caller's `Vec<u8>` instead of
  allocating a buffer per packet (43 a second for AAC).

The crate stays out of the workspace (`exclude` in the root Cargo.toml) and replaces the crates.io
one through `[patch.crates-io]`. `reading_allocates_only_container_packets` in `crates/engine/src/no_alloc.rs`
checks it.
