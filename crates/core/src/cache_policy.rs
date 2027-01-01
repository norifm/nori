//! The pages every provider's reads make, and how they are kept: the store all providers share.
//! [`Client::read_stored`] returns the kept page at once (and whether it is fresh enough not to ask the
//! source); [`Client::read_fetch`] asks the source and returns a page only if it changed. A page is kept
//! under nori's own key for its read, on disk when the source answers raw ([`Answer::Raw`], parsed again
//! on every read) and in memory for the session otherwise. A provider's album, artist and playlist pages
//! are also saved on disk for the next session ([`SavedPage`]): shown at once there, and asked anew. The
//! session's marks lay over every page as it is read; a write makes the pages of its kind stale
//! ([`stale`]); Home stays put for the session and a refresh merges into what was shown.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use std::sync::atomic::Ordering;
use rusqlite::{params, OptionalExtension};
use crate::{db, Core};

use crate::browse::{AlbumSort, LibrarySort};
use crate::client::{Client, NetResult, Starrable, Write};
use crate::providers::Answer;
use crate::stars::Marks;

/// Where a read shows what its source shows of its answer before the whole comes ([`Client::read_each`]).
pub(crate) type Parts = futures_channel::mpsc::UnboundedSender<Page>;
use crate::{
    Album, AlbumDetail, Artist, ArtistDetail, ArtistInfo, Directory, FeedShelf, Genre, Lyrics, MusicFolder, PlayQueue, Playlist, PlaylistDetail, RadioStation, SearchResult,
    ServerInfo, Song, Starred,
};

/// The kv prefix of a library list still settling ([`Core::settle_list`]): the time it settles, in ms.
const SETTLE: &str = "settle:";
/// How long a source may take to list a heart's change to its library lists; YouTube Music took about
/// 15 s for a subscription.
const SETTLE_MS: i64 = 60_000;
/// The library lists a heart can change the membership of ([`Client::lists_hold_favorites`]).
const MEMBERSHIP_PAGES: [&str; 3] = ["page:artists", "page:albums/", "page:playlists"];

/// Whether page `key` is a library list still settling ([`Core::settle_list`]).
fn settling(c: &rusqlite::Connection, key: &str) -> bool {
    MEMBERSHIP_PAGES.iter().filter(|p| key.starts_with(*p)).any(|p| {
        db::kv_get(c, &format!("{SETTLE}{p}")).ok().flatten().and_then(|t| t.parse::<i64>().ok()).is_some_and(|until| db::now_ms() < until)
    })
}

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// Freshness window of most reads.
pub(crate) const BROWSE: i64 = 2 * MINUTE;
/// A random draw stays as first shown, so a list opened from it shows the same, until a refresh drops it
/// or Home is read in a later session or on a later day ([`Client::random_draws_renewed`]).
const UNTIL_REFRESH: i64 = i64::MAX;
/// When a page that is over was kept (a random draw, a playlist changed here): never fresh, whatever its window.
pub(crate) const DRAW_OVER: i64 = -1;
/// Provider pages saved on disk per profile, the latest kept.
const SAVED_PAGES: u32 = 200;
/// How long a saved provider page is shown before its source answers again.
const SAVED_FOR: i64 = 30 * DAY;
/// The keys of the saved provider pages: this, then the page's kept key.
const SAVED: &str = "saved:";
/// The `kv` key of the playlists kept for the offline index, by id, with when each had last changed.
const INDEXED_CHANGED: &str = "indexed_playlists";
/// When they were last gone through, in Unix ms, and how often they are.
const PLAYLISTS_AT: &str = "indexed_playlists_at";
const PLAYLISTS_EVERY_MS: i64 = 24 * 3_600_000;
pub(crate) const HOME: &str = "page:home";

/// A read of the profile's source. Variants up to `FolderById`, and `HomeFeed`, are kept; the rest
/// always ask.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Read {
    /// Albums in `kind`'s order. `ByYear` means this year; a `Random` draw is kept until a refresh.
    AlbumList { kind: AlbumSort, size: i32, offset: i32, genre: Option<String> },
    AlbumsByYear { from: i32, to: i32, size: i32, offset: i32 },
    /// The starred `AlbumList` (the same kept page) with this session's star changes applied.
    FavouriteAlbums { size: i32 },
    ArtistIndex,
    AlbumById { id: String },
    ArtistById { id: String },
    ArtistAbout { id: String },
    /// The library's artists most like artist `id`, most alike first: its about page's similar artists,
    /// as many as the source has.
    SimilarArtists { id: String },
    /// An artist's top songs: a server reads them by the artist's `name`, a provider by its `id`.
    TopSongs { name: String, id: Option<String> },
    PlaylistList,
    PlaylistById { id: String },
    StarredItems,
    /// The paired library's complete list of favorite albums, for the album grid.
    StarredAlbums,
    /// The favorites visible on a paired library's All page, never the full list of marks.
    OverviewFavorites { sort: LibrarySort, reversed: bool, seed: u64 },
    /// A paired library's artist shelf when plays on the reader cannot change the order.
    OverviewArtists { sort: LibrarySort, reversed: bool, seed: u64 },
    GenreList,
    RadioList,
    /// With word cues and translations where the source has them.
    LyricsBySong { song_id: String },
    /// The folder tree, for libraries organised by directory.
    FolderIndex,
    FolderById { id: String },
    // Never kept:
    MusicFolders,
    Ping,
    /// Never kept, so octo-fiesta's provider results show; one big page since the proxy repeats them per offset.
    Search { query: String, songs: i32, albums: i32, artists: i32 },
    /// The next page of a search's `kind`: `count` from `offset` of each source's own list, as Subsonic's
    /// search3 pages it. Never kept either.
    SearchMore { query: String, kind: crate::search::SearchKind, offset: i32, count: i32 },
    /// Every song of the source, `count` from `offset`, in its order: the songs list of a profile that
    /// keeps no offline index (a jam guest's).
    SongPage { offset: i32, count: i32 },
    RandomSongs { size: i32, genre: Option<String> },
    /// `count` of the genre's songs from `offset`.
    SongsByGenre { genre: String, count: i32, offset: i32 },
    /// Songs like song `id`.
    SimilarSongs { id: String, count: i32 },
    /// Songs like artist `id`'s.
    SimilarToArtist { id: String, count: i32 },
    SongById { id: String },
    AlbumSongs { id: String },
    PlaylistSongs { id: String },
    /// Not queued offline: stale by the time it could be replayed.
    NowPlaying { id: String },
    /// A public share link (needs sharing enabled on the server), closing at `expires` (ms since the
    /// epoch); `downloadable` lets whoever opens it download.
    ShareLink { kind: crate::share::ShareKind, id: String, expires: i64, downloadable: bool },
    PullQueue,
    /// The source's own home feed (`ProfileRules::feed`), kept for the session; a Subsonic server has none.
    HomeFeed,
}

/// A parsed answer; the variant follows the read.
#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Page {
    Albums { v: Vec<Album> },
    Artists { v: Vec<Artist> },
    AlbumPage { v: AlbumDetail },
    ArtistPage { v: ArtistDetail },
    About { v: ArtistInfo },
    Songs { v: Vec<Song> },
    OneSong { v: Option<Song> },
    Playlists { v: Vec<Playlist> },
    PlaylistPage { v: PlaylistDetail },
    StarredPage { v: Starred },
    Genres { v: Vec<Genre> },
    Stations { v: Vec<RadioStation> },
    LyricsPage { v: Lyrics },
    DirectoryPage { v: Directory },
    Found { v: SearchResult },
    Folders { v: Vec<MusicFolder> },
    Status { v: ServerInfo },
    ShareUrl { v: String },
    /// The queue saved on the server, and the app that saved it (`by`).
    Queue { v: PlayQueue, by: String },
    Feed { v: Vec<FeedShelf> },
}

impl Page {
    /// Its songs; none for a page without.
    pub fn songs(self) -> Vec<Song> {
        match self {
            Page::Songs { v } => v,
            Page::AlbumPage { v } => v.songs,
            Page::PlaylistPage { v } => v.songs,
            Page::StarredPage { v } => v.songs,
            _ => Vec::new(),
        }
    }

    /// Its albums; none for a page without.
    pub fn albums(self) -> Vec<Album> {
        match self {
            Page::Albums { v } => v,
            Page::ArtistPage { v } => v.albums,
            _ => Vec::new(),
        }
    }
}

/// The cached answer for a read. `digest` (None: nothing cached) is passed back to [`Client::read_fetch`].
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Stored {
    pub page: Option<Page>,
    pub digest: Option<u64>,
    /// Parsed and within its freshness window: skip the server.
    pub fresh: bool,
}

/// The current local year.
pub(crate) fn this_year() -> i32 {
    let now = db::now_ms();
    nori_library::smart::civil_from_ms(now + nori_library::library::local_offset_s(now / 1000) * 1000).0 as i32
}

/// Today's local civil date as a [`crate::ReleaseDate::number`] (`YYYYMMDD`).
pub(crate) fn today_number() -> i64 {
    let now = db::now_ms();
    let (y, m, d, _) = nori_library::smart::civil_from_ms(now + nori_library::library::local_offset_s(now / 1000) * 1000);
    y * 10_000 + m * 100 + d
}

/// The last local midnight at `now_ms`, the local clock `offset_s` seconds ahead of UTC.
fn local_midnight(now_ms: i64, offset_s: i64) -> i64 {
    now_ms - (now_ms + offset_s * 1000).rem_euclid(DAY)
}

/// The key `read`'s page is kept under, before the source's scope ([`crate::providers::Provider::scope`]),
/// and how long it is fresh; None for a read never kept. Writes and refreshes drop pages by key prefix
/// ([`stale`], [`crate::browse::home_refresh_drops`]).
pub(crate) fn kept_as(read: &Read) -> Option<(String, i64)> {
    let by_year = |from: i32, to: i32, size: i32, offset: i32| format!("page:albums/byYear/{from}/{to}/{size}/{offset}");
    Some(match read {
        Read::AlbumList { kind: AlbumSort::ByYear, size, offset, .. } => (by_year(this_year(), 0, *size, *offset), BROWSE),
        // Without the day: yesterday's page still shows until the server answers, offline too.
        Read::AlbumList { kind: AlbumSort::NewReleases, size, offset, .. } => (format!("page:albums/{}/{size}/{offset}", AlbumSort::NewReleases.name()), BROWSE),
        Read::AlbumList { kind, size, offset, genre } => {
            let window = if *kind == AlbumSort::Random { UNTIL_REFRESH } else { BROWSE };
            (format!("page:albums/{}/{size}/{offset}{}", kind.api(), genre.as_ref().map(|g| format!("/{g}")).unwrap_or_default()), window)
        }
        Read::AlbumsByYear { from, to, size, offset } => (by_year(*from, *to, *size, *offset), BROWSE),
        Read::FavouriteAlbums { size } => (format!("page:albums/{}/{size}/0", AlbumSort::Starred.api()), BROWSE),
        Read::ArtistIndex => ("page:artists".into(), BROWSE),
        Read::AlbumById { id } => (format!("page:album/{id}"), BROWSE),
        Read::ArtistById { id } => (format!("page:artist/{id}"), BROWSE),
        Read::ArtistAbout { id } => (format!("page:about/{id}"), DAY),
        Read::SimilarArtists { id } => (format!("page:similar/{id}"), DAY),
        Read::TopSongs { name, id } => (format!("page:top/{}/{name}", id.as_deref().unwrap_or_default()), DAY),
        Read::PlaylistList => ("page:playlists".into(), BROWSE),
        Read::PlaylistById { id } => (format!("page:playlist/{id}"), BROWSE),
        Read::StarredItems => ("page:starred".into(), BROWSE),
        // A complete grid can apply a confirmed mark in place. Only short album
        // shelves (page:albums/starred/) need to ask for a replacement row.
        Read::StarredAlbums => ("page:starred/albums".into(), BROWSE),
        // A shuffle seed changes on every opening. Never accumulate one page per seed.
        Read::OverviewFavorites { sort: LibrarySort::Random, .. } | Read::OverviewArtists { sort: LibrarySort::Random, .. } => return None,
        Read::OverviewArtists { sort, reversed, .. } => (format!("page:starred/artists/{}/{reversed}", sort.name()), BROWSE),
        Read::OverviewFavorites { sort, reversed, .. } => (format!("page:starred/overview/{}/{reversed}", sort.name()), BROWSE),
        Read::GenreList => ("page:genres".into(), HOUR),
        Read::RadioList => ("page:radio".into(), HOUR),
        Read::LyricsBySong { song_id } => (format!("page:lyrics/{song_id}"), HOUR),
        Read::FolderIndex => ("page:folders".into(), HOUR),
        Read::FolderById { id } => (format!("page:folder/{id}"), BROWSE),
        Read::HomeFeed => (HOME.into(), BROWSE),
        // Kept only to offer at once what the server last said; always asked again.
        Read::PullQueue => ("page:queue".into(), 0),
        Read::MusicFolders
        | Read::Ping
        | Read::Search { .. }
        | Read::SearchMore { .. }
        | Read::SongPage { .. }
        | Read::RandomSongs { .. }
        | Read::SongsByGenre { .. }
        | Read::SimilarSongs { .. }
        | Read::SimilarToArtist { .. }
        | Read::SongById { .. }
        | Read::AlbumSongs { .. }
        | Read::PlaylistSongs { .. }
        | Read::NowPlaying { .. }
        | Read::ShareLink { .. } => return None,
    })
}

