use nori_settings::settings::{ProfileIcon, SavedServer};

use super::*;
use crate::profile::tests::{browser, navidrome, phone, youtube, PLUGIN};
use crate::profile::Plays;

/// One device: its profiles and its book, on a clock the test sets.
struct Device {
    by: &'static str,
    here: Here,
    servers: Vec<SavedServer>,
    book: Book,
    now_ms: i64,
    /// What the merges here said, oldest first.
    notices: Vec<Notice>,
}

impl Device {
    fn new(by: &'static str, servers: Vec<SavedServer>) -> Device {
        Device { by, here: phone(), servers, book: Book::default(), now_ms: 1_000, notices: Vec::new() }
    }

    /// What this device tells the others after its user's edits.
    fn say(&mut self) -> Changes {
        self.book.notice(&self.servers, &self.here, self.by, self.now_ms)
    }

    fn hear(&mut self, theirs: Changes) -> bool {
        self.say();
        let (changed, notices) = self.book.take(theirs, &mut self.servers, &self.here, self.now_ms);
        self.notices.extend(notices);
        changed
    }

    /// Both devices tell each other everything, as a meeting in the group room does.
    fn meet(&mut self, other: &mut Device) {
        self.say();
        other.say();
        let (mine, theirs) = (self.book.state().with_pictures(0), other.book.state().with_pictures(0));
        other.hear(mine.clone());
        let back = other.book.answer(&mine, true);
        self.hear(theirs.clone());
        let more = self.book.answer(&theirs, true);
        self.hear(back);
        other.hear(more);
    }

    fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.servers.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        names
    }

    fn get(&self, name: &str) -> &SavedServer {
        self.servers.iter().find(|s| s.name == name).unwrap()
    }

    fn edit(&mut self, name: &str, f: impl FnOnce(&mut SavedServer)) {
        f(self.servers.iter_mut().find(|s| s.name == name).unwrap());
    }
}

impl Device {
    /// The provider names the session profile `local` has here; what this device then tells the others.
    fn names_account(&mut self, local: &str, account: &str) -> Changes {
        let mut said = self.book.named(local, account.into(), Some("Ann".into()), &mut self.servers, self.by);
        said.removed.extend(self.book.merge_accounts(&mut self.servers, self.by, self.now_ms).removed);
        said
    }

    /// Hears `theirs` as a session does: the profiles of one account become one.
    fn hears(&mut self, theirs: Changes) -> Changes {
        self.hear(theirs);
        self.book.merge_accounts(&mut self.servers, self.by, self.now_ms)
    }

    fn ids(&self) -> Vec<&str> {
        self.servers.iter().map(|s| s.id.as_str()).collect()
    }
}

fn named(name: &str, url: &str) -> SavedServer {
    SavedServer { name: name.into(), ..navidrome(&format!("id-{name}"), url) }
}

#[test]
fn a_merge_keeps_the_profile_in_use_else_the_first() {
    let offer = MergeOffer { a: "home".into(), b: "public".into() };
    assert_eq!(offer.kept("public"), ("public", "home"));
    assert_eq!(offer.kept("home"), ("home", "public"));
    assert_eq!(offer.kept("other"), ("home", "public"));
}

#[test]
fn files_and_groups_without_sign_ins_match_on_the_phone_and_web() {
    let profiles = [ServerKind::Local, ServerKind::Group].map(|kind| SavedServer {
        id: kind.id().into(),
        name: kind.id().into(),
        members: if kind == ServerKind::Group { vec![ServerKind::Local.id().into()] } else { vec![] },
        kind, ..Default::default()
    });
    let mut native = Device::new("phone", profiles.to_vec());
    // Native providers declare that sign-in can be copied. These two have none.
    native.here.copied.extend(profiles.iter().map(|p| p.kind.id().to_owned()));
    let mut web = Device { here: browser(), ..Device::new("web", vec![]) };
    native.meet(&mut web);
    let first = native.book.state();
    assert_eq!(first.profiles.len(), 2);
    assert_eq!(first, web.book.state(), "matching profiles must not trigger another exchange on reconnect");
    for r in &mut native.book.records {
        let mut old = serde_json::to_value(&r.shared).unwrap();
        for key in ["user", "password", "apiKey"] {
            assert!(old["profile"].get(key).is_none());
            // An earlier native client stored empty fields on its side.
            old["profile"][key] = "".into();
        }
        old["profile"]["wifiOnly"] = false.into();
        r.shared = serde_json::from_value(old).unwrap();
    }
    assert!(native.say().is_empty(), "upgrading is not a profile edit");
    assert_eq!(native.book.state(), first);
    native.edit(ServerKind::Local.id(), |p| p.name = "Songs".into());
    let changes = native.say();
    assert_eq!(changes.profiles.len(), 1);
    assert!(web.hear(changes));
    assert_eq!(native.book.state(), web.book.state());
}

#[test]
fn reordering_a_subset_keeps_other_slots_and_settles() {
    let mut a = Device::new("a", vec![
        named("Home", "https://home.example"), named("Work", "https://work.example"),
        named("Studio", "https://studio.example"), named("Car", "https://car.example"),
    ]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);
    b.servers[0].sync_off = true;
    assert!(b.say().is_empty());
    b.servers.swap(1, 2);
    a.hear(b.say());
    assert_eq!(a.ids(), ["id-Home", "id-Studio", "id-Work", "id-Car"]);
    a.servers[3].sync_off = true;
    a.servers.swap(1, 2);
    b.hear(a.say());
    assert_eq!(b.servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Home", "Work", "Studio", "Car"]);
    assert!(a.say().is_empty() && b.say().is_empty());
    assert_eq!(a.book.order, b.book.order);
}

#[test]
fn concurrent_moves_settle_without_a_profile_edit_or_an_echo() {
    let mut a = Device::new("a", vec![
        named("Home", "https://home.example"), named("Work", "https://work.example"), named("Studio", "https://studio.example"),
    ]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);
    a.servers.rotate_left(1);
    b.servers.rotate_right(1);
    let (left, right) = (a.say(), b.say());
    assert!(left.profiles.is_empty() && right.profiles.is_empty());
    assert!(a.hear(right));
    assert!(!b.hear(left));
    let order = |d: &Device| d.servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert_eq!(order(&a), ["Studio", "Home", "Work"]);
    assert_eq!(order(&a), order(&b));
    assert!(a.say().is_empty() && b.say().is_empty());
    assert!(a.book.answer(&b.book.state(), true).is_empty());
    assert!(b.book.answer(&a.book.state(), true).is_empty());
}

#[test]
fn profiles_added_on_two_devices_apart_are_both_kept() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![named("Work", "https://work.example")]));
    a.meet(&mut b);
    assert_eq!((a.names(), b.names()), (vec!["Home", "Work"], vec!["Home", "Work"]));
    assert_eq!(a.get("Home").id, "id-Home", "a device's own profile keeps its id, and its local data with it");
    assert_ne!(b.get("Home").id, "id-Home", "the other device gives it its own");
    assert_eq!(b.get("Home").client_cert, "", "a certificate is a file on its device");
    assert_eq!(b.get("Home").password, "pw", "a server's sign-in is copied");
}

impl Device {
    fn sync_id(&self, name: &str) -> String {
        self.book.sync_id(&self.get(name).id).unwrap().to_string()
    }

    fn use_other(&mut self, id: &str) -> Changes {
        let (changes, notices) = self.book.use_other(id, &mut self.servers, &self.here, self.by);
        self.notices.extend(notices);
        changes
    }
}

