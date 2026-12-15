//! A native LAN jam uses the same room rules and temporary profiles as a relayed jam.

#[path = "common/patient.rs"]
mod patient;

use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;
use patient::{nowhere, Patient, Standing};
use nori_core::cache_policy::{Page, Read};
use nori_core::client::Client;
use nori_core::providers::StreamParts;
use nori_core::remote::{self, JamJoin, Remote, RemoteMe, RemotePlayer, RemoteShown};
use nori_core::settings::{SavedServer, ServerKind};
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, Exchange, NetError, Network, Transport, TransportError, TransportResponse};
use nori_core::{Core, Song};
use nori_remote::wire::{DeviceKind, Op};

struct Player(mpsc::Sender<Op>);
impl RemotePlayer for Player {
    fn apply(&self, op: Op) { let _ = self.0.send(op); }
}
struct Shown(mpsc::Sender<()>, Mutex<bool>);
impl RemoteShown for Shown {
    fn changed(&self) { let _ = self.0.send(()); }
    fn marks_changed(&self) {}
    fn jam_ended(&self, _: Option<String>) { *self.1.lock().unwrap() = true; let _ = self.0.send(()); }
}
fn wait(changed: &mpsc::Receiver<()>, ready: impl Fn() -> bool) {
    let until = Instant::now() + nori_testdir::STUCK;
    while !ready() { changed.recv_timeout(until.saturating_duration_since(Instant::now())).expect("LAN state changed before deadline"); }
}
/// A device's remote, signing its LAN requests by the wall clock every test device keeps.
fn device(client: Arc<Client>, me: RemoteMe, player: Arc<dyn RemotePlayer>, shown: Arc<dyn RemoteShown>, discovery: Option<Arc<dyn remote::Discovery>>) -> Arc<Remote> {
    Remote::with_tasks(client, me, player, shown, discovery, Standing::new())
}
/// A provider without a Subsonic server, whose jams are hosted on the LAN: the test plugin's.
fn music_plugin() -> ServerKind {
    ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }
}
/// The kinds a device opens: nori's own and the test plugin's, installed under `dir`.
fn kinds(dir: &std::path::Path, settings: Arc<Settings>) -> Arc<nori_core::providers::Kinds> {
    let plugins = nori_plugins::open(dir.join("plugins"), settings, Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    nori_core::providers::Kinds::with_plugins(plugins)
}
/// A device's client of `profile`, with the test plugin.
fn client(path: String, profile: SavedServer, settings: Arc<Settings>) -> Arc<Client> {
    let dir = std::path::Path::new(&path).parent().unwrap().join(format!("device-{}", profile.id));
    client_with(kinds(&dir, settings.clone()), path, profile, settings, Patient::new())
}
fn client_with(kinds: Arc<nori_core::providers::Kinds>, path: String, profile: SavedServer, settings: Arc<Settings>, net: Arc<dyn Transport>) -> Arc<Client> {
    let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings.clone()))).unwrap();
    core.use_kinds(kinds);
    core.configure_profile(profile.clone()).unwrap();
    let client = Client::new(core, net, Default::default());
    client.set_profile(nori_core::net_profile(&profile));
    client
}

