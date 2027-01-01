//! The Library's All page over this profile: which of the source's pages its shelves take, and the
//! shelves made of those pages and the offline index. The orders are nori-library's
//! ([`nori_library::overview`]).

use crate::browse::{AlbumSort, Decade, GenreTile, LibrarySection, LibrarySort, Tally};
use crate::cache_policy::{Page, Read};
use crate::client::Client;
use crate::{db, Core, Result};
use crate::order::Arrange;
use rusqlite::{params_from_iter, OptionalExtension};

pub use nori_library::overview::*;

/// Exclude at most one shelf of ids. SQLite accepts an empty NOT IN list.
fn shelf_slots(count: usize) -> String {
    let mut slots = "?,".repeat(count);
    slots.pop();
    slots
}

/// Songs of a genre or decade, grouped: its name as tagged, songs, a cover (the genre page's own,
/// `browse::GENRE_COVER`), last listen, plays, and its albums for the mosaic ([`mosaic`]).
#[derive(Default)]
struct Grouped {
    name: String,
    songs: u32,
    cover: Option<String>,
    last: i64,
    plays: u64,
    albums: Vec<(u64, u32, Option<String>)>,
    /// The album the last of `albums` is.
    album: Option<Option<String>>,
}

impl Grouped {
    fn add(&mut self, a: &Alike, last: i64, plays: u64) {
        self.songs += a.songs;
        self.cover = self.cover.take().max(a.cover.clone());
        self.last = self.last.max(last);
        self.plays += plays;
        match self.albums.last_mut().filter(|_| self.album.as_ref() == Some(&a.album)) {
            Some(album) => *album = (album.0 + plays, album.1 + a.songs, album.2.take().max(a.cover.clone())),
            None => {
                self.albums.push((plays, a.songs, a.cover.clone()));
                self.album = Some(a.album.clone());
            }
        }
    }

    fn mosaic(self) -> Vec<String> {
        mosaic(self.albums.into_iter().filter_map(|(plays, songs, cover)| Some((plays, songs, cover?))).collect())
    }
}

/// The songs with one album, year, genre and genres. An album's songs mostly share them, so genres and
/// decades are put together from these, a tenth as many as songs.
struct Alike {
    album: Option<String>,
    year: i64,
    genre: Option<String>,
    genres: Option<Vec<u8>>,
    songs: u32,
    cover: Option<String>,
}

/// The [`Grouped`] of each genre or decade, by its name in lower case.
type Groups = std::collections::HashMap<String, Grouped>;

/// The plays of indexed song row `i`, here or on the server, whichever counted more.
pub(crate) const SONG_PLAYS: &str = "max(coalesce(i.play_count, 0), coalesce((SELECT st.plays FROM song_stats st WHERE st.server=i.server AND st.song_id=i.id), 0))";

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

/// The songs list order that heads the songs shelf in `sort`, and whether it
/// runs from the most; None for a shuffle.
fn songs_listed(sort: LibrarySort) -> Option<(&'static str, bool)> {
    match sort {
        LibrarySort::Favorite | LibrarySort::Recent => Some(("played", true)),
        LibrarySort::Frequent => Some(("playCount", true)),
        LibrarySort::ByName => Some(("title", false)),
        LibrarySort::Random => None,
    }
}

