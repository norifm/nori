//! The song menu (`menus::song_menu`), what its lines do, playlists and the sleep timer. A song is named
//! by the list token and index a page kept it under; the playing song is kept as a one-song list first
//! (`nori_ios_keep_now`). Doors that reach the network block: the app calls them off the main thread.

use nori_core::Keyed;
use std::ffi::{c_char, CString};

use nori_core::cache_policy::{Page, Read};
use nori_core::client::{NetResult, Starrable};
use nori_host::session::{PlaylistChange, PlaylistChanged};
use nori_core::menus::{offer_original, row_swipe, saved_mix_name, sleep_choices, song_menu, PlaylistEdit, RowSwipeAct, SongAction, SongDownload, SongMenuItem};
use nori_core::browse::ProfileRules;
use nori_core::share::{ShareKind, ShareLasts};
use nori_core::{PageOrigin, Song};
use serde_json::{json, Value};

use crate::pages::{action, keep_list, list_edit, list_edits, list_origin, list_song, owned, ItemRef};
use crate::session::{c_text, report, server, with_session, NOTE_SONGS_FAILED, REPORT_NOTE};

fn action_code(a: &SongAction) -> i32 {
    match a {
        SongAction::Favourite { .. } => 0,
        SongAction::PlayNext => 1,
        SongAction::AddToQueue => 2,
        SongAction::AddToPlaylist => 3,
        SongAction::RemoveDownload => 4,
        SongAction::StopDownload => 5,
        SongAction::Download => 6,
        SongAction::GoToAlbum { .. } => 7,
        SongAction::GoToArtist { .. } => 8,
        SongAction::AddToLibrary => 9,
        SongAction::SleepTimer => 10,
        SongAction::Radio => 11,
        SongAction::ExcludeFromMixes { .. } => 13,
        SongAction::Share => 14,
        SongAction::Details => 15,
        SongAction::Lyrics => 19,
        SongAction::PlayOriginal => 20,
    }
}

/// Menu line `m` of `song`'s menu; its album and artist links in the song's source ([`ItemRef::sent`]).
fn item_json(m: &SongMenuItem, song: &Song) -> Value {
    use nori_core::menus::SongMenuPlace as Place;
    let place = match m.place {
        Place::Title => 0,
        Place::Names => 1,
        Place::Glyphs => 2,
        Place::Line => 3,
    };
    let mut v = json!({ "a": action_code(&m.action), "place": place, "more": m.more, "enabled": m.enabled });
    match &m.action {
        SongAction::Favourite { on } | SongAction::ExcludeFromMixes { on } => v["on"] = json!(on),
        SongAction::GoToAlbum { id } => v["id"] = json!(ItemRef::sent(id, &song.source, false)),
        SongAction::GoToArtist { id, name, named } => {
            v["id"] = json!(ItemRef::sent(id, &song.source, false));
            v["name"] = json!(name);
            v["named"] = json!(named);
        }
        _ => {}
    }
    v
}

/// What the details sheet shows, as Android's `Say.trackInfo` reads it; empty and zero fields are the
/// client's to leave out.
fn details_json(s: &Song) -> Value {
    let artists: Vec<&str> = s.artists.iter().map(|a| a.name.as_str()).collect();
    let gain = s.replay_gain.as_ref();
    json!({
        "title": s.title, "artist": s.artist, "artists": artists, "album": s.album, "year": s.year,
        "track": s.track, "disc": s.disc_number, "seconds": s.duration, "genre": s.genre,
        "suffix": s.suffix, "type": s.content_type, "kbps": s.bit_rate, "hz": s.sampling_rate, "channels": s.channel_count,
        "quality": nori_core::numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate),
        "bits": s.bit_depth, "bytes": s.size, "bpm": s.bpm, "plays": s.play_count,
        "trackGain": gain.and_then(|g| g.track_gain), "albumGain": gain.and_then(|g| g.album_gain),
        "peak": gain.and_then(|g| g.track_peak), "played": s.played, "added": s.created, "path": s.path,
        "mbid": s.music_brainz_id, "comment": s.comment, "id": s.id,
    })
}

