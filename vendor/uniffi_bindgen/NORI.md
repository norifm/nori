# UniFFI binding generator

This is [uniffi_bindgen 0.32.1](https://github.com/mozilla/uniffi-rs/tree/aea52cbe269183afba665372c991420253cbe56e/uniffi_bindgen)
under the [Mozilla Public License 2.0](LICENSE). Android uses the parser, the pipeline and
Rust scaffolding. Its Kotlin and JNI templates live in the upstream `uniffi-bindgen-kotlin-jni`
crate. Building the other generators would compile more templates twice per clean APK.

In [context.rs](src/pipeline/general/context.rs), each generator context shares the type ID
table through an `Arc`. The generator finishes the table before visiting individual
arguments and enum variants, so their contexts can read the same table.

When updating UniFFI, copy `uniffi_bindgen/` and the repository's `LICENSE` from the revision
in the root `Cargo.toml`. Omit `src/bindings/`, `src/test_util.rs`, their module declarations,
template settings and dependencies. Keep sibling crates pinned to that revision. Compare the
generated Kotlin and Rust for the same exported API. Remove the local patch once upstream
shares the table.