/// Only source data goes to disk. Derive groups, counts, and queue origins again on read.
/// Borrow the provider's rows for writing. Deserialized records own their data.
#[derive(serde::Serialize, serde::Deserialize)]
enum SavedPage<'a> {
    Album { album: Cow<'a, Album>, songs: Cow<'a, [Song]>, disc_titles: Cow<'a, [crate::DiscTitle]> },
    Artist { artist: Cow<'a, Artist>, albums: Cow<'a, [Album]>, songs: Cow<'a, [Song]> },
    About(Cow<'a, ArtistInfo>),
    Playlist { playlist: Cow<'a, Playlist>, songs: Cow<'a, [Song]> },
}

impl<'a> SavedPage<'a> {
    fn of(read: &Read, page: &'a Page) -> Option<Self> {
        use Cow::Borrowed;
        Some(match (read, page) {
            (Read::AlbumById { .. }, Page::AlbumPage { v }) => Self::Album { album: Borrowed(&v.album), songs: Borrowed(&v.songs), disc_titles: Borrowed(&v.disc_titles) },
            (Read::ArtistById { .. }, Page::ArtistPage { v }) => Self::Artist { artist: Borrowed(&v.artist), albums: Borrowed(&v.albums), songs: Borrowed(&v.songs) },
            (Read::ArtistAbout { .. } | Read::SimilarArtists { .. }, Page::About { v }) => Self::About(Borrowed(v)),
            (Read::PlaylistById { .. }, Page::PlaylistPage { v }) => Self::Playlist { playlist: Borrowed(&v.playlist), songs: Borrowed(&v.songs) },
            _ => return None,
        })
    }

    fn page(self) -> Page {
        match self {
            Self::Album { album, songs, disc_titles } => Page::AlbumPage { v: AlbumDetail::new(album.into_owned(), songs.into_owned(), disc_titles.into_owned()) },
            Self::Artist { artist, albums, songs } => Page::ArtistPage { v: ArtistDetail::new(artist.into_owned(), albums.into_owned(), songs.into_owned()) },
            Self::About(v) => Page::About { v: v.into_owned() },
            Self::Playlist { playlist, songs } => Page::PlaylistPage { v: PlaylistDetail::new(playlist.into_owned(), songs.into_owned()) },
        }
    }
}

impl Client {
    /// Whether the source's library lists hold its favorites of `kind`: a plugin lists the artists the
    /// account follows (YouTube Music's subscriptions, SoundCloud's followings) and the releases it saved,
    /// so a heart there changes membership as well as the mark on a row. Not where the account keeps no
    /// favorites of `kind` and nori keeps them on this device instead.
    pub(crate) fn lists_hold_favorites(&self, kind: Starrable) -> bool {
        kind != Starrable::Song
            && matches!(self.core.provider.read().kind, crate::settings::ServerKind::Plugin { .. })
            && self.core.provider().keeps_favorites(kind)
            && !self.core.rules().stars_here
    }

    /// A heart of `kind` moved, here or on another device: the pages it touches are stale, and the
    /// library list whose membership it changes settles ([`crate::Core::settle_list`]).
    pub(crate) fn star_moved(&self, kind: Starrable, paired_mark: Option<(String, bool)>) -> crate::Result<()> {
        // A paired library confirmed this exact change. Our marks already update the
        // cached pages on display. A short shelf may need its next item.
        if let Some((id, on)) = paired_mark {
            let shown = self.core.stars.lock().get(kind, &id) == Some(on);
            let known = match (kind, on) {
                (Starrable::Playlist, _) => false,
                (_, false) => true,
                (Starrable::Song, true) => self.core.indexed_song(&id).is_some() || self.stored_song_of(&id).is_some(),
                (Starrable::Album, true) => self.known_album(&id).is_some(),
                (Starrable::Artist, true) => self.known_artist(&id).is_some(),
            };
            if shown && known {
                self.core.stale_kept(if kind == Starrable::Artist { "page:starred/artists/" } else { "page:starred/overview/" });
                if kind == Starrable::Album { self.core.stale_kept("page:albums/starred/"); }
                return Ok(());
            }
        }
        for prefix in self.star_pages(kind) {
            self.core.cache_stale(prefix)?;
        }
        match kind {
            Starrable::Artist if self.lists_hold_favorites(kind) => self.core.settle_list(MEMBERSHIP_PAGES[0]),
            Starrable::Album if self.lists_hold_favorites(kind) => self.core.settle_list(MEMBERSHIP_PAGES[1]),
            Starrable::Playlist if self.lists_hold_favorites(kind) => self.core.settle_list(MEMBERSHIP_PAGES[2]),
            _ => Ok(()),
        }
    }

    pub(crate) fn star_pages(&self, kind: Starrable) -> &'static [&'static str] {
        match kind {
            Starrable::Artist if self.lists_hold_favorites(kind) => &["page:starred", "page:album/", "page:artist/", "page:playlist/", "page:albums/starred/", "page:artists"],
            Starrable::Album if self.lists_hold_favorites(kind) => &["page:starred", "page:album/", "page:artist/", "page:playlist/", "page:albums/"],
            // A saved playlist is in the account's library list, as nothing else is.
            Starrable::Playlist => &["page:starred", "page:playlist/", "page:playlists"],
            // Which albums are starred stays as it was.
            Starrable::Song => &["page:starred", "page:album/", "page:artist/", "page:playlist/"],
            _ => &["page:starred", "page:album/", "page:artist/", "page:playlist/", "page:albums/starred/"],
        }
    }

    /// Prefixes and the exact playlist page affected by a write.
    pub(crate) fn stale(&self, w: &Write) -> (&'static [&'static str], Option<String>) {
        match w {
            // [`Client::star_moved`], once the source took it.
            Write::Star { .. } => (&[], None),
            Write::CreatePlaylist { .. } => (&["page:playlists"], None),
            Write::AddToPlaylist { id, .. } | Write::RemoveFromPlaylist { id, .. } | Write::RenamePlaylist { id, .. }
            | Write::ReplacePlaylist { id, .. } | Write::DeletePlaylist { id } => (&["page:playlists"], self.playlist_key(id)),
            Write::CreateRadio { .. } | Write::DeleteRadio { .. } => (&["page:radio"], None),
            Write::Scrobble { .. } | Write::SaveQueue { .. } => (&[], None),
        }
    }

    /// Ends the random draws of an earlier session or an earlier local day, here and in each of the
    /// profile's other sources, as Home is read: they show until the source answers with others. Only Home
    /// does this, so a row's full view opened from it never draws albums the shelf does not show.
    pub fn random_draws_renewed(&self) {
        self.core.random_draws_renewed();
        for (_, c) in self.core.others() {
            c.core.random_draws_renewed();
        }
    }

    /// The server's queue is another now: the kept answer is not offered at the next start
    /// ([`Client::queue_offer_kept`]).
    pub(crate) fn queue_replaced(&self) -> crate::Result<()> {
        let Some((key, _)) = self.kept_key(&Read::PullQueue) else { return Ok(()) };
        self.core.cache_drop(&key)?;
        self.core.kept.lock().remove(&key);
        Ok(())
    }

    pub(crate) fn playlist_key(&self, id: &str) -> Option<String> {
        self.kept_key(&Read::PlaylistById { id: id.into() }).map(|(key, _)| key)
    }

    /// Keep a confirmed change on screen until the service sends its next answer.
    /// Leave the page stale, and never replace a newer read or write.
    pub(crate) fn update_playlist_view(&self, read: &Read, update: impl FnOnce(&mut Page) -> bool) {
        let Some((key, _)) = self.kept_key(read) else { return };
        let revision = self.core.cache_revision.load(Ordering::Relaxed);
        let Some(mut kept) = self.core.kept.lock().get(&key).filter(|k| k.at <= 0).cloned() else { return };
        if !update(&mut kept.page) { return }
        // As the next fetch of the same rows tells them.
        let digest = SavedPage::of(read, &kept.page).map_or_else(|| page_digest(&kept.page), |saved| record_digest(&saved));
        let mut pages = self.core.kept.lock();
        if let Some(old) = pages.get_mut(&key) {
            if old.at == kept.at && old.digest == kept.digest && revision == self.core.cache_revision.load(Ordering::Relaxed) {
                kept.digest = digest;
                *old = kept;
            }
        }
    }

    /// The playlist list supplies the version. An unchanged playlist can outlive the browse window, and
    /// on a Subsonic server one said not to be filled by rules holds the same songs at any age, a heart's
    /// marks aside. One changed here is over ([`DRAW_OVER`]): read again even if its version stayed.
    pub(crate) async fn picker_page(&self, p: &Playlist) -> NetResult<Option<Page>> {
        let read = Read::PlaylistById { id: p.id.clone() };
        let Some(changed) = p.changed_ms else { return self.cached_or_fetched(read).await };
        let window = if p.read_only == Some(false) && self.core.provider().subsonic_api() { UNTIL_REFRESH } else { DAY };
        let stored = self.read_stored_within(read.clone(), window)?;
        if stored.fresh && matches!(&stored.page, Some(Page::PlaylistPage { v }) if v.playlist.changed_ms == Some(changed)) {
            return Ok(stored.page);
        }
        Ok(self.read_refresh(read, stored.digest).await?.or(stored.page))
    }
}

/// The page `read` makes of a source that has nothing for it.
pub(crate) fn empty(read: &Read) -> NetResult<Page> {
    Ok(match read {
        Read::AlbumList { .. } | Read::AlbumsByYear { .. } | Read::FavouriteAlbums { .. } | Read::StarredAlbums => Page::Albums { v: Vec::new() },
        Read::ArtistIndex | Read::OverviewArtists { .. } | Read::FolderIndex => Page::Artists { v: Vec::new() },
        Read::AlbumById { .. } => Page::AlbumPage { v: AlbumDetail::new(Album::default(), Vec::new(), Vec::new()) },
        Read::ArtistById { .. } => Page::ArtistPage { v: ArtistDetail::new(Artist::default(), Vec::new(), Vec::new()) },
        Read::ArtistAbout { .. } | Read::SimilarArtists { .. } => Page::About { v: ArtistInfo::default() },
        Read::TopSongs { .. } | Read::RandomSongs { .. } | Read::SongsByGenre { .. } | Read::SimilarSongs { .. } | Read::SimilarToArtist { .. } | Read::AlbumSongs { .. } | Read::PlaylistSongs { .. } => {
            Page::Songs { v: Vec::new() }
        }
        Read::SongById { .. } => Page::OneSong { v: None },
        Read::PlaylistList => Page::Playlists { v: Vec::new() },
        Read::PlaylistById { .. } => Page::PlaylistPage { v: PlaylistDetail::new(Playlist::default(), Vec::new()) },
        Read::StarredItems | Read::OverviewFavorites { .. } => Page::StarredPage { v: Starred::new(Vec::new(), Vec::new(), Vec::new()) },
        Read::GenreList => Page::Genres { v: Vec::<Genre>::new() },
        Read::RadioList => Page::Stations { v: Vec::<RadioStation>::new() },
        Read::LyricsBySong { .. } => Page::LyricsPage { v: crate::lyrics::build(Vec::new()) },
        Read::FolderById { .. } => Page::DirectoryPage { v: Directory::default() },
        Read::Search { .. } | Read::SearchMore { .. } | Read::SongPage { .. } => Page::Found { v: SearchResult::default() },
        Read::MusicFolders => Page::Folders { v: Vec::<MusicFolder>::new() },
        Read::Ping | Read::NowPlaying { .. } => Page::Status { v: ServerInfo::default() },
        Read::ShareLink { .. } => return Err(crate::CoreError::Parse { reason: "The server did not return a share URL".into() }.into()),
        Read::PullQueue => Page::Queue { v: PlayQueue::default(), by: String::new() },
        Read::HomeFeed => Page::Feed { v: Vec::new() },
    })
}

fn digest(bytes: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Field names distinguish optional fields with the same value when absent fields are skipped.
pub(crate) fn page_digest(page: &Page) -> u64 {
    record_digest(page)
}

fn record_digest(record: &impl serde::Serialize) -> u64 {
    digest(&db::pack(record).expect("page records serialize"))
}

/// The feed a refresh can extend, within one set of provider preferences.
pub(crate) struct Home {
    // The same preferences in a new account must not accept the previous account's in-flight feed.
    scope: Arc<str>,
    shown: Option<Vec<FeedShelf>>,
    // The provider may issue session-specific tokens. Never persist them with the shelves.
    pub(crate) filters: Vec<(String, String)>,
}

impl Home {
    fn saved_key(&self) -> String {
        format!("{HOME}{}:last", self.scope)
    }
}

fn has_items(feed: &[FeedShelf]) -> bool {
    feed.iter().any(|s| !s.songs.is_empty() || !s.albums.is_empty() || !s.playlists.is_empty() || !s.artists.is_empty())
}

/// `shown` with what `fresh` adds: items new to a shelf at its end, new shelves at the end, so nothing
/// shown moves or leaves. One shelf of each title, each item in it once, whatever the source lists.
fn merged(mut shown: Vec<FeedShelf>, fresh: Vec<FeedShelf>) -> Vec<FeedShelf> {
    fn add<T>(to: &mut Vec<T>, from: Vec<T>, id: impl Fn(&T) -> &str) {
        for f in from {
            if !to.iter().any(|t| id(t) == id(&f)) {
                to.push(f);
            }
        }
    }
    for f in fresh {
        let at = shown.iter().position(|s| s.title == f.title).unwrap_or_else(|| {
            shown.push(FeedShelf { title: f.title.clone(), ..Default::default() });
            shown.len() - 1
        });
        let s = &mut shown[at];
        add(&mut s.songs, f.songs, |x| &x.id);
        add(&mut s.albums, f.albums, |x| &x.id);
        add(&mut s.playlists, f.playlists, |x| &x.id);
        add(&mut s.artists, f.artists, |x| &x.id);
    }
    shown
}

/// The reads on their way to the source, by kept key ([`Client::turn`]).
#[derive(Default)]
pub(crate) struct Asking {
    turns: parking_lot::Mutex<HashMap<String, std::sync::Weak<futures_util::lock::Mutex<Asked>>>>,
    // A shifted boundary retires only this offset's outstanding answers. Other Home
    // shelves can still finish under the same cache revision.
    shifted: parking_lot::Mutex<HashMap<String, std::sync::Weak<parking_lot::Mutex<bool>>>>,
}

/// How the last read of a page's row of reads ended; those in the row waited for it.
#[derive(Default)]
pub(crate) enum Asked {
    #[default]
    Nothing,
    /// It came, and is kept as of this revision of the kept pages.
    Came(u64),
    /// The source could not be reached.
    Failed(crate::transport::NetError),
}

/// A read's turn to ask the source, and whether it waited for another read of its page.
pub(crate) struct Turn {
    held: futures_util::lock::OwnedMutexGuard<Asked>,
    pub(crate) waited: bool,
}

impl Turn {
    /// How the read waited for ended.
    pub(crate) fn heard(&self) -> &Asked {
        if self.waited { &self.held } else { &Asked::Nothing }
    }

    /// Tells the reads waiting how this one ended.
    pub(crate) fn tell(&mut self, asked: Asked) {
        *self.held = asked;
    }
}

/// A page kept in memory for the session, when it came and its digest.
#[derive(Clone)]
pub(crate) struct Kept {
    pub(crate) page: Page,
    pub(crate) at: i64,
    digest: u64,
    version: Option<u64>,
}

/// Playlists whose seals the page shows. A feed keeps its provider's own seals.
fn playlists_in(page: &mut Page) -> &mut [Playlist] {
    match page {
        Page::Playlists { v } => v,
        Page::PlaylistPage { v } => std::slice::from_mut(&mut v.playlist),
        Page::StarredPage { v } => &mut v.playlists,
        Page::Found { v } => &mut v.playlists,
        _ => &mut [],
    }
}

type Records<'a> = (&'a mut [Song], &'a mut [Album], &'a mut [Artist]);

