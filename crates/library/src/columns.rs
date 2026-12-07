//! Which columns a table of songs, albums or playlists shows, how wide each is, and the data each cell
//! holds. The settings choose the columns once; every client lays them out and words their values.

use std::cmp::Ordering;

use nori_model::{Album, Playlist, Song};
use nori_settings::settings::{AlbumColumn, PlaylistColumn, SongColumn};

use crate::browse::{album_sort_direction, song_sort_direction, sort_way, AlbumSort, SortDirection};
use crate::menus::PageKind;

/// A fixed column's size class, or a text column's share of the free width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ColumnWidth {
    Time,
    /// A flag: a favorite, a public playlist.
    Favorite,
    Rating,
    Year,
    /// A count: plays, songs.
    Plays,
    Bpm,
    Format,
    Date,
    /// This text column's part of the width left by the fixed ones; the shares of a table sum to 100.
    Share(u32),
}

/// What one cell holds, for a song, an album or a playlist: data only, no words. Missing when the item has
/// no value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongCell {
    Text(String),
    Seconds(u32),
    Count(u32),
    /// The server's date as it sent it.
    Date(String),
    Rating(u8),
    Format { codec: String, kbps: u32 },
    Flag(bool),
    Missing,
}

/// `chosen` for `page`: the page about an album or artist leaves that column out.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn columns_for(page: PageKind, chosen: Vec<SongColumn>) -> Vec<SongColumn> {
    let subject = match page {
        PageKind::Album => Some(SongColumn::Album),
        PageKind::Artist => Some(SongColumn::Artist),
        PageKind::Playlist | PageKind::Mix { .. } | PageKind::Smart { .. } | PageKind::Songs | PageKind::Search => None,
    };
    chosen.into_iter().filter(|c| Some(*c) != subject).collect()
}

/// How wide a column is: a fixed size class, or the weight of a text column's share of the free width.
enum Size {
    Fixed(ColumnWidth),
    Text(u32),
}

fn song_size(column: SongColumn) -> Size {
    match column {
        SongColumn::Title => Size::Text(40),
        SongColumn::Artist | SongColumn::Album => Size::Text(30),
        SongColumn::AlbumArtist | SongColumn::Genre => Size::Text(20),
        SongColumn::Time => Size::Fixed(ColumnWidth::Time),
        SongColumn::Favorite => Size::Fixed(ColumnWidth::Favorite),
        SongColumn::Rating => Size::Fixed(ColumnWidth::Rating),
        SongColumn::Year => Size::Fixed(ColumnWidth::Year),
        SongColumn::Plays => Size::Fixed(ColumnWidth::Plays),
        SongColumn::Bpm => Size::Fixed(ColumnWidth::Bpm),
        SongColumn::Format => Size::Fixed(ColumnWidth::Format),
        SongColumn::Added | SongColumn::LastPlayed => Size::Fixed(ColumnWidth::Date),
    }
}

fn album_size(column: AlbumColumn) -> Size {
    match column {
        AlbumColumn::Title => Size::Text(40),
        AlbumColumn::Artist => Size::Text(30),
        AlbumColumn::Genre => Size::Text(20),
        AlbumColumn::Year => Size::Fixed(ColumnWidth::Year),
        AlbumColumn::Songs | AlbumColumn::Plays => Size::Fixed(ColumnWidth::Plays),
        AlbumColumn::Time => Size::Fixed(ColumnWidth::Time),
        AlbumColumn::Added => Size::Fixed(ColumnWidth::Date),
        AlbumColumn::Rating => Size::Fixed(ColumnWidth::Rating),
        AlbumColumn::Favorite => Size::Fixed(ColumnWidth::Favorite),
    }
}

fn playlist_size(column: PlaylistColumn) -> Size {
    match column {
        PlaylistColumn::Title => Size::Text(40),
        PlaylistColumn::Owner => Size::Text(20),
        PlaylistColumn::Comment => Size::Text(30),
        PlaylistColumn::Songs => Size::Fixed(ColumnWidth::Plays),
        PlaylistColumn::Time => Size::Fixed(ColumnWidth::Time),
        PlaylistColumn::Public => Size::Fixed(ColumnWidth::Favorite),
    }
}

/// The width of each of `columns`, in their order: the fixed classes as they are, and the text columns
/// sharing the width left over, 100 between them.
fn shares<C>(columns: Vec<C>, size: fn(C) -> Size) -> Vec<ColumnWidth> {
    let sizes: Vec<Size> = columns.into_iter().map(size).collect();
    let total: u32 = sizes.iter().map(|s| if let Size::Text(weight) = s { *weight } else { 0 }).sum();
    let last_text = sizes.iter().rposition(|s| matches!(s, Size::Text(_)));
    let mut given = 0;
    sizes
        .into_iter()
        .enumerate()
        .map(|(i, size)| match size {
            Size::Fixed(width) => width,
            Size::Text(weight) => {
                let share = if Some(i) == last_text { 100 - given } else { weight * 100 / total };
                given += share;
                ColumnWidth::Share(share)
            }
        })
        .collect()
}

/// The width of each of `columns`, in their order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn column_shares(columns: Vec<SongColumn>) -> Vec<ColumnWidth> {
    shares(columns, song_size)
}

/// The width of each of an album table's `columns`, in their order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_column_shares(columns: Vec<AlbumColumn>) -> Vec<ColumnWidth> {
    shares(columns, album_size)
}

/// The width of each of a playlist table's `columns`, in their order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_column_shares(columns: Vec<PlaylistColumn>) -> Vec<ColumnWidth> {
    shares(columns, playlist_size)
}

