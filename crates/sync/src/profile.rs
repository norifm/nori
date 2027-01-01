//! A profile as it travels between a group's devices: what goes, what stays on each device, and whose
//! sign-in goes where.

use std::collections::BTreeMap;

use nori_remote::wire::DeviceKind;
use nori_settings::settings::{SavedScrobbler, SavedServer, ScrobblerKind, ServerKind, SERVER_KEYS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::picture::Picture;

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
        matches!((self, kind), (_, ServerKind::Subsonic | ServerKind::Jellyfin) | (Plays::ServersAndPlugins, ServerKind::Plugin { .. } | ServerKind::Group | ServerKind::Local))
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
    /// What it calls itself, in English; travels with the profile ([`SavedServer::provider_name`]).
    #[serde(skip)]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub name: Option<String>,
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
        self.plugins.iter().find(|p| p.id == *id).map(|p| NeededPlugin { name: None, ..p.clone() })
    }

    /// What the plugin of `kind` calls itself, where it is installed.
    fn plugin_name(&self, kind: &ServerKind) -> Option<&str> {
        let ServerKind::Plugin { id } = kind else { return None };
        self.plugins.iter().find(|p| p.id == *id)?.name.as_deref()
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
    /// Only the settings shared between devices.
    pub profile: Box<Body>,
    /// The account a sign-in that is not copied must be to: the provider's stable identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// That account's name as its provider shows it, for a device to name the account it must sign in to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// Device that created this identity. The last editor's stamp cannot tell us this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The device it was added on has another profile of the same account (one for each of its channels):
    /// no device takes it for another of that account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub beside: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<NeededPlugin>,
    /// The picture the user picked for its circle; `profile` only names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// What a newer nori says about the profile beside these, kept unchanged.
    #[serde(flatten)]
    pub newer: Map<String, Value>,
}

/// The named fields in old books and kept copies are also the wire format. Only unknown
/// keys need a dynamic value. Keep headers sorted so devices hash the same snapshot.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Body {
    kind: String,
    pub name: String,
    pub url: String,
    pub alt_url: String,
    // Missing all three means "use your own". Present but empty means "signed out".
    #[serde(deserialize_with = "credential")]
    pub user: Option<String>,
    #[serde(deserialize_with = "credential")]
    pub password: Option<String>,
    #[serde(deserialize_with = "credential")]
    pub api_key: Option<String>,
    legacy_auth: bool,
    headers: BTreeMap<String, String>,
    allow_self_signed: bool,
    music_folder_ids: Option<Vec<String>>,
    music_folder_id: Option<String>,
    alt_max_bit_rate: i32,
    icon: Option<String>,
    picture: Option<String>,
    pub own_picture: Option<String>,
    scrobble_off: bool,
    scrobblers: Vec<Scrobbler>,
    pub members: Vec<String>,
    pub playback_only: Vec<String>,
    hides_sources: bool,
    playback_provider: bool,
    pub provider_name: Option<String>,
    #[serde(flatten, deserialize_with = "extensions")]
    pub newer: Map<String, Value>,
}

impl Serialize for Body {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        // A full profile often needs more than a one-byte map header.
        // Count and emit the same fields so we can write it once at its final size.
        macro_rules! fields {
            ($($key:literal => $value:expr),* $(,)?) => {{
                let len = self.newer.len() $(+ usize::from($value.is_some()))*;
                let mut map = serializer.serialize_map(Some(len))?;
                $(if let Some(value) = $value { map.serialize_entry($key, value)?; })*
                for (key, value) in &self.newer {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }};
        }
        fields! {
            "kind" => Some(&self.kind),
            "name" => Some(&self.name),
            "url" => Some(&self.url),
            "altUrl" => Some(&self.alt_url),
            "user" => self.user.as_ref(),
            "password" => self.password.as_ref(),
            "apiKey" => self.api_key.as_ref(),
            "legacyAuth" => Some(&self.legacy_auth),
            "headers" => Some(&self.headers),
            "allowSelfSigned" => Some(&self.allow_self_signed),
            "musicFolderIds" => self.music_folder_ids.as_ref(),
            "musicFolderId" => self.music_folder_id.as_ref(),
            "altMaxBitRate" => Some(&self.alt_max_bit_rate),
            "icon" => self.icon.as_ref(),
            "picture" => self.picture.as_ref(),
            "ownPicture" => self.own_picture.as_ref(),
            "scrobbleOff" => self.scrobble_off.then_some(&true),
            "scrobblers" => (!self.scrobblers.is_empty()).then_some(&self.scrobblers),
            "members" => (self.kind == "group" || !self.members.is_empty()).then_some(&self.members),
            "playbackOnly" => (!self.playback_only.is_empty()).then_some(&self.playback_only),
            "hidesSources" => self.hides_sources.then_some(&true),
            "playbackProvider" => self.playback_provider.then_some(&true),
            "providerName" => self.provider_name.as_ref(),
        }
    }
}

