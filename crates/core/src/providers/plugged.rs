//! The open profile as plugins reach it (`nori_plugins::Library`): its queue, its library through the
//! profile's client, and its Subsonic API signed here. Every client hands the profile's client over
//! with [`Kinds::open_client`], so a plugin's session reads the same queue and library on each.

use std::sync::{Arc, Weak};

use nori_model::Song;
use nori_net::requests::{Starrable, Write};
use nori_net::transport::NetError;
use nori_plugins::wit::types as t;
use nori_plugins::{Found, ItemKind, Library, Profile, Repeat};

use crate::cache_policy::{Page, Read};
use crate::client::Client;
use crate::providers::Kinds;

/// The profile's client, held weakly: a plugin never keeps a closed profile open.
struct Opened(Weak<Client>);

fn failed(e: NetError) -> t::Error {
    let kind = match &e {
        NetError::Transport { kind: nori_net::transport::FailureKind::Timeout, .. } => t::ErrorKind::Timeout,
        NetError::Transport { .. } => t::ErrorKind::Network,
        NetError::Http { status: 401 | 403 } => t::ErrorKind::Unauthorized,
        NetError::Http { status: 404 } | NetError::Api { code: 70, .. } => t::ErrorKind::NotFound,
        NetError::Api { code: 40 | 41 | 50, .. } => t::ErrorKind::Unauthorized,
        NetError::PlaylistReadOnly | NetError::PlaylistChanged | NetError::LibraryUnconfirmed => t::ErrorKind::Refused,
        NetError::Http { .. } | NetError::Api { .. } => t::ErrorKind::Refused,
        NetError::Parse { .. } => t::ErrorKind::Parse,
        NetError::Db { .. } | NetError::LocalScan { .. } => t::ErrorKind::Other,
    };
    t::Error { kind, detail: e.to_string() }
}

fn closed() -> t::Error {
    t::Error { kind: t::ErrorKind::Network, detail: "the profile closed".into() }
}

impl Opened {
    fn client(&self) -> Result<Arc<Client>, t::Error> {
        self.0.upgrade().ok_or_else(closed)
    }

    fn read(&self, read: Read) -> Result<Page, t::Error> {
        let c = self.client()?;
        nori_tasks::block_on(c.read_now(read)).map_err(failed)
    }
}

impl Library for Opened {
    fn profile(&self) -> Option<Profile> {
        let c = self.0.upgrade()?;
        let p = c.core.session.settings.current()?;
        let s = p.servers.iter().find(|s| s.id == p.active_server_id)?;
        Some(Profile { id: s.id.clone(), kind: s.kind.id().to_string(), name: s.name.clone(), members: s.members.clone() })
    }

    fn server_urls(&self) -> Vec<String> {
        let Some(p) = self.0.upgrade().and_then(|c| c.core.session.settings.current()) else { return Vec::new() };
        crate::settings::server_urls(&p.servers, &p.active_server_id)
    }

    fn queue(&self, start: u32, count: u32) -> Vec<Song> {
        let Some(c) = self.0.upgrade() else { return Vec::new() };
        let q = &c.core.session;
        let ids: Vec<crate::ItemKey> = q.playlist(|p| p.ids().iter().skip(start as usize).take(count as usize).cloned().collect());
        q.songs(ids)
    }

    fn queue_length(&self) -> u32 {
        self.0.upgrade().map_or(0, |c| c.core.session.playlist(|p| p.ids().len() as u32))
    }

    fn queue_rev(&self) -> u64 {
        self.0.upgrade().map_or(0, |c| c.core.session.rev())
    }

    fn shuffle(&self) -> bool {
        self.0.upgrade().is_some_and(|c| c.core.session.shuffle_shown())
    }

    fn repeat(&self) -> Repeat {
        // media3's numbering, as the queue keeps it.
        match self.0.upgrade().map_or(0, |c| c.core.session.playlist(|p| p.repeat())) {
            1 => Repeat::One,
            2 => Repeat::All,
            _ => Repeat::Off,
        }
    }

