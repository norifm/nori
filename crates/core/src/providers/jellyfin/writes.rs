//! Jellyfin accepts IDs in the body when creating or replacing a list, but only
//! in the URL when appending. A queued write stores the operation, never a URL or token.

use std::sync::{Arc, Weak};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;

use super::{auth::Session, segment, Jellyfin};
use crate::client::{Client, NetResult, Write};
use crate::providers::{nowhere, subsonic::{rows, server::{deleted_playlist_id, PendingParams, DELETE_PLAYLIST}}};
use crate::transport::{HttpMethod::{Delete, Post}, NetError, Outcome};

/// 40 UUIDs plus separators fit within even a proxy's 2 KB request line.
const APPEND: usize = 40;

fn playlist_error(e: NetError) -> NetError {
    match e {
        NetError::Http { status: 403 } => NetError::PlaylistReadOnly,
        e => e,
    }
}

/// Transport tasks can finish out of order. Remember a stop even if it overtook
/// the start of the same listen; a later track may have the same item ID.
#[derive(Default)]
pub(super) enum Playback {
    #[default]
    Idle,
    Started { sequence: u64, session: Weak<Session>, announced: bool },
    Stopped(u64),
}

impl Playback {
    fn sequence(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::Started { sequence, .. } | Self::Stopped(sequence) => Some(*sequence),
        }
    }
}

impl Jellyfin {
    fn write_session(&self) -> NetResult<Arc<Session>> {
        self.login.read().session.clone().ok_or(NetError::Http { status: 401 })
    }

    fn same_session(&self, session: &Arc<Session>) -> NetResult<()> {
        if self.login.read().session.as_ref().is_some_and(|s| Arc::ptr_eq(s, session)) {
            Ok(())
        } else {
            Err(NetError::Http { status: 401 })
        }
    }

    pub(super) async fn change(&self, client: &Client, write: Write) -> NetResult<()> {
        let session = self.write_session()?;
        match &write {
            Write::Scrobble { id, submission: false, .. } => return self.now_playing(client, id).await,
            Write::CreateRadio { .. } | Write::DeleteRadio { .. } | Write::SaveQueue { .. } => return Err(nowhere("such server operation")),
            // Use the common delete marker so an imported playlist stops following its link only
            // when the server confirms the deletion.
            Write::DeletePlaylist { id } => return client.queue_behind(|| client.core.pending_add(DELETE_PLAYLIST, &[("id".into(), id.clone())])).await,
            // A bare index has no meaning later. The UI sends a RowEdit, including when offline.
            Write::RemoveFromPlaylist { id, index } => {
                let from = u32::try_from(*index).map_err(|_| NetError::PlaylistChanged)?;
                return self.edit_row(client, id, Row::Index(from)).await.map_err(playlist_error);
            }
            _ => {}
        }
        let queue = || client.core.pending_jellyfin(&write);
        if client.core.pending_any()? {
            return client.queue_behind(queue).await;
        }
        if let Err(e) = self.send_change(client, &write).await {
            // As on replay, a rate limit refused the play before it could count.
            let throttled_play = matches!(write, Write::Scrobble { submission: true, .. }) && matches!(e, NetError::Http { status: 429 });
            if !throttled_play && !e.nothing_sent() && (!repeatable(&write) || e.outcome() == Outcome::Refused) {
                return Err(e);
            }
            self.same_session(&session)?;
            queue()?;
        }
        Ok(())
    }

