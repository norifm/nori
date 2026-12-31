//! A plugin's provider: [`Provider`] answered by the plugin's own instance, the core's records turned
//! into the plugin API's and back. Its calls run on the plugin's thread; async ones wait for it there,
//! the few the trait asks for at once hop to it. What it doesn't say (the settings it opens, a guest's
//! rules) is a provider's with no server: only an explicit library snapshot can enable indexing.

mod index;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use nori_plugins::wit::provider as w;
use nori_plugins::convert::{album_in as album, artist_in as artist, found_in as found, playlist_in as playlist, song_in as song};
use nori_plugins::wit::types as t;
use nori_plugins::{CallResult, Plugins, Store, Worker};
use parking_lot::RwLock;

use super::code::{CodeCheck, SignInCode, StartedCode};
use super::{resolved_song, resolved_stream, sized, AccountState, Answer, FieldSpec, FormField, Identity, IdentityKind, Provider, ProviderInfo, ResolveStream, SignIn, SignInCopy, SignInResult};
use crate::browse::{AlbumSort, LibrarySection, ProfileRules};
use crate::cache_policy::{Page, Parts, Read};
use crate::client::{Client, NetResult, Starrable, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::{block_on, NetError, Transport};
use crate::{Album, AlbumDetail, ArtistDetail, ArtistInfo, Core, FeedShelf, PlaylistDetail, SearchResult, Song, Starred};

/// An artist's picture on its about page, px.
const ABOUT_PX: u32 = 800;

/// How long a caller waits for what the trait asks of the plugin at once (its rules, whether a form is
/// ready): a plugin is busy longer only while it compiles after an update or a call of its waits on the
/// network, and the caller may be a window.
const ANSWER_WAIT: Duration = Duration::from_secs(2);

/// `asked`'s answer if it comes within [`ANSWER_WAIT`], waited for on this thread.
fn soon<R>(asked: impl std::future::Future<Output = R>) -> Option<R> {
    let mut got = None;
    nori_tasks::block_within(ANSWER_WAIT, async { got = Some(asked.await) });
    got
}

/// What a plugin's stream addresses start with; the profile's id and `|` follow, then the bit rate
/// and the song's id ([`resolved_stream`]).
const ADDRESS: &str = "plugin-song:";

/// The stream addresses of profile `profile`'s songs start with this: each source of a profile (a
/// group's members, two accounts of one plugin among them) resolves only its own.
fn address(profile: &str) -> String {
    format!("{ADDRESS}{profile}|")
}

pub(crate) struct PluginProvider {
    id: String,
    worker: Worker,
    index: Option<Arc<index::Index>>,
    /// The plugin as it serves the profile open ([`Worker::serving`]): one instance serves every profile
    /// of its kind.
    serves: Arc<RwLock<Worker>>,
    /// Its rules as it last said, for the profile open, and how far ahead songs may be fetched.
    rules: RwLock<Option<(ProfileRules, Option<usize>)>>,
    /// The profile open, as [`Provider::configure`] was given it.
    open: Arc<RwLock<SavedServer>>,
    /// Where its account stands, as it last said (asked with its rules).
    account: RwLock<AccountState>,
    /// It refused to play a song without an account, and none has signed in since.
    needs_account: AtomicBool,
    /// One asks for the rules and sets them at a time: an older answer never lands on a newer one.
    settling: futures_util::lock::Mutex<()>,
    /// Whether it reminds to sign in again, as it last said (asked with its rules): the client asks
    /// on the UI thread, which never waits behind the plugin's reads.
    reminds: RwLock<bool>,
    /// The kinds of favorite the account said it has nowhere for, since its rules were last asked.
    unkept: RwLock<Vec<Starrable>>,
    /// The sizes its covers' image server keeps ready, as its manifest says.
    cover_sizes: Vec<u32>,
    /// Its songs' public addresses, as its manifest says.
    song_link: Option<nori_plugins::SongLink>,
    /// Whether its sign-in may go to the person's other devices, as its manifest says.
    sign_in_copy: SignInCopy,
}

impl PluginProvider {
    pub(crate) fn new(id: &str, plugins: Arc<Plugins>) -> Option<PluginProvider> {
        let worker = plugins.worker(id)?;
        let manifest = plugins.running().into_iter().find(|i| i.manifest.id == id).map(|i| i.manifest);
        let sign_in_copy = match manifest.as_ref().map(|m| m.sign_in_copy) {
            Some(nori_plugins::SignInCopy::Copied) => SignInCopy::Copied,
            Some(nori_plugins::SignInCopy::EachDevice) | None => SignInCopy::EachDevice,
        };
        let index = manifest.as_ref().filter(|m| m.extends("library-index")).map(|_| Arc::default());
        let (cover_sizes, song_link) = manifest.map(|m| (m.cover_sizes.clone(), m.song_link.clone())).unwrap_or_default();
        let serves = Arc::new(RwLock::new(worker.clone()));
        Some(PluginProvider { id: id.to_string(), worker, index, serves, rules: RwLock::new(None), open: Arc::default(), account: RwLock::new(AccountState::SignedOut), needs_account: AtomicBool::default(), settling: Default::default(), reminds: RwLock::new(false), unkept: RwLock::default(), cover_sizes, song_link, sign_in_copy })
    }

    /// The plugin as it serves `profile`.
    fn serving(&self, profile: &SavedServer) -> Worker {
        let p = profile_of(profile);
        self.worker.serving(profile.id.clone(), move |s, x| x.nori_plugin_provider().call_open(s, &p))
    }

    /// The plugin as it serves the profile open, its requests through `client`'s connections.
    fn calls(&self, client: &Client) -> Worker {
        self.serves.read().through(client.transport.clone())
    }

    fn kind(&self) -> ServerKind {
        ServerKind::Plugin { id: self.id.clone() }
    }

    /// Runs `f` on the plugin's thread as it serves the profile open, and waits for it here.
    fn now<R: Send + 'static>(&self, f: impl FnOnce(&mut Store, &nori_plugins::wit::Exports) -> CallResult<R> + Send + 'static) -> Option<R> {
        let serves = self.serves.read().clone();
        block_on(serves.call(f))
    }

    /// Its rules for `profile`, where its account stands and whether it reminds to sign in, asked anew
    /// and kept.
    async fn asked_rules(&self, serving: Worker, profile: &SavedServer, guest: bool) -> Option<ProfileRules> {
        let p = profile_of(profile);
        let index = self.index.clone();
        let asked = serving.call(move |s, x| {
            let rules = x.nori_plugin_provider().call_rules(&mut *s, &p, guest)?;
            let account = x.nori_plugin_provider().call_account(&mut *s)?;
            let reminds = x.nori_plugin_provider().call_reminds(&mut *s)?;
            let mut indexed = false;
            if let Some(index) = index {
                let scope = if guest || matches!(account, Some(w::AccountState::SignedOut)) { None } else { index::scope(s, x)? };
                indexed = scope.is_some();
                *index.binding.write() = index::Binding::Answered(scope);
            }
            Ok((rules, account, reminds, indexed))
        });
        let (said, account, reminds, indexed) = asked.await?;
        *self.reminds.write() = reminds;
        *self.account.write() = match account {
            Some(w::AccountState::SignedIn) => AccountState::SignedIn,
            Some(w::AccountState::Ended) => AccountState::Ended,
            Some(w::AccountState::SignedOut) | None => AccountState::SignedOut,
        };
        if *self.account.read() == AccountState::SignedIn {
            self.needs_account.store(false, Ordering::Relaxed);
        }
        self.unkept.write().clear();
        let ahead = said.as_ref().and_then(|r| r.ahead).map(|a| a as usize);
        let mut rules = self.shown_rules(said, guest);
        rules.indexed = indexed;
        *self.rules.write() = Some((rules.clone(), ahead));
        Some(rules)
    }

    /// The rules it `said`, as nori offers them; a song's link is the address the plugin names for it.
    fn shown_rules(&self, said: Option<w::ProfileRules>, guest: bool) -> ProfileRules {
        let mut shown = rules(said, guest);
        shown.shares = self.song_link.is_some() && !guest;
        if !guest && self.needs_account.load(Ordering::Relaxed) {
            shown.needs_account.push(self.open.read().id.clone());
        }
        // A plugin's Songs section can be a public catalog. Only opt in providers known to
        // return the signed-in account's saved songs in a single request.
        if self.id == "fm.nori.youtube-music" && shown.downloads {
            use crate::settings_pages::LibraryDownload;
            shown.library_download = match *self.account.read() {
                AccountState::SignedIn if shown.sections.contains(&LibrarySection::Songs) => LibraryDownload::Account,
                AccountState::SignedIn => LibraryDownload::Unsupported,
                AccountState::SignedOut | AccountState::Ended => LibraryDownload::SignIn,
            };
        }
        shown
    }

    /// Wait at most [`ANSWER_WAIT`] for the plugin to answer.
    fn ask_rules(&self, serving: Worker, profile: &SavedServer, guest: bool) -> Option<ProfileRules> {
        soon(self.asked_rules(serving, profile, guest)).flatten()
    }

    /// Its rules for the profile open asked anew, and the core's set to them.
    async fn rules_again(&self, client: &Client) {
        let profile = self.open.read().clone();
        let worker = self.serves.read().clone();
        self.settle(client, worker, &profile, false).await;
    }

    async fn settle(&self, client: &Client, serving: Worker, profile: &SavedServer, guest: bool) {
        let _one = self.settling.lock().await;
        let Some(mut rules) = self.asked_rules(serving, profile, guest).await else { return };
        if let Err(e) = self.bind_index(&client.core) {
            crate::alog::info(&format!("plugin library unavailable: {e}"));
            rules.indexed = false;
        }
        client.core.set_rules(rules);
    }
}

