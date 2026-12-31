//! The recording heard may come from another member. The selected song and queue stay intact.

use std::collections::{HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

use nori_library::merged::{brainz_id, plain};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::providers::{nowhere, Answer, ResolvedRange, ResolveStream, StreamParts};
use crate::{ItemKey, Keyed, Song};

/// Why the player returned to the library recording after trying another source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RecordingFallback {
    NoMatch,
    TimedOut,
    Unavailable,
}

/// The source actually opened for this queue entry, independent of the catalog metadata.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RecordingInfo {
    pub label: String,
    pub kind: crate::settings::ServerKind,
    pub fallback: Option<RecordingFallback>,
}

struct Attempt {
    seq: u64,
    member: Result<String, RecordingFallback>,
    // A retry can find a different member before the player switches streams.
    opened: Option<Result<String, RecordingFallback>>,
}

#[derive(Default)]
pub(crate) struct Recordings {
    /// Choices last only for this open group. A menu from an earlier profile cannot change it.
    pub(super) originals: HashSet<ItemKey>,
    playing: VecDeque<ItemKey>,
    attempts: VecDeque<Attempt>,
    found: VecDeque<(Track, String)>,
    // Like a hit, a miss belongs to the plugin client that answered. Keep it for this entry only.
    missed: VecDeque<(Track, u64)>,
}

impl Client {
    // A lookup can finish for the next track while the current one is playing.
    // The engine, not the lookup, confirms which recording actually opened.
    pub(super) fn attempted(&self, seq: u64, member: Result<String, RecordingFallback>) {
        let mut state = self.recordings.lock();
        if let Some(a) = state.attempts.iter_mut().find(|a| a.seq == seq) {
            a.member = member;
        } else {
            if state.attempts.len() >= 8 { state.attempts.pop_front(); }
            state.attempts.push_back(Attempt { seq, member, opened: None });
        }
    }

    /// A player opened an alternate, or went back to the original after a failure.
    pub fn recording_opened(&self, id: &ItemKey, alternate: bool) {
        if id.source.is_none() { return }
        let seq = self.requested_entry(id);
        let mut state = self.recordings.lock();
        if let Some(a) = state.attempts.iter_mut().find(|a| Some(a.seq) == seq) {
            a.opened = if alternate {
                a.member.as_ref().ok().cloned().map(Ok)
            } else {
                Some(Err(a.member.as_ref().err().copied().unwrap_or(RecordingFallback::Unavailable)))
            };
        }
        state.playing.retain(|key| key != id);
        if alternate && !state.originals.contains(id) {
            state.playing.push_back(id.clone());
            if state.playing.len() > 8 { state.playing.pop_front(); }
        }
    }