/// `text` as a cell, or Missing when it is empty.
fn text_or_missing(text: &str) -> SongCell {
    if text.is_empty() { SongCell::Missing } else { SongCell::Text(text.to_string()) }
}

/// What one cell of `column` holds for `song`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn cell(song: &Song, column: SongColumn) -> SongCell {
    match column {
        SongColumn::Title => text_or_missing(&song.title),
        SongColumn::Artist => text_or_missing(&song.artist),
        SongColumn::Album => text_or_missing(&song.album),
        SongColumn::AlbumArtist => song.album_artist.as_deref().map_or(SongCell::Missing, text_or_missing),
        SongColumn::Year => if song.year == 0 { SongCell::Missing } else { SongCell::Count(song.year) },
        SongColumn::Genre => song.genre.as_deref().map_or(SongCell::Missing, text_or_missing),
        SongColumn::Time => SongCell::Seconds(song.duration),
        SongColumn::Plays => SongCell::Count(song.play_count),
        SongColumn::Rating => if song.user_rating == 0 { SongCell::Missing } else { SongCell::Rating(song.user_rating) },
        SongColumn::Format => {
            if song.suffix.is_empty() && song.bit_rate == 0 {
                SongCell::Missing
            } else {
                SongCell::Format { codec: song.suffix.clone(), kbps: song.bit_rate }
            }
        }
        SongColumn::Added => song.created.clone().map_or(SongCell::Missing, SongCell::Date),
        SongColumn::LastPlayed => song.played.clone().map_or(SongCell::Missing, SongCell::Date),
        SongColumn::Bpm => if song.bpm == 0 { SongCell::Missing } else { SongCell::Count(song.bpm) },
        SongColumn::Favorite => SongCell::Flag(song.starred),
    }
}

/// What one cell of `column` holds for `album`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_cell(album: &Album, column: AlbumColumn) -> SongCell {
    match column {
        AlbumColumn::Title => text_or_missing(&album.name),
        AlbumColumn::Artist => text_or_missing(&album.artist),
        AlbumColumn::Year => if album.year == 0 { SongCell::Missing } else { SongCell::Count(album.year) },
        AlbumColumn::Genre => album.genre.as_deref().map_or(SongCell::Missing, text_or_missing),
        AlbumColumn::Songs => SongCell::Count(album.song_count),
        AlbumColumn::Time => SongCell::Seconds(album.duration),
        AlbumColumn::Added => album.created.clone().map_or(SongCell::Missing, SongCell::Date),
        AlbumColumn::Plays => SongCell::Count(album.play_count),
        AlbumColumn::Rating => if album.user_rating == 0 { SongCell::Missing } else { SongCell::Rating(album.user_rating) },
        AlbumColumn::Favorite => SongCell::Flag(album.starred),
    }
}

/// What one cell of `column` holds for `playlist`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_cell(playlist: &Playlist, column: PlaylistColumn) -> SongCell {
    match column {
        PlaylistColumn::Title => text_or_missing(&playlist.name),
        PlaylistColumn::Owner => playlist.owner.as_deref().map_or(SongCell::Missing, text_or_missing),
        PlaylistColumn::Songs => SongCell::Count(playlist.song_count),
        PlaylistColumn::Time => SongCell::Seconds(playlist.duration),
        PlaylistColumn::Public => SongCell::Flag(playlist.public),
        PlaylistColumn::Comment => playlist.comment.as_deref().map_or(SongCell::Missing, text_or_missing),
    }
}

/// The first two of `kept` after `title`, leaving out `seal`, which the row already draws.
fn details_after<C: Copy + PartialEq>(kept: &[C], title: C, seal: Option<C>) -> Vec<C> {
    let Some(title) = kept.iter().position(|c| *c == title) else {
        return Vec::new();
    };
    kept[title + 1..].iter().copied().filter(|c| Some(*c) != seal).take(2).collect()
}

/// The line under a song's title on a phone: the first two chosen columns after the title that
/// `columns_for` keeps, leaving out the seal, which the row already draws.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn row_details(chosen: Vec<SongColumn>, page: PageKind) -> Vec<SongColumn> {
    details_after(&columns_for(page, chosen), SongColumn::Title, Some(SongColumn::Favorite))
}

/// `chosen` for the albums `page` lists: an artist's releases leave out the artist.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_columns_for(page: PageKind, chosen: Vec<AlbumColumn>) -> Vec<AlbumColumn> {
    let subject = (page == PageKind::Artist).then_some(AlbumColumn::Artist);
    chosen.into_iter().filter(|c| Some(*c) != subject).collect()
}

/// The line under an album's title in a list: the first two chosen columns after the title that
/// `album_columns_for` keeps, leaving out the seal.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_row_details(chosen: Vec<AlbumColumn>, page: PageKind) -> Vec<AlbumColumn> {
    details_after(&album_columns_for(page, chosen), AlbumColumn::Title, Some(AlbumColumn::Favorite))
}

/// The line under a playlist's title in a list: the first two chosen columns after the title.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_row_details(chosen: Vec<PlaylistColumn>) -> Vec<PlaylistColumn> {
    details_after(&chosen, PlaylistColumn::Title, None)
}

// ---- column heads -------------------------------------------------------------

/// A list ordered by `column`: from its start (A, the fewest, the oldest) or, while `descending`, from
/// its end. Only the Rust clients use the heads, so none of this crosses the FFI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order<C> {
    pub column: C,
    pub descending: bool,
}

/// What a column head shows and does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head<C> {
    pub column: C,
    /// A click on the head orders the list by this column.
    pub sortable: bool,
    /// The list is in this column's order.
    pub lit: bool,
    /// The way it runs while lit.
    pub descending: bool,
}