fn net_error(e: t::Error) -> NetError {
    match e.kind {
        t::ErrorKind::Network => NetError::Transport { kind: crate::transport::FailureKind::Connect, detail: Some(e.detail) },
        t::ErrorKind::Timeout => NetError::Transport { kind: crate::transport::FailureKind::Timeout, detail: Some(e.detail) },
        t::ErrorKind::Unauthorized => NetError::Http { status: 401 },
        t::ErrorKind::NotFound => NetError::Http { status: 404 },
        t::ErrorKind::Parse => NetError::Parse { reason: e.detail },
        t::ErrorKind::Refused | t::ErrorKind::Unsupported | t::ErrorKind::Other => NetError::Api { code: 0, reason: e.detail },
    }
}

/// A call the plugin couldn't answer (it trapped, or ran over its budget).
fn stopped() -> NetError {
    NetError::Api { code: 0, reason: "the plugin stopped".into() }
}

fn profile_of(p: &SavedServer) -> w::Profile {
    w::Profile { id: p.id.clone(), name: p.name.clone(), address: p.url.clone(), user: p.user.clone(), password: p.password.clone(), api_key: p.api_key.clone() }
}

/// nori's rules from what the plugin said. Where its account can't keep favorites, they are kept on
/// this device, and Library has them.
fn rules(said: Option<w::ProfileRules>, guest: bool) -> ProfileRules {
    let r = said.unwrap_or(w::ProfileRules { account: false, downloads: false, radio: false, feed: false, stars: false, scrobbles: false, sections: Vec::new(), measures: true, ahead: None });
    let sections = r.sections.iter().map(|s| match s {
        w::LibrarySection::Songs => LibrarySection::Songs,
        w::LibrarySection::Albums => LibrarySection::Albums,
        w::LibrarySection::Favorites => LibrarySection::Favourites,
        w::LibrarySection::History => LibrarySection::History,
        w::LibrarySection::Artists => LibrarySection::Artists,
        w::LibrarySection::Playlists => LibrarySection::Playlists,
        w::LibrarySection::Genres => LibrarySection::Genres,
        w::LibrarySection::Folders => LibrarySection::Folders,
        w::LibrarySection::Radio => LibrarySection::Radio,
        w::LibrarySection::Downloads => LibrarySection::Downloads,
    });
    let stars_here = !r.stars && !guest;
    let mut sections: Vec<LibrarySection> = if guest { Vec::new() } else { sections.collect() };
    if stars_here && !sections.contains(&LibrarySection::Favourites) {
        sections.push(LibrarySection::Favourites);
    }
    ProfileRules {
        asks: guest,
        account: false,
        subsonic: false,
        // Signed in, with its playlists in Library: their changes go to its `write`.
        playlists: r.account && r.sections.contains(&w::LibrarySection::Playlists) && !guest,
        downloads: r.downloads && !guest,
        library_download: crate::settings_pages::LibraryDownload::Unsupported,
        radio: r.radio && !guest,
        indexed: false,
        rescans: false,
        sections,
        settings: crate::browse::profile_settings(guest),
        remote: true,
        measures: r.measures && !guest,
        stars: !guest,
        stars_here,
        scrobbles: r.scrobbles && !guest,
        feed: r.feed,
        mixes: r.account && !guest,
        shares: false,
        share_pages: false,
        signed_out: Vec::new(),
        needs_account: Vec::new(),
    }
}

/// The plugin's request for `read`; None when a provider has nothing for it (the empty page).
fn request(read: &Read) -> Option<w::Request> {
    let n = |v: i32| v.max(0) as u32;
    Some(match read {
        Read::Search { query, songs, albums, artists } => w::Request::Search((query.clone(), n(*songs), n(*albums), n(*artists))),
        Read::AlbumById { id } | Read::AlbumSongs { id } => w::Request::Album(id.clone()),
        Read::ArtistById { id } | Read::TopSongs { id: Some(id), .. } => w::Request::Artist(id.clone()),
        Read::ArtistAbout { id } | Read::SimilarArtists { id } => w::Request::ArtistAbout(id.clone()),
        Read::PlaylistById { id } | Read::PlaylistSongs { id } => w::Request::Playlist(id.clone()),
        Read::PlaylistList => w::Request::Playlists,
        Read::AlbumList { kind: AlbumSort::NewReleases, .. } => return None,
        Read::AlbumList { kind, size, offset, .. } => w::Request::Albums((sort(*kind), n(*size), n(*offset))),
        Read::FavouriteAlbums { size } => w::Request::Albums((w::AlbumSort::Starred, n(*size), 0)),
        Read::ArtistIndex => w::Request::Artists,
        Read::SongPage { offset, count } => w::Request::Songs((n(*count), n(*offset))),
        Read::StarredItems => w::Request::Starred,
        Read::SimilarSongs { id, count } | Read::SimilarToArtist { id, count } => w::Request::SimilarSongs((id.clone(), n(*count))),
        Read::SongById { id } => w::Request::Song(id.clone()),
        Read::HomeFeed => w::Request::HomeFeed,
        _ => return None,
    })
}

fn sort(k: AlbumSort) -> w::AlbumSort {
    match k {
        AlbumSort::Newest => w::AlbumSort::Newest,
        AlbumSort::Recent => w::AlbumSort::Recent,
        AlbumSort::Frequent => w::AlbumSort::Frequent,
        AlbumSort::Random => w::AlbumSort::Random,
        AlbumSort::Starred => w::AlbumSort::Starred,
        _ => w::AlbumSort::Alphabetical,
    }
}

/// The page `read` asked for, from the plugin's answer; None for nothing (the empty page).
/// `p` as nori's page for `read`; a picture in it is sized as the plugin's image server keeps `cover_sizes`.
fn page(read: &Read, p: w::Page, cover_sizes: &[u32]) -> Option<Page> {
    Some(match (read, p) {
        (Read::AlbumSongs { .. }, w::Page::Album(a)) => Page::Songs { v: a.songs.into_iter().map(song).collect() },
        (Read::PlaylistSongs { .. }, w::Page::Playlist(l)) => Page::Songs { v: l.songs.into_iter().map(song).collect() },
        (Read::TopSongs { .. }, w::Page::Artist(a)) => Page::Songs { v: a.top_songs.into_iter().map(song).collect() },
        (Read::StarredItems, w::Page::Found(f)) => {
            let f = found(f);
            Page::StarredPage { v: Starred { artists: f.artists, albums: f.albums, songs: f.songs, playlists: f.playlists, ..Default::default() } }
        }
        (Read::SongPage { .. }, w::Page::Songs(v)) => Page::Found { v: SearchResult { songs: v.into_iter().map(song).collect(), ..Default::default() } },
        (_, w::Page::Songs(v)) => Page::Songs { v: v.into_iter().map(song).collect() },
        (_, w::Page::OneSong(v)) => Page::OneSong { v: v.map(song) },
        (_, w::Page::Albums(v)) => Page::Albums { v: v.into_iter().map(album).collect() },
        (_, w::Page::Artists(v)) => Page::Artists { v: v.into_iter().map(artist).collect() },
        (_, w::Page::Playlists(v)) => Page::Playlists { v: v.into_iter().map(playlist).collect() },
        (_, w::Page::Album(a)) => {
            let songs: Vec<Song> = a.songs.into_iter().map(song).collect();
            let mut al = album(a.album);
            al.song_count = songs.len() as u32;
            al.duration = songs.iter().fold(0, |n, s| s.duration.saturating_add(n));
            Page::AlbumPage { v: AlbumDetail::new(al, songs, Vec::new()) }
        }
        // An artist's page so far, shown as search shows its matches: every plugin host has that call.
        (Read::ArtistById { .. }, w::Page::Found(mut f)) => {
            let shown = (!f.artists.is_empty()).then(|| f.artists.swap_remove(0))?;
            return page(read, w::Page::Artist(w::ArtistPage { artist: shown, albums: f.albums, top_songs: f.songs }), cover_sizes);
        }
        (_, w::Page::Artist(a)) => {
            let albums: Vec<Album> = a.albums.into_iter().map(album).collect();
            let mut ar = artist(a.artist);
            ar.album_count = Some(albums.len() as u32);
            Page::ArtistPage { v: ArtistDetail::new(ar, albums, a.top_songs.into_iter().map(song).collect()) }
        }
        (_, w::Page::About(a)) => Page::About { v: ArtistInfo { biography: a.biography, image_url: a.image_url.map(|u| sized(&u, crate::covers::ready_size(cover_sizes, ABOUT_PX))), similar: a.similar.into_iter().map(artist).collect(), ..Default::default() } },
        (_, w::Page::Playlist(l)) => {
            let songs: Vec<Song> = l.songs.into_iter().map(song).collect();
            Page::PlaylistPage { v: PlaylistDetail::new(playlist(l.playlist), songs) }
        }
        (_, w::Page::Found(f)) => Page::Found { v: found(f) },
        (_, w::Page::Feed(v)) => Page::Feed {
            v: v.into_iter()
                .map(|s| FeedShelf {
                    title: s.title,
                    songs: s.songs.into_iter().map(song).collect(),
                    albums: s.albums.into_iter().map(album).collect(),
                    artists: s.artists.into_iter().map(artist).collect(),
                    playlists: s.playlists.into_iter().map(playlist).collect(),
                    plugin: None,
                })
                .collect(),
        },
        (_, w::Page::None) => return None,
    })
}

