//! Which columns a song table shows, how wide each is, and the data each cell holds. The settings
//! choose the columns once; every client lays them out and words their values.

use nori_model::Song;
use nori_settings::settings::SongColumn;

use crate::menus::PageKind;

/// A fixed column's size class, or a text column's share of the free width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ColumnWidth {
    Number,
    Cover,
    Time,
    Favorite,
    Rating,
    Year,
    Plays,
    Bpm,
    Format,
    Date,
    /// This text column's part of the width left by the fixed ones; the shares of a table sum to 100.
    Share(u32),
}

/// What one cell of `column` holds for `song`: data only, no words. Missing when the song has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongCell {
    Text(String),
    Seconds(u32),
    Count(u32),
    /// The server's date as it sent it.
    Date(String),
    Rating(u8),
    Format { codec: String, kbps: u32, hz: u32 },
    Flag(bool),
    Missing,
}

/// `chosen` for `page`: the page about an album or artist leaves that column out, and the one leading
/// slot is the number on an album and the cover elsewhere.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn columns_for(page: PageKind, chosen: Vec<SongColumn>) -> Vec<SongColumn> {
    let (subject, other_leading) = match page {
        PageKind::Album => (Some(SongColumn::Album), SongColumn::Cover),
        PageKind::Artist => (Some(SongColumn::Artist), SongColumn::Number),
        PageKind::Playlist | PageKind::Mix { .. } | PageKind::Smart | PageKind::Songs | PageKind::Search => (None, SongColumn::Number),
    };
    chosen.into_iter().filter(|c| Some(*c) != subject && *c != other_leading).collect()
}

/// The weight of a text column's share; None for a column of a fixed size class.
fn text_weight(column: SongColumn) -> Option<u32> {
    match column {
        SongColumn::Title => Some(40),
        SongColumn::Artist => Some(30),
        SongColumn::Album => Some(30),
        SongColumn::AlbumArtist => Some(20),
        SongColumn::Genre => Some(20),
        _ => None,
    }
}

/// The width of each of `columns`, in their order: the fixed classes as they are, and the text columns
/// sharing the width left over, 100 between them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn column_shares(columns: Vec<SongColumn>) -> Vec<ColumnWidth> {
    let total: u32 = columns.iter().filter_map(|c| text_weight(*c)).sum();
    let last_text = columns.iter().rposition(|c| text_weight(*c).is_some());
    let mut given = 0;
    columns
        .into_iter()
        .enumerate()
        .map(|(i, c)| match c {
            SongColumn::Number => ColumnWidth::Number,
            SongColumn::Cover => ColumnWidth::Cover,
            SongColumn::Time => ColumnWidth::Time,
            SongColumn::Favorite => ColumnWidth::Favorite,
            SongColumn::Rating => ColumnWidth::Rating,
            SongColumn::Year => ColumnWidth::Year,
            SongColumn::Plays => ColumnWidth::Plays,
            SongColumn::Bpm => ColumnWidth::Bpm,
            SongColumn::Format => ColumnWidth::Format,
            SongColumn::Added | SongColumn::LastPlayed => ColumnWidth::Date,
            SongColumn::Title | SongColumn::Artist | SongColumn::Album | SongColumn::AlbumArtist | SongColumn::Genre => {
                let weight = text_weight(c).unwrap_or(0);
                let share = if Some(i) == last_text { 100 - given } else { weight * 100 / total };
                given += share;
                ColumnWidth::Share(share)
            }
        })
        .collect()
}

/// `text` as a cell, or Missing when it is empty.
fn text_or_missing(text: &str) -> SongCell {
    if text.is_empty() { SongCell::Missing } else { SongCell::Text(text.to_string()) }
}

/// What one cell of `column` holds for `song`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn cell(song: &Song, column: SongColumn) -> SongCell {
    match column {
        // The row draws the cover from `song.cover_art`; it is not a cell value.
        SongColumn::Cover => SongCell::Missing,
        SongColumn::Number => if song.track == 0 { SongCell::Missing } else { SongCell::Count(song.track) },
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
            if song.suffix.is_empty() && song.bit_rate == 0 && song.sampling_rate == 0 {
                SongCell::Missing
            } else {
                SongCell::Format { codec: song.suffix.clone(), kbps: song.bit_rate, hz: song.sampling_rate }
            }
        }
        SongColumn::Added => song.created.clone().map_or(SongCell::Missing, SongCell::Date),
        SongColumn::LastPlayed => song.played.clone().map_or(SongCell::Missing, SongCell::Date),
        SongColumn::Bpm => if song.bpm == 0 { SongCell::Missing } else { SongCell::Count(song.bpm) },
        SongColumn::Favorite => SongCell::Flag(song.starred),
    }
}