/// An order the source of a list applies: `sort` is its name for the order, turned around while `reversed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served<S> {
    pub sort: S,
    pub reversed: bool,
}

/// The heads of a list in `now`, where `sortable` columns can order it.
fn heads<C: Copy + PartialEq>(columns: Vec<C>, sortable: impl Fn(C) -> bool, now: Option<Order<C>>) -> Vec<Head<C>> {
    columns
        .into_iter()
        .map(|column| {
            let sortable = sortable(column);
            let lit = sortable && now.is_some_and(|o| o.column == column);
            Head { column, sortable, lit, descending: lit && now.is_some_and(|o| o.descending) }
        })
        .collect()
}

/// The order after a click on `column`'s head: its own way first (`first_descending`), then the other. With
/// `back`, a click on the second way ends the order, else it returns to the first.
fn clicked<C: Copy + PartialEq>(now: Option<Order<C>>, column: C, first_descending: bool, back: bool) -> Option<Order<C>> {
    match now {
        Some(o) if o.column == column => (o.descending == first_descending || !back).then_some(Order { column, descending: !o.descending }),
        _ => Some(Order { column, descending: first_descending }),
    }
}

/// The heads of a list the source orders: `sort_for` is the order a column asks for, `descending` the way
/// `now` runs.
fn served_heads<C: Copy, S: PartialEq>(columns: Vec<C>, sort_for: impl Fn(C) -> Option<S>, now: &S, descending: bool) -> Vec<Head<C>> {
    columns
        .into_iter()
        .map(|column| {
            let sort = sort_for(column);
            let lit = sort.as_ref() == Some(now);
            Head { column, sortable: sort.is_some(), lit, descending: lit && descending }
        })
        .collect()
}

/// The order after a click on a head that asks for `sort`: it starts in its own way, and a second click turns
/// it around.
fn served_clicked<S: PartialEq>(sort: S, now: &Served<S>) -> Served<S> {
    let reversed = sort == now.sort && !now.reversed;
    Served { sort, reversed }
}

/// The order a column's head asks of the server for a list of albums.
pub fn album_sort_for(column: AlbumColumn) -> Option<AlbumSort> {
    match column {
        AlbumColumn::Title => Some(AlbumSort::ByName),
        AlbumColumn::Artist => Some(AlbumSort::ByArtist),
        AlbumColumn::Year => Some(AlbumSort::ByYear),
        AlbumColumn::Added => Some(AlbumSort::Newest),
        AlbumColumn::Plays => Some(AlbumSort::Frequent),
        // The server's genre order lists one genre's albums, not every album by genre.
        AlbumColumn::Genre | AlbumColumn::Songs | AlbumColumn::Time | AlbumColumn::Rating | AlbumColumn::Favorite => None,
    }
}

/// Artists in rows are the artist order, drawn differently.
fn album_sort_plain(sort: AlbumSort) -> AlbumSort {
    if sort == AlbumSort::ArtistRows { AlbumSort::ByArtist } else { sort }
}

/// The heads of an album table whose list the server orders as `now`.
pub fn served_album_heads(columns: Vec<AlbumColumn>, now: &Served<AlbumSort>) -> Vec<Head<AlbumColumn>> {
    let sort = album_sort_plain(now.sort);
    let descending = sort_way(album_sort_direction(sort), now.reversed) == SortDirection::Descending;
    served_heads(columns, album_sort_for, &sort, descending)
}

/// The order after a click on an album table's head; None when the column asks for none.
pub fn served_album_clicked(now: &Served<AlbumSort>, column: AlbumColumn) -> Option<Served<AlbumSort>> {
    let plain = Served { sort: album_sort_plain(now.sort), reversed: now.reversed };
    album_sort_for(column).map(|sort| served_clicked(sort, &plain))
}

/// The name of the songs list's order (`song_sorts`) a column's head asks for.
pub fn song_sort_for(column: SongColumn) -> Option<&'static str> {
    match column {
        SongColumn::Title => Some("TITLE"),
        SongColumn::Artist => Some("ARTIST"),
        SongColumn::Album => Some("ALBUM"),
        SongColumn::Year => Some("YEAR"),
        SongColumn::Added => Some("ADDED"),
        SongColumn::Plays => Some("PLAYS"),
        SongColumn::Time => Some("LONGEST"),
        SongColumn::AlbumArtist | SongColumn::Genre | SongColumn::Rating | SongColumn::Format | SongColumn::LastPlayed | SongColumn::Bpm | SongColumn::Favorite => None,
    }
}

/// The heads of the songs list, ordered as `now` (a name from `song_sorts`).
pub fn served_song_heads(columns: Vec<SongColumn>, now: &Served<String>) -> Vec<Head<SongColumn>> {
    let descending = sort_way(song_sort_direction(now.sort.clone()), now.reversed) == SortDirection::Descending;
    served_heads(columns, |c| song_sort_for(c).map(String::from), &now.sort, descending)
}

/// The order after a click on the songs list's head; None when the column asks for none.
pub fn served_song_clicked(now: &Served<String>, column: SongColumn) -> Option<Served<String>> {
    song_sort_for(column).map(|sort| served_clicked(sort.to_string(), now))
}

/// Whether a column's own order starts from its end: the most, the newest, the best.
fn song_starts_descending(column: SongColumn) -> bool {
    matches!(column, SongColumn::Year | SongColumn::Time | SongColumn::Plays | SongColumn::Rating | SongColumn::Added | SongColumn::LastPlayed | SongColumn::Bpm | SongColumn::Favorite)
}

fn album_starts_descending(column: AlbumColumn) -> bool {
    matches!(column, AlbumColumn::Year | AlbumColumn::Songs | AlbumColumn::Time | AlbumColumn::Added | AlbumColumn::Plays | AlbumColumn::Rating | AlbumColumn::Favorite)
}

