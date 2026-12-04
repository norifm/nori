//! Moving profiles while another app (the terminal beside the desktop) changes them in the same database.

use nori_core::settings::{ProfilePlace, SavedServer, ServerKind, StoredPrefs};
use nori_core::settings_store::Settings;

fn profile(id: &str) -> SavedServer {
    SavedServer { id: id.into(), url: format!("https://{id}.example"), ..SavedServer::default() }
}

/// Two apps over one data directory, each with the profiles it read: group g of m, and x.
fn two_apps(dir: &nori_testdir::TempDir) -> (std::sync::Arc<Settings>, std::sync::Arc<Settings>) {
    let path = nori_host::db_path(dir.path());
    let (desktop, terminal) = (Settings::new(), Settings::new());
    desktop.open(&path).unwrap();
    let g = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["m".into()], ..SavedServer::default() };
    desktop.put(StoredPrefs { servers: vec![g, profile("m"), profile("x")], active_server_id: "x".into(), ..StoredPrefs::default() });
    desktop.writer.flush();
    terminal.open(&path).unwrap();
    (desktop, terminal)
}

fn saved(dir: &nori_testdir::TempDir) -> Vec<SavedServer> {
    Settings::new().open(&nori_host::db_path(dir.path())).unwrap().servers
}

#[test]
fn a_move_keeps_a_profile_and_password_the_other_app_saved() {
    let dir = nori_testdir::TempDir::new("moves-other-app");
    let (desktop, terminal) = two_apps(&dir);
    nori_host::server_given(&desktop, &nori_host::GivenServer { url: "https://new.example".into(), user: "ada".into(), password: "pw".into() });
    nori_host::server_given(&desktop, &nori_host::GivenServer { url: "https://m.example".into(), user: String::new(), password: "secret".into() });
    assert_eq!(nori_host::profile_placed(&terminal, "x", ProfilePlace::Group { group: "g".into() }, &[]).unwrap(), Some(false));
    let servers = saved(&dir);
    assert!(servers.iter().any(|s| s.url == "https://new.example"), "the desktop's new profile stays");
    assert_eq!(servers.iter().find(|s| s.id == "m").unwrap().password, "secret", "and the password it saved");
    assert_eq!(servers.iter().find(|s| s.id == "g").unwrap().members, ["m", "x"]);
}

#[test]
fn a_group_the_other_app_filled_isnt_removed() {
    let dir = nori_testdir::TempDir::new("moves-filled-group");
    let (desktop, terminal) = two_apps(&dir);
    nori_host::member_added(&desktop, "g", "x");
    // The terminal asked about g as it read it: m its only member.
    assert_eq!(nori_host::profile_placed(&terminal, "m", ProfilePlace::Alone, &["g".into()]).unwrap(), None, "asked again");
    let servers = saved(&dir);
    assert_eq!(servers.iter().find(|s| s.id == "g").map(|g| g.members.clone()), Some(vec!["m".into(), "x".into()]));
}
