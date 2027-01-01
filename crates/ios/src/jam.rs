//! A jam this iPhone is a guest in: joining with the host's invite link (a guest profile of its own, the
//! user's kept to go back to), what the profile offers, the jam as the queue sheet shows it, listening
//! along, and leaving. The core keeps the jam; this only hands it over.

use std::ffi::c_char;

use nori_core::browse::{library_sections_shown, LibrarySection, ProfileRules};
use nori_core::remote::{Controls, JamControls, JamError, JamView, Listening, Reach};
use serde_json::{json, Value};

use crate::value::owned;
use crate::session::{c_text, report, with_session, DEVICE_NAME, REPORT_JAM_JOINED, REPORT_JAM_LEFT};

/// [`nori_ios_jam_join`]: joining started; its answer is a `REPORT_JAM_JOINED`.
pub const JOIN_STARTED: i32 = 0;
/// The link is no jam invite.
pub const JOIN_NOT_AN_INVITE: i32 = 1;
/// No session is open.
pub const JOIN_CLOSED: i32 = 2;
/// The invite is to the jam this iPhone hosts.
pub const JOIN_OWN: i32 = 3;
/// The invite is to a jam this iPhone opened, ended since. One the server says ended is reported as flag 2.
pub const JOIN_ENDED: i32 = 4;
/// Joining stopped on a bug.
pub const JOIN_FAILED: i32 = 5;

const JAM_REQUEST: i32 = 0;
const JAM_JOINED: i32 = 1;
const JAM_ENDED: i32 = 2;
const JAM_INVALID_INVITE: i32 = 3;
const JAM_NO_SYNC_SERVER: i32 = 4;
const JAM_BROWSER_LAN: i32 = 5;
const JAM_LOCAL: i32 = 7;
const JAM_OWN: i32 = 8;

fn join_failure(error: JamError) -> (i32, i32, Option<String>) {
    let kind = match error {
        JamError::InvalidInvite => JAM_INVALID_INVITE,
        JamError::NoSyncServer => JAM_NO_SYNC_SERVER,
        JamError::BrowserLan => JAM_BROWSER_LAN,
        JamError::Local { .. } => JAM_LOCAL,
        JamError::Request { error } => {
            let (code, detail) = crate::account::fail(error);
            return (JAM_REQUEST, code, detail);
        }
    };
    (kind, 0, None)
}

/// `r` for the app: `{"asks", "account", "sections": [LibrarySection as numbers, in order], "settings":
/// [SettingsPart as numbers], "signedOut": [the profiles whose servers refuse their login, by id], "needsAccount":
/// [those whose providers refuse to play without an account]}`.
fn rules_json(r: &ProfileRules) -> Value {
    let mut sections: Vec<u8> = r.sections.iter().map(|s| *s as u8).collect();
    if library_sections_shown(r.sections.clone()).contains(&LibrarySection::All) {
        sections.insert(0, LibrarySection::All as u8);
    }
    let settings: Vec<u8> = r.settings.iter().map(|s| *s as u8).collect();
    json!({ "asks": r.asks, "account": r.account, "playlists": r.playlists, "downloads": r.downloads, "stars": r.stars, "feed": r.feed, "indexed": r.indexed, "sections": sections, "settings": settings, "signedOut": r.signed_out, "needsAccount": r.needs_account })
}

/// What the open profile offers (a jam guest's: the host's library, its picks asked of the host), as an
/// owned result ([`rules_json`]); NULL with no session.
#[no_mangle]
pub extern "C" fn nori_ios_rules() -> *mut Value {
    nori_core::door::door(|| {
        with_session(|s|  {
            let mut rules = s.rules();
            if let Some(c) = s.remote().and_then(|r| r.jam_controls()) {
                rules.asks = c.asks;
            }
            owned(rules_json(&rules))
        }).unwrap_or(std::ptr::null_mut())
    })
}

fn listening_code(l: Listening) -> u8 {
    match l {
        Listening::Watching => 0,
        Listening::Playing => 1,
        Listening::HostOff => 2,
        Listening::Refused => 4,
    }
}

/// What a guest's own listening does: 0 none offered, 1 muted, 2 listening, 3 paused here, 4 paused by the host.
fn audio_code(a: Option<nori_core::remote::JamAudio>) -> u8 {
    use nori_core::remote::JamAudio;
    match a {
        None => 0,
        Some(JamAudio::Muted) => 1,
        Some(JamAudio::Listening) => 2,
        Some(JamAudio::Paused) => 3,
        Some(JamAudio::HostPaused) => 4,
    }
}