/// The plugin's change for `w`; None for what a provider has nowhere to send.
fn change(c: Write) -> Option<w::Change> {
    let star = |k: Starrable| match k {
        Starrable::Song => w::StarKind::Song,
        Starrable::Album => w::StarKind::Album,
        Starrable::Artist => w::StarKind::Artist,
        Starrable::Playlist => w::StarKind::Playlist,
    };
    Some(match c {
        Write::Star { kind, id, on } => w::Change::Star((star(kind), id, on)),
        Write::CreatePlaylist { name, song_ids } => w::Change::CreatePlaylist((name, song_ids)),
        Write::AddToPlaylist { id, song_ids } => w::Change::AddToPlaylist((id, song_ids)),
        Write::RemoveFromPlaylist { id, index } => w::Change::RemoveFromPlaylist((id, index.max(0) as u32)),
        Write::RenamePlaylist { id, name } => w::Change::RenamePlaylist((id, name)),
        Write::DeletePlaylist { id } => w::Change::DeletePlaylist(id),
        Write::Scrobble { id, submission, time_ms } => w::Change::Scrobble((id, submission, time_ms)),
        Write::ReplacePlaylist { .. } | Write::CreateRadio { .. } | Write::DeleteRadio { .. } | Write::SaveQueue { .. } => return None,
    })
}

#[async_trait::async_trait]
impl Provider for PluginProvider {
    fn saves_progress(&self) -> bool {
        self.worker.supports_progress()
    }

    fn resume_position(&self, client: &Client, id: &str, answer: nori_player::pipeline::Resume) {
        let id = id.to_owned();
        self.calls(client).while_current().post(move |s, x| {
            answer.answer(x.resume_position(s, &id)?);
            Ok(())
        });
    }

    fn save_progress(&self, client: &Client, id: &str, ms: u64, state: crate::scrobblers::ProgressState) {
        use nori_plugins::wit::provider_progress::{Progress, State};
        use crate::scrobblers::ProgressState;
        let state = match state {
            ProgressState::Playing => State::Playing,
            ProgressState::Paused => State::Paused,
            ProgressState::Stopped => State::Stopped,
            ProgressState::Ended => State::Ended,
        };
        let progress = Progress { id: id.into(), position_ms: ms, state };
        self.calls(client).while_current().post(move |s, x| {
            if let Some(Err(e)) = x.save_progress(s, &progress)? {
                crate::alog::info(&format!("saving listening progress: {}", net_error(e)));
            }
            Ok(())
        });
    }

    /// As the plugin said when it started ([`Worker::provider_info`]), with nori's proxy field; a provider
    /// saying nothing asks nothing but the proxy, one that didn't answer (it can't start, or trapped)
    /// nothing at all.
    fn info(&self) -> ProviderInfo {
        let Some(said) = self.worker.provider_info() else {
            return ProviderInfo { kind: self.kind(), fields: Vec::new(), sign_in: Vec::new(), identities: None, sign_in_copy: self.sign_in_copy };
        };
        let said = said.unwrap_or(w::ProviderInfo { fields: Vec::new(), sign_in: Vec::new(), identities: None });
        let field = |f: w::Field| match f {
            w::Field::Name => FormField::Name,
            w::Field::Address => FormField::Address,
            w::Field::User => FormField::User,
            w::Field::Password => FormField::Password,
            w::Field::SecondAddress => FormField::SecondAddress,
            w::Field::ApiKey => FormField::ApiKey,
            w::Field::Headers => FormField::Headers,
        };
        ProviderInfo {
            kind: self.kind(),
            fields: said.fields.into_iter().map(|f| FieldSpec { what: field(f.field), advanced: f.advanced }).chain([super::PROXY_FIELD]).collect(),
            sign_in: said.sign_in.into_iter().map(|s| match s {
                w::SignInWay::WebPage(start_url) => SignIn::WebPage { start_url },
                w::SignInWay::Paste => SignIn::Paste,
                w::SignInWay::Code => SignIn::Code,
            }).collect(),
            identities: said.identities.map(|k| match k {
                w::IdentityKind::Channel => IdentityKind::Channel,
            }),
            sign_in_copy: self.sign_in_copy,
        }
    }

    /// A plugin that doesn't answer is ready: its check fails then, saying why, rather than the form
    /// asking for fields it doesn't show.
    fn ready(&self, profile: &SavedServer) -> bool {
        let p = profile_of(profile);
        soon(self.worker.call(move |s, x| x.nori_plugin_provider().call_ready(s, &p))).flatten().unwrap_or(true)
    }

    /// Over `transport` (the profile's own connections) for the check alone.
    async fn check(&self, transport: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        let p = profile_of(&profile);
        let checked = self.worker.through(transport).call(move |s, x| x.nori_plugin_provider().call_check(s, &p)).await;
        let checked = checked.ok_or_else(stopped)?.map_err(net_error)?;
        Ok(SavedServer { name: checked.name, url: checked.address, user: checked.user, password: checked.password, api_key: checked.api_key, ..profile })
    }

    fn rules(&self, profile: &SavedServer, guest: bool) -> ProfileRules {
        if let Some((r, _)) = self.rules.read().clone() {
            return r;
        }
        self.ask_rules(self.serving(profile), profile, guest).unwrap_or_else(|| self.shown_rules(None, guest))
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        core.serves(&format!("plugin:{}", self.id))?;
        *core.server.write() = crate::api::Server::default();
        // Keep new calls behind the reopen, and retire the old tickets before
        // the worker can take a queued write with the new credentials.
        let retired = {
            let mut worker = self.serves.write();
            let (changed, reopen, replacing) = {
                let old = self.open.read();
                let changed = old.id != profile.id || old.url != profile.url || old.user != profile.user
                    || old.password != profile.password || old.api_key != profile.api_key;
                (changed, changed || old.kind != profile.kind || old.name != profile.name, changed && !old.id.is_empty())
            };
            if replacing { core.stop_library_downloads(); }
            if let Some(index) = self.index.as_ref().filter(|_| reopen) {
                *index.binding.write() = index::Binding::Pending;
                *self.rules.write() = None;
            }
            let retired = changed.then(|| core.take_stars());
            *self.open.write() = profile.clone();
            // The plugin reads the profile name too. An unchanged save keeps the live session.
            if reopen {
                let serving = self.serving(profile);
                *worker = if self.index.is_some() { serving.while_current() } else { serving };
                worker.reopen();
            }
            retired
        };
        drop(retired);
        let guest = nori_remote::is_guest_key(&profile.api_key);
        let worker = self.serves.read().clone();
        let rules = self.ask_rules(worker, profile, guest);
        // A timeout cannot confirm a previous caller's abandoned rules reply.
        if rules.is_some() || self.index.is_none() {
            self.bind_index(core)?;
        }
        let rules = rules.or_else(|| self.rules.read().as_ref().map(|(r, _)| r.clone()));
        core.set_rules(rules.unwrap_or_else(|| self.shown_rules(None, guest)));
        *core.account.write() = None;
        Ok(())
    }