    fn original_index(&self, id: &ItemKey) -> Option<u32> {
        // A missing local file may be why we opened the alternate. Recheck
        // when the action is pressed too, in case the drive was unplugged.
        let source = self.core.source(id.source.as_ref()?)?;
        if source.core.owns_local_files() && !self.source_file(id).is_some_and(|file| file.available()) {
            return None;
        }
        self.core.session.playlist(|p| {
            let at = p.current()?;
            (p.ids().get(at) == Some(id)).then_some(at as u32)
        })
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Group playback details for the current queue occurrence. Omit a source
    /// while still searching, or when no alternate was attempted.
    pub fn recording_info(&self, id: ItemKey) -> Option<RecordingInfo> {
        let library = id.source.as_ref()?;
        let seq = self.core.session.playlist(|p| {
            let at = p.current()?;
            (p.ids().get(at) == Some(&id)).then_some(p.seqs()[at])
        })?;
        let (source, fallback) = {
            let state = self.recordings.lock();
            let a = state.attempts.iter().find(|a| a.seq == seq)?;
            if state.originals.contains(&id) {
                (library.clone(), None)
            } else {
                match a.opened.as_ref()? {
                    Ok(member) => (member.clone(), None),
                    Err(reason) => (library.clone(), Some(*reason)),
                }
            }
        };
        self.core.session.settings.with_prefs(|p| {
            let group = p.active_server()?.clone();
            let member = crate::settings::group_playback_choices(p.servers.clone(), group).into_iter().find(|m| m.id == source)?;
            Some(RecordingInfo { label: member.label, kind: member.kind, fallback })
        }).flatten()
    }

    /// Only the currently playing item can offer this action.
    pub fn original_available(&self, id: ItemKey) -> bool {
        if !self.recordings.lock().playing.contains(&id) { return false }
        self.original_index(&id).is_some()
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
    use nori_model::ExplicitStatus::{Clean, Explicit};
    // Local file tags often omit this field. Only a known conflict rules out an indexed copy.
    !matches!((a.explicit_status, b.explicit_status), (Explicit, Clean) | (Clean, Explicit))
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
    pub(super) fn lookup_allowed(&self, member: &str, client: &Arc<Client>) -> bool {
        !self.offline() && !self.offline_mode() && !client.offline() && !client.offline_mode()
            && !(self.metered() && client.wifi_only()) && self.core.still_has(member)
            && self.core.source(member).is_some_and(|open| Arc::ptr_eq(&open, client))
    }

    pub(super) fn requested_entry(&self, id: &ItemKey) -> Option<u64> {
        self.core.session.playlist(|p| {
            let i = p.current()?;
            if p.ids().get(i) == Some(id) { return Some(p.seqs()[i]) }
            let next = p.playable_from(p.next_of(i, p.repeat())?, |at| self.core.session.skips(p, at));
            (p.ids().get(next) == Some(id)).then(|| p.seqs()[next])
        })
    }

    fn missed_recording(&self, track: &Track, seq: u64) -> bool {
        self.recordings.lock().missed.iter().any(|(t, entry)| *entry == seq && t == track)
    }

    pub(super) fn plugin_lookup(&self, song: Song, members: Members) -> Option<PlaybackSource> {
        if members.is_empty() { return None }
        let track = Track::new(&song);
        if track.title.is_empty() || track.artist.is_empty() || track.seconds == 0 { return None }
        if let Some(seq) = self.requested_entry(&track.id) {
            if members.iter().all(|(_, client)| client.missed_recording(&track, seq)) { return None }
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
    async fn lookup_song(&self, track: &Track) -> NetResult<Option<String>> {
        if let Some((_, id)) = self.recordings.lock().found.iter().find(|(t, _)| t == track) {
            return Ok(Some(id.clone()));
        }
        let read = Read::Search { query: format!("{} {}", track.title, track.artist), songs: 8, albums: 0, artists: 0 };
        let Some(Answer::Page(page)) = self.core.provider().recording_search(self, read).await? else { return Err(nowhere("recording search")) };
        let Page::Found { v } = *page else { return Err(nowhere("recording search")) };
        Ok(track.unique(&v.songs))
    }
}

impl Lookup {
    // A skip may have changed the queue while the provider was searching.
    fn requested(&self, group: &Client) -> Option<u64> {
        let seq = group.requested_entry(&self.track.id)?;
        (!group.recordings.lock().originals.contains(&self.track.id)).then_some(seq)
    }

    async fn choose(&self, group: &Client, seq: u64) -> NetResult<(String, Arc<Client>, String)> {
        let mut failure = None;
        for (member, client) in &self.members {
            if !group.lookup_allowed(member, client) || client.missed_recording(&self.track, seq) { continue }
            let answer = client.lookup_song(&self.track).await;
            // A skip during one search must also stop the next member's request.
            if self.requested(group) != Some(seq) { return Err(nowhere("unique recording")) }
            if !group.lookup_allowed(member, client) { continue }
            match answer {
                Ok(Some(id)) => return Ok((member.clone(), client.clone(), id)),
                Ok(None) => {
                    let mut state = client.recordings.lock();
                    if state.missed.len() >= 8 { state.missed.pop_front(); }
                    state.missed.push_back((self.track.clone(), seq));
                }
                Err(error) => failure = Some(error),
            }
        }
        Err(failure.unwrap_or_else(|| nowhere("unique recording")))
    }

    fn open(&self, from: Option<u64>) -> NetResult<ResolvedRange> {
        let missing = || nowhere("unique recording");
        let group = self.group.upgrade().ok_or_else(missing)?;
        let seq = self.requested(&group).ok_or_else(missing)?;
        // Resolving a stream URL can itself wait on the network, including for a range read.
        let resolve = |selected: &Selected| {
            let allowed = || group.lookup_allowed(&selected.member, &selected.client);
            if !allowed() { return None }
            let result = match from {
                Some(offset) => selected.resolver.resolve_at(&selected.address, offset)?,
                None => selected.resolver.resolve(&selected.address)?.map(|url| ResolvedRange { url, parts: None, wait: std::time::Duration::ZERO }),
            };
            (self.requested(&group) == Some(seq) && allowed()).then_some(result)
        };
        let selected = self.selected.lock().clone();
        if let Some(selected) = selected {
            return resolve(&selected).ok_or_else(missing)?;
        }
        // One budget across all opted-in members, including stalled or unavailable plugins.
        let search = Box::pin(self.choose(&group, seq));
        let deadline = Box::pin(crate::sources::after(nori_time::Duration::from_millis(850)));
        let futures_util::future::Either::Left((answer, _)) =
            crate::transport::block_on(futures_util::future::select(search, deadline)) else {
                group.attempted(seq, Err(RecordingFallback::TimedOut));
                return Err(missing());
            };
        let (member, client, id) = answer.inspect_err(|_| {
            let missed = self.members.iter().all(|(_, c)| c.missed_recording(&self.track, seq));
            group.attempted(seq, Err(if missed { RecordingFallback::NoMatch } else { RecordingFallback::Unavailable }));
        })?;
        group.attempted(seq, Ok(member.clone()));
        let provider = client.core.provider();
        let resolver = provider.resolver(&client).ok_or_else(missing)?;
        let address = provider.stream(&client, id.clone(), client.streaming_quality(group.metered())).url;
        let selected = Selected { member, client, address, resolver };
        let result = resolve(&selected).ok_or_else(missing)?;
        {
            let mut state = selected.client.recordings.lock();
            state.found.retain(|(t, _)| *t != self.track);
            if result.is_ok() {
                if state.found.len() >= 128 { state.found.pop_front(); }
                state.found.push_back((self.track.clone(), id));
            }
        }
        let url = result?;
        *self.selected.lock() = Some(selected);
        Ok(url)
    }
}

impl ResolveStream for Lookup {
    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        (address == self.address).then(|| self.open(None).map(|src| src.url))
    }

    fn resolve_at(&self, address: &str, from: u64) -> Option<NetResult<ResolvedRange>> {
        (address == self.address).then(|| self.open(Some(from)))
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
