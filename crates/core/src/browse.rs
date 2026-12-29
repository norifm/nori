//! Browse-screen reads of the index and history. Layouts are nori-library's.

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::{db, history, Core, Keyed, Result};
use nori_library::merged::{merged, Sourced};
use rusqlite::params;
use std::sync::Arc;

pub use nori_library::browse::*;

/// The server read page `offset` of a home album shelf is ([`home_shelves`], [`home_row_page`]): the
/// favourites' first page is the starred albums with this session's marks laid over them, every other page
/// the album list.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn shelf_albums_read(sort: AlbumSort, size: u32, follows_stars: bool, offset: u32) -> Read {
    if follows_stars && offset == 0 {
        Read::FavouriteAlbums { size: size as i32 }
    } else {
        Read::AlbumList { kind: sort, size: size as i32, offset: offset as i32, genre: None }
    }
}

/// Receives a profile's rules whenever they change: its source ended the account's session or refuses its
/// login, or took it up again.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait RulesShown: Send + Sync {
    fn rules(&self, rules: ProfileRules);
}

impl Core {
    /// Browsing a group reads all its members on the group's connection. Resolve
    /// each snapshot's server inside the query so a replacement account is skipped.
    fn snapshot_server(&self, id: &str) -> Option<String> {
        let provider = self.provider();
        if !provider.snapshot_index() {
            return None;
        }
        let Some((server, scope)) = provider.snapshot_account().filter(|_| self.rules.read().indexed) else { return Some("NULL".into()) };
        Some(format!(
            "(SELECT server FROM kv WHERE server={id} AND key='{}' AND value={} AND (SELECT value FROM kv WHERE server={id} AND key='server')={})",
            crate::providers::PLUGIN_SCOPE, quoted(&scope), quoted(&server),
        ))
    }

    /// One predicate per member, so each sort can use the member's own index. Only the group
    /// hides a matched file. The Local profile still owns and lists its entire collection.
    pub(crate) fn indexed_members(&self) -> Option<Vec<String>> {
        if !self.is_group() {
            return self.snapshot_server("sid()").map(|server| vec![format!("i.server={server}")]);
        }
        let view = self.copy_view();
        let mut lanes = Vec::new();
        for (id, c) in self.others().into_iter().filter(|(_, c)| c.core.rules().indexed) {
            let server = quoted(&id);
            let mut rows = format!("i.server={}", c.core.snapshot_server(&server).unwrap_or(server));
            if let Some(v) = view.as_ref().filter(|v| v.device(&id)) {
                let Some(local) = v.local_rows() else { continue };
                // For a few extra files SQLite otherwise walks the entire local sort index
                // looking for them. Keep the source check, but seek by the selected rowids.
                if v.extra < v.matched {
                    rows.insert(0, '+');
                }
                rows.push_str(" AND ");
                rows.push_str(local);
            }
            lanes.push(rows);
        }
        Some(lanes)
    }

    /// Use the same selection for counts, filters and decade lists.
    pub(crate) fn indexed_song_rows(&self) -> String {
        match self.indexed_members() {
            None => "i.server=sid()".into(),
            Some(lanes) if lanes.is_empty() => "0".into(),
            Some(lanes) => format!("({})", lanes.join(" OR ")),
        }
    }

    pub(crate) fn indexed_album_rows(&self) -> String {
        if !self.is_group() {
            return self.snapshot_server("sid()").map_or_else(|| "i.server=sid()".into(), |server| format!("i.server={server}"));
        }
        let all = self.others().into_iter().filter(|(_, c)| c.core.rules().indexed).map(|(id, c)| {
            let server = quoted(&id);
            c.core.snapshot_server(&server).unwrap_or(server)
        }).collect::<Vec<_>>().join(", ");
        format!("i.server IN ({all})")
    }

    /// Every indexed song of `genre` (tag case aside, as its tile counts them), by artist, album and track.
    pub(crate) fn genre_songs_indexed(&self, genre: String) -> Result<Vec<crate::Song>> {
        let sql = format!(
            "SELECT {} FROM items i WHERE {} AND kind={} AND {}
             ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_number, track",
            db::items::SONG,
            self.indexed_song_rows(),
            db::ItemKind::Song as i64,
            db::items::has_genre("?1"),
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let songs = db::decoded(st.query_map([genre], |r| db::items::song(r, 0))?, "genre songs")?;
        Ok(songs)
    }

    /// What a Genres page lists of the server's `genres`: those with songs, by name, each with a cover of
    /// its songs where the index has one.
    pub fn genres_listed(&self, genres: Vec<crate::Genre>) -> Vec<GenreTile> {
        // Every cover from one pass over the songs: `genre_cover` scans them all, once per genre.
        let covers = self.genre_covers().unwrap_or_default();
        let mut out: Vec<GenreTile> = genres
            .into_iter()
            .filter(|g| g.song_count > 0)
            .map(|g| GenreTile { cover_art: covers.get(&g.name.to_ascii_lowercase()).cloned(), name: g.name, song_count: g.song_count })
            .collect();
        out.sort_by(|a, b| db::natural_cmp(&a.name, &b.name));
        out
    }

    /// Each genre's cover of its indexed songs, as [`Core::genre_cover`] picks it, by the genre's name in
    /// ASCII lowercase: the case `COLLATE NOCASE` ignores.
    fn genre_covers(&self) -> Result<std::collections::HashMap<String, String>> {
        Ok(self.genres_indexed()?.into_iter().filter_map(|g| Some((g.name.to_ascii_lowercase(), g.cover_art?))).collect())
    }

    /// Every genre of the indexed songs, tag case aside, with its songs counted and its cover ([`GENRE_COVER`]),
    /// from one pass over them. It is spelled as on the song whose cover it is, the first of several, or on the last
    /// song where none has a cover (as SQLite's `max` picks the row it takes other columns from).
    fn genres_indexed(&self) -> Result<Vec<GenreTile>> {
        /// The songs with the same genres.
        struct Alike {
            genres: Vec<String>,
            songs: u32,
            cover: Option<String>,
            /// The song with that cover.
            place: Place,
        }
        fn shown_first<C: Ord, P: Ord>(a: (&Option<C>, &P), b: (&Option<C>, &P)) -> std::cmp::Ordering {
            let places = a.1.cmp(b.1);
            b.0.cmp(a.0).then(if a.0.is_some() { places } else { places.reverse() })
        }
        let rows = format!("{} AND kind={}", self.indexed_song_rows(), db::ItemKind::Song as i64);
        let mut alike = Tally::<Alike>::default();
        {
            let c = self.db.lock();
            let (as_read, mut seen) = (without_copies(&rows), 0);
            let from = if as_read { "items i" } else { db::items::read_through(&c, &rows)? };
            let mut st = c.prepare_cached(&format!("SELECT server, kind, id, cover_art, genre, genres FROM {from} WHERE {rows}"))?;
            let read = st.query_map([], |r| {
                let text = |at: usize| Ok::<_, rusqlite::Error>(r.get_ref(at)?.as_str_or_null()?);
                let (cover, genre, genres) = (text(3)?, text(4)?, text(5)?);
                seen += 1;
                let at = if as_read { ("", seen, "") } else { Place::read(r)? };
                let new = || Alike { genres: each_genre(genre, genres), songs: 0, cover: cover.map(String::from), place: at.into() };
                let a = alike.of(&[genre, genres], new);
                a.songs += 1;
                if shown_first((&cover, &at), (&a.cover.as_deref(), &a.place.get())).is_lt() {
                    (a.cover, a.place) = (cover.map(String::from), at.into());
                }
                Ok(())
            })?;
            db::decoded(read, "genres")?;
        }
        let mut alike = alike.into_values();
        alike.sort_by(|a, b| shown_first((&a.cover, &a.place), (&b.cover, &b.place)));
        alike.iter_mut().filter(|a| a.cover.is_none()).for_each(|a| a.genres.reverse());
        let mut found = Tally::<GenreTile>::default();
        for a in &alike {
            for name in &a.genres {
                let new = || GenreTile { name: name.clone(), song_count: 0, cover_art: a.cover.clone() };
                found.of(&[Some(&name.to_ascii_lowercase())], new).song_count += a.songs;
            }
        }
        Ok(found.into_values())
    }

    /// Sets what the app offers over this profile; its songs are measured only where the rules say.
    pub(crate) fn set_rules(&self, rules: ProfileRules) {
        self.session.planner.set_measures(rules.measures);
        let changed = std::mem::replace(&mut *self.rules.write(), rules.clone()) != rules;
        let shown = self.rules_shown.read().clone();
        if let Some(shown) = shown.filter(|_| changed) {
            shown.rules(rules);
        }
    }

    /// Whether the server refuses the profile's login, as last heard ([`ProfileRules::signed_out`]).
    pub(crate) fn signed_out(&self) -> bool {
        self.rules.read().signed_out.contains(&self.id)
    }

    pub(crate) fn set_signed_out(&self, refused: bool) {
        if self.signed_out() != refused {
            crate::alog::info(if refused { "the server refuses the profile's login" } else { "the server takes the profile's login again" });
            self.set_rules(ProfileRules { signed_out: refused.then(|| self.id.clone()).into_iter().collect(), ..self.rules() });
        }
    }
}

impl Core {
    fn songs_filtered_read(&self, sort: &str, reversed: bool, starred_only: bool, filter: &LibraryFilter, offset: u32, limit: u32) -> Result<SongsPage> {
        let (key, descending) = SONG_SORTS.iter().find(|s| s.0 == sort).map_or(("", false), |s| (s.1, s.2));
        if filter.genre.is_none() && filter.grouping.is_none() && filter.mood.is_none() && !filter.finds() {
            let (songs, read) = self.songs_read(key, descending != reversed, starred_only, filter.year_from, filter.year_to, offset, limit)?;
            return Ok(SongsPage { exhausted: (read as u32) < limit, songs });
        }
        let (sql, args) = songs_filtered_sql(&self.indexed_song_rows(), key, descending != reversed, starred_only, filter, offset, limit);
        let c = self.db.lock();
        let mut st = c.prepare(&sql)?;
        let rows: Vec<_> = st.query_map(rusqlite::params_from_iter(args), |r| db::items::song(r, 0))?.collect();
        let exhausted = (rows.len() as u32) < limit;
        Ok(SongsPage { exhausted, songs: db::decoded(rows, "songs")? })
    }

    /// Every song [`Core::songs_filtered`] lists, in one read, for a page that shows its list whole. A shuffled
    /// queue follows it as it follows the first page.
    pub fn songs_filtered_whole(&self, sort: &str, reversed: bool, starred_only: bool, filter: &LibraryFilter) -> Result<Vec<crate::Song>> {
        let songs = self.songs_filtered_read(sort, reversed, starred_only, filter, 0, u32::MAX)?.songs;
        if let Some(first) = songs.get(..SONG_PAGE as usize) {
            self.first_page_listed(first, sort.into(), reversed, starred_only, filter.clone());
        }
        Ok(songs)
    }

    /// A list's first page, `songs`: a queue started from these rows and shuffled takes songs of the whole
    /// list (`queue_follow`).
    fn first_page_listed(&self, songs: &[crate::Song], sort: String, reversed: bool, starred_only: bool, filter: LibraryFilter) {
        if let [first, .., last] = songs {
            let last = (songs.len() - 1, last.key());
            self.session.songs_listed(crate::follow::SongList { first: first.key(), last, sort, reversed, starred_only, filter });
        }
    }

