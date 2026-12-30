//! The coarse path: one page per call, answered as JSON on a callback, cached copy first and the
//! server's after it when it differs. Lists of songs a page showed are kept by the request's token so a
//! tap plays from them without sending songs back across.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use nori_core::browse::{
    AlbumOrder, album_sorts, artist_rows, artist_sort_direction, artist_sort_kept, artist_sort_saved, artist_sorts, home_row_more, home_row_page,
    next_album_page, playlist_sort_direction, playlist_sort_kept, playlist_sort_saved, playlist_sorts, shelf_albums_read, song_sort_direction, song_sort_kept, song_sort_saved, song_sorts,
    library_sort_direction, library_sort_kept, library_sort_saved, library_sorts, sort_picked, sort_reversed_kept, sort_reversed_saved, sort_way,
    playlist_song_order_kept, playlist_song_order_picked, playlist_song_order_saved, playlist_song_sort_direction, playlist_songs_in_order,
    AlbumSort, HomeShelf, LibrarySection, LibrarySort, PlaylistSongOrder, PlaylistSongSort, SortDirection, SortedList, SortPick,
};
use nori_core::browse::{genre_sort_direction, genre_sort_kept, genre_sort_saved, genre_sorts};
use nori_core::overview::{LibraryShelf, LibraryShelfItems};
use nori_core::cache_policy::{Page, Read};
use nori_core::home::HomePlace;
use nori_core::numbers::{self, POINT};
use nori_core::client::{NetResult, Starrable};
use nori_core::share::ShareKind;
use nori_core::transfers::DownloadFailure;
use nori_core::transport::{HttpStatus, NetError};
use nori_core::menus::{download_entries, page_actions, playlist_edits, DownloadAct, PageAction, PageKind, PlaylistEdit, SongDownload};
use nori_core::pages::{folder_song_order, release_groups, FolderSort};
use nori_core::mixes::board::{MixLookup, MixTile};
use nori_core::stage::QueueRows;
use nori_core::{Album, Artist, Lyrics, OriginKind, PageOrigin, Playlist, Song};
use nori_core::lyrics_follow::LyricsNow;
use nori_core::search::SearchShown;
use nori_covers::loader::Ticket;
use nori_engine::State;
use nori_host::session::read_pages;
use nori_host::pages::{HomePart, PageAsk, PageFailed, PageGot, ShelfItems};
use nori_host::Fetch;
use nori_core::settings::HomeRow;
use nori_core::setup::{setup_answers, setup_covers, setup_settings, SetupAnswer, SetupStep};
use serde_json::{json, Value};

use crate::paging;
use crate::session::{c_text, server, with_session};

pub const PAGE_HOME: i32 = 1;
pub const PAGE_ALBUMS: i32 = 2;
/// [`PAGE_ALBUMS`]' `arg` for the favorite albums only, all on one page.
const ALBUMS_FAVORITES: &str = "favorites";
pub const PAGE_ARTISTS: i32 = 3;
pub const PAGE_PLAYLISTS: i32 = 4;
pub const PAGE_SONGS: i32 = 5;
pub const PAGE_GENRES: i32 = 6;
pub const PAGE_DOWNLOADS: i32 = 7;
pub const PAGE_ALBUM: i32 = 8;
pub const PAGE_ARTIST: i32 = 9;
pub const PAGE_PLAYLIST: i32 = 10;
pub const PAGE_GENRE: i32 = 11;
pub const PAGE_QUEUE: i32 = 12;
pub const PAGE_SEARCH: i32 = 13;
pub const PAGE_STARRED: i32 = 14;

/// Albums asked per list page.
const ALBUM_PAGE: i32 = 500;
/// Song lists kept for taps; older pages fall off.
const KEPT_LISTS: usize = 24;
/// Lists of pages gone or read again that are kept too, for a menu still open on one of their songs.
const KEPT_LEFT: usize = 3;

pub const PAGE_MIX: i32 = 15;
/// The smart playlists list (built-ins and saved).
pub const PAGE_SMARTS: i32 = 16;
/// One smart playlist by id: its songs.
pub const PAGE_SMART: i32 = 17;
pub const PAGE_DOWNLOADED_ALBUM: i32 = 18;
pub const PAGE_DOWNLOADED_ARTIST: i32 = 22;
pub const PAGE_DOWNLOADED_PLAYLIST: i32 = 23;
/// A Home row in full: `arg` is its shelf's key, then a newline and the offset of a page past the first.
pub const PAGE_HOME_ROW: i32 = 19;
/// This iPhone's listening history: `arg` empty for its newest page.
pub const PAGE_HISTORY: i32 = 20;
/// The listening stats: `arg` as [`stats`] reads it.
pub const PAGE_STATS: i32 = 21;
pub const PAGE_LIBRARY: i32 = 24;
/// The decades with songs, newest first, and one by its first year: the iPhone's.
pub const PAGE_DECADES: i32 = 28;
pub const PAGE_DECADE: i32 = 29;
/// What downloads, waits, failed and finished lately: the iPhone's download queue.
pub const PAGE_DOWNLOADING: i32 = 30;
pub const PAGE_FOLDERS: i32 = 25;
pub const PAGE_FOLDER: i32 = 26;
/// The radio stations, each a song row that plays it alone.
pub const PAGE_RADIO: i32 = 27;
/// A source's own shelf on Home, whole, its songs first: `arg` Home's list and the shelf's first row in it.
pub const PAGE_SHELF: i32 = 31;

pub type PageFn = unsafe extern "C" fn(u64, *const c_char);
/// `(token, width, height, rgba, len, owner, stand_in)`: the pixels stay valid until `owner` is given to
/// [`nori_ios_cover_release`], so the app draws from them without a copy; `stand_in`: a picture that
/// shows while the cover's own comes, which comes after it.
pub type CoverFn = unsafe extern "C" fn(u64, u32, u32, *const u8, usize, *mut std::ffi::c_void, bool);

/// What keeps a handed-out picture's pixels alive.
type Keep = Box<dyn std::any::Any + Send>;

/// Hands `keep`'s pixels (`pixels` of it) to the cover callback, as a stand-in with `stand_in`; without a
/// callback they are dropped.
fn hand<T: Send + 'static>(token: u64, width: u32, height: u32, keep: T, pixels: fn(&T) -> &[u8], stand_in: bool) {
    let Some(cb) = *lock(&COVER_HOOK) else { return };
    let (at, len) = {
        let p = pixels(&keep);
        (p.as_ptr(), p.len())
    };
    // Moving `keep` into the box does not move the heap buffer `at` points into.
    let owner = Box::into_raw(Box::new(Box::new(keep) as Keep)).cast::<std::ffi::c_void>();
    unsafe { cb(token, width, height, at, len, owner, stand_in) };
}

/// Lets go of a picture the cover callback was handed.
///
/// # Safety
/// `owner` came with a cover callback and is released once.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_cover_release(owner: *mut std::ffi::c_void) {
    nori_core::door::door(|| {
        if !owner.is_null() {
            // SAFETY: made by `Box::into_raw` in `hand` (the caller's promise).
            drop(unsafe { Box::from_raw(owner.cast::<Keep>()) });
        }
    })
}

// ABI tests share callbacks and retained lists.
#[cfg(test)]
pub(crate) static ABI_IN_USE: Mutex<()> = Mutex::new(());

static PAGE_HOOK: Mutex<Option<PageFn>> = Mutex::new(None);
static COVER_HOOK: Mutex<Option<CoverFn>> = Mutex::new(None);

/// The songs of one answer, as the app shows them: a row's tap finds its song by the answer's `list`
/// and the row's index, so an answer that comes after the app drew another never moves a tap.
struct List {
    /// Its handle, sent with the answer as `list`.
    id: u64,
    /// The read it answered.
    token: u64,
    songs: Vec<Song>,
    origin: Option<PageOrigin>,
    /// The playlist it is, when the profile may change it (the core's `playlist_editable_in`).
    editable: Option<Playlist>,
    /// The id it is kept downloaded under as it changes once downloaded whole (`Fetch::kept_id`): a
    /// playlist of a source of the profile, or the favorites.
    kept: Option<String>,
    /// A playlist's page: the order `songs` are kept in, as shown.
    order: Option<ListOrder>,
    /// Lists of their own among `songs`, one after another (Home's shelves of songs).
    parts: Vec<Part>,
}

/// One of Home's shelves of songs among a list's.
struct Part {
    /// Where it ends in the list.
    to: usize,
    origin: PageOrigin,
    /// What goes on under its songs, as a section ([`feed_shelf`]).
    cards: Option<Value>,
}

/// The order a playlist's page shows its songs in (`browse::playlist_songs_in_order`). The list keeps
/// them as shown, so a tap, Play and the song menus take them as seen. Only a change to the playlist,
/// or keeping it downloaded, needs its own order back, through `places`.
struct ListOrder {
    /// A page read may deliver its list after a reopen forgot the previous client's lists.
    owner: Weak<nori_core::client::Client>,
    filling: bool,
    playlist: Playlist,
    order: PlaylistSongOrder,
    /// The playlist's own row of each song shown.
    places: Vec<u32>,
}

impl List {
    /// Row `index` as the playlist holds it, and whether the rows show in the playlist's own order.
    fn own_row(&self, index: u32) -> Option<(u32, bool)> {
        match &self.order {
            Some(o) => Some((*o.places.get(index as usize)?, o.order.is_own())),
            None => Some((index, true)),
        }
    }

    /// The list row `index` belongs to: all of it, or the part it is in; with the row's place there.
    fn part(&self, index: usize) -> (Vec<Song>, usize, Option<PageOrigin>) {
        let mut from = 0;
        for p in &self.parts {
            if (from..p.to).contains(&index) {
                return (self.songs[from..p.to.min(self.songs.len())].to_vec(), index - from, Some(p.origin.clone()));
            }
            from = p.to;
        }
        (self.songs.clone(), index, self.origin.clone())
    }

    /// The songs in the playlist's own order.
    fn own_songs(&self) -> Vec<Song> {
        let Some(o) = &self.order else { return self.songs.clone() };
        let mut own: Vec<(u32, &Song)> = o.places.iter().copied().zip(&self.songs).collect();
        own.sort_unstable_by_key(|&(place, _)| place);
        own.into_iter().map(|(_, s)| s.clone()).collect()
    }
}

static LISTS: Mutex<VecDeque<List>> = Mutex::new(VecDeque::new());
/// The last list handle given.
/// The pages let go of whose lists are kept, oldest first.
static LEFT: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static LAST_LIST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TICKETS: Mutex<Vec<(u64, Ticket)>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps `songs`, read for `token`, as a list of its own; its handle.
pub(crate) fn keep_list(token: u64, songs: Vec<Song>, origin: Option<PageOrigin>) -> u64 {
    keep(List { id: 0, token, songs, origin, editable: None, kept: None, order: None, parts: Vec::new() })
}

/// Keeps `list` under a new handle (its `id` is replaced); the handle. Of its token's lists, the one
/// before stays too: the app may still show it. The oldest fall off, except those whose page still reads
/// more pages: its next page extends its list.
fn keep(mut list: List) -> u64 {
    let id = LAST_LIST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    list.id = id;
    let token = list.token;
    let mut lists = lock(&LISTS);
    if let Some(newest) = lists.iter().rposition(|l| l.token == token) {
        let newest = lists[newest].id;
        lists.retain(|l| l.token != token || l.id == newest);
    }
    lists.push_back(list);
    while lists.len() > KEPT_LISTS {
        let Some(oldest) = lists.iter().position(|l| !crate::paging::reads(l.token)) else { break };
        lists.remove(oldest);
    }
    id
}

/// `v` with the handle of the list its songs are kept as.
fn with_list(mut v: Value, list: u64) -> Value {
    v["list"] = json!(list);
    v
}

/// What row `index` of list `list` offers to change, when it is a playlist the account may change. Its
/// moves only while the rows show in the playlist's own order.
pub(crate) fn list_edits(list: u64, index: u32) -> Vec<PlaylistEdit> {
    let lists = lock(&LISTS);
    let Some(l) = lists.iter().find(|l| l.id == list) else { return Vec::new() };
    let Some((own, own_order)) = l.own_row(index) else { return Vec::new() };
    playlist_edits(own, l.songs.len() as u32, l.editable.is_some(), own_order)
}

/// The change `edit` of row `index` of list `list` makes, when it is a playlist the profile may change:
/// to the playlist's own row, in its own order.
pub(crate) fn list_edit(list: u64, index: u32, edit: PlaylistEdit) -> Option<(Playlist, nori_host::session::PlaylistChange)> {
    let lists = lock(&LISTS);
    let l = lists.iter().find(|l| l.id == list)?;
    let (index, _) = l.own_row(index)?;
    let playlist = l.editable.clone()?;
    let songs = nori_core::sources::playlist_row_ids(&playlist, &l.own_songs());
    Some((playlist, nori_host::session::PlaylistChange::Edit { songs, index, edit }))
}

/// A drag names positions in the complete playlist, including repeated songs.
pub(crate) fn list_move(list: u64, from: u32, to: u32) -> Option<(Playlist, nori_host::session::PlaylistChange)> {
    let lists = lock(&LISTS);
    let l = lists.iter().find(|l| l.id == list)?;
    let order = l.order.as_ref()?;
    if order.filling || !order.order.is_own() || from == to || from.max(to) as usize >= l.songs.len() {
        return None;
    }
    let playlist = l.editable.clone()?;
    let songs = nori_core::sources::playlist_row_ids(&playlist, &l.songs);
    Some((playlist, nori_host::session::PlaylistChange::Move { songs, from, to }))
}

/// The page of `token` is gone, or read anew under another: of the lists of such pages the newest
/// [`KEPT_LEFT`] stay.
#[no_mangle]
pub extern "C" fn nori_ios_forget(token: u64) {
    nori_core::door::door(|| {
        let mut left = lock(&LEFT);
        let mut lists = lock(&LISTS);
        left.retain(|t| *t != token && lists.iter().any(|l| l.token == *t));
        if token != 0 && lists.iter().any(|l| l.token == token) {
            left.push(token);
        }
        while left.len() > KEPT_LEFT {
            let gone = left.remove(0);
            lists.retain(|l| l.token != gone);
        }
    })
}

/// Memory is short: only the lists of pages still there stay.
pub(crate) fn trim_lists() {
    let left = std::mem::take(&mut *lock(&LEFT));
    lock(&LISTS).retain(|l| !left.contains(&l.token));
}

/// The session closed: its lists name another server's songs.
pub(crate) fn forget_lists() {
    lock(&LISTS).clear();
    lock(&SHELF).take();
    lock(&SEARCHING).take();
}

pub(crate) fn list_songs(list: u64) -> Option<(Vec<Song>, Option<PageOrigin>)> {
    lock(&LISTS)
        .iter()
        .find(|l| l.id == list)
        .map(|l| (l.songs.clone(), l.origin.clone()))
}

/// The list row `index` of list `list` belongs to ([`List::part`]).
fn list_part(list: u64, index: usize) -> Option<(Vec<Song>, usize, Option<PageOrigin>)> {
    lock(&LISTS).iter().find(|l| l.id == list).map(|l| l.part(index))
}

/// What goes on under the songs of Home's shelf that row `index` of list `list` is in.
fn list_part_cards(list: u64, index: usize) -> Option<Value> {
    lock(&LISTS).iter().find(|l| l.id == list)?.parts.iter().find(|p| index < p.to)?.cards.clone()
}

/// A shelf's page by its `arg`, its songs, where they play from and what goes on under them.
type OpenShelf = (String, Vec<Song>, Option<PageOrigin>, Option<Value>);

/// The shelf of songs opened whole last ([`PAGE_SHELF`]): its page reads it again after Home let go of it.
static SHELF: Mutex<Option<OpenShelf>> = Mutex::new(None);

/// The page list `list` was read for.
pub(crate) fn list_origin(list: u64) -> Option<PageOrigin> {
    lock(&LISTS).iter().find(|l| l.id == list)?.origin.clone()
}

/// Song `i` of list `list`, copying only that song.
pub(crate) fn list_song(list: u64, i: usize) -> Option<Song> {
    lock(&LISTS).iter().find(|l| l.id == list)?.songs.get(i).cloned()
}

/// Appends a page to the newest list read for `token`, in place (its rows keep their places), now the
/// newest list. Its length before, or None when none is kept.
pub(crate) fn extend_list(token: u64, more: &[Song]) -> Option<usize> {
    let mut lists = lock(&LISTS);
    let at = lists.iter().rposition(|l| l.token == token)?;
    let mut l = lists.remove(at)?;
    let from = l.songs.len();
    l.songs.extend_from_slice(more);
    lists.push_back(l);
    Some(from)
}

pub(crate) fn send(token: u64, v: &Value) {
    if lock(&PAGE_HOOK).is_some() {
        hand_page(token, &written(v));
    }
}

/// The answer `v` as it is sent, its rows marked.
fn written(v: &Value) -> CString {
    let marked = v.get("sections").and_then(|_| marked(v));
    CString::new(marked.as_ref().unwrap_or(v).to_string().replace('\0', " ")).unwrap_or_default()
}

fn hand_page(token: u64, text: &CString) {
    let hook = *lock(&PAGE_HOOK);
    if let Some(cb) = hook {
        unsafe { cb(token, text.as_ptr()) };
    }
}

/// The page `v` with its rows' download and source marks, while a session is open.
pub(crate) fn marked(v: &Value) -> Option<Value> {
    with_session(|s| with_source_marks(s, with_download_marks(s, v.clone())))
}

/// `v`'s song rows with their download marks, `dl` (menus.rs's `download_glyphs`): 1 on its way, 2
/// downloaded, none without a mark. A collection's page has its head say when every song is downloaded.
fn with_download_marks(s: &nori_host::session::Session, mut v: Value) -> Value {
    use nori_core::menus::DownloadGlyph;
    let page = matches!(v["head"]["k"].as_str(), Some("album" | "downloadedAlbum" | "downloadedPlaylist" | "playlist" | "mix" | "smart"));
    let Some(sections) = v["sections"].as_array_mut() else { return v };
    let mut rows: Vec<&mut Value> = sections.iter_mut().filter_map(|x| x["items"].as_array_mut()).flatten().filter(|r| r["k"] == "song").collect();
    let ids: Vec<nori_core::ItemKey> = rows.iter().map(|r| row_key(r)).collect();
    let marks = s.download_glyphs(&ids, page);
    for (row, mark) in rows.iter_mut().zip(marks).filter(|(_, m)| *m != DownloadGlyph::None) {
        row["dl"] = json!(mark_of(&mark));
    }
    v
}

/// A download mark as the rows have it (`dl`).
fn mark_of(mark: &nori_core::menus::DownloadGlyph) -> u8 {
    use nori_core::menus::DownloadGlyph;
    match mark {
        DownloadGlyph::Done => 2,
        DownloadGlyph::Ring | DownloadGlyph::Failed => 1,
        DownloadGlyph::None => 0,
    }
}

/// `v`'s items with the circle of the source `src` names, `mark`: `{icon, letter}` as the profile lists
/// show it, where the profile in use shows them (`source_marks_shown`).
fn with_source_marks(s: &nori_host::session::Session, mut v: Value) -> Value {
    let prefs = s.core.session.settings.current().unwrap_or_default();
    let list = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() };
    if !nori_core::settings::source_marks_shown(list) {
        return v;
    }
    let Some(sections) = v["sections"].as_array_mut() else { return v };
    for row in sections.iter_mut().filter_map(|x| x["items"].as_array_mut()).flatten().filter(|r| r["src"].is_string()) {
        let source = row["src"].as_str().map(String::from);
        if let Some(sv) = nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), source) {
            let letter = nori_core::settings::profile_letter(sv.clone(), nori_core::settings::label(&sv.name, &sv.url));
            row["mark"] = json!({ "icon": sv.icon.id(), "letter": letter });
        }
    }
    v
}

fn send_error(token: u64, e: &nori_core::transport::NetError) {
    send(token, &failure(e.clone()));
}

/// A failure as a page's answer says it: its code and detail.
fn failure(e: NetError) -> Value {
    let (code, detail) = crate::account::fail(e);
    json!({ "error": code, "detail": detail.unwrap_or_default() })
}

/// An action's success value or its failure as owned JSON.
pub(crate) fn action(result: NetResult<impl Into<Value>>) -> *mut c_char {
    let value = match result {
        Ok(value) => json!({ "value": value.into() }),
        Err(error) => failure(error),
    };
    owned(&value)
}

/// A failed server search, kept as its fallback's reason in the page's own words ([`failure`]).
fn search_failure(e: &nori_core::transport::NetError) -> String {
    failure(e.clone()).to_string()
}

fn cover(c: &Option<String>) -> &str {
    c.as_deref().unwrap_or("")
}

/// An album, artist, playlist or song as the app hands it back: its id, and where it is kept when that
/// is not the profile's own source: another source, or this device for a playlist of nori's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ItemRef {
    pub(crate) id: String,
    pub(crate) source: Option<String>,
    pub(crate) mixed: bool,
}

impl ItemRef {
    /// What the app is given for the item: the bare id for one of the profile's own source, else this as
    /// JSON, so a profile of one source crosses as before.
    pub(crate) fn sent(id: &str, source: &Option<String>, mixed: bool) -> String {
        match (source, mixed) {
            (None, false) => id.to_string(),
            _ => json!({ "id": id, "source": source, "mixed": mixed }).to_string(),
        }
    }

    /// What the app handed back, as [`ItemRef::sent`] gave it: JSON, or a bare id of the profile's own.
    pub(crate) fn taken(arg: &str) -> ItemRef {
        match serde_json::from_str::<Value>(arg) {
            Ok(v) if v.is_object() => ItemRef {
                id: v["id"].as_str().unwrap_or_default().to_string(),
                source: v["source"].as_str().map(String::from),
                mixed: v["mixed"].as_bool().unwrap_or(false),
            },
            _ => ItemRef { id: arg.to_string(), ..ItemRef::default() },
        }
    }

    /// The playlist it names, as far as changing it needs.
    pub(crate) fn playlist(self) -> Playlist {
        Playlist { id: self.id, source: self.source, mixed: self.mixed, ..Playlist::default() }
    }

    pub(crate) fn at(&self) -> nori_core::sources::PlaylistAt {
        nori_core::sources::playlist_at(&self.clone().playlist())
    }
}

/// An item's link to album or artist `id` of `source` ([`ItemRef::sent`]); empty for none.
fn link(id: &Option<String>, source: &Option<String>) -> String {
    id.as_deref().map(|id| ItemRef::sent(id, source, false)).unwrap_or_default()
}

/// A song row's key, from its `src` and `id`.
fn row_key(row: &Value) -> nori_core::ItemKey {
    nori_core::ItemKey { source: row["src"].as_str().map(String::from), id: row["id"].as_str().unwrap_or_default().to_string() }
}

/// A song as the app lists it; `key` is what tells it apart in the queue and the player (`ItemKey::text`).
pub(crate) fn song_json(s: &Song, i: usize) -> Value {
    json!({
        "k": "song", "explicit": s.explicit_status == nori_core::ExplicitStatus::Explicit, "id": s.id, "key": nori_core::Keyed::key(s).text(), "ref": ItemRef::sent(&s.id, &s.source, false), "t": s.title, "s": s.artist, "a": s.album,
        "albumId": link(&s.album_id, &s.source), "artistId": link(&s.artist_id, &s.source),
        "c": cover(&s.cover_art), "d": s.duration, "i": i, "x": s.is_external, "n": s.track,
        "disc": s.disc_number, "st": s.starred, "src": s.source, "station": nori_core::is_radio(&s.id), "unsealed": !nori_core::song_starrable(&s.id),
    })
}

pub(crate) fn album_json(a: &Album) -> Value {
    let sub = if a.subtitle.is_empty() {
        &a.artist
    } else {
        &a.subtitle
    };
    json!({
        "k": "album", "id": a.id, "ref": ItemRef::sent(&a.id, &a.source, false), "t": a.name, "s": sub, "c": cover(&a.cover_art), "y": a.year,
        "x": a.is_external, "by": a.artist, "artistId": link(&a.artist_id, &a.source), "src": a.source,
    })
}

/// An artist's page: a shelf per kind of release (`pages::release_groups`; `kind` its `ReleaseKind`, for
/// the app to word), then the songs its provider lists, kept for `token` to play from a tap.
/// An artist's page, with its about part once read: the biography and the pages to read on first (key
/// `about`: a `bio` item, then a `link` item each, its address the id and which page its `t`), the similar
/// artists last (key `similar`).
fn artist_page(token: u64, v: &nori_core::ArtistDetail, about: Option<&nori_core::pages::ArtistAbout>, top: &[Song]) -> Value {
    let a = &v.artist;
    // The songs its provider lists or its top songs, either a list of its own on the iPhone: played from a row
    // they are not the page's Play, which plays all of the artist's.
    let songs = if v.songs.is_empty() { top } else { &v.songs };
    let list = keep_list(token, songs.to_vec(), Some(PageOrigin::of(ARTIST_SONGS, a.id.as_str(), a.source.clone())));
    let mut sections: Vec<Value> = Vec::new();
    if let Some(about) = about {
        let bio = about.biography.iter().map(|b| json!({ "k": "bio", "id": "", "t": b }));
        let links = [("lastFm", &about.last_fm), ("musicBrainz", &about.musicbrainz)].into_iter().filter_map(|(n, url)| Some(json!({ "k": "link", "id": url.as_deref()?, "t": n })));
        sections.push(section("about", false, bio.chain(links).collect()));
    }
    sections.extend(release_groups(&v.albums)
        .into_iter()
        .map(|g| {
            let mut s = section("release", true, g.albums.iter().filter_map(|&i| v.albums.get(i as usize)).map(album_json).collect());
            s["kind"] = json!(g.kind as u8);
            s
        }));
    if !songs.is_empty() {
        let mut rows = songs_section(if v.songs.is_empty() { "topSongs" } else { "songs" }, songs, 0);
        for (row, song) in rows["items"].as_array_mut().into_iter().flatten().zip(songs) {
            let year = (song.year > 0).then(|| song.year.to_string());
            row["line"] = json!([Some(song.album.clone()).filter(|a| !a.is_empty()), year].into_iter().flatten().collect::<Vec<_>>().join(" · "));
        }
        if !v.songs.is_empty() {
            rows["shown"] = json!(nori_core::browse::songs_shown(songs.len() as u32, false));
        }
        sections.push(rows);
    }
    if let Some(about) = about.filter(|a| !a.similar.is_empty()) {
        sections.push(section("similar", true, about.similar.iter().map(artist_json).collect()));
    }
    json!({
        "head": {
            "k": "artist", "id": a.id, "ref": ItemRef::sent(&a.id, &a.source, false), "t": a.name, "c": cover(&a.cover_art), "st": a.starred,
            // No count while more may come.
            "n": if v.filling { 0 } else { v.albums.len() }, "ns": if v.filling { 0 } else { v.songs.len() }, "albumSongs": v.release_songs.filter(|_| !v.filling).unwrap_or_default(),
        },
        "sections": sections,
        "list": list,
    })
}

