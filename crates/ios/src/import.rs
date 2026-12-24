//! An import under review (`m3u::ImportReview`): a Spotify link's or a picked file's list, its songs
//! matched a page at a time, a stand-in chosen for any row, then made a playlist.

use std::ffi::c_char;
use std::sync::Mutex;

use nori_core::imported::{ImportAsk, ImportUpdated};
use nori_core::m3u::{ImportList, ImportPick, ImportReview, LinkRead};
use nori_core::{Playlist, Song};
use serde_json::{json, Value};

use crate::pages::{action, owned, song_json};
use crate::session::{c_text, with_session};

#[derive(Default)]
struct Import {
    /// A picked file's lists, to choose one from.
    lists: Vec<ImportList>,
    review: Option<ImportReview>,
    /// The link the review's list was read from, for the playlist made to follow.
    link: Option<String>,
    /// The review is of the songs a sync of this playlist could not find, which it asked about.
    answering: Option<(Playlist, Vec<ImportAsk>)>,
    /// When the review's songs began to be looked for: the time left follows the pace since.
    started: Option<std::time::Instant>,
    /// Counts the reviews opened: a page matched for one before is dropped.
    serial: u64,
    /// The stand-ins last searched, by their place.
    stand_ins: Vec<Song>,
}

/// The import the app shows. A global: the C entry points carry no handle.
static IMPORT: Mutex<Option<Import>> = Mutex::new(None);

fn with_import<T>(f: impl FnOnce(&mut Import) -> T) -> T {
    f(IMPORT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Import::default))
}

/// The session closed: the review names another server's songs.
pub(crate) fn forget() {
    with_import(|i| *i = Import { serial: i.serial, ..Import::default() });
}

fn review(list: ImportList, cut: bool, link: Option<String>) {
    with_import(|i| {
        i.serial += 1;
        i.review = Some(ImportReview::new(list, cut));
        i.started = Some(std::time::Instant::now());
        (i.link, i.answering) = (link, None);
    });
}

fn handle() -> Option<nori_host::session::Handle> {
    with_session(|s| nori_host::session::Handle::clone(s))
}

/// Reads the public Spotify playlist or album `link` names and keeps it for review. Blocks. The
/// action's value is `{ kind }`: `list` (kept), `notAList` or `unreadable`; null with no profile open.
///
/// # Safety
/// `link` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_import_link(link: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let link = c_text(link);
        let Some(h) = handle() else { return std::ptr::null_mut() };
        action(h.playlist_link_read(link.clone()).map(|read| match read {
            LinkRead::NotAList => json!({ "kind": "notAList" }),
            LinkRead::Unreadable => json!({ "kind": "unreadable" }),
            LinkRead::List { list, cut } => {
                review(list, cut, Some(link));
                json!({ "kind": "list" })
            }
        }))
    })
}

/// The lists in picked file `name`, `len` bytes at `bytes` (`m3u::playlist_file_read`), kept to choose
/// from, as JSON to free: `[{ name, songs }]`, `name` null for the liked songs.
///
/// # Safety
/// `name` is NUL-terminated UTF-8; `bytes` points at `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_import_file(name: *const c_char, bytes: *const u8, len: usize) -> *mut c_char {
    nori_core::door::door(|| {
        let data = if bytes.is_null() { Vec::new() } else { std::slice::from_raw_parts(bytes, len).to_vec() };
        let lists = nori_core::m3u::playlist_file_read(Some(c_text(name)), data);
        let lines: Vec<Value> = lists.iter().map(|l| json!({ "name": l.name, "songs": l.songs.len() })).collect();
        with_import(|i| i.lists = lists);
        owned(&json!(lines))
    })
}

/// Keeps list `index` of the file last picked for review; false when there is none.
#[no_mangle]
pub extern "C" fn nori_ios_import_list(index: i32) -> bool {
    nori_core::door::door(|| {
        let Some(list) = with_import(|i| usize::try_from(index).ok().and_then(|n| i.lists.get(n).cloned())) else { return false };
        review(list, false, None);
        true
    })
}

