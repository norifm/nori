//! A provider of one album and an account behind a password, standing in for a third kind: the core's
//! generic paths (search, pages, play, sign-in) work through it and name no provider.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{AccountState, Answer, FieldSpec, FormField, Provider, ProviderInfo, ResolveStream, SignIn, SignInCopy, SignInResult};
use crate::browse::{profile_rules, ProfileRules};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Starrable, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::Transport;
use crate::{Album, AlbumDetail, Core, SearchResult, Song};

#[derive(Default)]
struct Fake {
    recording_queries: Mutex<Vec<String>>,
    on_search_reply: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    signed_in: Mutex<Option<String>>,
    hearts: Mutex<Vec<String>>,
    /// Home feeds read; each answers with another shelf, as a service's feed does.
    feeds: Mutex<u32>,
    empty_feed: Mutex<bool>,
    home_scope: Mutex<String>,
    /// The source ended the session; and whether the client was told to stop reminding of it.
    ended: Mutex<(bool, bool)>,
    /// Album pages read.
    albums_read: Mutex<u32>,
    /// Its album lists its songs the other way round, as a newer answer might.
    turned: Mutex<bool>,
    extra_song: Mutex<bool>,
    /// Nothing reaches it.
    offline: Mutex<bool>,
    /// Its long playlist's reads, and what holds a read after its first part.
    long_reads: Mutex<u32>,
    own_empty: Mutex<bool>,
    part_held: Mutex<Option<futures_channel::oneshot::Receiver<()>>>,
    /// Others' playlists the account saved, and those its library lists, which follow a save only
    /// while it doesn't list them late (as YouTube lists a save seconds later).
    saved: Mutex<Vec<String>>,
    listed: Mutex<Vec<String>>,
    lists_late: Mutex<bool>,
    opens: Arc<Opens>,
}

/// Signed out, its favorites are kept on this device.
fn rules(signed_in: bool) -> ProfileRules {
    ProfileRules { account: false, playlists: signed_in, indexed: false, remote: false, stars: true, stars_here: !signed_in, scrobbles: signed_in, feed: true, mixes: signed_in, shares: false, share_pages: false, ..profile_rules(false) }
}

fn song(id: &str, title: &str) -> Song {
    Song { id: id.into(), title: title.into(), artist: "Fay".into(), album: "Fakes".into(), album_id: Some("f-al".into()), duration: 60, ..Default::default() }.dressed()
}

fn album_songs() -> Vec<Song> {
    album().songs
}

fn album() -> AlbumDetail {
    AlbumDetail::new(Album { id: "f-al".into(), name: "Fakes".into(), song_count: 2, ..Default::default() }, vec![song("f-1", "One"), song("f-2", "Two")], Vec::new())
}

/// Its long playlist as far as `songs` of it.
fn long(songs: usize) -> Page {
    let all = [song("f-1", "One"), song("f-2", "Two"), song("f-3", "Three")];
    Page::PlaylistPage { v: crate::PlaylistDetail::new(crate::Playlist { id: "f-long".into(), song_count: Some(3), ..Default::default() }, all[..songs].to_vec()) }
}

#[async_trait::async_trait]
impl Provider for Fake {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { kind: ServerKind::default(), fields: vec![FieldSpec { what: FormField::Name, advanced: false }], sign_in: vec![SignIn::Paste], identities: None, sign_in_copy: SignInCopy::Copied }
    }

    fn ready(&self, _: &SavedServer) -> bool {
        true
    }

    async fn check(&self, _: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        Ok(profile)
    }

    fn rules(&self, profile: &SavedServer, _: bool) -> ProfileRules {
        rules(!profile.user.is_empty())
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        core.set_rules(rules(!profile.user.is_empty()));
        Ok(())
    }

    fn artist_pages_list_top_songs(&self) -> bool {
        true
    }

    fn favorites_here(&self) -> bool {
        true
    }

    /// Its account has hearts for songs and saves others' playlists.
    fn keeps_favorites(&self, kind: Starrable) -> bool {
        matches!(kind, Starrable::Song | Starrable::Playlist)
    }

    fn scope(&self, _: &Client, read: &Read) -> String {
        match read {
            Read::HomeFeed => self.home_scope.lock().clone(),
            _ => String::new(),
        }
    }

    async fn read(&self, c: &Client, read: Read) -> NetResult<Option<Answer>> {
        if *self.offline.lock() {
            return Err(crate::transport::NetError::Transport { kind: crate::transport::FailureKind::Connect, detail: None });
        }
        Ok(match read {
            Read::SongPage { offset: 0, count: i32::MAX } => {
                let mut songs = vec![song("saved", "Saved"), song("saved", "Duplicate"), song("ext-skip", "External")];
                if *self.extra_song.lock() { songs.push(song("new", "New")); }
                songs.extend((0..200).map(|i| song(&format!("song-{i}"), "Saved")));
                Some(Page::Found { v: SearchResult { songs, ..Default::default() } })
            }
            Read::StarredItems => {
                let hearts = self.hearts.lock();
                let saved = self.listed.lock().iter().map(|id| someones(id, true)).collect();
                Some(Page::StarredPage { v: crate::Starred::new(Vec::new(), Vec::new(), album().songs.into_iter().filter(|s| hearts.contains(&s.id)).collect()).with_playlists(saved) })
            }
            Read::Search { query, songs: 8, albums: 0, artists: 0 } if query.ends_with(" fay") => {
                let mut songs = album().songs;
                if *self.extra_song.lock() { songs.push(song("f-3", "Three")); }
                songs.retain(|s| format!("{} {}", s.title, s.artist).to_lowercase() == query);
                self.recording_queries.lock().push(query);
                if let Some(reply) = self.on_search_reply.lock().take() { reply(); }
                Some(Page::Found { v: SearchResult { songs, ..Default::default() } })
            }
            Read::Search { query, .. } => {
                let songs = album().songs.into_iter().filter(|s| s.title.to_lowercase().contains(&query)).collect();
                // Fay twice, as YouTube Music lists an artist and the channel of the same name.
                let artists = [("f-ar", "Fay"), ("f-ch", "FAY")].into_iter().filter(|(_, n)| n.to_lowercase().contains(&query.to_lowercase())).map(|(id, n)| crate::Artist { id: id.into(), name: n.into(), ..Default::default() }).collect();
                Some(Page::Found { v: SearchResult { songs, artists, ..Default::default() } })
            }
            // Its artist: Fay, with its two albums.
            Read::ArtistById { id } if id == "f-ar" => {
                let album = |id: &str, name: &str| crate::Album { id: id.into(), name: name.into(), artist: "Fay".into(), ..Default::default() };
                Some(Page::ArtistPage { v: crate::ArtistDetail::new(crate::Artist { id, name: "Fay".into(), ..Default::default() }, vec![album("f-b", "Bravo"), album("f-al", "Fakes")], album_songs()) })
            }
            // Fay's channel, with an album of its own.
            Read::ArtistById { id } if id == "f-ch" => {
                let album = crate::Album { id: "f-ch-al".into(), name: "Covers".into(), artist: "FAY".into(), ..Default::default() };
                Some(Page::ArtistPage { v: crate::ArtistDetail::new(crate::Artist { id, name: "FAY".into(), ..Default::default() }, vec![album], Vec::new()) })
            }
            Read::AlbumById { id } if id == "f-al" => {
                *self.albums_read.lock() += 1;
                let mut v = album();
                if *self.turned.lock() {
                    v = AlbumDetail::new(v.album, v.songs.into_iter().rev().collect(), Vec::new());
                }
                Some(Page::AlbumPage { v })
            }
            Read::PlaylistById { id } if id == "f-long" => {
                *self.long_reads.lock() += 1;
                Some(long(3))
            }
            // Two albums, by name, a page at a time.
            Read::AlbumList { size, offset, .. } => {
                let album = |id: &str, name: &str| crate::Album { id: id.into(), name: name.into(), artist: "Fay".into(), ..Default::default() };
                Some(Page::Albums { v: [album("f-b", "Bravo"), album("f-al", "Fakes")].into_iter().skip(offset.max(0) as usize).take(size.max(0) as usize).collect() })
            }
            // Its one genre, Fakery: its album's songs, a page at a time.
            Read::SongsByGenre { genre, count, offset } if genre == "Fakery" => Some(Page::Songs { v: album_songs().into_iter().skip(offset.max(0) as usize).take(count.max(0) as usize).collect() }),
            // Wide: more songs than one page of a hundred, each account's its own, a page at a time.
            Read::SongsByGenre { genre, count, offset } if genre == "Wide" => {
                let song = |n: usize| crate::Song { id: format!("w-{n}"), title: format!("{} {n}", c.core.id), artist: "Fay".into(), genre: Some("Wide".into()), duration: 100, ..Default::default() };
                Some(Page::Songs { v: (0..WIDE).map(song).skip(offset.max(0) as usize).take(count.max(0) as usize).collect() })
            }
            // Its own playlist names no owner and can't be saved; those it saved name who made them.
            Read::PlaylistList => {
                let own = crate::Playlist { id: "f-own".into(), name: "f-own".into(), ..Default::default() };
                Some(Page::Playlists { v: std::iter::once(own).chain(self.listed.lock().iter().map(|id| someones(id, true))).collect() })
            }
            Read::PlaylistById { id } if id.starts_with("f-other") || id == "f-followed" => {
                let saved = self.saved.lock().contains(&id);
                Some(Page::PlaylistPage { v: crate::PlaylistDetail::new(someones(&id, saved), vec![album().songs.remove(0)]) })
            }
            Read::PlaylistById { id } if id == "f-own" && *self.own_empty.lock() => Some(Page::PlaylistPage { v: crate::PlaylistDetail::new(crate::Playlist { id, ..Default::default() }, vec![]) }),
            Read::PlaylistById { id } if id == "f-own" => Some(Page::PlaylistPage { v: crate::PlaylistDetail::new(crate::Playlist { id, ..Default::default() }, vec![album().songs.remove(0)]) }),
            Read::HomeFeed => {
                Moment::default().await;
                let mut n = self.feeds.lock();
                *n += 1;
                if *self.empty_feed.lock() {
                    return Ok(Some(Answer::Page(Box::new(Page::Feed { v: Vec::new() }))));
                }
                // As a service's may, it lists a song twice, and part of its shelf again under the same title.
                let [one, two] = <[Song; 2]>::try_from(album().songs).expect("two songs");
                let shelf = |songs: Vec<Song>| crate::FeedShelf { title: format!("feed {n}"), songs, ..Default::default() };
                Some(Page::Feed { v: vec![shelf(vec![one.clone(), one]), shelf(vec![two])] })
            }
            _ => None,
        }
        .map(|p| Answer::Page(Box::new(p))))
    }

    /// Show one song before the rest of the playlist or search.
    async fn read_in_parts(&self, client: &Client, read: Read, parts: crate::cache_policy::Parts) -> NetResult<Option<Answer>> {
        let first = match &read {
            Read::PlaylistById { id } if id == "f-long" => Some(long(1)),
            Read::Search { query, .. } if query == "o" => Some(Page::Found { v: SearchResult { songs: vec![song("f-1", "One")], ..Default::default() } }),
            _ => None,
        };
        if let Some(first) = first {
            let _ = parts.unbounded_send(first);
            let held = self.part_held.lock().take();
            if let Some(held) = held {
                let _ = held.await;
            }
        }
        self.read(client, read).await
    }

    async fn write(&self, _: &Client, w: Write) -> NetResult<()> {
        match w {
            Write::Star { kind: Starrable::Song, id, on } if self.signed_in.lock().is_some() => {
                let mut hearts = self.hearts.lock();
                hearts.retain(|h| *h != id);
                if on {
                    hearts.push(id);
                }
                Ok(())
            }
            Write::Star { kind: Starrable::Playlist, id, on } if self.signed_in.lock().is_some() => {
                let mut saved = self.saved.lock();
                saved.retain(|s| *s != id);
                if on {
                    saved.push(id);
                }
                if !*self.lists_late.lock() {
                    *self.listed.lock() = saved.clone();
                }
                Ok(())
            }
            Write::RemoveFromPlaylist { id, .. } if id == "f-long" && self.signed_in.lock().is_some() => Ok(()),
            Write::AddToPlaylist { id, .. } | Write::RenamePlaylist { id, .. }
                if id == "f-own" && self.signed_in.lock().is_some() => Ok(()),
            _ => Err(super::nowhere("write")),
        }
    }

    fn stream(&self, _: &Client, id: String, _: StreamQuality) -> Stream {
        Stream { url: format!("fake:{id}"), quality: "0".into() }
    }

    fn ahead(&self) -> Option<usize> {
        Some(0)
    }

    fn cover_address(&self, _: &Core, cover: &str, size: u32) -> String {
        format!("https://fake.example/cover/{cover}/{size}")
    }

    fn cover_sizes(&self) -> &[u32] {
        &[226, 544, 1200]
    }

    fn resolver(&self, _: &Arc<Client>) -> Option<Arc<dyn ResolveStream>> {
        Some(self.opens.clone())
    }

    async fn sign_in(&self, client: &Client, answer: String) -> SignInResult {
        if answer != "let me in" {
            return SignInResult::Refused;
        }
        *self.signed_in.lock() = Some("Fay".into());
        client.core.set_rules(rules(true));
        SignInResult::SignedIn { name: "Fay".into() }
    }

    fn account(&self, _: &Client) -> AccountState {
        if self.ended.lock().0 {
            return AccountState::Ended;
        }
        if self.signed_in.lock().is_some() { AccountState::SignedIn } else { AccountState::SignedOut }
    }

    fn reminds_to_sign_in(&self, _: &Client) -> bool {
        *self.ended.lock() == (true, false)
    }

    fn stop_reminding(&self, _: &Client) {
        self.ended.lock().1 = true;
    }
}