enum MenuFrom {
    Page(Option<PageOrigin>),
    Player { original: bool },
}

fn plays_here(s: &nori_host::session::Session) -> bool {
    !s.guest && s.elsewhere().is_none()
}

/// A page omits its own album or artist. Only the player can switch back to the original recording.
fn menu_json(song: &Song, starred: bool, excluded: bool, download: SongDownload, rules: &ProfileRules, from: MenuFrom) -> Value {
    let (player, original, page) = match from {
        MenuFrom::Page(page) => (false, false, page),
        MenuFrom::Player { original } => (true, original, None),
    };
    // Whether the words shown for the song playing can be timed.
    let lyrics = player && crate::pages::held_lyrics(&song.key()).is_some_and(|l| !l.lines.is_empty());
    let items = song_menu(song.clone(), starred, excluded, download, player, lyrics, rules.stars, rules.account, rules.shares, rules.playlists, rules.downloads, rules.radio, rules.asks, page);
    let items = if original { offer_original(items) } else { items };
    let items: Vec<Value> = items.iter()
        .map(|i| item_json(i, song))
        .collect();
    json!({ "items": items, "details": details_json(song) })
}

fn song_at(token: u64, index: i32) -> Option<Song> {
    list_song(token, usize::try_from(index).ok()?)
}

/// Plays a radio seeded by `song` in its source. The number of songs found, 0 with no profile
/// open, or -1 when the server could not be asked.
fn play_radio(song: Song) -> i32 {
    let Some(play) = with_session(|s| s.pending_play()) else { return 0 };
    match nori_core::transport::block_on(play.fetch(nori_host::Fetch::Radio(song.id, song.source), false)) {
        Ok(n) => i32::try_from(n).unwrap_or(i32::MAX),
        Err(error) => {
            let (code, detail) = crate::account::fail(error);
            report(REPORT_NOTE, NOTE_SONGS_FAILED, code, &detail.unwrap_or_default());
            -1
        }
    }
}

/// A reservation belongs to the session that accepted the edit, even if the user switches
/// profiles before the service answers. Swift sends it once on a worker.
pub enum PlaylistPress {
    Write(nori_host::session::Handle, std::sync::Arc<nori_core::sources::PlaylistWrite>),
    PictureError(i32),
}

fn prepare(playlist: nori_core::Playlist, change: PlaylistChange) -> *mut PlaylistPress {
    let Some(h) = with_session(|s| nori_host::session::Handle::clone(s)) else { return std::ptr::null_mut() };
    let write = h.client.clone().prepare_playlist_change(playlist, change);
    Box::into_raw(Box::new(PlaylistPress::Write(h, write)))
}

/// Whether reading the playlist now will show the pending change.
///
/// # Safety
/// `press` is a live playlist reservation from the doors below, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_preview(press: *const PlaylistPress) -> bool {
    nori_core::door::door(|| {
        // SAFETY: the caller keeps the reservation until nori_ios_playlist_send.
        matches!(unsafe { press.as_ref() }, Some(PlaylistPress::Write(_, write)) if write.preview())
    })
}

/// Sends the reserved edit. Blocks. False means the playlist refused the songs.
///
/// # Safety
/// `press` is NULL or a reservation from the doors below, consumed exactly once.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_send(press: *mut PlaylistPress, commit: bool) -> *mut c_char {
    nori_core::door::door(|| {
        if press.is_null() { return std::ptr::null_mut() }
        // SAFETY: the caller transfers the box created for this edit.
        let press = unsafe { Box::from_raw(press) };
        if !commit { return std::ptr::null_mut() }
        match *press {
            PlaylistPress::Write(h, write) => action(h.send_playlist_change(write).map(|answer| matches!(answer, PlaylistChanged::Done { .. }))),
            PlaylistPress::PictureError(code) => action(Ok(json!({ "picture": code }))),
        }
    })
}