    pub(super) async fn retry_change(&self, client: &Client, endpoint: &str, params: &mut PendingParams) -> NetResult<()> {
        match params {
            PendingParams::Row { playlist, edit } => {
                let mut tried = edit.clone();
                let sent = self.edit_row(client, playlist, Row::Edit(&mut tried)).await.map_err(playlist_error);
                if matches!(&sent, Err(e) if rows::may_have_applied(&tried, e) && e.outcome() != Outcome::Refused) {
                    *edit = tried;
                }
                sent
            }
            PendingParams::Form(params) => {
                let id = deleted_playlist_id(endpoint, params).ok_or(NetError::PlaylistChanged)?;
                // DELETE Items also deletes media files. Verify it really is a playlist before
                // using this endpoint, including when replaying a saved delete.
                let session = self.write_session()?;
                let path = segment(id);
                self.get::<nori_jellyfin::Playlist>(client, &format!("Playlists/{path}"), &[]).await.map_err(playlist_error)?;
                self.same_session(&session)?;
                self.send(client, Delete, &format!("Items/{path}"), &[], None).await.map(drop).map_err(playlist_error)
            }
            PendingParams::Jellyfin(write) => match self.send_change(client, write).await {
                // A lost response to an append, a creation or a play cannot safely be retried.
                Err(e) if !repeatable(write) && !e.nothing_sent() && e.unserved() && !matches!(e, NetError::Http { status: 429 }) => Err(NetError::LibraryUnconfirmed),
                result => result,
            },
        }
    }

    async fn send_change(&self, client: &Client, write: &Write) -> NetResult<()> {
        let user = self.user_id()?;
        match write {
            Write::Star { id, on, .. } => {
                let path = format!("UserFavoriteItems/{}", segment(id));
                self.send(client, if *on { Post } else { Delete }, &path, &[("userId", user)], None).await?;
            }
            Write::Scrobble { id, time_ms, submission: true } => {
                // A listen made offline has no live playback session to stop.
                let path = format!("UserPlayedItems/{}", segment(id));
                let mut params = vec![("userId", user)];
                if let Some(at) = time_ms {
                    params.push(("datePlayed", format!("{}Z", nori_library::smart::iso_from_ms(*at))));
                }
                self.send(client, Post, &path, &params, None).await?;
            }
            Write::CreatePlaylist { name, song_ids } => {
                let body = json!({"Name":name, "Ids":song_ids, "MediaType":"Audio", "UserId":user, "IsPublic":false});
                self.send(client, Post, "Playlists", &[], Some(body)).await?;
            }
            Write::AddToPlaylist { id, song_ids } => {
                let path = format!("Playlists/{}/Items", segment(id));
                let session = self.write_session()?;
                for (i, chunk) in song_ids.chunks(APPEND).enumerate() {
                    self.same_session(&session)?;
                    let params = [("userId", user.clone()), ("ids", chunk.join(","))];
                    if let Err(e) = self.send(client, Post, &path, &params, None).await {
                        // Never replay the whole list after any part reached the server.
                        if i > 0 {
                            client.core.cache_stale("page:playlists")?;
                            if let Some(key) = client.playlist_key(id) { client.core.cache_stale(&key)?; }
                            return Err(NetError::LibraryUnconfirmed);
                        }
                        return Err(playlist_error(e));
                    }
                }
            }
            Write::RenamePlaylist { id, name } => {
                let path = format!("Playlists/{}", segment(id));
                self.send(client, Post, &path, &[], Some(json!({"Name":name}))).await.map_err(playlist_error)?;
            }
            Write::ReplacePlaylist { id, song_ids } => {
                let path = format!("Playlists/{}", segment(id));
                self.send(client, Post, &path, &[], Some(json!({"Ids":song_ids}))).await.map_err(playlist_error)?;
            }
            _ => return Err(NetError::PlaylistChanged),
        }
        Ok(())
    }