/// Borrow each list in place, one set per shelf for a feed. Folder names are not artists.
pub(crate) fn records(page: &mut Page) -> impl Iterator<Item = Records<'_>> {
    use std::slice::from_mut;
    let mut shelves: &mut [FeedShelf] = &mut [];
    let single: Option<Records<'_>> = match page {
        Page::Albums { v } => Some((&mut [], v, &mut [])),
        Page::Artists { v } => Some((&mut [], &mut [], v)),
        Page::AlbumPage { v } => Some((&mut v.songs, from_mut(&mut v.album), &mut [])),
        Page::ArtistPage { v } => Some((&mut v.songs, &mut v.albums, from_mut(&mut v.artist))),
        Page::About { v } => Some((&mut [], &mut [], &mut v.similar)),
        Page::Songs { v } => Some((v, &mut [], &mut [])),
        Page::OneSong { v } => Some((v.as_mut_slice(), &mut [], &mut [])),
        Page::PlaylistPage { v } => Some((&mut v.songs, &mut [], &mut [])),
        Page::StarredPage { v } => Some((&mut v.songs, &mut v.albums, &mut v.artists)),
        Page::DirectoryPage { v } => Some((&mut v.songs, &mut [], &mut [])),
        Page::Found { v } => Some((&mut v.songs, &mut v.albums, &mut v.artists)),
        Page::Queue { v, .. } => Some((&mut v.songs, &mut [], &mut [])),
        Page::Feed { v } => {
            shelves = v;
            None
        }
        Page::Playlists { .. } | Page::Genres { .. } | Page::Stations { .. } | Page::LyricsPage { .. } | Page::Folders { .. } | Page::Status { .. } | Page::ShareUrl { .. } => None,
    };
    single.into_iter().chain(shelves.iter_mut().map(|s| (s.songs.as_mut_slice(), s.albums.as_mut_slice(), s.artists.as_mut_slice())))
}

/// Prepend just the records starred this session that the source has yet to list.
/// The common case keeps the original list and its allocation.
fn with_missing<T>(marks: &Marks, kind: Starrable, listed: Vec<T>, id: impl Fn(&T) -> &String, known: impl Fn(&str) -> Option<T>) -> Vec<T> {
    let ids = marks.starred_beyond(kind, listed.iter().map(id));
    let mut added: Vec<T> = ids.into_iter().filter_map(|id| known(id)).collect();
    if added.is_empty() {
        return listed;
    }
    added.extend(listed);
    added
}

/// Set once this server listed a provider's item ([`crate::Core::adds_provider_items`]).
const ADDS_PROVIDER_ITEMS: &str = "adds_provider_items";

/// Whether `page` lists a provider item. Such answers change as provider songs get downloaded, so they
/// are never fresh.
fn lists_provider_items(page: &Page) -> bool {
    match page {
        Page::AlbumPage { v } => v.album.is_provider() || v.songs.iter().any(Song::is_provider),
        Page::ArtistPage { v } => v.albums.iter().any(Album::is_provider),
        Page::PlaylistPage { v } => v.songs.iter().any(Song::is_provider),
        Page::Songs { v } => v.iter().any(Song::is_provider),
        Page::Albums { v } => v.iter().any(Album::is_provider),
        _ => false,
    }
}

impl Client {
    /// Keeps `page`'s library items in the index; `folders` when it lists folders, not artists.
    fn index(&self, page: &Page, folders: bool) -> NetResult<()> {
        if self.core.provider().snapshot_index() {
            return Ok(());
        }
        let none: (&[Artist], &[Album], &[Song]) = (&[], &[], &[]);
        let (artists, albums, songs) = match page {
            _ if folders => none,
            Page::Albums { v } => (&[][..], v.as_slice(), &[][..]),
            Page::Artists { v } => (v.as_slice(), &[][..], &[][..]),
            Page::Songs { v } => (&[][..], &[][..], v.as_slice()),
            Page::OneSong { v } => (&[][..], &[][..], v.as_slice()),
            Page::AlbumPage { v } => (&[][..], std::slice::from_ref(&v.album), v.songs.as_slice()),
            Page::ArtistPage { v } => (std::slice::from_ref(&v.artist), v.albums.as_slice(), &[][..]),
            Page::PlaylistPage { v } => (&[][..], &[][..], v.songs.as_slice()),
            Page::StarredPage { v } => (v.artists.as_slice(), v.albums.as_slice(), v.songs.as_slice()),
            Page::Found { v } => (v.artists.as_slice(), v.albums.as_slice(), v.songs.as_slice()),
            _ => none,
        };
        if (artists.iter().any(Artist::is_provider) || albums.iter().any(Album::is_provider) || songs.iter().any(Song::is_provider)) && !self.core.adds_provider_items() {
            self.core.kv_put(ADDS_PROVIDER_ITEMS, "1");
        }
        // A local page was read from this very index. Writing it back can undo a
        // change from a paired device between the SELECT and this point.
        if !(artists.is_empty() && albums.is_empty() && songs.is_empty()) && !self.core.owns_local_files() {
            db::index(&mut self.core.db.lock(), artists, albums, songs)?;
        }
        Ok(())
    }

    /// A complete paired list can also answer the grid and the All page.
    /// Only the records shown on screen need to cross the bindings.
    fn held_selection(&self, read: &Read) -> Option<Page> {
        use crate::overview::{ranked, Rank, OVERVIEW_SHELF};
        // A press may have shifted a shelf past the records present in this
        // answer. The grid can overlay presses because it has every album.
        if matches!(read, Read::OverviewFavorites { .. }) && *self.core.stars.lock() != Default::default() { return None }
        let key = self.kept_key(read);
        let held = self.core.kept.lock();
        let full = held.get(if matches!(read, Read::OverviewArtists { .. }) { "page:artists" } else { "page:starred" })?;
        if db::now_ms() - full.at >= BROWSE || key.is_some_and(|(k, _)| held.get(&k).is_some_and(|p| p.at >= full.at)) {
            return None;
        }
        if let Read::OverviewArtists { sort, reversed, seed } = read {
            let page = full.page.clone();
            drop(held);
            let Page::Artists { v } = self.overlaid(&Read::ArtistIndex, page) else { return None };
            return Some(crate::overview::artist_shelf(v, *sort, *reversed, *seed));
        }
        let Page::StarredPage { v } = &full.page else { return None };
        match read {
            Read::StarredAlbums => Some(Page::Albums { v: v.albums.clone() }),
            Read::OverviewFavorites { sort: LibrarySort::Favorite, .. } => {
                let songs = v.songs.iter().take(OVERVIEW_SHELF).cloned().collect();
                let albums = v.albums.iter().take(OVERVIEW_SHELF).cloned().collect();
                Some(Page::StarredPage { v: Starred::new(Vec::new(), albums, songs) })
            }
            Read::OverviewFavorites { sort, reversed, seed } => {
                let order = ranked(v.songs.iter().collect(), *sort, *reversed, *seed, |s| Rank {
                    name: std::borrow::Cow::Borrowed(&s.title), starred: true, ..Default::default()
                });
                let songs = order.into_iter().take(OVERVIEW_SHELF).cloned().collect();
                Some(Page::StarredPage { v: Starred::new(Vec::new(), Vec::new(), songs) })
            }
            _ => None,
        }
    }

    /// `page` as `read` shows it this session: the favourites with this session's marks laid over them.
    /// Every item's heart is this session's mark, and a song without a length takes the one its known
    /// record has (a Home row YouTube lists without one).
    pub(crate) fn overlaid(&self, read: &Read, page: Page) -> Page {
        // Release the lock before looking up missing records in the cache or index.
        let marks = || self.core.stars.lock().clone();
        let mut page = match (read, page) {
            // A shelf can lose a mark, but it says nothing about favorites outside it.
            (Read::OverviewFavorites { .. }, Page::StarredPage { v }) => Page::StarredPage { v: self.core.stars.lock().overlay(v) },
            (_, Page::StarredPage { v }) => {
                *self.core.listed.lock() = crate::stars::Ids::of(&v);
                *self.core.artists_starred.lock() = v.artists.iter().filter_map(|a| Some((a.id.clone(), a.starred_at?))).collect();
                Page::StarredPage { v: self.marked_favourites(self.core.with_favorites_here(v)) }
            }
            (Read::StarredAlbums, Page::Albums { v }) => {
                self.core.listed.lock().replace_albums(&v);
                Page::Albums { v: self.marked_albums(&marks(), v) }
            }
            (Read::FavouriteAlbums { .. }, Page::Albums { v }) => Page::Albums { v: self.marked_albums(&marks(), v) },
            // A plugin answers its whole library list at offset 0 (later offsets are empty), so what this
            // session starred is added there, once.
            (Read::AlbumList { offset: 0, genre: None, .. }, Page::Albums { v }) if self.lists_hold_favorites(Starrable::Album) => Page::Albums { v: self.marked_albums(&marks(), v) },
            (Read::ArtistIndex, Page::Artists { v }) if self.lists_hold_favorites(Starrable::Artist) => Page::Artists { v: self.marked_artists(&marks(), v) },
            // Without the songs taken out here that the server still has, in the order made here.
            (Read::PlaylistById { id }, Page::PlaylistPage { mut v }) if self.core.provider().queues_writes() => {
                if self.core.rows_edited(id, &mut v.songs, |s| &s.id) {
                    v.playlist.song_count = Some(v.songs.len() as u32);
                    v.playlist.duration = v.songs.iter().fold(0u32, |t, s| t.saturating_add(s.duration));
                    let (filling, imported) = (v.filling, v.imported);
                    v = crate::PlaylistDetail { filling, imported, ..crate::PlaylistDetail::new(v.playlist, v.songs) };
                }
                Page::PlaylistPage { v }
            }
            (Read::PlaylistSongs { id }, Page::Songs { mut v }) if self.core.provider().queues_writes() => {
                self.core.rows_edited(id, &mut v, |s| &s.id);
                Page::Songs { v }
            }
            (Read::PlaylistList, Page::Playlists { v }) if self.lists_hold_favorites(Starrable::Playlist) => Page::Playlists { v: self.marked_playlists(&marks(), v) },
            (_, page) => page,
        };
        // A playlist someone else's account keeps shows a seal where the account can save it (`starred` says
        // whether it does); the account's own, and nori's, are sealed on this device (favorites.rs).
        let account = self.core.rules().account;
        for p in playlists_in(&mut page) {
            let Some(listed) = p.starred.or((account && !nori_model::is_shared(&p.id)).then_some(false)) else { continue };
            let starred = self.core.starred(Starrable::Playlist, &p.id, listed);
            p.starred = Some(starred);
            p.starred_at = if starred { p.starred_at.or_else(|| self.core.playlist_sealed_here(&p.id)) } else { None };
        }
        for (songs, albums, artists) in records(&mut page) {
            for s in songs {
                s.starred = self.core.starred(Starrable::Song, &s.id, s.starred);
                if s.duration == 0 {
                    s.duration = self.stored_song_of(&s.id).or_else(|| self.core.indexed_song(&s.id)).map_or(0, |known| known.duration);
                }
            }
            for a in albums {
                a.starred = self.core.starred(Starrable::Album, &a.id, a.starred);
            }
            for a in artists {
                a.starred = self.core.starred(Starrable::Artist, &a.id, a.starred);
            }
        }
        page
    }

    /// A source's favourites with this session's marks laid over them: unstarred items leave, and an item
    /// starred that they lack yet (a server that has not had the write yet, YouTube listing a like or a
    /// subscription seconds later) leads them when its record is known.
    pub(crate) fn marked_favourites(&self, starred: Starred) -> Starred {
        let marks = self.core.stars.lock().clone();
        let songs = starred.songs.into_iter().filter(|s| marks.kept(Starrable::Song, &s.id)).collect();
        let songs = with_missing(&marks, Starrable::Song, songs, |s: &Song| &s.id, |id| {
            let song = self.stored_song_of(id).or_else(|| self.core.indexed_song(id))?;
            Some(Song { starred: true, ..song })
        });
        let artists = self.marked_artists(&marks, starred.artists);
        let albums = self.marked_albums(&marks, starred.albums);
        Starred::new(artists, albums, songs).with_playlists(self.marked_playlists(&marks, starred.playlists))
    }