/// Ready when polled again: a source's answer takes a moment, so reads asked together are on their way together.
#[derive(Default)]
struct Moment(bool);

impl std::future::Future for Moment {
    type Output = ();

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
        if std::mem::replace(&mut self.0, true) {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }
}

/// Someone's playlist `id`, saved or not.
fn someones(id: &str, saved: bool) -> crate::Playlist {
    crate::Playlist { id: id.into(), name: id.into(), owner: Some("someone".into()), starred: Some(saved), ..Default::default() }
}

#[derive(Default)]
struct Opens {
    on_resolve: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl ResolveStream for Opens {
    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        if let Some(open) = self.on_resolve.lock().as_ref() { open(); }
        address.strip_prefix("fake:").map(|id| Ok(format!("https://fake.example/{id}")))
    }

    fn refused(&self, _: &str) -> bool {
        false
    }
}

/// A client over the fake provider, as a profile's other source `id` in the database at `db` (empty: one
/// in memory).
/// How many songs each account has in genre Wide.
pub(crate) const WIDE: usize = 150;

pub(crate) fn source(db: String, id: &str) -> Arc<Client> {
    tests::fake_in(db, id).0
}

/// A client over the fake provider whose addresses resolve only once the sender returned is dropped.
pub(crate) fn resolving_held() -> (Arc<Client>, std::sync::mpsc::Sender<()>) {
    let (c, fake) = tests::fake_in(String::new(), "fake");
    let (release, held) = std::sync::mpsc::channel();
    *fake.opens.on_resolve.lock() = Some(Box::new(move || { let _ = held.recv(); }));
    (c, release)
}

