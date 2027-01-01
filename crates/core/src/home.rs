//! Home as a start shows it: everything this device keeps for the page, read at once and in one piece, so
//! the page is whole in its first frame; the server's answers follow ([`Client::read_refreshed`]).

use crate::browse::{home_row_more, home_row_page, home_rows_shown, home_shelves, shelf_albums_read, HomeShelf};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::library::{local_epoch_day, QueueOffer};
use crate::mixes::board::MixTile;
use crate::settings::HomeRow;
use crate::transport::NetError;
use crate::{Album, FeedShelf, Playlist, Song};
use crate::order::Arrange;
use std::sync::Arc;
use std::collections::HashSet;
use nori_library::merged::plain;

/// A temporary choice offered by one source on its regular Home feed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HomeFilter {
    pub source: Option<String>,
    pub id: String,
    pub label: String,
}

/// What one Home shelf holds.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShelfItems {
    Albums { v: Vec<Album> },
    Playlists { v: Vec<Playlist> },
    Songs { v: Vec<Song> },
}

/// How a client reads Home.
pub enum HomeRowRead {
    /// Honor the profile's offline mode.
    Profile,
    /// The browser has no downloads view.
    Online,
    /// A preview on Home, limited to the shelf size.
    Shelf,
    /// As Profile, keeping favorites while a star is on its way (`Client::read_cached`).
    KeepPendingStars,
}

/// Each answer for the same offset replaces the previous one, including whether more follow.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait HomeRowShown: Send + Sync {
    fn show(&self, items: ShelfItems, more: bool);
}

/// Home from what this device keeps.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HomeKept {
    /// "For you": the favourites' tile, then the mixes; empty when the page has none.
    pub mixes: Vec<MixTile>,
    /// The sources' own Homes (`ProfileRules::feed`) as last shown, one after another, then the shelves
    /// plugins put on Home; None when none is kept. A library's Home may have the plugins' alone, beside all
    /// of its rows: whether the page has rows is [`Client::library_home`]'s to say.
    pub feed: Option<Vec<FeedShelf>>,
    /// The shelves of the rows asked for, in their order: what is kept, None where nothing is yet. None
    /// when no source is a library: a service's Home is its feed alone.
    pub shelves: Vec<Option<ShelfItems>>,
    /// The order the shelves and the feed's shelves show in ([`home_woven`]).
    pub places: Vec<HomePlace>,
    /// The queue left on the server as it last answered, when it is worth offering.
    pub offer: Option<QueueOffer>,
}

/// One of Home's shelves in the order they show: row `at` of the library's, or shelf `at` of the
/// sources' own feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomePlace {
    Row { at: u32 },
    Feed { at: u32 },
}

/// What a shelf shows, as it is told apart from another's: each item's kind and plain name and artist.
#[derive(PartialEq, Eq, Hash)]
enum Look {
    Song(String, String),
    Album(String, String),
    Playlist(String),
    Artist(String),
}

/// Home's shelves in the order they show: the library's rows (`rows`, across every source), each of them,
/// and the sources' own feed shelves and the plugins' (`feed`) in turns, a row first, the rest of the longer
/// after. A feed shelf near-identical to a row or to the feed shelf kept before it (at least half of the
/// smaller's items in the other) is left out, the next one taking its turn: a service's feed often holds the
/// library's own shelf again. So a row keeps its place as its shelf comes and as the feed changes, while the
/// feed has shelves enough. A plugin's shelf is never left out: the user added it, and it is made of the
/// library's own items, so it often shares some with a row.
pub fn home_woven(rows: &[Option<ShelfItems>], feed: &[FeedShelf]) -> Vec<HomePlace> {
    let song = |s: &Song| Look::Song(plain(&s.title), plain(&s.artist));
    let album = |a: &Album| Look::Album(plain(&a.name), plain(&a.artist));
    let playlist = |p: &Playlist| Look::Playlist(plain(&p.name));
    let repeats = |a: &HashSet<Look>, b: &HashSet<Look>| {
        let smaller = a.len().min(b.len());
        smaller > 0 && a.intersection(b).nth((smaller - 1) / 2).is_some()
    };
    let row_looks = std::cell::OnceCell::new();
    let mut before = HashSet::new();
    let mut out = Vec::with_capacity(rows.len() + feed.len());
    let mut places = (0..rows.len() as u32).map(|at| HomePlace::Row { at });
    for (at, shelf) in feed.iter().enumerate() {
        if shelf.plugin.is_none() {
            let shown = shelf.songs.iter().map(song)
                .chain(shelf.albums.iter().map(album))
                .chain(shelf.playlists.iter().map(playlist))
                .chain(shelf.artists.iter().map(|a| Look::Artist(plain(&a.name))))
                .collect();
            let library = row_looks.get_or_init(|| rows.iter().flatten().map(|r| match r {
                ShelfItems::Songs { v } => v.iter().map(song).collect(),
                ShelfItems::Albums { v } => v.iter().map(album).collect(),
                ShelfItems::Playlists { v } => v.iter().map(playlist).collect(),
            }).collect::<Vec<_>>());
            if repeats(&shown, &before) || library.iter().any(|r| repeats(&shown, r)) {
                continue;
            }
            before = shown;
        }
        out.extend(places.next());
        out.push(HomePlace::Feed { at: at as u32 });
    }
    out.extend(places);
    out
}

/// [`home_woven`] for a client that holds the shelves as lists.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_places(rows: Vec<Option<ShelfItems>>, feed: Vec<FeedShelf>) -> Vec<HomePlace> {
    home_woven(&rows, &feed)
}