    fn queued(&self, key: &crate::ItemKey) -> Option<Song> {
        self.0.upgrade()?.core.session.song(key)
    }

    fn songs(&self, ids: &[String]) -> Result<Vec<Song>, t::Error> {
        let c = self.client()?;
        ids.iter()
            .map(|id| match c.core.session.song(&crate::ItemKey::own(id)) {
                Some(s) => Ok(s),
                None => match self.read(Read::SongById { id: id.clone() })? {
                    Page::OneSong { v: Some(s) } => Ok(s),
                    _ => Err(t::Error { kind: t::ErrorKind::NotFound, detail: id.clone() }),
                },
            })
            .collect()
    }

    fn search(&self, query: &str, count: u32) -> Result<Vec<Found>, t::Error> {
        let n = count as i32;
        let Page::Found { v } = self.read(Read::Search { query: query.into(), songs: n, albums: n, artists: n })? else { return Ok(Vec::new()) };
        let songs = v.songs.into_iter().map(|s| Found::Song(Box::new(s)));
        let albums = v.albums.into_iter().map(Found::Album);
        let artists = v.artists.into_iter().map(Found::Artist);
        Ok(songs.chain(albums).chain(artists).chain(v.playlists.into_iter().map(Found::Playlist)).take(count as usize).collect())
    }

    fn lookup(&self, kind: ItemKind, id: &str) -> Result<Found, t::Error> {
        let id = id.to_string();
        let not_found = || t::Error { kind: t::ErrorKind::NotFound, detail: String::new() };
        match (kind, self.read(lookup_read(kind, id))?) {
            (ItemKind::Song, Page::OneSong { v: Some(s) }) => Ok(Found::Song(Box::new(s))),
            (ItemKind::Album, Page::AlbumPage { v }) => Ok(Found::Album(v.album)),
            (ItemKind::Artist, Page::ArtistPage { v }) => Ok(Found::Artist(v.artist)),
            (ItemKind::Playlist, Page::PlaylistPage { v }) => Ok(Found::Playlist(v.playlist)),
            _ => Err(not_found()),
        }
    }

    fn songs_of(&self, kind: ItemKind, id: &str) -> Result<Vec<Song>, t::Error> {
        let id = id.to_string();
        match kind {
            ItemKind::Song => self.songs(&[id]),
            ItemKind::Artist => {
                let Page::ArtistPage { v } = self.read(Read::ArtistById { id })? else { return Err(t::Error { kind: t::ErrorKind::NotFound, detail: String::new() }) };
                match crate::library::artist_top_songs(v.artist, !v.songs.is_empty()) {
                    Some(top) => Ok(self.read(top)?.songs()),
                    None => Ok(v.songs),
                }
            }
            _ => Ok(self.read(lookup_read(kind, id))?.songs()),
        }
    }

    fn star(&self, kind: ItemKind, id: &str, on: bool) -> Result<(), t::Error> {
        let kind = match kind {
            ItemKind::Song => Starrable::Song,
            ItemKind::Album => Starrable::Album,
            ItemKind::Artist => Starrable::Artist,
            ItemKind::Playlist => return Err(t::Error { kind: t::ErrorKind::Unsupported, detail: "a playlist has no star".into() }),
        };
        let c = self.client()?;
        nori_tasks::block_on(c.star(kind, id.to_string(), on, Arc::new(Unshown))).map_err(failed)
    }

    fn add_to_playlist(&self, playlist: &str, ids: &[String]) -> Result<(), t::Error> {
        let c = self.client()?;
        nori_tasks::block_on(c.write(Write::AddToPlaylist { id: playlist.to_string(), song_ids: ids.to_vec() })).map_err(failed)
    }

