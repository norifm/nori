//! The jam I host or am a guest in, as app.slint's `Jam` global shows it: who joined, what
//! was asked for, the player's strip and the invite's QR code. The core keeps the jam; this only words
//! and draws it.

use std::collections::HashSet;

use nori_core::remote::wire::Role;
use nori_core::remote::{JamCall, JamView};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{words, JamAsk, JamPerson};

/// A jam's settings as the start sheet sets them, before it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    pub ask_first: bool,
    pub along: bool,
    pub remote_songs: bool,
    pub nearby: bool,
}

impl Choice {
    /// What a jam starts with.
    pub const STARTED: Choice = Choice { ask_first: false, along: true, remote_songs: false, nearby: false };

    /// Sets what differs from [`Choice::STARTED`] on the jam `r` just opened.
    pub fn apply(self, r: &std::sync::Arc<nori_core::remote::Remote>) {
        if self.ask_first != Self::STARTED.ask_first {
            r.clone().jam_ask_first(self.ask_first);
        }
        if self.along != Self::STARTED.along {
            r.clone().jam_along(self.along);
        }
        if self.remote_songs != Self::STARTED.remote_songs {
            r.clone().jam_remote_songs(self.remote_songs);
        }
        if self.nearby != Self::STARTED.nearby {
            r.clone().jam_nearby(self.nearby);
        }
    }
}

/// What the panels show of a jam.
pub struct Shown {
    /// Who joined; for a guest everyone, its host first.
    pub people: Vec<JamPerson>,
    /// The host's: every request waiting; a guest's: its own.
    pub asks: Vec<JamAsk>,
    pub strip: String,
    /// Which device hosts or how many joined; empty while a guest does not know (it waits to be let in).
    pub listening: String,
    /// The host's name.
    pub host: String,
    /// The songs a guest asked for that wait for the host.
    pub asked: HashSet<String>,
    /// Who knocks under Ask me first, for the host and its admins.
    pub knocking: Vec<JamPerson>,
    /// The line under the jam's row ([`JamView::note`]).
    pub note: String,
    /// Who waits for this computer to decide, for the devices' row ([`JamView::call`]).
    pub calling: String,
}

/// The letter on a person's disc.
fn initial(name: &str) -> slint::SharedString {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into()
}

/// Who or what waits, as its card says it.
pub fn call(c: &JamCall) -> crate::JamCall {
    match c {
        JamCall::Knock { member, name } => crate::JamCall { member: member.into(), initial: initial(name), title: words::jam_knocking(name).into(), ..Default::default() },
        JamCall::Song { request, name, title, cover, provider } => crate::JamCall {
            request: request.to_string().into(),
            title: title.into(),
            line: words::jam_asked(name).into(),
            note: if *provider { words::jam_downloads().into() } else { Default::default() },
            art: cover.clone().unwrap_or_default().into(),
            ..Default::default()
        },
    }
}

pub fn shown(v: &JamView) -> Shown {
    let host = v.host().to_string();
    let person = |m: &nori_core::remote::wire::JamMember, role: String| JamPerson {
        id: m.id.as_str().into(),
        name: m.name.as_str().into(),
        initial: initial(&m.name),
        role: role.into(),
        admin: m.role == Role::Admin,
    };
    let hosts = v.members.iter().filter(|m| !v.hosting && m.role == Role::Host);
    let people: Vec<JamPerson> = hosts.chain(v.listeners()).map(|m| person(m, words::jam_role(m.role).into())).collect();
    let knocking = if v.admits() { v.knocking.iter().map(|m| person(m, words::jam_knocking(&m.name))).collect() } else { Vec::new() };
    let note = v.note().map_or_else(String::new, |n| words::jam_note(&n));
    let calling = v.call().map_or_else(String::new, |c| words::jam_call(&c));
    let asks = v
        .asks()
        .map(|p| JamAsk {
            request: p.request.to_string().into(),
            title: p.song.title.as_str().into(),
            line: if v.hosting { words::jam_asked(&p.from_name) } else { words::jam_waiting(&host) }.into(),
            note: if p.provider && v.hosting { words::jam_downloads().into() } else { Default::default() },
            art: p.song.cover_art.clone().unwrap_or_default().into(),
        })
        .collect();
    let asked = if v.hosting { HashSet::new() } else { v.asks().map(|p| p.song.id.clone()).collect() };
    let listening = match v.lists_people() {
        false => String::new(),
        true if v.hosting => v.device.as_deref().map_or_else(|| words::jam_listening(people.len()), words::jam_on),
        true => words::jam_people(people.len()),
    };
    let strip = match () {
        _ if !calling.is_empty() => words::jam_called(&calling),
        _ if v.hosting => words::jam_strip(people.len()),
        _ if v.lists_people() => words::jam_guest_strip(&host, people.len()),
        _ => words::jam_outside(v.waiting),
    };
    // A request still appears in the player strip. Keep the host device in both Jam rows.
    let calling = if v.device.is_some() { String::new() } else { calling };
    Shown { strip, listening, people, asks, host, asked, knocking, note, calling }
}

