//! Play-action calls: the songs a radio, artist, shuffle or M3U import plays. Taps and
//! shuffle order are nori-queue's.

use std::collections::HashSet;

use futures_util::StreamExt;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::similar::Seed;
use crate::{Album, Core, ItemKey, Keyed, Song};

pub use nori_queue::actions::*;

/// How long a song rests before the library's Shuffle would sooner play it than another.
const RESTS_MS: i64 = 3 * 86_400_000;

/// The songs list's Shuffle: `songs` as they play, and what a queue of them is played from.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ShuffledSongs {
    pub songs: Vec<Song>,
    pub from: crate::PageOrigin,
}

impl Client {
    /// Song `id` of this client's source as the queue or the downloads keep it.
    pub(crate) fn stored_song_of(&self, id: &str) -> Option<Song> {
        let key = ItemKey::own(id);
        self.core.session.song(&key).or_else(|| self.core.download_song(&key))
    }

    /// Song `id` as a radio starts from: the queue's, the downloads' or the index's copy, else the source's.
    async fn radio_seed(&self, id: String) -> NetResult<Song> {
        match self.stored_song_of(&id).or_else(|| self.core.indexed_song(&id)) {
            // A YouTube Home row says no length; the source's own copy does.
            Some(seed) if seed.duration == 0 => Ok(match self.first(Read::SongById { id }).await {
                Ok(Page::OneSong { v: Some(own) }) => Song { duration: own.duration, ..seed },
                _ => seed,
            }),
            Some(seed) => Ok(seed),
            None => self.song_of(id).await,
        }
    }

    /// Song `id` from the queue store, else the downloads, else the cache or server.
    pub(crate) async fn song_of(&self, id: String) -> NetResult<Song> {
        if let Some(s) = self.stored_song_of(&id) {
            return Ok(s);
        }
        Ok(match self.first(Read::SongById { id: id.clone() }).await? {
            Page::OneSong { v: Some(v) } => v,
            _ => Song::only_id(id),
        })
    }

    /// The first `wanted` albums with library songs that pass `accept`. Check the whole album before
    /// dropping provider songs so a mixed album can still be recognized by its provider id.
    pub(crate) async fn library_albums(&self, albums: Vec<Album>, wanted: usize, accept: impl Fn(&[Song]) -> bool) -> Vec<Song> {
        let mut out = Vec::new();
        let mut found = 0;
        for a in albums.into_iter().filter(|a| !a.is_provider()) {
            let mut songs: Vec<Song> = self.album_songs_keyed(&a.key(), false).await.unwrap_or_default();
            if !accept(&songs) {
                continue;
            }
            songs.retain(|s| !s.is_provider());
            if songs.is_empty() {
                continue;
            }
            out.extend(songs);
            found += 1;
            if found == wanted {
                break;
            }
        }
        out
    }

    /// The library's Shuffle: random albums, each whole (`albums`), or random songs; with what a queue of
    /// them is played from, so refills follow.
    pub async fn shuffle_library(&self, albums: bool) -> NetResult<(Vec<Song>, crate::PageOrigin)> {
        let (songs, kind) = if albums { (self.shuffle_albums().await?, crate::OriginKind::ShuffleAlbums) } else { (self.shuffle_all().await?, crate::OriginKind::ShuffleSongs) };
        Ok((songs, crate::PageOrigin::new(kind, "")))
    }

    /// Up to `count` songs of the whole library, none `left_out`, those not heard lately first choice. None
    /// when the offline index can't say: not whole yet, or a source keeps none, or in offline mode, where
    /// only what is on the device plays.
    pub(crate) fn library_draw(&self, count: usize, left_out: &HashSet<ItemKey>) -> Option<Vec<Song>> {
        if self.offline_mode() || !self.core.index_whole() {
            return None;
        }
        let drawn = self.core.songs_drawn(("", false), false, &Default::default(), left_out, count * 3, crate::autofill::seed_now());
        drawn.ok().filter(|d| !d.is_empty()).map(|d| self.rested_first(d, count))
    }

