//! Taking one song out of a server's playlist, or moving it. Subsonic knows a row by its number alone, or
//! the whole list in a new order, both of which hit the wrong songs once the list is another than the one
//! on screen: changed elsewhere, or by an edit still on its way. So an edit is kept as what was meant, and
//! worked out against the server's own list just before it is sent, also when it waited for the network.

use serde::{Deserialize, Serialize};

use super::server::request;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::providers::Answer;
use crate::transport::Outcome;
use crate::Core;

/// The queued writes' endpoint of a [`RowEdit`], which no server has.
pub(super) const ROW: &str = "nori:playlistRow";

/// A song taken out of a playlist or moved in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RowEdit {
    song: String,
    /// Which of the song's rows, and how many it had then.
    nth: u32,
    of: u32,
    /// Where a move puts it; None: taken out.
    to: Option<Place>,
}

/// The place after song `after` (its `nth` row; None: at the start), which was row `at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Place {
    after: Option<(String, u32)>,
    at: u32,
}

/// Row `at` of `ids` as its song and which of that song's rows it is.
fn nth(ids: &[String], at: usize) -> (String, u32) {
    (ids[at].clone(), ids[..at].iter().filter(|id| **id == ids[at]).count() as u32)
}

/// The row that is song `song`'s `nth`, or its last; None for a song not there.
fn row_of(ids: &[String], song: &str, nth: u32) -> Option<usize> {
    ids.iter().enumerate().filter(|(_, id)| *id == song).map(|(at, _)| at).take(nth as usize + 1).last()
}

impl RowEdit {
    /// Row `from` of `ids` moved to `to`, or taken out; None for rows it has not.
    pub(crate) fn new(ids: &[String], from: u32, to: Option<u32>) -> Option<RowEdit> {
        let (from, len) = (from as usize, ids.len());
        if from >= len || to.is_some_and(|to| to as usize >= len) {
            return None;
        }
        let (song, n) = nth(ids, from);
        let of = ids.iter().filter(|id| **id == song).count() as u32;
        let to = to.map(|at| {
            let mut others = ids.to_vec();
            others.remove(from);
            Place { after: (at as usize).checked_sub(1).map(|before| nth(&others, before)), at }
        });
        Some(RowEdit { song, nth: n, of, to })
    }

    /// The same change in the list as it is now, `ids`: the row, and the one it moves to. None once there is
    /// nothing left to do: the song is not there, or has a row less than when it was to be taken out.
    pub(crate) fn within(&self, ids: &[String]) -> Option<(u32, Option<u32>)> {
        let from = row_of(ids, &self.song, self.nth)?;
        let Some(place) = &self.to else {
            let left = ids.iter().filter(|id| **id == self.song).count() as u32;
            return (left >= self.of).then_some((from as u32, None));
        };
        let mut others = ids.to_vec();
        others.remove(from);
        let to = match &place.after {
            None => 0,
            Some((song, n)) => row_of(&others, song, *n).map_or((place.at as usize).min(others.len()), |before| before + 1),
        };
        (to != from).then_some((from as u32, Some(to as u32)))
    }
}

