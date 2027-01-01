//! Taking one song out of a server's playlist, or moving it. Subsonic knows a row by its number alone, or
//! the whole list in a new order, both of which hit the wrong songs once the list is another than the one
//! on screen: changed elsewhere, or by an edit still on its way. So an edit is kept as what was meant, and
//! worked out against the server's own list just before it is sent, also when it waited for the network.

use nori_model::RowEdit;
use nori_remote::wire::PlaylistRow;

use super::server::request;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::transport::{NetError, Outcome};
use crate::Core;

/// The queued writes' endpoint of a [`RowEdit`], which no server has.
pub(crate) const ROW: &str = "nori:playlistRow";

/// Where `edit` goes in `rows`, None once it is made. Only retry a move against the order we actually saw:
/// a third order leaves the copy ambiguous.
pub(crate) fn placed<'a, T>(edit: &RowEdit, rows: &'a [T], id: impl Fn(&'a T) -> &'a str) -> NetResult<Option<(u32, Option<u32>)>> {
    if let Some((before, after)) = edit.sent_order() {
        let order = PlaylistRow::order(rows.iter().map(&id));
        if order == after {
            return Ok(None);
        }
        if order != before {
            return Err(NetError::PlaylistChanged);
        }
    }
    Ok(edit.within(rows, id))
}

/// `edit` as row `from` of `ids` is sent to `to`. Crossing another copy of the song changes which row its
/// number means, so such a move keeps the orders before and after it.
pub(crate) fn remember_move(edit: &mut RowEdit, ids: &[String], from: u32, to: u32) {
    let (from, to) = (from as usize, to as usize);
    let crossed = if from < to { &ids[from + 1..=to] } else { &ids[to..from] };
    if crossed.contains(&ids[from]) {
        let mut moved: Vec<_> = ids.iter().map(String::as_str).collect();
        let before = PlaylistRow::order(moved.iter().copied());
        crate::menus::move_row(&mut moved, from, to);
        edit.set_sent_order(before, PlaylistRow::order(moved.into_iter()));
    }
}

/// A rejection leaves the original removal pending even if another copy disappears.
pub(crate) fn may_have_applied(edit: &RowEdit, error: &NetError) -> bool {
    let rejected = matches!(error, NetError::Http { status: 401 | 407 | 429 } | NetError::Api { code: 40..=44, .. });
    !(error.nothing_sent() || edit.is_removal() && rejected)
}

/// The most rows taken out in one request. Their numbers are the list's as it was read: a change made
/// elsewhere in between can cost as many other songs. It also keeps the address short enough for servers
/// that take no form.
const AT_ONCE: usize = 10;

/// The rows of `ids` the removals `edits` take out, one after the other, by their numbers in `ids`, and
/// each removal as it is meant in this list.
fn rows_out(edits: &[RowEdit], ids: &[String]) -> Vec<(usize, RowEdit)> {
    let mut numbers: Vec<usize> = (0..ids.len()).collect();
    edits.iter().filter_map(|edit| {
        let (row, _) = edit.within(&numbers, |&i| &ids[i])?;
        let edit = RowEdit::new(&numbers, row, None, |&i| &ids[i])?;
        Some((numbers.remove(row as usize), edit))
    }).collect()
}

impl Core {
    /// Decode only this playlist's edits, oldest first.
    fn rows_waiting(&self, id: &str) -> rusqlite::Result<Vec<RowEdit>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT params FROM pending WHERE server=sid() AND playlist=?1 ORDER BY rowid")?;
        let rows = st.query_map([id], |r| crate::db::unpack(r, 0))?;
        crate::db::decoded(rows, "queued playlist edits")
    }

    /// A list of playlist `id`'s rows with the edits made here that its server has not taken yet; whether
    /// there were any.
    pub(crate) fn rows_edited<T>(&self, id: &str, rows: &mut Vec<T>, song: impl Fn(&T) -> &str) -> bool {
        let waiting = self.rows_waiting(id).unwrap_or_default();
        for edit in &waiting {
            let change = placed(edit, rows, &song).ok().flatten().or_else(|| {
                edit.preview_removal(rows.iter().map(&song), || PlaylistRow::order(rows.iter().map(&song))).map(|row| (row, None))
            });
            if let Some((from, to)) = change {
                let row = rows.remove(from as usize);
                if let Some(to) = to {
                    rows.insert(to as usize, row);
                }
            }
        }
        !waiting.is_empty()
    }
}