    /// `count` of `songs`, shuffled with artists and albums apart; songs heard in the last days only where
    /// too few others are left.
    fn rested_first(&self, songs: Vec<Song>, count: usize) -> Vec<Song> {
        let since = crate::db::now_ms() - RESTS_MS;
        let heard = nori_library::history::heard_since(&self.core.db.lock(), since).unwrap_or_default();
        let lately = |s: &Song| heard.contains(&s.key()) || s.played.as_deref().is_some_and(|p| crate::db::iso_ms(p) >= since);
        let mut songs = nori_library::mixes::weighted_shuffle(songs, crate::autofill::seed_now());
        if songs.len() > count {
            songs.sort_by_key(lately);
            songs.truncate(count);
            songs = nori_library::mixes::weighted_shuffle(songs, crate::autofill::seed_now());
        }
        songs
    }
}

impl Core {
    /// The finished download `id`, as stored.
    pub fn download_song(&self, id: &ItemKey) -> Option<Song> {
        self.download_row(id, true).ok().flatten()
    }

    /// The song to retry, if its download is still failed.
    pub fn download_failed_song(&self, id: &ItemKey) -> crate::Result<Option<Song>> {
        if self.downloads.with(|t| t.phase(id)) != Some(crate::DownloadPhase::Failed) {
            return Ok(None);
        }
        self.download_row(id, false)
    }

    fn download_row(&self, id: &ItemKey, done: bool) -> crate::Result<Option<Song>> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!(concat!("SELECT {} FROM downloads i WHERE ", crate::db::of_key!(), " AND done=?3"), crate::db::items::SONG);
        let (source, song) = crate::db::key_params(id);
        let mut st = c.prepare_cached(&sql)?;
        Ok(st.query_row((source, song, done), |r| crate::db::items::song(r, 0)).optional()?)
    }

    /// Song `id` as the local index keeps it.
    pub(crate) fn indexed_song(&self, id: &str) -> Option<Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND id=?2", crate::db::items::SONG);
        let song = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Song, id], |r| crate::db::items::song(r, 0)).optional().ok()?;
        song
    }

    /// Album `id` as the local index keeps it.
    pub(crate) fn indexed_album(&self, id: &str) -> Option<crate::Album> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND id=?2", crate::db::items::ALBUM);
        let album = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Album, id], |r| crate::db::items::album(r, 0)).optional().ok()?;
        album
    }

    /// Artist `id` as the local index keeps it.
    pub(crate) fn indexed_artist(&self, id: &str) -> Option<crate::Artist> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND id=?2", crate::db::items::ARTIST);
        let artist = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Artist, id], |r| crate::db::items::artist(r, 0)).optional().ok()?;
        artist
    }

    /// Artist `artist_id`'s most played song in the local index.
    pub(crate) fn most_played_of_artist(&self, artist_id: &str) -> Option<Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND artist_id=?2 ORDER BY coalesce(i.play_count, 0) DESC, i.id LIMIT 1", crate::db::items::SONG);
        let song = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Song, artist_id], |r| crate::db::items::song(r, 0)).optional().ok()?;
        song
    }
}