    fn marked_playlists(&self, marks: &Marks, playlists: Vec<Playlist>) -> Vec<Playlist> {
        with_missing(marks, Starrable::Playlist, marks.overlay_playlists(playlists), |p| &p.id, |id| {
            Some(Playlist { starred: Some(true), ..self.known_playlist(id)? })
        })
    }

    fn marked_albums(&self, marks: &Marks, albums: Vec<Album>) -> Vec<Album> {
        with_missing(marks, Starrable::Album, marks.overlay_albums(albums), |a| &a.id, |id| {
            Some(Album { starred: true, ..self.known_album(id)? })
        })
    }

    fn marked_artists(&self, marks: &Marks, artists: Vec<Artist>) -> Vec<Artist> {
        with_missing(marks, Starrable::Artist, marks.overlay_artists(artists), |a| &a.id, |id| {
            Some(Artist { starred: true, ..self.known_artist(id)? })
        })
    }

    /// Playlist `id` as a page kept this session shows it.
    pub(crate) fn known_playlist(&self, id: &str) -> Option<Playlist> {
        self.core.kept.lock().values_mut().find_map(|k| playlists_in(&mut k.page).iter().find(|p| p.id == id).cloned())
    }

    /// Album `id` as a page kept this session or the local index has it.
    fn known_album(&self, id: &str) -> Option<Album> {
        match self.kept_record(Starrable::Album, id) {
            Some(crate::favorites::Record::Album(a)) => Some(*a),
            _ => self.core.indexed_album(id),
        }
    }

    /// Artist `id` as a page kept this session or the local index has it.
    fn known_artist(&self, id: &str) -> Option<Artist> {
        match self.kept_record(Starrable::Artist, id) {
            Some(crate::favorites::Record::Artist(a)) => Some(a),
            _ => self.core.indexed_artist(id),
        }
    }

    /// Reads the record of an artist, album or playlist just starred in a source whose library lists hold
    /// favorites, when nothing here has it, so the lists can show it before the source lists it. True
    /// once read.
    pub(crate) async fn learn_starred(&self, kind: Starrable, id: &str) -> bool {
        let read = match kind {
            Starrable::Artist if self.known_artist(id).is_none() => Read::ArtistById { id: id.into() },
            Starrable::Album if self.known_album(id).is_none() => Read::AlbumById { id: id.into() },
            Starrable::Playlist if self.known_playlist(id).is_none() => Read::PlaylistById { id: id.into() },
            _ => return false,
        };
        self.lists_hold_favorites(kind) && self.cached_or_fetched(read).await.is_ok_and(|p| p.is_some())
    }

    /// The record of item `id` of `kind` that a page kept this session shows.
    pub(crate) fn kept_record(&self, kind: Starrable, id: &str) -> Option<crate::favorites::Record> {
        self.core.kept.lock().values_mut().find_map(|k| crate::favorites::Record::in_page(&mut k.page, kind, id))
    }

    /// `read`'s turn to ask the source, once no other read of its page is asking; None for a read never kept.
    pub(crate) async fn turn(&self, read: &Read) -> Option<Turn> {
        let (key, _) = self.kept_key(read)?;
        let lock = {
            let mut asking = self.core.asking.turns.lock();
            asking.retain(|_, w| w.strong_count() > 0);
            match asking.get(&key).and_then(std::sync::Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = std::sync::Arc::new(futures_util::lock::Mutex::new(Asked::Nothing));
                    asking.insert(key, std::sync::Arc::downgrade(&lock));
                    lock
                }
            }
        };
        Some(match lock.clone().try_lock_owned() {
            Some(held) => Turn { held, waited: false },
            None => Turn { held: lock.lock_owned().await, waited: true },
        })
    }

    /// Version and page must stay together. The old page can be evicted during a network read.
    pub(crate) fn kept_version(&self, read: &Read) -> Option<u64> {
        let (key, _) = self.kept_key(read)?;
        self.core.kept.lock().get(&key)?.version
    }

    pub(crate) fn checked_page(&self, read: &Read, version: u64) -> Option<Page> {
        let (key, _) = self.kept_key(read)?;
        let pages = self.core.kept.lock();
        let kept = pages.get(&key)?;
        (kept.version == Some(version)).then(|| kept.page.clone())
    }

    fn album_boundary(&self, key: &str) -> Arc<parking_lot::Mutex<bool>> {
        let mut pages = self.core.asking.shifted.lock();
        pages.retain(|_, page| page.strong_count() > 0);
        if let Some(page) = pages.get(key).and_then(std::sync::Weak::upgrade) {
            return page;
        }
        let page = Arc::new(parking_lot::Mutex::new(false));
        pages.insert(key.into(), Arc::downgrade(&page));
        page
    }

    pub(crate) fn invalidate_album_page(&self, read: &Read) -> NetResult<()> {
        let Some((key, _)) = self.kept_key(read) else { return Ok(()) };
        let pending = self.core.asking.shifted.lock().remove(&key).and_then(|page| page.upgrade());
        if let Some(page) = pending {
            *page.lock() = true;
        }
        let c = self.core.db.lock();
        c.execute("UPDATE cache SET ts = 0 WHERE server=sid() AND key=?1 AND ts > 0", [&key])?;
        if let Some(page) = self.core.kept.lock().get_mut(&key) {
            page.at = page.at.min(0);
        }
        Ok(())
    }

    /// The key `read`'s page is kept under, the source's scope included, and how long it is fresh.
    fn kept_key(&self, read: &Read) -> Option<(String, i64)> {
        kept_as(read).map(|(key, window)| (key + &self.core.provider().scope(self, read), window))
    }
}

impl Client {
    /// Whether the profile keeps its source's playlists for the offline index: a server's, whose index
    /// holds their songs; a library of files reads its playlists from the index itself.
    fn indexes_playlists(&self) -> bool {
        let rules = self.core.rules();
        rules.indexed && rules.playlists && !rules.rescans && !self.core.provider().snapshot_index()
    }