#[test]
fn two_changes_over_one_version_keep_the_later_whole_and_set_the_other_aside() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    // a's clock runs far ahead: it decides nothing.
    a.now_ms += 1_000_000;
    a.edit("Home", |s| s.legacy_auth = true);
    b.edit("Home", |s| (s.name, s.alt_max_bit_rate) = ("House".into(), 128));
    let (from_a, from_b) = (a.say(), b.say());
    a.hear(from_b);
    b.hear(from_a);
    let id = a.sync_id("House");
    for d in [&a, &b] {
        let s = d.get("House");
        assert_eq!((s.alt_max_bit_rate, s.legacy_auth), (128, false), "{}: b's change stays, whole", d.by);
        assert_eq!(d.notices, [Notice::Changed { id: id.clone(), name: "House".into(), kept: "b".into(), other: "a".into() }], "{}", d.by);
    }
    // Use the other, on b: a's change, made over b's now, lays over it everywhere.
    let other = b.use_other(&id);
    a.hear(other);
    for d in [&a, &b] {
        let s = d.get("Home");
        assert_eq!((s.alt_max_bit_rate, s.legacy_auth, d.notices.len()), (0, true, 1), "{}", d.by);
    }
}

#[test]
fn a_change_made_over_the_version_held_lays_over_it_whatever_the_clocks() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    b.now_ms = -50_000;
    a.meet(&mut b);
    a.edit("Home", |s| s.name = "First".into());
    let first = a.say();
    b.hear(first);
    b.edit("First", |s| s.name = "Second".into());
    let second = b.say();
    a.hear(second);
    assert_eq!((a.names(), b.names()), (vec!["Second"], vec!["Second"]));
    assert!(a.notices.is_empty() && b.notices.is_empty());
}

#[test]
fn a_removal_wins_over_a_change_made_without_knowing_it_which_can_be_restored() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let id = a.sync_id("Home");
    a.servers.clear();
    b.edit("Home", |s| s.name = "Changed".into());
    let (removal, change) = (a.say(), b.say());
    a.hear(change);
    b.hear(removal);
    let notice = Notice::Removed { id: id.clone(), name: "Changed".into(), removed: "a".into(), changed: "b".into() };
    for d in [&a, &b] {
        assert!(d.servers.is_empty(), "{}", d.by);
        assert_eq!(d.notices, std::slice::from_ref(&notice), "{}", d.by);
    }
    // Restore, on a: b's change comes back everywhere.
    let restored = a.use_other(&id);
    b.hear(restored);
    assert_eq!((a.names(), b.names()), (vec!["Changed"], vec!["Changed"]));
    assert_eq!((a.notices.len(), b.notices.len()), (1, 1));
}

#[test]
fn a_removal_marker_is_dropped_after_ninety_days() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    a.servers.clear();
    let removal = a.say();
    let ninety_days = 90 * 24 * 60 * 60 * 1000_i64;
    let mut earlier = Device::new("earlier", b.servers.clone());
    earlier.book = b.book.clone();
    earlier.now_ms += ninety_days - 1;
    earlier.hear(removal.clone());
    assert!(earlier.servers.is_empty(), "the marker still applies just before ninety days");
    b.now_ms += ninety_days;
    b.hear(removal);
    assert_eq!(b.names(), ["Home"], "a marker that old arrives too late");
    a.now_ms += ninety_days;
    a.say();
    a.meet(&mut b);
    assert_eq!(a.names(), ["Home"], "a device away that long brings the profile back");
}

#[test]
fn a_move_to_another_server_drops_this_device_s_certificate() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    b.edit("Home", |s| (s.client_cert, s.client_cert_password) = ("b.p12".into(), "pw".into()));
    b.say();
    a.edit("Home", |s| s.name = "House".into());
    let renamed = a.say();
    b.hear(renamed);
    assert_eq!(b.get("House").client_cert, "b.p12", "the same server keeps it");
    a.edit("House", |s| s.alt_url = "https://second.example".into());
    b.hear(a.say());
    assert!(b.get("House").client_cert.is_empty());
    assert_eq!(b.notices.pop(), Some(Notice::CertificateDropped { name: "House".into() }));
    b.edit("House", |s| (s.client_cert, s.client_cert_password) = ("b.p12".into(), "pw".into()));
    a.edit("House", |s| s.url = "https://new.example".into());
    let moved = a.say();
    b.hear(moved);
    let s = b.get("House");
    assert_eq!((s.client_cert.as_str(), s.client_cert_password.as_str()), ("", ""));
    assert_eq!(b.notices, [Notice::CertificateDropped { name: "House".into() }]);
}

#[test]
fn a_removed_profile_does_not_come_back() {
    let (mut a, mut b, mut c) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]), Device::new("c", vec![]));
    a.meet(&mut b);
    b.meet(&mut c);
    a.servers.clear();
    let removed = a.say();
    assert_eq!(removed.removed.len(), 1);
    b.hear(removed);
    assert!(b.servers.is_empty());
    // c never heard it, and says it still has the profile.
    b.meet(&mut c);
    a.meet(&mut c);
    assert!(a.servers.is_empty() && b.servers.is_empty() && c.servers.is_empty());
}

#[test]
fn a_removal_made_after_a_change_or_a_profile_added_after_a_removal_stands() {
    for change_later in [true, false] {
        let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
        a.meet(&mut b);
        let (removal, change);
        if change_later {
            a.servers.clear();
            removal = a.say();
            b.hear(removal.clone());
            b.servers.push(SavedServer { name: "Back".into(), ..named("Home", "https://home.example") });
            change = b.say();
        } else {
            b.edit("Home", |s| s.name = "Changed".into());
            change = b.say();
            a.hear(change.clone());
            a.servers.clear();
            removal = a.say();
        }
        a.hear(change);
        b.hear(removal);
        let expected: Vec<&str> = if change_later { vec!["Back"] } else { vec![] };
        assert_eq!((a.names(), b.names()), (expected.clone(), expected), "changed later: {change_later}");
    }
}

#[test]
fn the_first_sync_is_a_union_where_one_profile_on_both_is_one() {
    let mut a = Device::new("a", vec![named("Home", "https://music.example/"), named("Old", "https://old.example")]);
    let mut b = Device::new("b", vec![SavedServer { id: "b-own".into(), ..named("Music", "HTTPS://music.example") }]);
    b.now_ms = 2_000;
    a.meet(&mut b);
    assert_eq!((a.names(), b.names()), (vec!["Music", "Old"], vec!["Music", "Old"]), "the later named one wins");
    assert_eq!((a.get("Music").id.as_str(), b.get("Music").id.as_str()), ("id-Home", "b-own"), "each keeps its own profile and its data");
    let (ra, rb) = (a.book.record("id-Home").unwrap(), b.book.record("b-own").unwrap());
    assert_eq!(ra.shared.id, rb.shared.id, "one sync identity");
    // A third device that already had it under the other identity follows.
    let mut c = Device::new("c", vec![named("Music", "https://music.example")]);
    c.meet(&mut b);
    assert_eq!(c.servers.len(), 2);
}