/// The line under a song's title on a phone: the first two chosen columns after the title that
/// `columns_for` keeps, leaving out the leading slot and the seal, which the row already draws.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn row_details(chosen: Vec<SongColumn>, page: PageKind) -> Vec<SongColumn> {
    let kept = columns_for(page, chosen);
    let Some(title) = kept.iter().position(|c| *c == SongColumn::Title) else {
        return Vec::new();
    };
    kept[title + 1..]
        .iter()
        .copied()
        .filter(|c| !matches!(c, SongColumn::Cover | SongColumn::Number | SongColumn::Favorite))
        .take(2)
        .collect()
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
            track: 3,
            year: 1997,
            genre: Some("Jazz".into()),
            suffix: "flac".into(),
            bit_rate: 1_411,
            sampling_rate: 44_100,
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
        let chosen = vec![Cover, Number, Title, Artist, Album, Time, Favorite];
        let album = [Number, Title, Artist, Time, Favorite];
        let artist = [Cover, Title, Album, Time, Favorite];
        let list = [Cover, Title, Artist, Album, Time, Favorite];
        let cases = [
            (PageKind::Album, &album[..]),
            (PageKind::Artist, &artist[..]),
            (PageKind::Playlist, &list[..]),
            (PageKind::Songs, &list[..]),
            (PageKind::Search, &list[..]),
            (PageKind::Mix { refreshable: true }, &list[..]),
            (PageKind::Smart, &list[..]),
        ];
        for (page, want) in cases {
            assert_eq!(columns_for(page, chosen.clone()), want, "{page:?}");
        }
        // A set without the other leading slot chooses what an album shows.
        assert_eq!(columns_for(PageKind::Album, vec![Cover, Title]), [Title]);
        assert_eq!(columns_for(PageKind::Playlist, vec![Number, Title]), [Title]);
    }

    #[test]
    fn text_columns_share_the_free_width() {
        let shares = |columns: &[SongColumn]| -> (Vec<ColumnWidth>, u32) {
            let widths = column_shares(columns.to_vec());
            let sum: u32 = widths.iter().map(|w| if let ColumnWidth::Share(s) = w { *s } else { 0 }).sum();
            (widths, sum)
        };
        assert_eq!(
            shares(&[Cover, Title, Artist, Album, Time, Favorite]),
            (vec![ColumnWidth::Cover, ColumnWidth::Share(40), ColumnWidth::Share(30), ColumnWidth::Share(30), ColumnWidth::Time, ColumnWidth::Favorite], 100),
            "today's 40/30/30 split"
        );
        assert_eq!(shares(&[Number, Title, Artist, Album, Time, Favorite]).0[0], ColumnWidth::Number);
        assert_eq!(shares(&[Title]).0, [ColumnWidth::Share(100)]);
        for set in [
            vec![Title, Artist, Album, AlbumArtist, Genre],
            vec![Cover, Title, Genre, Time],
            vec![Title, Artist, Album],
            vec![Genre],
        ] {
            let (_, sum) = shares(&set);
            assert_eq!(sum, 100, "{set:?}");
        }
        assert_eq!(shares(&[Cover, Number, Time, Favorite]), (vec![ColumnWidth::Cover, ColumnWidth::Number, ColumnWidth::Time, ColumnWidth::Favorite], 0), "no text columns to share");
        assert_eq!(shares(&[Added, LastPlayed]).0, [ColumnWidth::Date, ColumnWidth::Date]);
    }

    #[test]
    fn a_cell_holds_the_songs_data() {
        let s = song();
        let cases = [
            (Number, SongCell::Count(3)),
            (Cover, SongCell::Missing),
            (Title, SongCell::Text("Nightfall".into())),
            (Artist, SongCell::Text("Ann".into())),
            (Album, SongCell::Text("First".into())),
            (AlbumArtist, SongCell::Text("The Band".into())),
            (Year, SongCell::Count(1997)),
            (Genre, SongCell::Text("Jazz".into())),
            (Time, SongCell::Seconds(245)),
            (Plays, SongCell::Count(12)),
            (Rating, SongCell::Rating(4)),
            (Format, SongCell::Format { codec: "flac".into(), kbps: 1411, hz: 44_100 }),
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
            (Number, SongCell::Missing),
            (Cover, SongCell::Missing),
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
        let chosen = vec![Cover, Number, Title, Artist, Album, Time, Favorite];
        assert_eq!(row_details(chosen.clone(), PageKind::Playlist), [Artist, Album]);
        assert_eq!(row_details(chosen.clone(), PageKind::Album), [Artist, Time], "the album is the page's own");
        assert_eq!(row_details(chosen.clone(), PageKind::Artist), [Album, Time], "the artist is the page's own");
        // The leading slot and the seal are drawn already; two details come next.
        let picked = vec![Cover, Title, Favorite, Number, Genre, Year, Bpm];
        assert_eq!(row_details(picked, PageKind::Songs), [Genre, Year]);
        // A title moved last leaves nothing after it.
        assert_eq!(row_details(vec![Artist, Album, Title], PageKind::Playlist), Vec::<SongColumn>::new());
    }
}
