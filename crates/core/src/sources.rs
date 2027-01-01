//! A group's members ([`crate::settings::SavedServer::members`]), browsed as one library. Each is the
//! client of its saved profile, over a core of its own: its provider, account, kept pages, favorite
//! marks, queued writes and rows stay that member's. The group's own core holds no music
//! ([`crate::providers`]' group provider): it keeps the queue, Home and what is heard. A list read asks
//! every member and merges their pages ([`nori_library::merged`]); an item's own reads, writes and
//! stream go to the member it came from, which its `source` names. An item that lost its source reaches
//! the group's own core, which has nothing to read or change: never another member.

mod edits;
pub use edits::PlaylistWrite;
pub(crate) use edits::Pending;

use std::sync::Arc;

use nori_library::merged::{album_order, merged, merged_found, ListMerge, OneItem, SourceKind, Sourced};

use crate::{ItemKey, Keyed};
use crate::cache_policy::{kept_as, records, Page, Read};
use crate::client::{Client, NetResult, Starrable};
use crate::providers::ResolveStream;
use crate::transport::NetError;
use crate::settings::SavedServer;
use crate::transport::Transport;
use crate::{Core, Genre, Starred};

/// The artists a source is asked for to find those of the same name: YouTube Music lists a channel
/// named as the query after a dozen others.
const ARTISTS_ASKED: i32 = 25;
/// How long a folder read ahead for a tree's arrows is taken as kept before its source is asked again
/// ([`Client::folder_ahead`]): a library's folders seldom change, and one opened is read anew.
const FOLDER_AHEAD_KEPT_MS: i64 = 24 * 60 * 60 * 1000;

/// Another source of the profile: its saved profile's id and client.
pub(crate) struct Source {
    pub(crate) id: String,
    pub(crate) client: Arc<Client>,
    pub(crate) playback_only: bool,
}

/// Tells a group that a member's server refuses its login, or that its provider wants an account to play,
/// and when neither is so any more.
struct MemberRules(std::sync::Weak<Core>);

impl crate::browse::RulesShown for MemberRules {
    fn rules(&self, _: crate::browse::ProfileRules) {
        let Some(group) = self.0.upgrade().filter(|g| g.is_group()) else { return };
        let (mut signed_out, mut needs_account) = (Vec::new(), Vec::new());
        for (_, member) in group.others() {
            let rules = member.core.rules();
            signed_out.extend(rules.signed_out);
            needs_account.extend(rules.needs_account);
        }
        group.set_rules(crate::browse::ProfileRules { signed_out, needs_account, ..group.rules() });
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Opens saved profile `source` as the next of this profile's other sources, over `transport`: a core
    /// of its own on the database at `db_path`, with the kinds this one opens; one open already is opened
    /// again in its place, as it is saved now. Its client.
    pub fn open_source(self: Arc<Self>, db_path: String, source: SavedServer, transport: Arc<dyn Transport>, covers: Arc<crate::covers::CoverNet>) -> nori_model::Result<Arc<Client>> {
        let queue = Arc::new(nori_queue::Session::new(self.session.settings.clone()));
        let core = Core::new(db_path, crate::settings::server_db_id(&source.id), queue)?;
        *core.kinds.write() = self.kinds.read().clone();
        core.configure_profile(source.clone())?;
        let client = Client::new(core, transport, covers);
        client.set_profile(crate::net_profile(&source));
        self.source_added(source.id, client.clone())?;
        Ok(client)
    }
}

impl Core {
    /// `client` is the profile's next other source, `id`: its songs' plays go to its rows, and the
    /// profile reads those rows with its own, its downloads among them, and its mixes draw from them
    /// where the source's rules have mixes.
    pub(crate) fn source_added(self: &Arc<Self>, id: String, client: Arc<Client>) -> crate::Result<()> {
        let again = self.sources.read().iter().any(|s| s.id == id);
        let playback_only = self.is_group() && self.session.settings.with_prefs(|p| {
            let Some(group) = p.servers.iter().find(|s| crate::settings::server_db_id(&s.id) == self.id) else { return false };
            let members = self.kinds.read().profile_roles(crate::settings::group_members(p.servers.clone(), group.clone()));
            crate::settings::playback_members(&members, group).contains(&id)
        }).unwrap_or(false);
        if !playback_only {
            let c = self.db.lock();
            crate::db::source_read(&c, &id, client.core.rules().mixes)?;
            if !again {
                self.downloads.source_added(&c, &id)?;
            }
        }
        self.session.db.source_opened(id.clone(), &client.core.session.db);
        client.core.watch_rules(Some(Arc::new(MemberRules(Arc::downgrade(self)))));
        let replaced = {
            let mut sources = self.sources.write();
            match sources.iter_mut().find(|s| s.id == id) {
                Some(open) => {
                    open.playback_only = playback_only;
                    let old = std::mem::replace(&mut open.client, client);
                    (!Arc::ptr_eq(&old.core, &open.client.core)).then_some(old)
                }
                None => {
                    sources.push(Source { id, client, playback_only });
                    None
                }
            }
        };
        // A queued press must not leave through a member's retired connection.
        if let Some(old) = replaced { old.core.clear_stars(); }
        self.members_ruled();
        Ok(())
    }

    /// A group's rules are its members' together, as they are now.
    pub(crate) fn members_ruled(&self) {
        if self.is_group() {
            let sources = self.others();
            self.session.report_skips(sources.iter().any(|(_, c)| c.core.provider().reports_skips()));
            let members = sources.into_iter().map(|(_, c)| c.core.rules()).collect();
            self.set_rules(crate::browse::group_rules(members));
        }
    }

    /// Whether this is a group's core, which holds no music of its own: every item is a member's. A LAN
    /// jam guest of a group's host is none: what it plays is its host's.
    pub(crate) fn is_group(&self) -> bool {
        self.kind() == crate::settings::ServerKind::Group && self.lan_jam.read().is_none()
    }

    /// What the profile's own source holds.
    pub(crate) fn holds(&self) -> SourceKind {
        self.provider().holds()
    }

    /// What `source` holds ([`Core::holds`]).
    fn holds_in(&self, source: &Option<String>) -> SourceKind {
        source.as_ref().and_then(|id| self.source(id)).map_or_else(|| self.holds(), |c| c.core.holds())
    }

    /// What may be done with an item of `source`: that source's rules; None for a source the profile does
    /// not have (any more).
    pub fn rules_of(&self, source: &Option<String>) -> Option<crate::browse::ProfileRules> {
        match source {
            None => Some(self.rules()),
            Some(id) => self.source(id).map(|c| c.core.rules()),
        }
    }

    /// The signed-in username of `source` (None: the profile's own); None when that source names no user.
    pub fn user_of(&self, source: &Option<String>) -> Option<String> {
        let user = |core: &Core| core.account.read().as_ref().map(|a| a.user.clone()).filter(|u| !u.is_empty());
        match source {
            None => user(self),
            Some(id) => self.source(id).and_then(|c| user(&c.core)),
        }
    }

    /// The client of other source `id`; None for one the profile does not have (any more).
    pub(crate) fn source(&self, id: &str) -> Option<Arc<Client>> {
        self.sources.read().iter().find(|s| s.id == id).map(|s| s.client.clone())
    }

    /// The member whose account a group's remote control speaks as to the account's other devices: its
    /// first with an account of its own. None for a profile that is no group, which speaks as itself.
    pub(crate) fn remote_member(&self) -> Option<(String, Arc<Client>)> {
        if !self.is_group() {
            return None;
        }
        self.others().into_iter().find(|(_, c)| c.core.account.read().is_some() && c.core.rules().remote)
    }

    /// The sources contributing to Home, browsing, search, mixes and library writes.
    pub(crate) fn others(&self) -> Vec<(String, Arc<Client>)> {
        self.sources.read().iter().filter(|s| !s.playback_only).map(|s| (s.id.clone(), s.client.clone())).collect()
    }

    /// Playback-only plugins are queried for a song, never scanned for their library.
    pub(crate) fn scan_sources(&self) -> Vec<(String, Arc<Client>)> {
        self.sources.read().iter().filter(|s| !s.playback_only || !matches!(s.client.core.kind(), crate::settings::ServerKind::Plugin { .. }))
            .map(|s| (s.id.clone(), s.client.clone())).collect()
    }

    /// Playback-only members keep their own index and transport, outside the merged library.
    pub(crate) fn all_sources(&self) -> Vec<(String, Arc<Client>)> {
        self.sources.read().iter().map(|s| (s.id.clone(), s.client.clone())).collect()
    }

    /// Whether opened source `id` is still the profile's: a group's member its saved profile names now.
    /// Before the settings are open nothing is saved to say otherwise.
    pub(crate) fn still_has(&self, id: &str) -> bool {
        if !self.is_group() {
            return true;
        }
        let saved = self.session.settings.with_prefs(|p| {
            let group = p.servers.iter().find(|s| crate::settings::server_db_id(&s.id) == self.id);
            group.is_some_and(|g| g.members.iter().any(|m| m == id)) && p.servers.iter().any(|s| s.id == id && !s.is_group())
        });
        saved.unwrap_or(true)
    }

    /// Only a named file can be shared. Read each path under its own lock, never two at once.
    fn shares_index(&self, members: &[(String, Arc<Client>)]) -> bool {
        let Some(path) = self.db.lock().path().filter(|p| !p.is_empty()).map(str::to_owned) else { return false };
        members.iter().all(|(id, c)| {
            // Snapshot owners must be checked on the same connection that reads their hits.
            *id != self.id && *id == c.core.id && !c.core.is_group() && !c.core.provider().snapshot_index() && c.core.db.lock().path() == Some(path.as_str())
        })
    }

    /// A group's offline search: each member that keeps an index searched for `query`, its hits naming
    /// it, as one result the way the members' server answers merge ([`merged_found`]).
    pub(crate) fn members_found(&self, query: String, limit: u32) -> crate::Result<crate::SearchResult> {
        let mut members = self.others();
        members.retain(|(_, c)| c.core.rules().indexed);
        let shared = if members.len() > 1 && self.shares_index(&members) {
            let ids: Vec<_> = members.iter().map(|(id, _)| id.as_str()).collect();
            crate::db::search_sources(&mut self.db.lock(), &ids, &query, limit)?
        } else {
            None
        };
        if let Some(hits) = shared {
            let mut found = Vec::with_capacity(members.len());
            for ((id, member), mut items) in members.into_iter().zip(hits) {
                // The group's connection already stamps indexed items and their covers.
                items.playlists = member.core.local_playlists(&query, limit);
                items.playlists.iter_mut().for_each(|p| p.of_source(&id));
                found.push(Sourced { kind: member.core.holds(), items });
            }
            return Ok(merged_found(found));
        }
        let mut found = Vec::new();
        for (id, member) in members {
            let Page::Found { v } = stamped(Page::Found { v: member.core.local_search(query.clone(), limit)? }, &id) else { continue };
            found.push(Sourced { kind: member.core.holds(), items: v });
        }
        Ok(merged_found(found))
    }

    /// A group made entirely of indexed libraries can count each matched song once even
    /// when a server is offline. Keep live answers for groups with an unindexed service.
    pub(crate) fn copies_cover_genres(&self) -> bool {
        self.copy_view().is_some() && self.others().iter().all(|(_, c)| c.core.rules().indexed)
    }

    pub(crate) fn has_indexed_song(&self) -> crate::Result<bool> {
        self.read_index(|c| Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE server=sid() AND kind=2)", [], |r| r.get(0))?))
    }

    /// Whether the profile or any of its other sources keeps an offline index that has not been filled yet.
    pub fn any_empty_index(&self) -> bool {
        let empty = |c: &Core| {
            let r = c.rules();
            r.indexed && !r.rescans && !c.has_indexed_song().unwrap_or(false)
        };
        (!self.is_group() && empty(self)) || self.scan_sources().into_iter().any(|(_, c)| empty(&c.core))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Whether the profile or any of its other sources rescans files on open and resume.
    pub fn any_rescans(&self) -> bool {
        (!self.is_group() && self.rules().rescans) || self.scan_sources().into_iter().any(|(_, c)| c.core.rules().rescans)
    }

    /// [`Core::starred`] for an item of `source`: that source's mark over its record. An item of a source
    /// the profile no longer has shows as its record says.
    pub fn starred_in(&self, source: Option<String>, kind: Starrable, id: &str, listed: bool) -> bool {
        match source {
            None => self.starred(kind, id, listed),
            Some(source) => self.source(&source).map_or(listed, |c| c.core.starred(kind, id, listed)),
        }
    }

    /// [`Core::starred_in`] for each of `items` of `kind`, at once: a list a client shows asks again
    /// whenever a star moves.
    pub fn seals(&self, kind: Starrable, items: Vec<crate::stars::SealAsk>) -> Vec<bool> {
        items.into_iter().map(|i| self.starred_in(i.key.source, kind, &i.key.id, i.record)).collect()
    }
}

/// Whether `read` lists the library, so it asks every source; the rest is one source's.
fn lists(read: &Read) -> bool {
    matches!(
        read,
        Read::AlbumList { .. }
            | Read::AlbumsByYear { .. }
            | Read::FavouriteAlbums { .. }
            | Read::ArtistIndex
            | Read::FolderIndex
            | Read::PlaylistList
            | Read::StarredItems
            | Read::GenreList
            | Read::RadioList
            | Read::Search { .. }
            | Read::SearchMore { .. }
            | Read::SongPage { .. }
            | Read::RandomSongs { .. }
            | Read::SongsByGenre { .. }
            | Read::Ping
    )
}

/// `page` as the profile shows it from `source`: the profile's own (None) as it is.
pub(crate) fn stamped_in(page: Page, source: Option<&str>) -> Page {
    match source {
        Some(id) => stamped(page, id),
        None => page,
    }
}

/// `page` as the profile shows it from other source `source`: each item is that source's
/// ([`Keyed::of_source`]).
pub(crate) fn stamped(mut page: Page, source: &str) -> Page {
    let (songs, albums, artists) = records(&mut page);
    songs.into_iter().for_each(|s| s.of_source(source));
    albums.into_iter().for_each(|a| a.of_source(source));
    artists.into_iter().for_each(|a| a.of_source(source));
    match &mut page {
        Page::Playlists { v } => v.iter_mut().for_each(|p| p.of_source(source)),
        Page::Found { v } => v.playlists.iter_mut().for_each(|p| p.of_source(source)),
        Page::Feed { v } => v.iter_mut().flat_map(|f| &mut f.playlists).for_each(|p| p.of_source(source)),
        Page::PlaylistPage { v } => {
            v.playlist.of_source(source);
            v.queue = crate::pages::PageQueue::new(crate::PageOrigin::of(crate::OriginKind::Playlist, v.playlist.id.as_str(), Some(source.into())));
        }
        Page::AlbumPage { v } => v.queue = crate::pages::PageQueue::new(crate::PageOrigin::of(crate::OriginKind::Album, v.album.id.as_str(), Some(source.into()))),
        Page::ArtistPage { v } => v.queue = crate::pages::PageQueue::new(crate::PageOrigin::of(crate::OriginKind::Artist, v.artist.id.as_str(), Some(source.into()))),
        Page::DirectoryPage { v } => v.folders.iter_mut().for_each(|f| f.of_source(source)),
        Page::Stations { v } => v.iter_mut().for_each(|s| {
            s.source = Some(source.to_string());
            let cover = s.cover_art.take().filter(|c| !c.is_empty());
            s.cover_art = cover.map(|id| crate::ItemKey { source: Some(source.to_string()), id }.text().into_owned());
        }),
        _ => {}
    }
    page
}

/// The sources' pages of one list read as one page; None when none came. Artists are sorted by name,
/// the rest keep each source's order, the profile's own first. Album lists read a page at a time are
/// [`Client::albums_merged`]'s.
fn merged_pages(read: &Read, pages: Vec<Sourced<Page>>) -> Option<Page> {
    fn each<T>(pages: Vec<Sourced<Page>>, take: impl Fn(Page) -> Vec<T>) -> Vec<Sourced<Vec<T>>> {
        pages.into_iter().map(|p| Sourced { kind: p.kind, items: take(p.items) }).collect()
    }
    let first = pages.first()?;
    Some(match &first.items {
        Page::Albums { .. } => Page::Albums { v: merged(each(pages, Page::albums)) },
        Page::Artists { .. } => {
            // Each source's folder tree is its own: same-named roots from two sources stay distinct.
            let mut v = if matches!(read, Read::FolderIndex) {
                pages.into_iter().flat_map(|p| if let Page::Artists { v } = p.items { v } else { Vec::new() }).collect()
            } else {
                merged(each(pages, |p| if let Page::Artists { v } = p { v } else { Vec::new() }))
            };
            v.sort_by(|a, b| crate::db::natural_cmp(&a.name, &b.name));
            Page::Artists { v }
        }
        Page::Songs { .. } => Page::Songs { v: merged(each(pages, Page::songs)) },
        Page::Playlists { .. } => Page::Playlists { v: pages.into_iter().flat_map(|p| if let Page::Playlists { v } = p.items { v } else { Vec::new() }).collect() },
        Page::Stations { .. } => Page::Stations { v: pages.into_iter().flat_map(|p| if let Page::Stations { v } = p.items { v } else { Vec::new() }).collect() },
        Page::StarredPage { .. } => {
            let (mut artists, mut albums, mut songs, mut playlists) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for Sourced { kind, items } in pages {
                let Page::StarredPage { v } = items else { continue };
                artists.push(Sourced { kind, items: v.artists });
                albums.push(Sourced { kind, items: v.albums });
                songs.push(Sourced { kind, items: v.songs });
                playlists.push(Sourced { kind, items: v.playlists });
            }
            Page::StarredPage { v: Starred::new(merged(artists), merged(albums), merged(songs)).with_playlists(merged(playlists)) }
        }
        Page::Genres { .. } => {
            let mut v: Vec<Genre> = Vec::new();
            for g in pages.into_iter().flat_map(|p| if let Page::Genres { v } = p.items { v } else { Vec::new() }) {
                match v.iter_mut().find(|k| k.name.eq_ignore_ascii_case(&g.name)) {
                    Some(k) => (k.song_count, k.album_count) = (k.song_count + g.song_count, k.album_count + g.album_count),
                    None => v.push(g),
                }
            }
            Page::Genres { v }
        }
        Page::Found { .. } => Page::Found { v: merged_found(pages.into_iter().filter_map(|p| if let Page::Found { v } = p.items { Some(Sourced { kind: p.kind, items: v }) } else { None }).collect()) },
        _ => return pages.into_iter().next().map(|p| p.items),
    })
}

/// Of an artist of a group: in each source searched, the ids of the artists that are the same one.
pub(crate) type ArtistTwins = Vec<(Option<String>, Vec<String>)>;
/// Their pages, by source, in the profile's order.
type Twins = (Option<String>, Vec<Sourced<crate::ArtistDetail>>);

/// `opened`, an artist's page of `source` (which holds `kind`), and `twins`' as one page, in the profile's
/// order of sources; `opened` as it is when there are none.
fn one_artist(opened: &crate::ArtistDetail, source: &Option<String>, kind: SourceKind, twins: &[Twins]) -> crate::ArtistDetail {
    if twins.iter().all(|(_, pages)| pages.is_empty()) {
        return opened.clone();
    }
    let own = || std::iter::once((kind, opened));
    let here = twins.iter().position(|(at, _)| at == source);
    let mut parts: Vec<(SourceKind, &crate::ArtistDetail)> = if here.is_none() { own().collect() } else { Vec::new() };
    for (at, (_, pages)) in twins.iter().enumerate() {
        parts.extend(own().filter(|_| here == Some(at)));
        parts.extend(pages.iter().map(|p| (p.kind, &p.items)));
    }
    let albums = merged(parts.iter().map(|(kind, d)| Sourced { kind: *kind, items: d.albums.clone() }).collect());
    let songs = merged(parts.iter().map(|(kind, d)| Sourced { kind: *kind, items: d.songs.clone() }).collect());
    crate::ArtistDetail { filling: opened.filling, ..crate::ArtistDetail::new(opened.artist.clone(), albums, songs) }
}

/// `read` as a list of albums read a page at a time: its first page, the page asked, and its size.
fn album_pages(read: &Read) -> Option<(Read, usize, usize)> {
    let at = |offset: i32, size: i32| (offset.max(0) as usize, size.max(0) as usize);
    match read.clone() {
        Read::AlbumList { kind, size, offset, genre } => Some((Read::AlbumList { kind, size, offset: 0, genre }, at(offset, size).0, at(offset, size).1)),
        Read::AlbumsByYear { from, to, size, offset } => Some((Read::AlbumsByYear { from, to, size, offset: 0 }, at(offset, size).0, at(offset, size).1)),
        _ => None,
    }
}

/// How a list of albums read across the sources is ordered ([`album_order`]); a year's albums by year.
fn list_order(read: &Read) -> Option<fn(&crate::Album, &crate::Album) -> std::cmp::Ordering> {
    match read {
        Read::AlbumList { kind, .. } => album_order(*kind),
        _ => album_order(crate::browse::AlbumSort::ByYear),
    }
}

/// `first`, a list's first page, read from `offset`.
fn from_offset(first: &Read, offset: u32) -> Read {
    match first.clone() {
        Read::AlbumList { kind, size, genre, .. } => Read::AlbumList { kind, size, offset: offset as i32, genre },
        Read::AlbumsByYear { from, to, size, .. } => Read::AlbumsByYear { from, to, size, offset: offset as i32 },
        other => other,
    }
}

/// How long a list goes on without a source that failed before it is asked again, ms.
const FAILED_REST_MS: i64 = if cfg!(test) { 0 } else { 30_000 };

/// How long a search waits for all of a group's sources before what the others found shows.
pub(crate) const LATE: nori_time::Duration = nori_time::Duration::from_millis(if cfg!(test) { 50 } else { 1_500 });

/// How long a screen that shows nothing meanwhile waits for a list that is kept (a car's).
const SOON: nori_time::Duration = nori_time::Duration::from_millis(if cfg!(test) { 50 } else { 2_000 });

/// Ends `wait` from when it is first waited for: on a thread of its own, where there is no loop to ask.
pub(crate) async fn after(wait: nori_time::Duration) {
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    nori_tasks::Tasks::sleep(&nori_tasks::Local, wait).await;
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    if let Ok(tasks) = nori_tasks::Native::new("nori-wait") {
        nori_tasks::Tasks::sleep(&tasks, wait).await;
    }
}

impl Client {
    /// Avoid fetching and merging every member's genres when the index already knows
    /// which songs belong in the group. Fall back to the providers on a read error.
    fn indexed_genres(&self, read: &Read) -> Option<Page> {
        if !matches!(read, Read::GenreList) || !self.core.copies_cover_genres() {
            return None;
        }
        let rows = self.core.indexed_song_rows();
        crate::providers::local::reads::genres(&self.core.db.lock(), &rows).ok().map(|v| Page::Genres { v })
    }

    /// The sources' pages of one list read as one page ([`merged_pages`]); the playlists of nori's own
    /// first among the playlists.
    fn merged_page(&self, read: &Read, pages: Vec<Sourced<Page>>) -> Option<Page> {
        match merged_pages(read, pages)? {
            Page::Playlists { v } => Some(Page::Playlists { v: self.core.mixed_playlists().unwrap_or_default().into_iter().chain(v).collect() }),
            page => Some(page),
        }
    }

    /// An album moving across a page boundary can make even a fresh next page skip it.
    /// Mark that page stale on disk and in memory so reopening the grid cannot restore it.
    pub(crate) fn stale_album_page(&self, read: &Read, offset: u32) -> NetResult<()> {
        self.invalidate_album_page(&from_offset(read, offset))
    }

    /// Revalidate expired pages before consuming their offsets.
    async fn album_list_page(&self, first: &Read, from: u32, size: u32) -> NetResult<Option<Page>> {
        let read = from_offset(first, from);
        if let Some(page) = self.listed_by_index(&read)? {
            return Ok(Some(page));
        }
        let stored = self.read_stored(read.clone())?;
        if stored.fresh {
            return Ok(stored.page);
        }
        let answer = match self.read_stale(read, stored.digest).await {
            // Out of reach, the page kept of it stands.
            Err(e) if stored.page.is_some() && e.unserved() => None,
            answer => answer?,
        };
        if let (Some(Page::Albums { v: old }), Some(Page::Albums { v: new })) = (&stored.page, &answer) {
            if old.iter().map(|a| &a.id).ne(new.iter().map(|a| &a.id)) {
                self.stale_album_page(first, from.saturating_add(size))?;
            }
        }
        Ok(answer.or(stored.page))
    }

    /// A page of a list of albums across the sources ([`ListMerge`]): each source read on from where the
    /// list's earlier pages left it, in the list's order. The first page starts the list anew. A source
    /// that fails is left out, and asked again for a page a while later. The page comes with why it is short of
    /// what that source holds, if it is.
    /// Boxed: a source's read may come back here.
    fn albums_merged(&self, first: Read, offset: usize, size: usize, others: Vec<(String, Arc<Client>)>) -> futures_util::future::BoxFuture<'_, NetResult<(Vec<crate::Album>, Option<NetError>)>> {
        Box::pin(self.albums_merged_now(first, offset, size, others))
    }

    async fn albums_merged_now(&self, first: Read, offset: usize, size: usize, others: Vec<(String, Arc<Client>)>) -> NetResult<(Vec<crate::Album>, Option<NetError>)> {
        let key = kept_as(&first).map(|(k, _)| k).unwrap_or_default();
        let order = list_order(&first);
        let lanes: Vec<(Option<&str>, &Client)> = std::iter::once((None, self)).chain(others.iter().map(|(id, c)| (Some(id.as_str()), &**c))).collect();
        let kept = if offset == 0 { None } else { self.core.album_lists.lock().remove(&key) };
        // A list starts with every source's first page: asked together.
        let mut firsts = match offset {
            0 => futures_util::future::join_all(lanes.iter().map(|(_, c)| c.album_list_page(&first, 0, size as u32))).await.into_iter().map(Some).collect(),
            _ => Vec::new(),
        };
        let mut list = kept.unwrap_or_else(|| ListMerge::new(lanes.iter().map(|(_, c)| c.core.holds()).collect(), order));
        // One that is down is not waited for at every page.
        list.again(crate::db::now_ms() - FAILED_REST_MS);
        let mut failed = None;
        while let Some((at, from)) = list.wants(offset + size) {
            let (id, c) = lanes[at];
            let asked = if from == 0 { firsts.get_mut(at).and_then(Option::take) } else { None };
            let answer = match asked {
                Some(answer) => answer,
                None => c.album_list_page(&first, from, size as u32).await,
            };
            match answer {
                Ok(page) => list.got(at, page.map(|p| stamped_in(p, id)).map(Page::albums).unwrap_or_default(), size as u32),
                Err(e) => {
                    failed = Some(e);
                    list.failed(at, crate::db::now_ms());
                }
            }
        }
        let page = list.page(offset, size);
        let short = page.len() < size && list.away();
        self.core.album_lists.lock().insert(key, list);
        // One that failed a page ago rests still, and is why this one is short.
        let why = short.then(|| failed.unwrap_or(NetError::Transport { kind: crate::transport::FailureKind::Connect, detail: None }));
        Ok((page, why))
    }

