//! The jam this device hosts, kept so its app comes back to it after it went without a word: it crashed, the
//! system ended it, or its browser tab was loaded again. Quitting nori or opening another profile ends the jam.
//! The same text, sealed, hands the jam to another of my devices.

use serde::{Deserialize, Serialize};

use nori_remote::jam::Jam;
use nori_remote::Invite;
use nori_sync::JamSeal;

use super::Hosted;
use crate::settings_store::Settings;
use crate::Song;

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
    /// The run its host's words are numbered in ([`first`]).
    #[serde(default)]
    run: u64,
    /// The jam was offered to another device, which had not said it took it.
    #[serde(default)]
    offered: bool,
}

/// The number the host's words of run `run` start after. Guests drop a number heard, and of two devices
/// holding the jam's key the one with the higher numbers hosts it: each host starts a run past the last.
pub(super) fn first(run: u64) -> u64 {
    run << 32
}

fn run_of(seal: &JamSeal) -> u64 {
    seal.said() >> 32
}

/// The run the device a jam is offered to hosts it in. The one below it is the offering device's, should
/// its app start again before it knows whether the jam went: the other device's words then win.
fn offered_run(seal: &JamSeal) -> u64 {
    run_of(seal) + 2
}

/// The device the jam was offered to did not take it: this one's words are past any it may still say.
pub(super) fn withdraw(seal: &JamSeal) {
    seal.number_from(first(offered_run(seal) + 1));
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
    let run = run_of(seal);
    let Some(seal) = seal.kept_text() else { return };
    let kept = Kept { link: h.link.clone(), profile: profile.to_string(), seal, along: h.along, nearby: h.nearby, jam: &h.jam, run, offered: h.offered.is_some() };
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

/// A jam as another of my devices hands it over: what its next host needs, `out` naming the songs that wait
/// as the devices name them to each other. A secret: only ever sealed ([`nori_sync::HandoffKey`]).
pub(super) fn handoff(seal: &JamSeal, h: &Hosted, out: impl FnMut(&mut Song)) -> Option<String> {
    let jam = serde_json::to_string(&h.jam).ok()?;
    let mut jam: Jam = serde_json::from_str(&jam).ok()?;
    jam.each_waiting(out);
    let kept = Kept { link: h.link.clone(), profile: String::new(), seal: seal.kept_text()?, along: h.along, nearby: h.nearby, jam, run: offered_run(seal), offered: false };
    serde_json::to_string(&kept).ok()
}

/// A jam kept or handed over, to host here.
pub(super) struct Taken {
    pub(super) server: String,
    pub(super) seal: JamSeal,
    pub(super) hosted: Hosted,
}

impl Taken {
    fn of(kept: Kept<Jam>, run: u64) -> Option<Taken> {
        let Some(Invite::Sync { server, .. }) = nori_remote::parse_invite(&kept.link) else { return None };
        let seal = JamSeal::resuming(&kept.seal, first(run))?;
        let hosted = Hosted { along: kept.along, nearby: kept.nearby, ..Hosted::new(kept.jam, kept.link) };
        Some(Taken { server, seal, hosted })
    }

    /// What [`handoff`] wrote, `name` naming its songs as this device does.
    pub(super) fn from_handoff(text: &str, name: impl FnMut(&mut Song)) -> Option<Taken> {
        let mut kept: Kept<Jam> = serde_json::from_str(text).ok()?;
        kept.jam.each_waiting(name);
        let run = kept.run;
        Taken::of(kept, run)
    }
}

/// The jam `profile` hosted here when its app went: its server, its seal with its words numbered on, and
/// the rest. `instance`: the process's, higher each start.
pub(super) fn left(settings: &Settings, profile: &str, instance: u64) -> Option<(String, JamSeal, Returning)> {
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
    let next = kept.run + 1;
    let run = if kept.offered { next } else { next.max(instance) };
    let Taken { server, seal, hosted } = Taken::of(kept, run)?;
    Some((server, seal, Returning { hosted: Box::new(hosted), at_ms }))
}