/// What a shelf's page holds, as the shelf of `core`'s Home shows it.
pub fn shelf_items(shelf: &HomeShelf, page: Page, core: &crate::Core) -> Option<ShelfItems> {
    match (shelf, page) {
        (HomeShelf::Albums { .. }, Page::Albums { v }) => Some(ShelfItems::Albums { v }),
        (HomeShelf::Playlists { take }, Page::Playlists { v }) => Some(ShelfItems::Playlists { v: core.home_playlists(v, *take) }),
        _ => None,
    }
}

/// One song on this device as offline mode's Home ranks it: a finished download, or one whole in the
/// stream cache.
struct Heard {
    song: Song,
    /// Downloaded, so it stays; a cached song may be evicted.
    downloaded: bool,
    /// The last time it was heard anywhere this device knows of, in milliseconds; 0 for never.
    last_ms: i64,
    plays: u32,
}

impl crate::Core {
    /// Every song of the profile on this device, the newest download first and then the newest cached, with
    /// the freshest listening this device knows. A download's own play count and last play are the server's when it was downloaded and
    /// never move after, so this device's plays (`song_stats`) and the offline index's copy of the server's
    /// counts are read beside them. Each count is the largest of the three, not their sum: a play here
    /// reaches the server and then the index, and would otherwise count twice.
    fn songs_here(&self) -> crate::Result<Vec<Heard>> {
        let cached: std::collections::HashSet<_> = self.cached_songs()?.iter().map(crate::Keyed::key).collect();
        let mut heard = self.heard_in("downloads", "i.done=1", true)?;
        if !cached.is_empty() {
            // One song may be cached at several qualities; a download is not cached beside it.
            let mut left = cached;
            heard.extend(self.heard_in("stream_cached", "1", false)?.into_iter().filter(|h| left.remove(&crate::Keyed::key(&h.song))));
        }
        Ok(heard)
    }

    /// The songs of `table` (`i`) that are `kept`, newest first.
    fn heard_in(&self, table: &str, kept: &str, downloaded: bool) -> crate::Result<Vec<Heard>> {
        let c = self.db.lock();
        let sql = format!(
            concat!(
                "SELECT coalesce(st.last_played_ms, 0), coalesce(st.plays, 0), coalesce(ix.play_count, 0), ix.played, {} FROM {} i ",
                "LEFT JOIN song_stats st ON st.server=i.server AND st.song_id=i.id ",
                "LEFT JOIN items ix ON ix.server=i.server AND ix.kind=?1 AND ix.id=i.id ",
                "WHERE i.server ", crate::db::in_profile!(), " AND {} ORDER BY i.ts DESC"
            ),
            crate::db::items::SONG, table, kept
        );
        let mut st = c.prepare_cached(&sql)?;
        Ok(crate::db::read_rows(&mut st, [crate::db::ItemKind::Song], "songs on this device", &mut |r| {
            let song = crate::db::items::song(r, 4)?;
            let played = |at: Option<&str>| at.map_or(0, crate::db::iso_ms);
            let indexed: Option<String> = r.get(3)?;
            let count = |n: i64| u32::try_from(n).unwrap_or(0);
            Ok(Heard {
                last_ms: r.get::<_, i64>(0)?.max(played(indexed.as_deref())).max(played(song.played.as_deref())),
                plays: count(r.get(1)?).max(count(r.get(2)?)).max(song.play_count),
                song,
                downloaded,
            })
        })?)
    }

    /// What `shelf` holds in offline mode, `offset` entries in: the same kinds and lengths as the server's
    /// shelf, drawn from the songs on this device alone. Recently played and most played leave out what was
    /// never heard, the favourites what is not starred; the top songs end with the cached songs never heard
    /// (fetched ahead), which no other page lists; random is drawn once a local day, so the shelf and
    /// its full view agree.
    fn downloaded_shelf(&self, heard: &[Heard], shelf: &HomeShelf, offset: u32) -> crate::Result<ShelfItems> {
        let page = |len: usize, size: u32| (offset as usize).min(len)..(offset as usize).saturating_add(size as usize).min(len);
        Ok(match shelf {
            HomeShelf::Albums { sort, size, .. } => {
                let whole = self.whole_albums(heard)?;
                let mut albums = downloaded_albums(
                    &whole,
                    *sort,
                    |a| self.starred_from(a.source.as_deref(), crate::Starrable::Album, &a.id, a.starred),
                    |albums| self.with_indexed_dates(albums),
                );
                let at = page(albums.len(), *size);
                ShelfItems::Albums { v: albums.drain(at).collect() }
            }
            HomeShelf::Songs { sort, descending, limit } => {
                let mut songs: Vec<&Heard> = heard.iter().collect();
                // Only Top songs reads songs on Home; any other order stays the newest download first.
                if sort == "playCount" {
                    songs.retain(|h| h.plays > 0 || !h.downloaded);
                    songs.arrange_by_key(|h| std::cmp::Reverse(h.plays));
                    if !descending {
                        songs.reverse();
                    }
                }
                let at = page(songs.len(), *limit);
                ShelfItems::Songs { v: songs[at].iter().map(|h| h.song.clone()).collect() }
            }
            HomeShelf::Playlists { take } => {
                let songs: Vec<Song> = heard.iter().filter(|h| h.downloaded).map(|h| h.song.clone()).collect();
                let kept = self.downloaded_playlists(&songs)?;
                let mut v = self.home_playlists(kept, offset.saturating_add(*take));
                ShelfItems::Playlists { v: v.split_off((offset as usize).min(v.len())) }
            }
        })
    }