/// A guest without the host's plugin plays the host's provider through the host: it searches there,
/// asks for a song, and streams the songs the jam plays from the URLs the host's plugin gives.
#[test]
fn guests_request_over_lan_and_leave_without_an_account() {
    let host_dir = nori_testdir::TempDir::new("lan-jam-host");
    let guest_dir = nori_testdir::TempDir::new("lan-jam-guest");
    let host_settings = Settings::new();
    let host_path = nori_host::db_path(host_dir.path());
    host_settings.open(&host_path).unwrap();
    let profile = SavedServer { id: "host".into(), kind: music_plugin(), user: "private-account".into(), password: "private-cookie".into(), ..Default::default() };
    let host_client = client(host_path, profile, host_settings.clone());
    let host_session = host_client.session().clone();
    let (ops, received) = mpsc::channel();
    let (changes, host_changed) = mpsc::channel();
    let host = device(host_client.clone(), RemoteMe { name: "Host".into(), kind: DeviceKind::Desktop }, Arc::new(Player(ops)), Arc::new(Shown(changes, Mutex::new(false))), None);
    let link = block_on(host.clone().jam_open()).unwrap().unwrap();
    assert!(!host.jam_view().unwrap().remote_songs_offered);
    host.clone().jam_remote_songs(true);
    assert!(!host.jam_view().unwrap().remote_songs);
    let pairing = host.pairing_link().unwrap();
    assert!(!link.contains("private-account") && !link.contains("private-cookie"));
    assert!(!pairing.contains("private-account") && !pairing.contains("private-cookie"));
    host.clone().serve(true);
    host.clone().serve(false);
    host.clone().serve(true);
    let (servers, invite) = nori_remote::parse_invite(&link).unwrap();
    let port = servers[0].rsplit(':').next().unwrap();
    // The host on two networks: the guest joins at the address that answers, and keeps it.
    let here = format!("http://127.0.0.1:{port}");
    let link = nori_remote::app_invite_link(&[format!("http://{}", nowhere()), here.clone()], &invite);
    let guest_settings = Settings::new();
    let guest_path = nori_host::db_path(guest_dir.path());
    guest_settings.open(&guest_path).unwrap();
    // The guest's own profile's remote, whose clock signs the join.
    let home_profile = SavedServer { id: "home".into(), kind: music_plugin(), ..Default::default() };
    let (home_ops, _) = mpsc::channel();
    let (home_changes, _) = mpsc::channel();
    let home = device(client(guest_path.clone(), home_profile, guest_settings.clone()), RemoteMe { name: "Guest".into(), kind: DeviceKind::Desktop }, Arc::new(Player(home_ops)), Arc::new(Shown(home_changes, Mutex::new(false))), None);
    let joined = block_on(remote::jam_join(Patient::new(), guest_settings.clone(), Some(home.clone()), link.clone(), "Guest".into())).unwrap();
    home.stop();
    let JamJoin::Joined { pass } = joined else { panic!("guest joined: {joined:?}") };
    assert_eq!(pass.url, here);
    let guest_profile = remote::jam_profile(pass, None, "guest".into(), "Jam".into());
    assert_eq!(guest_profile.kind, music_plugin(), "the songs are the host's provider's");
    assert!(guest_profile.user.is_empty() && guest_profile.password.is_empty());
    let guest_client = client_with(nori_core::providers::Kinds::builtin(), guest_path, guest_profile, guest_settings.clone(), Patient::new());
    assert_eq!(guest_client.core().kind(), music_plugin());
    let (ops, _) = mpsc::channel();
    let (changes, guest_changed) = mpsc::channel();
    let guest_shown = Arc::new(Shown(changes, Mutex::new(false)));
    let guest = device(guest_client.clone(), RemoteMe { name: "Guest".into(), kind: DeviceKind::Guest }, Arc::new(Player(ops)), guest_shown.clone(), None);
    guest.clone().watch(true);
    wait(&guest_changed, || guest.jam_view().is_some_and(|v| v.members.len() == 2));
    guest.clone().jam_act(Op::Pause);
    wait(&guest_changed, || guest.jam_view().is_some_and(|v| v.refused.is_some()));
    assert!(received.try_recv().is_err(), "guest cannot pause the host");
    let found = block_on(guest_client.read_now(Read::Search { query: "blue".into(), songs: 10, albums: 0, artists: 0 })).unwrap();
    let Page::Found { v } = found else { panic!("a search page: {found:?}") };
    let song: Song = v.songs.into_iter().next().expect("the host's plugin found it");
    assert_eq!((song.id.as_str(), song.title.as_str()), ("test-blue", "blue"));
    assert!(!song.starred, "the host's favorites are its own");
    let target = guest_client.resolve_now(&nori_core::Keyed::key(&song)).unwrap();
    assert_eq!(target.key, host_client.resolve_now(&nori_core::Keyed::key(&song)).unwrap().key, "its bytes are kept as the host's source keeps them");
    let resolver = guest_client.stream_resolver().expect("the guest resolves through the host");
    assert!(matches!(resolver.resolve(&target.url), Some(Err(NetError::Http { status: 403 }))), "a song the jam does not play has no source for guests");
    guest.clone().jam_act(Op::Request { song: song.clone() });
    wait(&host_changed, || host.jam_view().is_some_and(|v| v.pending.len() == 1));
    let request = host.jam_view().unwrap().pending[0].request;
    host.clone().jam_act(Op::Decide { request, accept: true });
    let Op::Add { songs, .. } = received.recv_timeout(nori_testdir::STUCK).unwrap() else { panic!("the host adds the song") };
    assert_eq!(songs, std::slice::from_ref(&song));
    host_session.register(songs);
    host_session.set(vec![nori_core::Keyed::key(&song)], Some(0), false, None);
    let url = resolver.resolve(&target.url).expect("a song of the host's").unwrap();
    assert_eq!(url, "https://allowed.example/song/test-blue", "the URL the host's plugin gives");
    assert_eq!(resolver.parts(&target.url), Some(StreamParts { len: 1000, most: 100 }));
    host.clone().jam_close();
    wait(&guest_changed, || *guest_shown.1.lock().unwrap());
    assert!(matches!(block_on(remote::jam_join(Patient::new(), guest_settings, Some(guest.clone()), link, "Later".into())).unwrap(), JamJoin::Ended));
    guest.stop();
    host.stop();
}