impl Client {
    /// Changes one row of server playlist `id`, or queues the change (reported as success) while the server
    /// can't be reached. One at a time: the next is worked out against the list this one leaves.
    pub(crate) async fn playlist_row(&self, id: &str, mut edit: RowEdit, shown: &[String]) -> NetResult<()> {
        if edit.is_removal() {
            edit.removal_page = Some(PlaylistRow::order(shown.iter().map(String::as_str)));
        }
        let _one = self.row_edits.lock().await;
        self.row_changed(id, edit).await?;
        self.rows_written(id)
    }

    /// Takes several rows out of server playlist `id`: `edits`, each removal meant in the list the one before
    /// leaves. The server gets up to [`AT_ONCE`] in one request, worked out against the list read just before.
    /// Some servers answer OK and take out none or a few: what is left then goes one by one.
    pub(crate) async fn playlist_rows_out(&self, id: &str, edits: Vec<RowEdit>) -> NetResult<()> {
        let _one = self.row_edits.lock().await;
        let made = self.rows_taken_out(id, edits).await;
        // Also when one failed: those before it are gone.
        self.rows_written(id)?;
        made
    }

    async fn rows_taken_out(&self, id: &str, mut edits: Vec<RowEdit>) -> NetResult<()> {
        let at_once = !self.offline() && !self.core.pending_any()?;
        let mut listed = if at_once { self.server_rows(id).await.ok() } else { None };
        // How many of `edits` the last request was to make.
        let mut asked = 0;
        while let Some(ids) = listed.take() {
            let left = edits.len() - asked;
            // As meant in the server's list, which may have another row of the same song by now.
            let (mut rows, meant): (Vec<_>, Vec<_>) = rows_out(&edits, &ids).into_iter().unzip();
            edits = meant;
            if edits.is_empty() {
                return Ok(());
            }
            if edits.len() > left {
                break;
            }
            rows.truncate(AT_ONCE);
            asked = rows.len();
            // From the end, for a server that takes them out one after the other.
            rows.sort_unstable_by(|a, b| b.cmp(a));
            let mut params = vec![("playlistId".to_string(), id.to_string())];
            params.extend(rows.iter().map(|row| ("songIndexToRemove".to_string(), row.to_string())));
            let sent = self.send_write("updatePlaylist", &params, false).await;
            let lost = match &sent {
                Err(NetError::Transport { .. }) => true,
                Err(e) => self.outcome_of(e).await != Outcome::Refused,
                Ok(()) => false,
            };
            listed = self.server_rows(id).await.ok();
            if lost {
                if let Some(now) = &listed {
                    edits = rows_out(&edits, now).into_iter().map(|(_, edit)| edit).collect();
                }
                // The server may still be at it: sent now, a row's number could be another song's by the time
                // it is taken out. Queued, each is looked for again first.
                for edit in &edits {
                    self.core.pending_row(id, edit)?;
                }
                return Ok(());
            }
        }
        for edit in edits {
            self.row_changed(id, edit).await?;
        }
        Ok(())
    }

    /// Sends or queues one edit, with [`Client::row_edits`] held.
    async fn row_changed(&self, id: &str, mut edit: RowEdit) -> NetResult<()> {
        if !self.core.provider().subsonic_api() || self.core.pending_any()? {
            return self.queue_behind(|| self.core.pending_row(id, &edit)).await;
        }
        match self.row_sent(id, &mut edit).await {
            // Sent again, it finds out whether the first was taken.
            Err(e) if self.outcome_of(&e).await != Outcome::Refused => {
                self.core.pending_row(id, &edit)?;
                Ok(())
            }
            sent => sent,
        }
    }

    fn rows_written(&self, id: &str) -> NetResult<()> {
        if let Some(key) = self.playlist_key(id) {
            self.core.playlist_written(&key, false)?;
        }
        Ok(self.core.cache_stale("page:playlists")?)
    }

