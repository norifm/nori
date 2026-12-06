//! The differential harness: one scripted session of reads and writes per provider, each step's pages,
//! freshness and requests written as a transcript and compared with the one recorded from the code
//! before providers shared the page store (tests/golden/). `NORI_BLESS=1` writes it anew; every change
//! to a transcript is an old bug with its own test.

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::cache_policy::{Page, Read, Stored};
use crate::client::{Client, NetResult};
use crate::transport::{Exchange, FailureKind, Network, Transport, TransportError, TransportResponse};
use crate::{Album, Artist, Song};

/// A session's steps as text.
pub(crate) struct Transcript {
    name: &'static str,
    out: String,
}

impl Transcript {
    pub(crate) fn new(name: &'static str) -> Self {
        Transcript { name, out: String::new() }
    }

    pub(crate) fn step(&mut self, label: &str) {
        let _ = writeln!(self.out, "== {label}");
    }

    pub(crate) fn line(&mut self, s: impl std::fmt::Display) {
        let _ = writeln!(self.out, "{s}");
    }

    pub(crate) fn page(&mut self, p: &Page) {
        self.line(format!("page {}", said(p)));
    }

    pub(crate) fn stored(&mut self, read: &Read, s: &NetResult<Stored>) {
        match s {
            Ok(s) => self.line(format!("stored {read:?}: {} digest={} fresh={}", s.page.as_ref().map_or("none".into(), said), s.digest.is_some(), s.fresh)),
            Err(e) => self.line(format!("stored {read:?}: error {e:?}")),
        }
    }

    pub(crate) fn result<T>(&mut self, what: &str, r: &NetResult<T>) {
        match r {
            Ok(_) => self.line(format!("{what}: ok")),
            Err(e) => self.line(format!("{what}: error {e:?}")),
        }
    }

    /// Compares with the golden transcript, or writes it with `NORI_BLESS=1`.
    pub(crate) fn finish(self) {
        let path = format!("{}/tests/golden/{}.txt", std::env::var("CARGO_MANIFEST_DIR").unwrap(), self.name);
        if std::env::var("NORI_BLESS").is_ok_and(|v| v == "1") {
            std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
            std::fs::write(&path, &self.out).unwrap();
            return;
        }
        let golden = std::fs::read_to_string(&path).unwrap_or_default();
        if golden != self.out {
            let at = golden.lines().zip(self.out.lines()).position(|(a, b)| a != b).unwrap_or_else(|| golden.lines().count().min(self.out.lines().count()));
            let step = self.out.lines().take(at + 1).filter(|l| l.starts_with("== ")).last().unwrap_or_default().to_string();
            std::fs::write(format!("{path}.new"), &self.out).unwrap();
            panic!(
                "{} differs from {path} at line {} ({step}):\n  was: {}\n  now: {}\n(the whole run is in {path}.new)",
                self.name,
                at + 1,
                golden.lines().nth(at).unwrap_or("<end>"),
                self.out.lines().nth(at).unwrap_or("<end>")
            );
        }
    }
}

fn hash(p: &Page) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{p:?}").hash(&mut h);
    format!("{:016x}", h.finish())
}

fn song(s: &Song) -> String {
    format!("{}{}/{}", s.id, if s.starred { "*" } else { "" }, s.duration)
}

fn album(a: &Album) -> String {
    format!("{}{}/{}", a.id, if a.starred { "*" } else { "" }, a.song_count)
}

fn artist(a: &Artist) -> String {
    format!("{}{}", a.id, if a.starred { "*" } else { "" })
}

fn list<T>(v: &[T], f: impl Fn(&T) -> String) -> String {
    v.iter().map(f).collect::<Vec<_>>().join(",")
}

/// What a page shows, short, and a hash of all of it.
pub(crate) fn said(p: &Page) -> String {
    let short = match p {
        Page::Albums { v } => format!("albums [{}]", list(v, album)),
        Page::Artists { v } => format!("artists [{}]", list(v, artist)),
        Page::AlbumPage { v } => format!("album {} [{}]", album(&v.album), list(&v.songs, song)),
        Page::ArtistPage { v } => format!("artist {} [{}] [{}]", artist(&v.artist), list(&v.albums, album), list(&v.songs, song)),
        Page::About { v } => format!("about {:?} [{}]", v.image_url, list(&v.similar, artist)),
        Page::Songs { v } => format!("songs [{}]", list(v, song)),
        Page::OneSong { v } => format!("song {:?}", v.as_ref().map(song)),
        Page::Playlists { v } => format!("playlists [{}]", list(v, |p| format!("{}/{}", p.id, p.song_count))),
        Page::PlaylistPage { v } => format!("playlist {}/{} [{}]", v.playlist.id, v.playlist.duration, list(&v.songs, song)),
        Page::StarredPage { v } => format!("starred [{}] [{}] [{}] {}", list(&v.artists, artist), list(&v.albums, album), list(&v.songs, song), v.library_songs),
        Page::Genres { v } => format!("genres [{}]", list(v, |g| format!("{}:{}", g.name, g.song_count))),
        Page::Stations { v } => format!("stations [{}]", list(v, |s| s.id.clone())),
        Page::LyricsPage { v } => format!("lyrics synced={} lines={}", v.synced, v.lines.len()),
        Page::DirectoryPage { v } => format!("folder {} [{}] [{}]", v.id, list(&v.folders, artist), list(&v.songs, song)),
        Page::Found { v } => format!("found [{}] [{}] [{}] [{}]", list(&v.artists, artist), list(&v.albums, album), list(&v.songs, song), list(&v.playlists, |p| p.id.clone())),
        Page::Folders { v } => format!("folders [{}]", list(v, |f| f.name.clone())),
        Page::Status { v } => format!("status {v:?}"),
        Page::ShareUrl { v } => format!("share {v}"),
        Page::Queue { v, by } => format!("queue [{}] at {} {} ms by {by:?}", list(&v.songs, song), v.index, v.position_ms),
        Page::Feed { v } => format!(
            "feed {}",
            list(v, |s| format!("{{{}: [{}] [{}] [{}] [{}]}}", s.title, list(&s.songs, song), list(&s.albums, album), list(&s.artists, artist), list(&s.playlists, |p| p.id.clone())))
        ),
    };
    format!("{short} #{}", hash(p))
}

/// Ages every kept answer past its freshness window.
pub(crate) fn age(c: &Client) {
    c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
    c.core.kept.lock().values_mut().for_each(|k| k.at = 0);
}

