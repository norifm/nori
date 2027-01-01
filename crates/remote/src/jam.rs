//! A jam as its host keeps it: who is in it with which role, who asks to be let in, the songs asked for
//! and waiting, and who asked for the songs that went in. Only the host's device plays.

use std::collections::{HashMap, HashSet};

use nori_model::{is_provider_id, is_shared, Song};
use serde::{Deserialize, Serialize};

use crate::wire::{DeviceState, Entry, GuestStreams, JamMember, JamState, Member, Op, Pending, Refusal, Role};

/// Requests one member may have waiting at once: a guest cannot fill the list (each provider song
/// accepted is a download).
const MAX_WAITING: usize = 5;

/// Who applies a jam op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By<'a> {
    /// The host's own account: its device or another of its devices.
    Host,
    /// A member, by the id the relay stamped.
    Member(&'a str),
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiting {
    request: u64,
    from: String,
    from_name: String,
    song: Song,
}

/// Serialized, it is the jam its host comes back to: all but who is in its room, which is heard anew.
#[derive(Clone, Serialize, Deserialize)]
pub struct Jam {
    /// The same across a handoff, even for commands still in flight to a previous host.
    #[serde(default = "crate::new_id")]
    pub session: String,
    /// Where its members meet: the sync server's room, or the host's door.
    pub room: String,
    /// What a guest joins with: the link and QR code carry it.
    pub invite: String,
    host: JamMember,
    /// The members present now, the host not among them.
    #[serde(skip)]
    members: Vec<JamMember>,
    /// Roles given, kept while a member is away.
    roles: HashMap<String, Role>,
    /// Who joins waits until the host or an admin lets them in.
    ask_first: bool,
    /// Those let in, kept while away.
    admitted: HashSet<String>,
    /// Those turned away or sent out: they stay out.
    refused: HashSet<String>,
    /// Those present who wait to be let in.
    #[serde(skip)]
    knocking: Vec<JamMember>,
    /// Guests present or waiting when another host took over, before they say hello again.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    arriving: HashSet<String>,
    waiting: Vec<Waiting>,
    next_request: u64,
    remote_songs: bool,
    /// Host-only policy for new requests. Pending requests still need a decision.
    pub auto_accept: bool,
    /// List positions survive a handoff or a restart, playlist sequence numbers do not.
    /// None on a jam kept by an older device.
    #[serde(default)]
    pub by_index: Option<std::collections::BTreeMap<u32, (String, String)>>,
    /// The last requester of a song, also read by older hosts.
    added: HashMap<String, String>,
}

impl Jam {
    pub fn new(room: String, invite: String, host_id: String, host_name: String) -> Jam {
        Jam { session: crate::new_id(), room, invite, host: JamMember { id: host_id, name: host_name, role: Role::Host }, members: Vec::new(), roles: HashMap::new(), ask_first: false, admitted: HashSet::new(), refused: HashSet::new(), knocking: Vec::new(), arriving: HashSet::new(), waiting: Vec::new(), next_request: 1, remote_songs: false, auto_accept: false, by_index: Some(Default::default()), added: HashMap::new() }
    }

    /// The host's device goes by `id` and `name` now, its app having started again.
    pub fn hosted_by(&mut self, id: String, name: String) {
        (self.host.id, self.host.name) = (id, name);
    }

    /// Allows members to request songs from external providers in this room.
    pub fn remote_songs(&mut self, on: bool) {
        self.remote_songs = on;
    }

    /// Whether who joins waits to be let in ("Ask me first"). Turned off, everyone waiting is in.
    pub fn ask_first(&mut self, on: bool) {
        self.ask_first = on;
        if !on {
            self.admitted.extend(self.arriving.iter().cloned());
            for m in std::mem::take(&mut self.knocking) {
                self.admitted.insert(m.id.clone());
                self.members.push(m);
            }
        }
    }

    /// Takes who is in the jam's room now; true when that changed who is in or waits. Requests of a
    /// member who left stay. Under "Ask me first", one not let in yet waits; one turned away stays out.
    pub fn present(&mut self, listed: &[Member]) -> bool {
        let (mut members, mut knocking) = (Vec::new(), Vec::new());
        for m in listed.iter().filter(|m| m.id != self.host.id && !self.refused.contains(&m.id)) {
            self.arriving.remove(&m.id);
            let member = JamMember { id: m.id.clone(), name: m.name.clone(), role: self.roles.get(&m.id).copied().unwrap_or(Role::Guest) };
            if !self.ask_first || self.admitted.contains(&m.id) {
                self.admitted.insert(m.id.clone());
                members.push(member);
            } else {
                knocking.push(member);
            }
        }
        // Whoever knocked first stays first: the room lists by id, and the one asked about must not change
        // under the finger that lets them in.
        knocking.sort_by_key(|m| self.knocking.iter().position(|k| k.id == m.id).unwrap_or(usize::MAX));
        let changed = members != self.members || knocking != self.knocking;
        (self.members, self.knocking) = (members, knocking);
        changed
    }

    /// The role of `by`; None for one not in the jam.
    pub fn role(&self, by: By) -> Option<Role> {
        match by {
            By::Host => Some(Role::Host),
            By::Member(id) => self.members.iter().find(|m| m.id == id).map(|m| m.role),
        }
    }

    fn name(&self, by: By) -> String {
        match by {
            By::Host => self.host.name.clone(),
            By::Member(id) => self.members.iter().find(|m| m.id == id).map_or_else(String::new, |m| m.name.clone()),
        }
    }

    /// Whether this member may choose `song`, including the host's provider permission. A song of a public link
    /// plays by its address, and the host opens none a guest names.
    pub fn may_request(&self, by: By, song: &Song) -> Result<(), Refusal> {
        self.role(by).ok_or(Refusal::NotAllowed)?;
        if matches!(by, By::Member(_)) && (is_provider_id(&song.id) && !self.remote_songs || is_shared(&song.id)) {
            Err(Refusal::NotAllowed)
        } else {
            Ok(())
        }
    }

    /// Records songs an admin adds directly to the queue.
    pub fn queue_songs(&mut self, by: By, songs: &[Song]) -> Result<(), Refusal> {
        if !matches!(self.role(by), Some(Role::Host | Role::Admin)) {
            return Err(Refusal::NotAllowed);
        }
        for song in songs {
            self.may_request(by, song)?;
        }
        let name = self.name(by);
        for song in songs {
            self.added.insert(song.id.clone(), name.clone());
        }
        Ok(())
    }
    /// Applies a jam op; the song to add to the queue when one goes in.
    pub fn apply(&mut self, by: By, op: Op) -> Result<Option<Song>, Refusal> {
        let role = self.role(by).ok_or(Refusal::NotAllowed)?;
        if let Op::Request { song } = &op {
            self.may_request(by, song)?;
        }
        let decides = matches!(role, Role::Host | Role::Admin);
        match op {
            Op::Request { song } if decides || self.auto_accept => {
                self.added.insert(song.id.clone(), self.name(by));
                Ok(Some(song))
            }
            Op::Request { song } => {
                let By::Member(from) = by else { return Err(Refusal::NotAllowed) };
                if self.waiting.iter().any(|w| w.song.id == song.id && w.song.source == song.source) {
                    return Ok(None);
                }
                if self.waiting.iter().filter(|w| w.from == from).count() >= MAX_WAITING {
                    return Err(Refusal::TooMany);
                }
                let request = self.next_request;
                self.next_request += 1;
                self.waiting.push(Waiting { request, from: from.to_string(), from_name: self.name(by), song });
                Ok(None)
            }
            Op::Decide { request, accept } if decides => {
                let at = self.waiting.iter().position(|w| w.request == request).ok_or(Refusal::Unknown)?;
                let w = self.waiting.remove(at);
                Ok(accept.then(|| {
                    self.added.insert(w.song.id.clone(), w.from_name);
                    w.song
                }))
            }
            Op::Promote { member, admin } if role == Role::Host => {
                let role = if admin { Role::Admin } else { Role::Guest };
                if let Some(m) = self.members.iter_mut().find(|m| m.id == member) {
                    m.role = role;
                } else if !self.arriving.contains(&member) || !self.admitted.contains(&member) {
                    return Err(Refusal::Unknown);
                }
                self.roles.insert(member, role);
                Ok(None)
            }
            Op::Kick { member } if role == Role::Host => {
                if let Some(at) = self.members.iter().position(|m| m.id == member) {
                    self.members.remove(at);
                } else if !self.admitted.contains(&member) || !self.arriving.remove(&member) {
                    return Err(Refusal::Unknown);
                }
                self.admitted.remove(&member);
                self.roles.remove(&member);
                self.refused.insert(member.clone());
                self.waiting.retain(|w| w.from != member);
                Ok(None)
            }
            Op::Admit { member, accept } if decides => {
                let at = self.knocking.iter().position(|m| m.id == member);
                if at.is_none() && (role != Role::Host || self.admitted.contains(&member) || !self.arriving.remove(&member)) {
                    return Err(Refusal::Unknown);
                }
                let m = at.map(|at| self.knocking.remove(at));
                if accept {
                    self.admitted.insert(member);
                    self.members.extend(m);
                } else {
                    self.refused.insert(member);
                }
                Ok(None)
            }
            _ => Err(Refusal::NotAllowed),
        }
    }

    /// The jam for its next host: its controls work while guests reconnect, without listing them as present.
    pub fn handed_over(&self) -> Jam {
        let mut jam = self.clone();
        jam.arriving.extend(jam.members.drain(..).chain(jam.knocking.drain(..)).map(|m| m.id));
        jam
    }

    /// `f` for each song asked for that waits.
    pub fn each_waiting(&mut self, f: impl FnMut(&mut Song)) {
        self.waiting.iter_mut().map(|w| &mut w.song).for_each(f);
    }

    /// Who asked for song `id`, if it came in through the jam.
    pub fn added_by(&self, id: &str) -> Option<String> {
        self.added.get(id).cloned()
    }

    /// Who asked for each song that came in through the jam, by song id.
    pub fn added(&self) -> &HashMap<String, String> {
        &self.added
    }

    /// Whether member `id` was sent out or turned away.
    pub fn is_out(&self, id: &str) -> bool {
        self.refused.contains(id)
    }

    /// Those present who wait to be let in.
    pub fn knocking(&self) -> &[JamMember] {
        &self.knocking
    }

    /// Its members and requests; the playback guests play along by and the lyrics are the host's to add.
    pub fn state(&self) -> JamState {
        JamState {
            members: std::iter::once(&self.host).chain(&self.members).cloned().collect(),
            pending: self
                .waiting
                .iter()
                .map(|w| Pending { request: w.request, from: w.from.clone(), from_name: w.from_name.clone(), song: Entry::of(0, 0, &w.song, None), provider: is_provider_id(&w.song.id) })
                .collect(),
            along: None,
            lyrics: None,
            remote_songs: self.remote_songs,
            ask_first: self.ask_first,
            knocking: self.knocking.clone(),
            ..Default::default()
        }
    }
}

/// Where a jam's guest gets a plugin's song from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestSource {
    /// The host's device answers the guest's reads and streams, as a LAN jam's guest plays.
    Host,
    /// The address the host resolved and sent. With `then_lookup`, when that address fails, the
    /// guest's own plugin looks the song up by its id.
    HostAddress { then_lookup: bool },
    /// The guest's own plugin looks the song up by its id, signed out.
    Lookup,
    /// Nowhere: the guest sees the queue and asks for songs.
    RequestsOnly,
}

