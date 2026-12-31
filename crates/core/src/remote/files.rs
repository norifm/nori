//! A paired computer's indexed music, of the profile open there or of another of its own (shelves.rs).
//! Only the serving device advertises a door. Paired devices prefer a direct route and can ask for catalog pages
//! through encrypted sync. Audio always requires a direct route.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::future::{select, Either};
use nori_remote::wire::{CatalogSelection, GroupSaid, HostPage, HostRead, HostWrite};
use nori_sync::{pack_message, unpack_message};
use nori_time::Duration;
use serde::{Deserialize, Serialize};

use super::{Inner, Out, Remote, lan};
use crate::client::{Client, NetResult};
use crate::providers::{local::{Files, FoundFile, MediaSource, MusicPlace, SongFile}, nowhere};
use crate::transport::{Exchange, NetError, block_on};

const BLOCK: u64 = 256 * 1024;
const MAX_PAGE: usize = 4 << 20;
// Requests and selected pages can be split or rerouted. An old single page can reach 4 MiB.
const MAX_PACKED: usize = 1 << 20;

#[derive(Serialize, Deserialize)]
struct Request {
    #[serde(default)]
    reader: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member: Option<String>,
    ask: Ask,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    select: Option<CatalogSelection>,
}

struct LibraryDoor {
    device: String,
    address: std::net::SocketAddr,
}

#[derive(Serialize, Deserialize)]
enum Ask {
    Page(HostRead),
    Audio { id: String, from: u64 },
    /// Answered with Written, PlaylistChanged for a stale position or null when refused.
    Write(HostWrite),
}

#[cfg(not(target_arch = "wasm32"))]
const MAX_CATALOG: usize = 512 << 10;
const MAX_PENDING: usize = 16;

/// Keep the normal page full. Long tags can exceed the byte limit before the row limit:
/// retry locally with a smaller page. Never drop a song.
#[cfg(not(target_arch = "wasm32"))]
async fn catalog_reply<T>(owner: &Arc<Client>, read: HostRead, selection: Option<CatalogSelection>, fits: impl Fn(HostPage) -> Option<T>) -> Option<T> {
    let paged = selection.is_some();
    let mut limit = match selection {
        Some(CatalogSelection::Overview(_)) => 2 * crate::overview::OVERVIEW_SHELF,
        Some(CatalogSelection::Entries { order: Some(_), .. }) => crate::overview::OVERVIEW_SHELF,
        // Small index records fit many more to a frame than a song with all its tags.
        Some(CatalogSelection::Entries { .. }) if matches!(read, HostRead::Artists | HostRead::Genres | HostRead::Playlists) => 2048,
        _ => crate::providers::FAVORITES_PAGE as usize,
    };
    loop {
        let page = crate::providers::hosted::answer_catalog(owner, read.clone(), selection.clone(), limit).await.ok()?;
        let answer = fits(page);
        if answer.is_some() || !paged || limit == 1 { return answer }
        limit /= 2;
    }
}

#[derive(Default)]
pub(super) struct Catalogs {
    pub(super) offered: Vec<Option<String>>,
    owners: HashMap<String, Vec<Option<String>>>,
    /// The remote and the doors of each owner that has another profile open, by its group id: it is not
    /// among the devices heard, whose states name theirs.
    doors: HashMap<String, (String, Vec<String>)>,
    pending: HashMap<(String, u64), futures_channel::oneshot::Sender<Option<Box<HostPage>>>>,
    #[cfg(not(target_arch = "wasm32"))]
    serving: std::collections::HashSet<(String, u64)>,
}