    /// Up to `count` songs drawn evenly by `seed` from the whole songs list `starred_only` and `filter`
    /// narrow, none `left_out`, in the order `sort` lists them.
    pub(crate) fn songs_drawn(&self, (sort, reversed): (&str, bool), starred_only: bool, filter: &LibraryFilter, left_out: &std::collections::HashSet<crate::ItemKey>, count: usize, seed: u64) -> Result<Vec<crate::Song>> {
        use rusqlite::types::Value;
        let (key, descending) = SONG_SORTS.iter().find(|s| s.0 == sort).map_or(("", false), |s| (s.1, s.2));
        let (from, mut args) = songs_filtered_from(&self.indexed_song_rows(), starred_only, filter);
        let [a, b] = nori_library::mixes::shuffled_params(seed);
        args.extend([a, b]);
        let drawn = nori_library::mixes::shuffled_order("i.rowid", args.len() - 1, args.len());
        // Those left out are drawn too, then dropped: a queue's songs, few beside the list's.
        let most = push(&mut args, Value::Integer((count + left_out.len()) as i64));
        let sql = format!(
            "SELECT {} FROM items i WHERE i.rowid IN (SELECT i.rowid {from} ORDER BY {drawn} LIMIT {most}) ORDER BY {}",
            db::items::SONG,
            songs_order(key, descending != reversed)
        );
        let c = self.db.lock();
        let mut st = c.prepare(&sql)?;
        let rows: Vec<_> = st.query_map(rusqlite::params_from_iter(args), |r| db::items::song(r, 0))?.collect();
        let mut songs = db::decoded(rows, "songs drawn")?;
        songs.retain(|s| !s.is_provider() && !left_out.contains(&s.key()));
        // In the list's order: what is over goes from all along it, not from its end.
        let over = songs.len().saturating_sub(count);
        if over > 0 {
            let n = songs.len();
            let mut i = 0;
            songs.retain(|_| {
                i += 1;
                i * over / n == (i - 1) * over / n
            });
        }
        Ok(songs)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// What the app offers over this profile, as configured: a jam guest's or the account's.
    pub fn rules(&self) -> ProfileRules {
        self.rules.read().clone()
    }

    /// `shown` is told the rules whenever they change from now on; None stops it.
    pub fn watch_rules(&self, shown: Option<std::sync::Arc<dyn RulesShown>>) {
        *self.rules_shown.write() = shown;
    }

    /// A page of the local song list at `offset`, sorted by the [song_sorts] entry `sort` (unknown: index
    /// order), optionally starred only and within `year_from..=year_to` (when `year_to` > 0).
    pub fn songs_page(&self, sort: String, reversed: bool, starred_only: bool, year_from: u32, year_to: u32, offset: u32) -> Result<SongsPage> {
        self.songs_filtered(sort, reversed, starred_only, LibraryFilter { year_from, year_to, ..LibraryFilter::default() }, offset)
    }

    /// A page of indexed songs at `offset`, sorted by `sort` and narrowed by `starred_only` and `filter`.
    pub fn songs_filtered(&self, sort: String, reversed: bool, starred_only: bool, filter: LibraryFilter, offset: u32) -> Result<SongsPage> {
        let page = self.songs_filtered_read(&sort, reversed, starred_only, &filter, offset, SONG_PAGE)?;
        if offset == 0 && !page.exhausted {
            self.first_page_listed(&page.songs, sort, reversed, starred_only, filter);
        }
        Ok(page)
    }

    /// A page of `limit` indexed albums at `offset` in `sort`'s order, `reversed` turning it around: the
    /// album grid turned against the server's way, which `getAlbumList2` cannot list.
    pub fn albums_indexed(&self, sort: AlbumSort, reversed: bool, offset: u32, limit: u32) -> Result<Vec<crate::Album>> {
        let sql = albums_sql(&self.indexed_album_rows(), sort, reversed);
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let albums = db::decoded(st.query_map(params![offset, limit], |r| db::items::album(r, 0))?, "albums")?;
        Ok(albums)
    }

    /// A page of `limit` indexed albums at `offset` in `sort`'s order, narrowed by `starred_only` and `filter`.
    pub fn albums_filtered(&self, sort: AlbumSort, reversed: bool, starred_only: bool, filter: LibraryFilter, offset: u32, limit: u32) -> Result<Vec<crate::Album>> {
        let (sql, args) = albums_filtered_sql(&self.indexed_album_rows(), sort, reversed, starred_only, &filter, offset, limit);
        let c = self.db.lock();
        let mut st = c.prepare(&sql)?;
        let albums = db::decoded(st.query_map(rusqlite::params_from_iter(args), |r| db::items::album(r, 0))?, "albums")?;
        Ok(albums)
    }

    /// Distinct metadata values present in the offline index for the library filter UI; empty without an index.
    pub fn library_facets(&self, albums: bool) -> Result<LibraryFacets> {
        self.library_facets_in(albums, LibraryFilter::default())
    }

    /// [`Core::library_facets`] of the items in `scope` (a genre's or a decade's page): what its lists'
    /// Filter offers. The genre a page is locked to is not offered; a decade's years are its own.
    pub fn library_facets_in(&self, albums: bool, scope: LibraryFilter) -> Result<LibraryFacets> {
        if !self.rules().indexed {
            return Ok(LibraryFacets::default());
        }
        let (album, song) = (db::ItemKind::Album as i64, db::ItemKind::Song as i64);
        // Before the lock: a group's rows (`copy_view`) take it.
        let own_rows = if albums { self.indexed_album_rows() } else { self.indexed_song_rows() };
        let c = self.db.lock();
        let (rows, scoped) = if scope.is_empty() {
            (own_rows, None)
        } else if albums {
            // An album takes genres, grouping and moods from any of its songs (`albums_filtered_sql`), even one
            // outside the page's genre or years: the albums in scope, and every song on one of them.
            let albums_in = format!("SELECT i.rowid FROM items i WHERE {own_rows} AND kind={album} AND {}", scope_rows(&scope, true));
            // In this order: left to choose, SQLite went through every song and, for each, every item of its server.
            let their_songs = format!(
                "SELECT s.rowid FROM temp.scope_items t CROSS JOIN items i CROSS JOIN items s WHERE i.rowid=t.row AND s.server=i.server AND s.kind={song} AND s.album_id=i.id"
            );
            (IN_SCOPE.to_string(), Some(ScopeItems::fill(&c, &[albums_in, their_songs])?))
        } else {
            let songs_in = format!("SELECT i.rowid FROM items i WHERE {own_rows} AND kind={song} AND {}", scope_rows(&scope, false));
            (IN_SCOPE.to_string(), Some(ScopeItems::fill(&c, &[songs_in])?))
        };
        let (kind, kinds) = if albums { (album, format!("{album}, {song}")) } else { (song, song.to_string()) };
        let rows = format!("{rows} AND kind IN ({kinds})");
        // A page's items are few, and found by their rowids.
        let as_read = scoped.is_some() || without_copies(&rows);
        let from = if as_read { "items i" } else { db::items::read_through(&c, &rows)? };
        let (mut genres, mut groupings, mut moods, mut release_types) = (Values::default(), Values::default(), Values::default(), Values::default());
        let (mut years, mut has_compilations) = (std::collections::BTreeSet::new(), false);
        // A scoped album list already has only its own songs. For the whole library, check the index
        // of (server, kind, id) so a song without an album cannot offer a genre that finds nothing.
        let check_album = albums && scoped.is_none();
        let on_album = if check_album {
            format!(", CASE WHEN i.kind={album} OR (i.server, {album}, i.album_id) IN (SELECT server, kind, id FROM items) THEN 1 ELSE 0 END")
        } else {
            String::new()
        };
        let mut st = c.prepare(&format!("SELECT server, kind, id, year, genre, genres, grouping, moods, release_types, is_compilation{on_album} FROM {from} WHERE {rows}"))?;
        let read = st.query_map([], |r| {
            // A value that doesn't read is left out alone.
            let text = |at: usize| r.get_ref(at).ok()?.as_str().ok().filter(|t| !t.is_empty());
            let place = Place::read(r)?;
            let at = if as_read { ("", 0, "") } else { place };
            for (values, column) in [(&mut groupings, 6), (&mut moods, 7)] {
                if let Some(t) = text(column) {
                    values.add(at, [Some(t), None]);
                }
            }
            if scope.genre.is_none() && (!check_album || r.get::<_, bool>(10)?) {
                genres.add(at, [text(4), text(5)]);
            }
            if place.1 != kind {
                return Ok(());
            }
            if let Some(year) = r.get::<_, u32>(3).ok().filter(|y| *y > 0) {
                years.insert(year);
            }
            if albums {
                if let Some(t) = text(8) {
                    release_types.add(at, [Some(t), None]);
                }
                has_compilations |= r.get::<_, i64>(9) == Ok(1);
            }
            Ok(())
        })?;
        db::decoded(read, "facets")?;

        let genres = unique_names(genres.in_order().flat_map(|[genre, all]| {
            if !albums {
                return each_genre(genre.as_deref(), all.as_deref());
            }
            // Match album_has_genre: the primary tag always counts, and the list only when it has multiple tags.
            let mut tags = each_genre(None, all.as_deref());
            if tags.len() < 2 {
                tags.clear();
            }
            tags.extend(genre);
            tags
        }));
        let years = years.into_iter().rev().collect();
        let groupings = unique_names(groupings.texts());
        let mut moods = split_unique_tokens(&moods.texts());
        moods.sort_by(|a, b| db::natural_cmp(a, b));
        let mut release_types = canonical_release_types(&release_types.texts());
        if has_compilations && !release_types.iter().any(|t| t.eq_ignore_ascii_case("Compilation")) {
            release_types.push("Compilation".into());
            sort_release_types(&mut release_types);
        }

        Ok(LibraryFacets { genres, years, groupings, moods, release_types, has_compilations })
    }

    /// A page of the listening history from `after` (None: the newest), newest first, without skips.
    pub fn history_page(&self, after: Option<HistoryAfter>) -> Result<HistoryPage> {
        let (entries, next) = self.history_recent(HISTORY_PAGE, after, false)?;
        Ok(HistoryPage { entries, next })
    }

    /// The listening stats page of `source`'s plays in `period`. The server's plays are charted at
    /// `tz_offset_ms`; this device's at the offset each was played at.
    pub fn stats_page(&self, period: StatsPeriod, source: StatsSource, tz_offset_ms: i32) -> Result<StatsPage> {
        let now = db::now_ms();
        let from = period.days().map_or(0, |days| now - days as i64 * DAY_MS);
        let c = self.db.lock();
        let stats = match source {
            StatsSource::Device => history::summary(&c, from, now, STATS_TOP)?,
            StatsSource::ServerAccount => history::server_summary(&c, from, now, tz_offset_ms, STATS_TOP)?,
        };
        Ok(StatsPage::new(source, stats))
    }

    /// The `limit` genres with most indexed songs, most first, each with a cover of its songs (tag case
    /// aside, one genre); none for a profile that keeps no index.
    pub fn genre_tiles(&self, limit: u32) -> Result<Vec<GenreTile>> {
        if !self.rules().indexed {
            return Ok(Vec::new());
        }
        let mut genres = self.genres_indexed()?;
        genres.retain(|g| !g.name.is_empty());
        genres.sort_by(|a, b| b.song_count.cmp(&a.song_count).then_with(|| a.name.cmp(&b.name)));
        genres.truncate(limit as usize);
        Ok(genres)
    }

    /// The cover `genre`'s tile shows, for its page; none without indexed songs of it.
    pub fn genre_cover(&self, genre: String) -> Result<Option<String>> {
        let sql = format!("SELECT {GENRE_COVER} FROM items i WHERE {} AND kind={} AND {}", self.indexed_song_rows(), db::ItemKind::Song as i64, db::items::has_genre("?1"));
        let cover = self.db.lock().prepare_cached(&sql)?.query_row([genre], |r| r.get(0))?;
        Ok(cover)
    }

    /// Every indexed song of the decade from `start` (`decade_years`), by year, artist, album and track.
    pub fn decade_songs(&self, start: u32) -> Result<Vec<crate::Song>> {
        let years = decade_years(start);
        let sql = format!(
            "SELECT {} FROM items i WHERE {} AND kind={} AND year BETWEEN ?1 AND ?2
             ORDER BY year, artist COLLATE NOCASE, album COLLATE NOCASE, disc_number, track",
            db::items::SONG,
            self.indexed_song_rows(),
            db::ItemKind::Song as i64
        );
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let songs = db::decoded(st.query_map([years.from, years.to], |r| db::items::song(r, 0))?, "decade songs")?;
        Ok(songs)
    }

    /// Decades with indexed songs, newest first, with song counts; none for a profile that keeps no index.
    pub fn browse_decades(&self) -> Result<Vec<Decade>> {
        if !self.rules().indexed {
            return Ok(Vec::new());
        }
        let sql = decades_sql(&self.indexed_song_rows());
        let c = self.db.lock();
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map([], |r| {
            let start: u32 = r.get(0)?;
            Ok(Decade { start, song_count: r.get(1)? })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// What a page locked to `scope` (`browse::genre_scope`, `decade_scope`) holds in the offline index:
    /// its lists' counts and its picture (`browse::ScopeSummary`); None without an index, the page then
    /// showing its songs alone.
    pub fn scope_summary(&self, scope: LibraryFilter) -> Result<Option<ScopeSummary>> {
        if !self.rules().indexed {
            return Ok(None);
        }
        let (song, album) = (db::ItemKind::Song as i64, db::ItemKind::Album as i64);
        let (selects, album_rows) = (self.scope_selects(&scope), self.indexed_album_rows());
        let c = self.db.lock();
        let _scope = ScopeItems::fill(&c, &selects)?;
        let count = |sql: String| c.query_row(&sql, [], |r| r.get::<_, u32>(0));
        let (songs, seconds) = c.query_row(&format!("SELECT count(*), coalesce(sum(duration), 0) FROM items i WHERE {IN_SCOPE} AND kind={song}"), [], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, i64>(1)?.max(0) as u64)))?;
        let albums = count(format!("SELECT count(*) FROM items i WHERE {IN_SCOPE} AND kind={album}"))?;
        let artists = artists_in_scope(&c, &album_rows)?.len() as u32;
        // Its picture is its tile's on the All page (`overview::mosaic`): its albums' covers, the most played first.
        let per_album = format!(
            "SELECT sum({}), count(*), max(cover_art) FROM items i WHERE {IN_SCOPE} AND kind={song} GROUP BY i.album_id",
            crate::overview::SONG_PLAYS
        );
        let mut st = c.prepare(&per_album)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, u32>(1)?, r.get::<_, Option<String>>(2)?)))?;
        let albums_of = db::decoded(rows, "scope covers")?.into_iter().filter_map(|(plays, n, cover)| Some((plays, n, cover?))).collect();
        let covers = crate::overview::mosaic(albums_of);
        Ok(Some(ScopeSummary { albums, artists, songs, seconds, covers }))
    }

    /// The artists of a page locked to `scope` as the index keeps them, for its Artists view, which orders
    /// them as the Library's Artists list does (`Core::artists_in_order`): those credited with one of its
    /// songs or albums.
    pub fn artists_in(&self, scope: LibraryFilter) -> Result<Vec<crate::Artist>> {
        if !self.rules().indexed {
            return Ok(Vec::new());
        }
        let (selects, album_rows) = (self.scope_selects(&scope), self.indexed_album_rows());
        let c = self.db.lock();
        let _scope = ScopeItems::fill(&c, &selects)?;
        artists_in_scope(&c, &album_rows)
    }
}

// Outside the exported block above: its Kotlin bindings take every function in it, a private one too.
impl Core {
    /// What [`ScopeItems`] holds of `scope`: its songs and its albums. Built before the database is locked,
    /// as a group's rows (`copy_view`) lock it.
    fn scope_selects(&self, scope: &LibraryFilter) -> [String; 2] {
        let (song, album) = (db::ItemKind::Song as i64, db::ItemKind::Album as i64);
        [
            format!("SELECT i.rowid FROM items i WHERE {} AND kind={song} AND {}", self.indexed_song_rows(), scope_rows(scope, false)),
            format!("SELECT i.rowid FROM items i WHERE {} AND kind={album} AND {}", self.indexed_album_rows(), scope_rows(scope, true)),
        ]
    }
}

/// Keeps the items in [`ScopeItems`].
const IN_SCOPE: &str = "i.rowid IN temp.scope_items";

/// The items of a page locked to a scope, found once, as rowids in the connection's `temp.scope_items`:
/// its counts and its Filter's values each read those alone ([`IN_SCOPE`]) rather than checking every song's
/// genres again (35 ms a time on a 90,000-song library). Emptied when dropped.
struct ScopeItems<'c>(&'c rusqlite::Connection);

impl<'c> ScopeItems<'c> {
    /// The items each of `selects` (a query of rowids) finds.
    fn fill(c: &'c rusqlite::Connection, selects: &[String]) -> Result<Self> {
        c.execute_batch("CREATE TEMP TABLE IF NOT EXISTS scope_items(row INTEGER PRIMARY KEY); DELETE FROM temp.scope_items;")?;
        let items = ScopeItems(c);
        for select in selects {
            c.execute(&format!("INSERT OR IGNORE INTO temp.scope_items(row) {select}"), [])?;
        }
        Ok(items)
    }
}

impl Drop for ScopeItems<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.0.execute("DELETE FROM temp.scope_items", []) {
            crate::alog::info(&format!("core: scope items kept: {e}"));
        }
    }
}

/// The indexed artists (of `album_rows`, the profile's) credited with a song or an album in [`ScopeItems`]: a
/// song's lead artist and every artist it credits, a guest too, and an album's artist. The credits are packed in
/// one column (`db::items::credited_ids`), so they are gathered here and the artists kept by them.
fn artists_in_scope(c: &rusqlite::Connection, album_rows: &str) -> Result<Vec<crate::Artist>> {
    let mut credited: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut st = c.prepare(&format!("SELECT i.server, i.artist_id, i.artists FROM items i WHERE {IN_SCOPE} AND kind={}", db::ItemKind::Song as i64))?;
    let songs = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))?;
    for (server, lead, packed) in db::decoded(songs, "credits in scope")? {
        credited.extend(packed.as_deref().into_iter().flat_map(db::items::credited_ids).map(|id| (server.clone(), id.to_owned())));
        credited.extend(lead.map(|id| (server, id)));
    }
    let mut st = c.prepare(&format!("SELECT i.server, i.artist_id FROM items i WHERE {IN_SCOPE} AND kind={} AND i.artist_id IS NOT NULL", db::ItemKind::Album as i64))?;
    credited.extend(db::decoded(st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?, "album artists in scope")?);
    let mut st = c.prepare(&format!("SELECT i.server, {} FROM items i WHERE {album_rows} AND kind={}", db::items::ARTIST, db::ItemKind::Artist as i64))?;
    let artists = db::decoded(st.query_map([], |r| Ok((r.get::<_, String>(0)?, db::items::artist(r, 1)?)))?, "artists in scope")?;
    Ok(artists.into_iter().filter(|(server, a)| credited.contains(&(server.clone(), a.id.clone()))).map(|(_, a)| a).collect())
}

impl Client {
    async fn each_favorite_album(&self, sort: AlbumSort, reversed: bool, mut each: impl FnMut(Page)) -> NetResult<()> {
        let read = if self.core.paired_files() { Read::StarredAlbums } else { Read::StarredItems };
        let mut failed = None;
        self.read_each(read, |p| {
            let albums = match p {
                Page::Albums { v } => v,
                Page::StarredPage { v } => v.albums,
                _ => return,
            };
            match self.core.favorite_albums_in_order(albums, sort, reversed) {
                Ok(v) => each(Page::Albums { v }),
                Err(e) => failed = Some(e),
            }
        }).await?;
        if let Some(e) = failed { return Err(e.into()) }
        Ok(())
    }