fn made(name: &str, songs: Vec<Song>) -> Option<NetResult<()>> {
    with_session(|s| nori_host::session::Handle::clone(s)).map(|h| h.playlist_make(name.trim().to_string(), songs))
}

/// Keeps the playing song (here, or on the device this one mirrors) as a one-song list, for the doors
/// below; its handle, read for `token`. 0 when none plays.
#[no_mangle]
pub extern "C" fn nori_ios_keep_now(token: u64) -> u64 {
    nori_core::door::door(|| {
        with_session(|s| {
            let song = match s.elsewhere() {
                Some(e) => e.song()?.clone(),
                None => s.song_shown(s.core.session.song(&s.engine.status().id?)?),
            };
            Some(keep_list(token, vec![song], None))
        })
        .flatten()
        .unwrap_or(0)
    })
}

/// Song `index` of list `list`'s menu as JSON to free: `{items: [{a, place, more, on?, id?, name?, named?}],
/// details}`. `starred` as shown; `player`: opened from the player (adds the sleep timer).
#[no_mangle]
pub extern "C" fn nori_ios_song_menu(list: u64, index: i32, starred: i32, player: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(song) = song_at(list, index) else {
            return std::ptr::null_mut();
        };
        let page = if player != 0 { None } else { list_origin(list) };
        with_session(|s| {
            let song = s.song_shown(song);
            let excluded = s.core.mix_excluded_songs().is_ok_and(|keys| keys.contains(&song.key()));
            let from = if player != 0 {
                MenuFrom::Player { original: plays_here(s) && s.client.original_available(song.key()) }
            } else {
                MenuFrom::Page(page)
            };
            let mut menu = menu_json(&song, starred != 0, excluded, s.download_state(&song.key()), &s.rules(), from);
            if let Some(info) = s.client.recording_info(song.key()).filter(|_| plays_here(s)) {
                let details = &mut menu["details"];
                details["playingFrom"] = info.label.into();
                details["playingKind"] = info.kind.id().into();
                if let Some(reason) = info.fallback {
                    details["fallback"] = format!("{reason:?}").into();
                }
            }
            owned(&menu)
        })
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Does menu line `action` (its `a`) for song `index` of list `list`; `on` for the heart and leaving it out of mixes. Lines the
/// client draws itself (album, artist, playlist, sleep timer, share, details) do nothing here. Radio
/// blocks: the songs found, 0 when there is nothing to play (the list or the profile is gone), -1 when
/// the server could not be asked (a note says why). Otherwise 1 done. -1 when it failed.
#[no_mangle]
pub extern "C" fn nori_ios_song_act(list: u64, index: i32, action: i32, on: i32) -> i32 {
    nori_core::door::door_or(-1, || {
        let Some(song) = song_at(list, index) else { return 0 };
        if action == 11 {
            return play_radio(song);
        }
        with_session(|s| match action {
            0 => {
                s.star(song.source.clone(), Starrable::Song, song.id.clone(), on != 0);
                1
            }
            1 | 2 => {
                s.enqueue(vec![song.clone()], action == 1);
                1
            }
            4 => {
                s.downloads_remove(&[song.key()]);
                1
            }
            5 => {
                s.downloads_stop(&[song.key()]);
                1
            }
            6 => {
                s.download(vec![song.clone()]);
                1
            }
            9 => {
                s.star(song.source.clone(), Starrable::Song, song.id.clone(), true);
                1
            }
            13 => i32::from(s.core.mix_excluded_set(song.key(), on != 0).is_ok()),
            20 if plays_here(s) => {
                let Some(at) = s.client.play_original(song.key()) else { return 0 };
                s.jump(at as usize);
                1
            }
            _ => 0,
        })
        .unwrap_or(0)
    })
}

/// The share sheet's link to song `index` of list `list` ([`share`]), to free; NULL when it could not be
/// made. Blocks.
#[no_mangle]
pub extern "C" fn nori_ios_song_share(list: u64, index: i32, lasts: i32, downloads: i32, in_nori: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(song) = song_at(list, index) else {
            return std::ptr::null_mut();
        };
        share(song.source, ShareKind::Song, song.id, song.title, lasts, downloads, in_nori)
    })
}

