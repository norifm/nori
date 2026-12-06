//! Navidrome's playlist routes (`/api/playlist`): which playlists have rules and what the account may do
//! with them, and a smart playlist read, made, changed and deleted.

use std::collections::BTreeMap;

use nori_library::smart::rules::Rules;
use nori_model::{Playlist, Smart};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::native::User;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::{HttpMethod, NetError, SmartRefusal};

/// The key beside `subsonic-response` in a kept `getPlaylists` answer: each smart playlist's [`Smart`], by
/// id. The kept answer carries them so a page read again from it, offline too, has them.
const MARKS: &str = "nori-smart";

/// A playlist of Navidrome's list, or read alone.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    name: String,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    public: bool,
    #[serde(default)]
    owner_id: String,
    #[serde(default)]
    owner_name: String,
    /// Null on a playlist that is not smart.
    rules: Option<Value>,
    /// Null until its songs are first read, and after its rules change.
    evaluated_at: Option<String>,
}

impl Record {
    /// What `me` may do with it, when it has rules.
    fn smart(&self, me: &User) -> Option<Smart> {
        self.rules.as_ref()?;
        let mine = self.owner_id == me.id;
        Some(Smart { editable: mine || me.is_admin, unread: !mine && self.evaluated_at.is_none() })
    }

    /// The record for the editor, as `me` sees it; missing where it has no rules.
    fn open(self, me: &User) -> NetResult<SmartRecord> {
        let missing = || NetError::Smart { refusal: SmartRefusal::Missing };
        let smart = self.smart(me).ok_or_else(missing)?;
        let rules = Rules::from_value(self.rules.as_ref().ok_or_else(missing)?)?;
        Ok(SmartRecord { id: self.id, name: self.name, comment: self.comment, public: self.public, owner: self.owner_name, rules_json: rules.to_json(), smart })
    }
}

/// A smart playlist as Navidrome keeps it, for the editor and the read-only view.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartRecord {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub public: bool,
    /// The owner's name.
    pub owner: String,
    /// Its rules as [`Rules::to_json`] writes them.
    pub rules_json: String,
    pub smart: Smart,
}

/// What of a smart playlist changes: only what is set is sent.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartChange {
    pub name: Option<String>,
    pub comment: Option<String>,
    pub public: Option<bool>,
    /// New rules, as [`Rules::to_json`] writes them. Rules sent make the next read evaluate them again,
    /// the same ones or not.
    pub rules_json: Option<String>,
}

/// `body`, a `getPlaylists` answer, with `marks` beside it.
pub(super) fn with_marks(body: &[u8], marks: BTreeMap<String, Smart>) -> NetResult<Vec<u8>> {
    let parse = |e: serde_json::Error| NetError::Parse { reason: e.to_string() };
    let mut answer: Value = serde_json::from_slice(body).map_err(parse)?;
    answer[MARKS] = serde_json::to_value(marks).map_err(parse)?;
    serde_json::to_vec(&answer).map_err(parse)
}

/// Lays the marks `body`, a kept `getPlaylists` answer, carries on `playlists`.
pub(super) fn marked(playlists: &mut [Playlist], body: &[u8]) -> NetResult<()> {
    #[derive(Deserialize, Default)]
    struct Kept {
        #[serde(rename = "nori-smart", default)]
        marks: BTreeMap<String, Smart>,
    }
    let Kept { marks } = serde_json::from_slice(body).map_err(|e| NetError::Parse { reason: e.to_string() })?;
    for p in playlists {
        p.smart = marks.get(&p.id).copied();
    }
    Ok(())
}

/// What a refusal of Navidrome's playlist routes means for a smart playlist call.
fn refused(e: NetError) -> NetError {
    let refusal = match e {
        NetError::Http { status: 401 } => SmartRefusal::SignedOut,
        NetError::Http { status: 403 } => SmartRefusal::NotAllowed,
        NetError::Http { status: 404 } => SmartRefusal::Missing,
        NetError::Http { status: 422 } => SmartRefusal::Rules,
        e => return e,
    };
    NetError::Smart { refusal }
}

fn unavailable() -> NetError {
    NetError::Smart { refusal: SmartRefusal::Unavailable }
}

fn answer<T: for<'a> Deserialize<'a>>(body: &[u8]) -> NetResult<T> {
    serde_json::from_slice(body).map_err(|e| NetError::Parse { reason: e.to_string() })
}

/// The path of playlist `id`.
fn route(id: &str) -> String {
    let mut path = String::from("/api/playlist/");
    crate::api::encode(&mut path, id);
    path
}

impl Client {
    /// `getPlaylists`' answer, with Navidrome's marks of the smart playlists among them when the profile logs
    /// in to it. A server that does not answer its own API, a proxy that lets only `/rest` through, or a
    /// password it no longer takes leaves the playlists unmarked, and listed all the same.
    pub(super) async fn subsonic_playlists(&self) -> NetResult<Vec<u8>> {
        let body = self.fetch("getPlaylists", Vec::new()).await?;
        // The answer names the server, which says whether it has the API.
        self.core.heard_from_server(super::wire::parse(&body)?.kind());
        if !self.core.rules().edits_rules {
            return Ok(body);
        }
        match self.smart_marks().await {
            Ok(marks) => with_marks(&body, marks),
            Err(_) => Ok(body),
        }
    }

