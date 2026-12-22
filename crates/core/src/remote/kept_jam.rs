//! The jam this device hosts, kept so its app comes back to it after it went without a word: it crashed, the
//! system ended it, or its browser tab was loaded again. Quitting nori or opening another profile ends the jam.

use serde::{Deserialize, Serialize};

use nori_remote::jam::Jam;
use nori_remote::Invite;
use nori_sync::JamSeal;

use super::Hosted;
use crate::settings_store::Settings;

const KEPT: &str = "hostedJam";

/// A jam nobody is in any more comes back only this long after its host was last heard of.
const ALONE_MS: i64 = 15 * 60_000;

/// How old the kept time may get while nothing else about the jam changes.
const STAMP_MS: i64 = 60_000;

#[derive(Serialize, Deserialize)]
struct Kept<J> {
    link: String,
    /// The profile it plays from.
    profile: String,
    /// Its key and its host's private key ([`JamSeal::kept_text`]).
    seal: String,
    along: bool,
    nearby: bool,
    jam: J,
}

/// What was last written of the hosted jam, and when, Unix ms.
#[derive(Default)]
pub(super) struct Written {
    at_ms: i64,
    jam: String,
}

/// The jam to come back to, until its room is entered.
pub(super) struct Returning {
    pub(super) hosted: Box<Hosted>,
    at_ms: i64,
}

impl Returning {
    /// Whether the jam still runs: someone is in its room, or it was left only now.
    pub(super) fn runs(&self, present: usize, now_ms: i64) -> bool {
        present > 0 || now_ms - self.at_ms <= ALONE_MS
    }
}

/// Writes what the hosted jam needs to come back, when that changed or its time is old.
pub(super) fn keep(settings: &Settings, profile: &str, seal: &JamSeal, h: &mut Hosted, now_ms: i64) {
    let Some(seal) = seal.kept_text() else { return };
    let kept = Kept { link: h.link.clone(), profile: profile.to_string(), seal, along: h.along, nearby: h.nearby, jam: &h.jam };
    let jam = serde_json::to_string(&kept).expect("a jam serializes");
    if h.written.jam == jam && now_ms - h.written.at_ms < STAMP_MS {
        return;
    }
    settings.keep_app_value(KEPT, format!("{now_ms}\n{jam}"));
    h.written = Written { at_ms: now_ms, jam };
}

pub(super) fn forget(settings: &Settings) {
    if settings.app_value(KEPT).is_some() {
        settings.forget_app_value(KEPT);
    }
}

/// The jam `profile` hosted here when its app went: its server, its seal with its words numbered from
/// `after`, and the rest.
pub(super) fn left(settings: &Settings, profile: &str, after: u64) -> Option<(String, JamSeal, Returning)> {
    let text = settings.app_value(KEPT)?;
    let read = |text: &str| -> Option<(i64, Kept<Jam>)> {
        let (at_ms, kept) = text.split_once('\n')?;
        Some((at_ms.parse().ok()?, serde_json::from_str(kept).ok()?))
    };
    let Some((at_ms, kept)) = read(&text) else {
        crate::alog::info("remote: the hosted jam kept cannot be read");
        forget(settings);
        return None;
    };
    if kept.profile != profile {
        return None;
    }
    let Some(Invite::Sync { server, .. }) = nori_remote::parse_invite(&kept.link) else { return None };
    let seal = JamSeal::resuming(&kept.seal, after)?;
    let hosted = Hosted { along: kept.along, nearby: kept.nearby, ..Hosted::new(kept.jam, kept.link) };
    Some((server, seal, Returning { hosted: Box::new(hosted), at_ms }))
}