// A null credential must never cause us to fall back to this device's login.
fn credential<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn extensions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Map<String, Value>, D::Error> {
    let mut extra = Map::deserialize(d)?;
    // Older clients sent some local settings. Never echo them, even from a restored book.
    extra.retain(|key, _| !SERVER_KEYS.contains(&key.as_str()));
    Ok(extra)
}

/// The stored kind is the service ID, including IDs this version doesn't know.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Scrobbler {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    kind: String,
    on: bool,
    url: String,
    key: String,
    secret: String,
    session: String,
    user: String,
    #[serde(flatten)]
    newer: Map<String, Value>,
}

impl Scrobbler {
    fn saved(&self) -> Option<SavedScrobbler> {
        Some(SavedScrobbler {
            id: self.id.clone()?, kind: ScrobblerKind::from_id(&self.kind)?, on: self.on, url: self.url.clone(),
            key: self.key.clone(), secret: self.secret.clone(), session: self.session.clone(), user: self.user.clone(),
        })
    }
}

/// Copy only fields allowed to leave this device. A locally overridden address and a
/// per-device sign-in must not replace the other devices' address or account picture.
pub(crate) fn body(s: &SavedServer, here: &Here, before: Option<&Body>) -> Body {
    let send = here.sends_sign_in(&s.kind);
    let address = before.filter(|_| s.own_address);
    let picture = s.picture.as_ref().or_else(|| before.filter(|_| !send)?.picture.as_ref());
    // The first device to name the plugin does: another version's name would go back and forth.
    let provider_name = before.and_then(|b| b.provider_name.as_deref())
        .or_else(|| here.plugin_name(&s.kind)).or(s.provider_name.as_deref());
    Body {
        kind: s.kind.id().into(), name: s.name.clone(),
        url: address.map_or(&s.url, |b| &b.url).clone(),
        alt_url: address.map_or(&s.alt_url, |b| &b.alt_url).clone(),
        user: send.then(|| s.user.clone()), password: send.then(|| s.password.clone()), api_key: send.then(|| s.api_key.clone()),
        legacy_auth: s.legacy_auth, headers: s.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        allow_self_signed: s.allow_self_signed, music_folder_ids: Some(s.music_folder_ids.clone()), music_folder_id: None,
        alt_max_bit_rate: s.alt_max_bit_rate, icon: Some(s.stored_icon().into()), picture: picture.cloned(), own_picture: s.own_picture.clone(),
        scrobble_off: s.scrobble_off,
        scrobblers: s.scrobblers.iter().map(|a| Scrobbler {
            id: Some(a.id.clone()), kind: a.kind.id().into(), on: a.on, url: a.url.clone(), key: a.key.clone(),
            secret: a.secret.clone(), session: a.session.clone(), user: a.user.clone(),
            newer: before.and_then(|b| b.scrobblers.iter().find(|old| {
                old.id.as_ref() == Some(&a.id) && old.kind == a.kind.id()
            })).map(|old| old.newer.clone()).unwrap_or_default(),
        }).collect(),
        members: if s.is_group() { s.members.clone() } else { Vec::new() },
        playback_only: if s.is_group() { s.playback_only.clone() } else { Vec::new() },
        hides_sources: s.is_group() && s.hides_sources, playback_provider: s.playback_provider,
        provider_name: provider_name.map(String::from), newer: before.map(|b| b.newer.clone()).unwrap_or_default(),
    }
}

impl Shared {
    /// Older native clients sent empty credentials for profiles that have no sign-in.
    pub(crate) fn omit_unsent(&mut self) {
        if matches!(self.profile.kind.as_str(), "local" | "group") {
            self.profile.user = None;
            self.profile.password = None;
            self.profile.api_key = None;
        }
    }