/// The page an artist's own songs are the list of.
const ARTIST_SONGS: OriginKind = OriginKind::ArtistTop;

/// What a genre's page lists over its songs, read from the offline index with the genre locked in as the
/// Library's lists read theirs: its picture and counts (`Core::scope_summary`), its artists A to Z, and its
/// albums in the Library's albums order. None without an index.
struct GenreShelves {
    summary: nori_core::browse::ScopeSummary,
    artists: Vec<Artist>,
    albums: Vec<Album>,
}

/// `name`'s shelves as `core` keeps them, albums in `order`.
fn genre_shelves(core: &nori_core::Core, name: &str, order: AlbumOrder) -> Result<Option<GenreShelves>, nori_core::CoreError> {
    scope_shelves(core, nori_core::browse::genre_scope(name.into()), order)
}

/// `songs`, all that is in `scope`, in the order kept for the Library's songs.
fn scope_songs(core: &nori_core::Core, scope: &nori_core::browse::LibraryFilter, songs: Vec<Song>) -> Vec<Song> {
    let ordered = songs_left(core, false, scope).unwrap_or_default();
    // The index may know fewer than the source gave.
    if ordered.len() == songs.len() { ordered } else { songs }
}

/// Every song `filter` leaves, in the order kept for the Library's songs.
fn songs_left(core: &nori_core::Core, favorites: bool, filter: &nori_core::browse::LibraryFilter) -> Result<Vec<Song>, nori_core::CoreError> {
    let prefs = list_prefs();
    let (turned, sort) = (turned(&prefs, PAGE_SONGS), song_sort_saved(prefs));
    core.songs_filtered_whole(&sort, turned, favorites, filter)
}

/// What a Filter leaves of the albums or the songs on the page of a genre or a decade (`scope`), as that page's
/// section; the songs under a list of their own (`list`), which a tap plays from.
pub(crate) fn scope_left(core: &nori_core::Core, scope: nori_core::browse::LibraryFilter, albums: bool, to: Narrowed, from: PageOrigin) -> Result<Value, nori_core::CoreError> {
    let filter = nori_core::browse::scoped(scope.clone(), to.filter);
    if !albums {
        let songs = songs_left(core, to.favorites, &filter)?;
        let v = json!({ "sections": [songs_section("songs", &songs, 0)] });
        return Ok(with_list(v, keep_list(0, songs, Some(from))));
    }
    let order = AlbumOrder::saved(list_prefs(), true);
    let most = core.scope_summary(scope)?.map_or(0, |s| s.albums);
    let left = if most > 0 { core.albums_filtered(order.sort, order.reversed, to.favorites, filter, 0, most)? } else { Vec::new() };
    Ok(json!({ "sections": [section("albums", true, left.iter().map(album_json).collect())] }))
}

/// The shelves of what is in `scope`: a genre, or a decade.
fn scope_shelves(core: &nori_core::Core, scope: nori_core::browse::LibraryFilter, order: AlbumOrder) -> Result<Option<GenreShelves>, nori_core::CoreError> {
    let Some(summary) = core.scope_summary(scope.clone())? else { return Ok(None) };
    let prefs = list_prefs();
    let (by, turned) = (artist_sort_saved(prefs.clone()), turned(&prefs, PAGE_ARTISTS));
    let artists = core.artists_in_order(core.artists_in(scope.clone())?, by, turned)?;
    // All its albums: a heading's arrow opens the whole shelf as a grid.
    let albums = if summary.albums > 0 { core.albums_filtered(order.sort, order.reversed, false, scope, 0, summary.albums)? } else { Vec::new() };
    Ok(Some(GenreShelves { summary, artists, albums }))
}

/// A genre's page: its artists and its albums (`shelves`, each heading's
/// arrow opening the whole list as a grid), then all its songs under its hero, as a mix's page has them, kept
/// for `token` to play from a tap and for Play and Shuffle. Its picture is its tile's mosaic on the All page
/// (four covers, fewer the first), else `cover`.
/// Without an index, its songs alone.
fn genre_page(token: u64, name: &str, songs: Vec<Song>, shelves: Option<GenreShelves>, cover: Option<String>, from: PageOrigin) -> Value {
    let seconds: u64 = songs.iter().map(|s| s.duration as u64).sum();
    let mut sections = Vec::new();
    let mut covers = Vec::new();
    if let Some(GenreShelves { summary, artists, albums }) = shelves {
        if !artists.is_empty() {
            sections.push(section("artists", true, artists.iter().map(artist_json).collect()));
        }
        if !albums.is_empty() {
            sections.push(section("albums", true, albums.iter().map(album_json).collect()));
        }
        covers = summary.covers;
    }
    sections.push(songs_section("songs", &songs, 0));
    let cover = covers.first().cloned().or(cover);
    let v = json!({
        "head": { "k": "genre", "id": name, "t": name, "c": cover, "covers": covers, "n": songs.len(), "count": songs.len(), "sec": seconds },
        "sections": sections,
    });
    let list = keep_list(token, songs, Some(from));
    with_list(v, list)
}

/// A playlist's page: its head, and its songs in the order picked for it, kept for `token`. `whole`: they are all
/// it holds, not only those downloaded, whose rows are not the playlist's own to change.
pub(super) fn playlist_page(client: &Arc<nori_core::client::Client>, token: u64, v: &nori_core::PlaylistDetail, prefs: HashMap<String, String>, show_notes: bool, whole: bool) -> Value {
    let pl = &v.playlist;
    let editable = (whole && playlist_editable(client, pl)).then(|| pl.clone());
    let note = if show_notes { nori_core::pages::playlist_description(pl.comment.clone(), true) } else { None };
    let imported = v.imported && editable.is_some();
    let at = nori_core::sources::playlist_at(pl);
    let kept = matches!(at, nori_core::sources::PlaylistAt::Source { .. } if whole).then(|| pl.id.clone());
    let (songs, mut order, sorts) = in_kept_order(&v.songs, pl, prefs);
    order.owner = Arc::downgrade(client);
    order.filling = v.filling;
    let reorderable = editable.is_some() && songs.len() > 1 && !order.filling && order.order.is_own();
    let section = songs_section("songs", &songs, 0);
    let origin = if whole { Fetch::Playlist(pl.id.clone(), at).origin() } else { v.queue.origin() };
    let list = keep(List { id: 0, token, songs, origin: Some(origin), editable, kept, order: Some(order), parts: Vec::new() });
    let mut head = json!({
        "k": "playlist", "id": pl.id, "ref": ItemRef::sent(&pl.id, &pl.source, pl.mixed), "t": pl.name, "s": pl.owner.as_deref().unwrap_or(""),
        // Filling, as many as its source says, its length still unknown.
        "c": cover(&pl.cover_art), "sec": if v.filling { 0 } else { v.seconds }, "n": v.total,
        "note": note.unwrap_or_default(),
        "findable": nori_core::pages::filter_offered(v.songs.len() as u32, false),
        "imported": imported,
        // One of the files on this device: its page saves it as one.
        "m3u": nori_core::m3u::local_playlist_id(pl.id.clone()),
        "reorderable": reorderable,
        "filling": v.filling,
        "sorts": sorts,
    });
    saved_json(&mut head, pl);
    with_list(json!({ "head": head, "sections": [section] }), list)
}

fn album_page(v: &nori_core::AlbumDetail) -> Value {
    let a = &v.album;
    let quality = |s: &Song| nori_core::numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate).map(|q| q.trim_end_matches(".0").replace(' ', "\u{a0}"));
    let sections: Vec<Value> = if v.discs.iter().any(|d| d.headed) {
        v.discs.iter().map(|d| {
            let rows = d.songs.iter().filter_map(|&i| v.songs.get(i as usize).map(|s| song_json(s, i as usize))).collect();
            let mut disc = section("disc", false, rows);
            disc["disc"] = json!(d.disc);
            disc["title"] = json!(d.title);
            disc
        }).collect()
    } else {
        vec![songs_section("songs", &v.songs, 0)]
    };
    json!({
        "head": {
            "k": "album", "id": a.id, "ref": ItemRef::sent(&a.id, &a.source, false), "t": a.name, "s": a.artist,
            "artistId": link(&a.artist_id, &a.source), "c": cover(&a.cover_art),
            "y": a.year, "g": a.genre.as_deref().unwrap_or(""), "sec": v.seconds,
            "n": v.songs.len(), "st": a.starred,
            // What its songs are, for the caption: the first one's format, or its codec alone; and every one of them.
            "format": v.songs.first().and_then(quality), "codec": v.songs.first().map(|s| s.suffix.to_uppercase()),
            "formats": v.songs.iter().filter_map(quality).fold(Vec::new(), |mut all, q| {
                if !all.contains(&q) {
                    all.push(q);
                }
                all
            }),
            "explicit": a.explicit_status == nori_core::ExplicitStatus::Explicit,
        },
        "sections": sections,
    })
}

fn artist_json(a: &Artist) -> Value {
    json!({ "k": "artist", "id": a.id, "ref": ItemRef::sent(&a.id, &a.source, false), "t": a.name, "n": a.album_count, "c": cover(&a.cover_art), "x": a.is_external, "src": a.source })
}

/// A playlist row; `s` is its own line (a provider's, who made it), for one not counted until opened.
pub(crate) fn playlist_json(p: &Playlist) -> Value {
    let mut v = json!({ "k": "playlist", "id": p.id, "ref": ItemRef::sent(&p.id, &p.source, p.mixed), "t": p.name, "n": p.song_count, "d": p.duration, "c": cover(&p.cover_art), "src": p.source });
    if let Some(line) = &p.comment {
        v["s"] = json!(line);
    }
    saved_json(&mut v, p);
    v
}

/// A playlist that shows a seal: `seals`, and `st` whether it is sealed. Its seal is a favorite as any
/// other: saved to the account's library, or sealed on this device where the account can't keep it.
fn saved_json(v: &mut Value, p: &Playlist) {
    if let Some(saved) = p.starred {
        v["seals"] = json!(true);
        v["st"] = json!(saved);
    }
}

fn shared_playlist_json(p: &Playlist) -> Value {
    let mut v = playlist_json(p);
    if let Some(owner) = p.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
        v["playlistOwner"] = json!(owner);
    }
    v
}

/// Check the tapped row against the current preference, including after returning from Settings.
///
/// # Safety
/// Both strings must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_show_playlist_note(id: *const c_char, comment: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let show = with_session(|s| s.core.session.settings.in_effect(|p| p.playlist_notes)).unwrap_or(false);
        if !show { return 0; }
        let row = Playlist { id: c_text(id), comment: Some(c_text(comment)), ..Default::default() };
        i32::from(nori_core::pages::playlist_header_note(&row, show).is_some())
    })
}

/// The `arg` of a list with a single order, turned around: decades and folders.
const TURNED: &str = "turned";

/// The key the app titles a shelf of `section` by (`Say.shelf`) and the Library page its More row opens.
fn shelf_page(section: LibrarySection) -> Option<(&'static str, i32)> {
    match section {
        LibrarySection::Playlists => Some(("playlists", PAGE_PLAYLISTS)),
        LibrarySection::Albums => Some(("albums", PAGE_ALBUMS)),
        LibrarySection::Artists => Some(("artists", PAGE_ARTISTS)),
        LibrarySection::Songs => Some(("songs", PAGE_SONGS)),
        LibrarySection::Genres => Some(("genres", PAGE_GENRES)),
        LibrarySection::Decades => Some(("decades", PAGE_DECADES)),
        _ => None,
    }
}

/// Library > All as the app draws it: a titled list per shelf, in the core's order; `page` is the
/// section's page. The songs shown are kept as one list for `token`, so a tap plays from them.
fn library_page(token: u64, shelves: &[LibraryShelf]) -> Value {
    let mut songs: Vec<Song> = Vec::new();
    let mut sections = Vec::new();
    for shelf in shelves {
        let Some((key, page)) = shelf_page(shelf.section) else { continue };
        let mut items: Vec<Value> = match &shelf.items {
            LibraryShelfItems::Playlists { v } => v.iter().map(playlist_json).collect(),
            LibraryShelfItems::Albums { v } => v.iter().map(album_json).collect(),
            LibraryShelfItems::Artists { v } => v.iter().map(artist_json).collect(),
            LibraryShelfItems::Genres { v } => v.iter().map(genre_json).collect(),
            LibraryShelfItems::Songs { v } => {
                let from = songs.len();
                songs.extend(v.iter().cloned());
                songs[from..].iter().enumerate().map(|(i, s)| song_json(s, from + i)).collect()
            }
            LibraryShelfItems::Decades { v } => v.iter().map(decade_json).collect(),
        };
        // A genre, or a playlist its source gives no cover for, shows one of its albums', as a mix's row does.
        for (item, covers) in items.iter_mut().zip(&shelf.covers) {
            if let (Some(first), true) = (covers.first(), item["c"].as_str().is_none_or(str::is_empty)) {
                item["c"] = json!(first);
                item["covers"] = json!(covers);
            }
        }
        let mut s = section(key, false, items);
        s["page"] = json!(page);
        sections.push(s);
    }
    let list = keep_list(token, songs, None);
    json!({ "sections": sections, "list": list })
}

fn playlist_editable(client: &nori_core::client::Client, playlist: &Playlist) -> bool {
    let prefs = client.core().session.settings.current().unwrap_or_default();
    let user = nori_core::settings::source_profile(prefs.servers, prefs.active_server_id, playlist.source.clone())
        .map(|s| s.user).unwrap_or_default();
    client.playlist_editable_in(playlist, &user)
}

/// A smart playlist row: `n` is the built-in's [`SmartBuiltin`] for the client to word, or absent when named.
fn smart_json(p: &nori_core::SmartPlaylist) -> Value {
    let mut v = json!({ "k": "smart", "id": p.id, "t": p.name });
    if let Some(b) = p.builtin {
        v["n"] = json!(b as u8);
    }
    v
}

/// The definition of smart playlist `id`: a saved one, or a built-in.
fn smart_of(core: &nori_core::Core, id: &str) -> Option<nori_core::SmartPlaylist> {
    if let Ok(saved) = core.smart_list() {
        if let Some(p) = saved.into_iter().find(|p| p.id == id) {
            return Some(p);
        }
    }
    nori_core::smart::smart_defaults()
        .into_iter()
        .find(|p| p.id == id)
}

/// A "For you" tile: `n` is the mix's [`MixName`] for the client to word.
pub(crate) fn mix_json(t: &MixTile) -> Value {
    json!({
        "k": "mix", "id": t.id, "n": t.name as u8, "c": t.covers.first().map_or("", String::as_str),
        "covers": t.covers,
    })
}

fn genre_json(g: &nori_core::browse::GenreTile) -> Value {
    json!({ "k": "genre", "id": g.name, "t": g.name, "n": g.song_count, "c": g.cover_art })
}

/// A decade; `y` its first year, for the app to word.
fn decade_json(d: &nori_core::browse::Decade) -> Value {
    json!({ "k": "decade", "id": d.start.to_string(), "y": d.start, "n": d.song_count })
}

const FOLDER_SORTS: [FolderSort; 5] = [FolderSort::Original, FolderSort::Title, FolderSort::Artist, FolderSort::Album, FolderSort::Longest];

fn folder_sort_name(s: FolderSort) -> String {
    format!("{s:?}").to_uppercase()
}

/// A folder's order as its page asks for it: the order's name, and `turned` after a space for the other way.
fn folder_order(asked: &str) -> (FolderSort, bool) {
    let (name, way) = asked.split_once(' ').unwrap_or((asked, ""));
    let sort = FOLDER_SORTS.into_iter().find(|&s| folder_sort_name(s) == name).unwrap_or(FolderSort::Original);
    (sort, way == TURNED)
}

fn folder_json(f: &Artist) -> Value {
    json!({ "k": "folder", "id": f.id, "ref": ItemRef::sent(&f.id, &f.source, false), "t": f.name, "src": f.source })
}

/// The period, the source and whether to ask the server's new plays first, from [`stats`]' `arg`.
fn stats_asked(arg: &str) -> (nori_core::browse::StatsPeriod, nori_core::browse::StatsSource, bool) {
    use nori_core::browse::{StatsPeriod, StatsSource};
    let mut words = arg.split('\n');
    let period = words.next().and_then(|n| StatsPeriod::ALL.into_iter().find(|p| format!("{p:?}") == n)).unwrap_or(StatsPeriod::OPENED);
    let source = words.next().and_then(|n| StatsSource::ALL.into_iter().find(|s| format!("{s:?}") == n)).unwrap_or(StatsSource::Device);
    (period, source, words.next() == Some("1"))
}

/// The listening stats for `arg` (`period\nsource\nsync`, each by its core name; empty: the ones the page
/// opens on): the choices and the one taken, how the server account's plays stood when asked for (with
/// `sync`), the plays, the numbers under them, each hour's share of the busiest and the busiest hour and
/// weekday, and the top lists.
fn stats(client: &nori_core::client::Client, token: u64, arg: &str, sync: bool) -> Value {
    use nori_core::browse::{StatsPeriod, StatsSource};
    let (period, source, _) = stats_asked(arg);
    let now = nori_core::db::now_ms();
    let tz = (nori_core::library::local_offset_s(now / 1000) * 1000) as i32;
    let p = match nori_core::transport::block_on(client.listening_stats(period, source, tz, sync)) {
        Ok(p) => p,
        Err(e) => return json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() }),
    };
    let entries = |kind: &str, v: &[nori_core::TopEntry]| v.iter().map(|e| json!({
        "k": kind, "id": e.id, "ref": ItemRef::sent(&e.id, &e.source, false),
        "t": e.name, "n": e.plays, "ms": e.listened_ms, "c": e.cover_art,
    })).collect::<Vec<_>>();
    let st = p.stats;
    let list = keep_list(token, st.top_songs.iter().map(|t| t.song.clone()).collect(), None);
    json!({
        "list": list,
        "periods": StatsPeriod::ALL.map(|p| format!("{p:?}")),
        "sources": StatsSource::ALL.map(|s| format!("{s:?}")),
        "period": format!("{period:?}"),
        "source": format!("{source:?}"),
        "server": p.server.map(|s| format!("{s:?}")),
        "dated": p.dated,
        "plays": st.plays,
        "ms": st.listened_ms,
        "tiles": p.tiles.iter().map(|t| json!({ "k": format!("{:?}", t.kind), "n": t.value })).collect::<Vec<_>>(),
        "hours": p.hours,
        "hour": p.busiest_hour,
        "weekday": p.busiest_weekday,
        "songs": st.top_songs.iter().enumerate().map(|(i, t)| json!({
            "k": "song", "id": t.song.id, "i": i, "t": t.song.title, "s": t.song.artist, "n": t.plays, "c": t.song.cover_art,
        })).collect::<Vec<_>>(),
        "artists": entries("artist", &st.top_artists),
        "albums": entries("album", &st.top_albums),
        "genres": entries("genre", &st.top_genres),
    })
}

fn section(key: &str, grid: bool, items: Vec<Value>) -> Value {
    // Move the rows into place. Passing them through json! would rebuild every value.
    let mut section = json!({ "key": key, "grid": grid });
    section["items"] = Value::Array(items);
    section
}

/// A shelf of the sources' own Homes or of a plugin as sections (key `feed`): its songs (after `songs`, the
/// list taps play from), then its albums, playlists and artists side by side. The first of the two is titled as
/// the shelf is, and opens all of it. `nth` tells it from the others of its title.
fn feed_shelf(f: &nori_core::FeedShelf, nth: usize, songs: &mut Vec<Song>) -> Vec<Value> {
    let part = |kind: &str, mut v: Value| {
        v["id"] = json!(format!("feed {} {kind} {nth} {}", f.plugin.as_deref().unwrap_or_default(), f.title));
        v
    };
    let mut out = Vec::new();
    if !f.songs.is_empty() {
        out.push(part("songs", songs_section("feed", &f.songs, songs.len())));
        songs.extend(f.songs.iter().cloned());
    }
    let cards: Vec<Value> = f.albums.iter().map(album_json).chain(f.playlists.iter().map(playlist_json)).chain(f.artists.iter().map(artist_json)).collect();
    if !cards.is_empty() {
        out.push(part("cards", section("feed", true, cards)));
    }
    if let Some(first) = out.first_mut() {
        first["title"] = json!(f.title);
    }
    out
}

fn songs_section(key: &str, songs: &[Song], from: usize) -> Value {
    section(
        key,
        false,
        songs
            .iter()
            .enumerate()
            .map(|(i, s)| song_json(s, from + i))
            .collect(),
    )
}

/// The search's kinds as the page names its sections and chips.
fn kind_key(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => "songs",
        SearchKind::Albums => "albums",
        SearchKind::Artists => "artists",
        SearchKind::Playlists => "playlists",
    }
}

/// A search's view as the page draws it: the core's layout as sections (the top result's keyed `top`,
/// then a kind's each), what each plugin found under them ([`group_sections`]), the kind chips after All
/// (`kinds`) and the one lit (`kind`, null for All). Its songs are kept for `token` as the search's, so a tap
/// plays the one tapped alone.
fn found(token: u64, v: &nori_core::search::SearchView) -> Value {
    use nori_core::search::SearchKind;
    let r = v.answer.result().cloned().unwrap_or_default();
    let item = |kind: SearchKind, at: u32| found_row(&r, kind, at as usize, 0, v.library_only);
    let top = v.layout.top.map(|t| section("top", false, vec![item(t.kind, t.at)]));
    let mut sections: Vec<Value> = top.into_iter().chain(v.layout.sections.iter().map(|s| {
        let mut row = section(kind_key(s.kind), s.kind != SearchKind::Songs, s.items.iter().map(|&at| item(s.kind, at)).collect());
        row["more"] = json!(s.more);
        row
    })).collect();
    let mut songs = r.songs.clone();
    sections.extend(v.groups.iter().flat_map(|g| group_sections(g, v.library_only, &mut songs)));
    let list = keep_list(token, songs, Some(PageOrigin::new(OriginKind::Search, v.query.as_str())));
    json!({
        "server": matches!(v.answer, SearchShown::Found { .. } | SearchShown::NothingFound),
        "asking": matches!(v.answer, SearchShown::Asking { .. }),
        // Why the server's answer is missing, as [`failure`] says it, over what the index has.
        "fallback": match &v.answer {
            SearchShown::Failed { fallback, .. } => fallback.reason.as_deref().and_then(|r| serde_json::from_str::<Value>(r).ok()),
            _ => None,
        },
        "sections": sections,
        "kinds": v.kinds.iter().map(|&k| kind_key(k)).collect::<Vec<_>>(),
        "counts": v.kinds.iter().map(|&k| (kind_key(k), nori_core::search::count_of(&r, k))).collect::<HashMap<_, _>>(),
        "kind": v.kind.map(kind_key),
        // The kinds the server has more of than are counted.
        "beyond": v.more_to_load.iter().map(|&k| kind_key(k)).collect::<Vec<_>>(),
        // The kind picked has another page on the server: the list asks for it near its end
        // (`nori_ios_read_more`), and it comes as the kind's whole list again, from its first row.
        "more": v.kind.is_some_and(|k| v.more_to_load.contains(&k)),
        "from": 0,
        "libraryOnly": v.library_only,
        "libraryOffered": v.library_offered,
        "list": list,
    })
}

/// Result `at` of `kind` in `r` as a row, whose songs are kept from place `from` of the page's list. With the
/// Library switch on, a provider's stands dimmed.
fn found_row(r: &nori_core::SearchResult, kind: nori_core::search::SearchKind, at: usize, from: usize, library_only: bool) -> Value {
    use nori_core::search::SearchKind;
    let mut row = match kind {
        SearchKind::Songs => song_json(&r.songs[at], from + at),
        SearchKind::Albums => album_json(&r.albums[at]),
        SearchKind::Artists => artist_json(&r.artists[at]),
        SearchKind::Playlists => {
            let p = &r.playlists[at];
            let mut value = playlist_json(p);
            value["x"] = json!(nori_core::is_provider_id(&p.id));
            value
        }
    };
    if library_only && row["x"] == true {
        row["disabled"] = json!(true);
    }
    row
}

/// What a plugin found as sections keyed `group`, one per kind and the first titled as the plugin words it. Its
/// songs go after `songs`, the page's list. `id` tells a section from one of nori's or another plugin's with
/// the same items.
fn group_sections(g: &nori_core::search::SearchGroup, library_only: bool, songs: &mut Vec<Song>) -> Vec<Value> {
    use nori_core::search::{count_of, kinds_found, SearchKind};
    let from = songs.len();
    songs.extend(g.result.songs.iter().cloned());
    kinds_found(&g.result).into_iter().enumerate().map(|(n, kind)| {
        let rows = (0..count_of(&g.result, kind)).map(|at| found_row(&g.result, kind, at, from, library_only)).collect();
        let mut v = section("group", kind != SearchKind::Songs, rows);
        v["id"] = json!(format!("group {} {}", g.plugin, kind_key(kind)));
        if n == 0 {
            v["title"] = json!(g.title);
        }
        v
    }).collect()
}

/// The search page's newest read, and the search it is of. A plugin may still be at work for a search when the
/// page is read again (a kind picked): what comes then is that read's.
struct Searching {
    token: u64,
    query: String,
    core: std::sync::Weak<nori_core::Core>,
    /// Something came for it since it began.
    came: bool,
}

static SEARCHING: Mutex<Option<Searching>> = Mutex::new(None);

fn searches(token: u64, query: &str, core: &Arc<nori_core::Core>) {
    *lock(&SEARCHING) = Some(Searching { token, query: query.trim().to_string(), core: Arc::downgrade(core), came: false });
}

/// What a read of the search page starts with, unless something newer came for it already.
fn search_opens(token: u64, v: &nori_core::search::SearchView) {
    let text = written(&found(token, v));
    let now = lock(&SEARCHING);
    if now.as_ref().is_some_and(|s| s.token == token && !s.came) {
        hand_page(token, &text);
    }
}