impl Catalogs {
    /// With the relay down, a reader still has to know which computer holds each group source.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn at_door(&self, mut state: nori_remote::wire::DeviceState) -> nori_remote::wire::DeviceState {
        if !state.library.is_empty() {
            state.library_sources = self.offered.iter().flatten().cloned().collect();
        }
        state
    }

    pub(super) fn announce(&mut self, device: &str, catalogs: Vec<Option<String>>) -> Vec<Option<String>> {
        if catalogs.is_empty() {
            self.owners.remove(device);
            self.pending.retain(|(owner, _), _| owner != device);
            return Vec::new();
        }
        let added = catalogs.iter().filter(|source| self.owner(source).is_none()).cloned().collect();
        self.owners.insert(device.to_owned(), catalogs);
        added
    }

    /// The remote and doors of owner `device` while it has another profile open; none for one that has this
    /// one.
    pub(super) fn reached_at(&mut self, device: &str, id: String, doors: Vec<String>) {
        if doors.is_empty() {
            self.doors.remove(device);
        } else {
            self.doors.insert(device.to_owned(), (id, doors));
        }
    }

    pub(super) fn left(&mut self, device: &str) {
        self.owners.remove(device);
        self.doors.remove(device);
        self.pending.retain(|(owner, _), _| owner != device);
        #[cfg(not(target_arch = "wasm32"))]
        self.serving.retain(|(reader, _)| reader != device);
    }

    pub(super) fn disconnected(&mut self) {
        self.owners.clear();
        self.doors.clear();
        self.pending.clear();
        #[cfg(not(target_arch = "wasm32"))]
        self.serving.clear();
    }

    pub(super) fn owner(&self, member: &Option<String>) -> Option<&String> {
        self.owners.iter().find(|(_, members)| members.contains(member)).map(|(device, _)| device)
    }

    pub(super) fn answer(&mut self, device: String, id: u64, page: Option<Box<HostPage>>) {
        if let Some(reply) = self.pending.remove(&(device, id)) {
            let _ = reply.send(page);
        }
    }
}

impl Inner {
    // A relayed read means this peer could not use the direct route. A previous
    // Wi-Fi read must no longer authorize an audio transfer in either direction.
    fn lost_file_route(&mut self, peer: &str, member: &Option<String>) {
        self.file_routes.retain(|(id, source), _| source != member || self.routes.get(id).is_none_or(|d| d != peer));
    }
}

