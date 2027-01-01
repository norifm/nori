//! Some servers share only files, or don't let this account create playlists.
//! Keep one expiring share per queue occurrence and revoke it when the entry leaves.
use super::*;
use crate::transport::Exchange;

pub struct TrackShares(Arc<Tracks>);

struct Tracks {
    client: Arc<Client>,
    prefix: String,
    name: String,
    tasks: Arc<dyn Tasks>,
    heard: Arc<dyn JamShareHeard>,
    navidrome: bool,
    renew_ms: AtomicI64,
    ended: AtomicBool,
    entries: Mutex<HashMap<u64, Track>>,
    edits: futures_util::lock::Mutex<()>,
}

struct Track {
    song: String,
    share: Option<Published>,
    renew_ms: i64,
}

struct Published {
    id: String,
    expires_ms: i64,
}

pub(super) fn start(client: Arc<Client>, device: &str, tasks: Arc<dyn Tasks>, heard: Arc<dyn JamShareHeard>, navidrome: bool) -> JamShare {
    JamShare::Tracks(TrackShares(Arc::new(Tracks {
        client, prefix: share_prefix(device), name: format!("{JAM_PLAYLIST}{}", &nori_remote::new_id()[..8]),
        renew_ms: AtomicI64::new(tasks.unix_ms() + EXTEND_AFTER.as_millis() as i64), tasks, heard, navidrome,
        ended: AtomicBool::new(false), entries: Default::default(), edits: Default::default(),
    })))
}

impl TrackShares {
    pub(super) fn add(&self, entry: u64, song: Song) {
        let t = self.0.clone();
        if song.is_provider() || nori_model::is_shared(&song.id) {
            // The caller holds the remote lock that the callback needs to publish the result.
            self.0.tasks.spawn(Box::pin(async move {
                if !t.ended.load(Ordering::Acquire) {
                    t.heard.heard(JamShareEvent::Song { entry, state: SharedSong::Skipped { why: Skip::Failed } });
                }
            }));
            return;
        }
        let renew_ms = t.tasks.unix_ms() + EXTEND_AFTER.as_millis() as i64;
        t.entries.lock().insert(entry, Track { song: song.id, share: None, renew_ms });
        self.0.tasks.spawn(Box::pin(async move { t.publish(entry).await }));
    }

    pub(super) fn remove(&self, entry: u64) {
        let t = self.0.clone();
        if let Some(share) = self.0.entries.lock().remove(&entry).and_then(|e| e.share) {
            self.0.tasks.spawn(Box::pin(async move {
                let _turn = t.edits.lock().await;
                let _ = t.delete_unused(&share.id).await;
            }));
        }
    }

    pub(super) fn woke(&self) {
        let t = &self.0;
        let at = t.renew_ms.load(Ordering::Relaxed);
        let now = t.tasks.unix_ms();
        if now < at || t.ended.load(Ordering::Acquire) || t.renew_ms.compare_exchange(at, i64::MAX, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return;
        }
        let t = self.0.clone();
        self.0.tasks.spawn(Box::pin(async move {
            // Retrying a failed link must not renew the rest of the queue early.
            let due: Vec<_> = t.entries.lock().iter().filter(|(_, track)| track.renew_ms <= now).map(|(&entry, _)| entry).collect();
            for entry in due { t.publish(entry).await; }
            let next = t.entries.lock().values().map(|track| track.renew_ms).min();
            t.renew_ms.store(next.unwrap_or_else(|| t.tasks.unix_ms() + EXTEND_AFTER.as_millis() as i64), Ordering::Release);
        }));
    }

    pub(super) async fn end(&self) -> NetResult<()> {
        self.0.ended.store(true, Ordering::Release);
        let _turn = self.0.edits.lock().await;
        let entries = std::mem::take(&mut *self.0.entries.lock());
        let mut result = Ok(());
        let ids: std::collections::HashSet<_> = entries.into_values().filter_map(|e| e.share.map(|s| s.id)).collect();
        for id in ids {
            result = result.and(self.0.delete_unused(&id).await);
        }
        result
    }
}

impl Drop for TrackShares {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::Release);
    }
}

impl Tracks {
    /// Called under edits. A server may reuse a share ID across renewals or queue occurrences.
    async fn delete_unused(&self, id: &str) -> NetResult<()> {
        if self.entries.lock().values().any(|t| t.share.as_ref().is_some_and(|s| s.id == id)) {
            return Ok(());
        }
        self.client.delete_jam(&format!("{}track:{id}", self.prefix), None, Some(id)).await
    }