/// Something came for the search `v` is of, on `core` (None: the one open): the newest read of it shows it.
pub(crate) fn search_came(core: Option<&Arc<nori_core::Core>>, v: &nori_core::search::SearchView) {
    let reading = |s: &&mut Searching| s.query == v.query && core.is_none_or(|c| std::ptr::eq(s.core.as_ptr(), Arc::as_ptr(c)));
    loop {
        let Some(token) = lock(&SEARCHING).as_mut().filter(reading).map(|s| s.token) else { return };
        let answer = match &v.answer {
            // Nothing to show at all: the page says why, as `send_error` would.
            SearchShown::Failed { index: None, fallback } if v.groups.is_empty() => {
                serde_json::from_str(fallback.reason.as_deref().unwrap_or_default()).unwrap_or(Value::Null)
            }
            _ => found(token, v),
        };
        let text = written(&answer);
        let mut now = lock(&SEARCHING);
        // Read again meanwhile: it is that read's.
        if let Some(s) = now.as_mut().filter(|s| s.token == token) {
            s.came = true;
            return hand_page(token, &text);
        }
    }
}

/// The search page `token` shows for `query` nears the end of its kind picked: the server's next page of
/// it, sent as the search's view again ([`found`]); nothing while there is no more to read.
pub(crate) fn search_more(token: u64, query: &str) {
    let Some(h) = with_session(|s| nori_host::session::Handle::clone(s)) else { return };
    let Some(kind) = h.search_typed(query).kind else { return };
    if let Some(v) = h.search_more_now(kind) {
        send(token, &found(token, &v));
    }
}

/// What the iPhone's Filter leaves of the Library's albums and of its songs: the favorites alone, and the metadata.
/// Kept here, as a list is asked for a page at a time.
static NARROWED: Mutex<[Option<Narrowed>; 2]> = Mutex::new([None, None]);

#[derive(Clone, Default)]
pub(crate) struct Narrowed {
    pub favorites: bool,
    pub filter: nori_core::browse::LibraryFilter,
}

pub(crate) fn narrow(albums: bool, to: Narrowed) {
    lock(&NARROWED)[usize::from(!albums)] = Some(to);
}

fn narrowed(albums: bool) -> Narrowed {
    lock(&NARROWED)[usize::from(!albums)].clone().unwrap_or_default()
}

/// A page of an album grid from `offset`, or with `favorites` the starred albums whole in `sort`'s order:
/// more follow while pages come full (`browse::next_album_page`).
fn album_grid(token: u64, client: &nori_core::client::Client, order: AlbumOrder, favorites: bool, offset: i32) {
    let Narrowed { favorites: only, filter } = narrowed(true);
    let favorites = favorites || only;
    let at = paging::From::Offset(offset as u32);
    if offset == 0 {
        paging::first(token, at);
    }
    let sort = order.sort;
    let read = pages_from(token, &mut |got| nori_core::transport::block_on(client.read_album_grid(order, favorites, filter.clone(), offset as u32, ALBUM_PAGE as u32, got)), &|p| {
        let Page::Albums { v } = p else { return None };
        let sections = if sort == AlbumSort::ArtistRows {
            artist_shelves(&v)
        } else {
            vec![section("albums", true, v.iter().map(album_json).collect())]
        };
        Some(json!({
            "more": paging::answered(token, at, next_album_page(sort, favorites, offset as u32, ALBUM_PAGE as u32, v.len() as u32).map(paging::From::Offset)),
            "from": offset,
            "sections": sections,
        }))
    });
    if !read {
        paging::failed(token, at);
    }
}

/// Albums in [`AlbumSort::ArtistRows`] order as a shelf per artist (`browse::artist_rows`), each titled
/// with its artist (`artistId` to open them) and counted in `n`. A page that goes on with the last
/// page's artist starts with that artist's shelf again, for the app to join.
fn artist_shelves(albums: &[Album]) -> Vec<Value> {
    let starts = artist_rows(albums.to_vec());
    starts
        .iter()
        .enumerate()
        .map(|(n, &from)| {
            let to = starts.get(n + 1).map_or(albums.len(), |&t| t as usize);
            let row = &albums[from as usize..to];
            let mut s = section("artistRow", true, row.iter().map(album_json).collect());
            s["title"] = json!(row[0].artist);
            s["artistId"] = json!(link(&row[0].artist_id, &row[0].source));
            s
        })
        .collect()
}

/// Each Home row with its shelf's key, which the app words and opens the row's full view by.
const SHELVES: [(HomeRow, &str); 8] = [
    (HomeRow::Playlists, "playlists"),
    (HomeRow::Recent, "recent"),
    (HomeRow::Newest, "newest"),
    (HomeRow::Frequent, "frequent"),
    (HomeRow::TopSongs, "topSongs"),
    (HomeRow::Random, "random"),
    (HomeRow::Starred, "starred"),
    (HomeRow::NewReleases, "newReleases"),
];

fn shelf_key(row: HomeRow) -> &'static str {
    SHELVES.iter().find(|(r, _)| *r == row).map_or("", |(_, k)| k)
}

fn shelf_row(key: &str) -> Option<HomeRow> {
    SHELVES.iter().find(|(_, k)| *k == key).map(|(r, _)| *r)
}

/// A page of Home row `row`'s full view from `offset` (`browse::home_row_page`): its albums or playlists
/// as a grid, its songs as a list kept for `token`; `more` while a page came full.
fn home_row(token: u64, client: &nori_core::client::Client, core: &nori_core::Core, row: HomeRow, offset: u32) {
    let Some(shelf) = home_row_page(row, offset) else {
        return send(token, &json!({ "sections": [], "from": offset }));
    };
    let key = shelf_key(row);
    let at = paging::From::Offset(offset);
    if offset == 0 {
        paging::first(token, at);
    }
    // Whether more may follow a page from `offset` that brought `got`.
    let more = |got: usize| paging::answered(token, at, home_row_more(shelf.clone(), got as u32).then_some(paging::From::Offset(offset + got as u32)));
    // A page of songs, going on with the list kept for `token`.
    let listed = |songs: Vec<Song>| {
        let from = if offset == 0 { None } else { extend_list(token, &songs) }.unwrap_or(0);
        let mut v = json!({
            "more": more(songs.len()), "from": offset,
            "sections": [songs_section(key, &songs, from)],
        });
        if offset == 0 {
            v["list"] = json!(keep_list(token, songs, Some(PageOrigin::new(OriginKind::Shelf, key))));
        }
        send(token, &v);
    };
    // Offline mode's come from the songs on this device, in the shelf's order.
    if client.offline_mode() {
        return match client.home_row_downloaded(row, offset) {
            Ok(Some(ShelfItems::Songs { v })) => listed(v),
            Ok(Some(ShelfItems::Albums { v })) => send(token, &json!({ "more": more(v.len()), "from": offset, "sections": [section(key, true, v.iter().map(album_json).collect())] })),
            Ok(Some(ShelfItems::Playlists { v })) => send(token, &json!({ "sections": [section(key, true, v.iter().map(playlist_json).collect())] })),
            Ok(None) => send(token, &json!({ "sections": [], "from": offset })),
            Err(e) => {
                paging::failed(token, at);
                send_error(token, &e);
            }
        };
    }
    match shelf.clone() {
        HomeShelf::Albums { sort, size, follows_stars } => {
            let read = pages_sent(client, token, shelf_albums_read(sort, size, follows_stars, offset), &|p| match p {
                Page::Albums { v } => Some(json!({
                    "more": more(v.len()), "from": offset,
                    "sections": [section(key, true, v.iter().map(album_json).collect())],
                })),
                _ => None,
            });
            if !read {
                paging::failed(token, at);
            }
        }
        HomeShelf::Songs { sort, descending, limit } => {
            let songs = match core.browse_songs(sort, descending, false, 0, 0, offset, limit) {
                Ok(songs) => songs,
                Err(e) => {
                    paging::failed(token, at);
                    return send_error(token, &e.into());
                }
            };
            listed(songs);
        }
        HomeShelf::Playlists { take } => pages(client, token, Read::PlaylistList, &|p| match p {
            Page::Playlists { v } => Some(json!({ "sections": [section(key, true, core.home_playlists(v, take).iter().map(playlist_json).collect())] })),
            _ => None,
        }),
    }
}

/// One of [`home_page`]'s `filters` as the app hands it back; None for All.
fn home_filter(arg: &str) -> Option<nori_core::home::HomeFilter> {
    let v = serde_json::from_str::<Value>(arg).ok()?;
    let text = |key: &str| v[key].as_str().map(String::from);
    Some(nori_core::home::HomeFilter { source: text("source"), id: text("id")?, label: text("label").unwrap_or_default() })
}

/// Home's shelves as sections, `mixes` first, and what its sources offer to narrow their own by (`filters`).
fn home_page(token: u64, rows: &[HomeRow], mixes: &[Value], shelves: &nori_host::pages::HomeShelves) -> Value {
    let mut songs = Vec::new();
    let mut parts = Vec::new();
    let mut sections = vec![section("mixes", true, mixes.to_vec())];
    let mut titled: HashMap<(Option<&str>, &str), usize> = HashMap::new();
    // How each row is drawn where shelves scroll sideways (`browse::home_shapes`).
    let shapes = nori_core::browse::home_shapes(rows.to_vec());
    for place in &shelves.places {
        match *place {
            HomePlace::Row { at } => {
                let Some(&row) = rows.get(at as usize) else { continue };
                let key = shelf_key(row);
                let mut shelf = match shelves.rows.get(at as usize).and_then(Option::as_ref) {
                    None => section(key, shelf_grid(row), Vec::new()),
                    Some(ShelfItems::Albums { v }) => section(key, true, v.iter().map(album_json).collect()),
                    Some(ShelfItems::Playlists { v }) => section(key, true, v.iter().map(playlist_json).collect()),
                    Some(ShelfItems::Songs { v }) => {
                        let shelf = songs_section(key, v, songs.len());
                        songs.extend(v.iter().cloned());
                        parts.push(Part { to: songs.len(), origin: PageOrigin::new(OriginKind::Shelf, key), cards: None });
                        shelf
                    }
                };
                shelf["shape"] = json!(shapes.get(at as usize).map(|s| format!("{s:?}")));
                sections.push(shelf);
            }
            HomePlace::Feed { at } => {
                let Some(f) = shelves.feed.get(at as usize) else { continue };
                let nth = titled.entry((f.plugin.as_deref(), &f.title)).or_default();
                let shelf = feed_shelf(f, *nth, &mut songs);
                *nth += 1;
                if !f.songs.is_empty() {
                    parts.push(Part { to: songs.len(), origin: PageOrigin::new(OriginKind::Shelf, f.title.as_str()), cards: shelf.get(1).cloned() });
                }
                sections.extend(shelf);
            }
        }
    }
    let filters: Vec<Value> = shelves.filters.iter().map(|f| json!({ "source": f.source, "id": f.id, "label": f.label })).collect();
    let list = keep(List { id: 0, token, songs, origin: None, editable: None, kept: None, order: None, parts });
    json!({ "sections": sections, "list": list, "filters": filters, "refused": shelves.refused })
}

/// A shelf of covers; songs are a list.
fn shelf_grid(row: HomeRow) -> bool {
    row != HomeRow::TopSongs
}

/// The running downloads' facts on their rows: `pct` whole percent (-1 unknown), `bps` bytes a second
/// (0 unknown), `eta` seconds left (-1 unknown). A song saved and still processing has none.
fn with_progress(core: &nori_core::Core, rows: &mut Value) {
    let Some(items) = rows["items"].as_array_mut() else { return };
    core.transfers().with(|t| {
        for v in items {
            if let (_, Some(f)) = t.row(&row_key(v)) {
                v["pct"] = json!(f.percent);
                v["bps"] = json!(f.speed_bps);
                v["eta"] = json!(f.eta_s);
            }
        }
    });
}

fn download_failure(failure: Option<DownloadFailure>) -> (i32, Option<String>) {
    match failure {
        Some(DownloadFailure::Authentication) => (1, None),
        Some(DownloadFailure::Forbidden) => (2, None),
        Some(DownloadFailure::NotFound) => (3, None),
        Some(DownloadFailure::Network) => (4, None),
        Some(DownloadFailure::Timeout) => (5, None),
        Some(DownloadFailure::Storage) => (6, None),
        Some(DownloadFailure::Http { status }) => (7, Some(HttpStatus(status).to_string())),
        Some(DownloadFailure::Other) | None => (8, None),
    }
}

fn with_download_failures(core: &nori_core::Core, rows: &mut Value) {
    let Some(items) = rows["items"].as_array_mut() else { return };
    let failures = core.download_failures(items.iter().map(row_key).collect());
    for (item, reason) in items.iter_mut().zip(failures) {
        let (code, detail) = download_failure(reason);
        item["downloadFailure"] = json!(code);
        item["downloadDetail"] = json!(detail);
    }
}

/// What the downloads are doing, for the Downloads page's card: `stage` "download" with the batch's facts
/// (`notice` 0 waiting for a network, 1 one song named, 2 one song, 3 several), or "work" with the saved
/// songs still waiting for each step; `stages` and `at` lay out its bar (the bytes, then the work after).
fn work_json(p: &nori_core::transfers::Progress) -> Value {
    use nori_core::transfers::{NoticeKind, Progress};
    match p {
        Progress::Fetching(n) => {
            let notice = match n.kind {
                NoticeKind::Waiting => 0,
                NoticeKind::OneNamed => 1,
                NoticeKind::One => 2,
                NoticeKind::Many => 3,
            };
            json!({ "stage": "download", "notice": notice, "position": n.position, "total": n.total, "song": n.current, "artist": n.artist, "album": n.label,
                    "permille": n.permille, "eta": n.eta_s, "stages": 1, "at": 0 })
        }
        Progress::Processing { work: w, after_fetching } => {
            let at = u8::from(*after_fetching);
            json!({ "stage": "work", "lyrics": w.lyrics, "analysing": w.analysing, "beats": w.beats, "permille": w.permille, "eta": w.eta_s, "stages": 1 + at, "at": at })
        }
    }
}

fn list_prefs() -> HashMap<String, String> {
    with_session(|s| s.core.session.settings.prefs(|p| p.list_prefs.clone())).unwrap_or_default()
}

/// Album `it`'s page from its source: the stored copy, then the source's.
fn album(client: &Arc<nori_core::client::Client>, token: u64, it: ItemRef) {
    pages_from(token, &mut |got| nori_host::session::read_pages_in(client, it.source.clone(), Read::AlbumById { id: it.id.clone() }, got), &|p| match p {
        Page::AlbumPage { v } => {
            let list = keep_list(token, v.songs.clone(), Some(Fetch::Album(v.album.id.clone(), v.album.source.clone()).origin()));
            Some(with_list(album_page(&v), list))
        }
        _ => None,
    });
}

/// Reads `read`, sending each page `make` turns into an answer; an error only when nothing came.
fn pages(
    client: &nori_core::client::Client,
    token: u64,
    read: Read,
    make: &dyn Fn(Page) -> Option<Value>,
) {
    pages_sent(client, token, read, make);
}

/// Sends each page `read` brings as `make` draws it; false when it failed (the failure is sent).
fn pages_sent(
    client: &nori_core::client::Client,
    token: u64,
    read: Read,
    make: &dyn Fn(Page) -> Option<Value>,
) -> bool {
    pages_from(token, &mut |got| read_pages(client, read.clone(), got), make)
}

/// [`pages_sent`] of what `reading` reads, handing each page to the function it is given.
fn pages_from(
    token: u64,
    reading: &mut nori_host::pages::PageReader<'_>,
    make: &dyn Fn(Page) -> Option<Value>,
) -> bool {
    let mut any = false;
    let r = reading(&mut |p| {
        if let Some(v) = make(p) {
            any = true;
            send(token, &v);
        }
    });
    match r {
        Ok(()) if !any => send(token, &json!({ "sections": [] })),
        Ok(()) => {}
        Err(e) => {
            send_error(token, &e);
            return false;
        }
    }
    true
}