    async fn edit_row(&self, client: &Client, id: &str, row: Row<'_>) -> NetResult<()> {
        let session = self.write_session()?;
        let items = self.playlist_items(client, id).await?;
        self.same_session(&session)?;
        if items.iter().any(|item| item.kind != "Audio") {
            return Err(NetError::PlaylistReadOnly);
        }
        let mut ids: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
        let (from, to) = match &row {
            Row::Index(index) => (*index, None),
            Row::Edit(edit) => match rows::placed(edit, &ids, String::as_str)? {
                Some(change) => change,
                None => return Ok(()),
            },
        };
        let from = from as usize;
        let item = items.get(from).ok_or(NetError::PlaylistChanged)?;
        let entry = item.playlist_item_id.as_deref().filter(|s| !s.is_empty()).ok_or(NetError::PlaylistChanged)?;
        let path = format!("Playlists/{}", segment(id));
        if items.iter().filter(|i| i.playlist_item_id.as_deref() == Some(entry)).nth(1).is_some() {
            // Jellyfin 12 can reuse PlaylistItemId for every copy of a song. DELETE would
            // remove them all. Replace only if we can see the entire list, still in that order.
            let all: nori_jellyfin::Playlist = self.get(client, &path, &[]).await?;
            self.same_session(&session)?;
            if all.item_ids != ids {
                return Err(NetError::PlaylistChanged);
            }
            if let Row::Edit(edit) = row {
                match to {
                    Some(to) => rows::remember_move(edit, &ids, from as u32, to),
                    None => edit.remember_removal(&ids),
                }
            }
            let moved = ids.remove(from);
            if let Some(to) = to {
                ids.insert(to as usize, moved);
            }
            self.send(client, Post, &path, &[], Some(json!({"Ids":ids}))).await?;
        } else if let Some(to) = to {
            if let Row::Edit(edit) = row {
                rows::remember_move(edit, &ids, from as u32, to);
            }
            self.send(client, Post, &format!("{path}/Items/{}/Move/{to}", segment(entry)), &[], None).await?;
        } else {
            if let Row::Edit(edit) = row {
                edit.remember_removal(&ids);
            }
            self.send(client, Delete, &format!("{path}/Items"), &[("entryIds", entry.into())], None).await?;
        }
        Ok(())
    }

    pub(super) async fn upload_cover(&self, client: &Client, id: &str, png: &[u8]) -> NetResult<()> {
        let path = format!("Items/{}/Images/Primary", segment(id));
        // Despite image/png, Jellyfin requires the bytes as base64.
        self.upload(client, &path, "image/png", STANDARD.encode(png).into_bytes()).await.map_err(playlist_error)
    }

    pub(super) async fn now_playing(&self, client: &Client, id: &str) -> NetResult<()> {
        let body = json!({"ItemId":id, "PositionTicks":0, "CanSeek":true});
        self.send(client, Post, "Sessions/Playing", &[], Some(body)).await.map(drop)
    }

    pub(super) async fn started(&self, client: &Client, id: &str, sequence: u64) -> NetResult<()> {
        let mut playing = self.playing.lock().await;
        if playing.sequence().is_some_and(|last| last >= sequence) { return Ok(()) }
        let session = self.write_session()?;
        let sent = self.now_playing(client, id).await;
        // Jellyfin may have counted the start before the gateway timed out or
        // the connection dropped. Close that session without adding another play.
        let announced = match &sent {
            Ok(()) | Err(NetError::Http { status: 504 }) => true,
            Err(e) => !e.nothing_sent() && e.outcome() == Outcome::Offline,
        };
        *playing = Playback::Started { sequence, session: Arc::downgrade(&session), announced };
        sent
    }

    pub(super) async fn stopped(&self, client: &Client, id: &str, sequence: u64, heard_ms: u64, counted_at: Option<i64>) -> NetResult<()> {
        let mut playing = self.playing.lock().await;
        if playing.sequence().is_some_and(|last| last > sequence) || matches!(*playing, Playback::Stopped(last) if last == sequence) {
            return Ok(());
        }
        let last = std::mem::replace(&mut *playing, Playback::Stopped(sequence));
        if let Playback::Started { sequence: started, session, announced } = last {
            if started == sequence {
                let Some(session) = session.upgrade() else { return Ok(()) };
                self.same_session(&session)?;
                if announced {
                    // Older Jellyfin releases increment PlayCount on start, and again if the stop
                    // omits PositionTicks. Never replay a stop against a later playback session.
                    let body = json!({"ItemId":id, "PositionTicks":heard_ms.saturating_mul(10_000)});
                    return self.send(client, Post, "Sessions/Playing/Stopped", &[], Some(body)).await.map(drop);
                }
            }
        }
        drop(playing);
        if let Some(at) = counted_at {
            self.change(client, Write::Scrobble { id: id.into(), submission: true, time_ms: Some(at) }).await?;
        }
        Ok(())
    }
}

