//! The jam this device hosts, kept so its app comes back to it after it went without a word: it crashed, the
//! system ended it, or its browser tab was loaded again. Quitting nori or opening another profile ends the jam.
//! The same record as JSON, sealed, hands the jam to another of my devices, which may run an older nori.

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
struct Kept<J, Text = String> {
    link: Text,
    /// The profile it plays from.
    profile: Text,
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
    /// Guests are in it, to whom the music goes on meanwhile.
    #[serde(default)]
    guests: bool,
}

/// When an offer lapses, by the clock the device that offers dated it with.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Until {
    /// The sync server's, µs.
    Server(i64),
    /// Its own wall clock, Unix ms: it does not know the server's.
    Wall(i64),
}

impl Until {
    /// Whether it lapsed by now, `server_us` and `unix_ms` on this device; None while this one does not know
    /// the clock it is dated by.
    fn passed(self, server_us: Option<i64>, unix_ms: i64) -> Option<bool> {
        match self {
            Until::Server(until) => server_us.map(|now| now > until),
            Until::Wall(until) => Some(unix_ms > until + SKEW_MS),
        }
    }
}

/// How far two devices' wall clocks may be apart, as at their doors.
const SKEW_MS: i64 = 300_000;

/// The number the words of generation `generation`'s host start after, its app started again `starts` times.
/// Guests drop a number heard, and of two devices holding the jam's key the one with the higher numbers hosts
/// it. So a host's restarts must never reach into the next generation ([`STARTS_MOST`]).
fn first(generation: u64, starts: u64) -> u64 {
    generation << 48 | starts << 32
}

/// After more starts than this in one generation a jam is over: its host has no number left to be heard by.
const STARTS_MOST: u64 = 0xffff;

fn generation(seal: &JamSeal) -> u64 {
    seal.said() >> 48
}

/// The generation a device the jam is offered to hosts it as: past every one offered before. The one after
/// it is this device's, should the other not take it. None once they ran out.
fn next_offer(seal: &JamSeal, h: &Hosted) -> Option<u64> {
    Some(generation(seal).max(h.offered_as) + 2).filter(|g| *g < 0xffff)
}

/// The device the jam was offered to did not take it: this one's words are past any it may still say. Kept
/// before ([`Hosted::withdrawing`]).
pub(super) fn withdraw(seal: &JamSeal, h: &mut Hosted) {
    seal.number_from(withdrawn(h));
    h.withdrawing = false;
}

fn withdrawn(h: &Hosted) -> u64 {
    first(h.offered_as + 1, 0)
}

#[derive(Serialize, Deserialize)]
struct Saved<K> {
    at_ms: i64,
    kept: K,
}

/// What was last written of the hosted jam, and when, Unix ms.
#[derive(Default)]
pub(super) struct Written {
    at_ms: i64,
    jam: Vec<u8>,
}

/// The jam to come back to, until its room is entered.
pub(super) struct Returning {
    pub(super) hosted: Box<Hosted>,
    at_ms: i64,
}

impl Returning {
    /// Whether the jam still runs: someone is in its room, or it was left only now.
    pub(super) fn runs(&self, present: usize, now_ms: i64) -> bool {
        present > 0 || now_ms.saturating_sub(self.at_ms) <= ALONE_MS
    }
}

/// Writes what the hosted jam needs to come back, when that changed or its time is old.
pub(super) fn keep(settings: &Settings, profile: &str, seal: &JamSeal, h: &mut Hosted, now_ms: i64) {
    let said = if h.withdrawing { withdrawn(h) } else { seal.said() };
    let (generation, starts) = (Some(said >> 48), said >> 32 & STARTS_MOST);
    let Some(seal) = seal.kept_text() else { return };
    let kept = Kept { link: h.link.as_str(), profile, seal, along: h.along, nearby: h.nearby, jam: &h.jam, generation, starts, offered_as: h.offered_as };
    let Ok(jam) = crate::db::pack(&kept) else { return };
    if h.written.jam == jam && now_ms - h.written.at_ms < STAMP_MS {
        return;
    }
    settings.keep_app_record(KEPT, &Saved { at_ms: now_ms, kept });
    h.written = Written { at_ms: now_ms, jam };
}

pub(super) fn forget(settings: &Settings) {
    if settings.has_app_value(KEPT) {
        settings.forget_app_value(KEPT);
    }
}

