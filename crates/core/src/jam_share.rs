//! Guests can stream from a temporary public share without a server account. Navidrome shares a
//! rolling playlist. When the account cannot make playlists, or the server only shares files,
//! [`tracks`] shares each requested song separately. The host is told each guest address through
//! [`JamShareEvent`]. An accepted provider song added to the playlist makes octo-fiesta fetch it.
//! Shares expire in 30 minutes and are renewed only on audio wakes. The host revokes them at the
//! end of the Jam or when the profile next opens after an interruption.
//!
//! A profile that never hosts a jam pays nothing: no timer, no request, one local read when it opens.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;

use futures_util::future::{select, Either};
use nori_tasks::{Notify, Tasks};
use nori_time::Duration;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::client::{Client, NetResult};
use crate::providers::subsonic::{Navidrome, Share};
pub use crate::providers::subsonic::ShareError;
use crate::transport::NetError;
use crate::Song;

/// What a jam's playlist is named with; nori's lists of playlists leave such playlists out.
const JAM_PLAYLIST: &str = "nori-jam-";

/// How long the share lasts from its start or its last extension: a host that died leaves it open no
/// longer.
const LASTS: Duration = Duration::from_secs(30 * 60);
/// How long after its last extension an audio wake extends the share again: well before it expires, so
/// an address a guest holds (its token carries the share's expiry as it was) outlives the next one.
const EXTEND_AFTER: Duration = Duration::from_secs(10 * 60);
/// Leave room to retry before expiry without asking a busy server on every audio wake.
const RETRY_EXTENSION_AFTER: Duration = Duration::from_secs(60);
/// What adding a provider's song may take: octo-fiesta fetches it, then waits up to 120 s for the
/// library scan, which it starts at most once per 30 s.
const PREPARE_MS: u32 = 150_000;
/// Before a provider's song is added again after its scan was missed: octo-fiesta's next scan.
const SCAN_MISSED_WAIT: Duration = Duration::from_secs(35);
/// The waits before a song is asked for again while the server is away: a minute in all.
const AWAY_S: [u64; 6] = [1, 2, 4, 8, 15, 30];

/// octo-fiesta's answers to adding a provider's song: it arrived but no scan listed it; the provider
/// failed.
const NOT_FOUND: i32 = 70;
const PROVIDER_FAILED: i32 = 10;

/// Each client sharing a profile database owns its own unfinished jams.
fn share_prefix(device: &str) -> String {
    format!("jam_share:{device}:")
}

/// Whether playlist `name` is a jam's ([`JamShare`]), which no list shows.
pub(crate) fn is_jam_playlist(name: &str) -> bool {
    name.starts_with(JAM_PLAYLIST)
}

/// How a jam's guests fetch the shared songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestFetch {
    /// From any byte: the server answers a request for part of a song with that part.
    FromAnyByte,
    /// Whole, from the start: the server answers a request for part of a song with that part labeled as
    /// the whole file (octo-fiesta in front of Navidrome).
    WholeFromStart,
}

/// Why guests skip a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// The provider would not give the song (octo-fiesta's error 10).
    ProviderFailed,
    /// The song arrived but the library did not list it, twice: its scan was missed (error 70).
    NotInLibrary,
    /// The server could not be asked, or refused (the log says why).
    Failed,
}

/// Where a queue entry stands for guests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedSong {
    /// A provider's song the server is fetching into its library.
    Preparing,
    /// Guests fetch it at `address`, its cover at `cover`; None when its album has no public cover
    /// address (the jam sends a small picture instead).
    Ready { address: String, cover: Option<String> },
    Skipped { why: Skip },
}

/// What the jam is told of its share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JamShareEvent {
    /// How guests fetch the share's songs, learned from the first song shared.
    Fetch { how: GuestFetch },
    /// Where the queue entry the jam numbers `entry` stands for guests now. A song's address changes
    /// when the share is extended.
    Song { entry: u64, state: SharedSong },
}

