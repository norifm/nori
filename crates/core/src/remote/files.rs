//! A paired computer's indexed music. Only the serving device advertises a door, and only while
//! this profile is open. Paired devices prefer a direct route and can ask for catalog pages
//! through encrypted sync. Audio always requires a direct route.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::future::{select, Either};
use nori_remote::wire::{GroupSaid, HostPage, HostRead, HostWrite};
use nori_time::Duration;
use serde::{Deserialize, Serialize};

use super::{Inner, Out, Remote, lan};
use crate::client::{Client, NetResult};
use crate::providers::{local::{Files, FoundFile, MediaSource, MusicPlace, SongFile}, nowhere};
use crate::transport::{Exchange, block_on};

const BLOCK: u64 = 256 * 1024;
const MAX_PAGE: usize = 4 << 20;

#[derive(Serialize, Deserialize)]
struct Request {
    #[serde(default)]
    reader: String,
    member: Option<String>,
    ask: Ask,
}

#[derive(Serialize, Deserialize)]
enum Ask {
    Page(HostRead),
    Audio { id: String, from: u64 },
    /// Answered with the page it wrote (`HostPage::Written`), or null when refused.
    Write(HostWrite),
}

#[cfg(not(target_arch = "wasm32"))]
const MAX_CATALOG: usize = 512 << 10;
const MAX_PENDING: usize = 16;

#[derive(Default)]
pub(super) struct Catalogs {
    pub(super) offered: Vec<Option<String>>,
    owners: HashMap<String, Vec<Option<String>>>,
    pending: HashMap<(String, u64), futures_channel::oneshot::Sender<Option<Box<HostPage>>>>,
    #[cfg(not(target_arch = "wasm32"))]
    serving: std::collections::HashSet<(String, u64)>,
}

impl Catalogs {
    pub(super) fn announce(&mut self, device: &str, catalogs: Vec<Option<String>>) {
        if catalogs.is_empty() {
            self.owners.remove(device);
            self.pending.retain(|(owner, _), _| owner != device);
        } else {
            self.owners.insert(device.to_owned(), catalogs);
        }
    }

    pub(super) fn left(&mut self, device: &str) {
        self.owners.remove(device);
        self.pending.retain(|(owner, _), _| owner != device);
        #[cfg(not(target_arch = "wasm32"))]
        self.serving.retain(|(reader, _)| reader != device);
    }

    pub(super) fn disconnected(&mut self) {
        self.owners.clear();
        self.pending.clear();
        #[cfg(not(target_arch = "wasm32"))]
        self.serving.clear();
    }