/// Every page `read_each` shows, then how it ended.
pub(crate) fn each(t: &mut Transcript, c: &Client, read: Read) {
    let mut pages = Vec::new();
    let r = crate::client::tests::block(c.read_each(read.clone(), |p| pages.push(p)));
    t.line(format!("read_each {read:?}"));
    for p in &pages {
        t.page(p);
    }
    t.result("ended", &r);
}

/// `read_now`'s page.
pub(crate) fn now(t: &mut Transcript, c: &Client, read: Read) {
    let r = crate::client::tests::block(c.read_now(read.clone()));
    t.line(format!("read_now {read:?}"));
    match &r {
        Ok(p) => t.page(p),
        Err(e) => t.line(format!("error {e:?}")),
    }
}

pub(crate) struct Marked;

impl crate::library::StarsShown for Marked {
    fn moved(&self) {}
}

/// A Subsonic server answering by endpoint (or by endpoint and parameters, first), recording what was
/// asked without the address and the signature; offline it answers nothing.
#[derive(Default)]
struct Server {
    answers: Mutex<std::collections::HashMap<String, String>>,
    asked: Mutex<Vec<String>>,
    offline: Mutex<bool>,
}

impl Server {
    fn answer(&self, key: &str, body: &str) {
        self.answers.lock().insert(key.into(), format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","type":"navidrome",{body}}}}}"#));
    }

    fn refuse(&self, key: &str, code: i32) {
        self.answers.lock().insert(key.into(), format!(r#"{{"subsonic-response":{{"status":"failed","error":{{"code":{code},"message":"no"}}}}}}"#));
    }

    /// What was asked since last taken.
    fn taken(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock())
    }
}

#[async_trait::async_trait]
impl Transport for Server {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        let rest = url.split_once("/rest/").map_or(url.as_str(), |(_, r)| r);
        let (endpoint, query) = rest.split_once('?').unwrap_or((rest, ""));
        let params = query.split_once("&f=json").map_or("", |(_, p)| p);
        let asked = format!("{endpoint}{params}");
        self.asked.lock().push(asked.clone());
        if *self.offline.lock() {
            return Err(TransportError::Failed { kind: FailureKind::Connect, detail: None });
        }
        let answers = self.answers.lock();
        let body = answers.get(&asked).or_else(|| answers.get(endpoint)).cloned().unwrap_or_else(|| r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#.into());
        Ok(TransportResponse { status: 200, body: body.into_bytes(), headers: Vec::new() })
    }
    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(request.url, request.timeout_ms).await
    }
    fn address_changed(&self) {}
    fn network(&self) -> Network {
        Network::Unmetered
    }
}

const SONG: &str = r#"{"id":"s1","title":"One","artist":"A","artistId":"ar1","album":"Al","albumId":"al1","duration":200,"isDir":false}"#;
const SONG2: &str = r#"{"id":"s2","title":"Two","artist":"A","artistId":"ar1","album":"Al","albumId":"al1","duration":180,"starred":"2024-01-01T00:00:00Z","isDir":false}"#;
const PROVIDER_SONG: &str = r#"{"id":"ext-deezer-song-9","title":"Nine","isExternal":true,"duration":100}"#;
const ALBUM: &str = r#"{"id":"al1","name":"Al","artist":"A","artistId":"ar1","year":1999,"songCount":2}"#;
const ALBUM2: &str = r#"{"id":"al2","name":"Bl","artist":"B","year":2005,"songCount":1,"starred":"2024-01-01T00:00:00Z"}"#;
const ARTIST: &str = r#"{"id":"ar1","name":"A"}"#;

/// The reads a screen keeps, each in the order the steps read them.
fn kept_reads() -> Vec<Read> {
    use crate::browse::AlbumSort;
    vec![
        Read::AlbumList { kind: AlbumSort::Newest, size: 20, offset: 0, genre: None },
        Read::AlbumList { kind: AlbumSort::Starred, size: 20, offset: 0, genre: None },
        Read::AlbumList { kind: AlbumSort::ByGenre, size: 20, offset: 0, genre: Some("Rock".into()) },
        Read::AlbumsByYear { from: 2000, to: 2010, size: 20, offset: 0 },
        Read::FavouriteAlbums { size: 20 },
        Read::ArtistIndex,
        Read::AlbumById { id: "al1".into() },
        Read::ArtistById { id: "ar1".into() },
        Read::ArtistAbout { id: "ar1".into() },
        Read::TopSongs { name: "A".into(), id: Some("ar1".into()) },
        Read::PlaylistList,
        Read::PlaylistById { id: "p1".into() },
        Read::StarredItems,
        Read::GenreList,
        Read::RadioList,
        Read::LyricsBySong { song_id: "s1".into() },
        Read::FolderIndex,
        Read::FolderById { id: "d1".into() },
        Read::HomeFeed,
    ]
}

fn asked_reads() -> Vec<Read> {
    use crate::browse::AlbumSort;
    vec![
        Read::AlbumList { kind: AlbumSort::Random, size: 5, offset: 0, genre: None },
        Read::MusicFolders,
        Read::Ping,
        Read::Search { query: "a".into(), songs: 5, albums: 5, artists: 5 },
        Read::SongPage { offset: 0, count: 10 },
        Read::RandomSongs { size: 5, genre: Some("Rock".into()) },
        Read::SongsByGenre { genre: "Rock".into(), count: 5, offset: 0 },
        Read::SimilarSongs { id: "s1".into(), count: 5 },
        Read::SongById { id: "s1".into() },
        Read::AlbumSongs { id: "al1".into() },
        Read::PlaylistSongs { id: "p1".into() },
        Read::NowPlaying { id: "s1".into() },
        Read::ShareLink { id: "s1".into() },
        Read::PullQueue,
    ]
}

/// Which kept reads still show at once (and whether fresh), in [`kept_reads`]' order.
pub(crate) fn kept(t: &mut Transcript, c: &Client, reads: &[Read]) {
    let shown: Vec<String> = reads
        .iter()
        .map(|r| match c.read_stored(r.clone()) {
            Ok(Stored { page: Some(_), fresh, .. }) => if fresh { "F" } else { "s" }.to_string(),
            Ok(_) => "-".into(),
            Err(_) => "!".into(),
        })
        .collect();
    t.line(format!("kept {}", shown.join("")));
}

fn subsonic_answers(s: &Server) {
    s.answer("getAlbumList2", &format!(r#""albumList2":{{"album":[{ALBUM},{ALBUM2}]}}"#));
    s.answer("getArtists", &format!(r#""artists":{{"index":[{{"name":"A","artist":[{ARTIST}]}}]}}"#));
    s.answer("getAlbum", &format!(r#""album":{{"id":"al1","name":"Al","artist":"A","songCount":2,"song":[{SONG},{SONG2}]}}"#));
    s.answer("getArtist", &format!(r#""artist":{{"id":"ar1","name":"A","album":[{ALBUM}]}}"#));
    s.answer("getArtistInfo2", &format!(r#""artistInfo2":{{"biography":"Bio","mediumImageUrl":"http://m","similarArtist":[{ARTIST}]}}"#));
    s.answer("getTopSongs", &format!(r#""topSongs":{{"song":[{SONG}]}}"#));
    s.answer("getPlaylists", r#""playlists":{"playlist":[{"id":"p1","name":"P","songCount":1}]}"#);
    s.answer("getPlaylist", &format!(r#""playlist":{{"id":"p1","name":"P","entry":[{SONG}]}}"#));
    s.answer("getStarred2", &format!(r#""starred2":{{"artist":[{ARTIST}],"album":[{ALBUM2}],"song":[{SONG2}]}}"#));
    s.answer("getGenres", r#""genres":{"genre":[{"value":"Jazz","songCount":1},{"value":"Rock","songCount":9}]}"#);
    s.answer("getInternetRadioStations", r#""internetRadioStations":{"internetRadioStation":[{"id":"r1","name":"R","streamUrl":"http://r"}]}"#);
    s.answer("getLyricsBySongId", r#""lyricsList":{"structuredLyrics":[{"synced":true,"line":[{"start":1000,"value":"Hello"}]}]}"#);
    s.answer("getIndexes", r#""indexes":{"index":[{"name":"A","artist":[{"id":"d1","name":"Folder"}]}]}"#);
    s.answer("getMusicDirectory", &format!(r#""directory":{{"id":"d1","name":"Folder","child":[{{"id":"d2","title":"Sub","isDir":true}},{SONG}]}}"#));
    s.answer("getMusicFolders", r#""musicFolders":{"musicFolder":[{"id":7,"name":"Music"}]}"#);
    s.answer("search3", &format!(r#""searchResult3":{{"artist":[{ARTIST}],"album":[{ALBUM}],"song":[{SONG},{PROVIDER_SONG}]}}"#));
    s.answer("getRandomSongs", &format!(r#""randomSongs":{{"song":[{SONG},{SONG2}]}}"#));
    s.answer("getSongsByGenre", &format!(r#""songsByGenre":{{"song":[{SONG2}]}}"#));
    s.answer("getSimilarSongs2", &format!(r#""similarSongs2":{{"song":[{SONG2}]}}"#));
    s.answer("getSong", &format!(r#""song":{SONG}"#));
    s.answer("createShare", r#""shares":{"share":[{"url":"http://share/1"}]}"#);
    s.answer("getPlayQueue", &format!(r#""playQueue":{{"entry":[{SONG},{SONG2}],"current":"s2","position":1234,"changedBy":"web"}}"#));
}

/// A Subsonic profile over [`Server`], scoped to music folder 7.
fn subsonic() -> (Arc<Client>, Arc<Server>) {
    let core = crate::Core::new(String::new(), "harness".into(), Default::default()).unwrap();
    core.configure(crate::ServerConfig { url: "http://h".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
    let server = Arc::new(Server::default());
    subsonic_answers(&server);
    let c = Client::new(core, server.clone(), Default::default());
    c.set_profile(crate::client::NetProfile { url: "http://h".into(), music_folder_ids: vec!["7".into()], ..Default::default() });
    (c, server)
}

fn asked(t: &mut Transcript, s: &Server) {
    for a in s.taken() {
        t.line(format!("asked {a}"));
    }
}

#[test]
fn a_subsonic_session() {
    use crate::client::{Starrable, Write};
    use crate::client::tests::block;
    let mut t = Transcript::new("providers-subsonic");
    let (c, s) = subsonic();
    let reads = kept_reads();

    t.step("first reads: the server's pages, kept");
    for r in &reads {
        each(&mut t, &c, r.clone());
        asked(&mut t, &s);
    }
    t.step("stored");
    for r in &reads {
        t.stored(r, &c.read_stored(r.clone()));
    }
    t.step("read again while fresh: nothing asked");
    for r in &reads {
        each(&mut t, &c, r.clone());
    }
    asked(&mut t, &s);

    t.step("aged, the same answers: the kept pages only");
    age(&c);
    for r in &reads {
        each(&mut t, &c, r.clone());
    }
    asked(&mut t, &s);

    t.step("aged, changed answers: the kept page, then the server's");
    age(&c);
    s.answer("getAlbumList2", &format!(r#""albumList2":{{"album":[{ALBUM2}]}}"#));
    s.answer("getGenres", r#""genres":{"genre":[{"value":"Pop","songCount":3}]}"#);
    for r in &reads {
        each(&mut t, &c, r.clone());
    }
    asked(&mut t, &s);
    subsonic_answers(&s);

    t.step("reads always asked");
    for r in asked_reads() {
        now(&mut t, &c, r.clone());
        t.stored(&r, &c.read_stored(r.clone()));
        each(&mut t, &c, r.clone());
        asked(&mut t, &s);
    }
    t.step("read_now of kept reads keeps nothing new");
    age(&c);
    for r in &reads {
        now(&mut t, &c, r.clone());
    }
    kept(&mut t, &c, &reads);
    asked(&mut t, &s);
    for r in &reads {
        each(&mut t, &c, r.clone());
    }
    s.taken();
    kept(&mut t, &c, &reads);

    t.step("a heart: sent, and what lists hearts is asked again");
    c.core.session.register(vec![Song { id: "s9".into(), title: "Nine known".into(), duration: 90, ..Default::default() }]);
    t.result("star s1", &block(c.star(Starrable::Song, "s1".into(), true, Arc::new(Marked))));
    asked(&mut t, &s);
    kept(&mut t, &c, &reads);
    for r in [Read::StarredItems, Read::AlbumById { id: "al1".into() }, Read::FavouriteAlbums { size: 20 }] {
        each(&mut t, &c, r);
    }
    asked(&mut t, &s);

    t.step("an album unstarred leaves the favourites at once");
    t.result("unstar al2", &block(c.star(Starrable::Album, "al2".into(), false, Arc::new(Marked))));
    asked(&mut t, &s);
    kept(&mut t, &c, &reads);
    for r in [Read::FavouriteAlbums { size: 20 }, Read::AlbumList { kind: crate::browse::AlbumSort::Starred, size: 20, offset: 0, genre: None }, Read::StarredItems] {
        t.stored(&r, &c.read_stored(r.clone()));
    }

    t.step("offline: a heart is queued and the favourites show it");
    *s.offline.lock() = true;
    t.result("star s9", &block(c.star(Starrable::Song, "s9".into(), true, Arc::new(Marked))));
    t.line(format!("pending {}", c.core.pending_list().unwrap().len()));
    for r in [Read::StarredItems, Read::AlbumById { id: "al1".into() }, Read::PlaylistList, Read::HomeFeed] {
        each(&mut t, &c, r.clone());
        t.stored(&r, &c.read_stored(r.clone()));
    }
    t.result("create playlist offline", &block(c.write(Write::CreatePlaylist { name: "x".into(), song_ids: vec!["s1".into()] })));
    asked(&mut t, &s);
    kept(&mut t, &c, &reads);

    t.step("online again: the queue goes first");
    *s.offline.lock() = false;
    t.result("scrobble", &block(c.write(Write::Scrobble { id: "s1".into(), submission: true, time_ms: Some(5) })));
    t.line(format!("pending {}", c.core.pending_list().unwrap().len()));
    asked(&mut t, &s);
    each(&mut t, &c, Read::StarredItems);
    asked(&mut t, &s);

    t.step("each write and what it leaves kept");
    for r in &reads {
        each(&mut t, &c, r.clone());
    }
    s.taken();
    let writes = [
        Write::Star { kind: Starrable::Artist, id: "ar1".into(), on: false },
        Write::CreatePlaylist { name: "New".into(), song_ids: vec!["s1".into(), "s2".into()] },
        Write::AddToPlaylist { id: "p1".into(), song_ids: vec!["s2".into()] },
        Write::RemoveFromPlaylist { id: "p1".into(), index: 0 },
        Write::RenamePlaylist { id: "p1".into(), name: "Road".into() },
        Write::ReplacePlaylist { id: "p1".into(), song_ids: vec!["s2".into(), "s1".into()] },
        Write::DeletePlaylist { id: "p1".into() },
        Write::CreateRadio { name: "R".into(), stream_url: "http://r".into() },
        Write::DeleteRadio { id: "r1".into() },
        Write::Scrobble { id: "s1".into(), submission: false, time_ms: None },
        Write::SaveQueue { ids: vec!["s1".into(), "s2".into()], current: Some("s2".into()), position_ms: 7 },
    ];
    for w in writes {
        t.result(&format!("{w:?}"), &block(c.write(w)));
        asked(&mut t, &s);
        kept(&mut t, &c, &reads);
        for r in &reads {
            each(&mut t, &c, r.clone());
        }
        s.taken();
    }
    t.step("a refused write changes nothing");
    s.refuse("star", 50);
    t.result("star refused", &block(c.star(Starrable::Song, "s2".into(), false, Arc::new(Marked))));
    asked(&mut t, &s);
    kept(&mut t, &c, &reads);
    t.stored(&Read::StarredItems, &c.read_stored(Read::StarredItems));
    subsonic_answers(&s);

    t.step("Home's refresh drops the lists");
    c.drop_cached(crate::browse::home_refresh_drops()).unwrap();
    kept(&mut t, &c, &reads);

    t.step("a page the server no longer has is dropped");
    age(&c);
    s.refuse("getAlbum", 70);
    each(&mut t, &c, Read::AlbumById { id: "al1".into() });
    t.stored(&Read::AlbumById { id: "al1".into() }, &c.read_stored(Read::AlbumById { id: "al1".into() }));
    asked(&mut t, &s);
    s.refuse("getGenres", 50);
    each(&mut t, &c, Read::GenreList);
    t.stored(&Read::GenreList, &c.read_stored(Read::GenreList));
    asked(&mut t, &s);
    *s.offline.lock() = true;
    each(&mut t, &c, Read::RadioList);
    asked(&mut t, &s);
    *s.offline.lock() = false;
    subsonic_answers(&s);

    t.step("a page listing a provider item is never fresh");
    s.answer("getAlbum", &format!(r#""album":{{"id":"al1","name":"Al","song":[{SONG},{PROVIDER_SONG}]}}"#));
    age(&c);
    each(&mut t, &c, Read::AlbumById { id: "al1".into() });
    t.stored(&Read::AlbumById { id: "al1".into() }, &c.read_stored(Read::AlbumById { id: "al1".into() }));
    each(&mut t, &c, Read::AlbumById { id: "al1".into() });
    asked(&mut t, &s);
    subsonic_answers(&s);

    t.step("streams, downloads and covers");
    for id in ["s1", "al 1"] {
        let r = c.resolve(crate::ItemKey::own(id), false, false).expect("its own source");
        t.line(format!("stream {id}: {} {}", r.url.split_once("/rest/").map_or(r.url.as_str(), |x| x.1), r.key));
        let d = c.download_target(crate::ItemKey::own(id), crate::stream::StreamQuality { bit_rate: 192, format: "mp3".into() }).expect("its own source");
        t.line(format!("download {id}: {} {}", d.url.split_once("/rest/").map_or(d.url.as_str(), |x| x.1), d.key));
    }
    t.line(format!("cover {}", c.core.cover_address("al 1".into(), 320).unwrap().split_once("/rest/").unwrap().1));
    t.line(format!("cover prefix {:?}", c.core.cover_prefix().map(|p| p.split_once("/rest/").unwrap().1.to_string())));
    t.line(format!("download covers {:?}", c.core.download_cover_urls(vec!["al 1".into()]).iter().map(|u| u.split_once("/rest/").map_or(u.clone(), |x| x.1.to_string())).collect::<Vec<_>>()));

    t.step("the library walk");
    s.answer("search3&query=&songCount=500&songOffset=500&albumCount=500&albumOffset=500&artistCount=500&artistOffset=500&musicFolderId=7", r#""searchResult3":{}"#);
    match block(c.sync_library()) {
        Ok(n) => t.line(format!("synced {} {} {}", n.artists, n.albums, n.songs)),
        Err(e) => t.line(format!("sync error {e:?}")),
    }
    asked(&mut t, &s);
    t.finish();
}

/// Navidrome's own API, over the requests and answers step 0 recorded.
mod native {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    use parking_lot::Mutex;
    use serde_json::Value;

    use crate::browse::ProfileRules;
    use crate::cache_policy::{Page, Read};
    use crate::client::tests::{block, two_addresses, Fake, OK};
    use crate::client::{Client, NetProfile, NetResult};
    use crate::providers::subsonic::fixtures::{self, Fixture};
    use crate::menus::{page_actions, playlist_page_kind, PageAction};
    use crate::transport::{Exchange, FailureKind, HttpHeader, HttpMethod, NetError, Network, SmartRefusal, Transport, TransportError, TransportResponse};
    use crate::{Core, ServerConfig, Smart, SmartChange};

    /// Gives recorded answers in order and keeps every request. Each exchange pends once, as a real one
    /// would.
    #[derive(Default)]
    struct Recorded {
        answers: Mutex<VecDeque<TransportResponse>>,
        sent: Mutex<Vec<Exchange>>,
    }

    impl Recorded {
        fn answer(&self, f: &Fixture) {
            let headers = f.response.headers.iter().map(|(name, value)| HttpHeader { name: name.clone(), value: value.clone() }).collect();
            self.answers.lock().push_back(TransportResponse { status: f.response.status, body: serde_json::to_vec(&f.response.body).unwrap(), headers });
        }

        /// Each request since last taken, as its method, path and token.
        fn taken(&self) -> Vec<String> {
            std::mem::take(&mut *self.sent.lock()).iter().map(said).collect()
        }
    }

    fn said(e: &Exchange) -> String {
        let token = e.headers.get("x-nd-authorization").map_or("-", String::as_str);
        format!("{} {} {token}", e.method().name(), e.url.strip_prefix("http://h").unwrap())
    }

    #[async_trait::async_trait]
    impl Transport for Recorded {
        async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
            self.send(Exchange { url, timeout_ms, ..Default::default() }).await
        }
        async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
            self.sent.lock().push(request);
            let mut pended = false;
            std::future::poll_fn(|cx| {
                if std::mem::replace(&mut pended, true) {
                    return Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            Ok(self.answers.lock().pop_front().expect("a request past the script"))
        }
        fn address_changed(&self) {}
        fn network(&self) -> Network {
            Network::Unmetered
        }
    }

    /// The fixtures' listener, signed in with a password.
    fn listener() -> ServerConfig {
        ServerConfig { url: "http://h".into(), user: "nori-fixture".into(), password: "nori-fixture".into(), ..Default::default() }
    }

    fn client(transport: Arc<dyn Transport>, config: ServerConfig) -> Arc<Client> {
        let core = Core::new(String::new(), "native".into(), Default::default()).unwrap();
        let url = config.url.clone();
        core.configure(config).unwrap();
        let c = Client::new(core, transport, Default::default());
        c.set_profile(NetProfile { url, ..Default::default() });
        c
    }

    fn recorded() -> (Arc<Client>, Arc<Recorded>) {
        let server = Arc::new(Recorded::default());
        (client(server.clone(), listener()), server)
    }

    fn list(c: &Client) -> NetResult<Vec<u8>> {
        block(c.native(HttpMethod::Get, "/api/playlist", None))
    }

    #[test]
    fn the_recorded_session_logs_in_once_and_sends_each_renewed_token_next() {
        let (c, server) = recorded();
        server.answer(&fixtures::login());
        for (i, f) in fixtures::session().into_iter().enumerate() {
            server.answer(&f);
            let method = [HttpMethod::Get, HttpMethod::Post, HttpMethod::Put, HttpMethod::Delete].into_iter().find(|m| m.name() == f.request.method).unwrap();
            let json = (!f.request.body.is_null()).then(|| f.request.body.to_string());
            let got = block(c.native(method, &f.request.path, json.as_deref()));
            match f.response.status {
                200 => assert_eq!(serde_json::from_slice::<Value>(&got.unwrap()).unwrap(), f.response.body),
                status => assert!(matches!(got, Err(NetError::Http { status: s }) if s == status), "{got:?}"),
            }
            let mut sent = std::mem::take(&mut *server.sent.lock());
            if i == 0 {
                let login = sent.remove(0);
                assert_eq!(said(&login), "POST /auth/login -");
                assert_eq!(serde_json::from_str::<Value>(login.json.as_deref().unwrap()).unwrap(), fixtures::login().request.body);
            }
            let [request] = &sent[..] else { panic!("{sent:?}") };
            assert_eq!(said(request), format!("{} {} {}", f.request.method, f.request.path, f.request.headers["x-nd-authorization"]));
            assert_eq!(request.json.as_deref().map(|j| serde_json::from_str::<Value>(j).unwrap()).unwrap_or_default(), f.request.body);
        }
    }

    #[test]
    fn a_refused_token_logs_in_once_more() {
        let (login, ok, refused) = (fixtures::login, fixtures::list, fixtures::unauthorized);
        let (first, listed) = ("GET /api/playlist Bearer token-login", "GET /api/playlist Bearer token-after-list");
        let again = "POST /auth/login -";
        // After a first listing: what the server answers, how the second ends, and what it was sent.
        let cases = [
            ("the repeat is taken", vec![refused(), login(), ok()], None, vec![listed, again, first]),
            ("refused again", vec![refused(), login(), refused()], Some(401), vec![listed, again, first]),
            // The password changed: the login is refused too.
            ("no new login", vec![refused(), refused()], Some(401), vec![listed, again]),
        ];
        for (what, answers, status, sent) in cases {
            let (c, server) = recorded();
            server.answer(&login());
            server.answer(&ok());
            list(&c).unwrap();
            server.taken();
            answers.iter().for_each(|f| server.answer(f));
            match (list(&c), status) {
                (Ok(_), None) => {}
                (Err(NetError::Http { status }), Some(want)) => assert_eq!(status, want, "{what}"),
                (got, _) => panic!("{what}: {got:?}"),
            }
            assert_eq!(server.taken(), sent, "{what}");
        }
    }

    #[test]
    fn requests_at_once_share_a_login() {
        let (c, server) = recorded();
        let both = || block(futures_util::future::join(c.native(HttpMethod::Get, "/api/playlist", None), c.native(HttpMethod::Get, "/api/playlist", None)));
        for f in [fixtures::login(), fixtures::list(), fixtures::list()] {
            server.answer(&f);
        }
        let (a, b) = both();
        assert!(a.is_ok() && b.is_ok());
        assert_eq!(server.taken().iter().filter(|s| s.starts_with("POST /auth/login")).count(), 1);
        // Both refused: one of them logs in again, for both.
        for f in [fixtures::unauthorized(), fixtures::unauthorized(), fixtures::login(), fixtures::list(), fixtures::list()] {
            server.answer(&f);
        }
        let (a, b) = both();
        assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
        assert_eq!(server.taken().iter().filter(|s| s.starts_with("POST /auth/login")).count(), 1);
    }

    #[test]
    fn requests_waiting_on_a_login_share_its_refusal() {
        let (c, server) = recorded();
        let get = || c.native(HttpMethod::Get, "/api/playlist", None);
        let three = || block(futures_util::future::join3(get(), get(), get()));
        let refused = |r: NetResult<Vec<u8>>| assert!(matches!(r, Err(NetError::Http { status: 401 })), "{r:?}");
        let logins = |sent: Vec<String>| sent.iter().filter(|s| s.starts_with("POST /auth/login")).count();
        // None logged in yet: one login for all three.
        server.answer(&fixtures::unauthorized());
        let (a, b, d) = three();
        [a, b, d].into_iter().for_each(refused);
        assert_eq!(server.taken(), ["POST /auth/login -"]);
        // It is theirs alone: a later request logs in again.
        server.answer(&fixtures::login());
        server.answer(&fixtures::list());
        list(&c).unwrap();
        server.taken();
        // All three refused: one new login, refused too.
        (0..4).for_each(|_| server.answer(&fixtures::unauthorized()));
        let (a, b, d) = three();
        [a, b, d].into_iter().for_each(refused);
        assert_eq!(logins(server.taken()), 1);
        // One whose refusal comes only after that login failed shares it too.
        server.answer(&fixtures::login());
        server.answer(&fixtures::list());
        list(&c).unwrap();
        server.taken();
        let mut late = std::pin::pin!(get());
        assert!(late.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending(), "sent, not yet answered");
        (0..3).for_each(|_| server.answer(&fixtures::unauthorized()));
        refused(list(&c));
        refused(block(late));
        assert_eq!(logins(server.taken()), 1);
    }

    #[test]
    fn a_profile_signed_in_anew_logs_in_anew() {
        let (c, server) = recorded();
        server.answer(&fixtures::login());
        server.answer(&fixtures::list());
        list(&c).unwrap();
        server.taken();
        c.core.configure(ServerConfig { user: "other".into(), ..listener() }).unwrap();
        server.answer(&fixtures::login());
        server.answer(&fixtures::list());
        list(&c).unwrap();
        let sent = server.sent.lock().clone();
        assert!(sent[0].json.as_deref().unwrap().contains(r#""username":"other""#), "{sent:?}");
    }

    #[test]
    fn an_api_key_profile_has_nothing_to_log_in_with() {
        let server = Arc::new(Recorded::default());
        let c = client(server.clone(), ServerConfig { api_key: Some("k".into()), ..listener() });
        assert!(list(&c).is_err());
        assert!(server.taken().is_empty());
    }

    #[test]
    fn only_navidrome_has_smart_playlists_and_a_password_edits_them() {
        let password = listener();
        let key = ServerConfig { api_key: Some("k".into()), ..listener() };
        let guest = ServerConfig { api_key: Some(nori_remote::guest_key("k")), ..listener() };
        for (server, config, smart, edits) in [("navidrome", &password, true, true), ("navidrome", &key, true, false), ("navidrome", &guest, false, false), ("gonic", &password, false, false)] {
            let fake = Arc::new(Fake::default());
            let c = client(fake.clone(), config.clone());
            let offered = |r: ProfileRules| (r.smart_playlists, r.edits_rules);
            assert_eq!(offered(c.core.rules()), (false, false), "no answer has named the server yet");
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","type":"{server}","genres":{{}}}}}}"#));
            block(c.read_now(Read::GenreList)).unwrap();
            assert_eq!(offered(c.core.rules()), (smart, edits), "{server} {:?}", config.api_key);
            assert_eq!(fake.asked().len(), 1, "no login for the rules");
        }
    }

    #[test]
    fn the_native_api_follows_the_second_address() {
        let fake = Arc::new(Fake::default());
        let c = client(fake.clone(), ServerConfig { url: two_addresses().url, ..listener() });
        c.set_profile(two_addresses());
        fake.fail(FailureKind::Connect); // the login
        fake.fail(FailureKind::Timeout); // the ping to the first address
        fake.answer(r#"{"token":"t"}"#);
        fake.answer("[]");
        list(&c).unwrap();
        let asked = fake.asked();
        assert_eq!((asked[2].as_str(), asked[3].as_str()), ("https://wan.example/auth/login", "https://wan.example/api/playlist"));
        // A create that may have arrived is not sent twice.
        fake.fail(FailureKind::Timeout);
        fake.answer(OK);
        assert!(block(c.native(HttpMethod::Post, "/api/playlist", Some("{}"))).is_err());
        assert_eq!(fake.asked().len(), 5);
    }

    /// The fixtures' admin: `user-admin`, who owns the public and the private smart playlist.
    fn admin() -> Fixture {
        let mut f = fixtures::login();
        f.response.body["id"] = "user-admin".into();
        f.response.body["isAdmin"] = true.into();
        f
    }

    /// The fixtures' playlists as read after signing in with `login`, `list` the native list: each one's id
    /// and what its page offers.
    fn read_playlists(login: Fixture, list: Fixture) -> Vec<(String, Option<Smart>, Vec<PageAction>)> {
        let (c, server) = recorded();
        [fixtures::subsonic_playlists(), login, list].iter().for_each(|f| server.answer(f));
        let Page::Playlists { v } = block(c.read_now(Read::PlaylistList)).unwrap() else { panic!("not playlists") };
        let sent = server.taken();
        assert!(sent[0].starts_with("GET /rest/getPlaylists?"), "{sent:?}");
        assert_eq!(sent[1..], ["POST /auth/login -", "GET /api/playlist Bearer token-login"]);
        v.into_iter().map(|p| (p.id.clone(), p.smart, page_actions(playlist_page_kind(p), 3, 3, false))).collect()
    }

    #[test]
    fn the_list_marks_smart_playlists_and_who_may_edit_them() {
        use PageAction::{AddToQueue, Edit};
        let mark = |editable, unread| Some(Smart { editable, unread });
        let cases = [
            // The owner of one, and another user's public one.
            ("listener", fixtures::login(), fixtures::list(), vec![("pl-own-list", None), ("pl-own-smart", mark(true, false)), ("pl-public-list", None), ("pl-public-smart", mark(false, false))]),
            // An admin edits every one, other users' too. The native list shows him a private one more, which
            // the listener's Subsonic list lacks.
            ("admin", admin(), fixtures::list_admin(), vec![("pl-own-list", None), ("pl-own-smart", mark(true, false)), ("pl-public-list", None), ("pl-public-smart", mark(true, false))]),
        ];
        for (who, login, list, want) in cases {
            let got = read_playlists(login, list);
            for (id, mark) in want {
                let (_, got, actions) = got.iter().find(|(got, ..)| got == id).unwrap_or_else(|| panic!("{who}: no {id}"));
                assert_eq!(*got, mark, "{who} {id}");
                // Edit is offered where the rules can be changed.
                assert_eq!(actions.contains(&Edit), mark.is_some_and(|m| m.editable), "{who} {id}");
                assert!(actions.contains(&AddToQueue), "{who} {id}");
            }
        }
    }

    /// `getPlaylist`'s answer for playlist `id` of the fixtures, as Navidrome sends it: the playlist, no songs.
    fn playlist_answer(id: &str) -> Fixture {
        let mut f = fixtures::subsonic_playlists();
        let answer = &mut f.response.body["subsonic-response"];
        let mut playlist = answer["playlists"]["playlist"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("no {id}")).clone();
        playlist["entry"] = Value::Array(Vec::new());
        answer.as_object_mut().unwrap().remove("playlists");
        answer["playlist"] = playlist;
        f
    }

    #[test]
    fn a_playlist_opened_by_its_id_alone_has_its_mark() {
        let (c, server) = recorded();
        let page = |id: &str| match block(c.read_now(Read::PlaylistById { id: id.into() })).unwrap() {
            Page::PlaylistPage { v } => v.playlist,
            _ => panic!("not a playlist"),
        };
        // The list is read once, for the first: the second finds it kept.
        [playlist_answer("pl-own-smart"), fixtures::subsonic_playlists(), fixtures::login(), fixtures::list()].iter().for_each(|f| server.answer(f));
        let smart = page("pl-own-smart");
        assert_eq!(smart.smart, Some(Smart { editable: true, unread: false }));
        let sent: Vec<String> = server.taken().iter().map(|s| s.split('?').next().unwrap().to_string()).collect();
        assert_eq!(sent, ["GET /rest/getPlaylist", "GET /rest/getPlaylists", "POST /auth/login -", "GET /api/playlist Bearer token-login"]);
        server.answer(&playlist_answer("pl-public-smart"));
        assert_eq!(page("pl-public-smart").smart, Some(Smart { editable: false, unread: false }), "another user's");
        server.answer(&playlist_answer("pl-own-list"));
        assert_eq!(page("pl-own-list").smart, None, "a plain playlist");
        assert_eq!(server.taken().len(), 2, "the list kept, not asked again");
        // The page kept has it, for a read with no server.
        let read = Read::PlaylistById { id: "pl-own-smart".into() };
        server.answer(&playlist_answer("pl-own-smart"));
        block(c.read_fetch(read.clone(), None, None)).unwrap();
        let kept = c.read_stored(read).unwrap();
        assert!(matches!(kept.page, Some(Page::PlaylistPage { v }) if v.playlist.smart.is_some()));
    }

    #[test]
    fn a_public_playlist_its_owner_never_read_has_no_songs_to_show_yet() {
        let mut list = fixtures::list();
        // Another user's and the listener's own, neither evaluated yet.
        list.response.body[0]["evaluatedAt"] = Value::Null;
        list.response.body[3]["evaluatedAt"] = Value::Null;
        let got = read_playlists(fixtures::login(), list);
        let unread: Vec<_> = got.iter().filter_map(|(id, m, _)| Some((id.as_str(), m.as_ref()?.unread))).collect();
        // Reading one's own evaluates it.
        assert_eq!(unread, [("pl-own-smart", false), ("pl-public-smart", true)]);
    }

    #[test]
    fn the_marks_stay_with_the_kept_list() {
        let (c, server) = recorded();
        [fixtures::subsonic_playlists(), fixtures::login(), fixtures::list()].iter().for_each(|f| server.answer(f));
        let shown = block(c.read_fetch(Read::PlaylistList, None, None)).unwrap().unwrap();
        // Read again from disk, with no server.
        let kept = c.read_stored(Read::PlaylistList).unwrap();
        assert!(kept.fresh);
        assert_eq!(format!("{:?}", kept.page), format!("{:?}", Some(shown.clone())));
        let Page::Playlists { v } = shown else { panic!("not playlists") };
        assert_eq!(v.iter().filter(|p| p.smart.is_some()).count(), 2);
        // The same answer again is the same page: nothing to show anew.
        [fixtures::subsonic_playlists(), fixtures::list()].iter().for_each(|f| server.answer(f));
        assert!(block(c.read_fetch(Read::PlaylistList, kept.digest, None)).unwrap().is_none());
    }

    #[test]
    fn a_profile_without_a_password_lists_them_unmarked_and_cannot_open_them() {
        let server = Arc::new(Recorded::default());
        let c = client(server.clone(), ServerConfig { api_key: Some("k".into()), ..listener() });
        server.answer(&fixtures::subsonic_playlists());
        let Page::Playlists { v } = block(c.read_now(Read::PlaylistList)).unwrap() else { panic!("not playlists") };
        assert!(v.iter().all(|p| p.smart.is_none()));
        assert_eq!(server.taken().len(), 1, "no login");
        for failed in [block(c.smart_open("pl-own-smart".into())).map(drop), block(c.smart_delete("pl-own-smart".into()))] {
            assert!(matches!(failed, Err(NetError::Smart { refusal: SmartRefusal::Unavailable })), "{failed:?}");
        }
        assert!(server.taken().is_empty());
    }

    #[test]
    fn the_native_list_failing_leaves_the_playlists_listed() {
        let (c, server) = recorded();
        [fixtures::subsonic_playlists(), fixtures::unauthorized()].iter().for_each(|f| server.answer(f));
        let Page::Playlists { v } = block(c.read_now(Read::PlaylistList)).unwrap() else { panic!("not playlists") };
        assert_eq!((v.len(), v.iter().filter(|p| p.smart.is_some()).count()), (4, 0));
    }

    #[test]
    fn a_smart_playlist_is_made_read_changed_and_deleted() {
        let (c, server) = recorded();
        c.core.heard_from_server("navidrome");
        let (create, get, partial, ruled, delete) = (fixtures::create(), fixtures::get(), fixtures::update_partial(), fixtures::update_rules(), fixtures::delete());
        for f in [&fixtures::login(), &create, &get, &partial, &ruled, &delete] {
            server.answer(f);
        }
        let taken = || -> Vec<(String, Value)> { std::mem::take(&mut *server.sent.lock()).into_iter().map(|e| (said(&e), e.json.map_or(Value::Null, |j| serde_json::from_str(&j).unwrap()))).collect() };
        let body = &create.request.body;

        let id = block(c.smart_create("Fixture own smart".into(), "recorded".into(), false, body["rules"].to_string())).unwrap();
        assert_eq!(id, "pl-own-smart");
        let mut sent = taken();
        assert_eq!(sent.remove(0).0, "POST /auth/login -");
        assert_eq!(sent, [("POST /api/playlist Bearer token-login".to_string(), body.clone())]);

        let opened = block(c.smart_open(id.clone())).unwrap();
        assert_eq!(taken()[0].0, "GET /api/playlist/pl-own-smart Bearer token-after-create");
        assert_eq!((opened.name.as_str(), opened.comment.as_str(), opened.public, opened.owner.as_str()), ("Fixture own smart", "recorded", false, "nori-fixture"));
        assert_eq!(opened.smart, Smart { editable: true, unread: false });
        assert_eq!(serde_json::from_str::<Value>(&opened.rules_json).unwrap(), body["rules"], "the rules read back as sent");

        // Only what changed is sent.
        let renamed = block(c.smart_update(id.clone(), SmartChange { name: Some("Fixture renamed smart".into()), public: Some(true), ..Default::default() })).unwrap();
        assert_eq!(taken(), [("PUT /api/playlist/pl-own-smart Bearer token-after-get".to_string(), partial.request.body.clone())]);
        assert_eq!((renamed.name.as_str(), renamed.public, renamed.comment.as_str()), ("Fixture renamed smart", true, "recorded"));
        let changed = block(c.smart_update(id.clone(), SmartChange { rules_json: Some(ruled.request.body["rules"].to_string()), ..Default::default() })).unwrap();
        assert_eq!(taken()[0].1, ruled.request.body);
        // Its new rules wait for a read of its songs, which the owner's is.
        assert_eq!(serde_json::from_str::<Value>(&changed.rules_json).unwrap(), ruled.request.body["rules"]);
        assert!(!changed.smart.unread);

        block(c.smart_delete(id)).unwrap();
        assert_eq!(taken()[0].0, "DELETE /api/playlist/pl-own-smart Bearer token-after-update-rules");
    }

    #[test]
    fn a_write_makes_the_playlist_pages_stale() {
        let (c, server) = recorded();
        c.core.heard_from_server("navidrome");
        // The first read logs in.
        let logins = std::cell::Cell::new(vec![fixtures::login()]);
        let read = || {
            server.answer(&fixtures::subsonic_playlists());
            logins.take().iter().for_each(|f| server.answer(f));
            server.answer(&fixtures::list());
            block(c.read_fetch(Read::PlaylistList, None, None)).unwrap();
            assert!(c.read_stored(Read::PlaylistList).unwrap().fresh);
        };
        let rules = fixtures::create().request.body["rules"].to_string();
        for what in ["create", "update", "delete"] {
            read();
            let write = || match what {
                "create" => block(c.smart_create("n".into(), String::new(), false, rules.clone())).map(drop),
                "update" => block(c.smart_update("pl-own-smart".into(), SmartChange::default())).map(drop),
                _ => block(c.smart_delete("pl-own-smart".into())),
            };
            server.answer(&match what {
                "create" => fixtures::create(),
                "update" => fixtures::update_partial(),
                _ => fixtures::delete(),
            });
            write().unwrap();
            assert!(!c.read_stored(Read::PlaylistList).unwrap().fresh, "{what}");
        }
        // A write the server refused changed nothing.
        read();
        server.answer(&fixtures::invalid_expression());
        assert!(block(c.smart_create("n".into(), String::new(), false, rules)).is_err());
        assert!(c.read_stored(Read::PlaylistList).unwrap().fresh);
    }

    #[test]
    fn refusals_are_named() {
        let status = |status: u16| {
            let mut f = fixtures::unauthorized();
            f.response.status = status;
            f
        };
        let rules = fixtures::create().request.body["rules"].to_string();
        let id = || "pl-own-smart".to_string();
        type Call = Box<dyn Fn(&Client) -> NetResult<()>>;
        let open: Call = Box::new(move |c| block(c.smart_open(id())).map(drop));
        let make: Call = Box::new(move |c| block(c.smart_create("n".into(), String::new(), false, rules.clone())).map(drop));
        let change: Call = Box::new(move |c| block(c.smart_update(id(), SmartChange { public: Some(true), ..Default::default() })).map(drop));
        let delete: Call = Box::new(move |c| block(c.smart_delete(id())));
        let (login, no) = (fixtures::login, fixtures::unauthorized);
        let cases = [
            ("not the owner's", &open, vec![login(), status(404)], SmartRefusal::Missing),
            ("another's, public", &change, vec![login(), status(403)], SmartRefusal::NotAllowed),
            ("rules the server refuses", &make, vec![login(), fixtures::invalid_expression()], SmartRefusal::Rules),
            ("a password changed", &delete, vec![no()], SmartRefusal::SignedOut),
            ("a token refused again after a login", &delete, vec![login(), no(), login(), no()], SmartRefusal::SignedOut),
        ];
        for (what, call, script, want) in cases {
            let (c, server) = recorded();
            c.core.heard_from_server("navidrome");
            script.iter().for_each(|f| server.answer(f));
            assert!(matches!(call(&c), Err(NetError::Smart { refusal }) if refusal == want), "{what}");
        }
        // Anything else keeps what it was.
        let (c, server) = recorded();
        c.core.heard_from_server("navidrome");
        [fixtures::login(), status(500)].iter().for_each(|f| server.answer(f));
        assert!(matches!(open(&c), Err(NetError::Http { status: 500 })));
    }

    #[test]
    fn rules_the_server_would_refuse_are_never_sent() {
        let (c, server) = recorded();
        c.core.heard_from_server("navidrome");
        for rules in ["{", r#"{"all":[]}"#, r#"{"all":[{"is":{"loved":true}}],"refreshDelay":"daily"}"#] {
            assert!(block(c.smart_create("n".into(), String::new(), false, rules.into())).is_err(), "{rules}");
            let change = SmartChange { rules_json: Some(rules.into()), ..Default::default() };
            assert!(block(c.smart_update("pl-own-smart".into(), change)).is_err(), "{rules}");
        }
        assert!(server.taken().is_empty());
    }

    #[test]
    fn offline_a_smart_playlist_call_fails_and_nothing_is_kept_to_send() {
        let fake = Arc::new(Fake::default());
        let c = client(fake.clone(), listener());
        c.core.heard_from_server("navidrome");
        fake.fail(FailureKind::Connect);
        let rules = fixtures::create().request.body["rules"].to_string();
        assert!(matches!(block(c.smart_create("n".into(), String::new(), false, rules)), Err(NetError::Transport { kind: FailureKind::Connect, .. })));
        let queued: i64 = c.core.db.lock().query_row("SELECT count(*) FROM pending", [], |r| r.get(0)).unwrap();
        assert_eq!(queued, 0);
    }
}
