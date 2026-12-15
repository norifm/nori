//! The Library's All page over this profile: which of the source's pages its shelves take, and the
//! shelves made of those pages and the offline index. The orders are nori-library's
//! ([`nori_library::overview`]).

use rusqlite::params;

use crate::browse::{AlbumSort, Decade, GenreTile, LibrarySection, LibrarySort};
use crate::cache_policy::{Page, Read};
use crate::{db, Core, Result};

pub use nori_library::overview::*;

/// Last listen and plays, by what they are of.
type Measured<K> = std::collections::HashMap<K, (i64, u64)>;

/// The plays of indexed song row `i`, here or on the server, whichever counted more.
const SONG_PLAYS: &str = "max(coalesce(i.play_count, 0), coalesce((SELECT st.plays FROM song_stats st WHERE st.server=i.server AND st.song_id=i.id), 0))";

/// The album list read that heads the albums shelf in `sort`: Favorite fills after the favorites with
/// the last played.
fn albums_listed(sort: LibrarySort) -> AlbumSort {
    match sort {
        LibrarySort::Favorite | LibrarySort::Recent => AlbumSort::Recent,
        LibrarySort::Frequent => AlbumSort::Frequent,
        LibrarySort::ByName => AlbumSort::ByName,
        LibrarySort::Random => AlbumSort::Random,
    }
}

/// The songs list order that heads the songs shelf in `sort` (a `browse::SONG_SORTS` key), and whether it
/// runs from the most; None for a shuffle.
fn songs_listed(sort: LibrarySort) -> Option<(&'static str, bool)> {
    match sort {
        LibrarySort::Favorite | LibrarySort::Recent => Some(("played", true)),
        LibrarySort::Frequent => Some(("playCount", true)),
        LibrarySort::ByName => Some(("title", false)),
        LibrarySort::Random => None,
    }
}

