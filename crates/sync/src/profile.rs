//! A profile as it travels between a group's devices: what goes, what stays on each device, and whose
//! sign-in goes where.

use nori_remote::wire::DeviceKind;
use nori_settings::settings::{server_from, server_json, SavedServer, ServerKind, SERVER_KEYS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Whether a provider's sign-in may go to another device. A plugin that says nothing is
/// [`SignInCopy::EachDevice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SignInCopy {
    /// The same sign-in works on every device (a server's user and password).
    Copied,
    /// Each device signs in itself, to the same account (a session the service keeps replacing).
    #[default]
    EachDevice,
}

/// The profiles a device can play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Plays {
    /// A server's only (a browser).
    Servers,
    /// A server's and a plugin's.
    ServersAndPlugins,
}

impl Plays {
    pub fn plays(self, kind: &ServerKind) -> bool {
        matches!((self, kind), (_, ServerKind::Subsonic) | (Plays::ServersAndPlugins, ServerKind::Plugin { .. } | ServerKind::Group | ServerKind::Local))
    }
}

/// A plugin a profile needs, as a device that has it installed knows it: a device without it installs
/// it from `repo`, only a version signed by `key` once one was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NeededPlugin {
    pub id: String,
    /// None when it was installed from a file, which no other device can fetch.
    pub repo: Option<String>,
    pub key: Option<String>,
}

/// What this device brings to profile sync; the client builds it from its providers and plugins.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Here {
    /// What this device is, for its icon on the others.
    pub kind: DeviceKind,
    pub plays: Plays,
    /// The kinds (`ServerKind::id`) whose sign-in is [`SignInCopy::Copied`] by their provider's word.
    pub copied: Vec<String>,
    /// The plugins installed here.
    pub plugins: Vec<NeededPlugin>,
}

impl Here {
    /// Whether this device sends `kind`'s sign-in: it plays the kind and its provider lets it go.
    fn sends_sign_in(&self, kind: &ServerKind) -> bool {
        !matches!(kind, ServerKind::Local | ServerKind::Group)
            && self.plays.plays(kind) && self.copied.iter().any(|k| k == kind.id())
    }

    /// The plugin `kind` needs, as installed here.
    pub(crate) fn plugin(&self, kind: &ServerKind) -> Option<NeededPlugin> {
        let ServerKind::Plugin { id } = kind else { return None };
        self.plugins.iter().find(|p| p.id == *id).cloned()
    }
}

/// One version of a profile, or of the group's choice: a counter every device moves past the highest it
/// has seen, then the device that made it, only to settle a tie. Never a wall clock.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub(crate) struct Stamp {
    pub n: u64,
    pub by: String,
}

/// How many versions a profile remembers it was made over.
const BASES: usize = 32;

/// What stays on each device: its own id for the profile, its client certificate and folders (files there), how
/// it reaches the network (its proxy, Wi-Fi only), and its answers to Sync this profile and to which
/// devices use its address.
const LOCAL: [&str; 8] = ["id", "clientCert", "clientCertPassword", "syncOff", "folders", "proxy", "wifiOnly", "ownAddress"];
/// Where the server is. It travels, unless this device has addresses of its own
/// ([`SavedServer::own_address`]).
const ADDRESS: [&str; 2] = ["url", "altUrl"];
/// The sign-in, sent only where it may go: without it, the account's name stays behind too, so a device
/// that has not signed in shows none.
const SIGN_IN: [&str; 3] = ["user", "password", "apiKey"];

/// One profile as it travels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Shared {
    /// Its sync identity, the same on every device and apart from each device's own id for it.
    pub id: String,
    pub stamp: Stamp,
    /// The versions this one was made over, the latest first: a change made over the version a device
    /// holds lays over it; two made over one version are a conflict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base: Vec<Stamp>,
    /// The version whose address was given to all devices: one that has addresses of its own takes it
    /// the first time it hears of it, and any other change leaves its own alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<Stamp>,
    /// The profile as the list stores it, without [`LOCAL`]; with its sign-in only where it may go. A
    /// newer nori's keys stay in it unchanged.
    pub profile: Map<String, Value>,
    /// The account a sign-in that is not copied must be to: the provider's stable identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// That account's name as its provider shows it, for a device to name the account it must sign in to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// The device it was added on has another profile of the same account (one for each of its channels):
    /// no device takes it for another of that account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub beside: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<NeededPlugin>,
    /// What a newer nori says about the profile beside these, kept unchanged.
    #[serde(flatten)]
    pub newer: Map<String, Value>,
}

/// `server` as this device sends it, keeping what a newer nori put in `before`, and the address there when
/// this device has its own.
pub(crate) fn body(server: &SavedServer, here: &Here, before: Option<&Map<String, Value>>) -> Map<String, Value> {
    let Value::Object(mut map) = server_json(server) else { unreachable!("a server is an object") };
    for key in LOCAL {
        map.remove(key);
    }
    if !here.sends_sign_in(&server.kind) {
        for key in SIGN_IN {
            map.remove(key);
        }
    }
    for (key, value) in before.into_iter().flatten().filter(|(k, _)| !SERVER_KEYS.contains(&k.as_str())) {
        map.insert(key.clone(), value.clone());
    }
    if let Some(before) = before.filter(|_| server.own_address) {
        for key in ADDRESS {
            match before.get(key) {
                Some(shared) => map.insert(key.into(), shared.clone()),
                None => map.remove(key),
            };
        }
    }
    map
}