/// The share sheet's link to `kind` `id` of `source` named `name` (`Client::share`): with `in_nori` (1)
/// one that opens in nori, else its server's public link, open for `lasts` (an index into
/// [`ShareLasts::ALL`]), `downloads` (1) letting whoever opens that download; to free, NULL when it could
/// not be made. Blocks.
pub(crate) fn share(source: Option<String>, kind: ShareKind, id: String, name: String, lasts: i32, downloads: i32, in_nori: i32) -> *mut c_char {
    let lasts = usize::try_from(lasts).ok().and_then(|i| ShareLasts::ALL.get(i).copied()).unwrap_or_default();
    let Some((client, _)) = server() else { return std::ptr::null_mut() };
    let set = nori_core::share::ShareSet { lasts, downloadable: downloads != 0, in_nori: in_nori != 0 };
    match nori_core::transport::block_on(client.share(source, kind, id, name, set)) {
        Ok(link) => CString::new(link).map_or(std::ptr::null_mut(), CString::into_raw),
        Err(e) => {
            *UNSHARED.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
            std::ptr::null_mut()
        }
    }
}

/// Why the last link could not be made.
static UNSHARED: std::sync::Mutex<Option<nori_core::transport::NetError>> = std::sync::Mutex::new(None);

/// Why the last link could not be made, as an action's `{error, detail}` to free; NULL when nothing is known. Told once.
#[no_mangle]
pub extern "C" fn nori_ios_unshared() -> *mut c_char {
    nori_core::door::door(|| match UNSHARED.lock().unwrap_or_else(|p| p.into_inner()).take() {
        Some(e) => action(Err::<Value, _>(e)),
        None => std::ptr::null_mut(),
    })
}

/// Whether the share sheet makes links that open in nori (1), as it was last left.
#[no_mangle]
pub extern "C" fn nori_ios_share_in_nori() -> i32 {
    nori_core::door::door_or(1, || server().is_none_or(|(client, _)| client.share_in_nori()) as i32)
}

/// The link a visitor's profile was put in use for, until it is known where it leads.
static VISITING: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Where nori link `link` leads (`Client::shared_at`), as JSON to free: `{at: "here", page, arg, title}`, the
/// page of that kind to open on `arg`, or `{at: "elsewhere", name, public, left}`, `left` where the visitor's
/// profile put in use for it is dropped. `{at: "visit"}` puts such a profile in use, none being: it is asked
/// again once that is open ([`nori_core::share::visit`]). NULL for a link that is none. Blocks.
///
/// # Safety
/// `link` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_shared_at(link: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        use nori_core::share::SharedAt;
        let link = c_text(link);
        let settings = crate::sync::settings();
        let visiting = || VISITING.lock().unwrap_or_else(|p| p.into_inner());
        let visits = visiting().take_if(|l| *l == link).is_some();
        let at = match server() {
            Some((client, _)) => nori_core::transport::block_on(client.shared_at(link)),
            None if settings.as_ref().is_some_and(|s| nori_core::share::visit(s, &link).is_some()) => {
                *visiting() = Some(link);
                return CString::new(json!({ "at": "visit" }).to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
            }
            None => nori_core::share::shared_elsewhere(&link),
        };
        let said = match at {
            Some(SharedAt::Here { source, kind, id, name }) => {
                let page = if kind == ShareKind::Playlist { crate::pages::PAGE_PLAYLIST } else { crate::pages::PAGE_ALBUM };
                json!({ "at": "here", "page": page, "arg": ItemRef::sent(&id, &source, false), "title": name })
            }
            Some(SharedAt::Elsewhere { name, public }) => {
                json!({ "at": "elsewhere", "name": name, "public": public, "left": visits && settings.is_some_and(|s| nori_core::share::visit_over(&s).is_some()) })
            }
            None => return std::ptr::null_mut(),
        };
        CString::new(said.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
    })
}