pub(crate) fn read(token: u64, kind: i32, arg: String) {
    let Some((client, core)) = server() else {
        send(token, &json!({ "closed": true }));
        return;
    };
    match kind {
        // "For you", then the library's shelves and the sources' own (their feeds, titled as they title
        // them) in the order woven; all their songs one list for taps. A jam guest's mixes stay empty.
        // With one of a source's filters as `arg` ([`home_filter`]), what that leaves of its feed alone.
        PAGE_HOME => {
            let Some(h) = with_session(|s| nori_host::session::Handle::clone(s)) else { return };
            if let Some(filter) = home_filter(&arg) {
                return h.read_filtered_home(filter, move |r| match r {
                    Ok(shelves) => send(token, &home_page(token, &[], &[], &shelves)),
                    Err(e) => send_error(token, &e),
                });
            }
            let rows = h.home_rows();
            let home = Mutex::new((Vec::new(), None));
            h.read_home(rows.clone(), true, false, move |r| {
                let mut home = lock(&home);
                let (mixes, shelves) = &mut *home;
                match r {
                    Ok(HomePart::Mixes(tiles)) => *mixes = tiles.iter().map(mix_json).collect(),
                    Ok(HomePart::Shelves(v)) => *shelves = Some(v),
                    Err(e) => return send_error(token, &e),
                }
                // The first mixes arrive just before the shelves, even when there are no mixes.
                let Some(shelves) = shelves else { return };
                send(token, &home_page(token, &rows, mixes, shelves));
            });
        }
        PAGE_SHELF => {
            let mut held = lock(&SHELF);
            if held.as_ref().is_none_or(|h| h.0 != arg) {
                let part = arg.split_once(' ').and_then(|(list, at)| {
                    let (list, at) = (list.parse().ok()?, at.parse().ok()?);
                    Some((list_part(list, at)?, list_part_cards(list, at)))
                });
                *held = part.map(|((songs, _, origin), cards)| (arg, songs, origin, cards));
            }
            let Some((_, songs, origin, cards)) = held.clone() else { return send(token, &json!({ "sections": [] })) };
            drop(held);
            let v = json!({ "sections": std::iter::once(songs_section("songs", &songs, 0)).chain(cards).collect::<Vec<_>>() });
            send(token, &with_list(v, keep_list(token, songs, origin)));
        }
        PAGE_HOME_ROW => {
            let (key, offset) = arg.split_once('\n').unwrap_or((arg.as_str(), "0"));
            match shelf_row(key) {
                Some(row) => home_row(token, &client, &core, row, offset.parse().unwrap_or(0)),
                None => send(token, &json!({ "sections": [] })),
            }
        }
        PAGE_MIX => {
            let shown = || match core.mix_page(arg.clone()) {
                MixLookup::Ready { sheet } => {
                    let list = keep(List {
                        id: 0, token, songs: sheet.songs.clone(), origin: Some(PageOrigin::new(OriginKind::Mix, sheet.id.as_str())),
                        editable: None, kept: Fetch::Mix(sheet.id.clone()).kept_id(), order: None, parts: Vec::new(),
                    });
                    send(
                        token,
                        &json!({
                            "head": {
                                "k": "mix", "id": sheet.id, "n": sheet.name as u8, "covers": sheet.covers,
                                "sec": sheet.seconds, "count": sheet.songs.len(), "refreshable": sheet.refreshable,
                                // Its tile's colors, where it has no covers for a picture (`mix_tile_colours`).
                                "tile": nori_core::mixes::board::mix_tile_colours(sheet.id.clone()),
                            },
                            "sections": [songs_section("songs", &sheet.songs, 0)],
                            "list": list,
                        }),
                    );
                }
                _ => send(token, &json!({ "sections": [] })),
            };
            if let Err(e) = nori_core::transport::block_on(client.mix_each(arg.clone(), shown)) {
                send_error(token, &e);
            }
        }
        PAGE_SMARTS => {
            let mut items: Vec<Value> = nori_core::smart::smart_defaults()
                .iter()
                .map(smart_json)
                .collect();
            match core.smart_list() {
                Ok(saved) => items.extend(saved.iter().map(smart_json)),
                Err(e) if items.is_empty() => {
                    return send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() }));
                }
                Err(_) => {}
            }
            send(token, &json!({ "sections": [section("smart", false, items)] }));
        }
        PAGE_SMART => {
            let Some(pl) = smart_of(&core, &arg) else {
                return send(token, &json!({ "sections": [] }));
            };
            let limit = nori_core::browse::library_sizes().smart_songs;
            match core.smart_page(pl.json.clone(), limit) {
                Ok(page) => {
                    let list = keep_list(
                        token,
                        page.songs.clone(),
                        Some(PageOrigin::new(OriginKind::Smart, pl.id.as_str())),
                    );
                    let n = pl.builtin.map(|b| b as u8);
                    send(
                        token,
                        &json!({
                            "head": {
                                "k": "smart", "id": pl.id, "t": pl.name, "n": n,
                                "sec": page.seconds, "count": page.songs.len(),
                            },
                            "sections": [songs_section("songs", &page.songs, 0)],
                            "list": list,
                        }),
                    );
                }
                Err(e) => send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() })),
            }
        }
        // `arg`: the shuffle's seed, one per opening of the page, so a star or a refresh keeps its order.
        PAGE_LIBRARY => {
            let (sort, reversed) = library_order(list_prefs());
            let seed = arg.parse().unwrap_or(0);
            with_session(|s| s.read_page(PageAsk::LibraryShelves { sort, reversed, seed }, move |answer| match answer {
                Ok(PageGot::LibraryShelves(shelves)) => send(token, &library_page(token, &shelves)),
                Err(PageFailed::Net(e)) => send_error(token, &e),
                Err(PageFailed::Stored(e)) => send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() })),
                _ => send(token, &json!({ "sections": [] })),
            }));
        }
        PAGE_ALBUMS => album_grid(
            token,
            &client,
            AlbumOrder::saved(list_prefs(), core.rules().indexed),
            arg == ALBUMS_FAVORITES,
            arg.parse().unwrap_or(0),
        ),
        PAGE_ARTISTS => {
            let prefs = list_prefs();
            let (turned, sort) = (turned(&prefs, kind), artist_sort_saved(prefs));
            pages(&client, token, Read::ArtistIndex, &|p| match p {
                Page::Artists { v } => {
                    let ordered = core.artists_in_order(v, sort, turned).unwrap_or_default();
                    Some(json!({
                        "sections": [section("artists", false, ordered.iter().map(artist_json).collect())]
                    }))
                }
                _ => None,
            })
        }
        PAGE_PLAYLISTS => {
            let prefs = list_prefs();
            let (turned, sort) = (turned(&prefs, kind), playlist_sort_saved(prefs));
            pages(&client, token, Read::PlaylistList, &|p| match p {
                Page::Playlists { v } => {
                    let ordered = core.playlists_in_order(v, sort, turned).unwrap_or_default();
                    let split = core.split_playlists(ordered);
                    let sections = if split.shared.is_empty() {
                        vec![section("playlists", false, split.mine.iter().map(playlist_json).collect())]
                    } else {
                        let mut out = Vec::new();
                        if !split.mine.is_empty() {
                            out.push(section("myPlaylists", false, split.mine.iter().map(playlist_json).collect()));
                        }
                        out.push(section("sharedPlaylists", false, split.shared.iter().map(shared_playlist_json).collect()));
                        out
                    };
                    Some(json!({ "sections": sections }))
                }
                _ => None,
            })
        }
        // The genres with songs, in the order kept for them.
        PAGE_GENRES => pages(&client, token, Read::GenreList, &|p| match p {
            Page::Genres { v } => {
                let prefs = list_prefs();
                let genres = nori_core::browse::sort_genre_tiles(core.genres_listed(v), genre_sort_saved(prefs.clone()), turned(&prefs, kind));
                Some(json!({ "sections": [section("genres", false, genres.iter().map(genre_json).collect())] }))
            }
            _ => None,
        }),
        // A genre's artists and albums over its songs, under its hero ([`genre_page`]).
        PAGE_GENRE => match nori_core::transport::block_on(client.genre_songs(arg.clone())) {
            Ok(mut songs) => {
                let order = AlbumOrder::saved(list_prefs(), core.rules().indexed);
                if core.rules().indexed {
                    songs = scope_songs(&core, &nori_core::browse::genre_scope(arg.clone()), songs);
                }
                let shelves = genre_shelves(&core, &arg, order).unwrap_or_else(|e| {
                    nori_core::alog::info(&format!("ios: a genre's shelves unread, its songs alone: {e}"));
                    None
                });
                // Its picture, the summary's; the genre's cover without an index.
                let cover = if shelves.is_none() { core.genre_cover(arg.clone()).ok().flatten() } else { None };
                send(token, &genre_page(token, &arg, songs, shelves, cover, PageOrigin::new(OriginKind::Genre, &arg)));
            }
            Err(e) => send_error(token, &e),
        },
        PAGE_DECADES => match core.browse_decades() {
            Ok(v) => {
                // Newest first, or turned around.
                let v = nori_core::browse::sort_decades(v, nori_core::browse::DecadeSort::Decade, arg == TURNED);
                send(token, &json!({ "sections": [section("decades", false, v.iter().map(decade_json).collect())] }));
            }
            Err(e) => send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() })),
        },
        // A decade as a genre's page: its artists and albums over its songs, under its albums' covers.
        PAGE_DECADE => {
            let start = arg.parse().unwrap_or(0);
            let order = AlbumOrder::saved(list_prefs(), core.rules().indexed);
            let read = core.decade_songs(start).and_then(|songs| Ok((songs, scope_shelves(&core, nori_core::browse::decade_scope(start), order)?)));
            match read {
                Ok((mut songs, shelves)) => {
                    if shelves.is_some() {
                        songs = scope_songs(&core, &nori_core::browse::decade_scope(start), songs);
                    }
                    let mut v = genre_page(token, &arg, songs, shelves, None, decade_origin(&start.to_string()));
                    v["head"]["k"] = json!("decade");
                    v["head"]["y"] = json!(start);
                    send(token, &v);
                }
                Err(e) => send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() })),
            }
        }
        PAGE_RADIO => pages(&client, token, Read::RadioList, &|p| match p {
            Page::Stations { v } => {
                let songs: Vec<Song> = v.iter().map(nori_core::RadioStation::song).collect();
                let body = json!({ "sections": [songs_section("stations", &songs, 0)] });
                Some(with_list(body, keep_list(token, songs, None)))
            }
            _ => None,
        }),
        // Top-level music folders (`Read::FolderIndex`).
        PAGE_FOLDERS => pages(&client, token, Read::FolderIndex, &|p| match p {
            Page::Artists { v } => {
                let v = core.artists_in_order(v, nori_core::browse::ArtistSort::ByName, arg == TURNED).unwrap_or_default();
                Some(json!({ "sections": [section("folders", false, v.iter().map(folder_json).collect())] }))
            }
            _ => None,
        }),
        // One level of the folder tree (`Read::FolderById`): subfolders first, then its songs. The iPhone's
        // order for them comes after the folder's `ref` ([`folder_order`]).
        PAGE_FOLDER => {
            let (item, order) = arg.split_once('\n').unwrap_or((arg.as_str(), ""));
            let it = ItemRef::taken(item);
            let (sort, turned) = folder_order(order);
            pages_from(
                token,
                &mut |got| nori_host::session::read_pages_in(&client, it.source.clone(), Read::FolderById { id: it.id.clone() }, got),
                &|p| match p {
                    Page::DirectoryPage { mut v } => {
                        let seconds: u64 = v.songs.iter().map(|s| s.duration as u64).sum();
                        let mut sorts = Value::Null;
                        if v.songs.len() > 1 {
                            if sort != FolderSort::Original || turned {
                                let rows = folder_song_order(v.songs.clone(), sort, turned);
                                v.songs = rows.into_iter().filter_map(|i| v.songs.get(i as usize).cloned()).collect();
                            }
                            let all: Vec<_> = FOLDER_SORTS.iter().map(|&s| (folder_sort_name(s), song_sort_direction(folder_sort_name(s)))).collect();
                            sorts = orders_json(&folder_sort_name(sort), turned, &all);
                        } else if v.folders.len() > 1 {
                            v.folders = core.artists_in_order(v.folders, nori_core::browse::ArtistSort::ByName, turned).unwrap_or_default();
                            sorts = orders_json("name", turned, &[("name".into(), SortDirection::Ascending)]);
                        }
                        let mut sections = Vec::new();
                        if !v.folders.is_empty() {
                            sections.push(section("folders", false, v.folders.iter().map(folder_json).collect()));
                        }
                        if !v.songs.is_empty() {
                            sections.push(songs_section("songs", &v.songs, 0));
                        }
                        let body = json!({
                            "head": {
                                "k": "folder", "id": v.id, "ref": ItemRef::sent(&v.id, &it.source, false), "t": v.name, "n": v.songs.len(), "count": v.songs.len(), "sec": seconds,
                                "sorts": sorts, "findable": v.songs.len() + v.folders.len() > 1,
                            },
                            "sections": sections,
                        });
                        let list = keep_list(token, v.songs, Some(PageOrigin::of(OriginKind::Folder, it.id.as_str(), it.source.clone())));
                        Some(with_list(body, list))
                    }
                    _ => None,
                },
            );
        }
        // What this iPhone played, newest first, a page from the place the last one ended.
        PAGE_HISTORY => {
            let after = paging::From::history(&arg);
            let at = paging::From::History(after);
            if after.is_none() {
                paging::first(token, at);
            }
            match core.history_page(after) {
                Ok(page) => {
                    let (songs, started): (Vec<_>, Vec<_>) = page.entries.into_iter().map(|e| (e.song, e.started_ms)).unzip();
                    let kept = if after.is_none() { None } else { extend_list(token, &songs) };
                    let from = kept.unwrap_or(0);
                    let more = paging::answered(token, at, page.next.map(|n| paging::From::History(Some(n))));
                    let mut v = json!({ "more": more, "from": from, "started": started, "sections": [songs_section("songs", &songs, from)] });
                    if kept.is_none() {
                        v = with_list(v, keep_list(token, songs, None));
                    }
                    send(token, &v);
                }
                Err(e) => {
                    paging::failed(token, at);
                    send(token, &json!({ "error": crate::account::LOGIN_DATABASE, "detail": e.to_string() }));
                }
            }
        }
        PAGE_STATS => {
            let sync = stats_asked(&arg).2;
            // The plays kept from before show while the server is asked for the new ones.
            let kept = (sync && client.has_dated_history()).then(|| stats(&client, token, &arg, false)).filter(|v| v["plays"].as_i64() > Some(0));
            if let Some(v) = kept {
                send(token, &v);
            }
            send(token, &stats(&client, token, &arg, sync));
        }
        PAGE_STARRED => pages(&client, token, Read::StarredItems, &|p| match p {
            Page::StarredPage { v } => {
                let list = keep_list(token, v.songs.clone(), None);
                Some(json!({ "sections": [
                    section("albums", true, v.albums.iter().map(album_json).collect()),
                    section("artists", false, v.artists.iter().map(artist_json).collect()),
                    section("playlists", true, v.playlists.iter().map(shared_playlist_json).collect()),
                    songs_section("songs", &v.songs, 0),
                ], "list": list }))
            }
            _ => None,
        }),
        PAGE_SONGS => {
            let offset = arg.parse().unwrap_or(0);
            let at = paging::From::Offset(offset);
            if offset == 0 {
                paging::first(token, at);
            }
            let prefs = list_prefs();
            let (turned, sort) = (turned(&prefs, kind), song_sort_saved(prefs));
            let only = narrowed(false);
            match nori_core::transport::block_on(client.songs_listed_filtered(sort.clone(), turned, only.favorites, only.filter, offset)) {
                Ok(p) => {
                    let kept = if offset == 0 { None } else { extend_list(token, &p.songs) };
                    let from = kept.unwrap_or(0);
                    let rows = songs_section("songs", &p.songs, from);
                    let more = paging::answered(token, at, (!p.exhausted).then_some(paging::From::Offset(offset + p.songs.len() as u32)));
                    let mut v = json!({
                        "more": more, "from": from, "sections": [rows],
                    });
                    if kept.is_none() {
                        v = with_list(v, keep_list(token, p.songs, Some(PageOrigin::new(OriginKind::Songs, ""))));
                    }
                    send(token, &v);
                }
                Err(e) => {
                    paging::failed(token, at);
                    send_error(token, &e);
                }
            }
        }
        PAGE_DOWNLOADS => {
            use nori_core::library::{download_kinds, DownloadKind};
            let library = match core.downloaded_library() {
                Ok(library) => library,
                Err(e) => return send_error(token, &e.into()),
            };
            let kinds = download_kinds(&library);
            let picked = match arg.as_str() {
                "albums" => Some(DownloadKind::Albums),
                "artists" => Some(DownloadKind::Artists),
                "songs" => Some(DownloadKind::Songs),
                "playlists" => Some(DownloadKind::Playlists),
                _ => None,
            }
            .filter(|k| kinds.contains(k));
            let kind_name = |k: DownloadKind| match k {
                DownloadKind::Albums => "albums",
                DownloadKind::Artists => "artists",
                DownloadKind::Songs => "songs",
                DownloadKind::Playlists => "playlists",
            };
            // Active, queued and failed downloads live on PAGE_DOWNLOADING.
            let (active, queued, failed): (Vec<Song>, Vec<Song>, Vec<Song>) = Default::default();
            let mut all = Vec::new();
            let mut out = Vec::new();
            let album_cards = || -> Vec<Value> {
                library.albums.iter().map(|g| {
                    let mut card = album_json(g);
                    card["k"] = json!("downloadedAlbum");
                    card
                }).collect()
            };
            let artist_cards = || -> Vec<Value> {
                library.artists.iter().map(|a| {
                    let mut card = artist_json(a);
                    card["k"] = json!("downloadedArtist");
                    if a.id.is_empty() {
                        card["ref"] = json!(ItemRef::sent(&a.name, &a.source, false));
                    }
                    card
                }).collect()
            };
            let playlist_cards = || -> Vec<Value> {
                library.playlists.iter().map(|p| {
                    let mut card = playlist_json(p);
                    card["k"] = json!("downloadedPlaylist");
                    card
                }).collect()
            };
            match picked {
                None => {
                    let playlists = playlist_cards();
                    if !playlists.is_empty() {
                        out.push(section("playlists", false, playlists));
                    }
                    let albums = album_cards();
                    if !albums.is_empty() {
                        out.push(section("albums", true, albums));
                    }
                    for (key, songs) in [
                        ("active", &active),
                        ("queued", &queued),
                        ("failed", &failed),
                        ("stored", &library.songs),
                    ] {
                        let mut rows = songs_section(key, songs, all.len());
                        if key == "active" {
                            with_progress(&core, &mut rows);
                        } else if key == "failed" {
                            with_download_failures(&core, &mut rows);
                        }
                        out.push(rows);
                        all.extend(songs.iter().cloned());
                    }
                }
                Some(DownloadKind::Albums) => {
                    let albums = album_cards();
                    if !albums.is_empty() {
                        out.push(section("albums", true, albums));
                    }
                }
                Some(DownloadKind::Artists) => {
                    let artists = artist_cards();
                    if !artists.is_empty() {
                        out.push(section("artists", false, artists));
                    }
                }
                Some(DownloadKind::Songs) => {
                    let rows = songs_section("stored", &library.all_songs, 0);
                    out.push(rows);
                    all.extend(library.all_songs.iter().cloned());
                }
                Some(DownloadKind::Playlists) => {
                    let playlists = playlist_cards();
                    if !playlists.is_empty() {
                        out.push(section("playlists", false, playlists));
                    }
                }
            }
            let list = keep_list(token, all, None);
            let work = with_session(|s| s.progress()).flatten();
            let kind_names: Vec<&str> = kinds.into_iter().map(kind_name).collect();
            send(token, &json!({
                "running": !active.is_empty() || work.is_some(),
                "work": work.as_ref().map(work_json),
                "libraryDownload": format!("{:?}", core.library_download_mode()),
                "autoDownloadLibrary": core.auto_download_library(),
                "kinds": kind_names,
                "kind": picked.map(kind_name),
                "sections": out,
                "list": list,
            }));
        }
        PAGE_DOWNLOADING => match core.download_sections() {
            Ok(s) => {
                let (mut out, mut all) = (Vec::new(), Vec::new());
                for (key, songs, more) in [("active", s.active, 0), ("queued", s.queued, s.queued_more), ("failed", s.failed, s.failed_more), ("finished", s.finished, s.finished_more)] {
                    let mut rows = songs_section(key, &songs, all.len());
                    rows["more"] = json!(more);
                    if key == "failed" {
                        with_download_failures(&core, &mut rows);
                    }
                    out.push(rows);
                    all.extend(songs);
                }
                let body = json!({ "sections": out });
                send(token, &with_list(body, keep_list(token, all, None)));
            }
            Err(e) => send_error(token, &e.into()),
        },
        PAGE_DOWNLOADED_ALBUM => {
            let it = ItemRef::taken(&arg);
            let got = with_session(|s| s.downloaded_album(it.id.clone(), it.source.clone())).unwrap_or_else(|| core.downloaded_album(it.id.clone(), it.source.clone()));
            match got {
                Ok(Some(v)) => {
                    let list = keep_list(token, v.songs.clone(), Some(v.queue.origin()));
                    let mut value = with_list(album_page(&v), list);
                    value["head"]["k"] = json!("downloadedAlbum");
                    send(token, &value);
                }
                // None left: the album's own page, so removing them leaves it open.
                Ok(None) => album(&client, token, it),
                Err(e) => send_error(token, &e.into()),
            }
        }
        PAGE_DOWNLOADED_ARTIST => {
            let it = ItemRef::taken(&arg);
            let found = core
                .downloaded_artist(it.id.clone(), it.id.clone(), it.source.clone())
                .and_then(|d| match d {
                    Some(v) => Ok(Some(v)),
                    None => core.downloaded_artist(String::new(), it.id.clone(), it.source.clone()),
                });
            match found {
                Ok(Some(v)) => {
                    let mut value = artist_page(token, &v, None, &[]);
                    value["head"]["k"] = json!("downloadedArtist");
                    if let Some(sections) = value["sections"].as_array_mut() {
                        for s in sections {
                            if let Some(items) = s["items"].as_array_mut() {
                                for item in items {
                                    if item["k"] == "album" {
                                        item["k"] = json!("downloadedAlbum");
                                    }
                                }
                            }
                        }
                    }
                    send(token, &value);
                }
                Ok(None) => read(token, PAGE_ARTIST, arg),
                Err(e) => send_error(token, &e.into()),
            }
        }
        PAGE_DOWNLOADED_PLAYLIST => {
            let it = ItemRef::taken(&arg);
            let show_notes = core.session.settings.in_effect(|p| p.playlist_notes);
            match core.downloaded_playlist(it.id.clone(), it.source.clone(), it.mixed) {
                Ok(Some(v)) => {
                    let mut page = playlist_page(&client, token, &v, list_prefs(), show_notes, false);
                    page["head"]["k"] = json!("downloadedPlaylist");
                    send(token, &page);
                }
                Ok(None) => read(token, PAGE_PLAYLIST, arg),
                Err(e) => send_error(token, &e.into()),
            }
        }
        PAGE_ALBUM => album(&client, token, ItemRef::taken(&arg)),
        PAGE_ARTIST => {
            let it = ItemRef::taken(&arg);
            let page = Mutex::new((None, Vec::new(), None));
            let shown = || {
                let page = lock(&page);
                let (v, top, about) = &*page;
                Some(artist_page(token, v.as_ref()?, about.as_ref(), top))
            };
            let again = || shown().into_iter().for_each(|v| send(token, &v));
            // Asked before the page: a provider answers both from one read of the artist, and the page then
            // opens with it in place.
            let about = async {
                let read = Read::ArtistAbout { id: it.id.clone() };
                let mut said = None;
                let _ = client.clone().read_each_in(it.source.clone(), read, |p| if let Page::About { v } = p { said = Some(nori_core::pages::ArtistAbout::of(v)) }).await;
                // A page without it is still the page.
                if let Some(a) = said.filter(|a| !a.is_empty()) {
                    lock(&page).2 = Some(a);
                    again();
                }
            };
            let mut about = Some(about);
            pages_from(
                token,
                &mut |got| {
                    let reading = async {
                        client.clone().read_each_artist(it.source.clone(), it.id.clone(), got).await?;
                        let read = lock(&page).0.as_ref().and_then(|v: &nori_core::ArtistDetail| nori_core::library::artist_top_songs(v.artist.clone(), !v.songs.is_empty()));
                        let Some(read) = read else { return Ok(()) };
                        let mut top = Vec::new();
                        let _ = client.clone().read_each_in(it.source.clone(), read, |p| if let Page::Songs { v } = p { top = v }).await;
                        if !top.is_empty() {
                            lock(&page).1 = top;
                            again();
                        }
                        Ok(())
                    };
                    let about = async { if let Some(about) = about.take() { about.await } };
                    // A page that failed says so at once.
                    nori_core::transport::block_on(async {
                        use futures_util::future::Either;
                        match futures_util::future::select(std::pin::pin!(about), std::pin::pin!(reading)).await {
                            Either::Left(((), reading)) => reading.await,
                            Either::Right((read, about)) => {
                                if read.is_ok() {
                                    about.await;
                                }
                                read
                            }
                        }
                    })
                },
                &|p| {
                    let Page::ArtistPage { v } = p else { return None };
                    lock(&page).0 = Some(v);
                    shown()
                },
            );
        }
        PAGE_PLAYLIST => {
            let it = ItemRef::taken(&arg);
            let prefs = list_prefs();
            let show_notes = core.session.settings.in_effect(|p| p.playlist_notes);
            pages_from(token, &mut |got| nori_core::transport::block_on(client.clone().read_each_playlist(it.id.clone(), it.at(), got)), &|p| match p {
            Page::PlaylistPage { v } => Some(playlist_page(&client, token, &v, prefs.clone(), show_notes, true)),
            _ => None,
            });
        }
        PAGE_QUEUE => {
            let Some(v) = with_session(queue_json) else { return };
            send(token, &v);
        }
        PAGE_SEARCH => {
            let Some(h) = with_session(|s| nori_host::session::Handle::clone(s)) else { return };
            searches(token, &arg, &h.core);
            let view = h.search_typed(&arg);
            if view.query.is_empty() {
                let recent = core.search_history().unwrap_or_default();
                // Ways in that need no words: the library's biggest genres and its decades.
                let genres = core.genre_tiles(nori_core::browse::search_genres_shown()).unwrap_or_default();
                let decades = core.browse_decades().unwrap_or_default();
                let sections = vec![section("genres", false, genres.iter().map(genre_json).collect()), section("decades", false, decades.iter().map(decade_json).collect())];
                return send(token, &json!({ "recent": recent, "sections": sections }));
            }
            if h.offline && matches!(view.answer, SearchShown::Failed { index: None, .. }) {
                return send(token, &json!({ "error": crate::account::LOGIN_DATABASE }));
            }
            search_opens(token, &view);
            if matches!(view.answer, SearchShown::Found { .. } | SearchShown::NothingFound) {
                return;
            }
            // The server's answer comes through `show` where a plugin is still at work; the one returned has all of them.
            let show = |v| search_came(Some(&h.core), &v);
            if let Some(v) = h.search_server_showing_now(view.query, search_failure, show) {
                if !matches!(v.answer, SearchShown::Asking { .. } | SearchShown::Blank) {
                    search_came(Some(&h.core), &v);
                }
            }
        }
        _ => send(token, &json!({ "sections": [] })),
    }
}

/// The queue the player shows (`Handle::queue_shown`): this iPhone's, the device's it mirrors (`remote`),
/// or a jam guest's host's (`jam`), each song
/// with who asked for it in the jam (`by`) where someone did. `offers`: what its head offers for the whole
/// queue, by name (`menus::queue_actions`); `settings`: AutoMix and autofill as the device playing it has them
/// (`queue_settings`, `[{ name, options, value, on }]`), none in a jam; `previous`: the queue played before it there,
/// `{ id, songs, covers }`, while it can be restored.
fn queue_json(s: &nori_host::session::Session) -> Value {
    let mut q = s.queue_shown(None);
    let shown = q.heard().map_or(-1, |i| i as i32);
    if q.mirrored {
        q.rows = nori_core::stage::mirrored_queue_rows(q.songs.iter().map(|s| (**s).clone()).collect(), shown);
        if q.jam {
            q.rows.reorderable = s.remote().and_then(|r| r.jam_controls()).is_some_and(|c| c.controls.reorder != nori_core::remote::Reach::Nowhere);
        }
    }
    let mut v = queue_sections(&q.songs, &q.rows, q.view.repeat, q.view.shuffle, shown);
    let offers = nori_core::menus::queue_actions(q.rows.listable, q.upcoming().count() as u32, s.rules().playlists, s.guest);
    v["head"]["offers"] = offers.iter().map(|a| format!("{a:?}")).collect();
    v["head"]["settings"] = nori_core::settings_model::queue_settings(s.queue_modes())
        .into_iter()
        .map(|q| json!({ "name": q.spec.name, "options": q.spec.options, "value": q.value, "on": q.on }))
        .collect();
    v["head"]["previous"] = json!(q.previous);
    if q.mirrored {
        v["head"]["remote"] = json!(true);
    }
    if q.jam {
        v["head"]["jam"] = json!(true);
    }
    for section in v["sections"].as_array_mut().into_iter().flatten() {
        for row in section["items"].as_array_mut().into_iter().flatten() {
            if row["i"].as_u64().is_some_and(|i| q.view.queued.binary_search(&(i as u32)).is_ok()) {
                row["hand"] = json!(true);
            }
            if let Some(by) = row["i"].as_u64().and_then(|i| q.by.get(&(i as u32))) {
                row["by"] = json!(by);
            }
        }
    }
    v
}

/// The queue in play order (`Core::queue_rows`): what has played, the song playing, what plays next.
/// Each row's `i` is its place in the list, which the controls take.
fn queue_sections(songs: &[std::sync::Arc<Song>], rows: &QueueRows, repeat: u8, shuffle: bool, shown: i32) -> Value {
    let items = |at: &[u32]| -> Vec<Value> {
        at.iter()
            .filter_map(|&i| songs.get(i as usize).map(|s| song_json(s, i as usize)))
            .collect()
    };
    let (history, now, next): (&[u32], &[u32], &[u32]) = match usize::try_from(rows.now) {
        Ok(n) if n < rows.order.len() => (&rows.order[..n], &rows.order[n..=n], &rows.order[n + 1..]),
        _ => (&[], &[], &rows.order),
    };
    let mut queue = json!({
        "head": {
            "cur": shown, "repeat": repeat, "shuffle": shuffle, "reorderable": rows.reorderable,
            "kept": rows.kept, "from": rows.from, "nextSongs": rows.next_songs, "nextSeconds": rows.next_seconds,
        },
    });
    queue["sections"] = Value::Array(vec![
        section("history", false, items(history)),
        section("now", false, items(now)),
        section("next", false, items(next)),
    ]);
    queue
}

/// What plays now (`Handle::now`), for the mini player, the card and the lock screen: this iPhone's, the
/// device's it mirrors (`device` its name, `modes` its AutoMix and autofill), or for a jam guest the jam's (`jam`). `remote`: the
/// controls reach another device, or remote control is on here. `system`: the lock screen shows it
/// (`Playback::shown_to_system`).
fn now_json(s: &nori_host::session::Session) -> Value {
    let n = s.now();
    let state = match n.state {
        State::Idle => 0,
        State::Playing => 1,
        State::Paused => 2,
        State::Ended => 3,
    };
    let here = n.device.is_none() && !n.jam;
    let marks = n.mix_marks();
    let mut v = json!({
        "state": state, "index": n.index.map_or(-1, |i| i as i64), "ms": n.position_now().max(0), "fadingMs": n.fading_ms(),
        "pace": n.pace, "repeat": n.repeat, "shuffle": n.shuffle, "len": n.len, "mixing": n.mixing,
        "mixMarks": [marks.into, marks.out],
        "eq": here && s.core.session.settings.in_effect(|p| p.eq_enabled), "remote": !n.jam && (!here || s.remote().is_some()),
        "buffering": n.buffering, "volume": n.volume.map(|v| (v * 100.0).round() as i64), "jam": n.jam,
        "system": s.playback().shown_to_system(),
        // The network is gone and downloads play in the queue's place.
        "bridging": here && s.core.session.playlist(|p| p.bridging()),
        "sleep": sleep_json(s),
        // Which queue the panel offers to restore: it reads the queue again when that changes.
        "previous": s.core.previous_id().filter(|_| here),
    });
    if let Some(device) = &n.device {
        v["device"] = json!(device);
        // The device's kind (`DeviceKind`), for its glyph.
        if let Some(e) = s.elsewhere() {
            v["kind"] = json!(e.mirror.kind as u8);
            v["previous"] = json!(e.mirror.previous_queue.map(|p| p.id));
            v["modes"] = json!(e.mirror.modes.map(|m| format!("{} {}", m.auto_mix, m.auto_fill)));
        }
    }
    if let Some(song) = &n.song {
        v["song"] = song_json(song, n.index.unwrap_or(0));
        v["suffix"] = json!(song.suffix);
        v["kbps"] = json!(song.bit_rate);
        v["hz"] = json!(song.sampling_rate);
        v["bits"] = json!(song.bit_depth);
        v["album"] = json!(song.album);
    }
    v
}

/// The sleep timer set: `{"left": ms}` or `{"end": true}`, null while off.
fn sleep_json(s: &nori_host::session::Session) -> Value {
    match (s.sleep(), s.sleep_left()) {
        (nori_core::sleep::Sleep::Off, _) => Value::Null,
        (_, Some(left)) => json!({ "left": left }),
        _ => json!({ "end": true }),
    }
}

pub(crate) fn owned(v: &Value) -> *mut c_char {
    CString::new(v.to_string().replace('\0', " "))
        .map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Where page answers go: `(token, json)`, the string valid for the call only. NULL clears it.
///
/// # Safety
/// `cb`, when set, stays valid while set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_on_page(cb: Option<PageFn>) {
    nori_core::door::door(|| {
        *lock(&PAGE_HOOK) = cb;
    })
}

/// Reads page `kind` (an id, a genre name, a query or an offset in `arg`) on a thread of its own.
/// Answers come to the page callback with `token`, the stored copy first.
///
/// # Safety
/// `arg` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_read(token: u64, kind: i32, arg: *const c_char) {
    nori_core::door::door(|| {
        let arg = c_text(arg);
        nori_host::spawn("nori-ios-page", move || read(token, kind, arg));
    })
}

/// The search field holds `query`: the index's matches come to the page callback with `token` as
/// [`PAGE_SEARCH`] sends them, at once or as soon as the index has them; nothing when it has none. Of the
/// queries typed meanwhile only the last is looked up.
///
/// # Safety
/// `query` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_search_typed(token: u64, query: *const c_char) {
    nori_core::door::door(|| {
        let query = c_text(query);
        if let Some((_, core)) = server() {
            searches(token, &query, &core);
        }
        if let Some(v) = with_session(|s| s.search_typed_soon(&query)).flatten() {
            search_indexed(&v);
        }
    })
}

/// Sends what the index has for the words typed last.
pub(crate) fn search_indexed(v: &nori_core::search::SearchView) {
    let shows = matches!(v.answer, SearchShown::Found { .. }) || v.answer.result().is_some() || !v.groups.is_empty();
    if !v.query.is_empty() && shows {
        search_came(None, v);
    }
}

/// The download marks as they are now of `count` songs of list `list` from `from` (a row's `dl`: 0 none, 1
/// on its way, 2 downloaded), into `out`; how many it wrote. `page`: the list is a page with a head, which
/// marks no row once all of it is here.
///
/// # Safety
/// `out` holds `count` bytes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_list_marks(list: u64, page: i32, from: i32, count: i32, out: *mut u8) -> i32 {
    nori_core::door::door(|| {
        let (from, count) = (from.max(0) as usize, count.max(0) as usize);
        let keys: Vec<nori_core::ItemKey> = {
            let lists = lock(&LISTS);
            let Some(l) = lists.iter().find(|l| l.id == list) else { return 0 };
            let part = if page != 0 { l.songs.get(..) } else { l.songs.get(from..(from + count).min(l.songs.len())) };
            part.unwrap_or_default().iter().map(nori_core::Keyed::key).collect()
        };
        let marks = with_session(|s| s.download_glyphs(&keys, page != 0)).unwrap_or_default();
        let marks = marks.iter().skip(if page != 0 { from } else { 0 }).take(count);
        let mut n = 0;
        for m in marks {
            unsafe { *out.add(n) = mark_of(m) };
            n += 1;
        }
        n as i32
    })
}

/// Whether a song of list `list` is on its way.
#[no_mangle]
pub extern "C" fn nori_ios_list_downloading(list: u64) -> i32 {
    nori_core::door::door(|| {
        let keys: Vec<nori_core::ItemKey> = lock(&LISTS).iter().find(|l| l.id == list).map(|l| l.songs.iter().map(nori_core::Keyed::key).collect()).unwrap_or_default();
        with_session(|s| s.core.download_held(&keys).contains(&nori_core::transfers::HeldState::Pending)).unwrap_or(false).into()
    })
}

/// Plays the song list page `list` showed from `index` (with `shuffle`, from wherever it starts).
#[no_mangle]
pub extern "C" fn nori_ios_play_list(list: u64, index: i32, shuffle: i32) {
    nori_core::door::door(|| {
        let Some((songs, origin)) = list_songs(list) else { return };
        with_session(|s| s.play(songs, index.max(0) as usize, shuffle != 0, origin));
    })
}

/// A ranking is not a playlist. Never queue the other entries of a provider's top songs.
#[no_mangle]
pub extern "C" fn nori_ios_play_ranked_song(list: u64, index: u32) -> i32 {
    nori_core::door::door(|| {
        let Some(song) = list_song(list, index as usize) else { return 0 };
        with_session(|s| s.keep_playing(vec![song], 0, None) as i32).unwrap_or(0)
    })
}