    async fn publish(&self, entry: u64) {
        let _turn = self.edits.lock().await;
        if self.ended.load(Ordering::Acquire) { return }
        let Some(song) = self.entries.lock().get(&entry).map(|t| t.song.clone()) else { return };
        let expires_ms = self.tasks.unix_ms() + LASTS.as_millis() as i64;
        let mut discard = None;
        let mut expired = None;
        let mut ready = None;
        if let Ok((id, url)) = self.client.share_track(&song, &self.name, expiry()).await {
            let key = format!("{}track:{id}", self.prefix);
            if self.client.keep_left(&key, &Left { playlist: None, share: Some(id.clone()) }).is_ok() {
                if let Some(address) = self.address(&id, &url, &song).await {
                    ready = Some((id.clone(), address));
                }
            }
            discard = Some(id);
        }
        let state = {
            let mut entries = self.entries.lock();
            entries.get_mut(&entry).and_then(|track| {
                if self.ended.load(Ordering::Acquire) { return None }
                let now = self.tasks.unix_ms();
                track.renew_ms = now + EXTEND_AFTER.as_millis() as i64;
                if let Some((id, address)) = ready.filter(|_| expires_ms > now) {
                    discard = track.share.replace(Published { id, expires_ms }).map(|s| s.id);
                    Some(SharedSong::Ready { address, cover: None })
                } else if let Some(live) = track.share.as_ref().filter(|s| s.expires_ms > now) {
                    // A missed renewal doesn't invalidate the address guests already have.
                    track.renew_ms = live.expires_ms.min(now + RETRY_EXTENSION_AFTER.as_millis() as i64);
                    None
                } else {
                    expired = track.share.take();
                    Some(SharedSong::Skipped { why: Skip::Failed })
                }
            })
        };
        if let Some(state) = state { self.heard.heard(JamShareEvent::Song { entry, state }); }
        if let Some(old) = expired.filter(|s| Some(&s.id) != discard.as_ref()) { let _ = self.delete_unused(&old.id).await; }
        if let Some(id) = discard { let _ = self.delete_unused(&id).await; }
    }

    async fn address(&self, id: &str, url: &str, song: &str) -> Option<String> {
        if self.navidrome {
            if !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) { return None }
            let share = Share { id: id.into(), path: format!("/share/{id}") };
            let paths = self.client.shared_paths(&share).await.ok()?;
            let path = paths.iter().find(|p| shared_song(p).as_deref() == Some(song))?;
            return Some(self.client.public_address(path));
        }
        let base = self.client.public_address("");
        // Only fetch the public player at the configured origin. Never forward a signed
        // Subsonic request, an arbitrary embedded URL or an unrelated track to guests.
        let path = url.strip_prefix(&base)?.strip_prefix("/ext/share/")?;
        let (name, token) = path.split_once("?jwt=")?;
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) { return None }
        signed_claims(token)?;
        let request = Exchange { url: url.into(), timeout_ms: 10_000, same_origin_only: true, most: Some(256 * 1024), ..Default::default() };
        let page = self.client.transport.send(request).await.ok()?;
        if page.status != 200 { return None }
        player_stream(&base, song, std::str::from_utf8(&page.body).ok()?)
    }
}

fn player_stream(base: &str, song: &str, page: &str) -> Option<String> {
    let (_, value) = page.split_once("\"src\"")?;
    let value = value.trim_start().strip_prefix(':')?.trim_start();
    let stream = serde_json::Deserializer::from_slice(value.as_bytes()).into_iter::<String>().next()?.ok()?;
    stream.strip_prefix(base)?.strip_prefix("/ext/stream?")?;
    let url = url::Url::parse(&stream).ok()?;
    if url.fragment().is_some() || stream.chars().any(char::is_control) { return None }
    let mut pairs = HashMap::new();
    for (key, value) in url.query_pairs() {
        if !matches!(key.as_ref(), "id" | "format" | "player" | "jwt") || pairs.insert(key, value).is_some() {
            return None;
        }
    }
    signed_claims(pairs.get("jwt")?)?;
    (pairs.get("id")? == song && pairs.get("format")? == "raw").then_some(stream)
}