/// A negative index selects the whole list.
fn picker_songs(list: u64, index: i32) -> Vec<Song> {
    if index >= 0 {
        song_at(list, index).into_iter().collect()
    } else {
        crate::pages::list_songs(list).map(|(songs, _)| songs).unwrap_or_default()
    }
}

/// The positions matching a search of the playlist names, as JSON to free.
///
/// # Safety
/// Both strings are NUL-terminated UTF-8. `names` is a JSON array.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_matches(names: *const c_char, query: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let names = serde_json::from_str(&c_text(names)).unwrap_or_default();
        owned(&json!(nori_core::browse::matching_choices(names, &c_text(query))))
    })
}

/// The playlists offered for a song, album or queue. Blocks.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_choices(list: u64, index: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let songs = picker_songs(list, index);
        let Some((client, core)) = server() else { return std::ptr::null_mut() };
        if songs.is_empty() {
            return action(Ok(Vec::<Value>::new()));
        }
        let asked = songs.len();
        let positions: std::collections::HashMap<_, _> = songs.iter().enumerate().rev().map(|(i, s)| (s.key(), i)).collect();
        let choices = nori_core::transport::block_on(client.playlist_choices(songs));
        action(choices.map(|choices| {
            let prefs = core.session.settings.current().unwrap_or_default();
            let several = prefs.active_server().is_some_and(|p| p.is_group());
            choices.into_iter().map(|c| {
                let p = c.playlist;
                let mut row = crate::pages::playlist_json(&p);
                let adds: Vec<_> = c.adds.iter().filter_map(|s| positions.get(&s.key())).collect();
                row["disabled"] = json!(adds.is_empty());
                row["holds"] = json!(c.holds);
                row["asked"] = json!(asked);
                row["refused"] = json!(c.refused.is_some());
                row["choice"] = json!(json!([row["ref"], adds]).to_string());
                if several && !p.mixed {
                    let members = prefs.active_server().map(|g| nori_core::settings::group_members(prefs.servers.clone(), g.clone())).unwrap_or_default();
                    let name = nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), p.source)
                        .map(|s| crate::account::member_label(&members, &s)).unwrap_or_default();
                    row["on"] = json!(name);
                }
                row
            }).collect::<Vec<_>>()
        }))
    })
}

/// Reserves adding only the songs missing from the selected playlist.
///
/// # Safety
/// `choice` is the picker's NUL-terminated UTF-8 choice.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_add(list: u64, index: i32, choice: *const c_char) -> *mut PlaylistPress {
    nori_core::door::door(|| {
        let Ok((playlist, adds)) = serde_json::from_str::<(String, Vec<usize>)>(&c_text(choice)) else { return std::ptr::null_mut() };
        let asked = picker_songs(list, index);
        let Some(songs) = adds.into_iter().map(|i| asked.get(i).cloned()).collect::<Option<Vec<_>>>() else { return std::ptr::null_mut() };
        if songs.is_empty() {
            return std::ptr::null_mut();
        }
        prepare(ItemRef::taken(&playlist).playlist(), PlaylistChange::Add { songs })
    })
}

/// Makes a playlist holding the selected songs, or with list 0 an empty one. Blocks.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_create(list: u64, index: i32, name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let songs = picker_songs(list, index);
        let name = c_text(name);
        if name.trim().is_empty() || songs.is_empty() && list != 0 {
            return std::ptr::null_mut();
        }
        made(&name, songs).map_or(std::ptr::null_mut(), |r| action(r.map(|()| true)))
    })
}