    /// Keeps each of the source's own playlists' page for the offline index, as any page opened is kept
    /// ([`Client::read_fetch`]): those changed since are read again, the rest left as kept; the pages of
    /// those no longer listed go. A playlist that could not be read stays as kept, and is read again next
    /// time. Only a Subsonic server keeps them today: its pages are kept as it answered, which no age or
    /// count evicts.
    pub(crate) async fn index_playlists(&self) -> NetResult<()> {
        if !self.indexes_playlists() {
            return Ok(());
        }
        let Page::Playlists { v: lists } = self.read_now_own(Read::PlaylistList).await? else { return Ok(()) };
        let then: HashMap<String, Option<i64>> = db::kv_cached(&self.core.db.lock(), INDEXED_CHANGED)?.unwrap_or_default();
        let mut now = HashMap::new();
        let mut failed = None;
        for list in &lists {
            let read = Read::PlaylistById { id: list.id.clone() };
            let changed = list.changed_ms;
            let unchanged = changed.is_some() && then.get(&list.id) == Some(&changed);
            // Asked first: a sync finds nearly every playlist as it was, and reads none of their songs then. One
            // the server fills by its rules can hold others all the same: read again once a day.
            let good = |(at, _)| list.read_only != Some(true) || db::now_ms() - at < PLAYLISTS_EVERY_MS;
            if unchanged && self.kept_window(&read)?.is_some_and(good) {
                now.insert(list.id.clone(), changed);
                continue;
            }
            let stored = self.read_stored(read.clone())?;
            match self.read_fetch(read, stored.digest, None).await {
                Ok(_) => {
                    now.insert(list.id.clone(), changed);
                }
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        let listed: std::collections::HashSet<&String> = lists.iter().map(|l| &l.id).collect();
        for id in then.keys().filter(|id| !listed.contains(id)) {
            if let Some((key, _)) = self.kept_key(&Read::PlaylistById { id: id.clone() }) {
                self.core.cache_drop(&key)?;
                self.core.kept.lock().remove(&key);
            }
        }
        db::kv_store(&self.core.db.lock(), INDEXED_CHANGED, &now)?;
        // One that failed is tried again in an hour.
        let done = if failed.is_none() { 0 } else { PLAYLISTS_EVERY_MS - 3_600_000 };
        self.core.kv_put(PLAYLISTS_AT, &(db::now_ms() - done).to_string());
        failed.map_or(Ok(()), Err)
    }

    /// [`Client::index_playlists`] where that was a day ago: playlists change while the library stays as it is,
    /// and no sync then brings them.
    pub(crate) async fn index_playlists_daily(&self) {
        let at = self.core.kv_get(PLAYLISTS_AT).and_then(|t| t.parse::<i64>().ok());
        if !self.core.index_synced() || at.is_some_and(|t| db::now_ms() - t < PLAYLISTS_EVERY_MS) {
            return;
        }
        if let Err(e) = self.index_playlists().await {
            crate::alog::info(&format!("offline index: the playlists stay as kept: {e}"));
        }
    }

    /// Playlist `id`'s page as kept, which [`Client::index_playlists`] keeps up to date for the offline
    /// index: the one opening the playlist shows, so playing it plays the same. None where none is kept,
    /// or the profile doesn't keep its playlists.
    pub(crate) fn indexed_playlist(&self, id: &str) -> NetResult<Option<Page>> {
        if !self.indexes_playlists() {
            return Ok(None);
        }
        Ok(self.read_stored(Read::PlaylistById { id: id.to_string() })?.page)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Asks the profile's sources, bypassing the kept pages: every source of a list read, merged
    /// (sources.rs); what each lists is indexed in its own rows.
    pub async fn read_now(&self, read: Read) -> NetResult<Page> {
        let others = self.others_for(&read);
        if others.is_empty() {
            return self.read_now_own(read).await;
        }
        self.read_now_merged(read, others, None::<(fn(Page), fn(Page))>).await
    }
}

impl Client {
    /// Asks the profile's own source, bypassing the kept pages; what it lists is indexed. When no answer
    /// comes, an item's page as the offline index holds it ([`Client::indexed_page`]).
    pub(crate) async fn read_now_own(&self, read: Read) -> NetResult<Page> {
        match self.read_now_parts(read.clone(), None).await {
            Err(e) if e.unserved() => self.indexed_page(&read)?.ok_or(e),
            answer => answer,
        }
    }

    pub(crate) async fn read_now_parts(&self, read: Read, parts: Option<Parts>) -> NetResult<Page> {
        self.read_now_checked(read, parts, |_| Ok(())).await
    }

    /// Check the source's rows before a queued local edit can change the count.
    pub(crate) async fn read_now_checked(&self, read: Read, parts: Option<Parts>, check: impl FnOnce(&Page) -> NetResult<()>) -> NetResult<Page> {
        let (answer, listed) = self.answer(&read, parts).await?;
        let page = match self.answered_page(&read, answer)? {
            Some(page) => page,
            None => empty(&read)?,
        };
        check(&page)?;
        if listed {
            self.index(&page, matches!(read, Read::FolderIndex))?;
        }
        Ok(self.overlaid(&read, page))
    }

    /// What the source itself has, before indexing, marks and pending playlist edits.
    pub(crate) async fn source_page(&self, read: &Read, parts: Option<Parts>) -> NetResult<Option<Page>> {
        let (answer, _) = self.answer(read, parts).await?;
        self.answered_page(read, answer)
    }

    /// The answer to `read`, and whether it is the library's: what a public link plays is not.
    async fn answer(&self, read: &Read, parts: Option<Parts>) -> NetResult<(Option<Answer>, bool)> {
        if let Some(shared) = self.shared_answer(read).await {
            return Ok((Some(shared?), false));
        }
        let provider = self.core.provider();
        let answer = match parts {
            Some(parts) => provider.read_in_parts(self, read.clone(), parts).await?,
            None => provider.read(self, read.clone()).await?,
        };
        Ok((answer, true))
    }

    fn answered_page(&self, read: &Read, answer: Option<Answer>) -> NetResult<Option<Page>> {
        match answer {
            Some(Answer::Page(page) | Answer::Versioned(page, _)) => Ok(Some(*page)),
            Some(Answer::Raw(raw)) => self.core.provider().parse(self, read, &raw).map(Some),
            None => Ok(None),
        }
    }
}

impl Client {
    /// The kept page for `read` (None if absent or unparseable) and whether it is fresh.
    pub(crate) fn read_stored(&self, read: Read) -> NetResult<Stored> {
        let page = match read {
            Read::HomeFeed => return self.home_stored(),
            Read::OverviewFavorites { .. } | Read::OverviewArtists { .. } | Read::StarredAlbums => self.held_selection(&read),
            _ => self.listed_by_index(&read)?,
        };
        let Some(page) = page else { return self.stored(read, None) };
        Ok(Stored { digest: Some(page_digest(&page)), page: Some(self.overlaid(&read, page)), fresh: true })
    }

    /// [`Client::read_stored`] with a custom freshness window (for kept reads only).
    pub(crate) fn read_stored_within(&self, read: Read, fresh_ms: i64) -> NetResult<Stored> {
        self.stored(read, Some(fresh_ms))
    }

    /// The page kept for `read` when it was read within its window: to play from, also one that lists a
    /// provider's items, which a screen asks for again each time it opens.
    pub(crate) fn read_lately(&self, read: Read) -> NetResult<Option<Page>> {
        let stored = self.read_stored(read.clone())?;
        if stored.fresh || stored.page.is_none() {
            return Ok(stored.page);
        }
        let Some((at, window)) = self.kept_window(&read)? else { return Ok(None) };
        Ok(stored.page.filter(|_| db::now_ms() - at < window))
    }

    /// The timestamp and freshness window in ms, without loading the page's songs.
    fn kept_window(&self, read: &Read) -> NetResult<Option<(i64, i64)>> {
        let Some((k, window)) = self.kept_key(read) else { return Ok(None) };
        if let Some(kept) = self.core.kept.lock().get(&k) {
            return Ok(Some((kept.at, window)));
        }
        let c = self.core.db.lock();
        let mut st = c.prepare_cached("SELECT ts FROM cache WHERE server=sid() AND key=?1")?;
        Ok(st.query_row([&k], |r| Ok((r.get(0)?, window))).optional()?)
    }

    /// Whether `read` lists favourites that a star on its way changes, here or in a source of the group,
    /// with a page kept of each source: with the marks over it, that shows more than the server knows yet.
    pub(crate) fn star_on_its_way(&self, read: &Read) -> NetResult<bool> {
        if !matches!(read, Read::StarredItems | Read::FavouriteAlbums { .. }) {
            return Ok(false);
        }
        let others = self.others_for(read);
        let sources = || (!self.core.is_group()).then_some(self).into_iter().chain(others.iter().map(|(_, c)| &**c));
        if sources().all(|c| c.core.starring.lock().is_empty()) {
            return Ok(false);
        }
        for c in sources() {
            if c.kept_window(read)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The page kept for `read`, in memory or on disk, fresh within `within_ms` (None: the read's own
    /// window).
    fn stored(&self, read: Read, within_ms: Option<i64>) -> NetResult<Stored> {
        let Some((k, window)) = self.kept_key(&read) else { return Ok(Stored::default()) };
        let window = within_ms.unwrap_or(window);
        let kept = self.core.kept.lock().get(&k).cloned();
        let (page, digest, at) = match kept {
            Some(kept) => (kept.page, kept.digest, kept.at),
            None => {
                let Some((body, ts)) = self.core.cached_body(&k)? else { return Ok(self.saved(&read, &k)) };
                // A digest tells refresh it can fall back to this page if the server is down.
                let Ok(page) = self.core.provider().parse(self, &read, &body) else { return Ok(Stored::default()) };
                (page, digest(&body), ts)
            }
        };
        let fresh = !lists_provider_items(&page) && at != DRAW_OVER && db::now_ms() - at < window;
        Ok(Stored { page: Some(self.overlaid(&read, page)), digest: Some(digest), fresh })
    }

    /// Whether an answer to `read` was kept within its window, told without reading the page.
    pub(crate) fn kept_lately(&self, read: &Read) -> NetResult<bool> {
        Ok(self.kept_window(read)?.is_some_and(|(at, window)| at != DRAW_OVER && db::now_ms() - at < window))
    }

    /// The page saved on disk under kept key `key` in an earlier session, not fresh: the source is asked
    /// again. Nothing when none was saved, or it is older than [`SAVED_FOR`].
    fn saved(&self, read: &Read, key: &str) -> Stored {
        match self.core.saved_page(key) {
            Some((saved, digest)) => Stored { page: Some(self.overlaid(read, saved.page())), digest: Some(digest), fresh: false },
            None => Stored::default(),
        }
    }

    /// Keep a single Home per profile, including when another profile changed the provider's settings.
    pub(crate) fn home_for_scope(&self) -> NetResult<parking_lot::MutexGuard<'_, Option<Home>>> {
        let mut home = self.core.home.lock();
        let scope = self.core.provider().scope(self, &Read::HomeFeed);
        if home.as_ref().is_some_and(|h| *h.scope == scope) {
            return Ok(home);
        }
        if home.is_some() || db::kv_get(&self.core.db.lock(), "home_scope")?.unwrap_or_default() != scope {
            self.core.cache_evict(HOME.into())?;
            db::kv_put(&self.core.db.lock(), "home_scope", &scope)?;
        }
        *home = Some(Home { scope: scope.into(), shown: None, filters: Vec::new() });
        Ok(home)
    }

    /// Home stays as first shown for the whole session; after a refresh dropped it, the last one shows
    /// until the merged one comes. A session's first shows the last session's until its own is asked.
    fn home_stored(&self) -> NetResult<Stored> {
        let home = self.home_for_scope()?;
        let kept = self.stored(Read::HomeFeed, Some(i64::MAX))?;
        if kept.page.is_some() {
            return Ok(kept);
        }
        if let Some(v) = home.as_ref().and_then(|h| h.shown.clone()) {
            return Ok(Stored { page: Some(Page::Feed { v }), digest: None, fresh: false });
        }
        let saved = home.as_ref()
            .and_then(|h| self.core.saved_record::<Vec<FeedShelf>>(&h.saved_key(), i64::MAX, |body| serde_json::from_slice(body).ok()))
            .filter(|(v, _)| has_items(v));
        Ok(match saved {
            Some((v, digest)) => Stored { digest: Some(digest), page: Some(self.overlaid(&Read::HomeFeed, Page::Feed { v })), fresh: false },
            None => Stored::default(),
        })
    }

    /// A source may reshuffle Home on every request: a refresh keeps what was shown and adds what is new.
    async fn home_fetch(&self, previous: Option<u64>) -> NetResult<Option<Page>> {
        let Some(scope) = self.home_for_scope()?.as_ref().map(|h| h.scope.clone()) else { return Ok(None) };
        let (Page::Feed { v }, mut filters) = self.core.provider().home(self, None).await? else { return Ok(None) };
        let mut ids = std::collections::HashSet::new();
        filters.retain(|(id, label)| !id.trim().is_empty() && !label.trim().is_empty() && ids.insert(id.clone()));
        let mut home = self.home_for_scope()?;
        let Some(h) = home.as_mut().filter(|h| Arc::ptr_eq(&h.scope, &scope)) else { return Ok(None) };
        // A provider can return just headings or filters. Preserve a usable Home and
        // let the next read ask again. With nothing to show, offer a retry.
        if self.core.rules().feed && !has_items(&v) {
            if !filters.is_empty() {
                h.filters = filters;
            }
            if previous.is_none() && h.shown.is_none() {
                return Err(crate::providers::nowhere("Home feed"));
            }
            return Ok(None);
        }
        let changed = h.filters != filters;
        h.filters = filters;
        let v = merged(h.shown.take().unwrap_or_default(), v);
        let body = db::pack(&v)?;
        let digest = digest(&body);
        let show = (changed || Some(digest) != previous).then(|| Page::Feed { v: v.clone() });
        h.shown = Some(v.clone());
        self.core.kept.lock().insert(format!("{HOME}{scope}"), Kept { page: Page::Feed { v }, at: db::now_ms(), digest, version: None });
        self.core.cache_put(h.saved_key(), body)?;
        Ok(show)
    }

    /// Borrow an owned library's complete page only while selecting the requested
    /// part. A continuation must not clone every other row or read the index again.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn catalog_part<T>(&self, read: &Read, select: impl FnOnce(&Page, u64) -> T) -> NetResult<T> {
        let (key, window) = self.kept_key(read).ok_or_else(|| crate::providers::nowhere("local index"))?;
        let _turn = self.turn(read).await;
        let fresh = |p: &&Kept| db::now_ms() - p.at < window;
        if let Some(kept) = self.core.kept.lock().get(&key).filter(fresh) {
            return Ok(select(&kept.page, kept.digest));
        }
        let page = self.read_fetch(read.clone(), None, None).await?.ok_or_else(|| crate::providers::nowhere("local index"))?;
        if let Some(kept) = self.core.kept.lock().get(&key).filter(fresh) {
            return Ok(select(&kept.page, kept.digest));
        }
        // A concurrent write may have prevented this answer from being cached.
        Ok(select(&page, page_digest(&page)))
    }

    /// The kept page while fresh, else the source's, kept; the stale one when it can't be reached.
    pub(crate) async fn cached_or_fetched(&self, read: Read) -> NetResult<Option<Page>> {
        let stored = self.read_stored(read.clone())?;
        if stored.fresh {
            return Ok(stored.page);
        }
        Ok(self.read_stale(read, stored.digest).await?.or(stored.page))
    }

    /// An empty refresh or a song gone from the server must not erase the words of a
    /// playable offline copy. Renew the old answer so reopening doesn't repeat the request.
    fn renew_offline_lyrics(&self, read: &Read, key: &str, revision: u64) -> NetResult<bool> {
        let Read::LyricsBySong { song_id } = read else { return Ok(false) };
        let id = crate::ItemKey::own(song_id);
        if self.core.download_song(&id).is_none() && self.core.cached_copy(&id).is_none() {
            return Ok(false);
        }
        let Some(Page::LyricsPage { v }) = self.read_stored(read.clone())?.page else { return Ok(false) };
        if v.lines.is_empty() {
            return Ok(false);
        }
        let c = self.core.db.lock();
        if revision == self.core.cache_revision.load(Ordering::Relaxed) {
            c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key=?1", params![key, db::now_ms()])?;
        }
        Ok(true)
    }

    /// Asks the source; returns the page only if it differs from the kept one of `stored_digest`, and
    /// keeps it either way (restarting the window). Reads never kept always return their page. A write
    /// meanwhile makes the answer stale: it is not kept then.
    /// With `parts`, they get what the source shows of its answer before the whole comes; parts are
    /// never kept.
    pub(crate) async fn read_fetch(&self, read: Read, stored_digest: Option<u64>, parts: Option<Parts>) -> NetResult<Option<Page>> {
        if matches!(read, Read::HomeFeed) {
            return self.home_fetch(stored_digest).await;
        }
        self.fetch_page_checked(read, stored_digest, parts, |_| Ok(())).await
    }

    /// Validate a fresh page before it can replace the cached answer or update the index.
    pub(crate) async fn fetch_page_checked(&self, read: Read, stored_digest: Option<u64>, parts: Option<Parts>, check: impl FnOnce(&Page) -> NetResult<()>) -> NetResult<Option<Page>> {
        let Some((k, _)) = self.kept_key(&read) else {
            let page = self.read_now_own(read).await?;
            check(&page)?;
            return Ok(Some(page));
        };
        let boundary = matches!(read, Read::AlbumList { offset, .. } | Read::AlbumsByYear { offset, .. } if offset > 0)
            .then(|| self.album_boundary(&k));
        let revision = self.core.cache_revision.load(Ordering::Relaxed);
        // The owner can undo a press and return exactly the last saved page.
        // Compare this session's marks too, since the screen shows them over that page.
        let marks = (stored_digest.is_some() && self.core.paired_files()).then(|| self.core.stars.lock().clone());
        let provider = self.core.provider();
        let folders = matches!(read, Read::FolderIndex);
        let (answer, listed) = self.answer(&read, parts).await?;
        // Serialize the freshness check and cache write with invalidation, never the network wait.
        let shifted = boundary.as_ref().map(|page| page.lock());
        let current = !shifted.as_deref().copied().unwrap_or(false);
        let (page, version) = match answer {
            Some(Answer::Raw(body)) => {
                let page = if stored_digest == Some(digest(&body)) {
                    None
                } else {
                    let page = match provider.parse(self, &read, &body) {
                        Ok(Page::LyricsPage { ref v }) if v.lines.is_empty() && stored_digest.is_some()
                            && self.renew_offline_lyrics(&read, &k, revision)? => return Ok(None),
                        Err(e) if provider.gone(&e) => {
                            if !self.renew_offline_lyrics(&read, &k, revision)? {
                                self.core.cache_drop(&k)?;
                            }
                            return Err(e);
                        }
                        page => page?,
                    };
                    check(&page)?;
                    self.index(&page, folders)?;
                    Some(page)
                };
                if current {
                    self.core.cache_put_checked(k, body, Some(revision))?;
                }
                return Ok(page.map(|p| self.overlaid(&read, p)));
            }
            Some(Answer::Versioned(page, version)) => (*page, Some(version)),
            Some(Answer::Page(page)) => (*page, None),
            None => (empty(&read)?, None),
        };
        check(&page)?;
        let confirmed = version.filter(|_| current).and_then(|v| self.core.confirm_kept(&k, v, revision));
        let digest = match confirmed {
            Some(known) => known,
            None => {
                if current && listed {
                    self.index(&page, folders)?;
                }
                // Only single items are saved, and only a page of a list can have shifted.
                match SavedPage::of(&read, &page) {
                    Some(saved) => self.core.save_checked(&k, &saved, revision)?,
                    None => page_digest(&page),
                }
            }
        };
        let changed = Some(digest) != stored_digest || marks.is_some_and(|before| before != *self.core.stars.lock());
        if !current || confirmed.is_some() {
            return Ok(changed.then(|| self.overlaid(&read, page)));
        }
        let show = changed.then(|| page.clone());
        self.core.keep_checked(k, Kept { page, at: db::now_ms(), digest, version }, revision);
        Ok(show.map(|p| self.overlaid(&read, p)))
    }
}

impl Core {
    pub fn cache_get(&self, key: String) -> crate::Result<Option<Vec<u8>>> {
        Ok(self.cached_body(&key)?.map(|(body, _)| body))
    }

    /// Whether `key` was stored less than `max_age_ms` ago.
    pub(crate) fn cache_fresh(&self, key: String, max_age_ms: i64) -> crate::Result<bool> {
        let c = self.db.lock();
        let ts: Option<i64> = c.prepare_cached("SELECT ts FROM cache WHERE server=sid() AND key=?1")?.query_row([key], |r| r.get(0)).optional()?;
        Ok(ts.is_some_and(|t| db::now_ms() - t < max_age_ms))
    }

    pub fn cache_put(&self, key: String, body: Vec<u8>) -> crate::Result<()> {
        self.cache_put_checked(key, body, None)
    }

    fn cache_put_checked(&self, key: String, body: Vec<u8>, revision: Option<u64>) -> crate::Result<()> {
        let c = self.db.lock();
        if revision.is_some_and(|r| r != self.cache_revision.load(Ordering::Relaxed)) {
            return Ok(());
        }
        let ts = if settling(&c, &key) { 0 } else { db::now_ms() };
        c.prepare_cached("INSERT OR REPLACE INTO cache(server, key, body, ts) VALUES(sid(), ?1, ?2, ?3)")?.execute(params![key, body, ts])?;
        Ok(())
    }

    /// Library list `prefix` changed at the source a moment ago, which may list the change only seconds
    /// later (YouTube Music's subscriptions and saved releases): an answer kept within [`SETTLE_MS`] is
    /// kept stale, so the next read asks again. Kept in the database, past a restart.
    pub(crate) fn settle_list(&self, prefix: &str) -> crate::Result<()> {
        let c = self.db.lock();
        db::kv_put(&c, &format!("{SETTLE}{prefix}"), &(db::now_ms() + SETTLE_MS).to_string())?;
        Ok(())
    }

    /// Whether page `key` is a list still settling ([`Core::settle_list`]).
    pub(crate) fn settling(&self, key: &str) -> bool {
        settling(&self.db.lock(), key)
    }

    /// Drops cached responses whose key starts with `prefix`.
    pub(crate) fn cache_evict(&self, prefix: String) -> crate::Result<()> {
        let c = self.db.lock();
        c.execute("DELETE FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'", [&prefix])?;
        self.kept.lock().retain(|k, _| !k.starts_with(&prefix));
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Kept answers whose key starts with `prefix` are stale: still shown (offline too) until the
    /// source answers anew. A random draw goes by its own rule: one still shown stays so. A page that is
    /// over ([`DRAW_OVER`]) stays over.
    pub(crate) fn cache_stale(&self, prefix: &str) -> crate::Result<()> {
        let c = self.db.lock();
        c.execute("UPDATE cache SET ts = 0 WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' AND ts > 0", [prefix])?;
        self.stale_kept(prefix);
        Ok(())
    }

    /// Kept answers whose key starts with `prefix` are over, a random draw's and a Home's too: asked again
    /// at the next read, and shown until then.
    pub(crate) fn cache_over(&self, prefix: &str) -> crate::Result<()> {
        let c = self.db.lock();
        c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'", params![prefix, DRAW_OVER])?;
        self.kept.lock().iter_mut().filter(|(k, _)| k.starts_with(prefix)).for_each(|(_, kept)| kept.at = DRAW_OVER);
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Paired pages live only in memory. A confirmed press needs no database write here.
    pub(crate) fn stale_kept(&self, prefix: &str) {
        self.kept.lock().iter_mut().filter(|(k, _)| k.starts_with(prefix)).for_each(|(_, kept)| kept.at = kept.at.min(0));
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Invalidate just this playlist, for the "Add to playlist" picker too ([`Client::picker_page`]), which a
    /// heart does not. Keep the edit time for sources without their own.
    pub(crate) fn playlist_written(&self, key: &str, deleted: bool) -> crate::Result<()> {
        self.playlist_updated(key, deleted, None)
    }

    pub(crate) fn playlist_updated(&self, key: &str, deleted: bool, row: Option<nori_remote::wire::PlaylistRow>) -> crate::Result<()> {
        let c = self.db.lock();
        let edit = format!("edited:{key}");
        if deleted {
            db::kv_delete(&c, &edit)?;
        } else {
            db::kv_put(&c, &edit, &db::now_ms().to_string())?;
        }
        c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key=?1", params![key, DRAW_OVER])?;
        let mut pages = self.kept.lock();
        let revision = self.cache_revision.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if let Some(row) = row {
            let kept = pages.remove(key);
            drop(pages);
            drop(c);
            self.edit_kept_playlist(key, kept, row, revision)?;
        } else if let Some(kept) = pages.get_mut(key) {
            kept.at = DRAW_OVER;
        }
        Ok(())
    }

    pub(crate) fn cache_drop(&self, key: &str) -> crate::Result<()> {
        self.db.lock().execute("DELETE FROM cache WHERE server=sid() AND key=?1", [key])?;
        Ok(())
    }

    /// Upgrade older offline pages on first access, without touching their age or a concurrent refresh.
    fn saved_record<T: serde::de::DeserializeOwned + serde::Serialize>(&self, key: &str, max_age: i64, old: impl FnOnce(&[u8]) -> Option<T>) -> Option<(T, u64)> {
        let (body, ts) = self.cached_body(key).ok()??;
        if db::now_ms().saturating_sub(ts) >= max_age {
            return None;
        }
        if !matches!(body.first(), Some(b'{' | b'[')) {
            return Some((nori_pack::from_slice(&body).ok()?, digest(&body)));
        }
        let value = old(&body)?;
        let packed = db::pack(&value).ok()?;
        if let Err(e) = self.db.lock().execute("UPDATE cache SET body=?1 WHERE server=sid() AND key=?2 AND ts=?3 AND body=?4", params![packed, key, ts, body]) {
            crate::alog::info(&format!("could not migrate a saved page: {e}"));
        }
        Some((value, digest(&packed)))
    }

    fn cached_body(&self, key: &str) -> crate::Result<Option<(Vec<u8>, i64)>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT body, ts FROM cache WHERE server=sid() AND key=?1")?;
        Ok(st.query_row([key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// Whether this server lists a provider's items beside its library's (octo-fiesta): it answers an
    /// album or an artist with more than the offline index knows.
    pub(crate) fn adds_provider_items(&self) -> bool {
        self.kv_get(ADDS_PROVIDER_ITEMS).is_some()
    }

    /// Raw saved rows and their digest, before any screen-only marks or pending changes.
    fn saved_page(&self, key: &str) -> Option<(SavedPage<'static>, u64)> {
        #[derive(serde::Deserialize)]
        struct Legacy {
            page: SavedPage<'static>,
        }
        self.saved_record(&format!("{SAVED}{key}"), SAVED_FOR, |body| serde_json::from_slice::<Legacy>(body).ok().map(|old| old.page))
    }

    /// Saves `saved` on disk for kept key `key`, unless a write since `revision` made it stale; the oldest
    /// saved pages beyond [`SAVED_PAGES`], and those older than [`SAVED_FOR`], go.
    fn save_checked(&self, key: &str, saved: &SavedPage<'_>, revision: u64) -> crate::Result<u64> {
        let body = db::pack(saved)?;
        let digest = digest(&body);
        self.cache_put_checked(format!("{SAVED}{key}"), body, Some(revision))?;
        let c = self.db.lock();
        c.prepare_cached(
            "DELETE FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' AND (ts < ?2 OR key NOT IN
             (SELECT key FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' ORDER BY ts DESC LIMIT ?3))",
        )?
        .execute(params![SAVED, db::now_ms() - SAVED_FOR, SAVED_PAGES])?;
        Ok(digest)
    }

    /// A confirmed move or removal already tells the open page its new order. Only
    /// apply it to the exact rows the user saw, preserving the original freshness window.
    pub(crate) fn edit_kept_playlist(&self, key: &str, kept: Option<Kept>, row: nori_remote::wire::PlaylistRow, revision: u64) -> crate::Result<()> {
        // The user can edit yesterday's saved rows before today's first refresh.
        // Keep the confirmed order for the next press, still due for a refresh.
        let mut kept = match kept {
            Some(kept) => kept,
            None => {
                let Some((saved, digest)) = self.saved_page(key) else { return Ok(()) };
                Kept { page: saved.page(), digest, at: DRAW_OVER, version: None }
            }
        };
        let Page::PlaylistPage { v } = &mut kept.page else { return Ok(()) };
        let len = v.songs.len();
        if v.filling || row.from as usize >= len || row.to.is_some_and(|n| n as usize >= len)
            || nori_remote::wire::PlaylistRow::order(v.songs.iter().map(|s| s.id.as_str())) != row.order {
            return Ok(());
        }
        let song = v.songs.remove(row.from as usize);
        if let Some(to) = row.to { v.songs.insert(to as usize, song); }
        *v = crate::providers::hosted::playlist_detail(v.playlist.clone(), std::mem::take(&mut v.songs));
        let page = SavedPage::Playlist { playlist: Cow::Borrowed(&v.playlist), songs: Cow::Borrowed(&v.songs) };
        kept.digest = self.save_checked(key, &page, revision)?;
        self.keep_checked(key.into(), kept, revision);
        Ok(())
    }

    /// Paired pages are kept in memory. An older copy on disk already counts as stale.
    pub(crate) fn recheck_files(&self) {
        if !self.paired_files() { return }
        let mut pages = self.kept.lock();
        if pages.is_empty() { return }
        pages.values_mut().for_each(|p| p.at = 0);
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Drops the provider pages saved on disk and Home's, which were the account's.
    pub(crate) fn saved_drop(&self) -> crate::Result<()> {
        self.cache_evict(SAVED.into())?;
        self.evict_with_home(HOME)
    }

    /// Dropping an account's pages also retires the in-memory shelves and pending requests.
    pub(crate) fn evict_with_home(&self, prefix: &str) -> crate::Result<()> {
        let mut home = self.home.lock();
        *home = None;
        self.cache_evict(prefix.into())
    }

    /// A matching version confirms the existing records. No need to index them all again.
    fn confirm_kept(&self, key: &str, version: u64, revision: u64) -> Option<u64> {
        let settling = self.settling(key);
        let mut pages = self.kept.lock();
        let kept = pages.get_mut(key).filter(|p| p.version == Some(version))?;
        if !settling && revision == self.cache_revision.load(Ordering::Relaxed) {
            kept.at = db::now_ms();
        }
        Some(kept.digest)
    }

    /// [`Client::random_draws_renewed`] for this source. A draw on its way is a new one, so unlike
    /// [`crate::Core::cache_stale`] this leaves `cache_revision`, and the answer is kept.
    fn random_draws_renewed(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let now = db::now_ms();
        if self.draws_renewed_ms.load(Relaxed) >= local_midnight(now, nori_library::library::local_offset_s(now / 1000)) {
            return;
        }
        let prefix = format!("page:albums/{}/", AlbumSort::Random.api());
        let c = self.db.lock();
        if let Err(e) = c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'", params![prefix, DRAW_OVER]) {
            return crate::alog::info(&format!("the random albums stay as drawn: {e}"));
        }
        self.kept.lock().iter_mut().filter(|(k, _)| k.starts_with(&prefix)).for_each(|(_, kept)| kept.at = DRAW_OVER);
        self.draws_renewed_ms.store(now, Relaxed);
    }

    /// Keeps `kept` under `key` unless a write since `revision` made what it shows stale.
    fn keep_checked(&self, key: String, mut kept: Kept, revision: u64) {
        if self.settling(&key) {
            kept.at = 0;
        }
        let mut pages = self.kept.lock();
        if revision == self.cache_revision.load(Ordering::Relaxed) {
            pages.insert(key, kept);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client, Fake};
    use crate::client::NetProfile;
    use crate::transport::FailureKind;
    use std::sync::Arc;

    const GENRES: &str = r#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Rock","songCount":3}]}}}"#;
    const GENRES2: &str = r#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Jazz","songCount":1}]}}}"#;

    #[test]
    fn finishing_a_local_read_cannot_undo_a_like_from_another_device() {
        use crate::client::{Starrable, Write};
        use crate::settings::{SavedServer, ServerKind};
        let (c, _) = setup();
        let dir = nori_testdir::TempDir::new("like-during-list");
        std::fs::write(dir.join("one.flac"), nori_local::testing::flac(440., &["TITLE=One"], None)).unwrap();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        c.core.use_kinds(kinds);
        c.core.configure_profile(SavedServer { id: c.core.id.clone(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() }).unwrap();
        assert_eq!(block(c.sync_library()).unwrap().songs, 1);
        let before = block(c.read_now(Read::Search { query: "One".into(), songs: 1, albums: 0, artists: 0 })).unwrap();
        let Page::Found { v } = &before else { panic!("no catalog") };
        let id = v.songs[0].id.clone();
        block(c.write(Write::Star { kind: Starrable::Song, id: id.clone(), on: true })).unwrap();
        // Another read had left the provider but had not yet reached Client::index.
        c.index(&before, false).unwrap();
        let Page::StarredPage { v } = block(c.read_now(Read::StarredItems)).unwrap() else { panic!("no favorites") };
        assert_eq!(v.songs.iter().map(|s| &s.id).collect::<Vec<_>>(), [&id]);
    }

    #[test]
    fn plugin_favorites_refresh_the_affected_library_list() {
        let (c, fake) = setup();
        c.core.provider.write().kind = crate::settings::ServerKind::Plugin { id: "test".into() };
        let albums = Read::AlbumList { kind: AlbumSort::Newest, size: 20, offset: 0, genre: None };
        fake.answer(r#"{"subsonic-response":{"status":"ok","artists":{"index":[]}}}"#);
        block(c.read_fetch(Read::ArtistIndex, None, None)).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[]}}}"#);
        block(c.read_fetch(albums.clone(), None, None)).unwrap();
        for kind in [Starrable::Song, Starrable::Artist, Starrable::Album] {
            fake.answer(crate::client::tests::OK);
            block(c.write(Write::Star { kind, id: "id".into(), on: true })).unwrap();
            assert_eq!(c.read_stored(Read::ArtistIndex).unwrap().fresh, kind == Starrable::Song);
            assert_eq!(c.read_stored(albums.clone()).unwrap().fresh, kind != Starrable::Album);
        }
    }

    #[test]
    fn a_read_before_a_star_cannot_restore_its_evicted_cache() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        use crate::client::{Starrable, Write};
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        *fake.pends.lock() = true;
        let mut old = std::pin::pin!(c.read_fetch(Read::StarredItems, None, None));
        assert!(matches!(old.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Pending));
        fake.answer(crate::client::tests::OK);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","starred2":{}}}"#);
        block(old).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"s"}]}}}"#);
        let page = block(c.cached_or_fetched(Read::StarredItems)).unwrap().unwrap();
        assert_eq!(page.songs().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s"]);
    }

    #[test]
    fn a_navidrome_answer_says_transcodes_start_where_asked() {
        let (c, fake) = setup();
        assert!(!c.core.starts_transcodes());
        fake.answer(r#"{"subsonic-response":{"status":"ok","type":"gonic","genres":{"genre":[]}}}"#);
        block(c.read_fetch(Read::GenreList, None, None)).unwrap();
        assert!(!c.core.starts_transcodes(), "another server: transcodes are read from their start");
        fake.answer(r#"{"subsonic-response":{"status":"ok","type":"navidrome","genres":{"genre":[]}}}"#);
        block(c.read_fetch(Read::GenreList, None, None)).unwrap();
        assert!(c.core.starts_transcodes());
    }

    fn genres(p: &Option<Page>) -> String {
        match p {
            Some(Page::Genres { v }) => v.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(","),
            other => panic!("{other:?}"),
        }
    }

    fn setup() -> (Arc<Client>, Arc<Fake>) {
        client(NetProfile { url: "h".into(), music_folder_ids: vec!["7".into()], ..Default::default() })
    }

    /// The page kept for a read whose window is a few minutes (`BROWSE`), fresh within a day: one kept
    /// during a test is fresh however slow the machine, one made stale is not. Genres keep their own
    /// window, an hour, longer than any test runs.
    fn stored(c: &Client, read: Read) -> Stored {
        c.read_stored_within(read, DAY).unwrap()
    }

    #[test]
    fn a_random_draws_day_is_the_local_one() {
        // 01:30 UTC on day 10: 03:30 two hours ahead, 20:30 on day 9 five hours behind.
        let now = 10 * DAY + 90 * MINUTE;
        assert_eq!(local_midnight(now, 2 * 3600), 10 * DAY - 2 * HOUR);
        assert_eq!(local_midnight(now, -5 * 3600), 9 * DAY + 5 * HOUR);
    }

    /// A write that makes every album list stale neither ends the draw shown nor revives one that is over.
    #[test]
    fn a_write_leaves_random_draws_as_they_are() {
        let (c, fake) = setup();
        let random = Read::AlbumList { kind: AlbumSort::Random, size: 20, offset: 0, genre: None };
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"a","name":"A"}]}}}"#);
        c.random_draws_renewed();
        block(c.read_fetch(random.clone(), None, None)).unwrap();
        c.core.cache_stale("page:albums/").unwrap();
        c.random_draws_renewed();
        assert!(c.read_stored(random.clone()).unwrap().fresh);
        c.core.draws_renewed_ms.fetch_sub(DAY, Ordering::Relaxed);
        c.random_draws_renewed();
        c.core.cache_stale("page:albums/").unwrap();
        let over = c.read_stored(random).unwrap();
        assert!(over.page.is_some() && !over.fresh);
    }

    /// A heart marks every page it may show on, most of them stale since an earlier one: those rows are not updated again.
    #[test]
    fn pages_already_stale_are_not_written_again() {
        let (c, _) = setup();
        for key in ["page:album/a", "page:album/b", "page:album/over"] {
            c.core.cache_put(key.into(), b"{}".to_vec()).unwrap();
        }
        c.core.cache_over("page:album/over").unwrap();
        let writes = || c.core.db.lock().total_changes();
        let ts = |key: &str| c.core.db.lock().query_row("SELECT ts FROM cache WHERE key = ?1", [key], |r| r.get::<_, i64>(0)).unwrap();
        c.core.cache_stale("page:album/").unwrap();
        assert_eq!(["page:album/a", "page:album/b", "page:album/over"].map(ts), [0, 0, DRAW_OVER]);
        let before = writes();
        c.core.cache_stale("page:album/").unwrap();
        assert_eq!(writes() - before, 0, "nothing written again");
        c.core.cache_put("page:album/b".into(), b"{}".to_vec()).unwrap();
        assert!(ts("page:album/b") > 0);
        c.core.cache_stale("page:album/").unwrap();
        assert_eq!(["page:album/a", "page:album/b", "page:album/over"].map(ts), [0, 0, DRAW_OVER]);
    }

    #[test]
    fn freshness() {
        let (c, fake) = setup();
        let s = c.read_stored(Read::GenreList).unwrap();
        assert!(s.page.is_none() && s.digest.is_none() && !s.fresh);
        fake.answer(GENRES);
        assert_eq!(genres(&block(c.read_fetch(Read::GenreList, s.digest, None)).unwrap()), "Rock");

        let s = c.read_stored(Read::GenreList).unwrap();
        assert_eq!(genres(&s.page), "Rock");
        assert!(s.fresh);
        assert_eq!(fake.asked().len(), 1);

        // Unchanged answer returns none and refreshes.
        let (c, fake) = setup();
        c.core.cache_put("page:genres".into(), GENRES.into()).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        let s = c.read_stored(Read::GenreList).unwrap();
        assert!(s.page.is_some() && !s.fresh);
        fake.answer(GENRES);
        assert!(block(c.read_fetch(Read::GenreList, s.digest, None)).unwrap().is_none());
        assert!(c.read_stored(Read::GenreList).unwrap().fresh);

        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(GENRES2);
        assert_eq!(genres(&block(c.read_fetch(Read::GenreList, s.digest, None)).unwrap()), "Jazz");

        // Deleted page is dropped.
        let (c, fake) = setup();
        let read = || Read::AlbumById { id: "al-1".into() };
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al-1","name":"A","song":[{"id":"s1","title":"t"}]}}}"#);
        block(c.read_fetch(read(), None, None)).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"not found"}}}"#);
        let mut shown = 0;
        assert!(matches!(block(c.read_each(read(), |_| shown += 1)), Err(crate::transport::NetError::Api { code: 70, .. })));
        assert_eq!(shown, 1, "the cached page, before the server said");
        assert!(c.read_stored(read()).unwrap().page.is_none());
        // Offline, the cached page stands.
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al-1","name":"A","song":[]}}}"#);
        block(c.read_fetch(read(), None, None)).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.fail(FailureKind::Connect);
        assert!(block(c.read_each(read(), |_| {})).is_ok());

        // An unreadable answer cannot stand in for the server.
        let (c, _) = setup();
        c.core.cache_put("page:genres".into(), b"garbage".to_vec()).unwrap();
        let s = c.read_stored(Read::GenreList).unwrap();
        assert!(s.page.is_none() && s.digest.is_none() && !s.fresh);
    }

