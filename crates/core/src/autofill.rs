//! Autofill fetches (songs or albums from the server). When to fetch is nori-queue's.

use std::collections::{HashMap, HashSet};

use futures_util::future::join_all;

use crate::cache_policy::{Page, Read};
use crate::client::Client;
use crate::settings::{AutoFillBasis, AutoFillKind};
use crate::{ItemKey, Keyed, Song};

pub use nori_queue::autofill::*;

/// The queue's last songs a plugin deciding autofill is shown.
const TAIL: usize = 10;

/// Songs autofill appends. Handed back to [`Client::autofill_arrived`].
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Refill {
    pub songs: Vec<Song>,
    /// What the rotation ([`rank`]) chose, counted as used once the songs are appended: these songs, or
    /// the album `album` names. None for a shuffle's random fill.
    pub picked: Option<Picked>,
    /// The album the rotation picked.
    pub album: Option<ItemKey>,
    /// The queue entry the songs follow: the queue's end when the fetch began.
    pub after: Option<u64>,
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

    /// The songs of album `album`, from its source.
    pub(crate) async fn album_songs_keyed(&self, album: &ItemKey) -> Got<Vec<Song>> {
        Ok(self.first_in_source(album, Read::AlbumSongs { id: album.id.clone() }).await?.songs())
    }

    /// Loose songs following `seed` by `basis`, in the source's order.
    async fn next_songs(&self, seed: &Song, basis: AutoFillBasis) -> Got<Vec<Song>> {
        Ok(match basis {
            // Top songs, else songs of the artist's first three albums.
            AutoFillBasis::Artist => {
                let top = self.first_in_source(&seed.key(), Read::TopSongs { name: seed.artist.clone(), id: seed.artist_id.clone() }).await?.songs();
                if !top.is_empty() {
                    return Ok(top);
                }
                let albums: Vec<ItemKey> = self.artist_albums(seed).await?.iter().take(3).map(Keyed::key).collect();
                let reads = albums.iter().map(|a| self.album_songs_keyed(a));
                let mut all = Vec::new();
                for songs in join_all(reads).await {
                    all.extend(songs?);
                }
                all
            }
            AutoFillBasis::Genre => match &seed.genre {
                Some(g) => shuffled(self.songs(Read::SongsByGenre { genre: g.clone(), count: 100, offset: 0 }).await?),
                None => Vec::new(),
            },
            // From the local index: Subsonic has no songs-by-decade call.
            AutoFillBasis::Era => match era(seed) {
                Some((from, to)) => shuffled(self.core.browse_songs("playCount".into(), true, false, from, to, 0, 100).unwrap_or_default()),
                None => Vec::new(),
            },
            _ => self.first_in_source(&seed.key(), Read::SimilarSongs { id: seed.id.clone(), count: 25 }).await?.songs(),
        })
    }

    /// Candidate albums for `basis`.
    async fn album_candidates(&self, seed: &Song, basis: AutoFillBasis, remote: bool) -> Got<Vec<ItemKey>> {
        let ids = |v: Vec<crate::Album>| v.into_iter().filter(|a| remote || !a.is_provider()).map(|a| a.key()).collect::<Vec<_>>();
        Ok(match basis {
            AutoFillBasis::Artist => ids(self.artist_albums(seed).await?),
            AutoFillBasis::Genre => match &seed.genre {
                Some(g) => shuffled(ids(self.first(Read::AlbumList { kind: crate::browse::AlbumSort::ByGenre, size: 30, offset: 0, genre: Some(g.clone()) }).await?.albums())),
                None => Vec::new(),
            },
            AutoFillBasis::Era => match era(seed) {
                Some((from, to)) => shuffled(ids(self.first(Read::AlbumsByYear { from: from as i32, to: to as i32, size: 30, offset: 0 }).await?.albums())),
                None => Vec::new(),
            },
            // Albums of the similar songs.
            _ => {
                let mut seen = HashSet::new();
                self.first_in_source(&seed.key(), Read::SimilarSongs { id: seed.id.clone(), count: 50 })
                    .await?
                    .songs()
                    .into_iter()
                    .filter(|s| allowed(s, remote))
                    .filter_map(|s| Some(ItemKey { id: s.album_id?, source: s.source }))
                    .filter(|a| seen.insert(a.clone()))
                    .collect()
            }
        })
    }

    /// One whole album not already queued or played, ranked by [`rank`]: the first with at least
    /// [`ALBUM_MIN`] songs. None when every one is shorter (singles).
    async fn next_album(&self, seed: &Song, basis: AutoFillBasis, left_out: &HashSet<ItemKey>, played: &HashSet<ItemKey>, remote: bool) -> Refill {
        let candidates = self.album_candidates(seed, basis, remote).await.unwrap_or_default();
        let seed_album = seed.album_id.clone().map(|id| ItemKey { source: seed.source.clone(), id });
        let pool: Vec<ItemKey> = candidates.into_iter().filter(|a| seed_album.as_ref() != Some(a) && !played.contains(a)).collect();
        let ranked = self.turns(Picked::Album, pool);
        // Fetched concurrently, chosen in ranked order.
        let picks: Vec<ItemKey> = ranked.into_iter().take(ALBUM_TRIES).collect();
        let reads = join_all(picks.iter().map(|pick| self.album_songs_keyed(pick))).await;
        for (pick, read) in picks.into_iter().zip(reads) {
            let songs: Vec<Song> = read.unwrap_or_default().into_iter().filter(|s| !left_out.contains(&s.key()) && allowed(s, remote)).collect();
            if songs.len() >= ALBUM_MIN {
                return Refill { songs, picked: Some(Picked::Album), album: Some(pick), ..Refill::default() };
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

    /// `count` whole random library albums not already queued.
    async fn random_albums(&self, ids: &[ItemKey], count: usize) -> Vec<Song> {
        let queued: HashSet<ItemKey> = self.core.session.albums(ids.to_vec()).into_iter().collect();
        let read = Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: crate::actions::SHUFFLE_ALBUMS, offset: 0, genre: None };
        let albums = self.read_now(read).await.map(Page::albums).unwrap_or_default().into_iter().filter(|a| !queued.contains(&a.key())).collect();
        let fresh = self.library_albums(albums, count).await;
        self.core.session.register(fresh.clone());
        fresh
    }

    /// Random library songs, without those `left_out`.
    async fn random_library_songs(&self, left_out: &HashSet<ItemKey>, remote: bool) -> Vec<Song> {
        let offered = self.songs(Read::RandomSongs { size: 50, genre: None }).await.unwrap_or_default();
        let fresh: Vec<Song> = offered.into_iter().filter(|s| !left_out.contains(&s.key()) && allowed(s, remote)).take(SONGS).collect();
        self.core.session.register(fresh.clone());
        fresh
    }
}

/// Whether `s` is a library song, not a provider's (playing one makes the server download it).
fn in_library(s: &Song) -> bool {
    !s.is_provider()
}

/// Whether autofill may queue `s`.
fn allowed(s: &Song, remote: bool) -> bool {
    remote || in_library(s)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// What a plugin plays when the queue ended (it played out, nothing refilled it): songs to append
    /// and play, which may be provider songs only as autofill's may. Empty while no plugin decides.
    pub async fn queue_ended(&self) -> Refill {
        let Some(d) = self.core.session.deciders() else { return Refill::default() };
        let last = self.core.session.autofill_seed().and_then(|id| self.core.session.song(&id));
        let Some(named) = d.queue_ended(last.as_ref()).await else { return Refill::default() };
        let songs = self.resolved(named, &[], &HashSet::new(), self.settings().in_effect(|p| p.auto_fill_remote)).await;
        self.core.session.register(songs.clone());
        Refill { songs, after: self.core.session.end_entry(), ..Refill::default() }
    }

    /// What to append after the queue's end, per the autofill settings. Empty on failure or an unknown seed.
    pub async fn autofill(&self) -> Refill {
        let (kind, basis, remote) =
            self.settings().in_effect(|p| (p.auto_fill, p.auto_fill_basis, p.auto_fill_remote));
        self.autofill_as(kind, basis, remote).await
    }

    /// The fetch returned `fresh`: whether to append its songs. When so, what it picked counts as used
    /// for the rotation; a fetch whose songs are dropped leaves no trace.
    pub fn autofill_arrived(&self, fresh: Refill) -> bool {
        let take = self.core.session.autofill_arrived(fresh.songs.len() as u32, fresh.after);
        if let (true, Some(kind)) = (take, fresh.picked) {
            let _ = note(&self.core.db.lock(), kind, &fresh.picks(), crate::db::now_ms());
        }
        take
    }
}

impl Client {
    pub(crate) async fn autofill_as(&self, kind: Option<AutoFillKind>, basis: AutoFillBasis, remote: bool) -> Refill {
        let began = nori_time::Instant::now();
        let after = self.core.session.end_entry();
        let fresh = Refill { after, ..self.autofill_from(kind, basis, remote).await };
        let fresh = self.decided_fill(fresh, remote).await;
        crate::alog::info(&format!("autofill: {} songs in {} ms (kind {kind:?}, basis {basis:?})", fresh.songs.len(), began.elapsed().as_millis()));
        fresh
    }

    /// `remote`: provider songs may be queued and may seed; falls back to a library seed if that finds nothing.
    /// With autofill off (`kind` None) only a shuffle queue refills.
    async fn autofill_from(&self, kind: Option<AutoFillKind>, basis: AutoFillBasis, remote: bool) -> Refill {
        let (_, ids) = self.core.session.snapshot();
        let left_out = self.left_out(&ids);
        // Shuffle queues continue as they began, from the library only, whatever the setting.
        match self.core.session.origin().map(|o| o.kind) {
            Some(crate::OriginKind::ShuffleSongs) => {
                return Refill::random(self.random_library_songs(&left_out, false).await);
            }
            Some(crate::OriginKind::ShuffleAlbums) => {
                return Refill::random(self.random_albums(&ids, RANDOM_ALBUMS as usize).await);
            }
            _ => {}
        }
        let Some(kind) = kind else { return Refill::default() };
        // Seeded by the queue's last song: the fetch starts before the end is reached.
        let Some(last) = self.core.session.autofill_seed().and_then(|id| self.core.session.song(&id)) else { return Refill::default() };
        if remote && !in_library(&last) {
            let fresh = self.fresh_from(&last, kind, basis, &ids, &left_out, remote).await;
            if !fresh.songs.is_empty() {
                return fresh;
            }
        }
        let fresh = match self.library_seed(last, &ids) {
            Some(seed) => self.fresh_from(&seed, kind, basis, &ids, &left_out, remote).await,
            None => Refill::default(),
        };
        if !fresh.songs.is_empty() {
            return fresh;
        }
        // Nothing follows on from the queue: songs at random, or a whole album as the setting asks.
        match kind {
            AutoFillKind::Songs => Refill::random(self.random_library_songs(&left_out, remote).await),
            AutoFillKind::Albums => Refill::random(self.random_albums(&ids, 1).await),
        }
    }

    /// `nori`'s refill, or the songs a plugin picks instead: those it names that resolve, aren't queued
    /// and autofill may queue (`remote`: provider songs too).
    async fn decided_fill(&self, nori: Refill, remote: bool) -> Refill {
        let Some(d) = self.core.session.deciders() else { return nori };
        let (_, ids) = self.core.session.snapshot();
        let tail: Vec<Song> = ids.iter().rev().take(TAIL).rev().map(|id| self.core.session.song(id).unwrap_or_else(|| Song::only_key(id.clone()))).collect();
        let picks: Vec<String> = nori.songs.iter().map(|s| s.id.clone()).collect();
        let Some(named) = d.autofill(&tail, &picks, SONGS as u32).await.filter(|n| *n != picks) else { return nori };
        let queued: HashSet<ItemKey> = ids.iter().cloned().collect();
        let songs = self.resolved(named, &nori.songs, &queued, remote).await;
        if songs.is_empty() {
            return nori;
        }
        self.core.session.register(songs.clone());
        Refill { songs, picked: None, album: None, after: nori.after }
    }

    /// The songs a plugin names by `ids`, from `known` or the profile's own source, each once, without
    /// those `queued` and those autofill may not queue.
    async fn resolved(&self, ids: Vec<String>, known: &[Song], queued: &HashSet<ItemKey>, remote: bool) -> Vec<Song> {
        let mut out: Vec<Song> = Vec::new();
        for id in ids.into_iter().take(SONGS) {
            let known = known.iter().find(|s| s.id == id).cloned();
            let key = known.as_ref().map_or_else(|| ItemKey::own(&id), Keyed::key);
            if queued.contains(&key) || out.iter().any(|s| s.key() == key) {
                continue;
            }
            let song = match known.or_else(|| self.core.session.song(&key)) {
                Some(s) => Some(s),
                None => self.songs(Read::SongById { id }).await.ok().and_then(|v| v.into_iter().next()),
            };
            out.extend(song.filter(|s| allowed(s, remote)));
        }
        out
    }

    /// The refill following `seed`, without the songs `left_out` ([`Client::left_out`]).
    async fn fresh_from(&self, seed: &Song, kind: AutoFillKind, basis: AutoFillBasis, ids: &[ItemKey], left_out: &HashSet<ItemKey>, remote: bool) -> Refill {
        let fresh = if kind == AutoFillKind::Albums {
            let played: HashSet<ItemKey> = self.core.session.albums(ids.to_vec()).into_iter().collect();
            self.next_album(seed, basis, left_out, &played, remote).await
        } else {
            let offered: Vec<Song> = self.next_songs(seed, basis).await.unwrap_or_default().into_iter().filter(|s| !left_out.contains(&s.key()) && allowed(s, remote)).collect();
            let order = self.turns(Picked::Songs, offered.iter().map(Keyed::key).collect());
            let mut by_key: HashMap<ItemKey, Song> = offered.into_iter().map(|s| (s.key(), s)).collect();
            let fresh: Vec<Song> = order.into_iter().filter_map(|id| by_key.remove(&id)).take(SONGS).collect();
            Refill { songs: fresh, picked: Some(Picked::Songs), ..Refill::default() }
        };
        self.core.session.register(fresh.songs.clone());
        fresh
    }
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

    fn songs_json(ids: &[(&str, &str)]) -> String {
        let s: Vec<String> = ids.iter().map(|(i, a)| format!(r#"{{"id":"{i}","title":"{i}","albumId":"{a}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","similarSongs":{{"song":[{}]}}}}}}"#, s.join(","))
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
        fake.answer(&songs_json(&[("pf-nori", "x")]));
        queued(&c, &["pf-seed"], 0);
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        c.core.session.use_deciders(Some(std::sync::Arc::new(Naming(ids(&["ext-pf", "pf-seed", "pf-lib", "pf-lib"])))));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["pf-lib"], "no provider song, nothing queued twice");
        assert_eq!(got.picked, None, "not the rotation's");
        let got = block(c.queue_ended());
        assert_eq!(got.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["pf-seed", "pf-lib"]);

        // Only provider songs: nori's own fill stands.
        fake.answer(&songs_json(&[("pf-nori", "x")]));
        c.core.session.use_deciders(Some(std::sync::Arc::new(Naming(ids(&["ext-pf"])))));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["pf-nori"]);
    }

    #[test]
    fn similar_songs_skip_and_rotate() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af-seed", "al0"), song("af-q", "al0")]);
        fake.answer(&songs_json(&[("af-q", "x"), ("s2", "x"), ("s1", "y")]));
        queued(&c, &["af-seed", "af-q"], 0);
        // s1 was picked by the last refill: it goes after s2.
        note(&c.core.db.lock(), Picked::Songs, &["s1".to_string()], crate::db::now_ms()).unwrap();
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s1"]);
        // getSimilarSongs2 takes only an artist's id on gonic.
        assert!(fake.asked.lock()[0].0.contains("getSimilarSongs?") && fake.asked.lock()[0].0.contains("id=af-q"), "{:?}", fake.asked.lock());
        assert_eq!((got.picked, got.picks()), (Some(Picked::Songs), vec!["s2".to_string(), "s1".into()]));
    }

    #[test]
    fn similar_songs_keep_the_servers_order() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("so-seed", "al0")]);
        let offered: Vec<String> = (0..20).map(|i| format!("so-{i}")).collect();
        fake.answer(&songs_json(&offered.iter().map(|id| (id.as_str(), "x")).collect::<Vec<_>>()));
        queued(&c, &["so-seed"], 0);
        let got: Vec<String> = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs.into_iter().map(|s| s.id).collect();
        // The first is drawn from the top three; the rest follow in the server's order.
        assert!(offered[..3].contains(&got[0]), "{got:?}");
        let rest: Vec<String> = offered.iter().filter(|id| **id != got[0]).take(SONGS - 1).cloned().collect();
        assert_eq!(got[1..], rest[..]);
    }

    #[test]
    fn songs_excluded_from_mixes_are_not_filled() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("ex-seed", "al0")]);
        c.core.mix_excluded_set(ItemKey::own("ex-out"), true).unwrap();
        fake.answer(&songs_json(&[("ex-out", "x"), ("ex-in", "y")]));
        queued(&c, &["ex-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["ex-in"]);

        // Nor in a shuffle's random songs.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("ex-1", "al1")]);
        c.core.mix_excluded_set(ItemKey::own("ex-r1"), true).unwrap();
        shuffled(&c, &["ex-1"], crate::OriginKind::ShuffleSongs);
        fake.answer(&random_json(&["ex-r1", "ex-r2"]));
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["ex-r2"]);
    }

    #[test]
    fn dropped_refill_not_picked() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("dr-seed", "al0")]);
        fake.answer(&songs_json(&[("dr-1", "x")]));
        queued(&c, &["dr-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.len(), 1);
        // No fetch was waited for at this end: the songs are not appended.
        assert!(!c.autofill_arrived(got));
        assert!(!song_use(&c.core.db.lock(), crate::db::now_ms()).unwrap().contains_key("dr-1"));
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

    #[test]
    fn album_refills() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af3-seed", "mine")]);
        note(&c.core.db.lock(), Picked::Album, &["first".to_string()], crate::db::now_ms()).unwrap();
        fake.answer(&songs_json(&[("x1", "first"), ("x2", "second")]));
        fake.answer(&album_json("second", &["b1", "b2", "b3"]));
        queued(&c, &["af3-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false));
        assert_eq!(got.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b1", "b2", "b3"]);
        assert_eq!((got.picked, got.picks()), (Some(Picked::Album), vec!["second".to_string()]));

        // Album prefers full record over single.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af2-seed", "mine")]);
        // "record" was picked before, so the single ranks first and is passed over.
        note(&c.core.db.lock(), Picked::Album, &["record".to_string()], crate::db::now_ms() - 1).unwrap();
        fake.answer(&songs_json(&[("x1", "mine"), ("x2", "single"), ("x3", "record")]));
        fake.answer(&album_json("single", &["t1"]));
        fake.answer(&album_json("record", &["r1", "r2", "r3"]));
        queued(&c, &["af2-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["r1", "r2", "r3"]);
        assert_eq!(fake.asked.lock().len(), 3, "the seed's own album is not fetched");

        // Only singles follow on: a whole random album instead.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("af5-seed", "mine")]);
        fake.answer(&songs_json(&[("x1", "af5-single")]));
        fake.answer(&album_json("af5-single", &["t1"]));
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"af5-al","name":"A"}]}}}"#);
        fake.answer(&album_json("af5-al", &["w1", "w2", "w3"]));
        queued(&c, &["af5-seed"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["w1", "w2", "w3"]);
    }

    fn provider(id: &str, artist: &str) -> Song {
        Song { id: id.into(), artist: artist.into(), album_id: Some("ext-deezer-album-1".into()), is_external: true, ..Default::default() }
    }

    #[test]
    fn provider_seeds() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let mine = Song { id: "afp-lib".into(), title: "Dogs".into(), artist: "The Band".into(), album_id: Some("afp-al".into()), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[], &[mine]).unwrap();
        c.core.session.register(vec![provider("ext-deezer-afp-1", "The Band")]);
        fake.answer(
            r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[
                {"id":"ext-deezer-afp-2","title":"x","isExternal":true},{"id":"afp-s1","title":"s1"},{"id":"afp-s2","title":"s2","isExternal":true}]}}}"#,
        );
        queued(&c, &["ext-deezer-afp-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["afp-s1"]);
        let asked = fake.asked.lock();
        assert!(asked[0].0.contains("getSimilarSongs?") && asked[0].0.contains("id=afp-lib"), "seeded by the artist's song in the library: {}", asked[0].0);

        // Provider seed falls back to queued library song.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![song("afq-lib", "al0"), provider("ext-deezer-afq-1", "Nobody Here")]);
        fake.answer(&songs_json(&[("afq-s1", "x")]));
        queued(&c, &["afq-lib", "ext-deezer-afq-1"], 1);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["afq-s1"]);
        assert!(fake.asked.lock()[0].0.contains("id=afq-lib"));

        // Provider only queue refills random library songs, or a whole random album.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afr-1", "Nobody Here")]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"afr-s1","title":"a"},{"id":"ext-deezer-afr-2","title":"b"}]}}}"#);
        queued(&c, &["ext-deezer-afr-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["afr-s1"]);
        assert!(fake.asked.lock()[0].0.contains("getRandomSongs"));

        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afa-1", "Nobody Here")]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"afa-al","name":"A"}]}}}"#);
        fake.answer(&album_json("afa-al", &["afa-1", "afa-2", "afa-3"]));
        queued(&c, &["ext-deezer-afa-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Albums), AutoFillBasis::Similar, false)).songs;
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["afa-1", "afa-2", "afa-3"]);

        // Remote allows provider seed and songs.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![provider("ext-deezer-afs-1", "The Band")]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[{"id":"ext-deezer-afs-2","title":"x","isExternal":true},{"id":"afs-s1","title":"s1"}]}}}"#);
        queued(&c, &["ext-deezer-afs-1"], 0);
        let got = block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, true)).songs;
        let mut ids: Vec<&str> = got.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["afs-s1", "ext-deezer-afs-2"]);
        assert!(fake.asked.lock()[0].0.contains("id=ext-deezer-afs-1"), "the provider's song is the seed");
    }

    #[test]
    fn unknown_seed_fetches_nothing() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        queued(&c, &["af-unknown"], 0);
        assert!(block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs.is_empty());
        assert!(fake.asked.lock().is_empty());
    }
}