impl Remote {
    /// A library can change while its owner is away. Keep the pages to paint immediately,
    /// but check them on their next use. No background scan, disk write or request.
    pub(super) fn catalogs_returned(&self, sources: &[Option<String>]) {
        if sources.is_empty() { return }
        if sources.contains(&None) {
            self.client.core.recheck_files();
        } else {
            for (local, shared) in self.file_members() {
                if sources.contains(&Some(shared)) {
                    if let Some(client) = self.client.core.source(&local) {
                        client.core.recheck_files();
                    }
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn offered_catalogs(&self) -> Vec<Option<String>> {
        if self.file_owner(None).is_some() && self.group.as_ref().is_some_and(|g| g.lan_secret(&self.profile).is_some()) {
            return vec![None];
        }
        self.file_members().into_iter().filter(|(local, _)| self.client.core.still_has(local)
            && self.client.core.source(local).is_some_and(|c| !c.core.provider.read().hosted))
            .map(|(_, shared)| Some(shared)).collect()
    }

    /// Whether this device serves library `member` of `asked`, another profile than the open one when named.
    #[cfg(not(target_arch = "wasm32"))]
    fn offers(&self, i: &Inner, asked: &Option<String>, member: &Option<String>) -> bool {
        i.serving && !i.stopped && (asked.is_some() || i.catalogs.offered.contains(member))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn owner_of(self: &Arc<Self>, asked: &Option<String>, member: &Option<String>) -> Option<Arc<Client>> {
        match asked {
            Some(profile) => self.beside_owner(profile, member),
            None => self.file_owner(member.as_deref()),
        }
    }

    /// Says `said` to device `to`, which has `asked` or the open profile open.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_reader(&self, asked: Option<String>, to: String, said: GroupSaid) {
        self.out(match asked {
            Some(profile) => Out::Beside { profile, to, said: Box::new(said) },
            None => Out::Group { to: Some(to), said: Box::new(said) },
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn serve_catalog(self: &Arc<Self>, asked: Option<String>, device: String, id: u64, member: Option<String>, read: HostRead, select: Option<CatalogSelection>) {
        // Only this profile's owned, indexed sources can answer. A hosted profile must
        // never forward a request back to another device or a music server.
        if asked.is_none() && self.file_owner(member.as_deref()).is_none() { return }
        let request = (device.clone(), id);
        {
            let mut i = self.inner.lock();
            if !self.offers(&i, &asked, &member) || i.catalogs.serving.len() >= MAX_PENDING
                || !i.catalogs.serving.insert(request.clone()) {
                return;
            }
            i.lost_file_route(&device, &member);
        }
        let me = self.clone();
        self.spawn(async move {
            let selected = select.is_some();
            let page = match me.owner_of(&asked, &member) {
                Some(owner) => {
                    me.beside_scanned(&owner).await;
                    catalog_reply(&owner, read, select, |p| {
                        (serde_json::to_vec(&p).ok()?.len() <= MAX_CATALOG).then(|| Box::new(p))
                    }).await
                }
                None => None,
            };
            let mut i = me.inner.lock();
            if i.catalogs.serving.remove(&request) && me.offers(&i, &asked, &member) {
                match page {
                    Some(page) if selected => me.out(Out::Catalog { profile: asked, to: device, id, page }),
                    page => me.answer_reader(asked, device, GroupSaid::CatalogPage { id, page }),
                }
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn serve_catalog(&self, _: Option<String>, _: String, _: u64, _: Option<String>, _: HostRead, _: Option<CatalogSelection>) {}

    /// A paired device's change in a library this device holds, through the group room: taken as one made
    /// here, then answered.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn serve_write(self: &Arc<Self>, asked: Option<String>, device: String, id: u64, member: Option<String>, write: HostWrite) {
        if !self.offers(&self.inner.lock(), &asked, &member) {
            return;
        }
        let me = self.clone();
        self.spawn(async move {
            let Some(owner) = me.owner_of(&asked, &member) else { return };
            let page = me.take_write(&owner, write).await.map(Box::new);
            let i = me.inner.lock();
            if i.serving && !i.stopped {
                me.answer_reader(asked, device, GroupSaid::CatalogPage { id, page });
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn serve_write(&self, _: Option<String>, _: String, _: u64, _: Option<String>, _: HostWrite) {}

    /// Apply the change once and return the same acknowledgment over the door and the relay.
    #[cfg(not(target_arch = "wasm32"))]
    async fn take_write(&self, owner: &Arc<Client>, write: HostWrite) -> Option<HostPage> {
        let star = matches!(write, HostWrite::Star { .. });
        match crate::providers::hosted::answer_write(owner, write).await {
            Ok(()) => {
                if star {
                    self.shown.marks_changed();
                }
                Some(HostPage::Written)
            }
            Err(NetError::PlaylistChanged) => Some(HostPage::PlaylistChanged),
            Err(e) => {
                crate::alog::info(&format!("remote: a paired device's change was refused: {e}"));
                None
            }
        }
    }

    async fn relay_page(&self, member: Option<String>, read: HostRead, selection: Option<CatalogSelection>) -> Option<HostPage> {
        let owner = self.inner.lock().catalogs.owner(&member)?.clone();
        let ask = |id, member| GroupSaid::CatalogRead { id, member, read: read.clone(), select: selection.clone() };
        // A read can fill either socket's allowance. Wait outside the reply timeout
        // and keep the same offsets. Never replay a write or wait on a departed owner.
        let mut pause = None;
        for _ in 0..3 {
            let local = selection.as_ref().and_then(|_| self.group.as_ref()?.page_wait_ms());
            if let Some(ms) = pause.max(local) {
                let left = self.library_ready.until(|| {
                    let i = self.inner.lock();
                    i.stopped || i.catalogs.owner(&member) != Some(&owner)
                });
                let delay = self.tasks.sleep(Duration::from_millis(ms as u64));
                if let Either::Left(_) = select(Box::pin(left), delay).await { return None }
            }
            match self.relay_ask(member.clone(), true, ask).await? {
                HostPage::Wait { ms } if selection.is_some() && (1..=62_000).contains(&ms) => pause = Some(ms),
                HostPage::Wait { .. } => return None,
                page => return Some(page),
            }
        }
        None
    }

    /// Asks the device that holds `member`'s library through the group room, `again` once after three
    /// seconds without an answer.
    async fn relay_ask(&self, member: Option<String>, again: bool, said: impl Fn(u64, Option<String>) -> GroupSaid) -> Option<HostPage> {
        let (reply, answered) = futures_channel::oneshot::channel();
        let (device, id) = {
            let mut i = self.inner.lock();
            let device = i.catalogs.owner(&member)?.clone();
            i.lost_file_route(&device, &member);
            i.catalogs.pending.retain(|_, p| !p.is_canceled());
            if i.stopped || i.catalogs.pending.len() >= MAX_PENDING { return None }
            let id = i.next_id();
            i.catalogs.pending.insert((device.clone(), id), reply);
            (device, id)
        };
        let ask = || self.out(Out::Group { to: Some(device.clone()), said: Box::new(said(id, member.clone())) });
        ask();
        // One retry of the same read. A late first answer still wins, and a
        // disconnect drops the sender rather than replaying into another room.
        let answered = match select(answered, self.tasks.sleep(Duration::from_secs(if again { 3 } else { 8 }))).await {
            Either::Left((page, _)) => return page.ok()?.map(|p| *p),
            Either::Right((_, pending)) if again => pending,
            Either::Right(_) => {
                self.inner.lock().catalogs.pending.remove(&(device, id));
                return None;
            }
        };
        ask();
        match select(answered, self.tasks.sleep(Duration::from_secs(5))).await {
            Either::Left((Ok(Some(page)), _)) => Some(*page),
            _ => {
                self.inner.lock().catalogs.pending.remove(&(device, id));
                None
            }
        }
    }

    fn file_members(&self) -> Vec<(String, String)> {
        let Some(group) = &self.group else { return Vec::new() };
        let members = self.client.core.others().into_iter()
            .filter(|(_, c)| c.core.kind() == crate::settings::ServerKind::Local)
            .map(|(id, _)| id);
        group.remote_sources(&self.profile, members)
    }

    fn file_member(&self, client: &Client) -> Option<String> {
        self.file_members().into_iter().find(|(id, _)| *id == client.core.id).map(|(_, shared)| shared)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn file_owner(&self, member: Option<&str>) -> Option<Arc<Client>> {
        let client = match member {
            None => self.client.clone(),
            Some(shared) => {
                let (local, _) = self.file_members().into_iter().find(|(_, id)| id == shared)?;
                if !self.client.core.still_has(&local) { return None }
                self.client.core.source(&local)?
            }
        };
        client.core.owns_local_files().then_some(client)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn owns_files(&self) -> bool {
        self.group.as_ref().is_some_and(|g| g.lan_secret(&self.profile).is_some())
            && (self.file_owner(None).is_some() || self.file_members().iter().any(|(_, id)| self.file_owner(Some(id)).is_some()))
    }

    /// The keys a read at the door may be sealed with: the open profile's, and those of the other profiles
    /// whose libraries are here, named.
    #[cfg(not(target_arch = "wasm32"))]
    fn library_keys(&self) -> Vec<(Option<String>, nori_sync::LibraryKey)> {
        let Some(group) = &self.group else { return Vec::new() };
        let open = self.owns_files().then(|| group.library_key(&self.profile)).flatten().map(|key| (None, key));
        open.into_iter().chain(self.beside().into_iter().filter_map(|b| Some((Some(b.profile.clone()), group.library_access(&b.profile)?.1)))).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn share_files(self: &Arc<Self>, door: &lan::Door) {
        let weak = Arc::downgrade(self);
        // A platform HTTP client may resend a POST internally. Keep only the recent write
        // acknowledgments for this door. The same deliberate edit gets a fresh request id.
        let writes = parking_lot::Mutex::new(std::collections::VecDeque::<([u8; 24], Vec<u8>)>::new());
        door.library(move |body| {
            let host = weak.upgrade()?;
            if !host.inner.lock().serving { return None }
            let request = STANDARD.decode(body).ok()?;
            let reply = host.library_keys().into_iter().find_map(|(asked, key)| key.answer(&request, |id, plain| {
                let request = unpack_message::<Request>(plain, MAX_PACKED)?;
                let response = if matches!(request.ask, Ask::Write(_)) {
                    let mut writes = writes.lock();
                    if let Some((_, answer)) = writes.iter().find(|(seen, _)| *seen == id) { return Some(answer.clone()) }
                    let answer = host.read_files(&asked, &request)?;
                    if writes.len() == 256 { writes.pop_front(); }
                    writes.push_back((id, answer.clone()));
                    answer
                } else {
                    host.read_files(&asked, &request)?
                };
                // A route is kept for handing over a queue of the open profile's.
                if asked.is_none() {
                    host.note_file_route(&request.reader, request.member);
                }
                Some(response)
            }))?;
            let i = host.inner.lock();
            (i.serving && !i.stopped).then_some(reply)
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_files(self: &Arc<Self>, asked: &Option<String>, request: &Request) -> Option<Vec<u8>> {
        let owner = self.owner_of(asked, &request.member)?;
        // Not held up here: the reader asks through the group next, which waits for the songs.
        if matches!(request.ask, Ask::Page(_)) && self.beside_waits(&owner) {
            return None;
        }
        match &request.ask {
            Ask::Write(write) => {
                let taken = block_on(self.take_write(&owner, write.clone()));
                pack_message(&taken, MAX_PACKED)
            }
            Ask::Page(read) => block_on(catalog_reply(&owner, read.clone(), request.select.clone(), |page| {
                pack_message(&page, if request.select.is_some() { MAX_PACKED } else { MAX_PAGE })
            })),
            Ask::Audio { id, from } => {
                // A library id is never interpreted as a path or a stream address.
                let file = owner.core.provider().file(&owner, id)?;
                let mut stream = file.open().ok()?;
                let len = stream.byte_len()?;
                if *from >= len { return None }
                stream.seek(SeekFrom::Start(*from)).ok()?;
                let mut bytes = len.to_le_bytes().to_vec();
                stream.take(BLOCK).read_to_end(&mut bytes).ok()?;
                Some(bytes)
            }
        }
    }

    // A group connection alone says nothing about reachability of audio. A successful direct
    // read lets either endpoint hand this particular library to the other without a probe.
    fn note_file_route(&self, device: &str, member: Option<String>) {
        if device.is_empty() || device.len() > 128 { return }
        let now = self.now();
        let mut i = self.inner.lock();
        i.file_routes.retain(|_, until| now < *until);
        if i.file_routes.len() < 64 {
            i.file_routes.insert((device.to_owned(), member), now + 60_000_000);
        }
    }

    pub(super) fn file_route(&self, device: &str, member: Option<String>) -> bool {
        self.inner.lock().file_routes.get(&(device.to_owned(), member)).is_some_and(|until| self.now() < *until)
    }

    /// Check once per local source, regardless of the queue length. Never pause on a handoff
    /// that would require streaming the music through the relay.
    /// The device whose files they are needs no route to them.
    pub(super) fn files_reachable(&self, device: &str, songs: &[crate::Song]) -> bool {
        use crate::settings::ServerKind;
        let reaches = |member: Option<String>| {
            let holds = {
                let i = self.inner.lock();
                i.routes.get(device).and_then(|d| i.catalogs.owners.get(d)).is_some_and(|held| held.contains(&member))
            };
            holds || self.file_route(device, member)
        };
        match self.client.core.kind() {
            ServerKind::Local => super::only_public(songs) || reaches(None),
            ServerKind::Group => self.file_members().into_iter().all(|(_, shared)| {
                !songs.iter().any(|song| song.source.as_ref() == Some(&shared)) || reaches(Some(shared))
            }),
            _ => true,
        }
    }

    fn libraries(&self, member: &Option<String>, once: bool) -> Vec<LibraryDoor> {
        let i = self.inner.lock();
        if i.stopped { return Vec::new() }
        let owner = i.catalogs.owner(member);
        i.peers.iter().map(|p| &p.member).chain(&i.group)
            .filter(|m| {
                let route = i.routes.get(&m.id);
                // An unrelated door's refusal would stop a one-shot edit before it reached
                // the known owner. Reads can try an unconfirmed door and move on.
                if once && owner.is_some() { return route == owner }
                if let Some(sources) = route.and_then(|d| i.catalogs.owners.get(d)) {
                    return sources.contains(member);
                }
                match (member, m.state.as_ref()) {
                    (Some(id), Some(s)) => s.library_sources.contains(id),
                    _ => true,
                }
            })
            .filter_map(|m| Some((&m.id, m.state.as_ref()?)))
            .map(|(id, s)| (id, &s.library))
            .chain(i.catalogs.doors.iter().filter(|(d, _)| i.catalogs.owners.get(*d).is_some_and(|held| held.contains(member))).map(|(_, (id, doors))| (id, doors)))
            .flat_map(|(id, doors)| doors.iter().take(8).filter_map(move |a| Some(LibraryDoor {
                device: id.clone(), address: a.parse().ok()?,
            }))).take(16).collect()
    }

    /// Keep the owner with the address. A stale door
    /// counts for neither availability nor delivery outside its network.
    fn library_addresses(&self, member: &Option<String>, once: bool) -> Vec<LibraryDoor> {
        let doors = self.libraries(member, once);
        if doors.is_empty() { return doors }
        let nets = (self.client.nets.lock())();
        let mut routes = Vec::<LibraryDoor>::new();
        for door in doors {
            let ip = door.address.ip();
            if ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast()
                && nets.iter().any(|net| net.prefix > 0 && net.holds(ip))
                && !routes.iter().any(|d| d.address == door.address) {
                routes.push(door);
            }
        }
        routes
    }

    async fn read_library(&self, member: Option<String>, ask: Ask) -> Option<Vec<u8>> {
        self.ask_library(member, ask, None).await.ok().flatten()
    }

    /// None means another route may be tried. An error stops both the LAN search and relay fallback.
    async fn ask_library(&self, member: Option<String>, ask: Ask, select: Option<CatalogSelection>) -> NetResult<Option<Vec<u8>>> {
        let Some(group) = self.group.as_ref() else { return Ok(None) };
        let once = matches!(&ask, Ask::Write(w) if !w.repeatable());
        let doors = self.library_addresses(&member, once);
        if doors.is_empty() { return Ok(None) }
        let Some(key) = group.library_key(&self.profile) else { return Ok(None) };
        let Some(secret) = group.lan_secret(&self.profile) else { return Ok(None) };
        let message = Request { reader: self.id.clone(), member: member.clone(), ask, select };
        // One sealed request for every door: a retried edit is known by it.
        let Some(plain) = pack_message(&message, MAX_PACKED) else { return Ok(None) };
        let request = key.request(&plain);
        let body = STANDARD.encode(&request);
        if body.len() > lan::LIBRARY_REQUEST_MAX { return Ok(None) }
        for door in doors {
            let address = door.address;
            let target = lan::signed(&secret, "POST", "/rest/noriRemote.library?read=1", body.as_bytes(), self.tasks.unix_ms());
            let exchange = Exchange { url: format!("http://{address}{target}"), json: Some(body.clone()), timeout_ms: 5000, ..Default::default() };
            let sent = self.client.transport.send(exchange).await;
            if let Ok(r) = &sent {
                if r.status == 200 && r.body.len() <= MAX_PAGE + 128 {
                    if let Some(reply) = key.reply(&request, &r.body) {
                        self.note_file_route(&door.device, member);
                        return Ok(Some(reply));
                    }
                }
            }
            // After a lost or unreadable answer an edit may have committed. Removing the same index
            // again would remove the next song. Only a failure before sending is safe to repeat.
            if once && !sent.is_err_and(|e| NetError::from(e).nothing_sent()) {
                return Err(NetError::LibraryUnconfirmed);
            }
        }
        Ok(None)
    }

    pub(crate) fn library_available(&self, member: &Option<String>) -> bool {
        if self.inner.lock().catalogs.owner(member).is_some() { return true }
        !self.library_addresses(member, false).is_empty()
    }

    pub(crate) async fn paired_page(&self, client: &Client, read: HostRead, selection: Option<CatalogSelection>) -> NetResult<HostPage> {
        let member = self.file_member(client);
        let available = || self.library_available(&member);
        if !available() {
            let ready = self.library_ready.until(|| available() || self.inner.lock().stopped);
            let _ = select(Box::pin(ready), self.tasks.sleep(Duration::from_secs(4))).await;
        }
        // A stale Wi-Fi address should not hold up the whole screen on cellular.
        let direct = self.ask_library(member.clone(), Ask::Page(read.clone()), selection.clone());
        let wait = if self.inner.lock().catalogs.owner(&member).is_some() { 900 } else { 5000 };
        if let Either::Left((Ok(Some(bytes)), _)) = select(Box::pin(direct), self.tasks.sleep(Duration::from_millis(wait))).await {
            let limit = if selection.is_some() { MAX_PACKED } else { MAX_PAGE };
            return unpack_message(&bytes, limit).ok_or_else(|| nowhere("paired library page"));
        }
        self.relay_page(member, read, selection).await.ok_or_else(|| nowhere("connected device sharing this library"))
    }

    /// Sends `write` to the device that holds the library `client` reads: through its door when it has
    /// one, else through the group room. A change taking it twice would alter (adding songs) goes once.
    pub(crate) async fn paired_write(&self, client: &Client, write: HostWrite) -> NetResult<()> {
        let member = self.file_member(client);
        let answer = match self.ask_library(member.clone(), Ask::Write(write.clone()), None).await? {
            Some(bytes) => {
                unpack_message(&bytes, MAX_PACKED).ok_or(NetError::LibraryUnconfirmed)?
            }
            None => {
                let again = write.repeatable();
                self.relay_ask(member, again, |id, member| GroupSaid::CatalogWrite { id, member, write: write.clone() }).await
            }
        };
        match answer {
            Some(HostPage::Written) => Ok(()),
            Some(HostPage::PlaylistChanged) => Err(NetError::PlaylistChanged),
            // A missing reply can be an interrupted link, even after the edit
            // reached the owner. It tells us nothing about write permissions.
            _ => Err(NetError::LibraryUnconfirmed),
        }
    }

    pub(crate) fn paired_song(self: &Arc<Self>, client: &Client, id: &str) -> Option<SongFile> {
        let suffix = client.core.session.song(&crate::ItemKey::own(id)).map(|s| s.suffix)
            .filter(|s| s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or_default();
        let source = Paired { member: self.file_member(client), id: id.into(), remote: Arc::downgrade(self) };
        Some(SongFile::paired(format!("paired.{suffix}"), Arc::new(source)))
    }
}

#[derive(Clone)]
struct Paired {
    member: Option<String>,
    id: String,
    remote: Weak<Remote>,
}

impl Files for Paired {
    fn place(&self) -> MusicPlace { MusicPlace::Device }
    fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> { None }

    // The path is a format hint. Reading the song requires a request to the paired device.
    fn is_file(&self, _: &str) -> bool { false }

    fn open(&self, _: &str) -> io::Result<Box<dyn MediaSource>> {
        let mut file = Reading { song: self.clone(), at: 0, len: None, start: 0, block: Vec::new() };
        file.fill()?;
        Ok(Box::new(file))
    }
}

/// Opened by the player's I/O worker. Seeking within the current block needs no new request.
struct Reading {
    song: Paired,
    at: u64,
    len: Option<u64>,
    start: u64,
    block: Vec<u8>,
}

impl Reading {
    fn fill(&mut self) -> io::Result<()> {
        let missing = || io::Error::other("paired library unavailable");
        let remote = self.song.remote.upgrade().ok_or_else(missing)?;
        let ask = Ask::Audio { id: self.song.id.clone(), from: self.at };
        let mut bytes = block_on(remote.read_library(self.song.member.clone(), ask)).ok_or_else(missing)?;
        let len = u64::from_le_bytes(bytes.get(..8).ok_or_else(missing)?.try_into().unwrap());
        if self.len.is_some_and(|l| l != len) || self.at >= len || bytes.len() as u64 != 8 + BLOCK.min(len - self.at) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "paired file changed"));
        }
        self.len = Some(len);
        self.start = self.at;
        bytes.drain(..8);
        self.block = bytes;
        Ok(())
    }
}

impl Read for Reading {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.len.is_some_and(|len| self.at >= len) { return Ok(0) }
        if self.at < self.start || self.at - self.start >= self.block.len() as u64 {
            self.fill()?;
        }
        let offset = (self.at - self.start) as usize;
        let n = (&self.block[offset..]).read(buf)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Reading {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.at = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.and_then(|len| len.checked_add_signed(n)),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        }.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid position"))?;
        Ok(self.at)
    }
}

impl MediaSource for Reading {
    fn is_seekable(&self) -> bool { true }
    fn byte_len(&self) -> Option<u64> { self.len }
}

#[cfg(test)]
mod tests {
    use nori_remote::wire::{DeviceState, Member};

    #[test]
    fn playlist_edits_only_use_the_owners_door() {
        let remote = super::super::tests::guest();
        let source = Some("files".to_string());
        let door = |id: &str| Member {
            id: id.into(),
            state: Some(DeviceState {
                library: vec![if id == "desk" { "10.0.0.1:8080" } else { "10.0.0.2:8080" }.into()], ..Default::default()
            }),
            ..Default::default()
        };
        {
            let mut i = remote.inner.lock();
            i.group.push(door("unconfirmed"));
            i.group.push(door("desk"));
            i.routes.insert("desk".into(), "holder".into());
            i.catalogs.announce("holder", vec![source.clone()]);
        }
        let edit = || remote.libraries(&source, true).into_iter().map(|d| d.device).collect::<Vec<_>>();
        assert_eq!(edit(), ["desk"], "a different door must not intercept the edit");
        // Only LAN discovery remains. The other library's door was discovered first.
        {
            let mut i = remote.inner.lock();
            i.catalogs.disconnected();
            i.routes.clear();
            for mut member in std::mem::take(&mut i.group) {
                let served = if member.id == "desk" { source.clone() } else { Some("other".into()) };
                let catalogs = super::Catalogs { offered: vec![served], ..Default::default() };
                member.state = Some(catalogs.at_door(member.state.unwrap()));
                i.peers.push(super::super::Peer {
                    device: None,
                    tag: String::new(), service: member.id.clone(), member, bases: Vec::new(), failed: 0, since: Some(1),
                    received: 0, lost: false, poller: None, library_marks: true, clock: Default::default(),
                });
            }
        }
        assert_eq!(edit(), ["desk"], "the owner's LAN door alone can take the add");
        remote.stop();
    }
}