/// Keep the queue the picker opens on, in play order, even if playback moves on.
#[no_mangle]
pub extern "C" fn nori_ios_keep_queue() -> u64 {
    nori_core::door::door(|| {
        with_session(|s| {
            let q = s.queue_shown(None);
            let songs = q.rows.order.iter().filter_map(|&i| q.songs.get(i as usize).map(|s| nori_core::Song::clone(s))).collect();
            keep_list(0, songs, None)
        }).unwrap_or_default()
    })
}

/// Saves list `list` (a mix's songs) as a new playlist named after `title`, the mix's name as the app
/// words it (`menus::saved_mix_name` against the account's playlists). Blocks. The action's value is
/// the name it took.
///
/// # Safety
/// `title` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_save_list(list: u64, title: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let Some((songs, _)) = crate::pages::list_songs(list) else { return std::ptr::null_mut() };
        let Some((client, _)) = server() else { return std::ptr::null_mut() };
        let mut existing = Vec::new();
        if let Err(error) = nori_host::session::read_pages(&client, Read::PlaylistList, |p| {
            if let Page::Playlists { v } = p {
                existing = v.into_iter().map(|p| p.name).collect();
            }
        }) {
            return action(Err::<String, _>(error));
        }
        let name = saved_mix_name(c_text(title), existing);
        made(&name, songs).map_or(std::ptr::null_mut(), |r| action(r.map(|()| name)))
    })
}

/// What swiping a song row does, to the left when `left` and else to the right, on a song whose heart is
/// `starred`: -1 nothing, else a `NORI_SWIPE_*` code.
#[no_mangle]
pub extern "C" fn nori_ios_row_swipe(left: i32, starred: i32) -> i32 {
    nori_core::door::door_or(-1, || {
        let setting = with_session(|s| (s.core.session.settings.in_effect(|p| if left != 0 { p.swipe_left } else { p.swipe_right }), (s.rules().stars, s.rules().downloads)));
        match setting.and_then(|(s, (stars, account))| row_swipe(s, starred != 0, stars, account)) {
            None => -1,
            Some(RowSwipeAct::Queue) => 0,
            Some(RowSwipeAct::PlayNext) => 1,
            Some(RowSwipeAct::Favourite { on: true }) => 2,
            Some(RowSwipeAct::Favourite { on: false }) => 3,
            Some(RowSwipeAct::Download) => 4,
        }
    })
}

/// What song `index` of list `list` offers to change in its playlist, as `NORI_EDIT_*` bits: none unless
/// the list is a playlist the account may change.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_edits(list: u64, index: i32) -> i32 {
    nori_core::door::door(|| {
        let Ok(index) = u32::try_from(index) else { return 0 };
        list_edits(list, index).iter().map(|e| edit_bit(*e)).fold(0, |all, b| all | b)
    })
}

/// Reserves edit `edit` (one `NORI_EDIT_*` bit) of song `index` of list `list` in its playlist.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_edit(list: u64, index: i32, edit: i32) -> *mut PlaylistPress {
    nori_core::door::door(|| {
        let Ok(index) = u32::try_from(index) else { return std::ptr::null_mut() };
        let Some(edit) = [PlaylistEdit::MoveUp, PlaylistEdit::MoveDown, PlaylistEdit::Remove].into_iter().find(|e| edit_bit(*e) == edit) else { return std::ptr::null_mut() };
        list_edit(list, index, edit).map_or(std::ptr::null_mut(), |(playlist, change)| prepare(playlist, change))
    })
}

/// Reserves moving an entry to its new position in a playlist.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_move(list: u64, from: i32, to: i32) -> *mut PlaylistPress {
    nori_core::door::door(|| {
        let (Ok(from), Ok(to)) = (u32::try_from(from), u32::try_from(to)) else { return std::ptr::null_mut() };
        crate::pages::list_move(list, from, to).map_or(std::ptr::null_mut(), |(playlist, change)| prepare(playlist, change))
    })
}

fn edit_bit(edit: PlaylistEdit) -> i32 {
    match edit {
        PlaylistEdit::MoveUp => 1,
        PlaylistEdit::MoveDown => 2,
        PlaylistEdit::Remove => 4,
    }
}