    /// Sends the edit of a queued [`ROW`], worked out against the server's list now; nothing when it has it.
    /// If a replacement may have arrived, `edit` keeps its order for the next try.
    pub(super) async fn row_sent(&self, id: &str, edit: &mut RowEdit) -> NetResult<()> {
        let ids = self.server_rows(id).await?;
        let mut tried = edit.clone();
        let write = match placed(edit, &ids, String::as_str)? {
            None => return Ok(()),
            Some((index, None)) => {
                tried.remember_removal(&ids);
                Write::RemoveFromPlaylist { id: id.into(), index: index as i32 }
            }
            Some((from, Some(to))) => {
                remember_move(&mut tried, &ids, from, to);
                let Some(write) = crate::menus::playlist_move_write(id.into(), ids, from, to) else { return Ok(()) };
                write
            }
        };
        // A second address can fail to connect after the first applied a move.
        // Recheck the order before retrying a move across another copy.
        let repeatable = write.repeatable() && tried.sent_order().is_none();
        let (endpoint, params) = request(write).expect("a playlist's change");
        let answer = self.send_write(endpoint, &params, repeatable).await;
        // Even a protocol error can be queued if the follow-up ping fails.
        if matches!(&answer, Err(e) if may_have_applied(&tried, e)) {
            *edit = tried;
        }
        answer
    }

    /// The songs of playlist `id` as the server has them, without the edits still waiting here.
    async fn server_rows(&self, id: &str) -> NetResult<Vec<String>> {
        // A move replaces the whole list. Check the raw reply before applying any queued edits.
        match self.server_page(Read::PlaylistById { id: id.into() }).await? {
            Page::PlaylistPage { v } if self.complete_playlist(id, &v) => {
                Ok(v.songs.into_iter().map(|s| s.id).collect())
            }
            _ => Err(NetError::Parse { reason: "the source did not return the complete playlist".into() }),
        }
    }

    async fn server_page(&self, read: Read) -> NetResult<Page> {
        self.source_page(&read, None).await?.ok_or_else(|| crate::providers::nowhere("page"))
    }

    /// Whether the server already has a change sent before without an answer, one it would make twice.
    pub(super) async fn already_taken(&self, endpoint: &str, params: &[(String, String)]) -> NetResult<bool> {
        let of = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let all = |key: &str| params.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
        Ok(match (endpoint, of("playlistId")) {
            ("updatePlaylist", Some(id)) => {
                let added = all("songIdToAdd");
                // A row by its number, as older versions queued it: sent again it takes out another song.
                of("songIndexToRemove").is_some() || !added.is_empty() && self.server_rows(id).await?.iter().rev().map(String::as_str).take(added.len()).eq(added.iter().rev().copied())
            }
            ("createPlaylist", None) => {
                let (name, songs) = (of("name").unwrap_or_default(), all("songId").len() as u32);
                matches!(self.server_page(Read::PlaylistList).await?, Page::Playlists { v } if v.iter().any(|p| p.name == name && p.song_count.unwrap_or(0) == songs))
            }
            ("createInternetRadioStation", _) => {
                matches!(self.server_page(Read::RadioList).await?, Page::Stations { v } if v.iter().any(|s| Some(s.stream_url.as_str()) == of("streamUrl")))
            }
            _ => false,
        })
    }
}