    /// The album grid, with indexed orders applied before paging and favorites sorted as a whole.
    pub async fn read_album_grid(&self, order: AlbumOrder, favorites: bool, filter: LibraryFilter, offset: u32, size: u32, mut each: impl FnMut(Page)) -> NetResult<()> {
        let AlbumOrder { sort, reversed } = order;
        if !filter.is_empty() || filter.finds() {
            each(Page::Albums { v: self.core.albums_filtered(sort, reversed, favorites, filter, offset, size)? });
        } else if favorites {
            self.each_favorite_album(sort, reversed, each).await?;
        } else if reversed {
            each(Page::Albums { v: self.core.albums_indexed(sort, reversed, offset, size)? });
        } else {
            // The next group offset depends on the albums actually shown. Finish
            // revalidating expired source pages before advancing that offset.
            let read = Read::AlbumList { kind: sort, size: size as i32, offset: offset as i32, genre: None };
            self.read_each(read, each).await?;
        }
        Ok(())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The favorite albums grid, sorted as a whole before sending it to the screen.
    pub async fn read_favorite_albums(&self, sort: AlbumSort, reversed: bool, shown: Arc<dyn crate::library::PageShown>) -> NetResult<()> {
        self.each_favorite_album(sort, reversed, |p| shown.show(p)).await
    }

    /// Albums offered by the provider's Home feed, or a fresh random library page.
    pub async fn featured_albums(&self, limit: u32) -> NetResult<Vec<crate::Album>> {
        if self.library_home() {
            return Ok(self.read_now(Read::AlbumList { kind: AlbumSort::Random, size: limit.min(i32::MAX as u32) as i32, offset: 0, genre: None }).await?.albums());
        }
        let mut albums = Vec::new();
        for album in self.home_feed().await?.into_iter().flatten().flat_map(|s| s.albums) {
            if !albums.iter().any(|a: &crate::Album| a.key() == album.key()) { albums.push(album); }
        }
        albums.truncate(limit as usize);
        Ok(albums)
    }

    /// The providers' featured playlists, without loading their songs or audio.
    pub async fn featured_playlists(&self) -> NetResult<Vec<crate::Playlist>> {
        let mut playlists = Vec::new();
        for playlist in self.home_feed().await?.into_iter().flatten().flat_map(|s| s.playlists) {
            if !playlists.iter().any(|p: &crate::Playlist| p.key() == playlist.key()) { playlists.push(playlist); }
        }
        Ok(playlists)
    }

    /// A page of the songs list at `offset`: the offline index's, as [`Core::songs_page`] has it, or for a
    /// profile that keeps none (a jam guest's) the server's, in its own order whatever the sort.
    pub async fn songs_listed(&self, sort: String, reversed: bool, starred_only: bool, year_from: u32, year_to: u32, offset: u32) -> NetResult<SongsPage> {
        self.songs_listed_filtered(sort, reversed, starred_only, LibraryFilter { year_from, year_to, ..LibraryFilter::default() }, offset).await
    }

    /// A page of the songs list at `offset`, narrowed by `filter` when the profile keeps an index.
    pub async fn songs_listed_filtered(&self, sort: String, reversed: bool, starred_only: bool, filter: LibraryFilter, offset: u32) -> NetResult<SongsPage> {
        if self.core.rules().indexed {
            return Ok(self.core.songs_filtered(sort, reversed, starred_only, filter, offset)?);
        }
        let songs = match self.read_now(Read::SongPage { offset: offset as i32, count: SONG_PAGE as i32 }).await? {
            Page::Found { v } => v.songs,
            _ => Vec::new(),
        };
        Ok(SongsPage { exhausted: (songs.len() as u32) < SONG_PAGE, songs })
    }

    /// Every song of `genre` in the profile's sources, each saying its source: each source's whole genre,
    /// merged as a list read across them is. An error only when no source answered and one failed.
    pub async fn genre_songs(&self, genre: String) -> NetResult<Vec<crate::Song>> {
        let others = self.core.others();
        if self.core.copies_cover_genres() {
            return Ok(self.core.genre_songs_indexed(genre)?);
        }
        if others.is_empty() {
            return self.genre_songs_own(genre).await;
        }
        let mut lists = Vec::new();
        let mut failed = None;
        let own = std::iter::once((None, self)).filter(|(_, c)| !c.core.is_group());
        let asks = own.chain(others.iter().map(|(id, c)| (Some(id.clone()), &**c))).map(|(id, c)| {
            let ask = c.genre_songs_own(genre.clone());
            async move { (id, c, ask.await) }
        });
        for (id, c, answer) in futures_util::future::join_all(asks).await {
            match answer {
                Ok(songs) => lists.push(Sourced { kind: c.core.holds(), items: crate::sources::songs_of_source(songs, &id) }),
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        match failed {
            Some(e) if lists.is_empty() => Err(e),
            _ => Ok(merged(lists)),
        }
    }
}

impl Client {
    /// Every song of `genre` in the profile's own source: the offline index's, or the source's a page at
    /// a time where the index has none of it (no index, or one still being filled).
    async fn genre_songs_own(&self, genre: String) -> NetResult<Vec<crate::Song>> {
        if self.core.rules().indexed {
            let songs = self.core.genre_songs_indexed(genre.clone())?;
            if !songs.is_empty() {
                return Ok(songs);
            }
        }
        let mut songs = Vec::new();
        loop {
            let page = match self.read_now_own(Read::SongsByGenre { genre: genre.clone(), count: GENRE_PAGE as i32, offset: songs.len() as i32 }).await? {
                Page::Songs { v } => v,
                _ => Vec::new(),
            };
            let last = (page.len() as u32) < GENRE_PAGE;
            if !last && song_page_repeats(&songs, &page) {
                return Ok(songs);
            }
            songs.extend(page);
            if last {
                return Ok(songs);
            }
        }
    }
}

/// Songs per request for a genre's page: the most `getSongsByGenre` answers at once.
const GENRE_PAGE: u32 = 500;

/// The favorite albums, read whole (`Read::StarredItems`), in `sort`'s order as the server orders the
/// album grid: A–Z by name, by artist (each artist's together, by year), newest release first, last added
/// first, most played first, or shuffled; `reversed` turns an order around.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn favorites_in_order(albums: Vec<crate::Album>, sort: AlbumSort, reversed: bool) -> Vec<crate::Album> {
    let mut albums = in_order(albums, sort);
    if reversed && sort != AlbumSort::Random {
        albums.reverse();
    }
    albums
}

fn in_order(mut albums: Vec<crate::Album>, sort: AlbumSort) -> Vec<crate::Album> {
    let name = |a: &crate::Album, b: &crate::Album| db::natural_cmp(&a.name, &b.name);
    match sort {
        AlbumSort::ByName => albums.sort_by(|a, b| name(a, b).then_with(|| db::natural_cmp(&a.artist, &b.artist))),
        AlbumSort::ByArtist | AlbumSort::ArtistRows => {
            albums.sort_by(|a, b| db::natural_cmp(&a.artist, &b.artist).then_with(|| a.artist_id.cmp(&b.artist_id)).then(a.year.cmp(&b.year)).then_with(|| name(a, b)))
        }
        AlbumSort::ByYear => albums.sort_by(|a, b| b.year_day().cmp(&a.year_day()).then_with(|| name(a, b))),
        AlbumSort::NewReleases => albums.sort_by(|a, b| b.released_day().cmp(&a.released_day()).then_with(|| b.created.cmp(&a.created)).then_with(|| name(a, b))),
        AlbumSort::Newest => albums.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| name(a, b))),
        AlbumSort::Frequent => albums.sort_by(|a, b| b.play_count.cmp(&a.play_count).then_with(|| name(a, b))),
        AlbumSort::Random => return crate::autofill::shuffled(albums),
        // Not offered on the grid (`album_sorts`): as read.
        AlbumSort::Recent | AlbumSort::ByGenre | AlbumSort::Starred => {}
    }
    albums
}

/// Member id `id` as an SQL string.
fn quoted(id: &str) -> String {
    format!("'{}'", id.replace('\'', "''"))
}

/// Last-listened timestamp (epoch ms) of indexed song row `i`, combining this device's plays,
/// synced server plays, and the song's `played` timestamp.
pub(crate) const SONG_LAST_PLAYED: &str = "max(coalesce((SELECT st.last_played_ms FROM song_stats st WHERE st.server=i.server AND st.song_id=i.id), 0), coalesce((SELECT max(sp.at_ms) FROM server_plays sp WHERE sp.server=i.server AND sp.song_id=i.id), 0), iso_ms(i.played))";

/// Last-listened timestamp (epoch ms) of indexed album row `i`: the latest across its indexed songs.
const ALBUM_LAST_PLAYED: &str = "coalesce((SELECT max(max(coalesce((SELECT st.last_played_ms FROM song_stats st WHERE st.server=s.server AND st.song_id=s.id), 0), coalesce((SELECT max(sp.at_ms) FROM server_plays sp WHERE sp.server=s.server AND sp.song_id=s.id), 0), iso_ms(s.played))) FROM items s WHERE s.server=i.server AND s.kind=2 AND s.album_id=i.id), 0)";

/// Merge narrow (sort key, rowid) streams directly from the member indexes. Fetch the
/// full records only for the requested page. The rowid breaks ties in either direction.
pub(crate) fn songs_sql(members: Option<&[String]>, sort: &str, descending: bool, starred_only: bool, years: bool) -> String {
    let recent = sort == "played";
    let oldest_first = recent && !descending;
    // Turn "never played" into NULL in the projected key. Sorting by its alias avoids a second
    // history lookup and works directly on a group's UNION ALL.
    let key_expr = if oldest_first {
        format!("nullif({SONG_LAST_PLAYED}, 0)")
    } else if recent {
        SONG_LAST_PLAYED.to_string()
    } else {
        let col = match sort {
            "title" | "artist" | "album" => format!("{sort}_key"),
            "year" | "duration" | "created" => sort.to_string(),
            "playCount" => "play_count".to_string(),
            "userRating" => "user_rating".to_string(),
            _ => "rowid".to_string(),
        };
        format!("i.{col}")
    };
    // The song kind written out, so the songs' sort indexes (db.rs) serve the order a page at a time:
    // an index's rows of one key run in row order, so the row breaking ties costs no sort.
    // Starred songs are few: sorting them beats walking a sort index past all the others.
    let items = if starred_only { "items i INDEXED BY items_starred" } else { "items i" };
    let way = if descending { "DESC" } else { "ASC" };
    let order = |key_ref: &str, row_ref: &str| {
        if oldest_first {
            format!("{key_ref} ASC NULLS LAST, {row_ref} ASC")
        } else {
            format!("{key_ref} {way}, {row_ref} {way}")
        }
    };
    let read = |rows: &str, columns: &str| {
        let mut sql = format!("SELECT {columns} FROM {items} WHERE {rows} AND kind=2");
        if starred_only {
            sql.push_str(" AND starred = 1");
        }
        if years {
            sql.push_str(" AND year BETWEEN ?3 AND ?4");
        }
        sql
    };
    let keys = format!("{key_expr} AS shown_key, i.rowid AS shown_row");
    let page = "LIMIT ?2 OFFSET ?1";
    let lanes = members.unwrap_or_default();
    if members.is_none() || lanes.is_empty() {
        let rows = if members.is_none() { "i.server=sid()" } else { "0" };
        let full = read(rows, &format!("{}, {keys}", db::items::SONG));
        let ord = if recent { order("shown_key", "i.rowid") } else { order(&key_expr, "i.rowid") };
        return format!("{full} ORDER BY {ord} {page}");
    }
    let union = lanes.iter().map(|rows| read(rows, &keys)).collect::<Vec<_>>().join(" UNION ALL ");
    let ord = order("shown_key", "shown_row");
    format!("SELECT {} FROM ({union} ORDER BY {ord} {page}) p CROSS JOIN items i ON i.rowid=p.shown_row ORDER BY {ord}", db::items::SONG)
}

/// [`Core::albums_indexed`]' query over the index's `rows`: offset ?1, limit ?2. Each order as [`favorites_in_order`] has it, every
/// key's way turned when `reversed` except the year inside an artist's albums and the name breaking ties.
pub(crate) fn albums_sql(rows: &str, sort: AlbumSort, reversed: bool) -> String {
    if sort == AlbumSort::Recent {
        // Start from evidence of a play rather than probing both histories for every
        // song. Group repeated server plays before looking up their album.
        let order = if reversed { "nullif(p.last_ms, 0) ASC NULLS LAST" } else { "coalesce(p.last_ms, 0) DESC" };
        return format!(
            "WITH plays AS (
                SELECT i.server, i.album_id, iso_ms(i.played) AS ms FROM items i INDEXED BY items_listened
                WHERE {rows} AND i.kind=2 AND (i.played IS NOT NULL OR i.play_count>0) AND i.played IS NOT NULL
                UNION ALL
                SELECT i.server, s.album_id, i.last_played_ms FROM song_stats i
                CROSS JOIN items s ON s.server=i.server AND s.kind=2 AND s.id=i.song_id WHERE {rows}
                UNION ALL
                SELECT h.server, s.album_id, h.ms
                FROM (SELECT server, song_id, max(at_ms) AS ms FROM server_plays i WHERE {rows} GROUP BY server, song_id) h
                CROSS JOIN items s ON s.server=h.server AND s.kind=2 AND s.id=h.song_id
             ), played AS (SELECT server, album_id, max(ms) AS last_ms FROM plays GROUP BY server, album_id HAVING max(ms)>0)
             SELECT {} FROM items i LEFT JOIN played p ON p.server=i.server AND p.album_id=i.id
             WHERE {rows} AND i.kind=1 ORDER BY {order}, i.name_key LIMIT ?2 OFFSET ?1",
            db::items::ALBUM
        );
    }
    let order = albums_order_sql(sort, reversed);
    format!("SELECT {} FROM items i WHERE {rows} AND kind={} ORDER BY {order} LIMIT ?2 OFFSET ?1", db::items::ALBUM, db::ItemKind::Album as i64)
}

fn albums_order_sql(sort: AlbumSort, reversed: bool) -> String {
    let (up, down) = if reversed { ("DESC", "ASC") } else { ("ASC", "DESC") };
    let (name, artist) = ("name_key", "artist_key");
    match sort {
        AlbumSort::ByName => format!("{name} {up}, {artist} {up}"),
        AlbumSort::ByArtist | AlbumSort::ArtistRows => format!("{artist} {up}, artist_id {up}, year, {name}"),
        AlbumSort::ByYear => format!("{} {down}, {name}", db::items::ALBUM_YEAR_DAY),
        AlbumSort::NewReleases => format!("{} {down}, coalesce(created, '') {down}, {name}", db::items::ALBUM_RELEASED_DAY),
        AlbumSort::Newest => format!("created {down}, {name}"),
        AlbumSort::Recent => {
            if reversed {
                format!("nullif({ALBUM_LAST_PLAYED}, 0) ASC NULLS LAST, {name}")
            } else {
                format!("({ALBUM_LAST_PLAYED}) DESC, {name}")
            }
        }
        AlbumSort::Frequent => format!("coalesce(play_count, 0) {down}, {name}"),
        AlbumSort::Random => "random()".into(),
        AlbumSort::ByGenre | AlbumSort::Starred => "rowid".into(),
    }
}

/// Album row `i` is of genre `param` (a parameter or a quoted literal): its own tag or one of its songs'.
pub(crate) fn album_has_genre(param: &str) -> String {
    format!(
        "({} OR EXISTS (SELECT 1 FROM items s WHERE s.server=i.server AND s.kind={} AND s.album_id=i.id AND {}))",
        db::items::has_genre(param),
        db::ItemKind::Song as i64,
        db::items::has_genre_of("s", param)
    )
}

/// What keeps row `i` in a page locked to `scope` (`browse::genre_scope`, `decade_scope`): its genre and
/// years, written out (the facets' and the summary's queries take no parameters); an album as
/// [`filtered_by_item`] has it.
fn scope_rows(scope: &LibraryFilter, albums: bool) -> String {
    let mut parts = Vec::new();
    if let Some(g) = &scope.genre {
        parts.push(if albums { album_has_genre(&quoted(g)) } else { db::items::has_genre(&quoted(g)) });
    }
    if scope.year_to > 0 {
        parts.push(format!("i.year BETWEEN {} AND {}", scope.year_from, scope.year_to));
    }
    if parts.is_empty() { "1".into() } else { parts.join(" AND ") }
}

/// Adds `?n` for `v` to `args`, the placeholder naming it.
fn push(args: &mut Vec<rusqlite::types::Value>, v: rusqlite::types::Value) -> String {
    args.push(v);
    format!("?{}", args.len())
}

/// The filters an item's own columns answer, the same for songs and albums: starred, genre and years. An
/// album is of a genre when it or one of its songs is, as its grouping and moods are (`albums`).
fn filtered_by_item(sql: &mut String, args: &mut Vec<rusqlite::types::Value>, starred_only: bool, f: &LibraryFilter, albums: bool) {
    use rusqlite::types::Value;
    if starred_only {
        sql.push_str(" AND i.starred = 1");
    }
    if let Some(g) = &f.genre {
        let p = push(args, Value::Text(g.clone()));
        sql.push_str(&format!(" AND {}", if albums { album_has_genre(&p) } else { db::items::has_genre(&p) }));
    }
    if f.year_to > 0 {
        let p1 = push(args, Value::Integer(f.year_from as i64));
        let p2 = push(args, Value::Integer(f.year_to as i64));
        sql.push_str(&format!(" AND i.year BETWEEN {p1} AND {p2}"));
    }
}