/// Told what becomes of a jam's share, on the thread its tasks run on.
pub trait JamShareHeard: Send + Sync {
    fn heard(&self, event: JamShareEvent);
}

/// The share and playlist of the jam the profile hosts, kept until they are deleted.
#[derive(Serialize, Deserialize)]
struct Left {
    #[serde(default)]
    playlist: Option<String>,
    share: Option<String>,
}

/// A running jam's share. Dropped without [`JamShare::end`], its share and playlist stay until the
/// profile next opens.
pub enum JamShare {
    Playlist(PlaylistShare),
    Tracks(tracks::TrackShares),
}

pub struct PlaylistShare {
    shared: Arc<Shared>,
}

mod tracks;

impl JamShare {
    pub fn add(&self, entry: u64, song: Song) {
        match self { Self::Playlist(p) => p.add(entry, song), Self::Tracks(t) => t.add(entry, song) }
    }
    pub fn remove(&self, entry: u64) {
        match self { Self::Playlist(p) => p.remove(entry), Self::Tracks(t) => t.remove(entry) }
    }
    pub fn woke(&self) {
        match self { Self::Playlist(p) => p.woke(), Self::Tracks(t) => t.woke() }
    }
    pub async fn end(&self) -> NetResult<()> {
        match self { Self::Playlist(p) => p.end().await, Self::Tracks(t) => t.end().await }
    }
}

struct Shared {
    client: Arc<Client>,
    tasks: Arc<dyn Tasks>,
    heard: Arc<dyn JamShareHeard>,
    navidrome: Navidrome,
    /// The playlist's name, which the share is described with.
    name: String,
    playlist: String,
    cleanup_key: String,
    share: Share,
    /// The playlist's edits and the reads of what the share holds, one at a time, so a read sees every
    /// edit before it.
    edits: futures_util::lock::Mutex<()>,
    state: Mutex<State>,
    ended: AtomicBool,
    told: Notify,
    /// The next eligible audio wake, on the tasks' clock (µs). MAX while a request is in flight.
    extend_at_us: AtomicI64,
}

#[derive(Default)]
struct State {
    /// The queue entries shared, by the jam's number for them.
    entries: HashMap<u64, Entry>,
    /// Each album's public cover address, once asked.
    covers: HashMap<String, Option<String>>,
    fetch: Option<GuestFetch>,
}

#[derive(Default)]
struct Entry {
    /// Its library song's id and album, once in the playlist.
    song: Option<(String, Option<String>)>,
    /// What guests were last told of it.
    told: Option<SharedSong>,
}

/// When a share made or extended now expires, Unix ms.
fn expiry() -> i64 {
    crate::db::now_ms() + LASTS.as_millis() as i64
}

/// `r`, with a server's "not found" counted as done: what was to be deleted is gone.
fn gone_ok(r: NetResult<()>) -> NetResult<()> {
    match r {
        Err(NetError::Api { code: NOT_FOUND, .. }) => Ok(()),
        r => r,
    }
}

impl Client {
    /// Selects the server's sharing method. Only a definite refusal to create or share a
    /// playlist triggers the fallback, so a lost response never creates a second public link.
    pub(crate) async fn start_jam_share(self: &Arc<Self>, device: &str, tasks: Arc<dyn Tasks>, heard: Arc<dyn JamShareHeard>) -> Result<JamShare, ShareError> {
        let kind = match self.navidrome().await {
            Ok(n) => n,
            Err(ShareError::NotNavidrome) if self.airsonic().await? => {
                return Ok(tracks::start(self.clone(), device, tasks, heard, false));
            }
            Err(ShareError::Failed(e)) if e.unserved() => return Err(ShareError::Probe(e)),
            Err(e) => return Err(e),
        };
        match self.start_playlist_share(device, tasks.clone(), heard.clone(), kind).await {
            Err(ShareError::Failed(NetError::Api { .. } | NetError::Http { status: 400 | 403 | 404 | 405 })) =>
                Ok(tracks::start(self.clone(), device, tasks, heard, true)),
            result => result,
        }
    }