/// A tap on song `index` of list `list` does as the settings have it (`Session::tap_plan`): the list plays from
/// it, or, when it is the song playing, becomes the queue around it and the song goes on; or it plays alone, or
/// joins the queue. 1 when it went on (the app opens the player).
#[no_mangle]
pub extern "C" fn nori_ios_tap_song(list: u64, index: i32) -> i32 {
    nori_core::door::door(|| {
        let Some((mut songs, mut index, origin)) = list_part(list, index.max(0) as usize) else { return 0 };
        // A search's song plays alone: its results are not an album, and queueing the rest would have a
        // provider fetch every one of them. So does a radio station, which has no end for the next to follow.
        let Some(one) = songs.get(index).cloned() else { return 0 };
        let alone = origin.as_ref().is_some_and(|o| o.kind == OriginKind::Search) || nori_core::is_radio(&one.id);
        if alone {
            (songs, index) = (vec![one.clone()], 0);
        }
        with_session(|s| {
            use nori_core::actions::TapPlan;
            let plan = if alone || s.guest { TapPlan::PlayList } else { s.core.session.tap_plan(false) };
            match plan {
                TapPlan::PlayOne => return s.keep_playing(vec![one], 0, None) as i32,
                TapPlan::Queue | TapPlan::PlayNext => s.enqueue(vec![one], plan == TapPlan::PlayNext),
                TapPlan::PlayList | TapPlan::Select => {
                    // Its album lists the file its server made of a provider's stream: that stream is this row.
                    if let Some((row, stream, _)) = album_stream(s, &songs, origin.as_ref()).filter(|(row, _, state)| *row == index && *state != State::Ended) {
                        songs[row] = stream;
                    }
                    return s.keep_playing(songs, index, origin) as i32;
                }
            }
            0
        }).unwrap_or(0)
    })
}

/// The row of album `songs` the song playing is, and that song, where the row lists the file the server made of
/// the provider's stream still in the queue (`pages::album_playing_row`).
fn album_stream(s: &nori_host::session::Session, songs: &[Song], origin: Option<&PageOrigin>) -> Option<(usize, Song, State)> {
    let origin = origin.filter(|o| o.kind == OriginKind::Album)?;
    let playing = s.now();
    let now = playing.song?;
    if now.album_id.is_none() || songs.iter().any(|x| x.id == now.id && x.source == now.source) {
        return None;
    }
    let here = s.core.session.origin().as_ref() == Some(origin);
    if !here && !songs.iter().any(|x| x.album_id == now.album_id && x.source == now.source) {
        return None;
    }
    nori_core::pages::album_playing_row(songs, &now, here).map(|row| (row as usize, now, playing.state))
}

/// The row of album list `list` that is the song playing under another id ([`album_stream`]), or -1.
#[no_mangle]
pub extern "C" fn nori_ios_album_row(list: u64) -> i32 {
    nori_core::door::door(|| {
        let Some((songs, origin)) = list_songs(list) else { return -1 };
        with_session(|s| album_stream(s, &songs, origin.as_ref()).map_or(-1, |(row, _, _)| row as i32)).unwrap_or(-1)
    })
}

/// The key of the kind picked, empty for All. Only kinds with results have a chip.
///
/// # Safety
/// `key` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_search_pick(key: *const c_char) {
    nori_core::door::door(|| {
        let key = c_text(key);
        let kind = nori_core::search::SEARCH_KINDS.into_iter().find(|&k| kind_key(k) == key);
        with_session(|s| s.search_pick(kind));
    })
}

/// Only a whole-list append needs the pages that have not arrived yet.
fn filling_playlist(order: &ListOrder, index: i32) -> Option<Fetch> {
    (index < 0 && order.filling).then(|| Fetch::filling_playlist(&order.playlist, order.order))
}

/// Adds song `index` of list `list` (or all of them for -1) next or at the end.
#[no_mangle]
pub extern "C" fn nori_ios_enqueue_list(list: u64, index: i32, next: i32) {
    nori_core::door::door(|| {
        with_session(|s| {
            let lists = lock(&LISTS);
            let Some(l) = lists.iter().find(|l| l.id == list) else { return };
            if let Some(order) = &l.order {
                if !order.owner.ptr_eq(&Arc::downgrade(&s.client)) {
                    return;
                }
                if let Some(fetch) = filling_playlist(order, index) {
                    drop(lists);
                    s.enqueue_later(fetch, next != 0);
                    return;
                }
            }
            let songs = match usize::try_from(index) {
                Ok(i) => l.songs.get(i).map(|song| vec![song.clone()]),
                Err(_) => Some(l.songs.clone()),
            };
            drop(lists);
            if let Some(songs) = songs {
                s.enqueue(songs, next != 0);
            }
        });
    })
}

/// Downloads song `index` of list `list`, or all of them for -1.
#[no_mangle]
pub extern "C" fn nori_ios_download_list(list: u64, index: i32) {
    nori_core::door::door(|| {
        let songs = match usize::try_from(index) {
            Ok(i) => list_song(list, i).map(|s| vec![s]),
            Err(_) => list_songs(list).map(|l| l.0),
        };
        let Some(songs) = songs else { return };
        with_session(|s| s.download(songs));
    })
}

fn act_code(a: DownloadAct) -> i32 {
    match a {
        DownloadAct::All => 0,
        DownloadAct::Missing => 1,
        DownloadAct::Remove => 2,
        DownloadAct::Stop => 3,
    }
}

/// Where each song of `songs` stands in the downloads table and queue.
fn download_states(s: &nori_host::session::Session, songs: &[Song]) -> Vec<SongDownload> {
    let ids: Vec<nori_core::ItemKey> = songs.iter().map(nori_core::Keyed::key).collect();
    s.download_states(&ids)
}

/// `songs`' download entries (`menus::download_entries`): `[{act, n}]`, `act` 0 download all, 1 download
/// the `n` missing, 2 remove the `n` downloaded, 3 stop the `n` pending. None where downloads are not the
/// profile's (a jam guest's).
fn entries_of(s: &nori_host::session::Session, songs: &[Song]) -> Value {
    if !s.rules().downloads {
        return json!([]);
    }
    let states = download_states(s, songs);
    let done = states.iter().filter(|st| **st == SongDownload::Done).count();
    let pending = states.iter().filter(|st| **st == SongDownload::Pending).count();
    let missing = songs.len() - done;
    let entries: Vec<Value> = download_entries(songs.len() as u32, missing as u32, pending as u32)
        .into_iter()
        .map(|a| {
            let n = match a {
                DownloadAct::All => songs.len(),
                DownloadAct::Missing => missing,
                DownloadAct::Stop => pending,
                DownloadAct::Remove => done,
            };
            json!({ "act": act_code(a), "n": n })
        })
        .collect();
    Value::from(entries)
}

/// Runs download entry `act` (as [`entries_of`] codes it) on `songs`, those of `playlist` when they are
/// one's: the songs downloaded, removed for 2, or stopped for 3. A playlist is downloaded whole, so it is
/// kept downloaded as it changes.
fn act_on(s: &nori_host::session::Session, songs: Vec<Song>, act: i32, playlist: Option<String>) -> i32 {
    let states = download_states(s, &songs);
    let picked = |want: fn(&SongDownload) -> bool| -> Vec<Song> {
        songs.iter().zip(&states).filter(|(_, st)| want(st)).map(|(song, _)| song.clone()).collect()
    };
    let to_get = match act {
        0 => songs.clone(),
        1 => picked(|st| *st == SongDownload::None),
        2 => {
            let done = picked(|st| *st == SongDownload::Done);
            s.downloads_remove(&done.iter().map(nori_core::Keyed::key).collect::<Vec<_>>());
            return done.len() as i32;
        }
        3 => {
            let pending = picked(|st| *st == SongDownload::Pending);
            s.downloads_stop(&pending.iter().map(nori_core::Keyed::key).collect::<Vec<_>>());
            return pending.len() as i32;
        }
        _ => return 0,
    };
    let n = to_get.len() as i32;
    match playlist {
        Some(id) => s.download_playlist(id, songs),
        None => s.download(to_get),
    }
    n
}

/// The songs of collection `id` (its item's `ref`) and its playlist metadata, when it is a playlist.
/// The stored copy stands when the source is offline.
fn collection(core: &nori_core::Core, client: &Arc<nori_core::client::Client>, kind: i32, id: String) -> NetResult<(Vec<Song>, Option<Playlist>)> {
    if kind == PAGE_DOWNLOADED_ALBUM {
        let it = ItemRef::taken(&id);
        return Ok((core.downloaded_album(it.id, it.source)?.map(|a| a.songs).unwrap_or_default(), None));
    }
    if let PAGE_ARTIST = kind {
        let it = ItemRef::taken(&id);
        let songs = nori_core::transport::block_on(Fetch::Artist(it.id, it.source).songs(client))?;
        return Ok((songs, None));
    }
    let it = ItemRef::taken(&id);
    if kind == PAGE_FOLDER {
        return Ok((nori_core::transport::block_on(Fetch::Folder(it.id, it.source).songs(client))?, None));
    }
    let mut read = (Vec::new(), None);
    let mut take = |p: Page| match p {
        Page::AlbumPage { v } => read = (v.songs, None),
        Page::PlaylistPage { v } => read = (v.songs, Some(v.playlist)),
        _ => {}
    };
    match kind {
        PAGE_ALBUM => nori_host::session::read_pages_in(client, it.source.clone(), Read::AlbumById { id: it.id }, &mut take),
        PAGE_PLAYLIST => nori_core::transport::block_on(client.clone().read_each_playlist(it.id.clone(), it.at(), &mut take)),
        _ => Ok(()),
    }?;
    Ok(read)
}

/// Forgets what this iPhone played (`Core::history_clear`); 1 when it did.
#[no_mangle]
pub extern "C" fn nori_ios_history_clear() -> i32 {
    nori_core::door::door(|| {
        server().is_some_and(|(_, core)| core.history_clear().is_ok()) as i32
    })
}

/// What page `kind` (as in [`nori_ios_read`]) stands in place of its first answer (`sketch::sketch`, with
/// its head unknown), as JSON to free: `{after, pass, ease, parts: [{p, a}]}`, the core's quick-load time,
/// shimmer pass and fade in ms; `p` 0 a head, 1 a shelf, 2 a grid, 3 rows; `a` 0 a square, 1 a round
/// picture, 2 a song's number, 3 words alone. Null for a page with no sketch.
#[no_mangle]
pub extern "C" fn nori_ios_sketch(kind: i32) -> *mut c_char {
    nori_core::door::door(|| {
        use nori_core::sketch::{sketch, Art, Reading, Sketch};
        let reading = match kind {
            PAGE_HOME | PAGE_LIBRARY => Reading::Home,
            PAGE_ALBUMS | PAGE_HOME_ROW => Reading::Albums,
            PAGE_ARTISTS => Reading::Artists,
            PAGE_PLAYLISTS | PAGE_SMARTS => Reading::Playlists,
            PAGE_SONGS | PAGE_HISTORY | PAGE_QUEUE => Reading::Songs,
            PAGE_GENRES | PAGE_DECADES | PAGE_FOLDERS | PAGE_RADIO | PAGE_STATS => Reading::Genres,
            PAGE_STARRED | PAGE_DOWNLOADS => Reading::Favorites,
            PAGE_SEARCH => Reading::Search,
            PAGE_ALBUM | PAGE_DOWNLOADED_ALBUM => Reading::Album,
            PAGE_ARTIST | PAGE_DOWNLOADED_ARTIST => Reading::Artist,
            PAGE_PLAYLIST | PAGE_DOWNLOADED_PLAYLIST => Reading::Playlist,
            PAGE_MIX | PAGE_SMART | PAGE_FOLDER => Reading::Mix,
            PAGE_GENRE | PAGE_DECADE => Reading::Grouped,
            _ => return std::ptr::null_mut(),
        };
        let part = |s: Sketch| {
            let (p, art) = match s {
                Sketch::Head { art } => (0, art),
                Sketch::Shelf { art } => (1, art),
                Sketch::Grid { art } => (2, art),
                Sketch::Rows { art } => (3, art),
            };
            let a = match art {
                Art::Square => 0,
                Art::Round => 1,
                Art::Number => 2,
                Art::Bare => 3,
            };
            json!({ "p": p, "a": a })
        };
        let stage = nori_core::stage::stage();
        owned(&json!({
            "after": stage.quick_load_ms, "pass": stage.sheen_ms, "ease": stage.fade_ms,
            "parts": sketch(reading, false).into_iter().map(part).collect::<Vec<_>>(),
        }))
    })
}

/// What a page's list head offers for list `list` (`menus::page_actions`), as JSON to free: `[{a, act, n}]`,
/// `a` 0 download (`act` as [`entries_of`] codes it, `n` the songs it takes), 1 download everything by the
/// artist, 2 add to the queue, 3 a new draw of the mix, 4 edit, 5 the artist's instant mix. `kind` as in
/// [`nori_ios_read`]; `refreshable`: a mix that can be drawn again; `id`: the page's item `ref`.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_page_actions(list: u64, kind: i32, flag: i32, id: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let it = ItemRef::taken(&c_text(id));
        let shared = page_shared(kind, &it).is_some();
        let kind_of = kind;
        let kind = match kind {
            // A genre's songs offer what an album's do, as Android's genre page.
            PAGE_ALBUM | PAGE_DOWNLOADED_ALBUM | PAGE_GENRE | PAGE_DECADE | PAGE_FOLDER => PageKind::Album,
            PAGE_ARTIST | PAGE_DOWNLOADED_ARTIST => PageKind::Artist,
            PAGE_PLAYLIST => nori_core::menus::playlist_page(&it.id, flag != 0),
            PAGE_DOWNLOADED_PLAYLIST => PageKind::Playlist { imported: false },
            PAGE_MIX => PageKind::Mix { refreshable: flag != 0 },
            PAGE_SMART => PageKind::Smart,
            _ => return std::ptr::null_mut(),
        };
        let artist = (kind_of == PAGE_ARTIST || kind_of == PAGE_DOWNLOADED_ARTIST).then_some(it.id);
        let songs = list_songs(list).map(|(songs, _)| songs).unwrap_or_default();
        with_session(|s| {
            let states = download_states(s, &songs);
            let done = states.iter().filter(|st| **st == SongDownload::Done).count();
            let pending = states.iter().filter(|st| **st == SongDownload::Pending).count();
            let missing = songs.len() - done;
            let rules = s.rules();
            let mix = artist.is_some_and(|id| nori_core::menus::artist_mix_offered(&rules, &id));
            owned(&Value::from(head_actions(kind, songs.len(), missing, pending, rules.downloads, mix, rules.share_pages && shared)))
        })
        .unwrap_or(std::ptr::null_mut())
    })
}

/// The playlist list `list` shows, while the profile may change it.
pub(crate) fn list_playlist(list: u64) -> Option<Playlist> {
    lock(&LISTS).iter().find(|l| l.id == list)?.editable.clone()
}

/// What a page of `kind` showing `it` shares: a server's album, or a playlist kept in one place.
fn page_shared(kind: i32, it: &ItemRef) -> Option<ShareKind> {
    match kind {
        PAGE_ALBUM | PAGE_DOWNLOADED_ALBUM => Some(ShareKind::Album),
        PAGE_PLAYLIST | PAGE_DOWNLOADED_PLAYLIST if !it.mixed => Some(ShareKind::Playlist),
        _ => None,
    }
}

/// The share sheet's link to what the page of `kind` named by `id` shows under `name`
/// ([`crate::menu::share`]), to free; NULL when it could not be made. Blocks.
///
/// # Safety
/// `id` and `name` are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_page_share(kind: i32, id: *const c_char, name: *const c_char, lasts: i32, downloads: i32, in_nori: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let it = ItemRef::taken(&c_text(id));
        let Some(shared) = page_shared(kind, &it) else { return std::ptr::null_mut() };
        crate::menu::share(it.source, shared, it.id, c_text(name), lasts, downloads, in_nori)
    })
}

/// The answer to [`crate::session::REPORT_DOWNLOAD_ASK`]: 1 downloads what it asked about.
#[no_mangle]
pub extern "C" fn nori_ios_download_answer(request: u64, yes: i32) {
    nori_core::door::door(|| {
        with_session(|s| s.download_answered(request, yes != 0));
    })
}

/// [`nori_ios_page_actions`]' lines for `songs` songs, `missing` not downloaded, and `pending` in flight.
fn head_actions(kind: PageKind, songs: usize, missing: usize, pending: usize, downloads: bool, mix: bool, shares: bool) -> Vec<Value> {
    let done = songs.saturating_sub(missing);
    page_actions(kind, songs as u32, missing as u32, pending as u32, downloads, mix, shares)
        .into_iter()
        .map(|a| match a {
            PageAction::Download { act } => {
                let n = match act {
                    DownloadAct::All => songs,
                    DownloadAct::Missing => missing,
                    DownloadAct::Stop => pending,
                    DownloadAct::Remove => done,
                };
                json!({ "a": 0, "act": act_code(act), "n": n })
            }
            PageAction::DownloadEverything => json!({ "a": 1 }),
            PageAction::AddToQueue => json!({ "a": 2 }),
            PageAction::Refresh => json!({ "a": 3 }),
            PageAction::Edit => json!({ "a": 4 }),
            PageAction::InstantMix => json!({ "a": 5 }),
            PageAction::Update => json!({ "a": 6 }),
            PageAction::Share => json!({ "a": 7 }),
        })
        .collect()
}

/// Draws mix `id` again; its page reads again after. Blocks.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_mix_refresh(id: *const c_char) {
    nori_core::door::door(|| {
        let id = c_text(id);
        let Some((client, _)) = server() else { return };
        nori_core::transport::block_on(client.mix_ensure(id, true));
    })
}

/// Plays a random album (`albums` 1), or random songs. Blocks. The action's value is true when
/// the library returned songs.
#[no_mangle]
pub extern "C" fn nori_ios_shuffle_library(albums: i32) -> *mut c_char {
    nori_core::door::door(|| play_shuffled((albums == 0).then(Default::default)))
}

/// Plays random songs of those the Songs page's filter keeps. Blocks; answers as
/// [`nori_ios_shuffle_library`].
#[no_mangle]
pub extern "C" fn nori_ios_shuffle_listed() -> *mut c_char {
    nori_core::door::door(|| {
        let only = narrowed(false);
        play_shuffled(Some((only.favorites, only.filter)))
    })
}

fn play_shuffled(listed: Option<(bool, nori_core::browse::LibraryFilter)>) -> *mut c_char {
    let Some(play) = with_session(|s| s.pending_play()) else { return std::ptr::null_mut() };
    action(nori_core::transport::block_on(play.shuffle(listed)).map(|n| n > 0))
}

/// Runs download entry `act` on list `list` ([`act_on`]).
#[no_mangle]
pub extern "C" fn nori_ios_download_act(list: u64, act: i32) -> i32 {
    nori_core::door::door(|| {
        // A playlist kept downloaded keeps its own order, whatever order its page shows.
        let Some((songs, kept)) = lock(&LISTS).iter().find(|l| l.id == list).map(|l| (if l.kept.is_some() { l.own_songs() } else { l.songs.clone() }, l.kept.clone())) else { return 0 };
        with_session(|s| act_on(s, songs, act, kept)).unwrap_or(0)
    })
}

/// A collection card's download entries and playlist editability, as an action's JSON value. Blocks.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_collection_menu(kind: i32, id: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let id = c_text(id);
        let Some((client, core)) = server() else { return std::ptr::null_mut() };
        match collection(&core, &client, kind, id) {
            Ok((songs, playlist)) => {
                let editable = playlist.as_ref().is_some_and(|p| playlist_editable(&client, p));
                let m3u = playlist.as_ref().and_then(|p| nori_core::m3u::export(p, &songs));
                let picture = playlist.is_some_and(|p| client.clone().playlist_cover_allowed(p));
                with_session(|s| {
                    let downloads = entries_of(s, &songs);
                    let album = (matches!(kind, PAGE_ALBUM | PAGE_DOWNLOADED_ALBUM | PAGE_FOLDER) && s.rules().playlists && !songs.is_empty())
                        .then(|| keep_list(0, songs, None));
                    action(Ok(json!({ "downloads": downloads, "editable": editable, "m3u": m3u, "picture": picture, "album": album })))
                }).unwrap_or(std::ptr::null_mut())
            }
            Err(error) => action(Err::<Value, _>(error)),
        }
    })
}

/// Runs a collection's download entry, returning the song count as an action's JSON value. Blocks.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_collection_download_act(kind: i32, id: *const c_char, act: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let id = c_text(id);
        let Some((client, core)) = server() else { return std::ptr::null_mut() };
        let songs = match collection(&core, &client, kind, id.clone()) {
            Ok((songs, _)) => songs,
            Err(error) => return action(Err::<i32, _>(error)),
        };
        // A playlist of a source of the profile, and the favorites, are kept downloaded as they change.
        let kept = match kind {
            PAGE_PLAYLIST => {
                let it = ItemRef::taken(&id);
                let at = it.at();
                Fetch::Playlist(it.id, at).kept_id()
            }
            PAGE_MIX => Fetch::Mix(id).kept_id(),
            _ => None,
        };
        with_session(|s| action(Ok(act_on(s, songs, act, kept)))).unwrap_or(std::ptr::null_mut())
    })
}

/// What album, artist or playlist `id` (its item's `ref`) plays, `kind` as in [`nori_ios_read`].
fn fetch(kind: i32, id: String) -> Option<Fetch> {
    let it = ItemRef::taken(&id);
    match kind {
        PAGE_DOWNLOADED_ALBUM => Some(Fetch::DownloadedAlbum(it.id, it.source)),
        PAGE_DOWNLOADED_ARTIST => Some(Fetch::DownloadedArtist { id: it.id.clone(), name: it.id, source: it.source }),
        PAGE_DOWNLOADED_PLAYLIST => Some(Fetch::DownloadedPlaylist { id: it.id, source: it.source, mixed: it.mixed }),
        PAGE_ALBUM => Some(Fetch::Album(it.id, it.source)),
        PAGE_ARTIST => Some(Fetch::Artist(it.id, it.source)),
        PAGE_PLAYLIST => Some(Fetch::Playlist(it.id.clone(), it.at())),
        PAGE_MIX => Some(Fetch::Mix(id)),
        PAGE_FOLDER => Some(Fetch::Folder(it.id, it.source)),
        _ => None,
    }
}

/// Plays an album, artist or playlist (`kind` as in [`nori_ios_read`]) once its songs are fetched.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_play_collection(kind: i32, id: *const c_char, shuffle: i32) {
    nori_core::door::door(|| {
        let Some(what) = fetch(kind, c_text(id)) else { return };
        with_session(|s| s.play_later(what, shuffle != 0));
    })
}

/// Plays artist `id`'s instant mix (its item `ref`), once fetched.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_play_artist_mix(id: *const c_char) {
    nori_core::door::door(|| {
        let it = ItemRef::taken(&c_text(id));
        with_session(|s| s.play_later(Fetch::ArtistRadio(it.id, it.source), false));
    })
}

/// Enqueues an album, artist or playlist next (`next` 1) or last.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_enqueue_collection(kind: i32, id: *const c_char, next: i32) {
    nori_core::door::door(|| {
        let Some(what) = fetch(kind, c_text(id)) else { return };
        with_session(|s| s.enqueue_later(what, next != 0));
    })
}

/// A song (1), album (2), artist (3) or saved playlist (4) by its code.
fn starrable(kind: i32) -> Option<Starrable> {
    match kind {
        1 => Some(Starrable::Song),
        2 => Some(Starrable::Album),
        3 => Some(Starrable::Artist),
        4 => Some(Starrable::Playlist),
        _ => None,
    }
}

/// Stars (`on` 1) or unstars a song (1), album (2), artist (3) or playlist (4), `id` its item's `ref`, in
/// its source.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_star(kind: i32, id: *const c_char, on: i32) {
    nori_core::door::door(|| {
        let Some(kind) = starrable(kind) else { return };
        let it = ItemRef::taken(&c_text(id));
        with_session(|s| match kind {
            Starrable::Song => s.star_song(nori_core::ItemKey { source: it.source, id: it.id }, on != 0, s.elsewhere().as_ref()),
            _ => s.star(it.source, kind, it.id, on != 0),
        });
    })
}

/// Whether a song (1), album (2) or artist (3) shows starred (1), its record saying `listed`: a song as
/// the device playing elsewhere shows it while it is in that queue, else this session's mark over the
/// record (`Handle::starred`).
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_starred(kind: i32, id: *const c_char, listed: i32) -> i32 {
    nori_core::door::door(|| {
        let (Some(kind), it, listed) = (starrable(kind), ItemRef::taken(&c_text(id)), listed != 0) else { return listed };
        let shown = with_session(|s| match kind {
            Starrable::Song => s.song_starred(&nori_core::ItemKey { source: it.source.clone(), id: it.id.clone() }, listed),
            _ => s.core.starred_in(it.source.clone(), kind, &it.id, listed),
        });
        i32::from(shown.unwrap_or(listed))
    })
}

/// What plays now, as JSON to free with `nori_ios_free`; NULL when nothing is open.
#[no_mangle]
pub extern "C" fn nori_ios_now() -> *mut c_char {
    nori_core::door::door(|| {
        with_session(|s| owned(&now_json(s))).unwrap_or(std::ptr::null_mut())
    })
}

/// Where decoded covers go: `(token, width, height, rgba, len)`, the pixels valid for the call only.
///
/// # Safety
/// `cb`, when set, stays valid while set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_on_cover(cb: Option<CoverFn>) {
    nori_core::door::door(|| {
        *lock(&COVER_HOOK) = cb;
    })
}

/// Asks for cover `id` at `px` square; the answer comes to the cover callback with `token`, from the
/// memory cache, disk, or server. Before it, the picture the core picks to stand in while it comes (the
/// cover kept at another size or rendition) may come, marked `stand_in`; one in memory comes at once, on
/// the caller's thread. A failure has zero dimensions and no owner; cancellation has no answer.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_cover(token: u64, id: *const c_char, px: u32) {
    nori_core::door::door(|| {
        // The decoded image's own buffer, shared with the loader's memory cache.
        let stand_in = move |image: Arc<nori_covers::Image>| hand(token, image.width, image.height, image, |i| &i.pixels, true);
        request(token, c_text(id), px, stand_in, move |image| match image {
            Some(image) => hand(token, image.width, image.height, image, |i| &i.pixels, false),
            None => hand_none(token),
        });
    })
}

/// Tells the cover callback the picture for `token` will not come.
fn hand_none(token: u64) {
    if let Some(cb) = *lock(&COVER_HOOK) {
        unsafe { cb(token, 0, 0, std::ptr::null(), 0, std::ptr::null_mut(), false) };
    }
}

