//! The one notice after the update that made devices pair: before it, devices signed in to one server found
//! each other by themselves.

use crate::client::Client;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Whether to ask the user, once the app is open, to pair their devices. Decided locally: probing the
    /// old relay with a leave request can end a guest's session. A device already paired owes nothing.
    pub fn moved_notice(&self) -> bool {
        let settings = self.settings();
        settings.moved_notice_due() && !nori_sync::paired(settings)
    }

    /// The user answered the notice, either way: it does not come back.
    pub fn moved_notice_seen(&self) {
        self.settings().moved_notice_seen();
    }
}