    async fn start_playlist_share(self: &Arc<Self>, device: &str, tasks: Arc<dyn Tasks>, heard: Arc<dyn JamShareHeard>, navidrome: Navidrome) -> Result<JamShare, ShareError> {
        let name = format!("{JAM_PLAYLIST}{}", &nori_remote::new_id()[..8]);
        let playlist = self.create_playlist(&name).await?;
        let cleanup_key = format!("{}{playlist}", share_prefix(device));
        self.keep_left(&cleanup_key, &Left { playlist: Some(playlist.clone()), share: None })?;
        let share = match self.create_share(navidrome, &playlist, &name, expiry()).await {
            Ok(share) => share,
            Err(e) => {
                let _ = self.delete_jam(&cleanup_key, Some(&playlist), None).await;
                return Err(e);
            }
        };
        self.keep_left(&cleanup_key, &Left { playlist: Some(playlist.clone()), share: Some(share.id.clone()) })?;
        let shared = Arc::new(Shared {
            client: self.clone(),
            tasks: tasks.clone(),
            heard,
            navidrome,
            name,
            playlist,
            cleanup_key,
            share,
            edits: Default::default(),
            state: Default::default(),
            ended: AtomicBool::new(false),
            told: Notify::default(),
            extend_at_us: AtomicI64::new(tasks.now_us() + EXTEND_AFTER.as_micros() as i64),
        });
        Ok(JamShare::Playlist(PlaylistShare { shared }))
    }

    /// Snapshot before this device can host again. Network cleanup can finish after a new jam starts.
    pub(crate) fn clean_jam_leftovers(self: &Arc<Self>, device: &str) -> impl Future<Output = NetResult<()>> + Send + 'static {
        let leftovers = self.left(device);
        let client = self.clone();
        async move {
            let mut result = Ok(());
            for (key, left) in leftovers? {
                let deleted = client.delete_jam(&key, left.playlist.as_deref(), left.share.as_deref()).await;
                result = result.and(deleted);
            }
            result
        }
    }

    async fn delete_jam(&self, key: &str, playlist: Option<&str>, share: Option<&str>) -> NetResult<()> {
        if let Some(share) = share {
            gone_ok(self.delete_share(share).await)?;
        }
        if let Some(playlist) = playlist { gone_ok(self.delete_playlist(playlist).await)?; }
        Ok(crate::db::kv_delete(&self.core.db.lock(), key)?)
    }

    fn left(&self, device: &str) -> NetResult<Vec<(String, Left)>> {
        let prefix = share_prefix(device);
        let db = self.core.db.lock();
        let mut query = db.prepare_cached("SELECT key,value FROM kv WHERE server=sid() AND key GLOB 'jam_share:*'")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(crate::db::decoded(rows, "unfinished jams")?.into_iter().filter_map(|(key, json)| {
            let left: Left = serde_json::from_str(&json).ok()?;
            let suffix = left.playlist.clone().or_else(|| Some(format!("track:{}", left.share.as_ref()?)))?;
            (key.strip_prefix(&prefix) == Some(&suffix)).then_some((key, left))
        }).collect())
    }

    fn keep_left(&self, key: &str, left: &Left) -> NetResult<()> {
        let json = serde_json::to_string(left).map_err(|e| NetError::Parse { reason: e.to_string() })?;
        Ok(crate::db::kv_put(&self.core.db.lock(), key, &json)?)
    }
}

impl PlaylistShare {
    /// The queue entry the jam numbers `entry` holds `song`: added to the playlist, then told
    /// ([`SharedSong::Ready`]). A provider's song is prepared first ([`SharedSong::Preparing`]): only add
    /// one the host accepted, since adding it makes the server download it.
    pub fn add(&self, entry: u64, song: Song) {
        self.shared.state.lock().entries.insert(entry, Entry::default());
        let shared = self.shared.clone();
        self.shared.tasks.spawn(Box::pin(async move { shared.add(entry, song).await }));
    }

