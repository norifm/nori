# Cranelift’s x64 assembler on ARM

From `cranelift-assembler-x64` 0.139.1, Wasmtime revision
`f2806c6e85233af950703a0b7df4a804458563ed`. The license is from the same revision.

Cranelift implements the assembler’s `AsReg` trait for `Writable` on every target.
Only the x64 backend uses the generated instruction set. Nori compiles plugins
for the device running them, or for Pulley on iOS. On AArch64 the build script
skips instruction generation and the library omits the modules that need it.
Cross-compiling Nori for x86 still builds the full assembler. If a client starts
generating x64 code **on** ARM, enable this crate’s `full` feature.

The library uses `NORI_GENERATED_SOURCE_DIR` only for `include!` so
`tools/warm_target.py` can move a build to another checkout. The binary
that prints absolute paths still uses `OUT_DIR`.

Run the assembler tests on ARM with default features and again with
`--features full` to exercise the instruction tests. Check both architectures
when updating Wasmtime. Drop this patch once
Cranelift makes its dependency on the assembler conditional.
