# One DTLS provider for Jam

This is [str0m-rust-crypto 0.7.0](https://crates.io/crates/str0m-rust-crypto/0.7.0).
The MIT license comes from str0m 0.26.0.

The upstream adapter selects both `rust-crypto` and `rcgen` in dimpl 0.9.0.
[The latter enables AWS-LC](https://docs.rs/crate/dimpl/0.9.0/features), including
its native build, even though Nori already links ring for TLS.

The manifest selects only dimpl's RustCrypto provider. In `src/dtls.rs`,
`generate_certificate` calls [rcgen with ring](https://docs.rs/crate/rcgen/0.14.12/features)
directly. It keeps dimpl's ephemeral key type, subject, validity and random
serial number. str0m handles certificate fingerprints and DTLS as before.

dimpl 0.10.0 no longer ties `rcgen` to AWS-LC, but str0m 0.26.0 and this adapter
require dimpl 0.9. Drop this patch when a str0m release moves to dimpl 0.10 or later.
Check the native tree with `cargo tree -p nori-peer -e features` and run
`cargo test -p nori-peer` including the mismatched fingerprint test.
