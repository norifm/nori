//! Navidrome 0.65.0's requests and answers for smart playlists, recorded from its native API
//! (`/auth/login`, `/api/playlist`) and Subsonic's `getPlaylists`, with ids, tokens, times and image hashes
//! replaced by stable ones. A renewed token is named for the answer that carried it. The listener is not an
//! admin; the admin owns the public and private playlists the listener did not make.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{json, Value};

use super::wire::{self, Parser};
use crate::cache_policy::Page;

#[derive(Deserialize)]
pub(crate) struct Fixture {
    pub(crate) request: Request,
    pub(crate) response: Answer,
}

#[derive(Deserialize)]
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: HashMap<String, String>,
    #[serde(default)]
    pub(crate) body: Value,
}

#[derive(Deserialize)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body: Value,
}

impl Answer {
    fn renewed(&self) -> Option<&str> {
        self.headers.get("x-nd-authorization").map(String::as_str)
    }
}

/// A native playlist record.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    name: String,
    comment: String,
    public: bool,
    owner_id: String,
    owner_name: String,
    song_count: u32,
    /// Seconds, with a fraction.
    duration: f64,
    created_at: String,
    updated_at: String,
    /// Null on a playlist that is not smart.
    rules: Option<Value>,
    evaluated_at: Option<String>,
}

fn load(text: &str) -> Fixture {
    serde_json::from_str(text).unwrap()
}

fn record(body: &Value) -> Record {
    Record::deserialize(body).unwrap()
}

fn records(f: &Fixture) -> Vec<Record> {
    let v = Vec::<Record>::deserialize(&f.response.body).unwrap();
    assert_eq!(f.response.headers["x-total-count"], v.len().to_string());
    v
}

pub(crate) fn login() -> Fixture {
    load(include_str!("native-login.json"))
}

pub(crate) fn create() -> Fixture {
    load(include_str!("native-create.json"))
}

pub(crate) fn get() -> Fixture {
    load(include_str!("native-get.json"))
}

pub(crate) fn list() -> Fixture {
    load(include_str!("native-list.json"))
}

pub(crate) fn list_admin() -> Fixture {
    load(include_str!("native-list-admin.json"))
}

/// Subsonic's `getPlaylists`, the same four playlists the listener's native list has.
pub(crate) fn subsonic_playlists() -> Fixture {
    load(include_str!("subsonic-playlists.json"))
}

pub(crate) fn get_hidden() -> Fixture {
    load(include_str!("native-get-hidden.json"))
}

pub(crate) fn update_partial() -> Fixture {
    load(include_str!("native-update-partial.json"))
}

pub(crate) fn update_rules() -> Fixture {
    load(include_str!("native-update-rules.json"))
}

pub(crate) fn invalid_expression() -> Fixture {
    load(include_str!("native-invalid-expression.json"))
}

pub(crate) fn delete() -> Fixture {
    load(include_str!("native-delete.json"))
}

pub(crate) fn unauthorized() -> Fixture {
    load(include_str!("native-unauthorized.json"))
}

/// The recorded session's requests after its login, in order.
pub(crate) fn session() -> [Fixture; 8] {
    [create(), get(), list(), get_hidden(), update_partial(), update_rules(), invalid_expression(), delete()]
}

#[test]
fn each_request_carries_the_token_the_answer_before_it_renewed() {
    let login = login();
    assert_eq!((login.request.method.as_str(), login.request.path.as_str(), login.response.status), ("POST", "/auth/login", 200));
    assert_eq!(login.request.body, json!({ "username": "nori-fixture", "password": "nori-fixture" }));
    assert_eq!((&login.response.body["id"], &login.response.body["isAdmin"]), (&json!("user-listener"), &json!(false)));
    let mut token = login.response.body["token"].as_str().unwrap().to_string();

    for f in session() {
        let at = format!("{} {}", f.request.method, f.request.path);
        assert_eq!(f.request.headers["x-nd-authorization"], format!("Bearer {token}"), "{at}");
        // The answer's header is the bare token; errors renew it too.
        let renewed = f.response.renewed().unwrap_or_else(|| panic!("{at}: no renewed token"));
        assert!(!renewed.starts_with("Bearer ") && renewed != token, "{at}");
        token = renewed.to_string();
    }
}

