//! nori music core: the `Core` a platform opens per server profile (database, server address, response
//! parsing into the index) and the domain calls over it. Re-exports the domain crates.

/// Lets `$t` cross threads, settled here once. Left to the compiler, every async provider method proves it again
/// through the whole loop of Core, Remote and Client, which took half of this crate's compile time.
macro_rules! crosses_threads {
    ($t:ident { $($(#[$on:meta])* $field:ident),* $(,)? }) => {
        // SAFETY: what the compiler would find by itself: every field is `Send` and `Sync`. The function below fails to
        // compile when one is not, or ("pattern requires `..`") when a new field is missing from the list: add it there.
        unsafe impl Send for $t {}
        unsafe impl Sync for $t {}
        const _: fn(&$t) = |whole| {
            fn crosses<T: Send + Sync>(_: &T) {}
            let $t { $($(#[$on])* $field),* } = whole;
            $($(#[$on])* crosses($field);)*
        };
    };
}

pub mod automix;
pub mod transfers;
pub mod queue;
pub mod bridge;
pub mod cached;
pub mod history;
pub mod m3u;
pub mod mixes;
pub mod profiles;
pub mod smart;
pub mod actions;
pub mod browse;
pub mod covers;
pub mod search;
pub mod shown;
pub mod client;
pub mod cache_policy;
pub mod race;
pub mod stream;
pub mod autofill;
mod similar;
pub mod car;
pub mod playlist;
mod previous;
pub mod library;
mod discover;
/// What plugins add to Home and Search.
pub mod companions;
pub mod home;
pub mod overview;
pub mod stage;
pub mod update;
pub mod support;
pub mod radio;
pub mod remote;
pub mod jam_pick;
pub mod jam_share;
pub mod moved;
pub mod destination;
pub mod places;
pub mod providers;
pub mod scrobblers;
pub mod sources;
mod copies;
pub use copies::{PlaybackSource, RecordingFallback, RecordingInfo};
pub mod mixed_playlists;
pub mod imported;
mod favorites;
pub mod words;
pub mod report;
pub mod share;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::{Mutex, RwLock};
use rusqlite::{params, Connection, OptionalExtension};

pub use nori_db::{self as db, background};

/// The kv prefix of a library list still settling ([`Core::settle_list`]): the time it settles, in ms.
const SETTLE: &str = "settle:";
/// How long a source may take to list a heart's change to its library lists; YouTube Music took about
/// 15 s for a subscription.
pub(crate) const SETTLE_MS: i64 = 60_000;
/// The library lists a heart can change the membership of ([`client::Client::lists_hold_favorites`]).
pub(crate) const MEMBERSHIP_PAGES: [&str; 3] = ["page:artists", "page:albums/", "page:playlists"];

impl Core {
    /// The covers the downloads name, finished ones first, the latest first, each once: without reading
    /// the songs. A cover of another source's names that source, as its song's does ([`Keyed::of_source`]).
    pub(crate) fn downloads_covers(&self) -> Result<Vec<String>> {
        let c = self.db.lock();
        let mut covers = Vec::new();
        for done in [true, false] {
            let mut st = c.prepare_cached(&format!("SELECT cover_art, nullif(server, sid()) FROM downloads WHERE {} AND cover_art IS NOT NULL GROUP BY server, cover_art ORDER BY max(ts) DESC", downloads_where(done)))?;
            let rows = st.query_map([], |r| Ok(ItemKey { id: r.get(0)?, source: r.get(1)? }))?;
            covers.extend(db::decoded(rows, "downloads' covers")?.into_iter().map(|key| key.text().into_owned()));
        }
        Ok(covers)
    }
}

/// The finished downloads, or the others, of the profile. `done` is written out since the index of the
/// unfinished serves only a query that names them, and `+server` leads to it: SQLite would read every
/// download of the profile otherwise.
fn downloads_where(done: bool) -> &'static str {
    if done {
        concat!("server ", db::in_profile!(), " AND done=1")
    } else {
        concat!("+server ", db::in_profile!(), " AND done=0")
    }
}

/// Whether page `key` is a library list still settling ([`Core::settle_list`]).
fn settling(c: &rusqlite::Connection, key: &str) -> bool {
    MEMBERSHIP_PAGES.iter().filter(|p| key.starts_with(*p)).any(|p| {
        db::kv_get(c, &format!("{SETTLE}{p}")).ok().flatten().and_then(|t| t.parse::<i64>().ok()).is_some_and(|until| db::now_ms() < until)
    })
}
pub use nori_model::{alog, deciders, door, heap, lines, locked, model, numbers, recovery, CoreError, SmartProblem, Unopened};
#[cfg(feature = "plugins")]
pub use nori_backup as backup;
#[cfg(feature = "cert")]
pub use nori_cert as cert;
pub use nori_local as local;
pub use nori_sync as sync;
pub use nori_devices::{autoeq, outputs};
pub use nori_library::{merged, menus, offer, paged, pages, rows, sketch, spotify, stars};
pub use nori_lyrics::{follow as lyrics_follow, formats, look, lrclib, lyrics, services};
pub use nori_net::{api, transport};
#[cfg(not(target_arch = "wasm32"))]
pub use nori_net::whole;

/// `q` without the songs `gone` names: the place goes to the next song kept in play order, from its
/// start, and the shuffled order and the songs' marks follow the songs kept.
fn queue_without(q: PlayQueue, gone: impl Fn(&Song) -> bool) -> PlayQueue {
    let kept = q.songs.iter().map(|s| !gone(s)).collect();
    queue_of(q, kept)
}

/// `q` with only the songs marked in `kept`, as [`queue_without`] says.
fn queue_of(mut q: PlayQueue, kept: Vec<bool>) -> PlayQueue {
    if kept.iter().all(|k| *k) {
        return q;
    }
    let mut places = Vec::with_capacity(kept.len());
    let mut n = 0;
    for &k in &kept {
        places.push(k.then_some(n));
        n += u32::from(k);
    }
    let moved = |i: u32| places.get(i as usize).copied().flatten();
    let plays: Vec<u32> = q.order.clone().unwrap_or_else(|| (0..kept.len() as u32).collect());
    let from = plays.iter().position(|&i| i == q.index).unwrap_or(0);
    if moved(q.index).is_none() {
        q.position_ms = 0;
    }
    q.index = plays.iter().cycle().skip(from).take(plays.len()).find_map(|&i| moved(i)).unwrap_or(0);
    q.arranged = q.order.as_ref().zip(q.arranged).and_then(|(o, last)| queue::settled_to(o, last, moved));
    q.order = q.order.map(|o| o.into_iter().filter_map(moved).collect());
    q.queued = q.queued.into_iter().filter_map(moved).collect();
    q.auto = q.auto.into_iter().filter_map(moved).collect();
    q.songs = q.songs.into_iter().zip(kept).filter_map(|(s, k)| k.then_some(s)).collect();
    q
}
pub use nori_perf::perf_log;
pub use nori_queue::{follow, heard, mix_view, rules, scrobble, sleep, tuning, undo};
pub use nori_queue::deciders::button_act;
pub use nori_settings::{credits, dsp, lyrics_sources, overrides, pictures, proxy, settings, settings_model, settings_pages, settings_store, setup};
pub use nori_settings::settings::parse_eq_preset;
pub use nori_model::model::*;
pub use nori_library::pages::{AlbumDetail, ArtistDetail, PlaylistDetail, Starred};

use nori_model::Result;

#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ServerConfig {
    pub url: String,
    pub user: String,
    pub password: String,
    /// OpenSubsonic API key; when set it is used instead of user and password.
    pub api_key: Option<String>,
    pub legacy_auth: bool,
}

/// The sign-in a saved profile keeps.
pub fn server_config(p: &settings::SavedServer) -> ServerConfig {
    ServerConfig { url: p.url.clone(), user: p.user.clone(), password: p.password.clone(), api_key: (!p.api_key.is_empty()).then(|| p.api_key.clone()), legacy_auth: p.legacy_auth }
}

/// The addresses, folders and second address's bitrate a saved profile keeps.
pub fn net_profile(p: &settings::SavedServer) -> client::NetProfile {
    client::NetProfile { url: p.url.clone(), alt_url: p.alt_url.clone(), music_folder_ids: p.music_folder_ids.clone(), alt_max_bit_rate: p.alt_max_bit_rate.max(0) as u32 }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Param {
    pub key: String,
    pub value: String,
}

/// A Subsonic account's user and what it signs in with.
pub(crate) struct Account {
    pub(crate) user: String,
    pub(crate) secret: Secret,
}

pub(crate) enum Secret {
    /// An API key.
    Key,
    /// A password, which Navidrome's own API also logs in with.
    Password(String),
}

impl Account {
    /// The user and password Navidrome's own API logs in with; None with an API key.
    pub(crate) fn login(&self) -> Option<(String, String)> {
        match &self.secret {
            Secret::Password(p) => Some((self.user.clone(), p.clone())),
            Secret::Key => None,
        }
    }
}

/// SQLite counts this connection's writes separately from commits on other profiles' connections.
fn db_revision(c: &Connection) -> rusqlite::Result<(u64, i64)> {
    let version = c.prepare_cached("PRAGMA data_version")?.query_row([], |r| r.get(0))?;
    Ok((c.total_changes(), version))
}

/// Keep just the opening page. Its SQL includes the sort, star filter and visible member rows.
struct FirstSongs {
    sql: String,
    args: (u32, u32, u32),
    revision: (u64, i64),
    songs: Vec<Song>,
    read: usize,
}

#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Core {
    /// The saved profile it is the core of, by what its rows are kept under (`settings::server_db_id`).
    id: String,
    /// Also its session's profile database while this is the newest core.
    db: Arc<Mutex<Connection>>,
    server: RwLock<api::Server>,
    /// The downloads table in memory and the platform's download reports (transfers.rs).
    downloads: Arc<transfers::Downloads>,
    /// One automatic sync at a time for the playlists kept in these rows.
    kept_sync: Arc<futures_util::lock::Mutex<()>>,
    /// A song was starred or unstarred since the favorites kept downloaded were last asked for.
    favorites_moved: std::sync::atomic::AtomicBool,
    /// What the platform's stream cache holds whole (cached.rs).
    cached: cached::Cached,
    /// What the station playing announced last that the library has a cover for, and that cover (radio.rs).
    aired: Mutex<Option<(String, String)>>,
    /// Serializes an output change with the local part of applying or undoing its AutoEQ curve.
    output: Mutex<Option<profiles::OutputArrival>>,
    /// Output reports that have already superseded a fetch, before the engine takes them.
    pub pending_outputs: Arc<std::sync::atomic::AtomicUsize>,
    /// The "For you" row (mixes/board.rs).
    board: Mutex<mixes::board::Board>,
    /// Held through a mix's draw, so that none is drawn twice: Discover gives up `db` between its reads.
    /// Taken before `db`.
    drawing: Mutex<()>,
    /// This session's star changes, overlaid on the server's favourites.
    stars: Mutex<stars::Marks>,
    /// The favourites the source listed last, under this session's marks.
    listed: Mutex<stars::Ids>,
    /// When each artist the source listed last among the favourites was starred, by id, where it said:
    /// the artists list, which lists no dates, goes by them in its Favorite order.
    artists_starred: Mutex<std::collections::HashMap<String, i64>>,
    /// The favourites kept on this device (favorites.rs).
    here: Mutex<stars::Ids>,
    /// The profile's own playlists sealed on this device, each with when (favorites.rs).
    playlists_here: Mutex<std::collections::HashMap<String, i64>>,
    /// Ratings set this session via Subsonic `setRating`, by item id (over `user_rating` on older records).
    ratings: Mutex<std::collections::HashMap<String, u8>>,
    remote: Mutex<std::sync::Weak<remote::Remote>>,
    /// Favorite writes in press order at this source ([`Client::prepare_star`]).
    starring: Mutex<Vec<library::PendingStar>>,
    playlist_edits: Mutex<Vec<sources::Pending>>,
    cache_revision: AtomicU64,
    /// Serializes committing a library batch with turning it off or clearing downloads.
    library_commit: Mutex<()>,
    /// Retires a pending download confirmation when the plugin changes account or channel.
    account_revision: AtomicU64,
    /// Scopes paired-library validators to this open database.
    #[cfg(not(target_arch = "wasm32"))]
    favorites_version: Mutex<Option<Box<providers::local::favorites::FavoritesVersion>>>,
    /// When this session last let Home draw other random albums ([`Core::random_draws_renewed`]), in
    /// milliseconds; 0 before it did.
    draws_renewed_ms: std::sync::atomic::AtomicI64,
    /// A provider's answers this session, by cache key, with when they came ([`Client::kept_stored`]).
    kept: Mutex<std::collections::HashMap<String, cache_policy::Kept>>,
    asking: cache_policy::Asking,
    /// Home as last shown this session: a refresh drops the kept page, and the new feed is merged into
    /// this one.
    home: Mutex<Option<cache_policy::Home>>,
    /// When the plugins' shelves on Home were answered this session (companions.rs).
    shelves_answered: Mutex<companions::ShelvesAnswered>,
    /// The queue this core saves and restores and its clients fill.
    pub session: Arc<nori_queue::Session>,
    /// The Subsonic account the LAN's remote control proves with; None for a guest or a provider's
    /// profile.
    account: RwLock<Option<Account>>,
    /// Endpoint and scoped credential of a temporary LAN jam guest: set exactly while the provider is the
    /// jam host's ([`providers::hosted::HostedProvider`]).
    lan_jam: RwLock<Option<(String, String)>>,
    /// The profile is a visitor's ([`share::visitor_profile`]), with no library.
    visitor: std::sync::atomic::AtomicBool,
    /// What the app offers over the profile (a jam guest's: the host's library, read only).
    rules: RwLock<browse::ProfileRules>,
    /// Told the rules whenever they change ([`Core::watch_rules`]).
    rules_shown: RwLock<Option<Arc<dyn browse::RulesShown>>>,
    /// What the profile plays from (providers/).
    provider: RwLock<providers::Installed>,
    /// The profile's other sources, in order (sources.rs).
    sources: RwLock<Vec<sources::Source>>,
    recent: Mutex<Option<Arc<browse::Recent>>>,
    first_songs: Mutex<Option<FirstSongs>>,
    import_files: Mutex<Option<copies::ImportFiles>>,
    /// The album lists read across the sources so far, by the key of their first page (sources.rs).
    album_lists: Mutex<std::collections::HashMap<String, nori_library::merged::ListMerge<Album>>>,
    /// nori's own playlists as last listed (mixed_playlists.rs).
    mixed: Mutex<std::collections::HashMap<String, Playlist>>,
    /// Playlists offered to add songs to before they could be read ([`client::Client::without_held`]).
    unread_lists: Mutex<std::collections::HashSet<String>>,
    /// The artists of a group found to be one, by the one a page was opened for ([`Client::read_each_artist`]).
    artist_twins: Mutex<std::collections::HashMap<ItemKey, sources::ArtistTwins>>,
    /// The imported playlists being updated now, by whether each is nori's own and its id (imported.rs).
    imports_updating: Mutex<std::collections::HashSet<(bool, String)>>,
    /// The kinds of profile it opens ([`providers::Kinds`]).
    kinds: RwLock<Arc<providers::Kinds>>,
    /// What the stored queue's songs were saved from (queue.rs).
    saved_queue: Mutex<Option<queue::SavedQueue>>,
    /// The queue played before this one, while it can be restored (previous.rs).
    previous: Mutex<previous::Previous>,
    /// Account this window opened. A pending queue must never be saved as another window's account.
    queue_account: RwLock<Option<String>>,
    /// What the server says it is, as its last answer naming itself said ([`Core::heard_from_server`]).
    server_said: Mutex<ServerInfo>,
    /// The lyrics shown here for this device's playback (race.rs).
    lyrics_here: race::ShownHere,
    /// Lyrics that wait for the times of their words (words.rs).
    words: words::Words,
}

crosses_threads!(Core {
    id, db, server, downloads, kept_sync, favorites_moved, cached, aired, output, pending_outputs, board, drawing, stars, listed,
    artists_starred, here, playlists_here, ratings, remote, starring, playlist_edits, cache_revision, library_commit,
    account_revision, draws_renewed_ms, kept, asking, home, shelves_answered, session, account, lan_jam, visitor, rules,
    rules_shown, provider, sources, recent, first_songs, import_files, album_lists, mixed, unread_lists,
    artist_twins, imports_updating, kinds, saved_queue, previous, queue_account, server_said, lyrics_here, words,
    #[cfg(not(target_arch = "wasm32"))] favorites_version,
});

impl Core {
    /// An answer said what the server is; one naming no server says nothing of it.
    pub(crate) fn heard_from_server(&self, said: ServerInfo) {
        if !said.server_type.is_empty() {
            *self.server_said.lock() = said;
        }
    }

    /// Whether a transcode can be asked for from a whole second on: Navidrome starts one where
    /// `timeOffset` asks.
    pub fn starts_transcodes(&self) -> bool {
        self.server_said.lock().server_type.eq_ignore_ascii_case("navidrome")
    }

    /// The downloads table in memory and the progress of their work.
    pub fn transfers(&self) -> &transfers::Downloads {
        &self.downloads
    }

    /// [`Core::transfers`], to hold apart from the core.
    pub fn transfers_arc(&self) -> Arc<transfers::Downloads> {
        self.downloads.clone()
    }

    /// Whether an item shows starred: this session's mark over its record's flag (`listed`), the
    /// source's favourites and those kept here.
    pub fn starred(&self, kind: client::Starrable, id: &str, listed: bool) -> bool {
        let listed = listed || self.lists(kind, id);
        self.stars.lock().starred(kind, id, listed)
    }

    /// Whether the source's favourites listed last, or those kept here, have the item.
    fn lists(&self, kind: client::Starrable, id: &str) -> bool {
        self.listed.lock().has(kind, id) || self.here.lock().has(kind, id) || (kind == client::Starrable::Playlist && self.playlist_sealed_here(id).is_some())
    }

    /// Corrects the record of each queued song of `source`, whose core is `of`, to `of`'s favourites
    /// where it says otherwise; a list that is not known to be whole (`whole`) only seals. A record, not a
    /// mark: a newer answer of the song's source, and a press, outrank it.
    pub(crate) fn correct_queued(&self, source: &Option<String>, of: &Core, whole: bool) {
        let queued: Vec<(ItemKey, bool)> = self.session.store(|s| s.songs.iter().filter(|(key, _)| &key.source == source).map(|(key, (song, _))| (key.clone(), song.starred)).collect());
        let changed: Vec<(ItemKey, bool)> = queued.into_iter().map(|(key, record)| (of.lists(client::Starrable::Song, &key.id), key, record)).filter(|(on, _, record)| on != record && (whole || *on)).map(|(on, key, _)| (key, on)).collect();
        if changed.is_empty() {
            return;
        }
        self.session.store(|s| {
            for (key, on) in changed {
                s.change(&key, |song| song.starred = on);
            }
        });
        self.session.records_changed();
    }

    /// Drops this session's star marks and the favourites listed: they were another account's.
    #[cfg(any(feature = "plugins", test))]
    pub(crate) fn forget_marks(&self) {
        self.stop_library_downloads();
        self.clear_stars();
        self.ratings.lock().clear();
    }

    /// Item `id`'s rating as shown: this session's rating over its record's `listed` value.
    pub fn rating(&self, id: &str, listed: u8) -> u8 {
        self.ratings.lock().get(id).copied().unwrap_or(listed)
    }

    /// Updates this session's in-memory rating overlay for item `id` (0..=5) before the server answers.
    pub fn record_rating_optimistic(&self, id: &str, rating: u8) {
        self.ratings.lock().insert(id.to_string(), rating.min(5));
    }

    /// Records a rating set on the server for item `id` (0..=5), updating the local index, downloads
    /// and the queue's copy.
    #[cfg(feature = "plugins")]
    pub(crate) fn record_rating(&self, id: &str, rating: u8) {
        let rating = rating.min(5);
        self.ratings.lock().insert(id.to_string(), rating);
        let c = self.db.lock();
        let _ = c.execute("UPDATE items SET user_rating=?1 WHERE server=sid() AND id=?2", params![rating, id]);
        let _ = c.execute("UPDATE downloads SET user_rating=?1 WHERE server=sid() AND id=?2", params![rating, id]);
        self.session.store(|s| s.change(&ItemKey::own(id), |song| song.user_rating = rating));
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Opens the database at `db_path` (empty: in memory) for server profile `server`, over the app's
    /// queue `session`. Damage met there is repaired at once ([`settings::Settings::repair_now`]), and damage a
    /// read of an earlier run met is looked for first ([`settings::Settings::check_marked`]).
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(db_path: String, server: String, session: Arc<nori_queue::Session>) -> Result<Arc<Self>> {
        session.settings.check_marked(&db_path);
        let opened = match open_profile(&session.settings.database(&db_path), &server) {
            Err(e) if db::repair::damaged(&e) => {
                alog::info(&format!("core: the database is damaged: {e}"));
                // A copy in memory is held open until the core has opened it.
                let copy = session.settings.repair_now(&db_path)?;
                open_profile(&copy.as_ref().map_or_else(|| session.settings.database(&db_path), |c| c.path.clone()), &server)
            }
            opened => opened,
        };
        let (db, board) = opened?;
        let queue_account = RwLock::new(db::kv_get(&db, "server")?);
        let kept_sync = transfers::kept_sync_lock(&db, &server);
        #[cfg(feature = "neural-beats")]
        automix::remove_downloaded_weights(&db_path);
        let db = Arc::new(Mutex::new(db));
        let core = Arc::new(Core {
            downloads: Arc::new(transfers::Downloads::load(&db, &server)?),
            kept_sync,
            favorites_moved: Default::default(),
            cached: Default::default(),
            id: server,
            db,
            server: RwLock::new(api::Server::default()),
            aired: Mutex::default(),
            output: Mutex::new(Some(Default::default())),
            pending_outputs: Arc::default(),
            board: Mutex::new(board),
            drawing: Mutex::new(()),
            stars: Mutex::new(stars::Marks::default()),
            listed: Mutex::default(),
            artists_starred: Mutex::default(),
            here: Mutex::default(),
            playlists_here: Mutex::default(),
            ratings: Mutex::default(),
            remote: Mutex::default(),
            starring: Mutex::default(),
            playlist_edits: Mutex::default(),
            cache_revision: AtomicU64::new(0),
            library_commit: Mutex::default(),
            account_revision: AtomicU64::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            favorites_version: Default::default(),
            draws_renewed_ms: Default::default(),
            kept: Mutex::default(),
            asking: Default::default(),
            home: Mutex::default(),
            shelves_answered: Mutex::default(),
            session,
            account: RwLock::new(None), lan_jam: RwLock::new(None), visitor: Default::default(),
            rules: RwLock::new(browse::profile_rules(false)),
            rules_shown: RwLock::new(None),
            provider: RwLock::default(),
            sources: RwLock::default(),
            recent: Mutex::default(),
            first_songs: Mutex::default(),
            import_files: Mutex::default(),
            album_lists: Mutex::default(),
            mixed: Mutex::default(),
            unread_lists: Mutex::default(),
            artist_twins: Mutex::default(),
            imports_updating: Mutex::default(),
            kinds: RwLock::new(providers::Kinds::builtin()),
            saved_queue: Mutex::new(None),
            previous: Mutex::default(),
            queue_account,
            server_said: Mutex::default(),
            lyrics_here: Default::default(),
            words: Default::default(),
        });
        core.session.db.set(&core.db);
        Ok(core)
    }

    /// Item `id`'s rating as shown: this session's rating over its record's `listed` value.
    pub fn item_rating(&self, id: String, listed: u8) -> u8 {
        self.rating(&id, listed)
    }

    /// The offline index's best `limit` matches of each kind; a group's are its members', as one
    /// ([`Core::members_found`]). Includes matching locally known playlists.
    pub fn local_search(&self, query: String, limit: u32) -> Result<SearchResult> {
        if self.is_group() {
            let mut found = self.members_found(query.clone(), limit)?;
            let mixed = search::matching_playlists(self.mixed_playlists().unwrap_or_default(), &query);
            found.playlists.splice(0..0, mixed);
            found.playlists = search::distinct(found.playlists, Keyed::key);
            found.playlists.truncate(limit as usize);
            return Ok(found);
        }
        let Some(mut found) = self.read_index(|c| Ok(Some(db::search(c, &query, limit)?)))? else {
            return Ok(SearchResult::default());
        };
        found.playlists = self.local_playlists(&query, limit);
        Ok(found)
    }

    /// What the offline index holds: nothing for a profile that keeps none, whose rows are only what its
    /// pages showed; a group's is its members' together.
    pub fn index_size(&self) -> Result<IngestStats> {
        if self.is_group() {
            let mut all = IngestStats::default();
            for (_, member) in self.others() {
                let size = member.core.index_size()?;
                (all.artists, all.albums, all.songs) = (all.artists + size.artists, all.albums + size.albums, all.songs + size.songs);
            }
            if let Some(view) = self.copy_view() {
                all.songs = all.songs.saturating_sub(view.matched);
            }
            return Ok(all);
        }
        if !self.rules().indexed {
            return Ok(IngestStats::default());
        }
        self.read_index(|c| Ok(IngestStats { artists: db::count(c, db::ItemKind::Artist)?, albums: db::count(c, db::ItemKind::Album)?, songs: db::count(c, db::ItemKind::Song)?, ..Default::default() }))
    }

    pub fn save_queue(&self, queue: PlayQueue) -> Result<()> {
        let mut saved = self.saved_queue.lock();
        *saved = None;
        let songs: Vec<Arc<Song>> = queue.songs.into_iter().map(Arc::new).collect();
        let list = queue::QueueList {
            index: queue.index,
            position: queue.position_ms,
            origin: queue.origin.as_ref(),
            order: queue.order,
            repeat: queue.repeat,
            queued: queue.queued,
            auto: queue.auto,
            arranged: queue.arranged,
            ..Default::default()
        };
        self.write_queue(list, &songs, None, None).map(drop)
    }

    /// Whether the saved queue has songs: what a play button can resume while the app is not running.
    pub fn queue_saved(&self) -> Result<bool> {
        self.any_saved_song(|song| self.restores_song(song))
    }

    pub fn load_queue(&self) -> Result<PlayQueue> {
        self.read_previous();
        let q = self.read_queue()?;
        let (stored, len) = (q.stored(), q.songs.len());
        let q = self.register_saved(self.restorable(q));
        if let Some((stamp, rows)) = stored.filter(|_| q.songs.len() == len) {
            self.queue_loaded(stamp, rows, &q.songs);
        }
        Ok(q)
    }

    /// A sorted, filtered page of indexed songs. `sort`: title, artist, album, year, duration, created,
    /// playCount or userRating; anything else is index order.
    #[allow(clippy::too_many_arguments, reason = "uniffi export: a query's parts cross the FFI as flat arguments")]
    pub fn browse_songs(&self, sort: String, descending: bool, starred_only: bool, year_from: u32, year_to: u32, offset: u32, limit: u32) -> Result<Vec<Song>> {
        Ok(self.songs_read(&sort, descending, starred_only, year_from, year_to, offset, limit)?.0)
    }

    /// The ids of [`Self::downloads`], same order.
    pub fn download_ids(&self, done: bool) -> Result<Vec<ItemKey>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!("SELECT nullif(server, sid()), id FROM downloads WHERE {} ORDER BY ts DESC", downloads_where(done)))?;
        let rows = st.query_map([], |r| db::key_of(r, 0))?;
        Ok(rows.filter_map(|id| id.ok()).collect())
    }

    /// The finished downloads, or the others, newest first.
    pub fn downloads(&self, done: bool) -> Result<Vec<Song>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!("SELECT {} FROM downloads i WHERE {} ORDER BY ts DESC", db::items::SONG, downloads_where(done)))?;
        // A row that doesn't read (a damaged file SQLite still reads) is left out, as the profile opens.
        let songs = db::decoded(st.query_map([], |r| db::items::song(r, 0))?, "downloads")?;
        Ok(songs)
    }

    pub fn autoeq_search(&self, query: String, limit: u32) -> Result<Vec<AutoEqEntry>> {
        Ok(autoeq::search(&self.db.lock(), &query, limit)?)
    }

    pub fn autoeq_count(&self) -> Result<u32> {
        Ok(autoeq::count(&self.db.lock())?)
    }

    pub fn profiles(&self) -> Result<Vec<SoundProfile>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT name, json, outputs FROM profiles ORDER BY name")?;
        let rows = st.query_map([], |r| {
            Ok(SoundProfile {
                name: r.get(0)?,
                json: r.get(1)?,
                outputs: r.get::<_, String>(2)?.lines().filter(|l| !l.is_empty()).map(str::to_string).collect(),
            })
        })?;
        Ok(db::decoded(rows, "sound profiles")?)
    }

    pub fn profile_delete(&self, name: String) -> Result<()> {
        let _change = self.session.settings.output_change();
        self.delete_sound_profile(&name)
    }

    pub fn search_history(&self) -> Result<Vec<String>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT query FROM searches WHERE server=sid() ORDER BY ts DESC LIMIT ?1")?;
        let rows = st.query_map([crate::search::SEARCHES_KEPT], |r| r.get(0))?;
        Ok(db::decoded(rows, "searches")?)
    }

    pub fn search_forget(&self) -> Result<()> {
        self.db.lock().execute("DELETE FROM searches WHERE server=sid()", [])?;
        Ok(())
    }

    /// Forgets one recent search.
    pub fn search_forget_one(&self, query: String) -> Result<()> {
        prune_searches(&self.db.lock(), Some(&query))
    }
}

// A profile merge or an older version can leave more searches than we show. Apply the limit
// before removing a query so an older search cannot take its place on the next read.
fn prune_searches(c: &Connection, forget: Option<&str>) -> Result<()> {
    c.execute(
        "WITH recent AS (SELECT query FROM searches WHERE server=sid() ORDER BY ts DESC LIMIT ?1)
         DELETE FROM searches WHERE server=sid() AND query NOT IN (SELECT query FROM recent WHERE query IS NOT ?2)",
        params![crate::search::SEARCHES_KEPT, forget],
    )?;
    Ok(())
}

impl Core {
    fn local_playlists(&self, query: &str, limit: u32) -> Vec<Playlist> {
        let mut found = search::matching_playlists(self.cached_playlists_own(), query);
        found.truncate(limit as usize);
        found
    }

    /// Playlists known locally without network I/O: nori's own mixed playlists plus cached server or
    /// local playlists across every source of the profile.
    pub(crate) fn cached_playlists(&self) -> Vec<Playlist> {
        if self.is_group() {
            let mut out = self.mixed_playlists().unwrap_or_default();
            for (id, member) in self.others() {
                for mut p in member.core.cached_playlists_own() {
                    p.of_source(&id);
                    out.push(p);
                }
            }
            return search::distinct(out, Keyed::key);
        }
        self.cached_playlists_own()
    }

    /// This profile's own locally known playlists (mixed, in-memory cache, on-disk cache, or local files).
    pub(crate) fn cached_playlists_own(&self) -> Vec<Playlist> {
        if !self.rules().sections.contains(&browse::LibrarySection::Playlists) {
            return Vec::new();
        }
        let mut out = self.mixed_playlists().unwrap_or_default();
        let kept = self.kept.lock().iter().find_map(|(k, v)| match (k.starts_with("page:playlists"), &v.page) {
            (true, cache_policy::Page::Playlists { v }) => Some(v.clone()),
            _ => None,
        });
        if let Some(v) = kept {
            out.extend(v);
            return search::distinct(out, Keyed::key);
        }
        let c = self.db.lock();
        if let Ok(Some(body)) = c
            .prepare_cached("SELECT body FROM cache WHERE server=sid() AND key GLOB 'page:playlists*' ORDER BY ts DESC LIMIT 1")
            .and_then(|mut st| rusqlite::OptionalExtension::optional(st.query_row([], |r| r.get::<_, Vec<u8>>(0))))
        {
            if let Some(v) = providers::subsonic::wire::playlists(&body) {
                out.extend(v);
            }
        }
        if let Ok(local) = providers::local::reads::playlists(&c) {
            out.extend(local);
        }
        search::distinct(out, Keyed::key)
    }

    /// [`Self::browse_songs`] with the number of rows read, those that don't decode included.
    #[allow(clippy::too_many_arguments, reason = "browse_songs' arguments")]
    pub(crate) fn songs_read(&self, sort: &str, descending: bool, starred_only: bool, year_from: u32, year_to: u32, offset: u32, limit: u32) -> Result<(Vec<Song>, usize)> {
        let sql = browse::songs_sql(self.indexed_members().as_deref(), sort, descending, starred_only, year_to > 0);
        let c = self.db.lock();
        let args = (year_from, year_to, limit);
        let revision = if offset == 0 && limit <= browse::SONG_PAGE { Some(db_revision(&c)?) } else { None };
        if let Some(revision) = revision {
            let cache = self.first_songs.lock();
            if let Some(page) = cache.as_ref().filter(|p| p.revision == revision && p.args == args && p.sql == sql) {
                return Ok((page.songs.clone(), page.read));
            }
        }

        let mut st = c.prepare_cached(&sql)?;
        let mut rows = if year_to > 0 { st.query(params![offset, limit, year_from, year_to])? } else { st.query(params![offset, limit])? };
        let mut songs = Vec::with_capacity(limit.min(browse::SONG_PAGE) as usize);
        let mut decoded = db::Undecodable::new("songs");
        let mut read = 0;
        while let Some(row) = rows.next()? {
            read += 1;
            if let Some(song) = decoded.kept(db::items::song(row, 0))? {
                songs.push(song);
            }
        }
        if let Some(revision) = revision {
            *self.first_songs.lock() = Some(FirstSongs { sql, args, revision, songs: songs.clone(), read });
        }
        Ok((songs, read))
    }

    /// The profile now plays from `ident` (a server and user); the library goes when that changed.
    pub(crate) fn serves(&self, ident: &str) -> Result<()> {
        {
            let db = self.db.lock();
            if db::kv_get(&db, "server")?.as_deref() == Some(ident) {
                if self.queue_account.read().as_deref() != Some(ident) {
                    *self.queue_account.write() = Some(ident.into());
                    self.forget_previous();
                }
                return Ok(());
            }
            db::clear_library(&db)?;
            db::kv_delete(&db, companions::KEPT)?;
            db::kv_put(&db, "server", ident)?;
            *self.queue_account.write() = Some(ident.into());
        }
        // What this session made of the old library goes with it.
        self.kept.lock().clear();
        self.forget_previous();
        *self.home.lock() = None;
        self.shelves_answered.lock().clear();
        *self.board.lock() = Default::default();
        self.clear_stars();
        Ok(())
    }

    /// Drops the index rows other than `kept`: what a whole sync did not find.
    pub(crate) fn prune_index(&self, kept: &std::collections::HashSet<i64>) -> Result<()> {
        Ok(db::prune(&mut self.db.lock(), kept)?)
    }

    /// The value this source keeps under `key`; None when there is none or it cannot be read.
    pub(crate) fn kv_get(&self, key: &str) -> Option<String> {
        db::kv_get(&self.db.lock(), key).ok().flatten()
    }

    /// Keeps `value` under `key` for this source; a write that fails is logged.
    pub(crate) fn kv_put(&self, key: &str, value: &str) {
        if let Err(e) = db::kv_put(&self.db.lock(), key, value) {
            alog::info(&format!("{key} could not be kept: {e}"));
        }
    }

    pub fn cache_get(&self, key: String) -> Result<Option<Vec<u8>>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT body FROM cache WHERE server=sid() AND key=?1")?;
        Ok(st.query_row([key], |r| r.get(0)).optional()?)
    }

    /// Whether `key` was stored less than `max_age_ms` ago.
    pub(crate) fn cache_fresh(&self, key: String, max_age_ms: i64) -> Result<bool> {
        let c = self.db.lock();
        let ts: Option<i64> = c.prepare_cached("SELECT ts FROM cache WHERE server=sid() AND key=?1")?.query_row([key], |r| r.get(0)).optional()?;
        Ok(ts.is_some_and(|t| db::now_ms() - t < max_age_ms))
    }

    pub fn cache_put(&self, key: String, body: Vec<u8>) -> Result<()> {
        self.cache_put_checked(key, body, None)
    }

    fn cache_put_checked(&self, key: String, body: Vec<u8>, revision: Option<u64>) -> Result<()> {
        let c = self.db.lock();
        if revision.is_some_and(|r| r != self.cache_revision.load(Ordering::Relaxed)) {
            return Ok(());
        }
        let ts = if settling(&c, &key) { 0 } else { db::now_ms() };
        c.prepare_cached("INSERT OR REPLACE INTO cache(server, key, body, ts) VALUES(sid(), ?1, ?2, ?3)")?.execute(params![key, body, ts])?;
        Ok(())
    }

    /// Library list `prefix` changed at the source a moment ago, which may list the change only seconds
    /// later (YouTube Music's subscriptions and saved releases): an answer kept within [`SETTLE_MS`] is
    /// kept stale, so the next read asks again. Kept in the database, past a restart.
    pub(crate) fn settle_list(&self, prefix: &str) -> Result<()> {
        let c = self.db.lock();
        db::kv_put(&c, &format!("{SETTLE}{prefix}"), &(db::now_ms() + SETTLE_MS).to_string())?;
        Ok(())
    }

    /// Whether page `key` is a list still settling ([`Core::settle_list`]).
    pub(crate) fn settling(&self, key: &str) -> bool {
        settling(&self.db.lock(), key)
    }

    /// Drops cached responses whose key starts with `prefix`.
    pub(crate) fn cache_evict(&self, prefix: String) -> Result<()> {
        let c = self.db.lock();
        c.execute("DELETE FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'", [&prefix])?;
        self.kept.lock().retain(|k, _| !k.starts_with(&prefix));
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Kept answers whose key starts with `prefix` are stale: still shown (offline too) until the
    /// source answers anew. A random draw goes by its own rule: one still shown stays so. A page that is
    /// over ([`cache_policy::DRAW_OVER`]) stays over.
    pub(crate) fn cache_stale(&self, prefix: &str) -> Result<()> {
        let c = self.db.lock();
        c.execute("UPDATE cache SET ts = 0 WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' AND ts > 0", [prefix])?;
        self.stale_kept(prefix);
        Ok(())
    }

    /// Kept answers whose key starts with `prefix` are over, a random draw's and a Home's too: asked again
    /// at the next read, and shown until then.
    pub(crate) fn cache_over(&self, prefix: &str) -> Result<()> {
        let c = self.db.lock();
        c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'", rusqlite::params![prefix, cache_policy::DRAW_OVER])?;
        self.kept.lock().iter_mut().filter(|(k, _)| k.starts_with(prefix)).for_each(|(_, kept)| kept.at = cache_policy::DRAW_OVER);
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Paired pages live only in memory. A confirmed press needs no database write here.
    pub(crate) fn stale_kept(&self, prefix: &str) {
        self.kept.lock().iter_mut().filter(|(k, _)| k.starts_with(prefix)).for_each(|(_, kept)| kept.at = kept.at.min(0));
        self.cache_revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Invalidate just this playlist, for the "Add to playlist" picker too ([`client::Client::picker_page`]), which a
    /// heart does not. Keep the edit time for sources without their own.
    pub(crate) fn playlist_written(&self, key: &str, deleted: bool) -> Result<()> {
        self.playlist_updated(key, deleted, None)
    }

    pub(crate) fn playlist_updated(&self, key: &str, deleted: bool, row: Option<nori_remote::wire::PlaylistRow>) -> Result<()> {
        let c = self.db.lock();
        let edit = format!("edited:{key}");
        if deleted {
            db::kv_delete(&c, &edit)?;
        } else {
            db::kv_put(&c, &edit, &db::now_ms().to_string())?;
        }
        c.execute("UPDATE cache SET ts = ?2 WHERE server=sid() AND key=?1", params![key, cache_policy::DRAW_OVER])?;
        let mut pages = self.kept.lock();
        let revision = self.cache_revision.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if let Some(row) = row {
            let kept = pages.remove(key);
            drop(pages);
            drop(c);
            self.edit_kept_playlist(key, kept, row, revision)?;
        } else if let Some(kept) = pages.get_mut(key) {
            kept.at = cache_policy::DRAW_OVER;
        }
        Ok(())
    }

    pub(crate) fn cache_drop(&self, key: &str) -> Result<()> {
        self.db.lock().execute("DELETE FROM cache WHERE server=sid() AND key=?1", [key])?;
        Ok(())
    }

    pub fn download_remove(&self, id: ItemKey) -> Result<()> {
        self.download_settle(vec![id], vec![false])
    }

    /// AutoEQ curves matching an output device name, best first.
    pub(crate) fn autoeq_for_device(&self, device: String, limit: u32) -> Result<Vec<AutoEqEntry>> {
        Ok(autoeq::matching(&self.db.lock(), &device, limit)?)
    }

    pub fn profile_save(&self, profile: SoundProfile) -> Result<()> {
        let c = self.db.lock();
        c.prepare_cached("INSERT OR REPLACE INTO profiles(name, json, outputs) VALUES(?1, ?2, ?3)")?
            .execute(params![profile.name, profile.json, profile.outputs.join("\n")])?;
        Ok(())
    }

    /// Binds `output` to profile `name` only (None: unbinds it).
    pub(crate) fn profile_bind(&self, output: String, name: Option<String>) -> Result<()> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        let rows: Vec<(String, String)> = {
            let mut st = tx.prepare("SELECT name, outputs FROM profiles")?;
            let r = db::decoded(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?, "sound profiles")?;
            r
        };
        for (profile, outputs) in rows {
            let mut list: Vec<&str> = outputs.lines().filter(|l| !l.is_empty() && *l != output).collect();
            if name.as_deref() == Some(profile.as_str()) {
                list.push(&output);
            }
            let joined = list.join("\n");
            if joined != outputs {
                tx.execute("UPDATE profiles SET outputs=?1 WHERE name=?2", params![joined, profile])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The profile bound to `output`, if any.
    pub(crate) fn profile_for_output(&self, output: String) -> Result<Option<SoundProfile>> {
        Ok(self.profiles()?.into_iter().find(|p| p.outputs.contains(&output)))
    }

    pub fn search_remember(&self, query: String) -> Result<()> {
        let c = self.db.lock();
        c.execute("INSERT OR REPLACE INTO searches(server, query, ts) VALUES(sid(), ?1, ?2)", params![query.trim(), db::now_ms()])?;
        prune_searches(&c, None)
    }
}

impl Core {
    /// The database's size, bytes: every page it holds, whatever file system keeps it (a browser's too).
    pub fn database_bytes(&self) -> i64 {
        self.db.lock().query_row("SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()", [], |r| r.get(0)).unwrap_or(0)
    }
}

/// Profile `server`'s connection to the database at `path`, and its mix board.
fn open_profile(path: &str, server: &str) -> rusqlite::Result<(Connection, mixes::board::Board)> {
    let c = db::open(path, server)?;
    browse::add_find(&c)?;
    let board = db::kv_get(&c, mixes::board::STORED)?.map_or_else(Default::default, |s| mixes::board::Board::from_stored(&s));
    Ok((c, board))
}

#[cfg(test)]
impl Core {
    /// Marks one queued download finished.
    pub(crate) fn download_done(&self, id: ItemKey) -> Result<()> {
        self.download_settle(vec![id], vec![true])
    }
}

#[cfg(test)]
mod scale;
#[cfg(test)]
mod song_page_tests;
#[cfg(test)]
pub mod tests;
