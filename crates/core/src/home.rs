//! Home as a start shows it: everything this device keeps for the page, read at once and in one piece, so
//! the page is whole in its first frame; the server's answers follow ([`Client::read_refreshed`]).

use crate::browse::{home_sections_hidden, home_sections_shown, home_shelves, playlist_pin, shelf_albums_read, AlbumSort, HomeEdit, HomeKind, HomeSection, HomeShelf};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::library::{local_epoch_day, QueueOffer};
use crate::mixes::board::MixTile;
use crate::settings::SettingChange;
use crate::sources::PlaylistAt;
use crate::{Album, FeedShelf, Playlist, Song};
use nori_model::ItemKey;
use std::sync::Arc;

/// What one Home shelf holds.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShelfItems {
    Albums { v: Vec<Album> },
    Playlists { v: Vec<Playlist> },
    Songs { v: Vec<Song> },
    /// One playlist's songs, the playlist saying what it is called.
    Playlist { playlist: Playlist, v: Vec<Song> },
}

/// Home from what this device keeps.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HomeKept {
    /// "For you": the favourites' tile, then the mixes; empty when the sections have none.
    pub mixes: Vec<MixTile>,
    /// The sources' own Homes (`ProfileRules::feed`) as last shown, one after another; None for a
    /// library's Home or none kept.
    pub feed: Option<Vec<FeedShelf>>,
    /// The shelf of each section asked for, in their order: what is kept, None where nothing is yet ("For
    /// you" has none of its own). Nothing kept when no source is a library: a service's Home is its feed
    /// alone.
    pub shelves: Vec<Option<ShelfItems>>,
    /// The order the shelves and the feed's shelves show in ([`home_woven`]).
    pub places: Vec<HomePlace>,
    /// The queue left on the server as it last answered, when it is worth offering.
    pub offer: Option<QueueOffer>,
}

/// One of Home's shelves in the order they show: section `at` of the library's, or shelf `at` of the
/// sources' own feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomePlace {
    Row { at: u32 },
    Feed { at: u32 },
}

/// What a shelf shows, as it is told apart from another's: each item's kind and plain name and artist.
fn looks(shelf: Either<'_>) -> std::collections::HashSet<(u8, String, String)> {
    use nori_library::merged::plain;
    let songs = |v: &[Song]| v.iter().map(|s| (0, plain(&s.title), plain(&s.artist))).collect::<Vec<_>>();
    let albums = |v: &[Album]| v.iter().map(|a| (1, plain(&a.name), plain(&a.artist))).collect::<Vec<_>>();
    let playlists = |v: &[Playlist]| v.iter().map(|p| (2, plain(&p.name), String::new())).collect::<Vec<_>>();
    match shelf {
        Either::Row(Some(ShelfItems::Songs { v } | ShelfItems::Playlist { v, .. })) => songs(v).into_iter().collect(),
        Either::Row(Some(ShelfItems::Albums { v })) => albums(v).into_iter().collect(),
        Either::Row(Some(ShelfItems::Playlists { v })) => playlists(v).into_iter().collect(),
        Either::Row(None) => Default::default(),
        Either::Feed(f) => songs(&f.songs).into_iter().chain(albums(&f.albums)).chain(playlists(&f.playlists)).chain(f.artists.iter().map(|a| (3, nori_library::merged::plain(&a.name), String::new()))).collect(),
    }
}

