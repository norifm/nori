//! A jam on the sync server: its room, which anyone with the invite enters, unpaired. Every message is
//! sealed with the invite's key and signed, naming its sayer's number in the room, the host's session
//! and the sayer's sequence: a guest takes only what the invite's host key signed, from that number,
//! newer than the last; the host takes from each number only what the key that number said hello with
//! signed, newer than the last, so the server can make no word another's. A guest is its key: its
//! hello, answering the host's word that it is here, names the lock what the host tells it alone is
//! sealed to, and its role and admission go with it; a host that enters the room again forgets who
//! each number was. Guests send their commands and reads to the host's device, which decides and says
//! the jam's state, sealed with a key it tells each guest it let in and makes anew when it sends one
//! out; a state too large for one message leaves out the songs farthest from the one playing.
//! A guest plays the host's songs through the host's device, with its own account on the host's
//! server, from the jam's Navidrome share or its own copy of the host's plugin, the first that works;
//! a song it can get no way is skipped here.

pub(super) mod peer;
mod account;
mod audio;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Weak};

use futures_util::future::select;
use nori_remote::jam::GuestSource;
use nori_remote::wire::{self, DeviceState, HostPage, HostRead, HostSource, JamMusic, JamSaid, Member, Op, Refusal, Room, Shared, SharedSong};
use nori_remote::Invite;
use nori_sync::{GuestLock, JamEpoch, JamGuest, JamHeard, JamRoom, JamSeal, JamSession, Signed};
use nori_time::Duration;
use serde::Deserialize;

use super::{kept_jam, note, songs_of_guest_state, GuestJam, Hosted, JamError, Remote, Via};
use crate::client::NetResult;
use crate::jam_share::{GuestFetch, JamShareEvent, JamShareHeard, ShareError};
use crate::settings::ServerKind;
use crate::transport::NetError;
use crate::Song;

/// A sync-server jam guest's profile key ([`nori_remote::guest_key`]).
pub(crate) const GUEST: &str = "room";

/// How long a jam's host may be gone (closed, offline, paused too long) before the jam ends.
const GONE_ENDS: Duration = Duration::from_secs(5 * 60);
/// A host missing for less than this is not told: it may be reconnecting, or about to answer a guest that
/// just came in.
const GONE_TOLD: Duration = Duration::from_secs(3);

/// One retry before falling through to a listener's other routes.
const SHARE_REST: Duration = Duration::from_secs(2);

/// How often a guest asks the host again for the key of state it cannot open.
const KEY_ASK_EVERY: Duration = Duration::from_secs(30);

/// How long a guest waits for the host's word on what it asked, before it asks whether the host is
/// there; and then for the answer to that.
const HOST_ANSWERS: Duration = Duration::from_secs(6);
/// How long after its song should have ended a guest still waits to hear what the host plays next. A
/// phone that plays from a deep buffer says it late.
const NEXT_LATE: Duration = Duration::from_secs(15);
/// The least between the host's word and a guest asking whether it is there: a song can run past the
/// length its server states.
const HOST_HEARD: Duration = Duration::from_secs(60);

/// How long after its greeting a host greets again who did not say hello, doubled each time, and how often:
/// a greeting or a hello can be lost, and a guest unknown to the host is told nothing.
const GREET_AGAIN: Duration = Duration::from_secs(2);
const GREETS: u32 = 4;

/// How long a guest waits for the host to answer a read.
const READ_WAIT: Duration = Duration::from_secs(15);

/// The songs after the one playing the jam's share holds: the one that plays next.
const SHARED_AHEAD: usize = 1;

/// Songs over that stay shared.
const SHARED_BEHIND: usize = 3;

/// How long a guest waits for the host's door to let it in, and to say where a song streams from.
#[cfg(not(target_arch = "wasm32"))]
const JOIN_WAIT_MS: u32 = 3_000;
#[cfg(not(target_arch = "wasm32"))]
const SOURCE_WAIT_MS: u32 = 15_000;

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

// Leave room for the signed envelope, member id and page header in every frame.
const PAGE_PART: usize = nori_sync::JAM_MOST - 1024;
const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const PENDING_LIMIT: usize = 8;

/// A borrowing decoder doesn't expose its position. Only EOF before the next marker means
/// the value consumed the whole input, even if a trailing value is itself malformed.
fn at_end<'de>(reader: impl serde::Deserializer<'de, Error = rmp_serde::decode::Error>) -> bool {
    u8::deserialize(reader).is_err_and(|e| ended(&e))
}

fn ended(e: &rmp_serde::decode::Error) -> bool {
    matches!(e, rmp_serde::decode::Error::InvalidMarkerRead(e) if e.kind() == std::io::ErrorKind::UnexpectedEof)
}

/// Named fields let a message omit defaults. Only state, page fragments, peer offers and grants have a binary tail.
fn write_message(said: &JamSaid, tail: &[u8]) -> Option<Vec<u8>> {
    let mut plain = Vec::with_capacity(128 + tail.len());
    rmp_serde::encode::write_named(&mut plain, said).ok()?;
    if !tail.is_empty() {
        serde::Serializer::serialize_bytes(&mut rmp_serde::Serializer::new(&mut plain), tail).ok()?;
    }
    Some(plain)
}

fn jam_message(plain: &[u8]) -> Option<(JamSaid, &[u8])> {
    let mut reader = rmp_serde::Deserializer::from_read_ref(plain);
    reader.set_max_depth(64);
    let said = JamSaid::deserialize(&mut reader).ok()?;
    let tail: &[u8] = match said {
        JamSaid::Members { .. } | JamSaid::PagePart { .. } | JamSaid::PeerOffer { .. } => <&[u8]>::deserialize(&mut reader).ok().filter(|b| !b.is_empty())?,
        // Without bytes, the host refused.
        JamSaid::Audio { .. } | JamSaid::Account { .. } => match <&[u8]>::deserialize(&mut reader) {
            Ok(tail) => tail,
            Err(e) => return ended(&e).then_some((said, &[])),
        },
        _ => &[],
    };
    at_end(&mut reader).then_some((said, tail))
}

fn read_page(bytes: &[u8]) -> NetResult<HostPage> {
    let mut reader = rmp_serde::Deserializer::from_read_ref(bytes);
    reader.set_max_depth(64);
    let page = HostPage::deserialize(&mut reader).map_err(|e| NetError::Parse { reason: e.to_string() })?;
    if !at_end(&mut reader) {
        return Err(NetError::Parse { reason: "trailing bytes in jam page".into() });
    }
    Ok(page)
}

struct PendingPage {
    reply: futures_channel::oneshot::Sender<PageReply>,
    bytes: Vec<u8>,
}

enum PageReply {
    Single(Box<HostPage>),
    Parts(Vec<u8>),
}

impl PendingPage {
    /// Append in order only. A gap or duplicate cancels the read, without allocating from a peer's offset.
    fn append(&mut self, offset: u32, bytes: &[u8]) -> bool {
        if offset as usize != self.bytes.len() || bytes.is_empty() || bytes.len() > PAGE_PART || self.bytes.len() + bytes.len() > PAGE_LIMIT {
            return false;
        }
        self.bytes.extend_from_slice(bytes);
        true
    }
}

/// The jam on the sync server this device hosts or is a guest in.
pub(super) struct RoomJam {
    audio: audio::Audio,
    seal: JamSeal,
    /// What the sync server tells it to; left by it.
    room: Arc<dyn JamRoom>,
    /// In the room now.
    pub(super) inside: bool,
    /// An admitted guest is present and can start listening.
    pub(super) has_guests: bool,
    /// This device's number in the room, since it last entered.
    me: Option<u32>,
    /// The host's number in the room, once its signed word was heard (a guest's); this device's (the host's).
    host: Option<u32>,
    /// The newest of the host's signed words heard, and the host's session it named (a guest's).
    heard_seq: u64,
    session: Option<JamSession>,
    /// The key the jam's state is sealed with, and its epoch: the host's now, or the one told this guest.
    epoch: Option<(u64, JamEpoch)>,
    /// The epoch this guest last asked the host for the key of, and when; and the newest state it could
    /// not open, by its epoch.
    key_asked: Option<(u64, i64)>,
    unopened: Option<Unopened>,
    /// The guests told the epoch's key, by number and id (the host's).
    keyed: HashSet<(u32, String)>,
    /// Everyone a broadcast reaches, including arrivals whose Hello has not yet reached the host.
    others: BTreeSet<u32>,
    /// While those of them that said no hello are greeted again: how often they were (the host's).
    greeted: Option<u32>,
    /// The guests that said who they are, by their number in the room (the host's).
    guests: HashMap<u32, InRoom>,
    /// The waiting list last shown outside. Playback changes have no place there.
    waiting: Vec<wire::JamMember>,
    /// The newest word each number signed in the host's session now (the host's).
    signed_by: HashMap<u32, u64>,
    /// Since when the host is gone, on this device's clock, and the timer that ends the jam then.
    gone: Option<(i64, u64)>,
    /// When the host's song ends, on this device's clock, by the newest state (a guest's): it says
    /// something then.
    song_ends: Option<i64>,
    /// When the host is asked whether it is there, unless heard before (a guest's); None while nothing is
    /// expected of it, as when it is paused.
    expected: Option<i64>,
    /// It was asked, and `expected` is when it is taken for gone.
    asked: bool,
    /// The task that waits for `expected` runs.
    watched: bool,
    /// The number of a host gone silent: the server did not say it left, and its next word brings it back.
    silent: Option<u32>,
    /// Only outstanding reads can receive data. Dropping the room cancels them.
    pages: HashMap<u64, PendingPage>,
    grant: account::Cache,
    access: account::Access,
    asked_share: bool,
    pub(super) peers: HashMap<u32, peer::Peer>,
    pub(super) peer_prompt: bool,
    peer_consent: Option<bool>,
    peer_wait: Option<String>,
    requested_peer: bool,
    /// Reads still at the host's provider, by guest id and request. Reconnecting cannot reset the limit.
    reading: HashSet<(String, u64)>,
    /// What this guest joins the host's door with, as the host told it alone.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser reaches no door"))]
    door_key: Option<String>,
    /// Reconnecting and parallel song opens join as the same member of this room.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    door_nonce: Option<String>,
    /// How this guest reaches the host's door, by the key it joined with.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser reaches no door"))]
    door: Option<(String, DoorWay)>,
    /// The way each song was last given by, by id, and the ways refused for it.
    given: HashMap<String, Way>,
    refused: HashMap<String, HashSet<Way>>,
    retried: HashSet<String>,
    /// The servers this guest could not reach for a cover, which the host is asked for instead.
    coverless: HashSet<String>,
}

/// A guest that said who it is: what its hello said, and the lock what is told it alone is sealed to.
struct InRoom {
    needs_peer: bool,
    uploads: u8,
    account_pending: bool,
    requests_share: bool,
    member: Member,
    lock: GuestLock,
}

/// The host's newest state, sealed with the key of `epoch`, as a guest heard it.
struct Unopened {
    epoch: u64,
    sealed: Vec<u8>,
}

fn open_state(key: &JamEpoch, sealed: &[u8]) -> Option<DeviceState> {
    nori_sync::unpack_state(&key.open(sealed)?)
}

/// A way a guest streams one of the host's songs, in the order they are tried.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Way {
    /// The host's device, on its network.
    Door,
    /// The guest's own account on the host's server.
    Own { profile: String, alternate: bool },
    /// The address the jam's share or the host gave.
    Address(String),
    /// The guest's own copy of the host's plugin.
    Lookup,
    Account,
    Relay,
    Peer,
}

impl RoomJam {
    pub(super) fn relays_audio(&self) -> bool { matches!(self.audio, audio::Audio::Host(_)) }

    pub(super) fn cancel_audio(&mut self) { self.audio.cancel(); }

    fn allows(&self, id: &str, way: &Way) -> bool {
        !self.refused.get(id).is_some_and(|ways| ways.contains(way))
    }

    fn new(seal: JamSeal, room: Arc<dyn JamRoom>) -> RoomJam {
        let epoch = seal.hosts().then(|| (1, JamEpoch::default()));
        RoomJam { audio: Default::default(), seal, room, inside: false, has_guests: false, me: None, host: None, heard_seq: 0, session: None, epoch, key_asked: None, unopened: None, keyed: HashSet::new(), others: BTreeSet::new(), greeted: None, guests: HashMap::new(), waiting: Vec::new(), signed_by: HashMap::new(), gone: None, song_ends: None, expected: None, asked: false, watched: false, silent: None, pages: HashMap::new(), asked_share: false, grant: Default::default(), access: Default::default(), peers: HashMap::new(), peer_prompt: false, peer_consent: None, peer_wait: None, requested_peer: false, reading: HashSet::new(), door_key: None, door_nonce: None, door: None, given: HashMap::new(), refused: HashMap::new(), retried: HashSet::new(), coverless: HashSet::new() }
    }

    /// The room of a jam this device hosts on: its state keys are numbered on as its words are.
    fn resumed(seal: JamSeal, room: Arc<dyn JamRoom>) -> RoomJam {
        let epoch = Some((seal.said(), JamEpoch::default()));
        RoomJam { epoch, ..RoomJam::new(seal, room) }
    }

    /// `said`, then `tail`'s bytes, as this device says it in the room to member `to` or everyone: the
    /// host's signed with its key, and to a guest alone sealed to that guest's lock too; a guest's
    /// signed with `guest`'s key in the host's session. None before it is in, for a word to one whose
    /// lock is not known but the host's word that it is here, for a word named to another guest than
    /// the one numbered `to` now (an answer that took long), and for a guest before it heard the host.
    fn sealed(&self, to: Option<u32>, said: &JamSaid, tail: &[u8], guest: Option<&JamGuest>) -> Option<Vec<u8>> {
        let me = self.me.filter(|_| self.inside)?;
        let plain = write_message(said, tail)?;
        if !self.hosts() {
            return Some(self.seal.seal_guest(&plain, me, guest?, self.session?));
        }
        let lock = match (to, said) {
            (None, _) | (Some(_), JamSaid::Here) => None,
            (Some(n), _) => {
                let guest = self.guests.get(&n)?;
                let named = match said {
                    JamSaid::Audio { to, .. } | JamSaid::Account { to } | JamSaid::PeerAnswer { to, .. } | JamSaid::Key { to, .. } | JamSaid::Ack { to, .. } | JamSaid::Page { to, .. } | JamSaid::PagePart { to, .. } | JamSaid::Door { to, .. } => Some(to),
                    _ => None,
                };
                if named.is_some_and(|id| *id != guest.member.id) {
                    return None;
                }
                Some(&guest.lock)
            }
        };
        self.seal.seal(&plain, me, lock)
    }