/// How many covers the first run's AutoMix question plays (`setup::setup_covers`).
#[no_mangle]
pub extern "C" fn nori_ios_setup_covers() -> u32 {
    nori_core::door::door(|| {
        setup_covers().len() as u32
    })
}

/// Cover `index` of those, decoded `px` square off the caller's thread and handed to the cover callback with
/// `token`; none for an index past them.
#[no_mangle]
pub extern "C" fn nori_ios_setup_cover(token: u64, index: u32, px: u32) {
    nori_core::door::door(|| {
        nori_host::spawn("nori-ios-setup-cover", move || {
            let side = px as usize;
            let decoded = setup_covers().get(index as usize).and_then(|bytes| nori_covers::Decoder::new().decode(bytes, side, side, nori_covers::Alpha::Straight).ok());
            match decoded {
                Some(pixels) => hand(token, px, px, pixels, Vec::as_slice, false),
                None => hand_none(token),
            }
        });
    })
}

/// Asks for cover `id` at `px`, kept under `token` until it comes or is let go; `stand_in` gets what stands
/// in while it comes. `deliver` is always called, with None for one that will not come, unless it is let go.
pub(crate) fn request(token: u64, id: String, px: u32, mut stand_in: impl FnMut(Arc<nori_covers::Image>) + Send + 'static, deliver: impl FnOnce(Option<Arc<nori_covers::Image>>) + Send + 'static) {
    if id.is_empty() || px == 0 {
        return deliver(None);
    }
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let deliver = Arc::new(Mutex::new(Some(deliver)));
    let delivers = deliver.clone();
    let ticket = with_session(|s| {
        s.cover(id, px, false, move |image, _, shown| {
            if shown == nori_covers::Shown::StandIn {
                if let Ok(image) = image {
                    stand_in(image);
                }
                return;
            }
            finished.store(true, Ordering::Release);
            lock(&TICKETS).retain(|(t, _)| *t != token);
            let deliver = lock(&delivers).take();
            if let Some(deliver) = deliver {
                deliver(image.ok());
            }
        })
    })
    .flatten();
    // Kept in memory it came already; without a session, or an address, it never will.
    let left = if ticket.is_none() { lock(&deliver).take() } else { None };
    if let Some(deliver) = left {
        deliver(None);
    }
    if let Some(ticket) = ticket {
        let mut tickets = lock(&TICKETS);
        if done.load(Ordering::Acquire) {
            ticket.detach();
        } else {
            tickets.push((token, ticket));
        }
    }
}

/// The queue origin a headed page's Play and Shuffle start: its kind (as in [`nori_ios_read`]) and item
/// ([`ItemRef::taken`]).
/// Each decade's page is a queue of its own, by its first year.
fn decade_origin(start: &str) -> PageOrigin {
    PageOrigin::new(OriginKind::Songs, format!("decade:{start}"))
}

fn page_origin(kind: i32, id: &str) -> Option<PageOrigin> {
    let kind = match kind {
        PAGE_DOWNLOADED_ALBUM | PAGE_DOWNLOADED_ARTIST | PAGE_DOWNLOADED_PLAYLIST => OriginKind::Downloads,
        PAGE_ALBUM => OriginKind::Album,
        PAGE_ARTIST => OriginKind::Artist,
        PAGE_PLAYLIST => OriginKind::Playlist,
        PAGE_MIX => OriginKind::Mix,
        PAGE_SMART => OriginKind::Smart,
        PAGE_GENRE => OriginKind::Genre,
        PAGE_FOLDER => OriginKind::Folder,
        PAGE_DECADE => return Some(decade_origin(id)),
        _ => return None,
    };
    let item = ItemRef::taken(id);
    Some(PageOrigin::of(kind, item.id, item.source))
}

/// A headed page's Play and Shuffle as they stand (`pages::hero_buttons`), packed as
/// `HeroButtons::pack` says: while the queue playing was started from this page, Play pauses and
/// resumes it; Shuffle always starts it shuffled anew. `playing` and `buffering` are what the app shows.
fn hero(origin: Option<&PageOrigin>, page: &PageOrigin, playing: bool, buffering: bool) -> i32 {
    let here = origin == Some(page);
    nori_core::pages::hero_buttons(here, playing, buffering, true, true).pack()
}

/// [`hero`] for page `kind` `id` against the queue the player shows now. 0 for a page without those buttons.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_hero(kind: i32, id: *const c_char, playing: i32, buffering: i32) -> i32 {
    nori_core::door::door(|| {
        let Some(page) = page_origin(kind, &c_text(id)) else { return 0 };
        with_session(|s| hero(s.page_playing().as_ref(), &page, playing != 0, buffering != 0))
        .unwrap_or(0)
    })
}

/// Queue songs either side of the current one whose covers are fetched ahead.
const WARM_AHEAD: i32 = 2;

/// The song at `index` began: its cover and its neighbours' (`Core::covers_around`, both renditions)
/// are fetched into the disk cache, so the player, a skip and the lock screen find them there.
pub(crate) fn warm_around(s: &nori_host::session::Session, index: usize) {
    let Some(loader) = s.covers.as_ref() else { return };
    let Ok(at) = i32::try_from(index) else { return };
    let around = s.core.covers_around(at, at - 1, at + 1, WARM_AHEAD);
    let current = around.near.first().into_iter().flat_map(|id| {
        let rules = nori_core::covers::cover_rules();
        [rules.row, rules.full].map(|size| (id.clone(), size))
    });
    for url in current.chain(around.wants.into_iter().map(|w| (w.id, w.size))).filter_map(|(id, size)| s.core.cover_address(id, size)) {
        loader.warm(&url);
    }
}

/// Lets go of cover request `token`: a cell scrolled away.
#[no_mangle]
pub extern "C" fn nori_ios_cover_cancel(token: u64) {
    nori_core::door::door(|| {
        let gone: Vec<(u64, Ticket)> = {
            let mut t = lock(&TICKETS);
            let (gone, kept) = t.drain(..).partition(|(k, _)| *k == token);
            *t = kept;
            gone
        };
        drop(gone);
    })
}

/// The words the session's lyrics view shows for `song`, if they are its.
pub(crate) fn held_lyrics(song: &nori_core::ItemKey) -> Option<Lyrics> {
    with_session(|s| s.lyrics_now().words_of(song).map(|p| p.lyrics.clone())).flatten()
}

/// The lyrics view opened on `song`: its lyrics are looked up, each change a lyrics report.
///
/// # Safety
/// `song` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_lyrics(song: *const c_char) {
    nori_core::door::door(|| {
        let song = c_text(song);
        if song.is_empty() {
            return;
        }
        with_session(|s| {
            s.lyrics_heard(Some(nori_core::ItemKey::from_text(&song)));
            s.lyrics_view(true);
        });
    })
}

/// The lyrics view closed.
#[no_mangle]
pub extern "C" fn nori_ios_lyrics_closed() {
    nori_core::door::door(|| {
        with_session(|s| s.lyrics_view(false));
    })
}

/// The lyrics shown a step sooner (`dir` 1) or later (-1), or back as the check timed them (0), kept for these
/// words.
#[no_mangle]
pub extern "C" fn nori_ios_lyrics_nudge(dir: i32) {
    nori_core::door::door(|| {
        with_session(|s| s.lyrics_nudge(dir));
    })
}

/// What the lyrics view shows for `song`, as JSON to free. `failed` marks a lookup error. NULL while
/// the lookup runs.
///
/// # Safety
/// `song` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_lyrics_page(song: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let song = nori_core::ItemKey::from_text(&c_text(song));
        let Some(now) = with_session(|s| s.lyrics_now()).filter(|n| n.song() == Some(&song)) else {
            return std::ptr::null_mut();
        };
        let (l, origin) = match &now {
            LyricsNow::Shown { pick, .. } => (&pick.lyrics, &pick.origin),
            LyricsNow::Failed { .. } => return owned(&json!({ "id": song.text(), "failed": true })),
            LyricsNow::NoSong | LyricsNow::Looking { .. } => return std::ptr::null_mut(),
        };
        let lines: Vec<Value> = l
            .lines
            .iter()
            .map(|line| {
                let mut v = json!({ "s": line.start_ms, "e": line.end_ms, "t": line.text, "b": line.backing });
                let timed = |words: &[nori_core::LyricWord]| words.iter().map(|w| json!([w.start, w.end, w.start_ms, w.end_ms])).collect::<Value>();
                (v["w"], v["bw"]) = (timed(&line.words), timed(&line.backing_words));
                (v["voice"], v["quiet"], v["tr"]) = (json!(line.voice), json!(line.background), json!(line.translation));
                v
            })
            .collect();
        let mut page = json!({ "id": song.text(), "synced": l.synced, "offset": l.timing.offset_ms(), "lines": lines });
        use nori_core::{lyrics_sources::LyricsOrigin, LyricsTiming};
        page["origin"] = match origin {
            LyricsOrigin::Plugin { id } => json!({ "plugin": id }),
            o => json!(format!("{o:?}")),
        };
        page["words"] = json!(l.word_timed);
        page["timing"] = json!(match l.timing {
            LyricsTiming::NotChecked => "unchecked",
            LyricsTiming::Automatic { .. } => "automatic",
            LyricsTiming::DoesNotFit => "unfit",
            LyricsTiming::Unsure => "unsure",
            LyricsTiming::Yours { .. } => "yours",
        });
        owned(&page)
    })
}

fn library_order(prefs: HashMap<String, String>) -> (LibrarySort, bool) {
    (library_sort_saved(prefs.clone()), sort_reversed_saved(prefs, SortedList::Library))
}

fn way(d: SortDirection) -> i32 {
    match d {
        SortDirection::Ascending => 1,
        SortDirection::Descending => -1,
        SortDirection::Shuffled => 0,
    }
}

/// Whether list `kind` runs against its order's own way: picking the order it is in turns it around, as on Android.
fn turned(prefs: &HashMap<String, String>, kind: i32) -> bool {
    list_kept(kind).is_some_and(|l| sort_reversed_saved(prefs.clone(), l))
}

fn list_kept(kind: i32) -> Option<SortedList> {
    match kind {
        PAGE_SONGS => Some(SortedList::Songs),
        PAGE_ARTISTS => Some(SortedList::Artists),
        PAGE_PLAYLISTS => Some(SortedList::Playlists),
        PAGE_GENRES => Some(SortedList::Genres),
        _ => None,
    }
}

/// The orders of a list that keeps one of `all`, its names with the way each runs: the one it is `now` in, and
/// whether that is turned around.
fn orders_json(now: &str, turned: bool, all: &[(String, SortDirection)]) -> Value {
    json!({
        "now": now,
        "all": all.iter().map(|(n, _)| n).collect::<Vec<_>>(),
        "ways": all.iter().map(|(n, d)| way(sort_way(*d, turned && n == now))).collect::<Vec<_>>(),
    })
}

/// The order list `kind` is in and all it has, by name, with the way each runs.
fn list_orders(prefs: &HashMap<String, String>, kind: i32) -> Option<(String, Vec<(String, SortDirection)>)> {
    let prefs = prefs.clone();
    Some(match kind {
        PAGE_SONGS => {
            (song_sort_saved(prefs), song_sorts().into_iter().map(|s| (s.name.clone(), song_sort_direction(s.name))).collect())
        }
        PAGE_ARTISTS => (artist_sort_saved(prefs).name().into(), artist_sorts().into_iter().map(|s| (s.name().into(), artist_sort_direction(s))).collect()),
        PAGE_PLAYLISTS => (playlist_sort_saved(prefs).name().into(), playlist_sorts().into_iter().map(|s| (s.name().into(), playlist_sort_direction(s))).collect()),
        PAGE_GENRES => (genre_sort_saved(prefs).name().into(), genre_sorts().into_iter().map(|s| (s.name().into(), genre_sort_direction(s))).collect()),
        _ => return None,
    })
}

fn library_orders(prefs: HashMap<String, String>) -> Value {
    let (now, reversed) = library_order(prefs);
    let sorts = library_sorts();
    json!({
        "now": now.name(),
        "all": sorts.iter().map(|s| s.name()).collect::<Vec<_>>(),
        "ways": sorts.iter().map(|&s| way(sort_way(library_sort_direction(s), s == now && reversed))).collect::<Vec<_>>(),
    })
}

/// A long list's orders as JSON to free: `now` the one it is in, `all` every one in the menu's order
/// (albums by [`AlbumSort::name`], songs by [`song_sorts`] name, both for the client to word), and `ways`
/// which way each runs (1 up, -1 down, 0 shuffled). Null for a page without orders.
#[no_mangle]
pub extern "C" fn nori_ios_sorts(kind: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let prefs = list_prefs();
        let v = match kind {
            PAGE_LIBRARY => library_orders(prefs),
            PAGE_ALBUMS => {
                let order = AlbumOrder::saved(prefs, with_session(|s| s.rules().indexed).unwrap_or(false));
                let sorts = album_sorts();
                json!({
                    "now": order.sort.name(),
                    "all": sorts.iter().map(|s| s.name()).collect::<Vec<_>>(),
                    "ways": sorts.iter().map(|&s| way(order.way(s))).collect::<Vec<_>>(),
                })
            }
            _ => {
                let turned = turned(&prefs, kind);
                let Some((now, all)) = list_orders(&prefs, kind) else { return std::ptr::null_mut() };
                orders_json(&now, turned, &all)
            }
        };
        owned(&v)
    })
}

/// Keeps `name` (one of [`nori_ios_sorts`]' `all`) as the order of list `kind`; the page reads again.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sort(kind: i32, name: *const c_char) {
    nori_core::door::door(|| {
        let name = c_text(name);
        with_session(|s| {
            let indexed = s.rules().indexed;
            s.core.session.settings.update(|p| keep_order(&mut p.list_prefs, kind, name, indexed));
        });
    })
}

/// `songs`, playlist `playlist`'s own list, in the order kept for it in `prefs` (its own the first time):
/// the songs as shown, the way back to the playlist's rows, and its orders as its page's head gives them,
/// `{now, all, ways}` as [`nori_ios_sorts`] gives a list's.
fn in_kept_order(songs: &[Song], playlist: &Playlist, prefs: HashMap<String, String>) -> (Vec<Song>, ListOrder, Value) {
    let order = playlist_song_order_saved(prefs, playlist.clone());
    let ordered = playlist_songs_in_order(songs, order);
    let shown = ordered.places.iter().map(|&i| songs[i as usize].clone()).collect();
    let sorts = playlist_song_orders(order, &ordered.sorts);
    (shown, ListOrder { owner: Weak::new(), filling: false, playlist: playlist.clone(), order, places: ordered.places }, sorts)
}

/// A playlist's orders, as [`nori_ios_sorts`] gives a list's: every order turns around, so `ways` has the
/// chosen one's turned.
fn playlist_song_orders(order: PlaylistSongOrder, sorts: &[PlaylistSongSort]) -> Value {
    json!({
        "now": order.sort.name(),
        "all": sorts.iter().map(|s| s.name()).collect::<Vec<_>>(),
        "ways": sorts.iter().map(|&s| way(sort_way(playlist_song_sort_direction(s), s == order.sort && order.reversed))).collect::<Vec<_>>(),
    })
}

/// Keeps `name` (one of its page head's `sorts.all`) as the order of the playlist list `list` shows; the
/// order already chosen turns around. Its orders now, as the head's `sorts`, JSON to free; null when
/// `list` is no playlist's page or `name` no order. The page reads again.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_sort(list: u64, name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(sort) = PlaylistSongSort::of_name(&c_text(name)) else { return std::ptr::null_mut() };
        let Some(playlist) = lock(&LISTS).iter().find(|l| l.id == list).and_then(|l| Some(l.order.as_ref()?.playlist.clone())) else { return std::ptr::null_mut() };
        let order = with_session(|s| s.core.session.settings.update(|p| keep_playlist_order(&mut p.list_prefs, playlist, sort)));
        let Some(order) = order.flatten() else { return std::ptr::null_mut() };
        // The orders offered follow the songs (Favorite where they were starred), in any order.
        let lists = lock(&LISTS);
        let Some(l) = lists.iter().find(|l| l.id == list) else { return std::ptr::null_mut() };
        owned(&playlist_song_orders(order, &playlist_songs_in_order(&l.songs, order).sorts))
    })
}

/// Keeps `picked` as `playlist`'s order in `prefs`, turning it around when it is already the order; the
/// order now.
fn keep_playlist_order(prefs: &mut HashMap<String, String>, playlist: Playlist, picked: PlaylistSongSort) -> PlaylistSongOrder {
    let order = playlist_song_order_picked(playlist_song_order_saved(prefs.clone(), playlist.clone()), picked);
    let kept = playlist_song_order_kept(playlist, order);
    prefs.insert(kept.key, kept.value);
    order
}

fn keep_order(prefs: &mut HashMap<String, String>, kind: i32, name: String, indexed: bool) -> Option<()> {
    let kept = match kind {
        PAGE_LIBRARY => {
            let sort = LibrarySort::of_name(&name)?;
            let (now, reversed) = library_order(prefs.clone());
            let pick = sort_picked(SortPick { order: now as u32, reversed }, sort as u32, library_sort_direction(sort) != SortDirection::Shuffled);
            let direction = sort_reversed_kept(SortedList::Library, pick.reversed);
            prefs.insert(direction.key, direction.value);
            Some(library_sort_kept(sort))
        }
        PAGE_ALBUMS => {
            let sort = album_sorts().into_iter().find(|s| s.name() == name)?;
            let [kept, direction] = AlbumOrder::saved(prefs.clone(), indexed).picked(sort, indexed).kept();
            prefs.insert(direction.key, direction.value);
            Some(kept)
        }
        _ => {
            let (now, all) = list_orders(prefs, kind)?;
            let at = |n: &str| all.iter().position(|(o, _)| o == n);
            let picked = at(&name)?;
            let was = SortPick { order: at(&now).unwrap_or(0) as u32, reversed: turned(prefs, kind) };
            let pick = sort_picked(was, picked as u32, all[picked].1 != SortDirection::Shuffled);
            let direction = sort_reversed_kept(list_kept(kind)?, pick.reversed);
            prefs.insert(direction.key, direction.value);
            match kind {
                PAGE_SONGS => Some(song_sort_kept(name)),
                PAGE_ARTISTS => artist_sorts().into_iter().find(|s| s.name() == name).map(artist_sort_kept),
                PAGE_PLAYLISTS => playlist_sorts().into_iter().find(|s| s.name() == name).map(playlist_sort_kept),
                PAGE_GENRES => genre_sorts().into_iter().find(|s| s.name() == name).map(genre_sort_kept),
                _ => None,
            }
        }
    }?;
    prefs.insert(kept.key, kept.value);
    Some(())
}

/// The kept Home rows changed by `change`.
fn change_home_rows(change: impl FnOnce(Vec<HomeRow>) -> Vec<HomeRow>) {
    with_session(|s| {
        s.core.session.settings.update(|p| p.home_rows = change(std::mem::take(&mut p.home_rows)));
    });
}

/// Shows Home row `name` (`on` 1) or leaves it out.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_home_row_set(name: *const c_char, on: i32) {
    nori_core::door::door(|| {
        let name = c_text(name);
        let Some(row) = HomeRow::every().iter().copied().find(|r| format!("{r:?}") == name) else { return };
        change_home_rows(|rows| nori_core::browse::home_rows_toggled(rows, row, on != 0));
    })
}

/// Moves the Home row shown at `from` to `to`.
#[no_mangle]
pub extern "C" fn nori_ios_home_row_move(from: i32, to: i32) {
    nori_core::door::door(|| {
        let (Ok(from), Ok(to)) = (u32::try_from(from), u32::try_from(to)) else { return };
        change_home_rows(|rows| nori_core::browse::home_rows_moved(rows, from, to));
    })
}

/// The credits page's lists as JSON to free: `{core, data}`, each `[{name, what, copyright, licence,
/// file}]` (`file` names `licences/<file>.txt` in the bundle, null for none). `data` carries what the app
/// draws with too: Inter, Literata, the seal's and the seasons' Shippori Mincho, and Iconoir.
#[no_mangle]
pub extern "C" fn nori_ios_credits() -> *mut c_char {
    nori_core::door::door(|| {
        let list = |c: Vec<nori_core::credits::Credit>| -> Vec<Value> {
            c.into_iter()
                .map(|c| json!({ "name": c.name, "what": c.what, "copyright": c.copyright, "licence": c.licence, "file": c.file }))
                .collect()
        };
        owned(&json!({
            "core": list(nori_core::credits::core_credits(nori_core::credits::CreditClient::Iphone)),
            "data": list(nori_core::credits::data_credits(nori_core::credits::CreditClient::Iphone)),
        }))
    })
}

/// The settings this client shows, with their kinds, options and values, as JSON to free.
#[no_mangle]
pub extern "C" fn nori_ios_settings() -> *mut c_char {
    nori_core::door::door(|| {
        with_session(|s| {
            let prefs = s.core.session.settings.current().unwrap_or_default();
            let rows: Vec<Value> = nori_core::settings_model::specs()
                .into_iter()
                .filter_map(|spec| {
                    let value = nori_core::settings_model::value_of(&prefs, &spec.name)?;
                    let kind = match spec.kind {
                        nori_core::settings_model::SettingKind::Switch => "switch",
                        nori_core::settings_model::SettingKind::Choice => "choice",
                        nori_core::settings_model::SettingKind::Level => "level",
                        _ => return None,
                    };
                    Some(json!({
                        "name": spec.name, "kind": kind, "options": spec.options, "min": spec.min,
                        "max": spec.max, "value": value,
                    }))
                })
                .collect();
            owned(&json!(rows))
        })
        .unwrap_or(std::ptr::null_mut())
    })
}

/// Sets setting `name` to `value` and applies it. 1 when it changed.
///
/// # Safety
/// Both are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_set(name: *const c_char, value: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let (name, value) = (c_text(name), c_text(value));
        with_session(|s| i32::from(s.setting(&name, &value).is_some())).unwrap_or(0)
    })
}

/// Resolves the stored `language` setting against `system_locale` (`"en"`, `"pl"`, `"zh-Hans"`, …), which plugins'
/// words on Home and in Search follow from here on too. Free with `nori_ios_free`.
///
/// # Safety
/// `system_locale` is NULL or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_language(system_locale: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let sys = c_text(system_locale);
        if let Some(p) = crate::phone::plugged() {
            p.kinds.set_system_locale(sys.clone());
        }
        let lang = with_session(|s| s.core.session.settings.current().unwrap_or_default().language).unwrap_or_default();
        CString::new(lang.resolve(&sys)).map_or(std::ptr::null_mut(), CString::into_raw)
    })
}

/// The active server's music libraries as `{id, name, on, tapped}` rows, when it has more than one;
/// `tapped` is the `musicFolders` value switching that library stores (`folder_switches`).
fn music_folder_rows(shown: Vec<String>, folders: Vec<nori_core::MusicFolder>) -> Vec<Value> {
    if folders.len() <= 1 {
        return Vec::new();
    }
    let switches = nori_core::settings::folder_switches(shown, folders.iter().map(|f| f.id.clone()).collect());
    folders
        .into_iter()
        .zip(switches)
        .map(|(f, s)| json!({ "id": f.id, "name": f.name, "on": s.on, "tapped": s.tapped }))
        .collect()
}

/// The active server's music libraries as JSON to free: `[{id, name, on, tapped}]`, empty when the
/// server has one or fewer, cannot be reached, or this profile does not change server options.
#[no_mangle]
pub extern "C" fn nori_ios_music_folders() -> *mut c_char {
    nori_core::door::door(|| {
        let rows = with_session(|s| {
            if !s.rules().settings.contains(&nori_core::settings_pages::SettingsPart::ServerOptions) {
                return Vec::new();
            }
            let folders = match nori_core::transport::block_on(s.client.read_now(Read::MusicFolders)) {
                Ok(Page::Folders { v }) => v,
                _ => return Vec::new(),
            };
            let shown = s.core.session.settings.prefs(|p| p.active_server().map(|sv| sv.music_folder_ids.clone()).unwrap_or_default());
            music_folder_rows(shown, folders)
        })
        .unwrap_or_default();
        owned(&json!(rows))
    })
}

/// The first run's steps: pairing last while the iPhone is in no group.
fn setup_steps() -> Vec<SetupStep> {
    nori_core::setup::setup_steps(true, !crate::sync::paired())
}

/// The first run's questions as JSON to free, in order: `[{step, answers, settings}]`, each by its name in the
/// core (`Listening`, `Online`, `Look`, `Pair`; `Albums`, `Blended`, ...); `settings` the switches a page of Settings'
/// own rows holds, by name (the online lookups).
#[no_mangle]
pub extern "C" fn nori_ios_setup() -> *mut c_char {
    nori_core::door::door(|| {
        let named = |a: &SetupAnswer| format!("{a:?}");
        let steps: Vec<Value> = setup_steps()
            .into_iter()
            .map(|s| json!({ "step": format!("{s:?}"), "answers": setup_answers(s).iter().map(named).collect::<Vec<_>>(), "settings": setup_rows(s) }))
            .collect();
        owned(&json!(steps))
    })
}

/// The settings first-run page `step` holds as Settings' own rows, by name: the online lookups as a phone's
/// page has them.
fn setup_rows(step: SetupStep) -> Vec<String> {
    use nori_core::settings_model::{self, Output};
    use nori_core::settings_pages::{self, PageFacts, RowItem, SettingsClient, SettingsPage, SettingsPart};
    if step != SetupStep::Online {
        return Vec::new();
    }
    let p = nori_core::settings::StoredPrefs::default();
    let state = settings_model::state(&p, Output::default());
    let facts = PageFacts { parts: vec![SettingsPart::Playback, SettingsPart::Sound, SettingsPart::Lyrics], ..PageFacts::default() };
    settings_pages::page(SettingsPage::SetupOnline, SettingsClient::Iphone, &p, &state, &facts)
        .into_iter()
        .flat_map(|s| s.rows)
        .filter_map(|r| match r.item {
            RowItem::Setting { spec, .. } => Some(spec.name),
            _ => None,
        })
        .collect()
}

/// Answer `answer` of question `step` (`nori_ios_setup`'s indices) given: the settings it stands for set as
/// `nori_ios_set` sets one. 0 for no such answer or no open session.
#[no_mangle]
pub extern "C" fn nori_ios_setup_answer(step: u32, answer: u32) -> i32 {
    nori_core::door::door(|| {
        let Some(answer) = setup_steps().get(step as usize).and_then(|s| setup_answers(*s).get(answer as usize).copied()) else { return 0 };
        with_session(|s| {
            for pick in setup_settings(answer) {
                s.setting(&pick.name, &pick.value);
            }
            1
        })
        .unwrap_or(0)
    })
}

