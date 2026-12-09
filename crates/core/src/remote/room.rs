//! A jam on the sync server: its room, which anyone with the invite enters, unpaired. Every message is
//! sealed with the invite's key; the host's are signed too, and a guest takes only what the invite's
//! host key signed. Guests send their commands and reads to the host's device, which decides and says
//! the jam's state to everyone. A guest plays the host's songs with its own account on the host's
//! server, or from the jam's Navidrome share; a song it can get neither way is skipped here.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use futures_util::future::select;
use nori_remote::wire::{self, Body, DeviceState, HostPage, HostRead, JamMusic, JamSaid, Member, Op, Outgoing, Room, Shared, SharedSong};
use nori_remote::Invite;
use nori_sync::{JamHeard, JamRoom, JamSeal};
use nori_time::Duration;

use super::{note, songs_of_guest_state, GuestJam, Hosted, HostJam, JamError, Remote, Via};
use crate::client::NetResult;
use crate::jam_share::{GuestFetch, JamShareEvent, JamShareHeard};
use crate::settings::ServerKind;
use crate::transport::NetError;
use crate::Song;

/// A sync-server jam guest's profile key ([`nori_remote::guest_key`]).
pub(crate) const GUEST: &str = "room";

/// How long a jam's host may be gone (closed, offline, paused too long) before the jam ends.
const GONE_ENDS: Duration = Duration::from_secs(5 * 60);

/// How long a guest waits for the host to answer a read.
const READ_WAIT: Duration = Duration::from_secs(15);

/// The songs after the one playing the jam's share holds: the one that plays next.
const SHARED_AHEAD: usize = 1;

/// How the room's clock is asked again once its burst is done.
pub(super) const CLOCK_EVERY: Duration = Duration::from_secs(3 * 60);

/// Where a jam's guests stand with the host's music.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamGuests {
    /// They can listen along.
    Listen,
    /// Nothing of this profile's plays on another device: guests only ask for songs.
    RequestsOnly,
    /// The first guest that could not get the songs said why.
    Unreachable { why: wire::Unreachable },
}

/// The jam on the sync server this device hosts or is a guest in.
pub(super) struct RoomJam {
    seal: JamSeal,
    /// What the sync server tells it to; left by it.
    room: Arc<dyn JamRoom>,
    /// In the room now.
    pub(super) inside: bool,
    /// The host's number in the room, once its signed word was heard (a guest's); this device's (the host's).
    host: Option<u32>,
    /// The guests that said who they are, by their number in the room (the host's).
    guests: HashMap<u32, Member>,
    /// Since when the host is gone, on this device's clock, and the timer that ends the jam then.
    gone: Option<(i64, u64)>,
    /// The host's answers to this guest's reads, by the read's id; None for one it could not answer.
    pages: HashMap<u64, Option<HostPage>>,
    /// This guest told the host it could not get the songs.
    told_unreachable: bool,
}

impl RoomJam {
    pub(super) fn hosts(&self) -> bool {
        self.seal.hosts()
    }

    pub(super) fn host_gone(&self) -> bool {
        self.gone.is_some()
    }
}

/// Hands what the jam's room hears to its remote.
struct Heard(Weak<Remote>);

impl JamRoom for Heard {
    fn heard(&self, heard: JamHeard) {
        if let Some(remote) = self.0.upgrade() {
            remote.room_heard(heard);
        }
    }
}

/// Hands what becomes of the jam's share to its remote.
struct ShareHeard(Weak<Remote>);

impl JamShareHeard for ShareHeard {
    fn heard(&self, event: JamShareEvent) {
        if let Some(remote) = self.0.upgrade() {
            remote.share_heard(event);
        }
    }
}

/// What a guest is told of a song of the share.
fn shared(song: &crate::jam_share::SharedSong) -> Shared {
    use crate::jam_share::SharedSong as S;
    match song {
        S::Preparing => Shared::Preparing,
        S::Ready { address, cover } => Shared::Ready { url: address.clone(), cover: cover.clone() },
        S::Skipped { .. } => Shared::Skipped,
    }
}

