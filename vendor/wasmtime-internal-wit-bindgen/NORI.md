# Wasmtime's Rust binding generator

Based on [Wasmtime 52.0.1](https://github.com/bytecodealliance/wasmtime/tree/f2806c6e85233af950703a0b7df4a804458563ed/crates/wit-bindgen).
The compiler generates host bindings from the WIT files in this repository. None of those
bindings asks for a component type section. The optional `component-type` feature builds
the original encoder when that output is needed. Asking for the section without the feature
reports a generation error. This change leaves plugin validation and the guest SDK alone.

The encoder also enabled a second set of features on the build machine's `wasmparser`.
The explicit parser, Serde, semver and bitflags features here, with semver's defaults in
`nori-plugin-bindings`, let Cargo reuse the runtime parser in a native build. Check
`cargo build -p nori-desktop --timings` after a version change. There should be one parser
for a native build. A cross build needs one per architecture.

Remove this patch when the upstream encoder is optional and native builds share the parser.
