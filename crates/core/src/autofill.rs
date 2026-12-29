//! Autofill fetches (songs or albums from the server). When to fetch is nori-queue's.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures_util::future::join_all;

use crate::cache_policy::{Page, Read};
use crate::client::Client;
use crate::settings::{AutoFillBasis, AutoFillKind};
use crate::similar::Seed;
use crate::{ItemKey, Keyed, Song};

pub use nori_queue::autofill::*;

/// Songs autofill appends. Handed back to [`Client::autofill_arrived`].
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Refill {
    pub songs: Vec<Song>,
    /// What the rotation ([`rank`]) chose, counted as used once the songs are appended: these songs, or
    /// the album `album` names. None for a shuffle's random fill.
    pub picked: Option<Picked>,
    /// The album the rotation picked.
    pub album: Option<ItemKey>,
    /// Checked on the fetch task so the player only rescans after another queue edit.
    pub checked: Option<RefillCheck>,
}

/// The accepted songs for a platform player to mirror, and whether a pending Next still applies.
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Filled {
    pub at: u32,
    pub songs: Vec<Song>,
    pub skip: bool,
}

impl Refill {
    /// Random songs, which no rotation picked.
    fn random(songs: Vec<Song>) -> Refill {
        Refill { songs, ..Refill::default() }
    }

    /// What the rotation picked, as its rows name them ([`ItemKey::text`]).
    fn picks(&self) -> Vec<String> {
        match self.picked {
            Some(Picked::Songs) => self.songs.iter().map(|s| s.key().text().into_owned()).collect(),
            Some(Picked::Album) => self.album.iter().map(|a| a.text().into_owned()).collect(),
            None => Vec::new(),
        }
    }
}

impl Client {
    /// The cached page if any, else the server's.
    pub(crate) async fn first(&self, read: Read) -> Got<Page> {
        if let Ok(stored) = self.read_stored(read.clone()) {
            if let Some(p) = stored.page {
                return Ok(p);
            }
        }
        self.read_now(read).await
    }

    pub(crate) async fn songs(&self, read: Read) -> Got<Vec<Song>> {
        Ok(self.read_now(read).await?.songs())
    }

    async fn artist_albums(&self, seed: &Song) -> Got<Vec<crate::Album>> {
        let Some(id) = seed.artist_id.clone() else { return Ok(Vec::new()) };
        Ok(self.first_in_source(&seed.key(), Read::ArtistById { id }).await?.albums())
    }

    /// The songs of album `album`, from its source, as playing it there does ([`Client::album_songs_of`]).
    /// With `remote` the source is always asked: an index that never saw a provider's songs can't say
    /// that the server adds none to the album.
    pub(crate) async fn album_songs_keyed(&self, album: &ItemKey, remote: bool) -> Got<Vec<Song>> {
        if remote {
            return Ok(self.first_in_source(album, Read::AlbumSongs { id: album.id.clone() }).await?.songs());
        }
        let other = self.other_source(album)?;
        let songs = other.as_deref().unwrap_or(self).album_songs_of(album.id.clone()).await?;
        Ok(crate::sources::songs_of_source(songs, &album.source))
    }

    /// Up to [`SONGS`] songs following `seeds` (the latest first) by `basis`, none `left_out`: drawn near
    /// them, or the source's by the first ranked by [`rank`].
    async fn next_songs(&self, seeds: &[Song], basis: AutoFillBasis, ids: &[ItemKey], left_out: &HashSet<ItemKey>, allowed: Allowed) -> Vec<Song> {
        let seed = &seeds[0];
        let offered = match basis {
            AutoFillBasis::Similar => return self.near(&similar_seeds(seeds), SONGS, left_out, &self.tail(ids), |s| allowed.song(s)).await.unwrap_or_default(),
            AutoFillBasis::Artist => self.artist_top(seed, allowed).await,
            AutoFillBasis::Genre => match &seed.genre {
                Some(g) => self.drawn_of_genre(g).await,
                None => Ok(Vec::new()),
            },
            // From the local index: Subsonic has no songs-by-decade call.
            AutoFillBasis::Era => Ok(match era(seed) {
                Some((from, to)) => shuffled(self.core.browse_songs("playCount".into(), true, false, from, to, 0, 100).unwrap_or_default()),
                None => Vec::new(),
            }),
        };
        let offered: Vec<Song> = offered.unwrap_or_default().into_iter().filter(|s| !left_out.contains(&s.key()) && allowed.song(s)).collect();
        let order = self.turns(Picked::Songs, offered.iter().map(Keyed::key).collect());
        let mut by_key: HashMap<ItemKey, Song> = offered.into_iter().map(|s| (s.key(), s)).collect();
        order.into_iter().filter_map(|id| by_key.remove(&id)).take(SONGS).collect()
    }

    /// Songs of genre `genre` drawn from all of it, in no order; where the server draws none, its first ones.
    async fn drawn_of_genre(&self, genre: &str) -> Got<Vec<Song>> {
        match self.songs(Read::RandomSongs { size: 100, genre: Some(genre.into()) }).await {
            Ok(drawn) if !drawn.is_empty() => Ok(drawn),
            _ => self.songs(Read::SongsByGenre { genre: genre.into(), count: 100, offset: 0 }).await.map(shuffled),
        }
    }

    /// The top songs of `seed`'s artist, else the songs of its first three albums.
    async fn artist_top(&self, seed: &Song, allowed: Allowed) -> Got<Vec<Song>> {
        let top = self.first_in_source(&seed.key(), Read::TopSongs { name: seed.artist.clone(), id: seed.artist_id.clone() }).await?.songs();
        if !top.is_empty() {
            return Ok(top);
        }
        let albums: Vec<ItemKey> = self.artist_albums(seed).await?.iter().take(3).map(Keyed::key).collect();
        let reads = albums.iter().map(|a| self.album_songs_keyed(a, allowed.remote));
        let mut all = Vec::new();
        for songs in join_all(reads).await {
            all.extend(songs?);
        }
        Ok(all)
    }

