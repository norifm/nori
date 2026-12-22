//! The Library's All page: a shelf for each section the profile offers, playlists first, each the head of
//! its section in the page's one order ([`LibrarySort`]). A shelf's own section opens from its title, in
//! that section's own order.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use nori_model::{Album, Artist, Playlist, Song};

use crate::browse::{by_last_listen, Decade, GenreTile, LibrarySection, LibrarySort};
use crate::mixes::Rng;

/// How many items a shelf of the All page holds.
pub const OVERVIEW_SHELF: usize = 20;

/// What one shelf of the All page holds.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LibraryShelfItems {
    Playlists { v: Vec<Playlist> },
    Albums { v: Vec<Album> },
    Artists { v: Vec<Artist> },
    Songs { v: Vec<Song> },
    Genres { v: Vec<GenreTile> },
    Decades { v: Vec<Decade> },
}

impl LibraryShelfItems {
    pub fn is_empty(&self) -> bool {
        match self {
            LibraryShelfItems::Playlists { v } => v.is_empty(),
            LibraryShelfItems::Albums { v } => v.is_empty(),
            LibraryShelfItems::Artists { v } => v.is_empty(),
            LibraryShelfItems::Songs { v } => v.is_empty(),
            LibraryShelfItems::Genres { v } => v.is_empty(),
            LibraryShelfItems::Decades { v } => v.is_empty(),
        }
    }
}

/// A shelf of the All page: the section its title opens, and the head of that section.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LibraryShelf {
    pub section: LibrarySection,
    pub items: LibraryShelfItems,
    /// Each item's mosaic, in the items' order: up to [`MOSAIC`] covers of its albums where it has no
    /// picture of its own (a genre, a decade, a playlist its source gives none), drawn as a mix's; empty
    /// where its own picture stands.
    pub covers: Vec<Vec<String>>,
}

/// How many covers a mosaic holds.
pub const MOSAIC: usize = 4;

/// A mosaic of `albums`, each its plays, its songs here and its cover: the most played first, then the
/// biggest, each cover once.
pub fn mosaic(mut albums: Vec<(u64, u32, String)>) -> Vec<String> {
    albums.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
    let mut covers: Vec<String> = Vec::new();
    for (_, _, cover) in albums {
        if covers.len() == MOSAIC {
            break;
        }
        if !covers.contains(&cover) {
            covers.push(cover);
        }
    }
    covers
}

/// The covers of `songs` (a playlist's) for its mosaic: its albums' in the order they first come, each once.
pub fn songs_mosaic(songs: &[Song]) -> Vec<String> {
    let mut covers: Vec<String> = Vec::new();
    for cover in songs.iter().filter_map(|s| s.cover_art.as_ref()) {
        if covers.len() == MOSAIC {
            break;
        }
        if !covers.contains(cover) {
            covers.push(cover.clone());
        }
    }
    covers
}

/// The sections the All page has a shelf for, in its order, of those the profile `offered`: playlists
/// first, as the place a listener starts from, then the kinds of music.
pub fn overview_sections(offered: &[LibrarySection]) -> Vec<LibrarySection> {
    use LibrarySection::*;
    [Playlists, Albums, Artists, Songs, Genres, Decades].into_iter().filter(|s| offered.contains(s)).collect()
}

/// What the page's orders rank an item by.
#[derive(Debug, Clone, Default)]
pub struct Rank<'a> {
    pub name: Cow<'a, str>,
    pub starred: bool,
    /// When it was starred, where the source says.
    pub starred_at: Option<i64>,
    /// Last play in epoch milliseconds, zero for never.
    pub played: i64,
    pub plays: u64,
    /// How big it is (a genre's songs): what [`LibrarySort::Frequent`] goes by after the plays.
    pub size: u64,
}

/// `items` in `sort`'s order, turned around when `reversed`, shuffled by `seed` for
/// [`LibrarySort::Random`]. Under Favorite the starred lead: one the source gives no
/// date for first (a star of this session it has yet to list) in the order given, then the newest
/// starred; then the rest by last listen. Whatever was never played or counted comes last in either
/// direction, by name.
pub fn ranked<T>(items: Vec<T>, sort: LibrarySort, reversed: bool, seed: u64, rank: impl Fn(&T) -> Rank<'_>) -> Vec<T> {
    first_ranked(items, usize::MAX, sort, reversed, seed, rank)
}