/// Gives `c` the SQL function `found_in(words, field, ...)`: whether a list's Find for `words` keeps a row
/// of these fields ([`nori_library::pages::Find`]).
pub(crate) fn add_find(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    use nori_library::pages::Find;
    use rusqlite::functions::FunctionFlags;
    c.create_scalar_function("found_in", -1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        // The words are folded once for a whole list.
        let find = ctx.get_or_create_aux(0, |words| words.as_str().map(Find::new))?;
        for field in 1..ctx.len() {
            if find.keeps(&[ctx.get_raw(field).as_str_or_null()?.unwrap_or_default()]) {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

fn songs_filtered_sql(rows: &str, sort: &str, descending: bool, starred_only: bool, f: &LibraryFilter, offset: u32, limit: u32) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let (from, mut args) = songs_filtered_from(rows, starred_only, f);
    let lim = push(&mut args, Value::Integer(limit as i64));
    let off = push(&mut args, Value::Integer(offset as i64));
    (format!("SELECT {} {from} ORDER BY {} LIMIT {lim} OFFSET {off}", db::items::SONG, songs_order(sort, descending)), args)
}

/// The songs list's `ORDER BY` terms. Songs of one key come in the order of their rows, so a page goes on
/// where the one before ended.
fn songs_order(sort: &str, descending: bool) -> String {
    let key = match sort {
        "played" => SONG_LAST_PLAYED.to_string(),
        "title" | "artist" | "album" => format!("i.{sort}_key"),
        "year" | "duration" | "created" => format!("i.{sort}"),
        "playCount" => "i.play_count".to_string(),
        "userRating" => "i.user_rating".to_string(),
        _ => "i.rowid".to_string(),
    };
    if sort == "played" && !descending {
        return format!("nullif({key}, 0) ASC NULLS LAST, i.rowid ASC");
    }
    let way = if descending { "DESC" } else { "ASC" };
    format!("({key}) {way}, i.rowid {way}")
}

/// `FROM` and `WHERE` of the songs `starred_only` and `f` keep, with their parameters.
fn songs_filtered_from(rows: &str, starred_only: bool, f: &LibraryFilter) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut sql = format!("FROM items i WHERE {rows} AND kind={}", db::ItemKind::Song as i64);
    let mut args: Vec<Value> = Vec::new();
    filtered_by_item(&mut sql, &mut args, starred_only, f, false);
    if let Some(grp) = &f.grouping {
        let p = push(&mut args, Value::Text(grp.clone()));
        sql.push_str(&format!(" AND i.grouping = {p} COLLATE NOCASE"));
    }
    if f.finds() {
        let p = push(&mut args, Value::Text(f.find.clone()));
        sql.push_str(&format!(" AND found_in({p}, i.title, i.artist, i.album)"));
    }
    if let Some(mood) = &f.mood {
        let p = push(&mut args, Value::Text(mood.clone()));
        sql.push_str(&format!(" AND instr(lower_text(char(30) || coalesce(i.moods, '') || char(30)), lower_text(char(30) || {p} || char(30))) > 0"));
    }
    (sql, args)
}

fn albums_filtered_sql(rows: &str, sort: AlbumSort, reversed: bool, starred_only: bool, f: &LibraryFilter, offset: u32, limit: u32) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let song_kind = db::ItemKind::Song as i64;
    let mut sql = format!("SELECT {} FROM items i WHERE {rows} AND i.kind={}", db::items::ALBUM, db::ItemKind::Album as i64);
    let mut args: Vec<Value> = Vec::new();
    filtered_by_item(&mut sql, &mut args, starred_only, f, true);
    if f.finds() {
        let p = push(&mut args, Value::Text(f.find.clone()));
        sql.push_str(&format!(" AND found_in({p}, i.name, i.artist)"));
    }
    if let Some(grp) = &f.grouping {
        let p = push(&mut args, Value::Text(grp.clone()));
        sql.push_str(&format!(
            " AND (i.grouping = {p} COLLATE NOCASE OR EXISTS (SELECT 1 FROM items s WHERE s.server=i.server AND s.kind={song_kind} AND s.album_id=i.id AND s.grouping = {p} COLLATE NOCASE))"
        ));
    }
    if let Some(mood) = &f.mood {
        let p = push(&mut args, Value::Text(mood.clone()));
        let hit = format!("instr(lower_text(char(30) || coalesce({{col}}, '') || char(30)), lower_text(char(30) || {p} || char(30))) > 0");
        let on_album = hit.replace("{col}", "i.moods");
        let on_song = hit.replace("{col}", "s.moods");
        sql.push_str(&format!(" AND ({on_album} OR EXISTS (SELECT 1 FROM items s WHERE s.server=i.server AND s.kind={song_kind} AND s.album_id=i.id AND {on_song}))"));
    }
    if let Some(comp) = f.compilation {
        sql.push_str(if comp { " AND coalesce(i.is_compilation, 0) = 1" } else { " AND coalesce(i.is_compilation, 0) = 0" });
    }
    if let Some(rt) = &f.release_type {
        let p = push(&mut args, Value::Text(rt.clone()));
        let token = format!("instr(lower_text(char(30) || coalesce(i.release_types, '') || char(30)), lower_text(char(30) || {p} || char(30))) > 0");
        if rt.eq_ignore_ascii_case("Album") {
            sql.push_str(&format!(" AND ({token} OR (coalesce(i.release_types, '') = '' AND coalesce(i.is_compilation, 0) = 0))"));
        } else if rt.eq_ignore_ascii_case("Compilation") {
            sql.push_str(&format!(" AND ({token} OR coalesce(i.is_compilation, 0) = 1)"));
        } else {
            sql.push_str(&format!(" AND {token}"));
        }
    }
    let lim = push(&mut args, Value::Integer(limit as i64));
    let off = push(&mut args, Value::Integer(offset as i64));
    let order = albums_order_sql(sort, reversed);
    sql.push_str(&format!(" ORDER BY {order} LIMIT {lim} OFFSET {off}"));
    (sql, args)
}

const KNOWN_RELEASE_TYPES: [&str; 8] = ["Album", "EP", "Single", "Live", "Compilation", "Soundtrack", "Remix", "Other"];

fn split_unique_tokens(rows: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in rows {
        for part in row.split('\u{1e}') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn canonical_release_types(rows: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in split_unique_tokens(rows) {
        let canon = KNOWN_RELEASE_TYPES
            .iter()
            .find(|k| k.eq_ignore_ascii_case(&raw))
            .map(|&k| k.to_string())
            .unwrap_or_else(|| {
                let mut c = raw.chars();
                c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or(raw)
            });
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&canon)) {
            out.push(canon);
        }
    }
    sort_release_types(&mut out);
    out
}

fn sort_release_types(types: &mut [String]) {
    types.sort_by(|a, b| {
        let rank = |s: &str| KNOWN_RELEASE_TYPES.iter().position(|k| k.eq_ignore_ascii_case(s)).unwrap_or(usize::MAX);
        rank(a).cmp(&rank(b)).then_with(|| db::natural_cmp(a, b))
    });
}

/// Which of a genre's songs' covers stands for it: one rule for its tile and its page.
pub(crate) const GENRE_COVER: &str = "max(cover_art)";

/// Every one of a song's `genres` as the index keeps them, else its `genre` ([`db::items::EACH_GENRE`]).
fn each_genre(genre: Option<&str>, genres: Option<&str>) -> Vec<String> {
    match genres {
        Some(json) => serde_json::from_str(json).unwrap_or_default(),
        None => genre.map(String::from).into_iter().collect(),
    }
}

/// Whether `rows` ([`Core::indexed_song_rows`]) leave out some of a folder's files, those a server has too. Such
/// rows come source by source, by id or by rowid, and of a tag's spellings the first that comes is shown.
fn without_copies(rows: &str) -> bool {
    rows.contains("copy_rows")
}

/// Where an item is in the index of ids. Of a tag's spellings the first there is shown, in whatever order the
/// rows were read ([`db::items::read_through`]).
#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct Place(String, i64, String);

type PlaceRef<'a> = (&'a str, i64, &'a str);

impl Place {
    /// From a query's first columns: server, kind and id.
    fn read<'a>(r: &'a rusqlite::Row) -> rusqlite::Result<PlaceRef<'a>> {
        Ok((r.get_ref(0)?.as_str()?, r.get(1)?, r.get_ref(2)?.as_str()?))
    }

    fn get(&self) -> PlaceRef<'_> {
        (&self.0, self.1, &self.2)
    }
}

impl From<PlaceRef<'_>> for Place {
    fn from(p: PlaceRef) -> Place {
        Place(p.0.into(), p.1, p.2.into())
    }
}

/// The different values of a column (or two), each with the first place it is at.
#[derive(Default)]
struct Values(Tally<(Place, [Option<String>; 2])>);

impl Values {
    fn add(&mut self, at: PlaceRef, texts: [Option<&str>; 2]) {
        let held = self.0.of(&texts, || (at.into(), texts.map(|t| t.map(String::from))));
        if at < held.0.get() {
            held.0 = at.into();
        }
    }

    /// The values by their places.
    fn in_order(self) -> impl Iterator<Item = [Option<String>; 2]> {
        let mut values = self.0.into_values();
        values.sort_by(|a, b| a.0.cmp(&b.0));
        values.into_iter().map(|(_, texts)| texts)
    }

    /// The first column's values by their places.
    fn texts(self) -> Vec<String> {
        self.in_order().filter_map(|[text, _]| text).collect()
    }
}

/// `names` for a Filter's list: the first spelling of each, whatever its case, in order.
fn unique_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut by_name = std::collections::BTreeMap::new();
    for name in names.into_iter().filter(|n| !n.is_empty()) {
        by_name.entry(name.to_ascii_lowercase()).or_insert(name);
    }
    let mut names: Vec<String> = by_name.into_values().collect();
    names.sort_by(|a, b| db::natural_cmp(a, b));
    names
}

/// The song kind written out, so the partial year index (db.rs `items_year`) serves the count.
fn decades_sql(rows: &str) -> String {
    format!("SELECT (year / 10) * 10 AS d, count(*) FROM items i WHERE {rows} AND kind={} AND year > 0 GROUP BY d ORDER BY d DESC", db::ItemKind::Song as i64)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Whether `playlist` belongs to another account on the source it came from.
    pub fn playlist_is_shared(&self, playlist: &crate::Playlist) -> bool {
        nori_library::browse::playlist_is_shared(playlist, self.user_of(&playlist.source))
    }

    /// Splits `playlists` into the signed-in account's own and those shared by other accounts,
    /// checking each playlist against its own source's account.
    pub fn split_playlists(&self, playlists: Vec<crate::Playlist>) -> nori_library::browse::SplitPlaylists {
        nori_library::browse::split_playlists(playlists, |p| self.playlist_is_shared(p))
    }

    /// Orders `albums` (favorites) by `sort` and `reversed`, consulting local & server play times for
    /// [`AlbumSort::Recent`].
    pub fn favorite_albums_in_order(&self, mut albums: Vec<crate::Album>, sort: AlbumSort, reversed: bool) -> Result<Vec<crate::Album>> {
        if sort != AlbumSort::Recent {
            return Ok(favorites_in_order(albums, sort, reversed));
        }
        if albums.len() < 2 {
            return Ok(albums);
        }
        let history = self.recent(false)?;
        let played = &history.albums;
        albums.sort_by(|a, b| {
            let ta = played.get(&(a.source.clone(), a.id.clone())).copied().unwrap_or(0);
            let tb = played.get(&(b.source.clone(), b.id.clone())).copied().unwrap_or(0);
            by_last_listen((ta, &a.name), (tb, &b.name), reversed)
        });
        Ok(albums)
    }

    /// Orders `artists` by `sort` and `reversed`, reading local and server play activity for
    /// [`ArtistSort::Recent`] and [`ArtistSort::Frequent`].
    pub fn artists_in_order(&self, mut artists: Vec<crate::Artist>, sort: ArtistSort, reversed: bool) -> Result<Vec<crate::Artist>> {
        if sort == ArtistSort::ByName {
            artists.sort_by(|a, b| {
                let ord = db::natural_cmp(&a.name, &b.name);
                if reversed { ord.reverse() } else { ord }
            });
            return Ok(artists);
        }
        if artists.len() < 2 {
            return Ok(artists);
        }
        let history = self.recent(true)?;
        let plays = &history.artists;
        if sort == ArtistSort::Favorite {
            let dates = self.artists_starred.lock().clone();
            return Ok(crate::overview::ranked(artists, LibrarySort::Favorite, reversed, 0, |a| crate::overview::Rank {
                name: std::borrow::Cow::Borrowed(&a.name),
                starred: self.starred(crate::client::Starrable::Artist, &a.id, a.starred),
                starred_at: a.starred_at.or_else(|| dates.get(&a.id).copied()),
                played: plays.of(a).0,
                ..Default::default()
            }));
        }
        // Look up each artist once. A miss by ID also folds the name for a second lookup.
        let order = if sort == ArtistSort::Recent { LibrarySort::Recent } else { LibrarySort::Frequent };
        Ok(crate::overview::ranked(artists, order, reversed, 0, |a| {
            let (last, count) = plays.of(a);
            crate::overview::Rank {
                name: std::borrow::Cow::Borrowed(&a.name),
                // Unlike the overview, the Frequent list breaks ties directly by name.
                played: if sort == ArtistSort::Recent { last } else { 0 },
                plays: count,
                ..Default::default()
            }
        }))
    }

    /// Home's playlists shelf of `playlists`: the first `take` in the Favorite order, the sealed first,
    /// the newest seal first, then the last played. Where the plays can't be read, by seal alone.
    pub fn home_playlists(&self, playlists: Vec<crate::Playlist>, take: u32) -> Vec<crate::Playlist> {
        let played = self.playlists_played().unwrap_or_else(|e| {
            crate::alog::info(&format!("home playlists: plays not read: {e}"));
            Default::default()
        });
        let at = |p: &crate::Playlist| played.get(&(p.source.clone(), p.id.clone())).copied().unwrap_or(0);
        let mut v = crate::overview::playlists_favorite_first(playlists, false, at);
        v.truncate(take as usize);
        v
    }

    /// Orders `playlists` by `sort` and `reversed`, reading last-listened timestamps for
    /// [`PlaylistSort::Recent`].
    pub fn playlists_in_order(&self, mut playlists: Vec<crate::Playlist>, sort: PlaylistSort, reversed: bool) -> Result<Vec<crate::Playlist>> {
        if sort == PlaylistSort::ByName {
            playlists.sort_by(|a, b| {
                let ord = db::natural_cmp(&a.name, &b.name);
                if reversed { ord.reverse() } else { ord }
            });
            return Ok(playlists);
        }
        let played = self.playlists_played()?;
        if sort == PlaylistSort::Favorite {
            let at = |p: &crate::Playlist| played.get(&(p.source.clone(), p.id.clone())).copied().unwrap_or(0);
            return Ok(crate::overview::playlists_favorite_first(playlists, reversed, at));
        }
        playlists.sort_by(|a, b| {
            let ta = played.get(&(a.source.clone(), a.id.clone())).copied().unwrap_or(0);
            let tb = played.get(&(b.source.clone(), b.id.clone())).copied().unwrap_or(0);
            by_last_listen((ta, &a.name), (tb, &b.name), reversed)
        });
        Ok(playlists)
    }
}

/// When each item was last heard, keyed by its source (`None` the profile's own) and id; epoch ms.
pub(crate) type Played = std::collections::HashMap<(Option<String>, String), i64>;

/// What many rows have in a few of their texts, one value for each different set of them. The texts are put
/// together in one buffer, so a set seen before allocates nothing.
pub(crate) struct Tally<V> {
    places: std::collections::HashMap<String, usize>,
    values: Vec<V>,
    key: String,
}

impl<V> Default for Tally<V> {
    fn default() -> Self {
        Tally { places: Default::default(), values: Vec::new(), key: String::new() }
    }
}

impl<V> Tally<V> {
    fn write_key(key: &mut String, texts: &[Option<&str>]) {
        key.clear();
        for text in texts {
            // A text missing is not an empty one.
            key.push_str(if text.is_some() { "\u{1d}=" } else { "\u{1d}" });
            key.push_str(text.unwrap_or_default());
        }
    }

    /// The value of `texts`, `new` the first time.
    pub(crate) fn of(&mut self, texts: &[Option<&str>], new: impl FnOnce() -> V) -> &mut V {
        Self::write_key(&mut self.key, texts);
        let at = match self.places.get(&self.key) {
            Some(&at) => at,
            None => {
                self.values.push(new());
                self.places.insert(self.key.clone(), self.values.len() - 1);
                self.values.len() - 1
            }
        };
        &mut self.values[at]
    }

    pub(crate) fn get(&self, texts: &[Option<&str>]) -> Option<&V> {
        let mut key = String::new();
        Self::write_key(&mut key, texts);
        self.places.get(&key).map(|&at| &self.values[at])
    }

    pub(crate) fn into_values(self) -> Vec<V> {
        self.values
    }
}

/// How many of the songs played last [`Recent`] knows.
pub(crate) const LATEST_SONGS: usize = 64;

/// One snapshot per profile. Album-only reads can skip decoding all the artist credits.
pub(crate) struct Recent {
    revision: (u64, i64),
    selection: String,
    pub(crate) albums: Played,
    pub(crate) artists: ArtistsPlayed,
    /// The last listen and the plays of the songs with one album, year, genre and genres (what
    /// [`crate::overview`] puts genres and decades together from), of those listened to.
    pub(crate) alike: Tally<(i64, u64)>,
    /// The songs played last, each its time and row: the latest first, then the later row. At most [`LATEST_SONGS`].
    pub(crate) latest: Vec<(i64, i64)>,
    with_artists: bool,
}

/// The artists' latest play and play count, by id and by lowercase name.
#[derive(Default)]
pub(crate) struct ArtistsPlayed {
    by_id: std::collections::HashMap<(Option<String>, String), (i64, u64)>,
    by_name: std::collections::HashMap<(Option<String>, String), (i64, u64)>,
}

impl ArtistsPlayed {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_id.is_empty() && self.by_name.is_empty()
    }

    /// `artist`'s latest play (epoch ms) and play count: by its id, or by its name where songs name it alone.
    pub(crate) fn of(&self, artist: &crate::Artist) -> (i64, u64) {
        self.by_id
            .get(&(artist.source.clone(), artist.id.clone()))
            .or_else(|| self.by_name.get(&(artist.source.clone(), artist.name.to_lowercase())))
            .copied()
            .unwrap_or_default()
    }
}

/// Start with songs with evidence of a play. Most songs need neither a timestamp
/// conversion nor a history lookup. UNION keeps a song present in all three sets once.
const LISTENED: &str = concat!(
    "(SELECT server, id AS song_id FROM items INDEXED BY items_listened WHERE kind=2 AND (played IS NOT NULL OR play_count>0) AND server ", db::in_profile!(),
    " UNION SELECT server, song_id FROM song_stats WHERE server ", db::in_profile!(),
    " UNION SELECT server, song_id FROM server_plays WHERE server ", db::in_profile!(),
    ") h CROSS JOIN items i ON i.server=h.server AND i.id=h.song_id AND i.kind=2
     LEFT JOIN song_stats st ON st.server=h.server AND st.song_id=h.song_id"
);
const LISTENED_AT: &str = "max(coalesce(st.last_played_ms, 0), coalesce((SELECT max(sp.at_ms) FROM server_plays sp WHERE sp.server=h.server AND sp.song_id=h.song_id), 0), CASE WHEN i.played IS NULL THEN 0 ELSE iso_ms(i.played) END)";