/// Whether `a` and `b` name different addresses.
pub(crate) fn moves(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    ADDRESS.iter().any(|k| a.get(*k) != b.get(*k))
}

impl Shared {
    /// Drops what an earlier nori sent and this one does not, without advancing the version, so every
    /// device's book agrees: a device's own parts, and empty sign-in fields on profiles with no sign-in.
    pub(crate) fn omit_unsent(&mut self) {
        for key in LOCAL {
            self.profile.remove(key);
        }
        if matches!(self.kind(), ServerKind::Local | ServerKind::Group) {
            for key in SIGN_IN {
                self.profile.remove(key);
            }
        }
    }

    /// Whether this version is `stamp` or was made over it.
    pub(crate) fn knows(&self, stamp: &Stamp) -> bool {
        self.stamp == *stamp || self.base.contains(stamp)
    }

    /// The base of a version made over this one.
    pub(crate) fn as_base(&self) -> Vec<Stamp> {
        bases([self.stamp.clone()].into_iter().chain(self.base.iter().cloned()))
    }

    /// The name the profile shows.
    pub(crate) fn name(&self) -> String {
        self.profile.get("name").and_then(Value::as_str).unwrap_or_default().to_string()
    }

    /// What `kind` this profile is.
    pub(crate) fn kind(&self) -> ServerKind {
        self.profile.get("kind").and_then(Value::as_str).and_then(ServerKind::from_id).unwrap_or_default()
    }

    /// The server's address `key` ([`ADDRESS`]) for the devices that have none of their own.
    pub(crate) fn address(&self, key: &str) -> &str {
        self.profile.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    /// The profile it makes on this device: `local`'s own parts ([`LOCAL`], its addresses when it has its
    /// own, and its sign-in when none came) under this, or a new profile as `new_id`.
    pub(crate) fn server(&self, local: Option<&SavedServer>, new_id: &str) -> Option<SavedServer> {
        let mut map = self.profile.clone();
        // Even a malformed profile cannot claim a local plugin session or certificate.
        for key in LOCAL {
            map.remove(key);
        }
        let mine = local.map(server_json);
        let mine = mine.as_ref().and_then(Value::as_object);
        let mut keep = |key: &str| {
            if let Some(v) = mine.and_then(|m| m.get(key)) {
                map.insert(key.to_string(), v.clone());
            }
        };
        LOCAL.into_iter().for_each(&mut keep);
        if local.is_some_and(|l| l.own_address) {
            ADDRESS.into_iter().for_each(&mut keep);
        }
        if !SIGN_IN.iter().any(|k| self.profile.contains_key(*k)) {
            SIGN_IN.into_iter().for_each(&mut keep);
        }
        map.entry("id").or_insert_with(|| new_id.into());
        server_from(&Value::Object(map))
    }
}

/// `stamps` as a base: each once, the latest first, at most [`BASES`].
pub(crate) fn bases(stamps: impl IntoIterator<Item = Stamp>) -> Vec<Stamp> {
    let mut out: Vec<Stamp> = Vec::new();
    for s in stamps {
        if s != Stamp::default() && !out.contains(&s) {
            out.push(s);
        }
    }
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.truncate(BASES);
    out
}

/// How a sign-in on this device stands against the account the profile is synced with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SignInCheck {
    Accepted,
    /// Another account than the one the profile's other devices are signed in to, `name`d as its provider
    /// showed it there when it did: the sign-in is to be signed out again.
    OtherAccount { name: Option<String> },
    /// Kept, though the provider names no stable account (a plugin built before it could), so it may
    /// be another account than the one the profile's other devices are signed in to.
    Unchecked,
}

/// Whether a sign-in to `signed_in` is accepted for a profile synced with `synced`: only the same
/// account. The first account named becomes the profile's.
pub(crate) fn sign_in_check(synced: Option<&str>, synced_name: Option<&str>, signed_in: Option<&str>) -> SignInCheck {
    match (synced, signed_in) {
        (_, None) => SignInCheck::Unchecked,
        (Some(a), Some(b)) if a != b => SignInCheck::OtherAccount { name: synced_name.map(str::to_string) },
        _ => SignInCheck::Accepted,
    }
}

