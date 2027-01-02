//! Saved servers. Login checks the address, then writes the profile; it does not open playback.

use std::ffi::c_char;
use std::future::Future;
use std::path::Path;
use std::sync::Mutex;
use std::task::{Poll, Waker};

use nori_core::providers::flow::{WelcomeDo, WelcomeEvent, WelcomeFlow, WelcomeSource};
use nori_core::providers::{form_fields, form_sections, form_taken, log_in, FieldGroup, FormField, Platform, ProfileDrop};
use nori_core::proxy::{proxy_address, proxy_from_form, ProxyError};
use nori_core::settings::{in_use_remade, profile_icons, profile_letter_for, ProfileIcon, ProfilePlace, SavedServer, ServerKind, ServerList, StoredPrefs};
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, FailureKind, HttpStatus, NetError};
use nori_http::Http;

use crate::value::{owned, read, Input};
use crate::session::{c, c_text as text};

pub const LOGIN_OK: i32 = 0;
pub const LOGIN_INCOMPLETE: i32 = 1;
pub const LOGIN_NOT_FOUND: i32 = 2;
pub const LOGIN_UNREACHABLE: i32 = 3;
pub const LOGIN_TIMEOUT: i32 = 4;
pub const LOGIN_CERTIFICATE: i32 = 5;
pub const LOGIN_HTTP: i32 = 6;
pub const LOGIN_PASSWORD: i32 = 7;
pub const LOGIN_FORBIDDEN: i32 = 8;
pub const LOGIN_NOT_SUBSONIC: i32 = 9;
pub const LOGIN_DATABASE: i32 = 10;
pub const LOGIN_OTHER: i32 = 11;
pub const LOGIN_CLEARTEXT: i32 = 12;
pub const LOGIN_METERED: i32 = 13;
/// The proxy's fields are not a proxy (the page checks them first with [`nori_ios_proxy`]).
pub const LOGIN_PROXY: i32 = 14;
pub const LOGIN_PROXY_UNREACHABLE: i32 = 15;
pub const LOGIN_PROXY_LOGIN: i32 = 16;
pub const LOGIN_PROXY_NO_ROUTE: i32 = 17;
pub const LOGIN_IO: i32 = 18;
/// Saved over a profile, or a group's new member, which the profile open took in place: nothing opens
/// again.
pub const LOGIN_KEPT: i32 = 21;
/// Taken back before its profile was kept ([`nori_ios_login_cancel`]).
pub const LOGIN_CANCELLED: i32 = 24;
pub const ERROR_PLAYLIST_READ_ONLY: i32 = 20;
pub const ERROR_PLAYLIST_CHANGED: i32 = 22;
pub const ERROR_LIBRARY_UNCONFIRMED: i32 = 23;

/// What this device's forms ask: an iPhone tells a metered network from others.
const PLATFORM: Platform = Platform::Phone;

/// `https://` when the typed address has no scheme.
fn address(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.contains("://") {
        t.to_string()
    } else if t.is_empty() {
        String::new()
    } else {
        format!("https://{t}")
    }
}

/// The app's settings (`crate::app`).
fn settings(dir: &Path) -> Result<std::sync::Arc<Settings>, String> {
    crate::app::app(dir).map(|app| app.settings.clone()).map_err(String::from)
}

/// A copy of the app's settings.
fn prefs(dir: &Path) -> Result<StoredPrefs, String> {
    settings(dir).map(|s| s.current().unwrap_or_default())
}

