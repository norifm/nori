//! The library's pages as the clients read them, each on a thread of its own: the stored copy first,
//! then the server's when it differs. Home's shelves come in the core's order (`browse::home_shelves`),
//! all that is stored at once (`home::home_kept`), then the server's answers.

use nori_core::browse::{home_shelves, AlbumOrder, FilterFacet, LibraryFilter, LibrarySort};
pub use nori_core::home::ShelfItems;
use nori_core::home::{home_woven, shelf_items, shelf_read, HomePlace, HomeRowRead};
use nori_core::cache_policy::{Page, Read};
use nori_core::browse::{decade_scope, genre_scope, Decade, GenreTile, ScopeSummary, HistoryAfter, HistoryPage, ServerHistory, StatsPage, StatsPeriod, StatsSource};
use nori_core::library::{DownloadedLibrary, QueueOffer};
use nori_core::transfers::DownloadSections;
use nori_core::mixes::board::{MixLookup, MixSheet, MixTile};
use nori_core::settings::HomeRow;
use nori_core::sketch::Reading;
use nori_core::transport::{block_on, NetError};
use nori_core::overview::LibraryShelf;
use nori_core::{Album, AlbumDetail, Artist, ArtistDetail, CoreError, Directory, FeedShelf, Playlist, PlaylistDetail, Song, Starred};

use crate::session::{read_pages_in, Handle};

/// A page a client reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageAsk {
    /// The albums in `sort`'s order, a page from `offset` (more follow while pages come full); with
    /// `favorites`, the starred ones only, all on one page (`browse::next_album_page`). A non-empty `filter`
    /// queries the offline index (`Core::albums_filtered`).
    Albums { order: AlbumOrder, offset: u32, favorites: bool, filter: LibraryFilter },
    Artists,
    Playlists,
    /// What the account has starred.
    Favorites,
    /// The Library's All page: a shelf per section in the chosen order, shuffled by `seed` (one per
    /// opening) for Random (`Core::library_overview`).
    LibraryShelves { sort: LibrarySort, reversed: bool, seed: u64 },
    /// The songs list in order `sort` (a `browse::song_sorts` name), turned around when `reversed`, only the
    /// favorites with `favorites`, narrowed by `filter`, a page from `offset` (`Client::songs_listed_filtered`).
    Songs { sort: String, reversed: bool, favorites: bool, offset: u32, filter: LibraryFilter },
    /// The metadata values present in the offline index for filtering Albums (`albums`) or Songs (`!albums`).
    LibraryFacets { albums: bool },
    /// What the Filter of a genre's or a decade's page offers: the metadata of its items in `scope`
    /// (`Core::library_facets_in`), the genre it is locked to aside.
    ScopeFacets { albums: bool, scope: LibraryFilter },
    /// The artists of a genre's or a decade's page, for its Artists view (`Core::artists_in`): ordered by
    /// the client as the Library's Artists list (`Core::artists_in_order`).
    ScopeArtists(LibraryFilter),
    /// The genres with songs (`Core::genres_listed`).
    Genres,
    /// A genre's songs, by name.
    Genre(String),
    /// What an empty search offers to browse: the biggest genres and the decades, from the offline index.
    Browse,
    /// The decades with songs (`Core::browse_decades`).
    Decades,
    /// A decade's songs, by its first year (`Core::decade_songs`).
    Decade(u32),
    /// The top-level music folders (`Read::FolderIndex`).
    Folders,
    /// One folder's subfolders and songs, by id, in the source it comes from (`Read::FolderById`).
    Folder(String, Option<String>),
    /// The radio stations of the profile's sources (`Read::RadioList`).
    Stations,
    /// The listening history, a page from `after` (None: the newest).
    History(Option<HistoryAfter>),
    /// The listening stats of `source`'s plays in `period`; with `sync`, the server account's new plays are
    /// asked for first (`Client::server_history_sync`).
    Stats { period: StatsPeriod, source: StatsSource, sync: bool },
    /// What is downloaded, and what is on its way.
    Downloads,
    /// What is on its way, read again as the downloads go on, after the page read what is downloaded when
    /// `finished` songs of this session were done: what is downloaded is read again only once more are.
    DownloadProgress { finished: usize },
    /// An album or artist by id, in the source it comes from (its `source`).
    Album(String, Option<String>),
    DownloadedAlbum(String, Option<String>),
    DownloadedArtist { id: String, name: String, source: Option<String> },
    DownloadedPlaylist { id: String, source: Option<String>, mixed: bool },
    Artist(String, Option<String>),
    /// An artist page's about part (`pages::ArtistAbout`), asked before its page: a provider answers
    /// both from one read of the artist.
    ArtistAbout(String, Option<String>),
    /// A playlist by id, where it is kept.
    Playlist(String, crate::PlaylistAt),
    Mix(String),
    /// A Home row in full ("see all"): its page from `offset` (`browse::home_row_page`).
    HomeRow { row: HomeRow, offset: u32 },
}

impl PageAsk {
    /// The page as a crash's journal says it ([`nori_core::alog::CrashEvent::PageShown`]): its kind, and
    /// the opaque id of what it shows; never a filter's words or a name.
    pub fn shown(&self) -> String {
        match self {
            PageAsk::Album(id, _) | PageAsk::DownloadedAlbum(id, _) => format!("Album {id}"),
            PageAsk::Artist(id, _) | PageAsk::ArtistAbout(id, _) | PageAsk::DownloadedArtist { id, .. } => format!("Artist {id}"),
            PageAsk::Playlist(id, _) | PageAsk::DownloadedPlaylist { id, .. } => format!("Playlist {id}"),
            PageAsk::Mix(id) => format!("Mix {id}"),
            PageAsk::Decade(start) => format!("Decade {start}"),
            PageAsk::Folder(id, _) => format!("Folder {id}"),
            PageAsk::HomeRow { row, .. } => format!("HomeRow {row:?}"),
            // The variant's name alone (a list's filter may hold typed words).
            other => format!("{other:?}").split([' ', '(', '{']).next().unwrap_or_default().to_string(),
        }
    }

