//! The browsing screens' rules: home shelves, list paging and orders, library sections, the stats page.

use nori_model::{Album, Genre, HistoryEntry, ListeningStats, Playlist, Song};
use nori_settings::settings::HomeRow;
pub use nori_settings::settings::{home_rows_hidden, home_rows_moved, home_rows_toggled};
pub use nori_settings::settings::LibrarySection;

/// A day, in milliseconds.
pub const DAY_MS: i64 = 86_400_000;

/// Albums per page of the album grid (a server request each).
pub const ALBUM_PAGE: u32 = 60;
/// Songs per page of the "all songs" list (the offline index).
pub const SONG_PAGE: u32 = 200;
/// Listens per page of the history.
pub const HISTORY_PAGE: u32 = 100;
/// Albums on an album shelf of the home page, and how many playlists its playlist shelf shows.
const SHELF: u32 = 20;
/// Entries per page of a home row's full view; its whole-list rows take [`WHOLE`] at once.
const FULL_VIEW_PAGE: u32 = 60;
/// More playlists than any account holds, as `take` of a whole list (it crosses to Kotlin as an `Int`).
const WHOLE: u32 = i32::MAX as u32;
/// How many entries each top list of the listening stats holds.
pub const STATS_TOP: u32 = 10;

// ---- the home page ----------------------------------------------------------

/// What one row of the home page shows and where it comes from.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeShelf {
    /// `getAlbumList2` of type `sort`, `size` albums; `follows_stars`: asked again on every star, with
    /// this session's marks laid over (the favourites shelf).
    Albums { sort: AlbumSort, size: u32, follows_stars: bool },
    /// The first `take` playlists in the Favorite order: the sealed first, then the last played (the
    /// core's `home_playlists`).
    Playlists { take: u32 },
    /// A page of the offline index's songs.
    Songs { sort: String, descending: bool, limit: u32 },
}

pub fn shelf(row: HomeRow) -> HomeShelf {
    let albums = |sort, follows_stars| HomeShelf::Albums { sort, size: SHELF, follows_stars };
    match row {
        HomeRow::Recent => albums(AlbumSort::Recent, false),
        HomeRow::Newest => albums(AlbumSort::Newest, false),
        HomeRow::NewReleases => albums(AlbumSort::NewReleases, false),
        HomeRow::Frequent => albums(AlbumSort::Frequent, false),
        HomeRow::Random => albums(AlbumSort::Random, false),
        HomeRow::Starred => albums(AlbumSort::Starred, true),
        HomeRow::Playlists => HomeShelf::Playlists { take: SHELF },
        HomeRow::TopSongs => HomeShelf::Songs { sort: "playCount".into(), descending: true, limit: SHELF },
    }
}

/// The shelf of each home row the user kept.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_shelves(rows: Vec<HomeRow>) -> Vec<HomeShelf> {
    rows.into_iter().map(shelf).collect()
}

/// How Home draws a shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeShape {
    /// A row of cards.
    Cards,
    /// Two rows of small tiles.
    Tiles,
    /// Songs as rows, in columns.
    Songs,
}

/// How Home draws the shelves of `rows`, in order: songs as rows in columns, the albums played lately as
/// two rows of small tiles to go back to, the rest as a row of cards. Two of those dense blocks never stand
/// together: the second is a row of cards, so the page keeps a rhythm.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_shapes(rows: Vec<HomeRow>) -> Vec<HomeShape> {
    let mut last = HomeShape::Cards;
    rows.into_iter()
        .map(|row| {
            last = match (last, row) {
                (HomeShape::Cards, HomeRow::TopSongs) => HomeShape::Songs,
                (HomeShape::Cards, HomeRow::Recent) => HomeShape::Tiles,
                _ => HomeShape::Cards,
            };
            last
        })
        .collect()
}

/// What page `offset` entries into a home row's full view ("see all") reads, in the same shapes as the
/// shelf: `size` and `limit` are the page, and a page shorter than that is the last. The first page is the
/// shelf's own read, so the full view opens on what Home shows, in its order; the pages after it continue
/// from where it ended. A favourites page past the first is read from the starred list at `offset` (the
/// first, from the shelf's read, carries this session's marks). None once the row has nothing past
/// `offset`: a whole list (playlists) is one page, and a random draw is the shelf's alone (kept
/// until a refresh).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_row_page(row: HomeRow, offset: u32) -> Option<HomeShelf> {
    let first = offset == 0;
    match shelf(row) {
        shelf @ (HomeShelf::Albums { .. } | HomeShelf::Songs { .. }) if first => Some(shelf),
        HomeShelf::Albums { sort: AlbumSort::Random, .. } => None,
        HomeShelf::Albums { sort, follows_stars, .. } => Some(HomeShelf::Albums { sort, size: FULL_VIEW_PAGE, follows_stars }),
        HomeShelf::Songs { sort, descending, .. } => Some(HomeShelf::Songs { sort, descending, limit: FULL_VIEW_PAGE }),
        HomeShelf::Playlists { .. } => first.then_some(HomeShelf::Playlists { take: WHOLE }),
    }
}

/// Whether a home row's full view has more after a page of `got` entries read for `shelf`
/// ([`home_row_page`]): a page shorter than asked for is the last, and a whole list is one page.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_row_more(shelf: HomeShelf, got: u32) -> bool {
    match shelf {
        HomeShelf::Albums { size: page, .. } | HomeShelf::Songs { limit: page, .. } => got >= page,
        HomeShelf::Playlists { .. } => false,
    }
}

/// The home rows a profile shows of the ones kept: without the `account`'s things (a jam guest's,
/// [`ProfileRules::account`]) the server's album shelves, not its favourites, playlists or indexed songs.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_rows_shown(rows: Vec<HomeRow>, account: bool) -> Vec<HomeRow> {
    rows.into_iter().filter(|r| account || matches!(shelf(*r), HomeShelf::Albums { follows_stars: false, .. })).collect()
}

/// Playlists separated into the signed-in account's own and those shared by other accounts.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SplitPlaylists {
    pub mine: Vec<Playlist>,
    pub shared: Vec<Playlist>,
}

/// Whether `playlist` belongs to another account, given the signed-in `user` of the source it comes
/// from (`None` or empty when that source names no user). nori's own mixed playlists, playlists with
/// no owner, those the source says the account may change, and playlists owned by `user`
/// (case-insensitively, including read-only smart playlists) are the user's own.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_is_shared(playlist: &Playlist, user: Option<String>) -> bool {
    if playlist.mixed || playlist.read_only == Some(false) {
        return false;
    }
    let Some(owner) = playlist.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) else {
        return false;
    };
    !user.as_deref().is_some_and(|u| !u.is_empty() && owner.eq_ignore_ascii_case(u))
}

/// Separates `playlists` into the account's own and those `shared` says are another's, preserving each
/// group's order.
pub fn split_playlists(playlists: Vec<Playlist>, shared: impl Fn(&Playlist) -> bool) -> SplitPlaylists {
    let (shared, mine) = playlists.into_iter().partition(shared);
    SplitPlaylists { mine, shared }
}

/// The Library page's sections: All where the profile keeps favorites or playlists, then every one it
/// lists, in its order, that the profile `offered`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sections_shown(offered: Vec<LibrarySection>) -> Vec<LibrarySection> {
    let all = offered.iter().any(|s| matches!(s, LibrarySection::Favourites | LibrarySection::Playlists));
    all.then_some(LibrarySection::All).into_iter().chain(LibrarySection::LISTED.into_iter().filter(|s| offered.contains(s))).collect()
}

/// The cached answers a manual refresh drops, so it reaches the server.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_refresh_drops() -> Vec<String> {
    ["page:albums/", "page:playlists", "page:starred", "page:home"].into_iter().map(String::from).collect()
}

// ---- long lists ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Paging {
    pub albums: u32,
    pub songs: u32,
    pub history: u32,
}

/// A page of the album grid that came back shorter than asked for is the last one.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn albums_exhausted(got: u32) -> bool {
    got < ALBUM_PAGE
}

/// Where the album list's next page starts, after a page from `offset` asked `asked` albums long brought
/// `got`: none once a page comes short, and a random order or the favorites (read whole) are one page.
pub fn next_album_page(sort: AlbumSort, favorites: bool, offset: u32, asked: u32, got: u32) -> Option<u32> {
    (got >= asked && sort != AlbumSort::Random && !favorites).then_some(offset + got)
}

/// Whether `page` starts with an album already listed from the same source. A server that ignores
/// the offset would otherwise bring the same page without end.
pub fn album_page_repeats(listed: &[Album], page: &[Album]) -> bool {
    page.first().is_some_and(|first| listed.iter().any(|a| a.id == first.id && a.source == first.source))
}

/// Whether `page`, read after `listed`, brings no song that is not listed already: reading on would bring
/// the same page without end, as after [`album_page_repeats`].
pub fn song_page_repeats(listed: &[Song], page: &[Song]) -> bool {
    let listed: std::collections::HashSet<_> = listed.iter().map(|s| (&s.source, &s.id)).collect();
    !page.is_empty() && page.iter().all(|s| listed.contains(&(&s.source, &s.id)))
}

// ---- list orders -------------------------------------------------------------

// UniFFI reads the enums and exported functions from source. Keep just the Rust lookups together.
macro_rules! sort_orders {
    ($sort:ident { $($variant:ident => $name:literal, $way:ident;)+ }) => {
        impl $sort {
            const ALL: &'static [Self] = &[$(Self::$variant,)+];
            pub const ORDERS: &'static [(&'static str, SortDirection)] = &[$(($name, SortDirection::$way),)+];

            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }

            pub fn of_name(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|s| s.name() == name)
            }

            fn direction(self) -> SortDirection {
                match self { $(Self::$variant => SortDirection::$way,)+ }
            }
        }
    };
}

/// The album grid's orders: those `getAlbumList2` knows, and ByArtist drawn as a row per artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AlbumSort {
    Newest,
    Recent,
    Frequent,
    Random,
    ByName,
    ByArtist,
    /// ByArtist with each artist's albums in one row under their name ([`artist_rows`]).
    ArtistRows,
    Starred,
    ByGenre,
    ByYear,
    /// Original release date, newest first, excluding reissues and future releases (Home's "New releases").
    NewReleases,
}

sort_orders! {
    AlbumSort {
        Newest => "newest", Descending;
        Recent => "recent", Descending;
        Frequent => "frequent", Descending;
        Random => "random", Shuffled;
        ByName => "alphabeticalByName", Ascending;
        ByArtist => "alphabeticalByArtist", Ascending;
        ArtistRows => "artistRows", Ascending;
        Starred => "starred", Descending;
        ByGenre => "byGenre", Ascending;
        ByYear => "byYear", Descending;
        NewReleases => "newReleases", Descending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_sort_direction(sort: AlbumSort) -> SortDirection {
    sort.direction()
}

impl AlbumSort {
    const OFFERED: [Self; 7] = [Self::ByName, Self::ArtistRows, Self::ByYear, Self::Newest, Self::Recent, Self::Frequent, Self::Random];

    /// The two client-side orders share a server `type` with the order they build on.
    pub fn api(self) -> &'static str {
        match self {
            Self::ArtistRows => Self::ByArtist.name(),
            Self::NewReleases => Self::ByYear.name(),
            _ => self.name(),
        }
    }
}

/// The album grid's orders offered, in their order; the client names each. Those that mean the same on the
/// songs list (title, artist, year, added, most played) come in its order. Artist is
/// [`AlbumSort::ArtistRows`]: a plain A–Z by artist is no longer offered. Favorites are a filter over
/// any of these, as on the songs list.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_sorts() -> Vec<AlbumSort> {
    AlbumSort::OFFERED.to_vec()
}

/// The artists list's orders: alphabetical, last listened, most played, or the favorites first (the
/// newest starred first, then the last listened, as the All page's Favorite).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ArtistSort {
    ByName,
    Recent,
    Frequent,
    Favorite,
}