/// A jam as another of my devices hands it over by `until`: what its next host needs, `out` naming the songs
/// that wait as the devices name them to each other. A secret: only ever sealed ([`nori_sync::HandoffKey`]).
/// With which jam and generation it is, for the receipt; `h` keeps that it was offered.
pub(super) fn handoff(seal: &JamSeal, h: &mut Hosted, until: Until, rows: Option<&[bool]>, out: impl FnMut(&mut Song)) -> Option<(Vec<u8>, String)> {
    let next = next_offer(seal, h)?;
    let mut jam = h.jam.handed_over();
    if let (Some(rows), Some(by)) = (rows, &mut jam.by_index) {
        let mut saved = std::mem::take(by);
        for (now, (old, _)) in rows.iter().enumerate().filter(|(_, keep)| **keep).enumerate() {
            if let Some(credit) = saved.remove(&(old as u32)) {
                by.insert(now as u32, credit);
            }
        }
    }
    jam.each_waiting(out);
    let kept = Kept { link: h.link.clone(), profile: String::new(), seal: seal.kept_text()?, along: h.along, nearby: h.nearby, jam, generation: Some(next), starts: 0, offered_as: 0 };
    let bytes = rmp_serde::to_vec_named(&Handoff { jam: kept, until, guests: h.along && h.jam.state().members.len() > 1 }).ok()?;
    h.offered_as = next;
    Some((bytes, named(seal, next)))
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
        let Some(Invite::Sync { server, key, host }) = nori_remote::parse_invite(&kept.link) else { return None };
        // A resumed or transferred host still advertises this link to new guests.
        let link = if nori_remote::is_public_server(&server) { nori_remote::invite_link(&server, &key, &host) } else { kept.link };
        let seal = JamSeal::resuming(&kept.seal, first(generation, starts))?;
        let hosted = Hosted { along: kept.along, nearby: kept.nearby, offered_as: kept.offered_as, ..Hosted::new(kept.jam, link) };
        Some(Taken { server, seal, hosted })
    }
}

/// A jam handed to this device, not yet taken.
pub(super) struct Offered {
    pub(super) taken: Taken,
    until: Until,
    guests: bool,
}

/// The offers this device took that could be handed to it again: each jam's room and generation, and when it
/// lapses. A door's requests can be recorded and sent again.
const TAKEN: &str = "takenJams";

/// Offers [`TAKEN`] keeps, more than anyone makes in the minutes one could be sent again. No other is taken
/// until one of them lapsed.
const TAKEN_KEPT: usize = 16;

/// Those of [`TAKEN`] not known to have lapsed by now.
fn taken_before(settings: &Settings, server_us: Option<i64>, unix_ms: i64) -> Vec<(String, u64, Until)> {
    let mut taken: Vec<(String, u64, Until)> = settings.app_record(TAKEN).ok().flatten().unwrap_or_default();
    taken.retain(|(_, _, until)| until.passed(server_us, unix_ms) != Some(true));
    taken
}

impl Offered {
    /// What [`handoff`] wrote, `name` naming its songs as this device does.
    pub(super) fn decode(bytes: &[u8], name: impl FnMut(&mut Song)) -> Option<Offered> {
        let Handoff { mut jam, until, guests } = rmp_serde::from_slice(bytes).ok()?;
        jam.jam.each_waiting(name);
        let generation = jam.generation.filter(|g| *g < 0xffff)?;
        Some(Offered { taken: Taken::of(jam, generation, 0)?, until, guests })
    }

    /// Which jam and generation it is ([`handoff`]).
    pub(super) fn named(&self) -> String {
        named(&self.taken.seal, generation(&self.taken.seal))
    }

    /// Whether it is not to be taken: it lapsed or may have, it or a later one of the jam was taken here, or
    /// this device could not remember that it took it.
    pub(super) fn over(&self, settings: &Settings, server_us: Option<i64>, unix_ms: i64) -> bool {
        let (room, own) = (self.taken.seal.room(), generation(&self.taken.seal));
        let before = taken_before(settings, server_us, unix_ms);
        self.until.passed(server_us, unix_ms) != Some(false) || before.len() >= TAKEN_KEPT || before.iter().any(|(r, g, _)| r == room.as_str() && *g >= own)
    }

    /// How long ago a jam with guests was handed over, ms; None for one without. Two devices' clocks may be a
    /// little apart: never before now.
    pub(super) fn guests_wait(&self, server_us: Option<i64>, unix_ms: i64) -> Option<i64> {
        let lasts = super::FORESEEN_US / 1_000;
        let since = match self.until {
            Until::Server(until) => server_us? / 1_000 - (until / 1_000 - lasts),
            Until::Wall(until) => unix_ms - (until - lasts),
        };
        self.guests.then_some(since.clamp(0, lasts))
    }

    /// It is taken, and never again.
    pub(super) fn take(self, settings: &Settings, server_us: Option<i64>, unix_ms: i64) -> Taken {
        let mut taken = taken_before(settings, server_us, unix_ms);
        taken.push((self.taken.seal.room().as_str().to_string(), generation(&self.taken.seal), self.until));
        settings.keep_app_record(TAKEN, &taken);
        self.taken
    }
}