fn playlist_starts_descending(column: PlaylistColumn) -> bool {
    matches!(column, PlaylistColumn::Songs | PlaylistColumn::Time | PlaylistColumn::Public)
}

/// The heads of a table the client orders itself (`now`; None: the list's own order). Every column orders it.
pub fn order_heads<C: Copy + PartialEq>(columns: Vec<C>, now: Option<Order<C>>) -> Vec<Head<C>> {
    heads(columns, |_| true, now)
}

/// The order after a click on a head of a table of songs: its way, the other, then the page's own order.
pub fn song_clicked(now: Option<Order<SongColumn>>, column: SongColumn) -> Option<Order<SongColumn>> {
    clicked(now, column, song_starts_descending(column), true)
}

/// The order after a click on a head of a table of albums: its way, the other, then the list's own order.
pub fn album_clicked(now: Option<Order<AlbumColumn>>, column: AlbumColumn) -> Option<Order<AlbumColumn>> {
    clicked(now, column, album_starts_descending(column), true)
}

/// The order after a click on a head of a table of playlists: its way, the other, then the playlist order.
pub fn playlist_clicked(now: Option<Order<PlaylistColumn>>, column: PlaylistColumn) -> Option<Order<PlaylistColumn>> {
    clicked(now, column, playlist_starts_descending(column), true)
}

/// What the playlist order menu offers, in its order: the playlist order, then these columns.
pub const PLAYLIST_ORDERS: [Option<PlaylistColumn>; 5] =
    [None, Some(PlaylistColumn::Title), Some(PlaylistColumn::Owner), Some(PlaylistColumn::Songs), Some(PlaylistColumn::Time)];

/// The order after `column` is picked from the playlist order menu: its way, or the other when it already
/// is the order. The playlist order itself is `None`.
pub fn playlist_picked(now: Option<Order<PlaylistColumn>>, column: PlaylistColumn) -> Option<Order<PlaylistColumn>> {
    clicked(now, column, playlist_starts_descending(column), false)
}

/// What a cell compares by: text without its case, numbers, dates as their text, a flag with the off first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Text(String),
    Number(u64),
    Flag(bool),
    Format(String, u32),
}

fn key(cell: SongCell) -> Option<Key> {
    match cell {
        SongCell::Text(text) => Some(Key::Text(text.to_lowercase())),
        SongCell::Date(date) => Some(Key::Text(date)),
        SongCell::Seconds(n) | SongCell::Count(n) => Some(Key::Number(n.into())),
        SongCell::Rating(n) => Some(Key::Number(n.into())),
        SongCell::Format { codec, kbps } => Some(Key::Format(codec.to_lowercase(), kbps)),
        SongCell::Flag(on) => Some(Key::Flag(on)),
        SongCell::Missing => None,
    }
}

/// `items` ordered by their cell, stable: equal ones keep their order, either way. What has no value comes
/// last.
fn sorted_by<T>(items: Vec<T>, descending: bool, cell: impl Fn(&T) -> SongCell) -> Vec<T> {
    let mut keyed: Vec<(Option<Key>, T)> = items.into_iter().map(|item| (key(cell(&item)), item)).collect();
    keyed.sort_by(|(a, _), (b, _)| match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(a),
        (Some(a), Some(b)) => a.cmp(b),
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
    });
    keyed.into_iter().map(|(_, item)| item).collect()
}

/// `songs` ordered by `column`.
pub fn page_songs_sorted(songs: Vec<Song>, column: SongColumn, descending: bool) -> Vec<Song> {
    sorted_by(songs, descending, |s| cell(s, column))
}

/// `albums` ordered by `column`.
pub fn albums_sorted(albums: Vec<Album>, column: AlbumColumn, descending: bool) -> Vec<Album> {
    sorted_by(albums, descending, |a| album_cell(a, column))
}