/// A profile's name, otherwise its user, otherwise its address; empty for none of them (the app then
/// calls it by its kind).
pub(crate) fn label(s: &SavedServer) -> String {
    [s.name.trim(), s.user.trim(), s.url.as_str()]
        .into_iter()
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// The active server's label and kind; None when none are saved.
pub(crate) fn active(dir: &Path) -> Result<Option<(String, ServerKind)>, String> {
    let prefs = prefs(dir)?;
    let server = prefs.active_server().or_else(|| prefs.servers.first());
    Ok(server.map(|s| (label(s), s.kind.clone())))
}

/// What `member` is called among `members`, its group's (the core's `member_label`); else as [`label`]
/// calls it.
pub(crate) fn member_label(members: &[&SavedServer], member: &SavedServer) -> String {
    Some(nori_core::settings::member_label_in(members.iter().copied(), member)).filter(|l| !l.is_empty()).unwrap_or_else(|| label(member))
}

/// A row's circle, 36 pt at 2x: the size a server's account picture is asked at.
const MARK_PX: u32 = 72;

/// The profiles page's rows, top to bottom (`profile_rows`): each group a folder, its members under it, as
/// `{id, label, name, url, active, kind, waits, wait, listed, noUser, wifiOnly, alt, icon, letter, picture, own, drops, group, syncOff}`; `name` as it
/// was given (empty for none), `url` a group's members' names (empty when they are its name, `group_line`), a
/// member's line among its group's (`member_under`), `icon` as the settings store it, `letter` what its circle
/// shows for the letter, `picture` the cover address its circle shows instead (`covers::profile_picture`),
/// null for none, `own` whether it keeps a picture the user picked. `drops` what dropping it on another row
/// does (`profile_drop`), by that row's id: `into` its group, or `group` the two. A member's `group` is the
/// group it is under, empty for none, and its `label` what it is called there (`member_label`). `syncOff`
/// that Sync this profile is off. `members` are a group's `[label, kind, provider]`, an empty label for one to be called after
/// its provider, null when they are its name and for any other row. `guest` marks a joined jam's. `elsewhere` marks a local library held by another device. `wait` is what a waiting one waits for (`ProfileWait`), null for one that opens. `listed`: it stands
/// on its own or is a group, not a group's member (`profiles_listed`). `noUser` that no one signs in to a member, whose line says so.
/// `alt` that it has a second address. `provider` is what its plugin is called where it isn't installed, null
/// for nori's own kinds. `pairs`: it only plays for other profiles and is in no group yet.
pub(crate) fn servers(dir: &Path) -> Result<Vec<serde_json::Value>, String> {
    let prefs = prefs(dir)?;
    let find = |id: &str| prefs.servers.iter().find(|s| s.id == id);
    let rows = nori_core::settings::profile_rows(&prefs.servers, &[]);
    let roles = crate::kinds().profile_roles(prefs.servers.clone());
    let listed = nori_core::settings::library_profiles(roles.clone());
    let elsewhere = crate::sync::syncing().map(|s| s.libraries_elsewhere()).unwrap_or_default();
    Ok(rows
        .iter()
        .filter_map(|r| {
            let s = find(&r.id)?;
            // What a plugin's profile waits for, null once the plugin runs.
            let wait = crate::kinds().profile_wait(s);
            let letter = profile_letter_for(s, &nori_core::settings::label(&s.name, &s.url));
            let picture = nori_core::covers::profile_picture_in(dir, s, MARK_PX);
            let drops: serde_json::Map<String, serde_json::Value> = rows
                .iter()
                .filter_map(|o| {
                    let drop = nori_core::providers::profile_drop_in(&prefs.servers, &s.id, &o.id)?;
                    Some((o.id.clone(), match drop { ProfileDrop::Into => "into", ProfileDrop::NewGroup => "group" }.into()))
                })
                .collect();
            let line = s.is_group().then(|| nori_core::settings::group_line_in(&prefs.servers, s)).flatten().map(|line| {
                line.iter().map(|m| (member_label(&line, m), m.kind.id().to_owned(), nori_core::settings::plugin_called_ref(m))).collect::<Vec<_>>()
            });
            let playback = s.is_group().then(|| nori_core::settings::group_playback_choices(roles.clone(), s.clone())
                .into_iter().map(|m| serde_json::json!({ "id": m.id, "label": m.label, "kind": m.kind.id(), "on": m.on, "enabled": m.enabled }))
                .collect::<Vec<_>>());
            let (called, url, no_user) = match r.group.as_deref().and_then(find) {
                Some(group) => {
                    let members = nori_core::settings::group_members_in(&prefs.servers, group);
                    let called = member_label(&members, s);
                    match nori_core::settings::member_under_in(members.iter().copied(), s) {
                        nori_core::settings::MemberUnder::Text { text } => (called, text, false),
                        nori_core::settings::MemberUnder::NoUser => (called, String::new(), true),
                        nori_core::settings::MemberUnder::Nothing => (called, String::new(), false),
                    }
                }
                None if s.is_group() => {
                    let names = line.as_deref().unwrap_or_default().iter().map(|(name, ..)| name.as_str()).collect::<Vec<_>>();
                    (label(s), names.join(", "), false)
                }
                None => (label(s), s.url.clone(), false),
            };
            Some(serde_json::json!({ "id": s.id, "label": called, "server": nori_core::settings::server_called_ref(s), "name": s.name, "url": url, "active": s.id == prefs.active_server_id, "kind": s.kind.id(),
                "moves": !nori_core::providers::profile_places_in(&prefs.servers, &s.id).is_empty(), "waits": wait.is_some(), "wait": wait.map(|w| format!("{w:?}")), "listed": listed.iter().any(|l| l.id == s.id), "noUser": no_user, "wifiOnly": s.wifi_only, "alt": !s.alt_url.trim().is_empty(), "elsewhere": elsewhere.contains(&s.id), "icon": s.icon.id(), "letter": letter, "picture": picture, "own": s.own_picture.is_some(), "drops": drops,
                "group": r.group.clone().unwrap_or_default(), "user": s.user, "provider": nori_core::settings::plugin_called_ref(s), "hidesSources": s.hides_sources, "playback": playback, "pairs": r.group.is_none() && roles.iter().any(|p| p.id == s.id && p.playback_provider), "syncOff": s.sync_off, "members": line, "guest": nori_core::remote::is_guest_key(&s.api_key) }))
        })
        .collect())
}

/// A new group called `name`, no members yet; its id.
pub(crate) fn group_made(dir: &Path, name: &str) -> Result<String, String> {
    let settings = settings(dir)?;
    let id = nori_host::group_made(&settings, name);
    settings.writer.flush();
    Ok(id)
}

/// Group `id`'s items showing the member each comes from, or not.
pub(crate) fn sources_shown(dir: &Path, id: &str, on: bool) -> Result<(), String> {
    let settings = settings(dir)?;
    nori_host::sources_shown(&settings, id, on);
    settings.writer.flush();
    Ok(())
}

/// Whether the active group needs to reopen after changing this member's role.
fn playback_only(dir: &Path, group: &str, member: &str, on: bool) -> Result<bool, String> {
    let settings = settings(dir)?;
    let reopen = nori_host::group_playback_only(&settings, group, member, on).map_err(|e| e.to_string())?;
    Ok(reopen == Some(true))
}

/// Saved server `id`'s circle shows `icon`; an unknown id changes nothing.
pub(crate) fn set_icon(dir: &Path, id: &str, icon: ProfileIcon) -> Result<(), String> {
    let settings = settings(dir)?;
    nori_host::profile_icon_set(&settings, id, icon);
    settings.writer.flush();
    Ok(())
}

/// Saved profile `id` showing the picture in the file at `from` on its circle, made square and kept beside
/// the settings (`nori_covers::profile_picture_file_kept`).
pub(crate) fn picture_picked(dir: &Path, id: &str, from: &Path) -> Result<(), nori_covers::PictureError> {
    let settings = settings(dir).map_err(|_| nori_covers::PictureError::NotKept)?;
    let name = nori_covers::profile_picture_file_kept(dir, id, from)?;
    nori_host::profile_picture_shown(&settings, id, name);
    settings.writer.flush();
    Ok(())
}

/// Saved profiles `onto` and `id`, in no group, as a new group called `name` in `onto`'s place
/// (`nori_host::profiles_grouped`); whether the profile open must open again.
pub(crate) fn grouped(dir: &Path, onto: &str, id: &str, name: &str) -> Result<bool, String> {
    let settings = settings(dir)?;
    let remade = nori_host::profiles_grouped(&settings, onto, id, name);
    settings.writer.flush();
    Ok(remade)
}

/// Saved profile `id` put at `to`, as the page offers it: `{group, before, label, empties, emptied}`, `group`
/// a group's id, empty for none, `before` the row it goes in front of, empty for the end, `label` the
/// group's; `empties` the labels of the groups that move leaves without members, removed once the user
/// agrees, null for none; `emptied` their ids, given back to [`place`].
fn place_row(servers: &[SavedServer], id: &str, to: &ProfilePlace) -> serde_json::Value {
    let groups = nori_core::settings::profile_place_empties(servers.to_vec(), id.to_string(), to.clone());
    let empties = (!groups.is_empty()).then(|| groups.iter().map(label).collect::<Vec<_>>().join(", "));
    let emptied: Vec<String> = groups.into_iter().map(|g| g.id).collect();
    let (group, before) = match to {
        ProfilePlace::Group { group, before } => (group.clone(), before.clone()),
        ProfilePlace::Alone { before } => (String::new(), before.clone()),
    };
    let called = servers.iter().find(|g| g.id == group).map(label).unwrap_or_default();
    serde_json::json!({ "group": group, "before": before.unwrap_or_default(), "label": called, "empties": empties, "emptied": emptied })
}

/// Where saved profile `id`'s Move to group offers to put it (`profile_places`), as [`place_row`]s.
pub(crate) fn places(dir: &Path, id: &str) -> Result<Vec<serde_json::Value>, String> {
    let prefs = prefs(dir)?;
    Ok(nori_core::providers::profile_places_in(&prefs.servers, id).iter().map(|to| place_row(&prefs.servers, id, to)).collect())
}

fn member_place(dir: &Path, group: &str, member: &str, index: u32) -> Result<Option<serde_json::Value>, String> {
    let servers = crate::kinds().profile_roles(prefs(dir)?.servers);
    let to = nori_core::settings::group_member_place(servers.clone(), group.to_string(), member.to_string(), index);
    Ok(to.map(|place| place_row(&servers, member, &place)))
}

/// Where saved profile `id`, held on the page with folders `folded` shut, is let go with `above` of the
/// other rows over it, `under` once under the whole list (`profile_slot`), as a [`place_row`] with `at`, how
/// many of the other rows are over it there; None where it stays.
pub(crate) fn slot(dir: &Path, id: &str, folded: &[String], above: u32, under: bool) -> Result<Option<serde_json::Value>, String> {
    let prefs = prefs(dir)?;
    let to = nori_core::providers::profile_slot_in(&prefs.servers, folded, id, above, under);
    Ok(to.map(|s| {
        let mut row = place_row(&prefs.servers, id, &s.to);
        row["at"] = s.at.into();
        row
    }))
}

/// Saved profile `id` moved into group `group` (empty for none), in front of `before` (empty for the end),
/// once the groups it leaves without members are `agreed` ([`place_row`]'s `emptied`); those are removed
/// after it. Whether the profile open must open again (`settings::in_use_after`): one joining the group in
/// use is taken in place.
pub(crate) fn place(dir: &Path, id: &str, group: &str, before: &str, agreed: &[String]) -> Result<bool, String> {
    let settings = settings(dir)?;
    let before = (!before.is_empty()).then(|| before.to_string());
    let to = match group.is_empty() {
        true => ProfilePlace::Alone { before },
        false => ProfilePlace::Group { group: group.to_string(), before },
    };
    // Forgotten only once the move is written.
    let Some(after) = nori_host::profile_placed(&settings, id, to, agreed).map_err(|e| e.to_string())? else { return Ok(false) };
    agreed.iter().for_each(|g| forget(dir, g, settings.clone()));
    Ok(reopens(after, id))
}

/// Whether the profile open must open again after `id` moved: one joining it is taken in place.
fn reopens(after: nori_core::settings::InUseAfter, id: &str) -> bool {
    use nori_core::settings::InUseAfter;
    match after {
        InUseAfter::Same => false,
        InUseAfter::Joined => crate::session::with_session(|s| s.profile_saved(id)) != Some(true),
        InUseAfter::Reopens | InUseAfter::Went => true,
    }
}

/// The libraries and groups playback-only profile `id`, in no group, can play for, the one in use first
/// (`providers::playback_targets`): their ids.
fn pair_targets(dir: &Path, id: &str) -> Result<Vec<String>, String> {
    let prefs = prefs(dir)?;
    let roles = crate::kinds().profile_roles(prefs.servers);
    Ok(nori_core::providers::playback_targets(roles, id.to_string(), prefs.active_server_id).into_iter().map(|s| s.id).collect())
}

/// Playback-only profile `id` playing for `target`, called `name` here (`nori_host::playback_paired`):
/// whether the profile open must open again, None when nothing changed.
fn paired(dir: &Path, id: &str, target: &str, name: &str) -> Result<Option<bool>, String> {
    let settings = settings(dir)?;
    crate::session::with_session(|s| s.keep_before_pairing(target));
    let after = nori_host::playback_paired(&settings, id, target, name).map_err(|e| e.to_string())?;
    Ok(after.map(|after| reopens(after, id)))
}

/// The saved profiles that can be added to group `group` (`providers::group_candidates`): their ids.
fn candidates(dir: &Path, group: &str) -> Result<Vec<String>, String> {
    let roles = crate::kinds().profile_roles(prefs(dir)?.servers);
    Ok(nori_core::providers::group_candidates(roles, group.to_string()).into_iter().map(|s| s.id).collect())
}

/// Saved server `id` renamed; blank, it is called after its provider again. An unknown id changes nothing.
pub(crate) fn rename(dir: &Path, id: &str, name: &str) -> Result<(), String> {
    let settings = settings(dir)?;
    nori_host::profile_renamed(&settings, id, name);
    settings.writer.flush();
    Ok(())
}

/// Makes saved server `id` the active one. False when no server has that id.
pub(crate) fn pick(dir: &Path, id: &str) -> Result<bool, String> {
    let settings = settings(dir)?;
    let picked = nori_host::profile_picked(&settings, id).is_some();
    settings.writer.flush();
    Ok(picked)
}

/// Forgets saved server `id`, and off this thread its rows and downloads (`nori_host::forget_profile`); the
/// first one left becomes active if it was. Whether the server in use opens again: another is in use now,
/// or the group in use lost a member (`settings::in_use_remade`).
pub(crate) fn remove(dir: &Path, id: &str) -> Result<bool, String> {
    let settings = settings(dir)?;
    // Forgotten only once the removal is written.
    let Some(changed) = settings.profile_remove(id.to_string()).map_err(|e| e.to_string())? else { return Ok(false) };
    forget(dir, id, settings);
    let prefs = changed.change.prefs;
    Ok(in_use_remade(changed.before, ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id }))
}

/// Removed profile `id`'s rows and downloads forgotten, off this thread.
fn forget(dir: &Path, id: &str, settings: std::sync::Arc<Settings>) {
    let (data, server) = (dir.to_path_buf(), id.to_string());
    nori_host::spawn("nori-forget", move || {
        if let Err(e) = nori_host::forget_profile(&data, &server, &settings) {
            nori_core::alog::info(&format!("forgetting a removed profile: {e}"));
        }
    });
}

/// A failure as a login code, with the detail a code words itself.
pub(crate) fn fail(e: NetError) -> (i32, Option<String>) {
    match e {
        NetError::Transport { kind, detail } => match kind {
            FailureKind::UnknownHost => (LOGIN_NOT_FOUND, None),
            FailureKind::Connect | FailureKind::NoRoute => (LOGIN_UNREACHABLE, None),
            FailureKind::Timeout | FailureKind::Interrupted => (LOGIN_TIMEOUT, None),
            FailureKind::Tls => (LOGIN_CERTIFICATE, None),
            FailureKind::Cleartext => (LOGIN_CLEARTEXT, None),
            FailureKind::Metered => (LOGIN_METERED, None),
            FailureKind::ProxyUnreachable => (LOGIN_PROXY_UNREACHABLE, None),
            FailureKind::ProxyLogin => (LOGIN_PROXY_LOGIN, None),
            FailureKind::ProxyNoRoute => (LOGIN_PROXY_NO_ROUTE, None),
            FailureKind::Io => (LOGIN_IO, detail),
            FailureKind::Other => (LOGIN_OTHER, detail),
        },
        NetError::Http { status } => (LOGIN_HTTP, Some(HttpStatus(status).to_string())),
        NetError::Api { code: 40, .. } => (LOGIN_PASSWORD, None),
        NetError::Api { code: 50, .. } => (LOGIN_FORBIDDEN, None),
        NetError::PlaylistReadOnly => (ERROR_PLAYLIST_READ_ONLY, None),
        NetError::PlaylistChanged => (ERROR_PLAYLIST_CHANGED, None),
        NetError::LibraryUnconfirmed => (ERROR_LIBRARY_UNCONFIRMED, None),
        NetError::Api { reason, .. } => (LOGIN_OTHER, Some(reason)),
        NetError::Parse { .. } => (LOGIN_NOT_SUBSONIC, None),
        NetError::Db { reason } => (LOGIN_DATABASE, Some(reason)),
        NetError::LocalScan { reason } => (LOGIN_OTHER, Some(reason)),
    }
}