    /// `heard` without the cached songs of an album this device holds only in part: such an album would
    /// look ready to play. One with a download stays with all its songs here, as the downloads show it.
    fn whole_albums<'a>(&self, heard: &'a [Heard]) -> crate::Result<Vec<&'a Heard>> {
        type Key<'a> = (Option<&'a str>, &'a str);
        fn album(h: &Heard) -> Option<Key<'_>> {
            Some((h.song.source.as_deref(), h.song.album_id.as_deref()?))
        }
        // Each album's songs here, and whether one is a download.
        let mut of = std::collections::HashMap::<Key<'a>, (u32, bool)>::new();
        for h in heard {
            let Some(key) = album(h) else { continue };
            let at = of.entry(key).or_default();
            at.0 += 1;
            at.1 |= h.downloaded;
        }
        let c = self.db.lock();
        let mut st = c.prepare_cached(concat!("SELECT 1 FROM items WHERE ", crate::db::of_key!(), " AND kind=?3 AND song_count BETWEEN 1 AND ?4"))?;
        let mut shown = std::collections::HashSet::new();
        for ((source, id), (songs, downloaded)) in of {
            if downloaded || st.exists(rusqlite::params![source, id, crate::db::ItemKind::Album, songs])? {
                shown.insert((source, id));
            }
        }
        Ok(heard.iter().filter(|h| h.downloaded || album(h).is_some_and(|a| shown.contains(&a))).collect())
    }

    /// Fills `release_date` and `original_release_date` on `albums` from the offline index when present, so
    /// offline mode's "New releases" orders by original release date too.
    fn with_indexed_dates(&self, albums: &mut [Album]) {
        let c = self.db.lock();
        let Ok(mut st) = c.prepare_cached(concat!("SELECT release_date, original_release_date FROM items WHERE ", crate::db::of_key!(), " AND kind=?3")) else {
            return;
        };
        for a in albums {
            if let Ok((rel, orig)) = st.query_row(rusqlite::params![a.source.as_deref(), a.id.as_str(), crate::db::ItemKind::Album], |r| {
                let date = |col: usize| -> rusqlite::Result<_> { Ok(r.get::<_, Option<i64>>(col)?.and_then(crate::ReleaseDate::from_number)) };
                Ok((date(0)?, date(1)?))
            }) {
                a.release_date = a.release_date.or(rel);
                a.original_release_date = a.original_release_date.or(orig);
            }
        }
    }
}

/// The albums on this device (`downloaded_library`'s, newest download first) in `sort`'s order, as an album
/// list of the server's would hold them: recently played by the last song heard, most played by the plays
/// of all its songs, newest by when the server first saw it, new releases by original release date,
/// favourites (`starred`) in download order.
fn downloaded_albums(heard: &[&Heard], sort: crate::browse::AlbumSort, starred: impl Fn(&Album) -> bool, dated: impl Fn(&mut [Album])) -> Vec<Album> {
    use crate::browse::AlbumSort;
    use std::cmp::Reverse;
    let mut albums = crate::library::downloaded_library(heard.iter().map(|h| h.song.clone()).collect()).albums;
    // Each album's (last heard, plays, newest `created`), by its key: two sources may number albums alike.
    let mut of = std::collections::HashMap::<(Option<String>, String), (i64, u32, i64)>::new();
    for h in heard {
        let Some(id) = h.song.album_id.clone() else { continue };
        let at = of.entry((h.song.source.clone(), id)).or_default();
        at.0 = at.0.max(h.last_ms);
        at.1 = at.1.saturating_add(h.plays);
        at.2 = at.2.max(h.song.created.as_deref().map_or(0, crate::db::iso_ms));
    }
    let stats = |a: &Album| of.get(&(a.source.clone(), a.id.clone())).copied().unwrap_or_default();
    // Sorts are stable: albums alike stay newest download first.
    match sort {
        AlbumSort::Recent => {
            albums.retain(|a| stats(a).0 > 0);
            albums.arrange_by_key(|a| Reverse(stats(a).0));
        }
        AlbumSort::Frequent => {
            albums.retain(|a| stats(a).1 > 0);
            albums.arrange_by_key(|a| Reverse(stats(a).1));
        }
        AlbumSort::Newest => albums.arrange_by_key(|a| Reverse(stats(a).2)),
        AlbumSort::Starred => albums.retain(|a| starred(a)),
        AlbumSort::Random => {
            let mut rng = crate::mixes::Rng::new(local_epoch_day() as u64);
            for i in (1..albums.len()).rev() {
                albums.swap(i, (rng.next_u64() % (i as u64 + 1)) as usize);
            }
        }
        AlbumSort::NewReleases => {
            dated(&mut albums);
            let today = crate::cache_policy::today_number();
            albums.retain(|a| {
                let day = a.released_day();
                day > 0 && day <= today
            });
            albums.arrange_by_key(|a| (Reverse(a.released_day()), Reverse(stats(a).2)));
        }
        AlbumSort::ByName | AlbumSort::ByArtist | AlbumSort::ArtistRows | AlbumSort::ByGenre | AlbumSort::ByYear => {}
    }
    albums
}

/// The read behind a shelf; None for one read from the offline index.
pub fn shelf_read(shelf: &HomeShelf) -> Option<Read> {
    shelf_read_at(shelf, 0)
}