    /// Who is in the room and did not say who it is.
    fn strangers(&self) -> impl Iterator<Item = u32> + '_ {
        self.others.iter().copied().filter(|n| !self.guests.contains_key(n))
    }

    pub(super) fn hosts(&self) -> bool {
        self.seal.hosts()
    }

    /// A new key for the jam's state, which no guest was told yet.
    fn new_epoch(&mut self) {
        self.epoch = Some((self.epoch.as_ref().map_or(0, |(n, _)| *n) + 1, JamEpoch::default()));
        self.keyed.clear();
    }

    pub(super) fn host_gone(&self, now: i64) -> bool {
        self.gone.is_some_and(|(at, _)| now - at >= GONE_TOLD.as_micros() as i64)
    }

    /// The host was heard at `now`: its next word is due once its song ended.
    fn host_heard(&mut self, now: i64) {
        self.asked = false;
        self.expected = self.song_ends.map(|at| (at + NEXT_LATE.as_micros() as i64).max(now + HOST_HEARD.as_micros() as i64));
    }

    /// Whether this is `room` still, its host expected by `at`.
    fn expects(&self, room: &Arc<dyn JamRoom>, at: i64) -> bool {
        Arc::ptr_eq(&self.room, room) && self.expected == Some(at)
    }

    /// The host was asked something at `now`, which it answers at once.
    fn host_asked(&mut self, now: i64) {
        let answered = now + HOST_ANSWERS.as_micros() as i64;
        self.expected = Some(self.expected.map_or(answered, |at| at.min(answered)));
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
struct ShareHeard {
    request: u64,
    remote: Weak<Remote>,
    room: nori_sync::RoomName,
}

impl JamShareHeard for ShareHeard {
    fn heard(&self, event: JamShareEvent) {
        if let Some(remote) = self.remote.upgrade() {
            remote.share_heard(self.request, event);
        }
    }
}

/// Leaves out of `state` a quarter of its songs, those farthest from the one playing, in play order.
fn fewer_entries(state: &mut DeviceState) {
    let entries = &mut state.entries;
    let mut at = state.index.and_then(|i| entries.iter().position(|e| e.index == i)).unwrap_or(0);
    for _ in 0..entries.len().div_ceil(4) {
        if entries.len() - 1 - at >= at {
            entries.pop();
        } else {
            entries.remove(0);
            at -= 1;
        }
    }
}

/// A server base is visible to admitted guests. Keep profile credentials out of it.
fn server_base(address: &str) -> Option<String> {
    let base = crate::api::normalize(address);
    let parsed = url::Url::parse(&base).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some()
        && parsed.username().is_empty() && parsed.password().is_none()
        && parsed.query().is_none() && parsed.fragment().is_none()
        && !base.contains(['@', '\\']) && !base.chars().any(char::is_control))
        .then_some(base)
}

/// The scheme, host and port of `url`.
fn origin(url: &str) -> Option<String> {
    Some(url::Url::parse(url).ok()?.origin().ascii_serialization())
}

/// Only a public share path can move between a profile's two addresses. Both can have
/// different reverse proxy prefixes. Keep the signed path and query byte for byte.
fn share_at(address: &str, from: &str, to: &str) -> Option<String> {
    let path = address.strip_prefix(from)?;
    (path.starts_with("/share/") || path.starts_with("/ext/stream?")).then(|| format!("{to}{path}"))
}

/// What a guest is told of a song of the share. The host can fetch through its LAN address
/// even when the guest needs the profile's public HTTPS address.
fn shared(song: &crate::jam_share::SharedSong, local: &str, server: Option<&str>) -> Shared {
    use crate::jam_share::SharedSong as S;
    let publish = |url: &str| share_at(url, local, server?);
    match song {
        S::Preparing => Shared::Preparing,
        S::Ready { address, cover } => match publish(address) {
            Some(url) => Shared::Ready { url, cover: cover.as_deref().and_then(publish), parts: None },
            None => Shared::Skipped,
        },
        S::Skipped { .. } => Shared::Skipped,
    }
}

/// A share names queue entries. A previous occurrence of the song can still be on screen.
fn share_for<'a>(st: &'a DeviceState, id: &str) -> Option<&'a Shared> {
    let music = st.jam.as_ref()?.music.as_ref()?;
    music.shared.iter()
        .filter(|s| st.entries.iter().any(|e| e.index == s.index && e.id == id))
        .max_by_key(|s| Some(s.index) == st.index)
        .map(|s| &s.state)
}

/// The host prepares a few songs at a time and publishes each as soon as it streams.
fn coming(music: &JamMusic, state: Option<&Shared>) -> bool {
    let shares = match &music.plugin {
        Some(p) => p.streams == wire::GuestStreams::HostAddress,
        None => music.server.is_some(),
    };
    shares && (!music.shared.is_empty() || music.unreachable.is_none()) && matches!(state, None | Some(Shared::Preparing))
}

impl Way {
    fn addresses(music: &JamMusic, state: Option<&Shared>) -> impl Iterator<Item = Way> {
        let url = match state {
            Some(Shared::Ready { url, .. }) => Some(url),
            _ => None,
        };
        let fallback = url.and_then(|url| {
            let base = server_base(music.alternate.as_deref()?)?;
            share_at(url, music.server.as_deref()?, &base)
        });
        url.cloned().into_iter().chain(fallback).map(Way::Address)
    }
}

impl Hosted {
    /// Whether guest `member` was let in and may listen along.
    fn listener(&self, member: &str) -> bool {
        self.along && self.jam.role(nori_remote::jam::By::Member(member)).is_some()
    }
}

impl super::Inner {
    fn waiting_for_host_audio(&self, id: &str) -> bool {
        let Some(r) = self.room_jam.as_ref() else { return false };
        matches!(r.given.get(id), Some(Way::Relay | Way::Peer))
            && (!r.inside || r.host.is_none() || self.joined().and_then(|h| super::song_at(h.state)) != Some(id))
    }

    /// A network change or a deliberate new listen can make a previously failed route work.
    pub(super) fn retry_jam_streams(&mut self) -> bool {
        let Some(r) = self.room_jam.as_mut().filter(|r| !r.hosts()) else { return false };
        r.door = None;
        r.access = account::Access::Unknown;
        r.stop_peer_wait();
        r.audio.cancel();
        r.peers.clear();
        r.asked_share = false;
        r.refused.clear();
        r.retried.clear();
        r.coverless.clear();
        let retry = !self.unplayable.is_empty();
        self.unplayable.clear();
        retry
    }

    /// The public address of the jam's song `id` as the host said it last, given to this guest's player.
    fn shared_now(&mut self, id: &str) -> Option<HostSource> {
        let host = self.joined()?;
        let music = host.jam.music.as_ref()?;
        let state = share_for(host.state, id)?;
        let Shared::Ready { parts, .. } = state else { return None };
        let room = self.room_jam.as_ref()?;
        let Way::Address(url) = Way::addresses(music, Some(state)).find(|w| room.allows(id, w))? else { return None };
        let source = HostSource { url, parts: *parts };
        self.room_jam.as_mut()?.given.insert(id.to_string(), Way::Address(source.url.clone()));
        Some(source)
    }

    /// A guest that had no stream can start as soon as the current entry has a usable address.
    pub(super) fn shared_addresses(&mut self, st: &DeviceState) {
        let Some(r) = &self.room_jam else { return };
        let Some(music) = st.jam.as_ref().and_then(|j| j.music.as_ref()) else { return };
        for song in &music.shared {
            let Some(entry) = st.entries.iter().find(|e| e.index == song.index) else { continue };
            if !self.unplayable.contains(&entry.id) {
                continue;
            }
            if Way::addresses(music, share_for(st, &entry.id)).any(|way| r.allows(&entry.id, &way)) {
                self.unplayable.remove(&entry.id);
            }
        }
    }
}

/// Some encrypted tunnels assign a single /32 to each peer. Only try another shared-space
/// address if the OS actually routes to it via our point-to-point interface. Connecting this
/// UDP socket selects a source address without sending a datagram.
#[cfg(not(target_arch = "wasm32"))]
fn tunnel_route(to: std::net::SocketAddr, interfaces: &[if_addrs::Interface]) -> bool {
    use std::net::{IpAddr, UdpSocket};
    let IpAddr::V4(ip) = to.ip() else { return false };
    if !nori_remote::lan::shared_space(ip) { return false }
    let Ok(source) = UdpSocket::bind("0.0.0.0:0").and_then(|s| {
        s.connect(to)?;
        s.local_addr()
    }) else { return false };
    let IpAddr::V4(local) = source.ip() else { return false };
    local != ip && nori_remote::lan::shared_space(local)
        && interfaces.iter().any(|i| i.is_oper_up() && i.is_p2p() && i.ip() == source.ip())
}

/// How this guest reaches the host's door on its network, for the door the host last said.
#[derive(Clone)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser reaches no door"))]
enum DoorWay {
    /// Joined at `base`, its asks signed with `key`.
    In { base: String, key: String },
    /// Not on its network, or the door did not answer.
    Out,
}

impl Remote {
    /// Opens a jam in a new room on the sync server; its invite link.
    pub(super) async fn open_room_jam(self: Arc<Self>, along: bool, ask_first: bool) -> Result<Option<String>, JamError> {
        let group = self.group.clone().ok_or(JamError::NoSyncServer)?;
        let settings = &self.client.core.session.settings;
        let server = nori_sync::sync_server(true, settings.with_prefs(|p| p.sync_server.clone()).flatten()).ok_or(JamError::NoSyncServer)?;
        let audio = audio::Audio::host(&self, &server).await;
        let seal = JamSeal::hosting();
        let link = nori_remote::invite_link(&server, &seal.key_text(), &seal.host_text());
        let room = seal.room();
        let heard: Arc<dyn JamRoom> = Arc::new(Heard(Arc::downgrade(&self)));
        {
            let mut i = self.inner.lock();
            if i.host.is_some() || self.me.kind == crate::remote::DeviceKind::Guest {
                return Ok(None);
            }
            let invite = seal.key_text();
            super::remember_hosted(settings, &invite);
            let jam = nori_remote::jam::Jam::new(room.as_str().to_string(), invite, self.id.clone(), self.me.name.clone());
            let mut hosted = self.hosting(&mut i, Hosted::new(jam, link.clone()));
            hosted.along = along;
            hosted.jam.ask_first(ask_first);
            i.host = Some(Box::new(hosted));
            i.returning = None;
            i.room_jam = Some(RoomJam { audio, ..RoomJam::new(seal, heard.clone()) });
            i.unsaid = true;
        }
        self.clone().jam_remote_songs_offered();
        // A jam plays here: what plays on another device comes back first.
        self.clone().pick(None);
        group.jam_open(server, room, true, heard);
        self.show_hosted();
        self.retime();
        self.publish();
        self.hear_plans();
        Ok(Some(link))
    }

    /// `hosted` with what its guests listen by: this device's door and the profile's plugin.
    fn hosting(self: &Arc<Self>, i: &mut super::Inner, hosted: Hosted) -> Hosted {
        let plugin = match self.client.core.kind() {
            ServerKind::Plugin { id } => {
                let kinds = self.client.core.kinds.read();
                let name = kinds.plugin_name(ServerKind::Plugin { id: id.clone() }, "en".into()).unwrap_or_else(|| id.clone());
                Some(wire::JamPlugin { streams: kinds.guest_streams(&id), name, id })
            }
            _ => None,
        };
        Hosted { door: self.open_jam_door(i), peer: self.can_offer_peer(), plugin, ..hosted }
    }

    /// Goes back to the room of the jam this device hosted when its app went without ending it. The jam runs
    /// on, or is over, once the room is entered ([`Remote::returned`]).
    pub(super) fn return_to_jam(self: &Arc<Self>) {
        if self.me.kind == crate::remote::DeviceKind::Guest {
            return;
        }
        let (Some(group), Some(instance)) = (self.group.clone(), self.instance) else { return };
        // Numbered past every word the app said before.
        let Some((server, seal, returning)) = kept_jam::left(&self.client.core.session.settings, &self.profile, instance) else { return };
        let room = seal.room();
        let heard: Arc<dyn JamRoom> = Arc::new(Heard(Arc::downgrade(self)));
        {
            let mut i = self.inner.lock();
            i.returning = Some(returning);
            i.room_jam = Some(RoomJam::resumed(seal, heard.clone()));
        }
        self.enter_kept(group, server, room, heard, None);
        let me = self.clone();
        self.spawn(async move {
            // Out of reach for as long as a jam waits for its host: it is over.
            let waits = |i: &super::Inner| i.returning.is_some();
            select(me.tasks.sleep(GONE_ENDS), std::pin::pin!(me.given_up(waits))).await;
            if me.inner.lock().returning.take().is_some() {
                me.drop_jam();
            }
        });
    }