enum Row<'a> {
    Index(u32),
    Edit(&'a mut nori_model::RowEdit),
}

fn repeatable(write: &Write) -> bool {
    write.repeatable() && !matches!(write, Write::Scrobble { .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{tests::block, Starrable};
    use crate::menus::PlaylistEdit;
    use crate::providers::jellyfin::tests::logged_in;
    use crate::sources::PlaylistChange;
    use crate::transport::{FailureKind, HttpMethod::Get};
    use crate::{ItemKey, Playlist, Song};
    use nori_queue::scrobble::TrackChange;

    fn playlist() -> Playlist {
        Playlist { id: "p".into(), name: "Mix".into(), ..Default::default() }
    }

    fn entries(rows: &[(&str, &str)]) -> String {
        let items: Vec<_> = rows.iter().map(|(id, entry)| json!({"Type":"Audio", "Name":id, "Id":id, "PlaylistItemId":entry})).collect();
        json!({"Items":items, "TotalRecordCount":items.len()}).to_string()
    }

    #[test]
    fn offline_row_edit_targets_its_entry_even_after_an_insertion() {
        let (c, fake) = logged_in();
        fake.fail(FailureKind::Connect);
        let change = PlaylistChange::Edit { songs: vec!["a".into(), "b".into(), "a".into()], index: 2, edit: PlaylistEdit::Remove };
        block(c.clone().playlist_change(playlist(), change)).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);
        fake.answer(&entries(&[("x", "0"), ("a", "1"), ("b", "2"), ("a", "3")]));
        fake.answer("");
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].method, Some(Delete));
        assert!(sent[2].url.ends_with("/Playlists/p/Items?entryIds=3"));
    }

    #[test]
    fn shared_entry_id_never_deletes_both_copies_or_hidden_songs() {
        let (c, fake) = logged_in();
        let change = || PlaylistChange::Edit { songs: vec!["a".into(), "b".into(), "a".into()], index: 0, edit: PlaylistEdit::Remove };
        let page = entries(&[("a", "a"), ("b", "b"), ("a", "a")]);
        fake.answer(&page);
        fake.answer(r#"{"ItemIds":["a","b","hidden","a"]}"#);
        assert!(matches!(block(c.clone().playlist_change(playlist(), change())), Err(NetError::PlaylistChanged)));
        assert!(fake.sent.lock().iter().all(|e| e.method == Some(Get)));
        fake.answer(&page);
        fake.answer(r#"{"ItemIds":["a","b","a"]}"#);
        fake.answer("");
        block(c.clone().playlist_change(playlist(), change())).unwrap();
        let sent = fake.sent.lock();
        let write = sent.last().unwrap();
        assert_eq!(write.method, Some(Post));
        assert!(write.url.ends_with("/Playlists/p"));
        assert_eq!(write.json, Some(json!({"Ids":["b","a"]}).to_string()));
    }

    #[test]
    fn a_rejected_removal_still_targets_the_original_after_an_extra_copy_goes() {
        let (c, fake) = logged_in();
        fake.answer(&entries(&[("a", "1"), ("b", "2"), ("a", "3")]));
        fake.answers.lock().push_back(Ok((429, vec![])));
        let change = PlaylistChange::Edit { songs: vec!["a".into(), "b".into()], index: 0, edit: PlaylistEdit::Remove };
        block(c.clone().playlist_change(playlist(), change)).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);

        fake.answer(&entries(&[("a", "1"), ("b", "2")]));
        fake.answer("");
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent.iter().filter(|r| r.method == Some(Delete) && r.url.ends_with("entryIds=1")).count(), 2);
    }

    #[test]
    fn a_lost_removal_reply_preserves_a_copy_added_before_the_request() {
        for last in ["1", "3"] {
            let (c, fake) = logged_in();
            fake.answer(&entries(&[("a", "1"), ("b", "2"), ("a", last)]));
            if last == "1" {
                fake.answer(r#"{"ItemIds":["a","b","a"]}"#);
            }
            fake.fail(FailureKind::Timeout);
            let change = PlaylistChange::Edit { songs: vec!["a".into(), "b".into()], index: 0, edit: PlaylistEdit::Remove };
            block(c.clone().playlist_change(playlist(), change)).unwrap();
            assert_eq!(c.unsent().unwrap().waiting, 1);

            fake.answer(&entries(&[("b", "2"), ("a", last)]));
            block(c.flush_pending()).unwrap();
            assert_eq!(c.unsent().unwrap().waiting, 0);
            let sent = fake.sent.lock();
            assert_eq!(sent.iter().filter(|r| r.method != Some(Get)).count(), 1);
        }
    }

    #[test]
    fn a_lost_move_reply_does_not_move_the_other_copy_on_retry() {
        let (c, fake) = logged_in();
        let songs = ["a", "b", "a", "c"].map(String::from).to_vec();
        fake.answer(&entries(&[("a", "a"), ("b", "b"), ("a", "a"), ("c", "c")]));
        fake.answer(r#"{"ItemIds":["a","b","a","c"]}"#);
        fake.fail(FailureKind::Timeout);
        block(c.clone().playlist_change(playlist(), PlaylistChange::Move { songs, from: 0, to: 3 })).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);
        assert_eq!(fake.sent.lock()[2].json, Some(json!({"Ids":["b","a","c","a"]}).to_string()));

        // The replacement landed. The first occurrence is now the copy that stayed put.
        fake.answer(&entries(&[("b", "b"), ("a", "a"), ("c", "c"), ("a", "a")]));
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[3].method, Some(Get));
        assert!(sent[3].url.contains("/Playlists/p/Items?"));
    }

    #[test]
    fn playlist_writes_preserve_visibility_and_reject_read_only_changes() {
        let (c, fake) = logged_in();
        fake.answer(r#"{"Id":"p"}"#);
        block(c.write(Write::CreatePlaylist { name: "Mix".into(), song_ids: vec!["a".into()] })).unwrap();
        fake.answer("");
        block(c.write(Write::RenamePlaylist { id: "p".into(), name: "Train".into() })).unwrap();
        fake.answer(&entries(&[("a", "a1"), ("b", "b1")]));
        fake.answer("");
        let change = PlaylistChange::Move { songs: vec!["a".into(), "b".into()], from: 1, to: 0 };
        block(c.clone().playlist_change(playlist(), change)).unwrap();
        fake.answers.lock().push_back(Ok((403, vec![])));
        assert!(matches!(block(c.write(Write::AddToPlaylist { id: "p".into(), song_ids: vec!["a".into()] })), Err(NetError::PlaylistReadOnly)));
        fake.answers.lock().push_back(Ok((404, vec![])));
        assert!(matches!(block(c.write(Write::DeletePlaylist { id: "song".into() })), Err(NetError::Http { status: 404 })));
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent[0].json, Some(json!({"Name":"Mix","Ids":["a"],"MediaType":"Audio","UserId":"uid","IsPublic":false}).to_string()));
        assert_eq!(sent[1].json, Some(json!({"Name":"Train"}).to_string()));
        assert!(sent[3].url.ends_with("/Playlists/p/Items/b1/Move/0"));
        assert!(sent.iter().all(|e| e.method != Some(Delete)));
    }

    #[test]
    fn an_old_jellyfin_write_replays_using_the_current_session() {
        let dir = nori_testdir::TempDir::new("jellyfin-write");
        let path = dir.join("nori.db").display().to_string();
        rusqlite::Connection::open(&path).unwrap().execute_batch(r#"
            CREATE TABLE pending(rowid INTEGER PRIMARY KEY, server TEXT, endpoint TEXT, params TEXT);
            INSERT INTO pending VALUES
              (1, 't', 'jellyfin:change', '[["write","{"]]'),
              (2, 't', 'jellyfin:change', '[["write","{\"Star\":{\"kind\":\"song\",\"id\":\"a\",\"on\":true}}"]]');
        "#).unwrap();
        let (c, fake) = logged_in();
        *c.core.db.lock() = crate::db::open(&path, "t").unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);
        fake.answer("{}");
        block(c.flush_pending()).unwrap();
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, Some(Post));
        assert!(sent[0].url.ends_with("/UserFavoriteItems/a?userId=uid"));
        let damaged: String = c.core.db.lock().query_row("SELECT params FROM pending WHERE rowid=1", [], |r| r.get(0)).unwrap();
        assert_eq!(damaged, r#"[["write","{"]]"#);
    }

    #[test]
    fn offline_favorites_and_plays_replay_in_order_without_a_live_session() {
        let (c, fake) = logged_in();
        let star = |on| Write::Star { kind: Starrable::Playlist, id: "p".into(), on };
        block(c.write(star(true))).unwrap();
        block(c.write(Write::Scrobble { id:"a".into(), submission:true, time_ms:Some(10_000) })).unwrap();
        block(c.write(star(false))).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 3);
        fake.sent.lock().clear();
        for _ in 0..3 { fake.answer("{}"); }
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 3);
        assert_eq!((sent[0].method, sent[2].method), (Some(Post), Some(Delete)));
        assert!(sent[0].url.ends_with("/UserFavoriteItems/p?userId=uid"));
        assert_eq!(sent[0].url, sent[2].url);
        assert!(sent[1].url.ends_with("/UserPlayedItems/a?userId=uid&datePlayed=1970-01-01T00%3A00%3A10Z"));
    }

    #[test]
    fn a_gateway_timeout_cannot_duplicate_a_queued_append() {
        let (c, fake) = logged_in();
        fake.fail(FailureKind::Connect);
        block(c.write(Write::AddToPlaylist { id: "p".into(), song_ids: vec!["a".into()] })).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);
        fake.answers.lock().push_back(Ok((504, vec![])));
        block(c.flush_pending()).unwrap();
        let unsent = c.unsent().unwrap();
        assert_eq!((unsent.waiting, unsent.dropped), (0, 1));
        block(c.flush_pending()).unwrap();
        assert_eq!(fake.sent.lock().len(), 2);
    }

    #[test]
    fn a_partly_sent_append_is_never_replayed_from_the_beginning() {
        let (c, fake) = logged_in();
        let song_ids = (0..=APPEND).map(|i| i.to_string()).collect();
        fake.fail(FailureKind::Connect);
        block(c.write(Write::AddToPlaylist { id: "p".into(), song_ids })).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 1);
        fake.answer("");
        fake.fail(FailureKind::Connect);
        block(c.flush_pending()).unwrap();
        let unsent = c.unsent().unwrap();
        assert_eq!((unsent.waiting, unsent.dropped), (0, 1));
        block(c.flush_pending()).unwrap();
        assert_eq!(fake.sent.lock().len(), 3);
    }

    #[test]
    fn a_gateway_timeout_on_start_cannot_double_count_a_listen() {
        let (c, fake) = logged_in();
        let q = &c.core.session;
        q.register(vec![Song { id: "a".into(), duration: 60, ..Default::default() }]);
        fake.answers.lock().push_back(Ok((504, vec![])));
        fake.answer("");
        // The repeat never connected, so it still needs a separate play.
        fake.fail(FailureKind::Connect);
        fake.answer("{}");
        block(c.scrobble(q.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 10_000, 0)));
        block(c.scrobble(q.scrobble_track(Some(ItemKey::own("a")), TrackChange::Looped, true, 60_000, 70_000, 0)));
        block(c.scrobble(q.scrobble_track(None, TrackChange::Ended, false, 120_000, 130_000, 0)));
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 4);
        assert!(sent[0].url.ends_with("/Sessions/Playing"));
        assert!(sent[1].url.ends_with("/Sessions/Playing/Stopped"));
        assert_eq!(sent[1].json, Some(json!({"ItemId":"a","PositionTicks":600_000_000}).to_string()));
        assert!(sent[2].url.ends_with("/Sessions/Playing"));
        assert!(sent[3].url.contains("/UserPlayedItems/a?"));
    }

    #[test]
    fn a_rate_limited_play_retries_once_when_the_repeat_starts() {
        let (c, fake) = logged_in();
        let q = &c.core.session;
        q.register(vec![Song { id: "a".into(), duration: 60, ..Default::default() }]);
        // The proxy rejects both the start and the earned play at the end.
        for _ in 0..2 { fake.answers.lock().push_back(Ok((429, vec![]))); }
        for _ in 0..3 { fake.answer(""); }
        block(c.scrobble(q.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 10_000, 0)));
        block(c.scrobble(q.scrobble_track(Some(ItemKey::own("a")), TrackChange::Looped, true, 60_000, 70_000, 0)));
        block(c.scrobble(q.scrobble_track(None, TrackChange::Ended, false, 120_000, 130_000, 0)));
        assert_eq!(c.unsent().unwrap().waiting, 0);
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 5);
        assert!(sent[0].url.ends_with("/Sessions/Playing"));
        assert!(sent[1].url.ends_with("/UserPlayedItems/a?userId=uid&datePlayed=1970-01-01T00%3A00%3A10Z"));
        assert_eq!(sent[2].url, sent[0].url);
        assert_eq!(sent[3].url, sent[1].url);
        assert!(sent[4].url.ends_with("/Sessions/Playing/Stopped"));
    }

    #[test]
    fn late_start_cannot_reopen_or_double_count_a_finished_listen() {
        let (c, fake) = logged_in();
        let q = &c.core.session;
        q.register(vec![Song { id: "a".into(), duration: 60, ..Default::default() }]);
        let start = q.scrobble_track(Some(ItemKey::own("a")), TrackChange::Moved, true, 0, 10_000, 0);
        let stop = q.scrobble_track(None, TrackChange::Ended, false, 60_000, 70_000, 0);
        fake.answer("{}");
        block(c.scrobble(stop));
        block(c.scrobble(start));
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].url.contains("/UserPlayedItems/a?"));
    }

    #[test]
    fn each_announced_listen_stops_once_including_a_skip_and_a_repeat() {
        let (c, fake) = logged_in();
        let q = &c.core.session;
        q.register(vec![Song { id: "a".into(), duration: 60, ..Default::default() }]);
        for _ in 0..4 { fake.answer(""); }
        let track = |why, at| q.scrobble_track(Some(ItemKey::own("a")), why, true, at, at + 1000, 0);
        block(c.scrobble(track(TrackChange::Moved, 0)));
        block(c.scrobble(track(TrackChange::Looped, 60_000)));
        block(c.scrobble(q.scrobble_track(None, TrackChange::Ended, false, 62_000, 63_000, 0)));
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 4);
        for start in [0, 2] {
            assert!(sent[start].url.ends_with("/Sessions/Playing"));
            assert!(sent[start + 1].url.ends_with("/Sessions/Playing/Stopped"));
        }
        assert_eq!(sent[1].json, Some(json!({"ItemId":"a","PositionTicks":600_000_000}).to_string()));
        assert_eq!(sent[3].json, Some(json!({"ItemId":"a","PositionTicks":20_000_000}).to_string()));
    }
}
