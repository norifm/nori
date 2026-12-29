//! A jam guest's provider: its host's, asked through the host's door in a LAN jam, through the jam's room
//! on the sync server otherwise. Its reads are the pages the host's provider gives. A LAN jam's streams
//! are the URLs the host's provider resolves, fetched here; a sync-server jam's are the guest's own
//! account's on the host's server, or the jam's share's ([`crate::remote::Remote::jam_stream`]). The
//! host's side, answering those asks, is here too.

mod catalog;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use nori_remote::wire::{CatalogSelection, HostPage, HostRead, HostSource, HostWrite, OverviewOrder};
use parking_lot::Mutex;

use super::{nowhere, resolved_song, resolved_stream, sized, Answer, Provider, ProviderInfo, ResolveStream, SignInCopy, StreamParts};
use crate::browse::{AlbumSort, LibrarySort, ProfileRules};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::{block_on, Exchange, NetError, Transport, TransportResponse};
use crate::{AlbumDetail, ArtistDetail, ArtistRef, Core, ItemKey, PlaylistDetail, SearchResult, Song};

/// What a guest's stream addresses start with; the bit rate and song follow ([`resolved_stream`]).
const ADDRESS: &str = "jam-song:";

/// How long the host has to resolve a song's source.
const SOURCE_TIMEOUT_MS: u32 = 15_000;

/// The provider of a LAN jam's guest profile, of the host's kind.
pub(crate) struct HostedProvider {
    pub(crate) kind: ServerKind,
    pub(crate) cover_scope: String,
    pub(crate) files: bool,
    /// Like presses go to the owner in order. A page crossing one cannot settle that press.
    pub(crate) likes: futures_util::lock::Mutex<u64>,
}

#[async_trait::async_trait]
impl Provider for HostedProvider {
    /// Never offered: a guest profile is made by joining.
    fn info(&self) -> ProviderInfo {
        ProviderInfo { kind: self.kind.clone(), fields: Vec::new(), sign_in: Vec::new(), identities: None, sign_in_copy: SignInCopy::EachDevice }
    }

    fn ready(&self, _: &SavedServer) -> bool {
        false
    }

    async fn check(&self, _: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        Ok(profile)
    }

    /// Subsonic guests browse the host's catalog without indexing or syncing it.
    fn rules(&self, _: &SavedServer, _: bool) -> ProfileRules {
        let mut rules = crate::browse::profile_rules(true);
        if self.files {
            // A paired device's library keeps its favorites and playlists there, and takes changes made
            // here (`HostWrite`): only a jam guest goes without.
            use crate::browse::LibrarySection::*;
            use crate::settings_pages::SettingsPart;
            // Keep profile management and the controls needed to reach the owner. Only
            // that device can change folders or run a scan.
            rules.settings.extend([SettingsPart::ServerOptions, SettingsPart::Library, SettingsPart::Devices]);
            rules.asks = false;
            rules.stars = true;
            rules.playlists = true;
            rules.sections = vec![Albums, Favourites, Artists, Songs, Playlists, Genres];
        }
        if !matches!(self.kind, ServerKind::Subsonic | ServerKind::Jellyfin | ServerKind::Local) {
            rules.sections.clear();
        }
        rules
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        if !self.files {
            core.serves(&format!("jam:{}", profile.url))?;
        }
        *core.server.write() = crate::api::Server::default();
        core.set_rules(self.rules(profile, true));
        *core.account.write() = None;
        Ok(())
    }

    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        let before = self.files.then(|| self.likes.try_lock().map(|n| *n)).flatten();
        let (mut page, version) = if self.files && matches!(read, Read::StarredItems | Read::StarredAlbums | Read::OverviewFavorites { .. } | Read::FavouriteAlbums { .. }) {
            paired_favorites(client, &read).await?
        } else {
            let page = match if self.files { paired_read(client, &read).await? } else { None } {
                Some(page) => page,
                None => {
                    let Some(asked) = host_read(&read, &self.kind) else { return Ok(None) };
                    page_of(&read, guest_page(client, asked).await?)?
                }
            };
            (page, None)
        };
        if let Some(n) = before {
            if let Some(_unchanged) = self.likes.try_lock().filter(|now| **now == n) {
                owner_marks(&client.core, &read, &mut page);
            }
        }
        Ok(Some(match version {
            Some(v) => Answer::Versioned(Box::new(page), v),
            None => Answer::Page(Box::new(page)),
        }))
    }

    /// A paired library's device takes the change; a jam guest changes nothing.
    async fn write(&self, client: &Client, write: Write) -> NetResult<()> {
        let write = match write {
            _ if !self.files => return Err(nowhere("place for this change")),
            Write::Star { kind, id, on } => HostWrite::Star { kind, id, on },
            Write::CreatePlaylist { name, song_ids } => HostWrite::Create { name, songs: song_ids },
            Write::AddToPlaylist { id, song_ids } => HostWrite::Add { id, songs: song_ids },
            Write::RemoveFromPlaylist { id, index } => HostWrite::Remove { id, index },
            Write::RenamePlaylist { id, name } => HostWrite::Rename { id, name },
            Write::ReplacePlaylist { id, song_ids } => HostWrite::Replace { id, songs: song_ids },
            Write::DeletePlaylist { id } => HostWrite::Delete { id },
            _ => return Err(nowhere("place for this change")),
        };
        let remote = client.core.remote.lock().upgrade().ok_or(NetError::LibraryUnconfirmed)?;
        let _press = if matches!(write, HostWrite::Star { .. }) {
            let mut n = self.likes.lock().await;
            *n += 1;
            Some(n)
        } else { None };
        remote.paired_write(client, write).await
    }

    fn stream(&self, _: &Client, id: String, q: StreamQuality) -> Stream {
        resolved_stream(ADDRESS, &id, &q)
    }

    /// Each song fetched ahead is an ask of the host: only the next one is.
    fn ahead(&self) -> Option<usize> {
        Some(0)
    }

    fn cover_address(&self, _: &Core, cover: &str, size: u32) -> String {
        if matches!(self.kind, ServerKind::Subsonic | ServerKind::Jellyfin | ServerKind::Local | ServerKind::Group) {
            // One thumbnail across all views. A reopened guest profile has a new cache namespace.
            format!("nori-jam://{}/{}", self.cover_scope, URL_SAFE_NO_PAD.encode(cover))
        } else {
            sized(cover, size)
        }
    }

    fn file(&self, client: &Client, id: &str) -> Option<super::local::SongFile> {
        if !self.files { return None }
        client.core.remote.lock().upgrade()?.paired_song(client, id)
    }

    fn resolver(&self, client: &Arc<Client>) -> Option<Arc<dyn ResolveStream>> {
        // Paired files use file() directly. The guest resolver would advertise
        // a way to share their audio with a jam that this profile cannot offer.
        if self.files { return None }
        Some(Arc::new(HostedResolver { client: client.clone(), parts: Mutex::default(), refusals: Mutex::default() }))
    }
}

/// A fresh answer from the device holding the files supersedes settled presses on this one.
/// Cached pages and the reading device's own playlist seals never change a press.
fn owner_marks(core: &Core, read: &Read, page: &mut Page) {
    // A press can already be visible before its task has taken the likes lock.
    let pending = core.starring.lock();
    let mut marks = core.stars.lock();
    follow_owner(core, read, page, &mut marks);
    for press in pending.iter() { press.keep_visible(&mut marks); }
}

fn follow_owner(core: &Core, read: &Read, page: &mut Page, marks: &mut crate::stars::Marks) {
    use crate::client::Starrable;
    if let (Read::StarredItems, Page::StarredPage { v }) = (read, &*page) {
        marks.follow(v);
        return;
    }
    if let (Read::StarredAlbums, Page::Albums { v }) = (read, &*page) {
        marks.follow_albums(v);
        return;
    }
    let mut listed = core.listed.lock();
    let mut take = |kind, id: &str, on| {
        if marks.get(kind, id).is_some_and(|was| was != on) {
            marks.insert(kind, id.to_owned(), on);
        }
        if !on && listed.has(kind, id) { listed.set(kind, id, false); }
    };
    let (songs, albums, artists) = crate::cache_policy::records(page);
    for s in songs { take(Starrable::Song, &s.id, s.starred); }
    for a in albums { take(Starrable::Album, &a.id, a.starred); }
    for a in artists { take(Starrable::Artist, &a.id, a.starred); }
}

/// The favorites a paired library's device sends in one page, the most a read asks for: compressed, a page
/// stays within one of the sync server's frames (about 39 KB sealed in
/// `a_paired_library_pages_all_three_kinds_of_favorites_and_just_the_shelf_requested`).
pub const FAVORITES_PAGE: u32 = 500;
/// The picker sends row numbers and gets one bit per row in each playlist.
const PICKER_PAGE: usize = 1024;

