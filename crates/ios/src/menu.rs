//! The song menu (`menus::song_menu`), what its lines do, playlists and the sleep timer. A song is named
//! by the list token and index a page kept it under; the playing song is kept as a one-song list first
//! (`nori_ios_keep_now`). Doors that reach the network block: the app calls them off the main thread.

use nori_core::Keyed;
use std::ffi::{c_char, CString};

use nori_core::cache_policy::{Page, Read};
use nori_core::client::{NetResult, Starrable};
use nori_host::session::{PlaylistChange, PlaylistChanged};
use nori_core::menus::{row_swipe, saved_mix_name, sleep_choices, song_menu, PlaylistEdit, RowSwipeAct, SongAction, SongDownload, SongMenuItem};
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
        "suffix": s.suffix, "type": s.content_type, "kbps": s.bit_rate, "hz": s.sampling_rate,
        "bits": s.bit_depth, "bytes": s.size, "bpm": s.bpm, "plays": s.play_count,
        "trackGain": gain.and_then(|g| g.track_gain), "albumGain": gain.and_then(|g| g.album_gain),
        "peak": gain.and_then(|g| g.track_peak), "played": s.played, "added": s.created, "path": s.path,
        "mbid": s.music_brainz_id, "comment": s.comment, "id": s.id,
    })
}

/// `rules`: whether the profile has the account's things, and whether its menu asks a jam's host
/// as its guest. `page`: the page it is opened on, whose own album or artist it leaves out.
fn menu_json(song: &Song, starred: bool, excluded: bool, download: SongDownload, player: bool, rules: &ProfileRules, page: Option<PageOrigin>) -> Value {
    let items: Vec<Value> = song_menu(song.clone(), starred, excluded, download, player, false, rules.stars, rules.account, rules.shares, rules.playlists, rules.downloads, rules.radio, rules.asks, page)
        .iter()
        // The iPod has no sheet for the lyrics' source and timing.
        .filter(|i| i.action != SongAction::Lyrics)
        .map(|i| item_json(i, song))
        .collect();
    json!({ "items": items, "details": details_json(song) })
}

fn song_at(token: u64, index: i32) -> Option<Song> {
    list_song(token, usize::try_from(index).ok()?)
}

/// Plays a radio seeded by `song`, from its source: the songs played, 0 with no profile open, or -1 when
/// it could not be asked.
fn play_radio(song: Song) -> i32 {
    let Some((client, _)) = server() else { return 0 };
    let songs = client.in_source(&song.source)
        .and_then(|from| nori_core::transport::block_on(from.radio(song.id)));
    match songs {
        Ok(songs) if songs.is_empty() => 0,
        Ok(songs) => {
            let songs = nori_core::sources::songs_of_source(songs, &song.source);
            let n = i32::try_from(songs.len()).unwrap_or(i32::MAX);
            with_session(|s| s.play_radio(songs)).map_or(0, |()| n)
        }
        Err(error) => {
            let (code, detail) = crate::account::fail(error);
            report(REPORT_NOTE, NOTE_SONGS_FAILED, code, &detail.unwrap_or_default());
            -1
        }
    }
}

/// The action's value is true when the change was taken and false when the playlist refused the songs.
fn changed(playlist: nori_core::Playlist, change: PlaylistChange) -> *mut c_char {
    let Some(h) = with_session(|s| nori_host::session::Handle::clone(s)) else { return std::ptr::null_mut() };
    action(h.playlist_change(playlist, change).map(|answer| matches!(answer, PlaylistChanged::Done { .. })))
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
            owned(&menu_json(&song, starred != 0, excluded, s.download_state(&song.key()), player != 0, &s.rules(), page))
        })
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Does menu line `action` (its `a`) for song `index` of list `list`; `on` for the heart and leaving it out of mixes. Lines the
/// client draws itself (album, artist, playlist, sleep timer, share, details) do nothing here. Radio
/// blocks: the songs played, 0 when there is nothing to play (the list or the profile is gone), -1 when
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
            _ => 0,
        })
        .unwrap_or(0)
    })
}