sort_orders! {
    ArtistSort {
        ByName => "name", Ascending;
        Recent => "recent", Descending;
        Frequent => "frequent", Descending;
        Favorite => "favorite", Descending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_sort_direction(sort: ArtistSort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_sorts() -> Vec<ArtistSort> {
    ArtistSort::ALL.to_vec()
}

/// The playlists list's orders: alphabetical, last listened, or the favorites first (the sealed, the
/// newest seal first, then the last listened, as the All page's Favorite).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistSort {
    ByName,
    Recent,
    Favorite,
}

sort_orders! {
    PlaylistSort {
        ByName => "name", Ascending;
        Recent => "recent", Descending;
        Favorite => "favorite", Descending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_sort_direction(sort: PlaylistSort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_sorts() -> Vec<PlaylistSort> {
    PlaylistSort::ALL.to_vec()
}

// ---- a playlist's own songs -------------------------------------------------

/// The orders of a playlist's own songs. `Custom` is the playlist's own order. Subsonic keeps no date
/// for when a song joined a playlist, but additions go at the end, so `Custom` reversed shows the latest
/// additions first. `Added` is when the server first saw the file, and `Favorite` is when the song was
/// starred (a playlist of favorites).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistSongSort {
    Custom,
    Title,
    Artist,
    Album,
    Added,
    Favorite,
    /// By length, the longest first: reversible, so named for what it compares rather than one end.
    Length,
}

sort_orders! {
    PlaylistSongSort {
        Custom => "custom", Ascending;
        Title => "title", Ascending;
        Artist => "artist", Ascending;
        Album => "album", Ascending;
        Added => "added", Descending;
        Favorite => "favorite", Descending;
        Length => "length", Descending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_song_sort_direction(sort: PlaylistSongSort) -> SortDirection {
    sort.direction()
}

/// How a playlist's songs are shown and played. Each playlist keeps its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaylistSongOrder {
    pub sort: PlaylistSongSort,
    pub reversed: bool,
}

impl PlaylistSongOrder {
    /// The playlist's own order, as its owner arranged it.
    pub const OWN: PlaylistSongOrder = PlaylistSongOrder { sort: PlaylistSongSort::Custom, reversed: false };

    /// Rows show in the playlist's own order, so Move up and Move down move them where they are seen.
    pub fn is_own(self) -> bool {
        self == Self::OWN
    }
}

/// A playlist's songs in an order: `places` are the rows of the playlist's own list in the order shown,
/// so an edit still names the row the playlist holds. `sorts` are the orders offered, for the client to
/// name each.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaylistSongsOrdered {
    pub places: Vec<u32>,
    pub sorts: Vec<PlaylistSongSort>,
}

/// [`PlaylistSongOrder::is_own`], for the clients that cannot call it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_song_order_own(order: PlaylistSongOrder) -> bool {
    order.is_own()
}

/// What a tap on `picked` does to a playlist's songs in `now` ([`sort_picked`]): the order already
/// chosen turns around, and another starts its own way. Every order can turn around.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_song_order_picked(now: PlaylistSongOrder, picked: PlaylistSongSort) -> PlaylistSongOrder {
    PlaylistSongOrder { sort: picked, reversed: picked == now.sort && !now.reversed }
}

/// The order `playlist`'s songs were left in, its own order the first time or after a stored value is
/// lost.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_song_order_saved(prefs: std::collections::HashMap<String, String>, playlist: Playlist) -> PlaylistSongOrder {
    let Some(value) = prefs.get(&playlist_order_key(&playlist)) else { return PlaylistSongOrder::OWN };
    let (name, reversed) = match value.strip_suffix(REVERSED_SUFFIX) {
        Some(name) => (name, true),
        None => (value.as_str(), false),
    };
    PlaylistSongSort::of_name(name).map_or(PlaylistSongOrder::OWN, |sort| PlaylistSongOrder { sort, reversed })
}

/// The list setting that remembers `playlist`'s order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_song_order_kept(playlist: Playlist, order: PlaylistSongOrder) -> ListPref {
    let suffix = if order.reversed { REVERSED_SUFFIX } else { "" };
    ListPref { key: playlist_order_key(&playlist), value: format!("{}{suffix}", order.sort.name()) }
}

const REVERSED_SUFFIX: &str = ".reversed";

/// One key per playlist. nori's own playlists live on the device, so a server playlist with the same id
/// keeps a separate order.
fn playlist_order_key(playlist: &Playlist) -> String {
    let at = if playlist.mixed { "@device" } else { playlist.source.as_deref().unwrap_or("") };
    format!("playlist.songs.sort/{at}/{}", playlist.id)
}

/// `songs`, a playlist's own list, in `order`, with the orders it offers: none for fewer than two songs
/// in their own order. `Favorite` is offered only when a song says when it was starred, or while it is
/// the order chosen, so the menu can still show it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_songs_ordered(songs: Vec<Song>, order: PlaylistSongOrder) -> PlaylistSongsOrdered {
    playlist_songs_in_order(&songs, order)
}

/// [`playlist_songs_ordered`] without taking the songs.
pub fn playlist_songs_in_order(songs: &[Song], order: PlaylistSongOrder) -> PlaylistSongsOrdered {
    let dated = songs.iter().any(|s| s.starred_at.is_some());
    PlaylistSongsOrdered { places: playlist_places(songs, order), sorts: playlist_song_sorts(songs.len(), dated, order) }
}

/// [`playlist_songs_ordered`] of `count` songs in their own order, for a client that would have to hand all of
/// them over to learn what stays as it is; `dated`: some song says when it was starred.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_songs_unsorted(count: u32, dated: bool) -> PlaylistSongsOrdered {
    PlaylistSongsOrdered { places: (0..count).collect(), sorts: playlist_song_sorts(count as usize, dated, PlaylistSongOrder::OWN) }
}

fn playlist_song_sorts(count: usize, dated: bool, order: PlaylistSongOrder) -> Vec<PlaylistSongSort> {
    if count < 2 && order.is_own() {
        return Vec::new();
    }
    PlaylistSongSort::ALL.iter().copied().filter(|&s| s != PlaylistSongSort::Favorite || dated || order.sort == s).collect()
}

fn playlist_places(songs: &[Song], order: PlaylistSongOrder) -> Vec<u32> {
    use std::cmp::Ordering;
    let mut places: Vec<u32> = (0..songs.len() as u32).collect();
    let PlaylistSongOrder { sort, reversed } = order;
    if sort == PlaylistSongSort::Custom {
        if reversed {
            places.reverse();
        }
        return places;
    }
    // Reversing flips only the first key. An album sorted Z to A still plays from track 1.
    let turn = |o: Ordering| if reversed { o.reverse() } else { o };
    // Blank names and missing dates stay at the end in both directions.
    let named = |a: &str, b: &str| match (a.is_empty(), b.is_empty()) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        _ => turn(nori_db::natural_cmp(a, b)),
    };
    let newest = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(a), Some(b)) => turn(b.cmp(&a)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let added = |s: &Song| s.created.as_deref().map(nori_db::iso_ms).filter(|&ms| ms > 0);
    // Read once per song, not at each comparison.
    let dates: Vec<Option<i64>> = if sort == PlaylistSongSort::Added { songs.iter().map(added).collect() } else { Vec::new() };
    // Songs of one album stay in track order wherever the first key ties.
    let in_album = |a: &Song, b: &Song| {
        nori_db::natural_cmp(&a.album, &b.album).then_with(|| a.album_id.cmp(&b.album_id)).then(a.disc_number.cmp(&b.disc_number)).then(a.track.cmp(&b.track))
    };
    places.sort_by(|&i, &j| {
        let (a, b) = (&songs[i as usize], &songs[j as usize]);
        let first = match sort {
            PlaylistSongSort::Custom => Ordering::Equal,
            PlaylistSongSort::Title => named(&a.title, &b.title).then_with(|| nori_db::natural_cmp(&a.artist, &b.artist)),
            PlaylistSongSort::Artist => named(&a.artist, &b.artist).then_with(|| in_album(a, b)),
            PlaylistSongSort::Album => named(&a.album, &b.album).then_with(|| in_album(a, b)),
            PlaylistSongSort::Added => newest(dates[i as usize], dates[j as usize]).then_with(|| in_album(a, b)),
            PlaylistSongSort::Favorite => newest(a.starred_at, b.starred_at),
            PlaylistSongSort::Length => turn(b.duration.cmp(&a.duration)),
        };
        first.then(i.cmp(&j))
    });
    places
}

/// The genres list's orders: most songs first, or alphabetical by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum GenreSort {
    Songs,
    ByName,
}

sort_orders! {
    GenreSort {
        Songs => "songs", Descending;
        ByName => "name", Ascending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn genre_sort_direction(sort: GenreSort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn genre_sorts() -> Vec<GenreSort> {
    GenreSort::ALL.to_vec()
}

fn cmp_genre(name_a: &str, songs_a: u32, name_b: &str, songs_b: u32, sort: GenreSort, reversed: bool) -> std::cmp::Ordering {
    match sort {
        GenreSort::Songs => {
            let count = if reversed { songs_a.cmp(&songs_b) } else { songs_b.cmp(&songs_a) };
            count.then_with(|| nori_db::natural_cmp(name_a, name_b))
        }
        GenreSort::ByName if reversed => nori_db::natural_cmp(name_b, name_a),
        GenreSort::ByName => nori_db::natural_cmp(name_a, name_b),
    }
}

/// Orders `genres` by `sort`, turning the order around while `reversed`.
/// Equal song counts always break alphabetically so the list stays stable.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_genres(mut genres: Vec<Genre>, sort: GenreSort, reversed: bool) -> Vec<Genre> {
    genres.sort_by(|a, b| cmp_genre(&a.name, a.song_count, &b.name, b.song_count, sort, reversed));
    genres
}

/// Orders [`GenreTile`]s by `sort`, turning the order around while `reversed`.
pub fn sort_genre_tiles(mut genres: Vec<GenreTile>, sort: GenreSort, reversed: bool) -> Vec<GenreTile> {
    genres.sort_by(|a, b| cmp_genre(&a.name, a.song_count, &b.name, b.song_count, sort, reversed));
    genres
}

/// The decades list's one order, by decade: a list with a single order still shows it, so the Library's
/// toolbar stays in place, and a tap on it turns the list around (`sort_picked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DecadeSort {
    Decade,
}

sort_orders! {
    DecadeSort {
        Decade => "decade", Descending;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn decade_sort_direction(sort: DecadeSort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn decade_sorts() -> Vec<DecadeSort> {
    DecadeSort::ALL.to_vec()
}

/// Orders the whole of `decades` by `sort`: the newest first, the oldest first while `reversed`.
/// Takes the full list (`Core::browse_decades`), not the Library overview's shelf, which is cut short.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_decades(mut decades: Vec<Decade>, sort: DecadeSort, reversed: bool) -> Vec<Decade> {
    match sort {
        DecadeSort::Decade if reversed => decades.sort_by_key(|d| d.start),
        DecadeSort::Decade => decades.sort_by_key(|d| std::cmp::Reverse(d.start)),
    }
    decades
}

/// Which way a list runs in one of its orders, for the client to mark beside the order's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SortDirection {
    Ascending,
    Descending,
    Shuffled,
}

/// One entry of the list settings (`listPrefs`): which order a long list was left in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ListPref {
    pub key: String,
    pub value: String,
}

const ALBUMS_SORT_KEY: &str = "albums.sort";
const SONGS_SORT_KEY: &str = "songs.sort";
const ARTISTS_SORT_KEY: &str = "artists.sort";
const PLAYLISTS_SORT_KEY: &str = "playlists.sort";
const GENRES_SORT_KEY: &str = "genres.sort";
const LIBRARY_SORT_KEY: &str = "library.sort";
const SONGS_VIEW_KEY: &str = "songs.view";

/// A long list whose order can be chosen and turned around.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SortedList {
    Albums,
    Songs,
    Artists,
    Playlists,
    Genres,
    Library,
}