/// The review as JSON to free: `{ name, found, looked, left, cut, ready, answering, rows }`, `answering`
/// for the songs a sync could not find (Done answers them, `nori_ios_import_done`), `name` null for the
/// liked songs, `left` about how many seconds looking for the rest takes (null until it can be said and
/// once all were looked for, `m3u::import_seconds_left`), a row `{ t, s, state }` (0 looking, 1 found, 2
/// not found, 3 left out) with its `song` once found. Null with none kept.
#[no_mangle]
pub extern "C" fn nori_ios_import_review() -> *mut c_char {
    nori_core::door::door(|| {
        with_import(|i| {
            let Some(r) = &i.review else { return std::ptr::null_mut() };
            let rows: Vec<Value> = r
                .list
                .songs
                .iter()
                .zip(&r.picks)
                .enumerate()
                .map(|(n, (e, pick))| {
                    let (state, song) = match pick {
                        ImportPick::Looking => (0, Value::Null),
                        ImportPick::Found { song } => (1, song_json(song, n)),
                        ImportPick::Missing => (2, Value::Null),
                        ImportPick::LeftOut => (3, Value::Null),
                    };
                    json!({ "t": e.title, "s": e.artist, "state": state, "song": song })
                })
                .collect();
            let spent = i.started.map_or(0, |t| t.elapsed().as_millis() as u64);
            let left = nori_core::m3u::import_seconds_left(r.looked() as u32, r.picks.len() as u32, spent);
            owned(&json!({ "name": r.list.name, "found": r.found(), "looked": r.looked(), "left": left, "cut": r.cut, "ready": r.ready(), "answering": i.answering.is_some(), "rows": rows }))
        })
    })
}

/// Matches the next page of the review's songs. Blocks. The action's value is true while songs are
/// left to match; null with nothing kept or no profile open.
#[no_mangle]
pub extern "C" fn nori_ios_import_match() -> *mut c_char {
    nori_core::door::door(|| {
        let Some((serial, songs, from)) = with_import(|i| {
            let r = i.review.as_ref()?;
            let from = r.picks.iter().position(|p| *p == ImportPick::Looking)?;
            Some((i.serial, r.list.songs.clone(), from as u32))
        }) else {
            return std::ptr::null_mut();
        };
        let Some(h) = handle() else { return std::ptr::null_mut() };
        action(h.playlist_link_match(songs, from).map(|page| {
            with_import(|i| match &mut i.review {
                Some(r) if i.serial == serial => {
                    r.matched(from, page.found);
                    page.next.is_some()
                }
                _ => false,
            })
        }))
    })
}

/// The words row `row`'s song is searched by at first (`m3u::import_query`), as a string to free.
#[no_mangle]
pub extern "C" fn nori_ios_import_query(row: i32) -> *mut c_char {
    nori_core::door::door(|| {
        let entry = with_import(|i| i.review.as_ref().and_then(|r| r.list.songs.get(usize::try_from(row).ok()?).cloned()));
        let query = entry.map(nori_core::m3u::import_query).unwrap_or_default();
        std::ffi::CString::new(query.replace('\0', " ")).unwrap_or_default().into_raw()
    })
}

/// What may stand in for row `row`'s song, searched by `query`. Blocks. The action's value is the
/// songs (as pages list them), kept for [`nori_ios_import_choose`].
///
/// # Safety
/// `query` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_import_candidates(row: i32, query: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let query = c_text(query);
        let Some(entry) = with_import(|i| i.review.as_ref().and_then(|r| r.list.songs.get(usize::try_from(row).ok()?).cloned())) else { return std::ptr::null_mut() };
        let Some(h) = handle() else { return std::ptr::null_mut() };
        action(h.playlist_import_candidates(entry, query).map(|songs| {
            let rows: Vec<Value> = songs.iter().enumerate().map(|(n, s)| song_json(s, n)).collect();
            with_import(|i| i.stand_ins = songs);
            json!(rows)
        }))
    })
}

/// Row `row` takes stand-in `candidate` of the last search, or is left out when it is negative.
#[no_mangle]
pub extern "C" fn nori_ios_import_choose(row: i32, candidate: i32) {
    nori_core::door::door(|| {
        with_import(|i| {
            let song = usize::try_from(candidate).ok().and_then(|n| i.stand_ins.get(n).cloned());
            if let (Some(r), Ok(row)) = (&mut i.review, usize::try_from(row)) {
                r.choose(row, song);
            }
        });
    })
}

/// Makes playlist `name` of the review's chosen songs, once it is ready. Blocks. The action's value is
/// true when done; null when the review is not ready or no profile is open.
///
/// # Safety
/// `name` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_import_create(name: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let name = c_text(name);
        let Some((list, picks, link)) = with_import(|i| i.review.as_ref().filter(|r| r.ready()).map(|r| (r.list.clone(), r.picks.clone(), i.link.clone()))) else { return std::ptr::null_mut() };
        let Some(h) = handle() else { return std::ptr::null_mut() };
        action(h.playlist_import_make(name.trim().to_string(), link, list, picks).map(|()| true))
    })
}