/// Whether the server getting this queued write twice changes something more ([`Write::repeatable`]).
pub(super) fn made_twice(endpoint: &str, params: &[(String, String)]) -> bool {
    let has = |key: &str| params.iter().any(|(k, _)| k == key);
    match endpoint {
        "updatePlaylist" => has("songIdToAdd") || has("songIndexToRemove"),
        "createPlaylist" => !has("playlistId"),
        "createInternetRadioStation" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client, Fake, OK};
    use crate::client::NetProfile;
    use crate::menus::PlaylistEdit;
    use crate::sources::PlaylistChange;
    use crate::transport::{Exchange, FailureKind, Network, Transport, TransportError, TransportResponse};
    use parking_lot::Mutex;
    use std::sync::Arc;

    fn ids(s: &str) -> Vec<String> {
        s.chars().map(String::from).collect()
    }

    /// `edit` of `seen` made in `now`.
    fn made(seen: &str, from: u32, to: Option<u32>, now: &str) -> String {
        let mut now = ids(now);
        if let Some((from, to)) = RowEdit::new(&ids(seen), from, to, String::as_str).unwrap().within(&now, String::as_str) {
            let row = now.remove(from as usize);
            if let Some(to) = to {
                now.insert(to as usize, row);
            }
        }
        now.concat()
    }

    #[test]
    fn an_edit_finds_its_song_in_a_list_that_changed() {
        assert_eq!(made("abcd", 1, None, "abcd"), "acd");
        assert_eq!(made("abcd", 3, None, "acd"), "ac", "after another was taken out");
        assert_eq!(made("abcd", 1, None, "acd"), "acd", "already gone: nothing else goes");
        assert_eq!(made("abab", 2, None, "abab"), "abb", "the row, not the first of its song");
        assert_eq!(made("abab", 2, None, "bab"), "bab", "one of its rows went already");
        assert_eq!(made("abcd", 0, Some(2), "abcdxyz"), "bcadxyz", "what was added elsewhere stays");
        assert_eq!(made("abcd", 3, Some(0), "xabcd"), "dxabc");
        assert_eq!(made("abcd", 0, Some(2), "abd"), "bda", "its new neighbor went: its old place");
        assert_eq!(made("abcd", 0, Some(2), "bcad"), "bcad", "moved already");
        let mut reverse = RowEdit::new(&ids("baca"), 3, Some(0), String::as_str).unwrap();
        remember_move(&mut reverse, &ids("baca"), 3, 0);
        let within = |now: &str| placed(&reverse, &ids(now), String::as_str);
        assert_eq!(within("abac").unwrap(), None, "moved past another copy already");
        assert!(matches!(within("abacx"), Err(NetError::PlaylistChanged)), "a later edit must not move another copy");
        assert_eq!(within("baca").unwrap(), Some((3, Some(0))));
        assert_eq!(made("baca", 3, Some(0), "baxca"), "abaxc", "another copy stays after the insertion");
        assert_eq!(RowEdit::new(&ids("ab"), 2, None, String::as_str), None);
        assert_eq!(RowEdit::new(&ids("ab"), 0, Some(2), String::as_str), None);
    }

    fn list(ids: &str) -> String {
        let entries: Vec<String> = ids.chars().map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#)).collect();
        format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","playlist":{{"id":"p","name":"P","songCount":{},"entry":[{}]}}}}}}"#, ids.len(), entries.join(","))
    }

    fn change(c: &std::sync::Arc<Client>, change: PlaylistChange) {
        block(c.clone().playlist_change(crate::Playlist { id: "p".into(), ..Default::default() }, change)).unwrap();
    }

    fn take_out(c: &std::sync::Arc<Client>, seen: &str, index: u32) {
        change(c, PlaylistChange::Edit { songs: ids(seen), index, edit: PlaylistEdit::Remove });
    }

    fn wrote(fake: &Fake) -> Vec<String> {
        fake.asked().into_iter().filter(|u| !u.contains("getPlaylist")).map(|u| u.split("playlistId=p&").nth(1).unwrap_or_default().to_string()).collect()
    }

    fn shown(c: &std::sync::Arc<Client>) -> String {
        match c.read_stored(Read::PlaylistById { id: "p".into() }).unwrap().page {
            Some(Page::PlaylistPage { v }) => v.songs.iter().map(|s| s.id.as_str()).collect(),
            p => panic!("{p:?}"),
        }
    }

    /// A second song is taken out before the page was read again: its row is one less by then.
    #[test]
    fn a_second_removal_takes_out_the_song_meant() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        for answer in [&list("abcdef"), OK, &list("abdef"), OK] {
            fake.answer(answer);
        }
        take_out(&c, "abcdef", 2);
        take_out(&c, "abcdef", 5);
        assert_eq!(wrote(&fake), ["songIndexToRemove=2", "songIndexToRemove=4"]);
    }

    /// A drag keeps what another device added meanwhile.
    #[test]
    fn a_move_keeps_songs_added_elsewhere() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(&list("abcdxy"));
        fake.answer(OK);
        change(&c, PlaylistChange::Move { songs: ids("abcd"), from: 0, to: 2 });
        assert_eq!(wrote(&fake), ["songId=b&songId=c&songId=a&songId=d&songId=x&songId=y"]);
    }

    #[test]
    fn a_bad_reply_and_a_failed_ping_do_not_lose_the_move_order() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(&list("abac"));
        fake.fail(FailureKind::Other);
        fake.fail(FailureKind::Connect);
        check_uncertain_move(&c, &fake);
    }

    #[test]
    fn an_unreachable_second_address_cannot_hide_a_lost_move_reply() {
        let (c, fake) = client(crate::client::tests::two_addresses());
        fake.answer(&list("abac"));
        fake.fail(FailureKind::Timeout);
        fake.fail(FailureKind::Timeout);
        fake.fail(FailureKind::Connect);
        check_uncertain_move(&c, &fake);
    }

    fn check_uncertain_move(c: &Arc<Client>, fake: &Fake) {
        change(c, PlaylistChange::Move { songs: ids("abac"), from: 0, to: 3 });
        assert_eq!(c.unsent().unwrap().waiting, 1);
        let mut preview = ids("baca");
        assert!(c.core.rows_edited("p", &mut preview, String::as_str));
        assert_eq!(preview, ids("baca"), "the first move already landed");
        let before = fake.asked().len();
        fake.route("getPlaylist", &list("baca"));
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        assert_eq!(fake.asked().len(), before + 1, "only read the playlist");
    }

    #[test]
    fn a_rejected_removal_still_targets_the_original_after_an_extra_copy_goes() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(&list("aba"));
        fake.answers.lock().push_back(Ok((429, vec![])));
        take_out(&c, "ab", 0);
        assert_eq!(c.unsent().unwrap().waiting, 1);

        // Another device undid its append. Our removal never reached the playlist.
        fake.answer(&list("ab"));
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        assert_eq!(wrote(&fake), vec!["songIndexToRemove=0"; 2]);
        assert!(!c.core.pending_any().unwrap());
    }

    #[test]
    fn a_lost_removal_reply_preserves_a_copy_added_before_the_request() {
        for queued in [false, true] {
            for (now, writes) in [("ba", 1), ("aba", 2)] {
                let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
                fake.answer(&list("ab"));
                block(c.read_each(Read::PlaylistById { id: "p".into() }, |_| {})).unwrap();
                if queued {
                    fake.fail(FailureKind::Connect);
                }
                fake.answer(&list("aba"));
                fake.fail(FailureKind::Timeout);
                take_out(&c, "ab", 0);
                if queued {
                    block(c.flush_pending()).unwrap();
                }
                assert_eq!(c.unsent().unwrap().waiting, 1);
                *fake.offline.lock() = true;
                assert_eq!(shown(&c), "b", "the cached page still reflects the removal");
                *fake.offline.lock() = false;
                let mut preview = ids(now);
                assert!(c.core.rows_edited("p", &mut preview, String::as_str));
                assert_eq!(preview, ids("ba"));

                fake.answer(&list(now));
                fake.answer(OK);
                block(c.flush_pending()).unwrap();
                assert_eq!(wrote(&fake), vec!["songIndexToRemove=0"; writes]);
                assert!(!c.core.pending_any().unwrap());
            }
        }
    }

    #[test]
    fn a_lost_move_reply_does_not_move_the_other_copy() {
        for offline in [false, true] {
            for (now, writes) in [("xbacda", 1), ("xabacd", 2)] {
                let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
                if offline {
                    fake.fail(FailureKind::Connect);
                }
                // Another device added x before the first replacement reached the server.
                fake.answer(&list("xabacd"));
                fake.fail(FailureKind::Timeout);
                change(&c, PlaylistChange::Move { songs: ids("abacd"), from: 0, to: 4 });
                if offline {
                    block(c.flush_pending()).unwrap();
                }
                assert_eq!(c.unsent().unwrap().waiting, 1);
                let mut preview = ids(now);
                assert!(c.core.rows_edited("p", &mut preview, String::as_str));
                assert_eq!(preview, ids("xbacda"));
                fake.answer(&list(now));
                fake.answer(OK);
                block(c.flush_pending()).unwrap();
                assert_eq!(wrote(&fake), vec!["songId=x&songId=b&songId=a&songId=c&songId=d&songId=a"; writes]);
                assert!(!c.core.pending_any().unwrap());
            }
        }
    }

    #[test]
    fn playlist_edits_allow_an_omitted_count_or_an_empty_list() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p","entry":[{"id":"a"},{"id":"a"}]}}}"#);
        assert_eq!(block(c.server_rows("p")).unwrap(), ids("aa"));
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p","songCount":0}}}"#);
        assert!(block(c.server_rows("p")).unwrap().is_empty());
    }

    #[test]
    fn a_queued_move_waits_for_its_whole_playlist() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(&list("abacd"));
        block(c.read_each(Read::PlaylistById { id: "p".into() }, |_| {})).unwrap();
        fake.fail(FailureKind::Connect);
        change(&c, PlaylistChange::Move { songs: ids("abacd"), from: 2, to: 4 });

        fake.route("createPlaylist", OK);
        for (id, count, last) in [("p", 5, "c"), ("q", 4, "z"), ("p", 4, "")] {
            let bad = serde_json::json!({"subsonic-response": {"status": "ok", "playlist": {
                "id": id, "songCount": count, "entry": [{"id":"a"}, {"id":"b"}, {"id":"a"}, {"id":last}]
            }}});
            fake.answer(&bad.to_string());
            block(c.flush_pending()).unwrap();
            assert!(wrote(&fake).is_empty(), "{bad}");
            assert_eq!(c.unsent().unwrap().waiting, 1);
            assert_eq!(shown(&c), "abcda");
        }

        // Move the second copy of a, keeping the song added elsewhere.
        fake.answer(&list("xabacd"));
        block(c.flush_pending()).unwrap();
        assert_eq!(wrote(&fake), ["songId=x&songId=a&songId=b&songId=c&songId=d&songId=a"]);
        assert!(!c.core.pending_any().unwrap());
    }

    /// Out of the server's reach the songs leave the page at once, and the server gets each edit as it was
    /// meant, once, however its answer comes.
    #[test]
    fn edits_made_offline_reach_the_right_songs() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(&list("abcdef"));
        block(c.read_each(Read::PlaylistById { id: "p".into() }, |_| {})).unwrap();
        fake.fail(FailureKind::Connect);
        take_out(&c, "abcdef", 2);
        assert_eq!(shown(&c), "abdef", "gone from the page");
        fake.fail(FailureKind::Connect);
        take_out(&c, "abdef", 4);
        assert_eq!(shown(&c), "abde");
        fake.asked.lock().clear();

        // The first is taken, its answer lost; asked again, the server's list says so.
        fake.answer(&list("abcdef"));
        fake.fail(FailureKind::Timeout);
        block(c.flush_pending()).unwrap();
        assert_eq!(shown(&c), "abde");
        for answer in [&list("abdef"), &list("abdef"), OK] {
            fake.answer(answer);
        }
        block(c.flush_pending()).unwrap();
        assert_eq!(wrote(&fake), ["songIndexToRemove=2", "songIndexToRemove=4"]);
        assert!(!c.core.pending_any().unwrap());
    }

    #[test]
    fn old_pending_edits_keep_their_order_and_song_occurrence() {
        let dir = nori_testdir::TempDir::new("pending-edits");
        let path = dir.join("pending.db").to_string_lossy().into_owned();
        rusqlite::Connection::open(&path).unwrap().execute_batch(r#"
            CREATE TABLE pending(rowid INTEGER PRIMARY KEY, server TEXT, endpoint TEXT, params TEXT, queued_ms INTEGER, tries INTEGER, tried_ms INTEGER);
            INSERT INTO pending VALUES
              (7, 't', 'nori:playlistRow', '[["playlistId","p"],["row","{\"song\":\"a\",\"nth\":1,\"of\":2,\"to\":{\"after\":[\"b\",0],\"at\":2}}"]]', 51, 2, 60),
              (8, 't', 'nori:playlistRow', '[["playlistId","p"],["row","{}"]]', 52, 0, 0),
              (9, 't', 'updatePlaylist', '[["playlistId","p"],["songIdToAdd","x"],["songIdToAdd","y"]]', 53, 0, 0),
              (10, 't', 'star', '{', 54, 0, 0);
        "#).unwrap();
        drop(crate::db::open(&path, "t").unwrap());
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        *c.core.db.lock() = crate::db::open(&path, "t").unwrap();
        let timing: (i64, i64, i64) = c.core.db.lock().query_row("SELECT queued_ms, tries, tried_ms FROM pending WHERE rowid=7", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(timing, (51, 2, 60));
        assert_eq!(c.unsent().unwrap().waiting, 2);
        let mut songs = ids("zabca");
        assert!(c.core.rows_edited("p", &mut songs, String::as_str));
        assert_eq!(songs.concat(), "zabac");
        for answer in [&list("zabca"), OK, OK] {
            fake.answer(answer);
        }
        block(c.flush_pending()).unwrap();
        assert_eq!(wrote(&fake), ["songId=z&songId=a&songId=b&songId=a&songId=c", "songIdToAdd=x&songIdToAdd=y"]);
        assert!(!c.core.pending_any().unwrap());
        let damaged: i64 = c.core.db.lock().query_row("SELECT count(*) FROM pending WHERE rowid IN (8,10) AND typeof(params)='text'", [], |r| r.get(0)).unwrap();
        assert_eq!(damaged, 2);
    }

    /// Songs added offline whose answer is lost as they are sent are added once.
    #[test]
    fn a_queued_addition_without_an_answer_is_not_made_twice() {
        for (now, sent) in [("abxy", 1), ("ab", 2)] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            fake.fail(FailureKind::Connect);
            block(c.write(Write::AddToPlaylist { id: "p".into(), song_ids: ids("xy") })).unwrap();
            fake.asked.lock().clear();
            fake.fail(FailureKind::Timeout);
            block(c.flush_pending()).unwrap();
            assert!(c.core.pending_any().unwrap(), "not known to be there");
            fake.answer(&list(now));
            fake.answer(OK);
            block(c.flush_pending()).unwrap();
            assert_eq!(wrote(&fake), vec!["songIdToAdd=x&songIdToAdd=y"; sent], "the server has {now}");
            assert!(!c.core.pending_any().unwrap());
        }
    }

    /// A server with playlist "p", which answers as told.
    #[derive(Default)]
    struct Server {
        rows: Mutex<Vec<String>>,
        asked: Mutex<Vec<String>>,
        /// Answers OK to several rows at once and takes out none.
        ignores: bool,
        /// Whether the first change was made when its answer is lost.
        loses: Mutex<Option<bool>>,
        /// Added elsewhere once the list was read.
        adds: Mutex<Option<String>>,
        away: Mutex<bool>,
    }

    #[async_trait::async_trait]
    impl Transport for Server {
        async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
            let failed = |kind| Err(TransportError::Failed { kind, detail: None });
            if *self.away.lock() {
                return failed(FailureKind::Connect);
            }
            let mut rows = self.rows.lock();
            let body = if url.contains("getPlaylist") {
                let body = list(&rows.concat());
                rows.extend(self.adds.lock().take());
                body
            } else {
                let mut out: Vec<usize> = url.split('&').filter_map(|p| p.strip_prefix("songIndexToRemove=")?.parse().ok()).collect();
                let loses = self.loses.lock().take();
                if loses != Some(false) && !(self.ignores && out.len() > 1) {
                    out.sort_unstable();
                    out.iter().rev().for_each(|&row| drop(rows.remove(row)));
                }
                if loses.is_some() {
                    self.asked.lock().push(url);
                    return failed(FailureKind::Timeout);
                }
                OK.into()
            };
            self.asked.lock().push(url);
            Ok(TransportResponse { status: 200, body: body.into_bytes(), headers: Vec::new() })
        }
        async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
            self.get(request.url, request.timeout_ms).await
        }
        fn address_changed(&self) {}
        fn network(&self) -> Network {
            if *self.away.lock() { Network::Offline } else { Network::Unmetered }
        }
    }

    impl Server {
        fn left(&self) -> String {
            self.rows.lock().concat()
        }
        fn requests(&self) -> usize {
            self.asked.lock().len()
        }
    }

    const SEEN: &str = "abcadefghijkal";
    /// Ten rows, two of them `a`'s; its first stays.
    const OUT: [u32; 10] = [12, 11, 10, 9, 7, 6, 5, 3, 2, 1];

    fn connected(server: Server, rows: &str) -> (Arc<Client>, Arc<Server>) {
        *server.rows.lock() = ids(rows);
        let server = Arc::new(server);
        let core = Core::new(String::new(), "t".into(), Arc::default()).unwrap();
        core.configure(crate::ServerConfig { url: "h".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let c = Client::new(core, server.clone(), Default::default());
        c.set_profile(NetProfile { url: "h".into(), ..Default::default() });
        (c, server)
    }

    fn take_all_out(c: &Arc<Client>) {
        block(c.clone().playlist_rows_removed(crate::Playlist { id: "p".into(), ..Default::default() }, ids(SEEN), &OUT)).unwrap();
    }

    /// Several rows go in one request and leave the list that taking them out one by one leaves, whatever
    /// was changed elsewhere since it was seen.
    #[test]
    fn rows_taken_out_together_leave_what_one_by_one_leaves() {
        for now in [SEEN, "xabcadefghijkal", "abcadefghijkalaz", "bcdefghijkal", "lkjihgfedacba", "al"] {
            let (one, by_one) = connected(Server::default(), now);
            let mut seen = ids(SEEN);
            for row in OUT {
                take_out(&one, &seen.concat(), row);
                seen.remove(row as usize);
            }
            let (c, server) = connected(Server::default(), now);
            take_all_out(&c);
            assert_eq!(server.left(), by_one.left(), "from {now}");
            assert!(server.requests() <= 3, "{:?}", server.asked.lock());
            if now == SEEN {
                assert_eq!((server.left().as_str(), by_one.requests(), server.requests()), ("adhl", 20, 3));
            }
        }
    }

    #[test]
    fn a_server_ignoring_several_rows_gets_them_one_by_one() {
        let (c, server) = connected(Server { ignores: true, ..Default::default() }, SEEN);
        take_all_out(&c);
        assert_eq!((server.left().as_str(), server.requests()), ("adhl", 23));
    }

    /// More rows than one request takes go in several, each worked out against the list the last one left.
    #[test]
    fn many_rows_go_ten_at_a_time() {
        let seen = "abcdefghijklmnopqrstuvwxyzabcd";
        let (c, server) = connected(Server::default(), seen);
        // All but the first and the last two, the last row first: a to d are there twice.
        let out: Vec<u32> = (1..28).rev().collect();
        block(c.clone().playlist_rows_removed(crate::Playlist { id: "p".into(), ..Default::default() }, ids(seen), &out)).unwrap();
        assert_eq!((server.left().as_str(), server.requests()), ("acd", 7));
        let sent: Vec<usize> = server.asked.lock().iter().map(|u| u.matches("songIndexToRemove=").count()).filter(|n| *n > 0).collect();
        assert_eq!(sent, [10, 10, 7]);
        let (c, server) = connected(Server { ignores: true, ..Default::default() }, seen);
        block(c.clone().playlist_rows_removed(crate::Playlist { id: "p".into(), ..Default::default() }, ids(seen), &out)).unwrap();
        assert_eq!((server.left().as_str(), server.requests()), ("acd", 3 + 2 * 27), "asked for several once");
    }

    /// An answer lost: rows already out are not taken out twice, and those left wait as what was meant.
    #[test]
    fn rows_taken_out_together_without_an_answer_go_once() {
        for made in [true, false] {
            let (c, server) = connected(Server { loses: Mutex::new(Some(made)), ..Default::default() }, SEEN);
            take_all_out(&c);
            assert_eq!(server.left(), if made { "adhl" } else { SEEN });
            assert_eq!(c.core.pending_any().unwrap(), !made);
            assert!(c.core.pending_list().unwrap().iter().all(|p| p.endpoint == ROW));
            block(c.flush_pending()).unwrap();
            assert_eq!(server.left(), "adhl");
            assert!(!c.core.pending_any().unwrap());
        }
    }

    #[test]
    fn rows_taken_out_offline_wait_one_by_one() {
        let (c, server) = connected(Server::default(), SEEN);
        *server.away.lock() = true;
        take_all_out(&c);
        assert_eq!(c.core.pending_list().unwrap().iter().filter(|p| p.endpoint == ROW).count(), OUT.len());
        *server.away.lock() = false;
        server.rows.lock().insert(0, "x".into());
        block(c.flush_pending()).unwrap();
        assert_eq!(server.left(), "xadhl");
    }

    /// Added by another device between the read and the change.
    #[test]
    fn a_song_added_as_rows_are_taken_out_stays() {
        let (c, server) = connected(Server { adds: Mutex::new(Some("z".into())), ..Default::default() }, SEEN);
        take_all_out(&c);
        assert_eq!((server.left().as_str(), server.requests()), ("adhlz", 3));
    }
}