    /// Enters the room of the jam kept here, once what is kept is written: an app that ends now must not come
    /// back to an older turn at hosting than its words told. In a task, as it waits for the database.
    /// `receipt`: what then shows that the jam was taken.
    fn enter_kept(self: &Arc<Self>, group: Arc<nori_sync::Syncing>, server: String, room: nori_sync::RoomName, heard: Arc<dyn JamRoom>, receipt: Option<String>) {
        let me = self.clone();
        self.spawn(async move {
            me.client.core.session.settings.writer.flush();
            let took = receipt.is_some();
            let audio = audio::Audio::host(&me, &server).await;
            {
                let mut i = me.inner.lock();
                // Left meanwhile.
                if !i.room_jam.as_ref().is_some_and(|r| Arc::ptr_eq(&r.room, &heard)) { return }
                if let Some(r) = &mut i.room_jam { r.audio = audio; }
                if let Some(h) = i.host.as_deref_mut().filter(|_| took) {
                    h.taken = receipt;
                }
            }
            group.jam_open(server, room, true, heard);
            if took { me.publish(); }
        });
    }

    /// The room of the jam this device comes back to was entered, `present` others in it: it hosts on, or the
    /// jam is over and this is false.
    fn returned(self: &Arc<Self>, present: usize) -> bool {
        {
            let mut i = self.inner.lock();
            let Some(back) = i.returning.take() else { return true };
            if back.runs(present, self.tasks.unix_ms()) {
                let mut hosted = self.hosting(&mut i, *back.hosted);
                hosted.jam.hosted_by(self.id.clone(), self.me.name.clone());
                i.host = Some(Box::new(hosted));
                drop(i);
                crate::alog::info("remote: back in the jam hosted here");
                self.cancel.notify();
                self.hear_plans();
                self.show_hosted();
                return true;
            }
        }
        self.cancel.notify();
        self.drop_jam();
        false
    }

    /// The jam this device was coming back to is over.
    fn drop_jam(&self) {
        kept_jam::forget(&self.client.core.session.settings);
        self.leave_room(false);
    }

    /// The jam sealed in the queue command `id` hands to this device, if it can host it.
    pub(super) fn opened_jam(&self, id: u64, sealed: &str) -> Result<kept_jam::Offered, Refusal> {
        if self.me.kind == crate::remote::DeviceKind::Guest {
            return Err(Refusal::NotAllowed);
        }
        let naming = self.naming();
        let key = self.group.as_ref().and_then(|g| g.handoff_key(&self.profile)).ok_or(Refusal::NotAllowed)?;
        let bytes = key.open(&self.id, id, sealed).ok_or(Refusal::NotAllowed)?;
        let mut offered = kept_jam::Offered::decode(&bytes, |song| if let Some(n) = &naming { n.in_song(song) }).ok_or(Refusal::NotAllowed)?;
        offered.taken.hosted.taken = Some(key.receipt(&self.id, id, &offered.named()));
        self.can_take(&self.inner.lock(), &offered)?;
        Ok(offered)
    }

    fn can_take(&self, i: &super::Inner, offered: &kept_jam::Offered) -> Result<(), Refusal> {
        if offered.over(&self.client.core.session.settings, self.server_now(), self.tasks.unix_ms()) {
            return Err(Refusal::Stale);
        }
        // A jam this device is coming back to counts too; of the same one, the newest host's word holds.
        let seal = &offered.taken.seal;
        match i.room_jam.as_ref() {
            _ if i.host.is_some() => Err(Refusal::HostsAJam),
            Some(r) if r.seal.room() != seal.room() => Err(Refusal::HostsAJam),
            Some(r) if r.seal.said() > seal.said() => Err(Refusal::Stale),
            _ => Ok(()),
        }
    }

    /// The sync server's time now, µs, once it told it.
    pub(super) fn server_now(&self) -> Option<i64> {
        self.sync_clock().map(|offset| self.now() + offset)
    }

    /// Hosts on the jam another of my devices handed over: the same room, so its guests stay. The device it
    /// comes from lets go once it hears this one there ([`Remote::other_host`]). Refused when it can't be
    /// taken any more.
    pub(super) fn take_jam(self: &Arc<Self>, offered: kept_jam::Offered) -> Result<(), Refusal> {
        let group = self.group.clone().ok_or(Refusal::NotAllowed)?;
        let settings = &self.client.core.session.settings;
        let (server, room, heard, receipt) = {
            let mut i = self.inner.lock();
            self.can_take(&i, &offered)?;
            let kept_jam::Taken { server, seal, mut hosted } = offered.take(settings, self.server_now(), self.tasks.unix_ms());
            let receipt = hosted.taken.take();
            let (room, heard): (_, Arc<dyn JamRoom>) = (seal.room(), Arc::new(Heard(Arc::downgrade(self))));
            super::remember_hosted(settings, &hosted.jam.invite);
            let mut hosted = self.hosting(&mut i, hosted);
            // The handed queue arrives after the jam. Never bind its credits to this device’s old list.
            hosted.credits.revision = Some(self.client.core.session.playlist(|p| p.list_rev()));
            hosted.jam.hosted_by(self.id.clone(), self.me.name.clone());
            i.host = Some(Box::new(hosted));
            i.returning = None;
            i.room_jam = Some(RoomJam::resumed(seal, heard.clone()));
            i.unsaid = true;
            self.keep_jam(&mut i);
            (server, room, heard, receipt)
        };
        crate::alog::info("remote: took over a jam from another device");
        self.cancel.notify();
        self.clone().set_discovering(false);
        self.enter_kept(group, server, room, heard, receipt);
        self.show_hosted();
        self.retime();
        self.hear_plans();
        self.clone().jam_remote_songs_offered();
        Ok(())
    }

    /// The hosted jam, sealed for device `to`, which command `id` brings it to with the queue: offered from
    /// here on. None when nothing seals it or it has no room on the sync server.
    pub(super) fn offer_jam(&self, to: &str, id: u64, kept: Option<&[bool]>) -> Option<String> {
        let naming = self.naming();
        let mut guard = self.inner.lock();
        let i = &mut *guard;
        let key = self.group.as_ref()?.handoff_key(&self.profile)?;
        let (Some(h), Some(r)) = (&mut i.host, &i.room_jam) else { return None };
        let until = match self.server_now() {
            Some(now) => kept_jam::Until::Server(now + super::FORESEEN_US),
            None => kept_jam::Until::Wall(self.tasks.unix_ms() + super::FORESEEN_US / 1_000),
        };
        self.client.core.session.playlist(|p| h.place_requests(p));
        let (bytes, jam) = kept_jam::handoff(&r.seal, h, until, kept, |song| {
            self.prepare_song(song);
            if let Some(n) = &naming { n.out_song(song); }
        })?;
        h.offered = Some(super::Offer { actions: Vec::new(), to: to.to_string(), command: id, until: self.now() + super::FORESEEN_US, followed: false, refused: false, resume: i.playing.playing, receipt: key.receipt(to, id, &jam) });
        // Before it goes: an app that ends now comes back below the device it went to.
        self.keep_jam(i);
        Some(key.seal(to, id, &bytes))
    }

    /// The device the jam was offered to did not take it: it and the queue stay here. Whether that was so.
    /// Waits for the database.
    pub(super) fn offer_failed(self: &Arc<Self>) -> bool {
        {
            let mut i = self.inner.lock();
            if !i.offer_lapsed(self.now()) {
                return false;
            }
            i.host.as_deref_mut().expect("it was offered").withdrawing = true;
            self.keep_jam(&mut i);
        }
        // Before the new generation is said: an app that ends now must not come back below it.
        self.client.core.session.settings.writer.flush();
        let (resume, session, actions);
        {
            let mut guard = self.inner.lock();
            let i = &mut *guard;
            let now = self.now();
            // The other device may have taken it just now.
            if !i.offer_lapsed(now) {
                if let Some(h) = i.host.as_deref_mut() { h.withdrawing = false; }
                self.keep_jam(i);
                return false;
            }
            let Some(offer) = i.host.as_deref_mut().and_then(|h| h.offered.take()) else { return false };
            session = i.host.as_deref().expect("it was offered").jam.session.clone();
            actions = offer.actions;
            if offer.refused {
                self.client.core.session.reclaim_listen(offer.command);
            }
            i.unanswered.retain(|u| u.id != offer.command);
            i.handed.take_if(|h| h.command == offer.command);
            // The refusal can beat the player's report of the pause we sent.
            // Starting again here already clears handed_to.
            resume = offer.resume && !i.stopped && i.handed_to.as_ref() == Some(&offer.to);
            i.refused.entry(offer.to.clone()).or_insert(Refusal::Unknown);
            i.handed_to = None;
            if i.active.mirror().is_some_and(|m| m.id == offer.to) {
                i.mirror_went();
            }
            i.unsaid = true;
            if let (Some(h), Some(r)) = (&mut i.host, &i.room_jam) {
                // Should it take the jam yet, it hears that this one hosts it.
                kept_jam::withdraw(&r.seal, h);
                self.say_in(r, None, &JamSaid::Here, &[]);
            }
            self.keep_jam(i);
        }
        crate::alog::info("remote: the jam stays here: the other device did not take it");
        for op in actions {
            let _ = self.carry_out(&Via::Group, &self.id, self.next_id(), op, Some(&session));
        }
        if resume {
            self.player.apply(Op::Play);
        }
        self.retime();
        self.keep_polling();
        self.publish();
        self.shown.changed();
        true
    }

    /// Another device said word `seq` as this jam's host. The one with the higher numbers hosts it: this one
    /// lets go, its music paused, or says that it is here for the other to.
    fn other_host(self: &Arc<Self>, seq: u64) {
        let went = {
            let mut i = self.inner.lock();
            let Some(r) = i.room_jam.as_ref() else { return };
            if seq > r.seal.said() {
                self.let_go(&mut i)
            } else {
                self.say_in(r, None, &JamSaid::Here, &[]);
                None
            }
        };
        self.jam_went(went);
    }

    /// The jam hosted here is another device's now: guests hear nothing of it. Decided under the lock that
    /// numbers this device's words, so it never claims the jam as it lets go. For [`Self::jam_went`].
    pub(super) fn let_go(&self, i: &mut super::Inner) -> Option<super::Hosted> {
        let hosted = self.drop_hosted(i, false)?;
        super::forget_hosted(&self.client.core.session.settings, &hosted.jam.invite);
        Some(hosted)
    }

    /// What is left to do once [`Self::let_go`] let the jam go.
    pub(super) fn jam_went(self: &Arc<Self>, went: Option<super::Hosted>) {
        let Some(mut hosted) = went else { return };
        crate::alog::info("remote: the jam went to another device");
        if let Some(offer) = hosted.offered.take() {
            for op in offer.actions {
                self.clone().command_for(self.next_id(), offer.to.clone(), op, Some(hosted.jam.session.clone()));
            }
        }
        self.hosted_dropped(hosted);
        let playing = self.inner.lock().playing.playing;
        if playing {
            self.player.apply(Op::Pause);
        }
        self.publish();
    }

    /// Keeps the hosted jam for this device's app starting again.
    pub(super) fn keep_jam(&self, i: &mut super::Inner) {
        let super::Inner { host: Some(h), room_jam: Some(r), .. } = i else { return };
        if r.hosts() {
            kept_jam::keep(&self.client.core.session.settings, &self.profile, &r.seal, h, self.tasks.unix_ms());
        }
    }

    pub(super) fn start_legacy_share(self: &Arc<Self>) {
        let room = self.inner.lock().room_jam.as_ref().map(|r| r.seal.room());
        if let Some(room) = room { self.start_share(room) }
    }