    /// The page this read fills while nothing of it shows yet, for its placeholders (`sketch`): none for
    /// a list's later pages, nor for a read that adds to a page already shown.
    pub fn reading(&self) -> Option<Reading> {
        Some(match self {
            PageAsk::Albums { offset: 0, .. } | PageAsk::HomeRow { offset: 0, .. } => Reading::Albums,
            PageAsk::Songs { offset: 0, .. } | PageAsk::Genre(_) | PageAsk::Decade(_) | PageAsk::Folder(..) => Reading::Songs,
            PageAsk::Artists => Reading::Artists,
            PageAsk::Playlists => Reading::Playlists,
            PageAsk::Favorites => Reading::Favorites,
            PageAsk::Genres | PageAsk::Folders | PageAsk::Stations => Reading::Genres,
            PageAsk::Album(..) | PageAsk::DownloadedAlbum(..) => Reading::Album,
            PageAsk::Artist(..) | PageAsk::DownloadedArtist { .. } => Reading::Artist,
            PageAsk::Playlist(..) | PageAsk::DownloadedPlaylist { .. } => Reading::Playlist,
            PageAsk::Mix(_) => Reading::Mix,
            _ => return None,
        })
    }
}

/// What a page read brings.
pub enum PageGot {
    Albums(Vec<Album>),
    Artists(Vec<Artist>),
    Playlists(Vec<Playlist>),
    Favorites(Box<Starred>),
    LibraryShelves(Vec<LibraryShelf>),
    Songs { songs: Vec<Song>, exhausted: bool },
    LibraryFacets(Vec<FilterFacet>),
    Genres(Vec<GenreTile>),
    /// A genre's songs, for Play and its Songs view without an index, and what its lists hold
    /// (`Core::scope_summary`; None without an index), its picture the summary's covers.
    Genre { songs: Vec<Song>, summary: Option<ScopeSummary> },
    /// The biggest genres (`search_genres_shown` of them) and the decades.
    Browse { genres: Vec<GenreTile>, decades: Vec<Decade> },
    Decades(Vec<Decade>),
    /// A decade's songs and what its lists hold, as a genre's.
    Decade { songs: Vec<Song>, summary: Option<ScopeSummary> },
    /// Top-level music folders.
    Folders(Vec<Artist>),
    /// One folder's subfolders and songs.
    Folder(Box<Directory>),
    Stations(Vec<nori_core::RadioStation>),
    History(HistoryPage),
    /// The stats, and how the server account's plays stood when asked for (with `sync`).
    Stats { page: Box<StatsPage>, server: Option<ServerHistory> },
    Downloads(Box<Downloads>),
    /// What is on its way, no more done than when what is downloaded was read.
    DownloadProgress(Box<DownloadSections>),
    Album(Box<AlbumDetail>),
    Artist(Box<ArtistDetail>),
    ArtistAbout(Box<nori_core::pages::ArtistAbout>),
    Playlist(Box<PlaylistDetail>),
    Mix(Box<MixSheet>),
}

/// The Downloads page: the songs on their way, by section, and what is kept.
pub struct Downloads {
    pub sections: DownloadSections,
    pub stored: DownloadedLibrary,
}

/// Why a page has nothing to show.
#[derive(Debug)]
pub enum PageFailed {
    /// The server answered with nothing for it.
    Nothing,
    Net(NetError),
    /// The album is not downloaded any more.
    NotDownloaded,
    Stored(CoreError),
    /// The mix has no songs yet.
    EmptyMix,
}

impl From<NetError> for PageFailed {
    fn from(error: NetError) -> Self {
        Self::Net(error)
    }
}

impl From<CoreError> for PageFailed {
    fn from(error: CoreError) -> Self {
        Self::Stored(error)
    }
}

/// Albums asked for a page of the album list.
pub const ALBUM_PAGE: u32 = 500;

/// What Home shows, as it comes.
pub enum HomePart {
    /// "For you": the favourites' tile, then the mixes; empty without an account and on a source's
    /// own Home. Sent first, and again
    /// once the mixes are drawn, when they changed.
    Mixes(Vec<MixTile>),
    /// Every shelf, whole: sent once what is kept came, and again with each answer that changed one.
    Shelves(HomeShelves),
}

/// Home's shelves and the order they show in, in one answer, so the order never indexes another
/// answer's shelves.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HomeShelves {
    /// The shelves of the rows asked for, in their order; None where nothing came yet, empty where the
    /// server has nothing.
    pub rows: Vec<Option<ShelfItems>>,
    /// The sources' own Homes (`ProfileRules::feed`): their shelves, then those plugins put on Home. A
    /// library's Home may have the plugins' alone, beside its rows.
    pub feed: Vec<FeedShelf>,
    pub filters: Vec<nori_core::home::HomeFilter>,
    /// The server refused this account a read (a jam's host's that shares no library with its guests).
    pub refused: bool,
    /// The order `rows` and `feed` show in ([`nori_core::home::home_woven`]).
    pub places: Vec<HomePlace>,
}

impl Handle {
    /// The queue another device or app left on the server, worth offering against what the player shows
    /// (`Client::queue_offer`); none when it cannot be asked. Blocks.
    pub fn queue_offer(&self) -> Option<QueueOffer> {
        let now = self.now();
        block_on(self.client.queue_offer(now.playing, now.song.as_ref().map(nori_core::Keyed::key))).ok().flatten()
    }

    /// [`Handle::queue_offer`] as the server last answered, at once: shown before it is asked again.
    pub fn queue_offer_kept(&self) -> Option<QueueOffer> {
        let now = self.now();
        self.client.queue_offer_kept(now.playing, now.song.as_ref().map(nori_core::Keyed::key)).ok().flatten()
    }

    /// The queue Home offered (`offer::Offered::close`) was taken up (`take`: it plays from its song and
    /// place) or turned down; either way it is not offered again.
    pub fn queue_offer_closed(&self, offer: QueueOffer, take: bool) {
        self.client.queue_offer_done(offer.clone());
        if take {
            let position = offer.position_ms as i64;
            self.play(offer.songs, offer.index as usize, false, None);
            self.seek(position);
        }
    }