    /// The queue's last [`TAIL`] songs, the latest last.
    fn tail(&self, ids: &[ItemKey]) -> Vec<Song> {
        ids.iter().rev().take(TAIL).rev().filter_map(|id| self.core.session.song(id)).collect()
    }

    /// Candidate albums for `basis`, following `seeds` (the latest first).
    async fn album_candidates(&self, seeds: &[Song], basis: AutoFillBasis, queue: &[ItemKey], left_out: &HashSet<ItemKey>, allowed: Allowed) -> Got<Vec<ItemKey>> {
        let seed = &seeds[0];
        let ids = |v: Vec<crate::Album>| v.into_iter().filter(|a| allowed.album(a)).map(|a| a.key()).collect::<Vec<_>>();
        Ok(match basis {
            AutoFillBasis::Artist => ids(self.artist_albums(seed).await?),
            AutoFillBasis::Genre => match &seed.genre {
                Some(g) => {
                    let mut seen = HashSet::new();
                    let songs = self.drawn_of_genre(g).await?.into_iter().filter(|s| allowed.song(s));
                    songs.filter_map(|s| Some(ItemKey { id: s.album_id?, source: s.source })).filter(|a| seen.insert(a.clone())).collect()
                }
                None => Vec::new(),
            },
            AutoFillBasis::Era => match era(seed) {
                Some((from, to)) => shuffled(ids(self.first(Read::AlbumsByYear { from: from as i32, to: to as i32, size: 30, offset: 0 }).await?.albums())),
                None => Vec::new(),
            },
            // Albums of songs drawn near the seeds.
            AutoFillBasis::Similar => {
                let mut seen = HashSet::new();
                let near = self.near(&similar_seeds(seeds), ALBUM_TRIES * 4, left_out, &self.tail(queue), |s| allowed.song(s)).await?;
                near.into_iter().filter_map(|s| Some(ItemKey { id: s.album_id?, source: s.source })).filter(|a| seen.insert(a.clone())).collect()
            }
        })
    }

    /// One whole album not already queued or played, ranked by [`rank`]: the first with at least
    /// [`ALBUM_MIN`] songs. None when every one is shorter (singles).
    async fn next_album(&self, seeds: &[Song], basis: AutoFillBasis, queue: &[ItemKey], left_out: &HashSet<ItemKey>, allowed: Allowed) -> Refill {
        let played = self.core.session.queued_albums(queue, allowed.remote);
        let candidates = self.album_candidates(seeds, basis, queue, left_out, allowed).await.unwrap_or_default();
        let seed_albums: HashSet<ItemKey> = seeds.iter().filter_map(|s| Some(ItemKey { source: s.source.clone(), id: s.album_id.clone()? })).collect();
        let pool: Vec<ItemKey> = candidates.into_iter().filter(|a| !seed_albums.contains(a) && !played.ids.contains(a)).collect();
        let ranked = self.turns(Picked::Album, pool);
        // Fetched concurrently, chosen in ranked order.
        let picks: Vec<ItemKey> = ranked.into_iter().take(ALBUM_TRIES).collect();
        let reads = join_all(picks.iter().map(|pick| self.album_songs_keyed(pick, allowed.remote))).await;
        for (pick, read) in picks.into_iter().zip(reads) {
            let Ok(mut songs) = read else { continue };
            if played.overlaps(&songs) {
                continue;
            }
            songs.retain(|s| !left_out.contains(&s.key()) && allowed.song(s));
            if songs.len() >= ALBUM_MIN {
                return Refill { songs, picked: Some(Picked::Album), album: Some(pick), checked: None };
            }
        }
        Refill::default()
    }

    /// `candidates` ranked by recent use ([`rank`], over the names the rotation's rows give them,
    /// [`ItemKey::text`]); unchanged if the database read fails.
    fn turns(&self, kind: Picked, candidates: Vec<ItemKey>) -> Vec<ItemKey> {
        let c = self.core.db.lock();
        let now = crate::db::now_ms();
        let used = match kind {
            Picked::Album => album_use(&c, now),
            Picked::Songs => song_use(&c, now),
        };
        let Ok(used) = used else { return candidates };
        let names: Vec<String> = candidates.iter().map(|k| k.text().into_owned()).collect();
        let mut named: HashMap<String, ItemKey> = candidates.into_iter().map(|k| (k.text().into_owned(), k)).collect();
        rank(names, &used, now, seed_now()).into_iter().filter_map(|n| named.remove(&n)).collect()
    }

    /// The songs autofill never adds: the queue's, `ids`, and those excluded from mixes.
    fn left_out(&self, ids: &[ItemKey]) -> HashSet<ItemKey> {
        let excluded = self.core.mix_excluded_songs().unwrap_or_default();
        ids.iter().cloned().chain(excluded).collect()
    }

    /// The songs of albums tagged live, which autofill leaves out unless `allowed`; none when they are.
    fn live_left_out(&self, allowed: Allowed) -> Vec<ItemKey> {
        if allowed.live {
            return Vec::new();
        }
        self.core.live_album_songs().unwrap_or_else(|e| {
            crate::alog::info(&format!("autofill: live songs: {e}"));
            Vec::new()
        })
    }

    /// The seeds for `chosen`, the queue's songs a refill follows on from (the latest first): each one's
    /// library song ([`Client::library_seed`]), and with `remote` a provider song itself before it.
    fn seeds(&self, chosen: Vec<Song>, ids: &[ItemKey], remote: bool) -> Vec<Song> {
        let mut seeds: Vec<Song> = Vec::new();
        for song in chosen {
            let provider = (remote && !in_library(&song)).then(|| song.clone());
            for s in provider.into_iter().chain(self.library_seed(song, ids)) {
                if !seeds.iter().any(|known| known.key() == s.key()) {
                    seeds.push(s);
                }
            }
        }
        seeds
    }