#[test]
fn a_profile_nori_cannot_tell_is_offered_for_merging() {
    let mut a = Device::new("a", vec![named("Home", "http://192.168.1.5:4533")]);
    let mut b = Device::new("b", vec![named("Public", "https://music.example")]);
    a.meet(&mut b);
    assert_eq!(a.names(), ["Home", "Public"]);
    let offers = a.book.offers(&a.servers);
    assert_eq!(offers.len(), 1);
    assert_eq!(b.book.offers(&b.servers).len(), 1);
    // Unrelated profiles are not offered.
    let mut c = Device::new("c", vec![SavedServer { user: "other".into(), ..named("Elsewhere", "http://10.0.0.2") }]);
    c.meet(&mut a);
    assert_eq!(c.book.offers(&c.servers).len(), 1, "only the pair");
    // Merged on b, keeping the public address: each device keeps its own profile.
    let (keep, drop) = (b.get("Public").id.clone(), b.get("Home").id.clone());
    let merged = b.book.merge(&keep, &drop, &mut b.servers, "b", 5_000);
    assert_eq!(b.names(), ["Public"]);
    a.hear(merged);
    assert_eq!(a.names(), ["Elsewhere", "Public"]);
    assert_eq!(a.get("Public").id, "id-Home", "a keeps the profile its user added");
    // Each device goes on at the address it used, with the other as its second.
    let at = |d: &Device| (d.get("Public").url.clone(), d.get("Public").alt_url.clone());
    let (home, public) = ("http://192.168.1.5:4533".to_string(), "https://music.example".to_string());
    assert_eq!(at(&a), (home.clone(), public.clone()));
    assert_eq!(at(&b), (public.clone(), home.clone()));
    assert_eq!(a.get("Public").client_cert, "c.p12", "the same server keeps its certificate");
    assert_eq!(b.get("Public").client_cert, "c.p12");
    assert!(a.say().is_empty() && b.say().is_empty(), "nothing more to say");
    assert!(a.notices.is_empty(), "{:?}", a.notices);
    let mut late = Device::new("late", vec![]);
    late.meet(&mut a);
    assert_eq!(at(&late), (public, home), "a's own address stays on a");
    assert!(a.book.offers(&a.servers).is_empty());
    // Kept apart, an offer goes away.
    let (x, y) = (c.get("Home").id.clone(), c.get("Public").id.clone());
    c.book.keep_apart(&x, &y);
    assert!(c.book.offers(&c.servers).is_empty());
}

/// Where profile `name` of `d` is reached: its first address, then its second.
fn at<'a>(d: &'a Device, name: &str) -> (&'a str, &'a str) {
    let s = d.get(name);
    (&s.url, &s.alt_url)
}

#[test]
fn an_address_for_one_device_stays_there_while_the_rest_syncs() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    b.edit("Home", |s| (s.url, s.own_address, s.client_cert) = ("http://10.0.0.2:4533".into(), true, "b.p12".into()));
    assert!(b.say().is_empty(), "no change for the others");
    b.edit("Home", |s| s.password = "new".into());
    let password = b.say();
    a.hear(password);
    assert_eq!((at(&a, "Home"), a.get("Home").password.as_str()), (("https://home.example", ""), "new"));
    a.edit("Home", |s| s.name = "House".into());
    b.hear(a.say());
    assert_eq!(at(&b, "House"), ("http://10.0.0.2:4533", ""), "another change leaves b's address alone");
    assert_eq!(b.get("House").client_cert, "b.p12", "and the certificate made for it");
    // A device that was away meets both.
    let mut c = Device::new("c", vec![named("Mine", "https://home.example")]);
    b.meet(&mut c);
    assert_eq!((b.servers.len(), c.servers.len()), (1, 1), "known by the address the others use");
    assert_eq!(b.get("House").url, "http://10.0.0.2:4533");
    // Back at the others' address: nothing to ask or to say.
    let saved = b.get("House").clone();
    assert!(!b.book.asks_address(&saved, &SavedServer { url: "https://home.example/".into(), ..saved.clone() }));
    assert!(!b.book.asks_address(&saved, &SavedServer { name: "Renamed".into(), ..saved.clone() }), "no new address");
    assert!(b.book.asks_address(&saved, &SavedServer { url: "https://new.example".into(), ..saved.clone() }));
    assert!(b.book.asks_address(&saved, &SavedServer { alt_url: "https://new.example".into(), ..saved.clone() }));
    b.edit("House", |s| s.sync_off = true);
    b.say();
    assert!(!b.book.asks_address(&saved, &SavedServer { url: "https://new.example".into(), ..saved.clone() }), "a profile that does not sync has no other devices");
}

#[test]
fn an_address_for_all_devices_reaches_one_that_has_its_own() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let mine = |s: &mut SavedServer| (s.url, s.own_address) = ("http://10.0.0.2:4533".into(), true);
    b.edit("Home", mine);
    b.say();
    a.edit("Home", |s| s.url = "https://new.example".into());
    b.hear(a.say());
    assert_eq!((at(&b, "Home"), b.get("Home").own_address), (("https://new.example", ""), false));
    // Its own again: the move it took already does not take it a second time.
    b.edit("Home", mine);
    a.edit("Home", |s| s.name = "House".into());
    b.hear(a.say());
    assert_eq!(b.get("House").url, "http://10.0.0.2:4533");
    // Given to all devices from b.
    b.edit("House", |s| s.own_address = false);
    let moved = b.say();
    a.hear(moved);
    assert_eq!(at(&a, "House"), ("http://10.0.0.2:4533", ""));
    assert_eq!(a.notices, [Notice::CertificateDropped { name: "House".into() }], "a's certificate was for the server before");
    assert!(b.notices.is_empty());
}

#[test]
fn how_a_device_reaches_the_network_stays_there() {
    let proxy = nori_settings::proxy::SavedProxy { host: "proxy.lan".into(), port: 1081, login: None };
    let (mut a, mut b) = (Device::new("a", vec![SavedServer { proxy: Some(proxy.clone()), wifi_only: true, ..named("Home", "https://home.example") }]), Device::new("b", vec![]));
    a.meet(&mut b);
    assert_eq!((b.get("Home").proxy.clone(), b.get("Home").wifi_only), (None, false));
    b.edit("Home", |s| s.name = "House".into());
    a.hear(b.say());
    assert_eq!((a.get("House").proxy.clone(), a.get("House").wifi_only), (Some(proxy), true));
}

#[test]
fn a_merge_heard_before_its_profile_keeps_this_device_s_address() {
    let mut a = Device::new("a", vec![named("Home", "http://192.168.1.5:4533")]);
    let mut b = Device::new("b", vec![]);
    b.hear(a.say());
    // Added on b after a went away: a hears of the merge first.
    b.servers.push(named("Public", "https://music.example"));
    b.say();
    let (keep, drop) = (b.get("Public").id.clone(), b.get("Home").id.clone());
    let merged = b.book.merge(&keep, &drop, &mut b.servers, "b", 5_000);
    a.hear(Changes { removed: merged.removed, ..Default::default() });
    assert_eq!(at(&a, "Home"), ("http://192.168.1.5:4533", ""));
    assert!(a.say().is_empty());
    a.hear(Changes { profiles: merged.profiles, ..Default::default() });
    assert_eq!(at(&a, "Public"), ("http://192.168.1.5:4533", "https://music.example"));
    assert_eq!(at(&b, "Public"), ("https://music.example", "http://192.168.1.5:4533"));
    assert!(a.say().is_empty() && b.say().is_empty());
}

