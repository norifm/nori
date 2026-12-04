//! nori-host's integration tests as one binary; `cargo test -p nori-host --test host <name>` picks any test.

mod code_sign_in;
mod identities;
mod lan_jam;
mod plugin_library;
mod plugin_parts;
mod plugin_restart;
mod plugin_transport;
mod profile_moves;
mod profile_update;
mod profile_wait;
mod root_http;
mod session_back;
