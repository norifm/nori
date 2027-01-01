use std::sync::Arc;
use super::*;
use crate::client::{tests::{block, client, Fake}, NetProfile};
use crate::providers::{flow::SignInEvent, AfterAdding, Kinds, SignInResult};

const BASE: &str = "https://music.test/jellyfin";
const AUTH: &str = r#"{"ServerId":"server","AccessToken":"test-token","User":{"Name":"Demo","Id":"uid","Policy":{"IsAdministrator":true,"EnableContentDownloading":true,"EnableAudioPlaybackTranscoding":true,"EnableMediaPlayback":true}}}"#;

#[test]
fn jam_playback_uses_only_the_matching_profiles_playback_session() {
    let fake = Arc::new(Fake::default());
    fake.answer(AUTH);
    let mut saved = profile();
    saved.alt_url = "https://away.example/music".into();
    let mut profile = block(Kinds::builtin().check_profile(fake, saved)).unwrap();
    assert_eq!(own_stream_at(&profile, "track", 0, true).unwrap(), "https://away.example/music/Audio/track/stream?static=true&apiKey=test-token");
    let url = own_stream_url(&profile, "track", 0).unwrap();
    assert_eq!(url, format!("{BASE}/Audio/track/stream?static=true&apiKey=test-token"));
    assert!(own_stream_url(&profile, "track", 160).unwrap().contains("audioBitRate=160000"));
    profile.url = "https://other.invalid".into();
    assert!(own_stream_url(&profile, "track", 0).is_none());
    profile.url = BASE.into();
    profile.api_key.clear();
    assert!(own_stream_url(&profile, "track", 0).is_none());
}

fn profile() -> SavedServer {
    SavedServer { id: "t".into(), kind: ServerKind::Jellyfin, url: BASE.into(), user: "Demo".into(), password: "pass".into(), ..Default::default() }
}

pub(super) fn logged_in() -> (Arc<Client>, Arc<Fake>) {
    let (c, fake) = client(NetProfile { url: BASE.into(), ..Default::default() });
    fake.answer(AUTH);
    let checked = block(Kinds::builtin().check_profile(fake.clone(), profile())).unwrap();
    c.core.configure_profile(checked).unwrap();
    fake.asked.lock().clear();
    fake.sent.lock().clear();
    (c, fake)
}