fn overview_order(sort: LibrarySort, reversed: bool, seed: u64) -> OverviewOrder {
    OverviewOrder { sort: sort.name().into(), reversed, seed: (sort == LibrarySort::Random).then_some(seed) }
}

async fn selected(client: &Client, read: HostRead, selection: Option<CatalogSelection>) -> NetResult<HostPage> {
    let remote = client.core.remote.lock().upgrade().ok_or_else(|| nowhere("paired library"))?;
    remote.paired_page(client, read, selection).await
}

/// A paired playlist after gathering its pages or applying a confirmed row edit.
pub(crate) fn playlist_detail(mut playlist: crate::Playlist, songs: Vec<Song>) -> PlaylistDetail {
    playlist.cover_art = songs.iter().find_map(|s| s.cover_art.clone());
    playlist.song_count = Some(songs.len() as u32);
    playlist.duration = songs.iter().fold(0u32, |t, s| t.saturating_add(s.duration));
    PlaylistDetail::new(playlist, songs)
}

/// An older owner ignores selections and pages only songs, with albums and artists up front.
async fn paired_favorites(client: &Client, read: &Read) -> NetResult<(Page, Option<u64>)> {
    let shelf = match read { Read::FavouriteAlbums { size } => Some((*size).max(0) as usize), _ => None };
    let albums_only = shelf.is_some() || matches!(read, Read::StarredAlbums);
    let mut known = client.kept_version(read);
    // An edit can shift every later page. Retry once from the beginning with no
    // condition, also covering eviction of a page while the request was in flight.
    'attempt: for _ in 0..2 {
        let (mut songs, mut albums, mut artists) = (Vec::new(), Vec::new(), Vec::new());
        let mut version = None;
        // An older owner ignores the selection and sends its first ordinary page.
        // Keep paging in that case, so a shuffle still uses the entire library.
        let mut overview = match read {
            Read::OverviewFavorites { sort, reversed, seed } => Some(CatalogSelection::Overview(overview_order(*sort, *reversed, *seed))),
            _ => None,
        };
        while shelf.is_none_or(|size| albums.len() < size) {
            let first = songs.is_empty() && albums.is_empty() && artists.is_empty();
            let check = known.take();
            let (offset, selection) = if let Some(selection) = overview.clone() {
                (songs.len() + albums.len(), selection)
            } else if albums_only {
                let count = shelf.map(|size| FAVORITES_PAGE.min((size - albums.len()) as u32));
                (0, CatalogSelection::Albums { offset: albums.len() as u32, count })
            } else {
                (songs.len(), CatalogSelection::Favorites { albums: albums.len() as u32, artists: artists.len() as u32, known: check })
            };
            let count = if albums_only { 0 } else { FAVORITES_PAGE };
            let page = selected(client, HostRead::Favorites { offset: offset as u32, count }, Some(selection)).await?;
            if let (HostPage::Unchanged, Some(v)) = (&page, check) {
                if let Some(kept) = client.checked_page(read, v) { return Ok((kept, Some(v))) }
                continue 'attempt;
            }
            let HostPage::Favorites { songs: s, albums: a, artists: r, more, version: actual, edit } = page else { return Err(nowhere("paired favorites")) };
            if let Some(edit) = edit {
                let Some(v) = check.filter(|_| first && more == Some(false) && actual.is_some()) else { return Err(nowhere("favorites edit")) };
                let Some(Page::StarredPage { mut v }) = client.checked_page(read, v) else { continue 'attempt };
                if !edit.replace(0, &mut v.songs, s) || !edit.replace(1, &mut v.albums, a) || !edit.replace(2, &mut v.artists, r) {
                    continue 'attempt;
                }
                return Ok((Page::StarredPage { v: crate::Starred::new(v.artists, v.albums, v.songs) }, actual));
            }
            if first {
                version = actual;
            } else if version != actual {
                continue 'attempt;
            }
            if more.is_none() { overview = None; }
            let again = more.unwrap_or(!albums_only && s.len() == FAVORITES_PAGE as usize);
            if again && a.is_empty() && (albums_only || s.is_empty() && r.is_empty()) { return Err(nowhere("paired favorites")) }
            songs.extend(s);
            albums.extend(a);
            artists.extend(r);
            if !again { break }
        }
        if albums_only {
            if let Some(size) = shelf { albums.truncate(size); }
            return Ok((Page::Albums { v: albums }, None));
        }
        return Ok((Page::StarredPage { v: crate::Starred::new(artists, albums, songs) }, version));
    }
    Err(nowhere("consistent favorites"))
}

async fn paired_read(client: &Client, read: &Read) -> NetResult<Option<Page>> {
    Ok(Some(match read {
        Read::OverviewArtists { sort, reversed, seed } => {
            let order = overview_order(*sort, *reversed, *seed);
            page_of(read, catalog::entries(client, HostRead::Artists, &[], Some(order)).await?)?
        }
        Read::PlaylistById { id } | Read::PlaylistSongs { id } => {
            let mut songs = Vec::new();
            let mut after = None;
            let playlist = loop {
                let page = selected(client, HostRead::Playlist { id: id.clone() }, Some(CatalogSelection::Playlist { after })).await?;
                let HostPage::Playlist { playlist, songs: batch, next } = page else { return Err(nowhere("paired playlist")) };
                if playlist.id != *id || next.is_some_and(|n| batch.is_empty() || n.offset == 0 || after.is_some_and(|a| a.offset >= n.offset || a.revision != n.revision)) {
                    return Err(nowhere("paired playlist"));
                }
                songs.extend(batch);
                if next.is_none() { break playlist }
                after = next;
            };
            if matches!(read, Read::PlaylistSongs { .. }) { return Ok(Some(Page::Songs { v: songs })) }
            Page::PlaylistPage { v: playlist_detail(playlist, songs) }
        }
        Read::PlaylistList => {
            let HostPage::Playlists { playlists, .. } = guest_page(client, HostRead::Playlists).await? else { return Err(nowhere("paired playlists")) };
            Page::Playlists { v: playlists }
        }
        _ => return Ok(None),
    }))
}

/// Ask which of the selection each list contains. Only an older owner needs the fallback
/// of asking for the tracks of each playlist separately.
pub(crate) async fn playlist_matches(client: &Client, songs: &[Song]) -> NetResult<Option<Vec<(crate::Playlist, Vec<Song>)>>> {
    let mut seen = HashSet::new();
    let rows: Vec<_> = songs.iter().filter_map(|s| nori_local::group::song_row(&s.id)).filter(|n| seen.insert(*n)).collect();
    let mut matches = HashMap::<String, Vec<Song>>::new();
    let mut lists = Vec::new();
    if rows.is_empty() { return Ok(None) }
    for batch in rows.chunks(PICKER_PAGE) {
        let page = catalog::entries(client, HostRead::Playlists, batch, None).await?;
        let HostPage::Playlists { playlists, held, .. } = page else { return Err(nowhere("paired playlists")) };
        let Some(held) = held else { return Ok(None) };
        if held.len() != playlists.len() { return Err(nowhere("paired playlist selection")) }
        for (p, bits) in playlists.iter().zip(held) {
            let bytes = STANDARD.decode(bits).ok().filter(|v| v.len() == batch.len().div_ceil(8)).ok_or_else(|| nowhere("paired playlist selection"))?;
            let in_list = matches.entry(p.id.clone()).or_default();
            in_list.extend(batch.iter().enumerate().filter(|(i, _)| bytes[i / 8] & (1 << (i % 8)) != 0).map(|(_, &row)| Song::only_id(nori_local::group::song_id(row))));
        }
        lists = playlists;
    }
    Ok(Some(lists.into_iter().map(|p| { let held = matches.remove(&p.id).unwrap_or_default(); (p, held) }).collect()))
}

async fn guest_page(client: &Client, asked: HostRead) -> NetResult<HostPage> {
    if client.core.paired_files() {
        if matches!(asked, HostRead::Artists | HostRead::Genres | HostRead::Album { .. } | HostRead::Artist { .. } | HostRead::Playlists) {
            return catalog::entries(client, asked, &[], None).await;
        }
        return selected(client, asked, None).await;
    }
    if client.core.lan_jam.read().is_none() {
        let remote = client.core.remote.lock().upgrade().ok_or_else(|| nowhere("jam host"))?;
        return remote.jam_read(asked).await;
    }
    let body = serde_json::to_string(&asked).map_err(|e| NetError::Parse { reason: e.to_string() })?;
    let url = door_url(client, "noriRemote.read", &[], "POST", body.as_bytes())?;
    answered(client.transport.send(Exchange { url, json: Some(body), ..Default::default() }).await?)
}

const MAX_COVER: usize = 128 * 1024;

/// A cover read from the host's server itself, which passes through no jam's room.
const MAX_PUBLIC_COVER: usize = 8 << 20;

/// How long a server has to answer for a cover before the host is asked for it.
const COVER_WAIT_MS: u32 = 6_000;