enum Either<'a> {
    Row(&'a Option<ShelfItems>),
    Feed(&'a FeedShelf),
}

/// Home's shelves in the order they show: the library's rows (`rows`, across every source), each of them,
/// and the sources' own feed shelves (`feed`) in turns, a row first, the rest of the longer after. A feed
/// shelf near-identical to a row or to the feed shelf kept before it (at least half of the smaller's items
/// in the other) is left out, the next one taking its turn: a service's feed often holds the library's own
/// shelf again. So a row keeps its place as its shelf comes and as the feed changes, while the feed has
/// shelves enough.
pub fn home_woven(rows: &[Option<ShelfItems>], feed: &[FeedShelf]) -> Vec<HomePlace> {
    let repeats = |a: &std::collections::HashSet<_>, b: &std::collections::HashSet<_>| {
        let smaller = a.len().min(b.len());
        smaller > 0 && a.intersection(b).count() * 2 >= smaller
    };
    let row_looks: Vec<_> = rows.iter().map(|r| looks(Either::Row(r))).collect();
    let mut kept = Vec::new();
    let mut before = std::collections::HashSet::new();
    for (at, shelf) in feed.iter().enumerate() {
        let shown = looks(Either::Feed(shelf));
        if repeats(&shown, &before) || row_looks.iter().any(|r| repeats(&shown, r)) {
            continue;
        }
        kept.push(HomePlace::Feed { at: at as u32 });
        before = shown;
    }
    let mut rows = (0..rows.len() as u32).map(|at| HomePlace::Row { at });
    let mut kept = kept.into_iter();
    let mut out = Vec::new();
    loop {
        match (rows.next(), kept.next()) {
            (None, None) => return out,
            (row, shelf) => out.extend(row.into_iter().chain(shelf)),
        }
    }
}

/// [`home_woven`] for a client that holds the shelves as lists.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_places(rows: Vec<Option<ShelfItems>>, feed: Vec<FeedShelf>) -> Vec<HomePlace> {
    home_woven(&rows, &feed)
}

/// What a Home can still add, for the editor's choices.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HomeAdditions {
    /// The kinds that need no choice and aren't shown, in the order a new Home shows them.
    pub kinds: Vec<HomeKind>,
    /// The playlists the profile lists that have no section.
    pub playlists: Vec<Playlist>,
    /// The genres of the offline index that have no section, most songs first.
    pub genres: Vec<String>,
    /// The decades' start years of the offline index that have no section, newest first.
    pub decades: Vec<u32>,
}

/// What a shelf's page holds, as it shows on Home.
pub fn shelf_items(shelf: &HomeShelf, page: Page) -> Option<ShelfItems> {
    match (shelf, page) {
        (HomeShelf::Albums { .. } | HomeShelf::Genre { .. } | HomeShelf::Decade { .. }, Page::Albums { v }) => Some(ShelfItems::Albums { v }),
        (HomeShelf::Playlists { take }, Page::Playlists { v }) => Some(ShelfItems::Playlists { v: v.into_iter().take(*take as usize).collect() }),
        (HomeShelf::Playlist { limit, .. }, Page::PlaylistPage { v }) => Some(playlist_items(v, *limit)),
        _ => None,
    }
}

fn playlist_items(detail: crate::PlaylistDetail, limit: u32) -> ShelfItems {
    ShelfItems::Playlist { playlist: detail.playlist, v: detail.songs.into_iter().take(limit as usize).collect() }
}

/// The read behind page `offset` of a shelf; None for one read from the offline index, and for "For you".
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn shelf_read_at(shelf: &HomeShelf, offset: u32) -> Option<Read> {
    match shelf {
        HomeShelf::Albums { sort, size, follows_stars } => Some(shelf_albums_read(*sort, *size, *follows_stars, offset)),
        HomeShelf::Genre { name, size } => Some(Read::AlbumList { kind: AlbumSort::ByGenre, size: *size as i32, offset: offset as i32, genre: Some(name.clone()) }),
        HomeShelf::Decade { start, size } => {
            let years = nori_library::browse::decade_years(*start);
            Some(Read::AlbumsByYear { from: years.from as i32, to: years.to as i32, size: *size as i32, offset: offset as i32 })
        }
        HomeShelf::Playlists { .. } => Some(Read::PlaylistList),
        HomeShelf::Playlist { key, .. } => Some(Read::PlaylistById { id: key.id.clone() }),
        HomeShelf::Songs { .. } | HomeShelf::ForYou => None,
    }
}