#[test]
fn replay_refreshes_jellyfin_favorites_read_before_the_write_arrived() {
    use crate::transport::{FailureKind, HttpMethod};
    const EMPTY: &str = r#"{"Items":[],"TotalRecordCount":0}"#;
    const FAVORITE: &str = r#"{"Items":[{"Id":"a","Name":"One","Type":"Audio","UserData":{"IsFavorite":true}}],"TotalRecordCount":1}"#;

    let dir = nori_testdir::TempDir::new("jellyfin-favorites");
    let wire = Arc::new(Fake::default());
    wire.answer(AUTH);
    let saved = block(Kinds::builtin().check_profile(wire.clone(), profile())).unwrap();
    let open = || {
        let core = Core::new(dir.join("nori.db").display().to_string(), saved.id.clone(), Default::default()).unwrap();
        core.configure_profile(saved.clone()).unwrap();
        let client = Client::new(core, wire.clone(), Default::default());
        client.set_profile(NetProfile { url: BASE.into(), ..Default::default() });
        client
    };
    wire.route("/UserViews?", r#"{"Items":[{"Id":"main","Name":"Music","Type":"CollectionFolder","CollectionType":"music"}],"TotalRecordCount":1}"#);
    wire.route("/Artists?", EMPTY);
    wire.route("includeItemTypes=MusicAlbum", EMPTY);
    wire.route("includeItemTypes=Playlist", EMPTY);
    let server_lists = |on| {
        wire.unroute("includeItemTypes=Audio");
        wire.route("includeItemTypes=Audio", if on { FAVORITE } else { EMPTY });
    };
    let listed = |client: &Client| {
        let mut shown = None;
        block(client.read_each(Read::StarredItems, |page| shown = Some(page.songs().iter().any(|song| song.id == "a")))).unwrap();
        shown.unwrap()
    };
    let mut client = open();
    server_lists(true);
    assert!(listed(&client));
    for (on, method) in [(false, HttpMethod::Delete), (true, HttpMethod::Post)] {
        wire.fail(FailureKind::Connect);
        block(client.star(Starrable::Song, "a".into(), on, Arc::new(crate::providers::harness::Marked))).unwrap();
        assert_eq!(client.unsent().unwrap().waiting, 1);
        assert_eq!(listed(&client), on, "the session mark hides the old server answer");

        wire.answer("{}");
        block(client.flush_pending()).unwrap();
        assert_eq!(client.unsent().unwrap(), crate::client::Unsent { waiting: 0, dropped: 0 });
        assert_eq!(wire.sent.lock().last().unwrap().method, Some(method));
        server_lists(on);
        drop(client);
        client = open();
        assert_eq!(listed(&client), on, "the old answer must be refreshed after restart");
    }
}

#[test]
fn password_is_exchanged_once_and_the_session_is_bound_to_the_server() {
    crate::set_app_version("2.0.0-beta.7".into());
    let (c, fake) = client(Default::default());
    let kinds = Kinds::builtin();
    fake.answer(AUTH);
    let p = block(kinds.check_profile(fake.clone(), profile())).unwrap();
    assert!(p.password.is_empty());
    assert!(!p.api_key.contains("pass"));
    c.core.configure_profile(p.clone()).unwrap();
    assert_eq!(c.sign_in_due(Some(AfterAdding::Remind)), Some(SignInEvent::Close));
    assert_eq!(block(c.account_id()).as_deref(), Some("jellyfin:server:uid"));
    assert!(c.core.rules().indexed && c.core.rules().downloads);
    fake.answer(r#"{"Items":[],"TotalRecordCount":0}"#);
    block(c.read_now(Read::MusicFolders)).unwrap();
    {
        let sent = fake.sent.lock();
        assert_eq!(sent[0].url, format!("{BASE}/Users/AuthenticateByName"));
        assert!(sent[0].headers["Authorization"].contains(r#"Version="2.0.0-beta.7""#));
        assert!(sent[0].same_origin_only);
        assert!(sent[0].json.as_ref().unwrap().contains(r#""Pw":"pass""#));
        assert!(sent[1].headers["Authorization"].contains(r#"Token="test-token""#));
        assert!(!sent[1].url.contains("test-token"));
    }
    let moved = SavedServer { url: "https://another.test".into(), ..p };
    c.core.configure_profile(moved).unwrap();
    assert_eq!(c.account(), AccountState::SignedOut);
    assert!(!c.core.rules().indexed);
    assert!(block(c.read_now(Read::MusicFolders)).is_err());
    assert_eq!(fake.asked().len(), 2);
}

#[test]
fn editing_reuses_the_private_session_and_refreshes_the_account() {
    let (c, fake) = client(Default::default());
    let kinds = Kinds::builtin();
    c.settings().open("").unwrap();
    fake.answer(AUTH);
    let p = block(crate::providers::log_in(&kinds, fake.clone(), &c.core.session.settings, profile(), crate::settings::SignIn::Added)).unwrap();
    let form = SavedServer { password: String::new(), api_key: String::new(), wifi_only: true, ..p.clone() };
    fake.answer(r#"{"Id":"uid","Name":"Demo","PrimaryImageTag":"abc","Policy":{"EnableContentDownloading":false,"EnableAudioPlaybackTranscoding":true,"EnableMediaPlayback":true}}"#);
    let saved = block(crate::providers::log_in(&kinds, fake.clone(), &c.core.session.settings, form, crate::settings::SignIn::Edited)).unwrap();
    assert_eq!(fake.asked().last().unwrap(), &format!("{BASE}/Users/Me"));
    assert_eq!(crate::providers::profile_media_key(&saved), "test-token");
    assert!(saved.wifi_only);
    assert_eq!(saved.picture, Some(format!("{BASE}/UserImage?userId=uid&tag=abc")));
    c.core.configure_profile(saved).unwrap();
    assert!(!c.core.rules().downloads);
    assert!(!kinds.sync_here(nori_remote::wire::DeviceKind::Browser).copied.iter().any(|k| k == "jellyfin"));
}

#[test]
fn two_accounts_on_the_same_server_use_their_own_network_settings() {
    use crate::transport::{MemberHosts, MemberServer, ServerHosts};
    let (c, fake) = client(Default::default());
    let kinds = Kinds::builtin();
    let account = |token: &str| {
        fake.answer(&AUTH.replace("test-token", token));
        block(kinds.check_profile(fake.clone(), profile())).unwrap()
    };
    let first = account("first");
    let other = account("second");
    let member = |p: &SavedServer| MemberServer {
        hosts: Arc::new(ServerHosts::new(Some(p.url.clone()), None, false)),
        user: p.user.clone(),
        api_key: crate::providers::profile_media_key(p),
    };
    let hosts = MemberHosts::new(vec![member(&first), member(&other)]);
    c.core.configure_profile(other).unwrap();
    let url = c.core.provider().stream(&c, "track".into(), StreamQuality { bit_rate: 0, format: String::new() }).url;
    assert_eq!(hosts.at(&url), Some(1));
}

#[test]
fn quick_connect_waits_for_approval_then_reopens_without_a_password() {
    let (c, fake) = client(NetProfile { url: BASE.into(), ..Default::default() });
    let draft = SavedServer { user: String::new(), password: String::new(), ..profile() };
    c.settings().open("").unwrap();
    fake.answer("true");
    let p = block(crate::providers::log_in(&Kinds::builtin(), fake.clone(), &c.core.session.settings, draft, crate::settings::SignIn::Added)).unwrap();
    c.core.configure_profile(p).unwrap();
    assert_eq!(c.sign_in_due(Some(AfterAdding::Remind)), Some(SignInEvent::Code));
    let provider = c.core.provider();
    fake.answer(r#"{"Code":"123456","Secret":"secret &+"}"#);
    let code = block(provider.start_code(&c)).unwrap();
    assert_eq!(code.shown.code, "123456");
    assert_eq!(code.shown.url, format!("{BASE}/web/#/quickconnect"));
    fake.answer(r#"{"Authenticated":false}"#);
    assert_eq!(block(provider.check_code(&c, &code)), code::CodeCheck::Waiting);
    assert!(fake.asked().last().unwrap().ends_with("secret=secret%20%26%2B"));
    fake.answer(r#"{"Authenticated":true}"#);
    fake.answer(AUTH);
    assert_eq!(block(provider.check_code(&c, &code)), code::CodeCheck::Done(SignInResult::SignedIn { name: "Demo".into() }));
    {
        let sent = fake.sent.lock();
        let auth = sent.last().unwrap();
        assert!(auth.url.ends_with("/Users/AuthenticateWithQuickConnect") && auth.same_origin_only);
        assert!(sent[sent.len() - 2].same_origin_only, "the poll carries the secret in the query");
    }
    let p = c.settings().prefs(|p| p.servers[0].clone());
    assert_eq!(p.user, "Demo");
    c.core.configure_profile(p).unwrap();
    assert_eq!(c.account(), AccountState::SignedIn);
    assert!(c.core.rules().indexed);
    c.sign_out();
    assert!(c.settings().prefs(|p| p.servers[0].api_key.is_empty()));
    assert_eq!(c.account(), AccountState::SignedOut);
}

#[test]
fn direct_play_transcoding_covers_and_account_policy() {
    let (c, fake) = logged_in();
    let provider = c.core.provider();
    let stream = |bit_rate| provider.stream(&c, "track".into(), StreamQuality { bit_rate, format: "opus".into() });
    assert!(stream(0).url.starts_with(&format!("{BASE}/Audio/track/stream?static=true&")));
    let limited = stream(128);
    assert!(limited.url.contains("/stream.opus?audioCodec=opus&audioBitRate=128000"));
    assert_eq!(limited.quality, "128opus");
    assert_eq!(provider.cover_address(&c.core, "x/y", 96), format!("{BASE}/Items/x%2Fy/Images/Primary?maxWidth=96&maxHeight=96&format=Jpg"));
    assert_eq!(provider.cover_address(&c.core, "album:tag&v", 96), format!("{BASE}/Items/album/Images/Primary?maxWidth=96&maxHeight=96&format=Jpg&tag=tag%26v"));
    fake.answer(&AUTH.replace("Downloading\":true", "Downloading\":false").replace("Transcoding\":true", "Transcoding\":false"));
    let p = block(Kinds::builtin().check_profile(fake, profile())).unwrap();
    c.core.configure_profile(p).unwrap();
    assert!(!c.core.rules().downloads);
    assert_eq!(stream(96).quality, "0");
    assert!(c.download_target(crate::ItemKey::own("track"), StreamQuality::default()).is_none());
}

#[test]
fn a_refused_session_stops_requests_until_sign_in() {
    let (c, fake) = logged_in();
    fake.answers.lock().push_back(Ok((401, Vec::new())));
    assert!(block(c.read_now(Read::MusicFolders)).is_err());
    assert_eq!(c.account(), AccountState::Ended);
    assert_eq!(c.core.rules().signed_out, ["t"]);
    assert!(block(c.read_now(Read::MusicFolders)).is_err());
    assert_eq!(fake.asked().len(), 1);
}

#[test]
fn another_account_cannot_replace_the_synced_session_or_erase_pending_writes() {
    use crate::settings::SignIn;
    use nori_sync::hub::{grouped, Hub};

    let (c, fake) = client(NetProfile { url: BASE.into(), ..Default::default() });
    let settings = &c.core.session.settings;
    settings.open("").unwrap();
    settings.update(|p| p.sync = true);
    let kinds = Kinds::builtin();
    fake.answer(AUTH);
    let saved = block(crate::providers::log_in(&kinds, fake.clone(), settings, profile(), SignIn::Added)).unwrap();
    c.core.configure_profile(saved.clone()).unwrap();
    let other = crate::settings_store::Settings::new();
    other.open("").unwrap();
    other.update(|p| p.sync = true);
    let sim = Arc::new(nori_tasks::Native::new("jellyfin-pair").unwrap());
    let syncs = grouped(&Hub::real_time(), &sim, &[settings, &other]);
    block(c.name_accounts(&syncs[0], syncs[0].unnamed_accounts()));
    assert!(!nori_sync::accepts_account(settings, &saved.id, "jellyfin:server:other"));
    c.core.pending_add("pending", &[]).unwrap();

    let wrong = AUTH.replace("uid", "other").replace("Demo", "Other");
    fake.answer(&wrong);
    let edit = SavedServer { user: "Other".into(), ..profile() };
    assert!(matches!(block(crate::providers::log_in(&kinds, fake.clone(), settings, edit, SignIn::Edited)), Err(NetError::Http { status: 401 })));
    assert_eq!(settings.prefs(|p| p.servers[0].clone()), saved);

    let provider = c.core.provider();
    fake.answer(r#"{"Code":"123456","Secret":"secret"}"#);
    let code = block(provider.start_code(&c)).unwrap();
    fake.answer(r#"{"Authenticated":true}"#);
    fake.answer(&wrong);
    assert_eq!(block(provider.check_code(&c, &code)), code::CodeCheck::Done(SignInResult::Refused));
    assert_eq!(settings.prefs(|p| p.servers[0].clone()), saved);
    assert_eq!(block(c.account_id()).as_deref(), Some("jellyfin:server:uid"));
    assert_eq!(c.unsent().unwrap().waiting, 1);

    fake.answer(AUTH);
    assert!(block(crate::providers::log_in(&kinds, fake, settings, profile(), SignIn::Edited)).is_ok());
}

#[test]
fn a_password_edit_stays_synced_when_a_peer_renames_the_profile() {
    use crate::settings::SignIn;
    use nori_sync::hub::{grouped, Hub};

    let (c, fake) = client(Default::default());
    let origin = &c.core.session.settings;
    origin.open("").unwrap();
    origin.update(|p| p.sync = true);
    let kinds = Kinds::builtin();
    fake.answer(AUTH);
    let saved = block(crate::providers::log_in(&kinds, fake.clone(), origin, profile(), SignIn::Added)).unwrap();
    let peer = crate::settings_store::Settings::new();
    peer.open("").unwrap();
    peer.update(|p| p.sync = true);
    let sim = Arc::new(nori_tasks::Native::new("jellyfin-edit").unwrap());
    let syncs = grouped(&Hub::real_time(), &sim, &[origin, &peer]);
    block(c.name_accounts(&syncs[0], syncs[0].unnamed_accounts()));
    let id = peer.prefs(|p| p.servers[0].id.clone());
    sim.until("peer knows the account", || (!nori_sync::accepts_account(&peer, &id, "other")).then_some(()));
    fake.answer(AUTH);
    let edit = SavedServer { id: id.clone(), ..profile() };
    let checked = block(crate::providers::log_in(&kinds, fake, &peer, edit, SignIn::Edited)).unwrap();
    origin.update(|p| p.servers[0].name = "Renamed".into());
    sim.until("peer receives the rename", || peer.prefs(|p| p.servers.iter().any(|s| s.name == "Renamed").then_some(())));
    assert!(syncs[0].synced(saved.id));
    assert_eq!(peer.prefs(|p| p.servers.clone()), vec![SavedServer { name: "Renamed".into(), ..checked }]);
    assert!(syncs[1].synced(id));
}
