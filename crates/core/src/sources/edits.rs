//! A provider may need to read a whole playlist to check its occurrence IDs before editing it.
//! Keep presses in order and show them over screen reads. The provider and the downloader always
//! see the last confirmed page, never a speculative removal.

use std::sync::Arc;

use futures_channel::oneshot;
use parking_lot::Mutex;

use super::{PlaylistChange, PlaylistChanged};
use crate::cache_policy::{Page, Read, Stored};
use crate::client::{Client, NetResult};
use crate::settings::ServerKind;
use crate::{Playlist, PlaylistDetail};

pub(crate) struct Pending {
    edit: Arc<Edit>,
    wake: Option<oneshot::Sender<()>>,
}

struct Edit {
    playlist: Playlist,
    change: PlaylistChange,
}

impl Edit {
    fn detail(&self, detail: &mut PlaylistDetail) -> bool {
        if detail.filling || detail.downloaded || detail.playlist.id != self.playlist.id { return false }
        let songs = &mut detail.songs;
        match &self.change {
            PlaylistChange::Add { songs: adds } => {
                let have = songs.iter().map(|s| s.id.clone()).collect::<std::collections::HashSet<_>>();
                let source = &detail.playlist.source;
                songs.extend(adds.iter().filter(|s| !have.contains(&s.id)).cloned().map(|mut s| {
                    s.source.clone_from(source);
                    s
                }));
            }
            PlaylistChange::Details { name, .. } => {
                detail.playlist.name = name.trim().into();
                return true;
            }
            PlaylistChange::Delete => return false,
            edit => {
                let Some((shown, from, to)) = edit.moved() else { return false };
                // A refresh may already include this edit. Never move a different duplicate.
                if !songs.iter().map(|s| &s.id).eq(shown) || from as usize >= songs.len()
                    || to.is_some_and(|at| at as usize >= songs.len()) {
                    return false;
                }
                let song = songs.remove(from as usize);
                if let Some(at) = to { songs.insert(at as usize, song); }
            }
        }
        let mut p = detail.playlist.clone();
        p.song_count = Some(songs.len() as u32);
        p.duration = songs.iter().fold(0u32, |t, s| t.saturating_add(s.duration));
        *detail = PlaylistDetail { imported: detail.imported, ..PlaylistDetail::new(p, std::mem::take(songs)) };
        true
    }

    fn confirmed(&self, source: &Client) {
        // Row writes already update the confirmed order in Core::playlist_updated.
        let mut count = None;
        if matches!(self.change, PlaylistChange::Add { .. } | PlaylistChange::Details { .. }) {
            source.update_playlist_view(&Read::PlaylistById { id: self.playlist.id.clone() }, |page| {
                let Page::PlaylistPage { v } = page else { return false };
                let changed = self.detail(v);
                if changed { count = v.playlist.song_count; }
                changed
            });
        }
        if !matches!(self.change, PlaylistChange::Move { .. }) {
            source.update_playlist_view(&Read::PlaylistList, |page| {
                let Page::Playlists { v } = page else { return false };
                if !self.list(v, None) { return false }
                if let Some(n) = count {
                    if let Some(p) = v.iter_mut().find(|p| p.id == self.playlist.id) { p.song_count = Some(n); }
                }
                true
            });
        }
    }

    fn list(&self, list: &mut Vec<Playlist>, source: Option<&str>) -> bool {
        let Some(at) = list.iter().position(|p| !p.mixed && p.id == self.playlist.id && p.source.as_deref() == source) else { return false };
        match &self.change {
            PlaylistChange::Delete => { list.remove(at); }
            PlaylistChange::Details { name, .. } => list[at].name = name.trim().into(),
            PlaylistChange::Add { songs } => {
                list[at].song_count = list[at].song_count.map(|n| n.saturating_add(songs.len() as u32));
            }
            PlaylistChange::Edit { songs, edit: crate::menus::PlaylistEdit::Remove, .. } => {
                list[at].song_count = Some(songs.len().saturating_sub(1) as u32);
            }
            _ => return false,
        }
        true
    }
}

/// A reservation belongs to the source, so editing through a group and directly share one order.
/// Dropping the handle before dispatch, or cancelling an in-flight future, also releases the queue.
struct Reservation {
    source: Arc<Client>,
    edit: Arc<Edit>,
    ready: Option<oneshot::Receiver<()>>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut queue = self.source.core.playlist_edits.lock();
        let Some(at) = queue.iter().position(|p| Arc::ptr_eq(&p.edit, &self.edit)) else { return };
        let removed = queue.remove(at);
        if removed.wake.is_none() {
            let next = queue[at..].iter_mut().find(|p| p.edit.playlist.id == self.edit.playlist.id).and_then(|p| p.wake.take());
            drop(queue);
            if let Some(next) = next { let _ = next.send(()); }
        }
    }
}