/// Leaves the [`LATEST_SONGS`] latest of `songs`, in order.
fn keep_latest(songs: &mut Vec<(i64, i64)>) {
    songs.sort_unstable_by(|a, b| b.cmp(a));
    songs.truncate(LATEST_SONGS);
}

impl Core {
    /// Reuse history across library tabs and changes of sort order. The connection's own
    /// writes and other profiles' commits both invalidate it. The selected members can
    /// change without a database write.
    pub(crate) fn recent(&self, with_artists: bool) -> Result<Arc<Recent>> {
        let selection = self.indexed_song_rows();
        let c = self.db.lock();
        let revision = crate::db_revision(&c)?;
        if let Some(saved) = self.recent.lock().as_ref().filter(|h| h.revision == revision && h.selection == selection && (h.with_artists || !with_artists)) {
            return Ok(saved.clone());
        }
        let mut albums = Played::new();
        let mut artists = ArtistsPlayed::default();
        let (mut alike, mut latest) = (Tally::default(), Vec::new());
        if !with_artists {
            let sql = format!(
                "SELECT nullif(i.server, sid()), i.album_id, max({LISTENED_AT})
                 FROM {LISTENED} WHERE {selection} AND i.album_id IS NOT NULL AND i.album_id <> ''
                 GROUP BY i.server, i.album_id"
            );
            let mut st = c.prepare_cached(&sql)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
            for (source, id, ts) in db::decoded(rows, "album plays")? {
                if ts > 0 {
                    albums.insert((source, id), ts);
                }
            }
        } else {
            // Derive all of it from each listened song while its row is in hand. Songs share their credits, so
            // those are told apart once for all songs that have them.
            let sql = format!(
                "SELECT nullif(i.server, sid()), i.artist_id, i.artist, i.artists, {LISTENED_AT},
                        max(coalesce(i.play_count, 0), coalesce(st.plays, 0)), i.album_id, CAST(coalesce(i.year, 0) AS TEXT), i.genre, i.genres, i.rowid
                 FROM {LISTENED} WHERE {selection}"
            );
            struct Credits {
                source: Option<String>,
                artist_id: Option<String>,
                artist: Option<String>,
                packed: Option<String>,
                last: i64,
                plays: u64,
            }
            struct AlbumLast {
                source: Option<String>,
                id: String,
                last: i64,
            }
            let (mut credits, mut played) = (Tally::<Credits>::default(), Tally::<AlbumLast>::default());
            let mut st = c.prepare_cached(&sql)?;
            let rows = st.query_map([], |r| {
                let text = |at: usize| Ok::<_, rusqlite::Error>(r.get_ref(at)?.as_str_or_null()?);
                let (source, artist_id, artist, packed) = (text(0)?, text(1)?, text(2)?, text(3)?);
                let (last, plays) = (r.get::<_, i64>(4)?, r.get::<_, i64>(5)?.max(0) as u64);
                let (album, year, genre, genres, row) = (text(6)?, text(7)?, text(8)?, text(9)?, r.get::<_, i64>(10)?);
                if let Some(id) = album.filter(|id| last > 0 && !id.is_empty()) {
                    let at = played.of(&[source, Some(id)], || AlbumLast { source: source.map(String::from), id: id.into(), last });
                    at.last = at.last.max(last);
                }
                if last == 0 && plays == 0 {
                    return Ok(());
                }
                let of = credits.of(&[source, artist_id, artist, packed], || Credits {
                    source: source.map(String::from),
                    artist_id: artist_id.map(String::from),
                    artist: artist.map(String::from),
                    packed: packed.map(String::from),
                    last: 0,
                    plays: 0,
                });
                (of.last, of.plays) = (of.last.max(last), of.plays.saturating_add(plays));
                let of = alike.of(&[album, year, genre, genres], || (0i64, 0u64));
                *of = (of.0.max(last), of.1.saturating_add(plays));
                if last > 0 {
                    if latest.len() == 2 * LATEST_SONGS {
                        keep_latest(&mut latest);
                    }
                    latest.push((last, row));
                }
                Ok(())
            })?;
            db::decoded(rows, "artist plays")?;
            keep_latest(&mut latest);
            albums = played.into_values().into_iter().map(|a| ((a.source, a.id), a.last)).collect();
            let add = |map: &mut std::collections::HashMap<(Option<String>, String), (i64, u64)>, source: &Option<String>, key: String, ts: i64, plays: u64| {
                let e = map.entry((source.clone(), key)).or_default();
                e.0 = e.0.max(ts);
                e.1 = e.1.saturating_add(plays);
            };
            for Credits { source, artist_id, artist, packed, last: ts, plays } in credits.into_values() {
                let mut ids: Vec<String> = Vec::new();
                let mut names: Vec<String> = Vec::new();
                if let Some(id) = artist_id.filter(|s| !s.is_empty()) {
                    ids.push(id);
                }
                if let Some(name) = artist.filter(|s| !s.is_empty()) {
                    names.push(name.to_lowercase());
                }
                if let Some(packed) = packed {
                    for part in packed.split('\u{1e}') {
                        let (id, name) = part.rsplit_once('\u{1f}').unwrap_or((part, ""));
                        if !id.is_empty() && !ids.iter().any(|s| s == id) {
                            ids.push(id.to_string());
                        }
                        if !name.is_empty() {
                            let low = name.to_lowercase();
                            if !names.iter().any(|s| s == &low) {
                                names.push(low);
                            }
                        }
                    }
                }
                for id in ids {
                    add(&mut artists.by_id, &source, id, ts, plays);
                }
                for name in names {
                    add(&mut artists.by_name, &source, name, ts, plays);
                }
            }
        }
        let history = Arc::new(Recent { revision, selection, albums, artists, alike, latest, with_artists });
        *self.recent.lock() = Some(history.clone());
        Ok(history)
    }

    /// Each playlist's last listen here.
    pub(crate) fn playlists_played(&self) -> Result<Played> {
        let mut played = Played::new();
        {
            let c = self.db.lock();
            let mut st = c.prepare_cached(&format!("SELECT nullif(server, sid()), id, last_played_ms FROM playlist_played WHERE server {}", db::IN_PROFILE))?;
            let rows = st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
            for (source, id, ts) in db::decoded(rows, "playlist plays")? {
                let e = played.entry((source, id)).or_default();
                *e = (*e).max(ts);
            }
        }
        Ok(played)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::history::tests::song;
    use crate::Song;

    #[test]
    fn shelf_reads() {
        assert!(matches!(shelf_albums_read(AlbumSort::Starred, 60, true, 0), Read::FavouriteAlbums { size: 60 }), "the favourites, marked");
        assert!(matches!(shelf_albums_read(AlbumSort::Starred, 60, true, 60), Read::AlbumList { kind: AlbumSort::Starred, size: 60, offset: 60, genre: None }), "then the starred list");
        assert!(matches!(shelf_albums_read(AlbumSort::Recent, 60, false, 0), Read::AlbumList { kind: AlbumSort::Recent, size: 60, offset: 0, genre: None }));
    }

    /// A filtered songs list read a page at a time over many songs of one title: each song once.
    #[test]
    fn filtered_pages_go_on_through_ties() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let n = SONG_PAGE as usize + 50;
        let songs: Vec<Song> = (0..n).map(|k| song(&format!("s{k}"), "Same", "A", "B", "Rock", 1990)).collect();
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let rock = LibraryFilter { genre: Some("Rock".into()), ..LibraryFilter::default() };
        let mut seen: Vec<String> = Vec::new();
        for offset in [0, SONG_PAGE] {
            seen.extend(core.songs_filtered("TITLE".into(), false, false, rock.clone(), offset).unwrap().songs.into_iter().map(|s| s.id));
        }
        let all = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!((all, seen.len()), (n, n), "each song once");
    }

    /// A list read whole has the songs of its pages in their order, through ties, in every sort: a genre's,
    /// a decade's, and both across a group's members.
    #[test]
    fn a_whole_list_is_its_pages_joined() {
        let dir = nori_testdir::TempDir::new("browse-whole");
        let path = dir.join("nori.db").display().to_string();
        let tied = |id: &str, n: u32| -> Vec<Song> {
            (0..n)
                .map(|k| Song {
                    duration: 100 + k % 3,
                    created: Some(format!("2020-01-0{}T00:00:00Z", 1 + k % 3)),
                    play_count: k % 2,
                    played: (k % 4 == 0).then(|| format!("2024-01-0{}T00:00:00Z", 1 + k % 3)),
                    ..song(&format!("{id}-{k}"), &format!("T{}", k % 3), &format!("A{}", k % 2), &format!("B{}", k % 4), "Rock", 1990 + k % 3)
                })
                .collect()
        };
        let member = |id: &str, n: u32| {
            let core = Core::new(path.clone(), id.into(), Default::default()).unwrap();
            db::index(&mut core.db.lock(), &[], &[], &tied(id, n)).unwrap();
            crate::client::Client::new(core, std::sync::Arc::new(crate::client::tests::Fake::default()), Default::default())
        };
        let alone = member("alone", 450);
        let group = Core::new(path.clone(), "g".into(), Default::default()).unwrap();
        group.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        for (id, n) in [("a", 300), ("b", 150)] {
            group.source_added(id.into(), member(id, n)).unwrap();
        }
        for (whose, core) in [("alone", &alone.core), ("group", &group)] {
            for scope in [genre_scope("rock".into()), decade_scope(1990)] {
                for (sort, ..) in SONG_SORTS {
                    for reversed in [false, true] {
                        let whole = core.songs_filtered_whole(sort, reversed, false, &scope).unwrap();
                        let pages: Vec<Song> = [0, SONG_PAGE, 2 * SONG_PAGE].into_iter().flat_map(|at| core.songs_filtered(sort.into(), reversed, false, scope.clone(), at).unwrap().songs).collect();
                        assert_eq!(whole.len(), 450);
                        assert!(whole == pages, "{whose}: {sort}, reversed {reversed}, {scope:?}");
                        if sort == "RECENT" && reversed {
                            assert!(pages.iter().is_sorted_by_key(|s| s.played.as_deref().map_or(i64::MAX, db::iso_ms)), "{whose}: oldest first, unplayed last, {scope:?}");
                        }
                    }
                }
            }
        }
    }