#[test]
fn a_merge_passes_no_device_s_address_for_itself_on() {
    let mut a = Device::new("a", vec![named("Home", "http://localhost:4533")]);
    let mut b = Device::new("b", vec![named("Public", "https://music.example")]);
    a.meet(&mut b);
    let (keep, drop) = (b.get("Public").id.clone(), b.get("Home").id.clone());
    a.hear(b.book.merge(&keep, &drop, &mut b.servers, "b", 5_000));
    assert_eq!(at(&a, "Public"), ("http://localhost:4533", "https://music.example"));
    assert_eq!(at(&b, "Public"), ("https://music.example", ""));
}

#[test]
fn a_playback_only_member_keeps_its_role_under_another_devices_ids() {
    let home = named("Home", "https://home.example");
    let archive = named("Archive", "https://archive.example");
    let group = SavedServer {
        id: "g".into(), name: "Group".into(), kind: ServerKind::Group,
        members: vec![home.id.clone(), archive.id.clone()], playback_only: vec![archive.id.clone()], ..Default::default()
    };
    let mut a = Device::new("a", vec![group, home, archive]);
    let mut b = Device::new("b", vec![]);
    let first = a.say();
    let (groups, sources) = first.profiles.into_iter().partition(|p| p.kind() == ServerKind::Group);
    b.hear(Changes { profiles: groups, ..Default::default() });
    b.hear(Changes { profiles: sources, order: first.order, ..Default::default() });
    assert_eq!(b.get("Group").playback_only, [b.get("Archive").id.clone()]);
    assert!(b.say().is_empty());
}

#[test]
fn merging_profiles_keeps_their_groups_playable_on_both_devices() {
    let mut a = Device::new("a", vec![named("Home", "http://192.168.1.5:4533")]);
    let mut b = Device::new("b", vec![named("Public", "https://music.example")]);
    a.meet(&mut b);
    let group = |name: &str, members| SavedServer { id: name.into(), name: name.into(), kind: ServerKind::Group, members, ..Default::default() };
    let (keep, drop) = (b.get("Public").id.clone(), b.get("Home").id.clone());
    b.servers.push(group("Inside", vec![drop.clone()]));
    b.servers.push(group("Outside", vec![keep.clone()]));
    b.servers.push(group("Both", vec![drop.clone(), keep.clone()]));
    let groups = b.say();
    a.hear(groups.clone());
    let merged = b.book.merge(&keep, &drop, &mut b.servers, "b", 5_000);
    a.hear(merged.clone());
    let mut c = Device::new("c", vec![]);
    c.hear(b.book.state());
    let mut late = Device::new("late", vec![]);
    late.hear(merged);
    late.hear(groups);
    for device in [&mut a, &mut b, &mut c, &mut late] {
        for name in ["Inside", "Outside", "Both"] {
            assert_eq!(device.get(name).members, [device.get("Public").id.clone()], "{name} on {}", device.by);
        }
        assert!(device.say().is_empty(), "a merge should not prompt a fresh edit on {}", device.by);
    }
}

#[test]
fn a_late_group_follows_two_merges_received_in_reverse() {
    let mut a = Device::new("a", vec![
        named("Home", "http://192.168.1.5:4533"), named("Public", "https://music.example"), named("Work", "https://other.example"),
        SavedServer { id: "g".into(), name: "Group".into(), kind: ServerKind::Group, members: vec!["id-Home".into()], ..Default::default() },
    ]);
    let first = a.say();
    let mut b = Device::new("b", vec![]);
    let (groups, rest) = first.profiles.into_iter().partition(|p| p.kind() == ServerKind::Group);
    b.hear(Changes { profiles: rest, order: first.order, ..Default::default() });
    let one = a.book.merge("id-Public", "id-Home", &mut a.servers, "a", 5000);
    let two = a.book.merge("id-Work", "id-Public", &mut a.servers, "a", 6000);
    b.hear(two);
    b.hear(one);
    b.hear(Changes { profiles: groups, ..Default::default() });
    assert_eq!(b.get("Group").members, [b.get("Work").id.clone()]);
    assert_eq!(b.names(), ["Group", "Work"]);
    assert!(b.say().is_empty());
}

#[test]
fn a_newer_nori_s_parts_of_a_profile_travel_unchanged() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let mut newer = a.book.state();
    newer.profiles[0].profile.newer.insert("lyricsAccount".into(), "x".into());
    newer.profiles[0].newer.insert("mood".into(), "calm".into());
    newer.profiles[0].stamp.n += 1;
    b.hear(newer);
    b.edit("Home", |s| s.name = "Renamed".into());
    let sent = b.say();
    assert_eq!((sent.profiles[0].profile.newer["lyricsAccount"].as_str(), sent.profiles[0].newer["mood"].as_str()), (Some("x"), Some("calm")));
}

#[test]
fn a_sign_in_that_is_not_copied_stays_on_its_device() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt")]), Device::new("b", vec![]));
    a.meet(&mut b);
    assert_eq!(b.get("YT").api_key, "", "synced without the sign-in");
    b.edit("YT", |s| s.api_key = "b's own".into());
    assert!(b.say().is_empty(), "a sign-in here is no change for the others");
    a.edit("YT", |s| s.name = "Tube".into());
    let rename = a.say();
    b.hear(rename);
    assert_eq!((b.get("Tube").api_key.as_str(), a.get("Tube").api_key.as_str()), ("b's own", "cookie"));
}

#[test]
fn jellyfin_accounts_at_the_same_address_stay_distinct_before_and_after_sign_in() {
    let jellyfin = |name: &str| SavedServer {
        kind: ServerKind::Jellyfin, user: name.into(), api_key: "private".into(), ..named(name, "https://music.example")
    };
    let mut a = Device::new("a", vec![jellyfin("Ann"), jellyfin("Bob")]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);
    assert_eq!(a.book.unnamed().len(), 2);
    assert_eq!(b.names(), ["Ann", "Bob"]);
    assert!(b.servers.iter().all(|s| s.user.is_empty() && s.api_key.is_empty()));
    let ann = b.get("Ann").id.clone();
    let bob = b.get("Bob").id.clone();
    assert_ne!(ann, bob);
    b.hear(a.names_account("id-Ann", "jellyfin:server:1"));
    b.hear(a.names_account("id-Bob", "jellyfin:server:2"));
    assert_eq!(b.book.check_account(&ann, Some("jellyfin:server:1")), SignInCheck::Accepted);
    assert!(matches!(b.book.check_account(&bob, Some("jellyfin:server:1")), SignInCheck::OtherAccount { .. }));
    assert_eq!(b.book.check_account(&bob, Some("jellyfin:server:2")), SignInCheck::Accepted);
    assert_eq!(b.names(), ["Ann", "Bob"]);
}

#[test]
fn a_sign_in_on_another_device_is_accepted_only_for_the_same_account() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let (check, said) = a.book.signed_in("yt", Some("UC1".into()), Some("Ann".into()), "a");
    assert_eq!(check, SignInCheck::Accepted);
    b.hear(said);
    let local = b.get("YT").id.clone();
    assert_eq!(b.book.signed_in(&local, Some("UC2".into()), Some("Bob".into()), "b").0, SignInCheck::OtherAccount { name: Some("Ann".into()) }, "named as the account's own device names it");
    assert_eq!(b.book.signed_in(&local, Some("UC1".into()), Some("Ann".into()), "b"), (SignInCheck::Accepted, Changes::default()));
    let (_, renamed) = b.book.signed_in(&local, Some("UC1".into()), Some("Ann B.".into()), "b");
    a.hear(renamed);
    assert_eq!(a.book.signed_in("yt", Some("UC3".into()), None, "a").0, SignInCheck::OtherAccount { name: Some("Ann B.".into()) }, "the account's new name travels");
}

