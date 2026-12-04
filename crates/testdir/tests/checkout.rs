//! nori-testdir's checks of files across the whole checkout (AGENTS.md, tools/, web/), as one binary that only
//! Cargo runs: Bazel's sandbox does not hold them.

mod agents_map;
mod android_inputs;
mod host_peers;
#[cfg(unix)]
mod web_compress;