    /// Find looks through every song, not the pages read: in its title, artist and album, whatever the case
    /// and accents, a page at a time in the list's order, and within the Filter and the favorites.
    #[test]
    fn find_looks_through_the_whole_list() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut songs: Vec<Song> = (0..SONG_PAGE + 50).map(|k| song(&format!("s{k:03}"), &format!("Harbour {k:03}"), "Ann", "Blue", if k < 3 { "Jazz" } else { "Rock" }, 1990)).collect();
        songs.push(song("t", "Zeit für Émile", "Ben", "Red", "Rock", 1990));
        songs.push(song("a", "Alone", "Zoë", "Red", "Rock", 1990));
        songs.push(song("b", "Bound", "Cid", "Émigré", "Rock", 1990));
        songs[1].starred = true;
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let ids = |find: &str, starred: bool, filter: LibraryFilter, offset: u32| {
            let p = core.songs_filtered("TITLE".into(), false, starred, LibraryFilter { find: find.into(), ..filter }, offset).unwrap();
            (p.songs.into_iter().map(|s| s.id).collect::<Vec<_>>(), p.exhausted)
        };
        assert_eq!(ids("emi", false, Default::default(), 0), (vec!["b".to_string(), "t".into()], true), "in the title and the album");
        assert_eq!(ids("zoe", false, Default::default(), 0).0, ["a"], "in the artist");
        let (first, more) = (ids("harb", false, Default::default(), 0), ids("harb", false, Default::default(), SONG_PAGE));
        assert_eq!((first.0.len() as u32, first.1, more.0.len(), more.1), (SONG_PAGE, false, 50, true));
        assert_eq!(more.0[0], "s200", "the next page goes on in the list's order");
        assert_eq!(ids("harb", false, LibraryFilter { genre: Some("Jazz".into()), ..Default::default() }, 0).0.len(), 3);
        assert_eq!(ids("harb", true, Default::default(), 0).0, ["s001"]);
        assert_eq!(ids("  ", false, Default::default(), 0).0.len() as u32, SONG_PAGE, "blank words keep every song");
        assert!(ids("%", false, Default::default(), 0).0.is_empty(), "words are taken as they are");
    }

    #[test]
    fn genre_tiles_count_their_songs() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut songs: Vec<Song> = [("a", "Rock"), ("b", "rock"), ("c", "Rock"), ("d", "Jazz"), ("e", "")].iter().map(|(id, g)| song(id, "T", "A", "B", g, 1990)).collect();
        songs[3].cover_art = Some("jazz-cover".into());
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let tiles = core.genre_tiles(10).unwrap();
        let got: Vec<(String, u32)> = tiles.iter().map(|t| (t.name.to_lowercase(), t.song_count)).collect();
        assert_eq!(got, [("rock".to_string(), 3), ("jazz".into(), 1)], "one rock whatever its case, no untagged");
        assert_eq!(tiles[1].cover_art.as_deref(), Some("jazz-cover"));
        assert_eq!(core.genre_tiles(1).unwrap().len(), 1);
        assert_eq!(core.genre_cover("JAZZ".into()).unwrap().as_deref(), Some("jazz-cover"), "a genre's page has its tile's cover");
        assert_eq!(core.genre_cover("Rock".into()).unwrap(), tiles[0].cover_art);
        assert_eq!(core.genre_cover("Polka".into()).unwrap(), None);
    }

    /// A genre's or a decade's page is the Library's lists with its genre or years locked: an album is of a
    /// genre by its own tag or one of its songs', the Filter offers what the page holds but the genre locked
    /// (an album's moods those of any of its songs), and the Artists view lists those credited with one of its
    /// songs, a guest too, or albums.
    #[test]
    fn a_pages_lists_are_the_librarys_locked_to_its_genre_or_decade() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut songs = vec![
            song("s1", "So What", "Miles", "Kind", "Jazz", 1959),
            song("s2", "Rocking", "Miles", "Kind", "Rock", 1959),
            song("s3", "Riff", "Band", "Loud", "Rock", 1972),
            song("s4", "Naima", "Trane", "Giant", "Jazz", 1960),
        ];
        songs[3].moods = vec!["Calm".into()];
        // Band plays on So What as a guest; Rocking, a rock song on the jazz album Kind, is the dreamy one.
        let credit = |name: &str| crate::ArtistRef { id: format!("ar-{}", name.to_lowercase()), name: name.into() };
        songs[0].artists = vec![credit("Miles"), credit("Band")];
        songs[1].moods = vec!["Dreamy".into()];
        let album = |id: &str, name: &str, artist: &str, genre: &str, year: u32| crate::Album {
            id: id.into(), name: name.into(), artist: artist.into(), artist_id: Some(format!("ar-{}", artist.to_lowercase())),
            genre: Some(genre.into()), year, cover_art: Some(format!("{id}-cover")), ..Default::default()
        };
        let albums = vec![album("al-kind", "Kind", "Miles", "Rock", 1959), album("al-loud", "Loud", "Band", "Rock", 1972), album("al-giant", "Giant", "Trane", "Jazz", 1960)];
        let artist = |name: &str| crate::Artist { id: format!("ar-{}", name.to_lowercase()), name: name.into(), ..Default::default() };
        db::index(&mut core.db.lock(), &[artist("Miles"), artist("Band"), artist("Trane")], &albums, &songs).unwrap();
        let jazz = genre_scope("Jazz".into());
        let names = |v: Vec<crate::Album>| v.into_iter().map(|a| a.name).collect::<Vec<_>>();
        let listed = core.albums_filtered(AlbumSort::ByName, false, false, scoped(jazz.clone(), LibraryFilter::default()), 0, 50).unwrap();
        assert_eq!(names(listed), ["Giant", "Kind"], "Kind is tagged Rock, but So What on it is Jazz");
        let summary = core.scope_summary(jazz.clone()).unwrap().unwrap();
        assert_eq!((summary.albums, summary.artists, summary.songs), (2, 3, 2));
        let mut artists: Vec<String> = core.artists_in(jazz.clone()).unwrap().into_iter().map(|a| a.name).collect();
        artists.sort();
        assert_eq!(artists, ["Band", "Miles", "Trane"], "Band by its credit on So What");
        let facets = core.library_facets_in(false, jazz.clone()).unwrap();
        assert_eq!((facets.genres.len(), facets.years.as_slice(), facets.moods.as_slice()), (0, &[1960, 1959][..], &["Calm".to_string()][..]), "the page's own, its genre locked");
        let album_facets = core.library_facets_in(true, jazz.clone()).unwrap();
        assert_eq!(album_facets.moods, ["Calm", "Dreamy"], "Kind is dreamy by its rock song");
        let dreamy = LibraryFilter { mood: Some("Dreamy".into()), ..LibraryFilter::default() };
        assert_eq!(names(core.albums_filtered(AlbumSort::ByName, false, false, scoped(jazz.clone(), dreamy), 0, 50).unwrap()), ["Kind"], "what the Filter offers, it finds");
        let calm = LibraryFilter { mood: Some("Calm".into()), ..LibraryFilter::default() };
        let found = core.songs_filtered("TITLE".into(), false, false, scoped(jazz, calm), 0).unwrap().songs;
        assert_eq!(found.into_iter().map(|s| s.id).collect::<Vec<_>>(), ["s4"]);
        let seventies = decade_scope(1970);
        let decade = core.scope_summary(seventies.clone()).unwrap().unwrap();
        assert_eq!((decade.albums, decade.artists, decade.songs, decade.covers.as_slice()), (1, 1, 1, &["cv-s3".to_string()][..]));
        assert_eq!(core.library_facets_in(true, seventies).unwrap().years, [1972]);
        let unindexed = Core::new(String::new(), "u".into(), Default::default()).unwrap();
        unindexed.set_rules(ProfileRules { indexed: false, ..core.rules() });
        assert_eq!(unindexed.scope_summary(genre_scope("Jazz".into())).unwrap(), None, "without an index: the songs alone");
    }

    #[test]
    fn album_genre_choices_include_the_songs_of_the_listed_albums() {
        let dir = nori_testdir::TempDir::new("album-genres");
        let path = dir.join("nori.db").display().to_string();
        let core = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let albums = [
            crate::Album { id: "al-one".into(), name: "One".into(), genre: Some("Pop".into()), year: 2001, ..Default::default() },
            crate::Album { id: "al-two".into(), name: "Two".into(), year: 1998, ..Default::default() },
        ];
        let songs = [
            Song { genres: vec!["Electronic".into(), "Techno".into()], ..song("a", "A", "Band", "One", "Electronic", 1999) },
            song("b", "B", "Band", "Two", "Jazz", 2001),
            song("c", "C", "Band", "Missing", "Rock", 2001),
            song("d", "D", "Band", "", "Folk", 2001),
        ];
        db::index(&mut core.db.lock(), &[], &albums, &songs).unwrap();
        let other = crate::Album { id: "al-missing".into(), name: "Missing".into(), year: 2001, ..Default::default() };
        db::index(&mut db::open(&path, "other").unwrap(), &[], &[other], &[]).unwrap();
        let decade = decade_scope(2000);
        let techno = genre_scope("Techno".into());
        for scope in [LibraryFilter::default(), decade.clone()] {
            let found = core.albums_filtered(AlbumSort::ByName, false, false, scoped(scope, techno.clone()), 0, 50).unwrap();
            assert_eq!(found.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["al-one"]);
        }
        assert!(core.library_facets_in(true, techno).unwrap().genres.is_empty());
        assert_eq!(core.library_facets(false).unwrap().genres, ["Electronic", "Folk", "Jazz", "Rock", "Techno"]);
        let library = core.library_facets(true).unwrap();
        let page = core.library_facets_in(true, decade).unwrap();
        assert_eq!(page.years, [2001]);
        assert_eq!([library.genres, page.genres], [vec!["Electronic", "Jazz", "Pop", "Techno"], vec!["Electronic", "Pop", "Techno"]]);
    }

    #[test]
    fn album_genre_choices_match_the_filter_when_a_songs_tags_disagree() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let album = crate::Album { id: "al-one".into(), name: "One".into(), year: 2001, ..Default::default() };
        let songs = [
            Song { genres: vec!["Metal".into(), "Punk".into()], ..song("a", "A", "Band", "One", "Rock", 2001) },
            Song { genres: vec!["Folk".into()], ..song("b", "B", "Band", "One", "", 2001) },
        ];
        db::index(&mut core.db.lock(), &[], &[album], &songs).unwrap();
        let choices = [LibraryFilter::default(), decade_scope(2000)].map(|scope| {
            for (genre, count) in [("Rock", 1), ("Metal", 1), ("Punk", 1), ("Folk", 0)] {
                let filter = scoped(scope.clone(), genre_scope(genre.into()));
                assert_eq!(core.albums_filtered(AlbumSort::ByName, false, false, filter, 0, 50).unwrap().len(), count, "{genre}");
            }
            assert_eq!(core.library_facets_in(false, scope.clone()).unwrap().genres, ["Folk", "Metal", "Punk"]);
            core.library_facets_in(true, scope).unwrap().genres
        });
        assert_eq!(choices, [["Metal", "Punk", "Rock"]; 2]);
    }

    /// Steps of SQLite's virtual machine (in 64s) the Filter of a decade's Albums takes, with `albums` albums of
    /// ten songs each in it and as many outside it.
    fn decade_album_facets_steps(albums: usize) -> u64 {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut songs = Vec::new();
        let mut listed = Vec::new();
        for a in 0..albums * 2 {
            let year = if a % 2 == 0 { 2012 } else { 1995 };
            listed.push(crate::Album { id: format!("al-a{a}"), name: format!("A{a}"), year, ..Default::default() });
            songs.extend((0..10).map(|s| {
                let mut song = song(&format!("s{a}-{s}"), "Song", "Band", &format!("A{a}"), "", year);
                song.moods = vec![format!("Mood {}", s % 3)];
                song
            }));
        }
        db::index(&mut core.db.lock(), &[], &listed, &songs).unwrap();
        let steps = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = steps.clone();
        let handler = move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            false
        };
        core.db.lock().progress_handler(64, Some(handler)).unwrap();
        assert_eq!(core.library_facets_in(true, decade_scope(2010)).unwrap().moods, ["Mood 0", "Mood 1", "Mood 2"]);
        core.db.lock().progress_handler(0, None::<fn() -> bool>).unwrap();
        steps.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A decade's Albums Filter reads each song once: a library twice as large takes about twice the steps, not
    /// four times as each song was checked against every album of the decade (16 s on a 180,000-song library).
    #[test]
    fn a_decades_album_filter_grows_with_the_library() {
        let (small, large) = (decade_album_facets_steps(150), decade_album_facets_steps(300));
        assert!(large < small * 3, "{small} steps, then {large}");
    }

    #[test]
    fn a_song_is_of_each_of_its_genres() {
        // Navidrome names the first genre in `genre` and every one in `genres`, and counts the song in each.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let both: Song = serde_json::from_str(r#"{"id":"both","title":"T","genre":"Electronic","genres":[{"name":"Electronic"},{"name":"Techno"}],"coverArt":"both-cover"}"#).unwrap();
        db::index(&mut core.db.lock(), &[], &[], &[both, song("techno", "T", "A", "B", "techno", 1990)]).unwrap();
        let ids = |v: Vec<Song>| v.into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(core.genre_songs_indexed("Techno".into()).unwrap()), ["both", "techno"]);
        assert_eq!(ids(core.genre_songs_indexed("electronic".into()).unwrap()), ["both"]);
        let tiles: Vec<(String, u32)> = core.genre_tiles(10).unwrap().into_iter().map(|t| (t.name.to_lowercase(), t.song_count)).collect();
        assert_eq!(tiles, [("techno".to_string(), 2), ("electronic".into(), 1)]);
        assert_eq!(core.genre_cover("Electronic".into()).unwrap().as_deref(), Some("both-cover"));
        let kept = &core.genre_songs_indexed("Techno".into()).unwrap()[0];
        assert_eq!((kept.genre.as_deref(), kept.genres.as_slice()), (Some("Electronic"), &["Electronic".to_string(), "Techno".into()][..]), "kept as it came");
    }

    #[test]
    fn genres_list_those_with_songs_by_name_with_covers() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut jazz = song("d", "T", "A", "B", "Jazz", 1990);
        jazz.cover_art = Some("jazz-cover".into());
        let both: Song = serde_json::from_str(r#"{"id":"both","title":"T","genre":"Electronic","genres":[{"name":"Electronic"},{"name":"Techno"}],"coverArt":"both-cover"}"#).unwrap();
        db::index(&mut core.db.lock(), &[], &[], &[jazz, both]).unwrap();
        let genre = |name: &str, song_count| crate::Genre { name: name.into(), song_count, album_count: 1 };
        let listed = core.genres_listed(vec![genre("Rock 10", 3), genre("Polka", 0), genre("rock 9", 2), genre("JAZZ", 1), genre("techno", 1)]);
        let got: Vec<(&str, u32, Option<&str>)> = listed.iter().map(|t| (t.name.as_str(), t.song_count, t.cover_art.as_deref())).collect();
        assert_eq!(got, [("JAZZ", 1, Some("jazz-cover")), ("rock 9", 2, None), ("Rock 10", 3, None), ("techno", 1, Some("both-cover"))], "tag case aside, a song's later genres too");
        for t in &listed {
            assert_eq!(core.genre_cover(t.name.clone()).unwrap(), t.cover_art, "{}: the cover its page shows", t.name);
        }
    }

    #[test]
    fn genres_find_their_covers_in_one_pass() {
        // A query per genre scans every song each time: a minute for a thousand genres in a large library.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let songs: Vec<Song> = (0..200).map(|k| Song { cover_art: Some(format!("c{k}")), ..song(&format!("s{k}"), "T", "A", "B", &format!("G{k}"), 1990) }).collect();
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let genres: Vec<crate::Genre> = (0..200).map(|k| crate::Genre { name: format!("g{k}"), song_count: 1, album_count: 1 }).collect();
        static STATEMENTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // nori-db builds rusqlite with its `trace` feature.
        core.db.lock().trace_v2(rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT, Some(|_| _ = STATEMENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let listed = core.genres_listed(genres);
        core.db.lock().trace_v2(rusqlite::trace::TraceEventCodes::empty(), None);
        assert_eq!(listed.len(), 200);
        for (k, tile) in listed.iter().enumerate() {
            assert_eq!(tile.name, format!("g{k}"));
            assert_eq!(tile.cover_art, Some(format!("c{k}")));
        }
        assert!(STATEMENTS.load(std::sync::atomic::Ordering::Relaxed) <= 2, "the songs, and how many there are");
    }

    /// The library is read through the table or by the index of ids, by how much of the table it is
    /// (`db::items::read_through`). Its genres, its Filter and its mixes are the same either way: of a tag's
    /// spellings the one on the first id, or on the cover shown.
    #[test]
    fn a_library_reads_the_same_beside_a_larger_one() {
        let dir = nori_testdir::TempDir::new("browse-beside");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let core = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let tagged = |id: &str, genre: &str, cover: Option<&str>| Song {
            grouping: Some(genre.into()),
            moods: vec![genre.into()],
            cover_art: cover.map(String::from),
            ..song(id, "T", "A", "B", genre, 1990)
        };
        // The later an id, the earlier it is indexed.
        let songs = [tagged("w", "SOUL", None), tagged("e", "Soul", None), tagged("z", "ROCK", None), tagged("y", "jazz", Some("c1")), tagged("c", "Rock", Some("c2")), tagged("b", "Jazz", Some("c1")), tagged("a", "rock", Some("c1"))];
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let read = || {
            let from = db::items::read_through(&core.db.lock(), "i.server=sid() AND kind=2").unwrap();
            let facets = core.library_facets(false).unwrap();
            assert_eq!(core.library_facets(true).unwrap().moods, facets.moods);
            let mix: Vec<String> = nori_library::mixes::instant(&core.db.lock(), "a", 5, 7, 0).unwrap().into_iter().map(|s| s.id).collect();
            (from, (core.genre_tiles(10).unwrap(), facets, mix))
        };
        let (alone, before) = read();
        let mut other = db::open(&path, "other").unwrap();
        db::index(&mut other, &[], &[], &(0..20).map(|k| tagged(&format!("o{k}"), "Polka", None)).collect::<Vec<_>>()).unwrap();
        let (beside, after) = read();
        assert_ne!(alone, beside);
        assert_eq!(before, after);
        let tiles: Vec<(&str, u32)> = after.0.iter().map(|t| (t.name.as_str(), t.song_count)).collect();
        assert_eq!(tiles, [("Rock", 3), ("Jazz", 2), ("SOUL", 2)], "as on the last song where none has a cover");
        let names = ["Jazz".to_string(), "rock".into(), "Soul".into()];
        assert_eq!((&after.1.genres[..], &after.1.groupings[..], &after.1.moods[..]), (&names[..], &names[..], &names[..]));
        assert!(after.2.len() > 1);
    }

    #[test]
    fn a_profile_without_an_index_offers_none_of_it() {
        // Its rows are only the songs its pages showed: a tile's page would ask the provider, and
        // downloading the library would fetch every song browsed.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        db::index(&mut core.db.lock(), &[], &[], &[song("a", "T", "A", "B", "Lo-fi", 2023)]).unwrap();
        core.set_rules(ProfileRules { indexed: false, ..core.rules() });
        assert_eq!(core.genre_tiles(10).unwrap(), []);
        assert_eq!(core.browse_decades().unwrap(), []);
        assert_eq!(core.index_size().unwrap().songs, 0);
    }

    #[test]
    fn a_genres_page_lists_all_its_songs() {
        // Indexed: every song its tile counts, whatever the tag's case.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let songs: Vec<Song> = (0..250).map(|i| song(&format!("s{i}"), "T", "A", "B", if i % 2 == 0 { "R&B" } else { "r&b" }, 1990)).collect();
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        assert_eq!(core.genre_songs_indexed("R&B".into()).unwrap().len(), 250);
        assert_eq!(core.genre_tiles(1).unwrap()[0].song_count, 250);

        // From the server: page after page until one comes back short.
        let (client, fake) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let page = |ids: std::ops::Range<u32>| {
            let songs: Vec<String> = ids.map(|i| format!(r#"{{"id":"g{i}","title":"T","isDir":false}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","songsByGenre":{{"song":[{}]}}}}}}"#, songs.join(","))
        };
        let first = page(0..GENRE_PAGE);
        let last = page(GENRE_PAGE..GENRE_PAGE + 3);
        fake.answer(&first);
        fake.answer(&last);
        let got = crate::client::tests::block(client.genre_songs("Jazz".into())).unwrap();
        assert_eq!(got.into_iter().map(|s| s.id).collect::<Vec<_>>(), (0..GENRE_PAGE + 3).map(|i| format!("g{i}")).collect::<Vec<_>>());
        let asked = fake.asked();
        assert_eq!(asked.len(), 2);
        for (request, expected) in asked.iter().zip([0, GENRE_PAGE]) {
            let url = url::Url::parse(request).unwrap();
            let offsets: Vec<_> = url.query_pairs().filter(|(key, _)| key == "offset").map(|(_, value)| value.parse::<u32>().unwrap()).collect();
            assert_eq!(offsets, [expected], "{request}");
        }

        // A server that answers every offset with its first page: read twice, listed once.
        let (client, fake) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        fake.answer(&first);
        fake.answer(&first);
        fake.answer(&last);
        assert_eq!(crate::client::tests::block(client.genre_songs("Jazz".into())).unwrap().len(), GENRE_PAGE as usize);
        assert_eq!(fake.asked().len(), 2);
    }

    #[test]
    fn a_decades_page_lists_its_years_songs_oldest_first() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let songs: Vec<Song> = [("a", 1989), ("b", 1999), ("c", 1990), ("d", 2000), ("e", 1995)].iter().map(|(id, year)| song(id, "T", "A", "B", "", *year)).collect();
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let ids: Vec<String> = core.decade_songs(1990).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["c", "e", "b"]);
    }

    #[test]
    fn artist_order_turns_before_album_paging() {
        use crate::client::tests::{client, two_addresses};
        let (client, server) = client(two_addresses());
        let albums = [("a", "Zed"), ("b", "Ada"), ("c", "Gill")].map(|(id, artist)| crate::Album {
            id: id.into(), name: id.into(), artist: artist.into(), artist_id: Some(artist.into()), ..Default::default()
        });
        db::index(&mut client.core.db.lock(), &[], &albums, &[]).unwrap();
        server.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"b","name":"b","artist":"Ada"},{"id":"c","name":"c","artist":"Gill"}]}}}"#);
        let read = |reversed, offset| {
            let order = AlbumOrder { sort: AlbumSort::ArtistRows, reversed };
            let mut ids = String::new();
            crate::transport::block_on(client.read_album_grid(order, false, LibraryFilter::default(), offset, 2, |p| {
                ids = p.albums().into_iter().map(|a| a.id).collect();
            })).unwrap();
            ids
        };
        assert_eq!(read(false, 0), "bc");
        assert_eq!(read(true, 0), "ac");
        assert_eq!(read(true, 2), "b");
        let asked = server.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("alphabeticalByArtist"));
    }

    #[test]
    fn reversed_lists_turn_around() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let songs: Vec<Song> = ["T1", "T2", "T10"].iter().enumerate().map(|(i, t)| song(&format!("s{i}"), t, "A", "B", "", 1990)).collect();
        let album = |id: &str, name: &str, year: u32| crate::Album { id: id.into(), name: name.into(), artist: "A".into(), year, ..Default::default() };
        let albums = vec![album("a", "LP 2", 2012), album("b", "LP 10", 1999), album("c", "LP 1", 2010)];
        db::index(&mut core.db.lock(), &[], &albums, &songs).unwrap();
        let titles = |reversed| core.songs_page("TITLE".into(), reversed, false, 0, 0, 0).unwrap().songs.into_iter().map(|s| s.title).collect::<Vec<_>>();
        assert_eq!((titles(false), titles(true)), (vec!["T1".to_string(), "T2".into(), "T10".into()], vec!["T10".to_string(), "T2".into(), "T1".into()]));
        let ids = |sort, reversed| core.albums_indexed(sort, reversed, 0, 10).unwrap().into_iter().map(|a| a.id).collect::<String>();
        assert_eq!((ids(AlbumSort::ByName, false), ids(AlbumSort::ByName, true)), ("cab".into(), "bac".into()));
        assert_eq!((ids(AlbumSort::ByYear, false), ids(AlbumSort::ByYear, true)), ("acb".into(), "bca".into()));
        let favorites = |sort, reversed| favorites_in_order(albums.clone(), sort, reversed).into_iter().map(|a| a.id).collect::<String>();
        assert_eq!(favorites(AlbumSort::ByName, true), "bac");
    }

    #[test]
    fn pages() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all: Vec<Song> = (0..250).map(|i| song(&format!("s{i:03}"), &format!("T{:03}", 249 - i), "A", "B", "", 1990 + (i % 20) as u32)).collect();
        db::index(&mut core.db.lock(), &[], &[], &all).unwrap();
        let first = core.songs_page("TITLE".into(), false, false, 0, 0, 0).unwrap();
        assert_eq!((first.songs.len(), first.exhausted), (200, false));
        assert_eq!(first.songs[0].title, "T000");
        let last = core.songs_page("TITLE".into(), false, false, 0, 0, 200).unwrap();
        assert_eq!((last.songs.len(), last.exhausted), (50, true));
        let years = core.songs_page("YEAR".into(), false, false, 2000, 2009, 0).unwrap();
        // Numbers in titles in their order, not the characters'.
        let numbered: Vec<Song> = ["#10", "#2", "#1"].iter().enumerate().map(|(i, t)| song(&format!("n{i}"), t, "A", "B", "", 1990)).collect();
        let core2 = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        db::index(&mut core2.db.lock(), &[], &[], &numbered).unwrap();
        let titles: Vec<String> = core2.songs_page("TITLE".into(), false, false, 0, 0, 0).unwrap().songs.into_iter().map(|s| s.title).collect();
        assert_eq!(titles, ["#1", "#2", "#10"]);
        assert_eq!(years.songs[0].year, 2009);
        assert!(years.exhausted && years.songs.iter().all(|s| (2000..=2009).contains(&s.year)));

        // Every column-backed sort reads its index, not the library; starred songs are read by the starred index.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let c = core.db.lock();
        for (_, key, descending) in SONG_SORTS {
            let plan = |starred| -> String {
                let sql = format!("EXPLAIN QUERY PLAN {}", songs_sql(None, key, descending, starred, false));
                c.prepare(&sql).unwrap().query_map([0, 200], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect::<Vec<_>>().join("; ")
            };
            let all = plan(false);
            if key != "played" {
                assert!(all.contains("USING INDEX items_") && !all.contains("TEMP B-TREE"), "{key}: {all}");
            }
            assert!(plan(true).contains("USING INDEX items_starred"), "{key} starred");
        }
        let decades: String = c.prepare(&format!("EXPLAIN QUERY PLAN {}", decades_sql("i.server=sid()"))).unwrap().query_map([], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect::<Vec<_>>().join("; ");
        assert!(decades.contains("INDEX items_year"), "decades: {decades}");
        // A group's page reads each member's rows by that member's sort index, as far as the page goes.
        let members = ["i.server='a'".to_string(), "i.server='b'".to_string()];
        for (_, key, descending) in SONG_SORTS {
            if key == "played" {
                continue;
            }
            let sql = format!("EXPLAIN QUERY PLAN {}", songs_sql(Some(&members[..]), key, descending, false, false));
            let plan = c.prepare(&sql).unwrap().query_map([0, 200], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect::<Vec<_>>();
            let indexed = plan.iter().filter(|l| l.contains("INDEX items_")).count();
            assert_eq!(indexed, members.len(), "{key}: a sort index per member: {plan:?}");
        }
    }

    #[test]
    fn history_pages() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let s = song("1", "t", "a", "b", "", 0);
        db::index(&mut core.db.lock(), &[], &[], std::slice::from_ref(&s)).unwrap();
        let now = db::now_ms();
        crate::history::record(&mut core.db.lock(), &s, now - 40 * DAY_MS, 200_000, 0, now).unwrap();
        crate::history::record(&mut core.db.lock(), &s, now - DAY_MS, 200_000, 0, now).unwrap();
        let page = core.history_page(None).unwrap();
        assert_eq!((page.entries.len(), page.next), (2, None));
        assert_eq!(core.stats_page(StatsPeriod::Week, StatsSource::Device, 0).unwrap().stats.plays, 1);
        assert_eq!(core.stats_page(StatsPeriod::AllTime, StatsSource::Device, 0).unwrap().stats.plays, 2);

        // A listen recorded while paging repeats nothing.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let s = song("1", "t", "a", "b", "", 0);
        db::index(&mut core.db.lock(), &[], &[], std::slice::from_ref(&s)).unwrap();
        let now = db::now_ms();
        for k in 0..HISTORY_PAGE as i64 + 1 {
            crate::history::record(&mut core.db.lock(), &s, now - (k + 2) * 300_000, 200_000, 0, now).unwrap();
        }
        let first = core.history_page(None).unwrap();
        crate::history::record(&mut core.db.lock(), &s, now - 1, 200_000, 0, now).unwrap();
        let second = core.history_page(first.next).unwrap();
        let oldest_first = first.entries.last().unwrap().started_ms;
        assert_eq!(second.entries.len(), 1);
        assert!(second.entries[0].started_ms < oldest_first);
        assert_eq!(second.next, None);
    }

    #[test]
    fn favorites_take_any_order() {
        let album = |id: &str, name: &str, artist: &str, year: u32, created: &str, plays: u32| crate::Album {
            id: id.into(), name: name.into(), artist: artist.into(), artist_id: Some(artist.to_lowercase()), year,
            created: (!created.is_empty()).then(|| created.into()), play_count: plays, starred: true, ..Default::default()
        };
        let read = vec![
            album("a", "beta", "Zed", 2001, "2024-03-01T00:00:00Z", 5),
            album("b", "Alpha", "amy", 1999, "", 9),
            album("c", "Gamma", "Zed", 2010, "2025-01-01T00:00:00Z", 3),
            album("d", "Delta", "Bo", 0, "2023-07-01T00:00:00Z", 1),
        ];
        let order = |sort| favorites_in_order(read.clone(), sort, false).into_iter().map(|a| a.id).collect::<String>();
        for (sort, want) in [
            (AlbumSort::ByName, "badc"),
            (AlbumSort::ArtistRows, "bdac"),
            (AlbumSort::ByYear, "cabd"),
            (AlbumSort::Newest, "cadb"),
            (AlbumSort::Frequent, "bacd"),
        ] {
            assert_eq!(order(sort), want, "{sort:?}");
        }
        let mut shuffled = order(AlbumSort::Random).into_bytes();
        shuffled.sort();
        assert_eq!(shuffled, b"abcd", "a shuffle keeps every favorite once");
    }

    /// Albums by year go by the whole release date, in a filtered list as in the whole one (#502): the
    /// original release's where it is of the year shown, and a date with a part missing before those with it.
    #[test]
    fn albums_by_year_go_by_release_date_filtered_or_not() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let date = |year, month, day| Some(crate::ReleaseDate { year, month, day });
        let album = |id: &str, year, release_date, original_release_date| crate::Album {
            id: id.into(), name: id.into(), artist: "A".into(), year, release_date, original_release_date, starred: true, release_types: vec!["Album".into()], ..Default::default()
        };
        let albums = vec![
            album("March", 2001, date(2001, Some(3), Some(9)), None),
            album("November", 2001, date(2001, Some(11), Some(2)), None),
            album("A year", 2001, None, None),
            album("June", 2001, date(2001, Some(6), None), None),
            album("June 5", 2001, date(2001, Some(6), Some(5)), None),
            album("Reissue", 1997, date(2011, Some(5), Some(2)), date(1997, Some(9), Some(1))),
            album("Reissue too", 1997, date(2020, Some(12), Some(31)), date(1997, Some(8), Some(1))),
            album("Reissue dated anew", 2011, date(2011, Some(5), Some(2)), date(1997, Some(2), Some(1))),
            album("January", 2002, date(2002, Some(1), Some(1)), None),
        ];
        db::index(&mut core.db.lock(), &[], &albums, &[]).unwrap();
        let ids = |v: Vec<crate::Album>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        let filter = || LibraryFilter { release_type: Some("Album".into()), ..Default::default() };
        let mut want = vec!["Reissue dated anew", "January", "November", "June 5", "June", "March", "A year", "Reissue", "Reissue too"];
        for reversed in [false, true] {
            let paged = |read: &dyn Fn(u32) -> Vec<crate::Album>| (0..3).flat_map(|page| ids(read(page * 3))).collect::<Vec<_>>();
            assert_eq!(paged(&|at| core.albums_indexed(AlbumSort::ByYear, reversed, at, 3).unwrap()), want, "the whole list, reversed: {reversed}");
            assert_eq!(paged(&|at| core.albums_filtered(AlbumSort::ByYear, reversed, false, filter(), at, 3).unwrap()), want, "filtered, reversed: {reversed}");
            assert_eq!(ids(favorites_in_order(albums.clone(), AlbumSort::ByYear, reversed)), want, "favorites, reversed: {reversed}");
            want.reverse();
        }
    }

    /// Home's "New releases" orders by original release date (excluding reissues, future tags and undated
    /// albums), breaks ties by `created` DESC then name, and matches `Album::released_day` in SQL.
    #[test]
    fn new_releases_orders_by_original_release_date_and_excludes_reissues_and_future() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let today = crate::cache_policy::today_number();
        let year = (today / 10_000) as u32;
        let date = |y, m, d| Some(crate::ReleaseDate { year: y, month: m, day: d });
        let album = |id: &str, y, release_date, original_release_date, created: &str| crate::Album {
            id: id.into(),
            name: id.into(),
            artist: "A".into(),
            year: y,
            release_date,
            original_release_date,
            created: (!created.is_empty()).then(|| created.into()),
            ..Default::default()
        };
        let albums = vec![
            album("FutureYear", year + 1, date(year + 1, Some(1), Some(1)), None, "2026-12-01T00:00:00Z"),
            album("Undated", 0, None, None, "2026-12-01T00:00:00Z"),
            album("Reissue", year, date(year, Some(1), Some(1)), date(1973, Some(3), Some(1)), "2026-12-20T00:00:00Z"),
            album("SameYearOrig", year - 1, date(year - 1, Some(11), Some(15)), date(year - 1, None, None), "2025-11-15T00:00:00Z"),
            album("SameMonthOrig", year - 1, date(year - 1, Some(11), Some(10)), date(year - 1, Some(11), None), "2025-11-10T00:00:00Z"),
            album("ZeroOrig", year - 1, date(year - 1, Some(11), Some(5)), date(year - 1, Some(0), Some(0)), "2025-11-05T00:00:00Z"),
            album("DeluxeLater", year - 1, date(year - 1, Some(12), Some(1)), date(year - 1, Some(2), None), "2025-12-01T00:00:00Z"),
            album("YearOnlyNew", year - 1, None, None, "2025-09-01T00:00:00Z"),
            album("YearOnlyOld", year - 1, None, None, "2025-01-01T00:00:00Z"),
            album("Older", year - 2, date(year - 2, Some(12), Some(31)), None, "2026-12-24T00:00:00Z"),
        ];
        db::index(&mut core.db.lock(), &[], &albums, &[]).unwrap();
        // Verify SQL ALBUM_RELEASED_DAY matches Rust Album::released_day for every test album.
        {
            let c = core.db.lock();
            let mut st = c.prepare(&format!("SELECT id, {} FROM items i WHERE server=sid() AND kind=1", db::items::ALBUM_RELEASED_DAY)).unwrap();
            let got: std::collections::HashMap<String, i64> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(std::result::Result::unwrap).collect();
            for a in &albums {
                assert_eq!(got.get(&a.id).copied(), Some(a.released_day()), "SQL vs Rust for {}", a.id);
            }
        }
        let read = |offset, size| {
            let page = crate::providers::local::reads::page(
                &core,
                Read::AlbumList { kind: AlbumSort::NewReleases, size, offset, genre: None },
                &[],
            )
            .unwrap()
            .unwrap();
            page.albums().into_iter().map(|a| a.id).collect::<Vec<_>>()
        };
        let want = ["SameYearOrig", "SameMonthOrig", "ZeroOrig", "DeluxeLater", "YearOnlyNew", "YearOnlyOld", "Older", "Reissue"];
        assert_eq!(read(0, 20), want);
        assert_eq!(read(0, 3), &want[..3], "first page");
        assert_eq!(read(3, 3), &want[3..6], "second page");
        assert_eq!(read(6, 3), &want[6..], "last page");
    }

    #[test]
    fn metadata_filters_narrow_albums_and_songs_and_list_library_facets() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let alb = |id: &str, name: &str, genre: Option<&str>, year: u32, grouping: Option<&str>, moods: &[&str], rt: &[&str], comp: bool, starred: bool| crate::Album {
            id: id.into(),
            name: name.into(),
            artist: "Art".into(),
            genre: genre.map(str::to_string),
            year,
            grouping: grouping.map(str::to_string),
            moods: moods.iter().map(|s| s.to_string()).collect(),
            release_types: rt.iter().map(|s| s.to_string()).collect(),
            is_compilation: comp,
            starred,
            ..Default::default()
        };
        let sng = |id: &str, album_id: &str, title: &str, genre: Option<&str>, year: u32, grouping: Option<&str>, moods: &[&str], starred: bool| Song {
            id: id.into(),
            title: title.into(),
            album_id: Some(album_id.into()),
            genre: genre.map(str::to_string),
            year,
            grouping: grouping.map(str::to_string),
            moods: moods.iter().map(|s| s.to_string()).collect(),
            starred,
            ..Default::default()
        };
        let albums = vec![
            alb("a1", "Alpha", Some("Jazz"), 1997, Some("Late Night"), &["Relaxed", "Atmospheric"], &["album"], false, true),
            alb("a2", "Beta", Some("Rock"), 2020, None, &[], &["ep"], false, false),
            alb("a3", "Gamma", Some("Jazz"), 2020, Some("Road Trip"), &["Energetic"], &["compilation"], true, true),
        ];
        // a2 has no album-level grouping/mood, but its song carries them (matching servers that tag songs only).
        let songs = vec![
            sng("s1", "a1", "One", Some("Jazz"), 1997, Some("Late Night"), &["Relaxed"], true),
            sng("s2", "a2", "Two", Some("Rock"), 2020, Some("Workout"), &["Energetic", "Calm"], false),
            sng("s3", "a3", "Three", Some("Jazz"), 2020, Some("Road Trip"), &["Super Calm"], true),
        ];
        db::index(&mut core.db.lock(), &[], &albums, &songs).unwrap();

        let af = core.library_facets(true).unwrap();
        assert_eq!(af.genres, ["Jazz", "Rock"]);
        assert_eq!(af.years, [2020, 1997]);
        assert_eq!(af.groupings, ["Late Night", "Road Trip", "Workout"]);
        assert_eq!(af.moods, ["Atmospheric", "Calm", "Energetic", "Relaxed", "Super Calm"]);
        assert_eq!(af.release_types, ["Album", "EP", "Compilation"]);
        assert!(af.has_compilations);

        let ids = |starred, f: LibraryFilter| -> Vec<String> {
            core.albums_filtered(AlbumSort::ByName, false, starred, f, 0, 50).unwrap().into_iter().map(|a| a.id).collect()
        };
        assert_eq!(ids(false, LibraryFilter { genre: Some("jazz".into()), ..Default::default() }), ["a1", "a3"]);
        assert_eq!(ids(false, LibraryFilter { year_from: 2020, year_to: 2020, ..Default::default() }), ["a2", "a3"]);
        assert_eq!(ids(false, LibraryFilter { grouping: Some("Workout".into()), ..Default::default() }), ["a2"], "album inherits song grouping");
        assert_eq!(ids(false, LibraryFilter { mood: Some("Calm".into()), ..Default::default() }), ["a2"], "exact mood match does not hit Super Calm");
        assert_eq!(ids(false, LibraryFilter { compilation: Some(true), ..Default::default() }), ["a3"]);
        assert_eq!(ids(false, LibraryFilter { compilation: Some(false), ..Default::default() }), ["a1", "a2"]);
        assert_eq!(ids(false, LibraryFilter { release_type: Some("EP".into()), ..Default::default() }), ["a2"]);
        assert_eq!(
            ids(true, LibraryFilter { genre: Some("Jazz".into()), compilation: Some(false), ..Default::default() }),
            ["a1"],
            "favorites combine with metadata filters"
        );

        let song_ids = |starred, f: LibraryFilter| -> Vec<String> {
            core.songs_filtered("TITLE".into(), false, starred, f, 0).unwrap().songs.into_iter().map(|s| s.id).collect()
        };
        assert_eq!(song_ids(false, LibraryFilter { genre: Some("Jazz".into()), ..Default::default() }), ["s1", "s3"]);
        assert_eq!(song_ids(false, LibraryFilter { grouping: Some("Workout".into()), ..Default::default() }), ["s2"]);
        assert_eq!(song_ids(false, LibraryFilter { mood: Some("Calm".into()), ..Default::default() }), ["s2"], "exact mood match on songs");
        assert_eq!(song_ids(true, LibraryFilter { year_from: 2020, year_to: 2020, ..Default::default() }), ["s3"]);
    }

    /// A song or album whose row doesn't decode (a value not of its column's kind, as a damaged file
    /// SQLite still reads leaves it) is left out of each page that lists it; the page shows the others.
    #[test]
    fn a_damaged_row_leaves_the_others_shown() {
        use crate::history::tests::{listen, NOW};
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let songs = ["a", "b", "c"].map(|id| song(id, &format!("Song {id}"), "Ann", "One", "Rock", 1975));
        let albums = ["al-a", "al-b"].map(|id| crate::Album { id: id.into(), name: id.into(), ..Default::default() });
        db::index(&mut core.db.lock(), &[], &albums, &songs).unwrap();
        for (k, s) in songs.iter().enumerate() {
            listen(&core, s, NOW - (k as i64 + 1) * 60_000);
        }
        core.db.lock().execute("UPDATE items SET duration='long' WHERE id IN ('b', 'al-b')", []).unwrap();

        let top = history::summary(&core.db.lock(), 0, NOW, 10).unwrap().top_songs;
        let rock = LibraryFilter { genre: Some("Rock".into()), ..Default::default() };
        let pages: [(&str, Vec<Song>); 8] = [
            ("songs", core.songs_page(String::new(), false, false, 0, 0, 0).unwrap().songs),
            ("songs of a genre, filtered", core.songs_filtered(String::new(), false, false, rock, 0).unwrap().songs),
            ("a genre", core.genre_songs_indexed("Rock".into()).unwrap()),
            ("a decade", core.decade_songs(1970).unwrap()),
            ("search", core.local_search("song".into(), 10).unwrap().songs),
            ("history", core.history_recent(10, None, false).unwrap().0.into_iter().map(|e| e.song).collect()),
            ("top songs", top.into_iter().map(|t| t.song).collect()),
            ("a smart playlist", core.smart_evaluate("{}".into(), 0, 10).unwrap()),
        ];
        for (page, songs) in pages {
            let mut ids: Vec<String> = songs.into_iter().map(|s| s.id).collect();
            ids.sort();
            assert_eq!(ids, ["a", "c"], "{page}");
        }
        let mix = crate::mixes::tests::mix_instant(&core, "a", 10, 1);
        assert!(mix[0].id == "a" && mix.iter().all(|s| s.id != "b"), "an instant mix");
        let albums: Vec<String> = core.albums_indexed(AlbumSort::ByName, false, 0, 50).unwrap().into_iter().map(|a| a.id).collect();
        assert_eq!(albums, ["al-a"]);
    }

    /// Artists and playlists in their Favorite order: the favorites first, the newest starred leading,
    /// then the last listened, then the rest by name.
    #[test]
    fn artists_and_playlists_put_the_favorites_first() {
        let session: std::sync::Arc<nori_queue::Session> = Default::default();
        session.settings.open("").unwrap();
        let core = Core::new(String::new(), "t".into(), session).unwrap();
        let artist = |id: &str, name: &str, starred: bool| crate::Artist { id: id.into(), name: name.into(), starred, ..Default::default() };
        let artists = vec![artist("a", "Air", false), artist("b", "Bjork", true), artist("c", "Cocteau Twins", true), artist("d", "Daft Punk", false)];
        // The favorites' read dated them; the artists list says only that they are starred.
        *core.artists_starred.lock() = [("b".to_string(), 100), ("c".to_string(), 200)].into();
        let ids = |v: Vec<crate::Artist>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(core.artists_in_order(artists.clone(), ArtistSort::Favorite, false).unwrap()), ["c", "b", "a", "d"]);
        assert_eq!(ids(core.artists_in_order(artists, ArtistSort::Favorite, true).unwrap()), ["b", "c", "a", "d"], "the oldest favorite first");

        let playlist = |id: &str, name: &str| crate::Playlist { id: id.into(), name: name.into(), ..Default::default() };
        let sealed = |at: i64, p: crate::Playlist| crate::Playlist { starred: Some(true), starred_at: Some(at), ..p };
        let playlists = vec![playlist("p1", "Alpha"), playlist("p2", "Beta"), sealed(100, playlist("p3", "Gamma")), sealed(200, playlist("p4", "Delta"))];
        core.db.lock().execute("INSERT INTO playlist_played(server, id, last_played_ms) VALUES(sid(), 'p2', 2000)", []).unwrap();
        let ids = |v: Vec<crate::Playlist>| v.into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(core.playlists_in_order(playlists, PlaylistSort::Favorite, false).unwrap()), ["p4", "p3", "p2", "p1"]);
    }

    /// Home's playlists shelf: the sealed first, then the last listened, cut to the shelf.
    #[test]
    fn homes_playlists_lead_with_the_sealed() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let playlist = |id: &str| crate::Playlist { id: id.into(), name: id.into(), ..Default::default() };
        let sealed = crate::Playlist { starred: Some(true), starred_at: Some(5), ..playlist("sealed") };
        core.db.lock().execute("INSERT INTO playlist_played(server, id, last_played_ms) VALUES(sid(), 'played', 2000)", []).unwrap();
        let ids = |v: Vec<crate::Playlist>| v.into_iter().map(|p| p.id).collect::<Vec<_>>();
        let playlists = vec![playlist("newest"), playlist("played"), sealed];
        assert_eq!(ids(core.home_playlists(playlists.clone(), 20)), ["sealed", "played", "newest"]);
        assert_eq!(ids(core.home_playlists(playlists, 2)), ["sealed", "played"]);
    }

    #[test]
    fn recent_updates_after_a_listen_here_or_on_another_connection() {
        let dir = nori_testdir::TempDir::new("recent-changes");
        let path = dir.join("recent.db").to_string_lossy().into_owned();
        let core = Core::new(path.clone(), "nd".into(), Default::default()).unwrap();
        let other = db::open(&path, "nd").unwrap();
        let songs = ["a", "b"].map(|id| Song {
            id: id.into(), album_id: Some(id.into()), artist_id: Some(id.into()), ..Default::default()
        });
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let artists = ["a", "b"].map(|id| crate::Artist { id: id.into(), name: id.into(), ..Default::default() });
        let albums = ["a", "b"].map(|id| crate::Album { id: id.into(), name: id.into(), ..Default::default() });
        let first = || {
            let artist = core.artists_in_order(artists.to_vec(), ArtistSort::Recent, false).unwrap().remove(0);
            let album = core.favorite_albums_in_order(albums.to_vec(), AlbumSort::Recent, false).unwrap().remove(0);
            (artist.id, album.id)
        };
        assert_eq!(first(), ("a".into(), "a".into()));
        let played = "INSERT INTO song_stats(server,song_id,plays,last_played_ms) VALUES(sid(),?1,1,?2)";
        other.execute(played, params!["b", 100]).unwrap();
        assert_eq!(first(), ("b".into(), "b".into()));
        core.db.lock().execute(played, params!["a", 200]).unwrap();
        assert_eq!(first(), ("a".into(), "a".into()));
    }

    #[test]
    #[ignore]
    fn large_nonempty_recent() {
        let dir = nori_testdir::TempDir::new("nonempty-recent");
        let core = Core::new(dir.join("recent.db").to_string_lossy().to_string(), "nd".into(), Default::default()).unwrap();
        core.db.lock().execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<89999)
             INSERT INTO items(server,kind,id,title,album_id,artist_id,artist,artists)
             SELECT sid(),2,'s'||i,'Song '||i,'al'||(i/10),'ar'||(i/100),'Artist '||(i/100),'ar'||(i/100)||char(31)||'Artist '||(i/100) FROM n;
             INSERT INTO song_stats(server,song_id,plays,last_played_ms) SELECT sid(),id,1,rowid FROM items WHERE rowid%100=1;"
        ).unwrap();
        let artists: Vec<_> = (0..100).map(|i| crate::Artist { id: format!("ar{i}"), name: format!("Artist {i}"), ..Default::default() }).collect();
        let albums: Vec<_> = (0..100).map(|i| crate::Album { id: format!("al{}", i * 10), name: format!("Album {i}"), ..Default::default() }).collect();
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for n in 0..11 {
            core.db.lock().execute("UPDATE song_stats SET last_played_ms=?1 WHERE server=sid() AND song_id='s0'", [100_000 + n]).unwrap();
            for times in [&mut cold, &mut warm] {
                let start = std::time::Instant::now();
                let favorites = core.favorite_albums_in_order(albums.clone(), AlbumSort::Recent, false).unwrap();
                let by_listen = core.artists_in_order(artists.clone(), ArtistSort::Recent, false).unwrap();
                times.push(start.elapsed());
                assert_eq!(favorites.len() + by_listen.len(), 200);
                assert_eq!(favorites[0].id, "al0");
            }
        }
        cold.sort();
        warm.sort();
        eprintln!("Recent, 200 items and 900 listens, median after a play {:?}, repeated {:?}", cold[5], warm[5]);
    }

    #[test]
    fn recent_album_pages_keep_each_sources_latest_play() {
        let c = db::open("", "a").unwrap();
        c.execute_batch(
            "INSERT INTO items(server,kind,id,name,name_key) VALUES
                ('a',1,'x','First','first'),('b',1,'x','Other','other'),('a',1,'y','Silent','silent'),('a',1,'z','Last','last');
             INSERT INTO items(server,kind,id,album_id) VALUES ('a',2,'song','x'),('b',2,'song','x'),('a',2,'another','z');
             INSERT INTO server_plays(server,id,song_id,at_ms) VALUES ('a',1,'song',100),('a',2,'song',300),('b',1,'song',200);
             INSERT INTO song_stats(server,song_id,plays,last_played_ms) VALUES ('a','song',1,150),('a','another',1,200);"
        ).unwrap();
        let page = |reverse, offset| {
            let sql = albums_sql("i.server IN ('a','b')", AlbumSort::Recent, reverse);
            c.prepare(&sql).unwrap().query_map(params![offset, 2], |r| db::items::album(r, 0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        let names = |albums: Vec<crate::Album>| albums.into_iter().map(|a| a.name).collect::<Vec<_>>();
        for (reverse, first, second) in [
            (false, ["First", "Last"], ["Other", "Silent"]),
            (true, ["Last", "Other"], ["First", "Silent"]),
        ] {
            let (listed, next) = (page(reverse, 0), page(reverse, 2));
            assert!(!album_page_repeats(&listed, &next), "First and Other share an ID across sources");
            assert_eq!(names(listed), first);
            assert_eq!(names(next), second);
        }
    }

    #[test]
    fn artist_play_ties_keep_natural_name_and_input_order() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let artist = |id: &str, name: &str| crate::Artist { id: id.into(), name: name.into(), ..Default::default() };
        let artists = vec![artist("a", "Å 10"), artist("b", "Å 2"), artist("c", "å 2"), artist("d", "Air")];
        let song = |id: &str, day| Song {
            id: id.into(),
            artist_id: Some(id.into()),
            play_count: 2,
            played: Some(format!("2025-01-0{day}T00:00:00Z")),
            ..Default::default()
        };
        db::index(&mut core.db.lock(), &artists, &[], &[song("a", 2), song("b", 1), song("c", 1)]).unwrap();
        let ids = |sort, reversed| core.artists_in_order(artists.clone(), sort, reversed).unwrap().into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(ArtistSort::Recent, false), ["a", "b", "c", "d"]);
        assert_eq!(ids(ArtistSort::Recent, true), ["b", "c", "a", "d"]);
        for reversed in [false, true] {
            assert_eq!(ids(ArtistSort::Frequent, reversed), ["b", "c", "a", "d"]);
        }
    }

    #[test]
    fn lists_sort_by_last_listened() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let artists = vec![
            crate::Artist { id: "ar1".into(), name: "Alpha".into(), ..Default::default() },
            crate::Artist { id: "ar2".into(), name: "Beta".into(), ..Default::default() },
            crate::Artist { id: "ar3".into(), name: "Gamma".into(), ..Default::default() },
        ];
        let albums = vec![
            crate::Album { id: "al1".into(), name: "First".into(), artist: "Alpha".into(), artist_id: Some("ar1".into()), starred: true, ..Default::default() },
            crate::Album { id: "al2".into(), name: "Second".into(), artist: "Beta".into(), artist_id: Some("ar2".into()), starred: true, ..Default::default() },
            crate::Album { id: "al3".into(), name: "Third".into(), artist: "Gamma".into(), artist_id: Some("ar3".into()), starred: true, ..Default::default() },
        ];
        let mk_song = |id: &str, title: &str, al: &str, ar: &str, ar_name: &str, played: Option<&str>, plays: u32| Song {
            id: id.into(),
            title: title.into(),
            album: al.into(),
            album_id: Some(al.into()),
            artist: ar_name.into(),
            artist_id: Some(ar.into()),
            artists: vec![crate::ArtistRef { id: ar.into(), name: ar_name.into() }],
            played: played.map(str::to_string),
            play_count: plays,
            ..Default::default()
        };
        let songs = vec![
            mk_song("s1", "One", "al1", "ar1", "Alpha", Some("2025-01-01T00:00:00Z"), 10),
            mk_song("s2", "Two", "al2", "ar2", "Beta", None, 2),
            mk_song("s3", "Three", "al3", "ar3", "Gamma", None, 0),
        ];
        db::index(&mut core.db.lock(), &artists, &albums, &songs).unwrap();
        // Record a newer local listen on s2 (Beta / al2).
        crate::history::record(&mut core.db.lock(), &songs[1], 1_800_000_000_000, 120_000, 0, 1_800_000_120_000).unwrap();

        // Songs: s2 (local play at 1.8e12) > s1 (server `played` in 2025) > s3 (never played).
        let song_ids = |rev| core.songs_page("RECENT".into(), rev, false, 0, 0, 0).unwrap().songs.into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(song_ids(false), ["s2", "s1", "s3"]);
        assert_eq!(song_ids(true), ["s1", "s2", "s3"], "oldest played first, never played last");

        let filtered: Vec<String> = core.songs_filtered("RECENT".into(), false, false, LibraryFilter::default(), 0).unwrap().songs.into_iter().map(|s| s.id).collect();
        assert_eq!(filtered, ["s2", "s1", "s3"]);

        // Albums & favorite albums: al2 > al1 > al3.
        let album_ids = |rev| core.albums_indexed(AlbumSort::Recent, rev, 0, 10).unwrap().into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(album_ids(false), ["al2", "al1", "al3"]);
        assert_eq!(album_ids(true), ["al1", "al2", "al3"]);

        let fav_ids = |rev| core.favorite_albums_in_order(albums.clone(), AlbumSort::Recent, rev).unwrap().into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(fav_ids(false), ["al2", "al1", "al3"]);
        assert_eq!(fav_ids(true), ["al1", "al2", "al3"]);

        // Artists: recent (ar2 > ar1 > ar3) and frequent (ar1: 10 > ar2: 2 > ar3: 0), with no double-count from `artists` repeating `artist_id`.
        let art_ids = |sort, rev| core.artists_in_order(artists.clone(), sort, rev).unwrap().into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(art_ids(ArtistSort::Recent, false), ["ar2", "ar1", "ar3"]);
        assert_eq!(art_ids(ArtistSort::Recent, true), ["ar1", "ar2", "ar3"]);
        assert_eq!(art_ids(ArtistSort::Frequent, false), ["ar1", "ar2", "ar3"]);
        assert_eq!(art_ids(ArtistSort::ByName, true), ["ar3", "ar2", "ar1"]);

        // Playlists: ordered by playlist_played, cleared by history_clear.
        let playlists = vec![
            crate::Playlist { id: "p1".into(), name: "Alpha".into(), ..Default::default() },
            crate::Playlist { id: "p2".into(), name: "Beta".into(), ..Default::default() },
            crate::Playlist { id: "p3".into(), name: "Gamma".into(), ..Default::default() },
        ];
        {
            let c = core.db.lock();
            c.execute("INSERT INTO playlist_played(server, id, last_played_ms) VALUES(sid(), 'p2', 2000), (sid(), 'p1', 1000)", []).unwrap();
        }
        let pl_ids = |sort, rev| core.playlists_in_order(playlists.clone(), sort, rev).unwrap().into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(pl_ids(PlaylistSort::Recent, false), ["p2", "p1", "p3"]);
        assert_eq!(pl_ids(PlaylistSort::Recent, true), ["p1", "p2", "p3"]);
        assert_eq!(pl_ids(PlaylistSort::ByName, true), ["p3", "p2", "p1"]);

        core.history_clear().unwrap();
        assert_eq!(pl_ids(PlaylistSort::Recent, false), ["p1", "p2", "p3"], "cleared history falls back to name order");
    }
}