#[test]
fn conflicting_first_sign_ins_do_not_keep_another_accounts_credentials() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt")]), Device::new("b", vec![]));
    a.meet(&mut b);
    a.servers.push(SavedServer { id: "local-group".into(), sync_off: true, kind: ServerKind::Group, members: vec!["yt".into()], ..Default::default() });
    b.edit("YT", |s| s.api_key = "Bob's cookie".into());
    let local = b.get("YT").id.clone();
    a.book.signed_in("yt", Some("UC1".into()), None, "a");
    // A concurrent edit has no account yet. It must not erase the local verification.
    b.edit("YT", |s| s.name = "Tube".into());
    a.hear(b.say());
    b.book.signed_in(&local, Some("UC2".into()), None, "b");
    a.meet(&mut b);
    assert_eq!(b.get("Tube").api_key, "Bob's cookie");
    let synced = a.servers.iter().find(|s| !s.sync_off).unwrap();
    assert_eq!(synced.api_key, "");
    assert_ne!(synced.id, "yt", "the plugin session is keyed by local profile ID");
    assert!(a.servers.iter().any(|s| s.sync_off && s.id == "yt" && s.api_key == "cookie"));
    assert_eq!(a.servers.iter().find(|s| s.id == "local-group").unwrap().members, ["yt"]);
    assert!(matches!(a.book.signed_in(&synced.id, Some("UC1".into()), None, "a").0, SignInCheck::OtherAccount { .. }));
}

/// Two devices signed in to one account before they were paired: once their provider names it, each keeps the
/// profile it is signed in with, as one profile of the group, whichever of them names it first.
#[test]
fn one_account_added_on_two_devices_becomes_one_profile_signed_in_on_both() {
    for a_first in [true, false] {
        let (mut a, mut b) = (Device::new("a", vec![youtube("yt-a")]), Device::new("b", vec![youtube("yt-b")]));
        let group = SavedServer { id: "both".into(), name: "Both".into(), kind: ServerKind::Group, members: vec!["yt-b".into()], ..Default::default() };
        b.servers.push(group);
        a.meet(&mut b);
        assert_eq!((a.servers.len(), b.servers.len()), (3, 3), "nothing tells them apart from two accounts yet");
        let (first, second, ids) = if a_first { (&mut a, &mut b, ["yt-a", "yt-b"]) } else { (&mut b, &mut a, ["yt-b", "yt-a"]) };
        let said = first.names_account(ids[0], "UC1");
        assert!(second.hears(said).removed.is_empty());
        assert_eq!(second.book.unnamed().len(), 2, "hearing the other's account names none here");
        let said = second.names_account(ids[1], "UC1");
        first.hears(said);
        a.meet(&mut b);
        for (d, own) in [(&mut a, "yt-a"), (&mut b, "yt-b")] {
            let yt: Vec<_> = d.servers.iter().filter(|s| !s.is_group()).collect();
            assert_eq!(yt.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [own], "{}: its own profile", d.by);
            assert_eq!((yt[0].api_key.as_str(), yt[0].sync_off), ("cookie", false), "{}: signed in", d.by);
            assert_eq!(d.get("Both").members, [own], "{}: in its group once", d.by);
            assert!(d.notices.is_empty(), "{}: nothing to ask", d.by);
            assert!(d.say().is_empty(), "{}: settled", d.by);
        }
        let state = |d: &Device| {
            let mut all = d.book.state().profiles;
            all.sort_by(|x, y| x.id.cmp(&y.id));
            all
        };
        assert_eq!(state(&a), state(&b));
        // A third device gets one.
        let mut c = Device::new("c", vec![]);
        c.meet(&mut a);
        assert_eq!(c.names(), ["Both", "YT"]);
    }
}

/// The copy sync brought is the one signed in on this device: it stays, not the one signed out.
#[test]
fn of_one_accounts_profiles_the_signed_in_one_stays() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt-a")]), Device::new("b", vec![SavedServer { api_key: String::new(), ..youtube("yt-b") }]));
    a.meet(&mut b);
    let copy = b.ids().into_iter().find(|id| *id != "yt-b").unwrap().to_string();
    b.servers.iter_mut().find(|s| s.id == copy).unwrap().user = "Ann".into();
    b.names_account(&copy, "UC1");
    let shared = b.book.records.iter_mut().find(|r| r.local == "yt-b").unwrap();
    shared.shared.account = Some("UC1".into());
    shared.verified = Some("UC1".into());
    b.book.merge_accounts(&mut b.servers, "b", 1_000);
    assert_eq!(b.ids(), [copy.as_str()]);
    assert_eq!(b.book.took_place(), [("yt-b".to_string(), copy)], "the profile in use follows it");
}

/// Two profiles of one account on one device are two on purpose (one for each of its channels), on every device.
#[test]
fn two_profiles_of_an_account_on_one_device_stay_two_everywhere() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt-1"), youtube("yt-2")]), Device::new("b", vec![youtube("yt-b")]));
    a.meet(&mut b);
    let mut said = a.names_account("yt-1", "UC1");
    let more = a.names_account("yt-2", "UC1");
    assert!(more.removed.is_empty());
    said.profiles.extend(more.profiles);
    b.hears(said);
    let said = b.names_account("yt-b", "UC1");
    a.hears(said);
    a.meet(&mut b);
    assert_eq!((a.servers.len(), b.servers.len()), (2, 2), "b's own is one of them, the other stays beside it");
    assert!(b.ids().contains(&"yt-b"));
    let mut c = Device::new("c", vec![]);
    c.meet(&mut a);
    assert_eq!(c.servers.len(), 2, "nor does a new device take one for the other");
}

/// The session from before the pairing turns out to be another account than the profile syncs with: it keeps
/// its downloads and sign-in, apart from the synced profile.
#[test]
fn a_session_found_to_be_another_account_is_set_apart() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let local = b.get("YT").id.clone();
    let (_, said) = b.book.signed_in(&local, Some("UC2".into()), None, "b");
    a.hears(said);
    assert_eq!(a.ids().len(), 2, "the unknown session cannot be used as UC2");
    a.names_account("yt", "UC1");
    let (own, synced) = (a.servers.iter().find(|s| s.id == "yt").unwrap(), a.servers.iter().find(|s| s.id != "yt").unwrap());
    assert_eq!((own.sync_off, own.api_key.as_str()), (true, "cookie"));
    assert_eq!((synced.sync_off, synced.api_key.as_str()), (false, ""), "it waits for a sign-in to its own account");
    assert!(a.say().is_empty());
}

#[test]
fn a_sign_in_naming_no_account_is_kept_unchecked_and_names_none() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("yt")]), Device::new("b", vec![]));
    a.meet(&mut b);
    assert_eq!(a.book.signed_in("yt", None, None, "a"), (SignInCheck::Unchecked, Changes::default()));
    let local = b.get("YT").id.clone();
    let (check, said) = b.book.signed_in(&local, Some("UC2".into()), None, "b");
    assert_eq!(check, SignInCheck::Accepted, "no account was named before");
    a.hear(said);
    assert!(a.servers.iter().any(|s| s.id == "yt" && s.sync_off && s.api_key == "cookie"));
    let synced = a.servers.iter().find(|s| !s.sync_off).unwrap();
    assert!(synced.api_key.is_empty());
    assert_eq!(a.book.signed_in(&synced.id, Some("UC1".into()), None, "a").0, SignInCheck::OtherAccount { name: None }, "the account named first is the profile's");
}