    /// The All page's shelves of the pages they take (`Core::library_overview_reads`), all read at once,
    /// each as kept and then from the server: the first answer waits until every read came (or could not
    /// be read), so a shelf never shows without the others, and every answer holds each page as it last
    /// came. Only where none could be read and the index fills no shelf is there no page.
    fn library_shelves(&self, sort: LibrarySort, reversed: bool, seed: u64, each: &dyn Fn(Result<PageGot, PageFailed>)) {
        let reads = self.core.library_overview_reads(sort, reversed, seed);
        let mut pending = reads.len();
        let mut pages: Vec<Option<Page>> = vec![None; pending];
        let mut failed = None;
        // A read settles on its first page, or by ending without one.
        enum Came {
            Page(Box<Page>),
            Empty(Option<NetError>),
        }
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            for (at, read) in reads.into_iter().enumerate() {
                let tx = tx.clone();
                let client = &self.client;
                scope.spawn(move || {
                    let mut empty = true;
                    let result = read_pages_in(client, None, read, |p| {
                        empty = false;
                        _ = tx.send((at, Came::Page(Box::new(p))));
                    });
                    if empty {
                        _ = tx.send((at, Came::Empty(result.err())));
                    }
                });
            }
            drop(tx);
            for (at, came) in rx {
                pending -= usize::from(pages[at].is_none());
                match came {
                    // Rebuilding shelves for an unchanged server answer can take a second over a big index.
                    Came::Page(page) if pages[at].as_ref().is_some_and(|was| same_page(was, &page)) => continue,
                    Came::Page(page) => pages[at] = Some(*page),
                    Came::Empty(Some(err)) => failed = Some(err),
                    Came::Empty(None) => {}
                }
                if pending == 0 && pages.iter().any(Option::is_some) {
                    let got = self.client.clone().library_overview(pages.iter().flatten().cloned().collect(), sort, reversed, seed);
                    each(got.map(PageGot::LibraryShelves).map_err(PageFailed::Stored));
                }
            }
        });
        if pages.iter().all(Option::is_none) {
            match (self.client.clone().library_overview(Vec::new(), sort, reversed, seed), failed) {
                (Ok(v), Some(e)) if v.is_empty() => each(Err(PageFailed::Net(e))),
                (got, _) => each(got.map(PageGot::LibraryShelves).map_err(PageFailed::Stored)),
            }
        }
    }

    /// Reads `ask` on a thread of its own; `each` gets every answer, or why there is none.
    pub fn read_page(&self, ask: PageAsk, each: impl Fn(Result<PageGot, PageFailed>) + Send + 'static) {
        let me = self.clone();
        crate::spawn("nori-read", move || {
            if let Err(e) = me.page(ask, &each) {
                each(Err(e));
            }
        });
    }

    fn page(&self, ask: PageAsk, each: &dyn Fn(Result<PageGot, PageFailed>)) -> Result<(), PageFailed> {
        // A provider can return several pages. Only answers of the requested kind count.
        let mut sent = false;
        let mut show = |page| {
            sent = true;
            each(Ok(page));
        };
        let read = |source, read, got: &mut dyn FnMut(Page)| read_pages_in(&self.client, source, read, got);
        match ask {
            PageAsk::Albums { order, offset, favorites, filter } => {
                block_on(self.client.read_album_grid(order, favorites, filter, offset, ALBUM_PAGE, |p| {
                    if let Page::Albums { v } = p { show(PageGot::Albums(v)); }
                }))?;
            }
            PageAsk::Artists => read(None, Read::ArtistIndex, &mut |p| if let Page::Artists { v } = p { show(PageGot::Artists(v)) })?,
            PageAsk::Favorites => read(None, Read::StarredItems, &mut |p| if let Page::StarredPage { v } = p { show(PageGot::Favorites(Box::new(v))) })?,
            PageAsk::Playlists => read(None, Read::PlaylistList, &mut |p| if let Page::Playlists { v } = p { show(PageGot::Playlists(v)) })?,
            PageAsk::LibraryShelves { sort, reversed, seed } => {
                self.library_shelves(sort, reversed, seed, each);
                return Ok(());
            }
            PageAsk::Album(id, source) => read(source, Read::AlbumById { id }, &mut |p| if let Page::AlbumPage { v } = p { show(PageGot::Album(Box::new(v))) })?,
            PageAsk::Artist(id, source) => block_on(self.client.clone().read_each_artist(source, id, |p| {
                if let Page::ArtistPage { v } = p { show(PageGot::Artist(Box::new(v))); }
            }))?,
            PageAsk::ArtistAbout(id, source) => read(source, Read::ArtistAbout { id }, &mut |p| {
                if let Page::About { v } = p { show(PageGot::ArtistAbout(Box::new(nori_core::pages::ArtistAbout::of(v)))); }
            })?,
            PageAsk::Playlist(id, at) => block_on(self.client.clone().read_each_playlist(id, at, |p| {
                if let Page::PlaylistPage { v } = p { show(PageGot::Playlist(Box::new(v))); }
            }))?,
            PageAsk::DownloadedAlbum(id, source) => show(PageGot::Album(Box::new(self.downloaded_album(id, source)?.ok_or(PageFailed::NotDownloaded)?))),
            PageAsk::DownloadedArtist { id, name, source } => show(PageGot::Artist(Box::new(self.core.downloaded_artist(id, name, source)?.ok_or(PageFailed::NotDownloaded)?))),
            PageAsk::DownloadedPlaylist { id, source, mixed } => show(PageGot::Playlist(Box::new(self.core.downloaded_playlist(id, source, mixed)?.ok_or(PageFailed::NotDownloaded)?))),
            PageAsk::Songs { sort, reversed, favorites, offset, filter } => {
                let p = block_on(self.client.songs_listed_filtered(sort, reversed, favorites, filter, offset))?;
                show(PageGot::Songs { songs: p.songs, exhausted: p.exhausted });
            }
            PageAsk::LibraryFacets { albums } => show(PageGot::LibraryFacets(self.core.filter_choices(albums, None)?)),
            PageAsk::ScopeFacets { albums, scope } => show(PageGot::LibraryFacets(self.core.filter_choices(albums, Some(scope))?)),
            PageAsk::ScopeArtists(scope) => show(PageGot::Artists(self.core.artists_in(scope)?)),
            PageAsk::Genres => read(None, Read::GenreList, &mut |p| if let Page::Genres { v } = p { show(PageGot::Genres(self.core.genres_listed(v))) })?,
            PageAsk::Genre(name) => {
                let songs = block_on(self.client.genre_songs(name.clone()))?;
                show(PageGot::Genre { songs, summary: self.core.scope_summary(genre_scope(name))? });
            }
            PageAsk::Browse => show(PageGot::Browse {
                genres: self.core.genre_tiles(nori_core::browse::search_genres_shown())?,
                decades: self.core.browse_decades()?,
            }),
            PageAsk::Decades => show(PageGot::Decades(self.core.browse_decades()?)),
            PageAsk::Decade(start) => show(PageGot::Decade {
                songs: self.core.decade_songs(start)?,
                summary: self.core.scope_summary(decade_scope(start))?,
            }),
            PageAsk::Folders => read(None, Read::FolderIndex, &mut |p| if let Page::Artists { v } = p { show(PageGot::Folders(v)) })?,
            PageAsk::Folder(id, source) => read(source, Read::FolderById { id }, &mut |p| if let Page::DirectoryPage { v } = p { show(PageGot::Folder(Box::new(v))) })?,
            PageAsk::Stations => read(None, Read::RadioList, &mut |p| if let Page::Stations { v } = p { show(PageGot::Stations(v)) })?,
            PageAsk::History(after) => show(PageGot::History(self.core.history_page(after)?)),
            PageAsk::Stats { period, source, sync } => {
                let now = nori_core::db::now_ms();
                let tz = (nori_core::library::local_offset_s(now / 1000) * 1000) as i32;
                // The plays kept from before show while the server is asked for the new ones.
                if sync && self.client.has_dated_history() {
                    if let Some(page) = self.core.stats_page(period, source, tz).ok().filter(|p| p.stats.plays > 0) {
                        show(PageGot::Stats { page: Box::new(page), server: None });
                    }
                }
                let page = block_on(self.client.listening_stats(period, source, tz, sync))?;
                show(PageGot::Stats { server: page.server, page: Box::new(page) });
            }
            PageAsk::Downloads => show(PageGot::Downloads(Box::new(Downloads {
                stored: self.core.downloaded_library()?,
                sections: self.core.download_sections()?,
            }))),
            PageAsk::DownloadProgress { finished } => show(download_progress(self.core.download_sections()?, finished, || self.core.downloaded_library())?),
            PageAsk::HomeRow { row, offset } => {
                block_on(self.client.read_home_row::<PageFailed>(row, offset, HomeRowRead::Profile, |items, next| {
                    show(match items {
                        ShelfItems::Albums { v } => PageGot::Albums(v),
                        ShelfItems::Playlists { v } => PageGot::Playlists(v),
                        ShelfItems::Songs { v } => PageGot::Songs { songs: v, exhausted: next.is_none() },
                    });
                }))?;
            }
            PageAsk::Mix(id) => {
                let ready = || each(match self.core.mix_page(id.clone()) {
                    MixLookup::Ready { sheet } => Ok(PageGot::Mix(Box::new(sheet))),
                    MixLookup::NotDrawn | MixLookup::Unknown => Err(PageFailed::EmptyMix),
                });
                block_on(self.client.mix_each(id.clone(), ready))?;
                return Ok(());
            }
        }
        if sent { Ok(()) } else { Err(PageFailed::Nothing) }
    }

    /// The Home rows the profile shows, in the order kept: a jam guest's only the server's album shelves
    /// (`browse::home_rows_shown`).
    pub fn home_rows(&self) -> Vec<HomeRow> {
        self.client.home_rows()
    }

    /// A temporary view of one source. The regular shelves stay available for All.
    pub fn read_filtered_home(&self, filter: nori_core::home::HomeFilter, done: impl FnOnce(Result<HomeShelves, NetError>) + Send + 'static) {
        let client = self.client.clone();
        crate::spawn("nori-filtered-home", move || {
            done(block_on(client.filtered_home(filter)).map(|feed| HomeShelves {
                places: home_woven(&[], &feed), feed, ..Default::default()
            }));
        });
    }

    /// Reads Home on a thread of its own: with `mixes`, "For you" first; then a source's own (its feed),
    /// else the shelves of `rows` (some of [`Handle::home_rows`]). Everything stored comes at once, then the
    /// server's answers where they differ; a shelf with nothing stored comes once the server answers, empty
    /// if it has nothing or cannot be read. `each` gets every part as it comes; an error only while nothing has come.
    /// A page that keeps the place of "For you" until it comes takes `shelves_first`: where the day's mixes are
    /// still to be drawn, the stored shelves do not wait for them.
    pub fn read_home(&self, rows: Vec<HomeRow>, mixes: bool, shelves_first: bool, each: impl Fn(Result<HomePart, NetError>) + Send + 'static) {
        let client = self.client.clone();
        crate::spawn("nori-home", move || home(&client, rows, mixes, shelves_first, &each));
    }
}