fn reach_code(r: Reach) -> u8 {
    match r {
        Reach::Nowhere => 0,
        Reach::Here => 1,
        Reach::Jam => 2,
    }
}

/// A guest's jam `v` for the app: `{"host", "listeners": [names], "asked": [song ids], "asks": [{"t", "s",
/// "c"}], "listening": 0 only shown, 1 playing here, 2 asked but the host lets no one, 3 asked but the
/// server lets no guest, "play", "skip", "seek": what each control reaches by its role (0 offered not,
/// 1 this iPhone's own listening, 2 the host's playback), "playing": what the play button shows,
/// "pausedHere": paused here while the jam plays on, "musicWaits": the network does not bring its song, "note": [`note_code`], "plugin": the host's plugin
/// this iPhone would need, "unplayable", "knocking", "people": [{"id", "name", "role", "you"}], "refused": why the
/// host turned the last request down, as the devices' codes, "asks_only": its songs wait for the host,
/// "audio": [`audio_code`], "reorder": whether it may move the queue's songs}`. Its asks and asked songs are its own requests the
/// host has yet to take.
fn jam_json(v: &JamView, controls: Option<JamControls>) -> Value {
    let listeners: Vec<&str> = v.listeners().map(|m| m.name.as_str()).collect();
    let asks: Vec<Value> = v.asks().map(|p| json!({ "t": p.song.title, "s": p.song.artist, "c": p.song.cover_art.as_deref().unwrap_or("") })).collect();
    let asked: Vec<&str> = v.asks().map(|p| p.song.id.as_str()).collect();
    let c = controls.map(|c| c.controls);
    let code = |f: fn(&Controls) -> Reach| c.as_ref().map_or(0, |c| reach_code(f(c)));
    let knocking: Vec<Value> = if v.admits() { v.knocking.iter().map(|m| json!({ "id": m.id, "name": m.name })).collect() } else { Vec::new() };
    json!({
        "host": v.host(), "listeners": listeners, "listsPeople": v.lists_people(), "asked": asked, "asks": asks, "peerPrompt": v.peer_prompt, "listening": listening_code(v.listening),
        "play": code(|c| c.play_pause), "skip": code(|c| c.skip), "seek": code(|c| c.seek),
        "playing": controls.is_some_and(|c| c.playing), "pausedHere": controls.is_some_and(|c| c.paused_here),
        "musicWaits": controls.is_some_and(|c| c.waiting),
        "note": v.note().map_or(0, |n| note_code(&n)), "plugin": v.needs_plugin, "unplayable": v.unplayable, "knocking": knocking,
        "calls": v.asked.iter().map(crate::phone::called).collect::<Vec<_>>(),
        "people": v.members.iter().map(|m| json!({ "id": m.id, "name": m.name, "role": m.role as u8, "you": m.id == v.you })).collect::<Vec<_>>(),
        "refused": crate::remote::refusal_code(v.refused), "asksOnly": controls.is_none_or(|c| c.asks),
        "audio": audio_code(controls.and_then(|c| c.audio)), "reorder": c.as_ref().is_some_and(|c| c.reorder != Reach::Nowhere),
    })
}

/// A guest's [`JamNote`](nori_core::remote::JamNote): 0 none, 1 waiting to be let in, 2 the host is
/// gone, 3 paused by the host, 4 away from the host's network its songs need its plugin, named in
/// `plugin` (a hosting note never reaches a guest).
fn note_code(n: &nori_core::remote::JamNote) -> u8 {
    use nori_core::remote::JamNote;
    match n {
        JamNote::Waiting => 1,
        JamNote::HostGone => 2,
        JamNote::Paused { .. } => 3,
        JamNote::NeedsPlugin { .. } => 4,
        JamNote::RequestsOnly | JamNote::Unreachable { .. } => 0,
    }
}

/// Lets `member`, who knocks under Ask me first, into the jam (`accept` 1), or turns them away; an admin's.
///
/// # Safety
/// `member` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_jam_admit(member: *const c_char, accept: i32) {
    nori_core::door::door(|| {
        let member = c_text(member);
        if let Some(r) = with_session(|s| s.remote()).flatten() {
            r.jam_act(nori_core::remote::wire::Op::Admit { member, accept: accept != 0 });
        }
    })
}