/// The first `n` of [`ranked`]; the rest are not put in order among themselves.
fn first_ranked<T>(items: Vec<T>, n: usize, sort: LibrarySort, reversed: bool, seed: u64, rank: impl Fn(&T) -> Rank<'_>) -> Vec<T> {
    let order: Vec<usize> = {
        let ranks: Vec<Rank<'_>> = items.iter().map(&rank).collect();
        // Keyed by name rather than place, so an item keeps its place as others come and go.
        let keys: Vec<u64> = if sort == LibrarySort::Random { ranks.iter().map(|r| shuffle_key(seed, &r.name)).collect() } else { Vec::new() };
        // Equal ones stay in the order given.
        let by = |&a: &usize, &b: &usize| {
            let order = if sort == LibrarySort::Random { keys[a].cmp(&keys[b]) } else { compare(&ranks[a], &ranks[b], sort, reversed) };
            order.then(a.cmp(&b))
        };
        let mut at: Vec<usize> = (0..items.len()).collect();
        if n < at.len() {
            at.select_nth_unstable_by(n, by);
            at.truncate(n);
        }
        at.sort_unstable_by(by);
        at
    };
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

fn compare(a: &Rank<'_>, b: &Rank<'_>, sort: LibrarySort, reversed: bool) -> Ordering {
    let by_name = || nori_db::natural_cmp(&a.name, &b.name);
    let by_listen = || by_last_listen((a.played, &a.name), (b.played, &b.name), reversed);
    let way = |x: u64, y: u64| if reversed { x.cmp(&y) } else { y.cmp(&x) };
    match sort {
        LibrarySort::Favorite => {
            b.starred.cmp(&a.starred).then_with(|| match (a.starred && b.starred, a.starred_at, b.starred_at) {
                (false, ..) => by_listen(),
                (true, None, None) => Ordering::Equal,
                (true, None, Some(_)) => Ordering::Less,
                (true, Some(_), None) => Ordering::Greater,
                (true, Some(x), Some(y)) => way(x as u64, y as u64).then_with(by_name),
            })
        }
        LibrarySort::Recent => by_listen(),
        LibrarySort::Frequent => (a.plays == 0).cmp(&(b.plays == 0)).then_with(|| way(a.plays, b.plays)).then_with(|| way(a.size, b.size)).then_with(by_listen),
        LibrarySort::ByName if reversed => nori_db::natural_cmp(&b.name, &a.name),
        LibrarySort::ByName | LibrarySort::Random => by_name(),
    }
}

/// The place of a name in a shuffle, also used to choose a shelf from a larger catalog.
pub fn shuffle_key(seed: u64, name: &str) -> u64 {
    Rng::new(seed ^ fnv(name)).next_u64()
}

/// FNV-1a: a name's stable number, to seed its place in a shuffle.
fn fnv(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// An item's key among those of its kind.
fn album_key(a: &Album) -> (&Option<String>, &str) {
    (&a.source, &a.id)
}

/// What the page's orders rank playlist `p` by; `played` is its last listen.
fn playlist_rank<'a>(p: &'a Playlist, played: &impl Fn(&Playlist) -> i64) -> Rank<'a> {
    Rank { name: Cow::Borrowed(&p.name), starred: p.starred == Some(true), starred_at: p.starred_at, played: played(p), ..Default::default() }
}

/// `playlists` in the Favorite order, whole: the sealed, the newest sealed first, then by last listen
/// (`played`), turned around when `reversed`.
pub fn playlists_favorite_first(playlists: Vec<Playlist>, reversed: bool, played: impl Fn(&Playlist) -> i64) -> Vec<Playlist> {
    ranked(playlists, LibrarySort::Favorite, reversed, 0, |p| playlist_rank(p, &played))
}

/// The playlists shelf of `playlists`: under Favorite the sealed lead, the newest sealed first; `played`
/// is a playlist's last listen.
pub fn overview_playlists(playlists: Vec<Playlist>, sort: LibrarySort, reversed: bool, seed: u64, played: impl Fn(&Playlist) -> i64) -> Vec<Playlist> {
    first_ranked(playlists, OVERVIEW_SHELF, sort, reversed, seed, |p| playlist_rank(p, &played))
}

/// The albums shelf: `listed` is the head of the albums in the page's order (the last played first for
/// Favorite), which under Favorite the `starred` lead, the newest starred first.
pub fn overview_albums(starred: Vec<Album>, listed: Vec<Album>, sort: LibrarySort, reversed: bool, seed: u64, played: impl Fn(&Album) -> i64) -> Vec<Album> {
    let mut v = if sort == LibrarySort::Favorite {
        let mut v = first_ranked(starred, OVERVIEW_SHELF, sort, reversed, seed, |a| Rank { name: Cow::Borrowed(&a.name), starred: true, starred_at: a.starred_at, played: played(a), ..Default::default() });
        let rest: Vec<Album> = listed.into_iter().filter(|a| !v.iter().any(|s| album_key(s) == album_key(a))).collect();
        v.extend(rest);
        v
    } else {
        listed
    };
    v.truncate(OVERVIEW_SHELF);
    v
}

