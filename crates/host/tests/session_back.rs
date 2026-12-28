//! A plugin provider whose session ended takes it up again by itself: the core asks it anew, its
//! library comes back and the offer to sign in again closes.

use std::sync::Arc;

use nori_core::cache_policy::Read;
use nori_core::client::Client;
use nori_core::providers::flow::{SignInEvent, SignInWhy};
use nori_core::providers::AccountState;
use nori_core::settings::{SavedServer, ServerKind};
use nori_core::settings_store::Settings;
use nori_core::transport::block_on;
use nori_core::{Core, ItemKey};

/// No song's URL is opened.
struct NoBytes;

impl nori_engine::ByteSource for NoBytes {
    fn open(&self, url: &str, _: u64) -> Result<nori_engine::Body, nori_engine::OpenError> {
        panic!("{url} was opened")
    }
}

#[test]
fn a_session_the_plugin_takes_up_again_is_signed_in_here() {
    let dir = nori_testdir::TempDir::new("session-back");
    let settings = Settings::new();
    let path = nori_host::db_path(dir.path());
    settings.open(&path).unwrap();
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    let profile = SavedServer { id: "p".into(), name: "ended".into(), kind: ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }, ..Default::default() };
    let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings))).unwrap();
    core.use_kinds(nori_core::providers::Kinds::with_plugins(plugins));
    core.configure_profile(profile).unwrap();
    let client = Client::new(core, nori_http::Http::new(), Default::default());
    assert_eq!(client.account(), AccountState::Ended);
    assert_eq!(client.sign_in_due(None), Some(SignInEvent::Offer { why: SignInWhy::Ended }), "offered again at start");
    assert!(client.core().rules().stars_here, "while it ended, seals are kept on this device");

    // It refuses to play a song without an account: the profile says so, and that is why signing in is offered.
    let bytes = nori_engine::core::resolving(&client, Arc::new(NoBytes));
    let refused = |id: &str| bytes.open(&client.download_target(ItemKey::own(id), Default::default()).unwrap().url, 0).err();
    assert_eq!(refused("test-members"), Some(nori_engine::OpenError::SignIn));
    assert_eq!(client.core().rules().needs_account, ["p"]);
    assert_eq!(client.sign_in_offer(), SignInEvent::Offer { why: SignInWhy::Blocked });

    block_on(client.read_now(Read::ArtistIndex)).unwrap();
    assert_eq!(client.account(), AccountState::SignedIn, "asked anew once a read went through");
    assert!(!client.core().rules().stars_here, "seals go to its likes again");
    assert_eq!(client.sign_in_due(None), Some(SignInEvent::Close), "the offer closes");
    assert!(client.core().rules().needs_account.is_empty());

    assert_eq!(refused("test-vip"), Some(nori_engine::OpenError::Status(403)), "signing in would not help");
    assert!(client.core().rules().needs_account.is_empty());
    assert_eq!(refused("test-expiring"), Some(nori_engine::OpenError::SignIn), "the session ended as it was asked");
    assert_eq!((client.account(), client.core().rules().needs_account), (AccountState::Ended, vec!["p".to_string()]));
}