impl Client {
    /// Album `a`'s songs in their order as the offline index holds them: when it holds as many as the
    /// server says the album has, or, with `any`, those it has. None without an index of a server's library.
    fn album_indexed(&self, a: &Album, any: bool) -> Option<Vec<Song>> {
        if !self.core.rules().indexed || self.core.owns_local_files() {
            return None;
        }
        let Page::AlbumPage { v } = self.indexed_page(&Read::AlbumById { id: a.id.clone() }).ok()?? else { return None };
        (any || !v.songs.is_empty() && v.songs.len() == a.song_count as usize).then_some(v.songs)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The songs list's Shuffle: random songs of those `starred_only` and `filter` keep; the library's
    /// ([`Client::shuffle_library`]), which refills follow, when nothing narrows the list.
    pub async fn shuffle_listed(&self, starred_only: bool, filter: crate::browse::LibraryFilter) -> NetResult<ShuffledSongs> {
        if (!starred_only && filter.is_empty() && !filter.finds()) || !self.core.rules().indexed {
            let (songs, from) = self.shuffle_library(false).await?;
            return Ok(ShuffledSongs { songs, from });
        }
        let drawn = self.core.songs_drawn(("", false), starred_only, &filter, &HashSet::new(), SHUFFLE_LIST, crate::autofill::seed_now())?;
        Ok(ShuffledSongs { songs: self.rested_first(drawn, SHUFFLE_LIST), from: crate::PageOrigin::new(crate::OriginKind::Songs, "") })
    }

    /// A radio from song `id`: the song, then songs drawn near it ([`Client::near`]): one by each artist
    /// the sources find like it while there are enough, filled up from what surrounds it in the index.
    /// Random songs of its genre when nothing is near.
    pub async fn radio(&self, id: String) -> NetResult<Vec<Song>> {
        let seed = self.radio_seed(id).await?;
        let excluded = self.core.mix_excluded_songs()?;
        let left_out: HashSet<ItemKey> = excluded.iter().cloned().chain([seed.key()]).collect();
        let near = self.near(&[Seed::Song(Box::new(seed.clone()))], RADIO as usize - 1, &left_out, std::slice::from_ref(&seed), |s| !s.is_provider()).await?;
        if let Some(queue) = radio_queue(seed.clone(), near, &excluded) {
            return Ok(queue);
        }
        let random = self.songs(Read::RandomSongs { size: RADIO, genre: seed.genre.clone() }).await?;
        Ok(radio_queue(seed.clone(), random, &excluded).unwrap_or_else(|| vec![seed]))
    }

    /// An instant mix from artist `id`: its most played song, then songs drawn near the artist
    /// ([`Client::near`]). Nothing when nothing is near.
    pub async fn artist_radio(&self, id: String) -> NetResult<Vec<Song>> {
        let excluded = self.core.mix_excluded_songs()?;
        let first = self.core.most_played_of_artist(&id).filter(|s| !excluded.contains(&s.key()));
        let left_out: HashSet<ItemKey> = excluded.iter().cloned().chain(first.iter().map(Keyed::key)).collect();
        let near = self.near(&[Seed::Artist(id)], RADIO as usize, &left_out, first.as_slice(), |s| !s.is_provider()).await?;
        let mut songs = first.into_iter().chain(near).filter(|s| !s.is_provider());
        Ok(match songs.next() {
            Some(first) => radio_queue(first.clone(), songs, &excluded).unwrap_or_else(|| vec![first]),
            None => Vec::new(),
        })
    }

    /// The library songs of `albums` in order, skipping provider and unreadable albums.
    pub async fn artist_songs(&self, albums: Vec<Album>) -> Vec<Song> {
        // Nothing more is asked of a server that can't be reached: the index has what it has.
        let away = std::sync::atomic::AtomicBool::new(false);
        let (this, away) = (self, &away);
        let reads = albums.into_iter().filter(|a| !a.is_provider()).map(|a| async move {
            use std::sync::atomic::Ordering::Relaxed;
            // An album the index holds whole needs no server: an artist with forty would wait for forty.
            if let Some(songs) = this.album_indexed(&a, false) {
                return songs;
            }
            if !away.load(Relaxed) {
                match this.cached_or_fetched(Read::AlbumById { id: a.id.clone() }).await {
                    Ok(page) => return page.map(Page::songs).unwrap_or_default(),
                    Err(e) => away.fetch_or(e.unserved(), Relaxed),
                };
            }
            this.album_indexed(&a, true).unwrap_or_default()
        });
        // A few at a time: an artist can have dozens of albums.
        let pages: Vec<Vec<Song>> = futures_util::stream::iter(reads).buffered(4).collect().await;
        let mut songs: Vec<Song> = pages.into_iter().flatten().collect();
        songs.retain(|s| !s.is_provider());
        songs
    }

    /// What playing artist page `page` plays: its top songs where the provider's pages list them
    /// ([`Provider::artist_pages_list_top_songs`]), else its albums' songs ([`Client::artist_songs`]), or
    /// the page's own songs when it lists no albums (a YouTube Music profile's videos).
    ///
    /// [`Provider::artist_pages_list_top_songs`]: crate::providers::Provider::artist_pages_list_top_songs
    pub async fn artist_page_songs(&self, page: crate::ArtistDetail) -> Vec<Song> {
        if page.albums.is_empty() || (!page.songs.is_empty() && self.core.provider().artist_pages_list_top_songs()) {
            return page.songs;
        }
        self.artist_songs(page.albums).await
    }

    /// Random library songs.
    pub async fn shuffle_all(&self) -> NetResult<Vec<Song>> {
        if let Some(songs) = self.library_draw(SHUFFLE_ALL as usize, &HashSet::new()) {
            return Ok(songs);
        }
        let mut songs = self.songs(Read::RandomSongs { size: SHUFFLE_ALL, genre: None }).await?;
        songs.retain(|s| !s.is_provider());
        Ok(songs)
    }

    /// One random library album, whole; refills add more ([`crate::OriginKind::ShuffleAlbums`]).
    pub async fn shuffle_albums(&self) -> NetResult<Vec<Song>> {
        let albums = self.read_now(Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: SHUFFLE_ALBUMS, offset: 0, genre: None }).await?.albums();
        Ok(self.library_albums(albums, 1, |_| true).await)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::db;

    fn songs_json(key: &str, ids: &[&str]) -> String {
        let s: Vec<String> = ids.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","{key}":{{"song":[{}]}}}}}}"#, s.join(","))
    }

    /// The server's similar artists, by id.
    fn artists_json(ids: &[&str]) -> String {
        let a: Vec<String> = ids.iter().map(|i| format!(r#"{{"id":"{i}","name":"{i}"}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","artistInfo2":{{"similarArtist":[{}]}}}}}}"#, a.join(","))
    }

    /// An index of "seed" (by S) and "a" (by A), Jazz of 1960, "left-out" excluded from mixes, and B's
    /// "b1" and "b2", Rock of 1990.
    fn radio_library(c: &Client) {
        let song = |id: &str, artist: &str, genre: &str, year: u32| Song { id: id.into(), artist: artist.into(), artist_id: Some(artist.into()), genre: Some(genre.into()), year, ..Default::default() };
        let songs = [song("seed", "S", "Jazz", 1960), song("a", "A", "Jazz", 1960), song("left-out", "A", "Jazz", 1960), song("b1", "B", "Rock", 1990), song("b2", "B", "Rock", 1990)];
        db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
        c.core.mix_excluded_set(ItemKey::own("left-out"), true).unwrap();
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn a_radio_is_its_seed_then_songs_near_it() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        radio_library(&c);
        fake.route("getArtistInfo2", &artists_json(&["B"]));
        let named = r#"{"id":"far","title":"far","artist":"Far","artistId":"Far"},{"id":"b2","title":"b2","artist":"B","artistId":"B"},{"id":"left-out","title":"x","artist":"B","artistId":"B"},{"id":"ext-deezer-song-1","title":"x","artist":"B","artistId":"B","isExternal":true}"#;
        fake.route("getSimilarSongs?", &format!(r#"{{"subsonic-response":{{"status":"ok","similarSongs":{{"song":[{named}]}}}}}}"#));
        let got: Vec<String> = block(c.radio("seed".into())).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(got[0], "seed");
        assert_eq!(sorted(got[1..].to_vec()), ["a", "b1", "b2"], "the near artist B, then the seed's surroundings; never a far, excluded or provider song");
        let asked = fake.asked();
        assert!(asked.iter().any(|u| u.contains("getSimilarSongs?") && u.contains("id=seed")), "asked by the song, which every server takes: {asked:?}");
        assert!(asked.iter().any(|u| u.contains("getArtistInfo2") && u.contains("id=S&")), "{asked:?}");

        // The server can't be asked: what surrounds the seed in the index.
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        radio_library(&c);
        let got: Vec<String> = block(c.radio("seed".into())).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(got, ["seed", "a"]);

        // Nothing near: random songs of the seed's genre.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.register(vec![Song { id: "lone".into(), genre: Some("Jazz".into()), ..Default::default() }]);
        fake.route("getSimilarSongs?", &songs_json("similarSongs", &["lone"]));
        fake.route("getRandomSongs", &songs_json("randomSongs", &["x", "lone", "ext-deezer-song-1", "y"]));
        let got: Vec<String> = block(c.radio("lone".into())).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(got, ["lone", "x", "y"]);
        assert!(fake.asked().iter().any(|u| u.contains("getRandomSongs") && u.contains("genre=Jazz")));
    }

    #[test]
    fn an_artists_radio_is_its_most_played_song_then_songs_near_it() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        radio_library(&c);
        let played = |id: &str, plays: u32| Song { id: id.into(), artist: "ar".into(), artist_id: Some("ar".into()), genre: Some("Jazz".into()), year: 1960, play_count: plays, ..Default::default() };
        db::index(&mut c.core.db.lock(), &[], &[], &[played("deep", 1), played("hit", 9)]).unwrap();
        fake.route("getArtistInfo2", &artists_json(&["B"]));
        fake.route("getSimilarSongs2", &songs_json("similarSongs2", &["ext-deezer-song-1"]));
        let got: Vec<String> = block(c.artist_radio("ar".into())).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(got[0], "hit");
        let rest = sorted(got[1..].to_vec());
        for expected in ["deep", "b1", "b2"] {
            assert!(rest.iter().any(|id| id == expected), "missing {expected} in {rest:?}");
        }
        assert!(!rest.iter().any(|id| id == "left-out" || id.starts_with("ext-")), "{rest:?}");
        let asked = fake.asked();
        assert!(asked.iter().any(|u| u.contains("getSimilarSongs2") && u.contains("id=ar&")), "{asked:?}");

        // The server can't be asked: what surrounds the most played song in the index.
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        radio_library(&c);
        db::index(&mut c.core.db.lock(), &[], &[], &[played("deep", 1), played("hit", 9)]).unwrap();
        let got: Vec<String> = block(c.artist_radio("ar".into())).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!((got[0].as_str(), sorted(got[1..].to_vec())), ("hit", vec!["a".to_string(), "deep".into(), "seed".into()]));

        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        assert!(block(c.artist_radio("nobody".into())).is_err(), "nothing near and no server: the server's error");
    }

    #[test]
    fn song_of_unknown_id_reads_server() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"not-queued","title":"Q","genre":"Rock","isDir":false}}}"#);
        let s = block(c.song_of("not-queued".into())).unwrap();
        assert_eq!((s.title.as_str(), s.genre.as_deref()), ("Q", Some("Rock")));
        assert!(fake.asked()[0].contains("getSong"), "{:?}", fake.asked());
    }