/// The order a list is in, by its place among the orders offered, and whether it runs against its own way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SortPick {
    pub order: u32,
    pub reversed: bool,
}

/// What a tap on order `picked` does to a list in order `now`: the order it is in turns around (when it
/// has a way to turn, `reversible`), another starts in its own way, so a first tap always gives what its
/// name says (titles from A, the newest first).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_picked(now: SortPick, picked: u32, reversible: bool) -> SortPick {
    SortPick { order: picked, reversed: picked == now.order && now.reversed != reversible }
}

/// The way a list runs: its order's own (`natural`), turned around while `reversed`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_way(natural: SortDirection, reversed: bool) -> SortDirection {
    match (natural, reversed) {
        (SortDirection::Ascending, true) => SortDirection::Descending,
        (SortDirection::Descending, true) => SortDirection::Ascending,
        (way, _) => way,
    }
}

/// Whether `list` was left turned around (the list settings, `listPrefs`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_reversed_saved(prefs: std::collections::HashMap<String, String>, list: SortedList) -> bool {
    reversed_saved(&prefs, list)
}

fn reversed_saved(prefs: &std::collections::HashMap<String, String>, list: SortedList) -> bool {
    prefs.get(reversed_key(list)).is_some_and(|v| v == "1")
}

/// The list setting that remembers whether `list` is turned around.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sort_reversed_kept(list: SortedList, reversed: bool) -> ListPref {
    ListPref { key: reversed_key(list).into(), value: if reversed { "1" } else { "0" }.into() }
}

fn reversed_key(list: SortedList) -> &'static str {
    match list {
        SortedList::Albums => "albums.reversed",
        SortedList::Songs => "songs.reversed",
        SortedList::Artists => "artists.reversed",
        SortedList::Playlists => "playlists.reversed",
        SortedList::Genres => "genres.reversed",
        SortedList::Library => "library.reversed",
    }
}

/// The lists whose first menu entry is their default. Album grids follow the separate
/// indexed and server rules in [`AlbumOrder`].
#[derive(Clone, Copy)]
pub struct SortMenu {
    list: SortedList,
    key: &'static str,
    pub all: &'static [(&'static str, SortDirection)],
}

impl SortMenu {
    pub const SONGS: Self = Self { list: SortedList::Songs, key: SONGS_SORT_KEY, all: SongSort::ORDERS };
    pub const ARTISTS: Self = Self { list: SortedList::Artists, key: ARTISTS_SORT_KEY, all: ArtistSort::ORDERS };
    pub const PLAYLISTS: Self = Self { list: SortedList::Playlists, key: PLAYLISTS_SORT_KEY, all: PlaylistSort::ORDERS };
    pub const GENRES: Self = Self { list: SortedList::Genres, key: GENRES_SORT_KEY, all: GenreSort::ORDERS };
    pub const LIBRARY: Self = Self { list: SortedList::Library, key: LIBRARY_SORT_KEY, all: LibrarySort::ORDERS };

    pub fn saved(self, prefs: &std::collections::HashMap<String, String>) -> SortPick {
        let order = prefs.get(self.key).and_then(|name| self.all.iter().position(|s| s.0 == name)).unwrap_or(0);
        SortPick { order: order as u32, reversed: reversed_saved(prefs, self.list) }
    }

    /// Reject a name outside the menu before changing either preference.
    pub fn pick(self, prefs: &mut std::collections::HashMap<String, String>, name: &str) -> Option<SortPick> {
        let at = self.all.iter().position(|s| s.0 == name)?;
        let pick = sort_picked(self.saved(prefs), at as u32, self.all[at].1 != SortDirection::Shuffled);
        let direction = sort_reversed_kept(self.list, pick.reversed);
        prefs.insert(self.key.into(), name.into());
        prefs.insert(direction.key, direction.value);
        Some(pick)
    }
}

/// The artists list's order as it was left (A–Z the first time), kept by [`ArtistSort::name`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_sort_saved(prefs: std::collections::HashMap<String, String>) -> ArtistSort {
    prefs.get(ARTISTS_SORT_KEY).and_then(|n| ArtistSort::of_name(n)).unwrap_or(ArtistSort::ByName)
}

/// The list setting that remembers the artists list's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_sort_kept(sort: ArtistSort) -> ListPref {
    ListPref { key: ARTISTS_SORT_KEY.into(), value: sort.name().into() }
}

/// The playlists list's order as it was left (A–Z the first time), kept by [`PlaylistSort::name`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_sort_saved(prefs: std::collections::HashMap<String, String>) -> PlaylistSort {
    prefs.get(PLAYLISTS_SORT_KEY).and_then(|n| PlaylistSort::of_name(n)).unwrap_or(PlaylistSort::ByName)
}

/// The list setting that remembers the playlists list's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_sort_kept(sort: PlaylistSort) -> ListPref {
    ListPref { key: PLAYLISTS_SORT_KEY.into(), value: sort.name().into() }
}

/// The genres list's order as it was left (most songs first), kept by [`GenreSort::name`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn genre_sort_saved(prefs: std::collections::HashMap<String, String>) -> GenreSort {
    prefs.get(GENRES_SORT_KEY).and_then(|n| GenreSort::of_name(n)).unwrap_or(GenreSort::Songs)
}

/// The list setting that remembers the genres list's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn genre_sort_kept(sort: GenreSort) -> ListPref {
    ListPref { key: GENRES_SORT_KEY.into(), value: sort.name().into() }
}

/// The orders of the Library's All page, each shelf taking it its own way
/// ([`crate::overview::library_overview`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LibrarySort {
    /// The favorites, the newest starred first, then what was played last: what the account cares about
    /// whether it stars things or not. Genres and decades, which nobody stars, by plays.
    Favorite,
    Recent,
    Frequent,
    ByName,
    /// Shuffled once per opening of the page, so a star or a refresh leaves it in place.
    Random,
}

sort_orders! {
    LibrarySort {
        Favorite => "favorite", Descending;
        Recent => "recent", Descending;
        Frequent => "frequent", Descending;
        ByName => "name", Ascending;
        Random => "random", Shuffled;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sort_direction(sort: LibrarySort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sorts() -> Vec<LibrarySort> {
    LibrarySort::ALL.to_vec()
}

/// The All page's order as it was left (Favorite the first time). Played and A–Z, kept from when it was
/// one list, stay as they were.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sort_saved(prefs: std::collections::HashMap<String, String>) -> LibrarySort {
    prefs.get(LIBRARY_SORT_KEY).and_then(|n| LibrarySort::of_name(n)).unwrap_or(LibrarySort::Favorite)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sort_kept(sort: LibrarySort) -> ListPref {
    ListPref { key: LIBRARY_SORT_KEY.into(), value: sort.name().into() }
}

/// How a genre's or a decade's page shows what it holds: the Library's own Albums, Artists or Songs list
/// with the genre or the decade locked in its filter ([`scoped`]). One choice serves both, kept as it was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongsView {
    Albums,
    Artists,
    Songs,
}

impl SongsView {
    const ALL: [SongsView; 3] = [SongsView::Albums, SongsView::Artists, SongsView::Songs];

    fn offered(self, summary: &ScopeSummary) -> bool {
        match self {
            Self::Albums => summary.albums > 0,
            Self::Artists => summary.artists > 0,
            Self::Songs => summary.albums > 0 || summary.artists > 0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SongsView::Albums => "albums",
            SongsView::Artists => "artists",
            SongsView::Songs => "songs",
        }
    }

    pub fn of_name(name: &str) -> Option<SongsView> {
        SongsView::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// What a genre's or a decade's page holds in the offline index (`Core::scope_summary`): how many albums,
/// artists and songs its lists show, and its picture: its tile's mosaic on the All page
/// ([`crate::overview::mosaic`]), drawn as there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ScopeSummary {
    pub albums: u32,
    pub artists: u32,
    pub songs: u32,
    /// How long its songs are together.
    pub seconds: u64,
    pub covers: Vec<String>,
}

/// The filter a genre's page locks on the Library's lists.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn genre_scope(genre: String) -> LibraryFilter {
    LibraryFilter { genre: Some(genre), ..LibraryFilter::default() }
}

/// The filter a decade's page, from its first year, locks on the Library's lists.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn decade_scope(start: u32) -> LibraryFilter {
    let years = decade_years(start);
    LibraryFilter { year_from: years.from, year_to: years.to, ..LibraryFilter::default() }
}

/// What a list of a page locked to `scope` asks for with the listener's `filter`: the scope's genre always,
/// a year the listener picked (one of the decade's, as its Filter offers them) else the scope's years, and
/// the rest the listener's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scoped(scope: LibraryFilter, filter: LibraryFilter) -> LibraryFilter {
    let (year_from, year_to) = if filter.year_to > 0 { (filter.year_from, filter.year_to) } else { (scope.year_from, scope.year_to) };
    LibraryFilter { genre: scope.genre.or(filter.genre), year_from, year_to, ..filter }
}

/// The views a page holding `summary` offers, in their order: its albums and its artists where it has some,
/// and its songs; none without either (or without an offline index), the songs then being all it shows.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn songs_views(summary: &ScopeSummary) -> Vec<SongsView> {
    SongsView::ALL.into_iter().filter(|v| v.offered(summary)).collect()
}

/// The view pages of songs were left in, Albums the first time: what one sketches while it reads.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn songs_view_saved(prefs: std::collections::HashMap<String, String>) -> SongsView {
    prefs.get(SONGS_VIEW_KEY).and_then(|n| SongsView::of_name(n)).unwrap_or(SongsView::Albums)
}

/// The view a page holding `summary` shows: `saved` ([`songs_view_saved`]) where it offers that, else its songs.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn songs_view_shown(saved: SongsView, summary: &ScopeSummary) -> SongsView {
    if saved.offered(summary) { saved } else { SongsView::Songs }
}

/// The list setting that remembers the view a page of songs was left in.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn songs_view_kept(view: SongsView) -> ListPref {
    ListPref { key: SONGS_VIEW_KEY.into(), value: view.name().into() }
}

/// The album grid's order as it was left (A–Z the first time), kept by [`AlbumSort::name`]. A plain A–Z
/// by artist comes back as [`AlbumSort::ArtistRows`]; any other order no longer offered (favorites) as A–Z.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_sort_saved(prefs: std::collections::HashMap<String, String>) -> AlbumSort {
    match prefs.get(ALBUMS_SORT_KEY).and_then(|n| AlbumSort::of_name(n)) {
        Some(AlbumSort::ByArtist) => AlbumSort::ArtistRows,
        Some(kept) if AlbumSort::OFFERED.contains(&kept) => kept,
        _ => AlbumSort::ByName,
    }
}

/// The list setting that remembers the album grid's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_sort_kept(sort: AlbumSort) -> ListPref {
    ListPref { key: ALBUMS_SORT_KEY.into(), value: sort.name().into() }
}

/// The albums menu selection. Only an indexed library can list albums in reverse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlbumOrder {
    pub sort: AlbumSort,
    pub reversed: bool,
}

impl AlbumOrder {
    pub fn saved(prefs: std::collections::HashMap<String, String>, indexed: bool) -> Self {
        let reversed = indexed && reversed_saved(&prefs, SortedList::Albums);
        let sort = album_sort_saved(prefs);
        Self { sort, reversed: reversed && sort != AlbumSort::Random }
    }

    pub fn picked(self, sort: AlbumSort, indexed: bool) -> Self {
        let now = SortPick { order: self.sort as u32, reversed: self.reversed };
        let pick = sort_picked(now, sort as u32, indexed && album_sort_direction(sort) != SortDirection::Shuffled);
        Self { sort, reversed: pick.reversed }
    }

