//! The auth keys of the private sync servers this device was let into: typed in ([`crate::Syncing::set_auth_key`])
//! or brought by a pairing. They lie beside the group (group.rs), guarded as the saved sign-ins are, and
//! never in a backup.

use std::collections::BTreeMap;

use nori_settings::settings_store::Settings;
use serde::{Deserialize, Serialize};

use crate::keys::AuthKey;

const KEPT: &str = "syncAuth";

#[derive(Default, Serialize, Deserialize)]
struct Held {
    /// This device's name, for the group it finds or makes with a key: it may do so long after the key
    /// was typed.
    name: String,
    /// Each server's key, by its address ([`address`]).
    keys: BTreeMap<String, String>,
}

/// `server` as one text however it was typed; None for nori's own, which is never private, and for what
/// is no address.
fn address(server: &str) -> Option<String> {
    Some(crate::wire::server_url(server)?.as_str().trim_end_matches('/').to_string()).filter(|a| !nori_remote::is_public_server(a))
}

/// Whether `a` and `b` are the same server.
pub(crate) fn same_server(a: &str, b: &str) -> bool {
    a == b || (nori_remote::is_public_server(a) && nori_remote::is_public_server(b)) || address(a).is_some_and(|a| Some(a) == address(b))
}

fn load(settings: &Settings) -> Held {
    settings.app_value(KEPT).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The auth key this device holds for `server`.
pub(crate) fn key(settings: &Settings, server: &str) -> Option<AuthKey> {
    let address = address(server)?;
    AuthKey::parse(load(settings).keys.get(&address)?)
}

/// This device's name, as last given with a key.
pub(crate) fn name(settings: &Settings) -> String {
    load(settings).name
}

/// Holds `key` for `server` on this device, `name`; None lets go of the one held.
pub(crate) fn hold(settings: &Settings, server: &str, key: Option<&AuthKey>, name: &str) {
    let Some(address) = address(server) else { return };
    let mut held = load(settings);
    match key {
        Some(key) => {
            held.keys.insert(address, key.text());
            held.name = name.to_string();
        }
        None => {
            held.keys.remove(&address);
        }
    }
    settings.keep_app_value(KEPT, serde_json::to_string(&held).expect("the keys serialize"));
}

/// Whether this device holds any.
pub(crate) fn held(settings: &Settings) -> bool {
    !load(settings).keys.is_empty()
}

/// Lets go of every key: this device left the group they are for, and must not find it again by itself.
pub(crate) fn forget(settings: &Settings) {
    settings.forget_app_value(KEPT);
}