#[test]
fn a_smart_playlist_is_created_read_changed_and_deleted() {
    let (create, get) = (create(), get());
    assert_eq!((create.request.method.as_str(), create.request.path.as_str(), create.response.status), ("POST", "/api/playlist", 200));
    // Creating answers the id alone.
    assert_eq!(create.response.body, json!({ "id": "pl-own-smart" }));

    let made = record(&get.response.body);
    assert_eq!(get.request.path, "/api/playlist/pl-own-smart");
    assert_eq!((made.id.as_str(), made.name.as_str(), made.comment.as_str(), made.public), ("pl-own-smart", "Fixture own smart", "recorded", false));
    assert_eq!((made.owner_id.as_str(), made.owner_name.as_str(), made.song_count, made.duration), ("user-listener", "nori-fixture", 5, 775.11));
    assert_eq!(made.rules.as_ref(), Some(&create.request.body["rules"]));
    assert!(made.evaluated_at.is_some());

    // A PUT changes what it names and answers the whole record.
    let partial = update_partial();
    assert_eq!((partial.request.method.as_str(), &partial.request.body), ("PUT", &json!({ "name": "Fixture renamed smart", "public": true })));
    let renamed = record(&partial.response.body);
    assert_eq!((renamed.name.as_str(), renamed.public, renamed.comment.as_str()), ("Fixture renamed smart", true, "recorded"));
    assert_eq!((&renamed.rules, &renamed.evaluated_at, &renamed.created_at), (&made.rules, &made.evaluated_at, &made.created_at));
    assert!(renamed.updated_at > made.updated_at);

    // New rules wait for the next read: no evaluation time, and the old count until then.
    let ruled = update_rules();
    let changed = record(&ruled.response.body);
    assert_eq!(changed.rules.as_ref(), Some(&ruled.request.body["rules"]));
    assert_eq!((changed.evaluated_at, changed.song_count), (None, made.song_count));

    let delete = delete();
    assert_eq!((delete.request.method.as_str(), delete.request.path.as_str()), ("DELETE", "/api/playlist/pl-own-smart"));
    assert_eq!((delete.response.status, delete.response.body), (200, json!({})));
}

#[test]
fn the_list_hides_another_users_private_playlist_from_all_but_an_admin() {
    let listener = records(&list());
    let admin = records(&list_admin());
    let ids = |v: &[Record]| v.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&listener), ["pl-public-smart", "pl-public-list", "pl-own-list", "pl-own-smart"]);
    assert_eq!(ids(&admin), ["pl-public-smart", "pl-private-smart", "pl-public-list", "pl-own-list", "pl-own-smart"]);
    let smart: Vec<_> = listener.iter().filter(|p| p.rules.is_some()).map(|p| (p.id.as_str(), p.owner_id.as_str(), p.public)).collect();
    assert_eq!(smart, [("pl-public-smart", "user-admin", true), ("pl-own-smart", "user-listener", false)]);
    assert_eq!(listener[0].rules, Some(json!({ "all": [{ "is": { "genre": "Test" } }], "sort": "title", "limit": 3 })));
}

#[test]
fn refusals_name_an_error() {
    let unauthorized = unauthorized();
    assert_eq!((unauthorized.response.status, &unauthorized.response.body, unauthorized.response.renewed()), (401, &json!({ "error": "Not authenticated" }), None));
    let hidden = get_hidden();
    assert_eq!((hidden.response.status, hidden.response.body), (404, json!({ "error": "Playlist(id:pl-private-smart) not found" })));
    // An unknown operator (Navidrome's "invalid expression key") is not named in the answer.
    let invalid = invalid_expression();
    assert_eq!(invalid.request.body["rules"], json!({ "all": [{ "sounds": { "title": "Song" } }] }));
    assert_eq!((invalid.response.status, invalid.response.body), (422, json!({ "error": "Invalid request payload" })));
}

#[test]
fn subsonic_marks_smart_and_others_playlists_read_only() {
    let f = subsonic_playlists();
    assert!(f.request.path.starts_with("/rest/getPlaylists?"));
    let body = serde_json::to_vec(&f.response.body).unwrap();
    let Page::Playlists { v } = wire::page(Parser::Playlists, wire::parse(&body).unwrap()).unwrap() else { panic!("not playlists") };
    let read: Vec<_> = v.iter().map(|p| (p.id.as_str(), p.owner.as_deref().unwrap(), p.read_only, p.public)).collect();
    assert_eq!(
        read,
        [
            ("pl-own-list", "nori-fixture", false, false),
            ("pl-own-smart", "nori-fixture", true, false),
            ("pl-public-list", "admin", true, true),
            ("pl-public-smart", "admin", true, true),
        ]
    );
    // Only a smart playlist has `validUntil`: its evaluation plus its refresh delay (1d12h, and 5 s by default).
    let raw = f.response.body["subsonic-response"]["playlists"]["playlist"].as_array().unwrap();
    let valid: Vec<_> = raw.iter().map(|p| p["validUntil"].as_str()).collect();
    assert_eq!(valid, [None, Some("2026-01-02T12:00:03.123456789Z"), None, Some("2026-01-01T00:00:08.123456789Z")]);
}