    async fn rules_settled(&self, client: &Client) -> bool {
        if self.rules.read().is_some() && !self.index.as_ref().is_some_and(|i| i.pending()) {
            return false;
        }
        let before = client.core.rules();
        let profile = self.open.read().clone();
        let guest = nori_remote::is_guest_key(&profile.api_key);
        let worker = self.serves.read().clone();
        self.settle(client, worker, &profile, guest).await;
        client.core.rules() != before
    }

    fn favorites_here(&self) -> bool {
        true
    }

    fn artist_pages_list_top_songs(&self) -> bool {
        true
    }

    fn keeps_favorites(&self, kind: Starrable) -> bool {
        !self.unkept.read().contains(&kind)
    }

    fn scope(&self, _: &Client, read: &Read) -> String {
        match read {
            Read::HomeFeed => self.worker.home_scope(),
            _ => String::new(),
        }
    }

    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        self.answer(client, read, None, true).await
    }

    async fn recording_search(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        self.answer(client, read, None, false).await
    }

    fn snapshot_index(&self) -> bool {
        self.index.is_some()
    }

    fn snapshot_account(&self) -> Option<(String, String)> {
        Some((format!("plugin:{}", self.id), self.index.as_ref()?.scope()?))
    }

    async fn library_state(&self, client: &Client) -> NetResult<Option<super::LibraryState>> {
        let Some(index) = &self.index else { return Ok(None) };
        let Some(scope) = index.scope() else { return Ok(None) };
        let state = self.snapshot(client, &self.calls(client), scope).await?;
        Ok(Some(index::state_of(&state)))
    }

    async fn sync(&self, client: &Client) -> NetResult<crate::IngestStats> {
        let index = self.index.as_ref().ok_or_else(|| super::nowhere("library to sync"))?;
        self.rules_settled(client).await;
        self.sync_index(client, index).await
    }

    fn sync_progress(&self) -> Option<super::local::SyncProgress> {
        self.index.as_ref().and_then(|i| *i.progress.read())
    }

    async fn recent_plays(&self, client: &Client) -> NetResult<Option<Vec<Song>>> {
        let said = self.calls(client).call(|s, x| x.recent_plays(s)).await.ok_or_else(stopped)?;
        let Some(said) = said else { return Ok(None) };
        Ok(Some(self.heard(client, said).await?.into_iter().map(song).collect()))
    }

    async fn home(&self, client: &Client, filter: Option<String>) -> NetResult<(Page, Vec<(String, String)>)> {
        let (said, filters) = self.calls(client).call(move |s, x| {
            s.data_mut().begin_home(filter);
            let result = x.nori_plugin_provider().call_read(&mut *s, &w::Request::HomeFeed);
            let filters = s.data_mut().end_home();
            Ok((result?, filters))
        }).await.ok_or_else(stopped)?;
        let said = self.heard(client, said).await?;
        let feed = page(&Read::HomeFeed, said, &self.cover_sizes).unwrap_or(Page::Feed { v: Vec::new() });
        Ok((client.overlaid(&Read::HomeFeed, feed), filters))
    }

    /// Only show parts that match the current read.
    async fn read_in_parts(&self, client: &Client, read: Read, parts: Parts) -> NetResult<Option<Answer>> {
        self.answer(client, read, Some(parts), true).await
    }

    async fn write(&self, client: &Client, c: Write) -> NetResult<()> {
        self.write_change(client, c, None).await
    }

    async fn edit_playlist_row(&self, client: &Client, id: &str, order: &[String], from: u32, to: Option<u32>) -> NetResult<bool> {
        let (id, order) = (id.to_owned(), order.to_vec());
        let reply = self.calls(client).while_current().call(move |s, x| {
            x.playlist_rows().map(|rows| rows.call_edit_row(s, &id, &order, from, to)).transpose()
        }).await.ok_or_else(stopped)?;
        let Some(said) = reply else { return Ok(false) };
        self.heard(client, said).await?;
        Ok(true)
    }

    async fn write_star(&self, client: &Client, c: Write, ticket: Arc<()>) -> NetResult<()> {
        self.write_change(client, c, Some(ticket)).await
    }

    /// The plugin resolves its songs where they open; the bytes are kept by song and bit rate.
    fn stream(&self, _: &Client, id: String, q: StreamQuality) -> Stream {
        resolved_stream(&address(&self.open.read().id), &id, &q)
    }

    fn ahead(&self) -> Option<usize> {
        self.rules.read().as_ref().and_then(|(_, a)| *a)
    }

    /// A plugin's covers are URLs with their size to fill in: nothing is asked of it per cover.
    fn cover_address(&self, _: &Core, cover: &str, size: u32) -> String {
        sized(cover, crate::covers::ready_size(&self.cover_sizes, size))
    }

    fn cover_sizes(&self) -> &[u32] {
        &self.cover_sizes
    }

    fn resolver(&self, client: &Arc<Client>) -> Option<Arc<dyn ResolveStream>> {
        Some(Arc::new(Resolver { serves: self.serves.clone(), open: self.open.clone(), transport: client.transport.clone(), client: Arc::downgrade(client), parts: Default::default() }))
    }

    fn sign_in_done(&self, address: &str, cookies: &str) -> bool {
        let (a, c) = (address.to_string(), cookies.to_string());
        self.now(move |s, x| x.nori_plugin_provider().call_sign_in_done(s, &a, &c)).unwrap_or(false)
    }

    async fn sign_in(&self, client: &Client, answer: String) -> SignInResult {
        let changed = self.account_change(client);
        let said = self.calls(client).call(move |s, x| {
            let said = x.nori_plugin_provider().call_sign_in(&mut *s, &answer)?;
            if matches!(said, Some(w::SignInResult::SignedIn(_))) { changed(s, x)?; }
            Ok(said)
        }).await.flatten();
        self.signed_in(client, said).await
    }

    async fn start_code(&self, client: &Client) -> NetResult<StartedCode> {
        let c = self.calls(client).call(|s, x| x.nori_plugin_provider().call_start_code(s)).await.ok_or_else(stopped)?.map_err(net_error)?;
        let seconds = |n: u32| std::time::Duration::from_secs(n.into());
        Ok(StartedCode { shown: SignInCode { code: c.code, url: c.url }, every: seconds(c.every), lasts: c.lasts.map(seconds), state: c.state })
    }

    async fn check_code(&self, client: &Client, code: &StartedCode) -> CodeCheck {
        let c = w::SignInCode { code: code.shown.code.clone(), url: code.shown.url.clone(), every: code.every.as_secs() as u32, lasts: code.lasts.map(|l| l.as_secs() as u32), state: code.state.clone() };
        let changed = self.account_change(client);
        let checked = self.calls(client).call(move |s, x| {
            let checked = x.nori_plugin_provider().call_check_code(&mut *s, &c)?;
            if matches!(checked, Some(w::CodeCheck::Done(w::SignInResult::SignedIn(_)))) { changed(s, x)?; }
            Ok(checked)
        }).await.flatten();
        match checked {
            Some(w::CodeCheck::Waiting) => CodeCheck::Waiting,
            Some(w::CodeCheck::Expired) => CodeCheck::Expired,
            Some(w::CodeCheck::Done(said)) => CodeCheck::Done(self.signed_in(client, Some(said)).await),
            None => CodeCheck::Done(SignInResult::Refused),
        }
    }

    fn sign_out(&self, client: &Client) {
        let changed = self.account_change(client);
        block_on(self.calls(client).call(move |s, x| {
            x.nori_plugin_provider().call_sign_out(&mut *s)?;
            changed(s, x)
        }));
        block_on(self.rules_again(client));
    }

    async fn song_refused(&self, client: &Client) {
        let profile = self.open.read().clone();
        // Said already, and no one signed in since.
        if *self.account.read() != AccountState::SignedIn && client.core.rules().needs_account.contains(&profile.id) {
            return;
        }
        crate::alog::info("the provider refused a song for want of an account");
        self.needs_account.store(true, Ordering::Relaxed);
        // The session may have ended unnoticed. The song waits: a long read stops for it.
        let worker = self.serves.read().ahead();
        self.settle(client, worker, &profile, false).await;
    }

    fn account(&self, _client: &Client) -> AccountState {
        *self.account.read()
    }

    fn reminds_to_sign_in(&self, _client: &Client) -> bool {
        *self.reminds.read()
    }

    fn stop_reminding(&self, _client: &Client) {
        *self.reminds.write() = false;
        self.serves.read().post(|s, x| x.nori_plugin_provider().call_stop_reminding(s));
    }

    async fn account_picture(&self, client: &Client) -> Option<String> {
        self.calls(client).call(|s, x| x.nori_plugin_provider().call_account_picture(s)).await.flatten()
    }

    async fn account_id(&self, client: &Client) -> Option<String> {
        self.calls(client).call(|s, x| x.call_account_id(s)).await.flatten()
    }

    async fn account_id_of(&self, profile: &SavedServer, transport: Arc<dyn Transport>) -> Option<String> {
        self.serving(profile).through(transport).call(|s, x| x.call_account_id(s)).await.flatten()
    }

    async fn identities(&self, client: &Client) -> NetResult<Vec<Identity>> {
        let said = self.calls(client).call(|s, x| x.nori_plugin_provider().call_identities(s)).await.ok_or_else(stopped)?;
        let said = self.heard(client, said).await?;
        Ok(said.into_iter().map(|i| Identity { name: i.name, detail: i.detail, picture: i.picture, chosen: i.chosen }).collect())
    }

    async fn choose_identity(&self, client: &Client, index: u32) -> NetResult<()> {
        let changed = self.account_change(client);
        let said = self.calls(client).call(move |s, x| {
            let said = x.nori_plugin_provider().call_choose_identity(&mut *s, index)?;
            if said.is_ok() { changed(s, x)?; }
            Ok(said)
        }).await.ok_or_else(stopped)?;
        self.heard(client, said).await?;
        self.rules_again(client).await;
        Ok(())
    }
}