    /// A library seed for `last`: itself if in the library, else a library song by the same artist, else
    /// the queue's last library song. Provider seeds would yield provider songs, which the server downloads.
    fn library_seed(&self, last: Song, ids: &[ItemKey]) -> Option<Song> {
        if in_library(&last) {
            return Some(last);
        }
        let artist = last.artist.trim();
        let same_artist = (!artist.is_empty())
            .then(|| self.core.local_search(artist.to_string(), 50).ok())
            .flatten()
            .and_then(|found| found.songs.into_iter().find(|s| in_library(s) && s.artist.trim().eq_ignore_ascii_case(artist)));
        same_artist.or_else(|| ids.iter().rev().filter_map(|id| self.core.session.song(id)).find(in_library))
    }

    /// `count` whole random library albums not already queued, those `allowed`.
    async fn random_albums(&self, ids: &[ItemKey], count: usize, allowed: Allowed) -> Vec<Song> {
        let queued = self.core.session.queued_albums(ids, false);
        let read = Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: crate::actions::SHUFFLE_ALBUMS, offset: 0, genre: None };
        let albums = self.read_now(read).await.map(Page::albums).unwrap_or_default().into_iter().filter(|a| !queued.ids.contains(&a.key()) && allowed.album(a)).collect();
        let mut fresh = self.library_albums(albums, count, |songs| !queued.overlaps(songs)).await;
        fresh.retain(|s| allowed.song(s));
        fresh
    }

    /// Random library songs, without those `left_out`.
    async fn random_library_songs(&self, left_out: &HashSet<ItemKey>, allowed: Allowed) -> Vec<Song> {
        let offered = match self.library_draw(50, left_out) {
            Some(songs) => songs,
            None => self.songs(Read::RandomSongs { size: 50, genre: None }).await.unwrap_or_default(),
        };
        offered.into_iter().filter(|s| !left_out.contains(&s.key()) && allowed.song(s)).take(SONGS).collect()
    }
}

/// Whether `s` is a library song, not a provider's (playing one makes the server download it).
fn in_library(s: &Song) -> bool {
    !s.is_provider()
}

/// What autofill may queue.
#[derive(Clone, Copy)]
struct Allowed {
    /// Provider songs.
    remote: bool,
    /// Live songs and albums.
    live: bool,
}

impl Allowed {
    /// What the library's shuffles go on with, whatever the settings.
    const SHUFFLE: Allowed = Allowed { remote: false, live: true };

    fn song(self, s: &Song) -> bool {
        (self.remote || in_library(s)) && (self.live || !s.is_live())
    }

    fn album(self, a: &crate::Album) -> bool {
        (self.remote || !a.is_provider()) && (self.live || !a.is_live())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// What a plugin plays when the queue ended (it played out, nothing refilled it): songs to append
    /// and play, which may be provider songs only as autofill's may. Empty while no plugin decides.
    pub async fn queue_ended(&self, last: Option<ItemKey>) -> Vec<Song> {
        let Some(d) = self.core.session.deciders() else { return Vec::new() };
        let last = last.and_then(|id| self.core.session.song(&id));
        let Some(named) = d.queue_ended(last.as_ref()).await else { return Vec::new() };
        let (remote, live) = self.settings().in_effect(|p| (p.auto_fill_remote, p.auto_fill_live));
        let allowed = Allowed { remote, live };
        let left_out = self.live_left_out(allowed).into_iter().collect();
        let songs = self.resolved(named, &[], &left_out, allowed).await;
        self.core.session.register(songs.clone());
        songs
    }

    /// What to append after the queue's end, per the autofill settings. Empty on failure or an unknown seed.
    pub async fn autofill(&self) -> Arc<Refill> {
        let (kind, basis, remote) =
            self.settings().in_effect(|p| (p.auto_fill, p.auto_fill_basis, p.auto_fill_remote));
        Arc::new(self.autofill_as(kind, basis, remote).await)
    }

    /// Append to the queue that asked, in the same step as the platform player. Only the picks
    /// that actually joined count towards rotation. Their database write runs off the caller's thread.
    pub fn autofill_arrived(&self, end: QueueEnd, fresh: Arc<Refill>) -> Option<Filled> {
        let mut fresh = Arc::unwrap_or_clone(fresh);
        let (at, skip) = self.core.session.append_refill(&end, &mut fresh.songs, fresh.checked.take())?;
        if let Some(kind) = fresh.picked {
            let (db, picks, now) = (self.core.db.clone(), fresh.picks(), crate::db::now_ms());
            self.settings().writer.run(move || {
                if let Err(e) = note(&db.lock(), kind, &picks, now) {
                    crate::alog::info(&format!("autofill: saving picks: {e}"));
                }
            });
        }
        Some(Filled { at, songs: fresh.songs, skip })
    }
}

impl Client {
    pub(crate) async fn autofill_as(&self, kind: Option<AutoFillKind>, basis: AutoFillBasis, remote: bool) -> Refill {
        let began = nori_time::Instant::now();
        let allowed = Allowed { remote, live: self.settings().in_effect(|p| p.auto_fill_live) };
        let ids = self.core.session.playlist(|p| p.play_order().map(|i| p.ids()[i].clone()).collect::<Vec<_>>());
        let fresh = self.autofill_from(kind, basis, allowed, &ids).await;
        let mut fresh = self.decided_fill(fresh, allowed, ids).await;
        if !fresh.songs.is_empty() {
            fresh.checked = Some(self.core.session.check_refill(&fresh.songs));
        }
        crate::alog::info(&format!("autofill: {} songs in {} ms (kind {kind:?}, basis {basis:?})", fresh.songs.len(), began.elapsed().as_millis()));
        fresh
    }