/// The login form as the app sends it: the fields its kind shows (`nori_ios_form_fields`); any may be
/// empty. `id` is the profile's from the page's opening (a client certificate is kept by it), `alt` the
/// second address, `key` an API key, `headers` one per line; `proxy`, `proxy_user` and `proxy_password`
/// the proxy's sheet's, as [`proxy_from_form`] reads them; `client_cert` the file
/// `nori_ios_import_cert` kept.
#[derive(Debug, Default, Clone, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Form {
    pub id: String,
    #[serde(deserialize_with = "form_kind")]
    pub kind: ServerKind,
    pub url: String,
    pub user: String,
    pub password: String,
    pub jam_user: String,
    pub jam_password: String,
    pub name: String,
    pub alt: String,
    pub key: String,
    pub headers: String,
    pub legacy_auth: bool,
    pub self_signed: bool,
    pub wifi_only: bool,
    pub client_cert: String,
    pub client_cert_password: String,
    pub proxy: String,
    pub proxy_user: String,
    pub proxy_password: String,
    pub own_address: bool,
    pub sync_off: bool,
    /// Editing an existing profile.
    pub saved: bool,
}

fn form_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ServerKind, D::Error> {
    <String as serde::Deserialize>::deserialize(d).map(|id| ServerKind::from_id(&id).unwrap_or_default())
}

/// Saved profile `id` as the login form has it, for its Edit; None for one not saved.
fn saved_form(dir: &Path, id: &str) -> Result<Option<serde_json::Value>, String> {
    let prefs = settings(dir)?.current().unwrap_or_default();
    let Some(p) = prefs.servers.iter().find(|s| s.id == id) else { return Ok(None) };
    let login = p.proxy.as_ref().and_then(|x| x.login.clone()).unwrap_or_default();
    Ok(Some(serde_json::json!({
        "id": p.id, "kind": p.kind.id(), "url": p.url, "user": p.user, "password": p.password, "name": p.name,
        "jamUser": p.jam_user, "jamPassword": p.jam_password,
        "alt": p.alt_url, "key": if p.kind == ServerKind::Jellyfin { "" } else { &p.api_key }, "headers": nori_core::settings::server_headers_text(p.headers.clone()),
        "legacyAuth": p.legacy_auth, "selfSigned": p.allow_self_signed, "wifiOnly": p.wifi_only, "clientCert": p.client_cert,
        "clientCertPassword": p.client_cert_password, "proxy": proxy_address(p.proxy.clone()),
        "proxyUser": login.user, "proxyPassword": login.password,
    })))
}

/// What a sign-in with `form` is for: a saved profile's form saved (its id is saved), or a profile added.
fn sign_in_of(form: &Form, prefs: &StoredPrefs) -> nori_core::settings::SignIn {
    use nori_core::settings::SignIn;
    match prefs.servers.iter().any(|s| s.id == form.id) {
        true => SignIn::Edited,
        false => SignIn::Added,
    }
}

/// The form's kind's provider.
fn info(form: &Form) -> Option<nori_core::providers::ProviderInfo> {
    crate::kinds().providers().into_iter().find(|p| p.kind == form.kind)
}

/// The profile as `form` has it typed, its proxy as the core reads it.
fn typed(form: &Form) -> Result<SavedServer, ProxyError> {
    let typed = SavedServer {
        id: form.id.clone(),
        kind: form.kind.clone(),
        name: form.name.trim().to_string(),
        url: address(&form.url),
        alt_url: address(&form.alt),
        user: form.user.trim().to_string(),
        password: form.password.clone(),
        jam_user: form.jam_user.clone(),
        jam_password: form.jam_password.clone(),
        api_key: form.key.trim().to_string(),
        legacy_auth: form.legacy_auth,
        allow_self_signed: form.self_signed,
        wifi_only: form.wifi_only,
        client_cert: form.client_cert.clone(),
        client_cert_password: form.client_cert_password.clone(),
        proxy: proxy_from_form(form.proxy.trim().to_string(), form.proxy_user.trim().to_string(), form.proxy_password.clone())?,
        ..SavedServer::default()
    };
    Ok(nori_core::settings::server_from_form(typed, form.headers.clone()))
}

/// The profile `form` asks for, of the fields its kind shows on the iPhone; else the `LOGIN_*` code for why
/// the form cannot be sent yet (a server's lacks an address, or both a user and an API key; its proxy is
/// not one).
fn draft(form: &Form) -> Result<SavedServer, i32> {
    let info = info(form).ok_or(LOGIN_INCOMPLETE)?;
    let typed = typed(form).map_err(|_| LOGIN_PROXY)?;
    let id = if form.id.is_empty() { nori_core::settings::new_server_id() } else { form.id.clone() };
    let base = SavedServer { id, kind: form.kind.clone(), own_address: form.own_address, sync_off: form.sync_off, ..SavedServer::default() };
    let profile = form_taken(base, &typed, &form_fields(&info, PLATFORM, &typed, !form.saved));
    crate::kinds().server_ready(profile.clone()).then_some(profile).ok_or(LOGIN_INCOMPLETE)
}

/// What the app calls a part of the form.
fn group_key(group: FieldGroup) -> &'static str {
    match group {
        FieldGroup::Profile => "profile",
        FieldGroup::Server => "server",
        FieldGroup::Account => "account",
        FieldGroup::Security => "security",
        FieldGroup::Network => "network",
    }
}

/// A field as the login form names it.
fn field_key(what: FormField) -> &'static str {
    match what {
        FormField::Name => "name",
        FormField::Address => "url",
        FormField::User => "user",
        FormField::Password => "password",
        FormField::JamUser => "jamUser",
        FormField::JamPassword => "jamPassword",
        FormField::SecondAddress => "alt",
        FormField::ApiKey => "key",
        FormField::Headers => "headers",
        FormField::LegacyAuth => "legacyAuth",
        FormField::SelfSigned => "selfSigned",
        FormField::WifiOnly => "wifiOnly",
        FormField::ClientCert => "clientCert",
        FormField::Proxy => "proxy",
        FormField::Folders => "folders",
    }
}

/// The kinds of profile the login page offers, as an owned result: `[{kind}]`, `kind` as the settings store
/// it.
#[no_mangle]
pub extern "C" fn nori_ios_providers() -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let rows: Vec<serde_json::Value> = crate::kinds().providers().into_iter().map(|p| serde_json::json!({ "kind": p.kind.id() })).collect();
        owned(serde_json::Value::from(rows))
    })
}

/// The fields the login form shows for `form` as typed, part by part, as an owned result:
/// `[{what, advanced, group}]`, `group` the part it is in (profile, server, account, security, network),
/// `what` the login form's key it fills (`proxy`: the proxy's entry, whose sheet
/// fills `proxy`, `proxyUser` and `proxyPassword`; `clientCert`: the certificate's, which
/// `nori_ios_import_cert` fills). An API key typed takes the user and password away.
///
/// # Safety
/// `form` transfers an owned input root.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_form_fields(form: Input) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let Ok(form) = read::<Form>(form) else { return std::ptr::null_mut() };
        let typed = typed(&form).unwrap_or_else(|_| SavedServer { kind: form.kind.clone(), api_key: form.key.trim().to_string(), ..SavedServer::default() });
        let fields = info(&form).map(|i| form_fields(&i, PLATFORM, &typed, !form.saved)).unwrap_or_default();
        let rows: Vec<serde_json::Value> = form_sections(&fields)
            .into_iter()
            .flat_map(|s| s.fields.into_iter().map(move |f| serde_json::json!({ "what": field_key(f), "advanced": s.advanced, "group": group_key(s.group) })))
            .collect();
        owned(serde_json::Value::from(rows))
    })
}

/// A fresh profile id, for a login page's form, to free.
#[no_mangle]
pub extern "C" fn nori_ios_new_id() -> *mut c_char {
    nori_core::door::door(|| {
        c(&nori_core::settings::new_server_id()).into_raw()
    })
}

/// Why `nori_ios_import_cert` took no certificate.
pub const CERT_FILE: i32 = 1;
pub const CERT_PASSWORD: i32 = 2;
pub const CERT_NOT_PKCS12: i32 = 3;
pub const CERT_UNSUPPORTED: i32 = 4;
pub const CERT_WRITE_FILE: i32 = 5;

/// The .p12 file at `path`, opened with `password`, kept under `data_dir` as profile `id`'s client
/// certificate: the name the form's `clientCert` takes, to free; NULL when it isn't taken, with a `CERT_*`
/// code in `error`.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL. `error` is NULL or a pointer this function writes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_import_cert(data_dir: *const c_char, id: *const c_char, path: *const c_char, password: *const c_char, error: *mut i32) -> *mut c_char {
    nori_core::door::door(|| {
        let profile = SavedServer { id: text(id), ..SavedServer::default() };
        match nori_core::cert::import_client_cert_file(Path::new(&text(data_dir)), profile, Path::new(&text(path)), text(password)) {
            Ok(p) => c(&p.client_cert).into_raw(),
            Err(e) => {
                if !error.is_null() {
                    use nori_core::cert::CertError;
                    unsafe {
                        *error = match e {
                            CertError::ReadFile | CertError::ReadIdentity => CERT_FILE,
                            CertError::WriteFile => CERT_WRITE_FILE,
                            CertError::Password => CERT_PASSWORD,
                            CertError::NotPkcs12 => CERT_NOT_PKCS12,
                            CertError::Unsupported => CERT_UNSUPPORTED,
                        }
                    };
                }
                std::ptr::null_mut()
            }
        }
    })
}

/// [`nori_ios_welcome_on`]'s events: a kind picked or dropped, Continue, a profile of a kind added, and back
/// from a kind's form.
pub const WELCOME_TOGGLED: i32 = 0;
pub const WELCOME_CONTINUE: i32 = 1;
pub const WELCOME_ADDED: i32 = 2;
pub const WELCOME_BACK: i32 = 3;
/// What [`nori_ios_welcome_on`] asks next: nothing, or the first run's questions.
pub const WELCOME_NOTHING: i32 = 0;
pub const WELCOME_QUESTIONS: i32 = 1;

/// A new first-run welcome (`WelcomeFlow`), the app's to hold and give to [`nori_ios_welcome_free`].
#[no_mangle]
pub extern "C" fn nori_ios_welcome_new() -> *mut WelcomeFlow {
    nori_core::door::door(|| {
        Box::into_raw(Box::default())
    })
}