impl PluginProvider {
    async fn write_change(&self, client: &Client, c: Write, ticket: Option<Arc<()>>) -> NetResult<()> {
        let star = match &c {
            Write::Star { kind, .. } => Some(*kind),
            _ => None,
        };
        let Some(c) = change(c) else { return Err(super::nowhere("place for this change")) };
        let core = client.core.clone();
        // A replacement core can reopen this profile on the shared worker.
        // An identity change on this core retires its own tickets instead.
        let playlist = matches!(&c, w::Change::AddToPlaylist(_) | w::Change::RemoveFromPlaylist(_)
            | w::Change::RenamePlaylist(_) | w::Change::DeletePlaylist(_) | w::Change::CreatePlaylist(_));
        let said = self.calls(client).call_checked(ticket.is_some() || playlist, move |s, x| {
            if ticket.is_some_and(|t| !matches!(core.star_ticket_current(&t), Ok(true))) { return Ok(None) }
            x.nori_plugin_provider().call_write(s, &c).map(Some)
        }).await.ok_or_else(stopped)?.ok_or_else(|| super::nowhere("pending favorite change"))?;
        if let (Some(kind), Err(t::Error { kind: t::ErrorKind::Unsupported, .. })) = (star, &said) {
            let mut unkept = self.unkept.write();
            if !unkept.contains(&kind) {
                unkept.push(kind);
            }
        }
        self.heard(client, said).await
    }

    /// What the plugin answers to `read`, the parts it shows before the whole sent to `parts`.
    async fn answer(&self, client: &Client, read: Read, parts: Option<Parts>, allow_snapshot: bool) -> NetResult<Option<Answer>> {
        let indexed_search = allow_snapshot && self.index.is_some() && matches!(read, Read::Search { .. } | Read::SearchMore { .. }) && client.core.rules().indexed;
        let local = |read| Ok(super::local::reads::page(&client.core, read, &[])?.map(|p| Answer::Page(Box::new(p))));
        if indexed_search && (client.offline() || client.offline_mode()) {
            return local(read);
        }
        if matches!(read, Read::StarredItems) && self.rules.read().as_ref().is_some_and(|(r, _)| r.stars_here) {
            return Ok(None);
        }
        if let Read::ShareLink { kind, id, .. } = &read {
            // A plugin names the address of a song only.
            let link = (*kind == crate::share::ShareKind::Song).then(|| self.song_link.as_ref().and_then(|l| l.of(id))).flatten();
            return Ok(link.map(|v| Answer::Page(Box::new(Page::ShareUrl { v }))));
        }
        let Some(asked) = request(&read) else { return Ok(None) };
        let call = move |s: &mut Store, x: &nori_plugins::wit::Exports| x.nori_plugin_provider().call_read(s, &asked);
        let parts = parts.map(|parts| -> nori_plugins::Parts {
            let (shown, sizes) = (read.clone(), self.cover_sizes.clone());
            Box::new(move |p: w::Page| {
                if !matches!((&shown, &p), (Read::Search { .. } | Read::ArtistById { .. }, w::Page::Found(_)) | (Read::PlaylistById { .. } | Read::PlaylistSongs { .. }, w::Page::Playlist(_))) {
                    return;
                }
                if let Some(page) = page(&shown, p, &sizes) {
                    let _ = parts.unbounded_send(page);
                }
            })
        });
        let long = matches!(read, Read::SongPage { count: i32::MAX, .. } | Read::PlaylistById { .. } | Read::PlaylistSongs { .. } | Read::StarredItems);
        let said = self.calls(client).read(long, parts, call).await;
        match self.heard(client, said.ok_or_else(stopped)?).await {
            Ok(said) => Ok(page(&read, said, &self.cover_sizes).map(|p| Answer::Page(Box::new(p)))),
            Err(e) if indexed_search && e.outcome() == crate::transport::Outcome::Offline && client.core.index_synced() => local(read),
            Err(e) => Err(e),
        }
    }

    /// `said`'s answer as nori's; an account the source refused may have ended, so its rules are asked
    /// anew (the library and likes go while signed out).
    /// What a read or write said; the account asked anew when it was refused, or when it went through
    /// while the session stood ended (the plugin may have taken the session up again).
    async fn heard<T>(&self, client: &Client, said: Result<T, t::Error>) -> NetResult<T> {
        let changed = match &said {
            Err(e) => e.kind == t::ErrorKind::Unauthorized,
            Ok(_) => *self.account.read() == AccountState::Ended,
        };
        if changed {
            self.rules_again(client).await;
        }
        said.map_err(net_error)
    }

    /// How a sign-in went, from what the plugin said; its rules asked anew, since its account may have changed.
    async fn signed_in(&self, client: &Client, said: Option<w::SignInResult>) -> SignInResult {
        let result = match said {
            Some(w::SignInResult::SignedIn(name)) => SignInResult::SignedIn { name },
            Some(w::SignInResult::NoSession) => SignInResult::NoSession,
            Some(w::SignInResult::Unreachable(reason)) => SignInResult::Unreachable { reason },
            Some(w::SignInResult::Refused) | None => SignInResult::Refused,
        };
        self.rules_again(client).await;
        result
    }
}

/// Opens a plugin's stream addresses at the URLs the plugin says, on a loader's thread: those of its
/// profile alone, as the plugin serves it, through its client's connections.
struct Resolver {
    serves: Arc<RwLock<Worker>>,
    open: Arc<RwLock<SavedServer>>,
    transport: Arc<dyn Transport>,
    client: Weak<Client>,
    /// How the last stream resolved is asked for, by address ([`ResolveStream::parts`]).
    parts: parking_lot::Mutex<std::collections::HashMap<String, super::StreamParts>>,
}

impl Resolver {
    /// The bit rate and song of stream address `at`, one of its profile's.
    fn song(&self, at: &str) -> Option<(u32, String)> {
        resolved_song(&address(&self.open.read().id), at)
    }

    fn source(&self, address: &str, used: w::StreamUse, from: Option<u64>) -> Option<NetResult<super::ResolvedRange>> {
        let (kbps, id) = self.song(address)?;
        let kbps = (kbps > 0).then_some(kbps);
        let calls = self.serves.read().through(self.transport.clone());
        // A song about to play waits for it: a long read (all the songs liked) stops meanwhile. A download can wait.
        let calls = if matches!(used, w::StreamUse::Playback) { calls.ahead() } else { calls };
        let said = block_on(calls.call(move |s, x| {
            if let (Some(from), Some(ranges)) = (from, x.playback_range()) {
                return ranges.call_source_at(s, &id, kbps, from, matches!(used, w::StreamUse::Download(_)));
            }
            Ok(x.nori_plugin_provider().call_source(s, &id, kbps, used)?.map(|src| (src, 0)))
        }));
        let (src, wait_ms) = match said.ok_or_else(stopped).and_then(|r| r.map_err(net_error)) {
            Ok(src) => src,
            Err(e) => {
                let refused = self.client.upgrade().filter(|_| matches!(e, NetError::Http { status: 401 }));
                let Some(client) = refused else { return Some(Err(e)) };
                block_on(client.core.provider().song_refused(&client));
                // Signed in as it is, signing in again changes nothing: this song's failure alone.
                let signed_in = client.account() == AccountState::SignedIn;
                return Some(Err(if signed_in { NetError::Http { status: 403 } } else { e }));
            }
        };
        if wait_ms > 120_000 || src.part == Some(0) {
            return Some(Err(NetError::Parse { reason: "invalid stream range or delay".into() }));
        }
        let parts = src.length.zip(src.part).map(|(len, most)| super::StreamParts { len, most });
        Some(Ok(super::ResolvedRange { url: src.url, parts, wait: Duration::from_millis(wait_ms.into()) }))
    }
}