/// `link` with its door on this machine's loopback, where a test's doors listen too.
fn here(link: String) -> String {
    let mut code = nori_remote::lan::parse_pairing(&link).unwrap();
    code.doors = vec![std::net::SocketAddr::from(([127, 0, 0, 1], code.doors[0].port()))];
    nori_remote::lan::pairing_link(&code)
}

/// `remote` pairs with the device whose code `link` is.
fn pair(remote: &Arc<Remote>, link: String) -> Result<remote::PairedDevice, remote::PairError> {
    block_on(remote.clone().pair(link))
}

#[derive(Default)]
struct Discovery(Mutex<Option<remote::Announcement>>);
impl remote::Discovery for Discovery {
    fn announce(&self, door: Option<remote::Announcement>) { *self.0.lock().unwrap() = door; }
    fn browse(&self, _: bool) {}
}

#[test]
fn paired_devices_control_each_other_and_can_be_forgotten() {
    let a_dir = nori_testdir::TempDir::new("lan-pair-a");
    let b_dir = nori_testdir::TempDir::new("lan-pair-b");
    let make = |dir: &nori_testdir::TempDir, id: &str| {
        let settings = Settings::new();
        let path = nori_host::db_path(dir.path());
        settings.open(&path).unwrap();
        client(path, SavedServer { id: id.into(), kind: music_plugin(), ..Default::default() }, settings)
    };
    let (a_ops, a_commands) = mpsc::channel();
    let (a_changes, a_changed) = mpsc::channel();
    let discovery = Arc::new(Discovery::default());
    let a = device(make(&a_dir, "a"), RemoteMe { name: "A".into(), kind: DeviceKind::Desktop }, Arc::new(Player(a_ops)), Arc::new(Shown(a_changes, Mutex::new(false))), Some(discovery.clone()));
    let (b_ops, _) = mpsc::channel();
    let (b_changes, b_changed) = mpsc::channel();
    let b = device(make(&b_dir, "b"), RemoteMe { name: "B".into(), kind: DeviceKind::Terminal }, Arc::new(Player(b_ops)), Arc::new(Shown(b_changes, Mutex::new(false))), None);
    assert_eq!(a.pairing_link(), None, "no code while the door is closed");
    a.clone().serve(true);
    let mut code = nori_remote::lan::parse_pairing(&here(a.pairing_link().unwrap())).unwrap();
    // A on two networks, the first of its addresses not reached from B's.
    code.doors.insert(0, nowhere());
    let pairing = nori_remote::lan::pairing_link(&code);
    let invite = code.invite;
    assert_eq!(remote::pairing_name(pairing.clone()).as_deref(), Some("A"));
    let paired = pair(&b, pairing.clone()).unwrap();
    assert_eq!((paired.id, paired.name.as_str(), paired.kind), (a.id(), "A", DeviceKind::Desktop));
    assert_eq!(a.paired().iter().map(|d| (d.name.as_str(), d.kind)).collect::<Vec<_>>(), [("B", DeviceKind::Terminal)], "the device showing the code lists the other too");
    assert_eq!(pair(&b, pairing.clone()), Err(remote::PairError::Refused), "a code pairs one device");
    assert_ne!(nori_remote::lan::parse_pairing(&a.pairing_link().unwrap()).unwrap().invite, invite, "a new code shows in its place");
    let announced = discovery.0.lock().unwrap().clone().unwrap();
    assert!(announced.txt.iter().all(|param| !param.value.contains(&invite)), "discovery does not contain the pairing credential");
    b.clone().watch(true);
    assert_eq!(b.paired()[0].reach, remote::PairedReach::Away);
    // Found where its door does not answer: it is not offered to pick.
    b.clone().lan_found("shut".into(), vec!["127.0.0.1".into()], nowhere().port(), announced.txt.clone());
    assert_ne!(b.paired()[0].reach, remote::PairedReach::Answers, "found, not answering");
    wait(&b_changed, || b.paired()[0].reach == remote::PairedReach::Away);
    // Found at each of its addresses: its link-local IPv6 one, where its door does not listen, is passed over.
    b.clone().lan_found("host".into(), vec!["fe80::1".into(), "fe80::1%en0".into(), "127.0.0.1".into()], announced.port, announced.txt);
    wait(&b_changed, || b.devices().len() == 1);
    assert_eq!(b.paired()[0].reach, remote::PairedReach::Answers, "its door answers");
    assert!(!b.paired()[0].active);
    // Picked in the paired list, as in the devices list: nothing plays here, so it is followed.
    b.clone().pick(Some(b.paired()[0].id.clone()));
    assert!(b.paired()[0].active, "the device this one follows");
    b.clone().send(a.id(), Op::Pause);
    assert!(matches!(a_commands.recv_timeout(nori_testdir::STUCK).unwrap(), Op::Pause));
    b.clone().forget(a.id());
    assert!(b.paired().is_empty() && b.devices().is_empty());
    wait(&a_changed, || a.paired().is_empty());
    b.stop();
    a.stop();
}