/// Points across the drawn curve.
const CURVE_SAMPLES: u32 = 97;

/// The equalizer as JSON to free: `{ on, graphic, reach, curve, faint, follow, each, points, marks, bands }`.
/// `curve` is the sound heard in dB at `CURVE_SAMPLES` points across, `faint` a second one drawn quietly
/// ([`nori_core::dsp::EqDrawing`]), `follow` how far the sliders stray from a headphone's correction in dB,
/// `each` every band's own, `points` each band's `{x, db}` on it (x 0..1), `marks` the scale's `{label, x}`.
/// A band is `{label, title, gain, value}` (its frequency, short and in full, and gain as figures), and a parametric one also
/// `{hz, mark, q, width, slope, kind, channel, usesGain}`: `mark` what its label shows after its frequency,
/// kind and channel ordinals for the client to word.
#[no_mangle]
pub extern "C" fn nori_ios_equalizer() -> *mut c_char {
    nori_core::door::door(|| {
        with_session(|s| {
            let p = s.core.session.settings.current().unwrap_or_default();
            let drawing = nori_core::dsp::eq_drawing(&p, CURVE_SAMPLES);
            let graphic = p.eq_mode == nori_core::settings::EqMode::Graphic;
            let model = nori_core::settings::eq_model_get();
            // In full where a band is named: "1000", "31.5".
            let title = |f: f32| numbers::fixed(f as f64, u32::from(f < 100.0 && f % 1.0 != 0.0) as _, false, POINT);
            let bands: Vec<serde_json::Value> = if graphic {
                let centres = nori_core::dsp::graphic_bands(p.eq_graphic.len() as u32);
                p.eq_graphic.iter().zip(&centres).map(|(g, c)| json!({ "label": numbers::iso_band(c.label_hz, POINT), "title": title(c.label_hz), "gain": g, "value": numbers::signed_db(*g, POINT) })).collect()
            } else {
                p.eq_bands
                    .iter()
                    .map(|b| {
                        json!({ "label": numbers::hz(b.freq, POINT), "title": title(b.freq), "hz": b.freq.round() as i64, "slope": model.band_kinds[b.kind as usize].slope, "mark": nori_core::settings::band_mark(b.kind as i32, b.channel as i32) as i32, "gain": b.gain_db, "value": numbers::signed_db(b.gain_db, POINT), "q": b.q,
                                "width": numbers::fixed(b.q as f64, 2, false, POINT), "kind": b.kind as i32, "channel": b.channel as i32, "usesGain": b.kind.uses_gain() })
                    })
                    .collect()
            };
            let marks: Vec<_> = [100.0f32, 1000.0, 10_000.0].iter().map(|&hz| json!({ "label": numbers::hz(hz, POINT), "x": nori_core::dsp::band_position(hz) })).collect();
            let ranges = model.eq_ranges;
            owned(&json!({
                "on": p.eq_enabled,
                "graphic": graphic,
                "reach": nori_core::dsp::CURVE_DB,
                "curve": drawing.curve,
                "faint": drawing.faint,
                "follow": if graphic { nori_core::dsp::graphic_follow(p.eq_graphic.clone(), p.eq_graphic_target.clone()).map(|f| f.max_db) } else { None },
                // The output takes nori's sound untouched, so nothing here is heard.
                "bypassed": nori_core::settings::eq_bypass(false, p.sound_bypass).is_some(),
                "gains": [ranges.gain.min, ranges.gain.max], "widths": [ranges.q.min, ranges.q.max],
                "each": drawing.each,
                "points": drawing.points.iter().map(|pt| json!({ "x": pt.x, "db": pt.db })).collect::<Vec<_>>(),
                "marks": marks,
                "bands": bands,
                // What stands beside the bands: the layouts and the one worn, the preset the bands are, and the levels
                // after them, each `[value, min, max]`.
                "layouts": nori_core::dsp::graphic_layouts(), "layout": p.eq_graphic.len(),
                "preset": nori_core::settings::preset_index(p.eq_mode, &p.eq_graphic, &p.eq_bands),
                "autoPreamp": p.eq_preamp_db.is_none(),
                "preamp": [nori_core::dsp::effective_preamp_db(&p), ranges.preamp.min, ranges.preamp.max],
                "balance": [p.balance, ranges.balance.min, ranges.balance.max],
                "mono": p.mono, "limiter": p.limiter, "ceiling": [p.limiter_threshold_db, ranges.limiter.min, ranges.limiter.max],
            }))
        })
        .unwrap_or(std::ptr::null_mut())
    })
}

/// Band `index` as the curve or its editor left it ([`nori_core::settings_store::BandPoint`]): `pos`
/// across the curve, its gain, Q, and kind and channel ordinals. 1 when the sound changed.
#[no_mangle]
pub extern "C" fn nori_ios_eq_point(index: u32, pos: f32, gain_db: f32, q: f32, kind: i32, channel: i32) -> i32 {
    nori_core::door::door(|| {
        with_session(|s| match s.core.session.settings.edit_point(index, nori_core::settings_store::BandPoint { pos, gain_db, q, kind, channel }) {
            Some(effect) => {
                s.applied(effect);
                1
            }
            None => 0,
        })
        .unwrap_or(0)
    })
}

/// A parametric band added at `pos` across the curve and `gain_db`, or band `index` removed (`pos`
/// below 0). 1 when the sound changed.
#[no_mangle]
pub extern "C" fn nori_ios_eq_band(index: u32, pos: f32, gain_db: f32) -> i32 {
    nori_core::door::door(|| {
        use nori_core::settings_store::SoundTool;
        let tool = if pos < 0.0 { SoundTool::RemoveBand { index } } else { SoundTool::AddBand { freq: nori_core::dsp::band_freq_at(pos), gain_db } };
        sound_tool(tool)
    })
}

/// The built-in equalizer curves, in menu order, by their `PresetKind` code for the client to word: a
/// JSON array to free.
#[no_mangle]
pub extern "C" fn nori_ios_presets() -> *mut c_char {
    nori_core::door::door(|| {
        owned(&json!(nori_core::dsp::eq_presets()
            .iter()
            .map(|p| p.kind as u8)
            .collect::<Vec<_>>()))
    })
}

/// Applies curve `index` of [`nori_ios_presets`]: the equalizer on, its sliders following the curve.
/// 1 when the sound changed.
#[no_mangle]
pub extern "C" fn nori_ios_preset(index: u32) -> i32 {
    nori_core::door::door(|| {
        let Some(preset) = nori_core::dsp::eq_presets().into_iter().nth(index as usize) else {
            return 0;
        };
        sound_tool(nori_core::settings_store::SoundTool::Preset { preset })
    })
}

/// 1 when `tool` changed the sound, which the engine then hears.
pub(crate) fn sound_tool(tool: nori_core::settings_store::SoundTool) -> i32 {
    with_session(|s| match s.core.session.settings.sound_tool(tool) {
        Ok(Some(change)) => {
            s.applied(change.effect);
            1
        }
        _ => 0,
    })
    .unwrap_or(0)
}

/// Sound page `page` (0 the equalizer, 1 AutoEQ's presets, 2 Settings › Sound) came in sight (`shown`
/// 1) or left it; a change made on one is then heard at once (`nori_core::tuning`).
#[no_mangle]
pub extern "C" fn nori_ios_sound_page(page: i32, shown: i32) {
    nori_core::door::door(|| {
        use nori_core::tuning::SoundPage;
        let page = match page {
            0 => SoundPage::Equalizer,
            1 => SoundPage::AutoEq,
            3 => SoundPage::Plugin,
            _ => SoundPage::Sound,
        };
        with_session(|s| s.sound_page(page, shown != 0));
    })
}

/// Keeps `query` in the recent searches: the user picked a result or pressed search.
///
/// # Safety
/// `query` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remember(query: *const c_char) {
    nori_core::door::door(|| {
        let query = c_text(query);
        with_session(|s| {
            let _ = s.core.search_remember_recent(query.trim().to_string());
        });
    })
}