    /// What the source `id` holds (None: this one), of `others`.
    fn kind_of(&self, id: Option<&str>, others: &[(String, Arc<Client>)]) -> SourceKind {
        others.iter().find(|(o, _)| Some(o.as_str()) == id).map_or_else(|| self.core.holds(), |(_, c)| c.core.holds())
    }

    /// The first page of a list of albums as the sources' kept ones make it, to show while those out of date
    /// are read again; None while every source's is fresh (the list itself is as quick), or none is kept.
    fn albums_kept(&self, first: &Read, size: usize, others: &[(String, Arc<Client>)]) -> NetResult<Option<Vec<crate::Album>>> {
        let lanes: Vec<(Option<&str>, &Client)> = std::iter::once((None, self)).chain(others.iter().map(|(id, c)| (Some(id.as_str()), &**c))).collect();
        let mut list = ListMerge::new(lanes.iter().map(|(_, c)| c.core.holds()).collect(), list_order(first));
        let mut waits = false;
        for (at, (id, c)) in lanes.into_iter().enumerate() {
            let page = match c.listed_by_index(first)? {
                Some(page) => Some(page),
                None => {
                    let stored = c.read_stored(first.clone())?;
                    waits |= !stored.fresh;
                    stored.page
                }
            };
            // One page of it is all there is here.
            list.got(at, page.map(|p| stamped_in(p, id)).map(Page::albums).unwrap_or_default(), u32::MAX);
        }
        if !waits {
            return Ok(None);
        }
        while list.wants(size).is_some() {}
        Ok(Some(list.page(0, size)).filter(|v| !v.is_empty()))
    }

    /// [`Client::read_each`] over every source of a list read: the pages kept, merged, then the merged
    /// pages once a source answered anew. An error only when no source has anything to show, or an album
    /// list would seem to end where a source that is away goes on.
    pub(crate) async fn read_each_merged(&self, read: Read, others: Vec<(String, Arc<Client>)>, mut each: impl FnMut(Page)) -> NetResult<()> {
        if let Some(page) = self.indexed_genres(&read) {
            each(page);
            return Ok(());
        }
        if let Some((first, offset, size)) = album_pages(&read) {
            let kept = if offset == 0 { self.albums_kept(&first, size, &others)? } else { None };
            if let Some(v) = kept.clone() {
                each(Page::Albums { v });
            }
            let (v, short) = self.albums_merged(first, offset, size, others).await?;
            if let Some(e) = short {
                // What the others hold shows, and is all a shelf is; a longer list asks for the page again.
                let some = !v.is_empty();
                if some && kept.as_ref().is_none_or(|k| *k != v && k.len() <= v.len()) {
                    each(Page::Albums { v });
                }
                let shelf = offset == 0 && size < nori_library::browse::ALBUM_PAGE as usize;
                return if shelf && some { Ok(()) } else { Err(e) };
            }
            if kept.as_ref() != Some(&v) {
                each(Page::Albums { v });
            }
            return Ok(());
        }
        let mut latest: Vec<Option<Sourced<Page>>> = Vec::new();
        let own = self.screen_stored(&read)?;
        // Each source's page as kept: its digest, and whether it is fresh.
        let mut kept = vec![(own.digest, own.fresh)];
        latest.push(own.page.map(|p| Sourced { kind: self.core.holds(), items: p }));
        for (id, c) in &others {
            let stored = c.screen_stored(&read)?;
            kept.push((stored.digest, stored.fresh));
            latest.push(stored.page.map(|p| Sourced { kind: c.core.holds(), items: stamped(p, id) }));
        }
        // Only a preview needs to keep the member pages for a later answer.
        let finish = |latest: Vec<Option<Sourced<Page>>>| self.merged_page(&read, latest.into_iter().flatten().collect());
        if kept.iter().all(|(_, fresh)| *fresh) {
            finish(latest).into_iter().for_each(each);
            return Ok(());
        }
        let shown = |latest: &[Option<Sourced<Page>>]| self.merged_page(&read, latest.iter().flatten().map(|p| Sourced { kind: p.kind, items: p.items.clone() }).collect());
        let had = latest.iter().any(Option::is_some);
        if let Some(p) = shown(&latest) {
            each(p);
        }
        let mut changed = false;
        let mut failed = None;
        let sources = std::iter::once((None, self)).chain(others.iter().map(|(id, c)| (Some(id.as_str()), &**c)));
        // Those whose page is not fresh, asked together: the wait is the slowest source's, not all of theirs.
        let mut asks: futures_util::stream::FuturesUnordered<_> = sources
            .enumerate()
            .filter(|(at, _)| !kept[*at].1)
            .map(|(at, (id, c))| {
                let ask = c.read_stale(read.clone(), kept[at].0);
                async move { (at, id, c, ask.await) }
            })
            .collect();
        while let Some((at, id, c, answer)) = futures_util::StreamExt::next(&mut asks).await {
            match answer {
                Ok(Some(mut p)) => {
                    c.preview_edits(&mut p);
                    latest[at] = Some(Sourced { kind: c.core.holds(), items: match id { Some(id) => stamped(p, id), None => p } });
                    changed = true;
                    // With nothing to look at yet, what came so far shows; a page that stands changes once.
                    if !had && !asks.is_empty() {
                        shown(&latest).into_iter().for_each(&mut each);
                    }
                }
                Ok(None) => {}
                Err(e) => failed = Some(e),
            }
        }
        match (changed, failed) {
            (true, _) => finish(latest).into_iter().for_each(each),
            (false, Some(e)) if latest.iter().all(Option::is_none) => return Err(e),
            _ => {}
        }
        Ok(())
    }

    /// [`Client::read_now`] over every source of a list read, merged; an error only when every source
    /// failed.
    ///
    /// `late` gets what the sources that answered make together, once, when one is still out after
    /// [`LATE`]: one that is down keeps the others' answers from no one.
    pub(crate) async fn read_now_merged(&self, read: Read, others: Vec<(String, Arc<Client>)>, mut preview: Option<(impl FnMut(Page), impl FnMut(Page))>) -> NetResult<Page> {
        use futures_util::{future::{select, Either}, FutureExt, StreamExt};
        if let Some(page) = self.indexed_genres(&read) {
            return Ok(page);
        }
        if let Some((first, offset, size)) = album_pages(&read) {
            return match self.albums_merged(first, offset, size, others).await? {
                (v, Some(e)) if v.is_empty() => Err(e),
                (v, _) => Ok(Page::Albums { v }),
            };
        }
        let sources = std::iter::once((None, self)).chain(others.iter().map(|(id, c)| (Some(id.as_str()), &**c)));
        let answered = &parking_lot::Mutex::new(std::collections::BTreeMap::new());
        let answers;
        if let Some((show, late)) = &mut preview {
            // Search every member together. Parts arrive in network order, but join_all
            // keeps the profile order for deduplication and ranking.
            let mut previews = futures_util::stream::SelectAll::new();
            let mut reads = Vec::new();
            for (at, (id, c)) in sources.enumerate() {
                let (parts, came) = futures_channel::mpsc::unbounded();
                previews.push(came.map(move |page| (id, c, page)));
                let read = read.clone();
                let grouped = !others.is_empty();
                reads.push(async move {
                    let answer = c.read_now_parts(read, Some(parts.clone())).await;
                    if let (true, Ok(page)) = (grouped, &answer) {
                        answered.lock().insert(at, (id, page.clone()));
                        let _ = parts.unbounded_send(page.clone());
                    }
                    (id, c, answer)
                });
            }
            let mut whole = std::pin::pin!(futures_util::future::join_all(reads));
            let mut waited = std::pin::pin!(async { if others.is_empty() { std::future::pending().await } else { after(LATE).await } }.fuse());
            answers = loop {
                let next = select(previews.next(), waited.as_mut());
                match select(whole.as_mut(), next).await {
                    Either::Left((answers, _)) => break answers,
                    Either::Right((Either::Left((None, _)), _)) => break whole.await,
                    Either::Right((Either::Left((Some((id, c, part)), _)), _)) => show(stamped_in(c.overlaid(&read, part), id)),
                    Either::Right((Either::Right(_), _)) => {
                        // In the profile's order, as the whole answer will be.
                        let came = answered.lock().values().map(|(id, p)| Sourced { kind: self.kind_of(*id, &others), items: stamped_in(p.clone(), *id) }).collect();
                        if let Some(page) = self.merged_page(&read, came) {
                            late(page);
                        }
                    }
                }
            };
        } else {
            answers = futures_util::future::join_all(sources.map(|(id, c)| {
                let ask = c.read_now_own(read.clone());
                async move { (id, c, ask.await) }
            }))
            .await;
        }
        let mut pages = Vec::new();
        let mut failed = None;
        for (id, c, answer) in answers {
            if others.is_empty() {
                return answer;
            }
            match answer {
                Ok(p) => pages.push(Sourced { kind: c.core.holds(), items: stamped_in(p, id) }),
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        match (self.merged_page(&read, pages), failed) {
            (Some(p), _) => Ok(p),
            (None, Some(e)) => Err(e),
            (None, None) => crate::cache_policy::empty(&read),
        }
    }

    /// What this device keeps of `read`: of a list read, every source's kept page merged.
    pub(crate) fn read_kept(&self, read: Read) -> NetResult<Option<Page>> {
        if let Some(page) = self.indexed_genres(&read) {
            return Ok(Some(page));
        }
        let others = self.others_for(&read);
        let own = self.read_stored(read.clone())?.page;
        if others.is_empty() {
            return Ok(own);
        }
        let mut pages = vec![own.map(|p| Sourced { kind: self.core.holds(), items: p })];
        for (id, c) in &others {
            pages.push(c.read_stored(read.clone())?.page.map(|p| Sourced { kind: c.core.holds(), items: stamped(p, id) }));
        }
        if let Some((_, _, size)) = album_pages(&read) {
            let order = list_order(&read);
            let kinds = std::iter::once(self.core.holds()).chain(others.iter().map(|(_, c)| c.core.holds())).collect();
            let mut list = ListMerge::new(kinds, order);
            // Each source's kept page is all it has to give.
            for (at, p) in pages.into_iter().enumerate() {
                list.got(at, p.map(|p| p.items.albums()).unwrap_or_default(), u32::MAX);
            }
            list.wants(size);
            return Ok(Some(Page::Albums { v: list.page(0, size) }));
        }
        Ok(self.merged_page(&read, pages.into_iter().flatten().collect()))
    }

    /// [`Client::read_refreshed`] of a list read across the sources: the merged page once a source
    /// answered; None when none could be reached while one is kept.
    pub(crate) async fn read_refreshed_merged(&self, read: Read) -> NetResult<Option<Page>> {
        let mut kept = self.read_kept(read.clone())?.is_some() && album_pages(&read).is_none();
        let mut latest = None;
        // The merged pages kept come first, and nothing after them when no source has news.
        let answer = self.read_each(read.clone(), |p| if !std::mem::take(&mut kept) { latest = Some(p) }).await;
        match answer {
            Err(e) if self.read_kept(read)?.is_none() => Err(e),
            _ => Ok(latest),
        }
    }

    /// [`Client::cached_or_fetched`] of a list read across the sources: their kept pages merged, each
    /// source asked whose kept page is not fresh.
    pub(crate) async fn cached_or_fetched_merged(&self, read: Read) -> NetResult<Option<Page>> {
        if self.others_for(&read).is_empty() {
            return self.cached_or_fetched(read).await;
        }
        let mut latest = None;
        match self.read_each(read, |p| latest = Some(p)).await {
            Err(e) if latest.is_none() => Err(e),
            // What the sources in reach hold of it.
            _ => Ok(latest),
        }
    }

    /// [`Client::cached_or_fetched_merged`] that waits for a slow answer no longer than `SOON` where a whole
    /// page can stand in for it. The read goes on then, so the next one has its answer. Without such a page
    /// it is waited for: what came so far would play as all there is.
    pub(crate) async fn read_soon(&self, read: Read) -> NetResult<Option<Page>> {
        use futures_util::future::{select, Either};
        use nori_tasks::Tasks;
        let (Some(whole), Some(me)) = (self.stand_in(&read)?, self.me.upgrade()) else {
            // Out of the source's reach, what the offline index holds of it is all there is.
            return match self.cached_or_fetched_merged(read.clone()).await {
                Err(e) if e.unserved() => self.indexed_page(&read)?.map(Some).ok_or(e),
                answer => answer,
            };
        };
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        let tasks = nori_tasks::Local;
        // Its thread ends with the read.
        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
        let Ok(tasks) = nori_tasks::Native::new("nori-soon") else { return Ok(Some(whole)) };
        let (answered, answer) = futures_channel::oneshot::channel();
        tasks.spawn(Box::pin(async move {
            let _ = answered.send(me.cached_or_fetched_merged(read).await);
        }));
        match select(answer, tasks.sleep(SOON)).await {
            Either::Left((Ok(Err(e)), _)) if !e.unserved() => Err(e),
            Either::Left((Ok(Ok(Some(answer))), _)) => Ok(Some(answer)),
            _ => Ok(Some(whole)),
        }
    }

    /// The whole page that can stand in for `read`'s answer: every source's as kept, or what the offline
    /// index holds whole.
    fn stand_in(&self, read: &Read) -> NetResult<Option<Page>> {
        let others = self.others_for(read);
        for (_, c) in &others {
            if c.read_stored(read.clone())?.page.is_none() {
                return Ok(None);
            }
        }
        if !self.core.is_group() {
            match self.read_stored(read.clone())?.page {
                Some(page) if others.is_empty() => return Ok(Some(page)),
                Some(_) => {}
                None if others.is_empty() => return Ok(self.page_ahead(read)?.filter(|p| !matches!(p, Page::ArtistPage { v } if v.filling))),
                None => return Ok(None),
            }
        }
        self.read_kept(read.clone())
    }

    /// The profile's sources whose rules have a Home of their own (a service's feed), its own first (not
    /// a group's, which has none), each with the source it is.
    pub fn home_feeds(self: &Arc<Self>) -> Vec<(Option<String>, Arc<Client>)> {
        let own = std::iter::once((None, self.clone())).filter(|_| !self.core.is_group());
        own.chain(self.core.others().into_iter().map(|(id, c)| (Some(id), c))).filter(|(_, c)| c.core.rules().feed).collect()
    }

    /// The profile's sources with a Home of their own, its own first (not a group's, which has none);
    /// `others` are its other sources.
    fn with_feed<'a>(&'a self, others: &'a [(String, Arc<Client>)]) -> impl Iterator<Item = (Option<&'a str>, &'a Client)> {
        let own = std::iter::once((None, self)).filter(|(_, c)| !c.core.is_group() && c.core.rules().feed);
        own.chain(others.iter().filter(|(_, c)| c.core.rules().feed).map(|(id, c)| (Some(id.as_str()), &**c)))
    }

    /// The sources' own Homes, one after another, each as kept while fresh, else asked; None when none has
    /// one to show. An error only when none came and a source failed.
    pub(crate) async fn home_feed(&self) -> NetResult<Option<Vec<crate::FeedShelf>>> {
        let (mut feed, mut failed) = (None, None);
        let others = self.core.others();
        let asks = self.with_feed(&others).map(|(id, c)| async move { c.cached_or_fetched(Read::HomeFeed).await.map(|p| p.map(|p| stamped_in(p, id))) });
        for answer in futures_util::future::join_all(asks).await {
            match answer {
                Ok(Some(Page::Feed { v })) => feed.get_or_insert_with(Vec::new).extend(v),
                Ok(_) => {}
                Err(e) => failed = Some(e),
            }
        }
        match (feed, failed) {
            (None, Some(e)) => Err(e),
            (feed, _) => Ok(feed),
        }
    }

    /// A group's members' changes their servers have not taken, together.
    pub(crate) fn members_unsent(&self) -> NetResult<crate::client::Unsent> {
        let mut all = crate::client::Unsent::default();
        for (_, c) in self.core.others() {
            let u = c.unsent()?;
            (all.waiting, all.dropped) = (all.waiting + u.waiting, all.dropped + u.dropped);
        }
        Ok(all)
    }

    /// Each member of a group replays the changes it queued while its server could not be reached; the
    /// first failure once all were tried.
    /// Boxed: a member's flush is the same function as the group's.
    pub(crate) fn members_flushed(&self) -> futures_util::future::BoxFuture<'_, NetResult<()>> {
        Box::pin(async move {
            let mut failed = None;
            for (_, c) in self.core.others() {
                if let Err(e) = c.flush_writes().await {
                    failed.get_or_insert(e);
                }
            }
            failed.map_or(Ok(()), Err)
        })
    }

    /// The other sources a list read asks besides the profile's own; none for a profile of one source,
    /// or a read of one source's.
    pub(crate) fn others_for(&self, read: &Read) -> Vec<(String, Arc<Client>)> {
        if !lists(read) {
            return Vec::new();
        }
        self.core.others()
    }

    /// The client of the source an item of `source` comes from: this one for the profile's own; an error
    /// for a source the profile does not have (any more), and for an item of no source in a group, which
    /// has no music of its own: it lost its source, and no member is written to in its place.
    pub fn in_source(self: &Arc<Self>, source: &Option<String>) -> NetResult<Arc<Client>> {
        match source {
            None if self.core.is_group() => Err(crate::providers::nowhere("source for an item that names none")),
            None => Ok(self.clone()),
            Some(id) => self.core.source(id).ok_or_else(|| crate::providers::nowhere("such source")),
        }
    }

    /// `read` of item `key` asked of its source, each item of the page saying where it comes from.
    pub(crate) async fn first_in_source(&self, key: &ItemKey, read: Read) -> NetResult<Page> {
        match (self.other_source(key)?, &key.source) {
            (Some(c), Some(source)) => Ok(stamped(c.first(read).await?, source)),
            _ => self.first(read).await,
        }
    }

    /// Every source's resolver: each turns only its own addresses into URLs.
    pub(crate) fn resolvers(self: &Arc<Self>) -> Option<Arc<dyn ResolveStream>> {
        let own = self.core.provider().resolver(self);
        let all: Vec<Arc<dyn ResolveStream>> = own.into_iter().chain(self.core.all_sources().iter().filter_map(|(_, c)| c.core.provider().resolver(c))).collect();
        match all.len() {
            0 => None,
            1 => all.into_iter().next(),
            _ => Some(Arc::new(Resolvers(all))),
        }
    }

    /// The page of artist `id` of `source` as one artist across the profile's sources: its source's page
    /// as it comes, then, once the others answered, one page with the albums and songs of every artist of
    /// the same name ([`OneItem::same`]) in every source, its own included, as merged search shows them
    /// as one; an item two of them have shows once.
    ///
    /// Which artists those are is remembered while the profile is open: the next time the page starts as one,
    /// from what is kept of them, and no source is searched again.
    pub async fn read_each_artist(self: Arc<Self>, source: Option<String>, id: String, mut each: impl FnMut(Page)) -> NetResult<()> {
        let others = self.core.others();
        let key = crate::ItemKey { source: source.clone(), id: id.clone() };
        let known: ArtistTwins = self.core.artist_twins.lock().get(&key).cloned().unwrap_or_default();
        let twins_kept = self.twins_kept(&known);
        let mut opened = None;
        self.clone().read_each_in(source.clone(), Read::ArtistById { id }, |p| {
            let Page::ArtistPage { v } = p else { return each(p) };
            let page = one_artist(&v, &source, self.core.holds_in(&source), &twins_kept);
            opened = Some(v);
            each(Page::ArtistPage { v: page });
        })
        .await?;
        let Some(opened) = opened else { return Ok(()) };
        if others.is_empty() {
            return Ok(());
        }
        // All asked together: one slow source holds up no other's answer. One not searched yet is; one that
        // could not be is searched the next time.
        let (artist, source, known) = (&opened.artist, &source, &known);
        let sources = std::iter::once((None, self.clone())).filter(|_| !self.core.is_group()).chain(others.into_iter().map(|(id, c)| (Some(id), c)));
        let asked = futures_util::future::join_all(sources.map(|(at, c)| async move {
            let ids = match known.iter().find(|(source, _)| *source == at) {
                Some((_, ids)) => ids.clone(),
                None => match c.read_now_own(Read::Search { query: artist.name.clone(), songs: 0, albums: 0, artists: ARTISTS_ASKED }).await {
                    Ok(Page::Found { v }) => v.artists.into_iter().filter(|a| a.same(artist) && !(at == *source && a.id == artist.id)).map(|a| a.id).collect(),
                    _ => return None,
                },
            };
            let mut pages = Vec::new();
            for id in &ids {
                if let Ok(Some(Page::ArtistPage { v })) = c.cached_or_fetched(Read::ArtistById { id: id.clone() }).await.map(|p| p.map(|p| stamped_in(p, at.as_deref()))) {
                    pages.push(Sourced { kind: c.core.holds(), items: v });
                }
            }
            Some(((at.clone(), ids), (at, pages)))
        }))
        .await;
        let (found, twins): (ArtistTwins, Vec<_>) = asked.into_iter().flatten().unzip();
        self.core.artist_twins.lock().insert(key, found);
        let page = one_artist(&opened, source, self.core.holds_in(source), &twins);
        let shown = one_artist(&opened, source, self.core.holds_in(source), &twins_kept);
        let listed = |v: &crate::ArtistDetail| -> Vec<crate::ItemKey> { v.albums.iter().map(Keyed::key).chain(v.songs.iter().map(Keyed::key)).collect() };
        if listed(&page) != listed(&shown) {
            each(Page::ArtistPage { v: page });
        }
        Ok(())
    }

    /// What is kept of the artists remembered as one with the page's.
    fn twins_kept(&self, known: &ArtistTwins) -> Vec<Twins> {
        known
            .iter()
            .filter_map(|(at, ids)| {
                let other = match at {
                    Some(id) => Some(self.core.source(id)?),
                    None => None,
                };
                let c = other.as_deref().unwrap_or(self);
                let pages = ids.iter().filter_map(|id| match c.read_stored(Read::ArtistById { id: id.clone() }).ok()?.page.map(|p| stamped_in(p, at.as_deref()))? {
                    Page::ArtistPage { v } => Some(Sourced { kind: c.core.holds(), items: v }),
                    _ => None,
                });
                Some((at.clone(), pages.collect()))
            })
            .collect()
    }

    /// [`Client::read_each`] of an item's read in the source it comes from; its pages say that source. A
    /// list read naming no source is the whole profile's, every source asked.
    pub async fn read_each_in(self: Arc<Self>, source: Option<String>, read: Read, mut each: impl FnMut(Page)) -> NetResult<()> {
        match source {
            // What a public link plays is of no source.
            None if lists(&read) || matches!(&read, Read::PlaylistById { id } if nori_model::is_shared(id)) => self.read_each(read, each).await,
            None => self.in_source(&None)?.read_each(read, each).await,
            Some(id) => self.in_source(&Some(id.clone()))?.read_each_for(read, &self.core.session, Some(&id), |p| each(stamped(p, &id))).await,
        }
    }