/// # Safety
/// `flow` came from [`nori_ios_welcome_new`], and is not used after.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_welcome_free(flow: *mut WelcomeFlow) {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(flow) });
    })
}

/// The welcome takes `event` (`WELCOME_*`; `kind` the kind toggled or added, as the settings store it) and
/// answers what the app does next.
///
/// # Safety
/// `flow` came from [`nori_ios_welcome_new`]; `kind` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_welcome_on(flow: *mut WelcomeFlow, event: i32, kind: *const c_char) -> i32 {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        let flow = unsafe { &mut *flow };
        let kind = || ServerKind::from_id(&text(kind));
        let event = match event {
            WELCOME_TOGGLED => kind().map(|kind| WelcomeEvent::Toggled { source: WelcomeSource::Kind { kind } }),
            WELCOME_CONTINUE => Some(WelcomeEvent::Continue),
            WELCOME_ADDED => kind().map(|kind| WelcomeEvent::Added { kind }),
            WELCOME_BACK => Some(WelcomeEvent::Back),
            _ => None,
        };
        match event.map(|e| flow.on(e)) {
            Some(WelcomeDo::Questions) => WELCOME_QUESTIONS,
            _ => WELCOME_NOTHING,
        }
    })
}

/// The welcome as an owned result: `{picked: [kind], one, added: [kind]}`, the kinds picked as the settings store
/// them, `one` the kind whose form shows now, or null, and those a profile was added for.
///
/// # Safety
/// `flow` came from [`nori_ios_welcome_new`].
#[no_mangle]
pub unsafe extern "C" fn nori_ios_welcome(flow: *const WelcomeFlow) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        let flow = unsafe { &*flow };
        let picked: Vec<String> = flow.picked.iter().filter_map(|s| if let WelcomeSource::Kind { kind } = s { Some(kind.id().to_string()) } else { None }).collect();
        owned(serde_json::json!({ "picked": picked, "one": flow.one().map(|k| k.id().to_string()), "added": flow.added.iter().map(ServerKind::id).collect::<Vec<_>>() }))
    })
}

/// Why the proxy's sheet's fields are not a proxy, for `nori_ios_proxy`.
pub const PROXY_NOT_SOCKS5: i32 = 1;
pub const PROXY_HOST: i32 = 2;
pub const PROXY_PORT: i32 = 3;
pub const PROXY_LOGIN: i32 = 4;

/// The proxy the sheet's `address`, `user` and `password` give, as the page shows it: `host:port`, or
/// empty for none (an empty address). NULL when they are not a proxy, with a `PROXY_*` code in `error`.
/// Free with `nori_ios_free`.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL. `error` is NULL or a pointer this function writes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_proxy(address: *const c_char, user: *const c_char, password: *const c_char, error: *mut i32) -> *mut c_char {
    nori_core::door::door(|| {
        match proxy_from_form(text(address), text(user), text(password)) {
            Ok(proxy) => c(&proxy_address(proxy)).into_raw(),
            Err(e) => {
                if !error.is_null() {
                    unsafe { *error = proxy_error(e) };
                }
                std::ptr::null_mut()
            }
        }
    })
}

fn proxy_error(e: ProxyError) -> i32 {
    match e {
        ProxyError::NotSocks5 => PROXY_NOT_SOCKS5,
        ProxyError::Host => PROXY_HOST,
        ProxyError::Port => PROXY_PORT,
        ProxyError::Login => PROXY_LOGIN,
    }
}

/// Checks the profile with its provider (a server is pinged) and, when it passes, saves it as
/// [`sign_in_of`] says: a new one as the active one ([`LOGIN_OK`]: the app opens it); a saved one, or a
/// group's new member, without changing which is in use, the profile open taking it in place
/// ([`LOGIN_KEPT`]; [`LOGIN_OK`] with none open).
pub(crate) fn login(dir: &Path, form: &Form, on: &Login) -> (i32, Option<String>) {
    let draft = match draft(form) {
        Ok(draft) => draft,
        Err(code) => return (code, None),
    };
    let settings = match settings(dir) {
        Ok(v) => v,
        Err(e) => return (LOGIN_DATABASE, Some(e)),
    };
    let how = sign_in_of(form, &settings.current().unwrap_or_default());
    let kept = how != nori_core::settings::SignIn::Added;
    let Some(answer) = block_on(on.run(log_in(&crate::kinds(), Http::for_profile(&draft, dir), &settings, draft, how))) else {
        return (LOGIN_CANCELLED, None);
    };
    match answer {
        Ok(p) => {
            settings.writer.flush();
            let taken = kept && crate::session::with_session(|s| s.profile_saved(&p.id)).is_some();
            (if taken || p.playback_provider { LOGIN_KEPT } else { LOGIN_OK }, None)
        }
        Err(e) => fail(e),
    }
}

/// The active server as an owned result, `{label, kind}` (`{}` when none are saved); NULL for an
/// unreadable path.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_active(data_dir: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let dir = text(data_dir);
        if dir.is_empty() {
            return std::ptr::null_mut();
        }
        match active(Path::new(&dir)) {
            Ok(found) => {
                let row = found.map_or(serde_json::json!({}), |(label, kind)| serde_json::json!({ "label": label, "kind": kind.id() }));
                owned(row)
            }
            Err(_) => std::ptr::null_mut(),
        }
    })
}

/// What repairing the damaged app database did as it opened, as an owned result: `{lost, saved}`, `lost`
/// the `UserData` names; NULL when nothing was repaired or the path is unreadable.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_repair(data_dir: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let dir = text(data_dir);
        // The app's settings, the session's too: a repair its core asked for may be kept there alone.
        match settings(Path::new(&dir)).ok().filter(|_| !dir.is_empty()).and_then(|settings| settings.repair()) {
            Some(repair) => owned(serde_json::to_value(repair).expect("plain data")),
            None => std::ptr::null_mut(),
        }
    })
}

/// The app has said what `nori_ios_repair` answered: it is not said again.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_repair_said(data_dir: *const c_char) {
    nori_core::door::door(|| {
        let dir = text(data_dir);
        if let Some(settings) = settings(Path::new(&dir)).ok().filter(|_| !dir.is_empty()) {
            settings.repair_said();
            settings.writer.flush();
        }
    })
}

/// 1 when saving `form` gives a synced profile an address the other devices do not have: the app asks who
/// uses it, and sends the answer as the form's `ownAddress`, true for this iPhone only.
///
/// # Safety
/// `form` transfers an owned input root.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_address_asked(form: Input) -> i32 {
    nori_core::door::door_or(0, || {
        let Ok(form) = read::<Form>(form) else { return 0 };
        i32::from(draft(&form).is_ok_and(crate::sync::asks_address))
    })
}

/// One sign-in, which its page can take back until its profile is kept.
#[derive(Default)]
pub struct Login(Mutex<Stage>);

#[derive(Default)]
enum Stage {
    /// Not sent yet, or the server is still to answer: what wakes its thread.
    #[default]
    Open,
    Waiting(Waker),
    Cancelled,
    Kept,
}

impl Login {
    fn stage(&self) -> std::sync::MutexGuard<'_, Stage> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether nothing of it is kept, now or later. False once its profile was saved.
    fn cancel(&self) -> bool {
        let mut stage = self.stage();
        match std::mem::replace(&mut *stage, Stage::Cancelled) {
            Stage::Kept => {
                *stage = Stage::Kept;
                return false;
            }
            Stage::Waiting(thread) => thread.wake(),
            Stage::Open | Stage::Cancelled => {}
        }
        true
    }

    /// `log_in` to its end, or `None` once cancelled. It saves in the same step that takes the server's answer, and
    /// every step holds the stage: a cancel comes before all of that step or after it. No step waits for the network.
    async fn run<T, E>(&self, log_in: impl Future<Output = Result<T, E>>) -> Option<Result<T, E>> {
        let mut log_in = std::pin::pin!(log_in);
        std::future::poll_fn(|cx| {
            let mut stage = self.stage();
            if matches!(*stage, Stage::Cancelled) {
                return Poll::Ready(None);
            }
            match log_in.as_mut().poll(cx) {
                Poll::Ready(answer) => {
                    *stage = if answer.is_ok() { Stage::Kept } else { Stage::Open };
                    Poll::Ready(Some(answer))
                }
                Poll::Pending => {
                    *stage = Stage::Waiting(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

/// A sign-in to send with [`nori_ios_login`], once; freed with [`nori_ios_login_free`].
#[no_mangle]
pub extern "C" fn nori_ios_login_new() -> *mut Login {
    nori_core::door::door(|| Box::into_raw(Box::default()))
}

/// Takes `login` back, sent or not: 1 when nothing of it is kept, now or later. 0 once its profile was saved, whose
/// answer is on its way. Any thread; does not block.
///
/// # Safety
/// `login` is from [`nori_ios_login_new`] and not freed, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_login_cancel(login: *const Login) -> i32 {
    nori_core::door::door(|| i32::from(unsafe { login.as_ref() }.is_none_or(Login::cancel)))
}

/// # Safety
/// `login` is from [`nori_ios_login_new`], freed once and not in use, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_login_free(login: *mut Login) {
    nori_core::door::door(|| {
        if !login.is_null() {
            drop(unsafe { Box::from_raw(login) });
        }
    })
}

/// Checks the address and saves the profile as the active server. Does not open playback.
/// Returns a [`LOGIN_OK`] code, [`LOGIN_CANCELLED`] when `login` was taken back. `detail`, when not NULL, receives a string to free, or NULL.
///
/// # Safety
/// Strings are NUL-terminated UTF-8 or NULL. `form` transfers an owned input root. `login` is from
/// [`nori_ios_login_new`] and not freed until this returns. `detail` is NULL or a pointer this function writes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_login(
    data_dir: *const c_char,
    form: Input,
    login: *const Login,
    detail: *mut *mut c_char,
) -> i32 {
    nori_core::door::door_or(LOGIN_OTHER, || {
        if !detail.is_null() {
            unsafe { *detail = std::ptr::null_mut() };
        }
        let dir = text(data_dir);
        if dir.is_empty() {
            return LOGIN_DATABASE;
        }
        let Ok(form) = read::<Form>(form) else { return LOGIN_INCOMPLETE };
        let Some(on) = (unsafe { login.as_ref() }) else { return LOGIN_OTHER };
        let (code, extra) = self::login(Path::new(&dir), &form, on);
        if !detail.is_null() {
            if let Some(extra) = extra.filter(|s| !s.is_empty()) {
                unsafe { *detail = c(&extra).into_raw() };
            }
        }
        code
    })
}

/// The profiles page's rows as an owned result: `[{id, label, name, url, active, kind, waits, icon, letter,
/// picture, own, drops, group}]` ([`servers`]). NULL for an unreadable path.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_servers(data_dir: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let dir = text(data_dir);
        let Ok(rows) = servers(Path::new(&dir)) else {
            return std::ptr::null_mut();
        };
        owned(serde_json::Value::from(rows))
    })
}

/// Makes saved server `id` active (1) or finds none with that id (0). The open session keeps playing
/// the old one until `nori_ios_reopen`.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_pick_server(data_dir: *const c_char, id: *const c_char) -> i32 {
    nori_core::door::door(|| {
        i32::from(pick(Path::new(&text(data_dir)), &text(id)).unwrap_or(false))
    })
}

