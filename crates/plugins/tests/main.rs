//! nori-plugins' integration tests as one binary; `cargo test -p nori-plugins --test plugins <name>` picks any test.

mod common;

mod api;
mod casters;
mod deciders;
mod devices;
mod lan;
mod lyrics;
mod notification;
mod onboard_eq;
mod pipes;
mod preparation;
mod repos;
mod scrobbler;
mod session;
mod usb;
