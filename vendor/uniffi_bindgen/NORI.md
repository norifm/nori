# UniFFI binding generator

This is [uniffi_bindgen 0.32.1](https://github.com/mozilla/uniffi-rs/tree/aea52cbe269183afba665372c991420253cbe56e/uniffi_bindgen)
under the [Mozilla Public License 2.0](LICENSE). The manifest points to the same Git revision as
the workspace for UniFFI's other crates. Twelve upstream templates have trailing whitespace
removed. The Android JNI templates live in the upstream `uniffi-bindgen-kotlin-jni` crate.

In [context.rs](src/pipeline/general/context.rs), each generator context shares the type ID
table through an `Arc`. The generator finishes the table before visiting individual
arguments and enum variants, so their contexts can read the same table.

When updating UniFFI, copy `uniffi_bindgen/` and the repository's `LICENSE` from the revision
in the root `Cargo.toml`. Keep the dependency revisions here in sync. Remove this patch once
upstream shares the table. Compare the generated Kotlin and Rust for the same exported API.
