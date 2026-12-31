//! Pin the plugin interfaces so a host update keeps running existing plugins. Changing
//! `device-state` under API 3 in nori 0.8.0 broke every plugin built before it (issue #143).

use std::sync::Arc;

use crate::common;

use nori_plugins::testing::FIXTURE;
use nori_plugins::wit::provider::{Page, Profile, Request};
use nori_plugins::{GuestStreams, Plugins, SignInCopy};
use sha2::{Digest, Sha256};

/// The API and its WIT's fingerprint.
const PINNED: (u32, &str) = (10, "ff65d1bfab5c26f5f96ec47db9f0fa1c089f29f6ae6d497eec73aabeae923050");

/// `wit/`'s files as the interfaces they declare: comments and blank lines left out, each line trimmed.
fn fingerprint() -> String {
    let dir = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../wit");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "wit")).collect();
    files.sort();
    let mut hash = Sha256::new();
    for f in files {
        hash.update(f.file_name().unwrap().as_encoded_bytes());
        for line in std::fs::read_to_string(&f).unwrap().lines() {
            let code = line.split("//").next().unwrap().trim();
            if !code.is_empty() {
                hash.update(code.as_bytes());
                hash.update(b"\n");
            }
        }
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// A new host interface or optional export in the current world only changes the fingerprint. Older hosts detect plugins that call
/// an unlinked interface in `runtime::missing`. Changing an existing record, function or export
/// also requires a new API and rebuilt plugins. See docs/developers/plugin-host.md.
#[test]
fn the_wit_is_pinned_to_its_api() {
    let (api, pinned) = PINNED;
    assert_eq!(api, nori_plugins::API, "a new API pins its WIT here");
    assert_eq!(fingerprint(), pinned, "the WIT changed under API {api}: see this test's doc");
}

/// Older plugins still sign in separately on each device and stream jams on the host's network.
/// The host can read account history only from a plugin that offers it.
#[test]
fn a_plugin_built_before_an_addition_runs_with_its_defaults() {
    let built = [
        (nori_plugins::testing::before_account_export(), (SignInCopy::EachDevice, GuestStreams::SameNetwork, None, None)),
        (nori_plugins::testing::fixture(""), (SignInCopy::Copied, GuestStreams::GuestLookup, Some("ada-account".to_string()), Some(2))),
    ];
    for (from, said) in built {
        let dir = nori_testdir::TempDir::new("plugins-addition");
        let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(common::Noted::default()));
        let manifest = plugins.install(&from).unwrap();
        plugins.turn(FIXTURE.into(), true);
        assert!(plugins.receiver(FIXTURE, || {}).is_none(), "a provider without a receiver stays on ordinary playback");
        let worker = plugins.worker(FIXTURE).expect("it runs");
        let profile = Profile { id: "p".into(), name: "ended".into(), address: String::new(), user: String::new(), password: String::new(), api_key: String::new() };
        let result = nori_tasks::block_on(worker.call(move |s, x| {
            x.nori_plugin_provider().call_open(&mut *s, &profile)?;
            assert!(x.library_index().is_none());
            // Its session, ended at opening, is taken up again by a read.
            let page = x.nori_plugin_provider().call_read(&mut *s, &Request::Artists)?;
            assert!(matches!(page, Ok(Page::Artists(a)) if a.len() == 2), "it answers");
            let plays = x.recent_plays(s)?.map(|history| history.expect("history is available").len());
            Ok((x.call_account_id(s)?, plays))
        }));
        let (account, plays) = result.expect("its calls went through");
        assert_eq!((manifest.sign_in_copy, manifest.guest_streams, account, plays), said, "{from:?}");
    }
}

#[test]
fn the_receiver_is_isolated_and_stops_with_its_provider() {
    use nori_plugins::wit::receiver::{Action, Control, Event};
    use nori_tasks::block_on;
    use std::sync::mpsc;

    let dir = nori_testdir::TempDir::new("plugin-receiver");
    let (plugins, _) = common::plugged(&dir, "receiver");
    let (tx, rx) = mpsc::channel();
    let open = |n| {
        let tx = tx.clone();
        plugins.receiver(FIXTURE, move || tx.send(n).unwrap()).unwrap()
    };
    let mut first = open(1);
    block_on(first.receive(Event::Text((1, "one".into())), 0)).unwrap();
    let actions = block_on(first.receive(Event::Wake, 23)).unwrap();
    assert!(matches!(actions.as_slice(), [Action::Send((1, text))] if text == "one@23"));
    let mut second = open(2);
    assert_eq!(rx.try_recv(), Ok(1));
    assert!(!first.active());
    assert!(block_on(first.receive(Event::Wake, 24)).is_none());
    let actions = block_on(second.receive(Event::Wake, 25)).unwrap();
    assert!(matches!(actions.as_slice(), [Action::Send((1, text))] if text == "@25"));
    plugins.turn(FIXTURE.into(), false);
    assert_eq!(rx.try_recv(), Ok(2));
    assert!(!second.active());
    assert!(plugins.receiver(FIXTURE, || {}).is_none());
    plugins.turn(FIXTURE.into(), true);
    let mut third = open(3);
    assert!(block_on(third.receive(Event::Command(Control::Next), 26)).is_none());
    assert!(third.active(), "a guest trap is distinct from revoking the receiver");
    assert!(block_on(third.receive(Event::Wake, 27)).is_none(), "a trap ends the session");
    drop(third);
    let fourth = open(4);
    plugins.install(&nori_plugins::testing::fixture("receiver")).unwrap();
    assert!(!fourth.active());
    assert_eq!(rx.try_recv(), Ok(4));
    let fifth = open(5);
    plugins.uninstall(FIXTURE.into());
    assert!(!fifth.active());
    assert_eq!(rx.try_recv(), Ok(5));
}

#[test]
fn provider_progress_is_optional_backwards_compatible_and_roundtrips() {
    use nori_plugins::wit::provider_progress::{Progress, State};
    use nori_plugins::wit::types::ErrorKind;

    // Older API 10 plugin built before provider-progress, and a current-SDK plugin that omits it.
    for from in [nori_plugins::testing::before_account_export(), nori_plugins::testing::fixture("rows-only")] {
        let dir = nori_testdir::TempDir::new("plugins-progress-absent");
        let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(common::Noted::default()));
        plugins.install(&from).unwrap();
        plugins.turn(FIXTURE.into(), true);
        assert!(!plugins.supports_progress(FIXTURE), "{from:?}");
        let worker = plugins.worker(FIXTURE).expect("it runs");
        assert!(!worker.supports_progress(), "{from:?}");
        let saved = nori_tasks::block_on(worker.save_progress(Progress { id: "s1".into(), position_ms: 42_000, state: State::Paused }));
        assert!(matches!(saved, Some(None)), "{from:?}");
        assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), None, "{from:?}");
        let direct = nori_tasks::block_on(worker.call(|s, x| {
            assert!(x.provider_progress().is_none());
            assert!(x.playback_range().is_none());
            let save = x.save_progress(&mut *s, &Progress { id: "s1".into(), position_ms: 42_000, state: State::Playing })?;
            let resume = x.resume_position(s, "s1")?;
            Ok((save.is_none(), resume))
        }));
        assert_eq!(direct, Some((true, None)), "{from:?}");
    }

    // Plugin that exports provider-progress: save Playing/Paused/Stopped, clear on Ended, propagate errors.
    let dir = nori_testdir::TempDir::new("plugins-progress-live");
    let plugins = Plugins::open(dir.path().to_path_buf(), Arc::new(common::Noted::default()));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(FIXTURE.into(), true);
    assert!(plugins.supports_progress(FIXTURE));
    let worker = plugins.worker(FIXTURE).expect("it runs");
    assert!(worker.supports_progress());

    assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), None);
    let saved = nori_tasks::block_on(worker.save_progress(Progress { id: "s1".into(), position_ms: 15_000, state: State::Playing }));
    assert!(matches!(saved, Some(Some(Ok(())))));
    assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), Some(15_000));

    let saved = nori_tasks::block_on(worker.save_progress(Progress { id: "s1".into(), position_ms: 30_500, state: State::Paused }));
    assert!(matches!(saved, Some(Some(Ok(())))));
    assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), Some(30_500));

    let saved = nori_tasks::block_on(worker.save_progress(Progress { id: "s1".into(), position_ms: 45_000, state: State::Stopped }));
    assert!(matches!(saved, Some(Some(Ok(())))));
    assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), Some(45_000));

    let saved = nori_tasks::block_on(worker.save_progress(Progress { id: "s1".into(), position_ms: 180_000, state: State::Ended }));
    assert!(matches!(saved, Some(Some(Ok(())))));
    assert_eq!(nori_tasks::block_on(worker.resume_position("s1".into())), None);

    let refused = nori_tasks::block_on(worker.save_progress(Progress { id: "test-refused".into(), position_ms: 1_000, state: State::Paused }));
    assert!(matches!(refused, Some(Some(Err(e))) if matches!(e.kind, ErrorKind::Refused)));

    plugins.turn(FIXTURE.into(), false);
    assert!(!plugins.supports_progress(FIXTURE));
}