    /// Provider songs, where `allowed`, may also seed, beside their library seeds.
    /// With autofill off (`kind` None) only a shuffle queue refills.
    async fn autofill_from(&self, kind: Option<AutoFillKind>, basis: AutoFillBasis, allowed: Allowed, ids: &[ItemKey]) -> Refill {
        let mut left_out = self.left_out(ids);
        // Shuffle queues continue as they began, from the library only, whatever the setting.
        match self.core.session.origin().map(|o| o.kind) {
            Some(crate::OriginKind::ShuffleSongs) => {
                return Refill::random(self.random_library_songs(&left_out, Allowed::SHUFFLE).await);
            }
            Some(crate::OriginKind::ShuffleAlbums) => {
                return Refill::random(self.random_albums(ids, RANDOM_ALBUMS as usize, Allowed::SHUFFLE).await);
            }
            _ => {}
        }
        let Some(kind) = kind else { return Refill::default() };
        let chosen: Vec<Song> = self.core.session.autofill_seeds().iter().filter_map(|id| self.core.session.song(id)).collect();
        if chosen.is_empty() {
            return Refill::default();
        }
        left_out.extend(self.live_left_out(allowed));
        let seeds = self.seeds(chosen, ids, allowed.remote);
        if !seeds.is_empty() {
            let fresh = self.fresh_from(&seeds, kind, basis, ids, &left_out, allowed).await;
            if !fresh.songs.is_empty() {
                return fresh;
            }
        }
        // Nothing follows on from the queue: songs at random, or a whole album as the setting asks.
        match kind {
            AutoFillKind::Songs => Refill::random(self.random_library_songs(&left_out, allowed).await),
            AutoFillKind::Albums => Refill::random(self.random_albums(ids, 1, allowed).await),
        }
    }

    /// `nori`'s refill, or the songs a plugin picks instead: those it names that resolve, aren't queued
    /// and autofill may queue (`allowed`).
    async fn decided_fill(&self, nori: Refill, allowed: Allowed, ids: Vec<ItemKey>) -> Refill {
        let Some(d) = self.core.session.deciders() else { return nori };
        let tail: Vec<Song> = ids.iter().rev().take(TAIL).rev().map(|id| self.core.session.song(id).unwrap_or_else(|| Song::only_key(id.clone()))).collect();
        let picks: Vec<String> = nori.songs.iter().map(|s| s.id.clone()).collect();
        let Some(named) = d.autofill(&tail, &picks, SONGS as u32).await.filter(|n| *n != picks) else { return nori };
        let mut left_out: HashSet<ItemKey> = self.live_left_out(allowed).into_iter().collect();
        // A shuffle's own refill may hold live songs, which a plugin may keep.
        for s in &nori.songs {
            left_out.remove(&s.key());
        }
        left_out.extend(ids);
        let songs = self.resolved(named, &nori.songs, &left_out, allowed).await;
        if songs.is_empty() {
            return nori;
        }
        Refill::random(songs)
    }

    /// The songs a plugin names by `ids`, from `known` (nori's own picks, which may stay) or the profile's
    /// own source, each once, without those `left_out` and those not `allowed`.
    async fn resolved(&self, ids: Vec<String>, known: &[Song], left_out: &HashSet<ItemKey>, allowed: Allowed) -> Vec<Song> {
        let mut out: Vec<Song> = Vec::new();
        for id in ids.into_iter().take(SONGS) {
            let known = known.iter().find(|s| s.id == id).cloned();
            let key = known.as_ref().map_or_else(|| ItemKey::own(&id), Keyed::key);
            if left_out.contains(&key) || out.iter().any(|s| s.key() == key) {
                continue;
            }
            if let Some(s) = known {
                out.push(s);
                continue;
            }
            // An unaccepted suggestion is not registered. A plugin can still name an indexed
            // song, including while its server is unreachable.
            let song = match self.core.session.song(&key).or_else(|| self.core.indexed_song_of(&key)) {
                Some(s) => Some(s),
                None => self.songs(Read::SongById { id }).await.ok().and_then(|v| v.into_iter().next()),
            };
            out.extend(song.filter(|s| allowed.song(s)));
        }
        out
    }

    /// The refill following `seeds` (the latest first), without the songs `left_out` ([`Client::left_out`]).
    async fn fresh_from(&self, seeds: &[Song], kind: AutoFillKind, basis: AutoFillBasis, queue: &[ItemKey], left_out: &HashSet<ItemKey>, allowed: Allowed) -> Refill {
        match kind {
            AutoFillKind::Albums => self.next_album(seeds, basis, queue, left_out, allowed).await,
            AutoFillKind::Songs => Refill { songs: self.next_songs(seeds, basis, queue, left_out, allowed).await, picked: Some(Picked::Songs), ..Refill::default() },
        }
    }
}

/// `seeds` as a radio's.
fn similar_seeds(seeds: &[Song]) -> Vec<Seed> {
    seeds.iter().map(|s| Seed::Queued(Box::new(s.clone()))).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;

    /// Queues `ids` on `c` from `start`.
    fn queued(c: &Client, ids: &[&str], start: u32) {
        c.core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(start), false, None);
    }