/// Why pairing failed, as each client says it: the code, this profile, or the other device's door.
#[test]
fn pairing_says_why_it_failed() {
    let dirs = [nori_testdir::TempDir::new("lan-pair-fail-a"), nori_testdir::TempDir::new("lan-pair-fail-b")];
    let devices: Vec<_> = [("A", DeviceKind::Desktop), ("Guest", DeviceKind::Guest)]
        .into_iter()
        .zip(&dirs)
        .map(|((name, kind), dir)| {
            let settings = Settings::new();
            let path = nori_host::db_path(dir.path());
            settings.open(&path).unwrap();
            let client = client(path, SavedServer { id: name.into(), kind: music_plugin(), ..Default::default() }, settings);
            let (ops, _) = mpsc::channel();
            let (changes, _) = mpsc::channel();
            device(client, RemoteMe { name: name.into(), kind }, Arc::new(Player(ops)), Arc::new(Shown(changes, Mutex::new(false))), None)
        })
        .collect();
    let (a, guest) = (&devices[0], &devices[1]);
    a.clone().serve(true);
    let own = here(a.pairing_link().unwrap());
    let mut gone = nori_remote::lan::parse_pairing(&own).unwrap();
    gone.doors = vec![nowhere()];
    assert_eq!(pair(a, "hello".into()), Err(remote::PairError::NotACode));
    assert_eq!(pair(a, own.clone()), Err(remote::PairError::Own));
    gone.id = "elsewhere".into();
    assert_eq!(pair(guest, own), Err(remote::PairError::Unavailable), "a jam guest pairs with nothing");
    let other_dir = nori_testdir::TempDir::new("lan-pair-fail-c");
    let settings = Settings::new();
    let path = nori_host::db_path(other_dir.path());
    settings.open(&path).unwrap();
    let (ops, _) = mpsc::channel();
    let (changes, _) = mpsc::channel();
    let c = device(client(path, SavedServer { id: "c".into(), kind: music_plugin(), ..Default::default() }, settings), RemoteMe { name: "C".into(), kind: DeviceKind::Phone }, Arc::new(Player(ops)), Arc::new(Shown(changes, Mutex::new(false))), None);
    assert_eq!(pair(&c, nori_remote::lan::pairing_link(&gone)), Err(remote::PairError::Unreachable), "nothing listens where the code says");
    assert!(c.paired().is_empty() && a.paired().is_empty());
    c.stop();
    for d in devices {
        d.stop();
    }
}

