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
    /// Whose turn at hosting this is ([`first`]). None from a nori that numbered its words by its starts.
    #[serde(default)]
    generation: Option<u64>,
    /// How often this host's app came back to the jam in this generation.
    #[serde(default)]
    starts: u64,
    /// The highest generation offered to another device.
    #[serde(default)]
    offered_as: u64,
}

/// A jam handed over, before it is sealed.
#[derive(Serialize, Deserialize)]
struct Handoff {
    jam: Kept<Jam>,
    until: Until,
}

/// When an offer lapses: by the sync server's clock, which both devices know as a rule, and by the wall
/// clock of the device that offers.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Until {
    pub(super) server_us: Option<i64>,
    pub(super) unix_ms: i64,
}

impl Until {
    /// Whether it lapsed by now, `server_us` and `unix_ms` on this device.
    fn passed(self, server_us: Option<i64>, unix_ms: i64) -> bool {
        match self.server_us.zip(server_us) {
            Some((until, now)) => now > until,
            None => unix_ms > self.unix_ms + SKEW_MS,
        }
    }
}

/// How far two devices' wall clocks may be apart, as at their doors.
const SKEW_MS: i64 = 300_000;

/// The number the words of generation `generation`'s host start after, its app started again `starts` times.
/// Guests drop a number heard, and of two devices holding the jam's key the one with the higher numbers hosts
/// it. So a host's restarts must never reach into the next generation.
fn first(generation: u64, starts: u64) -> u64 {
    generation << 48 | starts.min(0xffff) << 32
}

fn generation(seal: &JamSeal) -> u64 {
    seal.said() >> 48
}

/// The generation a device the jam is offered to hosts it as: past every one offered before. The one after
/// it is this device's, should the other not take it. None once they ran out.
fn next_offer(seal: &JamSeal, h: &Hosted) -> Option<u64> {
    Some(generation(seal).max(h.offered_as) + 2).filter(|g| *g < 0xffff)
}