    /// Create at most one share per room, only once a listener needs one.
    fn start_share(self: &Arc<Self>, room: nori_sync::RoomName) {
        if self.client.core.kind() != ServerKind::Subsonic {
            return;
        }
        let request = {
            let mut i = self.inner.lock();
            let request = i.next_id();
            let Some(h) = i.host.as_deref_mut().filter(|h| h.along && h.jam.room == room.as_str() && h.share_request.is_none()) else { return };
            h.share_request = Some(request);
            request
        };
        let (weak, tasks) = (Arc::downgrade(self), self.tasks.clone());
        self.spawn(async move {
            let heard = Arc::new(ShareHeard { remote: weak.clone(), request, room });
            let mut waits = [1, 4, 15].into_iter();
            let (me, started) = loop {
                let Some(me) = weak.upgrade() else { return };
                if !me.inner.lock().host.as_deref().is_some_and(|h| h.share_request == Some(heard.request) && h.jam.room == heard.room.as_str()) {
                    return;
                }
                // Out of reach, the server has not said whether it shares: it is asked again. A share it may
                // have begun is not begun twice.
                let started = me.client.start_jam_share(&me.id, me.tasks.clone(), heard.clone()).await;
                if !started.as_ref().is_err_and(ShareError::safe_to_retry) {
                    break (me, started);
                }
                let Some(wait) = waits.next() else { break (me, started) };
                // After one quick retry, let other routes play while the server recovers.
                if wait > 1 {
                    {
                        let mut i = me.inner.lock();
                        let Some(h) = i.host.as_deref_mut().filter(|h| h.share_request == Some(heard.request)) else { return };
                        h.unshared = Some(wire::Unreachable::NoAnswer);
                    }
                    me.publish();
                }
                drop(me);
                tasks.sleep(SHARE_REST * wait).await;
            };
            let ended = {
                let mut i = me.inner.lock();
                match (i.host.as_deref_mut().filter(|h| h.share_request == Some(heard.request) && h.jam.room == heard.room.as_str()), started) {
                    (Some(h), Ok(share)) => {
                        h.unshared = None;
                        h.share = Some(Arc::new(share));
                        None
                    }
                    (Some(h), Err(e)) => {
                        crate::alog::info(&format!("remote: the jam has no share: {e:?}"));
                        // A later listener may retry a failed probe. Never repeat an ambiguous write.
                        if e.safe_to_retry() {
                            h.share_request = None;
                        }
                        h.unshared = Some(match e {
                            ShareError::Off { .. } | ShareError::NotNavidrome => wire::Unreachable::SharingOff,
                            _ => wire::Unreachable::NoAnswer,
                        });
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
            i.room_jam = Some(RoomJam { audio: audio::Audio::guest(&server), ..RoomJam::new(seal, heard.clone()) });
        }
        group.jam_open(server, room, false, heard);
    }

    /// Leaves the jam's room, after saying so when `say`: the host that it ends, a guest that it leaves.
    pub(super) fn leave_room(&self, say: bool) {
        self.leave_room_in(&mut self.inner.lock(), say);
    }

    pub(super) fn leave_room_in(&self, i: &mut super::Inner, say: bool) {
        let Some(r) = i.room_jam.take() else { return };
        let said = if r.hosts() { JamSaid::End } else { JamSaid::Bye };
        if say {
            self.say_in(&r, None, &said, &[]);
        }
        self.out(super::Out::JamLeave(r.room));
    }

    /// Says `said` in the jam's room, to the member numbered `to` or everyone ([`RoomJam::sealed`]).
    pub(super) fn jam_tell(&self, to: Option<u32>, said: &JamSaid) {
        if let Some(r) = self.inner.lock().room_jam.as_ref() {
            self.say_in(r, to, said, &[]);
        }
    }

    /// Says `said` and `tail` in room `r`, held under the remote's lock: each word's sequence is taken
    /// and its message queued under the one lock, so the words go out in the order of their sequence.
    fn say_in(&self, r: &RoomJam, to: Option<u32>, said: &JamSaid, tail: &[u8]) {
        if let Some(payload) = r.sealed(to, said, tail, self.guest.as_ref()).filter(|p| p.len() <= nori_sync::JAM_MOST) {
            self.out(super::Out::Jam { to, payload });
        }
    }

    /// Says the jam's `state` in its room, sealed with the epoch's key: first that key to each guest let
    /// in that was not told it, after a new key when one told it was sent out; and to each one waiting,
    /// alone, only that it waits.
    pub(super) fn room_state(&self, i: &mut super::Inner, mut state: DeviceState) {
        let (Some(h), Some(r)) = (&i.host, i.room_jam.as_mut()) else { return };
        r.peer_prompt &= r.guests.values().any(|g| g.needs_peer && h.jam.role(nori_remote::jam::By::Member(&g.member.id)).is_some());
        r.peers.retain(|n, p| h.peer && r.guests.get(n).is_some_and(|g| g.member.id == p.member) && h.listener(&p.member));
        if r.keyed.iter().any(|(_, id)| h.jam.is_out(id)) {
            r.new_epoch();
        }
        let Some((epoch, key)) = r.epoch.as_ref() else { return };
        // The page the host plays from and its settings are its own.
        state.page = None;
        state.modes = None;
        let mut keys = Vec::new();
        let mut waiting = Vec::new();
        let changed = r.waiting != h.jam.knocking();
        let mut listeners = Vec::new();
        for (n, InRoom { member: m, .. }) in &r.guests {
            if changed && h.jam.knocking().iter().any(|k| k.id == m.id) {
                waiting.push(*n);
            } else if h.jam.role(nori_remote::jam::By::Member(&m.id)).is_some() {
                listeners.push(*n);
                if r.keyed.insert((*n, m.id.clone())) {
                    keys.push((*n, JamSaid::Key { to: m.id.clone(), epoch: *epoch, key: key.text() }));
                }
            }
        }
        let has_guests = !listeners.is_empty();
        if r.has_guests != has_guests {
            r.has_guests = has_guests;
            if has_guests { self.timing.notify(); }
        }
        if changed {
            r.waiting = h.jam.knocking().to_vec();
        }
        let r = &*r;
        for (n, said) in keys {
            self.say_in(r, Some(n), &said, &[]);
        }
        if !waiting.is_empty() {
            let outside = JamSaid::State { state: Box::new(nori_remote::jam::seen_waiting(&state)) };
            waiting.into_iter().for_each(|n| self.say_in(r, Some(n), &outside, &[]));
        }
        let Some((&first, rest)) = listeners.split_first() else { return };
        nori_remote::jam::for_guest(&mut state);
        loop {
            // None: more songs than a guest unpacks.
            let payload = match nori_sync::pack_state(&state) {
                Some(packed) => {
                    let Some(payload) = r.sealed(None, &JamSaid::Members { epoch: *epoch }, &key.seal(&packed), None) else { return };
                    Some(payload)
                }
                None => None,
            };
            let size = payload.as_ref().map(Vec::len);
            if let Some(payload) = payload.filter(|p| p.len() <= nori_sync::JAM_MOST) {
                // Broadcast once when everyone can listen. An encrypted update sent outside
                // would make waiting guests keep asking the host for a key they cannot have.
                let to = (rest.is_empty() || listeners.len() != r.others.len()).then_some(first);
                if to.is_some() {
                    for &n in rest {
                        self.out(super::Out::Jam { to: Some(n), payload: payload.clone() });
                    }
                }
                return self.out(super::Out::Jam { to, payload });
            }
            if state.entries.len() <= 1 {
                return crate::alog::info(&format!("remote: the jam's state is too large even with one song ({size:?} bytes): not said"));
            }
            fewer_entries(&mut state);
        }
    }

    /// Sends guest `member` out: the room's guests drop it, and the host hears it no more.
    pub(super) fn sent_out(&self, member: &str) {
        self.jam_tell(None, &JamSaid::Out { member: member.to_string() });
    }

    /// A guest's command `id`, `op`, to the jam's host `host`: through its door in a LAN jam, through the room
    /// otherwise.
    pub(super) fn to_host(self: Arc<Self>, host: String, id: u64, op: Op) {
        let to = self.inner.lock().room_jam.as_ref().map(|r| r.host);
        match to {
            // A LAN jam's host, through its door.
            None => {
                self.out(super::Out::send(super::Link::Host, super::command_to(host, id, None, Box::new(op))));
            }
            Some(Some(n)) => {
                self.jam_tell(Some(n), &JamSaid::Command { id, op: Box::new(op), at: Some(self.tasks.unix_ms()) });
                self.expect_answer();
            }
            // The host is not heard yet: nothing reaches it.
            Some(None) => {}
        }
    }

    pub(super) fn can_offer_peer(&self) -> bool {
        let core = &self.client.core;
        self.group.is_some() && !core.paired_files() && !matches!(core.kind(), ServerKind::Plugin { .. })
    }

    /// Where this profile's guests stand with its music: `hosted`'s, or a jam started here.
    pub(super) fn guests(&self, hosted: Option<&Hosted>) -> JamGuests {
        if hosted.is_some_and(|h| h.all_at_door() || h.peer || self.guest_login().is_some()) {
            return JamGuests::Listen;
        }
        if let Some(wire::Unreachable::SharingOff) = hosted.and_then(|h| h.unshared) {
            return JamGuests::Unreachable { why: wire::Unreachable::SharingOff };
        }
        let core = &self.client.core;
        if core.kind() != ServerKind::Jellyfin && core.lan_only() && self.client.stream_resolver().is_none() {
            JamGuests::RequestsOnly
        } else {
            JamGuests::Listen
        }
    }

    /// The guests' way to the music while they listen along, for the state said to them.
    pub(super) fn jam_music(&self, h: &Hosted, room: Option<&RoomJam>) -> Option<JamMusic> {
        if !h.along || h.jam.room == super::LAN_JAM {
            return None;
        }
        let session = &self.client.core.session;
        let profile = self.client.profile.read();
        let local = crate::api::normalize(&profile.url);
        let jellyfin = (self.client.core.kind() == ServerKind::Jellyfin).then(|| server_base(&local)).flatten();
        let ask_peer = h.peer && room.is_some_and(|r| r.peer_consent.is_none());
        let peer = room.filter(|r| h.peer && r.peer_consent == Some(true)).map(|r| r.seal.lock_text());
        let mut server = if self.client.core.kind() == ServerKind::Subsonic { server_base(&local) } else { None };
        let mut alternate = server_base(&profile.alt_url).filter(|url| {
            url.starts_with("https://") && server.as_ref().or(jellyfin.as_ref()).is_some_and(|s| s != url)
        });
        drop(profile);
        if server.as_deref().is_some_and(nori_remote::is_home_only) && alternate.as_deref().is_some_and(|url| !nori_remote::is_home_only(url)) {
            std::mem::swap(&mut server, &mut alternate);
        }
        let shared = session.playlist(|p| {
            h.sharing.iter().filter_map(|seq| {
                let state = h.shared.get(seq).map(|s| shared(s, &local, server.as_deref())).or_else(|| h.addressed.get(seq).cloned()).unwrap_or(Shared::Preparing);
                Some(SharedSong { index: p.index_of(*seq)? as u32, state })
            }).collect()
        });
        let relay = room.is_some_and(RoomJam::relays_audio);
        Some(JamMusic { relay, ask_peer, account: self.guest_login().is_some(), server, jellyfin, peer, alternate, shared, whole_from_start: h.whole_from_start, unreachable: h.unshared, door: h.door.clone(), plugin: h.plugin.clone() })
    }

    /// Keeps the songs guests are sent to those heard, the next, and the last [`SHARED_BEHIND`] over: each that
    /// comes in added to the jam's share, or its address resolved here for them; each that went removed. The
    /// player moves on to the next song once it has read the one heard to its end, long before that is over,
    /// and a guest may start to listen meanwhile, read slower or go back with the host.
    pub(super) fn share_window(self: &Arc<Self>) {
        let mut i = self.inner.lock();
        // Older listeners cannot ask for a share explicitly.
        if let (Some(h), Some(r)) = (i.host.as_deref(), i.room_jam.as_ref()) {
            if h.along && h.unshared.is_none() && h.share_request.is_none() && self.client.core.kind() == ServerKind::Subsonic
                && r.guests.values().any(|g| !g.requests_share && h.jam.role(nori_remote::jam::By::Member(&g.member.id)).is_some()) {
                let room = r.seal.room();
                drop(i);
                self.start_share(room);
                return;
            }
        }
        let playing = i.playing;
        let Some(h) = i.host.as_deref_mut().filter(|h| h.along) else { return };
        if h.share.is_none() && !h.addresses() {
            return;
        }
        let session = &self.client.core.session;
        let mut now = HashSet::new();
        let added: Vec<(u64, Song)> = session.playlist(|p| {
            let Some(at) = super::turn_of(p, p.current()) else { return Vec::new() };
            let mut ahead: Vec<usize> = p.play_order().skip(at).take(SHARED_AHEAD + 1).collect();
            let heard = [playing.mix_from.filter(|_| playing.mixing).map(|i| i as usize), playing.heard_in(p)];
            if ahead.len() == 1 {
                ahead.extend(p.next().filter(|n| Some(*n) != p.current()));
            }
            let mut songs: Vec<usize> = heard.into_iter().flatten().filter(|i| *i < p.len() && !ahead.contains(i)).collect();
            songs.dedup();
            songs.extend(ahead);
            // Only a song that comes in is copied.
            session.store(|s| {
                songs.into_iter()
                    .filter_map(|i| {
                        let seq = p.seqs()[i];
                        if !now.insert(seq) || h.sharing.contains(&seq) { return None }
                        let id = &p.ids()[i];
                        Some((seq, s.songs.get(id).map_or_else(|| Song::only_key(id.clone()), |(song, _)| Song::clone(song))))
                    })
                    .collect()
            })
        });
        h.behind.retain(|seq| !now.contains(seq));
        let mut over: Vec<u64> = h.sharing.iter().filter(|seq| !now.contains(seq) && !h.behind.contains(seq)).copied().collect();
        over.sort_unstable();
        h.behind.extend(over);
        while h.behind.len() > SHARED_BEHIND {
            h.behind.pop_front();
        }
        now.extend(&h.behind);
        if now == h.sharing {
            return;
        }
        // A fast resolver can answer as soon as the work is queued.
        h.shared.retain(|seq, _| now.contains(seq));
        h.addressed.retain(|seq, _| now.contains(seq));
        let sharing = std::mem::replace(&mut h.sharing, now);
        for (seq, song) in added {
            match &h.share {
                Some(share) => share.add(seq, song),
                None => self.address_for_guests(h, seq, song),
            }
        }
        if let Some(share) = &h.share {
            sharing.difference(&h.sharing).for_each(|seq| share.remove(*seq));
        }
    }

    /// Resolves the address of `song`, the queue's entry `seq`, for guests, as this device's provider
    /// gives it; it goes to them with the jam's state.
    #[cfg(not(target_arch = "wasm32"))]
    fn address_for_guests(self: &Arc<Self>, h: &mut Hosted, seq: u64, song: Song) {
        use nori_tasks::Tasks;
        if h.resolving.is_none() {
            h.resolving = nori_tasks::Native::new("nori-jam-addresses").inspect_err(|e| crate::alog::info(&format!("remote: no thread to resolve the jam's addresses: {e}"))).ok().map(Arc::new);
        }
        let Some(resolving) = &h.resolving else { return };
        let me = self.clone();
        let room = h.jam.room.clone();
        // The provider blocks while it resolves: on a thread of the jam's own, one song after another.
        resolving.spawn(Box::pin(async move {
            let state = match crate::providers::hosted::answer_source(&me.client, crate::Keyed::key(&song), 0, false) {
                Ok(source) => Shared::Ready { url: source.url, cover: None, parts: source.parts },
                Err(e) => {
                    crate::alog::info(&format!("remote: no address for the jam's guests: {e}"));
                    Shared::Skipped
                }
            };
            let kept = me.inner.lock().host.as_deref_mut().filter(|h| h.jam.room == room && h.sharing.contains(&seq)).map(|h| h.addressed.insert(seq, state)).is_some();
            if kept {
                me.inner.lock().unsaid = true;
                me.publish();
            }
        }));
    }

    /// A browser has no plugins.
    #[cfg(target_arch = "wasm32")]
    fn address_for_guests(self: &Arc<Self>, _: &mut Hosted, _: u64, _: Song) {}

    /// What became of the jam's share.
    fn share_heard(self: Arc<Self>, request: u64, event: JamShareEvent) {
        {
            let mut i = self.inner.lock();
            let Some(h) = i.host.as_deref_mut().filter(|h| h.share_request == Some(request)) else { return };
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
        // A busy player can wait for the next audio wake. Commands also wake a paused player,
        // so check that music is playing before renewing the public share.
        if matches!(heard, JamHeard::Woke) {
            let share = {
                let Some(i) = self.inner.try_lock() else { return };
                i.host.as_deref().filter(|_| i.playing.playing).and_then(|h| h.share.clone())
            };
            if let Some(share) = share {
                share.woke();
            }
            return;
        }
        let hosting = match self.inner.lock().room_jam.as_ref() {
            Some(r) => r.hosts(),
            None => return,
        };
        match heard {
            JamHeard::Entered { me, members } => {
                if hosting && !self.returned(members.len()) {
                    return;
                }
                {
                    let mut i = self.inner.lock();
                    let Some(r) = i.room_jam.as_mut() else { return };
                    r.inside = true;
                    r.me = Some(me);
                    if hosting {
                        r.host = Some(me);
                        if r.gone.take().is_some() {
                            self.cancel.notify();
                        }
                        // The server may have numbered the room anew while this device was out, and
                        // one told the key may have been sent out meanwhile: a new session and key.
                        r.seal.new_session();
                        r.others = members.iter().copied().collect();
                        r.peers.clear();
                        r.guests.clear();
                        r.waiting.clear();
                        r.new_epoch();
                        r.signed_by.clear();
                    }
                    i.unsaid = true;
                }
                if hosting {
                    if !members.is_empty() {
                        self.jam_tell(None, &JamSaid::Here);
                        self.greet_again();
                    }
                    self.publish();
                } else {
                    // A host not heard yet may have ended the jam already.
                    if self.inner.lock().room_jam.as_ref().is_some_and(|r| r.host.is_none()) {
                        self.host_gone();
                    }
                }
                // A disconnect can lose a time reply even after the last request went out.
                self.retime();
            }
            JamHeard::Arrived { member } => {
                // A guest that comes in says who it is in this session.
                if hosting {
                    {
                        let mut i = self.inner.lock();
                        let Some(r) = i.room_jam.as_mut() else { return };
                        r.others.insert(member);
                        self.say_in(r, Some(member), &JamSaid::Here, &[]);
                    }
                    self.greet_again();
                }
            }
            JamHeard::Left { member } => {
                if hosting {
                    let left = self.inner.lock().room_jam.as_mut().and_then(|r| {
                        r.others.remove(&member);
                        r.guests.remove(&member)
                    }).is_some();
                    if left {
                        self.guests_changed();
                    }
                } else if self.inner.lock().room_jam.as_mut().is_some_and(|r| r.silent.take_if(|n| *n == member).is_some() || r.host == Some(member)) {
                    self.host_gone();
                }
            }
            JamHeard::Out { .. } => {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    r.peers.clear();
                    r.stop_peer_wait();
                    r.audio.cancel();
                    r.inside = false;
                    r.silent = None;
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
            JamHeard::Woke => unreachable!("audio wakes handled above"),
        }
    }

    /// Greets who is in the room again until each said hello, [`GREETS`] times at most. No timer is left once
    /// all did, which they do at once unless a word was lost.
    fn greet_again(self: &Arc<Self>) {
        let room = {
            let mut i = self.inner.lock();
            let Some(r) = i.room_jam.as_mut() else { return };
            // The task that runs starts over for who came now.
            if r.greeted.replace(0).is_some() { return }
            r.room.clone()
        };
        let me = self.clone();
        self.spawn(async move {
            loop {
                let greeted = {
                    let mut i = me.inner.lock();
                    let Some(r) = i.room_jam.as_mut().filter(|r| Arc::ptr_eq(&r.room, &room)) else { return };
                    r.greeted = r.greeted.filter(|n| *n < GREETS && r.strangers().next().is_some());
                    let Some(greeted) = r.greeted else { return };
                    greeted
                };
                let missing = |i: &super::Inner| i.room_jam.as_ref().is_some_and(|r| Arc::ptr_eq(&r.room, &room) && r.strangers().next().is_some());
                if let futures_util::future::Either::Right(_) = select(me.tasks.sleep(GREET_AGAIN * (1 << greeted)), std::pin::pin!(me.given_up(missing))).await {
                    if me.inner.lock().stopped { return }
                    continue;
                }
                let mut i = me.inner.lock();
                let Some(r) = i.room_jam.as_mut().filter(|r| Arc::ptr_eq(&r.room, &room)) else { return };
                // Someone who came during the wait started it over.
                r.greeted = r.greeted.map(|n| n + 1);
                let r = &*r;
                r.strangers().for_each(|n| me.say_in(r, Some(n), &JamSaid::Here, &[]));
            }
        });
    }

    /// Says this guest is here, to the host, member `to`, with the lock what the host tells it alone is
    /// sealed to.
    fn say_hello(&self, to: u32) {
        let member = Box::new(self.member());
        let mut i = self.inner.lock();
        let Some(r) = i.room_jam.as_mut() else { return };
        // Let in now, it may ask for the key at once.
        r.key_asked = None;
        r.stop_peer_wait();
        r.audio.cancel();
        r.asked_share = false;
        r.access = Default::default();
        let hello = JamSaid::Hello { member, requests_share: true, lock: r.seal.lock_text() };
        self.say_in(r, Some(to), &hello, &[]);
    }

    /// The host is gone from the room, or this device is: the jam ends once that has lasted [`GONE_ENDS`].
    fn host_gone(self: &Arc<Self>) {
        let timer = {
            let mut i = self.inner.lock();
            let id = i.next_id();
            let now = self.now();
            let Some(r) = i.room_jam.as_mut().filter(|r| r.gone.is_none()) else { return };
            if !r.hosts() {
                r.stop_peer_wait();
                r.peers.clear();
                r.audio.cancel();
                r.host = None;
                r.pages.clear();
            }
            r.gone = Some((now, id));
            id
        };
        self.shown.changed();
        let me = self.clone();
        self.spawn(async move {
            let gone = |i: &super::Inner| i.room_jam.as_ref().is_some_and(|r| r.gone.is_some_and(|(_, t)| t == timer));
            for wait in [GONE_TOLD, GONE_ENDS - GONE_TOLD] {
                if let futures_util::future::Either::Right(_) = select(me.tasks.sleep(wait), std::pin::pin!(me.given_up(gone))).await {
                    return;
                }
                me.shown.changed();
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
                me.end_hosted(true);
                me.publish();
            } else {
                me.jam_over();
            }
        });
    }

    /// The host is asked something: it is gone if nothing is heard of it.
    fn expect_answer(self: &Arc<Self>) {
        let now = self.now();
        if let Some(r) = self.inner.lock().room_jam.as_mut().filter(|r| !r.hosts()) {
            r.host_asked(now);
        }
        self.watch_host();
    }

    /// Waits for the host's word until [`RoomJam::expected`], then asks whether it is there, and takes it
    /// for gone without an answer. A computer that sleeps or a page that is frozen closes nothing, and the
    /// sync server may not notice. Nothing is asked of a host that speaks when it should.
    fn watch_host(self: &Arc<Self>) {
        let start = {
            let mut i = self.inner.lock();
            let Some(r) = i.room_jam.as_mut().filter(|r| !r.hosts() && r.expected.is_some()) else { return };
            (!std::mem::replace(&mut r.watched, true)).then(|| r.room.clone())
        };
        // The task that runs already takes the new time.
        self.cancel.notify();
        let Some(room) = start else { return };
        let me = self.clone();
        self.spawn(async move {
            while let Some(at) = me.host_expected(&room) {
                let left = at - me.now();
                if left > 0 {
                    let same = |i: &super::Inner| i.room_jam.as_ref().is_some_and(|r| r.expects(&room, at));
                    select(me.tasks.sleep(Duration::from_micros(left as u64)), std::pin::pin!(me.given_up(same))).await;
                    continue;
                }
                let silent = {
                    let mut guard = me.inner.lock();
                    let i = &mut *guard;
                    let id = i.next_id();
                    // It may have been heard, or have left, just now.
                    let Some((r, host)) = i.room_jam.as_mut().filter(|r| r.expects(&room, at)).and_then(|r| r.host.map(|n| (r, n))) else { continue };
                    if r.asked {
                        r.silent = Some(host);
                    } else {
                        r.asked = true;
                        r.expected = Some(me.now() + HOST_ANSWERS.as_micros() as i64);
                        me.say_in(r, Some(host), &JamSaid::There { id }, &[]);
                    }
                    r.silent.is_some()
                };
                if silent {
                    crate::alog::info("remote: the jam's host does not answer");
                    me.host_gone();
                }
            }
        });
    }

    /// When the host of `room` should be heard by; None when nothing is expected of it any more, and the
    /// task that asks ends.
    fn host_expected(&self, room: &Arc<dyn JamRoom>) -> Option<i64> {
        let mut i = self.inner.lock();
        let stopped = i.stopped;
        let r = i.room_jam.as_mut().filter(|r| Arc::ptr_eq(&r.room, room))?;
        if stopped || r.host.is_none() {
            r.expected = None;
        }
        r.watched = r.expected.is_some();
        r.expected
    }

    /// The host is heard: it is not gone.
    fn host_here(&self, from: u32) {
        let now = self.now();
        let mut i = self.inner.lock();
        let Some(r) = i.room_jam.as_mut() else { return };
        r.host = Some(from);
        r.silent = None;
        r.host_heard(now);
        if r.gone.take().is_some() {
            // The same song can use the relay again, even if the LAN key is unchanged.
            i.retry_jam_streams();
            self.cancel.notify();
        }
    }

    /// Who is in the jam changed: the jam is told, and says its state.
    fn guests_changed(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            let listed: Vec<Member> = i.room_jam.as_ref().map(|r| r.guests.values().map(|g| g.member.clone()).collect()).unwrap_or_default();
            if i.room_jam.as_ref().is_some_and(|r| r.greeted.is_some() && r.strangers().next().is_none()) {
                self.cancel.notify();
            }
            let Some(h) = i.host.as_deref_mut() else { return };
            h.jam.present(&listed);
            i.unsaid = true;
        }
        self.publish();
    }

    /// Member `from` said `payload`: a guest's word to the host, the host's to a guest.
    fn said(self: Arc<Self>, from: u32, payload: &[u8], hosting: bool) {
        if payload.len() > nori_sync::JAM_MOST {
            return;
        }
        let opened = self.inner.lock().room_jam.as_ref().and_then(|r| r.seal.open(payload));
        let Some((plain, signed)) = opened else { return };
        let Some((said, tail)) = jam_message(&plain) else { return };
        let by_host = matches!(signed, Signed::Host(_));
        if let (true, true, Signed::Host(s)) = (hosting, said.hosts(), &signed) {
            if s.by == from {
                self.other_host(s.seq);
            }
            return;
        }
        // Only the invite's host signs as the host, and each side takes only the other's words.
        if said.hosts() != by_host || hosting == said.hosts() {
            return;
        }
        let mut greets = matches!(said, JamSaid::Here);
        // A word said again, or made another number's by the server, is dropped.
        let fresh = self.inner.lock().room_jam.as_mut().is_some_and(|r| match &signed {
            Signed::Host(s) if s.by == from && s.seq > r.heard_seq => {
                // A broadcast can already be in flight when we enter. Wait for the host's
                // greeting before asking for a key. Admission sends the current state.
                // After a host heard before, it is one whose greeting was missed: it hears who is here.
                if ![r.host, r.silent].contains(&Some(from)) && matches!(said, JamSaid::Members { .. }) {
                    if r.heard_seq == 0 { return false }
                    greets = true;
                }
                r.heard_seq = s.seq;
                r.session = Some(s.session);
                true
            }
            Signed::Guest { signed: s, .. } if s.by == from && s.session == r.seal.session() && r.signed_by.get(&from).is_none_or(|seq| s.seq > *seq) => {
                r.signed_by.insert(from, s.seq);
                true
            }
            _ => false,
        });
        if !fresh {
            return;
        }
        match signed {
            Signed::Guest { id, .. } => self.guest_said(from, &id, said, tail),
            Signed::Host(_) => {
                self.host_here(from);
                match said {
                    _ if greets => self.say_hello(from),
                    said => self.host_said(from, said, tail),
                }
            }
        }
    }

    /// Guest `id`'s word, to this host, from number `from`.
    fn guest_said(self: Arc<Self>, from: u32, id: &str, said: JamSaid, tail: &[u8]) {
        if let JamSaid::Hello { member, lock, requests_share } = said {
            let (Some(lock), true) = (GuestLock::from_text(&lock), member.id == id) else { return };
            let member = Member { kind: crate::remote::DeviceKind::Guest, state: None, ..*member };
            let id = member.id.clone();
            let here = self.inner.lock().room_jam.as_mut().map(|r| {
                // The same guest on a new connection: its old one is no longer it.
                r.guests.retain(|_, g| g.member.id != id);
                if r.waiting.iter().any(|m| m.id == id) {
                    r.waiting.clear();
                }
                r.guests.insert(from, InRoom { member, lock, requests_share, uploads: 0, needs_peer: false, account_pending: false });
            });
            if here.is_some() {
                self.tell_door_key(from, id);
                self.guests_changed();
            }
            return;
        }
        let Some(member) = self.inner.lock().room_jam.as_ref().and_then(|r| r.guests.get(&from).map(|g| g.member.id.clone())).filter(|m| m == id) else { return };
        match said {
            JamSaid::NeedAudio { id, seq, start, stale, direct } => self.relay_request(from, member, id, audio::Read { seq, start, stale, direct }),
            JamSaid::NeedAccount => self.give_account(from, member),
            JamSaid::NeedPeer { on } => self.requested_peer(from, &member, on),
            JamSaid::NeedShare => {
                let room = {
                    let i = self.inner.lock();
                    if !i.host.as_deref().is_some_and(|h| h.listener(&member)) { return }
                    i.room_jam.as_ref().map(|r| r.seal.room())
                };
                if let Some(room) = room { self.start_share(room) }
            }
            JamSaid::PeerOffer { id } => self.peer_offer(from, member, id, tail),
            JamSaid::Command { id, op, at } if self.outlived(&member, &op, at) => {
                self.jam_tell(Some(from), &JamSaid::Ack { to: member, id, refusal: None });
            }
            JamSaid::Command { id, op, .. } => {
                let now = self.now();
                self.obey(Via::Jam(from), member, id, super::songs_of_host(*op), None, now);
            }
            JamSaid::Read { id, read } => {
                // Bound work before spawning a task. A waiting guest cannot cause a provider lookup.
                let key = (member.clone(), id);
                let room = {
                    let mut i = self.inner.lock();
                    if i.host.as_deref().and_then(|h| h.jam.role(nori_remote::jam::By::Member(&member))).is_none() {
                        return;
                    }
                    let Some(r) = i.room_jam.as_mut() else { return };
                    if r.reading.len() >= 32 || r.reading.iter().filter(|(who, _)| *who == member).count() >= PENDING_LIMIT {
                        self.say_in(r, Some(from), &JamSaid::Page { to: member, id, page: None }, &[]);
                        return;
                    }
                    if !r.reading.insert(key.clone()) {
                        return;
                    }
                    r.room.clone()
                };
                let me = self.clone();
                self.spawn(async move {
                    let page = me.answer_read(read).await;
                    let current = me.inner.lock().room_jam.as_mut().is_some_and(|r| Arc::ptr_eq(&r.room, &room) && r.reading.remove(&key));
                    if current {
                        me.send_page(&room, from, member, id, page);
                    }
                });
            }
            JamSaid::There { id } => {
                self.jam_tell(Some(from), &JamSaid::Ack { to: member, id, refusal: None });
                // A device that slept is not where the guests think it is.
                self.publish();
            }
            // Older clients report their local failures. They say nothing about other listeners.
            JamSaid::Unreachable { .. } => {}
            JamSaid::Bye => {
                self.inner.lock().room_jam.as_mut().map(|r| r.guests.remove(&from));
                self.guests_changed();
            }
            JamSaid::NoKey => {
                let key = {
                    let mut guard = self.inner.lock();
                    let i = &mut *guard;
                    let (Some(h), Some(r)) = (&i.host, i.room_jam.as_mut()) else { return };
                    let Some((epoch, key)) = r.epoch.as_ref().filter(|_| h.jam.role(nori_remote::jam::By::Member(&member)).is_some()) else { return };
                    let said = JamSaid::Key { to: member.clone(), epoch: *epoch, key: key.text() };
                    r.keyed.insert((from, member));
                    said
                };
                self.jam_tell(Some(from), &key);
            }
            _ => {}
        }
    }

    /// Tells guest `member`, room member `to`, alone what it joins this host's door with.
    #[cfg(not(target_arch = "wasm32"))]
    fn tell_door_key(&self, to: u32, member: String) {
        let key = self.inner.lock().door.as_ref().and_then(|d| d.guest_key(&member));
        if let Some(key) = key {
            self.jam_tell(Some(to), &JamSaid::Door { to: member, key });
        }
    }

    /// A browser opens no door.
    #[cfg(target_arch = "wasm32")]
    fn tell_door_key(&self, _: u32, _: String) {}

    /// Small replies fit in one message. Large ones travel in individually sealed frames.
    fn send_page(&self, room: &Arc<dyn JamRoom>, from: u32, to: String, id: u64, page: Option<HostPage>) {
        let bytes = page.as_ref().and_then(|p| {
            let mut bytes = Vec::with_capacity(128);
            rmp_serde::encode::write_named(&mut bytes, p).ok()?;
            Some(bytes)
        });
        let Some(bytes) = bytes.filter(|b| b.len() <= PAGE_LIMIT) else {
            self.jam_tell(Some(from), &JamSaid::Page { to, id, page: None });
            return;
        };
        // Recheck admission after the provider responded. sealed() also verifies the connection's owner.
        for (index, part) in bytes.chunks(PAGE_PART).enumerate() {
            let i = self.inner.lock();
            if i.host.as_deref().and_then(|h| h.jam.role(nori_remote::jam::By::Member(&to))).is_none() {
                return;
            }
            let Some(r) = i.room_jam.as_ref().filter(|r| Arc::ptr_eq(&r.room, room)) else { return };
            if bytes.len() <= PAGE_PART {
                self.say_in(r, Some(from), &JamSaid::Page { to, id, page: page.map(Box::new) }, &[]);
                return;
            }
            let offset = index * PAGE_PART;
            let said = JamSaid::PagePart { to: to.clone(), id, offset: offset as u32, last: offset + part.len() == bytes.len() };
            self.say_in(r, Some(from), &said, part);
        }
    }

    async fn answer_read(&self, read: HostRead) -> Option<HostPage> {
        let page = crate::providers::hosted::answer_read(&self.client, read, false).await.ok()?;
        self.observe_providers(&page);
        Some(page)
    }

    /// The host's word, to this guest, from the host's number `from`, and the bytes that followed it.
    fn host_said(self: Arc<Self>, from: u32, said: JamSaid, tail: &[u8]) {
        let me = self.id.clone();
        match said {
            JamSaid::State { state } => self.took_state(*state),
            JamSaid::Members { epoch } => {
                let now = self.now();
                let (opened, ask) = {
                    let mut i = self.inner.lock();
                    let Some(r) = i.room_jam.as_mut() else { return };
                    match r.epoch.as_ref().filter(|(n, _)| *n == epoch) {
                        Some((_, key)) => {
                            r.unopened = None;
                            (open_state(key, tail), false)
                        }
                        // Its key was lost on the way, or this guest is not let in: it asks, now and then.
                        None => {
                            let ask = r.key_asked.is_none_or(|(asked, at)| asked != epoch || now - at >= KEY_ASK_EVERY.as_micros() as i64);
                            if ask {
                                r.key_asked = Some((epoch, now));
                            }
                            r.unopened = Some(Unopened { epoch, sealed: tail.to_vec() });
                            (None, ask)
                        }
                    }
                };
                if ask {
                    self.jam_tell(Some(from), &JamSaid::NoKey);
                }
                if let Some(state) = opened {
                    self.took_state(state);
                }
            }
            JamSaid::Key { to, epoch, key } if to == me => {
                let opened = {
                    let mut i = self.inner.lock();
                    let (Some(r), Some(key)) = (i.room_jam.as_mut(), JamEpoch::from_text(&key)) else { return };
                    let opened = r.unopened.take_if(|u| u.epoch == epoch).and_then(|u| open_state(&key, &u.sealed));
                    r.epoch = Some((epoch, key));
                    opened
                };
                if let Some(state) = opened {
                    self.took_state(state);
                }
            }
            JamSaid::Ack { to, id, refusal } if to == me => {
                let now = self.now();
                let host = self.inner.lock().joined().map(|h| h.member.id.clone());
                if let Some(host) = host {
                    note(&mut self.inner.lock(), &host, id, refusal, now);
                }
                self.follow_jam_edits();
                self.shown.changed();
            }
            JamSaid::Page { to, id, page } if to == me => {
                if let Some(p) = self.inner.lock().room_jam.as_mut().and_then(|r| r.pages.remove(&id)) {
                    if let Some(page) = page.filter(|_| p.bytes.is_empty()) {
                        let _ = p.reply.send(PageReply::Single(page));
                    }
                }
            }
            JamSaid::PagePart { to, id, offset, last } if to == me => {
                let mut i = self.inner.lock();
                let Some(r) = i.room_jam.as_mut() else { return };
                let Some(mut page) = r.pages.remove(&id) else { return };
                if page.reply.is_canceled() || !page.append(offset, tail) {
                    return;
                }
                if last {
                    let _ = page.reply.send(PageReply::Parts(page.bytes));
                } else {
                    r.pages.insert(id, page);
                }
            }
            JamSaid::Audio { to, id } if to == me => self.relay_reply(id, tail),
            JamSaid::Account { to } if to == me => self.got_account(tail),
            JamSaid::PeerAnswer { to, id, sdp } if to == me => self.peer_answer(from, id, sdp),
            JamSaid::Door { to, key } if to == me => {
                let retry = {
                    let mut i = self.inner.lock();
                    let Some(r) = i.room_jam.as_mut() else { return };
                    if r.door_key.as_ref() == Some(&key) { return }
                    r.door_key = Some(key);
                    i.retry_jam_streams()
                };
                if retry {
                    self.follow_lead();
                    self.shown.changed();
                }
            }
            JamSaid::Out { member } if member == me => self.jam_over(),
            JamSaid::End => self.jam_over(),
            _ => {}
        }
    }

    /// The host's state: the jam this guest shows, as one room with the host in it.
    fn took_state(self: &Arc<Self>, mut state: DeviceState) {
        if matches!(self.inner.lock().guest, GuestJam::Over) {
            return;
        }
        songs_of_guest_state(&mut state);
        let Some(host) = state.jam.as_ref().and_then(|j| j.members.iter().find(|m| m.role == wire::Role::Host)).cloned() else { return };
        let received = self.now();
        // What it plays, how long is left of it.
        let pace = nori_remote::pace(&state);
        let left_ms = state.entries.iter().find(|e| Some(e.index) == state.index && e.duration > 0)
            .filter(|_| pace > 0.0)
            .map(|e| (e.duration as i64 * 1000 - state.position_ms).max(0) as f64 / pace);
        let before = {
            let mut i = self.inner.lock();
            if let Some(r) = i.room_jam.as_mut() {
                let music = state.jam.as_ref().and_then(|j| j.music.as_ref());
                if music.is_none() {
                    r.asked_share = false;
                    r.refused.clear();
                    r.retried.clear();
                    r.given.clear();
                }
                if r.peer_wait.as_deref().is_some_and(|id| super::song_at(&state) != Some(id)) {
                    self.cancel_peer_request(r);
                }
                if !music.is_some_and(|m| m.account) { r.access = Default::default(); }
                if !music.is_some_and(|m| m.relay) { r.audio.cancel(); }
                if !music.is_some_and(|m| m.ask_peer || m.peer.is_some()) { r.stop_peer_wait(); }
                if music.and_then(|m| m.peer.as_ref()).is_none() { r.peers.clear(); }
                else if r.peer_consent == Some(true) { r.stop_peer_wait(); }
                r.song_ends = left_ms.map(|ms| received + (ms * 1000.0) as i64);
                r.host_heard(received);
            }
            i.let_in()
        };
        self.watch_host();
        let member = Member { id: host.id, name: host.name, kind: crate::remote::DeviceKind::default(), state: Some(state) };
        self.took_rooms(vec![Room { room: "jam".into(), jam: true, members: vec![member] }], Vec::new(), received);
        if !before && self.inner.lock().let_in() {
            // The reads that waited for it go out.
            self.cancel.notify();
        }
        self.shown.changed();
    }

    /// The page the jam's host gives for `read`, asked through the room. It waits for a host not heard yet
    /// (a guest's first pages open before that) or reconnecting, and asks again when the host went before it
    /// answered.
    pub(crate) async fn jam_read(self: &Arc<Self>, read: HostRead) -> NetResult<HostPage> {
        let away = |i: &super::Inner| i.room_jam.as_ref().is_some_and(|r| r.host.is_none() || !i.let_in());
        for _ in 0..3 {
            if let futures_util::future::Either::Left(_) = select(self.tasks.sleep(READ_WAIT), std::pin::pin!(self.given_up(away))).await {
                break;
            }
            if let Some(page) = self.host_page(read.clone()).await {
                return page;
            }
        }
        Err(crate::providers::nowhere("jam host"))
    }

    /// The host's answer to `read`; None when it went before it answered.
    async fn host_page(self: &Arc<Self>, read: HostRead) -> Option<NetResult<HostPage>> {
        let id = self.next_id();
        let (reply, answered) = futures_channel::oneshot::channel();
        {
            let mut i = self.inner.lock();
            let Some(r) = i.room_jam.as_mut() else { return Some(Err(crate::providers::nowhere("jam host"))) };
            let host = r.host?;
            r.pages.retain(|_, p| !p.reply.is_canceled());
            if r.pages.len() >= PENDING_LIMIT {
                return Some(Err(crate::providers::nowhere("free jam read slot")));
            }
            r.pages.insert(id, PendingPage { reply, bytes: Vec::new() });
            self.say_in(r, Some(host), &JamSaid::Read { id, read }, &[]);
        }
        self.expect_answer();
        Some(match select(answered, self.tasks.sleep(READ_WAIT)).await {
            futures_util::future::Either::Left((Ok(PageReply::Single(page)), _)) => Ok(*page),
            futures_util::future::Either::Left((Ok(PageReply::Parts(bytes)), _)) => read_page(&bytes),
            futures_util::future::Either::Left((Err(_), _)) => return None,
            futures_util::future::Either::Right(_) => {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    r.pages.remove(&id);
                }
                Err(NetError::Transport { kind: crate::transport::FailureKind::Timeout, detail: Some("the jam's host did not answer".into()) })
            }
        })
    }

    /// The host has probed its share. A part labeled as a whole song would make
    /// the guest skip the requested offset twice.
    pub(crate) fn jam_whole_from_start(&self) -> bool {
        self.inner.lock().joined().and_then(|h| h.jam.music.as_ref()).is_some_and(|m| m.whole_from_start)
    }

    /// Where this guest streams song `id` of the host's queue from at most `kbps`, the first way that
    /// works and was not refused for it ([`Way`]). Wait for a pending share or consent. Exhausting
    /// all routes skips the song only on this device.
    pub(crate) fn jam_stream(self: &Arc<Self>, id: &str, kbps: u32) -> NetResult<HostSource> {
        let nowhere = || crate::providers::nowhere("way to the jam's song");
        if let Some(r) = self.inner.lock().room_jam.as_mut() {
            r.given.remove(id);
        }
        let Some((music, state)) = self.jam_song(id) else {
            return self.share_or_skip(id).ok_or_else(nowhere);
        };
        for way in self.ways(id, &music, state.as_ref()) {
            if music.unreachable == Some(wire::Unreachable::NoAnswer) && matches!(way, Way::Relay | Way::Account | Way::Peer) {
                self.request_share(&music);
            }
            let source = match &way {
                Way::Account => match self.guest_stream(&music, id, kbps) {
                    account::Stream::Waiting => return Err(NetError::Transport { kind: crate::transport::FailureKind::Interrupted, detail: Some("waiting for Jam guest access".into()) }),
                    account::Stream::Ready(url) => Some(HostSource { url, parts: None }),
                    account::Stream::Unavailable => None,
                },
                Way::Relay => self.peer_source(id, true),
                Way::Peer => {
                    if self.wait_for_peer(&music, id) {
                        self.follow_lead();
                        return Err(NetError::Transport { kind: crate::transport::FailureKind::Interrupted, detail: Some("waiting for P2P permission".into()) });
                    }
                    self.peer_source(id, false)
                }
                Way::Door => music.door.as_ref().and_then(|door| self.through_host(door, id, kbps)),
                Way::Own { profile, alternate } => self.own_stream(&music, profile, *alternate, id, kbps).map(|url| HostSource { url, parts: None }),
                Way::Address(url) => match &state {
                    Some(Shared::Ready { parts, .. }) => Some(HostSource { url: url.clone(), parts: *parts }),
                    _ => None,
                },
                Way::Lookup => music.plugin.as_ref().and_then(|p| self.look_up(&p.id, id, kbps)),
            };
            if let Some(source) = source {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    if r.peer_wait.as_deref() == Some(id) { self.cancel_peer_request(r); }
                    r.given.insert(id.to_string(), way);
                }
                return Ok(source);
            }
        }
        if music.unreachable == Some(wire::Unreachable::NoAnswer) { self.request_share(&music); }
        if coming(&music, state.as_ref()) {
            self.request_share(&music);
            if let Some(source) = self.inner.lock().shared_now(id) {
                return Ok(source);
            }
            self.follow_lead();
            return Err(NetError::Transport { kind: crate::transport::FailureKind::Interrupted, detail: Some("the jam's host has not shared the song yet".into()) });
        }
        self.share_or_skip(id).ok_or_else(nowhere)
    }

    fn request_share(&self, music: &JamMusic) {
        if music.server.is_none() { return }
        let mut i = self.inner.lock();
        let Some(r) = i.room_jam.as_mut().filter(|r| r.inside && !r.asked_share) else { return };
        let Some(host) = r.host else { return };
        r.asked_share = true;
        self.say_in(r, Some(host), &JamSaid::NeedShare, &[]);
    }

    /// Whether the jam's song `id` cannot play here yet and soon can: this guest waits for its address.
    pub(super) fn jam_song_coming(&self, id: &str) -> bool {
        let given = self.inner.lock().room_jam.as_ref().is_some_and(|r| r.given.contains_key(id));
        !given && self.jam_song(id).is_some_and(|(music, state)| {
            {
                let mut i = self.inner.lock();
                if let Some(r) = i.room_jam.as_mut().filter(|r| r.peer_wait.as_deref() == Some(id)) {
                    if !Way::addresses(&music, state.as_ref()).any(|w| r.allows(id, &w)) { return true }
                    self.cancel_peer_request(r);
                }
            }
            if !coming(&music, state.as_ref()) || !self.ways(id, &music, state.as_ref()).is_empty() { return false }
            self.request_share(&music);
            true
        })
    }

    /// The guests' way to the host's music, and what the host said of song `id`'s address.
    fn jam_song(&self, id: &str) -> Option<(JamMusic, Option<Shared>)> {
        let i = self.inner.lock();
        let host = i.joined()?;
        let music = host.jam.music.clone()?;
        let state = share_for(host.state, id).cloned();
        Some((music, state))
    }

    /// The ways song `id` may stream here, in order, those refused for it left out.
    fn ways(&self, id: &str, music: &JamMusic, state: Option<&Shared>) -> Vec<Way> {
        let own = self.own_accounts(music, |p| Some((p.id.clone(), !p.alt_url.is_empty() && p.alt_url != p.url)))
            .into_iter().flat_map(|(profile, second)| {
                let first = Way::Own { profile: profile.clone(), alternate: false };
                std::iter::once(first).chain(second.then_some(Way::Own { profile, alternate: true }))
            });
        let lookup = music.plugin.as_ref().is_some_and(|p| matches!(p.streams.source(false, self.plugin_runs(&p.id)), GuestSource::Lookup | GuestSource::HostAddress { then_lookup: true }));
        let i = self.inner.lock();
        let Some(r) = i.room_jam.as_ref() else { return Vec::new() };
        let gone = r.door.as_ref().is_some_and(|(with, way)| Some(with) == r.door_key.as_ref() && matches!(way, DoorWay::Out));
        let at_door = music.door.is_some() && r.door_key.is_some() && !gone;
        let listening = i.listening() == super::Listening::Playing;
        let account = listening && music.account && !coming(music, state) && !matches!(r.access, account::Access::Unavailable);
        let relay = music.relay && matches!(r.audio, audio::Audio::Guest { .. }) && !coming(music, state) && listening;
        let peer = (music.ask_peer || music.peer.is_some()) && r.peer_consent != Some(false) && !coming(music, state) && listening;
        // A server stream costs the host no upload. Retain the local-first behavior of LAN-only clients.
        let local_first = at_door && !music.relay && !music.ask_peer && music.peer.is_none() && !music.account;
        local_first.then_some(Way::Door).into_iter().chain(own).chain(Way::addresses(music, state))
            .chain(lookup.then_some(Way::Lookup)).chain((at_door && !local_first).then_some(Way::Door))
            .chain(relay.then_some(Way::Relay)).chain(account.then_some(Way::Account)).chain(peer.then_some(Way::Peer)).filter(|way| r.allows(id, way)).collect()
    }

    /// A timeout can be temporary. Leave the last route available for normal loader retries.
    pub(crate) fn address_unavailable(&self, id: &str) -> bool {
        let Some((music, state)) = self.jam_song(id) else { return false };
        let ways = self.ways(id, &music, state.as_ref());
        let mut i = self.inner.lock();
        // A listener can prefetch beyond the host's current and next tracks.
        // Leave that sequence eligible when the host catches up.
        if i.waiting_for_host_audio(id) { return false }
        let Some(r) = i.room_jam.as_mut() else { return false };
        let Some(given) = r.given.get(id) else { return false };
        if !coming(&music, state.as_ref()) {
            let other = |way: &Way| way != given && r.allows(id, way);
            if !ways.iter().any(other) { return false }
            // Let the loader retry a transient failure once before asking either person for consent.
            if (r.peer_consent != Some(true) || music.peer.is_none()) && !ways.iter().any(|w| *w != Way::Peer && other(w))
                && r.retried.insert(id.to_owned()) { return false }
        }
        let way = r.given.remove(id).expect("just checked");
        r.refused.entry(id.to_string()).or_default().insert(way)
    }

    /// The source song `id` was last given by refused it here: true when another way is left to try;
    /// with none left, the song is skipped.
    pub(crate) fn address_refused(self: &Arc<Self>, id: &str) -> bool {
        let newly = {
            let mut i = self.inner.lock();
            if i.waiting_for_host_audio(id) { return false }
            let Some(r) = i.room_jam.as_mut() else { return false };
            r.given.remove(id).is_some_and(|way| r.refused.entry(id.to_string()).or_default().insert(way))
        };
        let left = self.jam_song(id).is_some_and(|(music, state)| !self.ways(id, &music, state.as_ref()).is_empty()) || self.jam_song_coming(id);
        // Never given an address, it was no server that refused.
        let left = left || newly && self.share_or_skip(id).is_some();
        newly && left
    }

    /// Whether plugin `id` runs on this device.
    pub(super) fn plugin_runs(&self, id: &str) -> bool {
        self.client.core.kinds.read().provider(&ServerKind::Plugin { id: id.to_string() }).is_some()
    }

    /// Song `id` looked up by this device's own copy of plugin `plugin`, signed out.
    fn look_up(&self, plugin: &str, id: &str, kbps: u32) -> Option<HostSource> {
        let provider = self.client.core.kinds.read().provider(&ServerKind::Plugin { id: plugin.to_string() })?;
        let address = provider.stream(&self.client, id.to_string(), crate::stream::StreamQuality { bit_rate: kbps, format: String::new() }).url;
        let resolver = provider.resolver(&self.client)?;
        let url = resolver.resolve(&address)?.inspect_err(|e| crate::alog::info(&format!("remote: the plugin here could not look the jam's song up: {e}"))).ok()?;
        let parts = resolver.parts(&address).map(|p| wire::SourceParts { len: p.len, most: p.most });
        Some(HostSource { url, parts })
    }

    /// Song `id` streamed through the host's device, when this device is on its network: joined at its
    /// door once, each song asked for there (blocking, on a loader's thread).
    #[cfg(not(target_arch = "wasm32"))]
    fn through_host(&self, door: &wire::JamDoor, id: &str, kbps: u32) -> Option<HostSource> {
        use crate::transport::block_on;
        let (with, nonce, known) = {
            let mut i = self.inner.lock();
            let r = i.room_jam.as_mut()?;
            let with = r.door_key.clone()?;
            if r.door_nonce.is_none() {
                r.door_nonce = nori_remote::lan::new_secret().ok();
            }
            let nonce = r.door_nonce.clone()?;
            let known = r.door.clone().filter(|(joined, _)| *joined == with).map(|(_, way)| way);
            (with, nonce, known)
        };
        let way = match known {
            Some(way) => way,
            None => {
                let way = self.join_door(door, &with, &nonce);
                let mut i = self.inner.lock();
                let r = i.room_jam.as_mut().filter(|r| r.door_key.as_ref() == Some(&with))?;
                r.door = Some((with.clone(), way.clone()));
                way
            }
        };
        let DoorWay::In { base, key } = way else { return None };
        let wall = self.tasks.unix_ms();
        let ask = nori_remote::lan::target("noriRemote.source", &[("id".into(), id.into()), ("kbps".into(), kbps.to_string())]);
        let answer = block_on(self.client.transport.get(format!("{base}{}", nori_remote::lan::signed(&key, "GET", &ask, b"", wall)), SOURCE_WAIT_MS));
        let source = match answer {
            Ok(r) if (200..300).contains(&r.status) => nori_remote::lan::read_body::<HostSource>(&r.body).ok()?,
            Ok(_) => return None,
            // Gone from its network: the other ways from now on.
            Err(_) => {
                if let Some(r) = self.inner.lock().room_jam.as_mut() {
                    r.door = Some((with, DoorWay::Out));
                }
                return None;
            }
        };
        // Bytes the host's device serves are at its door, each ask signed.
        let url = match source.url.starts_with('/') {
            true => format!("{base}{}", nori_remote::lan::signed(&key, "GET", &source.url, b"", wall)),
            false => source.url,
        };
        Some(HostSource { url, ..source })
    }

    /// A browser reaches no door.
    #[cfg(target_arch = "wasm32")]
    fn through_host(&self, _: &wire::JamDoor, _: &str, _: u32) -> Option<HostSource> {
        None
    }

    /// Joins the host's door with `with` at the first of its addresses on this device's networks that
    /// answers.
    #[cfg(not(target_arch = "wasm32"))]
    fn join_door(&self, door: &wire::JamDoor, with: &str, nonce: &str) -> DoorWay {
        use nori_remote::lan;
        let nets = super::own_nets();
        let addresses = door.addresses.iter().filter_map(|a| a.strip_prefix("http://")?.parse().ok());
        let mut interfaces = None;
        let doors = lan::door_order(addresses, &nets);
        let join = lan::target("noriRemote.join", &[("name".into(), self.me.name.clone()), ("member".into(), self.id.clone()), ("nonce".into(), nonce.into())]);
        let key = lan::member_secret(with, nonce);
        for address in doors {
            let local = nets.iter().any(|n| n.holds(address.ip()));
            if !local && !tunnel_route(address, interfaces.get_or_insert_with(|| if_addrs::get_if_addrs().unwrap_or_default())) {
                continue;
            }
            let target = lan::signed(with, "GET", &join, b"", self.tasks.unix_ms());
            let base = format!("http://{address}");
            if let Ok(r) = crate::transport::block_on(self.client.transport.get(format!("{base}{target}"), JOIN_WAIT_MS)) {
                if (200..300).contains(&r.status) && lan::joined(&key, &target, &r.body) {
                    return DoorWay::In { base, key };
                }
            }
        }
        DoorWay::Out
    }

    /// Only match a local profile's own server. The host never supplies a destination for credentials.
    fn own_accounts<T>(&self, music: &JamMusic, mut select: impl FnMut(&crate::settings::SavedServer) -> Option<T>) -> Vec<T> {
        let kind = if music.jellyfin.is_some() { ServerKind::Jellyfin } else { ServerKind::Subsonic };
        let Some(server) = music.jellyfin.as_deref().or(music.server.as_deref()).and_then(server_base) else { return Vec::new() };
        let alternate = music.alternate.as_deref().and_then(server_base);
        let matches = |url: &str| server_base(url).is_some_and(|own| own == server || Some(&own) == alternate.as_ref());
        self.client.core.session.settings.prefs(|p| {
            p.servers.iter().filter(|s| s.kind == kind && !s.url.is_empty() && (!s.user.is_empty() || !s.api_key.is_empty())
                && !nori_remote::is_guest_key(&s.api_key) && (matches(&s.url) || matches(&s.alt_url))).filter_map(&mut select).collect()
        })
    }

    fn own_stream(&self, music: &JamMusic, profile: &str, alternate: bool, id: &str, kbps: u32) -> Option<String> {
        self.own_accounts(music, |p| {
            if p.id != profile { return None }
            if p.kind == ServerKind::Jellyfin {
                return crate::providers::jellyfin::own_stream_at(p, id, kbps, alternate);
            }
            let second;
            let saved = if alternate {
                second = crate::settings::SavedServer { url: server_base(&p.alt_url)?, ..p.clone() };
                &second
            } else { p };
            Some(crate::providers::subsonic::own_stream_url(saved, id.to_string(), kbps))
        }).into_iter().next()
    }

    /// Where this guest reads cover `id` of the host's without the host, best first: with its own account on
    /// that server, then as the share publishes the cover of a song of the queue. Every other cover, and one
    /// none of these gives, the host sends through the jam's room.
    pub(crate) fn cover_addresses(&self, id: &str) -> Vec<String> {
        let key = crate::ItemKey::from_text(id);
        let (music, public, queued) = {
            let i = self.inner.lock();
            let Some(host) = i.joined() else { return Vec::new() };
            let Some(music) = host.jam.music.clone() else { return Vec::new() };
            let queued: Vec<u32> = host.state.entries.iter().filter(|e| e.cover_art.as_deref().is_some_and(|c| crate::ItemKey::from_text(c) == key)).map(|e| e.index).collect();
            let public = music.shared.iter().find_map(|s| match &s.state {
                Shared::Ready { cover: Some(url), .. } if queued.contains(&s.index) => Some(url.clone()),
                _ => None,
            });
            (music, public, !queued.is_empty())
        };
        // The player shows a song of the queue large; what is only browsed is a list's row.
        let size = if queued { crate::covers::FULL } else { crate::covers::ROW };
        // A cover of a group's other member is not on this server.
        let own = if key.source.is_none() && music.jellyfin.is_none() { self.own_accounts(&music, |p| Some(crate::providers::subsonic::own_cover_url(p, &key.id, size))) } else { Vec::new() };
        let second = public.as_deref().and_then(|url| share_at(url, music.server.as_deref()?, &server_base(music.alternate.as_deref()?)?));
        let mut all: Vec<String> = own.into_iter().chain(public).chain(second).collect();
        let i = self.inner.lock();
        let Some(r) = i.room_jam.as_ref() else { return Vec::new() };
        all.retain(|url| origin(url).is_some_and(|o| !r.coverless.contains(&o)));
        all
    }

    /// The server of cover address `url` did not answer: it is not tried again until the network changes.
    pub(crate) fn cover_unreachable(&self, url: &str) {
        if let (Some(origin), Some(r)) = (origin(url), self.inner.lock().room_jam.as_mut()) {
            r.coverless.insert(origin);
        }
    }

    /// A share can arrive while a door or plugin is answering. Check under the same lock
    /// that marks the song unplayable so the guest never misses the new address.
    fn share_or_skip(self: &Arc<Self>, id: &str) -> Option<HostSource> {
        {
            let mut i = self.inner.lock();
            if let Some(source) = i.shared_now(id) {
                return Some(source);
            }
            i.unplayable.insert(id.to_string());
        }
        self.follow_lead();
        self.shown.changed();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Deaf;

    impl JamRoom for Deaf {
        fn heard(&self, _: JamHeard) {}
    }

    #[test]
    fn only_a_share_moves_between_clean_server_bases() {
        for unsafe_base in ["https://user:secret@example.com", "https://host/path?apiKey=k", "https://host/#private", "file:///tmp", "https://bad\\@evil", ""] {
            assert!(server_base(unsafe_base).is_none());
        }
        let local = "http://nas/music";
        let public = "https://example.net/navi";
        assert_eq!(share_at("http://nas/music/share/a%2Fb?sig=A%2B", local, public).unwrap(), "https://example.net/navi/share/a%2Fb?sig=A%2B");
        assert!(share_at("http://nas/music/rest/stream?apiKey=x", local, public).is_none());
        assert!(share_at("http://nas/music2/share/x", local, public).is_none());
    }

    #[test]
    fn refusing_a_stream_only_blocks_that_address() {
        let guest = super::super::tests::guest();
        guest.inner.lock().room_jam = Some(RoomJam::new(JamSeal::hosting(), Arc::new(Deaf)));
        let publish = |current: &str| {
            let entries = (0..2).map(|index| wire::Entry { index, id: "s1".into(), ..Default::default() }).collect();
            let shared = [current, "next"].into_iter().enumerate().map(|(index, url)| SharedSong {
                index: index as u32, state: Shared::Ready { url: url.into(), cover: None, parts: None },
            }).collect();
            let music = Some(JamMusic { shared, ..Default::default() });
            let jam = Some(wire::JamState { music, ..Default::default() });
            let state = Some(DeviceState { index: Some(0), entries, jam, ..Default::default() });
            let members = vec![Member { state, ..Default::default() }];
            guest.took_rooms(vec![Room { room: "jam".into(), jam: true, members }], vec![], 0);
        };
        publish("first");
        assert_eq!(guest.jam_stream("s1", 0).unwrap().url, "first");
        assert!(!guest.address_refused("s1"));
        publish("first");
        assert_eq!(guest.jam_view().unwrap().unplayable, ["s1"], "the next copy has its own address");
        assert!(guest.jam_stream("s1", 0).is_err());

        publish("second");
        assert_eq!(guest.jam_stream("s1", 0).unwrap().url, "second");
        publish("replacement");
        assert!(guest.address_refused("s1"), "the old address failed after its replacement arrived");
        assert_eq!(guest.jam_stream("s1", 0).unwrap().url, "replacement");
        guest.stop();
    }

    /// `remote` hosts a jam it offered to "desk", which has the generation after the next.
    fn offers(remote: &Arc<Remote>, refused: bool) {
        let seal = JamSeal::hosting();
        let mut hosted = Hosted::new(nori_remote::jam::Jam::new(seal.room().as_str().into(), "invite".into(), remote.id.clone(), "Test".into()), "link".into());
        (hosted.offered_as, hosted.offered) = (2, Some(super::super::Offer { actions: Vec::new(), to: "desk".into(), command: 7, until: i64::MAX, followed: false, refused, resume: false, receipt: "taken".into() }));
        let mut i = remote.inner.lock();
        i.room_jam = Some(RoomJam::new(seal, Arc::new(Deaf)));
        i.host = Some(Box::new(hosted));
    }

    #[test]
    fn delayed_controls_cannot_touch_a_new_jam_on_the_same_device() {
        let remote = super::super::tests::computer();
        offers(&remote, false);
        let controller = super::super::tests::computer();
        {
            let mut i = controller.inner.lock();
            let state = remote.state_now(&remote.inner.lock());
            i.devices.group = vec![Member { id: "desk".into(), state: Some(state), ..Default::default() }];
            i.routes.insert("desk".into(), "paired".into());
            i.active.set_mirror(Some(super::super::Mirrored::new("desk".into(), 0)));
        }
        controller.clone().jam_auto_accept(true);
        controller.clone().jam_act(Op::Decide { request: 1, accept: true });
        controller.clone().jam_close();
        offers(&remote, false);
        remote.inner.lock().host.as_deref_mut().unwrap().offered = None;
        let delayed = std::mem::take(&mut controller.inner.lock().unanswered);
        assert_eq!(delayed.len(), 3);
        for action in delayed {
            assert_eq!(remote.carry_out(&Via::Group, "phone", action.id, *action.op, action.jam.as_deref()), Err(Refusal::Stale));
        }
        assert!(!remote.jam_view().unwrap().auto_accept);
        controller.stop();
        remote.stop();
    }

    /// The other device's word that it hosts the jam and the offer lapsing at one moment: this one either
    /// keeps the jam and claims it, or lets it go without a claim. Both, and nobody hosts it.
    #[test]
    fn a_host_never_claims_the_jam_it_lets_go() {
        let remote = super::super::tests::computer();
        for _ in 0..200 {
            offers(&remote, true);
            let held = remote.inner.lock();
            let claimed = std::thread::scope(|s| {
                s.spawn(|| remote.other_host((2 << 48) + 1));
                let lapses = s.spawn(|| remote.offer_failed());
                std::thread::yield_now();
                drop(held);
                lapses.join().unwrap()
            });
            assert_eq!(remote.inner.lock().host.is_some(), claimed);
        }
        remote.stop();
    }

    /// Out of the jam's room, a host lets its jam go only for the device's receipt: that it hosts some jam
    /// is no answer.
    #[test]
    fn only_a_receipt_answers_an_offer_out_of_the_room() {
        let remote = super::super::tests::computer();
        offers(&remote, false);
        let shows = |taken: Option<&str>| {
            let desk = wire::JamDesk { taken: taken.map(str::to_string), ..Default::default() };
            let state = DeviceState { jam: Some(wire::JamState { desk: Some(desk), ..Default::default() }), ..Default::default() };
            remote.inner.lock().devices.group = vec![Member { id: "desk".into(), state: Some(state), ..Default::default() }];
            remote.jam_taken_unheard();
            remote.inner.lock().host.is_none()
        };
        assert!(!shows(None), "a jam of its own");
        assert!(!shows(Some("another")), "a jam from another offer");
        assert!(shows(Some("taken")));
        remote.stop();
    }

    #[test]
    fn a_word_named_to_one_guest_is_sealed_to_no_other_on_its_number() {
        let seal = JamSeal::hosting();
        let dee = JamSeal::joining(&seal.key_text(), &seal.host_text()).unwrap();
        let mut r = RoomJam::new(seal, Arc::new(Deaf));
        (r.inside, r.me) = (true, Some(0));
        r.guests.insert(1, InRoom { uploads: 0, needs_peer: false, account_pending: false, requests_share: true, member: Member { id: "dee".into(), ..Default::default() }, lock: GuestLock::from_text(&dee.lock_text()).unwrap() });
        let page = |to: &str| JamSaid::Page { to: to.into(), id: 3, page: None };
        assert!(r.sealed(Some(1), &page("gus"), &[], None).is_none(), "Gus's page, on the number Dee has now");
        let sealed = r.sealed(Some(1), &page("dee"), &[], None).expect("Dee's page");
        assert_eq!(jam_message(&dee.open(&sealed).unwrap().0), Some((page("dee"), &[][..])));
        let part = |to: &str| JamSaid::PagePart { to: to.into(), id: 3, offset: 0, last: false };
        assert!(r.sealed(Some(1), &part("gus"), b"private", None).is_none());
        let tail = vec![0xff; PAGE_PART];
        let sealed = r.sealed(Some(1), &part("dee"), &tail, None).unwrap();
        assert!(sealed.len() <= nori_sync::JAM_MOST);
        let other = JamSeal::joining(&r.seal.key_text(), &r.seal.host_text()).unwrap();
        assert!(other.open(&sealed).is_none());
        assert_eq!(jam_message(&dee.open(&sealed).unwrap().0), Some((part("dee"), tail.as_slice())));
    }

    #[test]
    fn jam_messages_only_accept_the_expected_tail() {
        let said = JamSaid::Command { id: u64::MAX, op: Box::new(Op::Pause), at: None };
        let mut plain = write_message(&said, &[]).unwrap();
        for end in 0..plain.len() {
            assert!(jam_message(&plain[..end]).is_none());
        }
        assert_eq!(jam_message(&plain), Some((said, &[][..])));
        for marker in 0..=u8::MAX {
            plain.push(marker);
            assert!(jam_message(&plain).is_none(), "trailing marker {marker}");
            plain.pop();
        }
        for (said, needed) in [
            (JamSaid::Members { epoch: 2 }, true),
            (JamSaid::PagePart { to: "dee".into(), id: 1, offset: 0, last: true }, true),
            (JamSaid::PeerOffer { id: 1 }, true),
            (JamSaid::Audio { to: "dee".into(), id: 1 }, false),
            (JamSaid::Account { to: "dee".into() }, false),
        ] {
            let bare = write_message(&said, &[]).unwrap();
            assert_eq!(jam_message(&bare), (!needed).then(|| (said.clone(), &[][..])));
            let tail = [0, 0xff, 0xc1];
            let mut plain = write_message(&said, &tail).unwrap();
            assert_eq!(jam_message(&plain), Some((said, tail.as_slice())));
            assert!(jam_message(&plain[..plain.len() - 1]).is_none());
            plain.push(0);
            assert!(jam_message(&plain).is_none());
        }
    }

    #[test]
    fn a_reassembled_page_must_be_one_complete_message() {
        let page = HostPage::Songs { songs: vec![Song { id: "s1".into(), title: "音".repeat(PAGE_PART / 3), ..Default::default() }] };
        let mut bytes = rmp_serde::to_vec_named(&page).unwrap();
        assert!(bytes.len() > PAGE_PART);
        assert_eq!(read_page(&bytes).unwrap(), page);
        assert!(read_page(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(0);
        assert!(read_page(&bytes).is_err());
    }

    #[test]
    fn a_guest_opens_only_a_packed_state_sealed_with_its_key() {
        let key = JamEpoch::default();
        let state = DeviceState { seq: 4, playing: true, index: Some(1), len: 2, entries: vec![wire::Entry { index: 1, turn: 1, id: "s2".into(), title: "Two".into(), ..Default::default() }], ..Default::default() };
        let packed = nori_sync::pack_state(&state).unwrap();
        let json = serde_json::to_vec(&state).unwrap();
        let sealed = key.seal(&packed);
        assert_eq!(open_state(&key, &sealed), Some(state));
        assert_eq!(open_state(&key, &key.seal(&json)), None, "JSON");
        assert_eq!(open_state(&JamEpoch::default(), &sealed), None, "another epoch's key");
    }

    #[test]
    fn page_fragments_are_contiguous_and_bounded() {
        let (reply, _wait) = futures_channel::oneshot::channel();
        let mut page = PendingPage { reply, bytes: Vec::new() };
        assert!(!page.append(u32::MAX, b"x"));
        assert!(!page.append(0, &[]));
        assert!(page.append(0, b"one"));
        assert!(!page.append(0, b"one"));
        assert!(!page.append(4, b"gap"));
        assert!(page.append(3, b"two"));
        assert_eq!(page.bytes, b"onetwo");
        page.bytes.resize(PAGE_LIMIT, 0);
        assert!(!page.append(PAGE_LIMIT as u32, b"x"));
    }
}