impl Remote {
    /// Opens a jam in a new room on the sync server; its invite link.
    pub(super) async fn open_room_jam(self: Arc<Self>) -> Result<Option<String>, JamError> {
        let group = self.group.clone().ok_or(JamError::NoSyncServer)?;
        let settings = &self.client.core.session.settings;
        let server = nori_sync::sync_server(true, settings.with_prefs(|p| p.sync_server.clone()).flatten()).ok_or(JamError::NoSyncServer)?;
        let seal = JamSeal::hosting();
        let link = nori_remote::invite_link(&server, &seal.key_text(), &seal.host_text());
        let room = seal.room();
        let heard: Arc<dyn JamRoom> = Arc::new(Heard(Arc::downgrade(&self)));
        {
            let mut i = self.inner.lock();
            if !matches!(i.host, HostJam::None) || self.me.kind == crate::remote::DeviceKind::Guest {
                return Ok(None);
            }
            let invite = seal.key_text();
            super::remember_hosted(settings, &invite);
            let jam = nori_remote::jam::Jam::new(room.as_str().to_string(), invite, self.id.clone(), self.me.name.clone());
            i.host = HostJam::Hosting(Box::new(Hosted::new(jam, link.clone())));
            i.room_jam = Some(RoomJam { seal, room: heard.clone(), inside: false, host: None, guests: HashMap::new(), gone: None, pages: HashMap::new(), told_unreachable: false });
            i.unsaid = true;
        }
        // A jam plays here: what plays on another device comes back first.
        self.clone().pick(None);
        group.jam_open(server, room, true, heard);
        self.start_share();
        self.retime();
        self.publish();
        self.hear_plans();
        Ok(Some(link))
    }

    /// Starts the jam's Navidrome share, for a server's profile: guests without an account there fetch
    /// the songs from it.
    fn start_share(self: &Arc<Self>) {
        if self.client.core.kind() != ServerKind::Subsonic {
            return;
        }
        let me = self.clone();
        self.spawn(async move {
            let started = me.client.start_jam_share(me.tasks.clone(), Arc::new(ShareHeard(Arc::downgrade(&me)))).await;
            let ended = {
                let mut i = me.inner.lock();
                match (i.hosted_mut(), started) {
                    (Some(h), Ok(share)) => {
                        h.share = Some(Arc::new(share));
                        None
                    }
                    (Some(h), Err(e)) => {
                        crate::alog::info(&format!("remote: the jam has no share: {e:?}"));
                        h.unshared = Some(wire::Unreachable::SharingOff);
                        None
                    }
                    // The jam ended while its share started.
                    (None, Ok(share)) => Some(share),
                    (None, Err(_)) => return,
                }
            };
            match ended {
                Some(share) => {
                    if let Err(e) = share.end().await {
                        crate::alog::info(&format!("remote: the jam's share stays until the profile opens again: {e}"));
                    }
                }
                None => me.publish(),
            }
        });
    }

    /// A guest profile of a sync-server jam enters its room.
    pub(super) fn enter_guest_room(self: &Arc<Self>) {
        if self.me.kind != crate::remote::DeviceKind::Guest {
            return;
        }
        let Some(group) = self.group.clone() else { return };
        let url = self.client.profile.read().url.clone();
        let Some(Invite::Sync { server, key, host }) = nori_remote::parse_invite(&url) else { return };
        let Some(seal) = JamSeal::joining(&key, &host) else { return };
        let room = seal.room();
        let heard: Arc<dyn JamRoom> = Arc::new(Heard(Arc::downgrade(self)));
        {
            let mut i = self.inner.lock();
            i.you = self.id.clone();
            i.room_jam = Some(RoomJam { seal, room: heard.clone(), inside: false, host: None, guests: HashMap::new(), gone: None, pages: HashMap::new(), told_unreachable: false });
        }
        group.jam_open(server, room, false, heard);
    }

    /// Leaves the jam's room, after saying so when `say`: the host that it ends, a guest that it leaves.
    pub(super) fn leave_room(&self, say: bool) {
        let Some(r) = self.inner.lock().room_jam.take() else { return };
        if say && r.inside {
            let said = if r.hosts() { JamSaid::End } else { JamSaid::Bye };
            self.out(super::Out::Jam { to: None, payload: r.seal.seal(&serde_json::to_vec(&said).expect("what a jam says serializes")) });
        }
        self.out(super::Out::JamLeave(r.room));
        self.answered.notify();
    }

    /// Says `said` in the jam's room, to the member numbered `to` or everyone, sealed (and signed while
    /// hosting).
    pub(super) fn jam_tell(&self, to: Option<u32>, said: &JamSaid) {
        let payload = {
            let i = self.inner.lock();
            let Some(r) = i.room_jam.as_ref().filter(|r| r.inside) else { return };
            r.seal.seal(&serde_json::to_vec(said).expect("what a jam says serializes"))
        };
        self.out(super::Out::Jam { to, payload });
    }