    /// Folder `id` of `source`, read ahead so a tree knows which of its folders hold folders before they
    /// are opened ([`crate::Artist::holds_folders`]): as kept when kept within a day, without asking the
    /// source; else asked once, with what was kept standing in when the source can't be reached. None
    /// when neither has it.
    pub async fn folder_ahead(self: Arc<Self>, source: Option<String>, id: String) -> NetResult<Option<crate::Directory>> {
        let c = self.in_source(&source)?;
        let read = Read::FolderById { id };
        let stored = c.read_stored_within(read.clone(), FOLDER_AHEAD_KEPT_MS)?;
        let page = if stored.fresh { stored.page } else { c.read_stale(read, stored.digest).await?.or(stored.page) };
        Ok(match page.map(|p| match &source { Some(s) => stamped(p, s), None => p }) {
            Some(Page::DirectoryPage { v }) => Some(v),
            _ => None,
        })
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Whether Home has the library's rows: some source of the profile is not a service with a Home of its own.
    pub fn library_home(&self) -> bool {
        !self.core.rules().feed || self.core.others().iter().any(|(_, c)| !c.core.rules().feed)
    }

    /// Whether Home has "For you": some source of the profile has mixes.
    pub fn mixes_anywhere(&self) -> bool {
        self.core.rules().mixes || self.core.others().iter().any(|(_, c)| c.core.rules().mixes)
    }

    /// Only sources that offered choices on their regular feed contribute to this row.
    pub fn home_filters(&self) -> NetResult<Vec<crate::home::HomeFilter>> {
        let others = self.core.others();
        let mut filters = Vec::new();
        for (source, c) in self.with_feed(&others) {
            if let Some(h) = c.home_for_scope()?.as_ref() {
                filters.extend(h.filters.iter().map(|(id, label)| crate::home::HomeFilter {
                    source: source.map(str::to_owned), id: id.clone(), label: label.clone(),
                }));
            }
        }
        // Two services can offer the same mood with entirely different results.
        if filters.first().is_some_and(|first| filters.iter().any(|f| f.source != first.source)) {
            self.core.session.settings.with_prefs(|prefs| {
                for f in &mut filters {
                    let source = f.source.as_ref().unwrap_or(&prefs.active_server_id);
                    if let Some(server) = prefs.servers.iter().find(|s| s.id == *source) {
                        let name = crate::settings::server_label(server.name.clone(), server.url.clone());
                        if !name.is_empty() {
                            f.label = format!("{} · {name}", f.label);
                        }
                    }
                }
            });
        }
        Ok(filters)
    }

    /// A filtered view never replaces or merges with the regular Home cache.
    pub async fn filtered_home(self: Arc<Self>, filter: crate::home::HomeFilter) -> NetResult<Vec<crate::FeedShelf>> {
        let c = self.in_source(&filter.source)?;
        if !self.home_filters()?.contains(&filter) {
            return Err(crate::providers::nowhere("Home filter"));
        }
        let (page, _) = c.core.provider().home(&c, Some(filter.id.clone())).await?;
        let Page::Feed { v } = stamped_in(page, filter.source.as_deref()) else { return Err(crate::providers::nowhere("Home feed")) };
        if !self.home_filters()?.contains(&filter) || v.is_empty() {
            return Err(crate::providers::nowhere("filtered Home feed"));
        }
        Ok(v)
    }

    /// The sources' own Homes as kept, one after another, then the plugins' shelves; None when none is kept.
    /// Nothing is asked, of a source or a plugin.
    pub fn home_feed_kept(&self) -> NetResult<Option<Vec<crate::FeedShelf>>> {
        let mut feed: Option<Vec<crate::FeedShelf>> = None;
        let others = self.core.others();
        for (id, c) in self.with_feed(&others) {
            if let Some(Page::Feed { v }) = c.read_stored(Read::HomeFeed)?.page.map(|p| stamped_in(p, id)) {
                feed.get_or_insert_with(Vec::new).extend(v);
            }
        }
        let shelves = self.plugin_shelves_kept();
        if !shelves.is_empty() {
            feed.get_or_insert_with(Vec::new).extend(shelves);
        }
        Ok(feed)
    }

    /// The sources' own Homes and the plugins' shelves, each asked anew: `shown` gets all of the feed as kept,
    /// where anything is, so nothing kept since the client read it is missed, then again as soon as it is another.
    /// Over once every one of them answered; an error only when no source could be reached and none of theirs is
    /// kept.
    pub async fn home_feed_showing(self: Arc<Self>, shown: Arc<dyn FeedShown>) -> NetResult<()> {
        use futures_util::stream::{FuturesUnordered, StreamExt};
        let mut asks: FuturesUnordered<_> = self.plugin_shelf_asks().into_iter().collect();
        let last = parking_lot::Mutex::new(Vec::new());
        // A source's answer and a plugin's are kept before they are given here.
        let show = || -> NetResult<()> {
            let feed = self.home_feed_kept()?.unwrap_or_default();
            let mut last = last.lock();
            if *last != feed {
                last.clone_from(&feed);
                shown.show(feed);
            }
            Ok(())
        };
        show()?;
        let feeds = async {
            self.clone().home_feed_refreshed().await?;
            show()
        };
        let shelves = async {
            while asks.next().await.is_some() {
                show()?;
            }
            Ok(())
        };
        let (feeds, shelves) = futures_util::future::join(feeds, shelves).await;
        feeds.and(shelves)
    }
}

/// Told Home's feed as its parts come ([`Client::home_feed_showing`]).
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait FeedShown: Send + Sync {
    fn show(&self, feed: Vec<crate::FeedShelf>);
}

impl Client {
    /// The sources' own Homes, each asked anew: all of them once one changed; None when none did. An
    /// error only when none could be reached and none is kept. Without the plugins' shelves, which are asked
    /// beside it ([`Client::plugin_shelf_asks`]).
    pub async fn home_feed_refreshed(self: Arc<Self>) -> NetResult<Option<Vec<crate::FeedShelf>>> {
        let (mut changed, mut failed, mut all) = (false, None, Vec::new());
        let asks = self.home_feeds().into_iter().map(|(id, c)| async move {
            let answer = c.read_refreshed(Read::HomeFeed).await;
            (id, c, answer)
        });
        for (id, c, answer) in futures_util::future::join_all(asks).await {
            let fresh = match answer {
                Ok(page) => page,
                Err(e) => {
                    failed = Some(e);
                    None
                }
            };
            changed |= fresh.is_some();
            let page = match fresh {
                Some(p) => Some(p),
                None => c.read_stored(Read::HomeFeed)?.page,
            };
            if let Some(Page::Feed { v }) = page.map(|p| stamped_in(p, id.as_deref())) {
                all.extend(v);
            }
        }
        match (changed, failed) {
            (true, _) => Ok(Some(all)),
            (false, Some(e)) if all.is_empty() => Err(e),
            _ => Ok(None),
        }
    }
}

/// The source every one of `songs` comes from; None for songs of several sources, or none.
pub(crate) fn one_source(songs: &[crate::Song]) -> Option<Option<String>> {
    let first = &songs.first()?.source;
    songs.iter().all(|s| s.source == *first).then(|| first.clone())
}

/// Where a new playlist of some songs is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum NewPlaylist {
    /// In the songs' one source (None: the profile's own), as that source's playlist.
    InSource { source: Option<String> },
    /// As one of nori's own, on this device ([`Core::mixed_playlist_create`]).
    Mixed,
}

/// Where a playlist is kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistAt {
    /// In a source of the profile (None: its own).
    Source { source: Option<String> },
    /// On this device, as one of nori's own ([`crate::Playlist::mixed`]).
    Device,
}

/// Where `playlist` is kept.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_at(playlist: &crate::Playlist) -> PlaylistAt {
    if playlist.mixed { PlaylistAt::Device } else { PlaylistAt::Source { source: playlist.source.clone() } }
}

impl Client {
    /// [`Client::read_each`] of playlist `id`'s page where it is kept: nori's own from this device, a
    /// source's from that source; a playlist of nori's own that is gone is an error.
    pub async fn read_each_playlist(self: Arc<Self>, id: String, at: PlaylistAt, mut each: impl FnMut(Page)) -> NetResult<()> {
        let (mixed, source) = match &at {
            PlaylistAt::Source { source } => (false, source.clone()),
            PlaylistAt::Device => (true, None),
        };
        let imported = self.clone().playlist_imported(crate::Playlist { id: id.clone(), mixed, source, ..Default::default() });
        let mut each = move |mut page: Page| {
            if let Page::PlaylistPage { v } = &mut page {
                v.imported = imported;
            }
            each(page)
        };
        match at {
            PlaylistAt::Source { source } => self.read_each_in(source, Read::PlaylistById { id }, each).await,
            PlaylistAt::Device => {
                let page = self.core.mixed_playlist(id)?.ok_or_else(|| crate::providers::nowhere("such playlist"))?;
                each(Page::PlaylistPage { v: page });
                Ok(())
            }
        }
    }
}

/// The order for [`PlaylistChange::Edit`] and [`PlaylistChange::Move`]. A source takes its own
/// song IDs. On this device two sources can use the same ID, so keep the full [`ItemKey::text`].
pub fn playlist_row_ids<'a>(playlist: &crate::Playlist, songs: impl IntoIterator<Item = &'a crate::Song>) -> Vec<String> {
    songs.into_iter().map(|s| if playlist.mixed && s.source.is_some() { s.key().text().into_owned() } else { s.id.clone() }).collect()
}

/// A change to a playlist ([`Client::playlist_change`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistChange {
    /// These songs added at its end.
    Add { songs: Vec<crate::Song> },
    /// Row `index` of its songs ([`playlist_row_ids`]) moved or taken out.
    Edit { songs: Vec<String>, index: u32, edit: crate::menus::PlaylistEdit },
    /// Row `from` of its songs ([`playlist_row_ids`]) moved to `to`, as a drag does.
    Move { songs: Vec<String>, from: u32, to: u32 },
    /// The edited name and, when picked, a square PNG.
    Details { name: String, cover: Option<Vec<u8>> },
    Delete,
}

impl PlaylistChange {
    fn row(&self) -> Option<nori_remote::wire::PlaylistRow> {
        use nori_remote::wire::PlaylistRow;
        let (songs, from, to) = self.moved()?;
        Some(PlaylistRow { from, to, order: PlaylistRow::order(songs.iter().map(String::as_str)) })
    }

    /// The change of a row as it was meant, for a list that may be another by now.
    fn edit(&self) -> Option<(crate::providers::RowEdit, &[String])> {
        let (songs, from, to) = self.moved()?;
        Some((crate::providers::RowEdit::new(songs, from, to)?, songs))
    }

    /// The songs as they were shown, the row changed and the one it moves to, None when taken out.
    fn moved(&self) -> Option<(&[String], u32, Option<u32>)> {
        use crate::menus::PlaylistEdit;
        Some(match self {
            Self::Edit { songs, index, edit } => (songs.as_slice(), *index, match edit {
                PlaylistEdit::Remove => None,
                PlaylistEdit::MoveUp => Some(index.checked_sub(1)?),
                PlaylistEdit::MoveDown => Some(index.checked_add(1)?),
            }),
            Self::Move { songs, from, to } => (songs.as_slice(), *from, Some(*to)),
            _ => return None,
        })
    }
}

impl Client {
    /// Apply a local order check to both ends of a paired library.
    async fn edit_row(&self, id: &str, row: nori_remote::wire::PlaylistRow) -> NetResult<bool> {
        if self.core.owns_local_files() {
            self.edit_local_row(id, row)?;
        } else if self.core.paired_files() {
            let remote = self.core.remote.lock().upgrade().ok_or_else(|| crate::providers::nowhere("paired library"))?;
            let result = remote.paired_write(self, nori_remote::wire::HostWrite::Row { id: id.into(), row }).await;
            self.row_result(id, row, result)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// [`Client::playlist_row`] of a source that takes no edit later: made in the list as this device last
    /// knew it, which has the edits before this one. `shown` is the original order on screen.
    async fn kept_row(&self, id: &str, edit: crate::providers::RowEdit, shown: &[String]) -> NetResult<()> {
        use crate::client::Write;
        let account = self.core.account_revision.load(std::sync::atomic::Ordering::Relaxed);
        let _one = self.row_edits.lock().await;
        if account != self.core.account_revision.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(crate::transport::NetError::PlaylistChanged);
        }
        let kept = match self.read_stored(Read::PlaylistById { id: id.into() })?.page {
            Some(Page::PlaylistPage { v }) if !v.filling => v.songs.into_iter().map(|s| s.id).collect::<Vec<_>>(),
            _ => shown.to_vec(),
        };
        // A preceding preview may have been refused. Rebasing by occurrence could then
        // remove the first copy of a song when the user selected the second.
        if self.plugin_edits() && kept != shown { return Err(crate::transport::NetError::PlaylistChanged); }
        let Some((from, to)) = edit.within(&kept) else { return Ok(()) };
        let row = nori_remote::wire::PlaylistRow { from, to, order: nori_remote::wire::PlaylistRow::order(kept.iter().map(String::as_str)) };
        match self.core.provider().edit_playlist_row(self, id, &kept, from, to).await {
            Ok(true) => return self.row_result(id, row, Ok(())),
            Err(e) => return self.row_result(id, row, Err(e)),
            Ok(false) => {}
        }
        let write = match to {
            None => Write::RemoveFromPlaylist { id: id.into(), index: from as i32 },
            Some(to) => crate::menus::playlist_move_write(id.into(), kept, from, to).ok_or_else(|| crate::providers::nowhere("such row"))?,
        };
        self.write(write).await?;
        if let Some(key) = self.playlist_key(id) { self.core.playlist_updated(&key, false, Some(row))?; }
        Ok(())
    }

    pub(crate) fn edit_local_row(&self, id: &str, row: nori_remote::wire::PlaylistRow) -> NetResult<()> {
        self.row_result(id, row, crate::providers::local::edit_row(self, id, row))
    }

    fn row_result(&self, id: &str, row: nori_remote::wire::PlaylistRow, result: NetResult<()>) -> NetResult<()> {
        if result.is_err() {
            // A conflict or a lost acknowledgement both leave the current order unknown.
            if let Some(key) = self.playlist_key(id) { self.core.cache_stale(&key)?; }
            self.core.cache_stale("page:playlists")?;
        }
        result?;
        if let Some(key) = self.playlist_key(id) { self.core.playlist_updated(&key, false, Some(row))?; }
        Ok(self.core.cache_stale("page:playlists")?)
    }
}

/// What became of a change to a playlist.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistChanged {
    /// Made; `kept` is what it changed of a playlist kept downloaded (`Client::kept_playlist_written`).
    Done { kept: crate::transfers::KeptChange },
    /// Not made: the playlist does not take the songs.
    Refused { why: crate::menus::PlaylistRefusal },
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Where a new playlist of `songs` is kept: in their one source when its rules let the account make
    /// playlists (no songs: the profile's own, or a group's first member that makes playlists), else as
    /// nori's own in a group; None where it can be neither.
    pub fn new_playlist_in(&self, songs: Vec<crate::Song>) -> Option<NewPlaylist> {
        let first_member = || self.core.others().into_iter().find(|(_, c)| c.core.rules().playlists).map(|(id, _)| Some(id));
        let source = match songs.is_empty() {
            true if self.core.is_group() => first_member(),
            true => Some(None),
            false => one_source(&songs),
        };
        match source {
            Some(source) if self.core.rules_of(&source).is_some_and(|r| r.playlists) => Some(NewPlaylist::InSource { source }),
            _ if !self.core.others().is_empty() => Some(NewPlaylist::Mixed),
            _ => None,
        }
    }

    /// A new playlist named `name` of `songs`, those of a library ([`nori_model::song_starrable`]), kept where
    /// [`Client::new_playlist_in`] says.
    pub async fn playlist_create(self: Arc<Self>, name: String, mut songs: Vec<crate::Song>) -> NetResult<()> {
        songs.retain(|s| nori_model::song_starrable(&s.id));
        match self.new_playlist_in(songs.clone()) {
            Some(NewPlaylist::Mixed) => Ok(self.core.mixed_playlist_create(name, songs).map(drop)?),
            Some(NewPlaylist::InSource { source }) => self.in_source(&source)?.write(crate::client::Write::CreatePlaylist { name, song_ids: songs.into_iter().map(|s| s.id).collect() }).await,
            None => Err(crate::providers::nowhere("playlist")),
        }
    }

    /// A new radio station: on the profile's own server, or a group's first member that keeps stations.
    pub async fn station_create(self: Arc<Self>, name: String, stream_url: String) -> NetResult<()> {
        let radio = |c: &Client| c.core.rules().sections.contains(&crate::browse::LibrarySection::Radio);
        let keeper = if radio(&self) && !self.core.is_group() { Some(self.clone()) } else { self.core.others().into_iter().map(|(_, c)| c).find(|c| radio(c)) };
        let write = crate::client::Write::CreateRadio { name: name.trim().into(), stream_url: stream_url.trim().into() };
        keeper.ok_or_else(|| crate::providers::nowhere("station"))?.write(write).await
    }

    /// Deletes `station` from the source it is in.
    pub async fn station_delete(self: Arc<Self>, station: crate::RadioStation) -> NetResult<()> {
        self.in_source(&station.source)?.write(crate::client::Write::DeleteRadio { id: station.id }).await
    }

    /// Whether this playlist's source accepts a replacement cover.
    pub fn playlist_cover_allowed(self: Arc<Self>, playlist: crate::Playlist) -> bool {
        !playlist.mixed
            && self.playlist_editable_in(&playlist, &self.core.user_of(&playlist.source).unwrap_or_default())
            && self.in_source(&playlist.source).is_ok_and(|c| c.core.provider().takes_playlist_covers(&c))
    }

    /// Changes `playlist` where it is kept: nori's own on this device, a source's in that source, which
    /// takes only its own songs ([`crate::menus::playlist_refusal`]). A playlist kept downloaded follows.
    pub async fn playlist_change(self: Arc<Self>, playlist: crate::Playlist, change: PlaylistChange) -> NetResult<PlaylistChanged> {
        use crate::client::Write;
        if playlist.read_only == Some(true) {
            return Err(crate::transport::NetError::PlaylistReadOnly);
        }
        let id = playlist.id.clone();
        let mut change = change;
        if let PlaylistChange::Details { name, cover } = &mut change {
            *name = name.trim().to_owned();
            if name.is_empty() || (cover.is_some() && !self.clone().playlist_cover_allowed(playlist.clone())) {
                return Err(crate::transport::NetError::PlaylistReadOnly);
            }
            if let Some(png) = cover {
                let c = self.in_source(&playlist.source)?;
                c.core.provider().upload_playlist_cover(&c, &id, png).await?;
                if let Some(key) = c.playlist_key(&id) {
                    c.core.playlist_written(&key, false)?;
                }
                c.core.cache_stale("page:playlists")?;
            }
            if *name == playlist.name {
                return Ok(PlaylistChanged::Done { kept: Default::default() });
            }
        }
        if let PlaylistChange::Add { songs } = &mut change {
            songs.retain(|s| nori_model::song_starrable(&s.id));
            if let Some(why) = crate::menus::playlist_refusal(&playlist, songs) {
                return Ok(PlaylistChanged::Refused { why });
            }
        }
        if playlist.mixed {
            match change {
                PlaylistChange::Add { songs } => self.core.mixed_playlist_add(id, songs),
                PlaylistChange::Edit { .. } | PlaylistChange::Move { .. } => {
                    if let Some((songs, from, to)) = change.moved() {
                        if !self.core.mixed_playlist_row(&id, from, to, Some(songs))? {
                            return Err(crate::transport::NetError::PlaylistChanged);
                        }
                    }
                    Ok(())
                }
                PlaylistChange::Details { name, .. } => self.core.mixed_playlist_rename(id, name),
                PlaylistChange::Delete => self.core.mixed_playlist_delete(id),
            }?;
            return Ok(PlaylistChanged::Done { kept: Default::default() });
        }
        let c = self.in_source(&playlist.source)?;
        if let PlaylistChange::Add { songs } = &mut change {
            let account = c.core.account_revision.load(std::sync::atomic::Ordering::Relaxed);
            c.without_held(&id, songs).await;
            if account != c.core.account_revision.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(crate::transport::NetError::PlaylistChanged);
            }
            if songs.is_empty() {
                return Ok(PlaylistChanged::Done { kept: Default::default() });
            }
        }
        let local = c.core.kind() == crate::settings::ServerKind::Local;
        let row = if local { change.row() } else { None };
        // A provider with its own occurrence IDs needs the original order,
        // before playlist_move_write turns it into the requested new order.
        let edit = if local { None } else { change.edit() };
        let edited = match edit {
            Some((edit, shown)) if c.core.provider().queues_writes() => {
                c.playlist_row(&playlist.id, edit, shown).await?;
                true
            }
            Some((edit, shown)) => {
                c.kept_row(&playlist.id, edit, shown).await?;
                true
            }
            None => false,
        };
        let write = match change {
            PlaylistChange::Add { songs } => Write::AddToPlaylist { id, song_ids: songs.into_iter().map(|s| s.id).collect() },
            PlaylistChange::Edit { songs, index, edit } => match crate::menus::playlist_edit_write(id, songs, index, edit) {
                Some(w) => w,
                None => return Ok(PlaylistChanged::Done { kept: Default::default() }),
            },
            PlaylistChange::Move { songs, from, to } => match crate::menus::playlist_move_write(id, songs, from, to) {
                Some(w) => w,
                None => return Ok(PlaylistChanged::Done { kept: Default::default() }),
            },
            PlaylistChange::Details { name, .. } => Write::RenamePlaylist { id, name },
            PlaylistChange::Delete => Write::DeletePlaylist { id },
        };
        let applied = match row {
            Some(row) => c.edit_row(&playlist.id, row).await?,
            None => edited,
        };
        if !applied { c.write(write.clone()).await?; }
        if let Write::DeletePlaylist { id } = &write {
            // A queued delete forgets the import only on confirmation.
            if !c.core.provider().queues_writes() {
                crate::imported::forget(&c.core.db.lock(), false, id)?;
            }
        }
        // The write stands; a kept playlist not brought up to date now is at the next look.
        let kept = self.kept_written_in(playlist.source.as_deref().map(|m| (m, &*c)), write).await.unwrap_or_default();
        Ok(PlaylistChanged::Done { kept })
    }
}

impl Client {
    /// Takes `rows` out of `playlist`, whose songs were `songs`, the last row first. A Subsonic server gets
    /// three or more in one request ([`Client::playlist_rows_out`]).
    pub(crate) async fn playlist_rows_removed(self: Arc<Self>, playlist: crate::Playlist, mut songs: Vec<String>, rows: &[u32]) -> NetResult<()> {
        if rows.len() >= 3 && !playlist.mixed && playlist.read_only != Some(true) {
            let c = self.in_source(&playlist.source)?;
            if c.core.provider().subsonic_api() {
                let mut edits = Vec::with_capacity(rows.len());
                for &row in rows {
                    edits.extend(crate::providers::RowEdit::new(&songs, row, None));
                    songs.remove(row as usize);
                }
                c.playlist_rows_out(&playlist.id, edits).await?;
                let write = crate::client::Write::RemoveFromPlaylist { id: playlist.id, index: rows[0] as i32 };
                // As in [`Client::playlist_change`].
                let _ = self.kept_written_in(playlist.source.as_deref().map(|m| (m, &*c)), write).await;
                return Ok(());
            }
        }
        for &row in rows {
            let edit = PlaylistChange::Edit { songs: songs.clone(), index: row, edit: crate::menus::PlaylistEdit::Remove };
            self.clone().playlist_change(playlist.clone(), edit).await?;
            songs.remove(row as usize);
        }
        Ok(())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Stars or unstars an item of `source` in that source ([`Client::prepare_star`]); `marked` is told
    /// each time its marks move.
    pub async fn star_in(self: Arc<Self>, source: Option<String>, kind: Starrable, id: String, on: bool, marked: Arc<dyn crate::library::StarsShown>) -> NetResult<()> {
        self.prepare_star(source, kind, id, on, marked)?.send().await
    }

    /// Whether the profile may change `playlist`: nori's own always; a source's as
    /// [`crate::menus::playlist_editable`] says, signed in to that source as `user`, by its rules.
    pub fn playlist_editable_in(&self, playlist: &crate::Playlist, user: &str) -> bool {
        playlist.mixed || crate::menus::playlist_editable(playlist, user, self.core.rules_of(&playlist.source).is_some_and(|r| r.playlists))
    }

    /// [`Client::read_now`] of an item's read in the source it comes from (None: the profile's own), each
    /// item of the page saying where it comes from.
    pub async fn read_now_in(self: Arc<Self>, source: Option<String>, read: Read) -> NetResult<Page> {
        let page = self.in_source(&source)?.read_now(read).await?;
        Ok(stamped_in(page, source.as_deref()))
    }

    /// [`Client::read_cached`] of an item's read in the source it comes from (None: the profile's own).
    pub async fn read_cached_in(self: Arc<Self>, source: Option<String>, read: Read, shown: Arc<dyn crate::library::PageShown>) -> NetResult<()> {
        self.read_each_in(source, read, |p| shown.show(p)).await
    }

    /// What playing playlist `id` plays, from where it is kept, each song saying its source.
    pub async fn playlist_songs_at(self: Arc<Self>, id: String, at: PlaylistAt) -> NetResult<Vec<crate::Song>> {
        match at {
            PlaylistAt::Source { source } => Ok(songs_of_source(self.in_source(&source)?.playlist_songs_of(id).await?, &source)),
            PlaylistAt::Device => Ok(self.core.mixed_playlist(id)?.map(|d| d.songs).unwrap_or_default()),
        }
    }

    /// What playing album `id` of `source` (None: the profile's own) plays, asked of that source now,
    /// each song saying its source.
    pub async fn album_songs_in(self: Arc<Self>, source: Option<String>, id: String) -> NetResult<Vec<crate::Song>> {
        Ok(songs_of_source(self.in_source(&source)?.album_songs_of(id).await?, &source))
    }

    /// What playing artist `id` of `source` plays ([`Client::artist_songs_of`] in that source), each song
    /// saying its source.
    pub async fn artist_songs_in(self: Arc<Self>, source: Option<String>, id: String) -> NetResult<Vec<crate::Song>> {
        Ok(songs_of_source(self.in_source(&source)?.artist_songs_of(id).await?, &source))
    }

    /// The radio of song `id` of `source`, from that source, each song saying its source.
    pub async fn radio_in(self: Arc<Self>, source: Option<String>, id: String) -> NetResult<Vec<crate::Song>> {
        Ok(songs_of_source(self.in_source(&source)?.radio(id).await?, &source))
    }

    /// The instant mix of artist `id` of `source`, from that source, each song saying its source.
    pub async fn artist_radio_in(self: Arc<Self>, source: Option<String>, id: String) -> NetResult<Vec<crate::Song>> {
        Ok(songs_of_source(self.in_source(&source)?.artist_radio(id).await?, &source))
    }

    /// Playlist `id`'s page where it is kept, for a screen ([`Client::read_each_playlist`]).
    pub async fn read_playlist(self: Arc<Self>, id: String, at: PlaylistAt, shown: Arc<dyn crate::library::PageShown>) -> NetResult<()> {
        self.read_each_playlist(id, at, |p| shown.show(p)).await
    }

    /// The page of artist `id` of `source` as one artist across the profile's sources, for a screen
    /// ([`Client::read_each_artist`]).
    pub async fn read_artist(self: Arc<Self>, source: Option<String>, id: String, shown: Arc<dyn crate::library::PageShown>) -> NetResult<()> {
        self.read_each_artist(source, id, |p| shown.show(p)).await
    }
}

/// Songs of `source` (None: the profile's own) as the profile has them ([`Keyed::of_source`]).
pub fn songs_of_source(songs: Vec<crate::Song>, source: &Option<String>) -> Vec<crate::Song> {
    let Some(source) = source else { return songs };
    songs.into_iter().map(|mut s| {
        s.of_source(source);
        s
    }).collect()
}

/// The resolvers of several sources: an address goes to the one that resolves it.
struct Resolvers(Vec<Arc<dyn ResolveStream>>);

impl ResolveStream for Resolvers {
    fn whole(&self, address: &str) -> bool {
        self.0.iter().any(|r| r.whole(address))
    }

    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        self.0.iter().find_map(|r| r.resolve(address))
    }

    fn resolve_at(&self, address: &str, from: u64) -> Option<NetResult<crate::providers::ResolvedRange>> {
        self.0.iter().find_map(|r| r.resolve_at(address, from))
    }

    fn refused(&self, address: &str) -> bool {
        self.0.iter().fold(false, |left, r| r.refused(address) | left)
    }

    fn unavailable(&self, address: &str) -> bool {
        self.0.iter().any(|r| r.unavailable(address))
    }

    fn live(&self, address: &str) -> Option<Box<dyn std::io::Read + Send>> {
        self.0.iter().find_map(|r| r.live(address))
    }

    fn resolve_rest(&self, address: &str, from: u64) -> Option<NetResult<String>> {
        self.0.iter().find_map(|r| r.resolve_rest(address, from))
    }

