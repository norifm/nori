//! Plugins' requests go through the open profile's transport (its proxy): checking another profile over
//! that profile's own, or an account opened apart from it, borrows them only while it lasts.

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use nori_core::cache_policy::{Page, Read};
use nori_core::client::Client;
use nori_core::providers::Kinds;
use nori_core::settings::{SavedServer, ServerKind, StoredPrefs};
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, Exchange, Network, Transport, TransportError, TransportResponse};
use nori_core::{Core, Keyed, OriginKind, PageOrigin};
use nori_plugins::testing::{fixture, FIXTURE};

/// A profile's connections: each URL asked through them, answered empty; given `hold`, the long
/// playlist's second request waits until the test lets it go (or it is stuck).
#[derive(Default)]
struct Connections {
    urls: Mutex<Vec<String>>,
    hold: Option<Mutex<Receiver<()>>>,
}

impl Connections {
    /// The test plugin's puts asked through them. Its other requests are left out: each of its instances
    /// fetches as it starts, and the preparation's starts on a thread of its own whenever plugins change.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.urls.lock().unwrap()).into_iter().filter(|url| url == PUT).collect()
    }

    /// Whether `url` was asked through them.
    fn heard(&self, url: &str) -> bool {
        self.urls.lock().unwrap().iter().any(|u| u == url)
    }
}

#[async_trait::async_trait]
impl Transport for Connections {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        if let (true, Some(go)) = (url == SECOND, &self.hold) {
            let _ = go.lock().unwrap().recv_timeout(nori_testdir::STUCK);
        }
        self.urls.lock().unwrap().push(url);
        Ok(TransportResponse { status: 200, body: Vec::new(), headers: Vec::new() })
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(e.url, e.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}

struct Rig {
    _dir: nori_testdir::TempDir,
    plugins: Arc<nori_plugins::Plugins>,
    kinds: Arc<Kinds>,
    settings: Arc<Settings>,
    path: String,
}

fn rig(name: &str) -> Rig {
    let dir = nori_testdir::TempDir::new(name);
    let settings = Settings::new();
    let path = nori_host::db_path(dir.path());
    settings.open(&path).unwrap();
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(FIXTURE.into(), true);
    // Its start asks for URLs of its own: over before a test watches the connections (a call waits behind it).
    assert_eq!(block_on(plugins.worker(FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1));
    let kinds = Kinds::with_plugins(plugins.clone());
    Rig { _dir: dir, plugins, kinds, settings, path }
}

impl Rig {
    /// A client of `profile` over `net`.
    fn client(&self, profile: &SavedServer, net: Arc<Connections>) -> Arc<Client> {
        let core = Core::new(self.path.clone(), profile.id.clone(), Arc::new(nori_core::queue::Session::new(self.settings.clone()))).unwrap();
        core.use_kinds(self.kinds.clone());
        core.configure_profile(profile.clone()).unwrap();
        Client::new(core, net, Default::default())
    }

    /// Where the test plugin's next request goes.
    fn plugin_asks(&self) {
        self.plugins.act(FIXTURE.into(), "put".into());
        let w = self.plugins.worker(FIXTURE).unwrap();
        assert_eq!(block_on(w.call(|_, _| Ok(1))), Some(1));
    }
}

fn plugin_profile(id: &str) -> SavedServer {
    SavedServer { id: id.into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() }
}

const PUT: &str = "https://allowed.example/put";
const SECOND: &str = "https://allowed.example/second";

#[test]
fn a_check_borrows_the_plugins_only_while_it_lasts() {
    let r = rig("plugin-transport-check");
    let (open, other) = (Arc::new(Connections::default()), Arc::new(Connections::default()));
    let _open = r.client(&plugin_profile("open"), open.clone());
    r.kinds.set_transport(open.clone());
    let _ = block_on(r.kinds.check_profile(other.clone(), plugin_profile("other")));
    r.plugin_asks();
    assert_eq!((open.asked(), other.asked()), (vec![PUT.to_string()], Vec::new()), "the open profile's connections, not the checked one's");
}

/// An account looked at apart signs in over its own connections and leaves the plugins' to the open profile.
#[test]
fn an_account_apart_leaves_the_plugins_to_the_open_profile() {
    let r = rig("plugin-transport-apart");
    let (open, apart) = (Arc::new(Connections::default()), Arc::new(Connections::default()));
    let _session = r.client(&plugin_profile("open"), open.clone());
    r.kinds.set_transport(open.clone());
    let account = r.client(&plugin_profile("apart"), apart.clone());
    let _ = block_on(account.sign_in("cookies".into()));
    r.plugin_asks();
    assert_eq!((open.asked(), apart.asked()), (vec![PUT.to_string()], Vec::new()));
}

/// Two accounts of one plugin in a group: each member's reads, streams and requests are its own
/// account's, over its own connections, whichever member the plugin served last.
#[test]
fn each_member_of_a_group_is_served_as_its_own_account() {
    let r = rig("plugin-transport-members");
    let (a, b) = (plugin_profile("a"), plugin_profile("b"));
    let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into(), "b".into()], ..Default::default() };
    r.settings.put(StoredPrefs { servers: vec![a.clone(), b.clone(), group.clone()], active_server_id: "g".into(), ..r.settings.current().unwrap() });
    let (open, a_net, b_net) = (Arc::new(Connections::default()), Arc::new(Connections::default()), Arc::new(Connections::default()));
    let session = r.client(&group, open.clone());
    r.kinds.set_transport(open.clone());
    let a = session.core().clone().open_source(r.path.clone(), a, a_net.clone(), Default::default()).unwrap();
    session.core().clone().open_source(r.path.clone(), b, b_net.clone(), Default::default()).unwrap();
    let who = |source: &str| match block_on(session.clone().in_source(&Some(source.into())).unwrap().read_now(Read::SongById { id: "who".into() })) {
        Ok(Page::OneSong { v: Some(song) }) => song.title,
        other => panic!("{other:?}"),
    };
    assert_eq!([who("a"), who("b"), who("a")], ["a", "b", "a"], "each read as its member");
    let resolver = session.stream_resolver().unwrap();
    for (member, url) in [("b", "https://allowed.example/as/b"), ("a", "https://allowed.example/as/a")] {
        let address = session.resolve(nori_core::ItemKey { source: Some(member.into()), id: "who".into() }, false, nori_core::transport::Network::Unmetered).unwrap().url;
        assert_eq!(resolver.resolve(&address).unwrap().unwrap(), url, "streamed as its member");
    }
    block_on(a.read_now(Read::PlaylistById { id: "test-long".into() })).unwrap();
    assert_eq!((a_net.heard(SECOND), b_net.heard(SECOND), open.heard(SECOND)), (true, false, false), "over the member's own connections");
}