/// The device the jam was offered to did not take it: this one's words are past any it may still say.
pub(super) fn withdraw(seal: &JamSeal, h: &Hosted) {
    seal.number_from(first(h.offered_as + 1, 0));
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
    let (generation, starts) = (Some(generation(seal)), seal.said() >> 32 & 0xffff);
    let Some(seal) = seal.kept_text() else { return };
    let kept = Kept { link: h.link.clone(), profile: profile.to_string(), seal, along: h.along, nearby: h.nearby, jam: &h.jam, generation, starts, offered_as: h.offered_as };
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

/// A jam as another of my devices hands it over by `until`: what its next host needs, `out` naming the songs
/// that wait as the devices name them to each other. A secret: only ever sealed ([`nori_sync::HandoffKey`]).
/// With which jam and generation it is, for the receipt; `h` keeps that it was offered.
pub(super) fn handoff(seal: &JamSeal, h: &mut Hosted, until: Until, out: impl FnMut(&mut Song)) -> Option<(String, String)> {
    let next = next_offer(seal, h)?;
    let jam = serde_json::to_string(&h.jam).ok()?;
    let mut jam: Jam = serde_json::from_str(&jam).ok()?;
    jam.each_waiting(out);
    let kept = Kept { link: h.link.clone(), profile: String::new(), seal: seal.kept_text()?, along: h.along, nearby: h.nearby, jam, generation: Some(next), starts: 0, offered_as: 0 };
    let text = serde_json::to_string(&Handoff { jam: kept, until }).ok()?;
    h.offered_as = next;
    Some((text, named(seal, next)))
}

/// Which jam `seal`'s is, as generation `generation`'s host hosts it.
fn named(seal: &JamSeal, generation: u64) -> String {
    format!("{} {generation}", seal.room().as_str())
}

/// A jam kept or handed over, to host here.
pub(super) struct Taken {
    pub(super) server: String,
    pub(super) seal: JamSeal,
    pub(super) hosted: Hosted,
}

impl Taken {
    fn of(kept: Kept<Jam>, generation: u64, starts: u64) -> Option<Taken> {
        let Some(Invite::Sync { server, .. }) = nori_remote::parse_invite(&kept.link) else { return None };
        let seal = JamSeal::resuming(&kept.seal, first(generation, starts))?;
        let hosted = Hosted { along: kept.along, nearby: kept.nearby, offered_as: kept.offered_as, ..Hosted::new(kept.jam, kept.link) };
        Some(Taken { server, seal, hosted })
    }
}

/// A jam handed to this device, not yet taken.
pub(super) struct Offered {
    pub(super) taken: Taken,
    until: Until,
}

/// The jams handed to this device, each with the latest generation it took and until when that could be handed
/// to it again (Unix ms). A door's requests can be recorded and sent again.
const TAKEN: &str = "takenJams";

/// Jams [`TAKEN`] keeps: more than anyone moves in the minutes an offer could be sent again.
const TAKEN_KEPT: usize = 16;

fn taken_before(settings: &Settings) -> Vec<(String, u64, i64)> {
    let read = |line: &str| -> Option<(String, u64, i64)> {
        let mut parts = line.split(' ');
        Some((parts.next()?.to_string(), parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    };
    settings.app_value(TAKEN).map(|v| v.lines().filter_map(read).collect()).unwrap_or_default()
}

impl Offered {
    /// What [`handoff`] wrote, `name` naming its songs as this device does.
    pub(super) fn from_text(text: &str, name: impl FnMut(&mut Song)) -> Option<Offered> {
        let Handoff { mut jam, until } = serde_json::from_str(text).ok()?;
        jam.jam.each_waiting(name);
        let generation = jam.generation.filter(|g| *g < 0xffff)?;
        Some(Offered { taken: Taken::of(jam, generation, 0)?, until })
    }

    /// Which jam and generation it is ([`handoff`]).
    pub(super) fn named(&self) -> String {
        named(&self.taken.seal, generation(&self.taken.seal))
    }

    /// Whether it is to be taken no more: it lapsed, or it or a later one of the jam was taken here.
    pub(super) fn over(&self, settings: &Settings, server_us: Option<i64>, unix_ms: i64) -> bool {
        let (room, own) = (self.taken.seal.room(), generation(&self.taken.seal));
        self.until.passed(server_us, unix_ms) || taken_before(settings).iter().any(|(r, g, _)| r == room.as_str() && *g >= own)
    }

    /// It is taken, and never again.
    pub(super) fn take(self, settings: &Settings, unix_ms: i64) -> Taken {
        let room = self.taken.seal.room();
        let mut before = taken_before(settings);
        before.retain(|(r, _, until)| r != room.as_str() && *until >= unix_ms);
        before.push((room.as_str().to_string(), generation(&self.taken.seal), self.until.unix_ms.max(unix_ms) + SKEW_MS));
        let late = before.len().saturating_sub(TAKEN_KEPT);
        let lines: Vec<String> = before[late..].iter().map(|(r, g, until)| format!("{r} {g} {until}")).collect();
        settings.keep_app_value(TAKEN, lines.join("\n"));
        self.taken
    }
}

/// The jam `profile` hosted here when its app went: its server, its seal with its words numbered on, and
/// the rest. `instance`: the process's, higher each start, which an older nori numbered them by.
pub(super) fn left(settings: &Settings, profile: &str, instance: u64) -> Option<(String, JamSeal, Returning)> {
    let text = settings.app_value(KEPT)?;
    let read = |text: &str| -> Option<(i64, Kept<Jam>)> {
        let (at_ms, kept) = text.split_once('\n')?;
        Some((at_ms.parse().ok()?, serde_json::from_str(kept).ok()?))
    };
    let Some((at_ms, mut kept)) = read(&text) else {
        crate::alog::info("remote: the hosted jam kept cannot be read");
        forget(settings);
        return None;
    };
    if kept.profile != profile {
        return None;
    }
    let generation = *kept.generation.get_or_insert((instance >> 16) + 1);
    kept.starts += 1;
    // Before a word is said: the next start is past this one's however soon it comes.
    settings.keep_app_value(KEPT, format!("{at_ms}\n{}", serde_json::to_string(&kept).ok()?));
    let starts = kept.starts;
    let Taken { server, seal, hosted } = Taken::of(kept, generation, starts)?;
    Some((server, seal, Returning { hosted: Box::new(hosted), at_ms }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(dir: &nori_testdir::TempDir, name: &str) -> std::sync::Arc<Settings> {
        let settings = Settings::new();
        settings.open(&dir.path().join(name).to_string_lossy()).unwrap();
        settings
    }

    const UNTIL: Until = Until { server_us: Some(3_000_000), unix_ms: 3_000 };

    fn hosted() -> (JamSeal, Hosted) {
        let seal = JamSeal::hosting();
        let link = nori_remote::invite_link("https://sync.example", &seal.key_text(), &seal.host_text());
        let jam = Jam::new(seal.room().as_str().into(), seal.key_text(), "phone".into(), "Phone".into());
        (seal, Hosted::new(jam, link))
    }

    fn offered(seal: &JamSeal, h: &mut Hosted) -> Offered {
        let (text, named) = handoff(seal, h, UNTIL, |_| {}).unwrap();
        let offered = Offered::from_text(&text, |_| {}).unwrap();
        assert_eq!(offered.named(), named, "both name the same offer");
        offered
    }

    /// The highest numbers host the jam. An offer taken back beats the device that took it late, however
    /// often that one's app starts again; a host that died in the middle of its offer is below the other.
    #[test]
    fn starting_again_never_wins_a_jam_back() {
        let dir = nori_testdir::TempDir::new("kept-jam");
        let (phone, desk) = (settings(&dir, "phone.db"), settings(&dir, "desk.db"));
        let (seal, mut h) = hosted();
        let mut late = offered(&seal, &mut h).take(&desk, 0);
        keep(&phone, "home", &seal, &mut h, 0);
        let (_, died, _) = left(&phone, "home", 100).unwrap();
        assert!(died.said() > seal.said() && died.said() < late.seal.said(), "died while it offered");

        withdraw(&seal, &h);
        assert!(seal.said() > late.seal.said());
        keep(&desk, "home", &late.seal, &mut late.hosted, 0);
        let mut last = late.seal.said();
        for instance in [100, 70_000, 70_001] {
            let (_, again, _) = left(&desk, "home", instance).unwrap();
            assert!(again.said() > last && again.said() < seal.said(), "start {instance}");
            last = again.said();
        }
        assert!(offered(&seal, &mut h).taken.seal.said() > seal.said(), "offered again");

        // Kept by a nori that numbered its words by its starts alone.
        let kept = desk.app_value(KEPT).unwrap().replace("\"generation\":2", "\"old\":2");
        desk.keep_app_value(KEPT, kept);
        assert!(left(&desk, "home", 70_002).unwrap().1.said() > 70_002 << 32);
    }

    /// A queue handed over by a door's request can be recorded and sent again: a jam taken once, or whose offer
    /// lapsed, is not taken.
    #[test]
    fn a_jam_is_taken_once_and_in_time() {
        let dir = nori_testdir::TempDir::new("taken-jam");
        let desk = settings(&dir, "desk.db");
        let (seal, mut h) = hosted();
        let first = offered(&seal, &mut h);
        assert!(!first.over(&desk, Some(3_000_000), 0) && first.over(&desk, Some(3_000_001), 0), "by the sync server's clock");
        assert!(!first.over(&desk, None, 3_000 + SKEW_MS) && first.over(&desk, None, 3_001 + SKEW_MS), "by the wall clock");
        let second = offered(&seal, &mut h);
        second.take(&desk, 0);
        assert!(first.over(&desk, None, 0), "one before the one taken");
        let third = offered(&seal, &mut h);
        assert!(!third.over(&desk, None, 0), "a later one");
        third.take(&desk, 0);
        assert_eq!(taken_before(&desk).len(), 1, "once a jam");
        for _ in 0..TAKEN_KEPT + 4 {
            let (seal, mut h) = hosted();
            offered(&seal, &mut h).take(&desk, 0);
        }
        assert_eq!(taken_before(&desk).len(), TAKEN_KEPT);
    }
}