#[test]
fn a_plugin_a_profile_needs_is_installed_where_plugins_run() {
    let mut a = Device::new("a", vec![youtube("yt")]);
    let mut b = Device { here: Here { plugins: vec![], ..phone() }, ..Device::new("b", vec![]) };
    a.say();
    b.hear(a.book.state());
    assert_eq!(b.book.needed(&b.here).iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [PLUGIN]);
    assert!(b.book.needed(&phone()).is_empty(), "installed, it is needed no more");
    let mut web = Device { here: browser(), ..Device::new("w", vec![]) };
    web.hear(a.book.state());
    assert!(web.book.needed(&web.here).is_empty(), "a browser runs no plugins");
    assert_eq!(web.names(), ["YT"], "it lists the profile, as unavailable");
}

#[test]
fn a_device_that_cannot_play_a_profile_still_gets_its_sign_in_and_takes_none_away() {
    let copied = Here { copied: vec!["subsonic".into(), PLUGIN.into()], ..phone() };
    let mut a = Device { here: copied, ..Device::new("a", vec![youtube("yt")]) };
    let mut web = Device { here: browser(), ..Device::new("w", vec![]) };
    a.meet(&mut web);
    assert_eq!(web.get("YT").api_key, "cookie", "paired devices are trusted alike");
    assert_eq!(web.here.plays, Plays::Servers);
    web.edit("YT", |s| s.name = "Renamed on the web".into());
    let rename = web.say();
    a.hear(rename);
    assert_eq!(a.get("Renamed on the web").api_key, "cookie");
}

#[test]
fn sync_off_keeps_the_profile_here_and_removes_it_elsewhere_if_asked() {
    for elsewhere in [false, true] {
        let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
        a.meet(&mut b);
        assert!(a.book.synced("id-Home"));
        let said = a.book.sync_off("id-Home", elsewhere, "a", 2_000);
        a.edit("Home", |s| s.sync_off = true);
        b.hear(said);
        assert_eq!(a.names(), ["Home"]);
        assert_eq!(b.servers.len(), usize::from(!elsewhere), "elsewhere: {elsewhere}");
        // What b says about it no longer reaches a.
        if !elsewhere {
            b.edit("Home", |s| s.name = "Changed".into());
            let change = b.say();
            a.hear(change);
        }
        a.meet(&mut b);
        assert_eq!(a.names(), ["Home"]);
        assert!(!a.book.synced("id-Home"));
    }
}

#[test]
fn a_jam_guest_s_profile_never_syncs() {
    let mut a = Device::new("a", vec![SavedServer { api_key: nori_remote::guest_key("k"), ..named("Jam", "https://music.example") }]);
    assert!(a.say().is_empty());
}

#[test]
fn a_group_names_its_members_by_each_device_s_own_ids() {
    let group = SavedServer { id: "id-Both".into(), name: "Both".into(), kind: nori_settings::settings::ServerKind::Group, members: vec!["id-Home".into()], ..SavedServer::default() };
    // The group is listed before its member, and b hears it before the member too.
    let (mut a, mut b) = (Device::new("a", vec![group, named("Home", "https://home.example")]), Device::new("b", vec![]));
    let first = a.say();
    let home = a.sync_id("Home");
    assert!(first.profiles.iter().any(|p| p.profile.members == [home.as_str()]), "a names the member by its sync identity: {first:?}");
    let (groups, rest): (Vec<Shared>, Vec<Shared>) = first.profiles.into_iter().partition(|p| p.kind() == ServerKind::Group);
    b.hear(Changes { profiles: groups, order: first.order, ..Default::default() });
    b.hear(Changes { profiles: rest, ..Default::default() });
    assert_eq!(b.get("Both").members, [b.get("Home").id.clone()]);
    assert_ne!(b.get("Home").id, "id-Home");
    assert!(b.say().is_empty(), "the group's members as b names them are the same group");
    // Sync of the member turned off here only: the others keep the group whole.
    a.book.sync_off("id-Home", false, "a", 2_000);
    a.edit("Home", |s| s.sync_off = true);
    a.edit("Both", |s| s.name = "Both of them".into());
    let renamed = a.say();
    b.hear(renamed);
    assert_eq!((b.get("Both of them").members.clone(), b.names()), (vec![b.get("Home").id.clone()], vec!["Both of them", "Home"]));
}

#[test]
fn a_removal_goes_back_over_a_later_change_it_set_aside() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let id = a.sync_id("Home");
    for name in ["One", "Two", "Three"] {
        b.servers[0].name = name.into();
        b.say();
    }
    a.servers.clear();
    a.say();
    // What b holds, as a kept copy would: its change is newer by the clock, but did not know the removal.
    a.hear(b.book.state());
    let back = a.book.answer(&b.book.state(), true);
    assert!(back.removed.iter().any(|m| m.id == id), "{back:?}");
    b.hear(back);
    assert!(b.servers.is_empty());
}

#[test]
fn a_survivor_replaces_a_newer_deletion_in_the_kept_copy_without_becoming_an_edit() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let original = a.book.state().profiles[0].stamp.clone();
    b.servers.clear();
    b.say();
    let copy = b.book.state();
    assert!(copy.removed[0].stamp > original);

    let merge = a.book.group_merge(b.book.destination());
    a.book.merge_group(&merge, &mut a.servers, a.now_ms);
    a.hear(copy.clone());
    let reply = a.book.answer(&copy, true);
    assert_eq!(reply.profiles[0].stamp, original);
    b.hear(reply);
    assert_eq!(b.names(), ["Home"]);
    assert!(b.book.state().removed.is_empty());
}

#[test]
fn sync_on_again_after_removing_elsewhere_brings_the_profile_back() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let said = a.book.sync_off("id-Home", true, "a", 2_000);
    a.edit("Home", |s| s.sync_off = true);
    b.hear(said);
    assert!(b.servers.is_empty());
    a.edit("Home", |s| s.sync_off = false);
    let again = a.say();
    b.hear(again);
    assert_eq!(b.names(), ["Home"]);
}

#[test]
fn a_renamed_group_keeps_its_member_when_sync_is_turned_back_on() {
    let files = SavedServer { id: "files".into(), name: "Files".into(), kind: ServerKind::Local, ..Default::default() };
    let home = named("Home", "https://home.example");
    let mix = SavedServer { id: "mix".into(), name: "Mix".into(), kind: ServerKind::Group, members: vec![files.id.clone(), home.id.clone()], ..Default::default() };
    let mut a = Device::new("a", vec![mix, files, home]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);

    let removed = a.book.sync_off("files", true, "a", 2_000);
    a.edit("Files", |s| s.sync_off = true);
    b.hear(removed);
    assert_eq!(b.names(), ["Home", "Mix"]);
    assert!(b.say().is_empty(), "the group should stay unchanged while Files is away");
    b.edit("Mix", |s| s.name = "Both".into());
    a.hear(b.say());
    a.edit("Files", |s| s.sync_off = false);
    b.hear(a.say());

    for d in [&mut a, &mut b] {
        assert_eq!(d.get("Both").members, [d.get("Files").id.clone(), d.get("Home").id.clone()]);
        assert!(d.say().is_empty());
    }
}