/// The jam this iPhone is a guest in, as an owned result ([`jam_json`]); NULL in none.
#[no_mangle]
pub extern "C" fn nori_ios_jam() -> *mut Value {
    nori_core::door::door(|| {
        with_session(|s| s.remote().filter(|_| s.guest).and_then(|r| r.jam_view().map(|v| owned(jam_json(&v, r.jam_controls())))))
            .flatten()
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Joins the jam invite `link` is to, its guest profile named `name`, on a thread of its own: a
/// [`JOIN_STARTED`] answer comes as a `REPORT_JAM_JOINED` with its JAM_* flag.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_jam_join(link: *const c_char, name: *const c_char) -> i32 {
    nori_core::door::door_or(JOIN_FAILED, || {
        let (link, name) = (c_text(link).trim().to_string(), c_text(name));
        if !nori_core::remote::is_invite(&link) {
            return JOIN_NOT_AN_INVITE;
        }
        // An invite is a way in of its own: before any profile is open it is joined over the app's settings alone.
        let open = with_session(|s| (s.core.session.settings.clone(), s.remote(), s.client.transport()));
        let Some((settings, remote, transport)) = open.or_else(|| Some((crate::sync::settings()?, None, nori_http::Http::new() as std::sync::Arc<dyn nori_core::transport::Transport>))) else { return JOIN_CLOSED };
        match nori_core::remote::own_invite(settings.clone(), remote.clone(), link.clone()) {
            Some(nori_core::remote::JamJoin::Own) => return JOIN_OWN,
            Some(_) => return JOIN_ENDED,
            None => {}
        }
        nori_host::spawn("nori-ios-jam-join", move || match nori_host::jam_join(transport, &settings, link, DEVICE_NAME, remote) {
            Ok(pass) => {
                nori_host::jam_joined(&settings, pass, &name);
                report(REPORT_JAM_JOINED, JAM_JOINED, 0, "");
            }
            Err(nori_host::JoinError::Own) => report(REPORT_JAM_JOINED, JAM_OWN, 0, ""),
            Err(nori_host::JoinError::Ended) => report(REPORT_JAM_JOINED, JAM_ENDED, 0, ""),
            Err(nori_host::JoinError::Failed(e)) => {
                let (kind, code, detail) = join_failure(e);
                report(REPORT_JAM_JOINED, kind, code, &detail.unwrap_or_default());
            }
        });
        JOIN_STARTED
    })
}

/// 1 when `link` is a jam invite.
///
/// # Safety
/// `link` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_is_invite(link: *const c_char) -> i32 {
    nori_core::door::door(|| i32::from(nori_core::remote::is_invite(c_text(link).trim())))
}

/// Leaves the jam this guest is in, at once (the relay is told on the way); a `REPORT_JAM_LEFT`.
#[no_mangle]
pub extern "C" fn nori_ios_jam_leave() {
    nori_core::door::door(|| {
        let Some(remote) = with_session(|s| s.remote()) else { return };
        if let Some(r) = remote {
            r.jam_leave();
        }
        left(None);
    })
}

/// Drops the guest profile, and reports `REPORT_JAM_LEFT`: flag 1 when there is a profile to open, index
/// 1 when the jam ended (`ended`) rather than was left, text then its host's name if seen.
pub(crate) fn left(ended: Option<Option<String>>) {
    let Some(app) = with_session(|s| s.core.session.clone()) else { return };
    let back = nori_host::jam_left(&app.settings);
    let host = ended.clone().flatten().unwrap_or_default();
    report(REPORT_JAM_LEFT, i32::from(back.is_some()), i32::from(ended.is_some()), &host);
}

/// Listens along (`on` 1: the host's music plays here, in step), or only shows the jam.
#[no_mangle]
pub extern "C" fn nori_ios_jam_listen(on: i32) {
    nori_core::door::door(|| {
        if let Some(r) = with_session(|s| s.remote()).flatten() {
            r.listen(on != 0);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::remote::wire::{Entry, JamMember, Pending, Role};

    #[test]
    fn a_guest_has_the_hosts_library_and_no_account() {
        let guest = rules_json(&nori_core::browse::profile_rules(true));
        assert_eq!(guest, json!({ "asks": true, "account": false, "playlists": false, "downloads": false, "stars": false, "feed": false, "indexed": false, "sections": [0, 2, 3, 7], "settings": [0, 2, 3, 4, 5, 7, 9, 10], "signedOut": [], "needsAccount": [] }));
        let mut rules = nori_core::browse::profile_rules(false);
        rules.signed_out = vec!["expired".into()];
        rules.needs_account = vec!["blocked".into()];
        let account = rules_json(&rules);
        assert_eq!(account["signedOut"], json!(["expired"]));
        assert_eq!(account["needsAccount"], json!(["blocked"]));
        assert_eq!(account["asks"], false);
        assert_eq!(account["account"], true);
        assert_eq!(account["sections"], json!([12, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]));
        for section in [LibrarySection::Favourites, LibrarySection::Playlists] {
            rules.sections = vec![section];
            assert_eq!(rules_json(&rules)["sections"], json!([12, section as u8]));
        }
    }

    #[test]
    fn a_guest_sees_its_host_its_listeners_and_its_own_requests() {
        let member = |id: &str, name: &str, role| JamMember { id: id.into(), name: name.into(), role };
        let ask = |request, from: &str, id: &str| Pending { request, from: from.into(), from_name: from.into(), song: Entry { id: id.into(), title: id.to_uppercase(), artist: "Band".into(), cover_art: Some(format!("al-{id}")), ..Default::default() }, provider: false };
        let v = JamView {
            peer_prompt: false,
            device: None,
            hosting: false,
            remote_songs_offered: false,
            remote_songs: false,
            auto_accept: false,
            link: None,
            you: "pod".into(),
            members: vec![member("desk", "Desk", Role::Host), member("pod", "iPhone", Role::Guest), member("dee", "Dee", Role::Admin)],
            pending: vec![ask(1, "pod", "x"), ask(2, "dee", "y")],
            queue: None,
            age_ms: 0,
            refused: None,
            along: false,
            listening: Listening::HostOff,
            ask_first: false,
            nearby: false,
            knocking: Vec::new(),
            guests: nori_core::remote::JamGuests::Listen,
            waiting: false,
            host_gone: false,
            unplayable: Vec::new(),
            needs_plugin: None,
            asked: Vec::new(),
        };
        // Paused here, a plain guest's play and pause are its own; it skips and seeks nothing.
        let controls = JamControls { controls: Controls::of(Role::Guest, true), audio: Some(nori_core::remote::JamAudio::Paused),
            asks: true,
            playing: false, paused_here: true, waiting: false };
        assert_eq!(
            jam_json(&v, Some(controls)),
            json!({
                "host": "Desk", "listeners": ["iPhone", "Dee"], "listsPeople": true, "asked": ["x"], "asks": [{ "t": "X", "s": "Band", "c": "al-x" }], "peerPrompt": false, "listening": 2,
                "play": 1, "skip": 0, "seek": 0, "playing": false, "pausedHere": true, "musicWaits": false,
                "note": 0, "plugin": null, "unplayable": [], "people": [{ "id": "desk", "name": "Desk", "role": 0, "you": false }, { "id": "pod", "name": "iPhone", "role": 2, "you": true }, { "id": "dee", "name": "Dee", "role": 1, "you": false }], "refused": 0, "asksOnly": true, "audio": 3, "reorder": false, "knocking": [], "calls": [],
            })
        );
        let away = jam_json(&JamView { needs_plugin: Some("Tunes".into()), ..v.clone() }, None);
        assert_eq!((&away["note"], &away["plugin"]), (&json!(4), &json!("Tunes")), "away, it needs the host's plugin");
        let admin = JamControls { controls: Controls::of(Role::Admin, false), audio: Some(nori_core::remote::JamAudio::Muted),
            asks: false,
            playing: true, paused_here: false, waiting: false };
        let j = jam_json(&v, Some(admin));
        assert_eq!((&j["play"], &j["skip"], &j["seek"], &j["playing"]), (&json!(2), &json!(2), &json!(2), &json!(true)), "an admin's reach the host");
    }

    #[test]
    fn a_lan_connection_failure_keeps_its_network_cause() {
        use nori_core::transport::{FailureKind, NetError};
        let error = JamError::Request { error: NetError::Transport {
            kind: FailureKind::NoRoute, detail: None,
        } };
        assert_eq!(join_failure(error), (JAM_REQUEST, crate::account::LOGIN_UNREACHABLE, None));
        assert_eq!(join_failure(JamError::InvalidInvite).0, JAM_INVALID_INVITE);
        assert_eq!(join_failure(JamError::NoSyncServer).0, JAM_NO_SYNC_SERVER);
    }
}