/// Saved server `id`'s circle shows `icon`, one of `nori_ios_profile_icons`' ids; an unknown icon changes
/// nothing.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_set_server_icon(data_dir: *const c_char, id: *const c_char, icon: *const c_char) {
    nori_core::door::door(|| {
        if let Some(icon) = ProfileIcon::from_id(&text(icon)) {
            let _ = set_icon(Path::new(&text(data_dir)), &text(id), icon);
        }
    })
}

/// Makes a group called `name`, no members yet: its id as a string to free, NULL when it could not be kept.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_new_group(data_dir: *const c_char, name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| match group_made(Path::new(&text(data_dir)), &text(name)) {
        Ok(id) => c(&id).into_raw(),
        Err(_) => std::ptr::null_mut(),
    })
}

/// Saved profile `id`'s circle shows the picture in the file at `path` ([`picture_picked`]): 0 when kept,
/// else why not: 1 too large, 2 no picture nori reads, 3 not saved.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_profile_picture(data_dir: *const c_char, id: *const c_char, path: *const c_char) -> i32 {
    nori_core::door::door(|| match picture_picked(Path::new(&text(data_dir)), &text(id), Path::new(&text(path))) {
        Ok(()) => 0,
        Err(nori_covers::PictureError::TooLarge) => 1,
        Err(nori_covers::PictureError::Unreadable) => 2,
        Err(nori_covers::PictureError::NotKept) => 3,
    })
}

/// Saved profiles `onto` and `id` as a new group called `name` ([`grouped`]), as a row's `drops` offer
/// it. 1 when the profile open must open again (nori_ios_reopen).
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_group_profiles(data_dir: *const c_char, onto: *const c_char, id: *const c_char, name: *const c_char) -> i32 {
    nori_core::door::door(|| grouped(Path::new(&text(data_dir)), &text(onto), &text(id), &text(name)).map_or(0, i32::from))
}

/// Saved profile `id` as the login form has it, for its Edit (`LoginPage`), as an owned result; NULL for one
/// not saved or an unreadable path.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_profile_form(data_dir: *const c_char, id: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| match saved_form(Path::new(&text(data_dir)), &text(id)) {
        Ok(Some(form)) => owned(form),
        _ => std::ptr::null_mut(),
    })
}

/// Group `id`'s items show the member each comes from (`on`), or not.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sources_shown(data_dir: *const c_char, id: *const c_char, on: bool) {
    nori_core::door::door(|| {
        let _ = sources_shown(Path::new(&text(data_dir)), &text(id), on);
    })
}

/// What a door saving `doing` answers: its code, or -1 when it couldn't be saved.
fn saved_code(doing: &str, done: Result<impl Into<i32>, String>) -> i32 {
    done.map_or_else(|e| {
        nori_core::alog::info(&format!("{doing}: {e}"));
        -1
    }, Into::into)
}

/// Changes a group member's playback role. Returns 1 to reopen, -1 if saving failed.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_group_playback_only(data_dir: *const c_char, group: *const c_char, member: *const c_char, on: bool) -> i32 {
    nori_core::door::door(|| saved_code("changing a group member's playback role", playback_only(Path::new(&text(data_dir)), &text(group), &text(member), on)))
}

/// The profiles playback-only profile `id`, in no group, can play for, the one in use first, as an
/// owned result: their ids. NULL for an unreadable path.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playback_targets(data_dir: *const c_char, id: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| match pair_targets(Path::new(&text(data_dir)), &text(id)) {
        Ok(ids) => owned(serde_json::Value::from(ids)),
        Err(_) => std::ptr::null_mut(),
    })
}

/// Has playback-only profile `id` play for `target`, `name` being what that one is called here. 1 when the
/// profile open must open again (nori_ios_reopen), 2 when it plays on, 0 when nothing changed, -1 when it
/// couldn't be saved.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playback_paired(data_dir: *const c_char, id: *const c_char, target: *const c_char, name: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let done = paired(Path::new(&text(data_dir)), &text(id), &text(target), &text(name));
        saved_code("pairing a playback-only profile", done.map(|reopen| reopen.map_or(0, |reopen| if reopen { 1 } else { 2 })))
    })
}

/// The saved profiles that can be added to group `group`, as an owned result: their ids. NULL for an
/// unreadable path.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_group_candidates(data_dir: *const c_char, group: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| match candidates(Path::new(&text(data_dir)), &text(group)) {
        Ok(ids) => owned(serde_json::Value::from(ids)),
        Err(_) => std::ptr::null_mut(),
    })
}

/// Renames saved server `id`; blank, it is called after its provider again.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_rename_server(data_dir: *const c_char, id: *const c_char, name: *const c_char) {
    nori_core::door::door(|| {
        let _ = rename(Path::new(&text(data_dir)), &text(id), &text(name));
    })
}

/// Where saved profile `id` can move, as an owned result: `[{group, before, label, empties, emptied}]`
/// ([`places`]). NULL for an unreadable path.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_profile_places(data_dir: *const c_char, id: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| match places(Path::new(&text(data_dir)), &text(id)) {
        Ok(rows) => owned(serde_json::Value::from(rows)),
        Err(_) => std::ptr::null_mut(),
    })
}

/// Placement for a zero-based index among members with the same role, as an owned result.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_group_member_place(data_dir: *const c_char, group: *const c_char, member: *const c_char, index: u32) -> *mut serde_json::Value {
    nori_core::door::door(|| match member_place(Path::new(&text(data_dir)), &text(group), &text(member), index) {
        Ok(Some(row)) => owned(row),
        _ => std::ptr::null_mut(),
    })
}

/// Where saved profile `id`, held on the page with the folders `folded` shut (ids, one per line), is let
/// go with `above` of the other rows over it, `under` (1) once under the whole list, as an owned result:
/// `{group, before, label, empties, emptied, at}` ([`slot`]). NULL where it stays, or for an unreadable path.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_profile_slot(data_dir: *const c_char, id: *const c_char, folded: *const c_char, above: u32, under: i32) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let folded: Vec<String> = text(folded).lines().filter(|l| !l.is_empty()).map(str::to_string).collect();
        match slot(Path::new(&text(data_dir)), &text(id), &folded, above, under == 1) {
            Ok(Some(row)) => owned(row),
            _ => std::ptr::null_mut(),
        }
    })
}

/// Moves saved profile `id` into group `group` (empty for none) in front of `before` (empty for the end),
/// once the groups it empties are `agreed` (their ids, one per line, from `emptied`), removing them
/// ([`place`]). 1 when the profile open must open again (nori_ios_reopen), -1 when the move couldn't be
/// saved (nothing moved), 0 otherwise.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_place_profile(data_dir: *const c_char, id: *const c_char, group: *const c_char, before: *const c_char, agreed: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let agreed: Vec<String> = text(agreed).lines().filter(|l| !l.is_empty()).map(str::to_string).collect();
        saved_code("moving a profile", place(Path::new(&text(data_dir)), &text(id), &text(group), &text(before), &agreed))
    })
}

/// The icons a profile's circle can show, in the picker's order, as an owned result: `["letter", ...]`.
#[no_mangle]
pub extern "C" fn nori_ios_profile_icons() -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let ids: Vec<&str> = profile_icons().into_iter().map(ProfileIcon::id).collect();
        owned(serde_json::Value::from(ids))
    })
}

/// Sync this profile on (1) or off for saved server `id`; off with `elsewhere` 1, the other devices remove it
/// too.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_profile_sync(data_dir: *const c_char, id: *const c_char, on: i32, elsewhere: i32) {
    nori_core::door::door(|| {
        let id = text(id);
        if on == 0 {
            crate::sync::sync_off(&id, elsewhere != 0);
        }
        if let Ok(settings) = settings(Path::new(&text(data_dir))) {
            nori_host::profile_look(&settings, &id, |p| p.sync_off = on == 0);
            settings.writer.flush();
        }
    })
}

/// Forgets saved server `id`, and its rows and downloads. 1 when the server in use opens again
/// (nori_ios_reopen): another is in use now, or the group in use lost it as a member; -1 when the removal
/// couldn't be saved (nothing changed).
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remove_server(data_dir: *const c_char, id: *const c_char) -> i32 {
    nori_core::door::door(|| saved_code("removing a profile", remove(Path::new(&text(data_dir)), &text(id))))
}

/// Saved server `id`'s scrobbling accounts as an owned result: `[{id, kind, user, host, on}]`, `kind` as the
/// settings store it, `host` the address's, empty for the kind's own service. NULL for an unreadable path.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_scrobblers(data_dir: *const c_char, id: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        let Ok(settings) = settings(Path::new(&text(data_dir))) else { return std::ptr::null_mut() };
        let id = text(id);
        let accounts = settings.prefs(|p| p.servers.iter().find(|s| s.id == id).map(|s| s.scrobblers.clone()).unwrap_or_default());
        let rows: Vec<serde_json::Value> = accounts
            .iter()
            .map(|a| serde_json::json!({ "id": a.id, "kind": a.kind.id(), "user": a.user, "host": nori_core::settings::label("", &a.url), "on": a.on }))
            .collect();
        owned(serde_json::Value::from(rows))
    })
}

/// Whether saved server `id` is told what plays itself, first in its scrobbling list: 1 on, 0 off, -1
/// where its rules have it take none (the open profile's as its session has them).
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_scrobble_itself(data_dir: *const c_char, id: *const c_char) -> i32 {
    nori_core::door::door_or(-1, || {
        let Ok(settings) = settings(Path::new(&text(data_dir))) else { return -1 };
        let (prefs, id) = (settings.current().unwrap_or_default(), text(id));
        let Some(profile) = prefs.servers.iter().find(|s| s.id == id) else { return -1 };
        let open = (prefs.active_server_id == id).then(|| crate::session::with_session(|s| s.rules().scrobbles)).flatten();
        match open.unwrap_or_else(|| crate::kinds().rules_of(profile.clone(), false).scrobbles) {
            true => i32::from(!profile.scrobble_off),
            false => -1,
        }
    })
}