    #[test]
    fn artist_albums_cached_while_fresh() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let album = |id: &str| Album { id: id.into(), ..Default::default() };
        let page = |songs: &str| format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"a","name":"a","song":[{songs}]}}}}}}"#);
        let one = r#"{"id":"1","title":"1","isDir":false}"#;
        let two = r#"{"id":"2","title":"2","isDir":false}"#;
        let play = || block(c.artist_songs(vec![album("a")])).len();
        fake.answer(&page(one));
        assert_eq!((play(), play(), fake.asked().len()), (1, 1, 1));
        // Aged: read again, so a track added since plays; offline, the aged page plays.
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(&page(&format!("{one},{two}")));
        assert_eq!(play(), 2);
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.fail(crate::transport::FailureKind::Connect);
        assert_eq!(play(), 2);
    }

    #[test]
    fn artist_albums_read_four_at_a_time_in_order() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let albums: Vec<Album> = (0..10).map(|i| Album { id: format!("a{i}"), ..Default::default() }).collect();
        for i in 0..10 {
            fake.route(&format!("&id=a{i}"), &format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"a{i}","name":"a{i}","song":[{{"id":"{i}","title":"{i}","isDir":false}}]}}}}}}"#));
        }
        // The other albums in the first batch answer before the one that must play first.
        *fake.held_route.lock() = Some("&id=a0".into());
        let mut play = std::pin::pin!(c.artist_songs(albums));
        assert!(futures_util::FutureExt::now_or_never(play.as_mut()).is_none());
        assert_eq!(fake.asked().len(), 4, "the first four albums are read together");
        fake.release();
        let got = block(play);
        assert_eq!(fake.asked().len(), 10);
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    }

    /// An artist without albums plays the songs its page shows; one with albums plays those.
    #[test]
    fn an_artist_without_albums_plays_its_songs() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        let bare = crate::ArtistDetail::new(Default::default(), Vec::new(), vec![song("v1"), song("v2")]);
        assert_eq!(block(c.artist_page_songs(bare)).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["v1", "v2"]);
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"a","name":"a","song":[{"id":"1","title":"1","isDir":false}]}}}"#);
        let with_album = crate::ArtistDetail::new(Default::default(), vec![Album { id: "a".into(), ..Default::default() }], vec![song("v1")]);
        assert_eq!(block(c.artist_page_songs(with_album)).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["1"]);
    }

    #[test]
    fn providers_skipped() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let album = |id: &str, is_external| Album { id: id.into(), is_external, ..Default::default() };
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"a1","name":"a1","song":[{"id":"1","title":"1","isDir":false},{"id":"ext-deezer-song-2","title":"2","isDir":false}]}}}"#);
        let got = block(c.artist_songs(vec![album("a1", false), album("ext-2", true), album("pl-deezer-3", false)]));
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["1"]);
        assert_eq!(fake.asked().len(), 1);
        fake.answer(&songs_json("randomSongs", &["x", "ext-deezer-song-1"]));
        assert_eq!(block(c.shuffle_all()).unwrap().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["x"]);
        fake.answer(&songs_json("randomSongs", &["y"]));
        let (songs, from) = block(c.shuffle_library(false)).unwrap();
        assert_eq!((songs.len(), from.kind), (1, crate::OriginKind::ShuffleSongs), "the library's Shuffle of songs");

        // Shuffle albums plays one library album.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"b","name":"B"},{"id":"ext-applemusic-album-1","name":"X","isExternal":true},{"id":"a","name":"A"}]}}}"#);
        let album = |id: &str, songs: &[&str]| {
            let s: Vec<String> = songs.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","isDir":false}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"{id}","name":"{id}","song":[{}]}}}}}}"#, s.join(","))
        };
        fake.answer(&album("b", &["b1", "ext-deezer-song-9", "b2", "b3"]));
        fake.answer(&album("a", &["a1", "a2"]));
        let (got, from) = block(c.shuffle_library(true)).unwrap();
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b1", "b2", "b3"]);
        assert_eq!(from.kind, crate::OriginKind::ShuffleAlbums, "refills add albums");
        let asked = fake.asked();
        assert!(asked[0].contains("getAlbumList2") && asked[0].contains("type=random"), "{asked:?}");
        assert_eq!(asked.len(), 2, "{asked:?}");
    }

    /// Shuffle Albums plays an album the index holds whole from it, in the album's order, a group member's
    /// too; one with a song missing is asked of the server.
    #[test]
    fn shuffled_albums_come_from_the_index() {
        let list = r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al","name":"Al","songCount":3}]}}}"#;
        let song = |id: &str, disc_number, track| Song { id: id.into(), title: id.into(), album_id: Some("al".into()), disc_number, track, ..Default::default() };
        let songs = [song("third", 2, 1), song("second", 1, 2), song("first", 1, 1)];
        let source = |held: &[Song]| {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            db::index(&mut c.core.db.lock(), &[], &[Album { id: "al".into(), name: "Al".into(), song_count: 3, ..Default::default() }], held).unwrap();
            fake.route("getAlbumList2", list);
            fake.route("getAlbum?", r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"Al","songCount":3,"song":[{"id":"asked","title":"asked"}]}}}"#);
            (c, fake)
        };
        let play = |c: &Client| block(c.shuffle_library(true)).unwrap().0.into_iter().map(|s| (s.id, s.source)).collect::<Vec<_>>();
        let of = |ids: &[&str], source: Option<&str>| ids.iter().map(|id| (id.to_string(), source.map(String::from))).collect::<Vec<_>>();

        let (c, fake) = source(&songs);
        assert_eq!(play(&c), of(&["first", "second", "third"], None));
        assert_eq!(fake.asked().len(), 1, "{:?}", fake.asked());

        let (c, fake) = source(&songs[1..]);
        assert_eq!(play(&c), of(&["asked"], None));
        assert_eq!(fake.asked().len(), 2, "{:?}", fake.asked());

        let (g, _) = client(NetProfile::default());
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let (a, fake) = source(&songs);
        g.core.source_added("a".into(), a).unwrap();
        assert_eq!(play(&g), of(&["first", "second", "third"], Some("a")));
        assert_eq!(fake.asked().len(), 1, "{:?}", fake.asked());
    }

    /// 300 songs by 30 artists, half of them jazz, named so that the list by artist starts with ten of "A00".
    fn big_library(c: &Client) -> Vec<Song> {
        let songs: Vec<Song> = (0..300).map(|i| Song {
            id: format!("s{i:03}"),
            title: format!("T{i:03}"),
            artist: format!("A{:02}", i / 10),
            artist_id: Some(format!("a{:02}", i / 10)),
            genre: Some(if i % 2 == 0 { "Jazz" } else { "Rock" }.into()),
            year: if i < 250 { 2005 } else { 1995 },
            ..Default::default()
        }).collect();
        db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
        songs
    }

    /// A tap on the songs list queues the rows read so far; shuffled, songs of the whole list join them,
    /// as the list was filtered.
    #[test]
    fn a_shuffled_songs_list_reaches_all_of_it() {
        use crate::browse::LibraryFilter;
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        big_library(&c);
        let start = |filter: LibraryFilter| {
            let rows = c.core.songs_filtered("ARTIST".into(), false, false, filter, 0).unwrap();
            assert!(!rows.exhausted || rows.songs.len() < 200);
            c.core.session.register(rows.songs.clone());
            c.core.session.set(rows.songs.iter().map(Keyed::key).collect(), Some(3), false, Some(crate::PageOrigin::new(crate::OriginKind::Songs, "")));
            rows.songs.len()
        };
        assert_eq!(start(LibraryFilter::default()), 200);
        assert!(c.core.session.shuffle(true).follows);
        assert_eq!(block(c.queue_follow()).unwrap().edit.songs.len(), 100);
        let queued = c.core.session.snapshot().1;
        assert_eq!(queued.iter().collect::<HashSet<_>>().len(), 300, "every song once");
        assert_eq!(c.core.session.playlist(|p| p.current()), Some(3), "the song playing goes on");

        // Kept over a restart, whichever song went first meanwhile.
        assert_eq!(start(LibraryFilter::default()), 200);
        c.core.session.remove(0, 1);
        c.core.queue_save(&c.core.queue_taken(None), 0).unwrap();
        c.core.session.set(Vec::new(), None, false, None);
        let q = c.core.load_queue().unwrap();
        c.core.session.set(q.songs.iter().map(Keyed::key).collect(), Some(q.index), false, q.origin);
        assert!(c.core.session.shuffle(true).follows, "restored");
        assert_eq!(block(c.queue_follow()).unwrap().edit.songs.len(), 101);

        assert_eq!(start(LibraryFilter { genre: Some("Jazz".into()), ..Default::default() }), 150);
        assert!(!c.core.session.shuffle(true).follows, "all of the filtered list is queued");

        // A decade's page read whole starts with the same rows as the whole list, shown before it.
        assert_eq!(start(LibraryFilter::default()), 200);
        let decade = c.core.songs_filtered_whole("ARTIST", false, false, &crate::browse::decade_scope(2000)).unwrap();
        c.core.session.register(decade.clone());
        c.core.session.set(decade.iter().map(Keyed::key).collect(), Some(3), false, Some(crate::PageOrigin::new(crate::OriginKind::Songs, "")));
        c.core.session.shuffle(true);
        block(c.queue_follow());
        assert_eq!(c.core.session.snapshot().1.len(), 250, "no song of another decade joins");
    }

    /// The songs list's Shuffle plays only what its filter keeps; with none it is the library's, from the
    /// index once that is whole, sooner songs not heard in the last days.
    #[test]
    fn shuffle_keeps_to_the_filter_and_rests_songs() {
        use crate::browse::LibraryFilter;
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let songs = big_library(&c);
        let jazz = block(c.shuffle_listed(false, LibraryFilter { genre: Some("Jazz".into()), ..Default::default() })).unwrap();
        assert_eq!((jazz.songs.len(), jazz.from.kind), (150, crate::OriginKind::Songs));
        assert!(jazz.songs.iter().all(|s| s.genre.as_deref() == Some("Jazz")));
        assert!(jazz.songs.windows(2).all(|w| w[0].artist != w[1].artist));
        assert!(fake.asked().is_empty());

        // The index still being filled holds only the start of the library: the server is asked.
        fake.answer(&songs_json("randomSongs", &["x"]));
        assert_eq!(block(c.shuffle_listed(false, LibraryFilter::default())).unwrap().songs.len(), 1);

        c.core.kv_put("index.synced_state", "1");
        for s in &songs[..100] {
            crate::history::record(&mut c.core.db.lock(), s, db::now_ms() - 3_600_000, 200_000, 0, db::now_ms()).unwrap();
        }
        let all = block(c.shuffle_listed(false, LibraryFilter::default())).unwrap();
        assert_eq!((all.songs.len(), all.from.kind, fake.asked().len()), (200, crate::OriginKind::ShuffleSongs, 1));
        assert!(all.songs.iter().all(|s| s.id.as_str() >= "s100"), "200 songs rested");
    }
}