/// Whether a profile is a jam guest's, which lasts only the jam and never syncs.
pub(crate) fn guest(server: &SavedServer) -> bool {
    nori_remote::is_guest_key(&server.api_key) || nori_remote::lan::guest_secret(&server.api_key).is_some()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const PLUGIN: &str = "fm.nori.youtube-music";

    pub(crate) fn phone() -> Here {
        Here { kind: DeviceKind::Phone, plays: Plays::ServersAndPlugins, copied: vec!["subsonic".into()], plugins: vec![NeededPlugin { id: PLUGIN.into(), repo: Some("https://repo.example".into()), key: Some("k".into()) }] }
    }

    pub(crate) fn browser() -> Here {
        Here { kind: DeviceKind::Desktop, plays: Plays::Servers, copied: vec!["subsonic".into()], plugins: vec![] }
    }

    pub(crate) fn navidrome(id: &str, url: &str) -> SavedServer {
        SavedServer { id: id.into(), name: "Home".into(), url: url.into(), user: "me".into(), password: "pw".into(), client_cert: "c.p12".into(), ..Default::default() }
    }

    pub(crate) fn youtube(id: &str) -> SavedServer {
        SavedServer { id: id.into(), kind: ServerKind::Plugin { id: PLUGIN.into() }, name: "YT".into(), api_key: "cookie".into(), ..Default::default() }
    }

    fn shared(server: &SavedServer, here: &Here) -> Shared {
        Shared { id: "s".into(), stamp: Stamp::default(), base: Vec::new(), moved: None, profile: body(server, here, None), account: None, account_name: None, beside: false, plugin: here.plugin(&server.kind), newer: Map::new() }
    }

    #[test]
    fn what_travels_leaves_the_device_s_own_parts_and_a_sign_in_that_may_not_go() {
        let nav = shared(&navidrome("a1", "https://music.example"), &phone());
        assert!(!LOCAL.iter().any(|k| nav.profile.contains_key(*k)));
        assert_eq!(nav.profile["password"], "pw", "a server's sign-in is copied");
        let yt = shared(&SavedServer { user: "Ann".into(), ..youtube("b2") }, &phone());
        assert!(!yt.profile.contains_key("apiKey"), "a plugin that says nothing is signed in on each device");
        assert!(!yt.profile.contains_key("user"), "and the account's name stays with its sign-in");
        assert_eq!(yt.plugin.as_ref().map(|p| p.repo.as_deref()), Some(Some("https://repo.example")));
        let copied = Here { copied: vec!["subsonic".into(), PLUGIN.into()], ..phone() };
        assert_eq!(shared(&youtube("b2"), &copied).profile["apiKey"], "cookie", "a plugin that lets it go");
    }

    #[test]
    fn a_profile_arriving_keeps_this_device_s_own_parts() {
        let here = navidrome("local", "https://old.example");
        let mut theirs = shared(&SavedServer { name: "Renamed".into(), password: "new".into(), ..navidrome("x", "https://music.example") }, &phone());
        let made = theirs.server(Some(&here), "unused").unwrap();
        assert_eq!((made.id.as_str(), made.client_cert.as_str(), made.name.as_str(), made.password.as_str()), ("local", "c.p12", "Renamed", "new"));
        theirs.profile.remove("user");
        theirs.profile.remove("password");
        theirs.profile.remove("apiKey");
        let kept = theirs.server(Some(&here), "unused").unwrap();
        assert_eq!((kept.user.as_str(), kept.password.as_str()), ("me", "pw"), "no sign-in came: this device's own stays");
        theirs.profile.insert("id".into(), "local".into());
        theirs.profile.insert("clientCert".into(), "c.p12".into());
        let new = theirs.server(None, "n3").unwrap();
        assert_eq!((new.id.as_str(), new.client_cert.as_str(), new.user.as_str(), new.password.as_str()), ("n3", "", "", ""), "a new profile without its sign-in waits for one, with no account named");
    }

    #[test]
    fn a_newer_nori_s_keys_stay_through_an_edit_here() {
        let mut before = body(&navidrome("a", "https://m"), &phone(), None);
        before.insert("lyricsAccount".into(), "x".into());
        let after = body(&SavedServer { name: "New".into(), ..navidrome("a", "https://m") }, &phone(), Some(&before));
        assert_eq!((after["lyricsAccount"].as_str(), after["name"].as_str()), (Some("x"), Some("New")));
        let read: Shared = serde_json::from_value(serde_json::json!({"id": "s", "stamp": {"n": 1, "by": "d"}, "profile": {}, "mood": [1]})).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap()["mood"], serde_json::json!([1]), "beside the profile too");
    }

    #[test]
    fn only_the_same_account_signs_in() {
        assert_eq!(sign_in_check(Some("UC1"), Some("Ann"), Some("UC1")), SignInCheck::Accepted);
        assert_eq!(sign_in_check(Some("UC1"), Some("Ann"), Some("UC2")), SignInCheck::OtherAccount { name: Some("Ann".into()) }, "named as the other device knows it");
        assert_eq!(sign_in_check(None, None, Some("UC2")), SignInCheck::Accepted, "the first sign-in names the account");
        assert_eq!(sign_in_check(Some("UC1"), None, None), SignInCheck::Unchecked, "a provider that names no account cannot be checked");
        assert_eq!(sign_in_check(None, None, None), SignInCheck::Unchecked);
    }
}