    pub fn way(self, sort: AlbumSort) -> SortDirection {
        sort_way(album_sort_direction(sort), self.sort == sort && self.reversed)
    }

    pub fn kept(self) -> [ListPref; 2] {
        [album_sort_kept(self.sort), sort_reversed_kept(SortedList::Albums, self.reversed)]
    }
}

/// Where each artist's row starts among `albums` (in [`AlbumSort::ArtistRows`] order): an album
/// joins the row before it when both are by the same artist, by id where both have one, else by name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_rows(albums: Vec<Album>) -> Vec<u32> {
    let same = |a: &Album, b: &Album| match (&a.artist_id, &b.artist_id) {
        (Some(x), Some(y)) => x == y,
        _ => a.artist == b.artist,
    };
    (0..albums.len()).filter(|&i| i == 0 || !same(&albums[i - 1], &albums[i])).map(|i| i as u32).collect()
}

/// Metadata filters over the Albums grid or Songs list; every field is optional (None / 0 = unfiltered).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct LibraryFilter {
    pub genre: Option<String>,
    pub year_from: u32,
    pub year_to: u32,
    pub grouping: Option<String>,
    pub mood: Option<String>,
    /// Albums only: `Some(true)` compilations only, `Some(false)` non-compilations only.
    pub compilation: Option<bool>,
    /// Albums only: release type tag (e.g. "Album", "EP", "Single", "Live").
    pub release_type: Option<String>,
    /// What the list's Find holds, kept in a song's title, artist or album, or an album's name or artist
    /// ([`crate::pages::Find`]). The list is read in pages, and Find is to reach what is not read yet.
    pub find: String,
}

/// A single pick in the Albums or Songs filter. Choosing a year sets both ends of the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum FilterField {
    Genre,
    Year,
    Grouping,
    Mood,
    ReleaseType,
    Compilation,
}

impl FilterField {
    pub const ALL: [Self; 6] = [Self::Genre, Self::Year, Self::Grouping, Self::Mood, Self::ReleaseType, Self::Compilation];

    pub fn current(self, filter: &LibraryFilter) -> Option<std::borrow::Cow<'_, str>> {
        use std::borrow::Cow;
        match self {
            Self::Genre => filter.genre.as_deref().map(Cow::Borrowed),
            Self::Year => (filter.year_from > 0).then(|| Cow::Owned(filter.year_from.to_string())),
            Self::Grouping => filter.grouping.as_deref().map(Cow::Borrowed),
            Self::Mood => filter.mood.as_deref().map(Cow::Borrowed),
            Self::ReleaseType => filter.release_type.as_deref().map(Cow::Borrowed),
            Self::Compilation => filter.compilation.map(|yes| Cow::Borrowed(if yes { "1" } else { "0" })),
        }
    }

    pub fn set(self, filter: &mut LibraryFilter, value: &str) {
        let text = || (!value.is_empty()).then(|| value.to_owned());
        match self {
            Self::Genre => filter.genre = text(),
            Self::Year => {
                let y = value.parse::<u32>().unwrap_or(0);
                (filter.year_from, filter.year_to) = (y, y);
            }
            Self::Grouping => filter.grouping = text(),
            Self::Mood => filter.mood = text(),
            Self::ReleaseType => filter.release_type = text(),
            Self::Compilation => filter.compilation = match value {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
        }
    }
}

impl LibraryFilter {
    /// Whether Find holds words.
    pub fn finds(&self) -> bool {
        !self.find.trim().is_empty()
    }

    /// Whether nothing is picked in the Filter; Find's words are no part of it.
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    pub fn count(&self) -> u32 {
        self.genre.is_some() as u32
            + (self.year_to > 0) as u32
            + self.grouping.is_some() as u32
            + self.mood.is_some() as u32
            + self.compilation.is_some() as u32
            + self.release_type.is_some() as u32
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_filter_empty(filter: LibraryFilter) -> bool {
    filter.is_empty()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_filter_count(filter: LibraryFilter) -> u32 {
    filter.count()
}

/// Distinct tags in the index, before preparing the filter menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryFacets {
    pub genres: Vec<String>,
    pub years: Vec<u32>,
    pub groupings: Vec<String>,
    pub moods: Vec<String>,
    pub release_types: Vec<String>,
    pub has_compilations: bool,
}

/// Values for one picker. The client supplies the translated Any and compilation labels.
/// An empty list still has a row when its active value disappeared during a sync.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct FilterFacet {
    pub field: FilterField,
    pub values: Vec<String>,
    pub searchable: bool,
}

impl LibraryFacets {
    pub fn into_choices(self, albums: bool) -> Vec<FilterFacet> {
        use FilterField::*;
        let mut choices = Vec::with_capacity(if albums { 6 } else { 4 });
        let mut add = |field, values: Vec<String>| {
            let searchable = filter_search_offered(values.len() as u32 + 1);
            choices.push(FilterFacet { field, values, searchable });
        };
        add(Genre, self.genres);
        add(Year, self.years.into_iter().map(|year| year.to_string()).collect());
        add(Grouping, self.groupings);
        add(Mood, self.moods);
        if albums {
            add(ReleaseType, self.release_types);
            add(Compilation, if self.has_compilations { vec!["1".into(), "0".into()] } else { vec![] });
        }
        choices
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn filter_picked(mut filter: LibraryFilter, field: FilterField, value: Option<String>) -> LibraryFilter {
    field.set(&mut filter, value.as_deref().unwrap_or_default());
    filter
}

/// Minimum number of choices in a picker before showing a search field.
pub const FILTER_SEARCH_MIN: u32 = 10;

/// Whether a picker with `count` choices should show an inline search field.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn filter_search_offered(count: u32) -> bool {
    count >= FILTER_SEARCH_MIN
}

/// Whether filter choice `label` matches search `query`: a part of it, ignoring case and accents.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn filter_value_matches(label: &str, query: &str) -> bool {
    choice_matcher(query)(label)
}

/// Normalize the query once when searching many choices.
pub fn choice_matcher(query: &str) -> impl Fn(&str) -> bool {
    let q = choice_key(query);
    move |label| q.is_empty() || choice_key(label).contains(&q)
}

pub fn choice_key(text: &str) -> String {
    let plain = crate::merged::plain(text);
    if plain.is_ascii() { plain } else { crate::search::folded(&plain) }
}

/// Hold a long picker's normalized labels while it is open. Only the query and matching
/// positions cross the binding as the listener types.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct ChoiceIndex {
    keys: Vec<String>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl ChoiceIndex {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(labels: Vec<String>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { keys: labels.iter().map(|s| choice_key(s)).collect() })
    }

    pub fn matching(&self, query: String) -> Vec<u32> {
        let q = choice_key(&query);
        self.keys.iter().enumerate().filter(|(_, key)| key.contains(&q)).map(|(i, _)| i as u32).collect()
    }
}

/// Original indices of the choices visible after a search.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn matching_choices(labels: Vec<String>, query: &str) -> Vec<u32> {
    let matches = choice_matcher(query);
    labels.iter().enumerate().filter(|(_, label)| matches(label)).map(|(i, _)| i as u32).collect()
}

/// The songs list's order as it was left (by title the first time), by [`song_sorts`] name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_sort_saved(prefs: std::collections::HashMap<String, String>) -> SongSort {
    prefs.get(SONGS_SORT_KEY).and_then(|n| SongSort::of_name(n)).unwrap_or(SongSort::Title)
}

/// The list setting that remembers the songs list's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_sort_kept(sort: SongSort) -> ListPref {
    ListPref { key: SONGS_SORT_KEY.into(), value: sort.name().into() }
}

// ---- the library ----------------------------------------------------------------

pub use nori_settings::settings_pages::{LibraryDownload, SettingsPart};

/// What the app offers over a profile. A jam guest's is the normal app over the host's library, read
/// only: what it plays or queues is asked of the host, and nothing in it is the account's.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfileRules {
    /// Playing or queueing songs asks the jam's host for them: a tap or Play asks for the song that
    /// would start, Play next and Add to queue for each song.
    pub asks: bool,
    /// A signed-in server library, including the account's shelves, mixes and shuffle.
    pub account: bool,
    /// The server offers Subsonic operations such as saved queues and plugin API calls.
    pub subsonic: bool,
    /// The account's own playlists can be made and changed: songs added and removed, renamed, deleted.
    pub playlists: bool,
    /// Songs, albums and playlists can be kept for offline playback on this device.
    pub downloads: bool,
    pub library_download: LibraryDownload,
    /// A song can start a radio queue from the provider's related tracks.
    pub radio: bool,
    /// The library is kept in the offline index (synced); without it the songs list reads the server a
    /// page at a time.
    pub indexed: bool,
    /// The library is synced again whenever the profile opens or the app comes back: only what changed
    /// is read (local files). Otherwise it is synced while the index is empty, and when asked.
    pub rescans: bool,
    /// The library's sections, in the order their pills run.
    pub sections: Vec<LibrarySection>,
    /// The parts of the settings it opens: a guest's are this device's own, nothing that acts on the
    /// host's account or server.
    pub settings: Vec<SettingsPart>,
    /// Remote control and jams are offered (a guest is in one).
    pub remote: bool,
    /// AutoMix measures the songs ahead here (a guest plays its host's transitions).
    pub measures: bool,
    /// Songs, albums and artists carry seals: the account's favorites, or those kept on this device.
    pub stars: bool,
    /// A seal is kept on this device, not sent: the provider's account can't keep favorites (signed
    /// out, or it has none).
    pub stars_here: bool,
    /// Songs heard are scrobbled: the account keeps plays (a server's, a provider's history).
    pub scrobbles: bool,
    /// Home is the service's own feed (`Read::HomeFeed`), not the library's shelves.
    pub feed: bool,
    /// Home has "For you": nori's mixes, from what plays here and the account's favourites.
    pub mixes: bool,
    /// A song can be shared by a link: a server account's share, or the address a provider names.
    pub shares: bool,
    /// An album or playlist can be shared by a link: a server account's share.
    pub share_pages: bool,
    /// The saved profiles whose servers refuse their login now, this one's or a group's members': each
    /// has to be signed in again.
    pub signed_out: Vec<String>,
    /// The saved profiles, this one or a group's members, whose providers refuse to play music here
    /// without an account.
    pub needs_account: Vec<String>,
}

/// An account's.
impl Default for ProfileRules {
    fn default() -> Self {
        profile_rules(false)
    }
}

const SETTINGS_PARTS: [SettingsPart; 12] = {
    use SettingsPart::*;
    [Profiles, ServerOptions, Look, Playback, Sound, Lyrics, Library, Devices, Streaming, Downloads, Storage, About]
};

/// Shared preferences stay available even when a provider has no account or offline index.
pub fn profile_settings(guest: bool) -> Vec<SettingsPart> {
    use SettingsPart::*;
    SETTINGS_PARTS.into_iter().filter(|p| !guest || !matches!(p, ServerOptions | Library | Devices | Downloads)).collect()
}

/// The rules of a jam `guest`'s profile, or of an account's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_rules(guest: bool) -> ProfileRules {
    use LibrarySection::*;
    let sections = if guest { vec![Albums, Artists, Songs, Genres] } else { vec![Albums, Favourites, Artists, Songs, Playlists, Smart, History, Genres, Decades, Folders, Radio, Downloads] };
    let settings = profile_settings(guest);
    ProfileRules { asks: guest, account: !guest, subsonic: !guest, playlists: !guest, downloads: !guest, library_download: if guest { LibraryDownload::Unsupported } else { LibraryDownload::Indexed }, radio: !guest, indexed: !guest, rescans: false, sections, settings, remote: true, measures: !guest, stars: !guest, stars_here: false, scrobbles: !guest, feed: false, mixes: !guest, shares: !guest, share_pages: !guest, signed_out: Vec::new(), needs_account: Vec::new() }
}