    /// The queue entry `entry` left the queue (played, or taken out): its song leaves the share, and a
    /// guest's request for it is refused from then on (a stream already running finishes).
    pub fn remove(&self, entry: u64) {
        let song = self.shared.state.lock().entries.remove(&entry).and_then(|e| e.song).map(|(id, _)| id);
        if let Some(id) = song {
            let shared = self.shared.clone();
            self.shared.tasks.spawn(Box::pin(async move { shared.take_out(&id).await }));
        }
    }

    /// Only playback renews a share. A failed request waits for another eligible audio wake.
    pub fn woke(&self) {
        let s = &self.shared;
        let at = s.extend_at_us.load(Ordering::Relaxed);
        if s.tasks.now_us() < at || s.ended() || s.extend_at_us.compare_exchange(at, i64::MAX, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return;
        }
        let shared = self.shared.clone();
        s.tasks.spawn(Box::pin(async move { shared.extend().await }));
    }

    /// Ends the share: nothing more is added, told or extended, and the share and the playlist are
    /// deleted. A failure leaves them for [`Client::clean_jam_leftovers`].
    pub async fn end(&self) -> NetResult<()> {
        self.shared.stop();
        let s = &self.shared;
        let _edit = s.edits.lock().await;
        s.client.delete_jam(&s.cleanup_key, Some(&s.playlist), Some(&s.share.id)).await
    }
}