    /// Says the jam's `state` in its room: to everyone, or while some wait to be let in, to each one let
    /// in, and to each one waiting only that it waits.
    pub(super) fn room_state(&self, state: DeviceState) {
        let waiting: Option<Vec<(u32, bool)>> = {
            let i = self.inner.lock();
            let knocking = i.hosted().map(|h| h.jam.knocking()).filter(|k| !k.is_empty());
            knocking.map(|k| {
                let guests = i.room_jam.as_ref().map(|r| r.guests.iter()).into_iter().flatten();
                guests.map(|(n, m)| (*n, k.iter().any(|w| w.id == m.id))).collect()
            })
        };
        let Some(guests) = waiting else {
            return self.jam_tell(None, &JamSaid::State { state: Box::new(state) });
        };
        let outside = JamSaid::State { state: Box::new(nori_remote::jam::seen_waiting(&state)) };
        let inside = JamSaid::State { state: Box::new(state) };
        for (n, waits) in guests {
            self.jam_tell(Some(n), if waits { &outside } else { &inside });
        }
    }

    /// Sends guest `member` out: the room's guests drop it, and the host hears it no more.
    pub(super) fn sent_out(&self, member: &str) {
        self.jam_tell(None, &JamSaid::Out { member: member.to_string() });
    }

    /// A guest's command `op` to the jam's host `host`: through its door in a LAN jam, through the room
    /// otherwise.
    pub(super) fn to_host(self: Arc<Self>, host: String, op: Op) {
        let to = self.inner.lock().room_jam.as_ref().map(|r| r.host);
        match to {
            // A LAN jam's host, through its door.
            None => {
                let command = Body::Command { id: self.next_id(), op: Box::new(op) };
                self.out(super::Out::send(super::Link::Host, Outgoing { to: Some(host), body: Some(command), ..Default::default() }));
            }
            Some(Some(n)) => {
                let id = self.next_id();
                self.jam_tell(Some(n), &JamSaid::Command { id, op: Box::new(op) });
            }
            // The host is not heard yet: nothing reaches it.
            Some(None) => {}
        }
    }

    /// Where this profile's guests stand with its music: `hosted`'s, or a jam started here.
    pub(super) fn guests(&self, hosted: Option<&Hosted>) -> JamGuests {
        if let Some(why) = hosted.and_then(|h| h.unreachable.or(h.unshared)) {
            return JamGuests::Unreachable { why };
        }
        let core = &self.client.core;
        if core.lan_only() && self.client.stream_resolver().is_none() {
            JamGuests::RequestsOnly
        } else {
            JamGuests::Listen
        }
    }

    /// The guests' way to the music while they listen along, for the state said to them.
    pub(super) fn jam_music(&self, h: &Hosted) -> Option<JamMusic> {
        if !h.along || h.jam.room == "lan-jam" {
            return None;
        }
        let session = &self.client.core.session;
        let shared = session.playlist(|p| h.shared.iter().filter_map(|(seq, song)| Some(SharedSong { index: p.index_of(*seq)? as u32, state: shared(song) })).collect());
        let server = (self.client.core.kind() == ServerKind::Subsonic).then(|| self.client.profile.read().url.clone());
        Some(JamMusic { server, shared, whole_from_start: h.whole_from_start, unreachable: h.unreachable.or(h.unshared) })
    }

    /// Keeps the jam's share to the song playing and the next: each that comes in added, each that went
    /// removed.
    pub(super) fn share_window(&self) {
        let (share, sharing) = {
            let i = self.inner.lock();
            let Some(h) = i.hosted().filter(|h| h.along) else { return };
            let Some(share) = h.share.clone() else { return };
            (share, h.sharing.clone())
        };
        let session = &self.client.core.session;
        let window: Vec<(u64, Song)> = session.playlist(|p| {
            let Some(at) = p.current().and_then(|c| p.play_order().position(|o| o == c)) else { return Vec::new() };
            session.store(|s| {
                p.play_order()
                    .skip(at)
                    .take(SHARED_AHEAD + 1)
                    .map(|i| {
                        let id = &p.ids()[i];
                        (p.seqs()[i], s.songs.get(id).map_or_else(|| Song::only_key(id.clone()), |(song, _)| song.clone()))
                    })
                    .collect()
            })
        });
        let now: HashSet<u64> = window.iter().map(|(seq, _)| *seq).collect();
        if now == sharing {
            return;
        }
        for (seq, song) in window.into_iter().filter(|(seq, _)| !sharing.contains(seq)) {
            share.add(seq, song);
        }
        for seq in sharing.difference(&now) {
            share.remove(*seq);
        }
        if let Some(h) = self.inner.lock().hosted_mut() {
            h.shared.retain(|seq, _| now.contains(seq));
            h.sharing = now;
        }
    }

