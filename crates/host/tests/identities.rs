//! A plugin provider's account acting as another of its channels: the client lists them, the
//! library kept from the one before is not shown as the new one's, and the picture is the new one's.

use std::sync::{Arc, Mutex};

use nori_core::browse::{ServerHistory, StatsPeriod, StatsSource};
use nori_core::cache_policy::{Page, Read};
use nori_core::client::Client;
use nori_core::library::PageShown;
use nori_core::providers::IdentityKind;
use nori_core::settings::{SavedServer, ServerKind};
use nori_core::settings_store::Settings;
use nori_core::transport::block_on;
use nori_core::Core;

#[derive(Default)]
struct Shown(Mutex<Vec<String>>);

impl PageShown for Shown {
    fn show(&self, page: Page) {
        if let Page::Playlists { v } = page {
            self.0.lock().unwrap().extend(v.into_iter().map(|p| p.name));
        }
    }
}

fn playlists_shown(client: &Client) -> Vec<String> {
    let shown = Arc::new(Shown::default());
    block_on(client.read_cached(Read::PlaylistList, shown.clone())).unwrap();
    let names = std::mem::take(&mut *shown.0.lock().unwrap());
    names
}

#[test]
fn another_channel_chosen_shows_its_own_library() {
    let dir = nori_testdir::TempDir::new("identities");
    let settings = Settings::new();
    let path = nori_host::db_path(dir.path());
    settings.open(&path).unwrap();
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    let profile = SavedServer { id: "p".into(), name: "Ada".into(), kind: ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }, ..Default::default() };
    let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings))).unwrap();
    let kinds = nori_core::providers::Kinds::with_plugins(plugins);
    core.use_kinds(kinds.clone());
    core.configure_profile(profile).unwrap();
    let client = Client::new(core, nori_http::Http::new(), Default::default());
    let fixture = kinds.providers().into_iter().find(|p| p.kind == ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }).unwrap();
    assert_eq!(fixture.identities, Some(IdentityKind::Channel));
    let listed = |c: &Client| block_on(c.identities()).unwrap().into_iter().map(|i| (i.name, i.chosen)).collect::<Vec<_>>();
    assert_eq!(listed(&client), [("Ada".to_string(), true), ("Ada's covers".into(), false)]);
    assert_eq!(playlists_shown(&client), ["Ada"]);
    let recent = || block_on(client.listening_stats(StatsPeriod::Year, StatsSource::ServerAccount, 0, true)).unwrap();
    let page = recent();
    assert_eq!(page.server, Some(ServerHistory::Recent));
    assert!(!page.dated && page.hours.is_empty() && page.busiest_hour.is_none());
    assert_eq!((page.stats.plays, page.stats.distinct_songs, page.stats.listened_ms), (2, 1, 360_000));
    assert_eq!(page.stats.top_artists[0].name, "Ada");
    assert_eq!(block_on(client.listening_stats(StatsPeriod::AllTime, StatsSource::Device, 0, false)).unwrap().stats.plays, 0);
    assert_eq!(block_on(client.account_picture()).as_deref(), Some("https://pictures.example/ada=s{size}"));

    block_on(client.choose_identity(1)).unwrap();
    assert_eq!(listed(&client), [("Ada".to_string(), false), ("Ada's covers".into(), true)]);
    assert_eq!(recent().stats.top_artists[0].name, "Ada's covers");
    assert_eq!(playlists_shown(&client), ["Ada's covers"], "the kept list was the other channel's");
    assert_eq!(block_on(client.account_picture()).as_deref(), Some("https://pictures.example/covers=s{size}"));
}

/// The provider's info comes while the plugin is busy with a call (a read on its way): a client's
/// screen asks it on its own thread, which must never wait for the network.
#[test]
fn a_providers_info_never_waits_behind_its_calls() {
    let dir = nori_testdir::TempDir::new("info-waits");
    let settings = Settings::new();
    settings.open(&nori_host::db_path(dir.path())).unwrap();
    let plugins = nori_plugins::open(dir.join("plugins"), settings, Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    let worker = plugins.worker(nori_plugins::testing::FIXTURE).unwrap();
    let kinds = nori_core::providers::Kinds::with_plugins(plugins);
    let (began, busy) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let call = std::thread::spawn(move || {
        block_on(worker.call(move |_, _| {
            began.send(()).unwrap();
            let _ = released.recv();
            Ok(())
        }))
    });
    busy.recv().unwrap();
    // The call ends only once the test lets it go, after the info came.
    let (info, came) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = info.send(kinds.providers().into_iter().find(|p| p.kind == ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }).unwrap());
    });
    let fixture = came.recv_timeout(nori_testdir::STUCK).expect("the info waited for the call");
    release.send(()).unwrap();
    call.join().unwrap();
    assert_eq!(fixture.identities, Some(IdentityKind::Channel));
}

/// What a plugin provider says of its account and songs elsewhere, through the core: the plugin built
/// now names its account once signed in and declares its own, one built before the optional account export gets the
/// defaults (each device signs in itself, no account, a jam only on the host's network).
#[test]
fn a_provider_names_its_account_and_how_it_travels() {
    use nori_core::providers::GuestStreams;
    use nori_core::providers::SignInCopy;
    let fixture = nori_plugins::testing::FIXTURE;
    let built = [
        (nori_plugins::testing::fixture(""), SignInCopy::Copied, GuestStreams::GuestLookup, Some("ada-account")),
        (nori_plugins::testing::before_account_export(), SignInCopy::EachDevice, GuestStreams::SameNetwork, None),
    ];
    for (from, copy, streams, account) in built {
        let dir = nori_testdir::TempDir::new("identities-travel");
        let settings = Settings::new();
        let path = nori_host::db_path(dir.path());
        settings.open(&path).unwrap();
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&from).unwrap();
        plugins.turn(fixture.into(), true);
        // Its session, ended at opening, is taken up again by a read.
        let profile = SavedServer { id: "p".into(), name: "ended".into(), kind: ServerKind::Plugin { id: fixture.into() }, ..Default::default() };
        let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings))).unwrap();
        let kinds = nori_core::providers::Kinds::with_plugins(plugins);
        core.use_kinds(kinds.clone());
        core.configure_profile(profile).unwrap();
        let client = Client::new(core, nori_http::Http::new(), Default::default());
        let info = kinds.providers().into_iter().find(|p| p.kind == ServerKind::Plugin { id: fixture.into() }).unwrap();
        let copied = kinds.sync_here(Default::default()).copied.iter().any(|id| id == fixture);
        assert_eq!((info.sign_in_copy, copied, kinds.guest_streams(fixture)), (copy, copy == SignInCopy::Copied, streams), "{from:?}");
        assert_eq!(block_on(client.account_id()), None, "signed out");
        playlists_shown(&client);
        assert_eq!(block_on(client.account_id()).as_deref(), account, "{from:?}");
    }
    let kinds = nori_core::providers::Kinds::builtin();
    assert_eq!(kinds.guest_streams(fixture), GuestStreams::SameNetwork, "a plugin not installed here");
}