/// The read behind a shelf as Home shows it.
pub fn shelf_read(shelf: &HomeShelf) -> Option<Read> {
    shelf_read_at(shelf, 0)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The sections of the profile's Home, in the order kept: a profile without an account's only the
    /// server's album shelves, "For you" only where there are mixes (`browse::home_sections_shown`).
    pub fn home_sections(&self) -> Vec<HomeSection> {
        home_sections_shown(self.core.home_sections_of(&self.core.id), &self.core.rules())
    }

    /// Home's `sections` (some of [`Client::home_sections`]) from what this device keeps. Nothing is asked
    /// of the server: the stored favourites are handed to the mixes and the period's missing mixes drawn
    /// from the index, so it all comes at once. A profile of several sources has one Home: its sections
    /// across every source, the feeds of those that have their own Home woven in.
    pub fn home_kept(&self, sections: Vec<HomeSection>) -> NetResult<HomeKept> {
        let mixes = if sections.iter().any(|s| s.kind == HomeKind::ForYou) && self.mixes_anywhere() {
            self.mix_favourites_stored()?;
            self.core.mix_warm(local_epoch_day());
            self.core.mix_cards(self.core.session.settings.in_effect(|p| p.taste_model))
        } else {
            Vec::new()
        };
        let feed = self.home_feed_kept()?;
        let library = self.library_home();
        let shelves = home_shelves(sections).iter().map(|shelf| if library { self.shelf_kept(shelf) } else { Ok(None) }).collect::<NetResult<Vec<_>>>()?;
        let places = home_woven(&shelves, feed.as_deref().unwrap_or_default());
        Ok(HomeKept { mixes, feed, shelves, places, offer: self.queue_offer_kept(false, None)? })
    }

    /// The profile's Home after `edit` (move a section over another, set its layout or size, hide it,
    /// add one: [`HomeEdit`]), kept; None when it can't be made.
    pub fn home_edit(&self, edit: HomeEdit) -> Option<SettingChange> {
        self.core.session.settings.home_edit(self.core.id.clone(), edit)
    }

    /// What the profile's Home can add: the kinds that are hidden, the playlists (as kept), and the genres
    /// and decades of the offline index, each leaving out what Home shows already.
    pub fn home_additions(&self) -> NetResult<HomeAdditions> {
        let shown = self.core.home_sections_of(&self.core.id);
        let rules = self.core.rules();
        let kinds = home_sections_hidden(shown.clone()).into_iter().map(HomeSection::new).collect();
        let kinds = home_sections_shown(kinds, &rules).into_iter().map(|s| s.kind).collect();
        let shows = |kind: HomeKind| shown.iter().any(|s| s.kind == kind);
        let playlists = match self.read_kept(Read::PlaylistList)? {
            Some(Page::Playlists { v }) if rules.account => v.into_iter().filter(|p| !shows(HomeKind::Playlist { key: playlist_pin(p, &self.core.id) })).collect(),
            _ => Vec::new(),
        };
        let genres = self.core.genre_tiles(u32::MAX)?.into_iter().map(|g| g.name).filter(|name| !shows(HomeKind::Genre { name: name.clone() })).collect();
        let decades = self.core.browse_decades()?.into_iter().map(|d| d.start).filter(|start| !shows(HomeKind::Decade { start: *start })).collect();
        Ok(HomeAdditions { kinds, playlists, genres, decades })
    }

    /// What each of `sections` is called where its kind has no fixed name: a playlist's, as this device keeps
    /// it. None for any other kind, and for a playlist not kept yet.
    pub fn home_section_names(&self, sections: Vec<HomeSection>) -> NetResult<Vec<Option<String>>> {
        sections
            .into_iter()
            .map(|section| match section.kind {
                HomeKind::Playlist { key } => Ok(match self.shelf_kept(&HomeShelf::Playlist { key, limit: 0 })? {
                    Some(ShelfItems::Playlist { playlist, .. }) => Some(playlist.name),
                    _ => None,
                }),
                _ => Ok(None),
            })
            .collect()
    }

    /// What the server answers for `shelf` when it differs from what is kept; None when it is the same, the
    /// kept one is fresh, the server can't be reached while one is kept, or the shelf is read from this
    /// device alone ("For you", the indexed songs, nori's own playlists).
    pub async fn shelf_refreshed(&self, shelf: HomeShelf) -> NetResult<Option<ShelfItems>> {
        let Some(read) = shelf_read(&shelf) else { return Ok(None) };
        let page = match &shelf {
            HomeShelf::Playlist { key, .. } => match self.playlist_section_at(key) {
                PlaylistAt::Device => None,
                PlaylistAt::Source { source } => match self.playlist_client(&source) {
                    Some(keeper) => keeper.as_deref().unwrap_or(self).read_refreshed(read).await?,
                    None => None,
                },
            },
            _ => self.read_refreshed(read).await?,
        };
        Ok(page.and_then(|p| shelf_items(&shelf, p)))
    }

    /// Where the playlist of section `key` is kept: nori's own when the profile has one by its id, else its
    /// source.
    pub fn playlist_section_at(&self, key: &ItemKey) -> PlaylistAt {
        match key.source.as_deref() {
            Some(source) if source != self.core.id => PlaylistAt::Source { source: Some(source.to_string()) },
            _ if self.core.mixed_playlist(key.id.clone()).ok().flatten().is_some() => PlaylistAt::Device,
            _ => PlaylistAt::Source { source: None },
        }
    }

    /// The server's answer to `read` when it differs from the page kept for it; None when it is the same,
    /// the kept one is fresh, or the server can't be reached while one is kept.
    pub async fn read_refreshed(&self, read: Read) -> NetResult<Option<Page>> {
        if !self.others_for(&read).is_empty() {
            return self.read_refreshed_merged(read).await;
        }
        let stored = self.read_stored(read.clone())?;
        if stored.fresh {
            return Ok(None);
        }
        self.read_refresh(read, stored.digest).await
    }
}