    fn owner(&self, member: &Option<String>) -> Option<&String> {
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
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn offered_catalogs(&self) -> Vec<Option<String>> {
        if self.file_owner(None).is_some() && self.group.as_ref().is_some_and(|g| g.lan_secret(&self.profile).is_some()) {
            return vec![None];
        }
        self.file_members().into_iter().filter(|(local, _)| self.client.core.still_has(local)
            && self.client.core.source(local).is_some_and(|c| !c.core.provider.read().hosted))
            .map(|(_, shared)| Some(shared)).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn serve_catalog(self: &Arc<Self>, device: String, id: u64, member: Option<String>, read: HostRead) {
        // Only this profile's owned, indexed sources can answer. A hosted profile must
        // never forward a request back to another device or a music server.
        let Some(owner) = self.file_owner(member.as_deref()) else { return };
        let request = (device.clone(), id);
        {
            let mut i = self.inner.lock();
            if !i.serving || i.stopped || !i.catalogs.offered.contains(&member) || i.catalogs.serving.len() >= MAX_PENDING
                || !i.catalogs.serving.insert(request.clone()) {
                return;
            }
            i.lost_file_route(&device, &member);
        }
        let me = self.clone();
        self.spawn(async move {
            let page = crate::providers::hosted::answer_read(&owner, read, true).await.ok()
                .filter(|p| serde_json::to_vec(p).is_ok_and(|bytes| bytes.len() <= MAX_CATALOG)).map(Box::new);
            let mut i = me.inner.lock();
            if i.catalogs.serving.remove(&request) && i.serving && !i.stopped && i.catalogs.offered.contains(&member) {
                me.out(Out::Group { to: Some(device), said: Box::new(GroupSaid::CatalogPage { id, page }) });
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn serve_catalog(&self, _: String, _: u64, _: Option<String>, _: HostRead) {}

    /// A paired device's change in a library this device holds, through the group room: taken as one made
    /// here, then answered.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn serve_write(self: &Arc<Self>, device: String, id: u64, member: Option<String>, write: HostWrite) {
        let Some(owner) = self.file_owner(member.as_deref()) else { return };
        {
            let i = self.inner.lock();
            if !i.serving || i.stopped || !i.catalogs.offered.contains(&member) {
                return;
            }
        }
        let me = self.clone();
        self.spawn(async move {
            let page = me.take_write(&owner, write).await.then(|| Box::new(HostPage::Written));
            let i = me.inner.lock();
            if i.serving && !i.stopped {
                me.out(Out::Group { to: Some(device), said: Box::new(GroupSaid::CatalogPage { id, page }) });
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn serve_write(&self, _: String, _: u64, _: Option<String>, _: HostWrite) {}

    /// Takes `write` in `owner`'s library, and shows what it changed on this device's screens; whether it
    /// was taken.
    #[cfg(not(target_arch = "wasm32"))]
    async fn take_write(&self, owner: &Arc<Client>, write: HostWrite) -> bool {
        let star = matches!(write, HostWrite::Star { .. });
        match crate::providers::hosted::answer_write(owner, write).await {
            Ok(()) => {
                if star {
                    self.shown.marks_changed();
                }
                true
            }
            Err(e) => {
                crate::alog::info(&format!("remote: a paired device's change was refused: {e}"));
                false
            }
        }
    }

    async fn relay_page(&self, member: Option<String>, read: HostRead) -> Option<HostPage> {
        self.relay_ask(member, true, |id, member| GroupSaid::CatalogRead { id, member, read: read.clone() }).await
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
        let local = client.core.kind() == crate::settings::ServerKind::Local && !client.core.provider.read().hosted;
        local.then_some(client)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn owns_files(&self) -> bool {
        self.group.as_ref().is_some_and(|g| g.lan_secret(&self.profile).is_some())
            && (self.file_owner(None).is_some() || self.file_members().iter().any(|(_, id)| self.file_owner(Some(id)).is_some()))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn share_files(self: &Arc<Self>, door: &lan::Door) {
        let weak = Arc::downgrade(self);
        door.library(move |body| {
            let host = weak.upgrade()?;
            if !host.owns_files() || !host.inner.lock().serving { return None }
            let key = host.group.as_ref()?.library_key(&host.profile)?;
            let request = STANDARD.decode(body).ok()?;
            let reply = key.answer(&request, |plain| {
                let request: Request = serde_json::from_slice(plain).ok()?;
                let response = host.read_files(&request)?;
                host.note_file_route(&request.reader, request.member);
                Some(response)
            })?;
            (host.inner.lock().serving && host.owns_files()).then_some(reply)
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_files(&self, request: &Request) -> Option<Vec<u8>> {
        let owner = self.file_owner(request.member.as_deref())?;
        match &request.ask {
            Ask::Write(write) => {
                let taken = block_on(self.take_write(&owner, write.clone()));
                serde_json::to_vec(&taken.then_some(HostPage::Written)).ok()
            }
            Ask::Page(read) => {
                let page = block_on(crate::providers::hosted::answer_read(&owner, read.clone(), true)).ok()?;
                let bytes = serde_json::to_vec(&page).ok()?;
                (bytes.len() <= MAX_PAGE).then_some(bytes)
            }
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
    pub(super) fn files_reachable(&self, device: &str, songs: &[crate::Song]) -> bool {
        use crate::settings::ServerKind;
        match self.client.core.kind() {
            ServerKind::Local => self.file_route(device, None),
            ServerKind::Group => self.file_members().into_iter().all(|(_, shared)| {
                !songs.iter().any(|song| song.source.as_ref() == Some(&shared)) || self.file_route(device, Some(shared))
            }),
            _ => true,
        }
    }

    fn libraries(&self) -> Vec<String> {
        let i = self.inner.lock();
        if i.stopped { return Vec::new() }
        i.peers.iter().map(|p| &p.member).chain(&i.group).filter_map(|m| m.state.as_ref())
            .flat_map(|s| s.library.iter().take(8)).take(16).cloned().collect()
    }

    async fn read_library(&self, member: Option<String>, ask: Ask) -> Option<Vec<u8>> {
        self.ask_library(member, ask, &mut false).await
    }

    /// [`Remote::read_library`]; `reached` is set when an ask may have reached a door without its answer
    /// coming back (a timeout, an answer that does not read), so it may have been taken.
    async fn ask_library(&self, member: Option<String>, ask: Ask, reached: &mut bool) -> Option<Vec<u8>> {
        use crate::transport::{FailureKind, TransportError};
        let group = self.group.as_ref()?;
        let key = group.library_key(&self.profile)?;
        let secret = group.lan_secret(&self.profile)?;
        let request = key.request(&serde_json::to_vec(&Request { reader: self.id.clone(), member: member.clone(), ask }).ok()?);
        let body = STANDARD.encode(&request);
        let nets = (self.client.nets)();
        let endpoints = self.libraries().into_iter().filter_map(|s| s.parse::<std::net::SocketAddr>().ok())
            .filter(|a| !a.ip().is_loopback() && !a.ip().is_unspecified() && !a.ip().is_multicast()
                && nets.iter().any(|net| net.prefix > 0 && net.holds(a.ip())));
        for address in lan::door_order(endpoints, &nets) {
            let target = lan::signed(&secret, "POST", "/rest/noriRemote.library?read=1", body.as_bytes(), self.tasks.unix_ms());
            let exchange = Exchange { url: format!("http://{address}{target}"), json: Some(body.clone()), timeout_ms: 5000, ..Default::default() };
            let sent = self.client.transport.send(exchange).await;
            *reached |= match &sent {
                Ok(r) => r.status == 200,
                Err(TransportError::Failed { kind, .. }) => matches!(kind, FailureKind::Timeout | FailureKind::Interrupted),
            };
            if let Ok(r) = sent {
                if r.status == 200 && r.body.len() <= MAX_PAGE + 128 {
                    if let Some(reply) = key.reply(&request, &r.body) {
                        let endpoint = address.to_string();
                        let owner = {
                            let i = self.inner.lock();
                            i.peers.iter().map(|p| &p.member).chain(&i.group)
                                .find(|m| m.state.as_ref().is_some_and(|s| s.library.contains(&endpoint))).map(|m| m.id.clone())
                        };
                        if let Some(id) = owner { self.note_file_route(&id, member); }
                        return Some(reply);
                    }
                }
            }
        }
        None
    }

    pub(crate) async fn paired_page(&self, client: &Client, read: HostRead) -> NetResult<HostPage> {
        let member = self.file_member(client);
        let available = || !self.libraries().is_empty() || self.inner.lock().catalogs.owner(&member).is_some();
        if !available() {
            let ready = self.library_ready.until(|| available() || self.inner.lock().stopped);
            let _ = select(Box::pin(ready), self.tasks.sleep(Duration::from_secs(4))).await;
        }
        // A stale Wi-Fi address should not hold up the whole screen on cellular.
        let direct = self.read_library(member.clone(), Ask::Page(read.clone()));
        let wait = if self.inner.lock().catalogs.owner(&member).is_some() { 900 } else { 5000 };
        if let Either::Left((Some(bytes), _)) = select(Box::pin(direct), self.tasks.sleep(Duration::from_millis(wait))).await {
            return serde_json::from_slice(&bytes).map_err(|_| nowhere("paired library page"));
        }
        self.relay_page(member, read).await.ok_or_else(|| nowhere("connected device sharing this library"))
    }

    /// Sends `write` to the device that holds the library `client` reads: through its door when it has
    /// one, else through the group room. A change taking it twice would alter (adding songs) goes once.
    pub(crate) async fn paired_write(&self, client: &Client, write: HostWrite) -> NetResult<()> {
        let member = self.file_member(client);
        let star = matches!(write, HostWrite::Star { .. });
        let mut reached = false;
        let answer = match self.ask_library(member.clone(), Ask::Write(write.clone()), &mut reached).await {
            Some(bytes) => serde_json::from_slice::<Option<HostPage>>(&bytes).map_err(|_| nowhere("paired library answer"))?,
            // It may have been taken: asked again it could be taken twice.
            None if reached && !write.repeatable() => return Err(nowhere("connected device sharing this library")),
            None => {
                let again = write.repeatable();
                self.relay_ask(member, again, |id, member| GroupSaid::CatalogWrite { id, member, write: write.clone() }).await
            }
        };
        match answer {
            Some(HostPage::Written) => Ok(()),
            _ if star => Err(nowhere("a favorite the library's device took")),
            _ => Err(crate::transport::NetError::PlaylistReadOnly),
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