/// The index and storage in numbers, as JSON to free.
#[no_mangle]
pub extern "C" fn nori_ios_facts() -> *mut c_char {
    nori_core::door::door(|| {
        with_session(|s| {
            let index = s.core.index_size().unwrap_or_default();
            let counts = s.core.download_counts();
            owned(&json!({
                "songs": index.songs, "albums": index.albums, "artists": index.artists,
                "downloaded": counts.done, "pending": counts.pending,
                "stream": s.store.as_ref().map_or(0, |st| st.cache_bytes()),
                // This profile's: the store holds every profile's downloads.
                "downloadBytes": s.store.as_ref().map_or(0, |st| st.download_bytes_of(&s.core.download_ids(true).unwrap_or_default().iter().map(|id| s.core.download_name(id)).collect::<Vec<_>>())),
                "db": std::fs::metadata(&s.db).map(|m| m.len()).unwrap_or(0),
            }))
        })
        .unwrap_or(std::ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::ItemKey;

    fn song(id: &str) -> Song {
        Song {
            id: id.into(),
            title: id.into(),
            ..Song::default()
        }
    }

    /// Library > All: a titled list per shelf the iPhone has a page for, in the core's order, each its head
    /// and a More row that names the section's page; the songs shown play from one kept list.
    /// A tap on a song of one of Home's shelves plays that shelf, as its page, not all of Home's songs.
    #[test]
    fn a_shelf_among_others_plays_alone() {
        let _abi = lock(&ABI_IN_USE);
        let shelf = |id: &str| PageOrigin::new(OriginKind::Shelf, id);
        let songs = ["a", "b", "c", "d"].map(song).to_vec();
        let part = |to, id, cards| Part { to, origin: shelf(id), cards };
        let list = keep(List { id: 0, token: 74, songs, origin: None, editable: None, kept: None, order: None, parts: vec![part(1, "one", None), part(3, "two", Some(json!("under")))] });
        let part = |at: usize| list_part(list, at).map(|(songs, at, origin)| (songs.into_iter().map(|s| s.id).collect::<String>(), at, origin));
        assert_eq!(part(2), Some(("bc".into(), 1, Some(shelf("two")))));
        assert_eq!(part(0), Some(("a".into(), 0, Some(shelf("one")))));
        assert_eq!(part(3), Some(("abcd".into(), 3, None)), "a row in no shelf");
        assert_eq!([0, 1, 2, 3].map(|at| list_part_cards(list, at)), [None, Some(json!("under")), Some(json!("under")), None]);
    }

    #[test]
    fn a_folder_is_asked_for_in_an_order_and_its_way() {
        assert_eq!(folder_order(""), (FolderSort::Original, false));
        assert_eq!(folder_order("ALBUM turned"), (FolderSort::Album, true));
        assert_eq!(folder_order("name turned"), (FolderSort::Original, true), "folders alone turn too");
    }

    #[test]
    fn all_lists_each_shelfs_head_then_its_section() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let album = Album { id: "a".into(), name: "Zulu".into(), source: Some("away".into()), ..Default::default() };
        let playlist = Playlist { id: "p".into(), mixed: true, name: "Mix".into(), ..Default::default() };
        let songs: Vec<Song> = (0..8).map(|i| song(&format!("s{i}"))).collect();
        let shelf = |section, items| LibraryShelf { section, items, covers: Vec::new() };
        let page = library_page(77, &[
            shelf(LibrarySection::Playlists, LibraryShelfItems::Playlists { v: vec![playlist] }),
            shelf(LibrarySection::Albums, LibraryShelfItems::Albums { v: vec![album] }),
            shelf(LibrarySection::Songs, LibraryShelfItems::Songs { v: songs }),
            shelf(LibrarySection::Decades, LibraryShelfItems::Decades { v: vec![nori_core::browse::Decade { start: 1990, song_count: 3 }] }),
            shelf(LibrarySection::Genres, LibraryShelfItems::Genres { v: vec![nori_core::browse::GenreTile { name: "Jazz".into(), song_count: 2, cover_art: None }] }),
        ]);
        let sections = page["sections"].as_array().unwrap();
        let heads: Vec<_> = sections.iter().map(|s| (s["key"].as_str().unwrap(), s["page"].as_i64().unwrap() as i32, s["grid"].as_bool().unwrap())).collect();
        let mut want = vec![("playlists", PAGE_PLAYLISTS, false), ("albums", PAGE_ALBUMS, false), ("songs", PAGE_SONGS, false), ("genres", PAGE_GENRES, false)];
        let kinds = |at: usize| sections[at]["items"].as_array().unwrap().iter().map(|r| r["k"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let items = |at: usize| sections[at]["items"].as_array().unwrap().clone();
        assert_eq!(ItemRef::taken(items(1)[0]["ref"].as_str().unwrap()).source.as_deref(), Some("away"));
        assert!(ItemRef::taken(items(0)[0]["ref"].as_str().unwrap()).mixed);
        assert_eq!(items(2)[4]["i"], 4);
        let kept = list_songs(page["list"].as_u64().unwrap()).unwrap().0;
        want.insert(3, ("decades", PAGE_DECADES, false));
        assert_eq!((heads, kinds(0), items(2).len(), kept.len()), (want, vec!["playlist".to_string()], 8, 8), "each shelf whole");
    }

    #[test]
    fn all_remembers_direction_apart_from_playlists() {
        let mut prefs = HashMap::new();
        assert_eq!(library_order(prefs.clone()), (LibrarySort::Favorite, false), "the favorites first until another order is picked");
        let all = ["favorite", "recent", "frequent", "name", "random"];
        for (name, sort, reversed, ways) in [
            ("recent", LibrarySort::Recent, false, [-1, -1, -1, 1, 0]),
            ("recent", LibrarySort::Recent, true, [-1, 1, -1, 1, 0]),
            ("name", LibrarySort::ByName, false, [-1, -1, -1, 1, 0]),
            ("name", LibrarySort::ByName, true, [-1, -1, -1, -1, 0]),
            ("random", LibrarySort::Random, false, [-1, -1, -1, 1, 0]),
            ("random", LibrarySort::Random, false, [-1, -1, -1, 1, 0]),
        ] {
            keep_order(&mut prefs, PAGE_LIBRARY, name.into(), true).unwrap();
            assert_eq!(library_order(prefs.clone()), (sort, reversed));
            assert_eq!(library_orders(prefs.clone()), json!({ "now": name, "all": all, "ways": ways }));
        }
        keep_order(&mut prefs, PAGE_PLAYLISTS, "name".into(), true).unwrap();
        assert_eq!(library_order(prefs), (LibrarySort::Random, false));
    }

    /// Android's lists each turn around when the order they are in is picked again, and keep it.
    #[test]
    fn an_order_picked_again_turns_its_list_around() {
        for (kind, first, other, way) in [(PAGE_ARTISTS, "name", "recent", 1), (PAGE_PLAYLISTS, "name", "recent", 1), (PAGE_GENRES, "songs", "name", -1)] {
            let mut prefs = HashMap::new();
            let shown = |prefs: &HashMap<String, String>| {
                let (now, all) = list_orders(prefs, kind).unwrap();
                let index = all.iter().position(|(name, _)| *name == now).unwrap();
                let orders = orders_json(&now, turned(prefs, kind), &all);
                (now, orders["ways"][index].as_i64().unwrap())
            };
            assert_eq!(shown(&prefs), (first.into(), way), "{kind}");
            keep_order(&mut prefs, kind, first.into(), true).unwrap();
            assert!(turned(&prefs, kind), "{kind}");
            assert_eq!(shown(&prefs), (first.into(), -way), "{kind}: the way shown turns too");
            keep_order(&mut prefs, kind, other.into(), true).unwrap();
            assert!(!turned(&prefs, kind), "{kind}: another order starts its own way");
            assert_eq!(shown(&prefs), (other.into(), -way), "{kind}");
        }
        assert!(keep_order(&mut HashMap::new(), PAGE_GENRES, "bogus".into(), true).is_none());
    }

    #[test]
    fn the_setup_covers_come_decoded_and_one_past_them_comes_empty() {
        use std::sync::mpsc::{channel, Sender};
        let _turn = lock(&ABI_IN_USE);
        /// A picture handed: its token, width, height and bytes.
        type Handed = (u64, u32, u32, usize);
        static GOT: Mutex<Option<Sender<Handed>>> = Mutex::new(None);
        unsafe extern "C" fn got(token: u64, w: u32, h: u32, _: *const u8, len: usize, owner: *mut std::ffi::c_void, _: bool) {
            if let Some(sent) = &*lock(&GOT) {
                let _ = sent.send((token, w, h, len));
            }
            unsafe { nori_ios_cover_release(owner) };
        }
        let (sent, came) = channel();
        *lock(&GOT) = Some(sent);
        let hook = *lock(&COVER_HOOK);
        *lock(&COVER_HOOK) = Some(got);
        nori_ios_setup_cover(1, 0, 8);
        nori_ios_setup_cover(2, nori_ios_setup_covers(), 8);
        let mut got: Vec<_> = (0..2).filter_map(|_| came.recv_timeout(nori_testdir::STUCK).ok()).collect();
        *lock(&COVER_HOOK) = hook;
        got.sort();
        assert_eq!(got, [(1, 8, 8, 8 * 8 * 4), (2, 0, 0, 0)]);
    }

    #[test]
    fn a_handed_picture_lives_until_the_app_lets_go() {
        let _turn = lock(&ABI_IN_USE);
        static HELD: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        unsafe extern "C" fn keep(_: u64, _: u32, _: u32, _: *const u8, _: usize, owner: *mut std::ffi::c_void, _: bool) {
            lock(&HELD).push(owner as usize);
        }
        let hook = *lock(&COVER_HOOK);
        *lock(&COVER_HOOK) = Some(keep);
        let image = Arc::new(vec![1u8; 4]);
        hand(9, 1, 1, image.clone(), |v| v.as_slice(), false);
        *lock(&COVER_HOOK) = hook;
        assert_eq!(Arc::strong_count(&image), 2, "held while the app has it");
        let owner = lock(&HELD).pop().unwrap();
        unsafe { nori_ios_cover_release(owner as *mut std::ffi::c_void) };
        assert_eq!(Arc::strong_count(&image), 1);
    }

    #[test]
    fn play_pauses_only_the_queue_its_own_page_started() {
        let album = PageOrigin::new(OriginKind::Album, "a1");
        let other = PageOrigin::new(OriginKind::Album, "a2");
        let pausing = |bits: i32| bits & 4 != 0;
        let play_press = |bits: i32| (bits >> 6) & 3;
        let here = hero(Some(&album), &album, true, false);
        assert!(pausing(here));
        assert_eq!(play_press(here), nori_core::pages::HeroPress::Toggle as i32);
        let away = hero(Some(&other), &album, true, false);
        assert!(!pausing(away), "another page's queue playing");
        assert_eq!(play_press(away), nori_core::pages::HeroPress::Start as i32);
        assert!(!pausing(hero(Some(&album), &album, false, false)), "paused: Play again");
        assert!(pausing(hero(Some(&album), &album, false, true)), "waiting for bytes still pauses");
        let downloaded = page_origin(PAGE_DOWNLOADED_ALBUM, "a").unwrap();
        assert!(pausing(hero(Some(&downloaded), &downloaded, true, false)));
        assert!(!pausing(hero(Some(&album), &downloaded, true, false)));
        assert_eq!(page_origin(PAGE_GENRE, "g"), Some(PageOrigin::new(OriginKind::Genre, "g")));
        assert_eq!(page_origin(PAGE_HISTORY, ""), None);
    }

    #[test]
    fn the_stats_open_on_this_devices_year_and_read_the_choice_asked() {
        use nori_core::browse::{StatsPeriod, StatsSource};
        assert_eq!(stats_asked(""), (StatsPeriod::Year, StatsSource::Device, false));
        assert_eq!(stats_asked("AllTime\nServerAccount\n1"), (StatsPeriod::AllTime, StatsSource::ServerAccount, true));
        assert_eq!(stats_asked("Week\nDevice\n0"), (StatsPeriod::Week, StatsSource::Device, false));
    }

    #[test]
    fn the_queue_runs_in_play_order_split_at_the_song_playing() {
        let songs = ["a", "b", "c", "d"].map(|id| std::sync::Arc::new(song(id)));
        let rows = QueueRows { order: vec![2, 0, 3, 1], reorderable: false, kept: vec![0], now: 1, from: None, next_songs: 0, next_seconds: 0, listable: 0 };
        let v = queue_sections(&songs, &rows, 0, true, 0);
        let ids = |s: usize| -> Vec<String> {
            v["sections"][s]["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!((ids(0), ids(1), ids(2)), (vec!["c".to_string()], vec!["a".to_string()], vec!["d".to_string(), "b".to_string()]));
        assert_eq!(v["sections"][2]["items"][0]["i"], 3, "a row keeps its place in the list");
        let none = QueueRows { now: -1, ..rows };
        let v = queue_sections(&songs, &none, 0, true, -1);
        assert_eq!(v["sections"][2]["items"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn a_list_is_kept_by_its_handle_and_old_ones_fall_off() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let kept: Vec<u64> = (0..(KEPT_LISTS as u64 + 2)).map(|t| keep_list(1000 + t, vec![song(&t.to_string())], None)).collect();
        assert!(list_songs(kept[0]).is_none());
        assert_eq!(list_songs(kept[KEPT_LISTS + 1]).unwrap().0[0].id, (KEPT_LISTS + 1).to_string());
    }

    /// A page's second answer (the server's after the stored copy) while the app still shows the first:
    /// a tap on the first's rows still finds the first's songs; an answer after that lets the first go.
    #[test]
    fn a_tap_finds_the_song_of_the_answer_shown() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let first = keep_list(95, vec![song("a"), song("b")], None);
        let second = keep_list(95, vec![song("new"), song("a"), song("b")], None);
        assert_eq!(list_song(first, 1).map(|s| s.id).as_deref(), Some("b"));
        assert_eq!(list_song(second, 1).map(|s| s.id).as_deref(), Some("a"));
        keep_list(95, vec![], None);
        assert!(list_songs(first).is_none() && list_songs(second).is_some());
    }

    /// A list read a page at a time outlasts the lists kept after it: its next page goes on from the rows
    /// the app shows, not from none.
    #[test]
    fn a_paged_list_outlasts_newer_lists() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        crate::paging::first(700, crate::paging::From::Offset(0));
        let paged = keep_list(700, vec![song("a")], None);
        let others: Vec<u64> = (0..KEPT_LISTS as u64 + 2).map(|t| keep_list(2000 + t, vec![song("other")], None)).collect();
        assert_eq!(extend_list(700, &[song("b")]), Some(1), "the next page goes on after the first");
        assert_eq!(list_songs(paged).map(|(s, _)| s.into_iter().map(|s| s.id).collect::<Vec<_>>()), Some(vec!["a".into(), "b".into()]));
        assert!(list_songs(others[0]).is_none(), "the others still fall off");
    }

    #[test]
    fn a_page_extends_its_kept_list_in_place() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let a = keep_list(90, vec![song("a"), song("b")], None);
        let other = keep_list(91, vec![song("other")], None);
        assert_eq!(extend_list(90, &[song("c")]), Some(2));
        assert_eq!(list_song(a, 2).map(|s| s.id), Some("c".into()));
        assert_eq!(list_song(a, 3), None);
        assert_eq!(extend_list(92, &[song("c")]), None, "a list not kept is not made");
        for t in 0..(KEPT_LISTS as u64 - 1) {
            keep_list(2000 + t, vec![], None);
        }
        assert!(list_songs(a).is_some(), "an extended list is the newest");
        assert!(list_songs(other).is_none());
    }

    #[test]
    fn shared_playlist_keeps_the_owner_separate_from_the_note() {
        let mut row = Playlist { owner: Some("Alice".into()), ..Default::default() };
        let empty = shared_playlist_json(&row);
        assert_eq!(empty["playlistOwner"], "Alice");
        assert!(empty.get("s").is_none());
        row.comment = Some("Morning songs".into());
        let described = shared_playlist_json(&row);
        assert_eq!(described["playlistOwner"], "Alice");
        assert_eq!(described["s"], "Morning songs");
    }

    /// An item of another source, or a playlist of nori's own, crosses to the app as a ref that comes
    /// back whole; one of the profile's own source as its bare id, as before.
    #[test]
    fn an_item_crosses_with_where_it_is_kept() {
        let theirs = Album { id: "al".into(), source: Some("yt".into()), ..Album::default() };
        let sent = album_json(&theirs)["ref"].as_str().unwrap().to_string();
        assert_eq!(ItemRef::taken(&sent), ItemRef { id: "al".into(), source: Some("yt".into()), mixed: false });
        let mine = Playlist { id: "3".into(), mixed: true, ..Playlist::default() };
        assert_eq!(ItemRef::taken(playlist_json(&mine)["ref"].as_str().unwrap()).at(), nori_core::sources::PlaylistAt::Device);
        assert_eq!(album_json(&Album { id: "al".into(), ..Album::default() })["ref"], "al", "the profile's own: its id");
        assert_eq!(ItemRef::taken("al"), ItemRef { id: "al".into(), ..ItemRef::default() });
    }

    #[test]
    fn only_an_own_playlists_rows_move_and_go() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let origin = Some(PageOrigin::new(OriginKind::Playlist, "p1"));
        let own = keep(List { id: 0, token: 70, songs: vec![song("a"), song("b")], origin: origin.clone(), editable: Some(Playlist { id: "p".into(), ..Playlist::default() }), kept: None, order: None, parts: Vec::new() });
        let theirs = keep(List { id: 0, token: 71, songs: vec![song("a"), song("b")], origin, editable: None, kept: None, order: None, parts: Vec::new() });
        assert_eq!(list_edits(own, 0), [PlaylistEdit::MoveDown, PlaylistEdit::Remove]);
        let change = nori_host::session::PlaylistChange::Edit { songs: vec!["a".into(), "b".into()], index: 0, edit: PlaylistEdit::MoveDown };
        assert_eq!(list_edit(own, 0, PlaylistEdit::MoveDown), Some((Playlist { id: "p".into(), ..Playlist::default() }, change)));
        assert_eq!(list_edits(theirs, 0), []);
        assert_eq!(list_edit(theirs, 0, PlaylistEdit::Remove), None, "another's playlist changes nothing");
    }

    /// A sorted playlist shows and plays its songs as sorted, but a change names the playlist's own row and
    /// list, and only removes: a move would shift a row somewhere other than where it is seen.
    #[test]
    fn a_sorted_playlists_rows_change_its_own_rows() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let named = |id: &str, title: &str| Song { title: title.into(), ..song(id) };
        let own = vec![named("a", "Cello"), named("b", "Alto"), named("c", "Bass")];
        let playlist = Playlist { id: "p".into(), ..Playlist::default() };
        let mut prefs = HashMap::new();
        assert_eq!(keep_playlist_order(&mut prefs, playlist.clone(), PlaylistSongSort::Title), PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: false });

        let (shown, order, sorts) = in_kept_order(&own, &playlist, prefs.clone());
        let ids = |songs: &[Song]| songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&shown), ["b", "c", "a"], "A to Z by title");
        assert_eq!((&sorts["now"], &sorts["ways"][1]), (&json!("title"), &json!(1)));
        assert_eq!(filling_playlist(&order, -1), None, "a complete list needs no fetch");
        let list = keep(List { id: 0, token: 72, songs: shown, origin: None, editable: Some(playlist.clone()), kept: Some("p".into()), order: Some(order), parts: Vec::new() });
        assert_eq!(ids(&list_songs(list).unwrap().0), ["b", "c", "a"], "Play and a tap take the songs as shown");
        let other = Playlist { source: Some("other".into()), ..playlist.clone() };
        let reversed = keep_playlist_order(&mut prefs, other.clone(), PlaylistSongSort::Custom);
        let (_, mut order, _) = in_kept_order(&own[..2], &other, prefs.clone());
        order.filling = true;
        assert!(reversed.reversed);
        assert_eq!(filling_playlist(&order, 0), None, "a single row needs no fetch");
        assert_eq!(filling_playlist(&order, -1), Some(Fetch::SortedPlaylist("p".into(), nori_host::PlaylistAt::Source { source: Some("other".into()) }, reversed)));
        assert_eq!(list_edits(list, 0), [PlaylistEdit::Remove]);
        assert!(list_move(list, 2, 0).is_none());
        let change = nori_host::session::PlaylistChange::Edit { songs: vec!["a".into(), "b".into(), "c".into()], index: 1, edit: PlaylistEdit::Remove };
        assert_eq!(list_edit(list, 0, PlaylistEdit::Remove), Some((playlist.clone(), change)), "Alto is the playlist's second row");
        let kept = lock(&LISTS).iter().find(|l| l.id == list).map(List::own_songs).unwrap();
        assert_eq!(ids(&kept), ["a", "b", "c"], "kept downloaded in its own order");

        assert!(keep_playlist_order(&mut prefs, playlist.clone(), PlaylistSongSort::Title).reversed, "picked again, it turns around");
        let (shown, _, sorts) = in_kept_order(&own, &playlist, prefs.clone());
        assert_eq!((ids(&shown), &sorts["ways"][1]), (vec!["a".to_string(), "c".into(), "b".into()], &json!(-1)));

        keep_playlist_order(&mut prefs, playlist.clone(), PlaylistSongSort::Custom);
        let (shown, order, _) = in_kept_order(&own, &playlist, prefs);
        assert_eq!(ids(&shown), ["a", "b", "c"]);
        let list = keep(List { id: 0, token: 73, songs: shown, origin: None, editable: Some(playlist), kept: None, order: Some(order), parts: Vec::new() });
        assert_eq!(list_edits(list, 1), [PlaylistEdit::MoveUp, PlaylistEdit::MoveDown, PlaylistEdit::Remove], "its own order moves again");
        assert!(matches!(list_move(list, 2, 0), Some((_, nori_host::session::PlaylistChange::Move { from: 2, to: 0, .. }))));
        assert!(list_move(list, 3, 0).is_none());
        assert!(list_move(list, 1, 1).is_none());
    }

    #[test]
    fn search_keeps_provider_playlists_under_the_library_switch() {
        let _turn = lock(&ABI_IN_USE);
        let playlists = (0..15).map(|i| Playlist { id: format!("pl-music-{i}"), ..Default::default() }).collect();
        let r = nori_core::SearchResult { playlists, ..Default::default() };
        let session = nori_core::search::Session { text: "mix".into(), answer: nori_core::search::Answer::Server(r), library_only: true, ..Default::default() };
        let v = found(77, &session.view());
        assert_eq!(v["kinds"], json!(["playlists"]));
        assert_eq!(v["counts"]["playlists"], 15, "includes the top result and rows past the preview");
        assert_eq!(v["libraryOffered"], true);
        assert_eq!(v["libraryOnly"], true);
        assert_eq!(v["sections"][0]["items"][0]["x"], true);
        assert_eq!(v["sections"][1]["more"], true);
        assert_eq!(v["sections"][1]["grid"], true);
        assert_eq!(v["sections"][1]["items"][0]["disabled"], true);
    }

    #[test]
    fn a_search_answer_keeps_its_songs_for_a_tap() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let r = nori_core::SearchResult {
            songs: vec![song("a"), song("b"), song("c")],
            ..nori_core::SearchResult::default()
        };
        let mut session = nori_core::search::Session { text: "x".into(), answer: nori_core::search::Answer::Preview(r), ..Default::default() };
        let v = found(77, &session.view());
        let list = v["list"].as_u64().expect("the answer names its list");
        session.answer = nori_core::search::Answer::Server(nori_core::SearchResult { songs: vec![song("d")], ..Default::default() });
        let whole = found(77, &session.view());
        assert_ne!(whole["list"], v["list"], "a tap on an early match keeps the list it was drawn from");
        assert_eq!((v["sections"][0]["key"].as_str(), v["sections"][1]["key"].as_str()), (Some("top"), Some("songs")));
        assert_eq!(v["sections"][1]["items"][1]["i"], 2, "a song's place in the kept list");
        let (kept, origin) = list_songs(list).unwrap();
        assert_eq!(kept.into_iter().map(|s| s.id).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(origin.map(|o| o.kind), Some(OriginKind::Search), "a tap plays the song alone");
    }

    fn group(plugin: &str, songs: &[&str]) -> nori_core::search::SearchGroup {
        let albums = vec![Album { id: format!("{plugin}-album"), ..Default::default() }];
        nori_core::search::SearchGroup { plugin: plugin.into(), title: format!("From {plugin}"), result: nori_core::SearchResult { songs: songs.iter().map(|id| song(id)).collect(), albums, ..Default::default() } }
    }

    /// Each plugin's group is under nori's own results, in its own order; the same song in several has a row in
    /// each, which plays that song.
    #[test]
    fn a_plugins_results_follow_the_searchs_own() {
        use nori_core::search::{Answer, SearchFallback, Session};
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let r = nori_core::SearchResult { songs: vec![song("a"), song("b")], ..Default::default() };
        let mut session = Session { text: "x".into(), answer: Answer::Server(r), ..Default::default() };
        session.add_group(group("one", &["b", "a"]));
        session.add_group(group("two", &["a"]));
        let v = found(77, &session.view());
        let groups: Vec<&Value> = v["sections"].as_array().unwrap().iter().filter(|s| s["key"] == "group").collect();
        assert_eq!(v["sections"][0]["key"], "top");
        assert_eq!(groups.iter().map(|s| s["title"].as_str()).collect::<Vec<_>>(), [Some("From one"), None, Some("From two"), None], "one heading each");
        assert_eq!(groups.iter().map(|s| s["id"].as_str().unwrap()).collect::<std::collections::HashSet<_>>().len(), 4);
        let list = v["list"].as_u64().unwrap();
        let played = |s: &Value| s["items"].as_array().unwrap().iter().map(|i| list_song(list, i["i"].as_u64().unwrap() as usize).unwrap().id).collect::<Vec<_>>();
        assert_eq!((played(groups[0]), played(groups[2])), (vec!["b".to_string(), "a".into()], vec!["a".to_string()]));
        assert_eq!(list_origin(list).map(|o| o.kind), Some(OriginKind::Search), "a tap plays the song alone");

        session.answer = Answer::Server(Default::default());
        let alone = found(77, &session.view());
        assert_eq!((alone["sections"][0]["title"].as_str(), alone["asking"].as_bool()), (Some("From one"), Some(false)), "only the plugins found something");
        session.answer = Answer::Failed { index: None, fallback: SearchFallback { reason: Some(json!({ "error": 3 }).to_string()) } };
        let failed = found(77, &session.view());
        assert_eq!((failed["fallback"]["error"].as_i64(), failed["sections"].as_array().map(Vec::len)), (Some(3), Some(4)), "what failed, over what they found");
    }

    /// A search a plugin is still at work for goes on showing on the page read since (a kind picked), and never
    /// under other words or in another profile.
    #[test]
    fn a_late_group_comes_to_the_searchs_newest_read() {
        use nori_core::search::{Answer, Session};
        static GOT: Mutex<Vec<(u64, Value)>> = Mutex::new(Vec::new());
        unsafe extern "C" fn page(token: u64, text: *const c_char) {
            lock(&GOT).push((token, serde_json::from_str(&c_text(text)).unwrap()));
        }
        let _turn = lock(&ABI_IN_USE);
        let hook = lock(&PAGE_HOOK).replace(page);
        let core = || nori_core::Core::new(String::new(), "s".into(), Default::default()).unwrap();
        let (open, closed) = (core(), core());
        let mut session = Session { text: "rain ".into(), answer: Answer::Server(Default::default()), ..Default::default() };
        let nothing = session.view();
        session.add_group(group("late", &["a"]));
        let late = session.view();
        let took = || std::mem::take(&mut *lock(&GOT)).into_iter().map(|(token, v)| (token, v["sections"].as_array().map_or(0, Vec::len))).collect::<Vec<_>>();

        searches(901, "rain", &open);
        search_opens(901, &nothing);
        searches(902, "rain", &open);
        search_came(Some(&open), &late);
        assert_eq!(took(), [(901, 0), (902, 2)]);
        search_opens(902, &nothing);
        assert_eq!(took(), [], "older than what came");
        search_came(Some(&closed), &late);
        searches(903, "snow", &open);
        search_came(Some(&open), &late);
        search_came(None, &late);
        assert_eq!(took(), []);
        *lock(&SEARCHING) = None;
        *lock(&PAGE_HOOK) = hook;
    }

    /// A plugin's shelf is titled once, its songs and then the rest under them, and shelves of one title stay apart.
    #[test]
    fn homes_feed_shelves_show_every_kind_and_stay_apart() {
        let _turn = lock(&ABI_IN_USE);
        let shelf = |plugin: Option<&str>| nori_core::FeedShelf {
            title: "For you".into(), plugin: plugin.map(String::from), songs: vec![song("a")],
            albums: vec![Album { id: "al".into(), ..Default::default() }],
            artists: vec![Artist { id: "ar".into(), name: "Fay".into(), ..Default::default() }], ..Default::default()
        };
        let feed = vec![shelf(None), shelf(Some("p")), shelf(Some("p"))];
        let places = (0..3).map(|at| HomePlace::Feed { at }).collect();
        let v = home_page(78, &[], &[], &nori_host::pages::HomeShelves { feed, places, ..Default::default() });
        let sections = &v["sections"].as_array().unwrap()[1..];
        let kinds = |s: &Value| s["items"].as_array().unwrap().iter().map(|i| i["k"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(sections.iter().map(kinds).collect::<Vec<_>>(), ["song", "album artist"].repeat(3));
        assert_eq!(sections.iter().map(|s| s["title"].as_str()).collect::<Vec<_>>(), [Some("For you"), None].repeat(3));
        assert_eq!(sections.iter().map(|s| s["id"].as_str().unwrap()).collect::<std::collections::HashSet<_>>().len(), 6);
    }

    #[test]
    fn an_artists_songs_follow_its_albums_and_play_as_the_artist() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let artist = Artist { id: "yt-UC1".into(), ..Artist::default() };
        let v = artist_page(78, &nori_core::ArtistDetail::new(artist.clone(), vec![], vec![song("v1"), song("v2")]), None, &[]);
        assert_eq!((v["head"]["n"].as_u64(), v["head"]["ns"].as_u64()), (Some(0), Some(2)));
        assert_eq!(v["sections"][0]["key"], "songs");
        assert_eq!(v["sections"][0]["items"][1]["i"], 1);
        let (kept, origin) = list_songs(v["list"].as_u64().unwrap()).unwrap();
        assert_eq!((kept.len(), origin), (2, Some(PageOrigin::new(ARTIST_SONGS, "yt-UC1"))));
        let server = artist_page(79, &nori_core::ArtistDetail::new(artist.clone(), vec![], vec![]), None, &[]);
        assert_eq!(server["sections"].as_array().map(Vec::len), Some(0), "no songs, no section");
        let known = Song { album: "Homework".into(), year: 1997, ..song("t1") };
        let top = artist_page(80, &nori_core::ArtistDetail::new(artist, vec![], vec![]), None, &[known]);
        assert_eq!((&top["sections"][0]["key"], &top["sections"][0]["items"][0]["line"]), (&json!("topSongs"), &json!("Homework · 1997")));
    }

    /// A genre's page goes down to its artists, A to Z, and its albums, read from the offline index with the
    /// genre locked in as the Library's lists read theirs (an album of the genre by one of its songs too), over
    /// all its songs, which Play plays from the genre; its picture is its tile's mosaic. Without an
    /// index, its songs alone under the genre's cover.
    #[test]
    fn a_genres_page_offers_its_artists_and_albums_over_its_songs() {
        let _turn = lock(&ABI_IN_USE);
        forget_lists();
        let dir = nori_testdir::TempDir::new("ios-genre");
        let path = dir.path().join("nori.db").to_string_lossy().into_owned();
        let core = nori_core::Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let s = |id: &str, artist: &str, album: &str, genre: &str| {
            Song {
                id: id.into(),
                title: format!("Song {id}"),
                artist: artist.into(),
                artist_id: Some(format!("ar-{artist}")),
                album: album.into(),
                album_id: Some(format!("al-{album}")),
                cover_art: Some(format!("cv-{album}")),
                genre: Some(genre.into()),
                ..Song::default()
            }
            .dressed()
        };
        let songs = vec![s("1", "Zoot", "Zed", "Jazz"), s("2", "Bird", "Bebop", "Jazz"), s("3", "Bird", "Bebop", "Jazz"), s("4", "Band", "Loud", "Rock")];
        let album = |name: &str, artist: &str, genre: &str| Album {
            id: format!("al-{name}"),
            name: name.into(),
            artist: artist.into(),
            artist_id: Some(format!("ar-{artist}")),
            genre: Some(genre.into()),
            cover_art: Some(format!("cv-{name}")),
            ..Album::default()
        };
        let artist = |name: &str| Artist { id: format!("ar-{name}"), name: name.into(), ..Artist::default() };
        let mut c = nori_core::db::open(&path, "t").unwrap();
        // Bebop is tagged Rock, but its songs are Jazz.
        nori_core::db::index(&mut c, &[artist("Zoot"), artist("Bird"), artist("Band")], &[album("Zed", "Zoot", "Jazz"), album("Bebop", "Bird", "Rock"), album("Loud", "Band", "Rock")], &songs).unwrap();
        drop(c);

        let order = AlbumOrder { sort: AlbumSort::ByName, reversed: false };
        let shelves = genre_shelves(&core, "Jazz", order).unwrap();
        let v = genre_page(90, "Jazz", songs[..3].to_vec(), shelves, None, PageOrigin::new(OriginKind::Genre, "Jazz"));
        let keys: Vec<&str> = v["sections"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap()).collect();
        assert_eq!(keys, ["artists", "albums", "songs"]);
        let ids = |at: usize| v["sections"][at]["items"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(0), ["ar-Bird", "ar-Zoot"], "A to Z");
        assert_eq!(v["sections"][0]["grid"], json!(true), "a shelf of round cards, its arrow a grid of them");
        assert_eq!(ids(1), ["al-Bebop", "al-Zed"], "the index's, in the albums order");
        assert_eq!(v["sections"][2]["items"].as_array().map(Vec::len), Some(3));
        assert_eq!((&v["head"]["c"], &v["head"]["covers"]), (&json!("cv-Bebop"), &json!(["cv-Bebop", "cv-Zed"])), "the album with the most songs first");
        let (kept, origin) = list_songs(v["list"].as_u64().unwrap()).unwrap();
        assert_eq!((kept.len(), origin), (3, Some(PageOrigin::new(OriginKind::Genre, "Jazz"))));
        let turned = genre_shelves(&core, "Jazz", AlbumOrder { reversed: true, ..order }).unwrap().unwrap();
        assert_eq!(turned.albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Zed", "Bebop"], "the Library's order, turned");

        let v = genre_page(91, "Jazz", songs[..3].to_vec(), None, Some("cv-genre".into()), PageOrigin::new(OriginKind::Genre, "Jazz"));
        let keys: Vec<&str> = v["sections"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap()).collect();
        assert_eq!((keys, &v["head"]["c"]), (vec!["songs"], &json!("cv-genre")), "without an index: the songs alone");

        // Its Filter leaves some of the genre's own, and the songs it leaves play from a list of theirs.
        let left = |albums, find: &str| {
            let filter = nori_core::browse::LibraryFilter { find: find.into(), genre: Some("Rock".into()), ..Default::default() };
            scope_left(&core, nori_core::browse::genre_scope("Jazz".into()), albums, Narrowed { favorites: false, filter }, PageOrigin::new(OriginKind::Genre, "Jazz")).unwrap()
        };
        let songs = left(false, "Song 2");
        assert_eq!(songs["sections"][0]["items"].as_array().map(|i| (i.len(), i[0]["id"].clone())), Some((1, json!("2"))), "the page's genre holds: {songs}");
        assert_eq!(list_songs(songs["list"].as_u64().unwrap()).map(|(kept, from)| (kept.len(), from)), Some((1, Some(PageOrigin::new(OriginKind::Genre, "Jazz")))));
        assert_eq!(left(true, "")["sections"][0]["items"].as_array().map(Vec::len), Some(2));
    }

    /// An artist page's about part: the biography and the pages to read on over its releases, the similar
    /// artists after them.
    #[test]
    fn an_artists_about_part_frames_its_releases() {
        let _turn = lock(&ABI_IN_USE);
        let about = nori_core::pages::ArtistAbout {
            biography: Some("Mira Vale writes slow records.".into()),
            last_fm: None,
            musicbrainz: Some("https://musicbrainz.org/artist/mb".into()),
            similar: vec![Artist { id: "ar2".into(), name: "Ferry Songs".into(), ..Artist::default() }],
        };
        let albums = vec![Album { id: "a".into(), ..Album::default() }];
        let v = artist_page(81, &nori_core::ArtistDetail::new(Artist { id: "ar".into(), ..Artist::default() }, albums, vec![]), Some(&about), &[]);
        let keys: Vec<&str> = v["sections"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap()).collect();
        assert_eq!(keys, ["about", "release", "similar"]);
        let items = &v["sections"][0]["items"];
        assert_eq!((items[0]["k"].as_str(), items[0]["t"].as_str()), (Some("bio"), Some("Mira Vale writes slow records.")));
        assert_eq!((items[1]["k"].as_str(), items[1]["id"].as_str(), items[1]["t"].as_str()), (Some("link"), Some("https://musicbrainz.org/artist/mb"), Some("musicBrainz")));
        assert_eq!(v["sections"][2]["items"][0]["id"], "ar2");
    }

    #[test]
    fn an_artists_releases_stand_on_a_shelf_per_kind() {
        let _turn = lock(&ABI_IN_USE);
        let album = |id: &str, year: u32, kinds: &[&str], songs: u32| Album {
            id: id.into(),
            year,
            release_types: kinds.iter().map(|k| k.to_string()).collect(),
            song_count: songs,
            ..Album::default()
        };
        let albums = vec![album("a", 2001, &[], 10), album("s", 2003, &["Single"], 1), album("b", 2005, &[], 12)];
        let v = artist_page(80, &nori_core::ArtistDetail::new(Artist { id: "ar".into(), ..Artist::default() }, albums, vec![]), None, &[]);
        let shelf = |n: usize| {
            let s = &v["sections"][n];
            let ids: Vec<&str> = s["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
            (s["kind"].as_u64().unwrap(), ids)
        };
        let single = nori_core::pages::ReleaseKind::Single as u64;
        assert_eq!((shelf(0), shelf(1)), ((0, vec!["b", "a"]), (single, vec!["s"])), "albums newest first, then the singles");
        assert_eq!(v["head"]["albumSongs"], 23);
    }

    #[test]
    fn albums_by_artist_stand_on_a_shelf_per_artist() {
        let album = |id: &str, artist: &str| Album { id: id.into(), artist: artist.into(), artist_id: Some(artist.to_lowercase()), ..Album::default() };
        let shelves = artist_shelves(&[album("1", "Air"), album("2", "Air"), album("3", "Beck")]);
        let row = |s: &Value| (s["title"].as_str().unwrap().to_string(), s["artistId"].as_str().unwrap().to_string(), s["items"].as_array().unwrap().len());
        assert_eq!(shelves.iter().map(row).collect::<Vec<_>>(), [("Air".into(), "air".into(), 2), ("Beck".into(), "beck".into(), 1)]);
    }

    #[test]
    fn a_pages_head_offers_its_glyphs_with_what_each_takes() {
        let lines = head_actions(PageKind::Album, 8, 3, 0, true, false, true);
        assert_eq!(lines, [json!({ "a": 0, "act": 1, "n": 3 }), json!({ "a": 2 }), json!({ "a": 7 })]);
        let stopping = head_actions(PageKind::Album, 8, 3, 2, true, false, false);
        assert_eq!(stopping, [json!({ "a": 0, "act": 3, "n": 2 }), json!({ "a": 2 })]);
        let mix = head_actions(PageKind::Mix { refreshable: true }, 4, 0, 0, true, false, false);
        assert_eq!(mix, [json!({ "a": 3 }), json!({ "a": 0, "act": 2, "n": 4 }), json!({ "a": 2 })]);
        assert_eq!(head_actions(PageKind::Artist, 0, 0, 0, false, false, false), [json!({ "a": 2 })]);
        assert_eq!(head_actions(PageKind::Artist, 3, 3, 0, false, true, false), [json!({ "a": 2 }), json!({ "a": 5 })]);
    }

    #[test]
    fn a_page_shares_an_album_or_a_playlist_kept_in_one_place() {
        let it = |mixed| ItemRef { id: "p".into(), source: None, mixed };
        assert_eq!(page_shared(PAGE_ALBUM, &it(false)), Some(ShareKind::Album));
        assert_eq!(page_shared(PAGE_DOWNLOADED_PLAYLIST, &it(false)), Some(ShareKind::Playlist));
        assert_eq!(page_shared(PAGE_PLAYLIST, &it(true)), None);
        assert_eq!(page_shared(PAGE_ARTIST, &it(false)), None);
    }

    #[test]
    fn every_home_row_has_a_shelf_key_that_opens_it_again() {
        // Say.swift names each shelf by its lower camel case key.
        for &row in HomeRow::every() {
            let mut key = format!("{row:?}");
            key[..1].make_ascii_lowercase();
            assert_eq!(shelf_key(row), key);
            assert_eq!(shelf_row(&key), Some(row));
        }
        assert_eq!(shelf_row("mixes"), None);
    }

    #[test]
    fn a_mix_tile_names_its_mix_by_code_and_leads_with_its_first_cover() {
        let t = MixTile {
            id: "discover".into(),
            name: nori_core::mixes::board::MixName::Discover,
            covers: vec!["a".into(), "b".into()],
            favourites: false,
        };
        let v = mix_json(&t);
        assert_eq!(v["n"], 2);
        assert_eq!(v["c"], "a");
        let bare = mix_json(&MixTile { covers: vec![], ..t });
        assert_eq!(bare["c"], "");
    }

    #[test]
    fn the_work_card_says_the_bytes_then_the_work_after_them() {
        use nori_core::transfers::{Notice, NoticeKind, Processing, Progress};
        let n = Notice { kind: NoticeKind::OneNamed, position: 1, total: 1, current: "Blue".into(), permille: 420, eta_s: 30, ..Default::default() };
        let v = work_json(&Progress::Fetching(n));
        assert_eq!((v["stage"].as_str(), v["notice"].as_i64(), v["song"].as_str(), v["permille"].as_i64()), (Some("download"), Some(1), Some("Blue"), Some(420)));
        let w = work_json(&Progress::Processing { work: Processing { lyrics: 2, analysing: 1, beats: 0, eta_s: 9, permille: 500 }, after_fetching: true });
        assert_eq!((v["stages"].as_i64(), w["stages"].as_i64(), w["at"].as_i64(), w["lyrics"].as_i64()), (Some(1), Some(2), Some(1), Some(2)));
    }

    #[test]
    fn a_running_download_carries_its_progress_and_a_waiting_one_none() {
        let core = nori_core::Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.transfers().with(|t| {
            let slot = t.open(&ItemKey::own("a"), 0);
            t.note(slot, 1000, 450, 1_000);
        });
        let mut rows = songs_section("active", &[song("a"), song("b")], 0);
        with_progress(&core, &mut rows);
        assert_eq!(rows["items"][0]["pct"], 45);
        assert!(rows["items"][1].get("pct").is_none());
    }

    #[test]
    fn a_smart_row_names_a_builtin_by_code_and_a_saved_one_by_title() {
        let built = nori_core::SmartPlaylist {
            id: "default-most-played".into(),
            name: String::new(),
            json: "{}".into(),
            builtin: Some(nori_core::SmartBuiltin::MostPlayed),
        };
        let v = smart_json(&built);
        assert_eq!(v["k"], "smart");
        assert_eq!(v["n"], 0);
        assert_eq!(v["t"], "");
        let named = nori_core::SmartPlaylist {
            id: "mine".into(),
            name: "Late jazz".into(),
            json: "{}".into(),
            builtin: None,
        };
        let v = smart_json(&named);
        assert_eq!(v["t"], "Late jazz");
        assert!(v.get("n").is_none());
    }

    #[test]
    fn an_album_row_says_its_subtitle_when_read() {
        let a = Album {
            id: "1".into(),
            name: "Blue".into(),
            artist: "Joni".into(),
            subtitle: "Joni · 1971".into(),
            ..Album::default()
        };
        assert_eq!(album_json(&a)["s"], "Joni · 1971");
        let bare = Album {
            subtitle: String::new(),
            ..a
        };
        assert_eq!(album_json(&bare)["s"], "Joni");
    }

    #[test]
    fn music_folder_rows_show_switches_only_for_multiple_folders() {
        let folder = |id: &str, name: &str| nori_core::MusicFolder { id: id.into(), name: name.into() };
        assert!(music_folder_rows(vec![], vec![folder("1", "Music")]).is_empty());
        let rows = music_folder_rows(vec![], vec![folder("1", "Music"), folder("2", "Other")]);
        assert_eq!(rows, [json!({ "id": "1", "name": "Music", "on": true, "tapped": "2" }), json!({ "id": "2", "name": "Other", "on": true, "tapped": "1" })]);
        let one = music_folder_rows(vec!["2".into()], vec![folder("1", "Music"), folder("2", "Other")]);
        assert_eq!(one, [json!({ "id": "1", "name": "Music", "on": false, "tapped": "" }), json!({ "id": "2", "name": "Other", "on": true, "tapped": "2" })]);
    }
}