/// A member's long playlist played while its first part shows: the group's queue takes the rest of it,
/// from that member, once it comes.
#[test]
fn a_members_playlist_played_while_it_comes_follows_on() {
    let r = rig("plugin-transport-follow");
    let (a, b) = (plugin_profile("a"), plugin_profile("b"));
    let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into(), "b".into()], ..Default::default() };
    r.settings.put(StoredPrefs { servers: vec![a.clone(), b.clone(), group.clone()], active_server_id: "g".into(), ..r.settings.current().unwrap() });
    // The rest is asked only once the first part is playing.
    let (go, held) = channel();
    let net = Arc::new(Connections { hold: Some(Mutex::new(held)), ..Default::default() });
    let session = r.client(&group, net.clone());
    r.kinds.set_transport(net.clone());
    session.core().clone().open_source(r.path.clone(), a, net.clone(), Default::default()).unwrap();
    session.core().clone().open_source(r.path.clone(), b, net, Default::default()).unwrap();
    let origin = PageOrigin::of(OriginKind::Playlist, "test-long", Some("a".into()));
    let queue = &session.core().session;
    let mut started = false;
    block_on(session.clone().read_each_in(Some("a".into()), Read::PlaylistById { id: "test-long".into() }, |p| {
        if let (false, Page::PlaylistPage { v }) = (started, &p) {
            started = true;
            queue.set(v.songs.iter().map(Keyed::key).collect(), Some(0), false, Some(origin.clone()));
            go.send(()).unwrap();
        }
    }))
    .unwrap();
    assert!(block_on(session.queue_follow()).is_some(), "the rest joins");
    let ids = queue.playlist(|p| p.ids().to_vec());
    assert_eq!(ids.iter().map(|k| (k.source.as_deref(), k.id.as_str())).collect::<Vec<_>>(), [(Some("a"), "test-first"), (Some("a"), "test-second"), (Some("a"), "test-third")]);
}