/// What a group offers, its members' rules `members`: whatever any of them offers, its sections and
/// settings in their usual order; a group holds no account of its own, so its seals are its members'.
/// Before its members open, and with none, it offers its own settings alone, the saved profiles among them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_rules(members: Vec<ProfileRules>) -> ProfileRules {
    let any = |f: fn(&ProfileRules) -> bool| members.iter().any(f);
    let all = profile_rules(false);
    ProfileRules {
        asks: false,
        account: any(|r| r.account),
        subsonic: any(|r| r.subsonic),
        playlists: any(|r| r.playlists),
        downloads: any(|r| r.downloads),
        // A group queues its indexed members only. Account downloads belong to the individual profile.
        library_download: if any(|r| r.indexed && r.downloads) { LibraryDownload::Indexed } else { LibraryDownload::Unsupported },
        radio: any(|r| r.radio),
        indexed: any(|r| r.indexed),
        rescans: any(|r| r.rescans),
        sections: all.sections.into_iter().filter(|s| members.iter().any(|r| r.sections.contains(s))).collect(),
        settings: all.settings.into_iter().filter(|s| *s != SettingsPart::Downloads || members.iter().any(|r| r.settings.contains(s))).collect(),
        remote: true,
        measures: true,
        stars: any(|r| r.stars),
        stars_here: false,
        scrobbles: any(|r| r.scrobbles),
        feed: any(|r| r.feed),
        mixes: any(|r| r.mixes),
        shares: any(|r| r.shares),
        share_pages: any(|r| r.share_pages),
        signed_out: members.iter().flat_map(|r| r.signed_out.clone()).collect(),
        needs_account: members.iter().flat_map(|r| r.needs_account.clone()).collect(),
    }
}

/// How many genres an empty search offers as tiles, the biggest first.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn search_genres_shown() -> u32 {
    8
}

/// A decade's years, first and last, from its first year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct YearSpan {
    pub from: u32,
    pub to: u32,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn decade_years(start_year: u32) -> YearSpan {
    YearSpan { from: start_year, to: start_year + 9 }
}

/// Whether the decade from `start`, shown as `label`, matches the decades list's Find `query`. Blank text keeps
/// every decade. Digits, with an optional "s" or "'s", match a year in the decade ("1997", "1990s") or the start
/// of its first year ("198" for the 1980s). Otherwise, or as well, the text matches part of `label`, ignoring case
/// and accents, as Find in Genres does. `label` is the client's translated name for the decade ("1990s",
/// "lata 90."); pass "" for the digits alone.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn decade_matches(start: u32, label: &str, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let digits = query.strip_suffix(['s', 'S']).map(|q| q.strip_suffix(['\'', '’']).unwrap_or(q)).unwrap_or(query);
    let numeric = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (start.to_string().starts_with(digits) || digits.parse::<u32>().is_ok_and(|year| year / 10 * 10 == start));
    numeric || crate::pages::Find::new(query).keeps(&[label])
}

/// The decades of `decades` that match Find `query` ([`decade_matches`]), in their order. `labels` names each
/// decade at the same position, as the client shows it; a missing label matches by the digits alone. Each kept
/// [`Decade`] keeps its `start`, so opening one opens its own years.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn matching_decades(decades: Vec<Decade>, labels: Vec<String>, query: &str) -> Vec<Decade> {
    decades.into_iter().enumerate().filter(|(i, d)| decade_matches(d.start, labels.get(*i).map_or("", String::as_str), query)).map(|(_, d)| d).collect()
}

/// Whether a new radio station can be added: it has a name and its stream is a web address.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn radio_can_add(name: String, url: String) -> bool {
    let url = url.trim();
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    !name.trim().is_empty() && host.is_some_and(|h| !h.is_empty() && !h.starts_with('/'))
}

/// How many items the library's reads ask for at a time.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LibrarySizes {
    /// A server search's first page; the Songs and Albums chips read on a page of the same size at a time
    /// ([`crate::search::PAGED_KINDS`]). YouTube Music lists 20 songs a request, so behind octo-fiesta's
    /// bridge the first answer is not held up by a second.
    pub search_songs: i32,
    pub search_albums: i32,
    pub search_artists: i32,
    /// The offline index's answer to a keystroke.
    pub local_search: u32,
    /// Songs a smart playlist is evaluated to.
    pub smart_songs: u32,
    /// The server's random songs.
    pub random_songs: i32,
    /// Songs per request while the index is synced.
    pub sync_page: u32,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sizes() -> LibrarySizes {
    LibrarySizes { search_songs: 20, search_albums: 20, search_artists: 10, local_search: 30, smart_songs: 500, random_songs: 100, sync_page: 500 }
}

/// How many of a page's `total` songs show (an artist's, search's): a few until Show all is pressed
/// (`all`), as Spotify's Popular does; a list barely past that shows whole, with no Show all.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn songs_shown(total: u32, all: bool) -> u32 {
    const FEW: u32 = 5;
    if all || total <= FEW + 2 { total } else { FEW }
}

/// Page sizes of the long lists. A page shorter than its size is the last one.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn browse_paging() -> Paging {
    Paging { albums: ALBUM_PAGE, songs: SONG_PAGE, history: HISTORY_PAGE }
}

/// The library's song orders, in menu order. Names are also used in saved preferences and requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongSort {
    Title,
    Artist,
    Album,
    Year,
    Added,
    Recent,
    Plays,
    Longest,
}

sort_orders! {
    SongSort {
        Title => "TITLE", Ascending;
        Artist => "ARTIST", Ascending;
        Album => "ALBUM", Ascending;
        Year => "YEAR", Descending;
        Added => "ADDED", Descending;
        Recent => "RECENT", Descending;
        Plays => "PLAYS", Descending;
        Longest => "LONGEST", Descending;
    }
}

pub fn song_sorts() -> &'static [SongSort] {
    SongSort::ALL
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_sort_direction(sort: SongSort) -> SortDirection {
    sort.direction()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn folder_sort_direction(sort: crate::pages::FolderSort) -> SortDirection {
    if sort == crate::pages::FolderSort::Longest { SortDirection::Descending } else { SortDirection::Ascending }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SongsPage {
    pub songs: Vec<Song>,
    /// True when this was the last page.
    pub exhausted: bool,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    /// Where the next page starts; None after the last.
    pub next: Option<HistoryAfter>,
}

/// A place in the history, newest first: listens after it are older. Listens recorded meanwhile come
/// before it, so later pages neither repeat nor skip any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HistoryAfter {
    pub started_ms: i64,
    pub row: i64,
}

/// Whose plays the listening stats count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum StatsSource {
    /// The plays this installation recorded, with the time heard and skips.
    Device,
    /// Account plays from every device. Listening time is estimated from known song lengths.
    ServerAccount,
}

impl StatsSource {
    /// In the order a client offers them.
    pub const ALL: [StatsSource; 2] = [StatsSource::Device, StatsSource::ServerAccount];
}

/// How the server account's play history stands after asking the server for what is new.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ServerHistory {
    /// Up to date.
    Current,
    /// Recent account entries without precise dates or a complete play log.
    Recent,
    /// The source does not offer account history.
    Unsupported,
    /// This source needs a signed-in account to read its history.
    SignInRequired,
    /// No snapshot could be read from the service.
    Failed,
    /// The server did not answer; the plays kept from earlier are counted.
    Unreached,
    /// The server keeps no play history this profile can read (not Navidrome 0.59 or later, an API key
    /// instead of a password, or a login refused).
    Unavailable,
}

/// How far back the listening stats count, in the order a client offers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum StatsPeriod {
    Week,
    Month,
    Year,
    AllTime,
}

impl StatsPeriod {
    pub const ALL: [StatsPeriod; 4] = [StatsPeriod::Week, StatsPeriod::Month, StatsPeriod::Year, StatsPeriod::AllTime];
    /// The period the stats open on.
    pub const OPENED: StatsPeriod = StatsPeriod::Year;

    /// The days it counts back from now; none for all time.
    pub fn days(self) -> Option<u32> {
        match self {
            StatsPeriod::Week => Some(7),
            StatsPeriod::Month => Some(30),
            StatsPeriod::Year => Some(365),
            StatsPeriod::AllTime => None,
        }
    }
}

/// [`StatsPeriod::OPENED`], for the clients that cannot read the constant.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn stats_period_opened() -> StatsPeriod {
    StatsPeriod::OPENED
}

/// What a number under the listening stats' headline counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum StatKind {
    Songs,
    Artists,
    Albums,
    Skips,
    ActiveDays,
    DayStreak,
}

/// A number under the listening stats' headline, and what it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct StatTile {
    pub kind: StatKind,
    pub value: u32,
}

/// The listening stats page.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct StatsPage {
    pub source: StatsSource,
    /// The outcome of an account read made for this page, if any.
    pub server: Option<ServerHistory>,
    /// Whether a date range can be chosen for these plays.
    pub dated: bool,
    pub stats: ListeningStats,
    /// The numbers under the headline, in rows of three; skips only where they are known (this device's).
    pub tiles: Vec<StatTile>,
    /// The busiest hour, 0-23 (the first of equals); none when nothing was played.
    pub busiest_hour: Option<u32>,
    /// The busiest weekday, 0 Monday to 6 Sunday; only with a busiest hour.
    pub busiest_weekday: Option<u32>,
    /// Each hour's bar as a fraction of the busiest hour's.
    pub hours: Vec<f32>,
}

/// The first index of the largest value (Kotlin's `maxByOrNull`).
fn busiest(v: &[u32]) -> Option<usize> {
    v.iter()
        .enumerate()
        .fold(None, |best: Option<(usize, u32)>, (i, &x)| match best {
            Some((_, b)) if b >= x => best,
            _ => Some((i, x)),
        })
        .map(|(i, _)| i)
}

impl StatsPage {
    /// A snapshot of recent account entries, without dates, or the reason it is missing.
    pub fn recent(server: ServerHistory, stats: Option<ListeningStats>) -> Self {
        let mut page = Self::new(StatsSource::ServerAccount, stats.unwrap_or_default());
        page.server = Some(server);
        page.dated = false;
        page.tiles.retain(|t| matches!(t.kind, StatKind::Songs | StatKind::Artists | StatKind::Albums));
        page
    }

    /// The page for `stats`, counted from `source`.
    pub fn new(source: StatsSource, stats: ListeningStats) -> Self {
        let busiest_hour = busiest(&stats.plays_per_hour).filter(|&h| stats.plays_per_hour[h] > 0);
        let busiest_weekday = busiest_hour.and(busiest(&stats.plays_per_weekday)).filter(|&d| d < 7);
        let peak = stats.plays_per_hour.iter().copied().max().unwrap_or(0).max(1) as f32;
        let hours = stats.plays_per_hour.iter().map(|&p| p as f32 / peak).collect();
        let st = &stats;
        let tiles = [
            Some((StatKind::Songs, st.distinct_songs)),
            Some((StatKind::Artists, st.distinct_artists)),
            Some((StatKind::Albums, st.distinct_albums)),
            (source == StatsSource::Device).then_some((StatKind::Skips, st.skips)),
            Some((StatKind::ActiveDays, st.active_days)),
            Some((StatKind::DayStreak, st.longest_streak_days)),
        ];
        let tiles = tiles.into_iter().flatten().map(|(kind, value)| StatTile { kind, value }).collect();
        StatsPage { source, server: None, dated: true, tiles, busiest_hour: busiest_hour.map(|h| h as u32), busiest_weekday: busiest_weekday.map(|d| d as u32), hours, stats }
    }
}

/// Last play in epoch milliseconds, zero for never played. Ties always run A to Z.
pub fn by_last_listen((a, name_a): (i64, &str), (b, name_b): (i64, &str), reversed: bool) -> std::cmp::Ordering {
    (a == 0).cmp(&(b == 0)).then_with(|| if reversed { a.cmp(&b) } else { b.cmp(&a) }).then_with(|| nori_db::natural_cmp(name_a, name_b))
}

