//! The notice Your devices shows once after the update that left octo-fiesta's relay: devices pair by
//! code now, and a server that still runs the relay can be updated.

use crate::client::Client;

/// What the notice after the update says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MovedNotice {
    /// Devices pair by code, once each.
    PairByCode,
    /// That, and the profile's octo-fiesta still runs the relay nori no longer uses: it can be updated.
    RelayLeft,
}

/// How long the relay is asked for before the notice goes without it.
const ASK_MS: u32 = 5_000;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The notice Your devices owes this device after the update; None once shown, or on a new install.
    /// Asks the profile's server whether it still runs octo-fiesta's relay.
    pub async fn moved_notice(&self) -> Option<MovedNotice> {
        if !self.settings().moved_notice_due() {
            return None;
        }
        if self.core.lan_only() {
            return Some(MovedNotice::PairByCode);
        }
        let url = self.core.server.read().url("noriRemote.leave", &[]);
        let answer = self.transport.get(url, ASK_MS).await.ok();
        Some(if answer.is_some_and(|r| relay_answered(r.status, &r.body)) { MovedNotice::RelayLeft } else { MovedNotice::PairByCode })
    }

    /// The notice after the update was shown.
    pub fn moved_notice_seen(&self) {
        self.settings().moved_notice_seen();
    }
}

/// The relay's own refusal of an account outside a jam leaving one (octo-fiesta's `noriRemote.leave`);
/// a server without the relay answers a Subsonic error or 404.
fn relay_answered(status: u16, body: &[u8]) -> bool {
    status == 403 && String::from_utf8_lossy(body).contains("not in a jam")
}

#[cfg(test)]
mod tests {
    use super::relay_answered;

    #[test]
    fn only_the_relays_refusal_says_it_runs() {
        for (status, body, relay) in [
            (403, r#"{"error":"not in a jam"}"#, true),
            (200, r#"{"subsonic-response":{"status":"failed","error":{"code":0}}}"#, false),
            (404, "", false),
            (403, "Forbidden", false),
        ] {
            assert_eq!(relay_answered(status, body.as_bytes()), relay, "{status} {body}");
        }
    }
}
