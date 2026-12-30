//! The output side: platform devices mapped onto the player's (outputs.rs), per-device sound profiles
//! (profiles.rs), the on-device AutoEQ index (autoeq.rs) and the equalizers devices have of their own
//! (onboard_eq.rs).

pub mod autoeq;
pub mod onboard_eq;
pub mod outputs;
pub mod profiles;