impl Client {
    /// Resolve a guest's opaque thumbnail address only in the session that issued it.
    pub async fn jam_cover(&self, address: &str) -> Option<Vec<u8>> {
        self.jam_cover_asked(address).await.ok().flatten()
    }

    /// [`Client::jam_cover`]; an error when the host could not be asked, which says nothing of the cover.
    pub(crate) async fn jam_cover_asked(&self, address: &str) -> NetResult<Option<Vec<u8>>> {
        let Some((client, id)) = self.jam_cover_of(address) else { return Ok(None) };
        if let Some(bytes) = client.cover_past_host(&id).await {
            return Ok(Some(bytes));
        }
        let data = match guest_page(&client, HostRead::Cover { id }).await {
            Ok(HostPage::Cover { data }) => data,
            Err(e) if e.unserved() => return Err(e),
            _ => return Ok(None),
        };
        Ok(STANDARD.decode(data).ok().filter(|bytes| thumbnail(bytes)))
    }

    /// Cover `id` straight from the host's server, where this jam guest can read it there
    /// ([`crate::remote::Remote::cover_addresses`]).
    async fn cover_past_host(&self, id: &str) -> Option<Vec<u8>> {
        if !self.core.rules().asks || self.core.lan_jam.read().is_some() {
            return None;
        }
        let remote = self.core.remote.lock().upgrade()?;
        for url in remote.cover_addresses(id) {
            match self.transport.get(url.clone(), COVER_WAIT_MS).await {
                Ok(r) if (200..300).contains(&r.status) && picture(&r.body, MAX_PUBLIC_COVER) => return Some(r.body),
                // Not there, or not for this account.
                Ok(_) => {}
                Err(_) => remote.cover_unreachable(&url),
            }
        }
        None
    }