/// `playlists` ordered by `order`; none leaves them in the playlist order they came in.
pub fn playlists_sorted(playlists: Vec<Playlist>, order: Option<Order<PlaylistColumn>>) -> Vec<Playlist> {
    match order {
        Some(o) => sorted_by(playlists, o.descending, |p| playlist_cell(p, o.column)),
        None => playlists,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SongColumn::*;

    fn song() -> Song {
        Song {
            id: "1".into(),
            title: "Nightfall".into(),
            artist: "Ann".into(),
            album: "First".into(),
            album_artist: Some("The Band".into()),
            duration: 245,
            year: 1997,
            genre: Some("Jazz".into()),
            suffix: "flac".into(),
            bit_rate: 1_411,
            user_rating: 4,
            starred: true,
            created: Some("2025-01-02T03:04:05Z".into()),
            play_count: 12,
            played: Some("2025-02-03T04:05:06Z".into()),
            bpm: 93,
            ..Song::default()
        }
    }

    fn plain() -> Song {
        Song::default()
    }

    #[test]
    fn a_table_leaves_out_what_its_page_is_about() {
        let chosen = vec![Title, Artist, Album, Time, Favorite];
        let album = [Title, Artist, Time, Favorite];
        let artist = [Title, Album, Time, Favorite];
        let list = [Title, Artist, Album, Time, Favorite];
        let cases = [
            (PageKind::Album, &album[..]),
            (PageKind::Artist, &artist[..]),
            (PageKind::Playlist, &list[..]),
            (PageKind::Songs, &list[..]),
            (PageKind::Search, &list[..]),
            (PageKind::Mix { refreshable: true }, &list[..]),
            (PageKind::Smart { editable: false }, &list[..]),
        ];
        for (page, want) in cases {
            assert_eq!(columns_for(page, chosen.clone()), want, "{page:?}");
        }
    }

    #[test]
    fn text_columns_share_the_free_width() {
        let shares = |columns: &[SongColumn]| -> (Vec<ColumnWidth>, u32) {
            let widths = column_shares(columns.to_vec());
            let sum: u32 = widths.iter().map(|w| if let ColumnWidth::Share(s) = w { *s } else { 0 }).sum();
            (widths, sum)
        };
        assert_eq!(
            shares(&[Title, Artist, Album, Time, Favorite]),
            (vec![ColumnWidth::Share(40), ColumnWidth::Share(30), ColumnWidth::Share(30), ColumnWidth::Time, ColumnWidth::Favorite], 100),
            "today's 40/30/30 split"
        );
        assert_eq!(shares(&[Title]).0, [ColumnWidth::Share(100)]);
        for set in [
            vec![Title, Artist, Album, AlbumArtist, Genre],
            vec![Title, Genre, Time],
            vec![Title, Artist, Album],
            vec![Genre],
        ] {
            let (_, sum) = shares(&set);
            assert_eq!(sum, 100, "{set:?}");
        }
        assert_eq!(shares(&[Time, Favorite]), (vec![ColumnWidth::Time, ColumnWidth::Favorite], 0), "no text columns to share");
        assert_eq!(shares(&[Added, LastPlayed]).0, [ColumnWidth::Date, ColumnWidth::Date]);
    }

    #[test]
    fn a_cell_holds_the_songs_data() {
        let s = song();
        let cases = [
            (Title, SongCell::Text("Nightfall".into())),
            (Artist, SongCell::Text("Ann".into())),
            (Album, SongCell::Text("First".into())),
            (AlbumArtist, SongCell::Text("The Band".into())),
            (Year, SongCell::Count(1997)),
            (Genre, SongCell::Text("Jazz".into())),
            (Time, SongCell::Seconds(245)),
            (Plays, SongCell::Count(12)),
            (Rating, SongCell::Rating(4)),
            (Format, SongCell::Format { codec: "flac".into(), kbps: 1411 }),
            (Added, SongCell::Date("2025-01-02T03:04:05Z".into())),
            (LastPlayed, SongCell::Date("2025-02-03T04:05:06Z".into())),
            (Bpm, SongCell::Count(93)),
            (Favorite, SongCell::Flag(true)),
        ];
        for (column, want) in cases {
            assert_eq!(cell(&s, column), want, "{column:?}");
        }

        // A song without a field says so, except what is true at zero (its plays) and the seal.
        let s = plain();
        let cases = [
            (Title, SongCell::Missing),
            (Artist, SongCell::Missing),
            (Album, SongCell::Missing),
            (AlbumArtist, SongCell::Missing),
            (Year, SongCell::Missing),
            (Genre, SongCell::Missing),
            (Time, SongCell::Seconds(0)),
            (Plays, SongCell::Count(0)),
            (Rating, SongCell::Missing),
            (Format, SongCell::Missing),
            (Added, SongCell::Missing),
            (LastPlayed, SongCell::Missing),
            (Bpm, SongCell::Missing),
            (Favorite, SongCell::Flag(false)),
        ];
        for (column, want) in cases {
            assert_eq!(cell(&s, column), want, "missing {column:?}");
        }
        // A favorite and a play count of zero are values, not missing ones.
        assert_eq!(cell(&Song { starred: false, ..plain() }, Favorite), SongCell::Flag(false));
        assert_eq!(cell(&Song { genre: Some(String::new()), ..plain() }, Genre), SongCell::Missing);
    }

    #[test]
    fn a_row_shows_two_details_after_its_title() {
        let chosen = vec![Title, Artist, Album, Time, Favorite];
        assert_eq!(row_details(chosen.clone(), PageKind::Playlist), [Artist, Album]);
        assert_eq!(row_details(chosen.clone(), PageKind::Album), [Artist, Time], "the album is the page's own");
        assert_eq!(row_details(chosen.clone(), PageKind::Artist), [Album, Time], "the artist is the page's own");
        // The seal is drawn already; two details come next.
        let picked = vec![Title, Favorite, Genre, Year, Bpm];
        assert_eq!(row_details(picked, PageKind::Songs), [Genre, Year]);
        // A title moved last leaves nothing after it.
        assert_eq!(row_details(vec![Artist, Album, Title], PageKind::Playlist), Vec::<SongColumn>::new());
    }

    use AlbumColumn as A;
    use PlaylistColumn as P;

    fn album() -> nori_model::Album {
        nori_model::Album {
            name: "First".into(),
            artist: "Ann".into(),
            song_count: 11,
            duration: 2_580,
            year: 1997,
            genre: Some("Jazz".into()),
            starred: true,
            user_rating: 5,
            play_count: 40,
            created: Some("2025-01-02T03:04:05Z".into()),
            ..nori_model::Album::default()
        }
    }

    fn playlist() -> Playlist {
        Playlist {
            name: "Road".into(),
            owner: Some("sam".into()),
            comment: Some("For the car".into()),
            public: true,
            song_count: 30,
            duration: 7_200,
            ..Playlist::default()
        }
    }

    #[test]
    fn an_album_cell_holds_the_albums_data() {
        let cases = [
            (A::Title, SongCell::Text("First".into()), SongCell::Missing),
            (A::Artist, SongCell::Text("Ann".into()), SongCell::Missing),
            (A::Year, SongCell::Count(1997), SongCell::Missing),
            (A::Genre, SongCell::Text("Jazz".into()), SongCell::Missing),
            (A::Songs, SongCell::Count(11), SongCell::Count(0)),
            (A::Time, SongCell::Seconds(2_580), SongCell::Seconds(0)),
            (A::Added, SongCell::Date("2025-01-02T03:04:05Z".into()), SongCell::Missing),
            (A::Plays, SongCell::Count(40), SongCell::Count(0)),
            (A::Rating, SongCell::Rating(5), SongCell::Missing),
            (A::Favorite, SongCell::Flag(true), SongCell::Flag(false)),
        ];
        assert_eq!(cases.len(), AlbumColumn::every().len(), "every column is checked");
        for (column, want, bare) in cases {
            assert_eq!(album_cell(&album(), column), want, "{column:?}");
            assert_eq!(album_cell(&nori_model::Album::default(), column), bare, "missing {column:?}");
        }
        assert_eq!(album_cell(&nori_model::Album { genre: Some(String::new()), ..album() }, A::Genre), SongCell::Missing);
    }

    #[test]
    fn a_playlist_cell_holds_the_playlists_data() {
        let cases = [
            (P::Title, SongCell::Text("Road".into()), SongCell::Missing),
            (P::Owner, SongCell::Text("sam".into()), SongCell::Missing),
            (P::Songs, SongCell::Count(30), SongCell::Count(0)),
            (P::Time, SongCell::Seconds(7_200), SongCell::Seconds(0)),
            (P::Public, SongCell::Flag(true), SongCell::Flag(false)),
            (P::Comment, SongCell::Text("For the car".into()), SongCell::Missing),
        ];
        assert_eq!(cases.len(), PlaylistColumn::every().len(), "every column is checked");
        for (column, want, bare) in cases {
            assert_eq!(playlist_cell(&playlist(), column), want, "{column:?}");
            assert_eq!(playlist_cell(&Playlist::default(), column), bare, "missing {column:?}");
        }
        assert_eq!(playlist_cell(&Playlist { comment: Some(String::new()), ..playlist() }, P::Comment), SongCell::Missing);
    }

    #[test]
    fn album_and_playlist_text_columns_share_the_free_width() {
        let share_sum = |widths: &[ColumnWidth]| widths.iter().map(|w| if let ColumnWidth::Share(s) = w { *s } else { 0 }).sum::<u32>();
        assert_eq!(
            album_column_shares(AlbumColumn::FRESH.to_vec()),
            [ColumnWidth::Share(57), ColumnWidth::Share(43), ColumnWidth::Year, ColumnWidth::Plays, ColumnWidth::Time, ColumnWidth::Favorite],
            "title and artist split the width 40/30"
        );
        assert_eq!(
            playlist_column_shares(PlaylistColumn::FRESH.to_vec()),
            [ColumnWidth::Share(66), ColumnWidth::Share(34), ColumnWidth::Plays, ColumnWidth::Time],
            "title and owner split the width 40/20"
        );
        assert_eq!(album_column_shares(vec![A::Added, A::Rating, A::Songs]), [ColumnWidth::Date, ColumnWidth::Rating, ColumnWidth::Plays], "no text to share");
        assert_eq!(playlist_column_shares(vec![P::Public]), [ColumnWidth::Favorite]);
        for set in [vec![A::Title], vec![A::Title, A::Artist, A::Genre], vec![A::Genre, A::Plays, A::Title], AlbumColumn::every().to_vec()] {
            assert_eq!(share_sum(&album_column_shares(set.clone())), 100, "{set:?}");
        }
        for set in [vec![P::Title], vec![P::Comment, P::Owner, P::Title], PlaylistColumn::every().to_vec()] {
            assert_eq!(share_sum(&playlist_column_shares(set.clone())), 100, "{set:?}");
        }
    }

    #[test]
    fn an_artists_releases_leave_out_the_artist() {
        let chosen = vec![A::Title, A::Artist, A::Year, A::Favorite];
        assert_eq!(album_columns_for(PageKind::Artist, chosen.clone()), [A::Title, A::Year, A::Favorite]);
        for page in [PageKind::Album, PageKind::Playlist, PageKind::Songs, PageKind::Search, PageKind::Mix { refreshable: false }, PageKind::Smart { editable: true }] {
            assert_eq!(album_columns_for(page, chosen.clone()), chosen, "{page:?}");
        }
    }

    #[test]
    fn a_list_row_shows_two_details_after_its_title() {
        let chosen = vec![A::Title, A::Artist, A::Year, A::Songs, A::Favorite];
        assert_eq!(album_row_details(chosen.clone(), PageKind::Search), [A::Artist, A::Year]);
        assert_eq!(album_row_details(chosen, PageKind::Artist), [A::Year, A::Songs], "the artist is the page's own");
        assert_eq!(album_row_details(vec![A::Title, A::Favorite, A::Genre, A::Plays, A::Time], PageKind::Search), [A::Genre, A::Plays], "the seal is drawn already");
        assert_eq!(album_row_details(vec![A::Artist, A::Title], PageKind::Search), Vec::<AlbumColumn>::new(), "a title moved last leaves nothing after it");
        assert_eq!(playlist_row_details(PlaylistColumn::FRESH.to_vec()), [P::Owner, P::Songs]);
        assert_eq!(playlist_row_details(vec![P::Songs, P::Title, P::Public, P::Comment]), [P::Public, P::Comment]);
        assert_eq!(playlist_row_details(vec![P::Owner, P::Title]), Vec::<PlaylistColumn>::new());
    }

    fn served<S>(sort: S, reversed: bool) -> Served<S> {
        Served { sort, reversed }
    }

    /// `(lit, descending)` of each head that sorts, None for one that doesn't.
    fn lit_of<C>(heads: &[Head<C>]) -> Vec<Option<(bool, bool)>> {
        heads.iter().map(|h| h.sortable.then_some((h.lit, h.descending))).collect()
    }

    #[test]
    fn a_head_asks_for_its_columns_order() {
        let albums = [
            (A::Title, Some(AlbumSort::ByName)),
            (A::Artist, Some(AlbumSort::ByArtist)),
            (A::Year, Some(AlbumSort::ByYear)),
            (A::Genre, None),
            (A::Songs, None),
            (A::Time, None),
            (A::Added, Some(AlbumSort::Newest)),
            (A::Plays, Some(AlbumSort::Frequent)),
            (A::Rating, None),
            (A::Favorite, None),
        ];
        assert_eq!(albums.len(), AlbumColumn::every().len(), "every column is checked");
        for (column, want) in albums {
            assert_eq!(album_sort_for(column), want, "{column:?}");
        }
        let asked: Vec<_> = SongColumn::every().iter().filter_map(|c| song_sort_for(*c).map(|name| (*c, name))).collect();
        let want = [(Title, "TITLE"), (Artist, "ARTIST"), (Album, "ALBUM"), (Year, "YEAR"), (Time, "LONGEST"), (Plays, "PLAYS"), (Added, "ADDED")];
        assert_eq!(asked.len(), want.len());
        assert!(want.iter().all(|pair| asked.contains(pair)), "{asked:?}");
        let offered: Vec<String> = crate::browse::song_sorts().into_iter().map(|o| o.name).collect();
        assert!(asked.iter().all(|(_, name)| offered.iter().any(|o| o == name)) && asked.len() == offered.len(), "each order of the songs list has a head");
    }

    #[test]
    fn a_served_albums_heads_light_and_turn() {
        let heads = |sort, reversed, columns: &[AlbumColumn]| lit_of(&served_album_heads(columns.to_vec(), &served(sort, reversed)));
        let table = [
            (AlbumSort::ByName, false, vec![Some((true, false)), None, Some((false, false))]),
            (AlbumSort::ByName, true, vec![Some((true, true)), None, Some((false, false))]),
            (AlbumSort::ByYear, false, vec![Some((false, false)), None, Some((true, true))]),
            (AlbumSort::ByYear, true, vec![Some((false, false)), None, Some((true, false))]),
            (AlbumSort::Random, false, vec![Some((false, false)), None, Some((false, false))]),
        ];
        for (sort, reversed, want) in table {
            assert_eq!(heads(sort, reversed, &[A::Title, A::Songs, A::Year]), want, "{sort:?} reversed {reversed}");
        }
        assert_eq!(heads(AlbumSort::ArtistRows, false, &[A::Artist]), [Some((true, false))], "artists in rows are the artist order");

        let click = |sort, reversed, column| served_album_clicked(&served(sort, reversed), column);
        assert_eq!(click(AlbumSort::ByName, false, A::Title), Some(served(AlbumSort::ByName, true)), "a second click flips the way");
        assert_eq!(click(AlbumSort::ByName, true, A::Title), Some(served(AlbumSort::ByName, false)));
        assert_eq!(click(AlbumSort::ByName, true, A::Year), Some(served(AlbumSort::ByYear, false)), "another starts in its own way");
        assert_eq!(click(AlbumSort::ArtistRows, false, A::Artist), Some(served(AlbumSort::ByArtist, true)));
        assert_eq!(click(AlbumSort::ByName, false, A::Songs), None, "nothing to ask for");
    }

    #[test]
    fn the_songs_lists_heads_light_and_turn() {
        let columns = vec![Title, Plays, Genre, Time];
        let heads = |sort: &str, reversed| lit_of(&served_song_heads(columns.clone(), &served(sort.to_string(), reversed)));
        assert_eq!(heads("PLAYS", false), [Some((false, false)), Some((true, true)), None, Some((false, false))]);
        assert_eq!(heads("PLAYS", true), [Some((false, false)), Some((true, false)), None, Some((false, false))]);
        assert_eq!(heads("TITLE", false), [Some((true, false)), Some((false, false)), None, Some((false, false))]);
        assert_eq!(heads("LONGEST", false)[3], Some((true, true)), "Time is the longest first");
        let click = |sort: &str, reversed, column| served_song_clicked(&served(sort.to_string(), reversed), column);
        assert_eq!(click("PLAYS", false, Plays), Some(served("PLAYS".to_string(), true)));
        assert_eq!(click("PLAYS", true, Title), Some(served("TITLE".to_string(), false)));
        assert_eq!(click("TITLE", false, Genre), None);
    }

    fn order<C>(column: C, descending: bool) -> Option<Order<C>> {
        Some(Order { column, descending })
    }

    #[test]
    fn a_click_flips_then_returns_to_the_pages_order() {
        let mut now = None;
        for (column, want) in [
            (Title, order(Title, false)),
            (Title, order(Title, true)),
            (Title, None),
            (Plays, order(Plays, true)),
            (Plays, order(Plays, false)),
            (Title, order(Title, false)),
            (Plays, order(Plays, true)),
            (Plays, order(Plays, false)),
            (Plays, None),
        ] {
            now = song_clicked(now, column);
            assert_eq!(now, want, "{column:?}");
        }
        let mut now = None;
        for (column, want) in [(A::Year, order(A::Year, true)), (A::Year, order(A::Year, false)), (A::Year, None), (A::Artist, order(A::Artist, false))] {
            now = album_clicked(now, column);
            assert_eq!(now, want, "{column:?}");
        }
    }

    #[test]
    fn a_playlist_head_turns_and_ends_in_the_playlist_order() {
        let mut now = None;
        for (column, want) in [
            (P::Title, order(P::Title, false)),
            (P::Title, order(P::Title, true)),
            (P::Title, None),
            (P::Songs, order(P::Songs, true)),
            (P::Songs, order(P::Songs, false)),
            (P::Comment, order(P::Comment, false)),
            (P::Songs, order(P::Songs, true)),
            (P::Songs, order(P::Songs, false)),
            (P::Songs, None),
        ] {
            now = playlist_clicked(now, column);
            assert_eq!(now, want, "{column:?}");
        }
    }

    #[test]
    fn the_playlist_order_menu_turns_a_column_and_never_ends_it() {
        let mut now = None;
        for (column, want) in [
            (P::Title, order(P::Title, false)),
            (P::Title, order(P::Title, true)),
            (P::Title, order(P::Title, false)),
            (P::Time, order(P::Time, true)),
            (P::Time, order(P::Time, false)),
        ] {
            now = playlist_picked(now, column);
            assert_eq!(now, want, "{column:?}");
        }
    }

    #[test]
    fn a_head_is_lit_for_the_order_of_its_column() {
        let lit = lit_of(&order_heads(vec![Title, Plays, Genre], Some(Order { column: Plays, descending: true })));
        assert_eq!(lit, [Some((false, false)), Some((true, true)), Some((false, false))], "every column of a local list sorts");
        let page_own = lit_of(&order_heads(vec![A::Title, A::Songs], None));
        assert_eq!(page_own, [Some((false, false)), Some((false, false))], "none is lit in the page's own order");
        let playlists = lit_of(&order_heads(vec![P::Title, P::Public], order(P::Title, true)));
        assert_eq!(playlists, [Some((true, true)), Some((false, false))]);
    }

    fn ids<T>(items: &[T], id: impl Fn(&T) -> &str) -> Vec<String> {
        items.iter().map(|i| id(i).to_string()).collect()
    }

    #[test]
    fn songs_sort_by_their_cell() {
        let song = |id: &str, title: &str, year: u32, duration: u32, rating: u8, starred: bool| Song { id: id.into(), title: title.into(), year, duration, user_rating: rating, starred, ..Song::default() };
        let songs = vec![
            song("1", "banana", 1990, 200, 3, false),
            song("2", "Apple", 0, 0, 0, true),
            song("3", "", 2001, 200, 5, true),
            song("4", "apple", 1990, 90, 0, false),
            song("5", "Cherry", 2001, 300, 3, false),
        ];
        let by = |column, descending| ids(&page_songs_sorted(songs.clone(), column, descending), |s| &s.id);
        // Case does not count, ties keep their order, what has no value comes last.
        assert_eq!(by(Title, false), ["2", "4", "1", "5", "3"]);
        assert_eq!(by(Title, true), ["5", "1", "2", "4", "3"], "ties keep their order turned around too");
        assert_eq!(by(Year, false), ["1", "4", "3", "5", "2"]);
        assert_eq!(by(Year, true), ["3", "5", "1", "4", "2"]);
        assert_eq!(by(Time, false), ["2", "4", "1", "3", "5"], "a length of zero is a value");
        assert_eq!(by(Rating, true), ["3", "1", "5", "2", "4"]);
        assert_eq!(by(Favorite, true), ["2", "3", "1", "4", "5"], "the favorites first");
        assert_eq!(by(Favorite, false), ["1", "4", "5", "2", "3"]);
    }

    #[test]
    fn albums_sort_by_their_cell() {
        let album = |id: &str, genre: Option<&str>, created: Option<&str>, songs: u32| nori_model::Album { id: id.into(), genre: genre.map(Into::into), created: created.map(Into::into), song_count: songs, ..nori_model::Album::default() };
        let albums = vec![
            album("1", Some("Rock"), Some("2025-03-01T00:00:00Z"), 9),
            album("2", None, Some("2024-12-31T23:59:59Z"), 9),
            album("3", Some("jazz"), None, 12),
            album("4", Some("Blues"), Some("2025-03-01T00:00:00Z"), 4),
        ];
        let by = |column, descending| ids(&albums_sorted(albums.clone(), column, descending), |a| &a.id);
        assert_eq!(by(A::Genre, false), ["4", "3", "1", "2"]);
        assert_eq!(by(A::Genre, true), ["1", "3", "4", "2"], "missing stays last");
        assert_eq!(by(A::Added, false), ["2", "1", "4", "3"], "dates read as they are written");
        assert_eq!(by(A::Added, true), ["1", "4", "2", "3"]);
        assert_eq!(by(A::Songs, true), ["3", "1", "2", "4"]);
    }

    #[test]
    fn playlists_sort_by_their_cell() {
        let playlist = |id: &str, owner: Option<&str>, public: bool, songs: u32| Playlist { id: id.into(), owner: owner.map(Into::into), public, song_count: songs, ..Playlist::default() };
        let playlists = vec![playlist("1", Some("sam"), false, 5), playlist("2", None, true, 5), playlist("3", Some("Al"), true, 2)];
        let by = |column, descending| ids(&playlists_sorted(playlists.clone(), order(column, descending)), |p| &p.id);
        assert_eq!(by(P::Owner, false), ["3", "1", "2"]);
        assert_eq!(by(P::Owner, true), ["1", "3", "2"]);
        assert_eq!(by(P::Public, true), ["2", "3", "1"]);
        assert_eq!(by(P::Songs, false), ["3", "1", "2"], "equal counts keep their order");
        assert_eq!(by(P::Comment, false), ["1", "2", "3"], "none has a comment");
        assert_eq!(ids(&playlists_sorted(playlists.clone(), None), |p| &p.id), ["1", "2", "3"], "no order leaves them as given");
        let reversed: Vec<_> = playlists.iter().rev().cloned().collect();
        assert_eq!(ids(&playlists_sorted(reversed, None), |p| &p.id), ["3", "2", "1"]);
    }
}