    fn subsonic(&self, method: &str, params: &[(String, String)], source: Option<&str>) -> Result<Vec<u8>, t::Error> {
        let own = self.client()?;
        // A group's own core has no server: a call about a member's item goes to that member, any other to
        // its one member with a Subsonic server. Of several none is guessed: the call may write.
        let c = match source {
            Some(id) => own.core.source(id).ok_or_else(|| t::Error { kind: t::ErrorKind::NotFound, detail: "the item's source is no longer the profile's".into() })?,
            None if own.core.is_group() => {
                let mut servers = own.core.others().into_iter().map(|(_, c)| c).filter(|c| c.core.provider().subsonic_api());
                match (servers.next(), servers.next()) {
                    (Some(only), None) => only,
                    _ => own.clone(),
                }
            }
            None => own.clone(),
        };
        if !c.core.provider().subsonic_api() {
            return Err(t::Error { kind: t::ErrorKind::Unsupported, detail: "the profile has no Subsonic API".into() });
        }
        let url = c.core.server.read().url(method, params);
        let body = nori_tasks::block_on(nori_net::transport::get(&*c.transport, url, 0)).map_err(failed)?;
        if method == "setRating" && crate::providers::subsonic::wire::parse(&body).is_ok() {
            if let (Some(id), Some(rating)) = (
                params.iter().find(|(k, _)| k == "id").map(|(_, v)| v.as_str()),
                params.iter().find(|(k, _)| k == "rating").and_then(|(_, v)| v.parse::<u8>().ok()),
            ) {
                c.core.record_rating(id, rating);
                // The profile's screens read ratings from its own core.
                if !Arc::ptr_eq(&c, &own) {
                    own.core.record_rating_optimistic(id, rating);
                }
            }
        }
        Ok(body)
    }

    fn synced_lyrics(&self, song: &Song) -> Option<Vec<(u32, String)>> {
        let c = self.0.upgrade()?;
        let kept = Arc::new(Kept::default());
        nori_tasks::block_on(c.lyrics_found(crate::Keyed::key(song), &c.lyrics_asked(), kept.clone())).ok()?;
        let lyrics = kept.0.lock().take()?;
        Some(lyrics.lines.into_iter().filter(|l| l.start_ms >= 0).map(|l| (l.start_ms as u32, l.text)).collect())
    }
}

fn lookup_read(kind: ItemKind, id: String) -> Read {
    match kind {
        ItemKind::Song => Read::SongById { id },
        ItemKind::Album => Read::AlbumById { id },
        ItemKind::Artist => Read::ArtistById { id },
        ItemKind::Playlist => Read::PlaylistById { id },
    }
}

/// A star a plugin set: the screens read it with the session's marks when they draw next.
struct Unshown;

impl crate::library::StarsShown for Unshown {
    fn moved(&self) {}
}

/// The last synced lyrics a lookup showed.
#[derive(Default)]
struct Kept(parking_lot::Mutex<Option<nori_model::Lyrics>>);

