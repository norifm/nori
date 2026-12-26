//! What a jam's screen says under its header, who there lets people in, and who waits for this device to
//! decide: the same on every client.

use super::{JamGuests, JamMember, JamView};
use nori_remote::wire::{Pending, Role, Unreachable};
use std::collections::HashSet;

/// The one line a jam's screen shows under its header, the one that matters most.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamNote {
    /// This guest waits for the host or an admin to let it in.
    Waiting,
    /// The host is gone (closed, offline, paused too long): the jam ends in 5 minutes unless it comes back.
    HostGone,
    /// The host, named, paused the jam.
    Paused { host: String },
    /// A guest away from the host's network needs the host's plugin, by name, to listen along.
    NeedsPlugin { plugin: String },
    /// Hosting: nothing of this profile's plays on another device, so guests only ask for songs.
    RequestsOnly,
    /// Hosting: guests can't get the songs, for this reason; they still ask for songs.
    Unreachable { why: Unreachable },
}

/// Someone in a jam waits for this device to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamCall {
    /// `name` (member id `member`) knocks under Ask me first, for the host and its admins.
    Knock { member: String, name: String },
    /// `name` asked the host for the song `title`. `request`: the request accepted right from the message;
    /// None for a provider's song, which accepting downloads to the server: the queue says so first.
    Song { name: String, title: String, request: Option<u64> },
}

impl JamCall {
    fn knock(m: &JamMember) -> JamCall {
        JamCall::Knock { member: m.id.clone(), name: m.name.clone() }
    }

    fn song(p: &Pending) -> JamCall {
        JamCall::Song { name: p.from_name.clone(), title: p.song.title.clone(), request: (!p.provider).then_some(p.request) }
    }
}

/// What this device was told of who waits in its jam, so that each is news once.
#[derive(Default)]
pub(super) struct Heard {
    /// Everyone who knocked: one whose connection drops and comes back is no news.
    knocked: HashSet<String>,
    /// Songs wait: those asked for meanwhile wait with them.
    songs: bool,
}

impl Heard {
    /// What is new in who knocks and the songs asked of this device; the newest, when several are.
    pub(super) fn news(&mut self, knocking: &[JamMember], asked: &[Pending]) -> Option<JamCall> {
        let song = asked.first().filter(|_| !self.songs).map(JamCall::song);
        self.songs = !asked.is_empty();
        let knock = knocking.iter().filter(|m| self.knocked.insert(m.id.clone())).last().map(JamCall::knock);
        knock.or(song)
    }
}

impl JamView {
    /// Who waits for this device to decide, the first of them: someone at the door, else a song asked for.
    pub fn call(&self) -> Option<JamCall> {
        let knock = self.knocking.first().filter(|_| self.admits()).map(JamCall::knock);
        knock.or_else(|| self.pending.first().filter(|_| self.hosting).map(JamCall::song))
    }

    /// Whether `call` still waits for this device: a message asking about it goes once it is answered elsewhere.
    pub fn waits(&self, call: &JamCall) -> bool {
        match call {
            JamCall::Knock { .. } => self.admits() && self.knocking.iter().any(|m| JamCall::knock(m) == *call),
            JamCall::Song { .. } => self.hosting && self.pending.iter().any(|p| JamCall::song(p) == *call),
        }
    }

    /// This device lets in or turns away who knocks under Ask me first: the host and its admins.
    pub fn admits(&self) -> bool {
        self.hosting || self.members.iter().any(|m| m.id == self.you && m.role == Role::Admin)
    }

    /// Who joined is known here: a guest hears it once it is let in.
    pub fn lists_people(&self) -> bool {
        self.hosting || !self.waiting && !self.members.is_empty()
    }

    /// The line under the jam's header, if any.
    pub fn note(&self) -> Option<JamNote> {
        if self.waiting {
            return Some(JamNote::Waiting);
        }
        if self.host_gone {
            return Some(JamNote::HostGone);
        }
        if !self.hosting {
            let paused = self.queue.as_ref().is_some_and(|q| !q.playing && !q.buffering && q.index.is_some());
            if paused {
                return Some(JamNote::Paused { host: self.host().to_string() });
            }
            return self.needs_plugin.clone().map(|plugin| JamNote::NeedsPlugin { plugin });
        }
        match self.guests {
            JamGuests::Listen => None,
            JamGuests::RequestsOnly => Some(JamNote::RequestsOnly),
            JamGuests::Unreachable { why } => Some(JamNote::Unreachable { why }),
        }
    }
}

/// [`JamView::admits`], for Kotlin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_admits(view: &JamView) -> bool {
    view.admits()
}

/// [`JamView::call`], for Kotlin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_call(view: &JamView) -> Option<JamCall> {
    view.call()
}

/// [`JamView::waits`], for Kotlin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_waits(view: &JamView, call: &JamCall) -> bool {
    view.waits(call)
}

/// [`JamView::lists_people`], for Kotlin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_lists_people(view: &JamView) -> bool {
    view.lists_people()
}