/// Why a picked picture was not taken, as [`nori_ios_playlist_send`] answers it, `{picture}`, in place of true (`Say.pictureError`).
const PICTURE_TOO_LARGE: i32 = 1;
const PICTURE_UNREADABLE: i32 = 2;

/// Checks an optional picked image and reserves the edit to the name and picture.
///
/// # Safety
/// The strings are NUL-terminated UTF-8. A non-null image holds len bytes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_save(playlist: *const c_char, old: *const c_char, name: *const c_char, image: *const u8, len: usize) -> *mut PlaylistPress {
    nori_core::door::door(|| {
        let mut p = ItemRef::taken(&c_text(playlist)).playlist();
        p.name = c_text(old);
        let cover = if image.is_null() || len == 0 {
            None
        } else {
            if len > nori_covers::picture::MOST_BYTES {
                return Box::into_raw(Box::new(PlaylistPress::PictureError(PICTURE_TOO_LARGE)));
            }
            let bytes = unsafe { std::slice::from_raw_parts(image, len) };
            let Ok(png) = nori_covers::picture::playlist_picture(bytes.to_vec()) else { return Box::into_raw(Box::new(PlaylistPress::PictureError(PICTURE_UNREADABLE))) };
            Some(png)
        };
        prepare(p, PlaylistChange::Details { name: c_text(name), cover })
    })
}

/// Reserves deleting playlist `playlist` (its page's `ref`) where it is kept.
///
/// # Safety
/// `playlist` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_delete(playlist: *const c_char) -> *mut PlaylistPress {
    nori_core::door::door(|| {
        prepare(ItemRef::taken(&c_text(playlist)).playlist(), PlaylistChange::Delete)
    })
}

/// Whether `name` and `url`, as typed, make a radio station (`browse::radio_can_add`).
///
/// # Safety
/// The strings are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_station_ready(name: *const c_char, url: *const c_char) -> i32 {
    nori_core::door::door(|| i32::from(nori_core::browse::radio_can_add(c_text(name), c_text(url).trim().into())))
}

/// Keeps a radio station on the server. Blocks. The action value is true when done.
///
/// # Safety
/// The strings are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_station_create(name: *const c_char, url: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let (name, url) = (c_text(name).trim().to_string(), c_text(url).trim().to_string());
        with_session(|s| nori_host::session::Handle::clone(s)).map_or(std::ptr::null_mut(), |h| {
            action(h.station_create(name, url).map(|()| true))
        })
    })
}

/// Deletes the radio station of row `index` of list `list` off its server. Blocks. The action value is true
/// when done.
#[no_mangle]
pub extern "C" fn nori_ios_station_delete(list: u64, index: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let station = usize::try_from(index).ok().and_then(|i| crate::pages::list_song(list, i)).and_then(|s| {
                let id = s.id.strip_prefix("radio:")?.to_string();
                Some(nori_core::RadioStation { id, source: s.source, ..Default::default() })
            });
        let (Some(station), Some(h)) = (station, with_session(|s| nori_host::session::Handle::clone(s))) else { return std::ptr::null_mut() };
        action(h.station_delete(station).map(|()| true))
    })
}

/// The sleep timer's choices as JSON to free: `[{minutes, end, songs}]`, all zeros for "Off" (first,
/// while one runs).
#[no_mangle]
pub extern "C" fn nori_ios_sleep_choices() -> *mut c_char {
    nori_core::door::door(|| {
        let (running, elsewhere) = with_session(|s| (s.sleep() != nori_core::sleep::Sleep::Off, s.elsewhere().is_some())).unwrap_or_default();
        let rows: Vec<Value> = sleep_choices(running, elsewhere)
            .iter()
            .map(|c| json!({ "minutes": c.minutes, "end": c.end_of_track, "songs": c.songs }))
            .collect();
        owned(&Value::Array(rows))
    })
}