    fn parts(&self, address: &str) -> Option<crate::providers::StreamParts> {
        self.0.iter().find_map(|r| r.parts(address))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::client::tests::{block, client, Fake};
    use crate::client::NetProfile;
    use crate::mixes::listen_again;
    use crate::stream::StreamQuality;

    /// A Subsonic profile with a service (the fake provider) as its other source `yt`.
    fn merged() -> (Arc<Client>, Arc<Fake>) {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        (c, wire)
    }

    /// A folder read ahead for a tree's arrows asks the server once a day: within that it is answered as
    /// kept, though older than a screen's read would take, and one that can't be reached is answered as
    /// kept too.
    #[test]
    fn a_folder_read_ahead_is_kept_for_a_day() {
        let (c, wire) = client(NetProfile { url: "h".into(), ..Default::default() });
        let dir = r#"{"subsonic-response":{"status":"ok","directory":{"id":"7","name":"Ann","child":[{"id":"8","isDir":true,"title":"First"},{"id":"9","title":"Song"}]}}}"#;
        let ahead = || block(c.clone().folder_ahead(None, "7".into())).unwrap().map(|d| (d.folders.len(), d.songs.len()));
        let age = |ms: i64| {
            c.core.kept.lock().values_mut().for_each(|k| k.at -= ms);
            c.core.db.lock().execute("UPDATE cache SET ts = ts - ?1", [ms]).unwrap();
        };
        wire.answer(dir);
        assert_eq!(ahead(), Some((1, 1)));
        age(60 * 60 * 1000);
        assert_eq!(ahead(), Some((1, 1)), "an hour later, as kept");
        assert_eq!(wire.asked().len(), 1, "without asking the server again");
        age(FOLDER_AHEAD_KEPT_MS);
        wire.fail(crate::transport::FailureKind::Connect);
        assert_eq!(ahead(), Some((1, 1)), "a day later the server is asked, and when it can't be reached, as kept");
        assert!(wire.answers.lock().is_empty(), "the server was asked");
    }

    #[test]
    fn playlist_cover_goes_only_to_its_server() {
        let (group, other) = merged();
        let (member, wire) = client(NetProfile { url: "https://music/nd".into(), ..Default::default() });
        group.core.source_added("nd".into(), member.clone()).unwrap();
        let p = crate::Playlist { source: Some("nd".into()), id: "p &1".into(), name: "Road".into(), ..Default::default() };
        let details = |name: &str| PlaylistChange::Details { name: name.into(), cover: Some(vec![0, 255, 1]) };
        for (kind, version, offered) in [("other", "1.0", false), ("navidrome", "0.60.3", false), ("Navidrome", "0.61.0 (build)", true)] {
            member.core.heard_from_server(crate::ServerInfo { server_type: kind.into(), server_version: version.into(), ..Default::default() });
            assert_eq!(group.clone().playlist_cover_allowed(p.clone()), offered);
        }
        for blocked in [crate::Playlist { mixed: true, ..p.clone() }, crate::Playlist { read_only: Some(true), ..p.clone() }] {
            assert!(block(group.clone().playlist_change(blocked, details("Trip"))).is_err());
        }
        assert!(wire.asked().is_empty());
        wire.answer(r#"{"token":"session"}"#);
        wire.answer(r#"{"status":"ok"}"#);
        block(group.clone().playlist_change(p.clone(), details("Road"))).unwrap();
        let sent = wire.sent.lock().clone();
        assert_eq!(wire.asked().len(), 2, "changing only the picture leaves the name alone");
        assert_eq!(sent[1].url, "https://music/nd/api/playlist/p%20%261/image");
        assert_eq!(sent[1].headers["x-nd-authorization"], "Bearer session");
        let body = sent[1].body.as_deref().unwrap();
        assert!(String::from_utf8_lossy(body).contains("name=\"image\""));
        assert!(body.windows(3).any(|b| b == [0, 255, 1]));
        wire.answer(r#"{"token":"session"}"#);
        wire.answers.lock().push_back(Ok((403, vec![])));
        assert!(matches!(block(group.clone().playlist_change(p.clone(), details("Trip"))), Err(crate::transport::NetError::Http { status: 403 })));
        assert_eq!(wire.asked().len(), 4, "a refused picture also leaves the name alone");
        wire.answer(r#"{"token":"session"}"#);
        wire.answer(r#"{"status":"ok"}"#);
        wire.answer(crate::client::tests::OK);
        block(group.playlist_change(p, details(" Trip "))).unwrap();
        assert!(wire.asked().last().unwrap().contains("name=Trip"));
        assert!(other.asked().is_empty());
    }

    fn ids(songs: &[crate::Song]) -> Vec<(&str, Option<&str>)> {
        songs.iter().map(|s| (s.id.as_str(), s.source.as_deref())).collect()
    }

    /// Search asks every source: a song the server has too shows once, as the server's; the service's
    /// other songs show marked with their source.
    #[test]
    fn search_finds_in_every_source_and_shows_one_copy() {
        let (c, wire) = merged();
        wire.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"nd-1","title":"One","artist":"Fay","album":"Fakes","duration":61}]}}}"#);
        let Page::Found { v } = block(c.read_now(Read::Search { query: "o".into(), songs: 10, albums: 10, artists: 10 })).unwrap() else { panic!("found") };
        assert_eq!(ids(&v.songs), [("nd-1", None), ("f-2", Some("yt"))]);
        wire.fail(crate::transport::FailureKind::Connect);
        let Page::Found { v } = block(c.read_now(Read::Search { query: "two".into(), songs: 10, albums: 10, artists: 10 })).unwrap() else { panic!("found") };
        assert_eq!(ids(&v.songs), [("f-2", Some("yt"))], "the server unreachable: what the service found");
    }

    #[test]
    fn grouped_favorites_move_the_selected_members_metadata() {
        let favorites = |source: &str| {
            let artist = crate::Artist { source: Some(source.into()), id: "1".into(), name: "Björk".into(), ..Default::default() };
            let album = crate::Album { source: Some(source.into()), id: "2".into(), artist: artist.name.clone(), name: "Debut".into(), ..Default::default() };
            let playlist = crate::Playlist { source: Some(source.into()), id: "3".into(), name: "Road".into(), ..Default::default() };
            Starred::new(vec![artist], vec![album], Vec::new()).with_playlists(vec![playlist])
        };
        let service = favorites("service");
        let library = favorites("library");
        // A deep copy would allocate new buffers while the originals are still live.
        let buffers = [
            library.artists[0].name.as_ptr(),
            library.albums[0].name.as_ptr(),
            service.playlists[0].name.as_ptr(),
            library.playlists[0].name.as_ptr(),
        ];
        let pages = vec![
            Sourced { kind: SourceKind::Service, items: Page::StarredPage { v: service } },
            Sourced { kind: SourceKind::Library, items: Page::StarredPage { v: library } },
        ];
        let Some(Page::StarredPage { v }) = merged_pages(&Read::StarredItems, pages) else { panic!("favorites") };
        assert_eq!((v.artists.len(), v.albums.len(), v.playlists.len()), (1, 1, 2));
        assert_eq!(v.artists[0].source.as_deref(), Some("library"));
        assert_eq!(v.albums[0].source.as_deref(), Some("library"));
        assert_eq!(v.playlists.iter().map(|p| (p.source.as_deref(), p.id.as_str())).collect::<Vec<_>>(), [(Some("service"), "3"), (Some("library"), "3")]);
        let selected = [v.artists[0].name.as_ptr(), v.albums[0].name.as_ptr(), v.playlists[0].name.as_ptr(), v.playlists[1].name.as_ptr()];
        assert_eq!(selected, buffers);
    }

    /// An album list across sources comes a page at a time in its order, each source read on from where
    /// it stopped.
    #[test]
    fn album_lists_merge_in_order_a_page_at_a_time() {
        let (c, wire) = merged();
        let albums = |names: &[(&str, &str)]| {
            let v: Vec<String> = names.iter().map(|(id, name)| format!(r#"{{"id":"{id}","name":"{name}","artist":"Ann"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{}]}}}}}}"#, v.join(","))
        };
        let page = |offset: i32| {
            let Page::Albums { v } = block(c.read_now(Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size: 2, offset, genre: None })).unwrap() else { panic!("albums") };
            v.into_iter().map(|a| (a.name, a.source)).collect::<Vec<_>>()
        };
        let own = |name: &str| (name.to_string(), None);
        let yt = |name: &str| (name.to_string(), Some("yt".to_string()));
        wire.answer(&albums(&[("a1", "Alpha"), ("a2", "Delta")]));
        assert_eq!(page(0), [own("Alpha"), yt("Bravo")]);
        wire.answer(&albums(&[("a3", "Echo")]));
        assert_eq!(page(2), [own("Delta"), own("Echo")]);
        assert_eq!(page(4), [yt("Fakes")]);
        let asked: Vec<bool> = wire.asked().iter().map(|u| u.contains("offset=2")).collect();
        assert_eq!(asked, [false, true], "the server asked for its first page, then on from where it stopped: {:?}", wire.asked());
    }

    #[test]
    fn album_grid_refreshes_a_stale_page_before_using_its_offset() {
        check_album_grid_refresh(merged());
    }

    #[test]
    fn a_single_subsonic_server_refreshes_the_shifted_album_page() {
        check_album_grid_refresh(client(NetProfile { url: "http://nd".into(), ..Default::default() }));
    }

    fn album_grid<'a>(c: &'a Client, wire: &'a Fake) -> (impl Fn(&[&str]) + 'a, impl Fn(u32) -> Vec<String> + 'a) {
        use crate::browse::{AlbumOrder, AlbumSort, LibraryFilter};
        let reply = move |names: &[&str]| {
            let albums: Vec<_> = names.iter().map(|name| serde_json::json!({"id":name,"name":name,"artist":"Ann"})).collect();
            wire.answer(&serde_json::json!({"subsonic-response":{"status":"ok","albumList2":{"album":albums}}}).to_string());
        };
        let page = move |offset| {
            let mut shown = Vec::new();
            let order = AlbumOrder { sort: AlbumSort::ByName, reversed: false };
            block(c.read_album_grid(order, false, LibraryFilter::default(), offset, 2, |p| {
                // The page as kept, then as it is now.
                shown = p.albums().into_iter().map(|a| a.name).collect();
            })).unwrap();
            shown
        };
        (reply, page)
    }

    #[test]
    fn a_single_server_discards_late_album_pages_after_a_shift() {
        for expired in [false, true] {
            check_late_album_page(client(NetProfile { url: "http://nd".into(), ..Default::default() }), expired);
        }
    }

    #[test]
    fn a_group_discards_late_album_pages_after_a_shift() {
        for expired in [false, true] {
            check_late_album_page(merged(), expired);
        }
    }

    fn check_late_album_page((c, wire): (Arc<Client>, Arc<Fake>), expired: bool) {
        use std::{future::Future, task::{Context, Waker}};
        use crate::browse::{AlbumOrder, AlbumSort, LibraryFilter};
        let (reply, page) = album_grid(&c, &wire);
        reply(&["Abel", "Acorn"]);
        assert_eq!(page(0), ["Abel", "Acorn"]);
        if expired {
            reply(&["Alder", "Ash"]);
            assert_eq!(page(2), ["Alder", "Ash"]);
            assert_eq!(page(0), ["Abel", "Acorn"]);
        }
        c.core.cache_stale("page:albums/").unwrap();

        // Start the old grid's second page before the first page sees the insertion.
        *wire.held_route.lock() = Some("offset=2".into());
        let order = AlbumOrder { sort: AlbumSort::ByName, reversed: false };
        let mut late = std::pin::pin!(c.read_album_grid(order, false, LibraryFilter::default(), 2, 2, |_| {}));
        assert!(late.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        assert!(wire.asked().last().unwrap().contains("offset=2"));
        reply(&["Aardvark", "Abel"]);
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        reply(&["Alder", "Ash"]);
        wire.release();
        block(late).unwrap();

        // Reopening must ask again even if the late answer matched the expired digest.
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        reply(&["Acorn", "Alder"]);
        assert_eq!(page(2), ["Acorn", "Alder"]);
    }

    #[test]
    fn a_shift_leaves_other_offsets_and_an_unrelated_home_request_alone() {
        use std::{future::Future, task::{Context, Waker}};
        use crate::browse::AlbumSort;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let (reply, page) = album_grid(&c, &wire);
        reply(&["Abel", "Acorn"]);
        assert_eq!(page(0), ["Abel", "Acorn"]);
        c.core.cache_stale("page:albums/").unwrap();
        reply(&["Alder", "Ash"]);
        assert_eq!(page(2), ["Alder", "Ash"]);
        reply(&["Yew", "Zinnia"]);
        assert_eq!(page(20), ["Yew", "Zinnia"]);

        let shelf = Read::AlbumList { kind: AlbumSort::Newest, size: 5, offset: 0, genre: None };
        *wire.held_route.lock() = Some("type=newest".into());
        let mut home = std::pin::pin!(c.read_each(shelf.clone(), |_| {}));
        assert!(home.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        reply(&["Aardvark", "Abel"]);
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        reply(&["Aardvark"]);
        wire.release();
        block(home).unwrap();
        assert!(c.read_stored(shelf).unwrap().fresh);
        assert!(c.read_stored(Read::AlbumList { kind: AlbumSort::ByName, size: 2, offset: 20, genre: None }).unwrap().fresh);
    }

    fn check_album_grid_refresh((c, wire): (Arc<Client>, Arc<Fake>)) {
        use crate::browse::AlbumSort;
        let (reply, page) = album_grid(&c, &wire);
        reply(&["Aardvark", "Abel"]);
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        assert_eq!(wire.asked().len(), 1, "fresh pages need no network");
        c.core.cache_stale("page:albums/").unwrap();

        // Removing the first album moves Acorn onto the first page. Using
        // the old first page with the live second page would skip Acorn.
        reply(&["Abel", "Acorn"]);
        reply(&["Alder", "Ash"]);
        let first = page(0);
        let second = page(2);
        assert_eq!([first, second].concat(), ["Abel", "Acorn", "Alder", "Ash"]);

        // Only the first page expires. A newly inserted album shifts the
        // next page even though that page is still inside its cache window.
        let first = Read::AlbumList { kind: AlbumSort::ByName, size: 2, offset: 0, genre: None };
        c.core.cache_stale(&kept_as(&first).unwrap().0).unwrap();
        reply(&["Aardvark", "Abel"]);
        reply(&["Acorn", "Alder"]);
        assert_eq!(page(0), ["Aardvark", "Abel"]);
        assert_eq!(page(0), ["Aardvark", "Abel"], "reopen before requesting the next page");
        assert_eq!(page(2), ["Acorn", "Alder"]);
        assert_eq!(wire.asked().len(), 5);
        c.core.cache_stale("page:albums/").unwrap();
        wire.fail(crate::transport::FailureKind::Connect);
        assert_eq!(page(0), ["Aardvark", "Abel"], "a failed refresh still shows the stored page");

        // Other callers such as Home and the car still get the refreshed list.
        reply(&["Abel", "Acorn"]);
        let mut shelf = Vec::new();
        block(c.read_each(first.clone(), |p| shelf = p.albums().into_iter().map(|a| a.name).collect())).unwrap();
        assert_eq!(shelf, ["Abel", "Acorn"]);
        c.core.cache_stale("page:albums/").unwrap();
        reply(&["Aardvark", "Abel"]);
        let answer = block(c.read_now(first)).unwrap();
        assert_eq!(answer.albums().into_iter().map(|a| a.name).collect::<Vec<_>>(), ["Aardvark", "Abel"]);
    }

    /// A profile of several sources has one Home, from what is kept: its rows across every source, the
    /// feed of a source with a Home of its own woven in, each item saying its source.
    #[test]
    fn home_is_one_across_sources() {
        use crate::home::{shelf_read, HomePlace, ShelfItems};
        let (c, wire) = merged();
        let yt = c.core.source("yt").unwrap();
        yt.core.set_rules(crate::browse::ProfileRules { feed: true, ..yt.core.rules() });
        let recent = shelf_read(&crate::browse::home_shelves(vec![crate::settings::HomeRow::Recent])[0]).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"r1","name":"Mine","artist":"Ann"}]}}}"#);
        block(c.cached_or_fetched(recent.clone())).unwrap();
        block(yt.cached_or_fetched(recent)).unwrap();
        block(yt.read_each(Read::HomeFeed, |_| {})).unwrap();
        let asked = wire.asked().len();
        let kept = c.home_kept(vec![crate::settings::HomeRow::Recent], false).unwrap();
        assert_eq!(wire.asked().len(), asked, "nothing asked");
        let Some(ShelfItems::Albums { v }) = &kept.shelves[0] else { panic!("albums") };
        assert_eq!(v.iter().map(|a| (a.id.as_str(), a.source.as_deref())).collect::<Vec<_>>(), [("r1", None), ("f-b", Some("yt")), ("f-al", Some("yt"))], "recently played takes turns");
        let feed = kept.feed.expect("the service's feed");
        assert!(feed.iter().flat_map(|f| &f.songs).all(|s| s.source.as_deref() == Some("yt")));
        assert_eq!(kept.places, [HomePlace::Row { at: 0 }, HomePlace::Feed { at: 0 }], "the feed kept as one shelf");

        // Another day's random draw is over in every source once Home is read, not before.
        let random = shelf_read(&crate::browse::home_shelves(vec![crate::settings::HomeRow::Random])[0]).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"r1","name":"Mine","artist":"Ann"}]}}}"#);
        c.home_kept(Vec::new(), false).unwrap();
        block(c.cached_or_fetched(random.clone())).unwrap();
        block(yt.cached_or_fetched(random.clone())).unwrap();
        let fresh = || [&c, &yt].map(|c| c.read_stored(random.clone()).unwrap().fresh);
        c.home_kept(Vec::new(), false).unwrap();
        assert_eq!(fresh(), [true, true], "today's stays");
        for c in [&c, &yt] {
            c.core.draws_renewed_ms.fetch_sub(86_400_000, std::sync::atomic::Ordering::Relaxed);
        }
        assert_eq!(fresh(), [true, true], "a list opened from Home still shows Home's draw");
        c.home_kept(Vec::new(), false).unwrap();
        assert_eq!(fresh(), [false, false]);
    }

    /// A service's cover that is an address already (YouTube Music's) shows on a merged profile as it
    /// does on its own: its address at the sizes its image server keeps ready, without the source's mark.
    #[test]
    fn an_address_cover_of_another_source_is_its_address() {
        let (c, _) = merged();
        let mut album = crate::Album { id: "f-al".into(), cover_art: Some("https://img.example/a=w{size}-h{size}".into()), ..Default::default() };
        album.of_source("yt");
        let at = |px: u32| format!("https://img.example/a=w{px}-h{px}");
        assert_eq!(c.core.cover_addresses(album.cover_art.as_deref().unwrap(), 160), Some((at(544), Vec::new())));
        assert_eq!(c.core.cover_urls(vec![album.cover_art.unwrap()]), [at(544), at(1200)]);
    }

    /// An artist's page shows every artist of its name in every source as one, its own source's others
    /// too (a service's artist and channel): the albums of all, an album two have once, the library's.
    #[test]
    fn an_artist_is_one_across_sources() {
        let (c, wire) = merged();
        let artist = r#"{"subsonic-response":{"status":"ok","artist":{"id":"ar1","name":"Fay","album":[{"id":"a1","name":"Fakes","artist":"Fay"},{"id":"a2","name":"Mine","artist":"Fay"}]}}}"#;
        let found = r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"ar1","name":"Fay"}]}}}"#;
        let (own, yt) = (|id: &str| (id.to_string(), None), |id: &str| (id.to_string(), Some("yt".to_string())));
        let pages = |source: Option<&str>, id: &str| {
            let mut pages = Vec::new();
            block(c.clone().read_each_artist(source.map(str::to_string), id.into(), |p| {
                if let Page::ArtistPage { v } = p {
                    pages.push(v.albums.iter().map(|a| (a.id.clone(), a.source.clone())).collect::<Vec<_>>());
                }
            }))
            .unwrap();
            pages
        };
        wire.answer(artist);
        let shown = pages(None, "ar1");
        assert_eq!(shown.first().unwrap(), &[own("a1"), own("a2")], "its own source's page first");
        assert_eq!(shown.last().unwrap(), &[own("a1"), own("a2"), yt("f-b"), yt("f-ch-al")], "then every source's, Fakes once");
        wire.answer(found);
        wire.answer(artist);
        let shown = pages(Some("yt"), "f-ar");
        assert_eq!(shown.last().unwrap(), &[own("a1"), own("a2"), yt("f-b"), yt("f-ch-al")], "the channel of its own source joined");
    }

    /// Opened again, an artist's page is one across the sources from its first answer on, and no source is
    /// searched for it a second time.
    #[test]
    fn an_artist_opened_again_is_one_at_once() {
        let (_dir, g, a, b) = saved_group();
        let artist = |id: &str, album: &str| format!(r#"{{"subsonic-response":{{"status":"ok","artist":{{"id":"{id}","name":"Fay","album":[{{"id":"{album}","name":"{album}","artist":"Fay"}}]}}}}}}"#);
        let found = |id: &str| format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"artist":[{{"id":"{id}","name":"Fay"}}]}}}}}}"#);
        for (wire, id, album) in [(&a, "ar-a", "one"), (&b, "ar-b", "two")] {
            wire.route("getArtist", &artist(id, album));
            wire.route("search3", &found(id));
        }
        let pages = || {
            let mut pages = Vec::new();
            block(g.clone().read_each_artist(Some("a".into()), "ar-a".into(), |p| {
                let Page::ArtistPage { v } = p else { panic!("an artist") };
                pages.push(v.albums.into_iter().map(|a| a.id).collect::<Vec<_>>());
            }))
            .unwrap();
            pages
        };
        assert_eq!(pages(), [vec!["one".to_string()], vec!["one".into(), "two".into()]], "its own source's first, then every one's");
        let searches = |wire: &Fake| wire.asked().iter().filter(|u| u.contains("search3")).count();
        let before = (searches(&a), searches(&b));
        assert_eq!(pages(), [vec!["one".to_string(), "two".into()]], "one page, whole from the start");
        assert_eq!((searches(&a), searches(&b)), before);
        // One that could not be searched is not taken for one without the artist.
        let (_dir, g, a, b) = saved_group();
        a.route("getArtist", &artist("ar-a", "one"));
        a.route("search3", &found("ar-a"));
        let last = |g: &Arc<Client>| {
            let mut last = Vec::new();
            block(g.clone().read_each_artist(Some("a".into()), "ar-a".into(), |p| if let Page::ArtistPage { v } = p { last = v.albums.into_iter().map(|a| a.id).collect::<Vec<_>>() })).unwrap();
            last
        };
        assert_eq!(last(&g), ["one"], "b can't be reached");
        b.route("getArtist", &artist("ar-b", "two"));
        b.route("search3", &found("ar-b"));
        assert_eq!(last(&g), ["one", "two"], "searched again once it can");
    }

    /// A group's list asks its members together: with nothing kept, what one answered shows while another
    /// is still out, and a member whose page is fresh is not asked.
    #[test]
    fn a_groups_list_waits_for_no_slow_member() {
        use futures_util::FutureExt;
        let (_dir, g, a, b) = saved_group();
        let lists = |id: &str| format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{{"id":"{id}","name":"{id}","songCount":1}}]}}}}}}"#);
        *a.held.lock() = true;
        a.answer(&lists("slow"));
        b.answer(&lists("quick"));
        let pages = std::cell::RefCell::new(Vec::new());
        let names = |p: Page| if let Page::Playlists { v } = p { v.into_iter().map(|p| p.id).collect::<Vec<_>>() } else { panic!("playlists") };
        {
            let mut read = std::pin::pin!(g.read_each(Read::PlaylistList, |p| pages.borrow_mut().push(names(p))));
            assert!(read.as_mut().now_or_never().is_none());
            assert_eq!(pages.borrow().last(), Some(&vec!["quick".to_string()]), "b's, while a is out");
            a.release();
            block(read).unwrap();
        }
        assert_eq!(pages.borrow().last(), Some(&vec!["slow".to_string(), "quick".into()]), "in the profile's order");
        // Only a's page grew old: b is not asked again.
        g.core.source("a").unwrap().core.cache_stale("page:playlists").unwrap();
        a.answer(&lists("newer"));
        let asked = b.asked().len();
        block(g.read_each(Read::PlaylistList, |p| pages.borrow_mut().push(names(p)))).unwrap();
        assert_eq!(pages.borrow().last(), Some(&vec!["newer".to_string(), "quick".into()]));
        assert_eq!(b.asked().len(), asked);
    }

    /// A group's albums show as kept while they are read again, and a member that can't be reached is left
    /// out of a page, not of the rest of the list.
    #[test]
    fn a_groups_albums_go_on_without_a_member_until_it_answers() {
        let (_dir, g, a, b) = saved_group();
        let reply = |wire: &Fake, names: &[&str]| {
            let albums: Vec<_> = names.iter().map(|n| serde_json::json!({"id":n,"name":n,"artist":"Ann"})).collect();
            wire.answer(&serde_json::json!({"subsonic-response":{"status":"ok","albumList2":{"album":albums}}}).to_string());
        };
        let ask = |g: &Client, size, offset| {
            let mut pages = Vec::new();
            let read = Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size, offset, genre: None };
            let asked = block(g.read_each(read, |p| pages.push(p.albums().into_iter().map(|a| a.name).collect::<Vec<_>>())));
            (pages, asked)
        };
        let pages = |offset| {
            let (pages, asked) = ask(&g, 2, offset);
            asked.unwrap();
            pages
        };
        a.fail(crate::transport::FailureKind::Connect);
        reply(&b, &["Birch", "Cedar"]);
        assert_eq!(pages(0), [["Birch", "Cedar"]]);
        reply(&a, &["Dogwood", "Elm"]);
        reply(&b, &["Fir"]);
        assert_eq!(pages(2), [["Dogwood", "Elm"]], "a answers again, and its albums follow");

        g.core.source("b").unwrap().core.cache_stale("page:albums/").unwrap();
        reply(&b, &["Beech", "Cedar"]);
        assert_eq!(pages(0), [["Birch", "Cedar"], ["Beech", "Cedar"]], "as kept, then as it is");

        // The rest of the list would seem to end where the member that is away goes on: what is held of the page
        // shows and it fails, to be asked for again, and comes whole once that member answers.
        let (_dir, g, a, b) = saved_group();
        reply(&a, &["Ash", "Dogwood"]);
        reply(&b, &["Birch"]);
        assert_eq!(ask(&g, 2, 0).0, [["Ash", "Birch"]]);
        a.fail(crate::transport::FailureKind::Connect);
        let (shown, asked) = ask(&g, 2, 2);
        assert!(shown == [["Dogwood"]] && asked.is_err(), "{shown:?}, {asked:?}");
        reply(&a, &["Elm"]);
        assert_eq!(ask(&g, 2, 2).0, [["Dogwood", "Elm"]]);

        // At a grid's start what the others have shows, and the failure is said.
        let (_dir, g, a, b) = saved_group();
        a.fail(crate::transport::FailureKind::Connect);
        reply(&b, &["Ivy"]);
        let (shown, asked) = ask(&g, 60, 0);
        assert!(shown == [["Ivy"]] && asked.is_err(), "{shown:?}, {asked:?}");
    }

    /// Songs go to nori's own playlists in a profile of several sources, and to their one source's own
    /// where its rules have playlists; a new playlist of songs of several sources is nori's own.
    #[test]
    fn songs_of_any_source_go_to_a_playlist() {
        let (c, _) = merged();
        let yt = c.core.source("yt").unwrap();
        block(yt.sign_in("let me in".into()));
        let mine = c.core.mixed_playlist_create("Both".into(), vec![crate::Song { id: "f-1".into(), source: Some("yt".into()), ..Default::default() }]).unwrap();
        let theirs = |id: &str| crate::Song { id: id.into(), source: Some("yt".into()), ..Default::default() };
        let choices: Vec<(String, Option<String>, bool, Vec<String>)> = block(c.clone().playlist_choices(vec![theirs("f-1"), theirs("f-2")])).unwrap().into_iter().map(|p| (p.playlist.id, p.playlist.source, p.playlist.mixed, p.adds.into_iter().map(|s| s.id).collect())).collect();
        assert_eq!(choices, [(mine.id.clone(), None, true, vec!["f-2".to_string()]), ("f-own".to_string(), Some("yt".to_string()), false, vec!["f-2".to_string()])]);
        let both = vec![theirs("f-1"), crate::Song::only_id("s1".into())];
        let taken: Vec<bool> = block(c.clone().playlist_choices(both.clone())).unwrap().into_iter().map(|p| p.refused.is_none()).collect();
        assert_eq!(taken, [true, false], "songs of two sources: nori's own alone takes them");
        assert_eq!(c.new_playlist_in(both), Some(NewPlaylist::Mixed));
        assert_eq!(c.new_playlist_in(vec![crate::Song::only_id("s1".into())]), Some(NewPlaylist::InSource { source: None }));
        assert_eq!(c.new_playlist_in(vec![theirs("f-1")]), Some(NewPlaylist::InSource { source: Some("yt".into()) }), "signed in, the service makes playlists");
    }

    #[test]
    fn playlist_picker_sorts_across_sources_and_remembers_undated_edits() {
        let (c, wire) = merged();
        c.core.mixed_playlist_create("Device".into(), Vec::new()).unwrap();
        c.core.db.lock().execute("UPDATE mixed_playlists SET changed_ms=1 WHERE server=sid()", []).unwrap();
        let list = r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"a","name":"Server","changed":"2024-01-02T09:30:00Z"},{"id":"b","name":"Undated"}]}}}"#;
        let a = r#"{"subsonic-response":{"status":"ok","playlist":{"id":"a","name":"Server","changed":"2024-01-02T09:30:00Z"}}}"#;
        let b = r#"{"subsonic-response":{"status":"ok","playlist":{"id":"b","name":"Undated"}}}"#;
        let names = || block(c.clone().playlist_choices(vec![crate::Song::only_id("s1".into())])).unwrap()
            .into_iter().map(|choice| choice.playlist.name).collect::<Vec<_>>();
        wire.answer(list);
        wire.answer(a);
        wire.answer(b);
        assert_eq!(names(), ["Server", "Device", "Undated"]);
        wire.answer(crate::client::tests::OK);
        block(c.write(crate::client::Write::AddToPlaylist { id: "b".into(), song_ids: vec!["s2".into()] })).unwrap();
        wire.answer(list);
        wire.answer(b);
        assert_eq!(names(), ["Undated", "Server", "Device"]);
        let asked = wire.asked().len();
        assert_eq!(names(), ["Undated", "Server", "Device"]);
        assert_eq!(wire.asked().len(), asked);
    }

    /// A playlist is changed where it is kept: nori's own on this device, with nothing sent; a source's
    /// in that source, which refuses another source's songs as data, sending nothing.
    #[test]
    fn a_playlist_changes_where_it_is_kept() {
        let (c, wire) = merged();
        block(c.core.source("yt").unwrap().sign_in("let me in".into()));
        let theirs = crate::Song { id: "f-1".into(), source: Some("yt".into()), ..Default::default() };
        let mine = c.core.mixed_playlist_create("Both".into(), Vec::new()).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"Road"}]}}}"#);
        let choices = block(c.clone().playlist_choices(vec![theirs.clone()])).unwrap();
        let shown: Vec<(&str, Option<&str>, bool)> = choices.iter().map(|ch| (ch.playlist.id.as_str(), ch.playlist.source.as_deref(), ch.refused.is_some())).collect();
        assert_eq!(shown, [(mine.id.as_str(), None, false), ("f-own", Some("yt"), false), ("p1", None, true)], "the server's playlist listed last, refusing");
        let asked = wire.asked().len();
        let add = |at: usize| block(c.clone().playlist_change(choices[at].playlist.clone(), PlaylistChange::Add { songs: choices[at].adds.clone() })).unwrap();
        assert!(matches!(add(0), PlaylistChanged::Done { .. }));
        assert_eq!(c.core.mixed_playlist(mine.id.clone()).unwrap().unwrap().songs.into_iter().map(|s| (s.id, s.source)).collect::<Vec<_>>(), [("f-1".to_string(), Some("yt".to_string()))]);
        assert_eq!(add(2), PlaylistChanged::Refused { why: crate::menus::PlaylistRefusal::OtherSource { source: None } });
        assert_eq!(wire.asked().len(), asked, "nothing sent to the server");
        wire.answer(crate::client::tests::OK);
        let own = crate::Song::only_id("s1".into());
        assert!(matches!(block(c.clone().playlist_change(choices[2].playlist.clone(), PlaylistChange::Add { songs: vec![own] })).unwrap(), PlaylistChanged::Done { .. }));
        assert!(wire.asked().last().is_some_and(|u| u.contains("/rest/updatePlaylist?") && u.contains("songIdToAdd=s1")), "{:?}", wire.asked());
    }

    /// A list read shows every source's items; a source's playlists stay its own.
    #[test]
    fn lists_come_from_every_source() {
        let (c, wire) = merged();
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"Mine"}]}}}"#);
        let mut shown = Vec::new();
        block(c.read_each(Read::PlaylistList, |p| if let Page::Playlists { v } = p { shown.push(v.iter().map(|p| (p.id.clone(), p.source.clone())).collect::<Vec<_>>()) })).unwrap();
        let yt = Some("yt".to_string());
        assert_eq!(shown.last().unwrap(), &[("p1".to_string(), None), ("f-own".into(), yt.clone()), ("f-followed".into(), yt.clone())]);
        let mine = c.core.mixed_playlist_create("Both".into(), Vec::new()).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"Mine"}]}}}"#);
        let Page::Playlists { v } = block(c.read_now(Read::PlaylistList)).unwrap() else { panic!("playlists") };
        assert_eq!((v[0].id.as_str(), v[0].mixed, v.len()), (mine.id.as_str(), true, 4), "nori's own first");
        let mut playlist = None;
        block(c.clone().read_each_playlist("f-own".into(), PlaylistAt::Source { source: Some("yt".into()) }, |p| playlist = Some(p))).unwrap();
        let Some(Page::PlaylistPage { v }) = playlist else { panic!("a playlist") };
        assert_eq!(v.playlist.source.as_deref(), Some("yt"), "a source's playlist's page says its source, where its changes go");
        let mut album = None;
        block(c.clone().read_each_in(Some("yt".into()), Read::AlbumById { id: "f-al".into() }, |p| album = Some(p))).unwrap();
        let Some(Page::AlbumPage { v }) = album else { panic!("an album") };
        assert_eq!(ids(&v.songs), [("f-1", Some("yt")), ("f-2", Some("yt"))], "an item's page from its source");
        assert!(block(c.clone().read_each_in(Some("gone".into()), Read::AlbumById { id: "f-al".into() }, |_| {})).is_err());
    }

    /// A queue song streams through its own source, its bytes kept apart from another source's song of
    /// the same id; only that source's resolver turns its addresses into URLs.
    #[test]
    fn a_song_streams_through_its_source() {
        let (c, _) = merged();
        c.core.session.register(vec![crate::Song { id: "f-1".into(), source: Some("yt".into()), ..Default::default() }, crate::Song { id: "s1".into(), ..Default::default() }]);
        let q = StreamQuality { bit_rate: 0, format: String::new() };
        let yt = ItemKey { source: Some("yt".into()), id: "f-1".into() };
        let theirs = c.stream_target(&yt, crate::transport::Network::Unmetered, q.clone(), q.clone()).unwrap();
        assert_eq!((theirs.url.as_str(), theirs.key.as_str()), ("fake:f-1", "f-1\u{1f}yt:0"));
        let own = c.stream_target(&ItemKey::own("s1"), crate::transport::Network::Unmetered, q.clone(), q).unwrap();
        assert!(own.url.starts_with("http://nd/rest/stream?") && own.key == "s1\u{1f}t:0", "{own:?}");
        let resolver = c.stream_resolver().expect("the service's");
        assert_eq!(resolver.resolve("fake:f-1").map(Result::unwrap).as_deref(), Some("https://fake.example/f-1"));
        assert!(resolver.resolve(&own.url).is_none());
        let ahead = |k: &ItemKey| c.in_song_source(k, |c| c.core.provider().ahead()).flatten();
        assert_eq!((ahead(&yt), ahead(&ItemKey::own("s1"))), (Some(0), None), "each song as its source says");
    }

    /// A play is kept in the rows of its song's source; the profile's history lists every source's plays,
    /// newest first, each song saying its source, while the source alone lists its own as its own.
    #[test]
    fn history_holds_every_sources_plays() {
        use crate::scrobble::TrackChange;
        let dir = nori_testdir::TempDir::new("sources-history");
        let db = dir.join("nori.db").display().to_string();
        let home = Core::new(db.clone(), "home".into(), Default::default()).unwrap();
        let yt = crate::providers::fake::source(db, "yt");
        home.source_added("yt".into(), yt.clone()).unwrap();
        let song = |id: &str, source: Option<&str>| crate::Song { id: id.into(), title: id.into(), duration: 100, source: source.map(String::from), ..Default::default() };
        let session = &home.session;
        session.register(vec![song("a", None), song("b", Some("yt"))]);
        session.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 1_000_000, 0);
        session.scrobble_track(Some(ItemKey { source: Some("yt".into()), id: "b".into() }), TrackChange::Moved, true, 60_000, 1_060_000, 0);
        session.scrobble_track(None, TrackChange::Ended, false, 120_000, 1_120_000, 0);
        session.settings.writer.flush();
        let heard = |core: &Core| core.history_recent(10, None, true).unwrap().0.into_iter().map(|e| (e.song.id, e.song.source)).collect::<Vec<_>>();
        assert_eq!(heard(&home), [("b".to_string(), Some("yt".to_string())), ("a".to_string(), None)]);
        assert_eq!(heard(&yt.core), [("b".to_string(), None)], "kept in the source's own rows");
        home.history_clear().unwrap();
        assert!(heard(&home).is_empty() && heard(&yt.core).is_empty(), "the profile's history is cleared whole");
    }

    /// Counts the times it was told the marks moved.
    #[derive(Default)]
    struct Counted(parking_lot::Mutex<u32>);

    impl crate::library::StarsShown for Counted {
        fn moved(&self) {
            *self.0.lock() += 1;
        }
    }

    /// A queue restored from an earlier session holds each song's star as it was when queued: once its
    /// sources list their favourites, a song sealed or unsealed elsewhere since has its record corrected
    /// (what each client's seal reads), and a mark this session made stays over it. A plugin's list is
    /// not known to be whole, so it seals songs but unseals none. The list the session before kept, fresh
    /// as it may be, is asked again.
    #[test]
    fn a_restored_queue_shows_the_favourites_listed_now() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.source_added("yt".into(), crate::providers::fake::source_hearting(String::new(), "yt", &["f-1"])).unwrap();
        let song = |id: &str, source: Option<&str>, starred: bool| crate::Song { id: id.into(), title: id.into(), source: source.map(String::from), starred, ..Default::default() };
        let queued = vec![song("nd-1", None, true), song("nd-2", None, false), song("nd-3", None, false), song("f-1", Some("yt"), false), song("f-2", Some("yt"), true)];
        c.core.save_queue(crate::PlayQueue { songs: queued.clone(), ..Default::default() }).unwrap();
        c.core.load_queue().unwrap();
        c.core.stars.lock().insert(Starrable::Song, "nd-3".into(), false);
        c.core.cache_put("page:starred".into(), br#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"nd-1","title":"nd-1"}]}}}"#.to_vec()).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"nd-2","title":"nd-2"},{"id":"nd-3","title":"nd-3"}]}}}"#);
        let shown = Arc::new(Counted::default());
        let read = c.core.session.playlist(|p| p.list_rev());
        block(c.clone().queue_favourites(shown.clone()));
        assert!(c.core.session.playlist(|p| p.list_rev()) > read, "what holds the queue's songs reads them again");
        let seals: Vec<(&str, bool, bool)> = queued
            .iter()
            .map(|s| {
                let record = c.core.session.song(&s.key()).unwrap().starred;
                (s.id.as_str(), record, c.core.starred_in(s.source.clone(), Starrable::Song, &s.id, record))
            })
            .collect();
        assert_eq!(seals, [("nd-1", false, false), ("nd-2", true, true), ("nd-3", true, false), ("f-1", true, true), ("f-2", true, true)]);
        let marked: Vec<(&str, bool)> = queued.iter().filter_map(|s| Some((s.id.as_str(), c.in_source(&s.source).unwrap().core.stars.lock().get(Starrable::Song, &s.id)?))).collect();
        assert_eq!(marked, [("nd-3", false)], "no mark but the one this session made");
        assert_eq!(*shown.0.lock(), 1, "the clients read their seals again");
    }

    /// A source that cannot be reached as the queue is restored is asked again as the network comes back:
    /// its song's seal is corrected then, and once it answered nothing is asked again.
    #[test]
    fn favourites_missed_offline_are_asked_as_the_network_comes_back() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.save_queue(crate::PlayQueue { songs: vec![crate::Song { id: "nd-1".into(), ..Default::default() }], ..Default::default() }).unwrap();
        c.core.load_queue().unwrap();
        let sealed = || c.core.starred_in(None, Starrable::Song, "nd-1", c.core.session.queue_starred(ItemKey::own("nd-1")));
        let shown = Arc::new(Counted::default());
        wire.fail(crate::transport::FailureKind::Connect);
        block(c.clone().queue_favourites(shown.clone()));
        assert_eq!((sealed(), *shown.0.lock()), (false, 0), "unreachable: as queued");
        wire.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"nd-1","title":"nd-1"}]}}}"#);
        block(c.clone().queue_favourites_missed(shown.clone()));
        assert_eq!((sealed(), *shown.0.lock()), (true, 1), "asked again, and the seals read again");
        let asked = wire.asked().len();
        block(c.clone().queue_favourites_missed(shown.clone()));
        assert_eq!((wire.asked().len(), *shown.0.lock()), (asked, 1), "it answered: nothing more is asked");
    }

    /// A restored song unsealed elsewhere is corrected in its record, not by a mark: starred again
    /// elsewhere later, the source's newer answer shows it sealed.
    #[test]
    fn a_newer_answer_outranks_a_restored_songs_correction() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.save_queue(crate::PlayQueue { songs: vec![crate::Song { id: "nd-1".into(), starred: true, ..Default::default() }], ..Default::default() }).unwrap();
        c.core.load_queue().unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","starred2":{}}}"#);
        block(c.clone().queue_favourites(Arc::new(Counted::default())));
        assert!(!c.core.starred_in(None, Starrable::Song, "nd-1", c.core.session.queue_starred(ItemKey::own("nd-1"))));
        wire.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"nd-1","title":"nd-1","starred":"2026-12-02T10:00:00Z"}}}"#);
        let Ok(Page::OneSong { v: Some(song) }) = block(c.read_now(Read::SongById { id: "nd-1".into() })) else { panic!("the song") };
        assert!(song.starred);
    }

    /// A list's seals are asked at once, each as [`Core::starred_in`] has it: this session's mark in the
    /// item's source over its record, the favourites its source listed and those kept here; an item of a
    /// source the profile lost shows its record.
    #[test]
    fn a_lists_seals_are_its_sources() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"listed","title":"listed"}]}}}"#);
        block(c.read_now(Read::StarredItems)).unwrap();
        c.core.stars.lock().insert(Starrable::Song, "pressed".into(), true);
        c.core.stars.lock().insert(Starrable::Song, "unsealed".into(), false);
        c.core.source("yt").unwrap().core.stars.lock().insert(Starrable::Song, "pressed".into(), false);
        let ask = |source: Option<&str>, id: &str, record: bool| crate::stars::SealAsk { key: ItemKey { source: source.map(String::from), id: id.into() }, record };
        let asked = [
            (ask(None, "plain", false), false),
            (ask(None, "plain", true), true),
            (ask(None, "listed", false), true),
            (ask(None, "pressed", false), true),
            (ask(None, "unsealed", true), false),
            (ask(Some("yt"), "pressed", true), false),
            (ask(Some("yt"), "listed", false), false),
            (ask(Some("gone"), "pressed", true), true),
        ];
        let seals = c.core.seals(Starrable::Song, asked.iter().map(|(a, _)| a.clone()).collect());
        assert_eq!(seals, asked.iter().map(|(_, on)| *on).collect::<Vec<_>>());
    }

    /// A client over its own core on the database at `db`, its rows those of `id`, with `rules`.
    fn plain(db: &str, id: &str, rules: crate::browse::ProfileRules) -> Arc<Client> {
        let core = Core::new(db.to_string(), id.into(), Default::default()).unwrap();
        core.set_rules(rules);
        Client::new(core, Arc::new(Fake::default()), Default::default())
    }

    /// The mixes draw from the profile's own songs and those of its sources whose rules have mixes, each
    /// song saying its source; a source without mixes stays out of them.
    #[test]
    fn mixes_draw_from_the_sources_that_have_mixes() {
        use crate::history::tests::{listen, song, DAY, NOW};
        let dir = nori_testdir::TempDir::new("sources-mixes");
        let db = dir.join("nori.db").display().to_string();
        let home = plain(&db, "home", crate::browse::profile_rules(false));
        let nd = plain(&db, "nd2", crate::browse::profile_rules(false));
        let yt = plain(&db, "yt", crate::browse::ProfileRules { mixes: false, ..crate::browse::profile_rules(false) });
        for (c, id) in [(&home, "own"), (&nd, "theirs"), (&yt, "service")] {
            let s = song(id, id, &format!("{id} artist"), &format!("{id} album"), "Rock", 2000);
            crate::db::index(&mut c.core.db.lock(), &[], &[], std::slice::from_ref(&s)).unwrap();
            listen(&c.core, &s, NOW - 2 * DAY);
        }
        let drawn = |home: &Arc<Client>| {
            let mut v: Vec<(String, Option<String>)> = listen_again(&home.core.db.lock(), 10, 1, NOW).unwrap().into_iter().map(|s| (s.id, s.source)).collect();
            v.sort();
            v
        };
        assert_eq!(drawn(&home), [("own".to_string(), None)], "a profile of one source draws from its own");
        home.core.source_added("nd2".into(), nd).unwrap();
        home.core.source_added("yt".into(), yt).unwrap();
        assert_eq!(drawn(&home), [("own".to_string(), None), ("theirs".to_string(), Some("nd2".to_string()))]);
    }

    /// A song of another source downloads where that source keeps downloads: into its rows, from its
    /// address, and the profile lists it with its source; a source that keeps none downloads nothing.
    #[test]
    fn songs_download_from_their_source() {
        let dir = nori_testdir::TempDir::new("sources-downloads");
        let db = dir.join("nori.db").display().to_string();
        let home = plain(&db, "home", crate::browse::profile_rules(false));
        let yt = crate::providers::fake::source(db.clone(), "yt");
        yt.core.set_rules(crate::browse::ProfileRules { downloads: true, ..yt.core.rules() });
        let sc = plain(&db, "sc", crate::browse::ProfileRules { downloads: false, ..crate::browse::profile_rules(false) });
        home.core.source_added("yt".into(), yt.clone()).unwrap();
        home.core.source_added("sc".into(), sc).unwrap();
        let song = |id: &str, source: Option<&str>| crate::Song { id: id.into(), title: id.into(), source: source.map(String::from), ..Default::default() };
        let queued = home.core.download_queue(vec![song("f-1", Some("yt")), song("s-1", Some("sc")), song("own", None)]).unwrap();
        let mut fresh = queued.fresh.clone();
        fresh.sort();
        assert_eq!(fresh, [ItemKey::own("own"), ItemKey { source: Some("yt".into()), id: "f-1".into() }], "the source without downloads keeps none");
        let listed: Vec<(String, Option<String>)> = home.core.downloads(false).unwrap().into_iter().map(|s| (s.id, s.source)).collect();
        assert!(listed.contains(&("f-1".to_string(), Some("yt".to_string()))), "{listed:?}");
        assert_eq!(yt.core.download_ids(false).unwrap(), [ItemKey::own("f-1")], "in the source's own rows");
        let q = StreamQuality { bit_rate: 0, format: String::new() };
        assert_eq!(home.download_target(ItemKey { source: Some("yt".into()), id: "f-1".into() }, q).unwrap().url, "fake:f-1", "from the source's address");
    }

    /// The profile's own account and a second account of the server, both kept in one database: song
    /// `1` is in both.
    fn two_accounts() -> (nori_testdir::TempDir, Arc<Client>, Arc<Fake>, Arc<Client>, Arc<Fake>) {
        accounts_at("http://nd", "http://nd")
    }

    /// The profile's own account at `url` and a second account, `acct2`, at `second_url`, both kept in
    /// one database.
    fn accounts_at(url: &str, second_url: &str) -> (nori_testdir::TempDir, Arc<Client>, Arc<Fake>, Arc<Client>, Arc<Fake>) {
        let dir = nori_testdir::TempDir::new("sources-accounts");
        let db = dir.join("nori.db").display().to_string();
        let account = |id: &str, url: &str, user: &str| {
            // Its queue's clock stands still: an undo is offered however slow the machine.
            let queue = Arc::new(crate::queue::Session::with_clock(Arc::default(), || 1_700_000_000_000));
            let core = Core::new(db.clone(), id.into(), queue).unwrap();
            core.configure(crate::ServerConfig { url: url.into(), user: user.into(), password: "p".into(), ..Default::default() }).unwrap();
            let wire = Arc::new(Fake::default());
            let c = Client::new(core, wire.clone(), Default::default());
            c.set_profile(NetProfile { url: url.into(), ..Default::default() });
            (c, wire)
        };
        let (home, own) = account("home", url, "u");
        let (second, theirs) = account("acct2", second_url, "v");
        home.core.source_added("acct2".into(), second.clone()).unwrap();
        (dir, home, own, second, theirs)
    }

    /// A group in use, saved with its members: two accounts, `a` and `b`, each on a wire of its own.
    pub(crate) fn saved_group() -> (nori_testdir::TempDir, Arc<Client>, Arc<Fake>, Arc<Fake>) {
        let dir = nori_testdir::TempDir::new("sources-saved-group");
        let db = dir.join("nori.db").display().to_string();
        let (g, _) = client(NetProfile::default());
        let group = SavedServer { id: "t".into(), kind: crate::settings::ServerKind::Group, members: vec!["a".into(), "b".into()], ..Default::default() };
        g.core.configure_profile(group.clone()).unwrap();
        let member = |id: &str| {
            let core = Core::new(db.clone(), id.into(), Default::default()).unwrap();
            core.configure(crate::ServerConfig { url: format!("http://{id}"), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
            let wire = Arc::new(Fake::default());
            let c = Client::new(core, wire.clone(), Default::default());
            c.set_profile(NetProfile { url: format!("http://{id}"), ..Default::default() });
            g.core.source_added(id.into(), c).unwrap();
            wire
        };
        let (a, b) = (member("a"), member("b"));
        let saved = |id: &str| SavedServer { id: id.into(), url: format!("http://{id}"), ..Default::default() };
        g.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
        g.settings().change(|p| crate::settings::StoredPrefs { servers: vec![group, saved("a"), saved("b")], active_server_id: "t".into(), ..p.clone() }).expect("saved");
        (dir, g, a, b)
    }

    /// A member opened again (its profile saved anew) takes its own place among the sources: the group
    /// reads it over its new connection from then on, the old one asked nothing more, in the same order.
    #[test]
    fn a_member_opened_again_keeps_its_place() {
        let (dir, g, old, b) = saved_group();
        let core = Core::new(dir.join("nori.db").display().to_string(), "a".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "http://a".into(), user: "u".into(), password: "new".into(), ..Default::default() }).unwrap();
        let wire = Arc::new(Fake::default());
        let again = Client::new(core, wire.clone(), Default::default());
        again.set_profile(NetProfile { url: "http://a".into(), ..Default::default() });
        let press = g.clone().prepare_star(Some("a".into()), Starrable::Song, "1".into(), true, Arc::new(Unseen)).unwrap();
        g.core.source_added("a".into(), again.clone()).unwrap();
        assert!(block(press.send()).is_err(), "a press from before the change stays off both connections");
        let open: Vec<String> = g.core.others().into_iter().map(|(id, _)| id).collect();
        assert_eq!(open, ["a", "b"]);
        assert!(g.core.source("a").is_some_and(|c| Arc::ptr_eq(&c, &again)), "the member as opened again");
        let albums = |n: &str| format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{{"id":"{n}","name":"{n}","artist":"Ann"}}]}}}}}}"#);
        wire.answer(&albums("x"));
        b.answer(&albums("y"));
        let Page::Albums { v } = block(g.read_now(Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size: 2, offset: 0, genre: None })).unwrap() else { panic!("albums") };
        assert_eq!(v.iter().map(|a| a.source.as_deref()).collect::<Vec<_>>(), [Some("a"), Some("b")], "in order");
        assert_eq!(wire.asked().len(), 1, "asked over its new connection");
        assert!(old.asked().is_empty(), "the old one asked nothing: {:?}", old.asked());
    }

    /// Member `b` of [`saved_group`]'s group removed from the saved profiles.
    fn b_removed(g: &Client) {
        g.settings().change(|p| {
            let list = crate::settings::servers_removed(crate::settings::ServerList { servers: p.servers.clone(), active_server_id: p.active_server_id.clone() }, "b".into());
            crate::settings::StoredPrefs { servers: list.servers, ..p.clone() }
        }).expect("removed");
    }

    /// One album id in two members is two pages: a queue started from one is not the other's.
    #[test]
    fn a_members_page_names_its_member_in_its_queue() {
        let (_dir, g, a, b) = saved_group();
        let album = r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"Same","song":[{"id":"1","title":"One","isDir":false}]}}}"#;
        let origin = |member: &str| {
            let mut got = None;
            block(g.clone().read_each_in(Some(member.into()), Read::AlbumById { id: "al".into() }, |p| {
                if let Page::AlbumPage { v } = p {
                    got = Some(v.queue.origin());
                }
            }))
            .unwrap();
            got.expect("the album")
        };
        a.answer(album);
        b.answer(album);
        let (of_a, of_b) = (origin("a"), origin("b"));
        assert_ne!(of_a, of_b);
        assert_eq!(of_a.source.as_deref(), Some("a"));
    }

    /// A group reaches its members' servers: its ping answers when one of theirs does, and its flush
    /// replays the changes each member queued while away.
    #[test]
    fn a_group_pings_and_flushes_through_its_members() {
        let (_dir, g, a, b) = saved_group();
        assert!(block(g.read_now(Read::Ping)).is_err(), "no member answers");
        b.answer(crate::client::tests::OK);
        assert!(block(g.read_now(Read::Ping)).is_ok(), "one member answers");
        g.core.source("a").unwrap().core.pending_add("star", &[("id".into(), "s1".into())]).unwrap();
        assert_eq!(g.unsent().unwrap().waiting, 1, "a member's change waiting");
        a.answer(crate::client::tests::OK);
        block(g.flush_pending()).unwrap();
        assert!(a.asked().iter().any(|u| u.contains("/rest/star")), "a was sent its change: {:?}", a.asked());
        assert_eq!(g.unsent().unwrap().waiting, 0);
    }

    /// A group's offline bridge asks the server of the parked song's member whether it is back, not
    /// another member's.
    #[test]
    fn a_groups_bridge_waits_for_the_parked_songs_member() {
        let (_dir, g, a, b) = saved_group();
        let key = |source: &str, id: &str| ItemKey { source: Some(source.into()), id: id.into() };
        let s = &g.core.session;
        s.set(vec![key("a", "1"), key("a", "2")], Some(0), false, None);
        s.edit_splice(|p| p.bridge(vec![key("b", "dl")]), vec![]);
        assert_eq!(s.bridge_state().parked, Some(key("a", "1")));
        b.answer(crate::client::tests::OK);
        assert!(block(g.bridge_network_changed()).is_none(), "a is still gone");
        assert!(a.asked().iter().any(|u| u.contains("/rest/ping")), "a asked: {:?}", a.asked());
        a.answer(crate::client::tests::OK);
        assert!(block(g.bridge_network_changed()).is_some(), "a is back");
    }

    /// Autofill by artist in a group plays the artist's top songs from the seed's member.
    #[test]
    fn artist_autofill_asks_the_seeds_member_for_top_songs() {
        let (_dir, g, a, _b) = saved_group();
        let seed = crate::Song { id: "s".into(), title: "S".into(), artist: "Ann".into(), artist_id: Some("ar".into()), source: Some("a".into()), ..Default::default() };
        g.core.session.register(vec![seed.clone()]);
        g.core.session.set(vec![crate::Keyed::key(&seed)], Some(0), false, None);
        a.answer(r#"{"subsonic-response":{"status":"ok","topSongs":{"song":[{"id":"t1","title":"T1","artist":"Ann","isDir":false}]}}}"#);
        let got = block(g.autofill_as(Some(crate::settings::AutoFillKind::Songs), crate::settings::AutoFillBasis::Artist, false));
        assert_eq!(ids(&got.songs), [("t1", Some("a"))], "asked: {:?}", a.asked());
    }

    /// A refresh drops the pages a group's members keep for it: Home's shelves ask their servers again.
    #[test]
    fn a_refresh_drops_the_pages_members_keep() {
        let (_dir, g, a, _b) = saved_group();
        let albums = |names: &[&str]| {
            let v: Vec<String> = names.iter().map(|n| format!(r#"{{"id":"{n}","name":"{n}","artist":"Ann"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{}]}}}}}}"#, v.join(","))
        };
        let shown = || match block(g.cached_or_fetched_merged(Read::AlbumList { kind: crate::browse::AlbumSort::Newest, size: 10, offset: 0, genre: None })) {
            Ok(Some(Page::Albums { v })) => v.into_iter().map(|a| a.name).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        a.answer(&albums(&["x-1"]));
        assert_eq!(shown(), ["x-1"], "{:?}", a.asked());
        a.answer(&albums(&["x-1", "x-2"]));
        g.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        assert_eq!(shown(), ["x-1", "x-2"], "asked again: {:?}", a.asked());
    }

    /// Download Library in a group queues the songs of its members' indexes, each from its member; a
    /// service's rows a page showed are no library.
    #[test]
    fn download_library_queues_every_members_index() {
        let (_dir, g) = indexed_group();
        let mut queued: Vec<String> = block(g.clone().prepare_account_downloads()).unwrap().queue(false).unwrap().fresh.iter().map(|k| k.text().into_owned()).collect();
        queued.sort();
        let key = |source: &str, id: &str| ItemKey { source: Some(source.into()), id: id.into() }.text().into_owned();
        let mut want = vec![key("a", "1"), key("a", "2"), key("b", "1"), key("b", "9")];
        want.sort();
        assert_eq!(queued, want);
    }

    /// A group's favorites are kept downloaded in each source's own rows, also in one with none yet.
    #[test]
    fn a_groups_favorites_are_kept_in_each_source() {
        let (_dir, g, a, b) = saved_group();
        let key = |m: &str, id: &str| ItemKey { source: Some(m.into()), id: id.into() };
        let loved = |ids: &[&str]| {
            let v: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","starred2":{{"song":[{}]}}}}}}"#, v.join(","))
        };
        let first = crate::Song { id: "s1".into(), source: Some("a".into()), ..Default::default() };
        let change = g.core.download_playlist(crate::transfers::favorites_kept_id(), vec![first]).unwrap();
        assert_eq!(change.queued.fresh, [key("a", "s1")]);
        // This group's database is its own; the app's sources share one, with the row just queued.
        g.core.source("a").unwrap().core.db.lock().execute("INSERT INTO downloads(server, id, ts) VALUES(sid(), 's1', 0)", []).unwrap();
        b.answer(&loved(&["t1"]));
        let change = block(g.kept_favorites_written(Some("b".into()))).unwrap();
        assert_eq!((change.queued.fresh, change.gone), (vec![key("b", "t1")], vec![]));
        a.answer(&loved(&["s2"]));
        let change = block(g.kept_favorites_written(Some("a".into()))).unwrap();
        assert_eq!((change.queued.fresh, change.gone), (vec![key("a", "s2")], vec![key("a", "s1")]));
    }

    /// A playlist a member keeps downloaded stays kept through its group: the group's look finds the songs
    /// added to it, and a song taken out of it in the group goes, named by its member.
    #[test]
    fn a_members_kept_playlist_is_kept_through_its_group() {
        let (_dir, g, a, _b) = saved_group();
        let playlist = |ids: &[&str]| {
            let v: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}","title":"{id}","isDir":false}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"pl","name":"P","entry":[{}]}}}}}}"#, v.join(","))
        };
        let key = |id: &str| ItemKey { source: Some("a".into()), id: id.into() };
        g.core.source("a").unwrap().core.download_playlist("pl".into(), vec![crate::Song { id: "s1".into(), ..Default::default() }]).unwrap();
        a.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"pl","name":"P"}]}}}"#);
        a.answer(&playlist(&["s1", "s2"]));
        let change = block(g.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap();
        assert!(change.queued.fresh.contains(&key("s2")), "{change:?}");
        a.answer(crate::client::tests::OK);
        a.answer(&playlist(&["s2"]));
        let listed = crate::Playlist { id: "pl".into(), source: Some("a".into()), ..Default::default() };
        let taken_out = PlaylistChange::Edit { songs: vec!["s1".into(), "s2".into()], index: 0, edit: crate::menus::PlaylistEdit::Remove };
        let Ok(PlaylistChanged::Done { kept }) = block(g.clone().playlist_change(listed, taken_out)) else { panic!("changed") };
        assert_eq!(kept.gone, [key("s1")]);
    }

    /// A queue saved with a member's songs restores without them once that member is removed: the place
    /// goes to the next song kept in play order, from its start; the order and the marks follow.
    #[test]
    fn a_saved_queue_restores_without_a_member_removed() {
        let (_dir, g, _a, _b) = saved_group();
        let song = |source: &str, id: &str| crate::Song { id: id.into(), source: Some(source.into()), ..Default::default() };
        g.core.save_queue(crate::PlayQueue { songs: vec![song("b", "1")], ..Default::default() }).unwrap();
        assert!(g.core.queue_saved().unwrap());
        b_removed(&g);
        assert!(!g.core.queue_saved().unwrap(), "a cold play press has nothing to resume");
        assert!(g.core.load_queue().unwrap().songs.is_empty());
        let songs = vec![song("a", "1"), song("b", "1"), song("a", "2"), song("b", "2")];
        for (order, index, kept_order) in [(None, 1, None), (Some(vec![1, 3, 0, 2]), 0, Some(vec![0, 1]))] {
            g.core.save_queue(crate::PlayQueue { songs: songs.clone(), index: 1, position_ms: 5000, order, queued: vec![2, 3], ..Default::default() }).unwrap();
            assert!(g.core.queue_saved().unwrap(), "another member's songs still resume");
            let q = g.core.load_queue().unwrap();
            let keys: Vec<ItemKey> = q.songs.iter().map(crate::Keyed::key).collect();
            assert_eq!(keys, [ItemKey { source: Some("a".into()), id: "1".into() }, ItemKey { source: Some("a".into()), id: "2".into() }]);
            assert_eq!((q.index, q.position_ms, q.order, q.queued), (index, 0, kept_order, vec![1]));
        }
    }

    #[test]
    fn search_shows_a_fast_member_while_the_first_is_waiting() {
        use std::{future::Future, task::{Context, Waker}};
        let (_dir, group, a, b) = saved_group();
        *a.held.lock() = true;
        for (wire, id) in [(&a, "a"), (&b, "b")] {
            wire.route("search3", &format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"artist":[{{"id":"{id}","name":"Band {id}"}}]}}}}}}"#));
        }
        let session = crate::search::SearchSession::new();
        session.typed("band".into());
        let (send, seen) = std::sync::mpsc::channel();
        let mut ask = std::pin::pin!(session.ask_each(group, "band".into(), |view| send.send(view.answer).unwrap()));
        assert!(ask.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        let early = seen.try_recv().expect("second member already answered");
        assert_eq!(early.result().unwrap().artists[0].source.as_deref(), Some("b"));
        a.release();
        let done = block(ask).unwrap().unwrap();
        assert_eq!(done.answer.result().unwrap().artists.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    /// With one member down, what the others found joins the index's matches after a moment, below them.
    #[test]
    fn a_member_that_is_down_holds_back_no_ones_matches() {
        let (_dir, g, a, b) = saved_group();
        let songs = |ids: &[&str]| {
            let songs: Vec<_> = ids.iter().map(|id| serde_json::json!({"id":id,"title":"One","artist":"Fay","album":id,"duration":61})).collect();
            serde_json::json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string()
        };
        let own = g.core.source("b").unwrap();
        crate::db::index(&mut own.core.db.lock(), &[], &[], &[crate::Song { id: "in-b".into(), title: "One".into(), artist: "Fay".into(), album: "in-b".into(), duration: 61, ..Default::default() }]).unwrap();
        *a.held.lock() = true;
        // By request: the playlists are asked for at the same time.
        a.route("search3", &songs(&["in-a"]));
        b.route("search3", &songs(&["new-b", "in-b"]));
        let search = crate::search::SearchSession::new();
        let ids = |v: &crate::search::SearchView| v.answer.result().map(|r| r.songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
        assert_eq!(ids(&search.typed_with_index(g.core.clone(), "one".into())), ["in-b"]);
        let (send, seen) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let asked = s.spawn(|| block(search.ask_each(g.clone(), "one".into(), |v| send.send(ids(&v)).unwrap())).unwrap().unwrap());
            assert_eq!(seen.recv().unwrap(), ["in-b", "new-b"], "what is shown stays where it is");
            a.release();
            let mut all = ids(&asked.join().unwrap());
            all.sort();
            assert_eq!(all, ["in-a", "in-b", "new-b"]);
        });
    }

    /// A group's search shows what its members found though one of them fails, finds nothing, or
    /// answers with an error or with what is no answer.
    #[test]
    fn a_groups_search_shows_what_answering_members_found() {
        let found = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"in-a","title":"One","artist":"Fay","album":"Fakes","duration":61}]}}}"#;
        type Answer = fn(&Fake);
        let b_answers: [(&str, Answer); 4] = [
            ("fails", |b| b.fail(nori_net::transport::FailureKind::Connect)),
            ("finds nothing", |b| b.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#)),
            ("errs", |b| b.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":0,"message":"no"}}}"#)),
            ("garbles", |b| b.answer("<html>")),
        ];
        for (what, b_answers) in b_answers {
            let (_dir, g, a, b) = saved_group();
            a.answer(found);
            b_answers(&b);
            let search = crate::search::SearchSession::new();
            search.typed("one".into());
            let view = block(search.ask(g.clone(), "one".into())).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            let crate::search::SearchShown::Found { result } = view.expect("still the query").answer else { panic!("{what}: not answered") };
            assert_eq!(result.songs.iter().map(|s| (s.id.as_str(), s.source.as_deref())).collect::<Vec<_>>(), [("in-a", Some("a"))], "{what}");
        }
    }

    /// A group of two services (`a` and `b`, the fake provider's, both signed in): its own core holds no
    /// music.
    fn group() -> (Arc<Client>, Arc<Client>, Arc<Client>) {
        let (g, _) = client(NetProfile::default());
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        assert!(g.core.rules().sections.is_empty() && !g.core.rules().playlists, "nothing before its members open");
        let member = |id: &str| {
            let c = crate::providers::fake::source(String::new(), id);
            block(c.sign_in("let me in".into()));
            g.core.source_added(id.into(), c.clone()).unwrap();
            c
        };
        let (a, b) = (member("a"), member("b"));
        (g, a, b)
    }

    /// A group of two accounts kept in one database, each with an index of its own: `a` holds "Ash" (rock,
    /// 1994) and "Coal" (rock, 2001), `b` "Birch" (jazz, 1994) and a longer "Ash" of its own; and a service,
    /// `yt`, which keeps no index: only a row a page of it showed.
    fn indexed_group() -> (nori_testdir::TempDir, Arc<Client>) {
        use crate::history::tests::song;
        let dir = nori_testdir::TempDir::new("sources-indexed-group");
        let db = dir.join("nori.db").display().to_string();
        let g = plain(&db, "g", crate::browse::profile_rules(false));
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let member = |id: &str, indexed: bool, songs: &[crate::Song]| {
            let c = plain(&db, id, crate::browse::ProfileRules { indexed, ..crate::browse::profile_rules(false) });
            crate::db::index(&mut c.core.db.lock(), &[], &[], songs).unwrap();
            g.core.source_added(id.into(), c).unwrap();
        };
        member("a", true, &[song("1", "Ash", "Elm", "Wood", "Rock", 1994), song("2", "Coal", "Elm", "Wood", "rock", 2001)]);
        member("b", true, &[song("1", "Birch", "Oak", "Leaf", "Jazz", 1994), crate::Song { duration: 300, ..song("9", "Ash", "Elm", "Wood", "Rock", 1994) }]);
        member("yt", false, &[song("f-1", "Seen", "Fir", "Page", "Pop", 1970)]);
        (dir, g)
    }

    #[test]
    fn group_stats_keep_artist_and_album_ids_with_their_source() {
        use crate::browse::{StatsPeriod, StatsSource};
        use crate::history::tests::{listen, song, DAY};
        use crate::history::{server_plays_keep, ServerPlay};

        let (_dir, g) = indexed_group();
        let start = crate::db::now_ms() - DAY;
        for (member, id, artist, album) in [("a", 42, "Elm", "Wood"), ("a", 43, "Elm", "Wood"), ("b", 42, "Oak", "Leaf")] {
            let c = g.core.source(member).unwrap();
            let track = crate::Song { artist_id: Some("7".into()), album_id: Some("9".into()), ..song(&id.to_string(), "Track", artist, album, "Rock", 2000) };
            let at_ms = start + id * 1000;
            listen(&c.core, &track, at_ms);
            server_plays_keep(&mut c.core.db.lock(), &[ServerPlay { id, song_id: track.id, at_ms }], false).unwrap();
        }

        for source in [StatsSource::Device, StatsSource::ServerAccount] {
            let stats = block(g.listening_stats(StatsPeriod::AllTime, source, 0, false)).unwrap().stats;
            assert_eq!((stats.distinct_songs, stats.distinct_artists, stats.distinct_albums), (3, 2, 2));
            for (list, id, first, second) in [(&stats.top_artists, "7", "Elm", "Oak"), (&stats.top_albums, "9", "Wood", "Leaf")] {
                let ranks: Vec<_> = list.iter().map(|e| (e.source.as_deref(), e.id.as_str(), e.name.as_str(), e.plays, e.listened_ms)).collect();
                assert_eq!(ranks, [(Some("a"), id, first, 2, 400_000), (Some("b"), id, second, 1, 200_000)]);
            }
            assert_eq!((stats.top_genres.len(), stats.top_genres[0].plays), (1, 3));
        }
    }

    /// A group's songs list read a page at a time over many songs of one title in two members: every song
    /// shows once, none twice or never, as the pages go on.
    #[test]
    fn a_groups_pages_go_on_through_ties() {
        use crate::history::tests::song;
        let dir = nori_testdir::TempDir::new("sources-group-ties");
        let db = dir.join("nori.db").display().to_string();
        let g = plain(&db, "g", crate::browse::profile_rules(false));
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let page = crate::browse::SONG_PAGE as usize;
        for (id, n) in [("a", page + 30), ("b", page - 20)] {
            let c = plain(&db, id, crate::browse::profile_rules(false));
            let songs: Vec<crate::Song> = (0..n).map(|k| crate::Song { duration: 100 + k as u32, ..song(&format!("{id}-{k}"), "Same", "Elm", "Wood", "", 2000) }).collect();
            crate::db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
            g.core.source_added(id.into(), c).unwrap();
        }
        let mut seen = Vec::new();
        for offset in (0..).step_by(page) {
            let got = block(g.songs_listed("TITLE".into(), false, false, 0, 0, offset as u32)).unwrap();
            seen.extend(got.songs.iter().map(|s| (s.source.clone().unwrap_or_default(), s.id.clone())));
            if got.exhausted {
                break;
            }
        }
        let all = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!((all, seen.len()), (2 * page + 10, 2 * page + 10), "each song once");
    }

    /// A group keeps no index of its own: its songs list, genres, decades, their pages, the index's size
    /// and the offline search are its indexed members', each item naming its member.
    #[test]
    fn a_groups_index_is_its_indexed_members() {
        let (_dir, g) = indexed_group();
        let named = |songs: &[crate::Song]| songs.iter().map(|s| (s.title.clone(), s.source.clone().unwrap_or_default())).collect::<Vec<_>>();
        let of = |t: &str, m: &str| (t.to_string(), m.to_string());
        // Two songs of one title may come in either order.
        let sorted = |mut v: Vec<(String, String)>| {
            v.sort();
            v
        };
        let page = block(g.songs_listed("TITLE".into(), false, false, 0, 0, 0)).unwrap();
        let titles: Vec<&str> = page.songs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Ash", "Ash", "Birch", "Coal"], "by title across the members");
        assert_eq!(sorted(named(&page.songs)), [of("Ash", "a"), of("Ash", "b"), of("Birch", "b"), of("Coal", "a")], "each naming its member");
        let genres: Vec<(String, u32)> = g.core.genre_tiles(10).unwrap().into_iter().map(|t| (t.name.to_lowercase(), t.song_count)).collect();
        assert_eq!(genres, [("rock".to_string(), 3), ("jazz".to_string(), 1)], "the service's shown page is no index");
        let decades: Vec<(u32, u32)> = g.core.browse_decades().unwrap().into_iter().map(|d| (d.start, d.song_count)).collect();
        assert_eq!(decades, [(2000, 1), (1990, 3)]);
        assert_eq!(sorted(named(&block(g.genre_songs("ROCK".into())).unwrap())), [of("Ash", "a"), of("Ash", "b"), of("Coal", "a")], "a genre's page");
        assert_eq!(named(&g.core.decade_songs(1990).unwrap()).len(), 3, "a decade's page");
        assert_eq!(g.core.library_facets(false).unwrap().genres, ["Jazz", "Rock"], "the filters' values");
        assert_eq!(g.core.index_size().unwrap().songs, 4, "what offline search searches");
        let found = g.core.local_search("ash".into(), 10).unwrap();
        let mut hits = named(&found.songs);
        hits.sort();
        assert_eq!(hits, [of("Ash", "a"), of("Ash", "b")], "offline search finds each member's");
        assert!(g.core.local_search("seen".into(), 10).unwrap().songs.is_empty(), "not what a service's page showed");
    }

    #[test]
    fn group_search_keeps_each_members_rank_limits_and_covers() {
        let (dir, group) = indexed_group();
        let db = dir.join("nori.db").display().to_string();
        let index = |member: &Client, name: &str| {
            let mut c = member.core.db.lock();
            for (id, title) in [("1", "A long morning song"), ("2", "Morning morning"), ("3", "Morning sun"), ("4", "Morning sky")] {
                let cover_art = Some(format!("cover-{id}"));
                let artist = crate::Artist { id: id.into(), name: format!("{title} {name}"), cover_art: cover_art.clone(), ..Default::default() };
                let album = crate::Album { id: id.into(), name: artist.name.clone(), cover_art: cover_art.clone(), ..Default::default() };
                let song = crate::Song { id: id.into(), title: artist.name.clone(), cover_art, ..Default::default() };
                crate::db::index(&mut c, &[artist], &[album], &[song]).unwrap();
            }
            drop(c);
            member.core.mixed_playlist_create(format!("Morning {name}"), vec![]).unwrap();
        };
        index(&plain(&db, "outside", crate::browse::profile_rules(false)), "outside");
        for (id, member) in group.core.others().into_iter().rev() {
            index(&member, &id);
        }
        let mixed = group.core.mixed_playlist_create("Morning group".into(), vec![]).unwrap();
        let check = || {
            for limit in [0, 1, 2, 3, 10] {
                let mut expected = Vec::new();
                for id in ["a", "b"] {
                    let member = group.core.source(id).unwrap();
                    let found = member.core.local_search("mor".into(), limit).unwrap();
                    let Page::Found { v } = stamped(Page::Found { v: found }, id) else { unreachable!() };
                    expected.push(Sourced { kind: member.core.holds(), items: v });
                }
                let mut expected = merged_found(expected);
                expected.playlists.insert(0, mixed.clone());
                expected.playlists.truncate(limit as usize);
                let found = group.core.local_search("mor".into(), limit).unwrap();
                assert_eq!(found.artists, expected.artists);
                assert_eq!(found.albums, expected.albums);
                assert_eq!(found.songs, expected.songs);
                assert_eq!(found.playlists, expected.playlists);
            }
        };
        check();
        // Reopening b elsewhere must never return the old b rows still in the group's file.
        for path in [dir.join("other.db").display().to_string(), String::new()] {
            let other = plain(&path, "b", crate::browse::profile_rules(false));
            index(&other, "elsewhere");
            group.core.source_added("b".into(), other).unwrap();
            check();
        }
    }

    #[test]
    fn group_search_keeps_rank_ties_after_analyze() {
        let (_dir, group) = indexed_group();
        // Statistics from a small library can keep SQLite reading ties in ID order as it grows.
        // Bounded analysis collects stat1 without STAT4 evaluating sid() during query planning.
        group.core.db.lock().execute_batch("PRAGMA analysis_limit=100; ANALYZE items").unwrap();
        let mut expected = Vec::new();
        for id in ["a", "b"] {
            let member = group.core.source(id).unwrap();
            let songs: Vec<_> = (0..40).rev().map(|k| crate::Song {
                id: format!("s{k:02}"), title: format!("Morning {id} {k}"), ..Default::default()
            }).collect();
            crate::db::index(&mut member.core.db.lock(), &[], &[], &songs).unwrap();
            let found = member.core.local_search("mor".into(), 30).unwrap();
            expected.extend(found.songs.into_iter().map(|s| ItemKey { source: Some(id.into()), id: s.id }));
        }
        let found = group.core.local_search("mor".into(), 30).unwrap();
        assert_eq!(found.songs.iter().map(Keyed::key).collect::<Vec<_>>(), expected);
    }

    /// A group offers what its members do, and every item it lists names the member it comes from; it has
    /// no Home of its own beside its members'.
    #[test]
    fn a_groups_items_each_name_their_member() {
        let (g, _, _) = group();
        assert!(g.core.rules().playlists && g.core.rules().stars, "its members'");
        let Page::Found { v } = block(g.read_now(Read::Search { query: "o".into(), songs: 10, albums: 10, artists: 10 })).unwrap() else { panic!("found") };
        assert!(!v.songs.is_empty() && v.songs.iter().all(|s| s.source.is_some()), "{:?}", ids(&v.songs));
        let feeds: Vec<Option<String>> = g.home_feeds().into_iter().map(|(id, _)| id).collect();
        assert_eq!(feeds, [Some("a".to_string()), Some("b".to_string())], "its members' feeds alone");
        assert!(!g.core.any_empty_index(), "no index of its own to fill");
    }

    /// In a group each write goes to the member its item names; an item that lost its source reaches the
    /// group's own core, which changes nothing, so no member is written to in its place.
    #[test]
    fn a_groups_writes_go_to_the_member_an_item_names() {
        let (g, a, b) = group();
        let marked = |c: &Client| c.core.starred(crate::client::Starrable::Song, "f-1", false);
        block(g.clone().star_in(Some("b".into()), crate::client::Starrable::Song, "f-1".into(), true, Arc::new(Unseen))).unwrap();
        assert_eq!((marked(&a), marked(&b)), (false, true), "the favorite is b's");
        assert!(g.core.starred_in(Some("b".into()), crate::client::Starrable::Song, "f-1", false));
        assert!(block(g.clone().star_in(None, crate::client::Starrable::Song, "f-2".into(), true, Arc::new(Unseen))).is_err(), "a lost source is refused");
        let star = |c: &Client| c.core.starred(crate::client::Starrable::Song, "f-2", false);
        assert_eq!((star(&a), star(&b), star(&g)), (false, false, false), "and written nowhere");
        let lost = crate::Playlist { id: "f-own".into(), ..Default::default() };
        assert!(block(g.clone().playlist_change(lost, PlaylistChange::Details { name: "x".into(), cover: None })).is_err(), "a playlist that lost its source changes nowhere");
        assert!(block(g.clone().radio_in(None, "f-1".into())).is_err(), "nothing to read in the group itself");
    }

    /// A group's list pages, read as the clients read every page, with no source named, come from its
    /// members: its favorites are b's, its playlists both members'.
    #[test]
    fn a_groups_list_pages_come_from_its_members() {
        let (g, _, _) = group();
        block(g.clone().star_in(Some("b".into()), crate::client::Starrable::Song, "f-1".into(), true, Arc::new(Unseen))).unwrap();
        let mut favorites = Vec::new();
        block(g.clone().read_each_in(None, Read::StarredItems, |p| if let Page::StarredPage { v } = p { favorites = v.songs })).unwrap();
        assert_eq!(ids(&favorites), [("f-1", Some("b"))]);
        let mut playlists = Vec::new();
        block(g.clone().read_each_in(None, Read::PlaylistList, |p| if let Page::Playlists { v } = p { playlists = v.into_iter().map(|p| p.source).collect() })).unwrap();
        assert!(playlists.contains(&Some("a".to_string())) && playlists.contains(&Some("b".to_string())), "{playlists:?}");
    }

    /// A group's favorites, handed to the mixes as Home opens, are its members': a member's song starred
    /// in an earlier session shows its seal where its record (a restored queue's) says it is not, and the
    /// Favorites mix has it.
    #[test]
    fn a_groups_favorites_are_its_members_as_home_opens() {
        let (g, _, b) = group();
        block(g.clone().star_in(Some("b".into()), Starrable::Song, "f-1".into(), true, Arc::new(Unseen))).unwrap();
        b.core.forget_marks();
        let sealed = || g.core.starred_in(Some("b".into()), Starrable::Song, "f-1", false);
        assert!(!sealed(), "a new session marks nothing yet");
        let stored = g.mix_favourites_stored().unwrap();
        block(g.mix_favourites_refresh(stored.digest)).unwrap();
        assert!(sealed());
        assert_eq!(g.core.mix_cards(false).first().map(|t| t.id.as_str()), Some(crate::mixes::board::FAVOURITES_MIX));
    }

    /// The car lists a group's favorites and playlists from its members.
    #[test]
    fn a_groups_car_lists_come_from_its_members() {
        let (g, _, _) = group();
        block(g.clone().star_in(Some("b".into()), Starrable::Song, "f-1".into(), true, Arc::new(Unseen))).unwrap();
        let favorites = block(g.browse_children("starred".into(), 0, 100));
        assert_eq!(ids(&favorites.songs), [("f-1", Some("b"))]);
        let playlists = block(g.browse_children("playlists".into(), 0, 100));
        assert!(!playlists.failed && !playlists.folders.is_empty(), "{playlists:?}");
    }

    /// The car plays a member's artist from that member: Play and Shuffle of b's artist play b's songs,
    /// each saying it is b's.
    #[test]
    fn the_car_plays_a_members_artist_from_that_member() {
        let (g, _, _) = group();
        let folder = format!("artist:{}", ItemKey { source: Some("b".into()), id: "f-ar".into() }.text());
        for (action, shuffle) in [(crate::car::CarAction::Play, false), (crate::car::CarAction::Shuffle, true)] {
            let q = block(g.car_queue(crate::car::car_action_row(folder.clone(), action))).unwrap();
            assert_eq!(ids(&q.songs), [("f-1", Some("b")), ("f-2", Some("b"))], "{action:?}");
            assert_eq!(q.shuffle, shuffle, "{action:?}");
        }
    }

    /// A group with a library among its members has the library's rows in the car, as the phone's Home
    /// has: Home the members' recently played and added albums, not a Home of the group's own, which it
    /// lacks; Library every list.
    #[test]
    fn a_group_with_a_library_has_its_rows_in_the_car() {
        let (g, a, _) = group();
        a.core.set_rules(crate::browse::ProfileRules { feed: false, ..a.core.rules() });
        let home = block(g.browse_children("home".into(), 0, 100));
        let albums: Vec<(String, Option<crate::car::CarGroup>)> = home.folders.into_iter().filter(|f| f.media == crate::car::CarMedia::Album).map(|f| (f.id, f.group)).collect();
        let shelf = |group: crate::car::CarGroup| ["f-b", "f-al"].map(|id| (format!("album:{}", ItemKey { source: Some("a".into()), id: id.into() }.text()), Some(group)));
        assert_eq!(albums, [shelf(crate::car::CarGroup::RecentlyPlayed), shelf(crate::car::CarGroup::RecentlyAdded)].concat());
        let library: Vec<String> = block(g.browse_children("library".into(), 0, 100)).folders.into_iter().map(|f| f.id).collect();
        assert_eq!(library, crate::car::library().into_iter().map(|f| f.id).collect::<Vec<_>>());
        let featured = block(g.featured_albums(10)).unwrap();
        let mut featured: Vec<(&str, Option<&str>)> = featured.iter().map(|a| (a.id.as_str(), a.source.as_deref())).collect();
        featured.sort();
        assert_eq!(featured, [("f-al", Some("a")), ("f-b", Some("a"))], "the widget's albums are the library's");
    }

    /// A group of services has their Homes in the car, each song saying its member: a song both have shows
    /// for each.
    #[test]
    fn a_group_of_services_has_their_homes_in_the_car() {
        let (g, _, _) = group();
        let home = block(g.browse_children("home".into(), 0, 100));
        assert_eq!(ids(&home.songs), [("f-1", Some("a")), ("f-2", Some("a")), ("f-1", Some("b")), ("f-2", Some("b"))]);
    }

    /// A genre is every source's. In a group, the car's genre row, a spoken genre, the genre page and
    /// autofill by genre play the members' songs, each saying its member; a song both members have shows
    /// once, the first member's. A server's genre page has another source's songs after its own.
    #[test]
    fn a_genre_comes_from_every_source() {
        let (g, _, _) = group();
        let theirs = [("f-1", Some("a")), ("f-2", Some("a"))];
        let spoken = crate::car::VoiceAsk { query: "fakery".into(), focus: crate::car::VoiceFocus::Genre, genre: Some("Fakery".into()), ..Default::default() };
        for (what, songs) in [
            ("car row", block(g.car_queue(crate::car::car_action_row("genre:Fakery".into(), crate::car::CarAction::Play))).unwrap().songs),
            ("spoken", block(g.car_voice(spoken)).songs),
            ("genre page", block(g.genre_songs("Fakery".into())).unwrap()),
        ] {
            assert_eq!(ids(&songs), theirs, "{what}");
        }
        // A genre each member has its own songs of, more than a page: whole, every member's.
        let spoken = crate::car::VoiceAsk { query: "wide".into(), focus: crate::car::VoiceFocus::Genre, genre: Some("Wide".into()), ..Default::default() };
        let each = |songs: &[crate::Song]| ["a", "b"].map(|m| songs.iter().filter(|s| s.source.as_deref() == Some(m)).count());
        let wide = crate::providers::fake::WIDE;
        for (what, songs) in [
            ("car row", block(g.car_queue(crate::car::car_action_row("genre:Wide".into(), crate::car::CarAction::Play))).unwrap().songs),
            ("spoken", block(g.car_voice(spoken)).songs),
            ("genre page", block(g.genre_songs("Wide".into())).unwrap()),
        ] {
            assert_eq!(each(&songs), [wide, wide], "{what}: every song of each member");
        }

        let dir = nori_testdir::TempDir::new("sources-genre-autofill");
        g.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
        let saved = |id: &str, kind, members: &[&str]| SavedServer { id: id.into(), kind, members: members.iter().map(|m| m.to_string()).collect(), ..Default::default() };
        let servers = vec![saved("t", crate::settings::ServerKind::Group, &["a", "b"]), saved("a", Default::default(), &[]), saved("b", Default::default(), &[])];
        g.settings().change(|p| crate::settings::StoredPrefs { servers: servers.clone(), auto_fill: Some(crate::settings::AutoFillKind::Songs), auto_fill_basis: crate::settings::AutoFillBasis::Genre, ..p.clone() }).expect("autofill by genre");
        let seed = crate::Song { id: "seed".into(), title: "Seed".into(), genre: Some("Fakery".into()), source: Some("b".into()), ..Default::default() };
        g.core.session.register(vec![seed.clone()]);
        g.core.session.set(vec![seed.key()], Some(0), false, None);
        let mut filled = std::sync::Arc::unwrap_or_clone(block(g.autofill())).songs;
        filled.sort_by(|x, y| x.id.cmp(&y.id));
        assert_eq!(ids(&filled), theirs, "autofill");

        let (c, wire) = merged();
        wire.answer(r#"{"subsonic-response":{"status":"ok","songsByGenre":{"song":[{"id":"nd-g","title":"Three","isDir":false}]}}}"#);
        assert_eq!(ids(&block(c.genre_songs("Fakery".into())).unwrap()), [("nd-g", None), ("f-1", Some("yt")), ("f-2", Some("yt"))]);
    }

    /// A new playlist with nothing in it yet goes to the group's first member that makes playlists; one of
    /// a member's songs, to that member; songs of both, to nori's own.
    #[test]
    fn a_groups_new_playlist_goes_to_its_first_member_that_makes_them() {
        let (g, a, _) = group();
        assert_eq!(g.new_playlist_in(Vec::new()), Some(NewPlaylist::InSource { source: Some("a".into()) }));
        a.core.set_rules(crate::browse::ProfileRules { playlists: false, ..a.core.rules() });
        assert_eq!(g.new_playlist_in(Vec::new()), Some(NewPlaylist::InSource { source: Some("b".into()) }), "a makes none");
        let of = |id: &str| crate::Song { id: "f-1".into(), source: Some(id.into()), ..Default::default() };
        assert_eq!(g.new_playlist_in(vec![of("b")]), Some(NewPlaylist::InSource { source: Some("b".into()) }));
        assert_eq!(g.new_playlist_in(vec![of("a"), of("b")]), Some(NewPlaylist::Mixed));
    }

    /// A second account's stations are listed after the profile's own, each naming its source; one plays
    /// from its own address, is deleted where it is, and a new one goes to the profile's own server.
    #[test]
    fn stations_of_two_accounts() {
        let (_dir, home, own_wire, _second, their_wire) = two_accounts();
        let stations = |id: &str, name: &str| {
            format!(r#"{{"subsonic-response":{{"status":"ok","internetRadioStations":{{"internetRadioStation":[{{"id":"{id}","name":"{name}","streamUrl":"http://{id}.example/live"}}]}}}}}}"#)
        };
        own_wire.answer(&stations("r1", "Ours"));
        their_wire.answer(&stations("r1", "Theirs"));
        let Page::Stations { v } = block(home.read_now(Read::RadioList)).unwrap() else { panic!("not stations") };
        assert_eq!(v.iter().map(|s| (s.name.as_str(), s.source.as_deref())).collect::<Vec<_>>(), [("Ours", None), ("Theirs", Some("acct2"))]);

        let song = v[1].song();
        home.core.session.register(vec![song.clone()]);
        assert_eq!(home.resolve_now(&song.key()).unwrap().url, "http://r1.example/live");

        their_wire.answer(crate::client::tests::OK);
        block(home.clone().station_delete(v[1].clone())).unwrap();
        assert!(their_wire.asked().last().unwrap().contains("deleteInternetRadioStation"), "in its own source");
        own_wire.answer(crate::client::tests::OK);
        block(home.clone().station_create(" New ".into(), " http://new.example ".into())).unwrap();
        let sent = own_wire.asked().last().unwrap().clone();
        assert!(sent.contains("createInternetRadioStation") && sent.contains("name=New&"), "{sent}");
    }

    /// Star marks no screen shows.
    struct Unseen;

    impl crate::library::StarsShown for Unseen {
        fn moved(&self) {}
    }

    /// Android's Home over `c`, its lists read each time the marks move: the songs its favorites show
    /// then, and how many times the servers were asked for a list of favorites by then.
    struct HeartsHome {
        c: Arc<Client>,
        wires: Vec<Arc<Fake>>,
        seen: parking_lot::Mutex<Vec<(Vec<String>, usize)>>,
    }

    struct Songs(parking_lot::Mutex<Vec<String>>);

    impl crate::library::PageShown for Songs {
        fn show(&self, page: Page) {
            if let Page::StarredPage { v } = page {
                *self.0.lock() = v.songs.into_iter().map(|s| s.id).collect();
            }
        }
    }

    impl HeartsHome {
        /// Home open for ten minutes, the servers listing song `s1` and album `fa`.
        fn aged(c: Arc<Client>, wires: Vec<Arc<Fake>>) -> Arc<HeartsHome> {
            let home = Arc::new(HeartsHome { c, wires, seen: Default::default() });
            home.list("s1");
            home.wires.iter().for_each(|w| w.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"fa","name":"Fa"}]}}}"#));
            home.read();
            home.age();
            home
        }

        fn list(&self, songs: &str) {
            let songs: Vec<String> = songs.split_whitespace().map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#)).collect();
            for w in &self.wires {
                w.unroute("getStarred2");
                w.route("getStarred2", &format!(r#"{{"subsonic-response":{{"status":"ok","starred2":{{"song":[{}]}}}}}}"#, songs.join(",")));
            }
        }

        fn age(&self) {
            for c in self.c.core.others().into_iter().map(|(_, c)| c).chain([self.c.clone()]) {
                c.core.db.lock().execute("UPDATE cache SET ts = ts - 600000", []).unwrap();
            }
        }

        fn asked(&self) -> usize {
            self.wires.iter().flat_map(|w| w.asked()).filter(|u| u.contains("getStarred2") || u.contains("getAlbumList2")).count()
        }

        /// The favorites' tile, the Starred row and the Favorites page.
        fn read(&self) {
            let handed = self.c.mix_favourites_stored().unwrap();
            if !handed.fresh {
                block(self.c.mix_favourites_refresh(handed.digest)).unwrap();
            }
            let shown = Arc::new(Songs(Default::default()));
            block(self.c.read_cached(Read::FavouriteAlbums { size: 20 }, shown.clone())).unwrap();
            block(self.c.read_cached(Read::StarredItems, shown.clone())).unwrap();
            let songs = shown.0.lock().clone();
            self.seen.lock().push((songs, self.asked()));
        }

        /// What was read since the last call: each time's songs, and how many lists it asked for.
        fn reads(&self, before: usize) -> Vec<(String, usize)> {
            let mut before = before;
            self.seen.lock().drain(..).map(|(songs, asked)| (songs.join(" "), asked - std::mem::replace(&mut before, asked))).collect()
        }
    }

    impl crate::library::StarsShown for HeartsHome {
        fn moved(&self) {
            self.read();
        }
    }

    fn read(songs: &str, asked: usize) -> (String, usize) {
        (songs.into(), asked)
    }

    /// The lists of favorites are asked for once a heart's write is done, not as it is pressed too: the
    /// server doesn't have the heart yet then.
    #[test]
    fn a_heart_asks_for_the_favorites_once_the_server_has_it() {
        let refused = r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#;
        let (c, wire) = client(NetProfile { url: "h".into(), ..Default::default() });
        let home = HeartsHome::aged(c.clone(), vec![wire.clone()]);
        c.core.session.register(vec![crate::Song { id: "s2".into(), title: "Two".into(), ..Default::default() }]);
        let heart = |id: &str, on: bool, answer: &str, listed: &str| {
            home.seen.lock().clear();
            home.age();
            let before = home.asked();
            home.list(listed);
            wire.answer(answer);
            let sent = block(c.clone().star_in(None, Starrable::Song, id.into(), on, home.clone()));
            // As Android does after a heart.
            if sent.is_ok() {
                home.read();
            }
            home.reads(before)
        };
        assert_eq!(heart("s2", true, crate::client::tests::OK, "s2 s1"), [read("s2 s1", 0), read("s2 s1", 2)], "two lists");
        assert_eq!(heart("s1", false, crate::client::tests::OK, "s2"), [read("s2", 0), read("s2", 2)]);
        assert_eq!(heart("s3", true, crate::client::tests::OK, "s3 s2"), [read("s2", 0), read("s3 s2", 2)], "one nori has no record of");
        assert_eq!(heart("s2", false, refused, "s3 s2"), [read("s3", 0), read("s3 s2", 2)], "a refused one comes back");

        // Given up halfway, and marked by another device: nothing is on its way.
        *wire.held_route.lock() = Some("/star?".into());
        {
            let mut star = std::pin::pin!(c.clone().star_in(None, Starrable::Song, "s4".into(), true, home.clone()));
            assert!(std::future::Future::poll(star.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            home.seen.lock().clear();
            home.age();
            let before = home.asked();
            home.read();
            assert_eq!(home.reads(before), [read("s3 s2", 0)], "still on its way");
        }
        let before = home.asked();
        c.core.stars.lock().insert(Starrable::Song, "s5".into(), true);
        home.read();
        assert_eq!(home.reads(before), [read("s3 s2", 2)]);
    }

    /// Favorites never read are asked for as a heart is pressed; a client that reads only then, as the
    /// marks move, always asks.
    #[test]
    fn a_heart_leaves_other_reads_asking() {
        let (c, wire) = client(NetProfile { url: "h".into(), ..Default::default() });
        wire.route("getStarred2", r#"{"subsonic-response":{"status":"ok","starred2":{}}}"#);
        *wire.held_route.lock() = Some("/star?".into());
        let mut star = std::pin::pin!(c.clone().star_in(None, Starrable::Song, "s".into(), true, Arc::new(Unseen)));
        assert!(std::future::Future::poll(star.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        let asked = || wire.asked().iter().filter(|u| u.contains("getStarred2")).count();
        block(c.read_cached(Read::StarredItems, Arc::new(Songs(Default::default())))).unwrap();
        assert_eq!(asked(), 1, "nothing kept");
        c.core.cache_stale("page:starred").unwrap();
        block(c.read_each(Read::StarredItems, |_| {})).unwrap();
        assert_eq!(asked(), 2);
    }

    /// A heart of a member's song holds the group's favorites back the same way.
    #[test]
    fn a_members_heart_asks_for_the_groups_favorites_once() {
        let (_dir, g, a, b) = saved_group();
        let home = HeartsHome::aged(g.clone(), vec![a, b.clone()]);
        home.seen.lock().clear();
        let before = home.asked();
        b.answer(crate::client::tests::OK);
        block(g.clone().star_in(Some("b".into()), Starrable::Song, "s2".into(), true, home.clone())).unwrap();
        home.read();
        let asked: Vec<usize> = home.reads(before).into_iter().map(|(_, asked)| asked).collect();
        assert_eq!(asked, [0, 4], "two lists of two servers");
    }

    /// Only an album's heart changes which albums the Starred row lists.
    #[test]
    fn a_songs_heart_leaves_the_starred_albums_fresh() {
        let (c, wire) = client(NetProfile { url: "h".into(), ..Default::default() });
        wire.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[]}}}"#);
        wire.route("/star?", crate::client::tests::OK);
        let row = Read::FavouriteAlbums { size: 20 };
        block(c.read_each(row.clone(), |_| {})).unwrap();
        for (kind, fresh) in [(Starrable::Song, true), (Starrable::Album, false)] {
            block(c.clone().star_in(None, kind, "x".into(), true, Arc::new(Unseen))).unwrap();
            assert_eq!(c.read_stored(row.clone()).unwrap().fresh, fresh, "{kind:?}");
        }
    }

    /// Song `1` of the profile's own account and song `1` of its second account.
    fn both() -> (crate::Song, crate::Song) {
        let own = crate::Song { id: "1".into(), title: "Mine".into(), duration: 100, ..Default::default() };
        let theirs = crate::Song { title: "Theirs".into(), source: Some("acct2".into()), ..own.clone() };
        (own, theirs)
    }

    /// One id in two sources is two songs to the queue: both stay queued, each listed as itself, its play
    /// and now playing told to its own account, its favorite sent there, and the queue saved and opened
    /// again with both; a queue saved before sources were kept loads as the profile's own.
    #[test]
    fn one_id_in_two_accounts_is_two_songs() {
        use crate::scrobble::TrackChange;
        let (_dir, home, own_wire, second, their_wire) = two_accounts();
        let (own, theirs) = both();
        let session = &home.core.session;
        session.register(vec![own.clone(), theirs.clone()]);
        session.set(vec![own.key(), theirs.key()], Some(0), false, None);
        let titles = |songs: &[crate::Song]| songs.iter().map(|s| (s.title.clone(), s.source.clone())).collect::<Vec<_>>();
        let listed = vec![("Mine".to_string(), None), ("Theirs".to_string(), Some("acct2".to_string()))];
        assert_eq!(titles(&session.view(0).songs), listed, "each listed as itself");

        // Each play and now playing goes to the song's own account.
        session.scrobble_track(Some(own.key()), TrackChange::Moved, true, 0, 1_000, 0);
        let sent = session.scrobble_track(Some(theirs.key()), TrackChange::Moved, true, 60_000, 61_000, 0);
        assert_eq!((sent.counted.as_ref().map(|s| s.title.as_str()), sent.playing.as_ref().map(|s| s.title.as_str())), (Some("Mine"), Some("Theirs")));
        own_wire.answer(crate::client::tests::OK);
        their_wire.answer(crate::client::tests::OK);
        block(home.scrobble(sent));
        let told = |wire: &Fake| wire.asked().into_iter().filter(|u| u.contains("/rest/scrobble?")).collect::<Vec<_>>();
        let (to_own, to_theirs) = (told(&own_wire), told(&their_wire));
        assert!(to_own.len() == 1 && to_own[0].contains("u=u&") && to_own[0].contains("submission=true"), "the play of Mine, to its account: {to_own:?}");
        assert!(to_theirs.len() == 1 && to_theirs[0].contains("u=v&") && to_theirs[0].contains("submission=false"), "Theirs now playing, to its account: {to_theirs:?}");

        // A favorite from the player goes to the playing song's account.
        their_wire.answer(crate::client::tests::OK);
        let playing = session.song(&theirs.key()).unwrap();
        block(home.clone().star_in(playing.source.clone(), Starrable::Song, playing.id, true, Arc::new(Unseen))).unwrap();
        assert!(their_wire.asked().iter().any(|u| u.contains("/rest/star?") && u.contains("id=1")) && !own_wire.asked().iter().any(|u| u.contains("/rest/star?")), "starred where Theirs is");

        // Removing one leaves the other; its undo puts back the one taken out.
        session.remove(0, 1);
        assert_eq!(session.playlist(|p| p.ids().to_vec()), [theirs.key()]);
        assert_eq!(session.restore(own.key()).at, Some(0));
        assert_eq!(session.playlist(|p| p.ids().to_vec()), [own.key(), theirs.key()]);

        // Saved and opened again: both, each with its source.
        home.core.playlist_save(0).unwrap();
        let saved = home.core.load_queue().unwrap();
        assert_eq!(titles(&saved.songs), listed);
        assert_eq!(saved.songs.iter().map(crate::Keyed::key).collect::<Vec<_>>(), [own.key(), theirs.key()]);
        let stored: Vec<Option<String>> = {
            let c = home.core.db.lock();
            let mut st = c.prepare("SELECT json_extract(song, '$.source') FROM queue_songs WHERE server=sid() ORDER BY id").unwrap();
            let rows = st.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(stored, [None, Some("acct2".to_string())], "a song of the profile's own names no source");
        drop(second);
    }

    /// The seals a screen reads each time it is told the marks moved, each with how many requests its
    /// account had seen by then.
    struct Handed<F>(parking_lot::Mutex<Vec<((bool, bool), usize)>>, F, Arc<Fake>);

    impl<F: Fn() -> (bool, bool) + Send + Sync> crate::library::StarsShown for Handed<F> {
        fn moved(&self) {
            self.0.lock().push(((self.1)(), self.2.asked().len()));
        }
    }

    #[test]
    fn favorite_writes_wait_only_for_the_same_item_in_the_same_source() {
        use crate::client::{tests::OK, Starrable::{Album, Song}};
        use futures_util::FutureExt;
        let (_dir, home, own, second, wire) = two_accounts();
        let press = |kind, id: &str, on| home.clone().star_in(Some("acct2".into()), kind, id.into(), on, Arc::new(Unseen));
        wire.route("/star?", OK);
        wire.route("/unstar?", OK);
        own.route("/unstar?", OK);
        *wire.held_route.lock() = Some("/star?".into());
        let mut add = std::pin::pin!(press(Song, "1", true));
        assert!(add.as_mut().now_or_never().is_none());
        let mut remove = std::pin::pin!(press(Song, "1", false));
        assert!(remove.as_mut().now_or_never().is_none(), "unstar must not overtake the held star");
        assert!(!second.core.starred(Song, "1", true), "the latest press shows immediately");
        for (kind, id) in [(Album, "1"), (Song, "2")] {
            press(kind, id, false).now_or_never().expect("another item can write").unwrap();
        }
        home.star(Song, "1".into(), false, Arc::new(Unseen)).now_or_never().expect("another source can write").unwrap();
        assert!(own.asked().iter().any(|u| u.contains("/unstar?")));
        let writes = || wire.asked().into_iter().filter(|u| u.contains("id=1") && u.contains("star?"))
            .map(|u| u.contains("/star?")).collect::<Vec<_>>();
        assert_eq!(writes(), [true]);
        wire.release();
        block(add).unwrap();
        assert!(!second.core.starred(Song, "1", true));
        remove.now_or_never().expect("the next write is ready").unwrap();
        assert_eq!(writes(), [true, false]);
    }

    #[test]
    fn canceling_a_favorite_releases_only_the_next_write() {
        use crate::client::{tests::OK, Starrable::Song};
        use futures_util::FutureExt;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let press = |on| c.clone().prepare_star(None, Song, "1".into(), on, Arc::new(Unseen)).unwrap();
        wire.route("/unstar?", OK);
        *wire.held_route.lock() = Some("/star?".into());
        let (first, middle, last) = (press(true), press(true), press(false));
        let mut last = std::pin::pin!(last.send());
        assert!(last.as_mut().now_or_never().is_none());
        let mut first = Box::pin(first.send());
        assert!(first.as_mut().now_or_never().is_none());
        let mut middle = Box::pin(middle.send());
        assert!(middle.as_mut().now_or_never().is_none());
        drop(middle);
        // Observe the wake itself. Polling by hand alone could mask a stranded task.
        struct Woke(Arc<Core>, std::sync::atomic::AtomicBool);
        impl std::task::Wake for Woke {
            fn wake(self: Arc<Self>) {
                assert!(self.0.starring.try_lock().is_some());
                self.1.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let woke = Arc::new(Woke(c.core.clone(), Default::default()));
        let waker = std::task::Waker::from(woke.clone());
        assert!(std::future::Future::poll(last.as_mut(), &mut std::task::Context::from_waker(&waker)).is_pending(), "canceling the middle cannot bypass the head");
        drop(first);
        assert!(woke.1.load(std::sync::atomic::Ordering::Relaxed));
        last.now_or_never().expect("canceling the head releases the next press").unwrap();
        assert_eq!(wire.asked().len(), 2);
        assert!(!c.core.starred(Song, "1", true));
        assert!(c.core.starring.lock().is_empty());
    }

    #[test]
    fn queued_favorites_cannot_follow_a_new_api_key_without_a_username() {
        use crate::client::{tests::OK, Starrable::Song};
        use futures_util::FutureExt;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let save = |key: &str| c.core.configure(crate::ServerConfig {
            url: "http://nd".into(), api_key: Some(key.into()), ..Default::default()
        }).unwrap();
        save("A");
        wire.route("/star?", OK);
        wire.route("/unstar?", OK);
        *wire.held_route.lock() = Some("/star?".into());
        let mut add = std::pin::pin!(c.star(Song, "1".into(), true, Arc::new(Unseen)));
        assert!(add.as_mut().now_or_never().is_none());
        assert!(wire.asked().iter().any(|u| u.contains("/star?apiKey=A&")));
        let mut remove = std::pin::pin!(c.star(Song, "1".into(), false, Arc::new(Unseen)));
        assert!(remove.as_mut().now_or_never().is_none());
        save("A");
        assert!(remove.as_mut().now_or_never().is_none(), "saving the same key keeps the queue");
        save("B");
        wire.release();
        block(add).unwrap();
        assert!(block(remove).is_err());
        assert!(!wire.asked().iter().any(|u| u.contains("/unstar?")));
        block(c.star(Song, "1".into(), false, Arc::new(Unseen))).unwrap();
        assert!(wire.asked().iter().any(|u| u.contains("/unstar?apiKey=B&")));
    }

    #[test]
    fn queued_favorites_never_reach_a_new_account() {
        use crate::client::{tests::OK, Starrable::Song};
        use futures_util::FutureExt;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let press = |on| c.clone().prepare_star(None, Song, "1".into(), on, Arc::new(Unseen)).unwrap();
        wire.route("/unstar?", OK);
        let (head, next) = (press(true), press(false));
        let mut next = std::pin::pin!(next.send());
        assert!(next.as_mut().now_or_never().is_none());
        c.core.forget_marks();
        assert!(next.now_or_never().expect("the old waiter is released").is_err());
        assert!(block(head.send()).is_err(), "an undispatched press belongs to the old account");
        assert!(wire.asked().is_empty());
        assert_eq!(c.core.stars.lock().get(Song, "1"), None);
        drop(press(true));
        assert_eq!(c.core.stars.lock().get(Song, "1"), None, "a press dropped before dispatch never left");
        block(press(false).send()).unwrap();
        assert_eq!(wire.asked().len(), 1);
    }

    #[test]
    fn a_forwarded_favorite_supersedes_a_waiting_local_write() {
        use crate::client::{tests::OK, Starrable::Song};
        use futures_util::FutureExt;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        wire.route("/star?", OK);
        wire.route("/unstar?", OK);
        *wire.held_route.lock() = Some("/star?".into());
        let press = |on| c.star(Song, "1".into(), on, Arc::new(Unseen));
        let mut first = std::pin::pin!(press(true));
        let mut waiting = std::pin::pin!(press(false));
        assert!(first.as_mut().now_or_never().is_none());
        assert!(waiting.as_mut().now_or_never().is_none());
        c.core.mark_from_device(&c, Song, crate::ItemKey::own("1"), true, crate::library::MarkOrigin::LocalPress);
        wire.release();
        block(first).unwrap();
        block(waiting).unwrap();
        assert!(!wire.asked().iter().any(|u| u.contains("/unstar?")));
        assert!(c.core.starred(Song, "1", false));
        block(press(false)).unwrap();
        assert_eq!(wire.asked().iter().filter(|u| u.contains("/unstar?")).count(), 1);
    }

    #[test]
    fn only_the_pending_favorite_defers_a_peer_change() {
        use crate::library::MarkOrigin;
        use futures_util::FutureExt;

        let (_dir, home, _, second, wire) = two_accounts();
        let source = Some("acct2".to_string());
        let remove = || home.clone().star_in(source.clone(), Starrable::Song, "1".into(), false, Arc::new(Unseen));
        *wire.held_route.lock() = Some("/unstar?".into());
        {
            let mut press = std::pin::pin!(remove());
            assert!(press.as_mut().now_or_never().is_none());
            home.core.mark_from_device(&home, Starrable::Song, crate::ItemKey::own("1"), true, MarkOrigin::Peer);
            second.core.mark_from_device(&home, Starrable::Album, crate::ItemKey { source: source.clone(), id: "1".into() }, true, MarkOrigin::Peer);
            second.core.mark_from_device(&home, Starrable::Song, crate::ItemKey { source: source.clone(), id: "2".into() }, true, MarkOrigin::Peer);
            second.core.mark_from_device(&home, Starrable::Song, crate::ItemKey { source: source.clone(), id: "1".into() }, true, MarkOrigin::Peer);
            assert!(home.core.starred(Starrable::Song, "1", false));
            assert!(second.core.starred(Starrable::Album, "1", false));
            assert!(second.core.starred(Starrable::Song, "2", false));
            assert!(!second.core.starred(Starrable::Song, "1", true));
        }
        assert!(second.core.starred(Starrable::Song, "1", false), "cancellation releases the peer's change");

        // A press on the mirrored player is a local choice too.
        let mut routed = std::pin::pin!(remove());
        assert!(routed.as_mut().now_or_never().is_none());
        second.core.mark_from_device(&home, Starrable::Song, crate::ItemKey { source: source.clone(), id: "1".into() }, true, MarkOrigin::LocalPress);
        assert!(second.core.starred(Starrable::Song, "1", false));

        let mut old = std::pin::pin!(remove());
        assert!(old.as_mut().now_or_never().is_none());
        let mut latest = std::pin::pin!(second.star(Starrable::Song, "1".into(), true, Arc::new(Unseen)));
        assert!(latest.as_mut().now_or_never().is_none());
        wire.release();
        for write in [routed, old] {
            wire.answer(crate::client::tests::OK);
            block(write).unwrap();
            assert!(second.core.starred(Starrable::Song, "1", false), "the newer press stays visible");
        }
        wire.answer(crate::client::tests::OK);
        block(latest).unwrap();
        assert!(second.core.starred(Starrable::Song, "1", false), "the newer press stands");
    }

    /// One id in two accounts is two favorites: the profile's own account starred song `1`, the second
    /// did not. Each seal shows its own account's state, a press marks at once and changes only its
    /// account, a refusal puts back that account's mark alone, and each account's kept pages read
    /// offline show its own marks.
    #[test]
    fn one_id_in_two_accounts_is_two_favorites() {
        let (_dir, home, own_wire, second, their_wire) = two_accounts();
        let album = |title: &str, starred: &str| format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"al1","name":"A","artist":"X","song":[{{"id":"1","title":"{title}","isDir":false,"duration":100{starred}}}]}}}}}}"#);
        own_wire.answer(&album("Mine", r#","starred":"2026-01-01T00:00:00Z""#));
        their_wire.answer(&album("Theirs", ""));
        let page = |source: Option<&str>| {
            let mut songs = Vec::new();
            let _ = block(home.clone().read_each_in(source.map(String::from), Read::AlbumById { id: "al1".into() }, |p| if let Page::AlbumPage { v } = p { songs = v.songs }));
            songs.into_iter().next().expect("song 1")
        };
        let (own, theirs) = (page(None), page(Some("acct2")));
        assert_eq!((own.starred, theirs.starred, theirs.key()), (true, false, ItemKey { source: Some("acct2".into()), id: "1".into() }));
        let seals = {
            let (core, own, theirs) = (home.core.clone(), own.clone(), theirs.clone());
            move || (core.starred_in(own.source.clone(), Starrable::Song, "1", own.starred), core.starred_in(theirs.source.clone(), Starrable::Song, "1", theirs.starred))
        };
        let stars = |wire: &Fake| wire.asked().into_iter().filter(|u| u.contains("/rest/star?") || u.contains("/rest/unstar?")).collect::<Vec<_>>();

        // A press on the second account's copy: marked at once, before its account is asked, and sent
        // there alone.
        their_wire.answer(crate::client::tests::OK);
        let handed = Arc::new(Handed(Default::default(), seals.clone(), their_wire.clone()));
        let before = their_wire.asked().len();
        block(home.clone().star_in(theirs.source.clone(), Starrable::Song, "1".into(), true, handed.clone())).unwrap();
        assert_eq!(handed.0.lock()[0], ((true, true), before), "marked before the account was asked");
        assert_eq!(seals(), (true, true));
        assert_eq!((stars(&own_wire).len(), stars(&their_wire).len()), (0, 1), "starred in the second account alone");

        // Unfavoriting the profile's own copy leaves the second account's.
        own_wire.answer(crate::client::tests::OK);
        block(home.clone().star_in(None, Starrable::Song, "1".into(), false, handed.clone())).unwrap();
        assert_eq!(handed.0.lock().last().unwrap().0, (false, true));
        assert_eq!(seals(), (false, true));
        assert!(stars(&own_wire)[0].contains("/rest/unstar?") && stars(&their_wire).len() == 1, "unstarred in the profile's own account alone");

        // The second account refuses an unfavorite: its mark comes back, the own one stays.
        their_wire.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#);
        assert!(block(home.clone().star_in(theirs.source.clone(), Starrable::Song, "1".into(), false, handed.clone())).is_err());
        let restored = handed.0.lock().last().unwrap().0;
        assert_eq!((restored, seals()), ((false, true), (false, true)));

        // Offline, each account's kept page shows its own account's mark.
        own_wire.fail(crate::transport::FailureKind::Connect);
        their_wire.fail(crate::transport::FailureKind::Connect);
        assert_eq!((page(None).starred, page(Some("acct2")).starred), (false, true));
        drop(second);
    }

    /// Two servers that number their covers alike: each item's cover comes from its own server, wherever
    /// its id goes alone, the cover cache keeps the two apart, and the profile's own covers keep their
    /// addresses and cache keys.
    #[test]
    fn one_cover_id_on_two_servers_is_two_covers() {
        let (_dir, home, own_wire, second, their_wire) = accounts_at("http://one", "http://two");
        let album = r#"{"subsonic-response":{"status":"ok","album":{"id":"al1","name":"A","artist":"X","coverArt":"al-1","song":[{"id":"1","title":"T","isDir":false,"coverArt":"al-1"}]}}}"#;
        own_wire.answer(album);
        their_wire.answer(album);
        let page = |source: Option<&str>| {
            let mut detail = None;
            block(home.clone().read_each_in(source.map(String::from), Read::AlbumById { id: "al1".into() }, |p| if let Page::AlbumPage { v } = p { detail = Some(v) })).unwrap();
            detail.expect("the album")
        };
        let (own, theirs) = (page(None), page(Some("acct2")));
        let url = |cover: &Option<String>| home.core.cover_address(cover.clone().expect("a cover"), 320).expect("a source of the profile");
        let (own_url, their_url) = (url(&own.album.cover_art), url(&theirs.album.cover_art));
        assert_eq!(own.album.cover_art.as_deref(), Some("al-1"), "the profile's own cover keeps its id");
        assert_eq!(own_url, format!("{}&id=al-1&size=320", home.core.url_prefix("getCoverArt")), "and its address");
        assert_eq!(their_url, format!("{}&id=al-1&size=320", second.core.url_prefix("getCoverArt")), "from the second server");
        assert_eq!(url(&theirs.songs[0].cover_art), their_url, "a song's cover as its album's");
        assert_eq!(home.core.cover_urls(vec![theirs.album.cover_art.clone().unwrap()])[0], their_url);

        let net = crate::covers::CoverNet::new();
        let key = |url: &str| {
            let mut key = Vec::new();
            net.key_parts(url, |p| key.extend_from_slice(p));
            key
        };
        assert_eq!(key(&own_url), b"one/rest/getCoverArt&id=al-1&size=320", "the profile's own key as before");
        assert_eq!(key(&their_url), b"two/rest/getCoverArt&id=al-1&size=320");

        let prefixes: Vec<(Option<String>, bool)> = home.core.cover_prefixes().into_iter().map(|p| (p.source, p.prefix.is_some_and(|p| p.starts_with("http://two/")))).collect();
        assert_eq!(prefixes, [(None, false), (Some("acct2".into()), true)]);
        assert_eq!(home.core.cover_address(format!("al-1{}gone", ItemKey::SOURCE_MARK), 320), None, "a source the profile no longer has");
    }

    /// Leaving the second account's song `1` out of mixes leaves out that song alone, in its account's
    /// rows; the profile's own song `1` stays in.
    #[test]
    fn one_id_in_two_accounts_is_left_out_of_mixes_alone() {
        let (_dir, home, _, second, _) = two_accounts();
        let (own, theirs) = both();
        home.core.mix_excluded_set(theirs.key(), true).unwrap();
        assert_eq!(home.core.mix_excluded_songs().unwrap(), [theirs.key()]);
        let rows: Vec<String> = home.core.db.lock().prepare("SELECT server FROM mix_excluded").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows, ["acct2"], "in the second account's rows");
        assert_eq!(second.core.mix_excluded_songs().unwrap(), [ItemKey::own("1")], "the second account's own");
        home.core.mix_excluded_set(own.key(), true).unwrap();
        home.core.mix_excluded_set(theirs.key(), false).unwrap();
        assert_eq!(home.core.mix_excluded_songs().unwrap(), [own.key()]);
    }

    /// A download of each of two accounts' song `1`: two downloads, each kept in its account's rows,
    /// named by its song and its account and fetched from its account, each settled on its own.
    #[test]
    fn one_id_in_two_accounts_downloads_twice() {
        let (_dir, home, _, second, _) = two_accounts();
        second.core.set_rules(crate::browse::ProfileRules { downloads: true, ..second.core.rules() });
        let (own, theirs) = both();
        let queued = home.core.download_queue(vec![own.clone(), theirs.clone()]).unwrap();
        assert_eq!(queued.fresh, [own.key(), theirs.key()], "two downloads, not one");
        let q = StreamQuality { bit_rate: 0, format: String::new() };
        let (mine, their) = (home.download_target(own.key(), q.clone()).unwrap(), home.download_target(theirs.key(), q).unwrap());
        assert_eq!((mine.key.as_str(), their.key.as_str()), ("dl:1\u{1f}home", "dl:1\u{1f}acct2"));
        assert!(mine.url.contains("u=u&") && their.url.contains("u=v&"), "each from its account: {} {}", mine.url, their.url);
        home.core.download_settle(vec![theirs.key()], vec![true]).unwrap();
        let held = home.core.transfers().held();
        assert_eq!((held.state(&own.key()), held.state(&theirs.key())), (crate::transfers::HeldState::Pending, crate::transfers::HeldState::Done));
        drop(held);
        assert_eq!(second.core.download_ids(true).unwrap(), [ItemKey::own("1")], "in the second account's rows");
        assert_eq!(home.core.download_ids(false).unwrap(), [own.key()], "the own one still on its way");
    }

    /// Two accounts' albums `a1`, a track of each downloaded: two downloaded albums, each opening on its
    /// own account's track.
    #[test]
    fn one_album_id_in_two_accounts_is_two_downloaded_albums() {
        let (_dir, home, _, second, _) = two_accounts();
        second.core.set_rules(crate::browse::ProfileRules { downloads: true, ..second.core.rules() });
        let (own, theirs) = both();
        let own = crate::Song { album_id: Some("a1".into()), album: "Ours".into(), ..own };
        let theirs = crate::Song { album_id: Some("a1".into()), album: "Yours".into(), ..theirs };
        home.core.download_queue(vec![own.clone(), theirs.clone()]).unwrap();
        home.core.download_settle(vec![own.key(), theirs.key()], vec![true, true]).unwrap();
        let mut albums: Vec<(String, Option<String>)> = home.core.downloaded_library().unwrap().albums.into_iter().map(|a| (a.name, a.source)).collect();
        albums.sort();
        assert_eq!(albums, [("Ours".to_string(), None), ("Yours".to_string(), Some("acct2".to_string()))]);
        let opened = |source: Option<&str>| home.core.downloaded_album("a1".into(), source.map(String::from)).unwrap().unwrap().songs.into_iter().map(|s| s.title).collect::<Vec<_>>();
        assert_eq!((opened(None), opened(Some("acct2"))), (vec!["Mine".to_string()], vec!["Theirs".to_string()]));
    }

    #[test]
    fn downloaded_playlists_follow_the_groups_current_members() {
        let dir = nori_testdir::TempDir::new("group-downloads");
        let db = dir.join("nori.db").display().to_string();
        let open = |members: &[&str]| {
            let group = plain(&db, "g", crate::browse::profile_rules(false));
            group.core.configure_profile(SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
            for &id in members {
                group.core.source_added(id.into(), plain(&db, id, crate::browse::profile_rules(false))).unwrap();
            }
            group
        };
        let song = |member: &str| crate::Song { id: "1".into(), source: Some(member.into()), ..Default::default() };
        let (a, b) = (song("a"), song("b"));
        let mixed = {
            let group = open(&["a", "b"]);
            for song in [&a, &b] {
                group.core.download_playlist("p".into(), vec![song.clone()]).unwrap();
            }
            group.core.download_settle(vec![a.key(), b.key()], vec![true, true]).unwrap();
            let pending = crate::Song { id: "2".into(), ..a.clone() };
            group.core.download_queue(vec![pending.clone()]).unwrap();
            group.core.mixed_playlist_create("Both".into(), vec![b.clone(), a.clone(), pending, a.clone()]).unwrap()
        };
        let tracks = |core: &Core| {
            let detail = core.downloaded_playlist(mixed.id.clone(), None, true).unwrap().unwrap();
            detail.songs.iter().map(Keyed::key).collect::<Vec<_>>()
        };
        let group = open(&["a"]);
        let listed = group.core.downloaded_library().unwrap().playlists;
        assert_eq!(listed.iter().find(|p| p.mixed).unwrap().song_count, Some(2));
        assert_eq!(tracks(&group.core), [a.key(), a.key()]);
        assert!(group.core.downloaded_playlist("p".into(), b.source.clone(), false).unwrap().is_none());
        assert_eq!(group.core.downloaded_playlist("p".into(), a.source.clone(), false).unwrap().unwrap().songs[0].key(), a.key());

        assert_eq!(tracks(&open(&["a", "b"]).core), [b.key(), a.key(), a.key()], "the device playlist keeps its original order");
    }

    /// The car opens an album of another source, and its downloaded albums, in that source.
    #[test]
    fn the_car_opens_another_sources_album_there() {
        let (c, wire) = merged();
        let yt = c.core.source("yt").unwrap();
        let album = block(yt.read_now(Read::AlbumById { id: "f-al".into() })).unwrap();
        let mut theirs = album.songs();
        theirs.iter_mut().for_each(|s| s.of_source("yt"));
        assert!(!theirs.is_empty());
        let folder = crate::car::album_folder(&crate::Album { id: "f-al".into(), source: Some("yt".into()), ..Default::default() }, None);
        let page = block(c.browse_children(folder.id, 0, 100));
        assert_eq!(ids(&page.songs), ids(&theirs));
        assert!(wire.asked().is_empty(), "the server is not asked for the service's album: {:?}", wire.asked());
    }

    /// A play is told to the song's own source: the server hears of its own songs, never of a service's.
    #[test]
    fn a_play_is_told_to_its_songs_source() {
        let (c, wire) = merged();
        let song = |id: &str, source: Option<&str>| crate::Song { id: id.into(), source: source.map(String::from), ..Default::default() };
        let send = |counted: crate::Song, playing: crate::Song| nori_queue::scrobble::ScrobbleSend { counted: Some(counted), counted_at: 5, playing: Some(playing), ..Default::default() };
        block(c.scrobble(send(song("f-1", Some("yt")), song("f-2", Some("gone")))));
        assert!(wire.asked().is_empty(), "nothing to the server: {:?}", wire.asked());
        wire.answer(crate::client::tests::OK);
        wire.answer(crate::client::tests::OK);
        block(c.scrobble(send(song("s1", None), song("f-2", Some("yt")))));
        assert_eq!(wire.asked().len(), 1, "the server's own song alone");
        assert!(wire.asked()[0].contains("/rest/scrobble?") && wire.asked()[0].contains("id=s1"), "{:?}", wire.asked());
    }

    /// A local files profile merged as a source into a Subsonic profile: syncing scans its folder, lists
    /// return albums from both, and the local song resolves to its file on disk.
    #[test]
    fn a_local_source_syncs_lists_and_plays_from_its_file() {
        let dir = nori_testdir::TempDir::new("sources-local");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).unwrap();
        let file = music.join("tone.flac");
        std::fs::write(&file, nori_local::testing::flac(440.0, &["TITLE=Tone", "ARTIST=Ann", "ALBUM=Local Album"], None)).unwrap();

        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        let core = Core::new(db.clone(), "home".into(), Arc::default()).unwrap();
        core.use_kinds(kinds);
        let wire = Arc::new(Fake::default());
        let home_sv = SavedServer { id: "home".into(), url: "http://home".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        core.configure_profile(home_sv.clone()).unwrap();
        let local_sv = SavedServer { id: "local".into(), kind: crate::settings::ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
        core.clone().open_source(db, local_sv, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        let client = Client::new(core, wire.clone(), crate::covers::CoverNet::new());
        client.set_profile(crate::net_profile(&home_sv));

        assert!(client.core.any_rescans());
        // Subsonic fails to sync offline, local still syncs its folder.
        wire.fail(crate::transport::FailureKind::Connect);
        let stats = block(client.sync_library()).unwrap();
        assert_eq!(stats.songs, 1, "the local folder was scanned");

        wire.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al1","name":"Server Album","artist":"Bob","songCount":1,"duration":100}]}}}"#);
        let mut albums = Vec::new();
        block(client.clone().read_each(Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size: 20, offset: 0, genre: None }, |p| {
            if let Page::Albums { v } = p {
                albums = v;
            }
        }))
        .unwrap();
        let names: Vec<(&str, Option<&str>)> = albums.iter().map(|a| (a.name.as_str(), a.source.as_deref())).collect();
        assert_eq!(names, [("Local Album", Some("local")), ("Server Album", None)]);

        let local_album = albums.iter().find(|a| a.source.as_deref() == Some("local")).unwrap();
        let mut songs = Vec::new();
        block(client.clone().read_each_in(local_album.source.clone(), Read::AlbumById { id: local_album.id.clone() }, |p| {
            if let Page::AlbumPage { v } = p {
                songs = v.songs;
            }
        }))
        .unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(client.file_of(&songs[0].key()).map(|f| f.path), Some(file.to_string_lossy().into_owned()));
    }

    /// Folder roots list every source without collapsing same-named roots, and opening a member's
    /// folder stamps its subfolders with that source so drilling further stays in the right member.
    #[test]
    fn folders_list_across_sources_and_stamp_subfolders() {
        let dir = nori_testdir::TempDir::new("sources-folders");
        let music = dir.join("Music");
        let sub = music.join("Ambient");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("tone.flac"), nori_local::testing::flac(440.0, &["TITLE=Tone", "ARTIST=Ann", "ALBUM=Sky"], None)).unwrap();

        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        let core = Core::new(db.clone(), "home".into(), Arc::default()).unwrap();
        core.use_kinds(kinds);
        let wire = Arc::new(Fake::default());
        let home_sv = SavedServer { id: "home".into(), url: "http://home".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        core.configure_profile(home_sv.clone()).unwrap();
        let local_sv = SavedServer { id: "local".into(), kind: crate::settings::ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
        core.clone().open_source(db, local_sv, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        let client = Client::new(core, wire.clone(), crate::covers::CoverNet::new());
        client.set_profile(crate::net_profile(&home_sv));

        wire.fail(crate::transport::FailureKind::Connect);
        block(client.sync_library()).unwrap();

        // Both server and local share a root folder named "Music".
        wire.answer(r#"{"subsonic-response":{"status":"ok","indexes":{"index":[{"name":"M","artist":[{"id":"srv-root","name":"Music"}]}]}}}"#);
        let mut roots = Vec::new();
        block(client.clone().read_each(Read::FolderIndex, |p| {
            if let Page::Artists { v } = p {
                roots = v;
            }
        }))
        .unwrap();
        let names: Vec<(&str, Option<&str>)> = roots.iter().map(|f| (f.name.as_str(), f.source.as_deref())).collect();
        assert_eq!(names.len(), 2, "same-named roots from different sources stay separate: {names:?}");
        assert!(names.contains(&("Music", None)));
        assert!(names.contains(&("Music", Some("local"))));

        // Opening the local root returns subfolders stamped with `source = Some("local")`.
        let local_root = roots.iter().find(|f| f.source.as_deref() == Some("local")).unwrap();
        let mut listing = None;
        block(client.clone().read_each_in(local_root.source.clone(), Read::FolderById { id: local_root.id.clone() }, |p| {
            if let Page::DirectoryPage { v } = p {
                listing = Some(v);
            }
        }))
        .unwrap();
        let listing = listing.expect("local root directory");
        assert_eq!(listing.folders.len(), 1);
        assert_eq!(listing.folders[0].name, "Ambient");
        assert_eq!(listing.folders[0].source.as_deref(), Some("local"), "subfolders carry their source");
    }
}