    /// The session, this one or a member's, that issued cover address `address`, and the cover it names.
    fn jam_cover_of(&self, address: &str) -> Option<(Arc<Client>, String)> {
        let (_, encoded) = address.strip_prefix("nori-jam://")?.split_once('/')?;
        let id = String::from_utf8(URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
        if id.contains("://") { return None }
        let matches = |c: &Client| (c.core.rules().asks || c.core.paired_files())
            && c.core.cover_address(id.clone(), 320).as_deref() == Some(address);
        let member = self.core.others().into_iter().map(|(_, c)| c).find(|c| matches(c));
        let client = member.or_else(|| self.me.upgrade().filter(|c| matches(c)))?;
        Some((client, id))
    }
}

fn thumbnail(bytes: &[u8]) -> bool {
    picture(bytes, MAX_COVER)
}

fn picture(bytes: &[u8], most: usize) -> bool {
    bytes.len() <= most && (bytes.starts_with(b"\xff\xd8\xff") || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")))
}

/// `endpoint` at the door of the jam this guest profile is in, signed with its member key.
fn door_url(client: &Client, endpoint: &str, params: &[(String, String)], method: &str, body: &[u8]) -> NetResult<String> {
    crate::remote::lan_jam_url(&client.core, endpoint, params, method, body).ok_or_else(|| nowhere("jam host"))
}

/// A door's JSON answer; its refusal as the status it came with.
fn answered<T: serde::de::DeserializeOwned>(r: TransportResponse) -> NetResult<T> {
    if !(200..300).contains(&r.status) {
        return Err(NetError::Http { status: r.status });
    }
    serde_json::from_slice(&r.body).map_err(|e| NetError::Parse { reason: e.to_string() })
}

/// What the host is asked for `read`; None for a read a guest has nothing for (the empty page).
fn host_read(read: &Read, kind: &ServerKind) -> Option<HostRead> {
    let n = |v: i32| v.max(0) as u32;
    Some(match read {
        Read::AlbumList { kind, size, offset, genre } if public_order(*kind) => {
            let released = *kind == AlbumSort::NewReleases;
            let order = if released { AlbumSort::ByYear } else { *kind }.name().into();
            HostRead::Albums { order, size: n(*size), offset: n(*offset), genre: genre.clone(), released }
        }
        Read::AlbumsByYear { from, to, size, offset } => HostRead::ByYear { from: *from, to: *to, size: n(*size), offset: n(*offset) },
        Read::ArtistIndex => HostRead::Artists,
        Read::GenreList => HostRead::Genres,
        Read::SongPage { offset, count } => HostRead::Songs { offset: n(*offset), count: n(*count) },
        Read::RandomSongs { size, genre } => HostRead::Random { size: n(*size), genre: genre.clone() },
        Read::SongsByGenre { genre, offset, count } => HostRead::ByGenre { genre: genre.clone(), offset: n(*offset), count: n(*count) },
        Read::SimilarSongs { id, count } | Read::SimilarToArtist { id, count } => HostRead::Similar { id: id.clone(), count: n(*count), artist: matches!(read, Read::SimilarToArtist { .. }) },
        Read::ArtistAbout { id } | Read::SimilarArtists { id } => HostRead::About { id: id.clone(), similar: matches!(read, Read::SimilarArtists { .. }) },
        Read::TopSongs { name, id } if matches!(kind, ServerKind::Subsonic | ServerKind::Jellyfin) => HostRead::Top { name: name.clone(), id: id.clone() },
        Read::LyricsBySong { song_id } => HostRead::Lyrics { id: song_id.clone() },
        Read::Search { query, songs, albums, artists } => HostRead::Search { query: query.clone(), songs: n(*songs), albums: n(*albums), artists: n(*artists) },
        Read::AlbumById { id } | Read::AlbumSongs { id } => HostRead::Album { id: id.clone() },
        Read::ArtistById { id } | Read::TopSongs { id: Some(id), .. } => HostRead::Artist { id: id.clone() },
        Read::PlaylistById { id } | Read::PlaylistSongs { id } => HostRead::Playlist { id: id.clone() },
        Read::SongById { id } => HostRead::Song { id: id.clone() },
        _ => return None,
    })
}

/// The page `read` asked for, from the host's answer.
fn page_of(read: &Read, page: HostPage) -> NetResult<Page> {
    Ok(match (read, page) {
        (_, HostPage::Cover { .. } | HostPage::Written | HostPage::PlaylistChanged | HostPage::CatalogChanged | HostPage::Wait { .. } | HostPage::Unchanged) => return Err(nowhere("library page")),
        (_, HostPage::Favorites { songs, albums, artists, .. }) => Page::StarredPage { v: crate::Starred::new(artists, albums, songs) },
        (_, HostPage::Playlists { playlists, .. }) => Page::Playlists { v: playlists },
        (Read::AlbumSongs { .. }, HostPage::Album { songs, .. }) | (Read::PlaylistSongs { .. }, HostPage::Playlist { songs, .. }) | (Read::TopSongs { .. }, HostPage::Artist { top_songs: songs, .. }) => Page::Songs { v: songs },
        (_, HostPage::Albums { albums }) => Page::Albums { v: albums },
        (_, HostPage::Artists { artists, .. }) => Page::Artists { v: artists },
        (_, HostPage::Genres { genres, .. }) => Page::Genres { v: genres },
        (_, HostPage::Songs { songs }) => Page::Songs { v: songs },
        (_, HostPage::About { info }) => Page::About { v: info },
        (_, HostPage::Lyrics { lyrics }) => Page::LyricsPage { v: lyrics },
        (_, HostPage::Found { songs, albums, artists, playlists }) => Page::Found { v: SearchResult { songs, albums, artists, playlists } },
        (_, HostPage::Album { album, songs, .. }) => Page::AlbumPage { v: AlbumDetail::new(*album, songs, Vec::new()) },
        (_, HostPage::Artist { artist, albums, top_songs, .. }) => Page::ArtistPage { v: ArtistDetail::new(artist, albums, top_songs) },
        (_, HostPage::Playlist { playlist, songs, .. }) => Page::PlaylistPage { v: PlaylistDetail::new(playlist, songs) },
        (_, HostPage::Song { song }) => Page::OneSong { v: song.map(|s| *s) },
    })
}

/// Which of a guest's addresses were refused: once, the host resolves it anew; again, fresh, the host's
/// sources don't open here (this device reaches the source from another public address).
#[derive(Default)]
struct Refusals {
    /// Refused once: the next ask is for a fresh URL.
    once: HashSet<String>,
    /// Asked for fresh, and not refused since.
    fresh: HashSet<String>,
}

impl Refusals {
    /// Whether `address`'s next URL is to be fresh.
    fn ask(&mut self, address: &str) -> bool {
        let anew = self.once.remove(address);
        if anew {
            self.fresh.insert(address.to_string());
        }
        anew
    }

    /// `address`'s URL was refused; whether it was a fresh one.
    fn refused(&mut self, address: &str) -> bool {
        if self.fresh.remove(address) {
            return true;
        }
        self.once.insert(address.to_string());
        false
    }
}

impl HostedResolver {
    /// How `address`'s stream is asked for, as it last resolved.
    fn keep_parts(&self, address: &str, parts: Option<nori_remote::wire::SourceParts>) {
        let mut kept = self.parts.lock();
        match parts {
            Some(p) => kept.insert(address.to_string(), StreamParts { len: p.len, most: p.most }),
            None => kept.remove(address),
        };
    }
}

/// Opens a guest's stream addresses at the URLs the host's provider resolves, on a loader's thread.
struct HostedResolver {
    client: Arc<Client>,
    /// How the last stream resolved is asked for, by address ([`ResolveStream::parts`]).
    parts: Mutex<HashMap<String, StreamParts>>,
    refusals: Mutex<Refusals>,
}

impl ResolveStream for HostedResolver {
    fn whole(&self, address: &str) -> bool {
        if !address.starts_with(ADDRESS) {
            return false;
        }
        let remote = self.client.core.remote.lock().upgrade();
        remote.is_some_and(|r| r.jam_whole_from_start())
    }

    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        let (kbps, id) = resolved_song(ADDRESS, address)?;
        if self.client.core.lan_jam.read().is_none() {
            let remote = self.client.core.remote.lock().upgrade()?;
            let source = remote.jam_stream(&id, kbps);
            self.keep_parts(address, source.as_ref().ok().and_then(|s| s.parts));
            return Some(source.map(|s| s.url));
        }
        let mut params = vec![("id".to_string(), id), ("kbps".to_string(), kbps.to_string())];
        if self.refusals.lock().ask(address) {
            params.push(("anew".into(), "1".into()));
        }
        let asked = door_url(&self.client, "noriRemote.source", &params, "GET", b"").and_then(|url| answered::<HostSource>(block_on(self.client.transport.get(url, SOURCE_TIMEOUT_MS))?));
        let source = match asked {
            Ok(source) => source,
            Err(e) => return Some(Err(e)),
        };
        self.keep_parts(address, source.parts);
        Some(Ok(source.url))
    }

    fn refused(&self, address: &str) -> bool {
        if self.client.core.lan_jam.read().is_none() {
            return match (resolved_song(ADDRESS, address), self.client.core.remote.lock().upgrade()) {
                (Some((_, id)), Some(remote)) => remote.address_refused(&id),
                _ => false,
            };
        }
        if self.refusals.lock().refused(address) {
            if let Some(remote) = self.client.core.remote.lock().upgrade() {
                remote.cannot_listen();
            }
        }
        false
    }

    fn unavailable(&self, address: &str) -> bool {
        let Some((_, id)) = resolved_song(ADDRESS, address) else { return false };
        if self.client.core.lan_jam.read().is_some() {
            return false;
        }
        let remote = self.client.core.remote.lock().upgrade();
        remote.is_some_and(|r| r.address_unavailable(&id))
    }

    fn parts(&self, address: &str) -> Option<StreamParts> {
        self.parts.lock().get(address).copied()
    }
}

/// An item's id as the host's guests know it: one that names its source too, a group's member
/// ([`ItemKey::text`]); a host's own item keeps its id.
fn guest_id(id: String, source: &Option<String>) -> String {
    ItemKey { source: source.clone(), id }.text().into_owned()
}

// Local artwork names a file on the host. A guest has neither the file nor a use for its path.
fn guest_art(art: Option<String>) -> Option<String> {
    art.filter(|id| !id.starts_with("file://"))
}

/// Song `s` of the host as its guests have it: of no source, its ids naming its member ([`guest_id`]).
pub(crate) fn guest_song(s: Song) -> Song {
    let of = |id: String| guest_id(id, &s.source);
    // One credited without an id opens no page, here or there.
    let artists = s.artists.iter().map(|a| ArtistRef { id: if a.id.is_empty() { String::new() } else { of(a.id.clone()) }, name: a.name.clone() }).collect();
    Song { id: of(s.id.clone()), album_id: s.album_id.clone().map(of), artist_id: s.artist_id.clone().map(of), artists, source: None, cover_art: guest_art(s.cover_art), starred: false, starred_at: None, user_rating: 0, play_count: 0, played: None, path: None, comment: None, ..s }
}

/// The host's song a guest names ([`guest_song`]), of its member again.
pub(crate) fn host_song(s: Song) -> Song {
    let key = ItemKey::from_text(&s.id);
    let id = |id: String| ItemKey::from_text(&id).id;
    let artists = s.artists.into_iter().map(|a| ArtistRef { id: id(a.id), name: a.name }).collect();
    Song { id: key.id, album_id: s.album_id.map(id), artist_id: s.artist_id.map(id), artists, source: key.source, ..s }
}

/// The same external IDs the host checks when a guest asks for a song, before the source suffix.
pub(crate) fn has_provider_songs(page: &HostPage) -> bool {
    let songs = match page {
        HostPage::Cover { .. } | HostPage::Albums { .. } | HostPage::Artists { .. } | HostPage::Genres { .. } | HostPage::About { .. } | HostPage::Lyrics { .. } | HostPage::Playlists { .. } | HostPage::Written | HostPage::PlaylistChanged | HostPage::CatalogChanged | HostPage::Wait { .. } | HostPage::Unchanged => return false,
        HostPage::Songs { songs } | HostPage::Found { songs, .. } | HostPage::Favorites { songs, .. } | HostPage::Album { songs, .. } | HostPage::Playlist { songs, .. } => songs.as_slice(),
        HostPage::Artist { top_songs, .. } => top_songs.as_slice(),
        HostPage::Song { song } => song.as_deref().map_or(&[][..], std::slice::from_ref),
    };
    songs.iter().any(|s| nori_model::is_provider_id(s.id.split_once(ItemKey::SOURCE_MARK).map_or(&s.id, |(id, _)| id)))
}

// Only orders independent of the host's listening history and favorites.
fn public_order(kind: AlbumSort) -> bool {
    matches!(kind, AlbumSort::ByName | AlbumSort::ByArtist | AlbumSort::ArtistRows | AlbumSort::Newest | AlbumSort::Random | AlbumSort::ByGenre | AlbumSort::ByYear | AlbumSort::NewReleases)
}

pub(super) fn picture_id(kind: crate::db::ItemKind, id: &str) -> String {
    format!("picture-{}-{id}", kind as u8)
}

/// A local cover is the indexed item's picture. Only the host knows where the file lives.
pub(crate) fn remote_art(core: &Core, source: &Option<String>, kind: crate::db::ItemKind, id: &str, art: &mut Option<String>) {
    if art.is_none() { return }
    if source.as_deref().map_or_else(|| core.owns_local_files(), |s| core.source(s).is_some_and(|c| c.core.owns_local_files())) {
        *art = Some(guest_id(picture_id(kind, id), source));
    } else if let Some(cover) = art.as_ref().filter(|c| c.starts_with("https://") && c.contains("{size}")) {
        // Only the sending device knows the provider's supported renditions.
        // Resolve its template before the group source is renamed in transit.
        let key = guest_id(nori_model::cover_id(cover), source);
        if let Some(url) = core.cover_address(key, crate::covers::FULL) {
            *art = Some(guest_id(url, source));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn picture_path(core: &Core, id: &str) -> Option<String> {
    let (kind, id) = id.strip_prefix("picture-")?.split_once('-')?;
    let kind = kind.parse::<u8>().ok().filter(|n| *n <= 2)?;
    core.db.lock().query_row(
        "SELECT cover_art FROM items WHERE server=sid() AND kind=?1 AND id=?2",
        rusqlite::params![kind, id], |r| r.get(0),
    ).ok()
}

/// The largest picture read to be made small.
#[cfg(not(target_arch = "wasm32"))]
const MAX_INPUT: u64 = 12 << 20;

#[cfg(not(target_arch = "wasm32"))]
fn local_thumbnail(core: &Core, id: &str) -> Option<Vec<u8>> {
    use std::io::Read;

    let path = picture_path(core, id)?;
    // Neither paths nor original files travel.
    let bytes = if nori_local::kind_of(&path) == Some(nori_local::FileKind::Picture) {
        let mut bytes = Vec::new();
        std::fs::File::open(&path).ok()?.take(MAX_INPUT + 1).read_to_end(&mut bytes).ok()?;
        bytes
    } else {
        nori_local::cover_bytes(&path).ok()?
    };
    small_jpeg(bytes, &[(240, 76), (144, 62)], 24 * 1024)
}

/// The picture in `bytes` as a JPEG of the first of `sizes` (its longer side in pixels, and its quality)
/// that takes at most `most` bytes. Input, decoded pixels and output are bounded.
#[cfg(not(target_arch = "wasm32"))]
fn small_jpeg(bytes: Vec<u8>, sizes: &[(u32, u8)], most: usize) -> Option<Vec<u8>> {
    use image::{ImageReader, Limits, codecs::jpeg::JpegEncoder};

    if bytes.len() as u64 > MAX_INPUT { return None }
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(6144);
    limits.max_image_height = Some(6144);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    sizes.iter().find_map(|&(size, quality)| {
        let size = size.min(image.width().max(image.height()));
        let small = image.thumbnail(size, size).into_rgb8();
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality).encode_image(&small).ok()?;
        (out.len() <= most).then_some(out)
    })
}

/// Only an owned local profile can answer this request. A jam guest never enters here.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn answer_catalog(client: &Arc<Client>, read: HostRead, selection: Option<CatalogSelection>, limit: usize) -> NetResult<HostPage> {
    use super::local::{favorites, reads};
    let mut version = None;
    let mut edit = None;
    let (page, more, next) = match (read, selection) {
        (read, Some(CatalogSelection::Entries { after, rows, order })) => return catalog::answer(client, read, rows, order, after, limit).await,
        // Older readers have no cursor and expect the complete list.
        (HostRead::Playlists, None) => return catalog::answer(client, HostRead::Playlists, Vec::new(), None, None, usize::MAX).await,
        (HostRead::Playlist { id }, Some(CatalogSelection::Playlist { after })) => {
            let (v, next) = reads::playlist_page(&client.core.db.lock(), id, after, limit)?.ok_or_else(|| nowhere("unchanged playlist"))?;
            (Page::PlaylistPage { v }, None, next)
        }
        (HostRead::Favorites { offset, count }, Some(CatalogSelection::Favorites { albums, artists, known })) => {
            let mut db = client.core.db.lock();
            // The version and rows must describe the same snapshot, including when a
            // different connection to this profile commits while this page is read.
            let tx = db.transaction()?;
            let offset = [offset, albums, artists];
            let limit = limit.min(count as usize);
            let mut versions = client.core.favorites_version.lock();
            let current = versions.get_or_insert_default();
            version = Some(current.read(&tx)?);
            let change = match known.filter(|_| offset == [0; 3]) {
                Some(base) if Some(base) == version => return Ok(HostPage::Unchanged),
                Some(base) => current.edit(&tx, base, limit)?,
                None => None,
            };
            let (v, more) = if let Some((v, patch)) = change {
                edit = Some(patch);
                (v, false)
            } else {
                current.page(&tx, offset, limit)?
            };
            tx.commit()?;
            (Page::StarredPage { v }, Some(more), None)
        }
        (HostRead::Favorites { offset, .. }, Some(CatalogSelection::Overview(OverviewOrder { sort, reversed, seed }))) => {
            let sort = LibrarySort::of_name(&sort).ok_or_else(|| nowhere("library order"))?;
            let mut db = client.core.db.lock();
            let tx = db.transaction()?;
            let (v, more) = favorites::overview(&tx, sort, reversed, seed.unwrap_or_default(), offset as usize, limit)?;
            if more || offset != 0 {
                version = Some(client.core.favorites_version.lock().get_or_insert_default().read(&tx)?);
            }
            tx.commit()?;
            (Page::StarredPage { v }, Some(more), None)
        }
        (HostRead::Favorites { .. }, Some(CatalogSelection::Albums { offset, count })) => {
            let mut db = client.core.db.lock();
            let tx = db.transaction()?;
            let (v, more) = favorites::page(&tx, [0, offset, 0], limit.min(count.unwrap_or(FAVORITES_PAGE) as usize), true)?;
            // Only a grid that spans several pages needs a consistent version.
            if count.is_none() && (more || offset != 0) {
                version = Some(client.core.favorites_version.lock().get_or_insert_default().read(&tx)?);
            }
            tx.commit()?;
            (Page::StarredPage { v }, Some(more), None)
        }
        (HostRead::Favorites { offset, count }, None) => {
            // The original request expects all albums and artists with its first page.
            let Page::StarredPage { mut v } = client.read_now(Read::StarredItems).await? else { return Err(nowhere("paired favorites")) };
            if offset != 0 { v.artists.clear(); v.albums.clear(); }
            v.songs = v.songs.into_iter().skip(offset as usize).take(limit.min(count as usize)).collect();
            (Page::StarredPage { v }, None, None)
        }
        (read, None) => return answer_read(client, read, true).await,
        _ => return Err(nowhere("paired library selection")),
    };
    let mut reply = host_page(client, page, true)?;
    match &mut reply {
        HostPage::Favorites { more: flag, version: stamp, edit: patch, .. } => {
            *flag = more;
            *stamp = version;
            *patch = edit;
        }
        HostPage::Playlist { next: cursor, .. } => *cursor = next,
        _ => unreachable!(),
    }
    Ok(reply)
}

/// The page the host gives for a guest's `read`: each item read from the source it names, each it lists
/// named by its source ([`guest_id`]). A `paired` device of the group, reading a library this device
/// holds, also reads its favorites and playlists and sees which items are favorites; a jam guest never.
pub(crate) async fn answer_read(client: &Arc<Client>, read: HostRead, paired: bool) -> NetResult<HostPage> {
    let n = |v: u32| v.min(500) as i32;
    let start = |v: u32| v.min(i32::MAX as u32 - 500) as i32;
    let of = |id: String, read: fn(String) -> Read| {
        let key = ItemKey::from_text(&id);
        (key.source, read(key.id))
    };
    let (source, read) = match read {
        HostRead::Cover { id } => {
            // The guest supplies an opaque id, never a URL, a local path, a size or an endpoint.
            if id.is_empty() || id.len() > 1024 || id.contains("://") {
                return Err(nowhere("jam cover"));
            }
            let key = ItemKey::from_text(&id);
            // A group publishes its primary account without a source in its now-playing card.
            let owner = if client.core.is_group() && key.source.is_none() {
                client.core.remote_member().ok_or_else(|| nowhere("cover source"))?.1
            } else {
                client.in_source(&key.source)?
            };
            let bytes = match owner.core.kind() {
                #[cfg(not(target_arch = "wasm32"))]
                ServerKind::Local if !owner.core.provider.read().hosted => local_thumbnail(&owner.core, &key.id).ok_or_else(|| nowhere("local artwork"))?,
                ServerKind::Jellyfin => {
                    let url = owner.core.provider().cover_address(&owner.core, &key.id, 320);
                    crate::transport::get(&*owner.transport, url, SOURCE_TIMEOUT_MS).await?
                }
                ServerKind::Subsonic => {
                    let at = |size: &str| owner.fetch("getCoverArt", vec![("id".into(), key.id.clone()), ("size".into(), size.into())]);
                    match at("320").await? {
                        bytes if thumbnail(&bytes) => bytes,
                        // Servers answer a PNG with a PNG, at this size often more than is sent.
                        #[cfg(not(target_arch = "wasm32"))]
                        bytes => small_jpeg(bytes, &[(320, 80), (240, 76)], MAX_COVER).ok_or_else(|| nowhere("jam thumbnail"))?,
                        #[cfg(target_arch = "wasm32")]
                        _ => at("160").await?,
                    }
                }
                _ => return Err(nowhere("cover source")),
            };
            if !thumbnail(&bytes) {
                return Err(nowhere("jam thumbnail"));
            }
            return Ok(HostPage::Cover { data: STANDARD.encode(bytes) });
        }
        HostRead::Albums { order, size, offset, genre, released } => {
            let kind = AlbumSort::of_name(&order).filter(|k| public_order(*k)).ok_or_else(|| nowhere("guest album order"))?;
            let kind = if released { AlbumSort::NewReleases } else { kind };
            (None, Read::AlbumList { kind, size: n(size), offset: start(offset), genre })
        }
        HostRead::ByYear { from, to, size, offset } => (None, Read::AlbumsByYear { from, to, size: n(size), offset: start(offset) }),
        HostRead::Artists => (None, Read::ArtistIndex),
        HostRead::Genres => (None, Read::GenreList),
        HostRead::Songs { offset, count } => (None, Read::SongPage { offset: start(offset), count: n(count) }),
        HostRead::Random { size, genre } => (None, Read::RandomSongs { size: n(size), genre }),
        HostRead::ByGenre { genre, offset, count } => (None, Read::SongsByGenre { genre, offset: start(offset), count: n(count) }),
        HostRead::Similar { id, count, artist } => {
            let ItemKey { source, id } = ItemKey::from_text(&id);
            (source, if artist { Read::SimilarToArtist { id, count: n(count) } } else { Read::SimilarSongs { id, count: n(count) } })
        }
        HostRead::About { id, similar } => {
            let ItemKey { source, id } = ItemKey::from_text(&id);
            (source, if similar { Read::SimilarArtists { id } } else { Read::ArtistAbout { id } })
        }
        HostRead::Top { name, id } => {
            let key = id.as_deref().map(ItemKey::from_text);
            (key.as_ref().and_then(|k| k.source.clone()), Read::TopSongs { name, id: key.map(|k| k.id) })
        }
        HostRead::Lyrics { id } => of(id, |song_id| Read::LyricsBySong { song_id }),
        HostRead::Search { query, songs, albums, artists } => (None, Read::Search { query, songs: n(songs), albums: n(albums), artists: n(artists) }),
        HostRead::Album { id } => of(id, |id| Read::AlbumById { id }),
        HostRead::Artist { id } => of(id, |id| Read::ArtistById { id }),
        HostRead::Playlist { id } => of(id, |id| Read::PlaylistById { id }),
        HostRead::Song { id } => of(id, |id| Read::SongById { id }),
        HostRead::Favorites { .. } | HostRead::Playlists => return Err(nowhere("the host's own lists")),
    };
    let page = match (&read, &source) {
        // A group's search is its members'.
        (Read::Search { .. }, _) => client.read_now(read).await?,
        (_, None) => client.cached_or_fetched(read).await?.ok_or_else(|| NetError::Parse { reason: "no guest page".into() })?,
        (_, Some(member)) => {
            let page = client.in_source(&source)?.cached_or_fetched(read).await?.ok_or_else(|| NetError::Parse { reason: "no guest page".into() })?;
            crate::sources::stamped(page, member)
        }
    };
    host_page(client, page, paired)
}

fn host_page(client: &Client, mut page: Page, paired: bool) -> NetResult<HostPage> {
    if matches!(client.core.kind(), ServerKind::Local | ServerKind::Group) {
        use crate::db::ItemKind;
        let (songs, albums, artists) = crate::cache_policy::records(&mut page);
        for song in songs { remote_art(&client.core, &song.source, ItemKind::Song, &song.id, &mut song.cover_art); }
        for album in albums { remote_art(&client.core, &album.source, ItemKind::Album, &album.id, &mut album.cover_art); }
        for artist in artists { remote_art(&client.core, &artist.source, ItemKind::Artist, &artist.id, &mut artist.cover_art); }
        match &mut page {
            Page::PlaylistPage { v } => v.playlist.cover_art = v.songs.iter().find_map(|s| s.cover_art.clone()),
            Page::Found { v } => v.playlists.iter_mut().for_each(|p| p.cover_art = None),
            _ => {}
        }
    }
    use crate::{Album, Artist, Playlist};
    // The host's favorites are its own: a guest sees none of them. A paired device sees them, as they are
    // the same person's.
    let paired_song = |s: Song| {
        let (starred, at) = (s.starred, s.starred_at);
        Song { starred: paired && starred, starred_at: at.filter(|_| paired), ..guest_song(s) }
    };
    let songs = |v: Vec<Song>| v.into_iter().map(paired_song).collect::<Vec<_>>();
    let album = |a: Album| Album { id: guest_id(a.id.clone(), &a.source), artist_id: a.artist_id.clone().map(|id| guest_id(id, &a.source)), starred: paired && a.starred, starred_at: a.starred_at.filter(|_| paired), user_rating: 0, play_count: 0, source: None, cover_art: guest_art(a.cover_art), ..a };
    let albums = |v: Vec<Album>| v.into_iter().map(album).collect::<Vec<_>>();
    let artist = |a: Artist| Artist { id: guest_id(a.id.clone(), &a.source), starred: paired && a.starred, starred_at: a.starred_at.filter(|_| paired), artist_image_url: None, source: None, cover_art: guest_art(a.cover_art), ..a };
    let playlist = |p: Playlist| Playlist {
        id: guest_id(p.id.clone(), &p.source), source: None, cover_art: guest_art(p.cover_art), owner: None, comment: None,
        starred: None, starred_at: None, ..p
    };
    Ok(match page {
        Page::Albums { v } => HostPage::Albums { albums: albums(v) },
        Page::Artists { v } => HostPage::Artists { artists: v.into_iter().map(artist).collect(), next: None },
        Page::Genres { v } => HostPage::Genres { genres: v, next: None },
        Page::Songs { v } => HostPage::Songs { songs: songs(v) },
        Page::About { v } => HostPage::About { info: nori_model::ArtistInfo { similar: v.similar.into_iter().map(artist).collect(), image_url: None, ..v } },
        Page::LyricsPage { v } => HostPage::Lyrics { lyrics: v },
        Page::Found { v } => HostPage::Found { songs: songs(v.songs), albums: albums(v.albums), artists: v.artists.into_iter().map(artist).collect(), playlists: v.playlists.into_iter().filter(|p| paired || p.public).map(playlist).collect() },
        Page::AlbumPage { v } => HostPage::Album { album: Box::new(album(v.album)), songs: songs(v.songs), next: None },
        Page::ArtistPage { v } => HostPage::Artist { artist: artist(v.artist), albums: albums(v.albums), top_songs: songs(v.songs), next: None },
        Page::PlaylistPage { v } if paired || v.playlist.public => HostPage::Playlist { playlist: playlist(v.playlist), songs: songs(v.songs), next: None },
        Page::OneSong { v } => HostPage::Song { song: v.map(|s| Box::new(paired_song(s))) },
        Page::StarredPage { v } if paired => HostPage::Favorites {
            songs: songs(v.songs), albums: albums(v.albums), artists: v.artists.into_iter().map(artist).collect(), more: None, version: None, edit: None,
        },
        _ => return Err(nowhere("guest page")),
    })
}

/// Takes a paired device's `write` in the library `owner` holds, as a change made here: its ids are the
/// ones that device's pages gave ([`guest_id`]), each of the owner's own items. A browser holds no
/// library another device reads.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn answer_write(owner: &Arc<Client>, write: HostWrite) -> NetResult<()> {
    let own = |id: String| {
        let key = ItemKey::from_text(&id);
        if key.source.is_some() || key.id.is_empty() {
            return Err(nowhere("an item of another source"));
        }
        Ok(key.id)
    };
    let songs = |ids: Vec<String>| ids.into_iter().map(own).collect::<NetResult<Vec<_>>>();
    let write = match write {
        // A playlist's seal is the reading device's own (favorites.rs).
        HostWrite::Star { kind: crate::client::Starrable::Playlist, .. } => return Err(nowhere("a playlist seal")),
        HostWrite::Star { kind, id, on } => return owner.star(kind, own(id)?, on, Arc::new(NotShown)).await,
        HostWrite::Create { name, songs: ids } => Write::CreatePlaylist { name, song_ids: songs(ids)? },
        HostWrite::Add { id, songs: ids } => Write::AddToPlaylist { id: own(id)?, song_ids: songs(ids)? },
        HostWrite::Remove { id, index } => Write::RemoveFromPlaylist { id: own(id)?, index },
        HostWrite::Row { id, row } => return owner.edit_local_row(&own(id)?, row),
        HostWrite::Rename { id, name } => Write::RenamePlaylist { id: own(id)?, name },
        HostWrite::Replace { id, songs: ids } => Write::ReplacePlaylist { id: own(id)?, song_ids: songs(ids)? },
        HostWrite::Delete { id } => Write::DeletePlaylist { id: own(id)? },
    };
    owner.write(write).await
}

/// A paired device's like moves no mark on this device's screens but through its remote.
#[cfg(not(target_arch = "wasm32"))]
struct NotShown;

#[cfg(not(target_arch = "wasm32"))]
impl crate::library::StarsShown for NotShown {
    fn moved(&self) {}
}

/// Where song `key` streams from at most `kbps` (0: as it is), as its source's provider resolves it;
/// `anew` when the guest's last URL was refused. Only a provider that resolves its addresses hands one
/// out: an address that is a URL already may carry the account, and a file is this device's. Those
/// songs the host's device serves itself, at its door's `noriRemote.audio` ([`answer_audio`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn answer_source(client: &Arc<Client>, key: ItemKey, kbps: u32, anew: bool) -> NetResult<HostSource> {
    let guest_id = key.text().into_owned();
    let client = client.in_source(&key.source)?;
    let Some(resolver) = client.stream_resolver() else {
        let len = client.core.session.song(&key).map_or(0, |s| s.size);
        let parts = (len > 0).then_some(nori_remote::wire::SourceParts { len, most: AUDIO_PART });
        return Ok(HostSource { url: nori_remote::lan::target("noriRemote.audio", &[("id".into(), guest_id)]), parts });
    };
    let address = client.core.provider().stream(&client, key.id, StreamQuality { bit_rate: kbps, format: String::new() }).url;
    if anew {
        resolver.refused(&address);
    }
    let url = resolver.resolve(&address).ok_or_else(|| nowhere("stream a guest may fetch"))??;
    let parts = resolver.parts(&address).map(|p| nori_remote::wire::SourceParts { len: p.len, most: p.most });
    Ok(HostSource { url, parts })
}

