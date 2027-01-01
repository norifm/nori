use std::sync::{Arc, Mutex};

use nori_net::transport::{Exchange, Network, Transport, TransportError, TransportResponse};
use nori_plugins::testing::{fixture, FIXTURE, SECOND};
use nori_plugins::{KeptPlugin, PluginReturn, Value};
use nori_settings::settings::{SavedServer, StoredPrefs};

use super::*;

const CHEAP: seal::Cost = seal::Cost { memory_kib: 64, passes: 1, lanes: 1 };
const REPO: &str = "https://friend.example/nori/index.json";

/// Serves each URL it has, any other with 200 "ok".
#[derive(Default)]
struct Web {
    gets: Mutex<Vec<String>>,
    index_status: Mutex<Option<u16>>,
    serves: Mutex<Vec<(String, Vec<u8>)>>,
    /// What plugins sent.
    sent: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Transport for Web {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        self.gets.lock().unwrap().push(url.clone());
        if url == REPO {
            if let Some(status) = *self.index_status.lock().unwrap() {
                return Ok(TransportResponse { status, body: Vec::new(), headers: Vec::new() });
            }
        }
        let found = self.serves.lock().unwrap().iter().find(|(u, _)| *u == url).map(|(_, b)| b.clone());
        Ok(TransportResponse { status: if found.is_some() || !url.ends_with(".json") { 200 } else { 404 }, body: found.unwrap_or_else(|| b"ok".to_vec()), headers: Vec::new() })
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        self.sent.lock().unwrap().push(e.url.clone());
        self.get(e.url, e.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}


/// The fixture built with `features` as a `.noriplugin`, and its sha256.
fn package(features: &str) -> (Vec<u8>, String) {
    use sha2::Digest;
    use std::io::Write;
    let folder = fixture(features);
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["plugin.wasm", "strings/en.toml"] {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&std::fs::read(folder.join(name)).unwrap()).unwrap();
    }
    let pkg = z.finish().unwrap().into_inner();
    let sha = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    (pkg, sha)
}

/// One device: its settings, its plugins and its connection.
struct Device {
    _dir: nori_testdir::TempDir,
    settings: Arc<Settings>,
    plugins: Arc<Plugins>,
    web: Arc<Web>,
}

impl Device {
    fn new(name: &str) -> Device {
        let dir = nori_testdir::TempDir::new(name);
        let settings = Settings::new();
        settings.open(&dir.join("nori.db").display().to_string()).unwrap();
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
        let web = Arc::new(Web::default());
        plugins.set_transport(Some(web.clone()));
        Device { _dir: dir, settings, plugins, web }
    }