    /// `body`, a `getPlaylist` answer for playlist `id`, with its mark beside it when it is a smart one, from
    /// the kept list of playlists (asked when none is kept). Without the mark, or without the API, the
    /// playlist is read all the same.
    pub(super) async fn subsonic_playlist(&self, id: &str, body: Vec<u8>) -> NetResult<Vec<u8>> {
        self.core.heard_from_server(super::wire::parse(&body)?.kind());
        if !self.core.rules().edits_rules {
            return Ok(body);
        }
        let Ok(Some(Page::Playlists { v })) = self.cached_or_fetched(Read::PlaylistList).await else { return Ok(body) };
        match v.iter().find(|p| p.id == id).and_then(|p| p.smart) {
            Some(mark) => with_marks(&body, BTreeMap::from([(id.to_string(), mark)])),
            None => Ok(body),
        }
    }

    /// Each smart playlist in Navidrome's list, by id, as the signed-in user sees it.
    async fn smart_marks(&self) -> NetResult<BTreeMap<String, Smart>> {
        let me = self.native_user().await?;
        let listed: Vec<Record> = answer(&self.native(HttpMethod::Get, "/api/playlist", None).await?)?;
        Ok(listed.iter().filter_map(|r| Some((r.id.clone(), r.smart(&me)?))).collect())
    }

    /// The user smart playlist calls act as: the profile logs in to Navidrome with a password.
    async fn smart_user(&self) -> NetResult<User> {
        if !self.core.rules().edits_rules {
            return Err(unavailable());
        }
        self.native_user().await.map_err(refused)
    }

    /// One call to the playlist routes, its refusals named ([`SmartRefusal`]).
    async fn smart_call(&self, method: HttpMethod, path: &str, json: Option<&Value>) -> NetResult<Vec<u8>> {
        self.native(method, path, json.map(Value::to_string).as_deref()).await.map_err(refused)
    }

    /// The playlist pages show it: a write changed what they list.
    fn playlists_changed(&self) -> NetResult<()> {
        for prefix in crate::cache_policy::PLAYLIST_PAGES {
            self.core.cache_stale(prefix)?;
        }
        Ok(())
    }
}

/// `rules_json` as the rules to send, if the server takes them.
fn rules_sent(rules_json: &str) -> NetResult<Value> {
    let rules = Rules::from_json(rules_json)?;
    rules.check()?;
    Ok(rules.to_value())
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Smart playlist `id` as Navidrome keeps it. Reading it does not evaluate it: its songs are the
    /// playlist page's, read as any playlist's. Missing when it has no rules.
    pub async fn smart_open(&self, id: String) -> NetResult<SmartRecord> {
        let me = self.smart_user().await?;
        answer::<Record>(&self.smart_call(HttpMethod::Get, &route(&id), None).await?)?.open(&me)
    }

    /// Makes a smart playlist owned by the signed-in user from `rules_json`, and returns its id. It fails
    /// offline; nothing is kept to send later, since the list shows only what the server took.
    pub async fn smart_create(&self, name: String, comment: String, public: bool, rules_json: String) -> NetResult<String> {
        let rules = rules_sent(&rules_json)?;
        self.smart_user().await?;
        let body = json!({ "name": name, "comment": comment, "public": public, "rules": rules });
        #[derive(Deserialize)]
        struct Made {
            id: String,
        }
        let Made { id } = answer(&self.smart_call(HttpMethod::Post, "/api/playlist", Some(&body)).await?)?;
        self.playlists_changed()?;
        Ok(id)
    }

    /// Changes smart playlist `id`: only what `change` sets is sent. Returns it as it is then.
    pub async fn smart_update(&self, id: String, change: SmartChange) -> NetResult<SmartRecord> {
        let mut body = Map::new();
        if let Some(name) = change.name {
            body.insert("name".into(), name.into());
        }
        if let Some(comment) = change.comment {
            body.insert("comment".into(), comment.into());
        }
        if let Some(public) = change.public {
            body.insert("public".into(), public.into());
        }
        if let Some(rules_json) = change.rules_json {
            body.insert("rules".into(), rules_sent(&rules_json)?);
        }
        let me = self.smart_user().await?;
        let record: Record = answer(&self.smart_call(HttpMethod::Put, &route(&id), Some(&Value::Object(body))).await?)?;
        self.playlists_changed()?;
        record.open(&me)
    }

    /// Deletes smart playlist `id`.
    pub async fn smart_delete(&self, id: String) -> NetResult<()> {
        self.smart_user().await?;
        self.smart_call(HttpMethod::Delete, &route(&id), None).await?;
        self.playlists_changed()
    }
}
