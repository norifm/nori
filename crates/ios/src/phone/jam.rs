//! Hosting a jam: starting and ending it, who is in it, what its guests may do and ask for.

use nori_core::remote::wire::Op;
use nori_core::remote::{JamCall, JamError, JamNote, JamStart, Remote};
use nori_core::transport::block_on;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use super::{open, Answer, Failed};

fn remote() -> Result<Arc<Remote>, Failed> {
    open(|s| s.remote())?.ok_or_else(|| Failed::Refused("off".into(), None))
}

fn refused(e: JamError) -> Failed {
    match e {
        JamError::Request { error } => Failed::Net(error),
        JamError::InvalidInvite => Failed::Refused("InvalidInvite".into(), None),
        JamError::NoSyncServer => Failed::Refused("NoSyncServer".into(), None),
        JamError::BrowserLan => Failed::Refused("BrowserLan".into(), None),
        JamError::Local { .. } => Failed::Refused("Local".into(), Some(e.to_string())),
    }
}

/// Who or what waits for an answer: `{name, member}` for one who knocks, `{name, title, request, cover, provider}`
/// for a song asked for.
pub(crate) fn called(c: &JamCall) -> Value {
    match c {
        JamCall::Knock { member, name } => json!({ "name": name, "member": member }),
        JamCall::Song { request, name, title, cover, provider } => {
            json!({ "name": name, "title": title, "request": request, "cover": cover.as_deref().unwrap_or(""), "provider": provider })
        }
    }
}

/// `{start: Offered|Hosting|Unsupported|Unavailable, jam}`, `jam` null unless hosted on one of my devices.
pub(super) fn hosted() -> Answer {
    let Some(r) = open(|s| s.remote())? else { return Ok(json!({ "start": "Unavailable", "jam": null })) };
    let start = r.jam_start();
    // Whether the server has providers' songs to allow, asked as a jam is about to start; None until it answers.
    let offered = r.clone().jam_remote_songs_offered();
    let jam = r.jam_view().filter(|_| start == JamStart::Hosting).filter(|v| v.hosting).map(|v| {
        // The line under it, and who waits for an answer first.
        let note = v.note().map(|n| match n {
            JamNote::HostGone => "HostGone".to_string(),
            JamNote::Unreachable { why } => format!("{why:?}"),
            JamNote::RequestsOnly => "RequestsOnly".into(),
            JamNote::Waiting => "Waiting".into(),
            JamNote::Paused { .. } => "Paused".into(),
            JamNote::NeedsPlugin { .. } => "NeedsPlugin".into(),
        });
        let call = v.call().map(|c| called(&c));
        json!({
            "peerPrompt": v.peer_prompt, "device": v.device, "link": v.link, "along": v.along, "askFirst": v.ask_first, "autoAccept": v.auto_accept, "nearby": v.nearby,
            "remoteSongs": v.remote_songs, "remoteSongsOffered": v.remote_songs_offered, "note": note, "call": call,
            "calls": v.asked.iter().map(called).collect::<Vec<_>>(),
            "members": v.members.iter().map(|m| json!({ "id": m.id, "name": m.name, "role": m.role, "you": m.id == v.you })).collect::<Vec<_>>(),
            "knocking": v.knocking.iter().map(|m| json!({ "id": m.id, "name": m.name })).collect::<Vec<_>>(),
            "asks": v.asks().map(|p| json!({ "request": p.request, "from": p.from_name, "t": p.song.title, "s": p.song.artist, "c": p.song.cover_art.as_deref().unwrap_or(""), "provider": p.provider })).collect::<Vec<_>>(),
        })
    });
    // An address only the home network knows, for the invite to say so.
    let home_only = open(|s| s.core.session.settings.current().and_then(|p| p.active_server().map(|a| a.url.clone())))?.filter(|url| nori_core::remote::is_home_only(url));
    Ok(json!({ "start": format!("{start:?}"), "route": r.jam_route(), "jam": jam, "homeOnly": home_only, "remoteSongsOffered": offered }))
}

/// The settings picked before a jam starts.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Choice {
    ask_first: bool,
    along: bool,
    remote_songs: bool,
    nearby: bool,
}

/// Starts hosting; nobody has the invite before it is shown, so `choice` is in place before anyone can join.
pub(super) fn start(choice: Choice) -> Answer {
    let r = remote()?;
    let link = block_on(r.clone().jam_open_with(choice.along, choice.ask_first)).map_err(refused)?;
    if link.is_some() {
        r.clone().jam_remote_songs(choice.remote_songs);
        r.jam_nearby(choice.nearby);
    }
    Ok(json!(link))
}

pub(super) fn end() -> Answer {
    remote()?.jam_close();
    Ok(Value::Null)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Setting {
    Along,
    PeerAnswer,
    AskFirst,
    AutoAccept,
    Nearby,
    RemoteSongs,
}

pub(super) fn set(what: Setting, on: bool) -> Answer {
    let r = remote()?;
    match what {
        Setting::Along => r.jam_along(on),
        Setting::PeerAnswer => r.jam_peer_answer(on),
        Setting::AskFirst => r.jam_ask_first(on),
        Setting::AutoAccept => r.jam_auto_accept(on),
        Setting::Nearby => r.jam_nearby(on),
        Setting::RemoteSongs => r.jam_remote_songs(on),
    }
    Ok(Value::Null)
}

/// Everyone who waits is listed on screen: they are not asked about over the app.
pub(super) fn seen() -> Answer {
    remote()?.jam_seen();
    Ok(Value::Null)
}

pub(super) fn answer(member: Option<String>, request: u64, accept: bool) -> Answer {
    remote()?.jam_answer(match member {
        Some(member) => Op::Admit { member, accept },
        None => Op::Decide { request, accept },
    });
    Ok(Value::Null)
}

pub(super) fn act(op: Op) -> Answer {
    remote()?.jam_act(op);
    Ok(Value::Null)
}