/// The most bytes of a song one guest's ask of the host's device carries.
const AUDIO_PART: u64 = 1 << 20;

/// Song `key`'s bytes from `from` to `to` (inclusive; its end, or [`AUDIO_PART`] past `from`, when
/// sooner), as the host's device has them: read from its file here, or fetched with its own account.
pub(crate) async fn answer_audio(client: &Arc<Client>, key: ItemKey, from: u64, to: Option<u64>) -> NetResult<nori_remote::lan::Audio> {
    answer_range(client, key, from, to, false).await
}

pub(crate) async fn answer_original(client: &Arc<Client>, key: ItemKey, from: u64, to: Option<u64>) -> NetResult<nori_remote::lan::Audio> {
    answer_range(client, key, from, to, true).await
}

async fn answer_range(client: &Arc<Client>, key: ItemKey, from: u64, to: Option<u64>, original: bool) -> NetResult<nori_remote::lan::Audio> {
    let client = client.in_source(&key.source)?;
    let last = to.unwrap_or(u64::MAX).min(from.saturating_add(AUDIO_PART - 1));
    if last < from {
        return Err(NetError::Http { status: 416 });
    }
    let provider = client.core.provider();
    if let Some(file) = provider.file(&client, &key.id) {
        use std::io::{Read, Seek};
        let failed = |e: std::io::Error| NetError::Transport { kind: crate::transport::FailureKind::Other, detail: Some(e.to_string()) };
        let mut source = file.open().map_err(failed)?;
        let total = source.byte_len();
        source.seek(std::io::SeekFrom::Start(from)).map_err(failed)?;
        let mut bytes = Vec::new();
        source.take(last - from + 1).read_to_end(&mut bytes).map_err(failed)?;
        let content_type = format!("audio/{}", file.extension());
        return Ok(nori_remote::lan::Audio { bytes, start: from, total, content_type });
    }
    // A private relay may already have served part of the original file. Never
    // continue it with a player-specific transcode, even from the whole-file cache.
    let raw = original && client.core.kind() == ServerKind::Subsonic && !key.id.starts_with("ext-");
    let quality = if raw { StreamQuality { bit_rate: 0, format: "raw".into() } } else { StreamQuality::default() };
    #[cfg(not(target_arch = "wasm32"))]
    let id = key.id.clone();
    let url = provider.stream(&client, key.id, quality).url;
    #[cfg(not(target_arch = "wasm32"))]
    if from > 0 && client.guests_songs.lock().iter().any(|s| s.id == id && s.raw == raw) {
        return part_of_whole(&client, &id, raw, url, from, last).await;
    }
    let headers = HashMap::from([("Range".to_string(), format!("bytes={from}-{last}"))]);
    // A server that ignores ranges is read no further than a part is long.
    let r = client.transport.send(Exchange { url: url.clone(), headers, timeout_ms: SOURCE_TIMEOUT_MS, most: Some(last - from + 1), ..Default::default() }).await?;
    let header = |name: &str| r.headers.iter().find(|h| h.name == name).map(|h| h.value.clone());
    let content_type = header("content-type").unwrap_or_else(|| "application/octet-stream".into());
    // An error said as Subsonic says one, or a proxy's page: no part of a song.
    if (200..300).contains(&r.status) && !song_type(&content_type) {
        return Err(NetError::Http { status: 502 });
    }
    match r.status {
        206 => {
            let mut ranges = r.headers.iter().filter(|h| h.name == "content-range");
            let invalid = NetError::Http { status: 502 };
            let Some((start, end, total)) = ranges.next().and_then(|h| audio_range(&h.value)) else {
                return Err(invalid);
            };
            let length = end.checked_sub(start).and_then(|n| n.checked_add(1));
            if ranges.next().is_some() || start != from || end > last || length != Some(r.body.len() as u64) {
                return Err(invalid);
            }
            Ok(nori_remote::lan::Audio { bytes: r.body, start, total, content_type })
        }
        // A server that ignores ranges sends the file from its start: its first part is one, and for the next
        // the whole comes once.
        200..=299 if from == 0 => {
            let got = r.body.len() as u64;
            // Its length, or its end where that came before the part's.
            let total = header("content-length").and_then(|l| l.parse().ok()).or((got <= last).then_some(got));
            Ok(nori_remote::lan::Audio { bytes: r.body, start: 0, total, content_type })
        }
        #[cfg(not(target_arch = "wasm32"))]
        200..=299 => part_of_whole(&client, &id, raw, url, from, last).await,
        status => Err(NetError::Http { status }),
    }
}

