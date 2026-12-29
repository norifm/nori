//! Private Jam relay. Only the host can authorize a music server read or upload a range.
//! Each listener gets a sealed ticket and, for host uploads, the key to decrypt the range.
use super::{JamEpoch, JamRoom, JamSaid, Remote, RoomJam};
use crate::transport::Exchange;
use futures_channel::oneshot;
use futures_util::{future::{select, Either}, lock::Mutex};
use nori_remote::jam::By;
use std::{collections::{HashMap, VecDeque}, sync::{Arc, Weak}};

const MAX_RECENT: usize = 32;
const REUSE_US: i64 = 30_000_000;
const LIMIT: u64 = 263_168;

#[derive(Default)]
pub(super) enum Audio {
    #[default]
    Off,
    Host(Arc<Uploads>),
    Guest { url: String, pending: HashMap<u64, oneshot::Sender<Vec<u8>>> },
}

pub(super) struct Uploads {
    server: String,
    url: String,
    direct: bool,
    recent: Mutex<VecDeque<Range>>,
}

pub(super) struct Read {
    pub seq: u64,
    pub start: u64,
    pub stale: Option<u64>,
    pub direct: bool,
}

struct Range {
    seq: u64,
    start: u64,
    at: i64,
    grant: Grant,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Grant {
    serial: u64,
    ticket: String,
    key: Option<String>,
    total: Option<u64>,
}

fn valid(ticket: &str) -> bool {
    ticket.len() == 64 && ticket.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn request(url: String, bearer: &str) -> Exchange {
    Exchange {
        url,
        headers: [("Authorization".into(), format!("Bearer {bearer}"))].into(),
        same_origin_only: true, timeout_ms: 10_000, most: Some(LIMIT), ..Default::default()
    }
}

impl Audio {
    pub(super) fn guest(server: &str) -> Self {
        nori_sync::jam_audio_url(server).map_or(Self::Off, |url| Self::Guest { url, pending: HashMap::new() })
    }

    pub(super) async fn host(remote: &Remote, server: &str) -> Self {
        if !remote.can_offer_peer() || nori_sync::jam_audio_access(&remote.client.core.session.settings, server).is_none() {
            return Self::Off;
        }
        let Some(url) = nori_sync::jam_audio_url(server) else { return Self::Off };
        let check = Exchange { url: url.clone(), timeout_ms: 2_000, most: Some(64), same_origin_only: true, ..Default::default() };
        let answer = match remote.client.transport.send(check.clone()).await {
            Ok(r) if r.status < 500 => Ok(r),
            _ => remote.client.transport.send(check).await,
        };
        match answer {
            Ok(r) if r.status == 200 && r.body == b"nori-jam-audio-v1" =>
                Self::Host(Arc::new(Uploads {
                    server: server.into(), url, recent: Mutex::default(),
                    direct: r.headers.iter().any(|h| h.name == "x-nori-jam-source" && h.value == "fetch-v1"),
                })),
            _ => Self::Off,
        }
    }

    pub(super) fn cancel(&mut self) {
        if let Self::Guest { pending, .. } = self { pending.clear(); }
    }
}

impl Remote {
    pub(super) async fn relay_read(&self, room: &Weak<dyn JamRoom>, seq: u64, start: u64) -> Option<(Vec<u8>, Option<u64>)> {
        let mut stale = None;
        loop {
            let (url, grant) = self.relay_grant(room, seq, start, stale).await?;
            let answer = self.client.transport.send(request(url, &grant.ticket)).await.ok()?;
            if answer.status == 404 && stale.is_none() {
                // A restart or eviction invalidates only this upload. Never echo a read ticket.
                stale = Some(grant.serial);
                continue;
            }
            if answer.status != 200 { return None }
            let bytes = match grant.key {
                Some(key) => JamEpoch::from_text(&key)?.open(&answer.body)?,
                None => {
                    let expected = grant.total?.checked_sub(start)?.min(super::peer::PART as u64);
                    if expected == 0 || answer.body.len() as u64 != expected { return None }
                    answer.body
                }
            };
            if bytes.len() > super::peer::PART || grant.total.is_some_and(|n| start.checked_add(bytes.len() as u64).is_none_or(|end| end > n)) { return None }
            let i = self.inner.lock();
            if i.listening() != crate::remote::Listening::Playing || !i.room_jam.as_ref().is_some_and(|r| r.inside && Weak::ptr_eq(room, &Arc::downgrade(&r.room))) { return None }
            return Some((bytes, grant.total));
        }
    }

    async fn relay_grant(&self, room: &Weak<dyn JamRoom>, seq: u64, start: u64, stale: Option<u64>) -> Option<(String, Grant)> {
        let id = self.next_id();
        let (reply, answered) = oneshot::channel();
        let url = {
            let mut i = self.inner.lock();
            if i.listening() != crate::remote::Listening::Playing || !i.joined_jam()?.music.as_ref()?.relay { return None }
            let r = i.room_jam.as_mut().filter(|r| r.inside && Weak::ptr_eq(room, &Arc::downgrade(&r.room)))?;
            let host = r.host?;
            let Audio::Guest { url, pending } = &mut r.audio else { return None };
            pending.retain(|_, send| !send.is_canceled());
            if pending.len() >= 4 { return None }
            pending.insert(id, reply);
            let url = url.clone();
            self.say_in(r, Some(host), &JamSaid::NeedAudio { id, seq, start, stale, direct: true }, &[]);
            url
        };
        let Either::Left((Ok(bytes), _)) = select(answered, self.tasks.sleep(super::READ_WAIT)).await else { return None };
        let grant: Grant = serde_json::from_slice(&bytes).ok()?;
        valid(&grant.ticket).then_some((url, grant))
    }

    pub(super) fn relay_reply(&self, id: u64, tail: &[u8]) {
        if let Some(RoomJam { audio: Audio::Guest { pending, .. }, .. }) = &mut self.inner.lock().room_jam {
            if let Some(reply) = pending.remove(&id) { let _ = reply.send(tail.to_vec()); }
        }
    }

    pub(super) fn relay_request(self: &Arc<Self>, from: u32, member: String, id: u64, read: Read) {
        let uploads = {
            let mut i = self.inner.lock();
            if !i.hosted().is_some_and(|h| h.along && h.jam.role(By::Member(&member)).is_some()) { return }
            let Some(r) = i.room_jam.as_mut().filter(|r| r.inside) else { return };
            let Audio::Host(uploads) = &r.audio else { return };
            let Some(g) = r.guests.get_mut(&from).filter(|g| g.member.id == member) else { return };
            if g.uploads >= 4 { return }
            g.uploads += 1;
            uploads.clone()
        };
        let me = self.clone();
        self.spawn(async move {
            let grant = uploads.range(&me, from, &member, read).await;
            let mut i = me.inner.lock();
            let allowed = i.hosted().is_some_and(|h| h.along && h.jam.role(By::Member(&member)).is_some());
            let Some(r) = i.room_jam.as_mut().filter(|r| matches!(&r.audio, Audio::Host(current) if Arc::ptr_eq(current, &uploads))) else { return };
            let Some(g) = r.guests.get_mut(&from).filter(|g| g.member.id == member) else { return };
            g.uploads = g.uploads.saturating_sub(1);
            if !allowed || !r.inside { return }
            let tail = grant.and_then(|g| serde_json::to_vec(&g).ok()).unwrap_or_default();
            me.say_in(r, Some(from), &JamSaid::Audio { to: member, id }, &tail);
        });
    }
}

impl Uploads {
    async fn fetch(&self, remote: &Remote, access: &str, key: &crate::ItemKey, start: u64) -> Option<Grant> {
        if key.id.starts_with("ext-") { return None }
        let source = remote.client.in_source(&key.source).ok()?;
        if source.core.provider().resolver(&source).is_some() { return None }
        let kind = match source.core.kind() {
            super::ServerKind::Subsonic => "subsonic",
            super::ServerKind::Jellyfin => "jellyfin",
            _ => return None,
        };
        let servers = {
            let profile = source.profile.read();
            let mut bases = vec![super::server_base(&profile.url)?];
            if let Some(alt) = super::server_base(&profile.alt_url) { bases.push(alt); }
            bases
        };
        let mut fetch = request(self.url.clone(), access);
        fetch.headers.insert("Content-Type".into(), "application/json".into());
        fetch.body = Some(serde_json::to_vec(&serde_json::json!({
            "kind": kind, "servers": servers, "id": key.id, "start": start,
        })).ok()?);
        fetch.timeout_ms = 5_000;
        fetch.most = Some(256);
        let answer = remote.client.transport.send(fetch).await.ok()?;
        if answer.status != 201 { return None }
        #[derive(serde::Deserialize)]
        struct Fetched { ticket: String, total: u64 }
        let Fetched { ticket, total } = serde_json::from_slice(&answer.body).ok()?;
        if !valid(&ticket) || start >= total { return None }
        Some(Grant { serial: remote.next_id(), ticket, key: None, total: Some(total) })
    }

    // Serialize cache misses so listeners requesting the same range share a single transfer.
    async fn range(&self, remote: &Remote, from: u32, member: &str, read: Read) -> Option<Grant> {
        let Read { seq, start, stale, direct } = read;
        let mut recent = self.recent.lock().await;
        let allowed = || {
            let i = remote.inner.lock();
            let r = i.room_jam.as_ref().filter(|r| r.inside && matches!(&r.audio, Audio::Host(current) if std::ptr::eq(&**current, self)))?;
            if r.guests.get(&from)?.member.id != member { return None }
            let h = i.hosted()?;
            if !h.along || h.jam.role(By::Member(member)).is_none() { return None }
            remote.audio_key(&i, seq)
        };
        let key = allowed()?;
        let access = nori_sync::jam_audio_access(&remote.client.core.session.settings, &self.server)?;
        let now = remote.now();
        recent.retain(|part| now - part.at < REUSE_US && !(part.seq == seq && part.start == start && Some(part.grant.serial) == stale));
        if let Some(part) = recent.iter().find(|p| p.seq == seq && p.start == start && (direct || p.grant.key.is_some())) { return Some(part.grant.clone()) }
        // A failed login or mismatched server should not delay every read of this song.
        let direct = if direct && self.direct && !recent.iter().any(|p| p.seq == seq && p.grant.key.is_some()) {
            self.fetch(remote, &access, &key, start).await
        } else { None };
        if allowed()? != key { return None }
        let grant = match direct {
            Some(grant) => grant,
            None => self.upload(remote, &access, &key, start, allowed).await?,
        };
        if recent.len() >= MAX_RECENT { recent.pop_front(); }
        recent.push_back(Range { seq, start, at: now, grant: grant.clone() });
        Some(grant)
    }

    async fn upload(&self, remote: &Remote, access: &str, key: &crate::ItemKey, start: u64, allowed: impl Fn() -> Option<crate::ItemKey>) -> Option<Grant> {
        let (bytes, total) = super::peer::read_part(&remote.client, key.clone(), start, self.direct).await.ok()?;
        if &allowed()? != key { return None }
        let secret = JamEpoch::default();
        let mut upload = request(self.url.clone(), access);
        upload.headers.insert("Content-Type".into(), "application/octet-stream".into());
        upload.body = Some(secret.seal(&bytes));
        upload.most = Some(65);
        let answer = remote.client.transport.send(upload).await.ok()?;
        if answer.status != 201 || &allowed()? != key { return None }
        let ticket = String::from_utf8(answer.body).ok()?;
        if !valid(&ticket) { return None }
        Some(Grant { serial: remote.next_id(), ticket, key: Some(secret.text()), total })
    }
}