/// Syncs the imported playlist list `list` shows from its link. Blocks. The action's value is `{ kind }`:
/// `done` with `added` and `removed`, and `ask`, how many songs it could not find, kept for a review
/// (`nori_ios_import_review`, answered by `nori_ios_import_done`); `unreadable`; or `busy`, syncing by
/// itself already. Null with no such playlist or no profile open.
#[no_mangle]
pub extern "C" fn nori_ios_playlist_sync(list: u64) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(playlist) = crate::pages::list_playlist(list) else { return std::ptr::null_mut() };
        let Some(h) = handle() else { return std::ptr::null_mut() };
        action(h.playlist_import_update(playlist.clone()).map(|done| match done {
            ImportUpdated::Done { added, removed, ask } => {
                let n = ask.len();
                if n > 0 {
                    missed(playlist, ask);
                }
                json!({ "kind": "done", "added": added, "removed": removed, "ask": n })
            }
            ImportUpdated::Unreadable => json!({ "kind": "unreadable" }),
            ImportUpdated::Busy => json!({ "kind": "busy" }),
        }))
    })
}

/// The songs a sync of `playlist` asked about, kept for review, each not found.
fn missed(playlist: Playlist, asked: Vec<ImportAsk>) {
    let list = ImportList { name: Some(playlist.name.clone()), songs: asked.iter().map(|a| a.entry.clone()).collect() };
    review(list, false, None);
    with_import(|i| {
        if let Some(r) = &mut i.review {
            r.matched(0, vec![None; asked.len()]);
        }
        i.answering = Some((playlist, asked));
    });
}

/// Answers the songs a sync asked about with what the review chose for them, which stays until that is
/// done. Blocks. The action's value is how many were added; null with no such review or no profile open.
#[no_mangle]
pub extern "C" fn nori_ios_import_done() -> *mut c_char {
    nori_core::door::door(|| {
        let Some(h) = handle() else { return std::ptr::null_mut() };
        let Some((playlist, asked, picks)) = with_import(|i| i.review.as_ref().map(|r| r.picks.clone()).zip(i.answering.take())).map(|(picks, (p, a))| (p, a, picks)) else { return std::ptr::null_mut() };
        let serial = with_import(|i| i.serial);
        let added = picks.iter().filter(|p| matches!(p, ImportPick::Found { .. })).count();
        // Taken while it is sent, so a second press finds nothing to send; there again if that failed.
        let kept = (playlist.clone(), asked.clone());
        let answered = h.playlist_import_answer(playlist, asked, picks);
        with_import(|i| match &answered {
            _ if i.serial != serial => {}
            Ok(()) => i.review = None,
            Err(_) => i.answering = Some(kept),
        });
        action(answered.map(|()| added))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(p: *mut c_char) -> Value {
        let v = serde_json::from_str(unsafe { std::ffi::CStr::from_ptr(p) }.to_str().unwrap()).unwrap();
        unsafe { crate::nori_ios_free(p) };
        v
    }

    #[test]
    fn a_picked_files_list_is_reviewed_and_a_song_left_out() {
        // A session closed by another test forgets the import between these calls.
        let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        let file = b"#EXTM3U\n#EXTINF:200,Band - One\none.mp3\n#EXTINF:180,Band - Two\ntwo.mp3\n";
        let lists = taken(unsafe { nori_ios_import_file(c"trip.m3u".as_ptr(), file.as_ptr(), file.len()) });
        assert_eq!(lists, json!([{ "name": "trip", "songs": 2 }]));
        assert!(!nori_ios_import_list(1) && nori_ios_import_list(0));
        let v = taken(nori_ios_import_review());
        assert_eq!((v["name"].clone(), v["rows"][1]["t"].clone(), v["rows"][1]["state"].clone(), v["ready"].clone()), (json!("trip"), json!("Two"), json!(0), json!(false)));
        nori_ios_import_choose(1, -1);
        assert_eq!(taken(nori_ios_import_review())["rows"][1]["state"], 3);
        let query = nori_ios_import_query(0);
        assert_eq!(unsafe { std::ffi::CStr::from_ptr(query) }.to_str().unwrap(), "One Band");
        unsafe { crate::nori_ios_free(query) };
    }
}