    #[test]
    fn incomplete_replies_keep_an_artists_songs_playable() {
        let (c, fake) = setup();
        let play = || block(c.artist_songs_of("ar".into())).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>();
        // The album has no track count, so playing the artist checks both pages.
        fake.answer(r#"{"subsonic-response":{"status":"ok","artist":{"id":"ar","name":"A","album":[{"id":"al","name":"B","artistId":"ar"}]}}}"#);
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"B","artistId":"ar","song":[{"id":"s","title":"One","albumId":"al"}]}}}"#);
        assert_eq!(play(), ["s"]);

        c.core.cache_stale("page:").unwrap();
        fake.answer(crate::client::tests::OK);
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{}}}"#);
        assert_eq!(play(), ["s"], "the last usable artist and album pages");
        for read in [Read::ArtistById { id: "ar".into() }, Read::AlbumById { id: "al".into() }] {
            let stored = c.read_stored(read).unwrap();
            assert!(stored.page.is_some() && !stored.fresh, "still available and due for a retry");
        }

        // An earlier version could already have saved a status-only answer.
        c.core.cache_put("page:artist/ar".into(), crate::client::tests::OK.into()).unwrap();
        fake.fail(FailureKind::Connect);
        fake.fail(FailureKind::Connect);
        assert_eq!(play(), ["s"], "the indexed artist still opens offline");

        fake.answer(r#"{"subsonic-response":{"status":"ok","artist":{"id":"ar","name":"A","album":[]}}}"#);
        assert!(play().is_empty(), "a real artist with no releases replaces the old page");
    }

    /// A profile pointed at another server or user keeps nothing of the old one's: its pages, Home, mixes
    /// and this session's hearts go with its library.
    #[test]
    fn another_server_keeps_nothing_of_the_last() {
        use crate::mixes::board::{MixLookup, FAVOURITES_MIX};
        let (c, fake) = setup();
        let config = |url: &str| crate::ServerConfig { url: url.into(), user: "u".into(), password: "p".into(), ..Default::default() };
        fake.answer(GENRES);
        block(c.cached_or_fetched(Read::GenreList)).unwrap();
        block(c.cached_or_fetched(Read::HomeFeed)).unwrap();
        c.core.mix_favourites(vec![Song { id: "s1".into(), ..Default::default() }]);
        c.core.stars.lock().insert(Starrable::Song, "s1".into(), true);
        c.core.configure(config("h")).unwrap();
        assert!(!c.core.kept.lock().is_empty() && c.core.home.lock().is_some(), "the same server keeps it all");
        c.core.configure(config("http://other")).unwrap();
        assert!(c.read_stored(Read::GenreList).unwrap().page.is_none());
        assert!(c.core.kept.lock().is_empty() && c.core.home.lock().is_none());
        assert_eq!(c.core.mix_page(FAVOURITES_MIX.into()), MixLookup::NotDrawn);
        assert!(!c.core.stars.lock().starred(Starrable::Song, "s1", false));
    }

    #[test]
    fn uncached_reads() {
        let (c, fake) = setup();
        let song = |ext: bool| format!(r#"{{"id":"s{ext}","title":"t","isExternal":{ext}}}"#);
        let album = |ext: bool| format!(r#"{{"id":"a{ext}","name":"A","isExternal":{ext}}}"#);
        // Each read, its answer around ITEM, and whether the item is a song.
        let pages = [
            (Read::AlbumById { id: "x".into() }, r#""album":{"id":"al","name":"A","song":[ITEM]}"#, true),
            (Read::AlbumById { id: "y".into() }, r#""album":ITEM"#, false),
            (Read::ArtistById { id: "x".into() }, r#""artist":{"id":"ar","name":"A","album":[ITEM]}"#, false),
            (Read::PlaylistById { id: "p".into() }, r#""playlist":{"id":"p","name":"P","entry":[ITEM]}"#, true),
            (Read::TopSongs { name: "x".into(), id: None }, r#""topSongs":{"song":[ITEM]}"#, true),
            (Read::AlbumList { kind: crate::browse::AlbumSort::Newest, size: 5, offset: 0, genre: None }, r#""albumList2":{"album":[ITEM]}"#, false),
        ];
        for (read, answer, songs) in pages {
            for provider in [true, false] {
                let item = if songs { song(provider) } else { album(provider) };
                fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok",{}}}}}"#, answer.replace("ITEM", &item)));
                block(c.read_fetch(read.clone(), None, None)).unwrap();
                let s = stored(&c, read.clone());
                assert!(s.page.is_some() && s.fresh != provider, "{read:?}, a provider item: {provider}");
            }
        }

        // A random draw is kept as first shown until a refresh drops it, and by year is this year.
        let (c, fake) = setup();
        let random = Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: 5, offset: 0, genre: Some("Rock".into()) };
        let list = r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"a","name":"A"}]}}}"#;
        fake.answer(list);
        assert!(block(c.read_fetch(random.clone(), None, None)).unwrap().is_some());
        assert!(c.read_stored(random.clone()).unwrap().fresh);
        let (key, window) = kept_as(&random).unwrap();
        assert_eq!(window, i64::MAX, "{key}: never stale by age");
        assert!(crate::browse::home_refresh_drops().iter().any(|d| key.starts_with(d.as_str())), "{key}: dropped by a refresh");
        assert!(fake.asked()[0].ends_with("&type=random&size=5&offset=0&genre=Rock&musicFolderId=7"));

        fake.answer(list);
        let before = this_year();
        block(c.read_fetch(Read::AlbumList { kind: crate::browse::AlbumSort::ByYear, size: 50, offset: 0, genre: None }, None, None)).unwrap();
        let after = this_year();
        let asked_for = |year: i32| fake.asked()[1].ends_with(&format!("&type=byYear&fromYear={year}&toYear=0&size=50&offset=0&musicFolderId=7"));
        assert!(asked_for(before) || asked_for(after), "the year as the request was made: {}", fake.asked()[1]);

        // One page of new releases is kept, not one a day: the last stands past midnight, offline too.
        let (key, _) = kept_as(&Read::AlbumList { kind: crate::browse::AlbumSort::NewReleases, size: 20, offset: 0, genre: None }).unwrap();
        assert_eq!(key, "page:albums/newReleases/20/0");

        // A page of every song, as a profile without the offline index lists them.
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"s9","title":"t"}]}}}"#);
        let page = block(c.read_now(Read::SongPage { offset: 100, count: 50 })).unwrap();
        assert!(matches!(page, Page::Found { v } if v.songs.iter().map(|s| s.id.as_str()).eq(["s9"])));
        assert!(fake.asked()[2].ends_with("&query=&songCount=50&songOffset=100&albumCount=0&artistCount=0&musicFolderId=7"), "{}", fake.asked()[2]);
    }

    #[test]
    fn a_guest_lists_the_servers_songs_and_an_account_its_index() {
        let (c, fake) = setup();
        c.core.configure(crate::ServerConfig { url: "h".into(), api_key: Some(nori_remote::guest_key("k")), ..Default::default() }).unwrap();
        assert!(c.core.rules().asks);
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"s9","title":"t"}]}}}"#);
        let page = block(c.songs_listed("title".into(), false, false, 0, 0, 0)).unwrap();
        assert!(page.exhausted && page.songs.iter().map(|s| s.id.as_str()).eq(["s9"]));
        assert!(fake.asked()[0].contains("search3?") && fake.asked()[0].contains("&query=&songCount="), "{}", fake.asked()[0]);

        c.core.configure(crate::ServerConfig { url: "h".into(), user: "ann".into(), password: "pw".into(), ..Default::default() }).unwrap();
        assert!(!c.core.rules().asks);
        assert!(block(c.songs_listed("title".into(), false, false, 0, 0, 0)).unwrap().songs.is_empty(), "nothing indexed");
        assert_eq!(fake.asked().len(), 1, "the index, not the server");
    }

    #[test]
    fn saved_pages_upgrade_once_without_changing_age_or_overwriting_a_refresh() {
        let (c, _) = setup();
        let read = Read::PlaylistById { id: "p".into() };
        let key = "page:playlist/p";
        let saved = format!("{SAVED}{key}");
        let legacy = br#"{"digest":4,"page":{"Playlist":{"playlist":{"id":"p"},"songs":[{"id":"s","source":"a"},{"id":"s","source":"b"}]}}}"#;
        c.core.cache_put(saved.clone(), legacy.to_vec()).unwrap();
        let (_, before) = c.core.cached_body(&saved).unwrap().unwrap();
        let Stored { page: Some(Page::PlaylistPage { v }), digest: got, fresh } = c.saved(&read, key) else { panic!("missing playlist") };
        assert!(!fresh);
        assert_eq!(v.songs.iter().map(|s| s.source.as_deref()).collect::<Vec<_>>(), [Some("a"), Some("b")]);
        let (bytes, after) = c.core.cached_body(&saved).unwrap().unwrap();
        assert_eq!(before, after);
        assert_ne!(bytes, legacy);
        assert_eq!(got, Some(digest(&bytes)));
        assert_eq!(c.saved(&read, key).digest, got);
        c.core.cache_put(saved.clone(), b"{".to_vec()).unwrap();
        assert!(c.saved(&read, key).page.is_none());
        assert_eq!(c.core.cache_get(saved).unwrap().unwrap(), b"{");

        let home = "home:old";
        c.core.cache_put(home.into(), br#"[{"title":"old"}]"#.to_vec()).unwrap();
        let fresh = db::pack(&[FeedShelf { title: "new".into(), ..Default::default() }]).unwrap();
        let (old, _) = c.core.saved_record::<Vec<FeedShelf>>(home, i64::MAX, |v| {
            c.core.cache_put(home.into(), fresh.clone()).unwrap();
            serde_json::from_slice(v).ok()
        }).unwrap();
        assert_eq!(old[0].title, "old");
        assert_eq!(c.core.cache_get(home.into()).unwrap().unwrap(), fresh);
    }

    /// Saved provider pages keep only the latest few, and one too old shows no more.
    #[test]
    fn saved_pages_are_held_to_a_count_and_an_age() {
        let (c, _) = setup();
        let revision = c.core.cache_revision.load(Ordering::Relaxed);
        let page = SavedPage::About(Cow::Owned(ArtistInfo::default()));
        for i in 0..SAVED_PAGES + 5 {
            c.core.save_checked(&format!("page:about/{i}"), &page, revision).unwrap();
        }
        let count = |c: &Client| -> u32 { c.core.db.lock().query_row("SELECT count(*) FROM cache WHERE key >= 'saved:' AND key < 'saved;'", [], |r| r.get(0)).unwrap() };
        assert_eq!(count(&c), SAVED_PAGES);
        let read = Read::ArtistAbout { id: "x".into() };
        let key = format!("page:about/{}", SAVED_PAGES + 4);
        assert_eq!(c.saved(&read, &key).digest, Some(digest(&db::pack(&page).unwrap())), "the latest stays");
        c.core.db.lock().execute("UPDATE cache SET ts = ?1 WHERE key = ?2", rusqlite::params![db::now_ms() - SAVED_FOR, format!("{SAVED}{key}")]).unwrap();
        assert!(c.saved(&read, &key).page.is_none(), "too old to show");
        c.core.save_checked("page:about/new", &page, revision).unwrap();
        assert_eq!(count(&c), SAVED_PAGES, "the old one went with the next save");
        c.core.cache_stale("page:").unwrap();
        c.core.save_checked("page:about/late", &page, revision).unwrap();
        assert!(c.saved(&read, "page:about/late").page.is_none(), "a write since the read began: not saved");
    }

    #[test]
    fn keys_hold_params_and_folder() {
        let (c, fake) = setup();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[]}}}"#);
        block(c.read_fetch(Read::AlbumList { kind: crate::browse::AlbumSort::Starred, size: 20, offset: 0, genre: None }, None, None)).unwrap();
        assert!(c.core.cache_get("page:albums/starred/20/0&musicFolderId=7".into()).unwrap().is_some());
        assert!(fake.asked()[0].ends_with("&type=starred&size=20&offset=0&musicFolderId=7"));
        fake.answer(r#"{"subsonic-response":{"status":"ok","lyricsList":{}}}"#);
        block(c.read_fetch(Read::LyricsBySong { song_id: "s 1".into() }, None, None)).unwrap();
        assert!(c.core.cache_get("page:lyrics/s 1".into()).unwrap().is_some());
    }

    #[test]
    fn favourites_apply_session_stars() {
        let (c, fake) = setup();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"fa-1","name":"A"},{"id":"fa-2","name":"B"}]}}}"#);
        block(c.read_fetch(Read::AlbumList { kind: crate::browse::AlbumSort::Starred, size: 20, offset: 0, genre: None }, None, None)).unwrap();
        c.core.stars.lock().insert(crate::client::Starrable::Album, "fa-2".into(), false);
        match c.read_stored(Read::FavouriteAlbums { size: 20 }).unwrap().page {
            Some(Page::Albums { v }) => assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["fa-1"]),
            other => panic!("{other:?}"),
        }
        match c.read_stored(Read::AlbumList { kind: crate::browse::AlbumSort::Starred, size: 20, offset: 0, genre: None }).unwrap().page {
            Some(Page::Albums { v }) => assert_eq!(v.len(), 2, "plain AlbumList is not overlaid"),
            other => panic!("{other:?}"),
        }
    }

    /// A heart shows in the favourites at once, while the server's answer does not list it yet.
    #[test]
    fn a_heart_shows_in_the_favourites_before_the_server_lists_it() {
        let (c, fake) = setup();
        c.core.session.register(vec![Song { id: "s2".into(), title: "Two".into(), ..Default::default() }]);
        fake.answer(crate::client::tests::OK);
        block(c.star(crate::client::Starrable::Song, "s2".into(), true, Arc::new(crate::providers::harness::Marked))).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"s1","title":"One"}]}}}"#);
        let Some(Page::StarredPage { v }) = block(c.cached_or_fetched(Read::StarredItems)).unwrap() else { panic!() };
        assert_eq!(v.songs.iter().map(|s| (s.id.as_str(), s.starred)).collect::<Vec<_>>(), [("s2", true), ("s1", true)], "a song the favourites list is starred, whatever its record says");
    }

    /// A plugin's library lists are its favorites (YouTube Music's subscriptions and saved releases),
    /// which YouTube lists seconds after the change: a heart shows there at once, and an unstarred item
    /// leaves at once. A Subsonic server's lists are its whole library, whatever is starred.
    #[test]
    fn a_plugins_library_lists_follow_hearts_before_the_source_lists_them() {
        let (c, fake) = setup();
        c.core.provider.write().kind = crate::settings::ServerKind::Plugin { id: "test".into() };
        // The pages pressed on: their records are known.
        fake.answer(r#"{"subsonic-response":{"status":"ok","artist":{"id":"ar-new","name":"New","album":[]}}}"#);
        block(c.read_fetch(Read::ArtistById { id: "ar-new".into() }, None, None)).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al-new","name":"New","song":[]}}}"#);
        block(c.read_fetch(Read::AlbumById { id: "al-new".into() }, None, None)).unwrap();
        let albums = Read::AlbumList { kind: AlbumSort::Newest, size: 20, offset: 0, genre: None };
        let press = |kind, id: &str, on| {
            fake.answer(crate::client::tests::OK);
            block(c.star(kind, id.into(), on, Arc::new(crate::providers::harness::Marked))).unwrap();
        };
        press(Starrable::Artist, "ar-new", true);
        press(Starrable::Artist, "ar-1", false);
        press(Starrable::Album, "al-new", true);
        press(Starrable::Album, "al-1", false);
        // The source has not changed its lists yet.
        let artists_then = r#"{"subsonic-response":{"status":"ok","artists":{"index":[{"name":"A","artist":[{"id":"ar-1","name":"Old"},{"id":"ar-2","name":"Kept"}]}]}}}"#;
        let albums_then = r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al-1","name":"Old"},{"id":"al-2","name":"Kept"}]}}}"#;
        let starred_then = r#"{"subsonic-response":{"status":"ok","starred2":{"artist":[{"id":"ar-1","name":"Old"}],"album":[{"id":"al-1","name":"Old"}]}}}"#;
        fake.answer(artists_then);
        let Some(Page::Artists { v }) = block(c.cached_or_fetched(Read::ArtistIndex)).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|a| (a.id.as_str(), a.name.as_str(), a.starred)).collect::<Vec<_>>(), [("ar-new", "New", true), ("ar-2", "Kept", false)]);
        fake.answer(albums_then);
        let Some(Page::Albums { v }) = block(c.cached_or_fetched(albums.clone())).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|a| (a.id.as_str(), a.starred)).collect::<Vec<_>>(), [("al-new", true), ("al-2", false)]);
        fake.answer(starred_then);
        let Some(Page::StarredPage { v }) = block(c.cached_or_fetched(Read::StarredItems)).unwrap() else { panic!() };
        assert_eq!(v.artists.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["ar-new"]);
        assert_eq!(v.albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["al-new"]);
        // Once the source lists the change, each item is there once.
        fake.answer(r#"{"subsonic-response":{"status":"ok","artists":{"index":[{"name":"A","artist":[{"id":"ar-2","name":"Kept"},{"id":"ar-new","name":"New"}]}]}}}"#);
        let Page::Artists { v } = block(c.read_now_own(Read::ArtistIndex)).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["ar-2", "ar-new"]);
        // A later page of a plugin's list (always empty) gains nothing.
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[]}}}"#);
        let Page::Albums { v } = block(c.read_now_own(Read::AlbumList { kind: AlbumSort::Newest, size: 20, offset: 20, genre: None })).unwrap() else { panic!() };
        assert!(v.is_empty());

        c.core.provider.write().kind = crate::settings::ServerKind::Subsonic;
        fake.answer(artists_then);
        let Page::Artists { v } = block(c.read_now_own(Read::ArtistIndex)).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["ar-1", "ar-2"], "a server's library keeps what is unstarred");
    }

    /// A heart on an artist nothing here has read yet (one starred on another device) reads its record,
    /// so the list shows it at once; a list read while the source catches up is asked again on the next
    /// read, even after a restart, until it settles.
    #[test]
    fn a_plugins_list_read_before_the_source_settles_is_asked_again() {
        let (c, fake) = setup();
        c.core.provider.write().kind = crate::settings::ServerKind::Plugin { id: "test".into() };
        fake.answer(crate::client::tests::OK);
        fake.answer(r#"{"subsonic-response":{"status":"ok","artist":{"id":"ar-new","name":"New","album":[]}}}"#);
        block(c.star(Starrable::Artist, "ar-new".into(), true, Arc::new(crate::providers::harness::Marked))).unwrap();
        let old = r#"{"subsonic-response":{"status":"ok","artists":{"index":[{"name":"A","artist":[{"id":"ar-2","name":"Kept"}]}]}}}"#;
        fake.answer(old);
        let Some(Page::Artists { v }) = block(c.cached_or_fetched(Read::ArtistIndex)).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["ar-new", "ar-2"]);
        assert!(!c.read_stored(Read::ArtistIndex).unwrap().fresh, "read while settling: asked again");
        let albums = Read::AlbumList { kind: AlbumSort::Newest, size: 20, offset: 0, genre: None };
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[]}}}"#);
        block(c.read_fetch(albums.clone(), None, None)).unwrap();
        assert!(c.read_stored(albums).unwrap().fresh, "an artist's heart leaves the albums settled");
        // Settled (the deadline is kept in the database, so a restart within it reads again too).
        assert!(c.core.settling("page:artists"));
        db::kv_put(&c.core.db.lock(), "settle:page:artists", "0").unwrap();
        fake.answer(old);
        block(c.read_fetch(Read::ArtistIndex, None, None)).unwrap();
        assert!(c.read_stored(Read::ArtistIndex).unwrap().fresh);
    }

    /// A heart queued offline leaves the favourites and the album's page readable offline, stale: the
    /// server is asked for them once it answers.
    #[test]
    fn an_offline_heart_keeps_its_pages_readable() {
        let (c, fake) = setup();
        fake.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"s1","title":"One"}]}}}"#);
        block(c.read_fetch(Read::StarredItems, None, None)).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al1","name":"A","song":[{"id":"s2","title":"Two"}]}}}"#);
        block(c.read_fetch(Read::AlbumById { id: "al1".into() }, None, None)).unwrap();
        fake.fail(FailureKind::Connect);
        block(c.star(crate::client::Starrable::Song, "s2".into(), true, Arc::new(crate::providers::harness::Marked))).unwrap();
        assert!(c.core.pending_any().unwrap(), "queued");
        for read in [Read::StarredItems, Read::AlbumById { id: "al1".into() }] {
            let stored = c.read_stored(read.clone()).unwrap();
            assert!(stored.page.is_some() && !stored.fresh, "{read:?}");
            assert!(block(c.cached_or_fetched(read.clone())).unwrap().is_some(), "{read:?} offline");
        }
    }

    /// A server has no home feed: Home is the empty feed, and nothing is asked.
    #[test]
    fn a_server_is_not_asked_for_a_feed() {
        let (c, fake) = setup();
        assert!(matches!(block(c.cached_or_fetched(Read::HomeFeed)), Ok(Some(Page::Feed { v })) if v.is_empty()));
        assert!(fake.asked().is_empty());
    }

    #[test]
    fn failures_reach_the_caller() {
        let (c, fake) = setup();
        fake.fail(FailureKind::Connect);
        assert!(block(c.read_fetch(Read::GenreList, None, None)).is_err());
        fake.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"1","title":"t"}}}"#);
        match block(c.read_now(Read::SongById { id: "1".into() })).unwrap() {
            Page::OneSong { v } => assert_eq!(v.unwrap().title, "t"),
            other => panic!("{other:?}"),
        }
    }
}