#[test]
fn a_speaker_reached_through_a_device_is_cast_to_there() {
    let (a_dir, b_dir) = (nori_testdir::TempDir::new("nori-lan-outputs-a"), nori_testdir::TempDir::new("nori-lan-outputs-b"));
    let make = |dir: &nori_testdir::TempDir, id: &str| {
        let settings = Settings::new();
        let path = nori_host::db_path(dir.path());
        settings.open(&path).unwrap();
        client(path, SavedServer { id: id.into(), kind: music_plugin(), ..Default::default() }, settings)
    };
    let (a_ops, a_commands) = mpsc::channel();
    let (a_changed, _) = mpsc::channel();
    let discovery = Arc::new(Discovery::default());
    let a = device(make(&a_dir, "a"), RemoteMe { name: "A".into(), kind: DeviceKind::Desktop }, Arc::new(Player(a_ops)), Arc::new(Shown(a_changed, Mutex::new(false))), Some(discovery.clone()));
    let (b_ops, _) = mpsc::channel();
    let (b_changes, b_changed) = mpsc::channel();
    let b = device(make(&b_dir, "b"), RemoteMe { name: "B".into(), kind: DeviceKind::Terminal }, Arc::new(Player(b_ops)), Arc::new(Shown(b_changes, Mutex::new(false))), None);
    a.clone().serve(true);
    pair(&b, here(a.pairing_link().unwrap())).unwrap();
    let announced = discovery.0.lock().unwrap().clone().unwrap();
    b.clone().watch(true);
    b.clone().lan_found("host".into(), vec!["127.0.0.1".into()], announced.port, announced.txt);
    wait(&b_changed, || b.devices().len() == 1);
    assert!(b.outputs().is_empty());
    let speaker = nori_remote::wire::CastOutput { plugin: "p".into(), id: "kitchen".into(), name: "Kitchen".into(), look: Default::default() };
    a.clone().outputs_changed(vec![speaker.clone()]);
    wait(&b_changed, || !b.outputs().is_empty());
    let reached = b.outputs().remove(0);
    assert_eq!((reached.via.as_str(), &reached.output), ("A", &speaker));
    b.clone().cast_on(reached);
    let until = Instant::now() + nori_testdir::STUCK;
    loop {
        match a_commands.recv_timeout(until.saturating_duration_since(Instant::now())).expect("the cast asked for") {
            Op::CastTo { output } => break assert_eq!(output, speaker),
            _ => continue,
        }
    }
    b.stop();
    a.stop();
}

/// One device's place on a [`Lan`].
#[derive(Default)]
struct Seat {
    remote: std::sync::Weak<Remote>,
    door: Option<remote::Announcement>,
    browsing: bool,
}

/// A network as mDNS makes it: a door announced reaches every device browsing, and a device that starts
/// browsing finds every door already there.
#[derive(Default)]
struct Lan(Mutex<Vec<Seat>>);

/// Device `1`'s discovery on the network `0`.
struct Port(Arc<Lan>, usize);