enum Submission {
    Direct(Box<Edit>),
    Reserved(Reservation),
}

#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct PlaylistWrite {
    client: Arc<Client>,
    state: Mutex<Option<Submission>>,
}

impl Reservation {
    fn current(&self) -> bool {
        self.source.core.playlist_edits.lock().iter().any(|p| Arc::ptr_eq(&p.edit, &self.edit))
    }
}

impl PlaylistWrite {
    fn pending(&self) -> Option<Arc<Edit>> {
        match self.state.lock().as_ref()? {
            Submission::Reserved(r) if r.current() => Some(r.edit.clone()),
            _ => None,
        }
    }

    pub fn preview_detail(&self, detail: &mut PlaylistDetail) -> bool {
        self.pending().is_some_and(|e| !detail.playlist.mixed && detail.playlist.source == e.playlist.source && e.detail(detail))
    }

    pub fn preview_list(&self, list: &mut Vec<Playlist>) -> bool {
        self.pending().is_some_and(|e| e.list(list, e.playlist.source.as_deref()))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl PlaylistWrite {
    /// Whether a local change is ready for the screen to read before sending.
    pub fn preview(&self) -> bool { self.pending().is_some() }

    pub async fn send(&self) -> NetResult<PlaylistChanged> {
        let submission = self.state.lock().take().ok_or_else(|| crate::providers::nowhere("pending playlist edit"))?;
        let mut r = match submission {
            Submission::Direct(edit) => return self.client.clone().playlist_change(edit.playlist, edit.change).await,
            Submission::Reserved(r) => r,
        };
        if let Some(ready) = r.ready.take() { let _ = ready.await; }
        let source = self.client.in_source(&r.edit.playlist.source)?;
        if !Arc::ptr_eq(&source, &r.source) || !r.current() { return Err(crate::transport::NetError::PlaylistChanged) }
        let result = self.client.clone().playlist_change(r.edit.playlist.clone(), r.edit.change.clone()).await?;
        if matches!(result, PlaylistChanged::Done { .. }) && r.current() {
            r.edit.confirmed(&source);
        }
        Ok(result)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Reserve the press before dispatching its network work. Existing local and offline queues
    /// retain their own edit and replay semantics.
    pub fn prepare_playlist_change(self: Arc<Self>, playlist: Playlist, mut change: PlaylistChange) -> Arc<PlaylistWrite> {
        if let PlaylistChange::Add { songs } = &mut change { songs.retain(|s| nori_model::song_starrable(&s.id)); }
        let eligible = !playlist.mixed && playlist.read_only != Some(true) && match &change {
            PlaylistChange::Add { songs } => !songs.is_empty() && crate::menus::playlist_refusal(&playlist, songs).is_none(),
            PlaylistChange::Details { name, cover } => !name.trim().is_empty() && cover.is_none(),
            PlaylistChange::Delete => true,
            _ => change.moved().is_some_and(|(songs, from, to)| (from as usize) < songs.len() && to.is_none_or(|i| (i as usize) < songs.len())),
        };
        let edit = Edit { playlist, change };
        let submission = match self.in_source(&edit.playlist.source) {
            Ok(source) if eligible && source.plugin_edits() => {
                let edit = Arc::new(edit);
                let mut queue = source.core.playlist_edits.lock();
                let (wake, ready) = queue.iter().any(|p| p.edit.playlist.id == edit.playlist.id).then(oneshot::channel).unzip();
                queue.push(Pending { edit: edit.clone(), wake });
                drop(queue);
                Submission::Reserved(Reservation { source, edit, ready })
            }
            _ => Submission::Direct(Box::new(edit)),
        };
        Arc::new(PlaylistWrite { client: self, state: Mutex::new(Some(submission)) })
    }
}

impl Client {
    pub(crate) fn plugin_edits(&self) -> bool {
        let provider = self.core.provider.read();
        matches!(provider.kind, ServerKind::Plugin { .. }) && !provider.hosted
    }

    pub(crate) fn screen_stored(&self, read: &Read) -> NetResult<Stored> {
        let mut stored = self.read_stored(read.clone())?;
        if let Some(page) = &mut stored.page {
            if self.preview_edits(page) { stored.fresh = true; }
        }
        Ok(stored)
    }

    pub(crate) fn preview_edits(&self, page: &mut Page) -> bool {
        if !matches!(page, Page::Playlists { .. } | Page::PlaylistPage { .. }) { return false }
        let edits: Vec<_> = self.core.playlist_edits.lock().iter().map(|p| p.edit.clone()).collect();
        let mut pending = false;
        for edit in edits {
            match page {
                Page::PlaylistPage { v } if v.playlist.id == edit.playlist.id && !v.filling => {
                    edit.detail(v);
                    pending = true;
                }
                Page::Playlists { v } => { pending |= edit.list(v, None); }
                _ => {}
            }
        }
        pending
    }
}