fn shelf_read_at(shelf: &HomeShelf, offset: u32) -> Option<Read> {
    match shelf {
        HomeShelf::Albums { sort, size, follows_stars } => Some(shelf_albums_read(*sort, *size, *follows_stars, offset)),
        HomeShelf::Playlists { .. } => Some(Read::PlaylistList),
        HomeShelf::Songs { .. } => None,
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The Home rows the profile shows, in the order kept: a jam guest's only the server's album shelves.
    pub fn home_rows(&self) -> Vec<HomeRow> {
        let kept = self.core.session.settings.prefs(|p| p.home_rows.clone());
        home_rows_shown(kept, self.core.rules().account)
    }

    /// Home's `rows` (some of [`Client::home_rows`]), with "For you" when `mixes`, from what this device
    /// keeps. Nothing is asked of the server: the stored favourites are handed to the mixes and the
    /// period's missing mixes drawn from the index, so it all comes at once. A profile of several sources
    /// has one Home: its rows across every source, the feeds of those that have their own Home woven in, and
    /// the plugins' shelves.
    /// In offline mode ([`Client::offline_mode`]), the rows from the songs on this device alone.
    pub fn home_kept(&self, rows: Vec<HomeRow>, mixes: bool) -> NetResult<HomeKept> {
        if self.offline_mode() {
            return self.home_downloaded(rows);
        }
        let mixes = if mixes { self.home_mixes_kept()? } else { Vec::new() };
        let feed = self.home_feed_kept()?;
        self.random_draws_renewed();
        let rows = if self.library_home() { rows } else { Vec::new() };
        let shelves = home_shelves(rows)
            .iter()
            .map(|shelf| match (shelf, shelf_read(shelf)) {
                (HomeShelf::Songs { sort, descending, limit }, _) => Ok(Some(ShelfItems::Songs { v: self.core.browse_songs(sort.clone(), *descending, false, 0, 0, 0, *limit)? })),
                (_, Some(read)) => Ok(self.read_kept(read)?.and_then(|p| shelf_items(shelf, p, &self.core))),
                (_, None) => Ok(None),
            })
            .collect::<NetResult<Vec<_>>>()?;
        let places = home_woven(&shelves, feed.as_deref().unwrap_or_default());
        Ok(HomeKept { mixes, feed, shelves, places, offer: self.queue_offer_kept(false, None)? })
    }

    /// Whether offline mode is on: Home shows only what is on this device ([`Client::home_kept`]) and nothing of it
    /// asks the server, so a client skips its refreshes, the mixes, the sources' feeds and the queue offer.
    pub fn offline_mode(&self) -> bool {
        self.core.session.settings.in_effect(|p| p.offline_mode)
    }

    /// Page `offset` entries into `row`'s full view in offline mode, from the songs on this device, in the shelf's
    /// order and pages (`browse::home_row_page`); None past its end.
    pub fn home_row_downloaded(&self, row: HomeRow, offset: u32) -> NetResult<Option<ShelfItems>> {
        home_row_page(row, offset).map(|shelf| self.downloaded_row(&shelf, offset)).transpose()
    }

    /// The full row's page, keeping pending stars as in [`Client::read_cached`].
    pub async fn home_row_showing(&self, row: HomeRow, offset: u32, shown: Arc<dyn HomeRowShown>) -> NetResult<()> {
        self.read_home_row(row, offset, HomeRowRead::KeepPendingStars, |items, next| shown.show(items, next.is_some())).await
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
        self.read_stale(read, stored.digest).await
    }
}

impl Client {
    fn downloaded_row(&self, shelf: &HomeShelf, offset: u32) -> NetResult<ShelfItems> {
        Ok(self.core.downloaded_shelf(&self.core.songs_here()?, shelf, offset)?)
    }

    /// A page of a full Home row, first as kept and again if refreshed, with the offset after each
    /// answer. A whole list or random draw past its first page gives no answer. The host distinguishes
    /// index errors from failed requests.
    pub async fn read_home_row<E: From<crate::CoreError> + From<NetError>>(
        &self, row: HomeRow, offset: u32, mode: HomeRowRead, mut each: impl FnMut(ShelfItems, Option<u32>),
    ) -> Result<(), E> {
        let shelf = match mode {
            HomeRowRead::Shelf => crate::browse::shelf(row),
            _ => match home_row_page(row, offset) {
                Some(shelf) => shelf,
                None => return Ok(()),
            },
        };
        let mut show = |shelf, items: ShelfItems| {
            let count = match &items {
                ShelfItems::Albums { v } => v.len(),
                ShelfItems::Songs { v } => v.len(),
                ShelfItems::Playlists { v } => v.len(),
            } as u32;
            each(items, offset.checked_add(count).filter(|_| home_row_more(shelf, count)));
        };
        if matches!(mode, HomeRowRead::Profile | HomeRowRead::KeepPendingStars) && self.offline_mode() {
            let items = self.downloaded_row(&shelf, offset)?;
            show(shelf, items);
        } else if let Some(read) = shelf_read_at(&shelf, offset) {
            let got = |page| {
                if let Some(items) = shelf_items(&shelf, page, &self.core) {
                    show(shelf.clone(), items);
                }
            };
            if matches!(mode, HomeRowRead::KeepPendingStars) {
                self.read_cached_each(read, got).await?;
            } else {
                self.read_each(read, got).await?;
            }
        } else if let HomeShelf::Songs { sort, descending, limit } = &shelf {
            let (v, _) = self.core.songs_read(sort, *descending, false, 0, 0, offset, *limit)?;
            show(shelf, ShelfItems::Songs { v });
        }
        Ok(())
    }

    /// "For you" as [`Client::home_kept`] has it: the stored favourites handed over and the period's missing
    /// mixes drawn. Empty for a profile without mixes.
    pub fn home_mixes_kept(&self) -> NetResult<Vec<crate::mixes::board::MixTile>> {
        if !self.mixes_anywhere() {
            return Ok(Vec::new());
        }
        self.mix_favourites_stored()?;
        self.core.mix_warm(local_epoch_day());
        Ok(self.core.mix_cards(self.core.session.settings.in_effect(|p| p.taste_model)))
    }

    /// Whether "For you" has mixes to draw first ([`Client::home_mixes_kept`]), which takes half a second in a
    /// library of 100,000 songs. The row is sure to have tiles then, so a page can hold its place.
    pub fn home_mixes_due(&self) -> bool {
        !self.offline_mode() && self.mixes_anywhere() && self.core.session.settings.in_effect(|p| p.taste_model) && self.core.mix_due(local_epoch_day())
    }

    /// Home in offline mode: `rows` from the songs on this device, whatever the profile's sources are. No
    /// mixes (an index draw would stream), no feed (a service's own), no queue offer (the server's).
    fn home_downloaded(&self, rows: Vec<HomeRow>) -> NetResult<HomeKept> {
        let heard = self.core.songs_here()?;
        let shelves = home_shelves(rows).iter().map(|shelf| self.core.downloaded_shelf(&heard, shelf, 0).map(Some)).collect::<crate::Result<Vec<_>>>()?;
        let places = home_woven(&shelves, &[]);
        Ok(HomeKept { mixes: Vec::new(), feed: None, shelves, places, offer: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;

    fn albums(v: &Option<ShelfItems>) -> Vec<String> {
        match v {
            Some(ShelfItems::Albums { v }) => v.iter().map(|a| a.id.clone()).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn full(c: &Client, row: HomeRow, offset: u32) -> Vec<(ShelfItems, Option<u32>)> {
        let mut pages = Vec::new();
        block(c.read_home_row::<NetError>(row, offset, HomeRowRead::Profile, |items, next| pages.push((items, next)))).unwrap();
        pages
    }

    #[test]
    fn home_skips_hidden_mix_draws_and_fallbacks_with_history_off() {
        use crate::mixes::board::{MixLookup, FAVOURITES_MIX};

        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.set_rules(crate::browse::ProfileRules { mixes: true, ..c.core.rules() });
        c.settings().open("").unwrap();
        c.settings().edit_by_name("tasteModel", "false").unwrap();
        let songs: Vec<_> = (0..128).map(|i| Song { id: i.to_string(), title: format!("Track {i}"), ..Default::default() }).collect();
        crate::db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
        c.core.mix_favourites(vec![songs[0].clone()]);

        let tiles = c.home_kept(Vec::new(), true).unwrap().mixes;
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].id, FAVOURITES_MIX);
        let drawn = || matches!(c.core.mix_page("discover".into()), MixLookup::Ready { .. });
        let opened = drawn();
        let refreshed = block(c.mix_warm_all());
        assert_eq!((opened, refreshed, fake.asked().len()), (false, false, 0), "no hidden draw or random-song requests");

        // An explicit request still uses the normal fallback even while Home hides the tile.
        fake.answer(r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"x","title":"x","isDir":false}]}}}"#);
        assert!(block(c.mix_ensure("top".into(), false)));
        assert_eq!(fake.asked().len(), 1);
        assert!(fake.asked()[0].contains("getRandomSongs"));

        c.settings().edit_by_name("tasteModel", "true").unwrap();
        c.home_mixes_kept().unwrap();
        assert!(drawn());
    }

    #[test]
    fn home_comes_whole_from_what_is_kept_without_asking() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.set_rules(crate::browse::ProfileRules { account: true, mixes: true, feed: false, ..c.core.rules() });
        c.core.session.settings.edit_by_name("queueOffer", "true").unwrap();
        let rows = vec![HomeRow::Recent, HomeRow::Playlists, HomeRow::Newest, HomeRow::TopSongs];
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"r1","name":"R"}]}}}"#);
        block(c.read_each(shelf_read(&home_shelves(vec![HomeRow::Recent])[0]).unwrap(), |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"P"},{"id":"p2","name":"Q"}]}}}"#);
        block(c.read_each(Read::PlaylistList, |_| {})).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","playQueue":{"current":"b","position":1200,"changedBy":"NavidromeUI","entry":[{"id":"a","title":"A","isDir":false},{"id":"b","title":"B","isDir":false}]}}}"#);
        assert!(block(c.queue_offer(false, None)).unwrap().is_some());
        let asked = fake.asked().len();

        let kept = c.home_kept(rows, true).unwrap();
        assert_eq!(fake.asked().len(), asked, "nothing asked of the server");
        assert_eq!(albums(&kept.shelves[0]), ["r1"]);
        assert!(matches!(&kept.shelves[1], Some(ShelfItems::Playlists { v }) if v.len() == 2));
        assert_eq!(kept.shelves[2], None, "nothing kept for it yet");
        assert_eq!(kept.shelves[3], Some(ShelfItems::Songs { v: Vec::new() }), "the offline index, empty");
        assert_eq!(kept.mixes[0].id, crate::mixes::board::FAVOURITES_MIX);
        assert_eq!(kept.offer.map(|o| o.index), Some(1), "the queue the server last offered");
        assert!(c.home_kept(Vec::new(), false).unwrap().mixes.is_empty());
        assert_eq!(full(&c, HomeRow::TopSongs, 0), [(ShelfItems::Songs { v: Vec::new() }, None)]);
        assert!(matches!(full(&c, HomeRow::Playlists, 0).as_slice(), [(ShelfItems::Playlists { v }, None)] if v.len() == 2));
        assert!(full(&c, HomeRow::Playlists, 2).is_empty());
        assert_eq!(fake.asked().len(), asked, "indexed songs and fresh playlists are local");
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
        let picked = FeedShelf { plugin: Some("p".into()), ..shelf(&[], &["One", "Two"]) };
        assert_eq!(home_woven(&rows[..1], &[picked.clone(), picked]), [Row { at: 0 }, Feed { at: 0 }, Feed { at: 1 }], "a plugin's always show");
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
    fn a_rows_full_view_opens_on_what_its_shelf_shows() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let list = |ids: &[&str]| {
            let albums: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}","name":"{id}"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{}]}}}}}}"#, albums.join(","))
        };
        let first_page = shelf_read(&crate::browse::home_row_page(HomeRow::Newest, 0).unwrap()).unwrap();
        // The full view opened once, then albums were added and Home showed them.
        fake.answer(&list(&["a", "b"]));
        block(c.read_fetch(first_page.clone(), None, None)).unwrap();
        fake.answer(&list(&["c", "a", "b"]));
        block(c.read_fetch(shelf_read(&home_shelves(vec![HomeRow::Newest])[0]).unwrap(), None, None)).unwrap();

        let shelf = albums(&c.home_kept(vec![HomeRow::Newest], false).unwrap().shelves[0]);
        let opened = c.read_stored(first_page).unwrap().page.map(|p| p.albums().into_iter().map(|a| a.id).collect::<Vec<_>>());
        assert_eq!(shelf, ["c", "a", "b"]);
        assert_eq!(opened, Some(shelf), "the full view's first page is the shelf's own");

        c.core.cache_stale("page:albums/").unwrap();
        let ids = (0..20).map(|id| id.to_string()).collect::<Vec<_>>();
        fake.answer(&list(&ids.iter().map(String::as_str).collect::<Vec<_>>()));
        let pages = full(&c, HomeRow::Newest, 0);
        assert!(matches!(pages.as_slice(), [(ShelfItems::Albums { v: kept }, None), (ShelfItems::Albums { v: fresh }, Some(20))] if kept.len() == 3 && fresh.len() == 20));
        fake.answer(&list(&["last"]));
        assert!(matches!(full(&c, HomeRow::Newest, 20).as_slice(), [(ShelfItems::Albums { v }, None)] if v[0].id == "last"));
        assert!(fake.asked().last().unwrap().contains("offset=20"));
    }

    /// The random row draws other albums when Home is read in a later session, and only then: until Home
    /// asks again, the row's full view keeps showing the shelf's own draw, and so does Home itself.
    #[test]
    fn a_later_session_draws_the_random_row_anew() {
        let dir = nori_testdir::TempDir::new("random-row");
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let session = || {
            let core = crate::Core::new(db.clone(), "t".into(), Default::default()).unwrap();
            core.configure(crate::ServerConfig { url: "h".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
            let fake = std::sync::Arc::new(crate::client::tests::Fake::default());
            let c = Client::new(core, fake.clone(), Default::default());
            c.set_profile(NetProfile { url: "h".into(), ..Default::default() });
            (c, fake)
        };
        let draw = |id: &str| format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{{"id":"{id}","name":"{id}"}}]}}}}}}"#);
        let read = || shelf_read(&home_shelves(vec![HomeRow::Random])[0]).unwrap();
        let home = |c: &Client| c.home_kept(vec![HomeRow::Random], false).unwrap().shelves.remove(0);
        let ids = |p: Option<Page>| p.map(|p| p.albums().into_iter().map(|a| a.id).collect::<Vec<_>>());

        let (c, fake) = session();
        assert_eq!(home(&c), None);
        fake.answer(&draw("first"));
        assert_eq!(ids(block(c.read_refreshed(read())).unwrap()), Some(vec!["first".to_string()]));
        assert_eq!(albums(&home(&c)), ["first"]);
        assert!(block(c.read_refreshed(read())).unwrap().is_none(), "Home read again in the same session keeps its draw");
        assert_eq!(fake.asked().len(), 1, "and asks nothing");
        drop(c);

        let (c, fake) = session();
        assert_eq!(albums(&home(&c)), ["first"], "the page is whole at once, on the last draw");
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(block(c.read_refreshed(read())).unwrap().is_none());
        assert_eq!(albums(&home(&c)), ["first"], "unreachable: the last draw stays");
        fake.answer(&draw("second"));
        assert_eq!(ids(block(c.read_refreshed(read())).unwrap()), Some(vec!["second".to_string()]), "then another");
        assert_eq!(albums(&home(&c)), ["second"]);

        let asked = fake.asked().len();
        assert!(matches!(full(&c, HomeRow::Random, 0).as_slice(), [(ShelfItems::Albums { v }, None)] if v[0].id == "second"));
        assert!(full(&c, HomeRow::Random, 1).is_empty());
        assert_eq!(fake.asked().len(), asked, "and draws no other");
    }

    #[test]
    fn full_favorites_keep_the_pending_mark_before_refreshing() {
        #[derive(Default)]
        struct Shown(parking_lot::Mutex<Vec<Vec<String>>>);
        impl HomeRowShown for Shown {
            fn show(&self, items: ShelfItems, more: bool) {
                assert!(!more);
                self.0.lock().push(albums(&Some(items)));
            }
        }

        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"a","name":"A"}]}}}"#);
        let shown = Arc::new(Shown::default());
        let open = || block(c.home_row_showing(HomeRow::Starred, 0, shown.clone())).unwrap();
        open();
        c.core.cache_stale("page:albums/").unwrap();
        fake.answer(crate::client::tests::OK);
        let press = c.clone().prepare_star(None, crate::Starrable::Album, "a".into(), false, Arc::new(Quiet)).unwrap();
        open();
        block(press.send()).unwrap();
        assert_eq!(fake.asked().len(), 2, "one read and one write");
        assert_eq!(*shown.0.lock(), [vec!["a"], vec![]]);
    }

    struct Quiet;

    impl crate::library::StarsShown for Quiet {
        fn moved(&self) {}
    }

    /// Offline mode's Home is the finished downloads in each row's order, read without the server: the
    /// plays heard here count beside the server's counts the download kept, and a song still downloading
    /// shows nowhere.
    #[test]
    fn offline_mode_builds_home_from_the_downloads_alone() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.set_rules(crate::browse::ProfileRules { account: true, mixes: true, ..c.core.rules() });
        let song = |id: &str, album: &str, created: &str, plays: u32, played: Option<&str>| Song {
            id: id.into(), title: id.into(), album: album.into(), album_id: Some(album.into()), artist: "A".into(), duration: 200,
            created: Some(created.into()), play_count: plays, played: played.map(String::from), ..Default::default()
        };
        // Downloaded in this order; "loud" was played often elsewhere before it was, "old" only here since.
        let songs = vec![
            song("o1", "old", "2019-01-01T00:00:00Z", 0, None),
            song("l1", "loud", "2021-01-01T00:00:00Z", 9, Some("2022-05-01T00:00:00Z")),
            song("n1", "new", "2023-01-01T00:00:00Z", 0, None),
            song("p1", "pending", "2024-01-01T00:00:00Z", 50, Some("2024-02-01T00:00:00Z")),
        ];
        c.core.download_queue(songs.clone()).unwrap();
        c.core.download_settle(["o1", "l1", "n1"].map(crate::ItemKey::own).to_vec(), vec![true; 3]).unwrap();
        for (at, id) in ["o1", "l1", "n1", "p1"].iter().enumerate() {
            c.core.db.lock().execute("UPDATE downloads SET ts=?1 WHERE id=?2", rusqlite::params![at as i64 + 1, id]).unwrap();
        }
        let now = crate::db::now_ms();
        crate::history::record(&mut c.core.db.lock(), &songs[0], now - 300_000, 200_000, 0, now).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok"}}"#);
        block(c.star(crate::Starrable::Album, "new".into(), true, std::sync::Arc::new(Quiet))).unwrap();
        c.core.session.settings.open("").unwrap();
        let offline = |on: bool| c.core.session.settings.put(crate::settings::StoredPrefs { offline_mode: on, queue_offer: true, ..Default::default() });
        offline(true);
        let asked = fake.asked().len();

        let rows = vec![HomeRow::Recent, HomeRow::Frequent, HomeRow::Newest, HomeRow::Starred, HomeRow::TopSongs, HomeRow::Random, HomeRow::Playlists];
        let kept = c.home_kept(rows, true).unwrap();
        assert_eq!(fake.asked().len(), asked, "nothing asked of the server");
        assert_eq!(albums(&kept.shelves[0]), ["old", "loud"], "recently played: heard here last, then before the download");
        assert_eq!(albums(&kept.shelves[1]), ["loud", "old"], "most played");
        assert_eq!(albums(&kept.shelves[2]), ["new", "loud", "old"], "newest: as the server first saw them");
        assert_eq!(albums(&kept.shelves[3]), ["new"], "favourites");
        let Some(ShelfItems::Songs { v: top }) = &kept.shelves[4] else { panic!("{:?}", kept.shelves[4]) };
        assert_eq!(top.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["l1", "o1"], "top songs: only what was heard");
        let mut random = albums(&kept.shelves[5]);
        random.sort();
        assert_eq!(random, ["loud", "new", "old"]);
        assert_eq!(kept.shelves[6], Some(ShelfItems::Playlists { v: Vec::new() }), "no playlist kept");
        assert!(kept.mixes.is_empty() && kept.feed.is_none() && kept.offer.is_none(), "nothing that would stream or ask");
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "no queue offered");
        assert_eq!(fake.asked().len(), asked, "nor asked for");

        assert_eq!(albums(&c.home_row_downloaded(HomeRow::Newest, 0).unwrap()), ["new", "loud", "old"], "the full view opens on the shelf");
        assert_eq!(albums(&c.home_row_downloaded(HomeRow::Newest, 2).unwrap()), ["old"], "and pages on");
        assert_eq!(c.home_row_downloaded(HomeRow::Random, 3).unwrap(), None, "a random draw is the shelf's alone");
        assert!(matches!(full(&c, HomeRow::Newest, 2).as_slice(), [(ShelfItems::Albums { v }, None)] if v[0].id == "old"));
        assert!(matches!(full(&c, HomeRow::TopSongs, 0).as_slice(), [(ShelfItems::Songs { v }, None)] if v == top));
        assert_eq!(fake.asked().len(), asked, "See all stays offline");

        offline(false);
        assert_eq!(c.home_kept(vec![HomeRow::Newest], false).unwrap().shelves[0], None, "off, Home is the server's again");
    }

    /// Songs whole in the stream cache stand beside the downloads in offline mode: each among the songs, an
    /// album once all of it is on this device, and gone as soon as the cache evicts them.
    #[test]
    fn offline_mode_shows_cached_songs() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let song = |id: &str, album: &str, plays: u32| Song { id: id.into(), title: id.into(), album: album.into(), album_id: Some(album.into()), play_count: plays, ..Default::default() };
        let songs = [song("d1", "half", 3), song("d2", "half", 0), song("w1", "whole", 5), song("w2", "whole", 0), song("p1", "part", 9), song("b1", "both", 0), song("b2", "both", 0)];
        let album = |id: &str, n: u32| Album { id: id.into(), name: id.into(), song_count: n, ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[album("half", 2), album("whole", 2), album("part", 12), album("both", 2)], &songs).unwrap();
        c.core.download_queue(vec![songs[0].clone(), songs[5].clone()]).unwrap();
        c.core.download_settle(["d1", "b1"].map(crate::ItemKey::own).to_vec(), vec![true; 2]).unwrap();
        let shelf = std::sync::Arc::new(crate::cached::Shelf::default());
        *shelf.0.lock() = ["w1\u{1f}t:0", "w2\u{1f}t:192opus", "p1\u{1f}t:0", "b2\u{1f}t:0", "d1\u{1f}t:0"].map(String::from).to_vec();
        c.core.stream_cache_opened(shelf.clone());
        c.core.session.settings.open("").unwrap();
        c.core.session.settings.put(crate::settings::StoredPrefs { offline_mode: true, ..Default::default() });
        let home = || {
            let kept = c.home_kept(vec![HomeRow::Newest, HomeRow::TopSongs], false).unwrap();
            let Some(ShelfItems::Songs { v: top }) = &kept.shelves[1] else { panic!("{:?}", kept.shelves[1]) };
            let mut shown = albums(&kept.shelves[0]);
            shown.sort();
            (shown, top.iter().map(|s| s.id.clone()).collect::<Vec<_>>())
        };
        let (shown, mut top) = home();
        assert_eq!(shown, ["both", "half", "whole"], "one of twelve songs is no album; a download's stays as it was");
        assert_eq!(top[..3], ["p1", "w1", "d1"], "the most played, downloaded and cached together");
        top.sort();
        assert_eq!(top, ["b2", "d1", "p1", "w1", "w2"], "then the cached never heard; a download never heard is on its own page");

        shelf.0.lock().retain(|k| !k.starts_with('w'));
        let (shown, top) = home();
        assert_eq!((shown, top), (vec!["both".to_string(), "half".into()], vec!["p1".to_string(), "d1".into(), "b2".into()]), "evicted");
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

    /// Home's "New releases" shelf reads from the synced dated index without asking the server, falls back
    /// to Subsonic's `byYear` when undated, and orders offline downloads using indexed original release dates.
    #[test]
    fn new_releases_shelf_uses_index_and_offline_dates() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.set_rules(crate::browse::ProfileRules { account: true, indexed: true, ..c.core.rules() });
        let today = crate::cache_policy::today_number();
        let year = (today / 10_000) as u32;
        let date = |y, m, d| Some(crate::ReleaseDate { year: y, month: m, day: d });
        let album = |id: &str, y, release_date, original_release_date, created: &str| Album {
            id: id.into(), name: id.into(), artist: "A".into(), year: y, release_date, original_release_date,
            created: Some(created.into()), song_count: 1, ..Default::default()
        };
        let song = |id: &str, album_id: &str, y: u32, created: &str| Song {
            id: id.into(), title: id.into(), album: album_id.into(), album_id: Some(album_id.into()), artist: "A".into(),
            year: y, created: Some(created.into()), duration: 180, ..Default::default()
        };
        let indexed_albums = vec![
            album("reissue", year, date(year, Some(1), Some(1)), date(1975, Some(5), Some(1)), "2026-12-20T00:00:00Z"),
            album("fresh", year - 1, date(year - 1, Some(11), Some(20)), None, "2025-11-20T00:00:00Z"),
            album("earlier", year - 1, date(year - 1, Some(4), Some(10)), None, "2025-04-10T00:00:00Z"),
            album("future", year + 1, date(year + 1, Some(1), Some(1)), None, "2026-12-24T00:00:00Z"),
        ];
        let songs = vec![
            song("sr", "reissue", year, "2026-12-20T00:00:00Z"),
            song("sf", "fresh", year - 1, "2025-11-20T00:00:00Z"),
            song("se", "earlier", year - 1, "2025-04-10T00:00:00Z"),
            song("su", "future", year + 1, "2026-12-24T00:00:00Z"),
        ];
        crate::db::index(&mut c.core.db.lock(), &[], &indexed_albums, &songs).unwrap();
        c.core.kv_put("index.synced_state", "4");
        c.core.kv_put("index.synced_folders", "");
        c.core.kv_put("index.synced_albums", "1");

        // Undated index falls back to Subsonic getAlbumList2(type=byYear).
        let read = shelf_read(&home_shelves(vec![HomeRow::NewReleases])[0]).unwrap();
        assert_eq!(c.home_kept(vec![HomeRow::NewReleases], false).unwrap().shelves[0], None, "undated: waits for server");
        let old = format!(r#"{{"id":"old","name":"Old","year":{0},"releaseDate":{{"year":{0},"month":1,"day":1}},"originalReleaseDate":{{"year":1980}}}}"#, year - 1);
        let soon = format!(r#"{{"id":"soon","name":"Soon","year":{0},"releaseDate":{{"year":{0},"month":1,"day":1}}}}"#, year + 1);
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{soon},{old},{{"id":"srv","name":"Srv","year":{}}}]}}}}}}"#, year - 1));
        let refreshed = block(c.read_refreshed(read.clone())).unwrap().unwrap();
        assert_eq!(refreshed.albums().into_iter().map(|a| a.id).collect::<Vec<_>>(), ["srv", "old", "soon"], "the reissue behind, one not out yet last");
        assert!(fake.asked().last().unwrap().contains("type=byYear"));

        // Once release dates are indexed, home_kept and read_refreshed answer locally with zero requests.
        // The fallback response also indexed "srv" (year-only), so it ranks after full-dated albums of that year.
        c.core.kv_put("index.synced_dates", "1");
        let asked = fake.asked().len();
        let kept = c.home_kept(vec![HomeRow::NewReleases], false).unwrap();
        assert_eq!(albums(&kept.shelves[0]), ["fresh", "earlier", "srv", "old", "reissue"], "reissue sinks to 1975, future excluded");
        assert!(block(c.read_refreshed(read)).unwrap().is_none(), "fresh from index");
        assert_eq!(fake.asked().len(), asked, "no server request");

        // Offline mode also respects indexed original release dates and excludes future downloads.
        c.core.download_queue(songs).unwrap();
        c.core.download_settle(["sr", "sf", "se", "su"].map(crate::ItemKey::own).to_vec(), vec![true; 4]).unwrap();
        c.core.session.settings.open("").unwrap();
        c.core.session.settings.put(crate::settings::StoredPrefs { offline_mode: true, ..Default::default() });
        let offline = c.home_kept(vec![HomeRow::NewReleases], false).unwrap();
        assert_eq!(albums(&offline.shelves[0]), ["fresh", "earlier", "reissue"]);
        assert_eq!(albums(&c.home_row_downloaded(HomeRow::NewReleases, 1).unwrap()), ["earlier", "reissue"]);
    }
}