/// Saved server `id` told what plays itself (non-zero), or not.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_switch_scrobble_itself(data_dir: *const c_char, id: *const c_char, on: i32) {
    nori_core::door::door(|| {
        if let Ok(settings) = settings(Path::new(&text(data_dir))) {
            nori_host::server_scrobble_switched(&settings, &text(id), on != 0);
            settings.writer.flush();
        }
    })
}

/// Saved server `id`'s scrobbling account `account` turned on (non-zero) or off.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_switch_scrobbler(data_dir: *const c_char, id: *const c_char, account: *const c_char, on: i32) {
    nori_core::door::door(|| {
        if let Ok(settings) = settings(Path::new(&text(data_dir))) {
            nori_host::scrobbler_switched(&settings, &text(id), &text(account), on != 0);
            settings.writer.flush();
        }
    })
}

/// Saved server `id` without its scrobbling account `account`.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remove_scrobbler(data_dir: *const c_char, id: *const c_char, account: *const c_char) {
    nori_core::door::door(|| {
        if let Ok(settings) = settings(Path::new(&text(data_dir))) {
            nori_host::scrobbler_removed(&settings, &text(id), &text(account));
            settings.writer.flush();
        }
    })
}

/// The kinds of scrobbling account a profile can add, with the fields each asks, as an owned result
/// (`nori_core::scrobblers::scrobbler_kinds_value`).
#[no_mangle]
pub extern "C" fn nori_ios_scrobbler_kinds() -> *mut serde_json::Value {
    nori_core::door::door(|| {
        owned(nori_core::scrobblers::scrobbler_kinds_value())
    })
}

/// A token to allow on the scrobbling service's page for the account `form` describes (as
/// [`nori_ios_add_scrobbler`] takes it), as an owned result: `{token, page}`. Blocks on the network. NULL
/// when there is none, with a [`LOGIN_OK`] code's failure in `code` and `detail` as [`nori_ios_login`]'s.
///
/// # Safety
/// `form` transfers an owned input root. `code` and `detail` are NULL or pointers this function writes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_scrobbler_approval(form: Input, code: *mut i32, detail: *mut *mut c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        if !code.is_null() {
            // A panic answers NULL with this.
            unsafe { *code = LOGIN_OTHER };
        }
        if !detail.is_null() {
            unsafe { *detail = std::ptr::null_mut() };
        }
        let v = form.unwrap_or_default();
        let found = nori_core::scrobblers::ScrobblerForm::from_fields(v["kind"].as_str().unwrap_or_default(), &v["fields"], "")
            .ok_or((LOGIN_INCOMPLETE, None))
            .and_then(|form| crate::session::server().map(|(client, _)| (client, form)).ok_or((LOGIN_DATABASE, None)))
            .and_then(|(client, form)| block_on(client.scrobbler_approval(form)).map_err(fail));
        let (failed, extra) = match found {
            Ok(a) => return owned(serde_json::json!({ "token": a.token, "page": a.page })),
            Err(f) => f,
        };
        if !code.is_null() {
            unsafe { *code = failed };
        }
        if let (false, Some(extra)) = (detail.is_null(), extra.filter(|s| !s.is_empty())) {
            unsafe { *detail = c(&extra).into_raw() };
        }
        std::ptr::null_mut()
    })
}