#[test]
fn signed_out_profile_does_not_win_with_a_past_verification() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("own")]), Device::new("b", vec![youtube("other")]));
    a.meet(&mut b);
    let imported = a.servers[1].id.clone();
    a.book.signed_in("own", Some("UC1".into()), None, "a");
    a.servers[0].user.clear();
    a.servers[0].api_key.clear();
    a.book.signed_in(&imported, Some("UC1".into()), None, "a");
    a.servers[1].user = "Ann".into();
    a.book.merge_accounts(&mut a.servers, "a", 1000);
    assert_eq!(a.ids(), [imported.as_str()]);
}

#[test]
fn channels_in_an_old_book_survive_upgrading_and_meeting_a_new_device() {
    let mut a = Device::new("a", vec![youtube("one"), youtube("two")]);
    a.say();
    for id in ["one", "two"] {
        a.book.signed_in(id, Some("UC1".into()), None, "a");
    }
    let mut old = serde_json::to_value(&a.book).unwrap();
    for record in old["records"].as_array_mut().unwrap() {
        let shared = record["shared"].as_object_mut().unwrap();
        shared.remove("beside");
        shared.remove("origin");
    }
    a.book = serde_json::from_value(old).unwrap();
    let mut b = Device::new("b", vec![]);
    b.hears(a.book.state());
    assert_eq!(b.servers.len(), 2, "a peer still on the old version sends no origin");
    a.book.resume(&mut a.servers, &a.here, "a", 1000);
    for id in ["one", "two"] {
        a.names_account(id, "UC1");
    }
    let mut c = Device::new("c", vec![]);
    c.hears(a.book.state());
    assert_eq!(c.servers.len(), 2, "after upgrade");
}

/// The duplicates there before profiles said where they are from.
#[test]
fn one_account_added_on_two_devices_merges_after_both_upgrade() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("one")]), Device::new("b", vec![youtube("two")]));
    a.meet(&mut b);
    for d in [&mut a, &mut b] {
        let mut old = serde_json::to_value(&d.book).unwrap();
        for record in old["records"].as_array_mut().unwrap() {
            record["shared"].as_object_mut().unwrap().remove("origin");
        }
        d.book = serde_json::from_value(old).unwrap();
        d.book.resume(&mut d.servers, &d.here, d.by, 1000);
    }
    a.meet(&mut b);
    let said = a.names_account("one", "UC1");
    b.hears(said);
    assert_eq!(b.servers.len(), 2, "its own is not known to be that account yet");
    let said = b.names_account("two", "UC1");
    a.hears(said);
    a.meet(&mut b);
    assert_eq!((a.ids(), b.ids()), (vec!["one"], vec!["two"]), "each keeps its own");
    a.meet(&mut b);
    assert_eq!((a.servers.len(), b.servers.len()), (1, 1));
}

#[test]
fn an_unnamed_session_rejoins_only_after_confirmation_even_after_restart() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("own")]), Device::new("b", vec![]));
    a.servers.push(SavedServer { id: "group".into(), kind: ServerKind::Group, members: vec!["own".into()], ..Default::default() });
    a.meet(&mut b);
    let id = b.get("YT").id.clone();
    a.hears(b.names_account(&id, "UC1"));
    let temporary = a.book.local_of(b.book.sync_id(&id).unwrap()).unwrap().to_string();
    assert_ne!(temporary, "own");
    assert_eq!(a.servers.iter().find(|s| s.is_group()).unwrap().members, [temporary.as_str()]);
    assert!(a.servers[0].sync_off);
    a.book = serde_json::from_slice(&serde_json::to_vec(&a.book).unwrap()).unwrap();
    a.book.resume(&mut a.servers, &a.here, "a", 1000);
    assert!(a.book.unnamed().contains(&"own"));
    a.names_account("own", "UC1");
    assert_eq!(a.ids(), ["own", "group"]);
    assert_eq!(a.servers[1].members, ["own"]);
    assert!(a.book.synced("own") && !a.servers[0].sync_off);
    assert_eq!(a.servers[0].api_key, "cookie");
    assert_eq!(a.book.took_place(), [(temporary, "own".into())]);
    assert!(a.say().is_empty());
}

#[test]
fn an_imported_profile_can_hold_an_unchecked_plugin_session_without_a_password() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("own")]), Device::new("b", vec![]));
    a.meet(&mut b);
    let id = b.get("YT").id.clone();
    assert_eq!(b.book.signed_in(&id, None, None, "b").0, SignInCheck::Unchecked);
    b.hears(a.names_account("own", "UC2"));
    assert!(b.servers.iter().any(|s| s.id == id && s.sync_off));
    assert_ne!(b.book.local_of(a.book.sync_id("own").unwrap()), Some(id.as_str()));
}

#[test]
fn a_merge_marker_cannot_attach_an_unknown_session_to_another_account() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("own")]), Device::new("b", vec![youtube("other")]));
    a.meet(&mut b);
    a.hear(b.names_account("other", "UC2"));
    let other = a.servers[1].id.clone();
    let marker = b.book.merge("other", &b.servers[1].id.clone(), &mut b.servers, "b", 1000);
    a.hear(marker);
    assert!(a.servers.iter().any(|s| s.id == "own" && s.sync_off));
    assert_eq!(a.book.local_of(b.book.sync_id("other").unwrap()), Some(other.as_str()));
    a.names_account("own", "UC1");
    assert!(!a.book.synced("own"));
}

#[test]
fn an_older_identity_and_a_newer_login_stay_one_on_replay_and_upgrade() {
    let (mut a, mut b) = (Device::new("a", vec![youtube("a")]), Device::new("b", vec![youtube("b")]));
    for d in [&mut a, &mut b] {
        d.say();
        d.names_account(d.by, "UC1");
        d.book.records[0].shared.id = d.by.into();
    }
    let newer = b.book.state();
    a.hears(newer.clone());
    a.hears(newer.clone());
    assert_eq!(a.ids(), ["a"]);
    assert_eq!(a.book.records[0].shared.origin.as_deref(), Some("a"));
    // Simulate a book saved before the fix, where the winner's origin was overwritten
    // and the exact same edit was inserted again under the losing sync ID.
    a.book.records[0].shared.origin = Some("b".into());
    a.book.add(newer.profiles[0].clone(), newer.profiles[0].server(None, ""), &mut a.servers, &a.here);
    assert_eq!(a.servers.len(), 2);
    a.book.resume(&mut a.servers, &a.here, a.by, a.now_ms);
    assert_eq!(a.ids(), ["a"]);
}

#[test]
fn channels_keep_their_origin_across_an_edit_by_another_device() {
    let mut a = Device::new("a", vec![youtube("one"), youtube("two")]);
    a.say();
    for id in ["one", "two"] {
        a.book.signed_in(id, Some("UC1".into()), None, "a");
    }
    let mut state = a.book.state();
    for profile in &mut state.profiles {
        profile.beside = false;
    }
    state.profiles[1].stamp.by = "another editor".into();
    let mut b = Device::new("b", vec![]);
    b.hears(state);
    assert_eq!(b.servers.len(), 2);
}

