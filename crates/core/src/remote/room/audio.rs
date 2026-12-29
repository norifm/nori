//! Optional relay on a private sync server. A range is encrypted once with a fresh key.
//! Only a signed, individually sealed reply carries the read ticket and that key.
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
    recent: Mutex<VecDeque<Range>>,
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
    key: String,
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
        match remote.client.transport.send(check).await {
            Ok(r) if r.status == 200 && r.body == b"nori-jam-audio-v1" =>
                Self::Host(Arc::new(Uploads { server: server.into(), url, recent: Mutex::default() })),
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
            let key = JamEpoch::from_text(&grant.key)?;
            let answer = self.client.transport.send(request(url, &grant.ticket)).await.ok()?;
            if answer.status == 404 && stale.is_none() {
                // A restart or eviction invalidates only this upload. Never echo a read ticket.
                stale = Some(grant.serial);
                continue;
            }
            if answer.status != 200 { return None }
            let bytes = key.open(&answer.body)?;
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
            self.say_in(r, Some(host), &JamSaid::NeedAudio { id, seq, start, stale }, &[]);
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

    pub(super) fn relay_request(self: &Arc<Self>, from: u32, member: String, id: u64, seq: u64, start: u64, stale: Option<u64>) {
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
            let grant = uploads.range(&me, from, &member, seq, start, stale).await;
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
    // Serialize cache misses so listeners requesting the same range concurrently share one upload.
    async fn range(&self, remote: &Remote, from: u32, member: &str, seq: u64, start: u64, stale: Option<u64>) -> Option<Grant> {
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
        if let Some(part) = recent.iter().find(|p| p.seq == seq && p.start == start) { return Some(part.grant.clone()) }
        let (bytes, total) = super::peer::read_part(&remote.client, key.clone(), start).await.ok()?;
        if allowed()? != key { return None }
        let secret = JamEpoch::default();
        let mut upload = request(self.url.clone(), &access);
        upload.headers.insert("Content-Type".into(), "application/octet-stream".into());
        upload.body = Some(secret.seal(&bytes));
        upload.most = Some(65);
        let answer = remote.client.transport.send(upload).await.ok()?;
        if answer.status != 201 || allowed()? != key { return None }
        let ticket = String::from_utf8(answer.body).ok()?;
        if !valid(&ticket) { return None }
        let grant = Grant { serial: remote.next_id(), ticket, key: secret.text(), total };
        if recent.len() >= MAX_RECENT { recent.pop_front(); }
        recent.push_back(Range { seq, start, at: now, grant: grant.clone() });
        Some(grant)
    }
}