/// Signs in to the scrobbling account `form` describes, `{kind, fields: {id: typed}, approved}` by the ids
/// [`nori_ios_scrobbler_kinds`] gives, `approved` the token allowed on the service's page where it signs
/// in there ([`nori_ios_scrobbler_approval`]), and keeps it in saved server `id`. Blocks on the network. Returns a
/// [`LOGIN_OK`] code, `detail` as [`nori_ios_login`]'s; [`LOGIN_DATABASE`] while no profile is open.
///
/// # Safety
/// Strings are NUL-terminated UTF-8 or NULL. `form` transfers an owned input root. `detail` is NULL or a pointer this function writes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_add_scrobbler(data_dir: *const c_char, id: *const c_char, form: Input, detail: *mut *mut c_char) -> i32 {
    nori_core::door::door_or(LOGIN_OTHER, || {
        if !detail.is_null() {
            unsafe { *detail = std::ptr::null_mut() };
        }
        let v = form.unwrap_or_default();
        let Some(form) = nori_core::scrobblers::ScrobblerForm::from_fields(v["kind"].as_str().unwrap_or_default(), &v["fields"], v["approved"].as_str().unwrap_or_default()) else {
            return LOGIN_INCOMPLETE;
        };
        let (Ok(settings), Some(client)) = (settings(Path::new(&text(data_dir))), crate::session::server().map(|(client, _)| client)) else { return LOGIN_DATABASE };
        let (code, extra) = match block_on(client.sign_in_scrobbler(form)) {
            Ok(account) => {
                nori_host::scrobbler_kept(&settings, &text(id), account);
                settings.writer.flush();
                (LOGIN_OK, None)
            }
            Err(e) => fail(e),
        };
        if let (false, Some(extra)) = (detail.is_null(), extra.filter(|s| !s.is_empty())) {
            unsafe { *detail = c(&extra).into_raw() };
        }
        code
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use super::*;
    use nori_core::providers::profile_activated;

    /// Writes `profile` as the active server and waits until the database has it.
    fn keep(dir: &Path, profile: SavedServer) -> Result<(), String> {
        let settings = settings(dir)?;
        settings.put(profile_activated(settings.current().unwrap_or_default(), profile));
        settings.writer.flush();
        Ok(())
    }

    /// The process holds one session: the tests that open it take turns.
    fn no_session() -> std::sync::MutexGuard<'static, ()> {
        crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn profile(id: &str, user: &str) -> SavedServer {
        SavedServer {
            id: id.into(),
            url: format!("http://127.0.0.1:9/{id}"),
            user: user.into(),
            ..SavedServer::default()
        }
    }

    /// A form signs in as it was opened: on a saved profile an edit, else an addition.
    #[test]
    fn a_form_signs_in_as_it_was_opened() {
        use nori_core::settings::SignIn;
        let prefs = StoredPrefs { servers: vec![profile("one", "ada")], ..StoredPrefs::default() };
        let form = |id: &str| serde_json::from_value::<Form>(serde_json::json!({ "id": id })).unwrap();
        assert_eq!(sign_in_of(&form("one"), &prefs), SignIn::Edited);
        assert_eq!(sign_in_of(&form("new"), &prefs), SignIn::Added);
    }

    /// A saved profile's Edit opens on what it is saved with: its form, sent unchanged, is that profile.
    #[test]
    fn a_saved_profiles_form_holds_what_it_saved() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-saved-form");
        let proxy = nori_core::proxy::proxy_from_form("10.0.0.1:1080".into(), "pu".into(), "pp".into()).unwrap();
        let headers = std::collections::HashMap::from([("X-A".to_string(), "1".to_string())]);
        let saved = SavedServer { name: "Home".into(), password: "pw".into(), alt_url: "http://10.0.0.2".into(), headers, legacy_auth: true, proxy, ..profile("one", "ada") };
        keep(dir.path(), saved.clone()).unwrap();
        let form = serde_json::from_value::<Form>(saved_form(dir.path(), "one").unwrap().expect("saved")).unwrap();
        let typed = typed(&form).unwrap();
        assert_eq!(typed, saved);
        assert!(saved_form(dir.path(), "two").unwrap().is_none());
    }

    #[test]
    fn editing_jellyfin_keeps_the_device_session_out_of_the_form() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-jellyfin-form");
        let saved = SavedServer { kind: ServerKind::Jellyfin, api_key: "private".into(), ..profile("one", "ada") };
        keep(dir.path(), saved).unwrap();
        let saved = saved_form(dir.path(), "one").unwrap().unwrap();
        assert!(!saved.to_string().contains("private"));
        let form = serde_json::from_value::<Form>(saved).unwrap();
        assert!(form.key.is_empty());
        assert_eq!(form.kind, ServerKind::Jellyfin);
        assert_eq!(form.user, "ada");
    }

    #[test]
    fn a_server_picked_on_the_welcome_shows_its_form_then_the_questions() {
        let read = |flow: *const WelcomeFlow| -> serde_json::Value {
            let raw = unsafe { nori_ios_welcome(flow) };
            unsafe { crate::value::take(raw) }
        };
        let server = CString::new("subsonic").unwrap();
        let on = |flow, event| unsafe { nori_ios_welcome_on(flow, event, server.as_ptr()) };
        let flow = nori_ios_welcome_new();
        assert_eq!(on(flow, WELCOME_TOGGLED), WELCOME_NOTHING);
        assert_eq!(read(flow), serde_json::json!({ "picked": ["subsonic"], "one": null, "added": [] }));
        on(flow, WELCOME_CONTINUE);
        assert_eq!(read(flow)["one"], "subsonic");
        on(flow, WELCOME_BACK);
        assert_eq!(read(flow)["one"], serde_json::Value::Null, "back on the sources");
        on(flow, WELCOME_CONTINUE);
        assert_eq!(on(flow, WELCOME_ADDED), WELCOME_QUESTIONS);
        unsafe { nori_ios_welcome_free(flow) };

        // Two picked: the list goes on after the first is signed in, and Continue ends it.
        let flow = nori_ios_welcome_new();
        on(flow, WELCOME_TOGGLED);
        let local = CString::new("local").unwrap();
        unsafe { nori_ios_welcome_on(flow, WELCOME_TOGGLED, local.as_ptr()) };
        on(flow, WELCOME_CONTINUE);
        assert_eq!(on(flow, WELCOME_ADDED), WELCOME_NOTHING);
        assert_eq!(read(flow), serde_json::json!({ "picked": ["subsonic", "local"], "one": null, "added": ["subsonic"] }));
        assert_eq!(on(flow, WELCOME_CONTINUE), WELCOME_QUESTIONS);
        unsafe { nori_ios_welcome_free(flow) };
    }

    #[test]
    fn a_picked_server_becomes_active_and_a_removed_one_hands_over() {
        let dir = nori_testdir::TempDir::new("ios-pick");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        assert_eq!(active(dir.path()).unwrap().unwrap().0, "bob");
        assert!(pick(dir.path(), "one").unwrap());
        assert!(!pick(dir.path(), "nope").unwrap());
        assert_eq!(active(dir.path()).unwrap().unwrap().0, "ada");
        remove(dir.path(), "one").unwrap();
        let left = servers(dir.path()).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!((&left[0]["id"], &left[0]["active"]), (&serde_json::json!("two"), &serde_json::json!(true)));
    }

    /// A plugin's profile is listed as one that never opens here; a server's opens.
    #[test]
    fn a_plugin_profile_is_listed_as_waiting() {
        let dir = nori_testdir::TempDir::new("ios-waits");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), SavedServer { kind: ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, ..profile("two", "") }).unwrap();
        let waits: Vec<_> = servers(dir.path()).unwrap().iter().map(|s| (s["id"].clone(), s["waits"].clone())).collect();
        assert_eq!(waits, [(serde_json::json!("one"), serde_json::json!(false)), (serde_json::json!("two"), serde_json::json!(true))]);
    }

    /// A chosen icon is listed with its profile, the others' stay; the letter is who signs in, else the
    /// name, else the address's host.
    #[test]
    fn a_chosen_icon_is_listed_with_its_letter() {
        let dir = nori_testdir::TempDir::new("ios-icon");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), SavedServer { url: "https://music.example.com/x".into(), ..profile("two", "") }).unwrap();
        set_icon(dir.path(), "two", ProfileIcon::LookUp).unwrap();
        set_icon(dir.path(), "nope", ProfileIcon::Think).unwrap();
        let rows: Vec<_> = servers(dir.path()).unwrap().iter().map(|s| (s["id"].clone(), s["icon"].clone(), s["letter"].clone())).collect();
        let row = |id: &str, icon: &str, letter: &str| (serde_json::json!(id), serde_json::json!(icon), serde_json::json!(letter));
        assert_eq!(rows, [row("one", "letter", "A"), row("two", "look-up", "M")]);
    }

    /// A picked file nori can't read is refused, the circle as it was; a picture is kept and shown on its
    /// row, which then keeps one, and goes with the profile's next icon.
    #[test]
    fn a_picked_picture_shows_on_its_row() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-picture");
        keep(dir.path(), profile("one", "ada")).unwrap();
        let picked = dir.path().join("picked.jpg");
        let row = || servers(dir.path()).unwrap().remove(0);
        let circle = |r: serde_json::Value| (r["icon"].clone(), r["picture"].is_string(), r["own"].clone());
        std::fs::write(&picked, b"no picture").unwrap();
        assert_eq!(picture_picked(dir.path(), "one", &picked), Err(nori_covers::PictureError::Unreadable));
        assert_eq!(circle(row()), (serde_json::json!("letter"), false, serde_json::json!(false)));
        std::fs::write(&picked, include_bytes!("../../covers/testdata/photo.jpg")).unwrap();
        picture_picked(dir.path(), "one", &picked).unwrap();
        assert_eq!(circle(row()), (serde_json::json!("picture"), true, serde_json::json!(true)));
        set_icon(dir.path(), "one", ProfileIcon::Think).unwrap();
        assert_eq!(circle(row()), (serde_json::json!("think"), false, serde_json::json!(false)));
    }

    /// A row says what dropping it on another does: a lone profile goes into a group, or makes one with
    /// another lone profile; a group drops nowhere. Two grouped are one group of both.
    #[test]
    fn a_row_says_where_it_drops() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-drops");
        for (id, user) in [("one", "ada"), ("two", "bob"), ("three", "cy")] {
            keep(dir.path(), profile(id, user)).unwrap();
        }
        let g = group_made(dir.path(), "Home").unwrap();
        place(dir.path(), "three", &g, "", &[]).unwrap();
        let drops = |id: &str| servers(dir.path()).unwrap().into_iter().find(|s| s["id"] == id).unwrap()["drops"].clone();
        let mut onto = serde_json::Map::new();
        onto.insert("two".into(), "group".into());
        onto.insert(g.clone(), "into".into());
        assert_eq!(drops("one"), serde_json::Value::Object(onto));
        assert_eq!(drops(&g), serde_json::json!({}));
        grouped(dir.path(), "two", "one", " Pair ").unwrap();
        let rows = servers(dir.path()).unwrap();
        let pair = rows.iter().find(|s| s["label"] == "Pair").expect("the new group");
        let mut members: Vec<_> = rows.iter().filter(|r| r["group"] == pair["id"]).map(|m| m["id"].as_str().unwrap().to_string()).collect();
        members.sort();
        assert_eq!((rows.len(), members), (5, vec!["one".to_string(), "two".to_string()]));
    }

    #[test]
    fn playback_roles_follow_the_active_group_and_leave_one_library() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-playback-only");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        let group = group_made(dir.path(), "Home").unwrap();
        let choices = || servers(dir.path()).unwrap().into_iter().find(|r| r["id"] == group).unwrap()["playback"].clone();
        place(dir.path(), "one", &group, "", &[]).unwrap();
        let only = choices();
        assert_eq!(only[0]["id"], "one");
        assert_eq!(only[0]["on"], false);
        assert_eq!(only[0]["enabled"], false);
        place(dir.path(), "two", &group, "", &[]).unwrap();
        pick(dir.path(), &group).unwrap();
        assert!(playback_only(dir.path(), &group, "two", true).unwrap());
        let shown = choices();
        assert_eq!(shown[0]["enabled"], false);
        assert_eq!(shown[1]["on"], true);
        assert!(!playback_only(dir.path(), &group, "one", true).unwrap());
        assert_eq!(choices(), shown);
        assert!(playback_only(dir.path(), &group, "two", false).unwrap());
        assert_eq!(choices()[0]["enabled"], true);
    }

    fn player(id: &str) -> SavedServer {
        SavedServer { id: id.into(), name: id.into(), kind: ServerKind::Plugin { id: "tunes".into() }, playback_provider: true, ..SavedServer::default() }
    }

    #[test]
    fn a_playback_profile_pairs_with_the_library_in_use_as_a_group() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-pair");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), player("p")).unwrap();
        let row = |id: &str| servers(dir.path()).unwrap().into_iter().find(|r| r["id"] == id).unwrap();
        assert_eq!((&row("p")["pairs"], &row("one")["pairs"]), (&true.into(), &false.into()));
        assert_eq!(pair_targets(dir.path(), "p").unwrap(), ["one"]);
        assert_eq!(paired(dir.path(), "p", "one", "Ada").unwrap(), Some(true));
        let group = row("p")["group"].as_str().unwrap().to_string();
        assert_eq!((row("one")["group"].as_str().unwrap(), &row("p")["pairs"]), (group.as_str(), &false.into()));
        let made = row(&group);
        assert_eq!((&made["active"], &made["label"]), (&true.into(), &"Ada".into()));
        let locked = made["playback"].as_array().unwrap().iter().find(|m| m["id"] == "p").unwrap().clone();
        assert_eq!((&locked["on"], &locked["enabled"]), (&true.into(), &false.into()));
        assert!(pair_targets(dir.path(), "p").unwrap().is_empty());
    }

    #[test]
    fn member_order_uses_the_same_provider_roles_as_the_profiles_page() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-member-order");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), player("audio")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        let group = group_made(dir.path(), "Home").unwrap();
        for id in ["one", "audio", "two"] {
            place(dir.path(), id, &group, "", &[]).unwrap();
        }
        let to = member_place(dir.path(), &group, "one", 1).unwrap().unwrap();
        assert_eq!(to["before"], "");
        assert_eq!(to["group"], group);
        place(dir.path(), "one", &group, to["before"].as_str().unwrap(), &[]).unwrap();
        let page = servers(dir.path()).unwrap();
        let roles = page.iter().find(|row| row["id"] == group).unwrap()["playback"].as_array().unwrap();
        let library: Vec<_> = roles.iter().filter(|row| row["on"] == false).map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(library, ["two", "one"]);
        assert!(member_place(dir.path(), &group, "audio", 1).unwrap().is_none());
    }

    #[test]
    fn pairing_with_another_library_leaves_the_one_in_use_open() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-pair-elsewhere");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        keep(dir.path(), player("p")).unwrap();
        assert_eq!(pair_targets(dir.path(), "p").unwrap(), ["two", "one"]);
        assert_eq!(paired(dir.path(), "p", "one", "Ada").unwrap(), Some(false));
        assert!(servers(dir.path()).unwrap().iter().any(|r| r["id"] == "two" && r["active"] == true));
    }

    #[test]
    fn a_group_offers_the_profiles_it_lacks() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-candidates");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        let group = group_made(dir.path(), "Home").unwrap();
        place(dir.path(), "two", &group, "", &[]).unwrap();
        assert_eq!(candidates(dir.path(), &group).unwrap(), ["one"]);
    }

    /// A member is listed under its group; Move to group offers the groups a profile is not in, and No group
    /// to a member, saying which group it leaves empty; that group goes with its last member once agreed.
    #[test]
    fn a_profile_moves_out_of_a_group_that_then_goes() {
        let _turn = no_session();
        let dir = nori_testdir::TempDir::new("ios-place");
        keep(dir.path(), profile("one", "ada")).unwrap();
        keep(dir.path(), profile("two", "bob")).unwrap();
        let g = group_made(dir.path(), "Home").unwrap();
        place(dir.path(), "two", &g, "", &[]).unwrap();
        let rows = |d: &Path| servers(d).unwrap().iter().map(|s| (s["id"].as_str().unwrap().to_string(), s["group"].as_str().unwrap().to_string())).collect::<Vec<_>>();
        let home = vec![("one".to_string(), String::new()), (g.clone(), String::new()), ("two".to_string(), g.clone())];
        assert_eq!(rows(dir.path()), home);
        let profiles = servers(dir.path()).unwrap();
        assert_eq!(profiles[1]["members"], serde_json::json!([["bob", "subsonic", null]]));
        assert_eq!(profiles[1]["url"], "bob");
        assert_eq!(profiles.iter().map(|p| p["listed"].as_bool().unwrap()).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(places(dir.path(), "one").unwrap(), [serde_json::json!({ "group": g, "before": "", "label": "Home", "empties": null, "emptied": [] })]);
        assert_eq!(places(dir.path(), "two").unwrap(), [serde_json::json!({ "group": "", "before": "", "label": "", "empties": "Home", "emptied": [g] })]);
        let out = slot(dir.path(), "two", &[], 2, true).unwrap();
        assert_eq!(out, Some(serde_json::json!({ "group": "", "before": "", "label": "", "empties": "Home", "emptied": [g], "at": 2 })), "held under the list, it leaves Home");
        place(dir.path(), "two", "", "", &[]).unwrap();
        assert_eq!(rows(dir.path()), home, "Home empties, not agreed to: nothing moves");
        place(dir.path(), "two", "", "", std::slice::from_ref(&g)).unwrap();
        assert_eq!(rows(dir.path()), [("one".to_string(), String::new()), ("two".to_string(), String::new())]);
    }

    #[test]
    fn a_renamed_server_is_listed_by_its_new_name_and_by_its_user_once_blank() {
        let dir = nori_testdir::TempDir::new("ios-rename");
        keep(dir.path(), profile("one", "ada")).unwrap();
        rename(dir.path(), "one", "  Kitchen ").unwrap();
        assert_eq!(servers(dir.path()).unwrap()[0]["label"], "Kitchen");
        rename(dir.path(), "one", " ").unwrap();
        assert_eq!(servers(dir.path()).unwrap()[0]["label"], "ada");
    }

    #[test]
    fn a_saved_server_is_the_active_one() {
        let dir = nori_testdir::TempDir::new("ios-keep");
        let profile = SavedServer {
            id: "one".into(),
            url: "http://127.0.0.1:9".into(),
            user: "ada".into(),
            password: "secret".into(),
            ..SavedServer::default()
        };
        keep(dir.path(), profile).unwrap();
        assert_eq!(active(dir.path()).unwrap(), Some(("ada".into(), ServerKind::Subsonic)));
    }

    #[test]
    fn an_unreachable_server_is_not_saved() {
        let dir = nori_testdir::TempDir::new("ios-login");
        let form = Form { url: "http://127.0.0.1:1".into(), user: "ada".into(), password: "secret".into(), ..Form::default() };
        let (code, _) = login(dir.path(), &form, &Login::default());
        assert_eq!(code, LOGIN_UNREACHABLE);
        assert_eq!(active(dir.path()).unwrap(), None);
    }

    /// A sign-in taken back keeps nothing, though the server answers after it; one answered first is kept.
    #[test]
    fn a_sign_in_taken_back_is_not_saved() {
        use std::io::{Read, Write};
        let dir = nori_testdir::TempDir::new("ios-login-cancel");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let (asked, hears) = std::sync::mpsc::channel();
        let (answer, answers) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            for socket in server.incoming() {
                let mut socket = socket.unwrap();
                let _ = socket.read(&mut [0; 4096]);
                let _ = asked.send(());
                if answers.recv().is_err() { return; }
                let body = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome"}}"#;
                let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let form = Form { id: "one".into(), url, user: "ada".into(), password: "secret".into(), ..Form::default() };

        let before = Login::default();
        assert!(before.cancel());
        assert_eq!(login(dir.path(), &form, &before).0, LOGIN_CANCELLED, "taken back before it was sent");

        let waiting = Login::default();
        std::thread::scope(|s| {
            let sent = s.spawn(|| login(dir.path(), &form, &waiting).0);
            hears.recv().unwrap();
            assert!(waiting.cancel());
            assert_eq!(sent.join().unwrap(), LOGIN_CANCELLED, "without waiting for the server");
        });
        // The late answers, and those of the sign-in that stands.
        for _ in 0..32 { let _ = answer.send(()); }
        assert_eq!(active(dir.path()).unwrap(), None);

        let stands = Login::default();
        assert_eq!(login(dir.path(), &form, &stands).0, LOGIN_OK);
        assert!(!stands.cancel(), "kept already");
        assert_eq!(active(dir.path()).unwrap(), Some(("ada".into(), ServerKind::Subsonic)));
    }

    #[test]
    fn the_advanced_fields_reach_the_profile_and_a_key_stands_in_for_a_user() {
        let form = Form {
            url: "music.example.org".into(),
            name: " Home ".into(),
            alt: "192.168.1.5:4533".into(),
            key: "k1".into(),
            ..Form::default()
        };
        let p = draft(&form).unwrap();
        assert_eq!((p.name.as_str(), p.api_key.as_str(), p.user.as_str()), ("Home", "k1", ""));
        assert_eq!(p.url, "https://music.example.org");
        assert_eq!(p.alt_url, "https://192.168.1.5:4533");
        assert_eq!(draft(&Form { key: String::new(), ..form.clone() }).err(), Some(LOGIN_INCOMPLETE), "neither a user nor a key");
        let proxied = Form { proxy: "proxy.lan:1081".into(), proxy_user: " me ".into(), proxy_password: " pw".into(), ..form.clone() };
        let login = nori_core::proxy::ProxyLogin { user: "me".into(), password: " pw".into() };
        assert_eq!(draft(&proxied).unwrap().proxy, Some(nori_core::proxy::SavedProxy { host: "proxy.lan".into(), port: 1081, login: Some(login) }));
        assert_eq!(draft(&Form { proxy: "http://proxy.lan".into(), ..form }).err(), Some(LOGIN_PROXY));
        let shown = |address: &str, user: &str| {
            let (address, user, password) = (c(address), c(user), c(""));
            let mut error = 0;
            let got = unsafe { nori_ios_proxy(address.as_ptr(), user.as_ptr(), password.as_ptr(), &mut error) };
            let got = (!got.is_null()).then(|| unsafe { CString::from_raw(got) }.into_string().unwrap());
            (got, error)
        };
        assert_eq!(shown(" socks5://proxy.lan ", "me"), (Some("proxy.lan:1080".into()), 0), "as the page shows it");
        assert_eq!(shown("", "me"), (Some(String::new()), 0), "no address, no proxy");
        assert_eq!(shown("proxy.lan:0", ""), (None, PROXY_PORT));
        let parsed = serde_json::from_value::<Form>(serde_json::json!({"url":"u","user":"ada","alt":"a","proxy":"p","proxyUser":"pu","proxyPassword":"pp","headers":"X-A: b","selfSigned":true})).unwrap();
        let read = [&parsed.user, &parsed.alt, &parsed.key, &parsed.proxy, &parsed.proxy_user, &parsed.proxy_password, &parsed.headers].map(String::as_str);
        assert_eq!(read, ["ada", "a", "", "p", "pu", "pp", "X-A: b"]);
        assert!(parsed.self_signed && !parsed.legacy_auth);
        let mut edited = serde_json::from_value::<Form>(serde_json::json!({"saved":true,"url":"music.example","user":"ada","jamUser":" guest ","jamPassword":" pw"})).unwrap();
        let p = draft(&edited).unwrap();
        assert_eq!((p.jam_user.as_str(), p.jam_password.as_str()), ("guest", " pw"));
        edited.saved = false;
        let p = draft(&edited).unwrap();
        assert!(p.jam_user.is_empty() && p.jam_password.is_empty());
    }

    /// Headers, the switches and the certificate kept reach the profile, under the form's id.
    #[test]
    fn the_connection_options_reach_the_profile() {
        let form = Form { id: "p1".into(), url: "music.example.org".into(), user: "ada".into(), headers: "X-A: b\nbad line".into(), legacy_auth: true, self_signed: true, client_cert: "p1.p12".into(), client_cert_password: "pw".into(), ..Form::default() };
        let p = draft(&form).unwrap();
        assert_eq!((p.id.as_str(), p.headers.get("X-A").map(String::as_str), p.headers.len()), ("p1", Some("b"), 1));
        assert_eq!((p.legacy_auth, p.allow_self_signed, p.client_cert.as_str(), p.client_cert_password.as_str()), (true, true, "p1.p12", "pw"));
    }

    /// The page shows what the core lists for a phone, part by part: no user or password while an API key is
    /// typed.
    #[test]
    fn the_form_shows_what_the_iphone_honors() {
        let fields = |form| -> Vec<serde_json::Value> {
            let raw = unsafe { nori_ios_form_fields(Some(Box::new(form))) };
            unsafe { crate::value::take(raw) }.as_array().unwrap().clone()
        };
        let shown = |form| -> Vec<String> { fields(form).iter().map(|f| f["what"].as_str().unwrap().to_string()).collect() };
        let all = ["url", "user", "password", "name", "alt", "key", "legacyAuth", "selfSigned", "clientCert", "wifiOnly", "headers", "proxy"];
        assert_eq!(shown(serde_json::json!({"kind":"subsonic"})), all);
        assert_eq!(shown(serde_json::json!({"kind":"jellyfin"})), all.iter().filter(|w| !["key", "legacyAuth"].contains(w)).copied().collect::<Vec<_>>());
        assert_eq!(shown(serde_json::json!({"kind":"subsonic","key":"k"})), all.iter().filter(|w| !["user", "password"].contains(w)).copied().collect::<Vec<_>>());
        for kind in ["subsonic", "jellyfin"] {
            let edit = fields(serde_json::json!({"kind":kind,"saved":true}));
            let guest: Vec<_> = edit.iter().filter(|f| f["advanced"] == true && f["group"] == "account")
                .filter_map(|f| f["what"].as_str()).filter(|k| k.starts_with("jam")).collect();
            assert_eq!(guest, ["jamUser", "jamPassword"]);
        }
        let folded: Vec<_> = fields(serde_json::json!({"kind":"subsonic"})).into_iter().filter(|f| f["advanced"] == true && f["what"] != "wifiOnly").map(|f| f["group"].as_str().unwrap().to_string()).collect();
        assert_eq!(folded, ["profile", "server", "account", "account", "security", "security", "network", "network"], "Advanced in its parts");
    }

    #[test]
    fn a_certificate_is_kept_by_the_forms_id() {
        let dir = nori_testdir::TempDir::new("ios-cert");
        let import = |path: &str, password: &str| {
            let (d, id, path, password) = (c(dir.path().to_str().unwrap()), c("p1"), c(path), c(password));
            let mut error = 0;
            let got = unsafe { nori_ios_import_cert(d.as_ptr(), id.as_ptr(), path.as_ptr(), password.as_ptr(), &mut error) };
            ((!got.is_null()).then(|| unsafe { CString::from_raw(got) }.into_string().unwrap()), error)
        };
        let p12 = format!("{}/../cert/tests/data/client-legacy.p12", std::env::var("CARGO_MANIFEST_DIR").unwrap());
        assert_eq!(import(&p12, "nope"), (None, CERT_PASSWORD));
        let (Some(name), 0) = import(&p12, "secret") else { panic!("taken") };
        assert!(name.starts_with("p1-") && dir.path().join("certs").join(name).exists());
    }

    #[test]
    fn a_blank_login_is_not_saved() {
        let dir = nori_testdir::TempDir::new("ios-blank");
        let (code, _) = login(dir.path(), &Form::default(), &Login::default());
        assert_eq!(code, LOGIN_INCOMPLETE);
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