    /// Fills in what no edit made: the name of a plugin profile's plugin where this device has it. No new
    /// version, so two devices doing so at once don't clash.
    pub(crate) fn name_plugin(&mut self, here: &Here) {
        if let Some(name) = here.plugin_name(&self.kind()).filter(|_| self.profile.provider_name.is_none()) {
            self.profile.provider_name = Some(name.into());
        }
    }

    /// The picture it names, its bytes here or only said to be held.
    fn named(&self) -> Option<&Picture> {
        let name = self.profile.own_picture.as_deref()?;
        self.picture.as_ref().filter(|p| p.name == name)
    }

    /// The picture it names, when it came along.
    pub(crate) fn picture(&self) -> Option<&Picture> {
        self.named().filter(|p| p.came())
    }

    /// This one with its picture only said to be held.
    pub(crate) fn picture_held(self) -> Shared {
        Shared { picture: self.picture().map(Picture::held), ..self }
    }

    /// What its plugin calls itself.
    fn provider_name(&self) -> Option<&str> {
        self.profile.provider_name.as_deref()
    }

    /// Whether `other`, the same version, lacks a picture this one has, or its plugin's name. Of two names,
    /// from two versions of the plugin, every device keeps the later in the alphabet.
    pub(crate) fn completes(&self, other: &Shared) -> bool {
        self.stamp == other.stamp && (self.picture().is_some() && other.named().is_none() || self.provider_name() > other.provider_name())
    }

    /// Whether `other`, the same version, says its device holds the picture this one lacks.
    pub(crate) fn wants(&self, other: &Shared) -> bool {
        self.stamp == other.stamp && self.named().is_none() && other.named().is_some_and(|p| !p.came())
    }

    /// Takes from `other` what this one lacks of its picture and its plugin's name; whether it did.
    pub(crate) fn complete(&mut self, other: &Shared) -> bool {
        let mut took = false;
        if self.picture().is_none() {
            if let Some(p) = other.picture().filter(|p| self.profile.own_picture.as_deref() == Some(&p.name)) {
                (self.picture, took) = (Some(p.clone()), true);
            }
        }
        if let Some(name) = other.provider_name().filter(|name| self.provider_name() < Some(name)) {
            self.profile.provider_name = Some(name.into());
            took = true;
        }
        took
    }

    /// Whether `other` says the same of the profile and its account, so two changes that made them are no
    /// conflict.
    pub(crate) fn says_as(&self, other: &Shared) -> bool {
        let a = self.profile.as_ref();
        let b = other.profile.as_ref();
        self.plugin == other.plugin && self.account == other.account && self.account_name == other.account_name
            && self.origin == other.origin && self.beside == other.beside && self.newer == other.newer
            && (a == b || a.provider_name != b.provider_name && *a == Body { provider_name: a.provider_name.clone(), ..b.clone() })
    }

    /// Whether this version is `stamp` or was made over it.
    pub(crate) fn knows(&self, stamp: &Stamp) -> bool {
        self.stamp == *stamp || self.base.contains(stamp)
    }

    /// A deletion in the other group may predate every edit in a full history.
    pub(crate) fn acknowledge_removal(&mut self, stamp: &Stamp) {
        if !self.knows(stamp) {
            self.base.truncate(BASES - 1);
            self.base = bases(self.base.drain(..).chain([stamp.clone()]));
        }
    }

    /// The base of a version made over this one.
    pub(crate) fn as_base(&self) -> Vec<Stamp> {
        bases([self.stamp.clone()].into_iter().chain(self.base.iter().cloned()))
    }

    /// The name the profile shows.
    pub(crate) fn name(&self) -> String {
        self.profile.name.clone()
    }

    /// What `kind` this profile is.
    pub(crate) fn kind(&self) -> ServerKind {
        ServerKind::from_id(&self.profile.kind).unwrap_or_default()
    }