impl remote::Discovery for Port {
    fn announce(&self, door: Option<remote::Announcement>) {
        let browsing: Vec<_> = {
            let mut seats = self.0 .0.lock().unwrap();
            seats[self.1].door = door.clone();
            seats.iter().enumerate().filter(|(i, s)| *i != self.1 && s.browsing).filter_map(|(_, s)| s.remote.upgrade()).collect()
        };
        if let Some(door) = door {
            for remote in browsing {
                remote.lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
            }
        }
    }

    fn browse(&self, on: bool) {
        let (me, doors): (_, Vec<_>) = {
            let mut seats = self.0 .0.lock().unwrap();
            seats[self.1].browsing = on;
            let doors = seats.iter().enumerate().filter(|(i, _)| *i != self.1).filter_map(|(_, s)| s.door.clone()).collect();
            (seats[self.1].remote.upgrade(), doors)
        };
        if let (Some(me), true) = (me, on) {
            for door in doors {
                me.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
            }
        }
    }
}

/// Runs a check before the scanner sees its pairing response.
struct PairReply {
    http: Arc<Patient>,
    before: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl Transport for PairReply {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.http.get(url, timeout_ms).await
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        let pairing = e.url.contains("/rest/noriRemote.pair?");
        let response = self.http.send(e).await;
        if pairing && response.as_ref().is_ok_and(|r| r.status == 200) {
            let before = self.before.lock().unwrap().take();
            if let Some(before) = before {
                before();
            }
        }
        response
    }

    fn address_changed(&self) { self.http.address_changed(); }
    fn network(&self) -> Network { self.http.network() }
}

#[test]
fn scanning_a_code_pairs_both_devices() {
    // Either device may show its code to the other.
    for scanner in [1, 0] {
        let dirs = [nori_testdir::TempDir::new("lan-scan-a"), nori_testdir::TempDir::new("lan-scan-b")];
        let lan = Arc::new(Lan::default());
        let reply = Arc::new(PairReply { http: Patient::new(), before: Mutex::default() });
        let mut devices: Vec<_> = [("Desk", DeviceKind::Desktop), ("Phone", DeviceKind::Phone)]
            .into_iter()
            .enumerate()
            .map(|(i, (name, kind))| {
                let settings = Settings::new();
                let path = nori_host::db_path(dirs[i].path());
                settings.open(&path).unwrap();
                let net: Arc<dyn Transport> = if i == scanner { reply.clone() } else { Patient::new() };
                let profile = SavedServer { id: name.into(), kind: music_plugin(), ..Default::default() };
                let client = client_with(kinds(&dirs[i], settings.clone()), path, profile, settings, net);
                lan.0.lock().unwrap().push(Seat::default());
                let (ops, _) = mpsc::channel();
                let (changes, changed) = mpsc::channel();
                let remote = device(client, RemoteMe { name: name.into(), kind }, Arc::new(Player(ops)), Arc::new(Shown(changes, Mutex::new(false))), Some(Arc::new(Port(lan.clone(), i))));
                lan.0.lock().unwrap()[i].remote = Arc::downgrade(&remote);
                (remote, changed)
            })
            .collect();
        for (device, _) in &devices {
            device.clone().serve(true);
            device.clone().watch(true);
        }
        assert!(devices.iter().all(|(d, _)| d.devices().is_empty()), "not paired: neither lists the other");
        let ((shower, shower_changed), (scanning, scanning_changed)) = (devices.remove(1 - scanner), devices.remove(0));
        let (showing, scanning_id) = (shower.clone(), scanning.id());
        *reply.before.lock().unwrap() = Some(Box::new(move || {
            wait(&shower_changed, || showing.devices().iter().any(|d| d.id == scanning_id));
        }));
        pair(&scanning, here(shower.pairing_link().unwrap())).unwrap();
        wait(&scanning_changed, || scanning.devices().iter().any(|d| d.id == shower.id()));
        scanning.stop();
        shower.stop();
    }
}
