//! One-time guidance for devices that used Jams or paired before sync protocol v2.

use crate::client::Client;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MovedNotice {
    /// A legacy LAN pairing needs a new code. Jam guests only need a fresh invitation.
    PairByCode,
    /// Existing sync groups keep their keys across the protocol upgrade.
    AlreadyPaired,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Decide locally. Probing the old relay with a leave request can end a guest's session.
    pub fn moved_notice(&self) -> Option<MovedNotice> {
        let settings = self.settings();
        settings.moved_notice_due().then(|| {
            if nori_sync::paired(settings) { MovedNotice::AlreadyPaired } else { MovedNotice::PairByCode }
        })
    }

    pub fn moved_notice_seen(&self) {
        self.settings().moved_notice_seen();
    }
}
