//! nori-testdir's workspace-wide checks that read only the crates' files, as one binary; `cargo test -p
//! nori-testdir --test testdir <name>` picks one. Bazel gives it the workspace's sources.

mod doors;
mod registered;