impl GuestStreams {
    /// Where a guest gets a song: `same_network` when it reaches the host's device directly,
    /// `plugin_runs` when the provider's plugin runs on the guest's device.
    pub fn source(self, same_network: bool, plugin_runs: bool) -> GuestSource {
        match self {
            _ if same_network => GuestSource::Host,
            GuestStreams::HostAddress => GuestSource::HostAddress { then_lookup: plugin_runs },
            GuestStreams::GuestLookup if plugin_runs => GuestSource::Lookup,
            GuestStreams::GuestLookup | GuestStreams::SameNetwork => GuestSource::RequestsOnly,
        }
    }
}

/// Keep the host's playback controls and personal library details off the guest connection.
/// Apply this to a copy so paired controllers still see the host's devices and favorites.
pub fn for_guest(state: &mut DeviceState) {
    state.outputs.clear();
    state.apart.clear();
    state.sources.clear();
    state.library.clear();
    state.library_sources.clear();
    let moves = state.handed_to.take().is_some();
    state.received_queue = None;
    state.page = None;
    state.modes = None;
    state.previous = None;
    state.takes_jam = false;
    if let Some(jam) = &mut state.jam {
        jam.desk = None;
        jam.moves = moves;
    }
    let pending = state.jam.iter_mut().flat_map(|j| j.pending.iter_mut().map(|p| &mut p.song));
    for entry in state.entries.iter_mut().chain(pending) {
        entry.starred = false;
        if entry.cover_art.as_deref().is_some_and(|id| id.starts_with("file://")) {
            entry.cover_art = None;
        }
    }
}