impl ResolveStream for Resolver {
    fn resolve(&self, address: &str) -> Option<NetResult<String>> {
        self.source(address, w::StreamUse::Playback, None).map(|result| result.map(|src| {
            let mut parts = self.parts.lock();
            match src.parts {
                Some(limit) => parts.insert(address.to_string(), limit),
                None => parts.remove(address),
            };
            src.url
        }))
    }

    fn resolve_at(&self, address: &str, from: u64) -> Option<NetResult<super::ResolvedRange>> {
        self.source(address, w::StreamUse::Playback, Some(from))
    }

    fn resolve_rest(&self, address: &str, from: u64) -> Option<NetResult<String>> {
        // This runs on the platform's download worker, after releasing the plugin worker.
        self.source(address, w::StreamUse::Download(from), Some(from)).map(|result| result.map(|src| {
            if !src.wait.is_zero() {
                std::thread::sleep(src.wait);
            }
            src.url
        }))
    }

    fn parts(&self, address: &str) -> Option<super::StreamParts> {
        self.parts.lock().get(address).copied()
    }

    fn refused(&self, address: &str) -> bool {
        if let Some((_, id)) = self.song(address) {
            // Before the address is asked again.
            self.serves.read().ahead().post(move |s, x| x.nori_plugin_provider().call_refused(s, &id));
        }
        false
    }
}

/// Extracts a sanitized `audio/...` MIME type from a stream URL's `mime=` query parameter (such as
/// YouTube's `googlevideo.com` URLs, which carry `mime=audio%2Fwebm` or `mime=audio%2Fmp4`).
fn mime_from_url(url: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next()?;
    let raw = query.split('&').find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == "mime").map(|(_, v)| v))?;
    let mut decoded = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                decoded.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let text = String::from_utf8(decoded).ok()?;
    let base = text.split(';').next()?.trim().to_ascii_lowercase();
    (base.starts_with("audio/") && base.len() > 6 && base.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'+'))).then_some(base)
}

/// Whether `url`'s path ends in `.m3u8` (an HLS playlist, which nori's engine plays as segments
/// rather than a single audio file that can be relayed as-is).
fn is_hls(url: &str) -> bool {
    url.split(['?', '#']).next().is_some_and(|path| path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("m3u8")))
}

/// A song's URLs for another device on the LAN (a plugin's `media`): the provider's own address at the
/// song's own quality, when that is a URL, or resolved on demand through its provider's resolver
/// (such as YouTube Music).
impl nori_plugins::Media for Client {
    fn stream_url(&self, id: &str) -> Option<String> {
        let key = crate::ItemKey::from_text(id);
        let url = self.in_song_source(&key, |c| c.core.provider().stream(c, key.id.clone(), StreamQuality::default()).url)?;
        url.starts_with("http").then_some(url)
    }

    fn has_resolved_stream(&self, id: &str) -> bool {
        let key = crate::ItemKey::from_text(id);
        self.in_song_source(&key, |c| {
            // A jam guest plays through the host's sync session, not as an independent target.
            if c.core.provider.read().hosted {
                return false;
            }
            let url = c.core.provider().stream(c, key.id.clone(), StreamQuality::default()).url;
            !url.is_empty() && !url.starts_with("http") && c.me.upgrade().and_then(|arc| c.core.provider().resolver(&arc)).is_some()
        })
        .unwrap_or(false)
    }

    fn resolve_stream(&self, id: &str) -> Option<nori_plugins::ResolvedStream> {
        let key = crate::ItemKey::from_text(id);
        self.in_song_source(&key, |c| {
            if c.core.provider.read().hosted {
                return None;
            }
            let address = c.core.provider().stream(c, key.id.clone(), StreamQuality::default()).url;
            if address.is_empty() || address.starts_with("http") {
                return None;
            }
            let arc = c.me.upgrade()?;
            let resolver = c.core.provider().resolver(&arc)?;
            let url = resolver.resolve(&address)?.ok()?;
            if !url.starts_with("http") || is_hls(&url) {
                return None;
            }
            let part = resolver.parts(&address).map(|p| p.most).filter(|&m| m > 0);
            let content_type = mime_from_url(&url);
            Some(nori_plugins::ResolvedStream { url, part, content_type })
        })?
    }

    fn stream_refused(&self, id: &str) {
        let key = crate::ItemKey::from_text(id);
        let _ = self.in_song_source(&key, |c| {
            if c.core.provider.read().hosted {
                return;
            }
            let address = c.core.provider().stream(c, key.id.clone(), StreamQuality::default()).url;
            if address.is_empty() || address.starts_with("http") {
                return;
            }
            if let Some(resolver) = c.me.upgrade().and_then(|arc| c.core.provider().resolver(&arc)) {
                resolver.refused(&address);
            }
        });
    }

    fn cover_url(&self, id: &str, size: u32) -> Option<String> {
        self.core.cover_address(id.to_string(), size).filter(|url| url.starts_with("http"))
    }