/// What the page asks of genres and decades in `sort`, as columns over their songs: the last listen and
/// the plays, each zero where the order goes without it (both cost a look at every song's plays).
fn measures(sort: LibrarySort) -> (String, String) {
    let last = format!("max({})", crate::browse::SONG_LAST_PLAYED);
    let plays = format!("sum({SONG_PLAYS})");
    match sort {
        LibrarySort::Recent => (last, "0".into()),
        LibrarySort::Favorite | LibrarySort::Frequent => (last, plays),
        LibrarySort::ByName | LibrarySort::Random => ("0".into(), "0".into()),
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The sections the All page has a shelf for, of those the profile offers, in its order.
    pub fn library_overview_sections(&self) -> Vec<LibrarySection> {
        overview_sections(&self.rules().sections)
    }

    /// The source's pages the All page's shelves take in `sort`, for the client to read and hand to
    /// [`Core::library_overview`] as they come: the favorites, the playlists, the head of the albums and
    /// the artists; the albums, artists and genres only where no index keeps them. (A group's artists list
    /// merges its members' whole lists: seconds of work, even stored.)
    pub fn library_overview_reads(&self, sort: LibrarySort) -> Vec<Read> {
        let rules = self.rules();
        let shelves = overview_sections(&rules.sections);
        let mut reads = Vec::new();
        if rules.sections.contains(&LibrarySection::Favourites) {
            reads.push(Read::StarredItems);
        }
        for s in shelves {
            match s {
                LibrarySection::Playlists => reads.push(Read::PlaylistList),
                LibrarySection::Albums if !rules.indexed => reads.push(Read::AlbumList { kind: albums_listed(sort), size: OVERVIEW_SHELF as i32, offset: 0, genre: None }),
                LibrarySection::Artists if !rules.indexed => reads.push(Read::ArtistIndex),
                LibrarySection::Genres if !rules.indexed => reads.push(Read::GenreList),
                _ => {}
            }
        }
        reads
    }

    /// The All page's shelves in `sort`, `reversed`, shuffled by `seed` (one per opening of the page):
    /// of `pages`, what the client read of [`Core::library_overview_reads`] so far, and of the offline
    /// index. A shelf with nothing on it is left out.
    pub fn library_overview(&self, pages: Vec<Page>, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<LibraryShelf>> {
        let rules = self.rules();
        let (mut starred, mut playlists, mut albums, mut artists, mut genres) = (crate::Starred::default(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for page in pages {
            match page {
                Page::StarredPage { v } => starred = v,
                Page::Playlists { v } => playlists = v,
                Page::Albums { v } => albums = v,
                Page::Artists { v } => artists = v,
                Page::Genres { v } => genres = self.genres_listed(v),
                _ => {}
            }
        }
        let mut shelves = Vec::new();
        for section in overview_sections(&rules.sections) {
            let items = match section {
                LibrarySection::Playlists => {
                    let played = if matches!(sort, LibrarySort::ByName | LibrarySort::Random) { Default::default() } else { self.playlists_played()? };
                    let pins = self.session.settings.prefs(|p| p.pinned_playlists.iter().chain(&p.library_pinned_playlists).cloned().collect::<Vec<_>>());
                    let v = overview_playlists(std::mem::take(&mut playlists), &pins, &self.id, sort, reversed, seed, |p| played.get(&(p.source.clone(), p.id.clone())).copied().unwrap_or(0));
                    LibraryShelfItems::Playlists { v }
                }
                LibrarySection::Albums => {
                    let listed = if rules.indexed { self.albums_overview(sort, reversed, seed)? } else { std::mem::take(&mut albums) };
                    LibraryShelfItems::Albums { v: overview_albums(std::mem::take(&mut starred.albums), listed, sort, reversed, seed, |_| 0) }
                }
                LibrarySection::Artists => {
                    let played = if matches!(sort, LibrarySort::ByName | LibrarySort::Random) { None } else { Some(self.recent(true)?) };
                    let listed = if rules.indexed { self.artists_listed()? } else { std::mem::take(&mut artists) };
                    LibraryShelfItems::Artists { v: overview_artists(listed, std::mem::take(&mut starred.artists), sort, reversed, seed, |a| played.as_ref().map_or((0, 0), |h| h.artists.of(a))) }
                }
                LibrarySection::Songs => {
                    let listed = if rules.indexed { Some(self.songs_overview(sort, reversed, seed)?) } else { None };
                    LibraryShelfItems::Songs { v: overview_songs(std::mem::take(&mut starred.songs), listed, sort, reversed, seed) }
                }
                LibrarySection::Genres => {
                    let (tiles, played) = if rules.indexed { self.genres_overview(sort)? } else { (std::mem::take(&mut genres), Default::default()) };
                    LibraryShelfItems::Genres { v: overview_genres(tiles, sort, reversed, seed, |g| played.get(&g.name.to_lowercase()).copied().unwrap_or_default()) }
                }
                LibrarySection::Decades => {
                    let (decades, played) = if rules.indexed { self.decades_overview(sort)? } else { Default::default() };
                    LibraryShelfItems::Decades { v: overview_decades(decades, sort, reversed, seed, |d| played.get(&d.start).copied().unwrap_or_default()) }
                }
                _ => continue,
            };
            if !items.is_empty() {
                shelves.push(LibraryShelf { section, items });
            }
        }
        Ok(shelves)
    }
}

impl Core {
    /// The head of the indexed albums in `sort`'s order (the last played for Favorite).
    fn albums_overview(&self, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<crate::Album>> {
        if sort != LibrarySort::Random {
            return self.albums_indexed(albums_listed(sort), reversed, 0, OVERVIEW_SHELF as u32);
        }
        // Seeded, so a refresh leaves the shelf as it was.
        let sql = format!(
            "SELECT {} FROM items i WHERE {} AND kind={} ORDER BY {} LIMIT {OVERVIEW_SHELF}",
            db::items::ALBUM,
            self.indexed_album_rows(),
            db::ItemKind::Album as i64,
            nori_library::mixes::shuffled_order("i.rowid", 1, 2)
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let albums = db::decoded(st.query_map(nori_library::mixes::shuffled_params(seed), |r| db::items::album(r, 0))?, "albums")?;
        Ok(albums)
    }

    /// Every indexed artist.
    fn artists_listed(&self) -> Result<Vec<crate::Artist>> {
        let sql = format!("SELECT {} FROM items i WHERE {} AND kind={}", db::items::ARTIST, self.indexed_album_rows(), db::ItemKind::Artist as i64);
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let artists = db::decoded(st.query_map([], |r| db::items::artist(r, 0))?, "artists")?;
        Ok(artists)
    }

    /// The head of the indexed songs in `sort`'s order (the last played for Favorite).
    fn songs_overview(&self, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<crate::Song>> {
        if let Some((key, descending)) = songs_listed(sort) {
            return Ok(self.songs_read(key, descending != reversed, false, 0, 0, 0, OVERVIEW_SHELF as u32)?.0);
        }
        let sql = format!(
            "SELECT {} FROM items i WHERE {} AND kind={} ORDER BY {} LIMIT {OVERVIEW_SHELF}",
            db::items::SONG,
            self.indexed_song_rows(),
            db::ItemKind::Song as i64,
            nori_library::mixes::shuffled_order("i.rowid", 1, 2)
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let songs = db::decoded(st.query_map(nori_library::mixes::shuffled_params(seed), |r| db::items::song(r, 0))?, "songs")?;
        Ok(songs)
    }

    /// Every indexed genre (tag case aside, one genre) with its songs and a cover, and by its name in lower
    /// case, its last listen and plays as far as `sort` asks.
    fn genres_overview(&self, sort: LibrarySort) -> Result<(Vec<GenreTile>, Measured<String>)> {
        let (last, plays) = measures(sort);
        let sql = format!(
            "SELECT genre_each.value AS g, count(*), max(cover_art), {last}, {plays} FROM items i, {}
             WHERE {} AND kind={} AND g <> '' GROUP BY g COLLATE NOCASE",
            db::items::EACH_GENRE,
            self.indexed_song_rows(),
            db::ItemKind::Song as i64
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map([], |r| Ok((GenreTile { name: r.get(0)?, song_count: r.get(1)?, cover_art: r.get(2)? }, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)))?;
        let mut tiles = Vec::new();
        let mut played = std::collections::HashMap::new();
        for (tile, at, n) in db::decoded(rows, "genres")? {
            played.insert(tile.name.to_lowercase(), (at, n.max(0) as u64));
            tiles.push(tile);
        }
        Ok((tiles, played))
    }

    /// Every indexed decade with its songs, and by its first year, its last listen and plays as far as
    /// `sort` asks.
    fn decades_overview(&self, sort: LibrarySort) -> Result<(Vec<Decade>, Measured<u32>)> {
        let (last, plays) = measures(sort);
        let sql = format!(
            "SELECT (year / 10) * 10 AS d, count(*), {last}, {plays} FROM items i WHERE {} AND kind={} AND year > 0 GROUP BY d",
            self.indexed_song_rows(),
            db::ItemKind::Song as i64
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map(params![], |r| Ok((Decade { start: r.get(0)?, song_count: r.get(1)? }, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))?;
        let mut decades = Vec::new();
        let mut played = std::collections::HashMap::new();
        for (decade, at, n) in db::decoded(rows, "decades")? {
            played.insert(decade.start, (at, n.max(0) as u64));
            decades.push(decade);
        }
        Ok((decades, played))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::ProfileRules;
    use crate::{Album, Artist, Playlist, Song, Starred};

    fn indexed(sections: Vec<LibrarySection>) -> std::sync::Arc<Core> {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.set_rules(ProfileRules { indexed: true, sections, ..core.rules() });
        core
    }

    fn song(id: &str, album: &str, genre: &str, year: u32, played: Option<&str>, plays: u32) -> Song {
        Song {
            id: id.into(),
            title: format!("Song {id}"),
            album: album.into(),
            album_id: Some(album.into()),
            genre: Some(genre.into()),
            year,
            played: played.map(str::to_string),
            play_count: plays,
            ..Default::default()
        }
    }

    fn shelf(shelves: &[LibraryShelf], section: LibrarySection) -> Option<&LibraryShelfItems> {
        shelves.iter().find(|s| s.section == section).map(|s| &s.items)
    }

    #[test]
    fn an_index_fills_the_shelves_the_favorites_first() {
        use LibrarySection::*;
        let core = indexed(vec![Albums, Favourites, Artists, Songs, Playlists, Genres, Decades, Folders]);
        let album = |id: &str, name: &str| Album { id: id.into(), name: name.into(), ..Default::default() };
        let albums = vec![album("al1", "Played"), album("al2", "Starred"), album("al3", "Never")];
        let songs = vec![
            song("s1", "al1", "Jazz", 1965, Some("2026-01-01T00:00:00Z"), 3),
            song("s2", "al2", "Rock", 1994, None, 9),
            song("s3", "al3", "Rock", 1995, None, 0),
        ];
        let artists = vec![Artist { id: "ar1".into(), name: "Indexed".into(), ..Default::default() }];
        db::index(&mut core.db.lock(), &artists, &albums, &songs).unwrap();
        assert!(!core.library_overview_reads(LibrarySort::Favorite).iter().any(|r| matches!(r, Read::ArtistIndex | Read::AlbumList { .. } | Read::GenreList)), "an index keeps them: a group's artists list alone takes seconds");
        let starred = Starred::new(Vec::new(), vec![Album { starred: true, starred_at: Some(5), ..album("al2", "Starred") }], vec![Song { starred: true, starred_at: Some(5), ..songs[2].clone() }]);
        let pages = vec![Page::StarredPage { v: starred }, Page::Playlists { v: vec![Playlist { id: "p1".into(), name: "Gym".into(), ..Default::default() }] }];
        let shelves = core.library_overview(pages.clone(), LibrarySort::Favorite, false, 1).unwrap();
        assert_eq!(shelves.iter().map(|s| s.section).collect::<Vec<_>>(), [Playlists, Albums, Artists, Songs, Genres, Decades]);
        let Some(LibraryShelfItems::Artists { v }) = shelf(&shelves, Artists) else { panic!() };
        assert_eq!(v.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Indexed"], "from the index, no page read");
        let Some(LibraryShelfItems::Albums { v }) = shelf(&shelves, Albums) else { panic!() };
        assert_eq!(v.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["al2", "al1", "al3"], "the favorite, then the last played");
        let Some(LibraryShelfItems::Songs { v }) = shelf(&shelves, Songs) else { panic!() };
        assert_eq!(v.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s3", "s1", "s2"]);
        let Some(LibraryShelfItems::Genres { v }) = shelf(&shelves, Genres) else { panic!() };
        assert_eq!(v.iter().map(|g| (g.name.as_str(), g.song_count)).collect::<Vec<_>>(), [("Rock", 2), ("Jazz", 1)], "the most played");
        let Some(LibraryShelfItems::Decades { v }) = shelf(&shelves, Decades) else { panic!() };
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1990, 1960]);

        let shelves = core.library_overview(pages.clone(), LibrarySort::Recent, false, 1).unwrap();
        let Some(LibraryShelfItems::Genres { v }) = shelf(&shelves, Genres) else { panic!() };
        assert_eq!(v.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Jazz", "Rock"], "the last played");
        let Some(LibraryShelfItems::Decades { v }) = shelf(&shelves, Decades) else { panic!() };
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1960, 1990]);

        let once = core.library_overview(pages.clone(), LibrarySort::Random, false, 7).unwrap();
        assert_eq!(core.library_overview(pages, LibrarySort::Random, false, 7).unwrap(), once, "a shuffle stays for its seed");
    }

    #[test]
    fn without_an_index_the_shelves_are_the_pages_read() {
        use LibrarySection::*;
        let core = indexed(vec![Albums, Favourites, Artists, Songs, Playlists, Genres, Decades]);
        core.set_rules(ProfileRules { indexed: false, ..core.rules() });
        let reads = |sort| core.library_overview_reads(sort).iter().map(|r| format!("{r:?}")).collect::<Vec<_>>();
        let list = |kind| format!("{:?}", Read::AlbumList { kind, size: OVERVIEW_SHELF as i32, offset: 0, genre: None });
        assert_eq!(reads(LibrarySort::Favorite), ["StarredItems".to_string(), "PlaylistList".into(), list(AlbumSort::Recent), "ArtistIndex".into(), "GenreList".into()]);
        assert_eq!(reads(LibrarySort::ByName)[2], list(AlbumSort::ByName));
        let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
        let pages = vec![
            Page::Artists { v: vec![artist("ar1", "Air"), artist("ar2", "Bjork")] },
            Page::StarredPage { v: Starred::new(vec![Artist { starred: true, starred_at: Some(3), ..artist("ar2", "Bjork") }], Vec::new(), Vec::new()) },
            Page::Genres { v: vec![crate::Genre { name: "Jazz".into(), song_count: 2, album_count: 1 }, crate::Genre { name: "Rock".into(), song_count: 9, album_count: 1 }] },
        ];
        let shelves = core.library_overview(pages, LibrarySort::Favorite, false, 0).unwrap();
        assert_eq!(shelves.iter().map(|s| s.section).collect::<Vec<_>>(), [Artists, Genres], "nothing else read, nothing else shown");
        let Some(LibraryShelfItems::Artists { v }) = shelf(&shelves, Artists) else { panic!() };
        assert_eq!(v.iter().map(|a| (a.name.as_str(), a.starred)).collect::<Vec<_>>(), [("Bjork", true), ("Air", false)]);
        let Some(LibraryShelfItems::Genres { v }) = shelf(&shelves, Genres) else { panic!() };
        assert_eq!(v.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Rock", "Jazz"], "never played, the biggest first");
    }
}
