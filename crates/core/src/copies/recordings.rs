//! The recording heard may come from another member. The selected song and queue stay intact.

use std::collections::{HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

use nori_library::merged::{brainz_id, plain};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::providers::{nowhere, Answer, ResolveStream, StreamParts};
use crate::{ItemKey, Keyed, Song};

#[derive(Default)]
pub(crate) struct Recordings {
    /// Choices last only for this open group. A menu from an earlier profile cannot change it.
    pub(super) originals: HashSet<ItemKey>,
    playing: VecDeque<ItemKey>,
    found: VecDeque<(Track, String)>,
    // A miss during prefetch should not cost another search when that song starts.
    missed: VecDeque<(Track, nori_time::Instant)>,
}

impl Client {
    /// A player opened an alternate, or went back to the original after a failure.
    pub fn recording_opened(&self, id: &ItemKey, alternate: bool) {
        if id.source.is_none() { return }
        let mut state = self.recordings.lock();
        state.playing.retain(|key| key != id);
        if alternate && !state.originals.contains(id) {
            state.playing.push_back(id.clone());
            if state.playing.len() > 8 { state.playing.pop_front(); }
        }
    }

    fn original_index(&self, id: &ItemKey) -> Option<u32> {
        self.core.session.playlist(|p| {
            let at = p.current()?;
            (p.ids().get(at) == Some(id)).then_some(at as u32)
        })
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Only the currently playing item can offer this action.
    pub fn original_available(&self, id: ItemKey) -> bool {
        self.original_index(&id).is_some() && self.recordings.lock().playing.contains(&id)
    }

    /// Keep the original recording for this song in the current group session.
    /// The caller restarts the returned entry, preserving other entries and their order.
    pub fn play_original(&self, id: ItemKey) -> Option<u32> {
        let index = self.original_index(&id)?;
        let mut state = self.recordings.lock();
        let at = state.playing.iter().position(|key| *key == id)?;
        state.playing.remove(at);
        state.originals.insert(id);
        Some(index)
    }
}

/// A plugin's stream is opened only by the player. There is no queue or library row for it.
pub enum PlaybackSource {
    Indexed(ItemKey),
    Lookup { address: String, resolver: Arc<dyn ResolveStream> },
}

pub(super) fn compatible(a: &Song, b: &Song) -> bool {
    use nori_model::ExplicitStatus::Explicit;
    (a.explicit_status == Explicit) == (b.explicit_status == Explicit)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Track {
    id: ItemKey,
    title: String,
    artist: String,
    album: String,
    seconds: u32,
    recording: Option<String>,
    explicit: bool,
}

impl Track {
    fn new(song: &Song) -> Self {
        Self {
            id: song.key(), title: plain(&song.title), artist: plain(&song.artist), album: plain(&song.album),
            seconds: song.duration, recording: brainz_id(&song.music_brainz_id),
            explicit: song.explicit_status == nori_model::ExplicitStatus::Explicit,
        }
    }

    fn accepts(&self, candidate: &Song) -> bool {
        if candidate.id.trim().is_empty() || candidate.duration == 0 || self.seconds.abs_diff(candidate.duration) > 2
            || self.explicit != (candidate.explicit_status == nori_model::ExplicitStatus::Explicit)
            || self.title != plain(&candidate.title) || self.artist != plain(&candidate.artist) {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.recording, brainz_id(&candidate.music_brainz_id)) {
            return *a == b;
        }
        let album = plain(&candidate.album);
        self.album.is_empty() || album.is_empty() || self.album == album
    }

    fn unique(&self, songs: &[Song]) -> Option<String> {
        let mut hits = songs.iter().filter(|s| self.accepts(s));
        let id = &hits.next()?.id;
        hits.all(|s| s.id == *id).then(|| id.clone())
    }
}

type Members = Vec<(String, Arc<Client>)>;

/// Holds the actual plugin address for range reads and refusal notifications. Expiring URLs
/// never enter the match cache. Calls to the resolver run on the stream loader's thread.
struct Lookup {
    group: Weak<Client>,
    track: Track,
    address: String,
    members: Members,
    selected: parking_lot::Mutex<Option<Selected>>,
}

#[derive(Clone)]
struct Selected {
    member: String,
    client: Arc<Client>,
    address: String,
    resolver: Arc<dyn ResolveStream>,
}

impl Client {
    pub(super) fn lookup_allowed(&self, member: &str, client: &Client) -> bool {
        !self.offline() && !self.offline_mode() && !client.offline()
            && !(self.metered() && client.wifi_only()) && self.core.still_has(member)
    }

    pub(super) fn plugin_lookup(&self, song: Song, members: Members) -> Option<PlaybackSource> {
        if members.is_empty() { return None }
        let track = Track::new(&song);
        if track.title.is_empty() || track.artist.is_empty() || track.seconds == 0 { return None }
        if self.recordings.lock().missed.iter().any(|(t, at)| *t == track && at.elapsed().as_secs() < 30) {
            return None;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        track.hash(&mut hasher);
        let address = format!("nori-recording:{:x}", hasher.finish());
        let resolver = Arc::new(Lookup {
            group: self.me.clone(), track, address: address.clone(), members, selected: Default::default(),
        });
        Some(PlaybackSource::Lookup { address, resolver })
    }

    /// The provider's search endpoint directly. A playback query must not add suggestions,
    /// save a search, stitch in local results or index any of the songs returned.
    async fn lookup_song(&self, track: &Track) -> Option<String> {
        if let Some((_, id)) = self.recordings.lock().found.iter().find(|(t, _)| t == track) {
            return Some(id.clone());
        }
        let read = Read::Search { query: format!("{} {}", track.title, track.artist), songs: 8, albums: 0, artists: 0 };
        let Some(Answer::Page(page)) = self.core.provider().read(self, read).await.ok()? else { return None };
        let Page::Found { v } = *page else { return None };
        track.unique(&v.songs)
    }
}

impl Lookup {
    // A skip may have changed the queue while the provider was searching.
    fn requested(&self, group: &Client) -> bool {
        group.core.session.playlist(|p| {
            let Some(i) = p.current() else { return false };
            [Some(i), p.next_of(i, p.repeat())].into_iter().flatten().any(|at| p.ids().get(at) == Some(&self.track.id))
        }) && !group.recordings.lock().originals.contains(&self.track.id)
    }

    async fn choose(&self, group: &Client) -> Option<(String, Arc<Client>, String)> {
        for (member, client) in &self.members {
            if !group.lookup_allowed(member, client) { continue }
            if let Some(id) = client.lookup_song(&self.track).await {
                return Some((member.clone(), client.clone(), id));
            }
        }
        None
    }

    fn open(&self) -> NetResult<String> {
        let missing = || nowhere("unique recording");
        let group = self.group.upgrade().ok_or_else(missing)?;
        if !self.requested(&group) { return Err(missing()) }
        let selected = self.selected.lock().clone();
        if let Some(selected) = selected {
            if !group.lookup_allowed(&selected.member, &selected.client) { return Err(missing()) }
            return selected.resolver.resolve(&selected.address).ok_or_else(missing)?;
        }
        // One budget across all opted-in members, including stalled or unavailable plugins.
        let search = Box::pin(self.choose(&group));
        let deadline = Box::pin(crate::sources::after(nori_time::Duration::from_millis(850)));
        let futures_util::future::Either::Left((Some((member, client, id)), _)) =
            crate::transport::block_on(futures_util::future::select(search, deadline)) else {
                let mut state = group.recordings.lock();
                if state.missed.len() >= 8 { state.missed.pop_front(); }
                state.missed.push_back((self.track.clone(), nori_time::Instant::now()));
                return Err(missing());
            };
        if !group.lookup_allowed(&member, &client) || !self.requested(&group) {
            return Err(missing());
        }
        let provider = client.core.provider();
        let resolver = provider.resolver(&client).ok_or_else(missing)?;
        let address = provider.stream(&client, id.clone(), client.streaming_quality(group.metered())).url;
        let result = resolver.resolve(&address).ok_or_else(missing)?;
        {
            let mut state = client.recordings.lock();
            state.found.retain(|(t, _)| *t != self.track);
            if result.is_ok() {
                if state.found.len() >= 128 { state.found.pop_front(); }
                state.found.push_back((self.track.clone(), id));
            }
        }
        let url = result?;
        *self.selected.lock() = Some(Selected { member, client, address, resolver });
        Ok(url)
    }
}

impl ResolveStream for Lookup {
    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        (address == self.address).then(|| self.open())
    }

    fn parts(&self, address: &str) -> Option<StreamParts> {
        if address != self.address { return None }
        let chosen = self.selected.lock();
        let selected = chosen.as_ref()?;
        selected.resolver.parts(&selected.address)
    }

    fn refused(&self, address: &str) -> bool {
        if address != self.address { return false }
        let Some(selected) = self.selected.lock().take() else { return false };
        selected.client.recordings.lock().found.retain(|(t, _)| *t != self.track);
        selected.resolver.refused(&selected.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::ExplicitStatus;

    #[test]
    fn only_a_unique_recording_can_replace_the_selected_song() {
        let song = Song { id: "original".into(), title: "Long Way".into(), artist: "Ada".into(), album: "Night".into(),
            duration: 183, music_brainz_id: Some("abc".into()), ..Default::default() };
        let track = Track::new(&song);
        let found = Song { id: "found".into(), title: " LONG   WAY ".into(), duration: 185, ..song.clone() };
        assert_eq!(track.unique(&[found.clone(), found.clone()]).as_deref(), Some("found"));
        assert!(track.unique(&[song, found.clone()]).is_none());
        for wrong in [
            Song { duration: 186, ..found.clone() },
            Song { title: "Long Way (live)".into(), ..found.clone() },
            Song { artist: "Cover band".into(), ..found.clone() },
            Song { album: "Night (remaster)".into(), music_brainz_id: None, ..found.clone() },
            Song { music_brainz_id: Some("def".into()), ..found.clone() },
            Song { explicit_status: ExplicitStatus::Explicit, ..found.clone() },
        ] {
            assert!(track.unique(&[wrong]).is_none());
        }
    }
}