/// An artist shelf the owner and reader can both rank without any listening history.
pub(crate) fn artist_shelf(artists: Vec<crate::Artist>, sort: LibrarySort, reversed: bool, seed: u64) -> Page {
    Page::Artists { v: overview_artists(artists, Vec::new(), sort, reversed, seed, |_| (0, 0)) }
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
    pub fn library_overview_reads(&self, sort: LibrarySort, reversed: bool, seed: u64) -> Vec<Read> {
        let rules = self.rules();
        let shelves = overview_sections(&rules.sections);
        let mut reads = Vec::new();
        if rules.sections.contains(&LibrarySection::Favourites) {
            // A paired library has no local index. Ask the owner for the records
            // that can reach these shelves, in the same order the reader will use.
            reads.push(if self.paired_files() { Read::OverviewFavorites { sort, reversed, seed } } else { Read::StarredItems });
        }
        for s in shelves {
            match s {
                LibrarySection::Playlists => reads.push(Read::PlaylistList),
                LibrarySection::Albums if !rules.indexed => reads.push(Read::AlbumList { kind: albums_listed(sort), size: OVERVIEW_SHELF as i32, offset: 0, genre: None }),
                LibrarySection::Artists if !rules.indexed => {
                    // When a play on this device can put any artist first, rank the
                    // complete list here. Never send the listener's history to sort it.
                    let by_name = matches!(sort, LibrarySort::ByName | LibrarySort::Random);
                    let short = self.paired_files() && (by_name || self.recent(true).is_ok_and(|h| h.artists.is_empty()));
                    reads.push(if short { Read::OverviewArtists { sort, reversed, seed } } else { Read::ArtistIndex });
                }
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
        // The genres and the decades, read together for the first shelf that wants either.
        let mut groups: Option<[Groups; 2]> = None;
        for section in overview_sections(&rules.sections) {
            // The mosaic of each item, by its name in lower case: a genre's or a decade's.
            let mut mosaics = Groups::new();
            let items = match section {
                LibrarySection::Playlists => {
                    let played = if matches!(sort, LibrarySort::ByName | LibrarySort::Random) { Default::default() } else { self.playlists_played()? };
                    let v = overview_playlists(std::mem::take(&mut playlists), sort, reversed, seed, |p| played.get(&(p.source.clone(), p.id.clone())).copied().unwrap_or(0));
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
                    let tiles = if rules.indexed {
                        mosaics = self.grouped(&mut groups, 0, sort)?;
                        mosaics.values().map(|g| GenreTile { name: g.name.clone(), song_count: g.songs, cover_art: g.cover.clone() }).collect()
                    } else {
                        std::mem::take(&mut genres)
                    };
                    let played = |g: &GenreTile| mosaics.get(&g.name.to_lowercase()).map_or((0, 0), |g| (g.last, g.plays));
                    LibraryShelfItems::Genres { v: overview_genres(tiles, sort, reversed, seed, played) }
                }
                LibrarySection::Decades => {
                    let decades = if rules.indexed {
                        mosaics = self.grouped(&mut groups, 1, sort)?;
                        mosaics.values().filter_map(|d| Some(Decade { start: d.name.parse().ok()?, song_count: d.songs })).collect()
                    } else {
                        Vec::new()
                    };
                    LibraryShelfItems::Decades { v: overview_decades(decades) }
                }
                _ => continue,
            };
            let covers = match &items {
                LibraryShelfItems::Genres { v } => v.iter().map(|g| mosaics.remove(&g.name.to_lowercase()).map(Grouped::mosaic).unwrap_or_default()).collect(),
                LibraryShelfItems::Decades { v } => v.iter().map(|d| mosaics.remove(&d.start.to_string()).map(Grouped::mosaic).unwrap_or_default()).collect(),
                // Filled where the client keeps the playlists' songs ([`crate::client::Client::library_overview`]).
                LibraryShelfItems::Playlists { v } => vec![Vec::new(); v.len()],
                LibraryShelfItems::Albums { v } => vec![Vec::new(); v.len()],
                LibraryShelfItems::Artists { v } => vec![Vec::new(); v.len()],
                LibraryShelfItems::Songs { v } => vec![Vec::new(); v.len()],
            };
            if !items.is_empty() {
                shelves.push(LibraryShelf { section, items, covers });
            }
        }
        Ok(shelves)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// [`Core::library_overview`], each playlist the source gives no cover for, and each of nori's own (whose
    /// cover is only its first song's), given a mosaic of the songs this device keeps of it: a page read
    /// before, or nori's own playlist's. Nothing is asked of the source.
    pub fn library_overview(self: std::sync::Arc<Self>, pages: Vec<Page>, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<LibraryShelf>> {
        let mut shelves = self.core.library_overview(pages, sort, reversed, seed)?;
        for shelf in &mut shelves {
            if let LibraryShelfItems::Playlists { v } = &shelf.items {
                shelf.covers = v.iter().map(|p| if p.cover_art.is_some() && !p.mixed { Vec::new() } else { songs_mosaic(&self.playlist_songs_kept(p)) }).collect();
            }
        }
        Ok(shelves)
    }
}

impl Client {
    /// The songs of `playlist` this device keeps: nori's own, or its page as last read where its source keeps it.
    fn playlist_songs_kept(self: &std::sync::Arc<Self>, playlist: &crate::Playlist) -> Vec<crate::Song> {
        if playlist.mixed {
            return self.core.mixed_playlist(playlist.id.clone()).ok().flatten().map(|d| d.songs).unwrap_or_default();
        }
        let Ok(client) = self.in_source(&playlist.source) else { return Vec::new() };
        match client.read_stored(Read::PlaylistById { id: playlist.id.clone() }) {
            Ok(crate::cache_policy::Stored { page: Some(Page::PlaylistPage { v }), .. }) => v.songs,
            _ => Vec::new(),
        }
    }
}

impl Core {
    /// The head of the indexed albums in `sort`'s order (the last played for Favorite).
    fn albums_overview(&self, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<crate::Album>> {
        if albums_listed(sort) == AlbumSort::Recent && !reversed && !self.is_group() {
            return self.albums_played_last();
        }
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
        let albums = crate::db::read_rows(&mut st, nori_library::mixes::shuffled_params(seed), "albums", &mut |r| db::items::album(r, 0))?;
        Ok(albums)
    }

    /// Every indexed artist.
    fn artists_listed(&self) -> Result<Vec<crate::Artist>> {
        let sql = format!("SELECT {} FROM items i WHERE {} AND kind={}", db::items::ARTIST, self.indexed_album_rows(), db::ItemKind::Artist as i64);
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let artists = crate::db::read_rows(&mut st, [], "artists", &mut |r| db::items::artist(r, 0))?;
        Ok(artists)
    }

    /// The head of the indexed songs in `sort`'s order (the last played for Favorite).
    fn songs_overview(&self, sort: LibrarySort, reversed: bool, seed: u64) -> Result<Vec<crate::Song>> {
        if matches!(songs_listed(sort), Some(("played", true))) && !reversed && !self.is_group() {
            return self.songs_played_last();
        }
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
        let songs = crate::db::read_rows(&mut st, nori_library::mixes::shuffled_params(seed), "songs", &mut |r| db::items::song(r, 0))?;
        Ok(songs)
    }

    /// The head of the indexed albums the last played first, those never played after them by name: the order
    /// [`AlbumSort::Recent`] lists, from the listens alone instead of every album's songs.
    fn albums_played_last(&self) -> Result<Vec<crate::Album>> {
        let history = self.recent(true)?;
        let mut played: Vec<(i64, &str)> = history.albums.iter().map(|((_, id), &at)| (at, id.as_str())).collect();
        played.sort_unstable_by(|a, b| b.cmp(a));
        let rows = self.indexed_album_rows();
        let c = self.db.lock();
        let mut found: Vec<(i64, crate::Album)> = Vec::new();
        {
            let mut st = c.prepare_cached(&format!("SELECT {} FROM items i WHERE {rows} AND kind={} AND id=?1", db::items::ALBUM, db::ItemKind::Album as i64))?;
            let mut decoded = db::Undecodable::new("albums");
            for (at, id) in played {
                // Albums played at the same moment go by name, so all of those are looked at.
                if found.len() >= OVERVIEW_SHELF && found.last().is_some_and(|f| f.0 != at) {
                    break;
                }
                if let Some(album) = decoded.kept(st.query_row([id], |r| db::items::album(r, 0)).optional())?.flatten() {
                    found.push((at, album));
                }
            }
        }
        found.arrange_by(|a, b| b.0.cmp(&a.0).then_with(|| db::natural_cmp(&a.1.name, &b.1.name)));
        let mut albums: Vec<_> = found.into_iter().map(|(_, a)| a).take(OVERVIEW_SHELF).collect();
        if albums.len() < OVERVIEW_SHELF {
            // Only indexed albums can turn up again, even if the history has thousands of missing ids.
            let mut st = c.prepare_cached(&format!(
                "SELECT {} FROM items i WHERE {rows} AND kind={} AND id NOT IN ({}) ORDER BY name_key",
                db::items::ALBUM,
                db::ItemKind::Album as i64,
                shelf_slots(albums.len())
            ))?;
            let ids = params_from_iter(albums.iter().map(|a| &a.id));
            let mut rest = st.query(ids)?;
            let mut decoded = db::Undecodable::new("albums");
            while albums.len() < OVERVIEW_SHELF {
                let Some(row) = rest.next()? else { break };
                albums.extend(decoded.kept(db::items::album(row, 0))?);
            }
        }
        Ok(albums)
    }

    /// The head of the indexed songs the last played first, those never played after them: the order the
    /// songs list has them in by "played", without a look at every song.
    fn songs_played_last(&self) -> Result<Vec<crate::Song>> {
        const { assert!(OVERVIEW_SHELF <= crate::browse::LATEST_SONGS) };
        let history = self.recent(true)?;
        let rows = &history.latest[..history.latest.len().min(OVERVIEW_SHELF)];
        let selection = self.indexed_song_rows();
        let c = self.db.lock();
        let mut songs = Vec::with_capacity(OVERVIEW_SHELF);
        {
            let mut st = c.prepare_cached(&format!("SELECT {} FROM items i WHERE {selection} AND rowid=?1", db::items::SONG))?;
            let mut decoded = db::Undecodable::new("songs");
            for &(_, row) in rows {
                songs.extend(decoded.kept(st.query_row([row], |r| db::items::song(r, 0)).optional())?.flatten());
            }
        }
        if rows.len() < OVERVIEW_SHELF {
            // Sort just the row numbers. Even if every played song recurs, one shelf has enough candidates.
            let mut st = c.prepare_cached(&format!(
                "SELECT {} FROM items i WHERE i.rowid IN
                 (SELECT i.rowid FROM items i WHERE {} AND kind={} ORDER BY i.rowid DESC LIMIT {OVERVIEW_SHELF})
                 AND i.rowid NOT IN ({}) ORDER BY i.rowid DESC LIMIT {}",
                db::items::SONG,
                selection,
                db::ItemKind::Song as i64,
                shelf_slots(rows.len()),
                OVERVIEW_SHELF - rows.len()
            ))?;
            let known = params_from_iter(rows.iter().map(|s| s.1));
            songs.extend(crate::db::read_rows(&mut st, known, "songs", &mut |r| db::items::song(r, 0))?);
        }
        Ok(songs)
    }

    /// The genres (`which` 0) or decades (1) of the indexed songs as [`Grouped`], by name in lower case, with
    /// their last listen and plays as far as `sort` goes by them; `read` keeps both, each taken once.
    fn grouped(&self, read: &mut Option<[Groups; 2]>, which: usize, sort: LibrarySort) -> Result<Groups> {
        if read.is_none() {
            *read = Some(self.groups(sort)?);
        }
        Ok(read.as_mut().map(|g| std::mem::take(&mut g[which])).unwrap_or_default())
    }

    /// The indexed songs by genre and by decade, in one pass over them.
    fn groups(&self, sort: LibrarySort) -> Result<[Groups; 2]> {
        let listens = if matches!(sort, LibrarySort::ByName | LibrarySort::Random) { None } else { Some(self.recent(true)?) };
        let sql = format!(
            "SELECT album_id, CAST(coalesce(year, 0) AS TEXT), genre, genres, cover_art FROM items i WHERE {} AND kind={}",
            self.indexed_song_rows(),
            db::ItemKind::Song as i64
        );
        let mut alike = Tally::<Alike>::default();
        {
            let c = self.db.lock();
            let mut st = c.prepare_cached(&sql)?;
            crate::db::read_rows(&mut st, [], "groups", &mut |r| {
                let text = |at: usize| Ok::<_, rusqlite::Error>(r.get_ref(at)?.as_str_or_null()?);
                let (album, year, genre, genres, cover) = (text(0)?, text(1)?, text(2)?, r.get_ref(3)?.as_blob().ok(), text(4)?);
                let a = alike.of(&[album, year, genre], genres, || Alike {
                    album: album.map(String::from),
                    year: year.and_then(|y| y.parse().ok()).unwrap_or(0),
                    genre: genre.map(String::from),
                    genres: genres.map(Vec::from),
                    songs: 0,
                    cover: None,
                });
                a.songs += 1;
                if cover > a.cover.as_deref() {
                    a.cover = cover.map(String::from);
                }
                Ok(())
            })?;
        }
        let mut alike = alike.into_values();
        alike.arrange_by(|a, b| a.album.cmp(&b.album));
        let (mut genres, mut decades) = (Groups::new(), Groups::new());
        for a in &alike {
            let year = a.year.to_string();
            let (last, plays) = listens
                .as_ref()
                .and_then(|h| h.alike.get(&[a.album.as_deref(), Some(&year), a.genre.as_deref()], a.genres.as_deref()).copied())
                .unwrap_or_default();
            let plays = if sort == LibrarySort::Recent { 0 } else { plays };
            let add = |groups: &mut Groups, name: String| groups.entry(name.to_lowercase()).or_insert_with(|| Grouped { name, ..Default::default() }).add(a, last, plays);
            if a.year > 0 {
                add(&mut decades, (a.year / 10 * 10).to_string());
            }
            for name in db::items::genres(a.genre.as_deref(), a.genres.as_deref()).filter(|g| !g.is_empty()) {
                add(&mut genres, name.into());
            }
        }
        Ok([genres, decades])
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
            cover_art: Some(format!("c-{album}")),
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
        assert!(!core.library_overview_reads(LibrarySort::Favorite, false, 0).iter().any(|r| matches!(r, Read::ArtistIndex | Read::AlbumList { .. } | Read::GenreList)), "an index keeps them: a group's artists list alone takes seconds");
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
        let covers = &shelves.iter().find(|s| s.section == Genres).unwrap().covers;
        assert_eq!(covers, &[vec!["c-al2".to_string(), "c-al3".into()], vec!["c-al1".into()]], "each genre's albums, the most played first");
        let covers = &shelves.iter().find(|s| s.section == Decades).unwrap().covers;
        assert_eq!(covers, &[vec!["c-al2".to_string(), "c-al3".into()], vec!["c-al1".into()]]);
        assert!(shelves.iter().find(|s| s.section == Albums).unwrap().covers.iter().all(Vec::is_empty), "an album has its own");
        let Some(LibraryShelfItems::Decades { v }) = shelf(&shelves, Decades) else { panic!() };
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1990, 1960]);

        let shelves = core.library_overview(pages.clone(), LibrarySort::Recent, false, 1).unwrap();
        let Some(LibraryShelfItems::Genres { v }) = shelf(&shelves, Genres) else { panic!() };
        assert_eq!(v.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Jazz", "Rock"], "the last played");
        let Some(LibraryShelfItems::Decades { v }) = shelf(&shelves, Decades) else { panic!() };
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1990, 1960], "the timeline stays chronological while genres reorder");

        for sort in [LibrarySort::ByName, LibrarySort::Frequent, LibrarySort::Random] {
            let shelves = core.library_overview(pages.clone(), sort, true, 7).unwrap();
            let Some(LibraryShelfItems::Decades { v }) = shelf(&shelves, Decades) else { panic!() };
            assert_eq!(v, &core.browse_decades().unwrap(), "the timeline matches Search for {sort:?}");
        }

        let once = core.library_overview(pages.clone(), LibrarySort::Random, false, 7).unwrap();
        assert_eq!(core.library_overview(pages, LibrarySort::Random, false, 7).unwrap(), once, "a shuffle stays for its seed");
    }

    /// The heads of the albums and songs played last are those their own lists begin with, and the genres and
    /// decades what a look at each song of theirs adds up to, whatever counted the plays and however tagged.
    #[test]
    fn the_shelves_are_what_every_song_adds_up_to() {
        let core = indexed(Vec::new());
        let mut seed = 7u64;
        let mut random = |below: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % below
        };
        let tags = ["Rock", "rock", "Jazz", "", "\u{c9}lectro", "\u{e9}lectro", "Folk"];
        for listened in [0, 9, 160] {
            db::clear_library(&core.db.lock()).unwrap();
            let albums: Vec<Album> = (0..40).map(|a| Album { id: format!("al{a}"), name: format!("Album {}", (a * 7) % 40), ..Default::default() }).collect();
            let mut songs = Vec::new();
            for k in 0..400 {
                let genres: Vec<String> = (0..random(4)).map(|_| tags[random(7) as usize].to_string()).collect();
                let album = random(44);
                songs.push(Song {
                    id: format!("s{k}"),
                    title: format!("Song {k}"),
                    // Some of no album, some of one that is not listed.
                    album_id: (album < 42).then(|| format!("al{album}")),
                    cover_art: (random(5) > 0).then(|| format!("c{album}-{}", random(2))),
                    genre: genres.first().cloned().or_else(|| (random(2) == 0).then(|| "Pop".into())),
                    genres: if genres.len() > 1 { genres } else { Vec::new() },
                    year: if random(9) == 0 { 0 } else { 1950 + random(70) as u32 },
                    ..Default::default()
                });
            }
            for _ in 0..listened {
                let (k, at) = (random(400) as usize, 1_700_000_000_000 + random(40) as i64 * 86_400_000);
                match random(3) {
                    0 => (songs[k].played, songs[k].play_count) = (Some(format!("2026-01-{:02}T00:00:00Z", 1 + random(28))), random(5) as u32),
                    1 => assert_eq!(core.db.lock().execute("INSERT OR REPLACE INTO song_stats(server, song_id, plays, last_played_ms) VALUES('t', ?1, ?2, ?3)", rusqlite::params![songs[k].id, random(6) as i64, at]).unwrap(), 1),
                    _ => assert_eq!(core.db.lock().execute("INSERT INTO server_plays(server, id, song_id, at_ms) VALUES('t', (SELECT coalesce(max(id), 0) + 1 FROM server_plays), ?1, ?2)", rusqlite::params![songs[k].id, at]).unwrap(), 1),
                }
            }
            db::index(&mut core.db.lock(), &[], &albums, &songs).unwrap();
            // The reference query counts the original tags, independently of their storage.
            {
                let c = core.db.lock();
                c.execute_batch("CREATE TEMP TABLE IF NOT EXISTS tags(song TEXT, genre TEXT); DELETE FROM tags;").unwrap();
                let mut insert = c.prepare("INSERT INTO tags VALUES(?1, ?2)").unwrap();
                for song in &songs {
                    let tags = if song.genres.is_empty() { song.genre.as_slice() } else { &song.genres };
                    for tag in tags {
                        insert.execute([&song.id, tag]).unwrap();
                    }
                }
            }
            for sort in [LibrarySort::Favorite, LibrarySort::Recent, LibrarySort::Frequent, LibrarySort::ByName] {
                let last = if sort == LibrarySort::ByName { "0".into() } else { format!("max({})", crate::browse::SONG_LAST_PLAYED) };
                let plays = if matches!(sort, LibrarySort::Favorite | LibrarySort::Frequent) { format!("sum({SONG_PLAYS})") } else { "0".into() };
                let [genres, decades] = core.groups(sort).unwrap();
                for (got, key, also, keeps) in [(genres, "tags.genre", " JOIN tags ON tags.song=i.id", "g <> ''"), (decades, "(year / 10) * 10", "", "year > 0")] {
                    let sql = format!("SELECT CAST({key} AS TEXT) AS g, count(*), max(cover_art), {last}, {plays} FROM items i{also} WHERE i.server=sid() AND kind=2 AND {keeps} GROUP BY g COLLATE NOCASE, i.album_id");
                    let c = core.db.lock();
                    let mut st = c.prepare(&sql).unwrap();
                    let mut want = std::collections::HashMap::<String, (u32, Option<String>, i64, u64, Vec<(u64, u32, String)>)>::new();
                    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)? as u64))).unwrap();
                    for (name, songs, cover, last, plays) in rows.map(|r| r.unwrap()) {
                        let w = want.entry(name.to_lowercase()).or_default();
                        (w.0, w.2, w.3) = (w.0 + songs, w.2.max(last), w.3 + plays);
                        w.1 = w.1.take().max(cover.clone());
                        w.4.extend(cover.map(|cover| (plays, songs, cover)));
                    }
                    assert_eq!(got.len(), want.len());
                    for (name, g) in got {
                        let w = want.remove(&name).unwrap();
                        assert_eq!((g.songs, g.cover.clone(), g.last, g.plays), (w.0, w.1, w.2, w.3), "{sort:?} {name}, {listened} listens");
                        // An accented name in two cases is two groups to SQLite, so its albums may come in parts there.
                        if name.is_ascii() {
                            assert_eq!(g.mosaic(), mosaic(w.4), "{sort:?} {name}'s covers, {listened} listens");
                        }
                    }
                }
            }
            let ids = |v: Vec<Album>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
            assert_eq!(ids(core.albums_overview(LibrarySort::Recent, false, 0).unwrap()), ids(core.albums_indexed(AlbumSort::Recent, false, 0, OVERVIEW_SHELF as u32).unwrap()), "{listened} listens");
            let ids = |v: Vec<Song>| v.into_iter().map(|s| s.id).collect::<Vec<_>>();
            assert_eq!(ids(core.songs_overview(LibrarySort::Recent, false, 0).unwrap()), ids(core.songs_read("played", true, false, 0, 0, 0, OVERVIEW_SHELF as u32).unwrap().0), "{listened} listens");
        }
    }

    /// A playlist without a cover of its own takes one of the songs this device keeps of it, asking nothing.
    #[test]
    fn a_coverless_playlist_shows_its_kept_songs_covers() {
        let (client, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let core = client.core.clone();
        core.set_rules(ProfileRules { sections: vec![LibrarySection::Playlists], ..core.rules() });
        let song = |id: &str, cover: &str| Song { id: id.into(), cover_art: Some(cover.into()), ..Default::default() };
        let ours = core.mixed_playlist_create("Ours".into(), vec![song("1", "a"), song("2", "b"), song("3", "a"), song("4", "c")]).unwrap();
        let unread = Playlist { id: "p1".into(), name: "Unread".into(), ..Default::default() };
        let covered = Playlist { id: "p2".into(), name: "Covered".into(), cover_art: Some("own".into()), ..Default::default() };
        let shelves = client.clone().library_overview(vec![Page::Playlists { v: vec![ours, unread, covered] }], LibrarySort::ByName, false, 0).unwrap();
        assert_eq!(shelves[0].covers, [Vec::<String>::new(), vec!["a".to_string(), "b".into(), "c".into()], Vec::new()], "Covered, Ours, Unread by name");
        assert!(net.asked().is_empty(), "nothing asked of the server: {:?}", net.asked());
    }

    #[test]
    fn without_an_index_the_shelves_are_the_pages_read() {
        use LibrarySection::*;
        let core = indexed(vec![Albums, Favourites, Artists, Songs, Playlists, Genres, Decades]);
        core.set_rules(ProfileRules { indexed: false, ..core.rules() });
        let reads = |sort| core.library_overview_reads(sort, false, 0).iter().map(|r| format!("{r:?}")).collect::<Vec<_>>();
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