/// The jam `profile` hosted here when its app went: its server, its seal with its words numbered on, and
/// the rest. `instance`: the process's, higher each start, which an older nori numbered them by.
pub(super) fn left(settings: &Settings, profile: &str, instance: u64) -> Option<(String, JamSeal, Returning)> {
    let read = settings.app_record_from(KEPT, |text| {
        let (at_ms, kept) = text.split_once('\n')?;
        Some(Saved::<Kept<Jam>> { at_ms: at_ms.parse().ok()?, kept: serde_json::from_str(kept).ok()? })
    });
    let Some(saved) = crate::db::Undecodable::new(KEPT).kept(read).ok()? else {
        forget(settings);
        return None;
    };
    let Saved { at_ms, mut kept } = saved?;
    if kept.profile != profile {
        return None;
    }
    let generation = *kept.generation.get_or_insert((instance >> 16) + 1);
    kept.starts += 1;
    if kept.starts > STARTS_MOST {
        forget(settings);
        return None;
    }
    // An offer made just before the app went may not have been written: the next one is past it too.
    kept.offered_as = kept.offered_as.max(generation) + 2;
    settings.keep_app_record(KEPT, &Saved { at_ms, kept: &kept });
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

    const UNTIL: Until = Until::Server(3_000_000);

    fn hosted() -> (JamSeal, Hosted) {
        let seal = JamSeal::hosting();
        let link = nori_remote::invite_link("https://sync.example", &seal.key_text(), &seal.host_text());
        let jam = Jam::new(seal.room().as_str().into(), seal.key_text(), "phone".into(), "Phone".into());
        (seal, Hosted::new(jam, link))
    }

    fn edit(settings: &Settings, change: impl FnOnce(&mut Kept<Jam>)) {
        let mut saved: Saved<Kept<Jam>> = settings.app_record(KEPT).unwrap().unwrap();
        change(&mut saved.kept);
        settings.keep_app_record(KEPT, &saved);
    }

    fn offered(seal: &JamSeal, h: &mut Hosted, until: Until) -> Offered {
        let (bytes, named) = handoff(seal, h, until, None, |_| {}).unwrap();
        let offered = Offered::decode(&bytes, |_| {}).unwrap();
        assert_eq!(offered.named(), named, "both name the same offer");
        offered
    }

    #[test]
    fn a_jam_from_an_older_host_advertises_the_current_link() {
        let (seal, mut host) = hosted();
        let link = nori_remote::invite_link(nori_sync::NORI_SERVER, &seal.key_text(), &seal.host_text());
        host.link = link.replace("nori.fm", "norifm.com");
        let taken = offered(&seal, &mut host, UNTIL).taken;
        assert_eq!(taken.server, nori_sync::NORI_SERVER);
        assert_eq!(taken.hosted.link, link);
        assert_eq!(taken.seal.room(), seal.room());
    }

    #[test]
    fn a_shortened_handoff_keeps_the_requester_of_the_copy_that_travels() {
        let (seal, mut host) = hosted();
        let by = host.jam.by_index.as_mut().unwrap();
        by.insert(0, ("same".into(), "First".into()));
        by.insert(2, ("same".into(), "Second".into()));
        let (bytes, _) = handoff(&seal, &mut host, UNTIL, Some(&[false, true, true]), |_| {}).unwrap();
        let next = Offered::decode(&bytes, |_| {}).unwrap();
        let by = next.taken.hosted.jam.by_index.unwrap();
        assert_eq!(by.len(), 1);
        assert_eq!(by[&1].1, "Second");
        assert_eq!(host.jam.by_index.unwrap()[&0].1, "First");
    }

    /// The highest numbers host the jam. An offer taken back beats the device that took it late, however
    /// often that one's app starts again; a host that died in the middle of its offer is below the other.
    #[test]
    fn starting_again_never_wins_a_jam_back() {
        let dir = nori_testdir::TempDir::new("kept-jam");
        let (phone, desk) = (settings(&dir, "phone.db"), settings(&dir, "desk.db"));
        let (seal, mut h) = hosted();
        let mut late = offered(&seal, &mut h, UNTIL).take(&desk, Some(0), 0);
        keep(&phone, "home", &seal, &mut h, 0);
        edit(&phone, |kept| assert_eq!(std::mem::take(&mut kept.offered_as), 2));
        let (_, died, mut back) = left(&phone, "home", 100).unwrap();
        assert!(died.said() > seal.said() && died.said() < late.seal.said(), "died while it offered");
        assert!(offered(&died, &mut back.hosted, UNTIL).taken.seal.said() > late.seal.said(), "and offers it again");

        withdraw(&seal, &mut h);
        assert!(seal.said() > late.seal.said());
        keep(&desk, "home", &late.seal, &mut late.hosted, 0);
        let mut last = late.seal.said();
        for instance in [100, 70_000, 70_001] {
            let (_, again, _) = left(&desk, "home", instance).unwrap();
            assert!(again.said() > last && again.said() < seal.said(), "start {instance}");
            last = again.said();
        }
        assert!(offered(&seal, &mut h, UNTIL).taken.seal.said() > seal.said(), "offered again");

        // No number is said twice, so there is a last start.
        edit(&desk, |kept| assert_eq!(std::mem::replace(&mut kept.starts, STARTS_MOST - 1), 3));
        let kept = desk.app_blob(KEPT).unwrap();
        assert!(left(&desk, "home", 70_001).unwrap().1.said() < seal.said());
        assert!(left(&desk, "home", 70_001).is_none());

        // Kept by a nori that numbered its words by its starts alone.
        desk.keep_app_blob(KEPT, kept);
        edit(&desk, |kept| {
            assert_eq!(kept.generation.take(), Some(2));
            kept.starts = 0;
        });
        assert!(left(&desk, "home", 70_002).unwrap().1.said() > 70_002 << 32);
    }

    /// A queue handed over by a door's request can be recorded and sent again: a jam taken once, or whose offer
    /// lapsed, is not taken.
    #[test]
    fn a_jam_is_taken_once_and_in_time() {
        let dir = nori_testdir::TempDir::new("taken-jam");
        let desk = settings(&dir, "desk.db");
        let (seal, mut h) = hosted();
        let first = offered(&seal, &mut h, UNTIL);
        assert!(!first.over(&desk, Some(3_000_000), 0) && first.over(&desk, Some(3_000_001), 0), "by the sync server's clock");
        assert!(first.over(&desk, None, 0), "dated by a clock not known here");
        let apart = offered(&seal, &mut h, Until::Wall(3_000));
        assert!([None, Some(i64::MAX)].iter().all(|server| !apart.over(&desk, *server, 3_000 + SKEW_MS)), "no server's clock where it comes from");
        assert!(apart.over(&desk, None, 3_001 + SKEW_MS), "by the wall clock");
        offered(&seal, &mut h, UNTIL).take(&desk, Some(0), 0);
        assert!(apart.over(&desk, Some(0), 0), "one before the one taken");
        assert!(!offered(&seal, &mut h, UNTIL).over(&desk, Some(0), 0), "a later one");
    }

    /// However many jams come in the time one could be sent again, none taken is forgotten: the next waits.
    #[test]
    fn a_jam_taken_is_remembered_until_its_offer_lapsed() {
        let dir = nori_testdir::TempDir::new("taken-jams");
        let desk = settings(&dir, "desk.db");
        let mut offers = (0..TAKEN_KEPT).map(|_| hosted()).map(|(seal, mut h)| handoff(&seal, &mut h, UNTIL, None, |_| {}).unwrap().0).collect::<Vec<_>>();
        let read = |bytes: &[u8]| Offered::decode(bytes, |_| {}).unwrap();
        for bytes in &offers {
            assert!(!read(bytes).over(&desk, Some(0), 0));
            read(bytes).take(&desk, Some(0), 0);
        }
        let (seal, mut h) = hosted();
        let next = offered(&seal, &mut h, Until::Server(9_000_000));
        assert!(next.over(&desk, Some(3_000_000), 0), "one more than it remembers");
        offers.retain(|bytes| !read(bytes).over(&desk, Some(3_000_000), 0));
        assert!(offers.is_empty(), "taken again: {}", offers.len());
        assert!(!next.over(&desk, Some(3_000_001), 0), "the others lapsed");
    }

    #[test]
    fn an_old_jam_keeps_its_profile_and_time_through_migration_and_restart() {
        let dir = nori_testdir::TempDir::new("jam-upgrade");
        let path = dir.join("app.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let seal = JamSeal::hosting();
        let link = nori_remote::invite_link("https://sync.example", &seal.key_text(), &seal.host_text());
        let jam = Jam::new(seal.room().as_str().into(), "invite".into(), "host".into(), "Phone".into());
        let kept = serde_json::json!({ "link": link, "profile": "mine", "seal": seal.kept_text(), "along": false, "nearby": true, "jam": jam });
        settings.keep_app_value(KEPT, format!("123\n{kept}"));
        settings.writer.flush();
        assert!(left(&settings, "other", 0).is_none());
        assert!(settings.app_blob(KEPT).is_some());
        drop(settings);
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let (_, resumed, returning) = left(&settings, "mine", 0).unwrap();
        assert_eq!(resumed.room(), seal.room());
        assert!(!returning.hosted.along && returning.hosted.nearby);
        assert!(returning.runs(0, 123 + ALONE_MS));
        assert!(!returning.runs(0, 124 + ALONE_MS));
        settings.keep_app_blob(KEPT, vec![0x81]);
        assert!(left(&settings, "mine", 0).is_none());
        assert!(!settings.has_app_value(KEPT));
    }
}