impl Core {
    /// The edits of playlist `id` the server has not taken yet, oldest first.
    fn rows_waiting(&self, id: &str) -> Vec<RowEdit> {
        let waiting = || -> crate::Result<Vec<String>> {
            let c = self.db.lock();
            let mut st = c.prepare_cached("SELECT params FROM pending WHERE server=sid() AND endpoint=?1 ORDER BY rowid")?;
            let rows = st.query_map([ROW], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        };
        waiting().unwrap_or_default().iter().filter_map(|json| parsed(&serde_json::from_str::<Vec<(String, String)>>(json).ok()?)).filter(|(of, _)| of == id).map(|(_, edit)| edit).collect()
    }

    /// A list of playlist `id`'s rows with the edits made here that its server has not taken yet; whether
    /// there were any.
    pub(crate) fn rows_edited<T>(&self, id: &str, rows: &mut Vec<T>, song: impl Fn(&T) -> &str) -> bool {
        let waiting = self.rows_waiting(id);
        for edit in &waiting {
            let ids: Vec<String> = rows.iter().map(|r| song(r).to_string()).collect();
            if let Some((from, to)) = edit.within(&ids) {
                let row = rows.remove(from as usize);
                if let Some(to) = to {
                    rows.insert(to as usize, row);
                }
            }
        }
        !waiting.is_empty()
    }
}

/// The playlist and edit a queued [`ROW`]'s parameters are.
fn parsed(params: &[(String, String)]) -> Option<(String, RowEdit)> {
    let of = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    Some((of("playlistId")?.clone(), serde_json::from_str(of("row")?).ok()?))
}

impl Client {
    /// Changes one row of server playlist `id`, or queues the change (reported as success) while the server
    /// can't be reached. One at a time: the next is worked out against the list this one leaves.
    pub(crate) async fn playlist_row(&self, id: &str, edit: RowEdit) -> NetResult<()> {
        let _one = self.row_edits.lock().await;
        let params = vec![("playlistId".to_string(), id.to_string()), ("row".to_string(), serde_json::to_string(&edit).expect("a plain record"))];
        if self.core.pending_any()? {
            self.queue_behind(ROW, &params).await?;
        } else {
            match self.row_sent(&params).await {
                // Sent again, it finds out whether the first was taken.
                Err(e) if self.outcome_of(&e).await != Outcome::Refused => {
                    self.core.pending_add(ROW, &params)?;
                }
                sent => sent?,
            }
        }
        if let Some(key) = self.playlist_key(id) {
            self.core.playlist_written(&key, false)?;
        }
        Ok(self.core.cache_stale("page:playlists")?)
    }

    /// Sends the edit of a queued [`ROW`], worked out against the server's list now; nothing when it has it.
    pub(super) async fn row_sent(&self, params: &[(String, String)]) -> NetResult<()> {
        let Some((id, edit)) = parsed(params) else { return Ok(()) };
        let ids = self.server_rows(&id).await?;
        let write = match edit.within(&ids) {
            None => return Ok(()),
            Some((index, None)) => Write::RemoveFromPlaylist { id, index: index as i32 },
            Some((from, Some(to))) => match crate::menus::playlist_move_write(id, ids, from, to) {
                Some(w) => w,
                None => return Ok(()),
            },
        };
        let repeatable = write.repeatable();
        let (endpoint, params) = request(write).expect("a playlist's change");
        self.write_status(endpoint, &params, self.send(endpoint, params.clone(), repeatable, 0).await)
    }

    /// The songs of playlist `id` as the server has them, without the edits still waiting here.
    async fn server_rows(&self, id: &str) -> NetResult<Vec<String>> {
        Ok(match self.server_page(Read::PlaylistSongs { id: id.into() }).await? {
            Page::Songs { v } => v.into_iter().map(|s| s.id).collect(),
            Page::PlaylistPage { v } => v.songs.into_iter().map(|s| s.id).collect(),
            _ => return Err(crate::providers::nowhere("playlist")),
        })
    }

    async fn server_page(&self, read: Read) -> NetResult<Page> {
        let provider = self.core.provider();
        match provider.read(self, read.clone()).await? {
            Some(Answer::Raw(body)) => Ok(provider.parse(self, &read, &body)?),
            Some(Answer::Page(page) | Answer::Versioned(page, _)) => Ok(*page),
            None => Err(crate::providers::nowhere("page")),
        }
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
    use crate::transport::FailureKind;

    fn ids(s: &str) -> Vec<String> {
        s.chars().map(String::from).collect()
    }

    /// `edit` of `seen` made in `now`.
    fn made(seen: &str, from: u32, to: Option<u32>, now: &str) -> String {
        let mut now = ids(now);
        if let Some((from, to)) = RowEdit::new(&ids(seen), from, to).unwrap().within(&now) {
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
        assert_eq!(RowEdit::new(&ids("ab"), 2, None), None);
        assert_eq!(RowEdit::new(&ids("ab"), 0, Some(2)), None);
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
}