/// A public link to song `index` of list `list` from its server, open for `lasts` ([`share`]), to free;
/// NULL when it could not be made. Blocks.
#[no_mangle]
pub extern "C" fn nori_ios_song_share(list: u64, index: i32, lasts: i32, downloads: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(song) = song_at(list, index) else {
            return std::ptr::null_mut();
        };
        share(song.source, ShareKind::Song, song.id, lasts, downloads)
    })
}

/// A public link to `kind` `id` of `source`, open for `lasts` (an index into [`ShareLasts::ALL`]),
/// `downloads` (1) letting whoever opens it download, to free; NULL when it could not be made. Blocks.
pub(crate) fn share(source: Option<String>, kind: ShareKind, id: String, lasts: i32, downloads: i32) -> *mut c_char {
    let lasts = usize::try_from(lasts).ok().and_then(|i| ShareLasts::ALL.get(i).copied()).unwrap_or_default();
    let Some((client, _)) = server() else { return std::ptr::null_mut() };
    match nori_core::transport::block_on(client.share_link(source, kind, id, lasts, downloads != 0)) {
        Ok(link) => CString::new(link).map_or(std::ptr::null_mut(), CString::into_raw),
        Err(_) => std::ptr::null_mut(),
    }
}

/// The playlists offered for song `index` of list `list`, or for the queue when `index` is negative.
/// Blocks. The action's value is the list of playlist rows.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_choices(list: u64, index: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let songs = if index < 0 {
            queue_songs()
        } else {
            song_at(list, index).into_iter().collect()
        };
        let Some((client, core)) = server() else { return std::ptr::null_mut() };
        if songs.is_empty() {
            return action(Ok(Vec::<Value>::new()));
        }
        let choices = nori_core::transport::block_on(client.playlist_choices(songs));
        action(choices.map(|choices| {
            let prefs = core.session.settings.current().unwrap_or_default();
            let several = prefs.active_server().is_some_and(|p| p.is_group());
            choices.into_iter().map(|c| {
                let p = c.playlist;
                let mut row = crate::pages::playlist_json(&p);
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

/// Adds song `index` of list `list` to playlist `playlist` (its item's `ref`). Blocks. The action
/// value is true when taken and false when the playlist takes only its own source's songs.
///
/// # Safety
/// `playlist` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_add(list: u64, index: i32, playlist: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(song) = song_at(list, index) else { return std::ptr::null_mut() };
        changed(ItemRef::taken(&c_text(playlist)).playlist(), PlaylistChange::Add { songs: vec![song] })
    })
}

/// Makes playlist `name` holding song `index` of list `list`. Blocks. The action value is true when done.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_create(list: u64, index: i32, name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(song) = song_at(list, index) else { return std::ptr::null_mut() };
        let name = c_text(name);
        if name.trim().is_empty() {
            return std::ptr::null_mut();
        }
        made(&name, vec![song]).map_or(std::ptr::null_mut(), |r| action(r.map(|()| true)))
    })
}

/// The queue shown, in play order.
fn queue_songs() -> Vec<Song> {
    with_session(|s| {
        let q = s.queue_shown(None);
        q.rows.order.iter().filter_map(|&i| q.songs.get(i as usize).cloned()).collect()
    })
    .unwrap_or_default()
}

/// Adds the whole queue to playlist `playlist` (its item's `ref`). Blocks; as [`nori_ios_playlist_add`].
///
/// # Safety
/// `playlist` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_queue_playlist_add(playlist: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let (playlist, songs) = (ItemRef::taken(&c_text(playlist)).playlist(), queue_songs());
        if songs.is_empty() {
            return std::ptr::null_mut();
        }
        changed(playlist, PlaylistChange::Add { songs })
    })
}

/// Makes playlist `name` holding the whole queue. Blocks. The action value is true when done.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_queue_playlist_create(name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let (name, songs) = (c_text(name), queue_songs());
        if name.trim().is_empty() || songs.is_empty() {
            return std::ptr::null_mut();
        }
        made(&name, songs).map_or(std::ptr::null_mut(), |r| action(r.map(|()| true)))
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