/// One of Home's reads answered.
enum HomeCame {
    Feed(Result<Option<Vec<FeedShelf>>, NetError>),
    /// One of the plugins' shelves is over.
    Plugin,
    /// The shelf's place, and its page where it differs from the one kept.
    Shelf(usize, Box<Result<Option<Page>, NetError>>),
}

/// Subsonic's error for an account that may not do what was asked.
const NOT_ALLOWED: i32 = 50;

/// [`Handle::read_home`] on the calling thread.
fn home(client: &std::sync::Arc<nori_core::client::Client>, rows: Vec<HomeRow>, mixes: bool, shelves_first: bool, each: &dyn Fn(Result<HomePart, NetError>)) {
    let core = client.core();
    // A server refresh started before the switch must not replace the downloaded shelves.
    let offline = client.offline_mode();
    // What plugins put on Home changed since: the client reads it again, and this read's is over.
    let rev = client.home_rev();
    let deliver = |part| {
        if client.offline_mode() == offline && client.home_rev() == rev {
            each(part);
        }
    };
    let each = &deliver;
    // Before what is kept is read: a shelf another read answered meanwhile is in it.
    let plugin_asks = client.plugin_shelf_asks();
    let due = mixes && shelves_first && client.home_mixes_due();
    let mut kept = match client.home_kept(rows.clone(), mixes && !due) {
        Ok(kept) => kept,
        Err(e) => return each(Err(e)),
    };
    // Offline mode's Home is what is on this device, whole as kept: nothing follows from the server.
    if offline {
        if mixes {
            each(Ok(HomePart::Mixes(Vec::new())));
        }
        return each(Ok(HomePart::Shelves(HomeShelves { rows: kept.shelves, places: kept.places, ..Default::default() })));
    }
    // With nothing kept below "For you", the page waits for the sources' Homes: until then it is still
    // reading, its placeholders standing in.
    let waits = kept.feed.is_none() && kept.shelves.iter().all(Option::is_none);
    let mut home = HomeShelves { rows: kept.shelves, feed: kept.feed.unwrap_or_default(), places: kept.places, filters: client.home_filters().unwrap_or_default(), refused: false };
    let first = due && !waits;
    if first {
        each(Ok(HomePart::Shelves(home.clone())));
    }
    if due {
        kept.mixes = match client.home_mixes_kept() {
            Ok(tiles) => tiles,
            // The shelves are shown: the favorites stay as they were.
            Err(_) if first => core.mix_cards(core.session.settings.in_effect(|p| p.taste_model)),
            Err(e) => return each(Err(e)),
        };
    }
    let opened = |home: &HomeShelves| {
        if mixes {
            each(Ok(HomePart::Mixes(kept.mixes.clone())));
        }
        if !first {
            each(Ok(HomePart::Shelves(home.clone())));
        }
    };
    if !waits {
        opened(&home);
    }
    let shelves = home_shelves(if client.library_home() { rows } else { Vec::new() });
    use futures_util::{future::BoxFuture, stream::FuturesUnordered, FutureExt, StreamExt};
    // All asked together. Finish the sources and mixes without waiting for a slow plugin.
    let mut asks: FuturesUnordered<BoxFuture<'_, HomeCame>> = plugin_asks.into_iter().map(|ask| ask.map(|()| HomeCame::Plugin).boxed()).collect();
    let plugins = asks.len();
    asks.push(Box::pin(async { HomeCame::Feed(client.clone().home_feed_refreshed().await) }));
    for (at, shelf) in shelves.iter().enumerate() {
        if let Some(read) = shelf_read(shelf) {
            asks.push(Box::pin(async move { HomeCame::Shelf(at, Box::new(client.read_refreshed(read).await)) }));
        }
    }
    let mut left = asks.len() - plugins;
    let library = left > 1; // Besides the feed, at least one library shelf.
    let mut opening = waits;
    let mut any = mixes || !waits;
    let (mut answered, mut failed) = (false, None);
    block_on(async {
        while let Some(came) = asks.next().await {
            if left > 0 && client.offline_mode() {
                return;
            }
            let feed = matches!(came, HomeCame::Feed(_));
            let mut changed = false;
            let mut error = None;
            match came {
                HomeCame::Plugin => {
                    let Ok(feed) = client.home_feed_kept() else { continue };
                    if feed.as_deref().unwrap_or_default() == home.feed {
                        continue;
                    }
                    home.feed = feed.unwrap_or_default();
                    home.places = home_woven(&home.rows, &home.feed);
                    any |= !home.feed.is_empty();
                    if !opening {
                        each(Ok(HomePart::Shelves(home.clone())));
                    }
                    continue;
                }
                HomeCame::Feed(answer) => {
                    if let Some(mut feed) = home_answer(answer, &mut home.refused, &mut error) {
                        feed.extend(client.plugin_shelves_kept());
                        home.places = home_woven(&home.rows, &feed);
                        home.feed = feed;
                        home.filters = client.home_filters().unwrap_or_default();
                        changed = !opening;
                    }
                    if opening {
                        opening = false;
                        opened(&home);
                    }
                }
                HomeCame::Shelf(at, answer) => {
                    let page = home_answer(*answer, &mut home.refused, &mut error);
                    // A shelf with nothing stored ends empty even if the read failed.
                    if let Some(row) = home.rows.get_mut(at) {
                        let fresh = page.and_then(|p| shelf_items(&shelves[at], p, core));
                        changed = fresh.is_some() || row.is_none();
                        if changed {
                            *row = Some(fresh.unwrap_or_else(|| ShelfItems::Albums { v: Vec::new() }));
                        }
                    }
                }
            }
            match error {
                None => (any, answered) = (true, true),
                // A group's other sources may still answer. A library error takes precedence.
                Some(e) if feed && library => { failed.get_or_insert(e); }
                Some(e) if !any => return each(Err(e)),
                Some(e) => failed = Some(e),
            }
            if changed && !opening {
                each(Ok(HomePart::Shelves(home.clone())));
            }
            left -= 1;
            if left == 0 {
                let error = failed.take().filter(|_| !answered);
                finish_home(client, &mut home, mixes.then_some(&kept.mixes), error, each).await;
            }
        }
    });
}