    /// What became of the jam's share.
    fn share_heard(self: Arc<Self>, event: JamShareEvent) {
        {
            let mut i = self.inner.lock();
            let Some(h) = i.hosted_mut() else { return };
            match event {
                JamShareEvent::Fetch { how } => h.whole_from_start = how == GuestFetch::WholeFromStart,
                JamShareEvent::Song { entry, state } if h.sharing.contains(&entry) => {
                    h.shared.insert(entry, state);
                }
                JamShareEvent::Song { .. } => return,
            }
        }
        self.publish();
    }

    /// What the jam's room heard.
    fn room_heard(self: Arc<Self>, heard: JamHeard) {
        let hosting = match self.inner.lock().room_jam.as_ref() {
            Some(r) => r.hosts(),
            None => return,
        };
        match heard {
            JamHeard::Entered { me, .. } => {
                {
                    let mut i = self.inner.lock();
                    let Some(r) = i.room_jam.as_mut() else { return };
                    r.inside = true;
                    if hosting {
                        r.host = Some(me);
                        if r.gone.take().is_some() {
                            self.cancel.notify();
                        }
                    }
                    i.unsaid = true;
                }
                if hosting {
                    self.publish();
                } else {
                    self.jam_tell(None, &JamSaid::Hello { member: Box::new(self.member()) });
                    // A host not heard yet may have ended the jam already.
                    if self.inner.lock().room_jam.as_ref().is_some_and(|r| r.host.is_none()) {
                        self.host_gone();
                    }
                }
                self.timing.notify();
            }
            JamHeard::Arrived { member } => {
                // A host that comes in hears who is here.
                if !hosting {
                    self.jam_tell(Some(member), &JamSaid::Hello { member: Box::new(self.member()) });
                }
            }
            JamHeard::Left { member } => {
                if hosting {
                    let left = self.inner.lock().room_jam.as_mut().and_then(|r| r.guests.remove(&member)).is_some();
                    if left {
                        self.guests_changed();
                    }
                } else if self.inner.lock().room_jam.as_ref().is_some_and(|r| r.host == Some(member)) {
                    self.host_gone();
                }
            }
            JamHeard::Out { .. } => {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    r.inside = false;
                }
                self.host_gone();
            }
            JamHeard::Said { from, payload } => self.said(from, &payload, hosting),
            JamHeard::Clock { offset_us, rtt_us } => {
                let now = self.now();
                let t2 = now - rtt_us / 2 + offset_us;
                self.inner.lock().server_clock.add(nori_remote::clock::Exchange { t1: now - rtt_us, t2, t3: t2, t4: now });
                self.follow_lead();
                self.publish();
                self.shown.changed();
            }
            JamHeard::Woke => {
                let share = self.inner.lock().hosted().and_then(|h| h.share.clone());
                if let Some(share) = share {
                    share.woke();
                }
            }
        }
    }

    /// The host is gone from the room, or this device is: the jam ends once that has lasted [`GONE_ENDS`].
    fn host_gone(self: &Arc<Self>) {
        let timer = {
            let mut i = self.inner.lock();
            let id = i.next_id();
            let now = self.now();
            let Some(r) = i.room_jam.as_mut().filter(|r| r.gone.is_none()) else { return };
            if !r.hosts() {
                r.host = None;
            }
            r.gone = Some((now, id));
            id
        };
        self.shown.changed();
        let me = self.clone();
        self.spawn(async move {
            let gone = |i: &super::Inner| i.room_jam.as_ref().is_some_and(|r| r.gone.is_some_and(|(_, t)| t == timer));
            if let futures_util::future::Either::Right(_) = select(me.tasks.sleep(GONE_ENDS), std::pin::pin!(me.given_up(gone))).await {
                return;
            }
            let (still, hosting) = match me.inner.lock().room_jam.as_ref() {
                Some(r) => (r.gone.is_some_and(|(_, t)| t == timer), r.hosts()),
                None => return,
            };
            if !still {
                return;
            }
            crate::alog::info("remote: the jam's host has been gone for 5 minutes: it ends");
            if hosting {
                me.jam_close();
            } else {
                me.jam_over();
            }
        });
    }

    /// The host is heard: it is not gone.
    fn host_here(&self, from: u32) {
        let mut i = self.inner.lock();
        let Some(r) = i.room_jam.as_mut() else { return };
        r.host = Some(from);
        if r.gone.take().is_some() {
            // Its timer ends.
            self.cancel.notify();
        }
    }

    /// Who is in the jam changed: the jam is told, and says its state.
    fn guests_changed(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            let listed: Vec<Member> = i.room_jam.as_ref().map(|r| r.guests.values().cloned().collect()).unwrap_or_default();
            let Some(h) = i.hosted_mut() else { return };
            h.jam.present(&listed);
            i.unsaid = true;
        }
        self.publish();
    }

    /// Member `from` said `payload`: a guest's word to the host, the host's to a guest.
    fn said(self: Arc<Self>, from: u32, payload: &[u8], hosting: bool) {
        let opened = self.inner.lock().room_jam.as_ref().and_then(|r| r.seal.open(payload));
        let Some((plain, signed)) = opened else { return };
        let Ok(said) = serde_json::from_slice::<JamSaid>(&plain) else { return };
        // Only the invite's host signs, and a guest takes only what it signed.
        if said.hosts() != signed || hosting == said.hosts() {
            return;
        }
        if hosting {
            self.guest_said(from, said);
        } else {
            self.host_here(from);
            self.host_said(from, said);
        }
    }

    /// A guest's word, to this host.
    fn guest_said(self: Arc<Self>, from: u32, said: JamSaid) {
        if let JamSaid::Hello { member } = said {
            let member = Member { kind: crate::remote::DeviceKind::Guest, state: None, ..*member };
            self.inner.lock().room_jam.as_mut().map(|r| r.guests.insert(from, member));
            self.guests_changed();
            return;
        }
        let Some(member) = self.inner.lock().room_jam.as_ref().and_then(|r| r.guests.get(&from).map(|m| m.id.clone())) else { return };
        match said {
            JamSaid::Command { id, op } => {
                let now = self.now();
                self.obey(Via::Jam(from), member, id, super::songs_of_host(*op), now);
            }
            JamSaid::Read { id, read } => {
                // One waiting to be let in reads nothing.
                let let_in = self.inner.lock().hosted().and_then(|h| h.jam.role(nori_remote::jam::By::Member(&member))).is_some();
                let me = self.clone();
                self.spawn(async move {
                    let page = if let_in { me.answer_read(read).await } else { None };
                    me.jam_tell(Some(from), &JamSaid::Page { to: member, id, page });
                });
            }
            JamSaid::Unreachable { why } => {
                let first = self.inner.lock().hosted_mut().is_some_and(|h| h.unreachable.replace(why).is_none());
                if first {
                    self.publish();
                }
            }
            JamSaid::Bye => {
                self.inner.lock().room_jam.as_mut().map(|r| r.guests.remove(&from));
                self.guests_changed();
            }
            _ => {}
        }
    }

    /// The page a guest's read asks for, as the host's provider gives it.
    #[cfg(not(target_arch = "wasm32"))]
    async fn answer_read(&self, read: HostRead) -> Option<HostPage> {
        crate::providers::hosted::answer_read(&self.client, read).await.inspect_err(|e| crate::alog::info(&format!("remote: a guest's read failed: {e}"))).ok()
    }

    /// A browser answers no guest's read.
    #[cfg(target_arch = "wasm32")]
    async fn answer_read(&self, _: HostRead) -> Option<HostPage> {
        None
    }

    /// The host's word, to this guest.
    fn host_said(self: Arc<Self>, from: u32, said: JamSaid) {
        let me = self.id.clone();
        match said {
            JamSaid::State { mut state } => self.took_state(from, &mut state),
            JamSaid::Ack { to, id, refusal } if to == me => {
                let now = self.now();
                let host = self.inner.lock().jam_host_id();
                if let Some(host) = host {
                    note(&mut self.inner.lock(), &host, id, refusal, now);
                }
                self.shown.changed();
            }
            JamSaid::Page { to, id, page } if to == me => {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    r.pages.insert(id, page);
                }
                self.answered.notify();
            }
            JamSaid::Out { member } if member == me => self.jam_over(),
            JamSaid::End => self.jam_over(),
            _ => {}
        }
    }

    /// The host's state: the jam this guest shows, as one room with the host in it.
    fn took_state(self: &Arc<Self>, _from: u32, state: &mut DeviceState) {
        if matches!(self.inner.lock().guest, GuestJam::Over) {
            return;
        }
        songs_of_guest_state(state);
        let Some(host) = state.jam.as_ref().and_then(|j| j.members.iter().find(|m| m.role == wire::Role::Host)).cloned() else { return };
        let member = Member { id: host.id, name: host.name, kind: crate::remote::DeviceKind::default(), state: Some(state.clone()) };
        let received = self.now();
        self.took_rooms(vec![Room { room: "jam".into(), jam: true, members: vec![member] }], Vec::<(String, Body)>::new(), received);
        self.shown.changed();
    }

    /// The page the jam's host gives for `read`, asked through the room.
    pub(crate) async fn jam_read(&self, read: HostRead) -> NetResult<HostPage> {
        let id = self.next_id();
        let host = self.inner.lock().room_jam.as_ref().and_then(|r| r.host);
        let host = host.ok_or_else(|| crate::providers::nowhere("jam host"))?;
        self.jam_tell(Some(host), &JamSaid::Read { id, read });
        let answered = self.answered.until(|| self.inner.lock().room_jam.as_ref().is_none_or(|r| r.pages.contains_key(&id)));
        select(std::pin::pin!(answered), self.tasks.sleep(READ_WAIT)).await;
        let page = self.inner.lock().room_jam.as_mut().and_then(|r| r.pages.remove(&id));
        page.flatten().ok_or(NetError::Transport { kind: crate::transport::FailureKind::Timeout, detail: Some("the jam's host did not answer".into()) })
    }

    /// Where this guest streams song `id` of the host's queue from at most `kbps`: its own account on the
    /// host's server, or the jam's share. None when neither has it: the song is skipped here, and the
    /// host told why the first time.
    pub(crate) fn jam_stream(self: &Arc<Self>, id: &str, kbps: u32) -> Option<String> {
        let found = {
            let i = self.inner.lock();
            i.room_jam.as_ref()?;
            let st = i.joined().and_then(|(_, h)| h?.state.as_ref());
            let music = st.and_then(|s| s.jam.as_ref()?.music.clone());
            let entry = st.and_then(|s| s.entries.iter().find(|e| e.id == id)).map(|e| e.index);
            (music, entry)
        };
        let (Some(music), entry) = found else {
            self.song_failed(id, None);
            return None;
        };
        if let Some(url) = music.server.as_deref().and_then(|server| self.own_stream(server, id, kbps)) {
            return Some(url);
        }
        let state = entry.and_then(|index| music.shared.iter().find(|s| s.index == index)).map(|s| &s.state);
        let why = match state {
            Some(Shared::Ready { url, .. }) => return Some(url.clone()),
            Some(Shared::Preparing | Shared::Skipped) => None,
            None if music.server.as_deref().is_some_and(nori_remote::is_home_only) => Some(wire::Unreachable::HomeOnly),
            None if music.shared.is_empty() => Some(wire::Unreachable::SharingOff),
            None => Some(wire::Unreachable::NoAnswer),
        };
        self.song_failed(id, why);
        None
    }

    /// Song `id`'s stream with this device's own account on `server`, when it has one there.
    fn own_stream(&self, server: &str, id: &str, kbps: u32) -> Option<String> {
        let server = crate::api::normalize(server);
        let own = self.client.core.session.settings.prefs(|p| {
            p.servers.iter().find(|s| s.kind == ServerKind::Subsonic && !nori_remote::is_guest_key(&s.api_key) && crate::api::normalize(&s.url) == server).cloned()
        });
        own.map(|p| crate::providers::subsonic::own_stream_url(&p, id.to_string(), kbps))
    }

    /// Song `id` of the host's queue does not play here: it is skipped while it plays there, and the host
    /// is told `why`, once.
    pub(crate) fn song_failed(self: &Arc<Self>, id: &str, why: Option<wire::Unreachable>) {
        let tell = {
            let mut i = self.inner.lock();
            i.unplayable.insert(id.to_string());
            let host = i.room_jam.as_ref().and_then(|r| r.host);
            match (why, i.room_jam.as_mut()) {
                (Some(why), Some(r)) if !r.told_unreachable => {
                    r.told_unreachable = true;
                    host.map(|h| (h, why))
                }
                _ => None,
            }
        };
        if let Some((host, why)) = tell {
            self.jam_tell(Some(host), &JamSaid::Unreachable { why });
        }
        self.follow_lead();
        self.shown.changed();
    }
}
