//! What a jam's screen says under its header, and who there lets people in: the same on every client.

use super::{JamGuests, JamView};
use nori_remote::wire::{Role, Unreachable};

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

impl JamView {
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
    fn the_host_and_admins_let_people_in() {
        let mut guest = view(false);
        assert!(!guest.admits());
        guest.members[1].role = Role::Admin;
        assert!(guest.admits());
        assert!(view(true).admits());
    }
}