/// The artists shelf of `artists`, the whole list, with the `starred` it lacks (an artist the source lists
/// apart) and the dates they were starred; `played` is an artist's last listen and plays.
pub fn overview_artists(artists: Vec<Artist>, starred: Vec<Artist>, sort: LibrarySort, reversed: bool, seed: u64, played: impl Fn(&Artist) -> (i64, u64)) -> Vec<Artist> {
    fn key(a: &Artist) -> (Option<&str>, &str) {
        (a.source.as_deref(), &a.id)
    }
    let dates: HashMap<_, _> = starred.iter().map(|a| (key(a), a.starred_at)).collect();
    let mut all: Vec<Artist> = {
        let listed: HashSet<_> = artists.iter().map(key).filter(|k| dates.contains_key(k)).collect();
        starred.iter().filter(|s| !listed.contains(&key(s))).cloned().collect()
    };
    all.extend(artists.into_iter().map(|a| match dates.get(&key(&a)) {
        Some(&at) => Artist { starred: true, starred_at: at, ..a },
        None => a,
    }));
    first_ranked(all, OVERVIEW_SHELF, sort, reversed, seed, |a| {
        let (at, plays) = played(a);
        Rank { name: Cow::Borrowed(&a.name), starred: a.starred, starred_at: a.starred_at, played: at, plays, ..Default::default() }
    })
}

/// The songs shelf. With an index, `listed` is the head of the songs in the page's order (the last played
/// first for Favorite), which under Favorite the `starred` lead; without one (None) the shelf is the
/// favorites alone, in the page's order by what their records say.
pub fn overview_songs(starred: Vec<Song>, listed: Option<Vec<Song>>, sort: LibrarySort, reversed: bool, seed: u64) -> Vec<Song> {
    fn rank(s: &Song) -> Rank<'_> {
        Rank {
            name: Cow::Borrowed(&s.title),
            starred: true,
            starred_at: s.starred_at,
            played: s.played.as_deref().map(nori_db::iso_ms).unwrap_or(0),
            plays: s.play_count as u64,
            ..Default::default()
        }
    }
    let mut v = match listed {
        None => first_ranked(starred, OVERVIEW_SHELF, sort, reversed, seed, rank),
        Some(listed) if sort == LibrarySort::Favorite => {
            let mut v = first_ranked(starred, OVERVIEW_SHELF, sort, reversed, seed, rank);
            let rest: Vec<Song> = listed.into_iter().filter(|s| !v.iter().any(|f| f.source == s.source && f.id == s.id)).collect();
            v.extend(rest);
            v
        }
        Some(listed) => listed,
    };
    v.truncate(OVERVIEW_SHELF);
    v
}

/// What genres and decades go by for `sort`: nobody stars them, so Favorite is their plays.
fn unstarred(sort: LibrarySort) -> LibrarySort {
    if sort == LibrarySort::Favorite { LibrarySort::Frequent } else { sort }
}

/// The genres shelf; `played` is a genre's last listen and plays. Never played, the biggest lead.
pub fn overview_genres(genres: Vec<GenreTile>, sort: LibrarySort, reversed: bool, seed: u64, played: impl Fn(&GenreTile) -> (i64, u64)) -> Vec<GenreTile> {
    first_ranked(genres, OVERVIEW_SHELF, unstarred(sort), reversed, seed, |g| {
        let (at, plays) = played(g);
        Rank { name: Cow::Borrowed(&g.name), played: at, plays, size: g.song_count as u64, ..Default::default() }
    })
}