    /// A local profile's song, from its file here.
    fn file(&self, id: &str) -> Option<Box<dyn nori_plugins::SongBytes>> {
        let file = self.source_file(&crate::ItemKey::from_text(id))?.open().ok()?;
        Some(Box::new(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_ranges_reach_the_provider_without_waiting_on_its_worker() {
        use nori_plugins::testing::{fixture, Quiet, FIXTURE};
        let dir = nori_testdir::TempDir::new("provider-range");
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        let (client, _) = crate::client::tests::client(Default::default());
        plugins.install(&fixture("")).unwrap();
        client.core.use_kinds(crate::providers::Kinds::with_plugins(plugins.clone()));
        client.core.configure_profile(SavedServer {
            id: "paired".into(), name: "signed in".into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default()
        }).unwrap();
        let resolver = client.stream_resolver().unwrap();
        let address = "plugin-song:paired|0/test-prefix";
        let at = |from| resolver.resolve_at(address, from).unwrap().unwrap();
        let first = at(0);
        let rest = at(100);
        assert_eq!((first.parts.unwrap().most, first.wait), (100, Duration::ZERO));
        assert_eq!((rest.parts.unwrap().most, rest.wait), (900, Duration::from_secs(7)));
        assert_eq!(resolver.resolve_rest(address, 100).unwrap().unwrap(), format!("{}?from=100", first.url));
    }

    #[test]
    fn provider_progress_roundtrips_through_the_open_profile() {
        use nori_plugins::testing::{fixture, Quiet, FIXTURE};
        use crate::scrobblers::ProgressState;
        let dir = nori_testdir::TempDir::new("provider-progress");
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        let (client, _) = crate::client::tests::client(Default::default());
        let key = crate::ItemKey::own("episode");
        client.request_resume(&key, || panic!("ordinary playback needs no pending request"));
        plugins.install(&fixture("")).unwrap();
        client.core.use_kinds(crate::providers::Kinds::with_plugins(plugins.clone()));
        client.core.configure_profile(SavedServer {
            id: "paired".into(), name: "signed in".into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default()
        }).unwrap();
        let resume = |duration| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (request, answer) = nori_player::pipeline::Resume::new(duration, move || tx.send(()).unwrap());
            client.request_resume(&key, || request);
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            *answer.get().unwrap()
        };
        assert!(client.saves_progress(&key));
        client.save_progress(&key, 41_000, ProgressState::Stopped);
        assert_eq!(resume(90_000), 41_000);
        assert_eq!(resume(40_000), 0);
        client.save_progress(&key, 90_000, ProgressState::Ended);
        assert_eq!(resume(90_000), 0);
    }

    #[test]
    fn a_paired_profile_opens_after_install_and_refreshes_home_and_account_in_place() {
        use nori_plugins::testing::{fixture, Quiet, FIXTURE};
        let dir = nori_testdir::TempDir::new("paired-provider");
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        let (client, _) = crate::client::tests::client(Default::default());
        client.core.use_kinds(crate::providers::Kinds::with_plugins(plugins.clone()));
        let open = |name: &str| client.core.configure_profile(SavedServer {
            id: "paired".into(), name: name.into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default()
        });
        assert!(matches!(open("feed"), Err(crate::CoreError::NoProvider { .. })));
        plugins.install(&fixture("home")).unwrap();
        open("feed").unwrap();
        block_on(client.rules_settled());
        let feed = || block_on(client.clone().home_feed_refreshed()).unwrap().unwrap();
        assert_eq!(feed()[0].songs[0].title, "Here");
        assert_eq!(client.home_filters().unwrap().len(), 1);
        block_on(client.choose_identity(1)).unwrap();
        assert!(client.home_feed_kept().unwrap().is_none());
        assert!(client.home_filters().unwrap().is_empty());
        assert_eq!(feed()[0].songs[0].title, "Here");
        // The fixture reads the account from the profile in its open callback.
        open("signed in").unwrap();
        assert_eq!(client.account(), AccountState::SignedIn);
        open("ended").unwrap();
        assert_eq!(client.account(), AccountState::Ended);
    }

    fn favorite_profile(user: &str) -> SavedServer {
        SavedServer {
            id: "paired".into(), name: "ended".into(), user: user.into(),
            kind: ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }, ..Default::default()
        }
    }

    fn favorite_account(dir: &std::path::Path) -> (Arc<Client>, Worker) {
        use nori_plugins::testing::{fixture, Quiet, FIXTURE};
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        plugins.install(&fixture("home")).unwrap();
        let (client, _) = crate::client::tests::client(Default::default());
        client.core.use_kinds(crate::providers::Kinds::with_plugins(plugins.clone()));
        client.core.configure_profile(favorite_profile("")).unwrap();
        block_on(client.rules_settled());
        // The fixture resumes the account on the first read.
        block_on(client.read_now(Read::SongById { id: "who".into() })).unwrap();
        assert!(!client.core.rules().stars_here);
        (client, plugins.worker(FIXTURE).unwrap())
    }

    #[test]
    fn a_partial_service_list_cannot_discard_a_downloaded_playlist() {
        use nori_transfers::kept::{keep, KeptCheck};
        let dir = nori_testdir::TempDir::new("plugin-kept");
        let (client, _) = favorite_account(dir.path());
        let id = "unlisted";
        let ids = ["saved".to_string()];
        {
            let mut db = client.core.db.lock();
            nori_transfers::transfers::queue_rows(&mut db, [Song { id: ids[0].clone(), ..Default::default() }], None).unwrap();
            keep(&mut db, id, &ids, &ids).unwrap();
        }
        let change = block_on(client.kept_playlists_sync(KeptCheck::Opened)).unwrap();
        assert!(change.gone.is_empty());
        let removed = block_on(client.kept_playlist_written(Write::DeletePlaylist { id: id.into() })).unwrap();
        assert_eq!(removed.gone, [crate::ItemKey::own("saved")]);
    }

    #[test]
    fn playlist_edits_reach_the_plugin_with_the_original_occurrence() {
        use crate::sources::PlaylistChange;
        let dir = nori_testdir::TempDir::new("plugin-playlist-row");
        let (client, _) = favorite_account(dir.path());
        let list = crate::Playlist { id: "test-repeat".into(), ..Default::default() };
        let songs = vec!["a".into(), "b".into(), "a".into()];
        let change = |from, to| block_on(client.clone().playlist_change(list.clone(), PlaylistChange::Move { songs: songs.clone(), from, to }));
        change(2, 0).unwrap();
        assert!(change(0, 2).is_err(), "the fixture refuses the wrong occurrence");

        let (new, _) = crate::client::tests::client(Default::default());
        new.core.use_kinds(client.core.kinds.read().clone());
        new.core.configure_profile(favorite_profile("another")).unwrap();
        block_on(new.read_now(Read::SongById { id: "who".into() })).unwrap();
        assert!(block_on(client.core.provider().edit_playlist_row(&client, &list.id, &songs, 2, None)).is_err(),
            "a retired opening must not fall through to a legacy removal");
    }

    #[test]
    fn playlist_preview_sends_the_selected_duplicate_and_retires_on_account_change() {
        use crate::sources::PlaylistChange;
        let dir = nori_testdir::TempDir::new("plugin-playlist-preview");
        let (client, _) = favorite_account(dir.path());
        let list = crate::Playlist { id: "test-repeat".into(), ..Default::default() };
        let request = || client.clone().prepare_playlist_change(list.clone(), PlaylistChange::Move {
            songs: vec!["a".into(), "b".into(), "a".into()], from: 2, to: 0,
        });
        let mut detail = crate::PlaylistDetail::new(list.clone(), [("a", "first"), ("b", "middle"), ("a", "last")]
            .map(|(id, title)| Song { id: id.into(), title: title.into(), ..Default::default() }).into());
        let edit = request();
        assert!(edit.preview_detail(&mut detail));
        assert_eq!(detail.songs[0].title, "last");
        block_on(edit.send()).unwrap();
        assert!(!edit.preview());
        assert!(block_on(edit.send()).is_err());
        let old = request();
        let later = request();
        client.core.configure_profile(favorite_profile("another")).unwrap();
        assert!(!old.preview() && !later.preview());
        assert!(block_on(later.send()).is_err());
        assert!(block_on(old.send()).is_err());
    }

    #[test]
    fn a_replacement_core_cannot_receive_an_old_plugin_favorite() {
        use crate::providers::harness::Marked;
        use futures_util::FutureExt;
        let dir = nori_testdir::TempDir::new("favorite-replacement");
        let (old, _) = favorite_account(dir.path());
        let press = |on| old.clone().prepare_star(None, Starrable::Song, "who".into(), on, Arc::new(Marked)).unwrap();
        let (add, remove) = (press(true), press(false));
        let mut waiting = std::pin::pin!(remove.send());
        assert!(waiting.as_mut().now_or_never().is_none());

        // Android opens a fresh core over the same plugins when a saved profile changes.
        let (new, _) = crate::client::tests::client(Default::default());
        new.core.use_kinds(old.core.kinds.read().clone());
        new.core.configure_profile(favorite_profile("another")).unwrap();
        block_on(new.read_now(Read::SongById { id: "who".into() })).unwrap();
        assert!(!new.core.rules().stars_here);
        drop(add);
        assert!(matches!(block_on(waiting), Err(NetError::Api { reason, .. }) if reason.contains("pending favorite")));
        block_on(new.star(Starrable::Song, "who".into(), false, Arc::new(Marked))).unwrap();
    }

    #[test]
    fn changing_plugin_credentials_forgets_listed_favorites_with_the_marks() {
        use crate::providers::harness::Marked;
        let dir = nori_testdir::TempDir::new("favorite-membership");
        let (client, _) = favorite_account(dir.path());
        let starred = || client.core.starred(Starrable::Song, "who", false);
        client.core.listed.lock().set(Starrable::Song, "who", true);
        assert!(starred());
        block_on(client.star(Starrable::Song, "who".into(), false, Arc::new(Marked))).unwrap();
        assert!(!starred());
        client.core.configure_profile(favorite_profile("another")).unwrap();
        assert!(!starred(), "clearing the mark must not reveal the former account's list");
    }

    #[test]
    fn queued_favorites_belong_to_the_account_that_reserved_them() {
        use crate::providers::harness::Marked;
        let dir = nori_testdir::TempDir::new("favorite-sign-in");
        let (client, _) = favorite_account(dir.path());
        let unstar = || client.clone().prepare_star(None, Starrable::Song, "who".into(), false, Arc::new(Marked)).unwrap();
        let old = unstar();
        assert_eq!(block_on(client.sign_in("invalid".into())), SignInResult::Refused);
        assert!(!client.core.starred(Starrable::Song, "who", true), "a failed sign-in kept the press");
        assert!(matches!(block_on(client.sign_in("another account".into())), SignInResult::SignedIn { .. }));
        assert!(block_on(old.send()).is_err());

        let old = unstar();
        let provider = client.core.provider();
        let code = block_on(provider.start_code(&client)).unwrap();
        assert!(!client.core.starred(Starrable::Song, "who", true), "asking for a code keeps the press");
        assert!(matches!(block_on(provider.check_code(&client, &code)), CodeCheck::Done(SignInResult::SignedIn { .. })));
        assert!(block_on(old.send()).is_err());

        let old = unstar();
        client.sign_out();
        assert!(block_on(old.send()).is_err());
    }

    #[test]
    fn favorites_queued_before_an_identity_change_cannot_reach_the_new_channel() {
        use crate::providers::harness::Marked;
        use futures_util::FutureExt;
        let dir = nori_testdir::TempDir::new("favorite-identity");
        let (client, worker) = favorite_account(dir.path());
        let press = |on| client.clone().prepare_star(None, Starrable::Song, "who".into(), on, Arc::new(Marked)).unwrap();
        let (first, next) = (press(true), press(false));
        let mut next = std::pin::pin!(next.send());
        assert!(next.as_mut().now_or_never().is_none());

        // Dispatch the first press behind the switch, while both still see the old account.
        let (release, held) = std::sync::mpsc::channel();
        worker.post(move |_, _| { let _ = held.recv_timeout(nori_testdir::STUCK); Ok(()) });
        let mut choose = std::pin::pin!(client.choose_identity(1));
        assert!(choose.as_mut().now_or_never().is_none());
        let mut first = std::pin::pin!(first.send());
        assert!(first.as_mut().now_or_never().is_none());
        release.send(()).unwrap();
        block_on(worker.call(|_, _| Ok(()))).unwrap();

        // The worker has switched. The caller has yet to ask for the new channel's rules.
        assert!(matches!(first.now_or_never(), Some(Err(NetError::Api { reason, .. })) if reason.contains("pending favorite")));
        assert!(next.now_or_never().unwrap().is_err());
        assert!(client.core.starring.lock().is_empty());
        let _new = press(true);
        block_on(choose).unwrap();
        assert!(client.core.starred(Starrable::Song, "who", false));
    }

    /// Where the account can't keep favorites (signed out, or none at all), seals are kept here and
    /// Library has them; signed in, they are the account's; a guest has none.
    /// A plugin reads an artist's top songs from the artist's page, asked by the artist's id; nori's read
    /// names the artist too, for a server, which asks by name.
    #[test]
    fn top_songs_are_asked_by_the_artists_id() {
        let top = |id: Option<&str>| request(&Read::TopSongs { name: "Daft Punk".into(), id: id.map(str::to_string) });
        assert!(matches!(top(Some("yt-UC1")), Some(w::Request::Artist(id)) if id == "yt-UC1"), "{:?}", top(Some("yt-UC1")));
        assert!(top(None).is_none(), "no id: nothing to ask");
    }

    /// A plugin's album lasts as long as its songs together, however long a plugin says they are.
    #[test]
    fn an_albums_length_is_its_songs_together() {
        use nori_plugins::convert::{album_out, song_out};
        let s = |duration: u32| song_out(&Song { id: "s".into(), duration, ..Default::default() });
        let length = |durations: &[u32]| match page(&Read::AlbumById { id: "al".into() }, w::Page::Album(t::AlbumPage { album: album_out(&Default::default()), songs: durations.iter().map(|&d| s(d)).collect() }), &[]) {
            Some(Page::AlbumPage { v }) => v.album.duration,
            other => panic!("{other:?}"),
        };
        assert_eq!(length(&[60, 61]), 121);
        assert_eq!(length(&[u32::MAX, 1]), u32::MAX, "past the type's end it stops there");
    }

    #[test]
    fn plugin_profiles_keep_device_library_and_streaming_settings() {
        use crate::settings_pages::{pages, SettingsClient, SettingsPage, SettingsPart};
        let profile = rules(None, false);
        for client in [SettingsClient::Desktop, SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Terminal] {
            let shown = pages(client, &profile.settings);
            assert!(shown.contains(&SettingsPage::Devices) && shown.contains(&SettingsPage::Library), "{client:?}: {shown:?}");
        }
        assert!(profile.settings.contains(&SettingsPart::Streaming));
        let guest = rules(None, true);
        assert!(!guest.settings.contains(&SettingsPart::Devices) && !guest.settings.contains(&SettingsPart::Library));
    }

    #[test]
    fn favorites_the_account_cant_keep_are_kept_here() {
        let said = |stars: bool| Some(w::ProfileRules { account: stars, downloads: true, radio: true, feed: true, stars, scrobbles: false, sections: vec![w::LibrarySection::History], measures: true, ahead: None });
        let out = rules(said(false), false);
        assert_eq!((out.stars, out.stars_here), (true, true));
        assert_eq!(out.sections, [LibrarySection::History, LibrarySection::Favourites]);
        let signed_in = rules(said(true), false);
        assert_eq!((signed_in.stars, signed_in.stars_here, signed_in.sections), (true, false, vec![LibrarySection::History]));
        let guest = rules(said(false), true);
        assert_eq!((guest.stars, guest.stars_here, guest.sections.len()), (false, false, 0));
    }

    /// Signed in with its playlists in Library, they can be made and changed; not signed out, without
    /// them, or as a guest.
    #[test]
    fn an_accounts_playlists_can_be_changed() {
        let said = |account: bool, sections: Vec<w::LibrarySection>| Some(w::ProfileRules { account, downloads: true, radio: true, feed: true, stars: account, scrobbles: false, sections, measures: true, ahead: None });
        let lists = || vec![w::LibrarySection::Playlists];
        assert!(rules(said(true, lists()), false).playlists);
        assert!(!rules(said(false, lists()), false).playlists);
        assert!(!rules(said(true, Vec::new()), false).playlists);
        assert!(!rules(said(true, lists()), true).playlists);
    }

    #[test]
    fn mime_from_url_extracts_audio_types() {
        assert_eq!(mime_from_url("https://rr1.googlevideo.com/videoplayback?itag=251&mime=audio%2Fwebm&dur=180").as_deref(), Some("audio/webm"));
        assert_eq!(mime_from_url("https://rr1.googlevideo.com/videoplayback?mime=audio%2Fmp4%3B+codecs%3Dmp4a#frag").as_deref(), Some("audio/mp4"));
        assert_eq!(mime_from_url("https://rr1.googlevideo.com/videoplayback?mime=video%2Fmp4"), None);
        assert_eq!(mime_from_url("https://rr1.googlevideo.com/videoplayback?itag=251"), None);
    }

    #[test]
    fn media_resolves_provider_streams_and_https_covers() {
        use nori_plugins::Media;
        let yt = crate::providers::fake::source(String::new(), "yt");
        assert!(yt.stream_url("f-1").is_none());
        assert!(yt.has_resolved_stream("f-1"));
        let resolved = yt.resolve_stream("f-1").expect("fake provider resolves its stream");
        assert_eq!(resolved.url, "https://fake.example/f-1");
        let cover = yt.cover_url("https://lh3.googleusercontent.com/abc=w{size}-h{size}", 600);
        assert_eq!(cover.as_deref(), Some("https://lh3.googleusercontent.com/abc=w1200-h1200"));

        // Also resolves a provider source inside a merged/group profile via its ItemKey text.
        let (group, _) = crate::client::tests::client(crate::client::NetProfile::default());
        group.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        group.core.source_added("yt".into(), yt).unwrap();
        let key = crate::ItemKey { source: Some("yt".into()), id: "f-1".into() }.text().into_owned();
        assert!(group.stream_url(&key).is_none());
        assert!(group.has_resolved_stream(&key));
        assert_eq!(group.resolve_stream(&key).unwrap().url, "https://fake.example/f-1");
        let cover_key = crate::ItemKey { source: Some("yt".into()), id: "https://lh3.googleusercontent.com/abc=w{size}-h{size}".into() }.text().into_owned();
        assert_eq!(group.cover_url(&cover_key, 600).as_deref(), Some("https://lh3.googleusercontent.com/abc=w1200-h1200"));

        let mut sent = Some(cover_key);
        crate::providers::hosted::remote_art(&group.core, &Some("yt".into()), crate::db::ItemKind::Song, "f-1", &mut sent);
        let (peer, _) = crate::client::tests::client(crate::client::NetProfile::default());
        assert_eq!(peer.cover_url(&sent.unwrap(), 320).as_deref(), Some("https://lh3.googleusercontent.com/abc=w1200-h1200"));

        // HLS playlists (.m3u8) are played as segments by nori's engine, never relayed as a file.
        let hls_key = crate::ItemKey { source: Some("yt".into()), id: "stream.m3u8?token=1".into() }.text().into_owned();
        assert!(group.resolve_stream(&hls_key).is_none());
        assert!(is_hls("https://cdn.example/track/index.M3U8#part"));
        assert!(!is_hls("https://cdn.example/track/audio.mp4?ext=.m3u8"));

        // A jam guest's hosted profile stays on Feed::Sound rather than resolving as a cast target.
        let (guest, _) = crate::client::tests::client(crate::client::NetProfile::default());
        *guest.core.provider.write() = crate::providers::Installed {
            kind: crate::settings::ServerKind::Subsonic,
            provider: Arc::new(crate::providers::hosted::HostedProvider {
                kind: crate::settings::ServerKind::Subsonic,
                files: false,
                cover_scope: "s".into(),
                likes: Default::default(),
            }),
            hosted: true,
        };
        assert!(!guest.has_resolved_stream("s-1"));
        assert!(guest.resolve_stream("s-1").is_none());
    }
}