impl nori_lyrics::race::LyricsShown for Kept {
    fn show(&self, pick: nori_lyrics::race::LyricsPick) {
        if pick.lyrics.synced {
            *self.0.lock() = Some(pick.lyrics);
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Kinds {
    /// `client`'s profile is the one open now: plugins' sessions reach it, it makes songs' URLs for
    /// plugins casting them (`media`, held weakly so the profile closes as it would), and those that
    /// hear it are told it opened.
    pub fn open_client(&self, client: Arc<Client>) {
        let Some(p) = &self.plugins else { return };
        p.set_library(Some(Arc::new(Opened(Arc::downgrade(&client)))));
        let media: Arc<dyn nori_plugins::Media> = client.clone();
        p.set_media(Arc::downgrade(&media));
        p.set_transport(Some(client.transport.clone()));
        if p.hears(nori_plugins::Hook::ProfileOpened) {
            let id = Opened(Arc::downgrade(&client)).profile().map(|p| p.id).unwrap_or_default();
            p.profile_opened(id);
        }
    }
}

impl Kinds {
    /// The plugin host, where the client has one.
    pub fn plugins(&self) -> Option<&Arc<nori_plugins::Plugins>> {
        self.plugins.as_ref()
    }
}

impl crate::Core {
    /// The app's language, as a tag: the settings', else the system's.
    pub(crate) fn language(&self) -> String {
        let system = self.kinds.read().locale.read().clone().unwrap_or_else(crate::settings::system_locale_from_env);
        self.session.settings.in_effect(|p| p.language).resolve(&system).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::client;
    use crate::client::NetProfile;
    use nori_plugins::Library;

    #[test]
    fn set_rating_updates_overlay_and_index() {
        let (c, fake) = client(NetProfile { url: "http://h".into(), ..Default::default() });
        crate::db::index(&mut c.core.db.lock(), &[], &[], &[Song { id: "s1".into(), title: "One".into(), ..Default::default() }]).unwrap();
        let opened = Opened(Arc::downgrade(&c));
        fake.answer(r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#);
        opened.subsonic("setRating", &[("id".into(), "s1".into()), ("rating".into(), "4".into())], None).unwrap();
        assert_eq!(c.core.rating("s1", 0), 4);
        assert_eq!(c.core.indexed_song("s1").unwrap().user_rating, 4);
        assert_eq!(c.core.song_shown(Song { id: "s1".into(), ..Default::default() }, None).user_rating, 4);

        // A server error leaves the recorded rating alone.
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"missing"}}}"#);
        opened.subsonic("setRating", &[("id".into(), "s1".into()), ("rating".into(), "1".into())], None).unwrap();
        assert_eq!(c.core.rating("s1", 0), 4);
    }

    /// A group's own core has no server: a rating of a member's song goes to that member's server and
    /// shows on the group's screens (#399).
    #[test]
    fn a_groups_rating_goes_to_the_songs_member() {
        let (g, group_wire) = client(NetProfile::default());
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let (nd, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        crate::db::index(&mut nd.core.db.lock(), &[], &[], &[Song { id: "s1".into(), title: "One".into(), ..Default::default() }]).unwrap();
        g.core.source_added("nd".into(), nd.clone()).unwrap();
        let opened = Opened(Arc::downgrade(&g));

        wire.answer(r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#);
        opened.subsonic("setRating", &[("id".into(), "s1".into()), ("rating".into(), "4".into())], Some("nd")).unwrap();
        assert!(wire.asked().iter().any(|u| u.starts_with("http://nd/rest/setRating") && u.contains("id=s1") && u.contains("rating=4")), "{:?}", wire.asked());
        assert!(group_wire.asked().is_empty());
        assert_eq!(nd.core.indexed_song("s1").unwrap().user_rating, 4);
        assert_eq!(g.core.rating("s1", 0), 4);

        // An item of a member the group no longer has reaches no other server.
        let gone = opened.subsonic("setRating", &[("id".into(), "s1".into()), ("rating".into(), "2".into())], Some("old"));
        assert_eq!(gone.unwrap_err().kind, t::ErrorKind::NotFound);
        assert_eq!(g.core.rating("s1", 0), 4);
    }

    /// A call that names no member's item goes to a group's one Subsonic member; with two, to neither.
    #[test]
    fn a_groups_call_goes_to_its_one_subsonic_member() {
        let (g, group_wire) = client(NetProfile::default());
        g.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let opened = Opened(Arc::downgrade(&g));
        let call = || opened.subsonic("getSimilarSongs2", &[("id".into(), "s1".into())], None);
        g.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        assert_eq!(call().unwrap_err().kind, t::ErrorKind::Unsupported, "no Subsonic member");

        let (nd, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        g.core.source_added("nd".into(), nd).unwrap();
        wire.answer("{}");
        assert_eq!(call().unwrap(), b"{}");
        assert!(wire.asked()[0].starts_with("http://nd/rest/getSimilarSongs2"), "{:?}", wire.asked());

        let (other, other_wire) = client(NetProfile { url: "http://other".into(), ..Default::default() });
        g.core.source_added("other".into(), other).unwrap();
        assert_eq!(call().unwrap_err().kind, t::ErrorKind::Unsupported, "either could be meant");
        assert!(wire.asked().len() == 1 && other_wire.asked().is_empty() && group_wire.asked().is_empty());
    }
}
