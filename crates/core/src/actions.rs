//! Play-action calls: the songs a radio, artist, shuffle or M3U import plays. Taps and
//! shuffle order are nori-queue's.

use crate::autofill::seed_now;
use futures_util::StreamExt;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::{m3u, Album, Core, ItemKey, Keyed, Result, Song};

pub use nori_queue::actions::*;

impl Client {
    /// Song `id` of this client's source as the queue or the downloads keep it.
    pub(crate) fn stored_song_of(&self, id: &str) -> Option<Song> {
        let key = ItemKey::own(id);
        self.core.session.song(&key).or_else(|| self.core.download_song(&key))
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

    /// The library songs of the first `wanted` albums that have any; provider albums and songs are skipped
    /// (playing one makes the server download it).
    pub(crate) async fn library_albums(&self, albums: Vec<Album>, wanted: usize) -> Vec<Song> {
        let mut out = Vec::new();
        let mut found = 0;
        for a in albums.into_iter().filter(|a| !a.is_provider()) {
            let mut songs: Vec<Song> = self.album_songs_keyed(&a.key()).await.unwrap_or_default();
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
}

impl Core {
    /// The finished download `id`, as stored.
    pub fn download_song(&self, id: &ItemKey) -> Option<Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!(concat!("SELECT {} FROM downloads i WHERE ", crate::db::of_key!(), " AND done=1"), crate::db::items::SONG);
        let song = c.prepare_cached(&sql).ok()?.query_row(crate::db::key_params(id), |r| crate::db::items::song(r, 0)).optional().ok()?;
        song
    }

    /// Song `id` as the local index keeps it.
    pub(crate) fn indexed_song(&self, id: &str) -> Option<Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND id=?2", crate::db::items::SONG);
        let song = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Song, id], |r| crate::db::items::song(r, 0)).optional().ok()?;
        song
    }

    /// Artist `artist_id`'s most played song in the local index.
    fn most_played_of_artist(&self, artist_id: &str) -> Option<Song> {
        use rusqlite::OptionalExtension;
        let c = self.db.lock();
        let sql = format!("SELECT {} FROM items i WHERE server=sid() AND kind=?1 AND artist_id=?2 ORDER BY coalesce(i.play_count, 0) DESC, i.id LIMIT 1", crate::db::items::SONG);
        let song = c.prepare_cached(&sql).ok()?.query_row(rusqlite::params![crate::db::ItemKind::Song, artist_id], |r| crate::db::items::song(r, 0)).optional().ok()?;
        song
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A radio from song `id`: the server's similar songs in its order, then what the index and history
    /// pick around it while there is room ([radio_queue]). The picks alone when the server has none or
    /// can't be asked; random songs of its genre when neither has anything.
    pub async fn radio(&self, id: String) -> NetResult<Vec<Song>> {
        let picks = self.core.mix_instant(id.clone(), RADIO as u32, seed_now())?;
        let excluded = self.core.mix_excluded_songs()?;
        let similar = match self.songs(Read::SimilarSongs { id: id.clone(), count: RADIO }).await {
            Ok(similar) => similar,
            Err(_) if picks.len() > 1 => return Ok(picks),
            Err(e) => return Err(e),
        };
        let listed = similar.iter().find(|s| s.id == id);
        let seed = match (self.stored_song_of(&id).or_else(|| picks.first().cloned()), listed) {
            // A YouTube Home row says no length; the radio's copy does.
            (Some(seed), Some(l)) if seed.duration == 0 => Song { duration: l.duration, ..seed },
            (Some(seed), _) => seed,
            (None, Some(l)) => l.clone(),
            (None, None) => self.song_of(id).await?,
        };
        if let Some(queue) = radio_queue(seed.clone(), similar.into_iter().chain(picks), &excluded) {
            return Ok(queue);
        }
        let random = self.songs(Read::RandomSongs { size: RADIO, genre: seed.genre.clone() }).await?;
        Ok(radio_queue(seed.clone(), random, &excluded).unwrap_or_else(|| vec![seed]))
    }

    /// An instant mix from artist `id`: the server's songs similar to the artist in its order, then what the
    /// index and history pick around the artist's most played song while there is room. The picks alone when
    /// the server has none or can't be asked; nothing when neither has any.
    pub async fn artist_radio(&self, id: String) -> NetResult<Vec<Song>> {
        let picks = match self.core.most_played_of_artist(&id) {
            Some(seed) => self.core.mix_instant(seed.id, RADIO as u32, seed_now())?,
            None => Vec::new(),
        };
        let similar = match self.songs(Read::SimilarSongs { id, count: RADIO }).await {
            Ok(similar) => similar,
            Err(_) if !picks.is_empty() => Vec::new(),
            Err(e) => return Err(e),
        };
        let excluded = self.core.mix_excluded_songs()?;
        let mut songs = similar.into_iter().chain(picks).filter(|s| !s.is_provider() && !excluded.contains(&s.key()));
        Ok(match songs.next() {
            Some(first) => radio_queue(first.clone(), songs, &excluded).unwrap_or_else(|| vec![first]),
            None => Vec::new(),
        })
    }

    /// The library songs of `albums` in order, skipping provider and unreadable albums.
    pub async fn artist_songs(&self, albums: Vec<Album>) -> Vec<Song> {
        let reads = albums.into_iter().filter(|a| !a.is_provider()).map(|a| self.cached_or_fetched(Read::AlbumById { id: a.id }));
        // A few at a time: an artist can have dozens of albums.
        let pages: Vec<_> = futures_util::stream::iter(reads).buffered(4).collect().await;
        let mut songs: Vec<Song> = pages.into_iter().filter_map(|p| p.ok().flatten()).flat_map(Page::songs).collect();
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
        let mut songs = self.songs(Read::RandomSongs { size: SHUFFLE_ALL, genre: None }).await?;
        songs.retain(|s| !s.is_provider());
        Ok(songs)
    }

    /// One random library album, whole; refills add more ([`crate::OriginKind::ShuffleAlbums`]).
    pub async fn shuffle_albums(&self) -> NetResult<Vec<Song>> {
        let albums = self.read_now(Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: SHUFFLE_ALBUMS, offset: 0, genre: None }).await?.albums();
        Ok(self.library_albums(albums, 1).await)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Matches an M3U against the index; unmatched entries are only counted.
    pub fn m3u_import(&self, text: String) -> Result<M3uImport> {
        let matched = self.m3u_match(m3u::m3u_parse(text))?;
        let song_ids: Vec<String> = matched.iter().flatten().map(|s| s.id.clone()).collect();
        Ok(M3uImport { entries: matched.len() as u32, song_ids })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::{db, history::tests::song};

    fn songs_json(key: &str, ids: &[&str]) -> String {
        let s: Vec<String> = ids.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","isDir":false}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","{key}":{{"song":[{}]}}}}}}"#, s.join(","))
    }

    #[test]
    fn a_radio_is_the_servers_similar_songs_then_its_picks() {
        // "seed" is indexed with one song like it, "a" (the picks); "lone" is not, so it has none.
        let plenty: Vec<String> = (0..RADIO + 10).map(|i| format!("s{i}")).collect();
        let first_of_plenty = plenty[..RADIO as usize - 1].iter().map(String::as_str);
        let cases: Vec<(&str, &str, Vec<String>, Vec<&str>)> = vec![
            ("the server has plenty", "seed", vec![songs_json("similarSongs2", &plenty.iter().map(String::as_str).collect::<Vec<_>>())], std::iter::once("seed").chain(first_of_plenty).collect()),
            ("the server has a few", "seed", vec![songs_json("similarSongs2", &["s2", "s1"])], vec!["seed", "s2", "s1", "a"]),
            (
                "the server's answer leaves out the seed, excluded, repeated and provider songs",
                "seed",
                vec![songs_json("similarSongs2", &["s1", "left-out", "s1", "seed", "a", "ext-deezer-song-1", "s2"])],
                vec!["seed", "s1", "a", "s2"],
            ),
            ("the server has none", "seed", vec![songs_json("similarSongs2", &[])], vec!["seed", "a"]),
            ("the server can't be asked", "seed", vec![], vec!["seed", "a"]),
            ("neither has any", "lone", vec![songs_json("similarSongs2", &["lone"]), songs_json("randomSongs", &["x", "lone", "ext-deezer-song-1", "y"])], vec!["lone", "x", "y"]),
        ];
        for (case, seed, answers, want) in cases {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            let near = |id: &str| Song { id: id.into(), genre: Some("Jazz".into()), year: 1960, ..Default::default() };
            db::index(&mut c.core.db.lock(), &[], &[], &[near("seed"), near("a"), near("left-out")]).unwrap();
            c.core.mix_excluded_set(ItemKey::own("left-out"), true).unwrap();
            c.core.session.register(vec![Song { id: "lone".into(), genre: Some("Jazz".into()), ..Default::default() }]);
            for a in &answers {
                fake.answer(a);
            }
            let got = block(c.radio(seed.into())).unwrap();
            assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), want, "{case}");
            let random = fake.asked().iter().any(|u| u.contains("getRandomSongs") && u.contains("genre=Jazz"));
            assert_eq!(random, seed == "lone", "{case}: random songs of the seed's genre only when neither has any");
        }
    }

    #[test]
    fn an_artists_instant_mix_is_the_servers_similar_songs_then_its_picks() {
        // The artist "ar" has "hit" (most played) and "deep" indexed; "near" is like them.
        let cases: Vec<(&str, Vec<String>, Vec<&str>)> = vec![
            ("the server has some", vec![songs_json("similarSongs2", &["s1", "hit", "ext-deezer-song-1", "left-out", "s2"])], vec!["s1", "hit", "s2", "near", "deep"]),
            ("the server has none", vec![songs_json("similarSongs2", &[])], vec!["hit", "near", "deep"]),
            ("the server can't be asked", vec![], vec!["hit", "near", "deep"]),
        ];
        for (case, answers, want) in cases {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            let near = |id: &str, artist: &str, plays: u32| Song { id: id.into(), artist_id: Some(artist.into()), genre: Some("Jazz".into()), year: 1960, play_count: plays, ..Default::default() };
            db::index(&mut c.core.db.lock(), &[], &[], &[near("deep", "ar", 1), near("hit", "ar", 9), near("near", "other", 0), near("left-out", "other", 0)]).unwrap();
            c.core.mix_excluded_set(ItemKey::own("left-out"), true).unwrap();
            for a in &answers {
                fake.answer(a);
            }
            let mut got: Vec<String> = block(c.artist_radio("ar".into())).unwrap().into_iter().map(|s| s.id).collect();
            // The picks after the server's come shuffled; the server's keep its order.
            let server = want.iter().take_while(|w| **w != "near" && **w != "deep").count().min(got.len());
            got[server..].sort();
            let mut want: Vec<String> = want.into_iter().map(String::from).collect();
            want[server..].sort();
            assert_eq!(got, want, "{case}");
            assert!(fake.asked().is_empty() || fake.asked()[0].contains("getSimilarSongs2") && fake.asked()[0].contains("id=ar"), "{case}: {:?}", fake.asked());
        }
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        assert!(block(c.artist_radio("nobody".into())).is_err(), "no picks and no server: the server's error");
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
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"a{i}","name":"a{i}","song":[{{"id":"{i}","title":"{i}","isDir":false}}]}}}}}}"#));
        }
        *fake.pends.lock() = true;
        let mut play = std::pin::pin!(c.artist_songs(albums));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(play.as_mut(), &mut cx).is_pending());
        assert!(fake.asked().len() <= 4, "{} asked at once", fake.asked().len());
        let got = block(play);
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

    #[test]
    fn m3u_import_counts_matches() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        db::index(&mut core.db.lock(), &[], &[], &[song("1", "Dogs", "Pink Floyd", "Animals", "", 1977)]).unwrap();
        let text = "#EXTM3U\n#EXTINF:200,Pink Floyd - Dogs\na.flac\n#EXTINF:100,Nobody - Nothing\nb.flac\n";
        let r = core.m3u_import(text.into()).unwrap();
        assert_eq!((r.song_ids.as_slice(), r.entries), (["1".to_string()].as_slice(), 2));
        let none = core.m3u_import("#EXTM3U\n#EXTINF:1,X - Y\nc.mp3\n".into()).unwrap();
        assert!(none.song_ids.is_empty());
        assert_eq!(none.entries, 1);
    }
}