/// What a guest waiting to be let in sees of its host's `state`: the host, and who waits; nothing of
/// the jam's playback, queue, requests or music.
pub fn seen_waiting(state: &DeviceState) -> DeviceState {
    let jam = state.jam.as_ref().map(|j| JamState {
        members: j.members.iter().filter(|m| m.role == Role::Host).cloned().collect(),
        ask_first: j.ask_first,
        knocking: j.knocking.clone(),
        ..Default::default()
    });
    DeviceState { instance: state.instance, seq: state.seq, at_us: state.at_us, jam, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Song {
        Song { id: id.into(), title: id.into(), ..Default::default() }
    }

    fn member(id: &str) -> Member {
        Member { id: id.into(), name: id.to_uppercase(), ..Default::default() }
    }

    fn jam() -> Jam {
        let mut j = Jam::new("j".into(), "k".into(), "host".into(), "Host".into());
        assert!(j.present(&[member("host"), member("ann"), member("bob")]));
        j
    }

    fn request(j: &mut Jam, by: By, id: &str) -> Result<Option<Song>, Refusal> {
        j.apply(by, Op::Request { song: song(id) })
    }

    #[test]
    fn guests_ask_admins_and_the_host_decide() {
        let mut j = jam();
        assert_eq!(request(&mut j, By::Member("ann"), "s1"), Ok(None), "a guest's request waits");
        assert_eq!(request(&mut j, By::Member("bob"), "s1"), Ok(None), "the same song asked twice waits once");
        assert_eq!(j.state().pending.len(), 1);
        let req = j.state().pending[0].request;
        assert_eq!(j.apply(By::Member("bob"), Op::Decide { request: req, accept: true }), Err(Refusal::NotAllowed), "a guest cannot accept");
        assert_eq!(j.apply(By::Member("ann"), Op::Promote { member: "bob".into(), admin: true }), Err(Refusal::NotAllowed));
        assert_eq!(j.apply(By::Host, Op::Promote { member: "bob".into(), admin: true }), Ok(None));
        assert_eq!(j.apply(By::Member("bob"), Op::Decide { request: req, accept: true }), Ok(Some(song("s1"))), "an admin accepts");
        assert_eq!(j.added_by("s1").as_deref(), Some("ANN"), "added by whoever asked");
        assert_eq!(j.apply(By::Member("bob"), Op::Decide { request: req, accept: true }), Err(Refusal::Unknown), "decided once");
        assert_eq!(request(&mut j, By::Member("bob"), "s2"), Ok(Some(song("s2"))), "an admin's request goes straight in");
        assert_eq!(request(&mut j, By::Host, "s3"), Ok(Some(song("s3"))));
        assert_eq!(request(&mut j, By::Member("eve"), "s4"), Err(Refusal::NotAllowed), "not a member");

        request(&mut j, By::Member("ann"), "s5").unwrap();
        let req = j.state().pending[0].request;
        assert_eq!(j.apply(By::Host, Op::Decide { request: req, accept: false }), Ok(None), "declined");
        assert!(j.state().pending.is_empty() && j.added_by("s5").is_none());
    }

    #[test]
    fn auto_accept_only_skips_approval_for_new_requests() {
        let mut j = jam();
        let guest = By::Member("ann");
        assert_eq!(request(&mut j, guest, "s1"), Ok(None));
        let pending = j.state().pending;
        j.auto_accept = true;
        assert_eq!(request(&mut j, guest, "s2"), Ok(Some(song("s2"))));
        assert_eq!(j.added_by("s2").as_deref(), Some("ANN"));
        assert_eq!(j.state().pending, pending);
        assert_eq!(j.apply(guest, Op::Decide { request: pending[0].request, accept: true }), Err(Refusal::NotAllowed));
        assert_eq!(j.queue_songs(guest, &[song("s3")]), Err(Refusal::NotAllowed));
        assert_eq!(request(&mut j, By::Member("eve"), "s3"), Err(Refusal::NotAllowed));
        let remote = "ext-deezer-song-9";
        assert_eq!(request(&mut j, guest, remote), Err(Refusal::NotAllowed));
        j.remote_songs(true);
        assert_eq!(request(&mut j, guest, remote), Ok(Some(song(remote))));
        assert_eq!(request(&mut j, guest, &nori_model::shared_song("https://music.example/share/x", "s1")), Err(Refusal::NotAllowed), "the host opens no address a guest names");
        j.auto_accept = false;
        assert_eq!(request(&mut j, guest, "s3"), Ok(None));
        assert_eq!(j.state().pending.len(), 2);
    }

    #[test]
    fn waiting_requests_are_capped_and_follow_their_member() {
        let mut j = jam();
        for i in 0..MAX_WAITING {
            request(&mut j, By::Member("ann"), &format!("a{i}")).unwrap();
        }
        assert_eq!(request(&mut j, By::Member("ann"), "more"), Err(Refusal::TooMany));
        request(&mut j, By::Member("bob"), "b").unwrap();

        // Away for a while: requests and role stay.
        j.apply(By::Host, Op::Promote { member: "bob".into(), admin: true }).unwrap();
        assert!(j.present(&[member("host"), member("ann")]));
        assert_eq!(j.state().pending.len(), MAX_WAITING + 1);
        j.present(&[member("host"), member("ann"), member("bob")]);
        assert_eq!(j.state().members.iter().find(|m| m.id == "bob").map(|m| m.role), Some(Role::Admin));

        assert_eq!(j.apply(By::Host, Op::Kick { member: "ann".into() }), Ok(None));
        let st = j.state();
        assert_eq!(st.pending.iter().map(|p| p.from.as_str()).collect::<Vec<_>>(), ["bob"], "a kicked member's requests go too");
        assert_eq!(st.members.iter().map(|m| (m.id.as_str(), m.role)).collect::<Vec<_>>(), [("host", Role::Host), ("bob", Role::Admin)]);
    }

    #[test]
    fn a_guest_gets_a_song_where_the_plugin_says_it_works() {
        use GuestSource as S;
        use GuestStreams as D;
        // Declared, same network, the plugin runs on the guest: where the song comes from.
        let table = [
            (D::SameNetwork, true, false, S::Host),
            (D::SameNetwork, false, true, S::RequestsOnly),
            (D::HostAddress, true, true, S::Host),
            (D::HostAddress, false, true, S::HostAddress { then_lookup: true }),
            (D::HostAddress, false, false, S::HostAddress { then_lookup: false }),
            (D::GuestLookup, true, false, S::Host),
            (D::GuestLookup, false, true, S::Lookup),
            (D::GuestLookup, false, false, S::RequestsOnly),
        ];
        for (declared, same_network, plugin_runs, source) in table {
            assert_eq!(declared.source(same_network, plugin_runs), source, "{declared:?}, same network {same_network}, plugin runs {plugin_runs}");
        }
    }

    #[test]
    fn guest_playback_keeps_the_queue_without_the_hosts_personal_details() {
        let row = Entry { starred: true, cover_art: Some("file:///private/folder/art.jpg".into()), title: "Now".into(), ..Default::default() };
        let host = DeviceState { entries: vec![row], handed_to: Some("phone".into()), received_queue: Some(crate::wire::Obeyed { from: "desk".into(), id: 8 }), jam: Some(JamState::default()), previous: Some(Default::default()), ..Default::default() };
        let mut guest = host.clone();
        for_guest(&mut guest);
        assert!(host.entries[0].starred);
        assert_eq!(guest.entries[0], Entry { title: "Now".into(), ..Default::default() });
        assert!(guest.handed_to.is_none() && guest.jam.unwrap().moves, "told that it moves, not where to");
        assert!(guest.received_queue.is_none() && guest.previous.is_none());
    }

    #[test]
    fn one_waiting_sees_only_that_it_waits() {
        use crate::wire::{Along, JamMusic};
        let mut j = jam();
        j.ask_first(true);
        j.present(&[member("ann"), member("bob"), member("joe")]);
        request(&mut j, By::Member("ann"), "s1").unwrap();
        let jam = JamState { along: Some(Along { speed: 1.0, pitch: 1.0, mix: None }), music: Some(JamMusic::default()), ..j.state() };
        let state = DeviceState { seq: 4, playing: true, index: Some(0), len: 1, entries: vec![Entry::of(0, 0, &song("s1"), None)], jam: Some(jam), ..Default::default() };
        let seen = seen_waiting(&state);
        let jam = seen.jam.clone().unwrap();
        assert_eq!((jam.members.iter().map(|m| m.role).collect::<Vec<_>>(), jam.knocking.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), jam.ask_first), (vec![Role::Host], vec!["joe"], true));
        assert_eq!(DeviceState { jam: None, ..seen.clone() }, DeviceState { seq: 4, ..Default::default() }, "no playback or queue");
        assert_eq!(JamState { members: Vec::new(), knocking: Vec::new(), ask_first: false, ..jam }, JamState::default(), "no requests, music or playing along");
    }

    #[test]
    fn asked_first_admins_and_the_host_let_people_in() {
        let mut j = Jam::new("j".into(), "k".into(), "host".into(), "Host".into());
        j.present(&[member("ann")]);
        j.apply(By::Host, Op::Promote { member: "ann".into(), admin: true }).unwrap();
        j.ask_first(true);
        assert!(j.present(&[member("ann"), member("bob"), member("eve"), member("joe")]));
        let ids = |v: &[JamMember]| v.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        assert_eq!((ids(&j.state().members), ids(&j.state().knocking)), (vec!["host".to_string(), "ann".into()], vec!["bob".to_string(), "eve".into(), "joe".into()]), "already in, and waiting");
        assert_eq!(request(&mut j, By::Member("bob"), "s1"), Err(Refusal::NotAllowed), "one waiting asks for nothing");
        assert_eq!(j.apply(By::Member("ann"), Op::Admit { member: "bob".into(), accept: true }), Ok(None), "an admin lets in");
        assert_eq!(j.apply(By::Host, Op::Admit { member: "eve".into(), accept: false }), Ok(None), "the host turns away");
        assert_eq!(j.apply(By::Member("bob"), Op::Admit { member: "joe".into(), accept: true }), Err(Refusal::NotAllowed), "a guest lets no one in");
        assert_eq!(j.apply(By::Host, Op::Admit { member: "eve".into(), accept: true }), Err(Refusal::Unknown), "decided once");
        assert_eq!(request(&mut j, By::Member("bob"), "s1"), Ok(None), "let in, a guest");
        j.present(&[member("ann"), member("bob"), member("eve"), member("joe")]);
        assert_eq!((ids(&j.state().members), ids(&j.state().knocking)), (vec!["host".to_string(), "ann".into(), "bob".into()], vec!["joe".to_string()]), "turned away stays out");
        j.apply(By::Host, Op::Kick { member: "bob".into() }).unwrap();
        j.ask_first(false);
        j.present(&[member("ann"), member("bob"), member("joe")]);
        assert_eq!((ids(&j.state().members), ids(&j.state().knocking)), (vec!["host".to_string(), "ann".into(), "joe".into()], vec![]), "anyone with the link, but not one sent out");
    }

    #[test]
    fn whoever_knocked_first_stays_first() {
        let mut j = jam();
        j.ask_first(true);
        j.present(&[member("joe")]);
        j.present(&[member("dan"), member("eve"), member("joe")]);
        let waits = |j: &Jam| j.knocking().iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        assert_eq!(waits(&j), ["joe", "dan", "eve"]);
        assert!(!j.present(&[member("eve"), member("dan"), member("joe")]), "the room's order changes nothing");
        j.present(&[member("dan"), member("eve")]);
        assert_eq!(waits(&j), ["dan", "eve"], "one who left gives up the place");
    }

    #[test]
    fn host_actions_during_a_move_can_arrive_before_the_guests() {
        let mut old = jam();
        old.ask_first(true);
        let listed = [member("ann"), member("bob"), member("eve")];
        old.present(&listed);
        let mut new: Jam = serde_json::from_slice(&serde_json::to_vec(&old.handed_over()).unwrap()).unwrap();
        assert!(new.knocking().is_empty());
        new.apply(By::Host, Op::Promote { member: "ann".into(), admin: true }).unwrap();
        new.apply(By::Host, Op::Kick { member: "bob".into() }).unwrap();
        new.apply(By::Host, Op::Admit { member: "eve".into(), accept: true }).unwrap();
        new.present(&listed);
        assert_eq!(new.role(By::Member("ann")), Some(Role::Admin));
        assert_eq!(new.role(By::Member("bob")), None);
        assert_eq!(new.role(By::Member("eve")), Some(Role::Guest));
    }

    #[test]
    fn provider_requests_need_room_permission() {
        for admin in [false, true] {
            let mut j = jam();
            if admin {
                j.apply(By::Host, Op::Promote { member: "ann".into(), admin: true }).unwrap();
            }
            assert_eq!(request(&mut j, By::Member("ann"), "ext-deezer-song-9"), Err(Refusal::NotAllowed));
            assert!(j.state().pending.is_empty());
            assert_eq!(request(&mut j, By::Host, "ext-deezer-song-9"), Ok(Some(song("ext-deezer-song-9"))));
        }
    }

    #[test]
    fn room_permission_changes_apply_to_members() {
        let mut j = jam();
        j.remote_songs(true);
        request(&mut j, By::Member("ann"), "ext-deezer-song-9").unwrap();
        assert!(j.state().remote_songs);
        j.remote_songs(false);
        assert_eq!(request(&mut j, By::Member("bob"), "ext-deezer-song-10"), Err(Refusal::NotAllowed));
        assert_eq!(j.state().pending.len(), 1);
        assert!(!Jam::new("other".into(), "invite".into(), "host".into(), "Host".into()).state().remote_songs);
    }

    #[test]
    fn provider_requests_are_marked() {
        let mut j = jam();
        j.remote_songs(true);
        request(&mut j, By::Member("ann"), "ext-deezer-song-9").unwrap();
        request(&mut j, By::Member("ann"), "s1").unwrap();
        let provider: Vec<bool> = j.state().pending.iter().map(|p| p.provider).collect();
        assert_eq!(provider, [true, false]);
    }
}
