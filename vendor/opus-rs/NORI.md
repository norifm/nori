Based on opus-rs 0.1.42 from crates.io, without its tests, examples and benches. Its license is in COPYING.

Changes marked NORI keep every decoded sample the same, bit for bit:

- `pvq.rs`: a band's pulses are decoded over the table's rows (`cwrsi_table`). Positions without a pulse,
  most of a wide band's, walk two neighbouring rows instead of looking both values up again.
- `celt.rs`: a decoded frame is filtered and de-emphasized where it lies instead of being copied for each
  step. The postfilter's steady part runs eight samples at a time, and de-emphasis runs both channels in
  one pass.
- `Cargo.toml`, `lib.rs`, `celt.rs`, `silk/`: the Opus encoder is gated behind the optional `encoder`
  feature (off by default). Nori only decodes Opus.

The crate stays out of the workspace (`exclude` in the root Cargo.toml) and replaces the crates.io
one through `[patch.crates-io]`. `cargo test --release -p nori-engine --test engine decoders::opus_digest
-- --ignored --nocapture` prints a digest of every Opus shape it decodes, to compare a change with.