    /// Its repo lists each `(id, versions)` with `features`' package.
    fn serve(&self, listed: &[(&str, &str, &[&str])]) {
        let mut serves = Vec::new();
        let mut entries = Vec::new();
        for (id, features, versions) in listed {
            let (pkg, sha) = package(features);
            let v: Vec<String> = versions.iter().map(|v| format!(r#"{{"version": "{v}", "api": 10, "url": "{id}-{v}.noriplugin", "sha256": "{sha}"}}"#)).collect();
            entries.push(format!(r#"{{"id": "{id}", "name": "{id}", "versions": [{}]}}"#, v.join(",")));
            serves.extend(versions.iter().map(|v| (format!("https://friend.example/nori/{id}-{v}.noriplugin"), pkg.clone())));
        }
        serves.push((REPO.to_string(), format!(r#"{{"plugins": [{}]}}"#, entries.join(",")).into_bytes()));
        *self.web.serves.lock().unwrap() = serves;
    }

    fn install(&self, id: &str) {
        let offers = nori_tasks::block_on(self.plugins.offers()).offers;
        let v = offers.into_iter().find(|o| o.id == id).unwrap().versions.remove(0);
        nori_tasks::block_on(self.plugins.install_version(v)).unwrap();
    }

    /// Once its lifecycle has started, what it set then is in its store.
    fn started(&self, id: &str) {
        assert_eq!(nori_tasks::block_on(self.plugins.worker(id).unwrap().call(|_, _| Ok(1))), Some(1));
    }

    /// The favorites kept here for `profile`, by id.
    fn favorites(&self, profile: &str) -> Vec<String> {
        let c = nori_db::open(&self._dir.join("nori.db").display().to_string(), profile).unwrap();
        nori_db::favorites::favorites(&c).unwrap().into_iter().map(|f| f.id).collect()
    }

    fn keep_favorite(&self, profile: &str, id: &str, sealed_ms: i64) {
        let c = nori_db::open(&self._dir.join("nori.db").display().to_string(), profile).unwrap();
        let record = nori_model::Song { id: id.into(), title: format!("Song {id}"), ..Default::default() };
        nori_db::favorites::keep(&c, &Favorite::new(Starrable::Song, id.into(), &record, sealed_ms).unwrap()).unwrap();
    }

    fn keep_sound_profile(&self, name: &str, output: &str) {
        let profile = SoundProfile { name: name.into(), sound: StoredPrefs { mono: true, balance: 0.25, ..StoredPrefs::default() }.sound(), outputs: vec![output.into()] };
        nori_settings::settings_store::write_sound_profile(&self.settings.app_db().unwrap().lock(), &profile).unwrap();
    }

    fn restore(&self, file: &[u8], password: &str) -> Result<Restored, BackupError> {
        nori_tasks::block_on(restore(&self.settings, &self.plugins, file, password))
    }
}

/// A device set up in every way a backup keeps.
fn set_up() -> Device {
    let a = Device::new("backup-made");
    a.serve(&[(FIXTURE, "", &["0.1.0"]), (SECOND, "second", &["0.1.0"])]);
    nori_tasks::block_on(a.plugins.add_repo(REPO.into()));
    a.plugins.rename_repo(REPO.into(), "Friend's".into());
    a.install(FIXTURE);
    a.install(SECOND);
    a.started(SECOND);
    a.plugins.turn(SECOND.into(), false);
    a.plugins.set(FIXTURE.into(), "gain".into(), Value::Level(1.5));
    a.plugins.turn(FIXTURE.into(), true);
    a.started(FIXTURE);
    a.plugins.hold(SECOND.into(), true);
    a.plugins.place(SECOND.into(), 0);
    let server = SavedServer { id: "s1".into(), url: "https://music.example".into(), user: "me".into(), password: "hunter2".into(), ..SavedServer::default() };
    a.settings.put(StoredPrefs { servers: vec![server], active_server_id: "s1".into(), crossfade_sec: 4, ..StoredPrefs::default() });
    a.keep_sound_profile("Desk", "usb:dac");
    a
}

#[test]
fn restoring_without_plugins_skips_their_repositories_and_packages() {
    let a = set_up();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let b = Device::new("backup-without-plugins");
    b.serve(&[(FIXTURE, "", &["0.1.0"]), (SECOND, "second", &["0.1.0"])]);
    let restore = |include| nori_tasks::block_on(backup_restore(b.settings.clone(), b.plugins.clone(), file.clone(), "pw".into(), include)).unwrap();
    let before = b.plugins.kept();
    assert!(restore(false).plugins.is_empty());
    assert_eq!(b.settings.current(), a.settings.current());
    assert_eq!(b.plugins.kept(), before);
    assert!(b.web.gets.lock().unwrap().is_empty());

    assert_eq!(restore(true).plugins.len(), 2);
    assert_eq!(b.plugins.installed().len(), 2);
    assert!(b.web.gets.lock().unwrap().iter().any(|url| url.ends_with(".noriplugin")));
}

#[test]
fn settings_profiles_and_plugins_come_back() {
    let a = set_up();
    let kept = a.plugins.kept();
    assert!(kept.plugins[1].store.keys().any(|k| k.starts_with("nori/override/")) && kept.plugins[1].store.contains_key("heard"), "its overrides and own keys: {:?}", kept.plugins[1].store.keys());
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    assert!(!file.windows(7).any(|w| w == b"hunter2"), "secrets are sealed");

    let b = Device::new("backup-restored");
    b.serve(&[(FIXTURE, "", &["0.1.0"]), (SECOND, "second", &["0.1.0"])]);
    let restored = b.restore(&file, "pw").unwrap();
    b.started(FIXTURE);
    assert_eq!(restored.plugins.iter().map(|p| (p.id.as_str(), p.outcome.clone())).collect::<Vec<_>>(), [(SECOND, PluginReturn::AsKept), (FIXTURE, PluginReturn::AsKept)]);
    assert_eq!(b.settings.current(), a.settings.current());
    assert_eq!((restored.settings.prefs, restored.settings.server), (a.settings.current().unwrap(), true), "with no profile here, the backup's is in use");
    assert_eq!(b.settings.sound_profiles().unwrap(), a.settings.sound_profiles().unwrap());
    assert_eq!(b.plugins.kept(), kept, "the same order, being on and held, repos with their names, and stores");
    assert_eq!(b.settings.layer().overrides, a.settings.layer().overrides, "the enabled plugin's overrides are laid over the settings");
    assert!(!b.settings.layer().overrides.is_empty());
}

#[test]
fn a_plugin_kept_off_never_starts_on_a_restore() {
    let a = Device::new("backup-kept-off");
    a.serve(&[(FIXTURE, "", &["0.1.0"])]);
    nori_tasks::block_on(a.plugins.add_repo(REPO.into()));
    a.install(FIXTURE);
    a.plugins.turn(FIXTURE.into(), false);
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    let b = Device::new("backup-kept-off-here");
    b.serve(&[(FIXTURE, "", &["0.1.0"])]);
    b.restore(&file, "pw").unwrap();
    assert_eq!(b.plugins.installed().iter().map(|i| i.enabled).collect::<Vec<_>>(), [false]);
    let Device { _dir, settings, plugins, web } = b;
    drop((settings, plugins));
    nori_plugins::testing::marks_released(&_dir.join("plugins"));
    assert_eq!(*web.sent.lock().unwrap(), Vec::<String>::new(), "its start fetches");
}

#[test]
fn a_restore_puts_back_what_it_finds() {
    let a = set_up();
    let mut kept = a.plugins.kept();
    // Backed up at a version its repo no longer lists, one installed from a file, one its repo dropped.
    kept.plugins[0].version = "0.0.9".into();
    kept.plugins.push(KeptPlugin { repo: None, ..kept.plugins[0].clone() });
    kept.plugins.last_mut().unwrap().id = "fm.nori.sideloaded".into();
    kept.plugins.push(KeptPlugin { id: "fm.nori.dropped".into(), ..kept.plugins[1].clone() });
    let contents = Contents { settings: a.settings.backed_up_profiles().unwrap().values, sound_profiles: Vec::new(), plugins: kept, favorites: Vec::new(), certificates: Vec::new(), pictures: Vec::new(), paired: false };
    let file = seal::seal(Format::MessagePack, &contents.encode().unwrap(), "pw", CHEAP).unwrap();

    let b = Device::new("backup-found");
    b.serve(&[(FIXTURE, "", &["0.1.0"]), (SECOND, "second", &["0.1.0"])]);
    let got: Vec<(String, PluginReturn)> = b.restore(&file, "pw").unwrap().plugins.into_iter().map(|p| (p.id, p.outcome)).collect();
    let want = [(SECOND, PluginReturn::Other { version: "0.1.0".into() }), (FIXTURE, PluginReturn::AsKept), ("fm.nori.sideloaded", PluginReturn::FromFile), ("fm.nori.dropped", PluginReturn::Unavailable { reason: "The repository lists no compatible version of this plugin".into() })];
    assert_eq!(got, want.map(|(id, o)| (id.to_string(), o)));
    assert_eq!(b.plugins.installed().iter().map(|i| i.manifest.id.as_str()).collect::<Vec<_>>(), [SECOND, FIXTURE]);
}

#[test]
fn a_restore_keeps_the_repo_failure() {
    let device = Device::new("backup-repo-failure");
    device.serve(&[]);
    assert!(matches!(nori_tasks::block_on(device.plugins.add_repo(REPO.into())), nori_plugins::RepoAdd::Added { .. }));
    let kept = KeptPlugins {
        plugins: vec![KeptPlugin { id: FIXTURE.into(), version: "0.1.0".into(), repo: Some(REPO.into()), enabled: true, held: false, key: None, package: None, store: Default::default() }],
        repos: device.plugins.kept().repos,
    };
    let contents = Contents { settings: device.settings.backed_up_profiles().unwrap().values, sound_profiles: Vec::new(), plugins: kept, favorites: Vec::new(), certificates: Vec::new(), pictures: Vec::new(), paired: false };
    let file = seal::seal(Format::MessagePack, &contents.encode().unwrap(), "pw", CHEAP).unwrap();
    use nori_plugins::RepoProblem;
    for (status, problem) in [
        (401, RepoProblem::Authentication),
        (403, RepoProblem::Forbidden),
        (404, RepoProblem::NotFound),
        (429, RepoProblem::RateLimited),
        (503, RepoProblem::Server),
    ] {
        *device.web.index_status.lock().unwrap() = Some(status);
        let restored = device.restore(&file, "pw").unwrap();
        assert_eq!(restored.plugins[0].outcome, PluginReturn::Unavailable { reason: problem.to_string() });
    }
}

#[test]
fn a_failed_settings_write_rolls_back_the_restored_sound_profiles() {
    use nori_settings::settings_store::{LOOSE_SOUND, PLAYING_PROFILE};

    let a = set_up();
    a.keep_favorite("s1", "song", 1);
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let b = Device::new("backup-settings-failure");
    b.keep_sound_profile("Desk", "usb:old");
    b.settings.put(StoredPrefs { crossfade_sec: 9, profile_per_output: true, ..StoredPrefs::default() });
    b.settings.writer.flush();
    let before = b.settings.current().unwrap();
    let reopen = || Settings::new().open(&b._dir.join("nori.db").display().to_string()).unwrap();
    let db = b.settings.app_db().unwrap();
    db.lock().execute_batch(
        "INSERT INTO app_kv(key, value) VALUES('playingProfile', 'Desk'), ('looseSound', x'80');
         CREATE TRIGGER reject_setting BEFORE INSERT ON settings WHEN NEW.key = 'crossfadeSec'
         BEGIN SELECT RAISE(ABORT, 'disk error'); END"
    ).unwrap();
    let profiles = b.settings.sound_profiles().unwrap();
    assert_eq!(b.restore(&file, "pw"), Err(BackupError::Database));
    assert_eq!(b.settings.current().unwrap(), before);
    assert_eq!(b.settings.sound_profiles().unwrap(), profiles);
    assert_eq!(b.settings.app_value(PLAYING_PROFILE).as_deref(), Some("Desk"));
    assert_eq!(b.settings.app_blob(LOOSE_SOUND).as_deref(), Some(&[0x80][..]));
    assert!(b.favorites("s1").is_empty());
    assert!(b.web.gets.lock().unwrap().is_empty());

    db.lock().execute_batch("DROP TRIGGER reject_setting").unwrap();
    assert_eq!(reopen(), before);
    b.serve(&[]);
    b.restore(&file, "pw").unwrap();
    assert_eq!(reopen(), a.settings.current().unwrap());
    assert_eq!(b.settings.sound_profiles().unwrap(), a.settings.sound_profiles().unwrap());
    assert_eq!(b.settings.app_value(PLAYING_PROFILE), None);
    assert_eq!(b.settings.app_blob(LOOSE_SOUND), None);
    assert_eq!(b.favorites("s1"), ["song"]);
}

#[test]
fn a_restore_reports_unsaved_favorites() {
    let a = Device::new("backup-favorites-source");
    a.keep_favorite("music", "song", 1);
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let b = Device::new("backup-favorites-destination");
    b.settings.app_db().unwrap().lock().execute_batch(
        "CREATE TRIGGER reject_favorite BEFORE INSERT ON favorites_here BEGIN SELECT RAISE(ABORT, 'disk error'); END"
    ).unwrap();
    assert_eq!(b.restore(&file, "pw").unwrap().warning, Some(RestoreWarning::Favorites));
}

#[test]
fn a_profile_here_stays_in_use() {
    let a = set_up();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let b = Device::new("backup-here");
    b.serve(&[]);
    let mine = SavedServer { id: "h1".into(), url: "https://music.example".into(), user: "me".into(), password: "newer".into(), ..SavedServer::default() };
    b.settings.put(StoredPrefs { servers: vec![mine.clone()], active_server_id: "h1".into(), ..StoredPrefs::default() });
    let r = b.restore(&file, "pw").unwrap();
    assert_eq!((r.settings.prefs.servers, r.settings.prefs.active_server_id.as_str(), r.settings.server), (vec![mine], "h1", false));
    assert_eq!(r.settings.prefs.crossfade_sec, 4);
    assert_eq!(r.plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [SECOND, FIXTURE]);
    assert!(r.plugins.iter().all(|p| matches!(p.outcome, PluginReturn::Unavailable { .. })), "its repo lists nothing now");
}

/// A backup's group, and a playlist sealed here from its member, restored where the member's account is
/// signed in to already under another id: the group holds that profile, and the seal is that profile's.
#[test]
fn a_restored_group_holds_the_profile_here() {
    let a = Device::new("backup-group");
    let member = SavedServer { id: "s1".into(), url: "https://music.example".into(), user: "me".into(), ..SavedServer::default() };
    let group = SavedServer { id: "g1".into(), kind: nori_settings::settings::ServerKind::Group, members: vec!["s1".into()], ..SavedServer::default() };
    a.settings.put(StoredPrefs { servers: vec![member, group], active_server_id: "g1".into(), ..StoredPrefs::default() });
    let c = nori_db::open(&a._dir.join("nori.db").display().to_string(), "s1").unwrap();
    nori_db::favorites::keep(&c, &Favorite::playlist("p1".into(), 5)).unwrap();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    let b = Device::new("backup-group-here");
    b.serve(&[]);
    let mine = SavedServer { id: "h1".into(), url: "https://music.example".into(), user: "me".into(), ..SavedServer::default() };
    b.settings.put(StoredPrefs { servers: vec![mine], active_server_id: "h1".into(), ..StoredPrefs::default() });
    let prefs = b.restore(&file, "pw").unwrap().settings.prefs;
    let groups: Vec<(&str, &[String])> = prefs.servers.iter().filter(|s| s.is_group()).map(|s| (s.id.as_str(), s.members.as_slice())).collect();
    assert_eq!(groups, [("g1", &["h1".to_string()][..])]);
    assert_eq!(b.favorites("h1"), ["p1"]);
}

/// A backup from before pins were seals: its pinned playlists are sealed here, each under the profile it
/// is restored as, in their order.
#[test]
fn an_older_backups_pins_are_sealed_here() {
    let old = br#"{"settings":{
        "servers":{"s":"[{\"id\":\"s1\",\"url\":\"https://music.example\",\"user\":\"me\"}]"},
        "activeServerId":{"s":"s1"},
        "pinnedPlaylists":{"s":"p2\u001fs1\np1\u001fs1"}
    }}"#;
    let file = seal::seal(Format::Json, old, "pw", CHEAP).unwrap();

    let b = Device::new("backup-pins");
    b.serve(&[]);
    let mine = SavedServer { id: "h1".into(), url: "https://music.example".into(), user: "me".into(), ..SavedServer::default() };
    b.settings.put(StoredPrefs { servers: vec![mine], active_server_id: "h1".into(), ..StoredPrefs::default() });
    let r = b.restore(&file, "pw").unwrap();
    assert_eq!(r.warning, None);
    assert_eq!(b.favorites("h1"), ["p2", "p1"], "the first pinned leads");
}

/// A profile's client certificate comes back with it: the backup holds its file.
#[test]
fn a_client_certificate_comes_back() {
    let a = Device::new("backup-cert");
    let server = SavedServer { id: "s1".into(), url: "https://music.example".into(), client_cert: "s1-0a.p12".into(), client_cert_password: "pw".into(), ..SavedServer::default() };
    a.settings.put(StoredPrefs { servers: vec![server], active_server_id: "s1".into(), ..StoredPrefs::default() });
    std::fs::create_dir_all(a._dir.join("certs")).unwrap();
    std::fs::write(a._dir.join("certs/s1-0a.p12"), b"the p12").unwrap();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    let b = Device::new("backup-cert-here");
    b.serve(&[]);
    b.restore(&file, "pw").unwrap();
    assert_eq!(std::fs::read(b._dir.join("certs/s1-0a.p12")).unwrap(), b"the p12");
}

#[test]
fn a_profile_picture_shows_only_if_restored() {
    let a = Device::new("backup-picture");
    let server = nori_settings::settings::profile_with_picture(SavedServer { id: "s1".into(), url: "https://music.example".into(), ..SavedServer::default() }, "s1-0a.png".into());
    a.settings.put(StoredPrefs { servers: vec![server.clone()], active_server_id: "s1".into(), ..StoredPrefs::default() });
    nori_settings::pictures::keep_picture_file(&a._dir, "s1-0a.png", b"the png").unwrap();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    for (blocked, icon, name, bytes) in [
        (false, server.icon, server.own_picture.as_deref(), Some(&b"the png"[..])),
        (true, nori_settings::settings::ProfileIcon::Letter, None, None),
    ] {
        let b = Device::new("backup-picture-here");
        b.serve(&[]);
        let path = nori_settings::pictures::picture_path(&b._dir, "s1-0a.png").unwrap();
        if blocked {
            std::fs::create_dir_all(&path).unwrap();
        }
        let prefs = b.restore(&file, "pw").unwrap().settings.prefs;
        let s1 = prefs.servers.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!((s1.icon, s1.own_picture.as_deref()), (icon, name), "blocked: {blocked}");
        assert_eq!(std::fs::read(path).ok().as_deref(), bytes, "blocked: {blocked}");
    }
}

/// A backup's picture for a profile here that keeps its own isn't written: nothing shows it.
#[test]
fn a_picture_a_profile_here_replaces_isnt_written() {
    let a = Device::new("backup-picture-replaced");
    let backed = nori_settings::settings::profile_with_picture(SavedServer { id: "s1".into(), url: "https://music.example".into(), ..SavedServer::default() }, "s1-0a.png".into());
    a.settings.put(StoredPrefs { servers: vec![backed], active_server_id: "s1".into(), ..StoredPrefs::default() });
    nori_settings::pictures::keep_picture_file(&a._dir, "s1-0a.png", b"the png").unwrap();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    let b = Device::new("backup-picture-replaced-here");
    b.serve(&[]);
    let here = nori_settings::settings::profile_with_picture(SavedServer { id: "s1".into(), url: "https://music.example".into(), ..SavedServer::default() }, "s1-0b.png".into());
    b.settings.put(StoredPrefs { servers: vec![here], active_server_id: "s1".into(), ..StoredPrefs::default() });
    let prefs = b.restore(&file, "pw").unwrap().settings.prefs;
    assert_eq!(prefs.servers.iter().find(|s| s.id == "s1").and_then(|s| s.own_picture.clone()).as_deref(), Some("s1-0b.png"));
    assert!(!nori_settings::pictures::picture_path(&b._dir, "s1-0a.png").unwrap().exists());
}

#[test]
fn a_backup_that_cant_be_opened_changes_nothing() {
    let a = set_up();
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let b = Device::new("backup-refused");
    b.serve(&[(FIXTURE, "", &["0.1.0"]), (SECOND, "second", &["0.1.0"])]);
    b.settings.put(StoredPrefs { crossfade_sec: 9, ..StoredPrefs::default() });
    b.keep_sound_profile("Car", "bt:car");
    let profiles = b.settings.sound_profiles().unwrap();
    let before = b.settings.current().unwrap();
    let mut tampered = file.clone();
    let at = tampered.len() / 2;
    tampered[at] ^= 4;
    let (_, mut extra) = seal::open(&file, "pw").unwrap();
    extra.push(0);
    for (bytes, password, error) in [
        (file.as_slice(), "Pw", BackupError::WrongPassword),
        (&tampered, "pw", BackupError::Damaged),
        (&seal::seal(Format::Json, br#"{"settings":null}"#, "pw", CHEAP).unwrap(), "pw", BackupError::Damaged),
        (&seal::seal(Format::MessagePack, &extra, "pw", CHEAP).unwrap(), "pw", BackupError::Damaged),
        (br#"{"settings": {}}"#, "pw", BackupError::NotABackup),
    ] {
        assert_eq!(b.restore(bytes, password), Err(error));
        assert_eq!(b.settings.current().unwrap(), before);
        assert_eq!(b.settings.sound_profiles().unwrap(), profiles);
        assert!(b.plugins.installed().is_empty());
        assert!(b.web.gets.lock().unwrap().is_empty());
    }
    assert_eq!(make_at(&a.settings, &a.plugins, "", CHEAP), Err(BackupError::NoPassword));
}

/// The favorites kept on a device come back under their profile, beside those here; a backup's profile
/// that is one here takes them as that one.
#[test]
fn favorites_kept_here_come_back() {
    let a = set_up();
    let other = SavedServer { id: "s2".into(), url: "https://other.example".into(), user: "me".into(), ..SavedServer::default() };
    a.settings.put(StoredPrefs { servers: [a.settings.current().unwrap().servers, vec![other]].concat(), ..a.settings.current().unwrap() });
    a.keep_favorite("s1", "yt-1", 2);
    a.keep_favorite("s1", "yt-2", 1);
    a.keep_favorite("s2", "sc-1", 3);
    let file = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();

    let b = Device::new("backup-favorites");
    b.serve(&[]);
    let mine = SavedServer { id: "h1".into(), url: "https://music.example".into(), user: "me".into(), ..SavedServer::default() };
    b.settings.put(StoredPrefs { servers: vec![mine], active_server_id: "h1".into(), ..StoredPrefs::default() });
    b.keep_favorite("h1", "here-1", 9);
    b.restore(&file, "pw").unwrap();
    assert_eq!(b.favorites("h1"), ["here-1", "yt-1", "yt-2"], "the backup's s1 is h1 here");
    assert_eq!(b.favorites("s2"), ["sc-1"]);
    assert!(b.favorites("s1").is_empty());
}

/// Old JSON backups embedded a JSON sound string, a record per favorite and base64 plugin values.
#[test]
fn old_records_survive_restore_and_a_new_backup() {
    let old = br#"{
        "settings":{"servers":{"s":"[{\"id\":\"s1\",\"password\":\"password\"}]"},"activeServerId":{"s":"s1"}},
        "sound_profiles":[{"name":"Broken","json":"{","outputs":[]},
                          {"name":"Desk","json":"{\"mono\":true,\"eqPreampDb\":-2.5}","outputs":["usb:dac"]}],
        "favorites":[
            {"profile":"s1","kind":"song","id":"song","record":{"title":"Song","size":18446744073709551615},"sealed_ms":7},
            {"profile":"s1","kind":"playlist","id":"list","record":null,"sealed_ms":6}
        ],
        "plugins":{"plugins":[{"id":"fm.nori.test","version":"1","enabled":false,"store":{"bytes":"AP+A"}}]},
        "certificates":[["s1-0a.p12",[0,255,128]]]
    }"#;
    let imported = legacy(old).unwrap();
    let packed = imported.encode().unwrap();
    let contents = Contents::decode(&packed).unwrap();
    assert_eq!(contents.plugins.plugins[0].store["bytes"], [0, 255, 128]);
    assert_eq!(contents.certificates[0].1, [0, 255, 128]);
    assert_eq!(packed.windows(5).filter(|w| *w == [0xc4, 3, 0, 255, 128]).count(), 2, "both values use MessagePack binary");

    let device = Device::new("backup-old-records");
    let file = seal::seal(Format::Json, old, "pw", CHEAP).unwrap();
    device.restore(&file, "pw").unwrap();
    let file = make_at(&device.settings, &device.plugins, "pw", CHEAP).unwrap();
    let (format, data) = seal::open(&file, "pw").unwrap();
    assert_eq!(format, Format::MessagePack);
    let saved: Contents = nori_pack::from_slice(&data).unwrap();
    assert!(matches!(saved.settings["servers"], PrefValue::Record { .. }));
    assert_eq!(load(&saved.settings).servers[0].password, "password");
    assert_eq!(saved.sound_profiles.len(), 1, "only the unreadable preset was skipped");
    let profile = &saved.sound_profiles[0];
    assert_eq!((profile.name.as_str(), profile.sound.mono, profile.sound.eq_preamp_db), ("Desk", true, Some(-2.5)));
    assert_eq!(profile.outputs, ["usb:dac"]);
    let song = saved.favorites[0].1.record::<nori_model::Song>().unwrap();
    assert_eq!((song.title.as_str(), song.size), ("Song", u64::MAX));
    assert_eq!(saved.favorites[1], ("s1".into(), Favorite::playlist("list".into(), 6)));
}

/// A backup made before favorites were kept here still restores.
#[test]
fn a_backup_without_favorites_restores() {
    // Keep the older payload independent of the current backup and settings writers.
    let contents = br#"{
        "settings": {
            "servers": {"s":"[{\"id\":\"s1\",\"url\":\"https://music.example\"}]"},
            "activeServerId": {"s":"s1"},
            "crossfadeSec": {"i":4}
        },
        "sound_profiles": [],
        "plugins": {"plugins":[], "repos":[]}
    }"#;
    let file = seal::seal(Format::Json, contents, "pw", CHEAP).unwrap();
    let b = Device::new("backup-before-favorites");
    b.serve(&[]);
    let r = b.restore(&file, "pw").unwrap();
    assert_eq!(r.settings.prefs.crossfade_sec, 4);
    assert_eq!(r.settings.prefs.active_server_id, "s1");
    assert!(b.favorites("s1").is_empty());
}

/// Pairs `settings`' device as the first of a group, through an in-memory sync server, both devices saying yes.
fn pair(settings: Arc<Settings>) {
    use nori_sync::{hub::Hub, Admitting, Here, JoinStep, Joining, Plays};
    use std::time::Duration;
    let hub = Hub::new(0);
    let here = Here { kind: Default::default(), plays: Plays::Servers, copied: Vec::new(), plugins: Vec::new() };
    let (new, old) = (hub.link(), hub.link());
    let mut joining = Joining::start(Some(&new), "https://sync.example".into(), "Mac".into(), &here, None, Duration::ZERO, 0);
    let link = new.heard().into_iter().find_map(|h| match joining.heard(&new, h, Duration::ZERO) {
        Some(JoinStep::Code { link, .. }) => Some(link),
        _ => None,
    });
    let mut admitting = Admitting::read(&link.unwrap(), "Pixel".into(), None).unwrap();
    admitting.check(&old);
    let mut joined = false;
    loop {
        let (to_new, to_old) = (new.heard(), old.heard());
        if to_new.is_empty() && to_old.is_empty() {
            break;
        }
        for h in to_new {
            if let Some(JoinStep::Confirm { .. }) = joining.heard(&new, h, Duration::ZERO) {
                joined = joining.accept(&new);
            }
        }
        for h in to_old {
            admitting.heard(&old, h, None, &[]);
        }
    }
    assert!(joined && admitting.accepted());
    admitting.admit_first(&old, true, settings.clone(), &[], &here, 0).unwrap();
    settings.writer.flush();
}

#[test]
fn a_backup_never_holds_the_pairing_and_a_restore_says_so() {
    let a = Device::new("backup-paired");
    let plain = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    pair(a.settings.clone());
    a.settings.keep_app_record("syncAuth", "34567-89ABC");
    #[derive(Deserialize)]
    struct Kept { group: Group }
    #[derive(Deserialize)]
    struct Group { key: String }
    let bytes = a.settings.app_blob("syncGroup").expect("kept beside the profiles");
    let key = nori_pack::from_slice::<Kept>(&bytes).unwrap().group.key;
    let paired = make_at(&a.settings, &a.plugins, "pw", CHEAP).unwrap();
    let (_, contents) = seal::open(&paired, "pw").unwrap();
    for secret in [key.as_bytes(), b"syncGroup", b"syncAuth", b"34567-89ABC"] {
        assert!(!contents.windows(secret.len()).any(|bytes| bytes == secret), "no key, group or server auth");
    }

    let b = Device::new("backup-paired-restored");
    let restored = b.restore(&paired, "pw").unwrap();
    assert!(restored.pairing_not_restored);
    assert!(!nori_sync::paired(&b.settings));
    assert!(!b.restore(&plain, "pw").unwrap().pairing_not_restored, "a device that was not paired");
    pair(b.settings.clone());
    let own = b.settings.app_blob("syncGroup").unwrap();
    let mut legacy = Contents::decode(&contents).unwrap();
    legacy.settings.insert("syncServer".into(), PrefValue::Text { v: "https://sync.norifm.com/".into() });
    let file = seal::seal(Format::MessagePack, &legacy.encode().unwrap(), "pw", CHEAP).unwrap();
    let restored = b.restore(&file, "pw").unwrap();
    assert!(!restored.pairing_not_restored, "this device's own pairing stays");
    assert_eq!(b.settings.app_blob("syncGroup").unwrap(), own);
    assert_eq!(restored.settings.prefs.sync_server.as_deref(), Some(nori_sync::NORI_SERVER));
    assert_eq!(b.settings.backed_up_profiles().unwrap().values["syncServer"], PrefValue::Text { v: nori_sync::NORI_SERVER.into() });
}