    /// Only local settings can supply this device's ID, folders, network details and jam login.
    pub(crate) fn server(&self, local: Option<&SavedServer>, new_id: &str) -> SavedServer {
        let p = &self.profile;
        let own = local.filter(|s| s.own_address);
        let login = local.filter(|_| p.user.is_none() && p.password.is_none() && p.api_key.is_none());
        let mut server = SavedServer {
            id: local.map_or(new_id, |s| &s.id).into(), kind: self.kind(), name: p.name.clone(),
            url: own.map_or(&p.url, |s| &s.url).clone(), alt_url: own.map_or(&p.alt_url, |s| &s.alt_url).clone(),
            user: p.user.as_ref().or_else(|| login.map(|s| &s.user)).cloned().unwrap_or_default(),
            password: p.password.as_ref().or_else(|| login.map(|s| &s.password)).cloned().unwrap_or_default(),
            api_key: p.api_key.as_ref().or_else(|| login.map(|s| &s.api_key)).cloned().unwrap_or_default(),
            legacy_auth: p.legacy_auth, headers: p.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            allow_self_signed: p.allow_self_signed, music_folder_ids: p.music_folder_ids.clone().unwrap_or_default(),
            alt_max_bit_rate: p.alt_max_bit_rate, picture: p.picture.clone(), own_picture: p.own_picture.clone(),
            scrobble_off: p.scrobble_off, scrobblers: p.scrobblers.iter().filter_map(Scrobbler::saved).collect(),
            members: p.members.clone(), playback_only: p.playback_only.clone(), hides_sources: p.hides_sources,
            playback_provider: p.playback_provider, provider_name: p.provider_name.as_ref().filter(|n| !n.is_empty()).cloned(),
            ..Default::default()
        };
        if let Some(s) = local {
            server.jam_user = s.jam_user.clone();
            server.jam_password = s.jam_password.clone();
            server.client_cert = s.client_cert.clone();
            server.client_cert_password = s.client_cert_password.clone();
            server.proxy = s.proxy.clone();
            server.wifi_only = s.wifi_only;
            server.sync_off = s.sync_off;
            server.own_address = s.own_address;
            server.folders = s.folders.clone();
        }
        if p.music_folder_ids.is_none() {
            server.music_folder_ids.extend(p.music_folder_id.iter().filter(|id| !id.is_empty()).cloned());
        }
        server.check_stored(Some(&p.kind), p.icon.as_deref());
        server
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
    /// The provider did not confirm the expected account. Sign out again.
    OtherAccount { name: Option<String> },
    /// Neither the provider nor the profile names a stable account yet.
    Unchecked,
}

/// Whether a sign-in to `signed_in` is accepted for a profile synced with `synced`: only the same
/// account. The first account named becomes the profile's.
pub(crate) fn sign_in_check(synced: Option<&str>, synced_name: Option<&str>, signed_in: Option<&str>) -> SignInCheck {
    match (synced, signed_in) {
        (None, None) => SignInCheck::Unchecked,
        (Some(a), b) if Some(a) != b => SignInCheck::OtherAccount { name: synced_name.map(str::to_string) },
        _ => SignInCheck::Accepted,
    }
}

/// Whether a profile is a jam guest's or a visitor's, which lasts only while it is open and never syncs.
pub(crate) fn guest(server: &SavedServer) -> bool {
    nori_remote::is_passing_key(&server.api_key) || nori_remote::lan::guest_secret(&server.api_key).is_some()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const PLUGIN: &str = "fm.nori.youtube-music";

    pub(crate) fn phone() -> Here {
        Here { kind: DeviceKind::Phone, plays: Plays::ServersAndPlugins, copied: vec!["subsonic".into()], plugins: vec![NeededPlugin { id: PLUGIN.into(), repo: Some("https://repo.example".into()), key: Some("k".into()), name: Some("YouTube Music".into()) }] }
    }

    pub(crate) fn browser() -> Here {
        Here { kind: DeviceKind::Browser, plays: Plays::Servers, copied: vec!["subsonic".into()], plugins: vec![] }
    }

    pub(crate) fn navidrome(id: &str, url: &str) -> SavedServer {
        SavedServer { id: id.into(), name: "Home".into(), url: url.into(), user: "me".into(), password: "pw".into(), client_cert: "c.p12".into(), ..Default::default() }
    }

    pub(crate) fn youtube(id: &str) -> SavedServer {
        SavedServer { id: id.into(), kind: ServerKind::Plugin { id: PLUGIN.into() }, name: "YT".into(), api_key: "cookie".into(), ..Default::default() }
    }

    fn shared(server: &SavedServer, here: &Here) -> Shared {
        Shared { id: "s".into(), stamp: Stamp::default(), base: Vec::new(), moved: None, profile: Box::new(body(server, here, None)), account: None, account_name: None, beside: false, origin: None, plugin: here.plugin(&server.kind), picture: None, newer: Map::new() }
    }

    #[test]
    fn what_travels_leaves_the_device_s_own_parts_and_a_sign_in_that_may_not_go() {
        let server = SavedServer {
            jam_user: "visitors".into(), jam_password: "Jam password".into(),
            client_cert_password: "certificate password".into(),
            proxy: Some(nori_settings::proxy::SavedProxy { host: "proxy.local".into(), port: 1080, login: None }),
            wifi_only: true, sync_off: true, own_address: true, folders: vec!["/music".into()],
            ..navidrome("a1", "https://music.example")
        };
        let nav = shared(&server, &phone());
        let sent = serde_json::to_value(&nav.profile).unwrap();
        for key in ["jamUser", "jamPassword", "id", "clientCert", "clientCertPassword", "syncOff", "folders", "proxy", "wifiOnly", "ownAddress"] {
            assert!(sent.get(key).is_none(), "{key} must stay on the device");
        }
        assert_eq!(sent["password"], "pw", "a server's sign-in is copied");
        let yt = shared(&SavedServer { user: "Ann".into(), password: "local".into(), ..youtube("b2") }, &phone());
        assert!(yt.profile.password.is_none());
        assert!(yt.profile.api_key.is_none(), "a plugin that says nothing is signed in on each device");
        assert!(yt.profile.user.is_none(), "and the account's name stays with its sign-in");
        assert_eq!(yt.plugin.as_ref().map(|p| p.repo.as_deref()), Some(Some("https://repo.example")));
        let copied = Here { copied: vec!["subsonic".into(), PLUGIN.into()], ..phone() };
        assert_eq!(shared(&youtube("b2"), &copied).profile.api_key.as_deref(), Some("cookie"), "a plugin that lets it go");
    }

    #[test]
    fn jellyfin_profiles_travel_but_each_device_signs_in() {
        let jellyfin = SavedServer { kind: ServerKind::Jellyfin, api_key: "session".into(), ..navidrome("j", "https://music.example") };
        assert!(browser().plays.plays(&jellyfin.kind));
        let music = shared(&jellyfin, &phone());
        assert!(music.profile.user.is_none() && music.profile.password.is_none() && music.profile.api_key.is_none());
        assert!(music.plugin.is_none());
    }

    #[test]
    fn a_profile_arriving_keeps_this_device_s_own_parts() {
        let here = navidrome("local", "https://old.example");
        let mut theirs = shared(&SavedServer { name: "Renamed".into(), password: "new".into(), ..navidrome("x", "https://music.example") }, &phone());
        let made = theirs.server(Some(&here), "unused");
        assert_eq!((made.id.as_str(), made.client_cert.as_str(), made.name.as_str(), made.password.as_str()), ("local", "c.p12", "Renamed", "new"));
        theirs.profile.user = None;
        theirs.profile.password = None;
        theirs.profile.api_key = None;
        let kept = theirs.server(Some(&here), "unused");
        assert_eq!((kept.user.as_str(), kept.password.as_str()), ("me", "pw"), "no sign-in came: this device's own stays");
        let mut incoming = serde_json::to_value(&theirs).unwrap();
        for key in ["id", "clientCert", "jamUser", "jamPassword", "clientCertPassword"] {
            incoming["profile"][key] = "private".into();
        }
        let read: Shared = crate::packed::decode(&nori_pack::to_vec_named(&incoming).unwrap()).unwrap();
        assert_eq!(read, theirs, "local fields cannot even be forwarded in a saved copy");
        let new = read.server(None, "n3");
        assert_eq!((new.id.as_str(), new.client_cert.as_str(), new.user.as_str(), new.password.as_str()), ("n3", "", "", ""), "a new profile without its sign-in waits for one, with no account named");
    }

    #[test]
    fn a_newer_nori_s_keys_stay_through_an_edit_here() {
        let mut before = body(&navidrome("a", "https://m"), &phone(), None);
        before.newer.insert("lyricsAccount".into(), "x".into());
        let after = body(&SavedServer { name: "New".into(), ..navidrome("a", "https://m") }, &phone(), Some(&before));
        assert_eq!((after.newer["lyricsAccount"].as_str(), Some(after.name.as_str())), (Some("x"), Some("New")));
        let read: Shared = serde_json::from_value(serde_json::json!({"id": "s", "stamp": {"n": 1, "by": "d"}, "profile": {}, "mood": [1]})).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap()["mood"], serde_json::json!([1]), "beside the profile too");
    }