/// [`JamView::note`], for Kotlin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_note(view: &JamView) -> Option<JamNote> {
    view.note()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{DeviceState, JamMember, Listening};

    fn view(hosting: bool) -> JamView {
        let member = |id: &str, role| JamMember { id: id.into(), name: id.to_uppercase(), role };
        JamView {
            hosting,
            device: None,
            remote_songs_offered: false,
            remote_songs: false,
            auto_accept: false,
            link: None,
            you: "me".into(),
            members: vec![member("host", Role::Host), member("me", Role::Guest)],
            pending: Vec::new(),
            queue: Some(DeviceState { playing: true, index: Some(0), ..Default::default() }),
            age_ms: 0,
            refused: None,
            along: true,
            listening: Listening::Watching,
            ask_first: false,
            nearby: false,
            knocking: Vec::new(),
            guests: JamGuests::Listen,
            waiting: false,
            host_gone: false,
            unplayable: Vec::new(),
            needs_plugin: None,
        }
    }

    #[test]
    fn the_note_that_matters_most_shows() {
        let paused = |mut v: JamView| {
            v.queue.as_mut().unwrap().playing = false;
            v
        };
        let needs = |v: JamView| JamView { needs_plugin: Some("Tunes".into()), ..v };
        let cases: [(&str, JamView, Option<JamNote>); 9] = [
            ("a guest, playing", view(false), None),
            ("a guest, paused", paused(view(false)), Some(JamNote::Paused { host: "HOST".into() })),
            ("waiting outside, paused", JamView { waiting: true, ..paused(view(false)) }, Some(JamNote::Waiting)),
            ("host gone, paused", JamView { host_gone: true, ..paused(view(false)) }, Some(JamNote::HostGone)),
            ("a guest away without the plugin", needs(view(false)), Some(JamNote::NeedsPlugin { plugin: "Tunes".into() })),
            ("paused, without the plugin", paused(needs(view(false))), Some(JamNote::Paused { host: "HOST".into() })),
            ("hosting, paused", paused(view(true)), None),
            ("hosting, requests only", JamView { guests: JamGuests::RequestsOnly, ..view(true) }, Some(JamNote::RequestsOnly)),
            (
                "hosting, a guest can't reach",
                JamView { guests: JamGuests::Unreachable { why: Unreachable::HomeOnly }, ..view(true) },
                Some(JamNote::Unreachable { why: Unreachable::HomeOnly }),
            ),
        ];
        for (what, v, note) in cases {
            assert_eq!(v.note(), note, "{what}");
        }
    }

    #[test]
    fn each_caller_is_news_once() {
        let who = |id: &str| JamMember { id: id.into(), name: id.to_uppercase(), role: Role::Guest };
        let ask = |request, provider| Pending { request, from: "dee".into(), from_name: "Dee".into(), song: nori_remote::wire::Entry { title: format!("Song {request}"), ..Default::default() }, provider };
        let knock = |id: &str| Some(JamCall::Knock { member: id.into(), name: id.to_uppercase() });
        let song = |n: u64, request| Some(JamCall::Song { name: "Dee".into(), title: format!("Song {n}"), request });
        type Step = (&'static str, Vec<JamMember>, Vec<Pending>, Option<JamCall>);
        let steps: [Step; 9] = [
            ("the first at the door", vec![who("ana")], vec![], knock("ana")),
            ("still there", vec![who("ana")], vec![], None),
            ("another beside", vec![who("ana"), who("bo")], vec![], knock("bo")),
            ("both gone, their connections lost", vec![], vec![], None),
            ("and back", vec![who("ana"), who("bo")], vec![], None),
            ("a song asked for", vec![], vec![ask(1, false)], song(1, Some(1))),
            ("another, waiting with it", vec![], vec![ask(1, false), ask(2, false)], None),
            ("both decided", vec![], vec![], None),
            ("a provider's, not accepted unseen", vec![], vec![ask(3, true)], song(3, None)),
        ];
        let mut heard = Heard::default();
        for (what, knocking, asked, news) in steps {
            assert_eq!(heard.news(&knocking, &asked), news, "{what}");
        }
    }

    #[test]
    fn a_call_waits_until_it_is_answered() {
        let ana = JamMember { id: "ana".into(), name: "Ana".into(), role: Role::Guest };
        let asked = Pending { request: 7, from: "ana".into(), from_name: "Ana".into(), song: Default::default(), provider: false };
        let (knock, song) = (JamCall::knock(&ana), JamCall::song(&asked));
        let mut host = JamView { knocking: vec![ana], pending: vec![asked], ..view(true) };
        assert!(host.waits(&knock) && host.waits(&song));
        host.pending[0].request = 8;
        host.knocking.clear();
        assert!(!host.waits(&knock) && !host.waits(&song), "let in, and another song asked for");
        let mut guest = JamView { knocking: vec![JamMember { id: "ana".into(), name: "Ana".into(), role: Role::Guest }], ..view(false) };
        assert!(!guest.waits(&knock), "a guest decides nothing");
        guest.members[1].role = Role::Admin;
        assert!(guest.waits(&knock));
    }

    #[test]
    fn the_host_and_admins_let_people_in() {
        let mut guest = view(false);
        assert!(!guest.admits());
        guest.members[1].role = Role::Admin;
        assert!(guest.admits());
        assert!(view(true).admits());
    }
}
