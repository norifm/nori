//! nori-stretch's integration tests as one binary; `cargo test -p nori-stretch --test stretch <name>` picks any
//! test. no_alloc keeps its own binary for its counting allocator.

mod compare;
mod perf;
mod relock;