impl Drop for PlaylistShare {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl Shared {
    fn stop(&self) {
        self.ended.store(true, Ordering::Release);
        self.told.notify();
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// `f`'s output; None once the share ended first, which drops `f` (a request is called off).
    async fn unless_ended<F: Future>(&self, f: F) -> Option<F::Output> {
        let ended = self.told.until(|| self.ended());
        match select(std::pin::pin!(f), std::pin::pin!(ended)).await {
            Either::Left((out, _)) => Some(out),
            Either::Right(_) => None,
        }
    }

    /// Tells the jam where `entry` stands, when it is still shared and that changed.
    fn tell(&self, entry: u64, state: SharedSong) {
        {
            let mut s = self.state.lock();
            let Some(e) = s.entries.get_mut(&entry) else { return };
            if e.told.as_ref() == Some(&state) {
                return;
            }
            e.told = Some(state.clone());
        }
        self.heard.heard(JamShareEvent::Song { entry, state });
    }

    async fn add(self: Arc<Self>, entry: u64, song: Song) {
        // From a public link: a guest plays it from there too.
        if let (true, Some(address)) = (nori_model::is_shared(&song.id), &song.path) {
            let cover = song.cover_art.as_deref().and_then(|c| crate::covers::own_address(c, 600));
            return self.tell(entry, SharedSong::Ready { address: address.clone(), cover });
        }
        let added = if song.is_provider() {
            self.tell(entry, SharedSong::Preparing);
            self.prepare(entry, &song.id).await
        } else {
            // Tried before, it may have been added though the answer was lost.
            let tried = AtomicBool::new(false);
            let add = || async {
                let _edit = self.edits.lock().await;
                // The queue can hold the song twice, the playlist a copy for each.
                let others = || self.state.lock().entries.values().filter(|e| e.song.as_ref().is_some_and(|(id, _)| *id == song.id)).count();
                let added = tried.swap(true, Ordering::Relaxed) && self.client.playlist_song_ids(&self.playlist).await?.iter().filter(|id| **id == song.id).count() > others();
                if !added {
                    self.client.add_to_playlist(&self.playlist, &song.id, 0).await?;
                }
                if let Some(e) = self.state.lock().entries.get_mut(&entry) {
                    e.song = Some((song.id.clone(), song.album_id.clone()));
                }
                Ok(())
            };
            match self.reached(|| self.shares(entry), add).await {
                None => return,
                Some(Ok(())) => Some(Ok(song)),
                Some(Err(e)) => {
                    crate::alog::info(&format!("jam share: {} not added: {e}", song.id));
                    Some(Err(Skip::Failed))
                }
            }
        };
        let library = match added {
            None => return,
            Some(Err(why)) => return self.tell(entry, SharedSong::Skipped { why }),
            Some(Ok(library)) => library,
        };
        let shared = match self.state.lock().entries.get_mut(&entry) {
            Some(e) => {
                e.song = Some((library.id.clone(), library.album_id.clone()));
                true
            }
            None => false,
        };
        if shared {
            self.refresh().await;
        } else {
            // Taken out of the queue meanwhile.
            self.take_out(&library.id).await;
        }
    }

    /// Whether `entry` is in the queue still.
    fn shares(&self, entry: u64) -> bool {
        self.state.lock().entries.contains_key(&entry)
    }

    /// What `ask` answers, asked again while the server is away and what it is for is `wanted` ([`AWAY_S`]): a
    /// phone changes networks in the middle of a jam. None once the share ended.
    async fn reached<T, F: Future<Output = NetResult<T>>>(&self, wanted: impl Fn() -> bool, ask: impl Fn() -> F) -> Option<NetResult<T>> {
        for wait in AWAY_S.map(Duration::from_secs) {
            match self.unless_ended(ask()).await? {
                Err(e) if e.unserved() && wanted() => self.unless_ended(self.tasks.sleep(wait)).await?,
                answer => return Some(answer),
            }
        }
        self.unless_ended(ask()).await
    }

    /// Adds provider song `id` to the playlist, which has octo-fiesta fetch it into the library: the
    /// library song it became, or why guests skip it. Its scan missed, it is added once more after
    /// octo-fiesta's next scan. None once the share ended.
    async fn prepare(&self, entry: u64, id: &str) -> Option<Result<Song, Skip>> {
        let mut missed = false;
        loop {
            let why = match self.reached(|| self.shares(entry), || self.client.add_to_playlist(&self.playlist, id, PREPARE_MS)).await? {
                Ok(()) => break,
                Err(NetError::Api { code: NOT_FOUND, .. }) if !missed => {
                    missed = true;
                    self.unless_ended(self.tasks.sleep(SCAN_MISSED_WAIT)).await?;
                    continue;
                }
                Err(NetError::Api { code: NOT_FOUND, .. }) => Skip::NotInLibrary,
                Err(NetError::Api { code: PROVIDER_FAILED, .. }) => Skip::ProviderFailed,
                Err(e) => {
                    crate::alog::info(&format!("jam share: {id} not prepared: {e}"));
                    Skip::Failed
                }
            };
            return Some(Err(why));
        }
        // octo-fiesta answers a provider's id it fetched with the library song.
        let song = self.reached(|| self.shares(entry), || self.client.song_now(id)).await?;
        Some(match song {
            Ok(s) if !s.is_provider() => Ok(s),
            Ok(_) => Err(Skip::NotInLibrary),
            Err(e) => {
                crate::alog::info(&format!("jam share: {id} prepared, not found: {e}"));
                Err(Skip::Failed)
            }
        })
    }

    /// Takes one copy of library song `id` out of the playlist.
    async fn take_out(&self, id: &str) {
        let _edit = self.edits.lock().await;
        if self.ended() {
            return;
        }
        let removed = match self.client.playlist_song_ids(&self.playlist).await {
            Ok(ids) => match ids.iter().position(|s| s == id) {
                Some(index) => self.client.remove_from_playlist(&self.playlist, index).await,
                None => Ok(()),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = removed {
            crate::alog::info(&format!("jam share: {id} not taken out: {e}"));
        }
    }

    /// Reads what the share holds now and tells the jam each entry's address and cover; learns how
    /// guests fetch from the first song.
    async fn refresh(&self) {
        // Read under the edits' turn, which is let go of while the server is away.
        let read = || async {
            let edit = self.edits.lock().await;
            Ok((edit, self.client.shared_paths(&self.share).await?))
        };
        let (_edit, paths) = match self.reached(|| true, read).await {
            None => return,
            Some(Ok(read)) => read,
            Some(Err(e)) => {
                crate::alog::info(&format!("jam share: not read: {e}"));
                // Allow another route for pending entries. A failed read does not invalidate
                // addresses we already sent, and a later refresh can still recover.
                let pending: Vec<_> = self.state.lock().entries.iter()
                    .filter(|(_, e)| e.song.is_some() && !matches!(e.told, Some(SharedSong::Ready { .. })))
                    .map(|(&entry, _)| entry).collect();
                for entry in pending {
                    self.tell(entry, SharedSong::Skipped { why: Skip::Failed });
                }
                return;
            }
        };
        // Each address names the song it streams: guests are told an address only for its own song.
        let at: HashMap<String, &str> = paths.iter().filter_map(|p| Some((shared_song(p)?, p.as_str()))).collect();
        let unknown = self.state.lock().fetch.is_none();
        let shared: Vec<_> = {
            let s = self.state.lock();
            s.entries.iter().filter_map(|(&entry, e)| {
                let (id, album) = e.song.as_ref()?;
                Some((entry, at.get(id).copied(), album.clone()))
            }).collect()
        };
        if let (true, Some(first)) = (unknown, shared.iter().find_map(|(_, path, _)| *path)) {
            self.learn_fetch(first).await;
        }
        for (entry, path, album) in shared {
            let Some(path) = path else {
                self.tell(entry, SharedSong::Skipped { why: Skip::Failed });
                continue;
            };
            let cover = match album {
                Some(album) => self.cover(&album).await,
                None => None,
            };
            self.tell(entry, SharedSong::Ready { address: self.client.public_address(path), cover });
        }
    }

    /// Asks the server for part of the song at `path` and tells the jam how guests must fetch.
    async fn learn_fetch(&self, path: &str) {
        let how = match self.client.answers_parts(path).await {
            Ok(true) => GuestFetch::FromAnyByte,
            Ok(false) => GuestFetch::WholeFromStart,
            Err(e) => return crate::alog::info(&format!("jam share: how guests fetch not learned: {e}")),
        };
        self.state.lock().fetch = Some(how);
        self.heard.heard(JamShareEvent::Fetch { how });
    }

    /// Album `id`'s public cover address, asked once; None when it has none or could not be asked.
    async fn cover(&self, id: &str) -> Option<String> {
        if let Some(cover) = self.state.lock().covers.get(id) {
            return cover.clone();
        }
        match self.client.album_cover(id).await {
            Ok(cover) => {
                self.state.lock().covers.insert(id.to_string(), cover.clone());
                cover
            }
            Err(e) => {
                crate::alog::info(&format!("jam share: album {id}'s cover not asked: {e}"));
                None
            }
        }
    }

    /// Extends the share to [`LASTS`] from now and tells the new addresses.
    async fn extend(&self) {
        let next = match self.unless_ended(self.client.extend_share(self.navidrome, &self.share, &self.name, expiry())).await {
            Some(Ok(())) => {
                let next = self.tasks.now_us() + EXTEND_AFTER.as_micros() as i64;
                self.refresh().await;
                next
            }
            Some(Err(e)) => {
                crate::alog::info(&format!("jam share: not extended: {e:?}"));
                self.tasks.now_us() + RETRY_EXTENSION_AFTER.as_micros() as i64
            }
            None => return,
        };
        self.extend_at_us.store(next, Ordering::Release);
    }
}

/// Only forward a compact signed token in the public URL. The server verifies its signature.
fn signed_claims(token: &str) -> Option<&str> {
    let mut parts = token.split('.');
    let (header, claims, signature) = (parts.next()?, parts.next()?, parts.next()?);
    let valid = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
    (parts.next().is_none() && valid(header) && valid(claims.trim_end_matches('=')) && valid(signature)).then_some(claims)
}

/// The library song a share's address streams: Navidrome's address ends in a token whose claims name
/// it (`id`); None for an address that does not say.
fn shared_song(path: &str) -> Option<String> {
    use base64::Engine;
    let token = path.strip_prefix("/share/s/")?;
    let claims = signed_claims(token)?;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(claims.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
    claims.get("id")?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests;