    /// The server's similar songs, by (id, album id).
    fn songs_json(ids: &[(&str, &str)]) -> String {
        let s: Vec<String> = ids.iter().map(|(i, a)| format!(r#"{{"id":"{i}","title":"{i}","albumId":"{a}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","similarSongs":{{"song":[{}]}}}}}}"#, s.join(","))
    }

    /// The server's similar songs, by (id, artist id).
    fn by_artists_json(ids: &[(&str, &str)]) -> String {
        let s: Vec<String> = ids.iter().map(|(i, a)| format!(r#"{{"id":"{i}","title":"{i}","artist":"{a}","artistId":"{a}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","similarSongs":{{"song":[{}]}}}}}}"#, s.join(","))
    }

    /// The server's similar artists, by id, most alike first.
    fn artists_json(ids: &[&str]) -> String {
        let a: Vec<String> = ids.iter().map(|i| format!(r#"{{"id":"{i}","name":"{i}"}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","artistInfo2":{{"similarArtist":[{}]}}}}}}"#, a.join(","))
    }

    /// Indexes songs by (id, artist id).
    fn indexed(c: &Client, songs: &[(&str, &str)]) {
        let songs: Vec<Song> = songs.iter().map(|(i, a)| Song { id: i.to_string(), title: i.to_string(), artist: a.to_string(), artist_id: Some(a.to_string()), album_id: Some(format!("al-{i}")), ..Default::default() }).collect();
        crate::db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
    }

    /// Answers no similar artists, so that songs alone say what is near.
    fn no_artists(fake: &crate::client::tests::Fake) {
        fake.route("getArtistInfo2", &artists_json(&[]));
    }

    fn ids(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|s| s.id.as_str()).collect()
    }

    fn song(id: &str, album: &str) -> Song {
        Song { id: id.into(), album_id: Some(album.into()), artist: "A".into(), artist_id: Some("ar".into()), ..Default::default() }
    }

    fn album_json(id: &str, songs: &[&str]) -> String {
        let s: Vec<String> = songs.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","albumId":"{id}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"{id}","name":"{id}","song":[{}]}}}}}}"#, s.join(","))
    }

    /// Names `ids` for autofill and for the queue's end, and the first for a sound profile.
    pub(crate) struct Naming(pub Vec<String>);

    impl nori_model::deciders::Deciders for Naming {
        fn deciding(&self) -> bool {
            true
        }
        fn shuffle(&self, _: &[Song], _: &[u32], _: &dyn Fn(&[u32]) -> bool) -> Option<Vec<u32>> {
            None
        }
        fn autofill(&self, _: &[Song], _: &[String], _: u32) -> nori_model::deciders::Later<Option<Vec<String>>> {
            let ids = self.0.clone();
            Box::pin(async move { Some(ids) })
        }
        fn queue_ended(&self, _: Option<&Song>) -> nori_model::deciders::Later<Option<Vec<String>>> {
            let ids = self.0.clone();
            Box::pin(async move { Some(ids) })
        }
        fn leveling(&self, _: &Song, _: f32, _: &dyn Fn(f32) -> bool) -> Option<f32> {
            None
        }
        fn sound_profile(&self, _: nori_player::outputs::OutputPort, _: &str, _: &str, fits: &dyn Fn(&str) -> bool) -> Option<String> {
            self.0.first().cloned().filter(|n| fits(n))
        }
        fn now_playing(&self, _: &Song, _: &nori_model::deciders::Shown, _: &dyn Fn(&nori_model::deciders::Shown) -> bool) -> Option<nori_model::deciders::Shown> {
            None
        }
        fn media_button(&self, _: nori_model::deciders::Press, _: nori_model::deciders::ButtonAct) -> Option<nori_model::deciders::ButtonAct> {
            None
        }
        fn audio_focus(&self, _: nori_model::deciders::Focus, _: nori_model::deciders::FocusAct) -> Option<nori_model::deciders::FocusAct> {
            None
        }
        fn look(&self, _: Option<u32>, _: bool, _: nori_model::deciders::Roles, _: &dyn Fn(&nori_model::deciders::Roles) -> bool) -> Option<nori_model::deciders::Roles> {
            None
        }
    }

    #[test]
    fn a_plugins_picks_are_queued_only_where_autofill_may() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("pf-seed", "al0"), song("pf-lib", "al1"), song("ext-pf", "al2")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("pf-nori", "x")]));
        queued(&c, &["pf-seed"], 0);
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        c.core.session.use_deciders(Some(std::sync::Arc::new(Naming(names(&["ext-pf", "pf-seed", "pf-lib", "pf-lib"])))));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(ids(&got.songs), ["pf-lib"], "no provider song, nothing queued twice");
        assert_eq!(got.picked, None, "not the rotation's");
        let got = block(c.queue_ended(c.core.session.queue_end().last));
        assert_eq!(ids(&got), ["pf-seed", "pf-lib"]);

        // Only provider songs: nori's own fill stands.
        c.core.session.use_deciders(Some(std::sync::Arc::new(Naming(names(&["ext-pf"])))));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(ids(&got.songs), ["pf-nori"]);
    }

    #[test]
    fn similar_fills_are_drawn_near_the_seed() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("nb-seed", "al0")]);
        indexed(&c, &[("b1", "ar-b"), ("b2", "ar-b"), ("c1", "ar-c"), ("c2", "ar-c"), ("far1", "ar-far")]);
        fake.route("getArtistInfo2", &artists_json(&["ar-b", "ar-c"]));
        // A source that knows no better names songs only alike in genre: "far2" is not near.
        fake.route("getSimilarSongs?", &by_artists_json(&[("far2", "ar-far"), ("c2", "ar-c")]));
        queued(&c, &["nb-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        let mut drawn = ids(&got.songs);
        drawn.sort();
        assert_eq!(drawn, ["b1", "b2", "c1", "c2"], "the near artists' songs, none of the far one's");
        assert!(got.songs.windows(2).all(|w| w[0].artist != w[1].artist), "{:?}", ids(&got.songs));
        assert_eq!((got.picked, got.picks().len()), (Some(Picked::Songs), 4));
        let asked = fake.asked();
        assert!(asked.iter().any(|u| u.contains("getSimilarSongs?") && u.contains("id=nb-seed")), "asked by the song's id, which gonic takes: {asked:?}");
        assert!(asked.iter().any(|u| u.contains("getArtistInfo2") && u.contains("id=ar&") && u.contains("count=100")), "{asked:?}");
    }

    #[test]
    fn refills_follow_the_songs_chosen_not_their_own() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("ch-mine", "al0"), song("ch-auto", "al1")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("ch-next", "x")]));
        queued(&c, &["ch-mine"], 0);
        c.core.session.take(1, vec![ItemKey::own("ch-auto")], vec![nori_player::playlist::Hand::Auto]);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(ids(&got.songs), ["ch-next"]);
        let asked = fake.asked();
        assert!(asked.iter().any(|u| u.contains("getSimilarSongs?") && u.contains("id=ch-mine")), "{asked:?}");
        assert!(!asked.iter().any(|u| u.contains("id=ch-auto")), "autofill's own song is no seed: {asked:?}");
    }

    #[test]
    fn songs_excluded_from_mixes_are_not_filled() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("ex-seed", "al0")]);
        c.core.mix_excluded_set(ItemKey::own("ex-out"), true).unwrap();
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("ex-out", "x"), ("ex-in", "y")]));
        queued(&c, &["ex-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["ex-in"]);

        // Nor in a shuffle's random songs.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("ex-1", "al1")]);
        c.core.mix_excluded_set(ItemKey::own("ex-r1"), true).unwrap();
        shuffled(&c, &["ex-1"], crate::OriginKind::ShuffleSongs);
        fake.answer(&random_json(&["ex-r1", "ex-r2"]));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["ex-r2"]);
    }

    #[test]
    fn live_albums_are_filled_only_with_their_switch() {
        let dir = nori_testdir::TempDir::new("autofill-live");
        let live_off = |c: &Client| {
            c.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
            c.settings().edit_by_name("autoFillLive", "false");
            assert!(!c.settings().in_effect(|p| p.auto_fill_live));
        };
        let of = |id: &str, album: &str| Song { title: id.into(), artist_id: Some("lv-ar".into()), genre: Some("Rock".into()), year: 1994, ..song(id, album) };
        let album = |id: &str, types: &[&str]| crate::Album { id: id.into(), name: id.into(), artist_id: Some("lv-ar".into()), release_types: types.iter().map(|t| t.to_string()).collect(), ..Default::default() };
        let library = || {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            // As Navidrome gives MusicBrainz's "album; live", and albums that only sound live.
            let albums = [album("lv-al", &["Album", "Live"]), album("st-al", &["Album"]), album("un-al", &[]), album("ol-al", &["Oliver"])];
            // One of a studio album is live by its title alone.
            let bonus = Song { title: "Dogs (Live at Wembley)".into(), ..of("bo-1", "st-al") };
            let songs = [of("lv-1", "lv-al"), of("lv-2", "lv-al"), of("st-1", "st-al"), of("un-1", "un-al"), of("ol-1", "ol-al"), bonus];
            crate::db::index(&mut c.core.db.lock(), &[], &albums, &songs).unwrap();
            c.core.session.register(vec![of("lv-seed", "seed-al")]);
            queued(&c, &["lv-seed"], 0);
            no_artists(&fake);
            let named = songs_json(&[("lv-1", "lv-al"), ("lv-2", "lv-al"), ("st-1", "st-al"), ("un-1", "un-al"), ("ol-1", "ol-al"), ("bo-1", "st-al")]).replace(r#""title":"bo-1""#, r#""title":"Dogs (Live at Wembley)""#);
            fake.route("getSimilarSongs?", &named);
            fake.route("getTopSongs", &named.replace("similarSongs", "topSongs"));
            fake.route("getSongsByGenre", &named.replace("similarSongs", "songsByGenre"));
            (c, fake)
        };
        let sorted = |songs: &[Song]| {
            let mut v: Vec<String> = songs.iter().map(|s| s.id.clone()).collect();
            v.sort();
            v
        };
        for basis in [AutoFillBasis::Similar, AutoFillBasis::Artist, AutoFillBasis::Genre, AutoFillBasis::Era] {
            let (c, _fake) = library();
            assert_eq!(sorted(&block(c.autofill_as(Some(AutoFillKind::Songs), basis, false)).songs), ["bo-1", "lv-1", "lv-2", "ol-1", "st-1", "un-1"], "on by default, {basis:?}");
            live_off(&c);
            assert_eq!(sorted(&block(c.autofill_as(Some(AutoFillKind::Songs), basis, false)).songs), ["ol-1", "st-1", "un-1"], "{basis:?}");
        }

        // Whole albums: the live one is not picked, nor drawn at random when nothing follows on.
        let (c, fake) = library();
        live_off(&c);
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"lv-al","name":"L","releaseTypes":["Album","Live"]},{"id":"st-al","name":"S","releaseTypes":["Album"]}]}}}"#);
        fake.route("id=lv-al", &album_json("lv-al", &["lv-1", "lv-2", "lv-3"]));
        fake.route("id=st-al", &album_json("st-al", &["st-1", "st-2", "st-3"]));
        // By artist nothing follows on here (no answer): a random album.
        for basis in [AutoFillBasis::Similar, AutoFillBasis::Artist] {
            let got = block(c.autofill_as(Some(AutoFillKind::Albums), basis, false)).songs;
            assert_eq!(ids(&got), ["st-1", "st-2", "st-3"], "{basis:?}");
        }
        assert!(!fake.asked().iter().any(|u| u.contains("id=lv-al")), "the live album is not fetched");

        // A provider's song is not indexed: its names say it.
        let (c, fake) = library();
        live_off(&c);
        fake.unroute("getTopSongs");
        fake.route("getTopSongs", r#"{"subsonic-response":{"status":"ok","topSongs":{"song":[
            {"id":"ext-a","title":"Dogs - Live","isExternal":true},{"id":"ext-b","title":"Dogs","album":"Live at Leeds","isExternal":true},{"id":"ext-c","title":"Live Forever","isExternal":true}]}}}"#);
        assert_eq!(ids(&block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Artist, true)).songs), ["ext-c"]);

        // A plugin's picks obey the switch too.
        let (c, _fake) = library();
        live_off(&c);
        c.core.session.use_deciders(Some(std::sync::Arc::new(Naming(vec!["lv-1".into(), "st-1".into()]))));
        assert_eq!(ids(&block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs), ["st-1"]);
        assert_eq!(ids(&block(c.queue_ended(c.core.session.queue_end().last))), ["st-1"]);

        // A shuffle of the library goes on as it began.
        let (c, fake) = library();
        live_off(&c);
        shuffled(&c, &["lv-seed"], crate::OriginKind::ShuffleSongs);
        fake.route("getRandomSongs", &random_json(&["lv-1", "st-1"]));
        assert_eq!(ids(&block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs), ["lv-1", "st-1"]);
    }

    #[test]
    fn dropped_refill_not_picked() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("dr-seed", "al0")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("dr-1", "x")]));
        queued(&c, &["dr-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.len(), 1);
        // No fetch was waited for at this end: the songs are not appended.
        assert!(c.autofill_arrived(c.core.session.queue_end(), Arc::new(got)).is_none());
        assert!(!song_use(&c.core.db.lock(), crate::db::now_ms()).unwrap().contains_key("dr-1"));
    }

    #[test]
    fn a_new_queue_starting_on_the_old_last_song_rejects_its_refill() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let session = &c.core.session;
        session.register(vec![song("seed", "al0")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("late", "x")]));
        queued(&c, &["first", "seed"], 1);
        assert!(session.network_back());
        let end = session.queue_end();
        let old = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(ids(&old.songs), ["late"]);
        queued(&c, &["other", "seed"], 1);
        assert_eq!(session.queue_end().after, end.after, "playback keeps its entry");
        assert_eq!(session.autofill_next(), FillNext::Fetch, "the new queue has its own request");
        assert!(c.autofill_arrived(end, Arc::new(old)).is_none(), "the old recommendations stay out");
        assert!(session.song(&ItemKey::own("late")).is_none());
        let fresh = Refill::random(vec![song("new", "y")]);
        let landed = c.autofill_arrived(session.queue_end(), Arc::new(fresh)).unwrap();
        assert_eq!((landed.at, landed.skip), (2, true), "the new Next survives the stale answer");
        assert_eq!(session.queue_end().last, Some(ItemKey::own("new")));
    }

    #[test]
    fn a_refill_leaves_out_what_was_added_meanwhile() {
        for current in 0..=2 {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.session.register(vec![song("am-seed", "al0")]);
            no_artists(&fake);
            fake.route("getSimilarSongs?", &songs_json(&[("am-1", "x"), ("am-2", "y")]));
            queued(&c, &["am-seed", "am-end"], 0);
            assert!(c.core.session.network_back(), "a fetch is waited for");
            let end = c.core.session.queue_end();
            let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
            assert_eq!(got.songs.len(), 2);
            // Play Next keeps the same end. The reply can arrive before, during or after the pick.
            c.core.session.take(1, vec![ItemKey::own("am-1")], vec![nori_player::playlist::Hand::Next]);
            c.core.session.moved_to(current);
            let added = c.autofill_arrived(end, Arc::new(got)).unwrap();
            assert_eq!(ids(&added.songs), ["am-2"], "current index {current}");
            c.settings().writer.flush();
            let used = song_use(&c.core.db.lock(), crate::db::now_ms()).unwrap();
            assert!(used.contains_key("am-2"));
            assert!(!used.contains_key("am-1"));
        }
    }

    #[test]
    fn album_refills() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af3-seed", "mine")]);
        note(&c.core.db.lock(), Picked::Album, &["first".to_string()], crate::db::now_ms()).unwrap();
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("x1", "first"), ("x2", "second")]));
        fake.route("id=second", &album_json("second", &["b1", "b2", "b3"]));
        queued(&c, &["af3-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false));
        assert_eq!(ids(&got.songs), ["b1", "b2", "b3"], "the album picked before comes after");
        assert_eq!((got.picked, got.picks()), (Some(Picked::Album), vec!["second".to_string()]));

        // A whole record rather than a single, never the seed's own album.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af2-seed", "mine")]);
        // "record" was picked before, so the single ranks first and is passed over.
        note(&c.core.db.lock(), Picked::Album, &["record".to_string()], crate::db::now_ms() - 1).unwrap();
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("x1", "mine"), ("x2", "single"), ("x3", "record")]));
        fake.route("id=single", &album_json("single", &["t1"]));
        fake.route("id=record", &album_json("record", &["r1", "r2", "r3"]));
        queued(&c, &["af2-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["r1", "r2", "r3"]);
        assert!(!fake.asked().iter().any(|u| u.contains("id=mine")), "the seed's own album is not fetched");

        // Only singles follow on: a whole random album instead.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af5-seed", "mine")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("x1", "af5-single")]));
        fake.route("id=af5-single", &album_json("af5-single", &["t1"]));
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"af5-al","name":"A"}]}}}"#);
        fake.route("id=af5-al", &album_json("af5-al", &["w1", "w2", "w3"]));
        queued(&c, &["af5-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["w1", "w2", "w3"]);
    }

    fn provider(id: &str, artist: &str) -> Song {
        Song { id: id.into(), artist: artist.into(), album_id: Some("ext-deezer-album-1".into()), is_external: true, ..Default::default() }
    }

    #[test]
    fn album_refills_skip_the_library_copy_of_a_provider_album() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let stream = Song { title: "Two".into(), album: "Live".into(), track: 2, ..provider("ext-deezer-song-2", "Band") };
        c.core.session.register(vec![stream]);
        queued(&c, &["ext-deezer-song-2"], 0);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("one", "local")]));
        fake.route("id=local", r#"{"subsonic-response":{"status":"ok","album":{"id":"local","name":"Live","song":[
            {"id":"one","title":"One","albumId":"local"},
            {"id":"two","title":"Two","albumId":"local","artist":"Band","album":"Live","track":2,"discNumber":1},
            {"id":"three","title":"Three","albumId":"local"}]}}}"#);
        // The random fallback offers the same release, then a different band with the same album title.
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"local","name":"Live"},{"id":"other","name":"Live"}]}}}"#);
        fake.route("id=other", r#"{"subsonic-response":{"status":"ok","album":{"id":"other","name":"Live","song":[
            {"id":"a","title":"One","albumId":"other"},
            {"id":"b","title":"Two","albumId":"other","artist":"Other","album":"Live","track":2},
            {"id":"c","title":"Three","albumId":"other"}]}}}"#);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, true));
        assert_eq!(ids(&got.songs), ["a", "b", "c"]);
    }

    #[test]
    fn a_mixed_album_can_still_identify_the_provider_release() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-song-2", "Band")]);
        queued(&c, &["ext-deezer-song-2"], 0);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("one", "local")]));
        fake.route("id=local", r#"{"subsonic-response":{"status":"ok","album":{"id":"local","name":"Live","song":[
            {"id":"one","title":"One","albumId":"local"},
            {"id":"two","title":"Two","albumId":"local"},
            {"id":"ext-deezer-song-3","title":"Three","albumId":"ext-deezer-album-1"}]}}}"#);
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"local","name":"Live"}]}}}"#);
        assert!(block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, true)).songs.is_empty());
    }

    #[test]
    fn provider_seeds() {
        // A provider seed is followed by the artist's song in the library.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let mine = Song { id: "afp-lib".into(), title: "Dogs".into(), artist: "The Band".into(), album_id: Some("afp-al".into()), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[], &[mine]).unwrap();
        c.core.session.register(vec![provider("ext-deezer-afp-1", "The Band")]);
        fake.route(
            "getSimilarSongs?",
            r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[
                {"id":"ext-deezer-afp-2","title":"x","isExternal":true},{"id":"afp-s1","title":"s1"},{"id":"afp-s2","title":"s2","isExternal":true}]}}}"#,
        );
        queued(&c, &["ext-deezer-afp-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["afp-s1"]);
        let asked = fake.asked();
        assert!(asked.iter().all(|u| !u.contains("getSimilarSongs") || u.contains("id=afp-lib")), "seeded by the artist's song in the library: {asked:?}");

        // Else by the last library song in play order, even when it came from autofill.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("afq-lib", "al0"), song("earlier", "al1"), provider("ext-deezer-afq-1", "Nobody Here")]);
        no_artists(&fake);
        fake.route("getSimilarSongs?", &songs_json(&[("afq-s1", "x")]));
        let keys = ["afq-lib", "earlier", "ext-deezer-afq-1"].into_iter().map(ItemKey::own).collect();
        let marks = nori_model::QueueMarks { auto: vec![0, 1], ..Default::default() };
        c.core.session.handed(keys, 2, Some(vec![1, 0, 2]), true, nori_player::playlist::REPEAT_OFF, Some(marks));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["afq-s1"]);
        assert!(fake.asked().iter().all(|u| !u.contains("getSimilarSongs") || u.contains("id=afq-lib")));

        // A queue of provider songs alone refills random library songs, or a whole random album.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afr-1", "Nobody Here")]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"afr-s1","title":"a"},{"id":"ext-deezer-afr-2","title":"b"}]}}}"#);
        queued(&c, &["ext-deezer-afr-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["afr-s1"]);
        assert!(fake.asked()[0].contains("getRandomSongs"));

        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afa-1", "Nobody Here")]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"afa-al","name":"A"}]}}}"#);
        fake.answer(&album_json("afa-al", &["afa-1", "afa-2", "afa-3"]));
        queued(&c, &["ext-deezer-afa-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(ids(&got), ["afa-1", "afa-2", "afa-3"]);

        // Remote: the provider's song seeds, and provider songs may come.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afs-1", "The Band")]);
        fake.route("getSimilarSongs?", r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[{"id":"ext-deezer-afs-2","title":"x","isExternal":true},{"id":"afs-s1","title":"s1"}]}}}"#);
        queued(&c, &["ext-deezer-afs-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, true)).songs;
        let mut got = ids(&got);
        got.sort();
        assert_eq!(got, ["afs-s1", "ext-deezer-afs-2"]);
        assert!(fake.asked()[0].contains("id=ext-deezer-afs-1"), "the provider's song is the seed");
    }

    fn random_json(ids: &[&str]) -> String {
        let s: Vec<String> = ids.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","albumId":"r-{i}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","randomSongs":{{"song":[{}]}}}}}}"#, s.join(","))
    }

    /// Queues `ids` on `c`, started from `kind`.
    fn shuffled(c: &Client, ids: &[&str], kind: crate::OriginKind) {
        c.core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(0), false, Some(crate::PageOrigin::new(kind, "")));
    }

    #[test]
    fn shuffle_refills() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("sh-1", "al1")]);
        shuffled(&c, &["sh-1"], crate::OriginKind::ShuffleSongs);
        fake.answer(&random_json(&["sh-1", "r1", "r2"]));
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["r1", "r2"]);
        assert!(fake.asked.lock()[0].0.contains("getRandomSongs"), "{:?}", fake.asked.lock());

        // Shuffle albums refills whole albums.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("sa-1", "al-playing")]);
        shuffled(&c, &["sa-1"], crate::OriginKind::ShuffleAlbums);
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al-playing","name":"P"},{"id":"al-next","name":"N"}]}}}"#);
        fake.answer(&album_json("al-next", &["n1", "n2", "n3"]));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["n1", "n2", "n3"]);
        let asked = fake.asked.lock();
        assert!(asked[0].0.contains("getAlbumList2") && asked[0].0.contains("type=random"), "{asked:?}");
    }

    /// Albums the index holds whole are filled from it. Where provider songs may come, the server is
    /// asked: the index does not know which it would add to an album.
    #[test]
    fn whole_indexed_albums_fill_without_the_server() {
        for remote in [false, true] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.session.register(vec![song("afw-seed", "mine")]);
            let albums = ["w1", "w2", "w3"].map(|id| crate::Album { id: id.into(), name: id.into(), song_count: 3, ..Default::default() });
            let songs: Vec<Song> = albums.iter().flat_map(|a| (1..=3).map(|n| Song { title: n.to_string(), track: n, ..song(&format!("{}-{n}", a.id), &a.id) })).collect();
            crate::db::index(&mut c.core.db.lock(), &[], &albums, &songs).unwrap();
            no_artists(&fake);
            fake.route("getSimilarSongs?", &songs_json(&[("w1-1", "w1"), ("w2-1", "w2"), ("w3-1", "w3")]));
            for id in ["w1", "w2", "w3"] {
                fake.route(&format!("id={id}"), &album_json(id, &["s1", "s2", "s3", "ext-deezer-song-1"]));
            }
            queued(&c, &["afw-seed"], 0);
            let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, remote));
            let asked = fake.asked().iter().filter(|u| u.contains("getAlbum?")).count();
            if remote {
                assert!(asked > 0 && ids(&got.songs).contains(&"ext-deezer-song-1"), "{:?}", ids(&got.songs));
            } else {
                let album = got.album.unwrap().id;
                assert_eq!((asked, ids(&got.songs)), (0, vec![&*format!("{album}-1"), &*format!("{album}-2"), &*format!("{album}-3")]));
            }
        }
    }

    #[test]
    fn unknown_seed_fetches_nothing() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        queued(&c, &["af-unknown"], 0);
        assert!(block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs.is_empty());
        assert!(fake.asked.lock().is_empty());
    }
}