/// Keep the reason for an empty answer. Access denied also changes the guest's Home controls.
fn home_answer<T>(answer: Result<Option<T>, NetError>, refused: &mut bool, error: &mut Option<NetError>) -> Option<T> {
    match answer {
        Ok(fresh) => fresh,
        Err(e) => {
            *refused |= matches!(e, NetError::Api { code: NOT_ALLOWED, .. });
            *error = Some(e);
            None
        }
    }
}

async fn finish_home(client: &nori_core::client::Client, home: &mut HomeShelves, mixes: Option<&[MixTile]>, error: Option<NetError>, each: &dyn Fn(Result<HomePart, NetError>)) {
    let woven = home_woven(&home.rows, &home.feed);
    if woven != home.places {
        home.places = woven;
        each(Ok(HomePart::Shelves(home.clone())));
    }
    // When every source failed, keep any stored shelves on screen.
    if let Some(e) = error {
        let empty = |items: &ShelfItems| match items {
            ShelfItems::Albums { v } => v.is_empty(),
            ShelfItems::Playlists { v } => v.is_empty(),
            ShelfItems::Songs { v } => v.is_empty(),
        };
        if home.feed.is_empty() && home.rows.iter().flatten().all(empty) {
            return each(Err(e));
        }
    }
    let Some(before) = mixes.filter(|_| !client.offline_mode() && client.mixes_anywhere()) else { return };
    let stored = client.mix_favourites_kept().ok();
    if !stored.as_ref().is_some_and(|f| f.fresh) {
        let _ = client.mix_favourites_refresh(stored.and_then(|f| f.digest)).await;
    }
    client.mix_warm_all().await;
    let core = client.core();
    let now = core.mix_cards(core.session.settings.in_effect(|p| p.taste_model));
    if now != before {
        each(Ok(HomePart::Mixes(now)));
    }
}