/// The decades shelf, by name oldest first; `played` is a decade's last listen and plays.
pub fn overview_decades(decades: Vec<Decade>, sort: LibrarySort, reversed: bool, seed: u64, played: impl Fn(&Decade) -> (i64, u64)) -> Vec<Decade> {
    first_ranked(decades, OVERVIEW_SHELF, unstarred(sort), reversed, seed, |d| {
        let (at, plays) = played(d);
        Rank { name: Cow::Owned(d.start.to_string()), played: at, plays, size: d.song_count as u64, ..Default::default() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(id: &str, name: &str, starred_at: Option<i64>) -> Album {
        Album { id: id.into(), name: name.into(), starred: starred_at.is_some(), starred_at, ..Default::default() }
    }

    fn names<T>(v: &[T], name: impl Fn(&T) -> &str) -> Vec<String> {
        v.iter().map(|x| name(x).to_string()).collect()
    }

    #[test]
    fn a_mosaic_holds_the_most_played_albums_covers_once_each() {
        let a = |plays, songs, cover: &str| (plays, songs, cover.to_string());
        assert_eq!(mosaic(vec![a(0, 9, "big"), a(5, 1, "played"), a(0, 2, "small"), a(5, 1, "played"), a(1, 1, "once"), a(0, 1, "tiny")]), ["played", "once", "big", "small"]);
        let song = |cover: Option<&str>| Song { cover_art: cover.map(String::from), ..Default::default() };
        assert_eq!(songs_mosaic(&[song(Some("a")), song(None), song(Some("a")), song(Some("b"))]), ["a", "b"]);
    }

    #[test]
    fn the_shelves_run_playlists_first_of_the_sections_offered() {
        use LibrarySection::*;
        assert_eq!(overview_sections(&[Albums, Favourites, Decades, Folders, Playlists, Genres, Songs, Artists]), [Playlists, Albums, Artists, Songs, Genres, Decades]);
        assert_eq!(overview_sections(&[Albums, Folders]), [Albums]);
    }

    #[test]
    fn favorites_lead_the_newest_starred_first_then_the_last_played() {
        let starred = vec![album("a", "Old", Some(100)), album("b", "New", Some(300)), album("c", "Mid", Some(200))];
        let listed = vec![album("d", "Played", None), album("c", "Mid", Some(200)), album("e", "Earlier", None)];
        let v = overview_albums(starred.clone(), listed.clone(), LibrarySort::Favorite, false, 0, |_| 0);
        assert_eq!(names(&v, |a| &a.name), ["New", "Mid", "Old", "Played", "Earlier"], "a favorite the list repeats shows once");
        let v = overview_albums(starred, listed, LibrarySort::Favorite, true, 0, |_| 0);
        assert_eq!(names(&v, |a| &a.name), ["Old", "Mid", "New", "Played", "Earlier"], "turned around, the oldest favorite first");
    }

    #[test]
    fn a_favorite_without_a_date_leads_in_the_order_given() {
        let starred = vec![album("a", "Dated", Some(100)), album("b", "Zed", None), album("c", "Alpha", None)];
        let v = overview_albums(starred, Vec::new(), LibrarySort::Favorite, false, 0, |_| 0);
        assert_eq!(names(&v, |a| &a.name), ["Zed", "Alpha", "Dated"]);
    }

    #[test]
    fn other_orders_show_the_list_as_read() {
        let listed = vec![album("d", "B", None), album("e", "A", None)];
        let v = overview_albums(vec![album("a", "Fav", Some(1))], listed, LibrarySort::ByName, false, 0, |_| 0);
        assert_eq!(names(&v, |a| &a.name), ["B", "A"]);
    }

    #[test]
    fn a_shelf_holds_at_most_a_shelf_full() {
        let listed: Vec<Album> = (0..50).map(|i| album(&i.to_string(), &format!("A{i}"), None)).collect();
        assert_eq!(overview_albums(Vec::new(), listed, LibrarySort::Recent, false, 0, |_| 0).len(), OVERVIEW_SHELF);
    }

    #[test]
    fn sealed_playlists_lead_favorites_the_newest_first_then_the_last_played() {
        let p = |id: &str, name: &str, sealed: Option<bool>, at: Option<i64>| Playlist { id: id.into(), name: name.into(), starred: sealed, starred_at: at, ..Default::default() };
        let playlists = vec![
            p("1", "Gym", Some(false), None),
            p("2", "Calm", None, None),
            p("3", "Saved", Some(true), None),
            p("4", "Sealed", Some(true), Some(20)),
            p("5", "Never", Some(false), None),
            p("6", "Older", Some(true), Some(10)),
        ];
        let played = |p: &Playlist| match p.id.as_str() {
            "1" => 100,
            "2" => 200,
            _ => 0,
        };
        let v = overview_playlists(playlists.clone(), LibrarySort::Favorite, false, 0, played);
        assert_eq!(names(&v, |p| &p.name), ["Saved", "Sealed", "Older", "Calm", "Gym", "Never"], "a seal without a date (this session's) first");
        let v = overview_playlists(playlists, LibrarySort::ByName, false, 0, played);
        assert_eq!(names(&v, |p| &p.name), ["Calm", "Gym", "Never", "Older", "Saved", "Sealed"], "a seal leads only the favorites");
    }

    #[test]
    fn artists_take_their_star_dates_from_the_favorites() {
        let a = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
        let starred = vec![Artist { starred: true, starred_at: Some(5), ..a("2", "Bjork") }, Artist { starred: true, starred_at: Some(9), ..a("9", "Elsewhere") }];
        let artists = vec![a("1", "Air"), a("2", "Bjork"), a("3", "Cocteau Twins")];
        let played = |a: &Artist| if a.id == "3" { (10, 1) } else { (0, 0) };
        let v = overview_artists(artists.clone(), starred.clone(), LibrarySort::Favorite, false, 0, played);
        assert_eq!(names(&v, |a| &a.name), ["Elsewhere", "Bjork", "Cocteau Twins", "Air"]);
        let v = overview_artists(artists, starred, LibrarySort::Frequent, false, 0, played);
        assert_eq!(names(&v, |a| &a.name), ["Cocteau Twins", "Air", "Bjork", "Elsewhere"]);
    }

    #[test]
    fn without_an_index_the_songs_shelf_is_the_favorites_in_the_page_order() {
        let s = |id: &str, title: &str, at: i64, plays: u32| Song { id: id.into(), title: title.into(), starred: true, starred_at: Some(at), play_count: plays, ..Default::default() };
        let starred = vec![s("1", "One", 1, 5), s("2", "Two", 2, 1), s("3", "Three", 3, 0)];
        assert_eq!(names(&overview_songs(starred.clone(), None, LibrarySort::Favorite, false, 0), |s| &s.title), ["Three", "Two", "One"]);
        assert_eq!(names(&overview_songs(starred.clone(), None, LibrarySort::Frequent, false, 0), |s| &s.title), ["One", "Two", "Three"]);
        let listed = vec![s("4", "Four", 0, 0), s("2", "Two", 2, 1)];
        assert_eq!(names(&overview_songs(starred, Some(listed), LibrarySort::Favorite, false, 0), |s| &s.title), ["Three", "Two", "One", "Four"]);
    }

    #[test]
    fn genres_and_decades_go_by_plays_for_favorite() {
        let g = |name: &str, songs: u32| GenreTile { name: name.into(), song_count: songs, cover_art: None };
        let genres = vec![g("Rock", 50), g("Jazz", 10), g("Ambient", 5), g("Pop", 20)];
        let played = |g: &GenreTile| match g.name.as_str() {
            "Ambient" => (300, 40),
            "Jazz" => (100, 7),
            _ => (0, 0),
        };
        let v = overview_genres(genres.clone(), LibrarySort::Favorite, false, 0, played);
        assert_eq!(names(&v, |g| &g.name), ["Ambient", "Jazz", "Rock", "Pop"], "the unplayed by their songs");
        let v = overview_genres(genres, LibrarySort::ByName, true, 0, played);
        assert_eq!(names(&v, |g| &g.name), ["Rock", "Pop", "Jazz", "Ambient"]);
        let d = |start: u32| Decade { start, song_count: 1 };
        let v = overview_decades(vec![d(2000), d(1970), d(1990)], LibrarySort::ByName, false, 0, |_| (0, 0));
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1970, 1990, 2000]);
        let v = overview_decades(vec![d(2000), d(1970), d(1990)], LibrarySort::Recent, false, 0, |d| (if d.start == 1990 { 20 } else if d.start == 1970 { 10 } else { 0 }, 1));
        assert_eq!(v.iter().map(|d| d.start).collect::<Vec<_>>(), [1990, 1970, 2000], "the last played first");
    }

    #[test]
    fn a_shuffle_stays_put_for_its_seed_as_items_come_and_go() {
        let listed: Vec<Album> = (0..12).map(|i| album(&i.to_string(), &format!("Album {i}"), None)).collect();
        let order = |v: Vec<Album>, seed| names(&ranked(v, LibrarySort::Random, false, seed, |a| Rank { name: Cow::Borrowed(&a.name), ..Default::default() }), |a| &a.name);
        let once = order(listed.clone(), 7);
        assert_eq!(order(listed.iter().rev().cloned().collect(), 7), once, "the same whatever the order read");
        let fewer: Vec<String> = once.iter().filter(|n| *n != "Album 3").cloned().collect();
        assert_eq!(order(listed.iter().filter(|a| a.id != "3").cloned().collect(), 7), fewer);
        assert_ne!(order(listed, 8), once, "another opening, another shuffle");
    }
}