/// The invite link as a QR code, a pixel a module (app.slint scales it up unsmoothed).
pub fn qr(link: &str) -> Image {
    let Some(code) = nori_core::remote::qr_code(link.to_string()) else { return Image::default() };
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(code.size, code.size);
    for (px, dark) in buf.make_mut_slice().iter_mut().zip(&code.dark) {
        let v = if *dark { 0 } else { 255 };
        *px = Rgba8Pixel { r: v, g: v, b: v, a: 255 };
    }
    Image::from_rgba8(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::remote::wire::{Entry, JamMember, Pending};

    fn member(id: &str, name: &str, role: Role) -> JamMember {
        JamMember { id: id.into(), name: name.into(), role }
    }

    #[test]
    fn the_host_sees_who_joined_and_what_they_asked_for() {
        let ask = |request, from: &str, title: &str, provider| Pending {
            request,
            from: from.to_lowercase(),
            from_name: from.into(),
            song: Entry { title: title.into(), cover_art: Some(format!("al-{title}")), ..Default::default() },
            provider,
        };
        let v = JamView {
            device: None,
            hosting: true,
            remote_songs_offered: false,
            remote_songs: false,
            auto_accept: false,
            link: Some("nori://jam?s=x&k=y".into()),
            you: "me".into(),
            members: vec![member("me", "Desk", Role::Host), member("gus", "gus", Role::Guest), member("dee", "Dee", Role::Admin)],
            pending: vec![ask(7, "Gus", "Wish", true), ask(12_000_000_000, "Dee", "Blue", false)],
            queue: None,
            age_ms: 0,
            refused: None,
            along: true,
            listening: nori_core::remote::Listening::Watching,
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
        let s = shown(&v);
        let people: Vec<(&str, &str, bool)> = s.people.iter().map(|p| (p.name.as_str(), p.initial.as_str(), p.admin)).collect();
        assert_eq!(people, [("gus", "G", false), ("Dee", "D", true)], "the host is not among the listeners");
        let there = shown(&JamView { device: Some("Studio Mac".into()), ..v.clone() });
        assert_eq!(there.listening, "On Studio Mac");
        assert!(there.calling.is_empty());
        assert_eq!(there.strip, s.strip);
        assert_eq!((s.strip.as_str(), s.listening.as_str(), s.calling.as_str()), ("Jam · Gus asked for “Wish”", "2 joined", "Gus asked for “Wish”"));
        let asks: Vec<(&str, &str, &str, bool)> = s.asks.iter().map(|a| (a.request.as_str(), a.title.as_str(), a.line.as_str(), !a.note.is_empty())).collect();
        assert_eq!(asks, [("7", "Wish", "Asked by Gus", true), ("12000000000", "Blue", "Asked by Dee", false)], "only the provider's song says it is downloaded");
        assert_eq!(s.asks[0].art, "al-Wish");
    }

    #[test]
    fn a_guest_sees_the_host_and_its_own_requests() {
        let ask = |request, from: &str, id: &str| Pending {
            request,
            from: from.to_lowercase(),
            from_name: from.into(),
            song: Entry { id: id.into(), title: id.to_uppercase(), ..Default::default() },
            provider: true,
        };
        let v = JamView {
            device: None,
            hosting: false,
            remote_songs_offered: false,
            remote_songs: false,
            auto_accept: false,
            link: None,
            you: "gus".into(),
            members: vec![member("desk", "Desk", Role::Host), member("gus", "Gus", Role::Guest), member("dee", "Dee", Role::Guest)],
            pending: vec![ask(1, "Gus", "x"), ask(2, "Dee", "y")],
            queue: None,
            age_ms: 0,
            refused: None,
            along: false,
            listening: nori_core::remote::Listening::Watching,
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
        let s = shown(&v);
        assert_eq!((s.host.as_str(), s.strip.as_str()), ("Desk", "Jam · Desk · 3 people"));
        let people: Vec<&str> = s.people.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(people, ["Desk", "Gus", "Dee"], "the host is one of them");
        let asks: Vec<(&str, &str, bool)> = s.asks.iter().map(|a| (a.title.as_str(), a.line.as_str(), a.note.is_empty())).collect();
        assert_eq!(asks, [("X", "Waiting for Desk", true)], "only its own, with nothing to accept");
        assert_eq!(s.asked, HashSet::from(["x".to_string()]));
    }

    #[test]
    fn the_invite_code_is_drawn_module_for_module() {
        let link = "http://octo:5274/nori/jam#s=http%3A%2F%2Focto%3A5274&k=c1a952e53165572a6349ca04fa2e3b8a";
        let code = nori_core::remote::qr_code(link.into()).unwrap();
        let image = qr(link);
        assert_eq!((image.size().width, image.size().height), (code.size, code.size));
        let buf = image.to_rgba8().unwrap();
        let dark: Vec<bool> = buf.as_slice().iter().map(|p| p.r == 0).collect();
        assert_eq!(dark, code.dark);
    }
}