/// The Downloads page as the downloads go on, after it read what is downloaded with `finished` songs of
/// this session done: what is on its way, and what is downloaded (`stored`) only once more are done.
fn download_progress(sections: DownloadSections, finished: usize, stored: impl FnOnce() -> Result<DownloadedLibrary, CoreError>) -> Result<PageGot, CoreError> {
    if sections.finished_count() == finished {
        return Ok(PageGot::DownloadProgress(Box::new(sections)));
    }
    Ok(PageGot::Downloads(Box::new(Downloads { stored: stored()?, sections })))
}

/// Whether `a` and `b` list the same, for the pages the All page takes (any other is taken as changed).
fn same_page(a: &Page, b: &Page) -> bool {
    match (a, b) {
        (Page::StarredPage { v: a }, Page::StarredPage { v: b }) => a == b,
        (Page::Playlists { v: a }, Page::Playlists { v: b }) => a == b,
        (Page::Albums { v: a }, Page::Albums { v: b }) => a == b,
        (Page::Artists { v: a }, Page::Artists { v: b }) => a == b,
        (Page::Genres { v: a }, Page::Genres { v: b }) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The All page is made again only for a page that lists something else.
    #[test]
    fn an_all_page_read_again_as_it_was_changes_no_shelf() {
        let starred = |name: &str| Page::StarredPage { v: Starred::new(vec![Artist { id: "ar1".into(), name: name.into(), ..Default::default() }], Vec::new(), Vec::new()) };
        assert!(same_page(&starred("Air"), &starred("Air")));
        assert!(!same_page(&starred("Air"), &starred("Bjork")));
        assert!(!same_page(&starred("Air"), &Page::Playlists { v: Vec::new() }), "another read's page");
    }

    #[test]
    fn a_provider_choice_replaces_only_its_home() {
        use nori_core::settings::{SavedServer, ServerKind};
        use nori_plugins::{testing::FIXTURE, Value};
        use std::sync::Arc;
        let dir = nori_testdir::TempDir::new("home-choice");
        let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("home")).unwrap();
        let core = nori_core::Core::new(String::new(), "feed".into(), Default::default()).unwrap();
        core.use_kinds(nori_core::providers::Kinds::with_plugins(plugins.clone()));
        core.configure_profile(SavedServer { id: "feed".into(), name: "feed".into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() }).unwrap();
        let client = nori_core::client::Client::new(core, Arc::new(Lists), Default::default());
        let titles = || block_on(client.clone().home_feed_refreshed()).unwrap().unwrap().into_iter()
            .flat_map(|s| s.songs.into_iter().map(|s| s.title)).collect::<Vec<_>>();
        let choose = |i| plugins.set(FIXTURE.into(), "home_region".into(), Value::Choice(i));
        assert_eq!(titles(), ["Here"]);
        let filter = nori_core::home::HomeFilter { id: "quiet".into(), label: "Lo-fi".into(), source: None };
        assert_eq!(client.home_filters().unwrap(), std::slice::from_ref(&filter));
        let filtered = block_on(client.clone().filtered_home(filter.clone())).unwrap();
        assert_eq!(filtered[0].songs[0].title, "Lo-fi picks");
        assert_eq!(client.home_feed_kept().unwrap().unwrap()[0].songs[0].title, "Here");
        assert!(!choose(0));
        assert!(!plugins.set(FIXTURE.into(), "gain".into(), Value::Level(1.0)));
        assert!(block_on(client.clone().home_feed_refreshed()).unwrap().is_none());
        assert!(choose(1));
        assert!(block_on(client.clone().filtered_home(filter.clone())).is_err(), "the old region's choices expired");
        assert_eq!(titles(), ["Away"]);
        assert!(client.home_filters().unwrap().is_empty());
        assert!(block_on(client.clone().filtered_home(filter)).is_err());
        assert!(choose(0));
        assert_eq!(titles(), ["Here"]);

        // The same plugin as a second source: its IDs stay scoped and its songs keep their origin.
        let main = nori_core::Core::new(String::new(), "library".into(), Default::default()).unwrap();
        main.use_kinds(nori_core::providers::Kinds::with_plugins(plugins));
        main.configure_profile(SavedServer { id: "library".into(), url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let mixed = nori_core::client::Client::new(main.clone(), Arc::new(Lists), Default::default());
        assert!(mixed.home_filters().unwrap().is_empty());
        main.open_source(String::new(), SavedServer { id: "member".into(), name: "feed".into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() }, Arc::new(Lists), Default::default()).unwrap();
        block_on(mixed.clone().home_feed_refreshed()).unwrap();
        let mut choices = mixed.home_filters().unwrap();
        assert_eq!(choices.len(), 1);
        let choice = choices.remove(0);
        assert_eq!(choice.source.as_deref(), Some("member"));
        let filtered = block_on(mixed.filtered_home(choice)).unwrap();
        assert_eq!(filtered[0].songs[0].source.as_deref(), Some("member"));
    }

    /// A group's Home whose member with a Home of its own fails still shows its other members' shelves,
    /// those kept nothing of yet too.
    #[test]
    fn a_groups_shelves_come_though_its_feed_fails() {
        use nori_core::client::Client;
        use nori_core::Core;
        use std::sync::Arc;
        use nori_core::settings::{SavedServer, ServerKind, StoredPrefs};
        use nori_plugins::testing::FIXTURE;
        let dir = nori_testdir::TempDir::new("home-group-feed-fails");
        let settings = nori_core::settings_store::Settings::new();
        let path = crate::db_path(dir.path());
        settings.open(&path).unwrap();
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("")).unwrap();
        plugins.turn(FIXTURE.into(), true);
        let feed = SavedServer { id: "f".into(), name: "feed".into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() };
        let library = SavedServer { id: "s".into(), url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["f".into(), "s".into()], ..Default::default() };
        settings.put(StoredPrefs { servers: vec![feed.clone(), library.clone(), group.clone()], active_server_id: "g".into(), ..settings.current().unwrap() });
        let core = Core::new(path.clone(), "g".into(), Arc::new(nori_core::queue::Session::new(settings))).unwrap();
        core.use_kinds(nori_core::providers::Kinds::with_plugins(plugins));
        core.configure_profile(group).unwrap();
        let client = Client::new(core, Arc::new(Lists), Default::default());
        client.core().clone().open_source(path.clone(), feed, Arc::new(Lists), Default::default()).unwrap();
        client.core().clone().open_source(path, library, Arc::new(Lists), Default::default()).unwrap();
        assert_eq!(client.home_feeds().len(), 1, "the plugin's member has a Home of its own");
        assert!(client.home_filters().unwrap().is_empty());
        let parts = std::sync::Mutex::new(Vec::new());
        home(&client, vec![HomeRow::Playlists], false, false, &|p| parts.lock().unwrap().push(p));
        let parts = parts.into_inner().unwrap();
        let mut shown = parts.iter().filter_map(|p| match p {
            Ok(HomePart::Shelves(h)) => Some(h.rows.clone()),
            _ => None,
        });
        let failed: Vec<String> = parts.iter().filter_map(|p| p.as_ref().err()).map(|e| format!("{e:?}")).collect();
        let Some(Some(ShelfItems::Playlists { v })) = shown.next_back().and_then(|rows| rows.into_iter().next()) else { panic!("no playlists; failed: {failed:?}") };
        assert!(v.iter().any(|p| p.name == "Mine"), "the server member's playlist: {:?}", v.iter().map(|p| &p.name).collect::<Vec<_>>());
        assert!(failed.is_empty(), "no error once a shelf came: {failed:?}");
    }

    /// A server's Home keeps its rows and gains a plugin's shelves, kept for the next time it opens and gone
    /// once the plugin is off.
    #[test]
    fn a_librarys_home_gains_the_plugins_shelves() {
        use nori_core::settings::SavedServer;
        use std::sync::Arc;
        let dir = nori_testdir::TempDir::new("home-plugin-shelves");
        let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("companion")).unwrap();
        let core = nori_core::Core::new(String::new(), "s".into(), Default::default()).unwrap();
        core.use_kinds(nori_core::providers::Kinds::with_plugins(plugins.clone()));
        core.configure_profile(SavedServer { id: "s".into(), url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let client = nori_core::client::Client::new(core, Arc::new(Lists), Default::default());
        // The library as its playlists page read it.
        block_on(client.read_refreshed(Read::PlaylistList)).unwrap();
        let read = || {
            let parts = std::sync::Mutex::new(Vec::new());
            home(&client, vec![HomeRow::Playlists], false, false, &|p| match p {
                Ok(HomePart::Shelves(h)) => parts.lock().unwrap().push(h),
                Ok(HomePart::Mixes(_)) => {}
                Err(e) => panic!("{e:?}"),
            });
            parts.into_inner().unwrap()
        };
        let feed = |h: &HomeShelves| h.feed.iter().map(|f| (f.title.clone(), f.playlists.iter().map(|p| p.name.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
        let picks = vec![("Fresh picks".to_string(), vec!["Picked".to_string()])];
        let first = read();
        assert!(first[0].feed.is_empty() && first[0].rows[0].is_some(), "opened with its row, waiting for no plugin");
        let last = first.last().unwrap();
        assert_eq!(feed(last), picks);
        assert_eq!(last.places, [HomePlace::Row { at: 0 }, HomePlace::Feed { at: 0 }]);
        assert!(matches!(&last.rows[0], Some(ShelfItems::Playlists { v }) if v.len() == 2));

        assert_eq!(feed(&read()[0]), picks, "kept: there in the first frame");
        let rev = plugins.home_rev();
        plugins.turn(nori_plugins::testing::FIXTURE.into(), false);
        assert_ne!(plugins.home_rev(), rev, "the client builds Home again");
        let off = read();
        assert!(matches!(&off.last().expect("the library still shows").rows[..], [Some(ShelfItems::Playlists { v })] if v.len() == 2));
        assert!(off.iter().all(|h| h.feed.is_empty() && h.places == [HomePlace::Row { at: 0 }]));

        // Turned off while Home is read, the shelf does not come back with what that read still had.
        plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
        let parts = std::cell::Cell::new(0);
        home(&client, vec![HomeRow::Playlists], false, false, &|_| {
            parts.set(parts.get() + 1);
            plugins.turn(nori_plugins::testing::FIXTURE.into(), false);
        });
        assert_eq!(parts.get(), 1, "over: Home is read again");
    }

    /// A plugin still at work holds back nothing else of Home: the server's shelves come, and the mixes, which
    /// are read last, are asked for.
    #[test]
    fn a_slow_plugin_holds_back_nothing_of_home() {
        use nori_core::settings::SavedServer;
        use std::sync::{mpsc, Arc, Mutex};
        /// [`Lists`], saying what is `asked`; the plugin's own search waits for `go`.
        struct Slow {
            asked: mpsc::Sender<String>,
            go: Mutex<mpsc::Receiver<()>>,
        }
        #[async_trait::async_trait]
        impl nori_core::transport::Transport for Slow {
            async fn get(&self, url: String, timeout: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
                let _ = self.asked.send(url.clone());
                if url.contains("allowed.example/search") {
                    let _ = self.go.lock().unwrap().recv_timeout(nori_testdir::STUCK);
                }
                Lists.get(url, timeout).await
            }
            async fn send(&self, e: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
                self.get(e.url, e.timeout_ms).await
            }
            fn address_changed(&self) {}
            fn network(&self) -> nori_core::transport::Network {
                nori_core::transport::Network::Unmetered
            }
        }
        let dir = nori_testdir::TempDir::new("home-slow-plugin");
        let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_plugins::testing::Quiet));
        plugins.install(&nori_plugins::testing::fixture("companion")).unwrap();
        let kinds = nori_core::providers::Kinds::with_plugins(plugins);
        let core = nori_core::Core::new(String::new(), "s".into(), Default::default()).unwrap();
        core.use_kinds(kinds.clone());
        core.configure_profile(SavedServer { id: "s".into(), url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let ((asked, seen), (go, held)) = (mpsc::channel(), mpsc::channel());
        let net = Arc::new(Slow { asked, go: Mutex::new(held) });
        let client = nori_core::client::Client::new(core, net, Default::default());
        kinds.open_client(client.clone());
        block_on(client.read_refreshed(Read::PlaylistList)).unwrap();
        let until = |part: &str| while !seen.recv_timeout(nori_testdir::STUCK).expect(part).contains(part) {};

        let search = nori_core::search::SearchSession::new();
        search.typed("web".into());
        std::thread::scope(|scope| {
            scope.spawn(|| block_on(search.ask_each(client.clone(), "web".into(), |_| {})));
            until("allowed.example/search");
            // Home open twice: whichever of them keeps the plugin's shelf, both show it.
            let homes = [(); 2].map(|()| {
                let (tx, parts) = mpsc::channel();
                let client = &client;
                scope.spawn(move || home(client, vec![HomeRow::Newest], true, false, &|p| _ = tx.send(p)));
                parts
            });
            let shown = |parts: &mpsc::Receiver<Result<HomePart, NetError>>, there: fn(&HomeShelves) -> bool| loop {
                match parts.recv_timeout(nori_testdir::STUCK).expect("the next part").unwrap() {
                    HomePart::Shelves(h) if there(&h) => break h,
                    _ => {}
                }
            };
            for parts in &homes {
                assert!(shown(parts, |h| h.rows[0].is_some()).feed.is_empty(), "the server's shelf comes first");
            }
            until("getStarred");
            go.send(()).unwrap();
            for parts in &homes {
                assert_eq!(shown(parts, |h| !h.feed.is_empty()).feed[0].playlists[0].name, "Picked");
            }
        });
    }

    /// A member's server: its playlists are "Mine" and "Picked", anything else an empty answer.
    struct Lists;

    #[async_trait::async_trait]
    impl nori_core::transport::Transport for Lists {
        async fn get(&self, url: String, _: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            let body = match url.contains("getPlaylists") {
                true => r#"{"subsonic-response":{"status":"ok","version":"1.16.1","playlists":{"playlist":[{"id":"m1","name":"Mine","songCount":1},{"id":"pl","name":"Picked","songCount":2}]}}}"#,
                false => r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#,
            };
            Ok(nori_core::transport::TransportResponse { status: 200, body: body.into(), headers: Vec::new() })
        }

        async fn send(&self, e: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            self.get(e.url, e.timeout_ms).await
        }

        fn address_changed(&self) {}

        fn network(&self) -> nori_core::transport::Network {
            nori_core::transport::Network::Unmetered
        }
    }

    #[test]
    fn downloads_are_read_again_only_once_more_are_done() {
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        let sections = |finished: Vec<Song>| DownloadSections { active: vec![song("on-its-way")], finished, ..Default::default() };
        let read = std::cell::Cell::new(0);
        let stored = || {
            read.set(read.get() + 1);
            Ok(DownloadedLibrary::default())
        };
        let got = download_progress(sections(vec![song("a")]), 1, stored).unwrap();
        assert!(matches!(got, PageGot::DownloadProgress(s) if s.active.len() == 1), "none more done: the queue alone");
        assert_eq!(read.get(), 0, "what is downloaded is not read");
        let got = download_progress(sections(vec![song("b"), song("a")]), 1, stored).unwrap();
        assert!(matches!(got, PageGot::Downloads(d) if d.sections.finished.len() == 2), "one more done: the page whole");
        assert_eq!(read.get(), 1, "what is downloaded is read again");
    }

    #[test]
    fn only_a_first_read_is_sketched() {
        let albums = |offset| PageAsk::Albums { order: AlbumOrder { sort: nori_core::browse::AlbumSort::Newest, reversed: false }, offset, favorites: false, filter: LibraryFilter::default() };
        let songs = |offset| PageAsk::Songs { sort: String::new(), reversed: false, favorites: false, offset, filter: LibraryFilter::default() };
        let row = |offset| PageAsk::HomeRow { row: HomeRow::Recent, offset };
        for (ask, want) in [
            (albums(0), Some(Reading::Albums)),
            (albums(40), None),
            (songs(0), Some(Reading::Songs)),
            (songs(200), None),
            (row(0), Some(Reading::Albums)),
            (row(20), None),
            (PageAsk::Artist("a".into(), None), Some(Reading::Artist)),
            (PageAsk::ArtistAbout("a".into(), None), None),
        ] {
            assert_eq!(ask.reading(), want, "{ask:?}");
        }
    }
}