impl Client {
    /// The client that keeps a playlist of `source`: this one for its own; None for a source the profile
    /// no longer has.
    fn playlist_client(&self, source: &Option<String>) -> Option<Option<Arc<Client>>> {
        match source {
            None => Some(None),
            Some(source) => self.core.source(source).map(Some),
        }
    }

    /// What this device keeps of `shelf`: None where nothing is yet.
    fn shelf_kept(&self, shelf: &HomeShelf) -> NetResult<Option<ShelfItems>> {
        match (shelf, shelf_read(shelf)) {
            (HomeShelf::Songs { sort, descending, limit }, _) => Ok(Some(ShelfItems::Songs { v: self.core.browse_songs(sort.clone(), *descending, false, 0, 0, 0, *limit)? })),
            (HomeShelf::Playlist { key, limit }, Some(read)) => match self.playlist_section_at(key) {
                PlaylistAt::Device => Ok(self.core.mixed_playlist(key.id.clone())?.map(|own| playlist_items(own, *limit))),
                PlaylistAt::Source { source } => match self.playlist_client(&source) {
                    Some(keeper) => Ok(keeper.as_deref().unwrap_or(self).read_kept(read)?.and_then(|p| shelf_items(shelf, p))),
                    None => Ok(None),
                },
            },
            (_, Some(read)) => Ok(self.read_kept(read)?.and_then(|p| shelf_items(shelf, p))),
            (_, None) => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::settings::{HomeLayout, HomeSize, SavedServer};

    fn albums(v: &Option<ShelfItems>) -> Vec<String> {
        match v {
            Some(ShelfItems::Albums { v }) => v.iter().map(|a| a.id.clone()).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn home_comes_whole_from_what_is_kept_without_asking() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.set_rules(crate::browse::ProfileRules { account: true, mixes: true, feed: false, ..c.core.rules() });
        c.core.session.settings.edit_by_name("queueOffer", "true").unwrap();
        let sections = [HomeKind::ForYou, HomeKind::Recent, HomeKind::Playlists, HomeKind::Newest, HomeKind::TopSongs].map(HomeSection::new).to_vec();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"r1","name":"R"}]}}}"#);
        block(c.read_each(shelf_read(&home_shelves(vec![HomeSection::new(HomeKind::Recent)])[0]).unwrap(), |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"P"},{"id":"p2","name":"Q"}]}}}"#);
        block(c.read_each(Read::PlaylistList, |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","playQueue":{"current":"b","position":1200,"changedBy":"NavidromeUI","entry":[{"id":"a","title":"A","isDir":false},{"id":"b","title":"B","isDir":false}]}}}"#);
        assert!(block(c.queue_offer(false, None)).unwrap().is_some());
        let asked = fake.asked().len();

        let kept = c.home_kept(sections.clone()).unwrap();
        assert_eq!(fake.asked().len(), asked, "nothing asked of the server");
        assert_eq!(kept.shelves[0], None, "\"For you\" has no shelf of its own");
        assert_eq!(albums(&kept.shelves[1]), ["r1"]);
        assert!(matches!(&kept.shelves[2], Some(ShelfItems::Playlists { v }) if v.len() == 2));
        assert_eq!(kept.shelves[3], None, "nothing kept for it yet");
        assert_eq!(kept.shelves[4], Some(ShelfItems::Songs { v: Vec::new() }), "the offline index, empty");
        assert_eq!(kept.mixes[0].id, crate::mixes::board::FAVOURITES_MIX);
        assert_eq!(kept.offer.map(|o| o.index), Some(1), "the queue the server last offered");
        assert!(c.home_kept(sections[1..].to_vec()).unwrap().mixes.is_empty(), "no \"For you\", no mixes");
    }

    /// Rows and feed shelves take turns, a row first; a feed shelf repeating most of a row or of the feed
    /// shelf before it is left out, and a shelf not read yet repeats nothing.
    #[test]
    fn home_weaves_rows_and_feeds_without_repeating_a_shelf() {
        let album = |name: &str| Album { name: name.into(), artist: "A".into(), ..Default::default() };
        let song = |title: &str| Song { title: title.into(), artist: "A".into(), ..Default::default() };
        let row = |names: &[&str]| Some(ShelfItems::Albums { v: names.iter().map(|n| album(n)).collect() });
        let shelf = |songs: &[&str], albums: &[&str]| FeedShelf { songs: songs.iter().map(|t| song(t)).collect(), albums: albums.iter().map(|n| album(n)).collect(), ..Default::default() };
        use HomePlace::{Feed, Row};
        let rows = [row(&["One", "Two"]), None, row(&["Three"])];
        let feed = [shelf(&[], &["two", "one", "Seven"]), shelf(&["Hey"], &[]), shelf(&["Hey", "Jude"], &[])];
        assert_eq!(home_woven(&rows, &feed), [Row { at: 0 }, Feed { at: 1 }, Row { at: 1 }, Row { at: 2 }], "the feed's first repeats row 0, its last its second");
        assert_eq!(home_woven(&rows, &[]), [Row { at: 0 }, Row { at: 1 }, Row { at: 2 }], "a library's Home");
        assert_eq!(home_woven(&[], &feed), [Feed { at: 0 }, Feed { at: 1 }], "a service's Home, its repeated shelf once");
    }

    /// A row keeps its place on Home as its shelf comes and repeats a feed shelf, and as the feed changes
    /// from one session to the next: the feed's next shelf takes the left one's turn.
    #[test]
    fn home_rows_keep_their_places() {
        let album = |name: &str| Album { name: name.into(), artist: "A".into(), ..Default::default() };
        let row = |names: &[&str]| Some(ShelfItems::Albums { v: names.iter().map(|n| album(n)).collect() });
        let shelf = |albums: &[&str]| FeedShelf { albums: albums.iter().map(|n| album(n)).collect(), ..Default::default() };
        let places = |rows: &[Option<ShelfItems>], feed: &[FeedShelf]| -> Vec<usize> {
            home_woven(rows, feed).iter().enumerate().filter(|(_, p)| matches!(p, HomePlace::Row { .. })).map(|(i, _)| i).collect()
        };
        let feed = [shelf(&["F1"]), shelf(&["F2"]), shelf(&["F3"]), shelf(&["F4"])];
        let reading = [row(&["R0"]), None, row(&["R2"])];
        let read = [row(&["R0"]), row(&["F2"]), row(&["R2"])];
        assert_eq!(places(&reading, &feed), [0, 2, 4]);
        assert_eq!(places(&read, &feed), [0, 2, 4], "the row read repeats a feed shelf");
        let next_session = [shelf(&["R0"]), shelf(&["G1"]), shelf(&["G2"]), shelf(&["G3"])];
        assert_eq!(places(&read, &next_session), [0, 2, 4], "another feed, its first the library's own row");
    }

    #[test]
    fn a_sections_full_view_opens_on_what_its_shelf_shows() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let list = |ids: &[&str]| {
            let albums: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}","name":"{id}"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{}]}}}}}}"#, albums.join(","))
        };
        let section = HomeSection::new(HomeKind::Newest);
        let first_page = shelf_read(&crate::browse::home_section_page(section.clone(), 0).unwrap()).unwrap();
        // The full view opened once, then albums were added and Home showed them.
        fake.answer(&list(&["a", "b"]));
        block(c.read_fetch(first_page.clone(), None, None)).unwrap();
        fake.answer(&list(&["c", "a", "b"]));
        block(c.read_fetch(shelf_read(&home_shelves(vec![section.clone()])[0]).unwrap(), None, None)).unwrap();

        let shelf = albums(&c.home_kept(vec![section]).unwrap().shelves[0]);
        let opened = c.read_stored(first_page).unwrap().page.map(|p| p.albums().into_iter().map(|a| a.id).collect::<Vec<_>>());
        assert_eq!(shelf, ["c", "a", "b"]);
        assert_eq!(opened, Some(shelf), "the full view's first page is the shelf's own");
    }

    /// A playlist's section holds its first `size` songs and its name; a genre's and a decade's, their
    /// albums, each read as kept and asked of the server with the section's size.
    #[test]
    fn a_playlist_a_genre_and_a_decade_are_read_as_kept() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let key = ItemKey { source: Some("t".into()), id: "p1".into() };
        let sized = |kind, size| HomeSection { size, ..HomeSection::new(kind) };
        let sections = vec![
            sized(HomeKind::Playlist { key: key.clone() }, HomeSize::Ten),
            sized(HomeKind::Genre { name: "Jazz".into() }, HomeSize::Forty),
            sized(HomeKind::Decade { start: 1990 }, HomeSize::Ten),
        ];
        let shelves = home_shelves(sections.clone());
        let reads: Vec<Read> = shelves.iter().filter_map(shelf_read).collect();
        assert!(matches!(&reads[0], Read::PlaylistById { id } if id == "p1"));
        assert!(matches!(&reads[1], Read::AlbumList { kind: AlbumSort::ByGenre, size: 40, offset: 0, genre: Some(g) } if g == "Jazz"));
        assert!(matches!(&reads[2], Read::AlbumsByYear { from: 1990, to: 1999, size: 10, offset: 0 }));
        assert_eq!(c.home_kept(sections.clone()).unwrap().shelves, [None, None, None], "nothing kept yet");

        let songs: Vec<String> = (1..=12).map(|n| format!(r#"{{"id":"s{n}","title":"S{n}","isDir":false}}"#)).collect();
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"p1","name":"Road","entry":[{}]}}}}}}"#, songs.join(",")));
        block(c.read_each(reads[0].clone(), |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"j1","name":"J"}]}}}"#);
        block(c.read_each(reads[1].clone(), |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"n1","name":"N"}]}}}"#);
        block(c.read_each(reads[2].clone(), |_| {})).unwrap();
        let asked = fake.asked().len();

        let kept = c.home_kept(sections).unwrap().shelves;
        assert_eq!(fake.asked().len(), asked, "nothing asked of the server");
        let Some(ShelfItems::Playlist { playlist, v }) = &kept[0] else { panic!("{:?}", kept[0]) };
        assert_eq!((playlist.name.as_str(), v.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()), ("Road", ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10"].to_vec()), "the first ten");
        assert_eq!((albums(&kept[1]), albums(&kept[2])), (vec!["j1".to_string()], vec!["n1".to_string()]));
    }

    /// A playlist section is called what its playlist is, once the playlist is kept; the other kinds have no
    /// name of their own to give.
    #[test]
    fn a_playlist_section_is_named_by_its_playlist() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let key = ItemKey { source: Some("t".into()), id: "p1".into() };
        let sections = vec![HomeSection::new(HomeKind::Recent), HomeSection::new(HomeKind::Playlist { key })];
        assert_eq!(c.home_section_names(sections.clone()).unwrap(), [None, None], "not kept yet");
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","name":"Road","entry":[]}}}"#);
        block(c.read_each(Read::PlaylistById { id: "p1".into() }, |_| {})).unwrap();
        assert_eq!(c.home_section_names(sections).unwrap(), [None, Some("Road".to_string())]);
    }

    /// nori's own playlist a section names is read from this device, with no read of the server.
    #[test]
    fn a_pinned_playlist_of_noris_own_is_read_from_the_device() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let own = c.core.mixed_playlist_create("Mine".into(), vec![Song { id: "s1".into(), title: "S".into(), ..Default::default() }]).unwrap();
        let key = ItemKey { source: Some("t".into()), id: own.id };
        assert_eq!(c.playlist_section_at(&key), PlaylistAt::Device);
        let kept = c.home_kept(vec![HomeSection::new(HomeKind::Playlist { key: key.clone() })]).unwrap().shelves;
        let Some(ShelfItems::Playlist { playlist, v }) = &kept[0] else { panic!("{:?}", kept[0]) };
        assert_eq!((playlist.name.as_str(), v.len()), ("Mine", 1));
        assert_eq!(block(c.shelf_refreshed(HomeShelf::Playlist { key, limit: 20 })).unwrap(), None);
        assert!(fake.asked().is_empty(), "nothing asked of the server");
    }

    /// Pinning adds a section to the Home of the profile that keeps the playlist and no other's; unpinning
    /// takes it off; a Home holding the most sections takes no more.
    #[test]
    fn a_pin_is_a_section_of_its_own_profiles_home() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let mut prefs = c.core.session.settings.open("").unwrap();
        prefs.servers = ["t", "b"].map(|id| SavedServer { id: id.into(), ..Default::default() }).to_vec();
        c.core.session.settings.put(prefs);
        let key = |profile: &str| HomeKind::Playlist { key: ItemKey { source: Some(profile.into()), id: "p1".into() } };
        let kinds = |profile: &str| c.core.home_sections_of(profile).into_iter().map(|s| s.kind).collect::<Vec<_>>();
        let usual = kinds("t");

        let own = PlaylistAt::Source { source: None };
        assert!(!c.core.playlist_pinned("p1".into(), own.clone()));
        assert!(c.core.pin_playlist("p1".into(), own.clone(), true));
        assert!(c.core.playlist_pinned("p1".into(), own.clone()));
        assert_eq!(kinds("t"), [usual.clone(), vec![key("t")]].concat(), "at the end");
        assert!(!c.core.pin_playlist("p1".into(), own.clone(), true), "pinned already");

        assert!(c.core.pin_playlist("p1".into(), PlaylistAt::Source { source: Some("b".into()) }, true));
        assert_eq!(kinds("b"), [usual.clone(), vec![key("b")]].concat(), "the profile that keeps it");
        assert_eq!(kinds("t"), [usual.clone(), vec![key("t")]].concat(), "this one's own is untouched");
        assert!(c.core.pin_playlist("p1".into(), own.clone(), false));
        assert_eq!((kinds("t"), kinds("b").last().cloned()), (usual, Some(key("b"))));
        assert!(!c.core.pin_playlist("p1".into(), own, false), "not pinned");

        for n in 0..nori_settings::settings::HOME_SECTIONS_MAX {
            c.core.pin_playlist(format!("q{n}"), PlaylistAt::Source { source: None }, true);
        }
        assert!(!c.core.pin_playlist("last".into(), PlaylistAt::Source { source: None }, true), "the most sections");
    }

    /// The editor's actions reorder, resize and hide sections and are kept; what can be added leaves out
    /// what is shown.
    #[test]
    fn the_editors_actions_persist() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let mut prefs = c.core.session.settings.open("").unwrap();
        prefs.servers = vec![SavedServer { id: "t".into(), ..Default::default() }];
        c.core.session.settings.put(prefs);
        let shown = || c.core.home_sections_of("t");
        let kinds = || shown().into_iter().map(|s| s.kind).collect::<Vec<_>>();

        assert!(c.home_edit(HomeEdit::Place { kind: HomeKind::Random, over: HomeKind::ForYou }).is_some());
        assert_eq!(kinds()[0], HomeKind::Random);
        assert!(c.home_edit(HomeEdit::Layout { kind: HomeKind::Newest, layout: HomeLayout::Grid }).is_some());
        assert!(c.home_edit(HomeEdit::Layout { kind: HomeKind::Newest, layout: HomeLayout::Rows }).is_none(), "albums have no rows");
        assert!(c.home_edit(HomeEdit::Size { kind: HomeKind::Newest, size: HomeSize::Forty }).is_some());
        assert!(c.home_edit(HomeEdit::Remove { kind: HomeKind::TopSongs }).is_some());
        let newest = shown().into_iter().find(|s| s.kind == HomeKind::Newest).unwrap();
        assert_eq!((newest.layout, newest.size), (HomeLayout::Grid, HomeSize::Forty));
        assert!(!kinds().contains(&HomeKind::TopSongs));

        let more = c.home_additions().unwrap();
        assert!(more.kinds.contains(&HomeKind::TopSongs) && !more.kinds.contains(&HomeKind::Newest));
        assert!(c.home_edit(HomeEdit::Add { kind: HomeKind::TopSongs }).is_some());
        assert_eq!(kinds().last(), Some(&HomeKind::TopSongs));
        assert!(!c.home_additions().unwrap().kinds.contains(&HomeKind::TopSongs));
    }

    #[test]
    fn a_refresh_brings_only_what_changed() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let queue = |at: u32| format!(r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"current":"a","position":{at},"changedBy":"x","entry":[{{"id":"a","title":"A","isDir":false}}]}}}}}}"#);
        fake.answer(&queue(1));
        assert!(block(c.read_refreshed(Read::PullQueue)).unwrap().is_some(), "nothing kept: the server's");
        fake.answer(&queue(1));
        assert!(block(c.read_refreshed(Read::PullQueue)).unwrap().is_none(), "the same again");
        fake.answer(&queue(2));
        assert!(block(c.read_refreshed(Read::PullQueue)).unwrap().is_some(), "changed");
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(block(c.read_refreshed(Read::PullQueue)).unwrap().is_none(), "unreachable, one kept");
    }
}
