//! A paired computer's indexed music. Only the serving device advertises a door, and only while
//! this profile is open. The Worker carries presence. Catalog pages and seekable audio go directly
//! to the device on the same network, sealed separately from control and Jam traffic.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use nori_remote::wire::{HostPage, HostRead};
use serde::{Deserialize, Serialize};

use super::{Remote, lan};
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
}

impl Remote {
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
            Ask::Page(read) => {
                let page = block_on(crate::providers::hosted::answer_read(&owner, read.clone())).ok()?;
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
            if let Ok(r) = self.client.transport.send(exchange).await {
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
        // On startup the library can be requested before presence arrives. Wait for the first
        // announcement once without polling or making a request to an unrelated server.
        if self.libraries().is_empty() {
            let ready = self.library_ready.until(|| !self.libraries().is_empty() || self.inner.lock().stopped);
            let _ = futures_util::future::select(Box::pin(ready), self.tasks.sleep(nori_time::Duration::from_secs(4))).await;
        }
        let bytes = self.read_library(self.file_member(client), Ask::Page(read)).await.ok_or_else(|| nowhere("paired library on this network"))?;
        serde_json::from_slice(&bytes).map_err(|_| nowhere("paired library page"))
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