/// A partial response must identify its bytes even when the full length is unknown.
fn audio_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    fn number(s: &str) -> Option<u64> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    let (unit, range) = value.trim().split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (span, total) = range.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let end = number(end)?;
    let total = if total == "*" { None } else { Some(number(total)?) };
    if total.is_some_and(|n| n <= end) {
        return None;
    }
    Some((number(start)?, end, total))
}

/// Whether an answer of `content_type` can be a song.
fn song_type(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    !kind.starts_with("text/") && !kind.ends_with("json") && !kind.ends_with("xml")
}

/// A song guests read here in parts, held whole: None until it came, and one of them waits for it for all.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct GuestsSong {
    id: String,
    raw: bool,
    song: Arc<futures_util::lock::Mutex<Option<nori_net::whole::Whole>>>,
}

/// The songs held whole at once: the one playing and the next.
#[cfg(not(target_arch = "wasm32"))]
const GUESTS_SONGS: usize = 2;

/// The part from `from` to `last` of song `id` held whole, fetched from `url` where it is not yet.
#[cfg(not(target_arch = "wasm32"))]
async fn part_of_whole(client: &Arc<Client>, id: &str, raw: bool, url: String, from: u64, last: u64) -> NetResult<nori_remote::lan::Audio> {
    let slot = {
        let mut songs = client.guests_songs.lock();
        let held = songs.iter().position(|s| s.id == id && s.raw == raw).map(|at| songs.remove(at));
        let held = held.unwrap_or_else(|| GuestsSong { id: id.into(), raw, song: Default::default() });
        let slot = held.song.clone();
        if songs.len() >= GUESTS_SONGS {
            songs.remove(0);
        }
        songs.push(held);
        slot
    };
    let failed = |e: std::io::Error| NetError::Transport { kind: crate::transport::FailureKind::Io, detail: Some(e.to_string()) };
    let mut held = slot.lock().await;
    if held.is_none() {
        // Beside the database, where one is kept: a phone has no folder for passing files.
        let kept = client.core.db.lock().path().filter(|p| !p.is_empty()).and_then(|p| Some(std::path::Path::new(p).parent()?.to_path_buf()));
        let dir = kept.unwrap_or_else(std::env::temp_dir);
        nori_net::whole::sweep(&dir);
        let song = nori_net::whole::Whole::fetch(&*client.transport, url, &dir).await?.map_err(|status| NetError::Http { status })?;
        if !song.content_type.as_deref().is_none_or(song_type) {
            return Err(NetError::Http { status: 502 });
        }
        *held = Some(song);
    }
    let Some(song) = held.as_mut() else { return Err(NetError::Http { status: 502 }) };
    let total = song.len;
    if from >= total {
        // Cut short, or another file by now: the next ask has it come again.
        *held = None;
        return Err(NetError::Http { status: 416 });
    }
    let bytes = song.read(from, last).map_err(failed)?;
    let content_type = song.content_type.clone().unwrap_or_else(|| "application/octet-stream".into());
    Ok(nori_remote::lan::Audio { bytes, start: from, total: Some(total), content_type })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::block;
    use crate::Keyed;

    #[test]
    fn the_host_rejects_personal_library_orders_and_foreign_cover_addresses() {
        let (c, wire) = crate::client::tests::client(crate::client::NetProfile::default());
        for order in ["starred", "frequent", "recent", "undefined"] {
            let read = HostRead::Albums { order: order.into(), size: 10, offset: 0, genre: None, released: false };
            assert!(block(answer_read(&c, read, false)).is_err());
        }
        assert!(block(answer_read(&c, HostRead::Cover { id: "https://other.invalid".into() }, false)).is_err());
        // The host's favorites and playlists are its own: only a paired device of the group reads them.
        assert!(block(answer_read(&c, HostRead::Favorites { offset: 0, count: 10 }, false)).is_err());
        assert!(block(answer_read(&c, HostRead::Playlists, false)).is_err());
        assert!(wire.asked().is_empty());
    }

    /// A guest's new releases are asked for so that a host from before them answers by year.
    #[test]
    fn an_older_host_answers_new_releases_by_year() {
        let asked = |kind| host_read(&Read::AlbumList { kind, size: 20, offset: 0, genre: None }, &ServerKind::Subsonic).unwrap();
        let new = asked(AlbumSort::NewReleases);
        assert_eq!(serde_json::to_string(&new).unwrap(), r#"{"albums":{"order":"byYear","size":20,"offset":0,"genre":null,"released":true}}"#);
        assert_eq!(serde_json::to_string(&asked(AlbumSort::ByYear)).unwrap(), r#"{"albums":{"order":"byYear","size":20,"offset":0,"genre":null}}"#, "as older hosts read it");

        let (c, _) = crate::client::tests::client(crate::client::NetProfile::default());
        let today = crate::ReleaseDate::from_number(crate::cache_policy::today_number()).unwrap();
        let album = |id: &str, original| crate::Album { id: id.into(), name: id.into(), year: today.year, release_date: Some(today), original_release_date: original, ..Default::default() };
        let reissue = album("a reissue", crate::ReleaseDate::from_number(19730301));
        crate::db::index(&mut c.core.db.lock(), &[], &[reissue, album("new", None)], &[]).unwrap();
        for (key, value) in [("index.synced_state", "4"), ("index.synced_folders", ""), ("index.synced_albums", "1"), ("index.synced_dates", "1")] {
            c.core.kv_put(key, value);
        }
        let HostPage::Albums { albums } = block(answer_read(&c, new, false)).unwrap() else { panic!("no albums") };
        assert_eq!(albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["new", "a reissue"]);
    }

    /// A guest reads a long song in parts from a server that ignores ranges: it comes whole once, into a file.
    #[test]
    fn a_song_its_server_sends_only_whole_is_read_in_parts() {
        let (c, wire) = crate::client::tests::client(crate::client::NetProfile::default());
        let song: String = (0..AUDIO_PART * 3 + 10).map(|i| char::from(b'a' + (i % 23) as u8)).collect();
        wire.route("stream", &song);
        let key = || ItemKey::from_text("s1");
        let mut read = String::new();
        for n in 0..4 {
            let part = block(answer_audio(&c, key(), n * AUDIO_PART, None)).unwrap();
            assert_eq!((part.start, part.total), (n * AUDIO_PART, (n > 0).then_some(song.len() as u64)));
            read.push_str(std::str::from_utf8(&part.bytes).unwrap());
        }
        assert!(read == song);
        assert_eq!(wire.asked().len(), 3, "its first part, the second, and the whole for all others");
        assert!(wire.sent.lock().iter().all(|x| x.most.is_some() != x.to_file.is_some()), "never whole in memory");
        // Another guest reads the next song meanwhile, and neither has the other's come again.
        let part = |id: &str| block(answer_audio(&c, ItemKey::from_text(id), AUDIO_PART, None)).unwrap().bytes.len() as u64;
        for id in ["s2", "s1", "s2", "s1"] {
            assert_eq!(part(id), AUDIO_PART);
        }
        assert_eq!(wire.asked().len(), 5);
        assert!(block(answer_audio(&c, key(), AUDIO_PART * 9, None)).is_err(), "past its end");
    }

    /// Navidrome answers a PNG cover with a PNG, at 320 pixels often more than a guest is sent.
    #[test]
    fn a_guest_gets_a_cover_its_server_sends_too_large() {
        let (c, wire) = crate::client::tests::client(crate::client::NetProfile::default());
        let grain = |x: u32, y: u32| (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761).to_be_bytes();
        let photo = image::RgbImage::from_fn(320, 320, |x, y| {
            let g = grain(x, y);
            image::Rgb([(x / 2) as u8 + g[0] / 8, (y / 2) as u8 + g[1] / 8, 90 + g[2] / 8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        photo.write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert!(png.get_ref().len() > MAX_COVER);
        wire.answers.lock().push_back(Ok((200, png.into_inner())));
        let HostPage::Cover { data } = block(answer_read(&c, HostRead::Cover { id: "al-1".into() }, false)).unwrap() else { panic!("no cover") };
        let sent = STANDARD.decode(data).unwrap();
        assert!(thumbnail(&sent));
        assert_eq!(image::load_from_memory(&sent).unwrap().width(), 320);
        assert_eq!(wire.asked().len(), 1);
    }

    #[test]
    fn a_guest_can_still_open_a_public_playlist_but_not_a_private_one() {
        let (c, wire) = crate::client::tests::client(crate::client::NetProfile::default());
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"1","public":true,"entry":[{"id":"s1","title":"One","isDir":false}]}}}"#);
        let HostPage::Playlist { songs, playlist, .. } = block(answer_read(&c, HostRead::Playlist { id: "1".into() }, false)).unwrap() else { panic!("no playlist") };
        assert!(playlist.public);
        assert_eq!(songs[0].title, "One");
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"2","entry":[{"id":"s2","title":"Two","isDir":false}]}}}"#);
        assert!(block(answer_read(&c, HostRead::Playlist { id: "2".into() }, false)).is_err());
    }

    #[test]
    fn a_guest_never_learns_the_host_s_favorites() {
        let song = Song { id: "s".into(), starred: true, starred_at: Some(5), user_rating: 4, play_count: 9, ..Default::default() };
        let guest = guest_song(song.clone());
        assert_eq!((guest.starred, guest.starred_at, guest.user_rating, guest.play_count), (false, None, 0, 0));
    }

    #[test]
    fn only_a_provider_song_offers_the_permission_in_a_group() {
        let page = |id: &str| HostPage::Song { song: Some(Box::new(guest_song(Song { id: id.into(), source: Some("member_a".into()), ..Default::default() }))) };
        assert!(!has_provider_songs(&page("local")));
        assert!(has_provider_songs(&page("ext-deezer-song-1")));
    }

    /// A group host reads its guest's album from the member it names, and the guest knows each item by
    /// an id naming that member, which the host takes back to it.
    #[test]
    fn a_group_host_reads_its_guests_items_from_their_members() {
        let (_dir, g, a, b) = crate::sources::tests::saved_group();
        a.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"Same","artistId":"ar","song":[{"id":"1","title":"One","isDir":false,"albumId":"al","artistId":"ar"}]}}}"#);
        let HostPage::Album { album, songs, next: None } = block(answer_read(&g, HostRead::Album { id: "al\u{1f}a".into() }, false)).unwrap() else { panic!("an album") };
        assert_eq!((album.id.as_str(), album.source.as_deref()), ("al\u{1f}a", None));
        let ids: Vec<_> = songs.iter().map(|s| (s.id.as_str(), s.album_id.as_deref(), s.source.as_deref())).collect();
        assert_eq!(ids, [("1\u{1f}a", Some("al\u{1f}a"), None)]);
        let back: Vec<_> = songs.into_iter().map(host_song).map(|s| (s.key(), s.album_id, s.artist_id)).collect();
        assert_eq!(back, [(ItemKey { source: Some("a".into()), id: "1".into() }, Some("al".into()), Some("ar".into()))], "the guest's songs are the member's");
        assert!(b.asked().is_empty(), "{:?}", b.asked());
    }

    /// A group's covers name the member they are of, whom only the host knows: a guest asks for them as
    /// they were named, whether its host's Home names one or the queue does.
    #[test]
    fn a_guest_of_a_group_host_asks_for_its_members_covers() {
        let (_dir, g, a, b) = crate::sources::tests::saved_group();
        let (guest, wire) = crate::client::tests::client(crate::client::NetProfile::default());
        for (kind, member) in [(ServerKind::Subsonic, "a"), (ServerKind::Group, "b")] {
            guest.core.configure_profile(SavedServer { id: "j".into(), kind, url: "http://10.0.0.2:4100".into(), api_key: nori_remote::guest_key("lan-s3cret"), ..Default::default() }).unwrap();
            let named = ItemKey { source: Some(member.into()), id: "mf-1".into() }.text().into_owned();
            let address = guest.core.cover_address(named.clone(), 640).expect("an address");
            assert!(guest.core.cover_addresses(&named, 640).is_some());
            let (_, id) = guest.jam_cover_of(&address).expect("this session's own");
            assert_eq!(id, named);
            let _ = block(answer_read(&g, HostRead::Cover { id }, false));
        }
        assert_eq!((a.asked().len(), b.asked().len()), (1, 1), "each member's server for its own");
        assert!(wire.asked().is_empty());
    }

    /// A LAN jam guest of a group's host plays the host's songs as its own: it is no group itself.
    #[test]
    fn a_guest_of_a_group_host_plays_its_hosts_songs() {
        let (c, _) = crate::client::tests::client(crate::client::NetProfile::default());
        let guest = SavedServer { id: "j".into(), kind: ServerKind::Group, url: "http://10.0.0.2:4100".into(), api_key: nori_remote::guest_key("lan-s3cret"), ..Default::default() };
        c.core.configure_profile(guest).unwrap();
        assert!(c.in_source(&None).is_ok(), "the host's song plays here");
    }

    #[test]
    fn a_refused_url_is_asked_anew_and_refused_fresh_means_not_here() {
        let mut r = Refusals::default();
        assert!(!r.ask("a"), "a first ask is no fresh one");
        assert!(!r.refused("a"), "refused once");
        assert!(r.ask("a"), "then the host resolves it anew");
        assert!(r.refused("a"), "refused fresh too: not here");
        assert!(!r.refused("b") && r.ask("b") && !r.ask("b"), "each address on its own, fresh once");
    }
}