/// A genre with songs in the index: its name as tagged, how many songs, and one of their covers.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct GenreTile {
    pub name: String,
    pub song_count: u32,
    pub cover_art: Option<String>,
}

/// A decade that has songs in the index: its first year and how many songs.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Decade {
    pub start: u32,
    pub song_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, album: &str, n: u32) -> Song {
        Song { id: title.into(), title: title.into(), artist: artist.into(), album: album.into(), album_id: Some(album.into()), track: n, ..Default::default() }
    }

    fn titles(songs: &[Song], order: PlaylistSongOrder) -> Vec<&str> {
        playlist_songs_in_order(songs, order).places.iter().map(|&i| songs[i as usize].title.as_str()).collect()
    }

    fn order(sort: PlaylistSongSort, reversed: bool) -> PlaylistSongOrder {
        PlaylistSongOrder { sort, reversed }
    }

    #[test]
    fn playlist_custom_order_reversed_puts_the_latest_additions_first() {
        let songs = [track("one", "A", "X", 1), track("two", "B", "Y", 1), track("three", "C", "Z", 1)];
        assert_eq!(titles(&songs, PlaylistSongOrder::OWN), ["one", "two", "three"]);
        assert_eq!(titles(&songs, order(PlaylistSongSort::Custom, true)), ["three", "two", "one"]);
    }

    #[test]
    fn playlist_sorted_by_album_keeps_each_album_in_track_order_both_ways() {
        let songs = [track("b2", "B", "Beta", 2), track("a1", "A", "Alpha", 1), track("b1", "B", "Beta", 1), track("a2", "A", "Alpha", 2)];
        assert_eq!(titles(&songs, order(PlaylistSongSort::Album, false)), ["a1", "a2", "b1", "b2"]);
        assert_eq!(titles(&songs, order(PlaylistSongSort::Album, true)), ["b1", "b2", "a1", "a2"], "the albums turn, not their tracks");
        assert_eq!(titles(&songs, order(PlaylistSongSort::Artist, true)), ["b1", "b2", "a1", "a2"]);
    }

    #[test]
    fn playlist_sorted_by_date_leaves_undated_songs_last_both_ways() {
        let dated = |title: &str, created: Option<&str>| Song { created: created.map(String::from), ..track(title, "A", title, 1) };
        let songs = [dated("none", None), dated("old", Some("2020-01-01T00:00:00Z")), dated("new", Some("2024-06-01T10:00:00.5Z")), dated("bad", Some("soon"))];
        // Undated songs, an unreadable date among them, follow in album order.
        assert_eq!(titles(&songs, order(PlaylistSongSort::Added, false)), ["new", "old", "bad", "none"]);
        assert_eq!(titles(&songs, order(PlaylistSongSort::Added, true)), ["old", "new", "bad", "none"]);
    }

    #[test]
    fn playlist_offers_favorites_only_where_songs_say_when_they_were_starred() {
        assert!(playlist_songs_in_order(&[track("one", "A", "X", 1)], PlaylistSongOrder::OWN).sorts.is_empty(), "one song has no order to pick");
        let mut songs = vec![track("one", "A", "X", 1), track("two", "B", "Y", 1)];
        assert!(!playlist_songs_in_order(&songs, PlaylistSongOrder::OWN).sorts.contains(&PlaylistSongSort::Favorite));
        // A saved order stays offered so its name shows, and it falls back to the playlist's own order.
        let kept = order(PlaylistSongSort::Favorite, false);
        let left = playlist_songs_in_order(&songs, kept);
        assert!(left.sorts.contains(&PlaylistSongSort::Favorite) && left.places == [0, 1]);
        songs[0].starred_at = Some(1_000);
        songs[1].starred_at = Some(2_000);
        let liked = playlist_songs_in_order(&songs, kept);
        assert!(liked.sorts.contains(&PlaylistSongSort::Favorite));
        assert_eq!(titles(&songs, kept), ["two", "one"], "the latest favorite first");
        for songs in [&songs[..], &songs[..1], &[]] {
            let dated = songs.iter().any(|s| s.starred_at.is_some());
            assert_eq!(playlist_songs_unsorted(songs.len() as u32, dated), playlist_songs_in_order(songs, PlaylistSongOrder::OWN), "told by their count");
        }
        songs[0].starred_at = None;
        songs[1].starred_at = None;
        assert_eq!(playlist_songs_unsorted(2, false), playlist_songs_in_order(&songs, PlaylistSongOrder::OWN));
    }

    #[test]
    fn playlist_orders_are_kept_per_playlist() {
        let server = Playlist { id: "7".into(), ..Default::default() };
        let device = Playlist { id: "7".into(), mixed: true, ..Default::default() };
        let picked = playlist_song_order_picked(PlaylistSongOrder::OWN, PlaylistSongSort::Custom);
        assert_eq!(picked, order(PlaylistSongSort::Custom, true), "tapping the order chosen turns it around");
        assert_eq!(playlist_song_order_picked(picked, PlaylistSongSort::Added), order(PlaylistSongSort::Added, false));
        let kept = playlist_song_order_kept(server.clone(), picked);
        let mut prefs = std::collections::HashMap::from([(kept.key, kept.value)]);
        assert_eq!(playlist_song_order_saved(prefs.clone(), server.clone()), picked);
        assert_eq!(playlist_song_order_saved(prefs.clone(), device), PlaylistSongOrder::OWN, "nori's own playlist 7 is another playlist");
        prefs.values_mut().for_each(|v| *v = "bogus".into());
        assert_eq!(playlist_song_order_saved(prefs, server), PlaylistSongOrder::OWN);
        assert!(PlaylistSongOrder::OWN.is_own() && !picked.is_own());
    }

    #[test]
    fn picking_the_order_again_turns_it_around() {
        let pick = |order, reversed| SortPick { order, reversed };
        for (now, picked, reversible, want) in [
            (pick(0, false), 0, true, pick(0, true)),
            (pick(0, true), 0, true, pick(0, false)),
            (pick(0, true), 2, true, pick(2, false)),
            (pick(5, false), 5, false, pick(5, false)),
        ] {
            assert_eq!(sort_picked(now, picked, reversible), want, "{now:?} tapped {picked}");
        }
        assert_eq!(sort_way(SortDirection::Ascending, true), SortDirection::Descending);
        assert_eq!(sort_way(SortDirection::Shuffled, true), SortDirection::Shuffled);
        let kept = sort_reversed_kept(SortedList::Songs, true);
        let prefs = std::collections::HashMap::from([(kept.key, kept.value)]);
        assert!(sort_reversed_saved(prefs.clone(), SortedList::Songs) && !sort_reversed_saved(prefs, SortedList::Albums));
    }

    #[test]
    fn album_orders_run_the_way_the_songs_list_does() {
        for (album, song) in [(AlbumSort::ByName, "TITLE"), (AlbumSort::ArtistRows, "ARTIST"), (AlbumSort::ByYear, "YEAR"), (AlbumSort::Newest, "ADDED"), (AlbumSort::Recent, "RECENT"), (AlbumSort::Frequent, "PLAYS")] {
            assert_eq!(album_sort_direction(album), song_sort_direction(SongSort::of_name(song).unwrap()), "{album:?}");
        }
        assert_eq!(artist_sort_direction(ArtistSort::ByName), SortDirection::Ascending);
        assert_eq!(artist_sort_direction(ArtistSort::Recent), SortDirection::Descending);
        assert_eq!(artist_sort_direction(ArtistSort::Frequent), SortDirection::Descending);
        assert_eq!(playlist_sort_direction(PlaylistSort::ByName), SortDirection::Ascending);
        assert_eq!(playlist_sort_direction(PlaylistSort::Recent), SortDirection::Descending);
    }

    #[test]
    fn album_pages_go_on_while_full() {
        let next = |sort, favorites, got| next_album_page(sort, favorites, 1000, 500, got);
        assert_eq!(
            [next(AlbumSort::Newest, false, 500), next(AlbumSort::Newest, false, 100), next(AlbumSort::Newest, false, 0), next(AlbumSort::Random, false, 500), next(AlbumSort::ByName, true, 500)],
            [Some(1500), None, None, None, None]
        );
    }

    #[test]
    fn a_page_starting_with_a_listed_album_repeats() {
        let albums = |ids: &[&str]| ids.iter().map(|id| Album { id: id.to_string(), ..Default::default() }).collect::<Vec<_>>();
        let listed = albums(&["a", "b"]);
        assert_eq!([&albums(&["a", "b"]), &albums(&["c", "a"]), &albums(&[])].map(|page| album_page_repeats(&listed, page)), [true, false, false]);
    }

    #[test]
    fn long_song_lists_show_a_few() {
        assert_eq!([songs_shown(40, false), songs_shown(40, true), songs_shown(7, false), songs_shown(8, false), songs_shown(0, false)], [5, 40, 7, 5, 0]);
    }

    #[test]
    fn a_guest_home_shows_the_hosts_album_shelves_only() {
        let every = HomeRow::every().to_vec();
        assert_eq!(home_rows_shown(every.clone(), true), every);
        assert_eq!(home_rows_shown(every, false), [HomeRow::Recent, HomeRow::Newest, HomeRow::Frequent, HomeRow::Random, HomeRow::NewReleases]);
    }

    /// A guest opens this device's settings, and the profiles to switch back with, but nothing of the
    /// host's account or server.
    #[test]
    fn a_guest_opens_only_this_devices_settings() {
        use SettingsPart::*;
        assert_eq!(profile_rules(false).settings, SETTINGS_PARTS);
        assert_eq!(profile_rules(true).settings, [Profiles, Look, Playback, Sound, Lyrics, Streaming, Storage, About]);
    }

    /// An account measures ahead and offers remote control; a guest is in a jam but plays its host's
    /// transitions. Neither's Home is a feed; an account's songs carry hearts, a guest's none.
    #[test]
    fn who_measures_and_who_is_remote() {
        let rules = |r: ProfileRules| (r.remote, r.measures, r.account, r.indexed, r.sections.is_empty(), r.stars, r.feed);
        assert_eq!(rules(profile_rules(false)), (true, true, true, true, false, true, false));
        assert_eq!(rules(profile_rules(true)), (true, false, false, false, false, false, false));
    }

    #[test]
    fn listening_page_reads_numbers() {
        use nori_model::TopEntry;
        let mut hours = vec![0u32; 24];
        hours[9] = 5;
        hours[21] = 10;
        hours[22] = 10;
        let stats = ListeningStats {
            plays_per_hour: hours,
            plays_per_weekday: vec![1, 0, 0, 0, 4, 4, 0],
            top_artists: vec![TopEntry { listened_ms: 187_900, ..Default::default() }],
            ..Default::default()
        };
        let p = StatsPage::new(StatsSource::Device, stats);
        // The first of equal peaks, as `maxByOrNull` picks.
        assert_eq!((p.busiest_hour, p.busiest_weekday), (Some(21), Some(4)));
        assert_eq!((p.hours[9], p.hours[21], p.hours[0]), (0.5, 1.0, 0.0));
        // Nothing played: no chart and nothing to say about it, and no dividing by nothing.
        let none = StatsPage::new(StatsSource::Device, ListeningStats { plays_per_hour: vec![0; 24], plays_per_weekday: vec![0; 7], ..Default::default() });
        assert_eq!((none.busiest_hour, none.busiest_weekday, none.hours[3]), (None, None, 0.0));
    }

    #[test]
    fn skips_are_counted_only_on_this_device() {
        let stats = ListeningStats { distinct_songs: 3, skips: 2, longest_streak_days: 4, plays_per_hour: vec![0; 24], plays_per_weekday: vec![0; 7], ..Default::default() };
        let kinds = |source| StatsPage::new(source, stats.clone()).tiles.iter().map(|t| (t.kind, t.value)).collect::<Vec<_>>();
        use StatKind::*;
        assert_eq!(kinds(StatsSource::Device), [(Songs, 3), (Artists, 0), (Albums, 0), (Skips, 2), (ActiveDays, 0), (DayStreak, 4)]);
        assert_eq!(kinds(StatsSource::ServerAccount), [(Songs, 3), (Artists, 0), (Albums, 0), (ActiveDays, 0), (DayStreak, 4)]);
    }

    #[test]
    fn row_pages() {
        let albums = |sort, size, follows_stars| Some(HomeShelf::Albums { sort, size, follows_stars });
        let songs = |limit| Some(HomeShelf::Songs { sort: "playCount".into(), descending: true, limit });
        let whole = Some(HomeShelf::Playlists { take: i32::MAX as u32 });
        // Row, offset, page: the first is the shelf's own, read as Home reads it.
        let cases = [
            (HomeRow::Newest, 0, albums(AlbumSort::Newest, 20, false)),
            (HomeRow::Newest, 20, albums(AlbumSort::Newest, 60, false)),
            (HomeRow::NewReleases, 0, albums(AlbumSort::NewReleases, 20, false)),
            (HomeRow::NewReleases, 20, albums(AlbumSort::NewReleases, 60, false)),
            (HomeRow::Recent, 0, albums(AlbumSort::Recent, 20, false)),
            (HomeRow::Recent, 120, albums(AlbumSort::Recent, 60, false)),
            (HomeRow::Frequent, 0, albums(AlbumSort::Frequent, 20, false)),
            (HomeRow::Frequent, 20, albums(AlbumSort::Frequent, 60, false)),
            (HomeRow::Starred, 0, albums(AlbumSort::Starred, 20, true)),
            (HomeRow::Starred, 20, albums(AlbumSort::Starred, 60, true)),
            (HomeRow::Random, 0, albums(AlbumSort::Random, 20, false)),
            (HomeRow::Random, 20, None),
            (HomeRow::TopSongs, 0, songs(20)),
            (HomeRow::TopSongs, 20, songs(60)),
            (HomeRow::Playlists, 0, whole),
            (HomeRow::Playlists, 60, None),
        ];
        for (row, offset, want) in cases {
            assert_eq!(home_row_page(row, offset), want, "{row:?} at {offset}");
            if offset == 0 && row != HomeRow::Playlists {
                assert_eq!(home_shelves(vec![row]), [want.unwrap()], "Home's first page of {row:?}");
            }
        }
        // A page as long as asked for may have more after it; a shorter one, or a whole list, is the last.
        for (shelf, got, more) in [
            (albums(AlbumSort::Recent, 60, false), 60, true),
            (albums(AlbumSort::Recent, 60, false), 59, false),
            (Some(HomeShelf::Songs { sort: "title".into(), descending: false, limit: 60 }), 60, true),
            (Some(HomeShelf::Songs { sort: "title".into(), descending: false, limit: 60 }), 3, false),
            (Some(HomeShelf::Playlists { take: 20 }), 20, false),
        ] {
            assert_eq!(home_row_more(shelf.clone().unwrap(), got), more, "{shelf:?} after {got}");
        }
    }

    /// A group offers what any member offers, in the usual order, its seals its members'; before they
    /// open, its own settings alone.
    #[test]
    fn a_group_offers_what_its_members_do() {
        use LibrarySection::*;
        let service = ProfileRules { playlists: false, downloads: false, indexed: false, feed: true, sections: vec![Albums, Artists, Playlists], settings: vec![SettingsPart::Look], ..profile_rules(false) };
        let server = ProfileRules { feed: false, mixes: false, stars_here: true, sections: vec![Songs, Albums, Downloads], ..profile_rules(false) };
        let g = group_rules(vec![service, server]);
        assert!(g.playlists && g.downloads && g.indexed && g.feed && g.mixes && !g.stars_here && !g.asks);
        assert_eq!(g.sections, [Albums, Artists, Songs, Playlists, Downloads]);
        let alone = group_rules(Vec::new());
        assert!(!alone.account && !alone.playlists && alone.sections.is_empty());
        assert_eq!(alone.settings, SETTINGS_PARTS.into_iter().filter(|p| *p != SettingsPart::Downloads).collect::<Vec<_>>());
    }

    #[test]
    fn shelves_and_rows() {
        let s = home_shelves(vec![HomeRow::Starred, HomeRow::Recent, HomeRow::TopSongs, HomeRow::Playlists]);
        assert_eq!(s[0], HomeShelf::Albums { sort: AlbumSort::Starred, size: 20, follows_stars: true });
        assert_eq!(s[1], HomeShelf::Albums { sort: AlbumSort::Recent, size: 20, follows_stars: false });
        assert_eq!(s[2], HomeShelf::Songs { sort: "playCount".into(), descending: true, limit: 20 });
        assert_eq!(s[3], HomeShelf::Playlists { take: 20 });

        // Songs are rows and the albums played lately tiles, but two dense shelves never stand together.
        use HomeRow::{Newest as O, Recent as R, TopSongs as S};
        use HomeShape::{Cards, Songs, Tiles};
        let cases: [(&[HomeRow], &[HomeShape]); 5] = [
            (&[O, R, O, S], &[Cards, Tiles, Cards, Songs]),
            (&[R, S, O], &[Tiles, Cards, Cards]),
            (&[S, R, S], &[Songs, Cards, Songs]),
            (&[S, O, S], &[Songs, Cards, Songs]),
            (&[], &[]),
        ];
        for (rows, shapes) in cases {
            assert_eq!(home_shapes(rows.to_vec()), shapes, "{rows:?}");
        }
        assert_eq!(home_shapes(HomeRow::FRESH.to_vec()), [Tiles, Cards, Songs, Cards, Cards, Cards, Cards, Cards], "a new install's Home");

    }

    #[test]
    fn library_sections_listed() {
        use LibrarySection::*;
        assert_eq!(library_sections_shown(profile_rules(false).sections), [All, Albums, Favourites, Artists, Songs, Playlists, Genres, Decades, Folders, Radio], "every listed one an account offers, in order");
        assert_eq!(library_sections_shown(vec![Downloads, Songs, Smart, Albums, Folders]), [Albums, Songs, Folders], "only what is offered, and only the page's rows");
        assert_eq!(library_sections_shown(vec![Playlists, Albums]), [All, Albums, Playlists], "All with the playlists or the favorites alone");
    }

    #[test]
    fn album_direction_follows_the_selected_order() {
        let mut prefs = std::collections::HashMap::new();
        for (sort, way) in [
            (AlbumSort::ArtistRows, SortDirection::Ascending),
            (AlbumSort::ArtistRows, SortDirection::Descending),
            (AlbumSort::ByYear, SortDirection::Descending),
            (AlbumSort::ByYear, SortDirection::Ascending),
            (AlbumSort::Random, SortDirection::Shuffled),
            (AlbumSort::Random, SortDirection::Shuffled),
        ] {
            let order = AlbumOrder::saved(prefs.clone(), true).picked(sort, true);
            for p in order.kept() {
                prefs.insert(p.key, p.value);
            }
            assert_eq!(AlbumOrder::saved(prefs.clone(), true), order);
            assert_eq!(order.way(sort), way);
            let guest = AlbumOrder::saved(prefs.clone(), false);
            assert!(!guest.picked(sort, false).reversed);
        }
    }

    #[test]
    fn album_orders_keep_server_names() {
        use std::collections::HashMap;
        assert_eq!(album_sort_saved(HashMap::new()), AlbumSort::ByName);
        let kept = album_sort_kept(AlbumSort::Frequent);
        assert_eq!((kept.key.as_str(), kept.value.as_str()), ("albums.sort", "frequent"));
        assert_eq!(album_sort_saved(HashMap::from([(kept.key, kept.value)])), AlbumSort::Frequent);
        assert_eq!(album_sort_saved(HashMap::from([("albums.sort".to_string(), "byYear".to_string())])), AlbumSort::ByYear);
        let rows = album_sort_kept(AlbumSort::ArtistRows);
        assert_eq!(album_sort_saved(HashMap::from([(rows.key, rows.value)])), AlbumSort::ArtistRows, "kept apart from ByArtist");
        let plain = album_sort_kept(AlbumSort::ByArtist);
        assert_eq!(album_sort_saved(HashMap::from([(plain.key, plain.value)])), AlbumSort::ArtistRows, "a plain A-Z by artist is shown as shelves");
        let favorites = album_sort_kept(AlbumSort::Starred);
        assert_eq!(album_sort_saved(HashMap::from([(favorites.key, favorites.value)])), AlbumSort::ByName, "favorites are a filter now");
        assert_eq!(AlbumSort::ArtistRows.api(), "alphabeticalByArtist");
        assert_eq!(song_sort_saved(HashMap::new()), SongSort::Title);
        assert_eq!(song_sort_saved(HashMap::from([("songs.sort".to_string(), "PLAYS".to_string())])), SongSort::Plays);
        assert_eq!(song_sort_saved(HashMap::from([("songs.sort".to_string(), "GONE".to_string())])), SongSort::Title);
        assert_eq!(song_sort_kept(SongSort::Year), ListPref { key: "songs.sort".into(), value: "YEAR".into() });
    }

    #[test]
    fn artist_rows_start_where_the_artist_changes() {
        let album = |artist: &str, id: Option<&str>| Album { artist: artist.into(), artist_id: id.map(String::from), ..Default::default() };
        let albums = vec![
            album("A", Some("1")),
            album("A", Some("1")),
            album("A", Some("2")),
            album("B", None),
            album("B", None),
            album("B", Some("3")),
            album("C", None),
        ];
        assert_eq!(artist_rows(albums), [0, 2, 3, 6], "same name, another id: another row; one id missing: by name");
        assert!(artist_rows(Vec::new()).is_empty());
    }

    #[test]
    fn decades_and_radio_urls() {
        assert_eq!(decade_years(1990), YearSpan { from: 1990, to: 1999 });
        assert!(radio_can_add("FIP".into(), "https://x".into()));
        assert!(!radio_can_add(" ".into(), "https://x".into()));
        assert!(!radio_can_add("FIP".into(), "ftp://x".into()));
        assert!(!radio_can_add("FIP".into(), "https://".into()), "no address yet");
    }

    #[test]
    fn playlists_split_by_owner() {
        let p = |id: &str, owner: Option<&str>, read_only: Option<bool>, mixed: bool| Playlist {
            id: id.into(),
            name: id.into(),
            owner: owner.map(String::from),
            read_only,
            mixed,
            ..Default::default()
        };
        let list = vec![
            p("own", Some("Alice"), None, false),
            p("smart", Some("alice"), Some(true), false),
            p("no-owner", None, None, false),
            p("blank-owner", Some("  "), None, false),
            p("mixed", Some("bob"), None, true),
            p("theirs-1", Some("bob"), None, false),
            p("theirs-2", Some("carol"), Some(true), false),
            p("writable", Some("Alice"), Some(false), false),
        ];
        let s = split_playlists(list.clone(), |p| playlist_is_shared(p, Some("alice".into())));
        assert_eq!(s.mine.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["own", "smart", "no-owner", "blank-owner", "mixed", "writable"]);
        assert_eq!(s.shared.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["theirs-1", "theirs-2"]);
        // A source with no username: unowned, mixed and those the source lets the account change are own.
        let anon = split_playlists(list, |p| playlist_is_shared(p, None));
        assert_eq!(anon.mine.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["no-owner", "blank-owner", "mixed", "writable"]);
        assert_eq!(anon.shared.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["own", "smart", "theirs-1", "theirs-2"]);
    }

    #[test]
    fn sort_menus_restore_typed_orders_and_reject_unknown_picks() {
        let mut prefs = std::collections::HashMap::new();
        for menu in [SortMenu::SONGS, SortMenu::ARTISTS, SortMenu::PLAYLISTS, SortMenu::GENRES, SortMenu::LIBRARY] {
            for &(name, direction) in menu.all.iter().rev() {
                let picked = menu.pick(&mut prefs, name).unwrap();
                assert_eq!(picked, menu.saved(&prefs));
                assert_eq!(menu.all[picked.order as usize].0, name);
                assert!(!picked.reversed);
                assert_eq!(menu.pick(&mut prefs, name).unwrap().reversed, direction != SortDirection::Shuffled);
            }
            let before = prefs.clone();
            assert!(menu.pick(&mut prefs, "missing").is_none());
            assert_eq!(prefs, before);
        }
        assert_eq!(song_sort_saved(prefs.clone()), SongSort::Title);
        assert!(sort_reversed_saved(prefs, SortedList::Songs));
    }

    #[test]
    fn changing_one_filter_keeps_the_others_and_find() {
        let mut filter = LibraryFilter { find: "live".into(), ..Default::default() };
        FilterField::Genre.set(&mut filter, "Jazz");
        FilterField::Year.set(&mut filter, "1994");
        FilterField::Compilation.set(&mut filter, "0");
        assert_eq!((filter.year_from, filter.year_to, filter.compilation), (1994, 1994, Some(false)));
        assert_eq!(FilterField::Compilation.current(&filter).as_deref(), Some("0"));
        let filter = filter_picked(filter, FilterField::Year, None);
        let filter = filter_picked(filter, FilterField::Compilation, None);
        assert_eq!(filter, LibraryFilter { genre: Some("Jazz".into()), find: "live".into(), ..Default::default() });
    }

    #[test]
    fn filter_value_search() {
        assert!(!filter_search_offered(FILTER_SEARCH_MIN - 1));
        assert!(filter_search_offered(FILTER_SEARCH_MIN));
        assert!(filter_value_matches("Post-Punk", ""));
        assert!(filter_value_matches("Post-Punk", "  punk "));
        assert!(filter_value_matches("Rock ’n’ Roll", "rock 'n'"));
        assert!(filter_value_matches("1994", "94"));
        assert!(!filter_value_matches("Ambient", "jazz"));
        assert!(filter_value_matches("Białas", "bialas"));
        let labels = vec!["Automatic".into(), "Türkiye".into(), "Rock ’n’ Roll".into(), "Białas".into()];
        assert_eq!(matching_choices(labels.clone(), "turk"), [1]);
        let index = ChoiceIndex::new(labels.clone());
        for query in ["turk", "rock 'n'", " BIALAS ", "", "absent"] {
            assert_eq!(index.matching(query.into()), matching_choices(labels.clone(), query));
        }
    }

    #[test]
    fn a_page_of_songs_opens_on_albums_until_left_on_songs() {
        use std::collections::HashMap;
        let held = ScopeSummary { albums: 2, artists: 1, songs: 3, ..ScopeSummary::default() };
        let loose = ScopeSummary { songs: 3, ..ScopeSummary::default() };
        let unfiled = ScopeSummary { artists: 1, songs: 3, ..ScopeSummary::default() };
        assert_eq!(songs_views(&held), [SongsView::Albums, SongsView::Artists, SongsView::Songs]);
        assert_eq!(songs_views(&unfiled), [SongsView::Artists, SongsView::Songs], "no album, but artists");
        assert_eq!(songs_views(&loose), [], "neither: the songs alone, no choice");
        assert_eq!(songs_views(&ScopeSummary::default()), [], "no index");
        assert_eq!(songs_view_shown(SongsView::Artists, &held), SongsView::Artists);
        assert_eq!(songs_view_saved(HashMap::new()), SongsView::Albums, "albums the first time");
        let kept = songs_view_kept(SongsView::Songs);
        assert_eq!((kept.key.as_str(), kept.value.as_str()), ("songs.view", "songs"));
        let left = songs_view_saved(HashMap::from([(kept.key, kept.value)]));
        assert_eq!(left, SongsView::Songs);
        assert_eq!(songs_view_shown(SongsView::Albums, &loose), SongsView::Songs, "a page with no albums shows its songs");
        assert_eq!(songs_view_saved(HashMap::from([("songs.view".into(), "bogus".into())])), SongsView::Albums);
    }

    #[test]
    fn a_pages_lists_are_the_librarys_with_its_genre_or_years_locked() {
        let jazz = genre_scope("Jazz".into());
        let picked = LibraryFilter { genre: Some("Rock".into()), year_from: 1959, year_to: 1959, mood: Some("Calm".into()), ..LibraryFilter::default() };
        assert_eq!(scoped(jazz.clone(), picked.clone()), LibraryFilter { genre: Some("Jazz".into()), ..picked.clone() }, "the genre stays the page's");
        let sixties = decade_scope(1960);
        assert_eq!((sixties.year_from, sixties.year_to), (1960, 1969));
        assert_eq!(scoped(sixties.clone(), LibraryFilter::default()), sixties, "nothing picked: the decade");
        let year = LibraryFilter { year_from: 1965, year_to: 1965, ..LibraryFilter::default() };
        assert_eq!(scoped(sixties, year.clone()), year, "one of its years picked");
    }

    #[test]
    fn genre_sort_orders_and_persists() {
        use std::collections::HashMap;
        assert_eq!(genre_sorts(), [GenreSort::Songs, GenreSort::ByName]);
        assert_eq!(genre_sort_direction(GenreSort::Songs), SortDirection::Descending);
        assert_eq!(genre_sort_direction(GenreSort::ByName), SortDirection::Ascending);
        assert_eq!(genre_sort_saved(HashMap::new()), GenreSort::Songs);
        assert_eq!(genre_sort_saved(HashMap::from([("genres.sort".into(), "bogus".into())])), GenreSort::Songs);
        let kept = genre_sort_kept(GenreSort::ByName);
        assert_eq!((kept.key.as_str(), kept.value.as_str()), ("genres.sort", "name"));
        assert_eq!(genre_sort_saved(HashMap::from([(kept.key, kept.value)])), GenreSort::ByName);
        let rev = sort_reversed_kept(SortedList::Genres, true);
        assert_eq!((rev.key.as_str(), rev.value.as_str()), ("genres.reversed", "1"));
        assert!(sort_reversed_saved(HashMap::from([(rev.key, rev.value)]), SortedList::Genres));

        let g = |name: &str, song_count: u32| Genre { name: name.into(), song_count, album_count: 0 };
        let list = vec![g("Rock", 10), g("ambient", 10), g("Rap", 400), g("Jazz", 2)];
        let names = |v: Vec<Genre>| v.into_iter().map(|g| g.name).collect::<Vec<_>>();
        assert_eq!(names(sort_genres(list.clone(), GenreSort::Songs, false)), ["Rap", "ambient", "Rock", "Jazz"]);
        assert_eq!(names(sort_genres(list.clone(), GenreSort::Songs, true)), ["Jazz", "ambient", "Rock", "Rap"]);
        assert_eq!(names(sort_genres(list.clone(), GenreSort::ByName, false)), ["ambient", "Jazz", "Rap", "Rock"]);
        assert_eq!(names(sort_genres(list, GenreSort::ByName, true)), ["Rock", "Rap", "Jazz", "ambient"]);

        let tiles = vec![
            GenreTile { name: "Rock".into(), song_count: 10, cover_art: None },
            GenreTile { name: "Rap".into(), song_count: 400, cover_art: None },
        ];
        assert_eq!(sort_genre_tiles(tiles, GenreSort::Songs, false)[0].name, "Rap");
    }

    fn starts(v: &[Decade]) -> Vec<u32> {
        v.iter().map(|d| d.start).collect()
    }

    fn decade_list() -> Vec<Decade> {
        [(1990, 4), (2020, 1), (1970, 2), (2010, 9), (1980, 3)].into_iter().map(|(start, song_count)| Decade { start, song_count }).collect()
    }

    /// The decades list runs newest first, and a tap on its one order turns it around and back without
    /// losing a decade or its song count.
    #[test]
    fn decades_run_newest_first_and_turn_around() {
        assert_eq!(decade_sorts(), [DecadeSort::Decade]);
        assert_eq!(DecadeSort::of_name(DecadeSort::Decade.name()), Some(DecadeSort::Decade));
        assert_eq!(DecadeSort::of_name("bogus"), None);
        assert_eq!(decade_sort_direction(DecadeSort::Decade), SortDirection::Descending);

        let newest = sort_decades(decade_list(), DecadeSort::Decade, false);
        assert_eq!(starts(&newest), [2020, 2010, 1990, 1980, 1970]);
        assert_eq!(starts(&sort_decades(decade_list(), DecadeSort::Decade, true)), [1970, 1980, 1990, 2010, 2020]);

        let mut pick = SortPick { order: 0, reversed: false };
        let mut shown = newest.clone();
        for (way, first) in [(SortDirection::Ascending, 1970), (SortDirection::Descending, 2020)] {
            pick = sort_picked(pick, 0, decade_sort_direction(DecadeSort::Decade) != SortDirection::Shuffled);
            assert_eq!(sort_way(decade_sort_direction(DecadeSort::Decade), pick.reversed), way);
            shown = sort_decades(shown, DecadeSort::Decade, pick.reversed);
            assert_eq!(shown[0].start, first);
        }
        assert!(!pick.reversed, "turned twice: back to the newest first");
        assert_eq!(shown, newest, "every decade again, each with its songs");
    }

    /// Find in Decades: a year, a decade or the start of one by its digits, or the client's label.
    #[test]
    fn decades_match_years_decades_and_labels() {
        let cases: &[(&str, &[u32])] = &[
            ("1990", &[1990]),
            ("1990s", &[1990]),
            ("1990's", &[1990]),
            ("1997", &[1990]),
            (" 1997 ", &[1990]),
            ("198", &[1980]),
            ("19", &[1990, 1980, 1970]),
            ("2", &[2020, 2010]),
            ("90s", &[1990]),
            ("2031", &[]),
            ("1899", &[]),
            ("19901", &[]),
            ("jazz", &[]),
        ];
        let ordered = sort_decades(decade_list(), DecadeSort::Decade, false);
        let labels: Vec<String> = ordered.iter().map(|d| format!("{}s", d.start)).collect();
        for &(query, want) in cases {
            assert_eq!(starts(&matching_decades(ordered.clone(), labels.clone(), query)), want, "{query:?}");
        }

        // A translated label is matched as Find in Genres matches a name: any part, ignoring case and accents.
        let polish: Vec<String> = ordered.iter().map(|d| format!("Lata {}.", d.start % 100)).collect();
        assert_eq!(starts(&matching_decades(ordered.clone(), polish.clone(), "lata 9")), [1990]);
        assert_eq!(starts(&matching_decades(ordered.clone(), polish.clone(), "1997")), [1990], "the digits match whatever the label");
        assert!(decade_matches(2000, "Années 2000", "annees"));
        assert!(decade_matches(1990, "", "1990s") && !decade_matches(1990, "", "nineties"), "no label: the digits alone");
        assert_eq!(starts(&matching_decades(ordered.clone(), Vec::new(), "198")), [1980], "missing labels");
    }

    /// Blank Find keeps the whole list in its order; a match keeps each decade's own years for its page.
    #[test]
    fn clearing_decade_find_keeps_the_whole_ordered_list() {
        let ordered = sort_decades(decade_list(), DecadeSort::Decade, true);
        let labels: Vec<String> = ordered.iter().map(|d| format!("{}s", d.start)).collect();
        for blank in ["", "  "] {
            assert_eq!(matching_decades(ordered.clone(), labels.clone(), blank), ordered);
        }
        let found = matching_decades(ordered.clone(), labels.clone(), "1997");
        assert_eq!(found, [Decade { start: 1990, song_count: 4 }]);
        assert_eq!(decade_years(found[0].start), YearSpan { from: 1990, to: 1999 }, "the 1990s open, not the decade at the found row's place");
        assert!(matching_decades(Vec::new(), Vec::new(), "1997").is_empty());
    }
}