    #[test]
    fn a_scrobblers_unknown_settings_follow_its_identity_through_a_profile_edit() {
        let local = navidrome("a", "https://music.example");
        let mut stored = serde_json::to_value(shared(&local, &phone())).unwrap();
        let future = serde_json::json!({"service":"音楽", "levels":[1, 2, 3]});
        stored["profile"]["scrobblers"] = serde_json::json!([
            {"id":"a", "kind":"listenbrainz", "future":future},
            {"kind":"listenbrainz", "on":true},
            {"id":"b", "kind":"listenbrainz"}
        ]);
        let shared: Shared = crate::packed::decode(&nori_pack::to_vec_named(&stored).unwrap()).unwrap();
        let mut edited = shared.server(None, "new");
        assert_eq!(edited.scrobblers.len(), 2, "an account without an ID stays inactive");
        edited.name = "Renamed".into();
        edited.scrobblers.reverse();
        let profile = body(&edited, &phone(), Some(&shared.profile));
        let sent: Body = crate::packed::decode(&nori_pack::to_vec_named(&profile).unwrap()).unwrap();
        assert!(sent.scrobblers[0].newer.is_empty());
        assert_eq!(sent.scrobblers[1].newer["future"], future);
    }

    #[test]
    fn stored_profiles_cross_with_the_same_settings_and_legacy_rules() {
        use nori_settings::settings::{server_from, server_json, ProfileIcon};

        let full = SavedServer {
            headers: [("X-Music".into(), "abc".into()), ("Accept".into(), "audio".into())].into(),
            alt_url: "https://second.example".into(), alt_max_bit_rate: 128, legacy_auth: true,
            allow_self_signed: true, music_folder_ids: vec!["1".into(), "2".into()], scrobble_off: true,
            scrobblers: vec![SavedScrobbler { id: "s".into(), on: true, key: "key".into(), session: "session".into(), ..Default::default() }],
            icon: ProfileIcon::Picture, own_picture: Some("home.png".into()), playback_provider: true,
            ..navidrome("a", "https://music.example")
        };
        let mut stored = server_json(&full);
        for key in ["id", "clientCert", "clientCertPassword", "wifiOnly"] {
            stored.as_object_mut().unwrap().remove(key);
        }
        let profile = shared(&full, &phone());
        assert_eq!(serde_json::to_value(&profile.profile).unwrap(), stored);
        let packed = nori_pack::to_vec_named(&stored).unwrap();
        assert_eq!(crate::packed::decode::<Body>(&packed).unwrap(), *profile.profile);
        assert_eq!(profile.server(Some(&full), ""), full);
        for mut old in [
            serde_json::json!({"musicFolderId":"42"}),
            serde_json::json!({"kind":"local"}),
            serde_json::json!({"kind":"local", "icon":"chosen-letter"}),
            serde_json::json!({"kind":"youtubeMusic", "user":"old"}),
            serde_json::json!({"icon":"picture", "ownPicture":"../bad.png"}),
            serde_json::json!({"kind":"group", "members":["a","b"], "playbackOnly":["a"], "hidesSources":true}),
        ] {
            let profile = Shared { profile: serde_json::from_value(old.clone()).unwrap(), ..profile.clone() };
            old["id"] = "new".into();
            assert_eq!(profile.server(None, "new"), server_from(&old).unwrap());
        }
    }

    #[test]
    fn a_partial_login_never_inherits_a_local_secret() {
        let local = navidrome("here", "https://music.example");
        let mut p = shared(&local, &phone());
        p.profile = serde_json::from_value(serde_json::json!({"user":"guest"})).unwrap();
        let made = p.server(Some(&local), "");
        assert_eq!(made.user, "guest");
        assert!(made.password.is_empty() && made.api_key.is_empty());
        assert!(serde_json::from_value::<Body>(serde_json::json!({"password":null})).is_err());
    }

    #[test]
    fn only_the_same_account_signs_in() {
        assert_eq!(sign_in_check(Some("UC1"), Some("Ann"), Some("UC1")), SignInCheck::Accepted);
        assert_eq!(sign_in_check(Some("UC1"), Some("Ann"), Some("UC2")), SignInCheck::OtherAccount { name: Some("Ann".into()) }, "named as the other device knows it");
        assert_eq!(sign_in_check(None, None, Some("UC2")), SignInCheck::Accepted, "the first sign-in names the account");
        assert_eq!(sign_in_check(Some("UC1"), None, None), SignInCheck::OtherAccount { name: None }, "a known account requires confirmation");
        assert_eq!(sign_in_check(None, None, None), SignInCheck::Unchecked);
    }
}