/// Sets the sleep timer to one of its choices (all zeros: off).
#[no_mangle]
pub extern "C" fn nori_ios_sleep_set(minutes: u32, end_of_track: i32, songs: u32) {
    nori_core::door::door(|| {
        with_session(|s| s.sleep_pick(nori_core::menus::SleepChoice { minutes, end_of_track: end_of_track != 0, songs }));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::browse::profile_rules;

    fn song() -> Song {
        Song {
            id: "s1".into(),
            title: "Blue".into(),
            album_id: Some("al".into()),
            artist_id: Some("ar".into()),
            artist: "Joni".into(),
            ..Song::default()
        }
    }

    fn codes(v: &Value) -> Vec<i64> {
        v["items"].as_array().unwrap().iter().map(|i| i["a"].as_i64().unwrap()).collect()
    }

    #[test]
    fn radio_from_a_list_that_is_gone_has_nothing_to_play() {
        assert_eq!(nori_ios_song_act(u64::MAX, 0, 11, 0), 0);
    }

    #[test]
    fn the_menu_carries_each_line_by_code_with_what_it_needs() {
        let v = menu_json(&song(), true, false, SongDownload::Done, &profile_rules(false), MenuFrom::Page(None));
        let items = v["items"].as_array().unwrap();
        assert_eq!((items[0]["a"].as_i64(), items[0]["on"].as_bool()), (Some(0), Some(false)));
        assert!(codes(&v).contains(&4), "a downloaded song offers removing it: {v}");
        let album = items.iter().find(|i| i["a"] == 7).unwrap();
        assert_eq!(album["id"], "al");
        let artist = items.iter().find(|i| i["a"] == 8).unwrap();
        assert_eq!((artist["id"].as_str(), artist["named"].as_bool()), (Some("ar"), Some(false)));
        assert!(!codes(&v).contains(&10), "the sleep timer is the player's");
        let player = codes(&menu_json(&song(), false, false, SongDownload::Pending, &profile_rules(false), MenuFrom::Player { original: false }));
        assert!(player.contains(&10) && player.contains(&5), "the sleep timer and Stop download: {player:?}");
        assert_eq!(v["details"]["title"], "Blue");
        // A jam guest's asks the host, and has nothing of the account's.
        assert_eq!(codes(&menu_json(&song(), false, false, SongDownload::None, &profile_rules(true), MenuFrom::Player { original: false })), [1, 2, 7, 8, 15]);
    }

    #[test]
    fn only_a_player_using_a_copy_offers_the_original() {
        let menu = |from| menu_json(&song(), false, false, SongDownload::None, &profile_rules(false), from);
        assert!(!codes(&menu(MenuFrom::Page(None))).contains(&20));
        assert!(!codes(&menu(MenuFrom::Player { original: false })).contains(&20));
        let v = menu(MenuFrom::Player { original: true });
        let line = v["items"].as_array().unwrap().iter().find(|i| i["a"] == 20).unwrap();
        assert_eq!(line, &json!({ "a": 20, "place": 3, "more": false, "enabled": true }));
        assert_eq!(nori_ios_song_act(u64::MAX, 0, 20, 0), 0);
    }

    #[test]
    fn every_action_has_its_own_code() {
        let actions = [
            SongAction::Favourite { on: true },
            SongAction::PlayNext,
            SongAction::AddToQueue,
            SongAction::AddToPlaylist,
            SongAction::RemoveDownload,
            SongAction::StopDownload,
            SongAction::Download,
            SongAction::GoToAlbum { id: String::new() },
            SongAction::GoToArtist { id: String::new(), name: String::new(), named: false },
            SongAction::AddToLibrary,
            SongAction::SleepTimer,
            SongAction::Radio,
            SongAction::ExcludeFromMixes { on: true },
            SongAction::Share,
            SongAction::Details,
            SongAction::Lyrics,
            SongAction::PlayOriginal,
        ];
        // The app dispatches these numbers directly in Sheets.swift.
        assert_eq!(actions.each_ref().map(action_code), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 19, 20]);
    }
}
