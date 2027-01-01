# AArch64 vector operations

Based on wide 1.8.0 from crates.io, upstream revision
`af1f0e869cbd7873695a5ce91ad4f136c412c108`. The upstream licenses are included.

Nori uses seven vector types for resampling, audio analysis and
Quantette’s terminal cover palettes. Rustc writes metadata
for the full set even when a build uses only a few of those types. The `nori-neon` feature selects
a smaller implementation for AArch64 NEON debug and test builds. Release
builds, other architectures, Serde and no-std builds use the upstream implementation.
The bottom of the upstream crate root is in `src/upstream.rs`.

The subset supports only the operations in use. Keep the evaluation order,
special values and alignment when changing it. The standalone tests compile
the registry crate alongside the local crate and enable debug assertions in both
even with optimization. The tests compare the bits of the results. From the
project root on an ARM64 Mac or Linux host, run

```sh
tools/with-resource.py build cargo test --release --locked --target-dir target/wide-check --manifest-path vendor/wide/check/Cargo.toml
```

Also compare the player’s `analysis_cost` and `model_cost` examples. A scalar
implementation can give identical answers and still lose the widening
multiply-accumulates in the voice model. Revisit this patch when updating
wide or Quantette, or when rustc reduces the cost of the full implementation.