/// [`source`], its account's favorites the songs `hearts`.
pub(crate) fn source_hearting(db: String, id: &str, hearts: &[&str]) -> Arc<Client> {
    let (c, fake) = tests::fake_in(db, id);
    *fake.hearts.lock() = hearts.iter().map(|h| h.to_string()).collect();
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::client::tests::{block, Fake as Wire};

    /// A client over the fake provider, its network a scripted transport no test answers.
    pub(super) fn fake() -> (Arc<Client>, Arc<Fake>) {
        fake_at(String::new())
    }

    /// [`fake`] over the database at `db` (empty: one in memory).
    fn fake_at(db: String) -> (Arc<Client>, Arc<Fake>) {
        fake_in(db, "fake")
    }

    /// [`fake_at`], its rows those of server `id`.
    pub(crate) fn fake_in(db: String, id: &str) -> (Arc<Client>, Arc<Fake>) {
        let core = Core::new(db, id.into(), Default::default()).unwrap();
        let followed = vec!["f-followed".to_string()];
        let provider = Arc::new(Fake { saved: Mutex::new(followed.clone()), listed: Mutex::new(followed), ..Fake::default() });
        core.install(ServerKind::default(), provider.clone());
        core.configure_profile(SavedServer::default()).unwrap();
        (Client::new(core, Arc::new(Wire::default()), Default::default()), provider)
    }

    fn service(id: &str) -> SavedServer {
        SavedServer { id: id.into(), kind: ServerKind::Plugin { id: format!("fm.nori.{id}") }, ..Default::default() }
    }

    fn playback_group(db: &str, plugins: &[&str]) -> Arc<Client> {
        use crate::settings::{group_playback_choices, StoredPrefs};
        let core = Core::new(db.into(), "group".into(), Arc::default()).unwrap();
        let members = std::iter::once("a").chain(plugins.iter().copied()).map(String::from).collect::<Vec<_>>();
        let group = SavedServer { id: "group".into(), kind: ServerKind::Group, playback_only: members[1..].to_vec(), members, ..Default::default() };
        let profiles = std::iter::once(group.clone()).chain(group.members.iter().map(|id| service(id))).collect::<Vec<_>>();
        let choices = group_playback_choices(profiles.clone(), group.clone());
        assert!(choices[1].on && !choices[0].enabled);
        assert_eq!(choices[1].label, "B");
        core.session.settings.open(db).unwrap();
        core.session.settings.change(|p| StoredPrefs { active_server_id: "group".into(), servers: profiles, ..p.clone() }).unwrap();
        core.configure_profile(group).unwrap();
        let (a, first) = fake_in(db.into(), "a");
        a.core.install(service("a").kind, first);
        core.source_added("a".into(), a).unwrap();
        Client::new(core, Arc::new(Wire::default()), Default::default())
    }

    fn playback_member(g: &Client, db: &str, id: &str) -> (Arc<Fake>, Arc<Wire>) {
        let core = Core::new(db.into(), id.into(), Arc::new(nori_queue::Session::new(g.session().settings.clone()))).unwrap();
        let wire = Arc::new(Wire::default());
        let provider = Arc::new(Fake::default());
        core.install(service(id).kind, provider.clone());
        core.configure_profile(service(id)).unwrap();
        g.core.source_added(id.into(), Client::new(core, wire.clone(), Default::default())).unwrap();
        (provider, wire)
    }

    #[test]
    fn playback_only_misses_apply_only_to_the_clients_that_answered() {
        use crate::{Keyed, PlaybackSource};
        let dir = nori_testdir::TempDir::new("recording-misses");
        let db = dir.join("music.db").display().to_string();
        let g = playback_group(&db, &["b", "c"]);
        let (b, _) = playback_member(&g, &db, "b");
        let (c, wire) = playback_member(&g, &db, "c");
        let original = Song { source: Some("a".into()), ..song("chosen", "Three") };
        let next = Song { source: Some("a".into()), ..song("next", "One") };
        let (key, upcoming) = (original.key(), next.key());
        g.session().register(vec![original, next]);
        g.session().set(vec![key.clone(), upcoming.clone()], Some(0), false, None);
        let lookup = || {
            let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&key) else { panic!("no lookup") };
            (address, resolver)
        };
        *c.extra_song.lock() = true;
        *wire.offline.lock() = true;
        let (address, resolver) = lookup();
        assert!(resolver.resolve(&address).unwrap().is_err());
        assert!(resolver.resolve(&address).unwrap().is_err(), "a retry reuses the same miss");
        assert!(c.recording_queries.lock().is_empty());
        assert!(g.playback_source(&key).is_none());
        assert_eq!(g.recording_info(key.clone()), None, "a search is not an opened stream");
        g.recording_opened(&key, false);
        let info = g.recording_info(key.clone()).unwrap();
        assert_eq!((info.label.as_str(), info.fallback), ("A", Some(crate::RecordingFallback::NoMatch)));
        *wire.offline.lock() = false;
        let (address, resolver) = lookup();
        assert_eq!(resolver.resolve(&address).unwrap().unwrap(), "https://fake.example/f-3");
        assert_eq!(g.recording_info(key.clone()).unwrap(), info, "a retry has not yet changed what plays");
        g.recording_opened(&key, true);
        let info = g.recording_info(key.clone()).unwrap();
        assert_eq!((info.label.as_str(), info.fallback), ("C", None));
        assert_eq!(g.recording_info(upcoming.clone()), None);
        assert_eq!(*c.recording_queries.lock(), ["three fay"]);
        assert_eq!(*b.recording_queries.lock(), ["three fay"]);

        *wire.offline.lock() = true;
        let Some(PlaybackSource::Lookup { address: old, resolver: pending }) = g.playback_source(&upcoming) else { panic!("no lookup") };
        let (reopened, _) = playback_member(&g, &db, "b");
        *reopened.extra_song.lock() = true;
        assert!(pending.resolve(&old).unwrap().is_err());
        assert_eq!(*b.recording_queries.lock(), ["three fay"], "never ask a retired connection");
        let (address, resolver) = lookup();
        assert_eq!(resolver.resolve(&address).unwrap().unwrap(), "https://fake.example/f-3");
        assert_eq!(*reopened.recording_queries.lock(), ["three fay"]);
        assert_eq!(c.recording_queries.lock().len(), 1);
    }

    #[test]
    fn playback_only_late_replies_cannot_start_another_request_after_a_skip() {
        use crate::{Keyed, PlaybackSource};
        let dir = nori_testdir::TempDir::new("recording-skip");
        let db = dir.join("music.db").display().to_string();
        let g = playback_group(&db, &["b", "c"]);
        let (b, wire) = playback_member(&g, &db, "b");
        let (c, _) = playback_member(&g, &db, "c");
        let missing = Song { source: Some("a".into()), ..song("missing", "Missing") };
        let found = Song { source: Some("a".into()), ..song("chosen", "One") };
        let (first, next) = (missing.key(), found.key());
        g.session().register(vec![missing, found]);
        g.session().set(vec![first.clone(), next.clone(), next.clone()], Some(0), false, None);
        let session = g.session().clone();
        *b.on_search_reply.lock() = Some(Box::new(move || session.moved_to(1)));
        let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&first) else { panic!("no lookup") };
        assert!(resolver.resolve(&address).unwrap().is_err());
        assert!(c.recording_queries.lock().is_empty(), "the first song is no longer requested");

        let session = g.session().clone();
        *b.opens.on_resolve.lock() = Some(Box::new(move || session.moved_to(2)));
        let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&next) else { panic!("no lookup") };
        assert!(resolver.resolve(&address).unwrap().is_err(), "same song, different entry");
        b.opens.on_resolve.lock().take();
        assert_eq!(resolver.resolve(&address).unwrap().unwrap(), "https://fake.example/f-1");
        assert_eq!(*b.recording_queries.lock(), ["missing fay", "one fay", "one fay"], "a stale URL never confirmed the match");
        *b.opens.on_resolve.lock() = Some(Box::new(move || *wire.offline.lock() = true));
        assert!(resolver.resolve(&address).unwrap().is_err(), "the connection went offline during a range request");
    }

    #[test]
    fn playback_only_plugin_looks_up_one_song_at_open_and_can_be_bypassed() {
        use crate::{Keyed, PlaybackSource, settings::StoredPrefs};
        let dir = nori_testdir::TempDir::new("recording-lookup");
        let db = dir.join("music.db").display().to_string();
        let g = playback_group(&db, &["b"]);
        let (second, _) = playback_member(&g, &db, "b");
        let b = g.core.source("b").unwrap();
        assert_eq!(g.core.scan_sources().len(), 1);
        assert_eq!(g.core.others().len(), 1);
        let mut original = song("chosen", "One");
        original.source = Some("a".into());
        let key = original.key();
        let session = g.session();
        session.register(vec![original.clone()]);
        session.set(vec![key.clone(), key.clone()], Some(1), false, None);
        let lookup = || {
            let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&key) else { panic!("no lookup") };
            (address, resolver)
        };
        let (address, resolver) = lookup();
        assert!(second.recording_queries.lock().is_empty(), "deciding never searches");
        assert!(!g.original_available(key.clone()));
        session.set(vec![ItemKey::own("skip"), ItemKey::own("next"), key.clone()], Some(0), false, None);
        assert!(resolver.resolve(&address).unwrap().is_err());
        assert!(second.recording_queries.lock().is_empty(), "the song moved beyond prefetch range");
        session.set(vec![key.clone(), key.clone()], Some(1), false, None);
        assert_eq!(resolver.resolve(&address).unwrap().unwrap(), "https://fake.example/f-1");
        assert_eq!(*second.recording_queries.lock(), ["one fay"]);
        assert!(b.core.local_search("one".into(), 5).unwrap().songs.is_empty());
        let (again, next) = lookup();
        assert_eq!(next.resolve(&again).unwrap().unwrap(), "https://fake.example/f-1");
        assert_eq!(second.recording_queries.lock().len(), 1, "same metadata reuses the matched ID");
        session.settings.change(|p| StoredPrefs { offline_mode: true, ..p.clone() }).unwrap();
        assert!(g.playback_source(&key).is_none());
        assert!(next.resolve(&again).unwrap().is_err(), "offline after scheduling");
        session.settings.change(|p| StoredPrefs { offline_mode: false, ..p.clone() }).unwrap();
        next.refused(&again);
        assert_eq!(next.resolve(&again).unwrap().unwrap(), "https://fake.example/f-1");
        assert_eq!(second.recording_queries.lock().len(), 2, "refusal invalidated the match");
        g.recording_opened(&key, true);
        assert!(g.original_available(key.clone()));
        assert_eq!(g.play_original(ItemKey::own("stale")), None);
        assert_eq!(g.play_original(key.clone()), Some(1), "the actual duplicate being heard");
        assert!(!g.original_available(key.clone()));
        assert!(g.playback_source(&key).is_none());
        assert!(next.resolve(&again).unwrap().is_err());
        assert_eq!(session.song(&key).unwrap(), original);
        let mut missing = song("missing", "No Match");
        missing.source = Some("a".into());
        let absent = missing.key();
        session.register(vec![missing]);
        let skipped = Song { source: Some("a".into()), explicit_status: nori_model::ExplicitStatus::Explicit, ..song("explicit", "Two") };
        session.settings.change(|p| StoredPrefs { skip_explicit: true, ..p.clone() }).unwrap();
        session.register(vec![skipped.clone()]);
        session.set(vec![key, skipped.key(), absent.clone()], Some(0), false, None);
        let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&skipped.key()) else { panic!("no lookup") };
        assert!(resolver.resolve(&address).unwrap().is_err());
        assert_eq!(second.recording_queries.lock().len(), 2, "never request the skipped song");
        let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&absent) else { panic!("no lookup") };
        assert!(resolver.resolve(&address).unwrap().is_err());
        assert_eq!(second.recording_queries.lock().last().unwrap(), "no match fay");
        assert!(g.playback_source(&absent).is_none(), "immediate playback after a prefetch miss");
        session.moved_to(2);
        assert!(g.playback_source(&absent).is_none(), "handoff and seek keep the same entry");
        session.set(vec![absent.clone()], Some(0), false, None);
        assert!(g.playback_source(&absent).is_none(), "rebuilding around the playing entry preserves it");
        session.set(vec![ItemKey::own("another"), absent.clone()], Some(0), false, None);
        let Some(PlaybackSource::Lookup { address, resolver }) = g.playback_source(&absent) else { panic!("a new entry may retry") };
        *second.offline.lock() = true;
        assert!(resolver.resolve(&address).unwrap().is_err());
        *second.offline.lock() = false;
        assert!(g.playback_source(&absent).is_some(), "a temporary failure is not a confirmed miss");
    }

    #[test]
    fn download_library_reads_the_account_without_indexing_or_using_stale_songs() {
        let (c, provider) = fake();
        assert!(block(c.clone().prepare_account_downloads()).is_err());
        block(c.sign_in("let me in".into()));
        let mut rules = c.core.rules();
        rules.library_download = crate::settings_pages::LibraryDownload::Account;
        c.core.set_rules(rules);
        let batch = block(c.clone().prepare_account_downloads()).unwrap();
        assert_eq!(batch.ask(None).unwrap().songs, 201);
        assert!(c.core.downloads(false).unwrap().is_empty());
        let queued = batch.queue(false).unwrap();
        assert_eq!(queued.fresh.len(), 201);
        assert_eq!(queued.fresh[0].id, "saved");
        assert!(block(c.clone().prepare_account_downloads()).unwrap().is_empty());
        assert_eq!(c.core.index_size().unwrap().songs, 0);
        *provider.offline.lock() = true;
        assert!(block(c.clone().prepare_account_downloads()).is_err());
        c.core.forget_marks();
        assert!(batch.queue(false).is_err(), "a confirmation from a previous channel is stale");
        *provider.offline.lock() = false;
        provider.ended.lock().0 = true;
        assert!(block(c.clone().prepare_account_downloads()).is_err());
    }

    #[test]
    fn automatic_downloads_follow_additions_and_clear_retires_confirmations() {
        let (original, provider) = fake();
        let wire = Arc::new(Wire::default());
        let c = Client::new(original.core.clone(), wire.clone(), Default::default());
        c.core.session.settings.open("").unwrap();
        block(c.sign_in("let me in".into()));
        let mut rules = c.core.rules();
        rules.library_download = crate::settings_pages::LibraryDownload::Account;
        c.core.set_rules(rules);
        let prepare = || block(c.clone().prepare_account_downloads()).unwrap();
        let sync = || block(c.sync_library_downloads()).unwrap().fresh;
        assert!(sync().is_empty());
        let queued = prepare().queue(false).unwrap();
        assert!(!c.core.auto_download_library());
        let empty = prepare();
        assert!(empty.is_empty());
        empty.queue(true).unwrap();
        assert!(c.core.auto_download_library());
        c.core.download_remove(queued.fresh[0].clone()).unwrap();
        assert!(sync().is_empty(), "a local removal sticks");
        *provider.extra_song.lock() = true;
        *wire.metered.lock() = true;
        assert!(sync().is_empty());
        *wire.metered.lock() = false;
        *provider.offline.lock() = true;
        assert!(block(c.sync_library_downloads()).is_err());
        *provider.offline.lock() = false;
        let added = sync();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].id, "new");
        assert!(sync().is_empty());
        prepare().queue(false).unwrap();
        assert!(c.core.auto_download_library());
        c.core.download_done(added[0].clone()).unwrap();
        c.core.download_playlist("list".into(), vec![song("new", "New")]).unwrap();
        let stale = prepare();
        let ids = block(c.core.downloads_to_clear()).unwrap();
        assert_eq!(ids.len(), 202);
        assert!(!c.core.auto_download_library());
        assert!(stale.queue(true).is_err());
        assert!(nori_transfers::kept::kept(&mut c.core.db.lock()).unwrap().is_empty());
        assert!(c.core.download_finished(&added[0]).unwrap(), "the platform still needs its file name");
        c.core.download_settle(ids.clone(), vec![false; ids.len()]).unwrap();
        assert!(!c.core.has_downloads());
        assert!(sync().is_empty());
    }

    /// Someone's playlist shows a seal, saved or not, and the account's own none. A save or an unsave
    /// shows in the library's playlists and the favourites at once, though the source lists it late; a
    /// source that saves no playlists refuses it and the seal stays.
    #[test]
    fn a_saved_playlist_follows_its_seal_before_the_source_lists_it() {
        use crate::providers::harness::Marked;
        let (c, fake) = fake();
        block(c.sign_in("let me in".into()));
        c.core.provider.write().kind = ServerKind::Plugin { id: "fake".into() };
        *fake.lists_late.lock() = true;
        let lists = || match block(c.cached_or_fetched(Read::PlaylistList)).unwrap() {
            Some(Page::Playlists { v }) => v.into_iter().map(|p| (p.id, p.starred)).collect::<Vec<_>>(),
            p => panic!("{p:?}"),
        };
        let saved = |id: &str| (id.to_string(), Some(true));
        assert_eq!(lists(), [("f-own".into(), None), saved("f-followed")]);
        let Some(Page::PlaylistPage { v }) = block(c.cached_or_fetched(Read::PlaylistById { id: "f-other".into() })).unwrap() else { panic!() };
        assert_eq!(v.playlist.starred, Some(false), "found elsewhere, not saved");

        block(c.star(Starrable::Playlist, "f-other".into(), true, Arc::new(Marked))).unwrap();
        block(c.star(Starrable::Playlist, "f-followed".into(), false, Arc::new(Marked))).unwrap();
        assert_eq!(lists(), [saved("f-other"), ("f-own".into(), None)]);
        let Some(Page::StarredPage { v }) = block(c.cached_or_fetched(Read::StarredItems)).unwrap() else { panic!() };
        assert_eq!(v.playlists.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["f-other"]);
        let Some(Page::PlaylistPage { v }) = block(c.cached_or_fetched(Read::PlaylistById { id: "f-other".into() })).unwrap() else { panic!() };
        assert_eq!(v.playlist.starred, Some(true));
        // Listed now: each once.
        *fake.listed.lock() = fake.saved.lock().clone();
        let Page::Playlists { v } = block(c.read_now_own(Read::PlaylistList)).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["f-own", "f-other"]);

        c.core.provider.write().kind = ServerKind::Subsonic;
        *fake.signed_in.lock() = None;
        assert!(block(c.star(Starrable::Playlist, "f-other-2".into(), true, Arc::new(Marked))).is_err());
        assert!(!c.core.starred(Starrable::Playlist, "f-other-2", false), "refused: the seal stays off");
    }

    /// The account's own playlist, which its source can't save, is sealed on this device: the seal shows
    /// in its list and on its page at once, with when it was made, holds when the profile opens again,
    /// and lets go. Nothing of it reaches the account.
    #[test]
    fn the_accounts_own_playlist_is_sealed_here() {
        use crate::providers::harness::Marked;
        let dir = nori_testdir::TempDir::new("own-playlist-seal");
        let db = dir.join("f.db").display().to_string();
        let open = || {
            let (c, fake) = fake_at(db.clone());
            block(c.sign_in("let me in".into()));
            c.core.provider.write().kind = ServerKind::Plugin { id: "fake".into() };
            c.core.set_rules(crate::browse::ProfileRules { account: true, ..c.core.rules() });
            (c, fake)
        };
        let own = |c: &Client| match block(c.cached_or_fetched(Read::PlaylistList)).unwrap() {
            Some(Page::Playlists { v }) => v.into_iter().find(|p| p.id == "f-own").map(|p| (p.starred, p.starred_at.is_some())).unwrap(),
            p => panic!("{p:?}"),
        };
        let (c, fake) = open();
        assert_eq!(own(&c), (Some(false), false), "a seal to press");
        block(c.star(Starrable::Playlist, "f-own".into(), true, Arc::new(Marked))).unwrap();
        assert_eq!(own(&c), (Some(true), true));
        let Some(Page::PlaylistPage { v }) = block(c.cached_or_fetched(Read::PlaylistById { id: "f-own".into() })).unwrap() else { panic!() };
        assert_eq!(v.playlist.starred, Some(true), "on its page too");
        assert!(!fake.saved.lock().iter().any(|id| id == "f-own"), "not the account's to keep");

        let (again, _) = open();
        again.core.load_favorites_here().unwrap();
        assert_eq!(own(&again), (Some(true), true), "kept on this device");
        block(again.star(Starrable::Playlist, "f-own".into(), false, Arc::new(Marked))).unwrap();
        assert_eq!(own(&again), (Some(false), false));
        assert!(crate::db::favorites::favorites(&again.core.db.lock()).unwrap().is_empty());
    }

    /// Playing an artist whose page lists its top songs plays those at once, reading none of its albums.
    #[test]
    fn an_artist_plays_its_top_songs_without_reading_its_albums() {
        let (c, fake) = fake();
        let songs = block(c.artist_songs_of("f-ar".into())).unwrap();
        assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-1", "f-2"]);
        assert_eq!(*fake.albums_read.lock(), 0);
    }

    #[test]
    fn signing_in_is_offered_again_once_the_session_ended_until_told_to_stop() {
        use crate::providers::flow::{SignInEvent, SignInWhy};
        let (c, fake) = fake();
        assert_eq!(c.sign_in_due(None), None);
        fake.ended.lock().0 = true;
        assert_eq!(c.sign_in_due(None), Some(SignInEvent::Offer { why: SignInWhy::Ended }));
        c.stop_reminding();
        assert_eq!(c.sign_in_due(None), None);
        assert_eq!(c.sign_in_due(Some(super::super::AfterAdding::Remind)), None, "it signs in by pasting, not on a page: nothing follows adding");
    }

    #[test]
    fn search_shows_a_provider_match_before_the_whole_answer() {
        use futures_util::FutureExt;
        let (c, fake) = fake();
        let (go, held) = futures_channel::oneshot::channel();
        *fake.part_held.lock() = Some(held);
        let s = crate::search::SearchSession::new();
        s.typed("o".into());
        let (shown, pages) = std::sync::mpsc::channel();
        let mut ask = std::pin::pin!(s.ask_each(c, "o".into(), |v| shown.send(v.answer).unwrap()));
        assert!(ask.as_mut().now_or_never().is_none());
        let first = pages.try_recv().unwrap();
        assert_eq!(first.result().unwrap().songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-1"]);
        go.send(()).unwrap();
        let answer = block(ask).unwrap().unwrap().answer;
        assert_eq!(answer.result().unwrap().songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-1", "f-2"]);
        assert!(pages.try_recv().is_err());
    }

    /// Search and an album's page come from the provider and are indexed; what it has nothing for is
    /// the empty page, and nothing goes to a Subsonic server.
    #[test]
    fn search_and_pages_come_from_the_provider() {
        let (c, _) = fake();
        let Page::Found { v } = block(c.read_now(Read::Search { query: "two".into(), songs: 10, albums: 10, artists: 10 })).unwrap() else { panic!() };
        assert_eq!(v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-2"]);
        let Some(Page::AlbumPage { v }) = block(c.cached_or_fetched(Read::AlbumById { id: "f-al".into() })).unwrap() else { panic!() };
        assert_eq!(v.songs.len(), 2);
        assert_eq!(c.core.local_search("one".into(), 10).unwrap().songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-1"], "indexed");
        assert!(matches!(block(c.read_now(Read::GenreList)), Ok(Page::Genres { v }) if v.is_empty()));
        assert!(block(c.sync_library()).is_err(), "no server to sync");
    }

    /// Home's feed is read once and kept for the whole session, however long ago; Home's refresh asks
    /// anew and adds what is new after what was shown, as for every provider.
    #[test]
    fn home_feed_is_kept_for_the_session_and_merged_on_refresh() {
        let (c, fake) = fake();
        let shown = || {
            let mut pages = Vec::new();
            block(c.read_each(Read::HomeFeed, |p| if let Page::Feed { v } = p { pages.push(v.iter().map(|s| s.title.clone()).collect::<Vec<_>>()) })).unwrap();
            pages
        };
        assert_eq!(shown(), [["feed 1"]]);
        crate::providers::harness::age(&c);
        assert_eq!(shown(), [["feed 1"]], "kept: not asked again");
        assert_eq!(*fake.feeds.lock(), 1);
        c.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        assert_eq!(shown(), [vec!["feed 1"], vec!["feed 1", "feed 2"]], "a refresh asks again and keeps what was shown");
    }

    #[test]
    fn a_group_keeps_the_member_and_uses_its_new_account_on_home() {
        let (group, _) = crate::client::tests::client(Default::default());
        group.core.configure_profile(SavedServer { id: "t".into(), kind: ServerKind::Group, members: vec!["fake".into()], ..Default::default() }).unwrap();
        let (member, _) = fake();
        group.core.source_added("fake".into(), member.clone()).unwrap();
        let feed = || block(group.clone().home_feed_refreshed()).unwrap().unwrap();
        let included = || group.core.db.lock().query_row("SELECT mixes FROM temp.sources WHERE server='fake'", [], |r| r.get::<_, bool>(0)).unwrap();
        assert_eq!(feed()[0].title, "feed 1");
        assert!(!group.core.rules().mixes);
        assert!(!included());
        assert!(matches!(block(member.sign_in("let me in".into())), SignInResult::SignedIn { .. }));
        assert!(block(group.rules_settled()));
        assert!(group.core.rules().mixes);
        assert!(included());
        assert!(group.home_feed_kept().unwrap().is_none());
        assert_eq!(feed()[0].title, "feed 2");
    }

    #[test]
    fn only_a_successful_sign_in_retires_the_previous_home() {
        let (c, _) = fake();
        let feed = || block(c.clone().home_feed_refreshed()).unwrap().unwrap().into_iter().map(|s| s.title).collect::<Vec<_>>();
        assert_eq!(feed(), ["feed 1"]);
        assert_eq!(block(c.sign_in("guess".into())), SignInResult::Refused);
        assert_eq!(c.home_feed_kept().unwrap().unwrap()[0].title, "feed 1");
        assert!(matches!(block(c.sign_in("let me in".into())), SignInResult::SignedIn { .. }));
        assert!(c.home_feed_kept().unwrap().is_none());
        assert_eq!(feed(), ["feed 2"]);
    }

    #[test]
    fn a_cold_empty_home_fails_and_can_be_read_again_without_reopening() {
        let (c, fake) = fake();
        *fake.empty_feed.lock() = true;
        assert!(block(c.clone().home_feed_refreshed()).is_err());
        assert!(c.home_feed_kept().unwrap().is_none());
        *fake.empty_feed.lock() = false;
        let feed = block(c.clone().home_feed_refreshed()).unwrap().expect("next read asks the source");
        assert_eq!(feed[0].title, "feed 2");
    }

    #[test]
    fn a_late_home_from_before_sign_out_cannot_repopulate_the_cache() {
        let (c, _) = fake();
        block(async {
            use std::future::Future;
            use std::task::{Context, Waker};
            let mut first = std::pin::pin!(c.read_refreshed(Read::HomeFeed));
            assert!(first.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
            c.sign_out();
            assert!(first.await.unwrap().is_none());
            assert!(c.home_feed_kept().unwrap().is_none());
        });
    }

    #[test]
    fn an_empty_first_home_does_not_replace_the_last_session_or_block_the_next_read() {
        let dir = nori_testdir::TempDir::new("fake-empty-home");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, _) = fake_at(db.clone());
        block(c.clone().home_feed_refreshed()).unwrap();
        drop(c);
        let (c, fake) = fake_at(db);
        *fake.empty_feed.lock() = true;
        block(c.clone().home_feed_refreshed()).unwrap();
        assert_eq!(c.home_feed_kept().unwrap().unwrap()[0].title, "feed 1");
        *fake.empty_feed.lock() = false;
        let feed = block(c.clone().home_feed_refreshed()).unwrap().expect("a new Home without reopening");
        assert_eq!(feed[0].title, "feed 2");
    }

    #[test]
    fn changing_home_scope_replaces_the_feed_even_after_reopening() {
        let dir = nori_testdir::TempDir::new("home-scope");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, fake) = fake_at(db.clone());
        let titles = || block(c.clone().home_feed_refreshed()).unwrap().unwrap().into_iter().map(|s| s.title).collect::<Vec<_>>();
        assert_eq!(titles(), ["feed 1"]);
        *fake.home_scope.lock() = "JP".into();
        assert!(c.home_feed_kept().unwrap().is_none());
        assert_eq!(titles(), ["feed 2"]);
        fake.home_scope.lock().clear();
        assert!(c.home_feed_kept().unwrap().is_none());
        assert_eq!(titles(), ["feed 3"]);
        drop(c);
        let (c, fake) = fake_at(db);
        *fake.home_scope.lock() = "JP".into();
        assert!(c.home_feed_kept().unwrap().is_none());
    }

    #[test]
    fn signing_out_drops_home_even_when_the_choice_just_changed() {
        let dir = nori_testdir::TempDir::new("home-sign-out");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, fake) = fake_at(db.clone());
        assert!(block(c.clone().home_feed_refreshed()).unwrap().is_some());
        *fake.home_scope.lock() = "JP".into();
        c.sign_out();
        drop(c);
        let (c, _) = fake_at(db);
        assert!(c.home_feed_kept().unwrap().is_none());
    }

    #[test]
    fn a_late_feed_from_the_previous_scope_is_discarded() {
        let (c, fake) = fake();
        block(async {
            use std::future::Future;
            use std::task::{Context, Waker};
            let mut first = std::pin::pin!(c.read_refreshed(Read::HomeFeed));
            assert!(first.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
            *fake.home_scope.lock() = "JP".into();
            let Some(Page::Feed { v }) = c.read_refreshed(Read::HomeFeed).await.unwrap() else { panic!("fresh feed") };
            assert_eq!(v[0].title, "feed 1");
            assert!(first.await.unwrap().is_none());
            assert_eq!(c.home_feed_kept().unwrap().unwrap(), v);
        });
    }

    /// A feed that lists an item twice, or a shelf's title twice, shows one shelf of each title with each
    /// item once.
    #[test]
    fn home_shows_each_shelf_and_item_once() {
        let (c, _) = fake();
        let Ok(Some(Page::Feed { v })) = block(c.cached_or_fetched(Read::HomeFeed)) else { panic!("a feed") };
        let shown: Vec<(&str, Vec<&str>)> = v.iter().map(|s| (s.title.as_str(), s.songs.iter().map(|s| s.id.as_str()).collect())).collect();
        assert_eq!(shown, [("feed 1", vec!["f-1", "f-2"])]);
    }

    /// The last session's Home shows at once in the next, and the feed asked again replaces it.
    #[test]
    fn home_shows_the_last_sessions_feed_until_asked_again() {
        let dir = nori_testdir::TempDir::new("fake-home");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let titles = |c: &Client| {
            let mut pages = Vec::new();
            block(c.read_each(Read::HomeFeed, |p| if let Page::Feed { v } = p { pages.push(v.iter().map(|s| s.title.clone()).collect::<Vec<_>>()) })).unwrap();
            pages
        };
        let (c, _) = fake_at(db.clone());
        assert_eq!(titles(&c), [["feed 1"]]);
        drop(c);
        let (c, fake) = fake_at(db);
        *fake.feeds.lock() = 5;
        assert_eq!(titles(&c), [["feed 1"], ["feed 6"]]);
        assert_eq!(titles(&c), [["feed 6"]], "this session's, kept");
    }

    fn album_pages(c: &Client) -> Vec<Vec<String>> {
        let mut pages = Vec::new();
        let _ = block(c.read_each(Read::AlbumById { id: "f-al".into() }, |p| if let Page::AlbumPage { v } = p { pages.push(v.songs.into_iter().map(|s| s.id).collect()) }));
        pages
    }

    /// A provider's page saved in one session shows at once in the next, and its source is asked again:
    /// the same answer shows nothing new, a changed one replaces it.
    #[test]
    fn a_page_saved_in_one_session_shows_at_once_in_the_next() {
        let dir = nori_testdir::TempDir::new("fake-saved");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, _) = fake_at(db.clone());
        assert_eq!(album_pages(&c), [["f-1", "f-2"]]);
        drop(c);

        let (c, fake) = fake_at(db.clone());
        assert_eq!(album_pages(&c), [["f-1", "f-2"]], "the saved copy; the same answer shows nothing more");
        assert_eq!(*fake.albums_read.lock(), 1, "asked again");
        assert_eq!(album_pages(&c), [["f-1", "f-2"]]);
        assert_eq!(*fake.albums_read.lock(), 1, "then kept for the session as before");
        drop(c);

        let (c, fake) = fake_at(db);
        *fake.turned.lock() = true;
        assert_eq!(album_pages(&c), [["f-1", "f-2"], ["f-2", "f-1"]], "the saved copy, then the newer answer");
    }

    /// A saved page is only ever a page's last answer: shown offline, it adds nothing to the index; and
    /// signing out drops it.
    #[test]
    fn a_saved_page_is_never_indexed_and_goes_on_sign_out() {
        let dir = nori_testdir::TempDir::new("fake-saved-index");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, _) = fake_at(db.clone());
        album_pages(&c);
        c.core.db.lock().execute_batch("DELETE FROM fts; DELETE FROM items;").unwrap();
        drop(c);

        let (c, fake) = fake_at(db.clone());
        *fake.offline.lock() = true;
        assert_eq!(album_pages(&c), [["f-1", "f-2"]], "offline, the saved copy shows");
        assert!(c.core.local_search("one".into(), 10).unwrap().songs.is_empty(), "nothing of it indexed");
        c.sign_out();
        drop(c);

        let (c, fake) = fake_at(db);
        *fake.offline.lock() = true;
        assert!(album_pages(&c).is_empty(), "signed out, nothing saved shows");
    }

    /// A playlist shown in part is marked as filling; a queue started from that part takes the rest once
    /// the read ends, waiting for it rather than asking again.
    #[test]
    fn a_queue_from_a_page_shown_in_part_takes_the_rest_from_its_read() {
        let (c, fake) = fake();
        let (go, held) = futures_channel::oneshot::channel();
        *fake.part_held.lock() = Some(held);
        let (shown, pages) = std::sync::mpsc::channel();
        let reading = {
            let c = c.clone();
            std::thread::spawn(move || block(c.read_each(Read::PlaylistById { id: "f-long".into() }, |p| if let Page::PlaylistPage { v } = p { shown.send(v).unwrap() })))
        };
        let wait = nori_testdir::STUCK;
        let part = pages.recv_timeout(wait).unwrap();
        assert!(part.filling && part.songs.len() == 1 && part.total == 3, "the first part, marked, counting the songs to come: {}", part.total);
        c.session().register(part.songs.clone());
        let started = c.session().set(part.songs.iter().map(crate::Keyed::key).collect(), Some(0), false, Some(part.queue.origin()));
        assert!(started.follows);
        let following = {
            let c = c.clone();
            std::thread::spawn(move || block(c.queue_follow()))
        };
        go.send(()).unwrap();
        reading.join().unwrap().unwrap();
        let whole = pages.recv_timeout(wait).unwrap();
        assert!(!whole.filling && whole.songs.len() == 3 && whole.total == 3);
        let followed = following.join().unwrap().expect("the rest joined");
        assert_eq!(followed.edit.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-2", "f-3"]);
        assert_eq!(c.session().playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()), ["f-1", "f-2", "f-3"]);
        assert_eq!(*fake.long_reads.lock(), 1, "the page's own read, not another");
    }

    /// Home and the widget's shelves asked at once ask the source once, and all show its feed.
    #[test]
    fn home_asked_together_is_asked_of_the_source_once() {
        let (c, fake) = fake();
        let mut shown = Vec::new();
        let home = c.read_each(Read::HomeFeed, |p| if let Page::Feed { v } = p { shown.extend(v.into_iter().map(|s| s.title)) });
        let (h, albums, playlists) = block(futures_util::future::join3(home, c.featured_albums(5), c.featured_playlists()));
        h.unwrap();
        albums.unwrap();
        playlists.unwrap();
        assert_eq!(*fake.feeds.lock(), 1);
        assert_eq!(shown, ["feed 1"]);
    }

    /// A song plays from the provider's address, opened at the URL it resolves to; covers are its own.
    #[test]
    fn songs_play_from_the_providers_addresses() {
        let (c, _) = fake();
        let t = c.resolve(ItemKey::own("f-1"), false, crate::transport::Network::Unmetered).unwrap();
        assert_eq!((t.url.as_str(), t.key.as_str()), ("fake:f-1", "f-1\u{1f}fake:0"));
        let opens = c.stream_resolver().unwrap();
        assert_eq!(opens.resolve(&t.url).unwrap().unwrap(), "https://fake.example/f-1");
        c.session().register(album().songs);
        c.session().set(vec![ItemKey::own("f-1"), ItemKey::own("f-2")], Some(0), false, None);
        assert!(c.precache_now().is_empty(), "nothing past the next song");
        assert_eq!(c.core.cover_address("f-al".into(), 300).unwrap(), "https://fake.example/cover/f-al/300");
    }

    /// A cover that is an address already is filled with the smallest size its image server keeps ready
    /// at least each size nori fetches: a tile's, a page head's and its stand-in, and their downloads alike.
    #[test]
    fn covers_take_the_sizes_the_image_server_keeps_ready() {
        let (c, _) = fake();
        let art = "https://img.example/a=w{size}-h{size}";
        let at = |px: u32| format!("https://img.example/a=w{px}-h{px}");
        assert_eq!(c.core.cover_addresses(art, 160), Some((at(544), Vec::new())));
        assert_eq!(c.core.cover_addresses(art, 1080), Some((at(1200), vec![at(544)])));
        assert_eq!(c.core.cover_urls(vec![art.into()]), [at(544), at(1200)]);
    }

    /// Signing in is the provider's to judge; signed in, its rules give hearts, and a heart goes to it.
    #[test]
    fn signing_in_goes_through_the_provider() {
        let (c, provider) = fake();
        let heart = Write::Star { kind: Starrable::Song, id: "f-1".into(), on: true };
        assert!(block(c.write(heart.clone())).is_err(), "signed out: nowhere to go");
        assert_eq!(block(c.sign_in("guess".into())), SignInResult::Refused);
        assert_eq!(c.account(), AccountState::SignedOut);
        assert_eq!(block(c.sign_in("curl 'https://fake/' -H 'accept: */*' -b 'let me in'".into())), SignInResult::SignedIn { name: "Fay".into() });
        assert_eq!(c.account(), AccountState::SignedIn);
        assert!(c.core.rules().stars);
        block(c.write(heart)).unwrap();
        assert_eq!(*provider.hearts.lock(), ["f-1"]);
        assert!(!c.core.pending_any().unwrap(), "nothing queued for a server");
    }

    fn star(c: &Client, kind: Starrable, id: &str, on: bool) -> NetResult<()> {
        block(c.star(kind, id.into(), on, Arc::new(crate::providers::harness::Marked)))
    }

    fn favorites(c: &Client) -> Vec<String> {
        let Ok(Page::StarredPage { v }) = block(c.read_now(Read::StarredItems)) else { panic!("favorites") };
        v.albums.iter().map(|a| format!("album {}", a.id)).chain(v.songs.iter().map(|s| format!("{} {}", s.id, s.title))).collect()
    }

    /// Signed out, a seal keeps the item on this device: its record, as the page showed it, is in the
    /// favorites in this session and the next, and nothing is asked of the source, queued or played.
    #[test]
    fn signed_out_a_seal_is_kept_here() {
        let dir = nori_testdir::TempDir::new("fake-favorites-here");
        let db = dir.join("nori.db").to_str().unwrap().to_string();
        let (c, fake) = fake_at(db.clone());
        assert!(c.core.rules().stars && c.core.rules().stars_here);
        block(c.cached_or_fetched(Read::AlbumById { id: "f-al".into() })).unwrap();
        star(&c, Starrable::Song, "f-2", true).unwrap();
        star(&c, Starrable::Album, "f-al", true).unwrap();
        assert_eq!(*fake.albums_read.lock(), 1, "the record shown was kept: nothing asked again");
        assert!(fake.hearts.lock().is_empty() && !c.core.pending_any().unwrap(), "nothing sent or queued for the source");
        assert!(c.session().playlist(|p| p.ids().is_empty()) && c.precache_now().is_empty(), "nothing queued or fetched");
        assert_eq!(favorites(&c), ["album f-al", "f-2 Two"]);
        assert!(c.core.starred(Starrable::Song, "f-2", false));
        drop(c);

        let (c, _) = fake_at(db);
        assert!(c.core.starred(Starrable::Album, "f-al", false), "kept across sessions");
        assert_eq!(favorites(&c), ["album f-al", "f-2 Two"]);
        star(&c, Starrable::Song, "f-2", false).unwrap();
        assert_eq!(favorites(&c), ["album f-al"]);
        assert!(!c.core.starred(Starrable::Song, "f-2", false));
    }

    /// An item this session didn't show is kept as the source's page of it has it; one the source
    /// doesn't have can't be sealed, and its mark goes back.
    #[test]
    fn a_seal_reads_the_record_it_lacks() {
        let (c, fake) = fake();
        star(&c, Starrable::Album, "f-al", true).unwrap();
        assert_eq!((*fake.albums_read.lock(), favorites(&c)), (1, vec!["album f-al".to_string()]));
        assert!(star(&c, Starrable::Song, "nowhere", true).is_err());
        assert!(!c.core.starred(Starrable::Song, "nowhere", false), "the mark went back");
    }

    /// Signed in, a seal goes to the account and the favorites are the account's with those kept here
    /// before after them; one kept here goes from here, and from the account only when it lists it.
    #[test]
    fn signed_in_seals_go_to_the_account_beside_those_kept_here() {
        let (c, fake) = fake();
        block(c.cached_or_fetched(Read::AlbumById { id: "f-al".into() })).unwrap();
        star(&c, Starrable::Song, "f-1", true).unwrap();
        star(&c, Starrable::Song, "f-2", true).unwrap();
        block(c.sign_in("let me in".into()));
        assert!(c.core.rules().stars && !c.core.rules().stars_here);
        star(&c, Starrable::Song, "f-2", true).unwrap();
        assert_eq!(*fake.hearts.lock(), ["f-2"], "the account's");
        assert_eq!(favorites(&c), ["f-2 Two", "f-1 One"], "the account's first, each once");
        star(&c, Starrable::Song, "f-1", false).unwrap();
        star(&c, Starrable::Song, "f-2", false).unwrap();
        assert!(fake.hearts.lock().is_empty(), "the account listed it");
        assert!(favorites(&c).is_empty());
    }

    /// Signed in, songs can be added to the account's own playlists, each knowing which it holds; the
    /// ones it follows, and signed out, none.
    #[test]
    fn playlist_preview_precedes_the_network_and_refusal_restores_the_original() {
        use crate::sources::{PlaylistAt, PlaylistChange};
        use crate::menus::PlaylistEdit;
        use futures_util::FutureExt;
        let (c, service) = fake();
        c.core.install(ServerKind::Plugin { id: "fm.nori.fake".into() }, service.clone());
        let id = String::from("f-long");
        let read = Read::PlaylistById { id: id.clone() };
        let page = || {
            let mut shown = vec![];
            block(c.clone().read_each_playlist(id.clone(), PlaylistAt::Source { source: None }, |p| {
                if let Page::PlaylistPage { v } = p { shown.push(v); }
            })).unwrap();
            shown.pop().unwrap()
        };
        let before = page();
        let ids = |d: &crate::PlaylistDetail| crate::sources::playlist_row_ids(&d.playlist, &d.songs);
        let remove = c.clone().prepare_playlist_change(before.playlist.clone(), PlaylistChange::Edit {
            songs: ids(&before), index: 1, edit: PlaylistEdit::Remove,
        });
        assert!(remove.preview());
        c.core.cache_stale("page:playlist/").unwrap();
        let removed = page();
        assert_eq!(ids(&removed), ["f-1", "f-3"]);
        assert_eq!((removed.total, removed.playlist.duration), (2, 120));
        let reorder = c.clone().prepare_playlist_change(before.playlist.clone(), PlaylistChange::Move { songs: ids(&removed), from: 1, to: 0 });
        assert_eq!(ids(&page()), ["f-3", "f-1"]);
        assert_eq!(*service.long_reads.lock(), 1, "no provider read for either press");
        let Some(Page::PlaylistPage { v: stored }) = c.read_stored(read).unwrap().page else { panic!("no playlist") };
        assert_eq!(stored.songs, before.songs, "the authoritative page is intact");
        let mut later = std::pin::pin!(reorder.send());
        assert!(later.as_mut().now_or_never().is_none(), "a later task cannot write first");
        assert!(block(remove.send()).is_err());
        assert!(matches!(later.as_mut().now_or_never().unwrap(), Err(crate::transport::NetError::PlaylistChanged)));
        assert_eq!(page().songs, before.songs);
        assert!(c.core.playlist_edits.lock().is_empty());
    }

    #[test]
    fn playlist_preview_cancelling_a_middle_press_preserves_the_queue_and_account() {
        use crate::sources::PlaylistChange;
        use futures_util::FutureExt;
        let (c, service) = fake();
        c.core.install(ServerKind::Plugin { id: "fm.nori.fake".into() }, service);
        let playlist = crate::Playlist { id: "f-own".into(), name: "First".into(), ..Default::default() };
        let list = || {
            let mut cards = vec![];
            block(c.read_each(Read::PlaylistList, |p| if let Page::Playlists { v } = p { cards = v })).unwrap();
            cards
        };
        let before = list();
        let rename = c.clone().prepare_playlist_change(playlist.clone(), PlaylistChange::Details { name: " New ".into(), cover: None });
        assert_eq!(list()[0].name, "New");
        let add = c.clone().prepare_playlist_change(playlist.clone(), PlaylistChange::Add { songs: album_songs() });
        let mut detail = crate::PlaylistDetail::new(playlist.clone(), vec![album_songs().remove(0)]);
        assert!(add.preview_detail(&mut detail));
        assert_eq!(detail.songs.len(), 2);
        let delete = c.clone().prepare_playlist_change(playlist.clone(), PlaylistChange::Delete);
        let mut other = vec![crate::Playlist { source: Some("elsewhere".into()), ..playlist.clone() }];
        assert!(!delete.preview_list(&mut other));
        assert_eq!(list().len(), before.len() - 1);
        drop(add);
        let mut last = std::pin::pin!(delete.send());
        assert!(last.as_mut().now_or_never().is_none());
        drop(rename);
        assert!(last.as_mut().now_or_never().unwrap().is_err());
        assert_eq!(list(), before);
        let wrong = c.prepare_playlist_change(playlist, PlaylistChange::Add { songs: vec![Song { source: Some("elsewhere".into()), ..song("a", "One") }] });
        assert!(!wrong.preview());
        assert!(matches!(block(wrong.send()), Ok(crate::sources::PlaylistChanged::Refused { .. })));
    }

    #[test]
    fn playlist_preview_picker_checks_only_the_chosen_plugin_playlist_on_add() {
        let (c, service) = fake();
        c.core.install(ServerKind::Plugin { id: "fm.nori.fake".into() }, service);
        block(c.sign_in("let me in".into()));
        let read = Read::PlaylistById { id: "f-own".into() };
        let choices = || block(c.clone().playlist_choices(album_songs())).unwrap();
        let offered = choices().remove(0);
        assert!(c.read_stored(read).unwrap().page.is_none(), "opening the picker fetched no tracks");
        let mut adds = offered.adds;
        block(c.without_held(&offered.playlist.id, &mut adds));
        assert_eq!(adds, [song("f-2", "Two")]);
        assert_eq!(choices()[0].holds, 1, "the next open knows the held song");
        use crate::sources::PlaylistChange;
        let add = c.clone().prepare_playlist_change(offered.playlist.clone(), PlaylistChange::Add { songs: adds });
        block(add.send()).unwrap();
        let rename = c.clone().prepare_playlist_change(offered.playlist, PlaylistChange::Details { name: "New".into(), cover: None });
        block(rename.send()).unwrap();
        let mut repeated = album_songs();
        block(c.without_held("f-own", &mut repeated));
        assert!(repeated.is_empty(), "a second press cannot duplicate the first");
        let stored = c.read_stored(Read::PlaylistById { id: "f-own".into() }).unwrap();
        let Some(Page::PlaylistPage { v }) = stored.page else { panic!("no detail") };
        assert_eq!(v.playlist.name, "New");
        assert_eq!(v.songs, album_songs());
        assert!(!stored.fresh, "show the confirmed edit while refreshing");
        let Some(Page::Playlists { v }) = c.read_stored(Read::PlaylistList).unwrap().page else { panic!("no list") };
        assert_eq!(v[0].name, "New");
        assert_eq!(v[0].song_count, Some(2));
    }

    #[test]
    fn playlist_preview_two_removals_from_a_saved_page_keep_the_confirmed_order() {
        use crate::sources::PlaylistChange;
        let (c, service) = fake();
        c.core.install(ServerKind::Plugin { id: "fm.nori.fake".into() }, service.clone());
        block(c.sign_in("let me in".into()));
        let read = Read::PlaylistById { id: "f-long".into() };
        block(c.cached_or_fetched(read.clone())).unwrap().unwrap();
        c.core.kept.lock().clear();
        let Some(Page::PlaylistPage { v: mut detail }) = c.read_stored(read.clone()).unwrap().page else { panic!("no saved playlist") };
        let remove = |d: &crate::PlaylistDetail| c.clone().prepare_playlist_change(d.playlist.clone(), PlaylistChange::Edit {
            songs: crate::sources::playlist_row_ids(&d.playlist, &d.songs), index: 0, edit: crate::menus::PlaylistEdit::Remove,
        });
        let first = remove(&detail);
        assert!(first.preview_detail(&mut detail));
        let next = remove(&detail);
        block(first.send()).unwrap();
        block(next.send()).unwrap();
        c.core.kept.lock().clear();
        let Some(Page::PlaylistPage { v }) = c.read_stored(read).unwrap().page else { panic!("no saved playlist") };
        assert_eq!(v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["f-3"]);
        assert_eq!(*service.long_reads.lock(), 1);
    }

    #[test]
    fn playlist_preview_stale_picker_keeps_the_whole_selection_until_the_destination_is_known() {
        let (c, service) = fake();
        c.core.install(ServerKind::Plugin { id: "fm.nori.fake".into() }, service.clone());
        block(c.sign_in("let me in".into()));
        let read = Read::PlaylistById { id: "f-own".into() };
        block(c.cached_or_fetched(read.clone())).unwrap().unwrap();
        c.core.cache_stale("page:playlist/").unwrap();
        *service.own_empty.lock() = true;
        for songs in [vec![album_songs().remove(0)], album_songs()] {
            let choice = block(c.clone().playlist_choices(songs.clone())).unwrap().remove(0);
            assert_eq!(choice.adds, songs);
            assert_eq!(choice.holds, 0);
        }
        assert!(!c.read_stored(read).unwrap().fresh, "the picker performed no refresh");
        let mut adds = album_songs();
        block(c.without_held("f-own", &mut adds));
        assert_eq!(adds, album_songs(), "the track removed elsewhere can be added again");
    }

    #[test]
    fn songs_go_to_the_accounts_own_playlists() {
        let (c, _) = fake();
        let choices = |c: &Arc<Client>| -> Vec<(String, Vec<String>, u32)> { block(c.clone().playlist_choices(vec![Song::only_id("f-1".into()), Song::only_id("f-2".into())])).unwrap().into_iter().map(|p| (p.playlist.id, p.adds.into_iter().map(|s| s.id).collect(), p.holds)).collect() };
        assert!(choices(&c).is_empty(), "signed out");
        block(c.sign_in("let me in".into()));
        assert_eq!(choices(&c), [("f-own".to_string(), vec!["f-2".to_string()], 1)]);
    }

    /// Signed in, a seal the account has nowhere for (an album's) is kept on this device, and goes
    /// from here; nothing of it is sent.
    #[test]
    fn signed_in_a_seal_the_account_cant_keep_is_kept_here() {
        let (c, fake) = fake();
        block(c.sign_in("let me in".into()));
        star(&c, Starrable::Song, "f-2", true).unwrap();
        star(&c, Starrable::Album, "f-al", true).unwrap();
        assert_eq!(*fake.hearts.lock(), ["f-2"], "the album went nowhere");
        assert!(c.core.starred(Starrable::Album, "f-al", false));
        assert_eq!(favorites(&c), ["album f-al", "f-2 Two"]);
        star(&c, Starrable::Album, "f-al", false).unwrap();
        assert_eq!(favorites(&c), ["f-2 Two"]);
    }
}