#[test]
fn an_old_peers_account_only_merge_cannot_remove_a_channel() {
    let mut a = Device::new("a", vec![youtube("one"), youtube("two")]);
    a.say();
    for id in ["one", "two"] {
        a.book.signed_in(id, Some("UC1".into()), None, "a");
    }
    let profiles = a.book.state().profiles;
    let marker = Marker { id: profiles[1].id.clone(), stamp: a.book.next("old"), base: profiles[1].as_base(), at_ms: 1000, into: Some(profiles[0].id.clone()) };
    a.hears(Changes { removed: vec![marker], ..Default::default() });
    assert_eq!(a.ids(), ["one", "two"]);
    assert!(a.servers[1].sync_off);
    assert!(a.book.took_place().is_empty());
}

#[test]
fn resuming_an_old_book_isolates_a_session_that_was_never_checked() {
    let mut a = Device::new("a", vec![youtube("own")]);
    a.say();
    a.book.records[0].shared.account = Some("UC2".into());
    a.book.resume(&mut a.servers, &a.here, "a", 1000);
    assert!(a.servers[0].sync_off);
    assert_eq!(a.servers[0].api_key, "cookie");
    assert!(a.servers[1].api_key.is_empty());
    assert!(a.book.unnamed().contains(&"own"));
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\none";
const OTHER_PNG: &[u8] = b"\x89PNG\r\n\x1a\nother";

#[test]
fn a_picked_picture_travels_with_its_profile() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.edit("Home", |p| (p.icon, p.own_picture) = (ProfileIcon::Picture, Some("p.png".into())));
    a.book.pictures.hand("p.png".into(), PNG.to_vec());
    a.meet(&mut b);
    assert_eq!(b.get("Home").own_picture.as_deref(), Some("p.png"));
    assert_eq!(b.book.picture("p.png").as_deref(), Some(PNG));
    // Another one replaces it, and an edit to anything else leaves it.
    b.edit("Home", |p| p.own_picture = Some("q.png".into()));
    b.book.pictures.hand("q.png".into(), OTHER_PNG.to_vec());
    b.meet(&mut a);
    a.edit("Home", |p| p.user = "Ann".into());
    a.meet(&mut b);
    assert_eq!(b.book.picture("q.png").as_deref(), Some(OTHER_PNG));
    assert_eq!(b.book.picture("p.png"), None);
    assert!(b.notices.is_empty());
}

#[test]
fn a_picture_synced_by_its_name_alone_follows_later() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.edit("Home", |p| (p.icon, p.own_picture) = (ProfileIcon::Picture, Some("p.png".into())));
    a.meet(&mut b);
    assert_eq!(a.book.pictures_unsent(), ["p.png"]);
    a.book.pictures.hand("p.png".into(), PNG.to_vec());
    assert!(a.say().is_empty(), "no edit, so no new version");
    a.meet(&mut b);
    assert_eq!(b.book.picture("p.png").as_deref(), Some(PNG));
    assert_eq!(a.book.state(), b.book.state());
    assert!(a.book.pictures_unsent().is_empty());
}

#[test]
fn a_browser_calls_a_plugin_profile_as_the_phone_does() {
    let mut native = Device::new("phone", vec![SavedServer { name: String::new(), ..youtube("yt") }]);
    let mut web = Device { here: browser(), ..Device::new("web", vec![]) };
    native.meet(&mut web);
    assert_eq!(nori_settings::settings::plugin_called(web.servers[0].clone()).as_deref(), Some("YouTube Music"));
    // Synced before names traveled, by both.
    for d in [&mut native, &mut web] {
        d.book.records[0].shared.profile.provider_name = None;
        d.servers[0].provider_name = None;
    }
    web.meet(&mut native);
    assert_eq!(web.servers[0].provider_name.as_deref(), Some("YouTube Music"));
    assert_eq!(native.book.state(), web.book.state());
    assert!(native.say().is_empty() && web.say().is_empty(), "a name is no edit");
}

#[test]
fn a_device_signed_out_leaves_the_account_s_picture() {
    let picture = Some("https://yt.example/a=s{size}".to_string());
    let mut signed_in = Device::new("a", vec![SavedServer { user: "Ann".into(), picture: picture.clone(), ..youtube("yt") }]);
    let mut out = Device::new("b", vec![]);
    signed_in.meet(&mut out);
    assert_eq!(out.get("YT").picture, picture);
    // Signing in, it knows the account's name before its picture.
    out.edit("YT", |p| (p.user, p.picture) = ("Ann".into(), None));
    out.meet(&mut signed_in);
    assert_eq!(signed_in.get("YT").picture, picture);
    out.edit("YT", |p| p.user = String::new());
    // It opened the profile, and an earlier nori found no picture to show for it.
    out.edit("YT", |p| (p.picture, p.icon) = (None, ProfileIcon::Sing));
    out.meet(&mut signed_in);
    assert_eq!((signed_in.get("YT").icon, &signed_in.get("YT").picture), (ProfileIcon::Sing, &picture));
}

#[test]
fn an_edit_leaves_out_the_picture_the_others_have_and_one_without_it_asks() {
    let (mut a, mut b, mut c) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]), Device::new("c", vec![]));
    a.edit("Home", |p| (p.icon, p.own_picture) = (ProfileIcon::Picture, Some("p.png".into())));
    a.book.pictures.hand("p.png".into(), PNG.to_vec());
    a.meet(&mut b);
    a.edit("Home", |p| p.user = "Ann".into());
    let edit = a.say();
    assert_eq!(edit.profiles[0].picture(), None, "only named");
    b.hear(edit.clone());
    assert_eq!((b.get("Home").user.as_str(), b.book.picture("p.png").as_deref()), ("Ann", Some(PNG)));
    assert!(b.book.answer(&edit, false).is_empty(), "it has the picture");
    c.hear(edit.clone());
    let asks = c.book.answer(&edit, false);
    c.hear(a.book.answer(&asks, false));
    assert_eq!(c.book.picture("p.png").as_deref(), Some(PNG));
    assert!(c.book.answer(&edit, false).is_empty() && a.book.state() == c.book.state());
}

#[test]
fn two_names_for_one_plugin_settle_on_one() {
    let mut a = Device::new("a", vec![youtube("yt")]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);
    for (d, name) in [(&mut a, "YouTube"), (&mut b, "YouTube Music")] {
        d.book.records[0].shared.profile.provider_name = Some(name.into());
    }
    a.meet(&mut b);
    assert_eq!(a.servers[0].provider_name.as_deref(), Some("YouTube Music"));
    assert_eq!(a.book.state(), b.book.state());
    assert!(a.say().is_empty() && b.say().is_empty());
}

#[test]
fn the_same_edit_under_two_accounts_is_a_conflict() {
    let mut a = Device::new("a", vec![youtube("yt")]);
    let mut b = Device::new("b", vec![]);
    a.meet(&mut b);
    for (d, account) in [(&mut a, "UC1"), (&mut b, "UC2")] {
        d.edit("YT", |p| p.icon = ProfileIcon::Think);
        d.say();
        d.book.records[0].shared.account = Some(account.into());
    }
    a.meet(&mut b);
    assert!(!a.notices.is_empty() && !b.notices.is_empty(), "neither account is dropped unsaid");
}

#[test]
fn the_same_change_on_two_devices_is_no_conflict() {
    let (mut a, mut b) = (Device::new("a", vec![named("Home", "https://home.example")]), Device::new("b", vec![]));
    a.meet(&mut b);
    for d in [&mut a, &mut b] {
        d.edit("Home", |p| p.icon = ProfileIcon::Think);
    }
    a.meet(&mut b);
    assert!(a.notices.is_empty() && b.notices.is_empty());
    assert_eq!(a.book.state(), b.book.state());
}