/// Does edit `edit` (one `NORI_EDIT_*` bit) of song `index` of list `list` in its playlist. Blocks. The action value is true when done.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_edit(list: u64, index: i32, edit: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let Ok(index) = u32::try_from(index) else { return std::ptr::null_mut() };
        let Some(edit) = [PlaylistEdit::MoveUp, PlaylistEdit::MoveDown, PlaylistEdit::Remove].into_iter().find(|e| edit_bit(*e) == edit) else { return std::ptr::null_mut() };
        list_edit(list, index, edit).map_or(std::ptr::null_mut(), |(playlist, change)| changed(playlist, change))
    })
}

fn edit_bit(edit: PlaylistEdit) -> i32 {
    match edit {
        PlaylistEdit::MoveUp => 1,
        PlaylistEdit::MoveDown => 2,
        PlaylistEdit::Remove => 4,
    }
}

/// Saves a playlist name and an optional picked image. Blocks.
///
/// # Safety
/// The strings are NUL-terminated UTF-8. A non-null image holds len bytes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_save(playlist: *const c_char, old: *const c_char, name: *const c_char, image: *const u8, len: usize) -> *mut c_char {
    nori_core::door::door(|| {
        let mut p = ItemRef::taken(&c_text(playlist)).playlist();
        p.name = c_text(old);
        let cover = if image.is_null() || len == 0 {
            None
        } else {
            if len > nori_covers::picture::MOST_BYTES {
                return action(Ok(false));
            }
            let bytes = unsafe { std::slice::from_raw_parts(image, len) };
            let Ok(png) = nori_covers::picture::playlist_picture(bytes.to_vec()) else { return action(Ok(false)) };
            Some(png)
        };
        changed(p, PlaylistChange::Details { name: c_text(name), cover })
    })
}

/// Deletes playlist `playlist` (its page's `ref`) where it is kept. Blocks. The action value is true when done.
///
/// # Safety
/// `playlist` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_playlist_delete(playlist: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        changed(ItemRef::taken(&c_text(playlist)).playlist(), PlaylistChange::Delete)
    })
}

/// The sleep timer's choices as JSON to free: `[{minutes, end, songs}]`, all zeros for "Off" (first,
/// while one runs).
#[no_mangle]
pub extern "C" fn nori_ios_sleep_choices() -> *mut c_char {
    nori_core::door::door(|| {
        let running = with_session(|s| s.sleep() != nori_core::sleep::Sleep::Off).unwrap_or(false);
        let rows: Vec<Value> = sleep_choices(running)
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
        let v = menu_json(&song(), true, false, SongDownload::Done, false, &profile_rules(false), None);
        let items = v["items"].as_array().unwrap();
        assert_eq!((items[0]["a"].as_i64(), items[0]["on"].as_bool()), (Some(0), Some(false)));
        assert!(codes(&v).contains(&4), "a downloaded song offers removing it: {v}");
        let album = items.iter().find(|i| i["a"] == 7).unwrap();
        assert_eq!(album["id"], "al");
        let artist = items.iter().find(|i| i["a"] == 8).unwrap();
        assert_eq!((artist["id"].as_str(), artist["named"].as_bool()), (Some("ar"), Some(false)));
        assert!(!codes(&v).contains(&10), "the sleep timer is the player's");
        assert!(codes(&menu_json(&song(), false, false, SongDownload::Pending, true, &profile_rules(false), None)).contains(&10));
        assert!(codes(&menu_json(&song(), false, false, SongDownload::Pending, true, &profile_rules(false), None)).contains(&5));
        assert_eq!(v["details"]["title"], "Blue");
        // A jam guest's asks the host, and has nothing of the account's.
        assert_eq!(codes(&menu_json(&song(), false, false, SongDownload::None, true, &profile_rules(true), None)), [1, 2, 7, 8, 15]);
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
        ];
        let mut seen: Vec<i32> = actions.iter().map(action_code).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), actions.len());
    }
}
