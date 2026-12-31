//! The client of one profile over the platform's [`Transport`]: what its calls share (the core, the
//! profile's addresses, per-client state) and its writes. Reads and their store are in cache_policy.rs,
//! the source's own protocol in providers/.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;

use crate::transport::{self, Transport};
use crate::Core;

pub use crate::providers::login_check;
pub use nori_net::requests::{NetProfile, NetResult, Starrable, Write};
pub(crate) use nori_net::requests::{blank, pairs};

#[derive(Default)]
pub(crate) enum Replay {
    #[default]
    Idle,
    Running,
    FlushRequested,
}

/// The client for one server profile, over its core.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Client {
    pub(crate) core: Arc<Core>,
    pub(crate) transport: Arc<dyn Transport>,
    pub(crate) profile: RwLock<NetProfile>,
    /// Requests go to the profile's second address (stream quality is capped then).
    pub(crate) second: AtomicBool,
    /// This device's networks when the address was last chosen ([`Client::choose_address`]): once they are
    /// others it is chosen again. None before the first request.
    pub(crate) chosen_on: parking_lot::Mutex<Option<Vec<nori_remote::lan::Net>>>,
    /// The songs guests read here in parts, from a server that sends them only whole, the last asked for last.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) guests_songs: parking_lot::Mutex<Vec<crate::providers::hosted::GuestsSong>>,
    /// Held while an address is chosen: the requests of an opening page wait for one choice.
    pub(crate) choosing: futures_util::lock::Mutex<()>,
    /// Held while the server is asked what it makes of the login ([`Client::login_since`]).
    pub(crate) login_asking: futures_util::lock::Mutex<()>,
    /// When a server that refuses the login was last asked anything (`LOGIN_REST`).
    pub(crate) login_tried: parking_lot::Mutex<Option<nori_time::Instant>>,
    pub(crate) login_known: parking_lot::Mutex<Option<crate::providers::subsonic::lockout::Known>>,
    /// This device's networks ([`crate::remote::own_nets`]).
    pub(crate) nets: parking_lot::Mutex<fn() -> Vec<nori_remote::lan::Net>>,
    /// State shared between lyrics lookups (failing services, YouTube matches).
    pub(crate) lyrics: nori_lyrics::services::LyricsMemory,
    pub(crate) recordings: parking_lot::Mutex<crate::copies::Recordings>,
    pub(crate) prefetch: parking_lot::Mutex<crate::race::Prefetch>,
    /// A replay of the queued writes is running; a second one would send them twice. Queuing a write and
    /// a replay finding nothing left happen under it, so a write queued as a replay ends is never left.
    pub(crate) replaying: parking_lot::Mutex<Replay>,
    /// Held by an edit of a playlist's row until the server has it: the next is made in the list it leaves.
    pub(crate) row_edits: futures_util::lock::Mutex<()>,
    /// Queued writes dropped unsent since this client opened.
    pub(crate) dropped: AtomicU32,
    /// The car's folders last listed, for their later pages and the list a picked row plays (car.rs).
    pub(crate) car: parking_lot::Mutex<crate::car::Shown>,
    /// An AutoEQ index fetch is running; another asked meanwhile is dropped (profiles.rs).
    pub(crate) autoeq_fetching: AtomicBool,
    /// When the last AutoEQ index fetch failed (profiles.rs).
    pub(crate) autoeq_failed_ms: parking_lot::Mutex<Option<i64>>,
    /// When ListenBrainz Labs last failed: it rests a while after (similar.rs).
    pub(crate) labs_failed_ms: parking_lot::Mutex<Option<i64>>,
    /// When the playlists kept downloaded were last looked at (transfers.rs).
    pub(crate) kept_checked_ms: parking_lot::Mutex<Option<i64>>,
    /// The sources whose favourites the restored queue's seals still wait for: they could not be reached
    /// when asked (library.rs).
    pub(crate) favourites_missed: parking_lot::Mutex<Vec<Option<String>>>,
    /// A sync of the offline index is running ([`Client::sync_library`]); [`Client::sync_due`] waits for it.
    pub(crate) syncing: AtomicBool,
    /// A walk that saw different folder selections across its pages must start over.
    pub(crate) folder_revision: AtomicU32,
    /// This source's library was found changed since its index's last sync, and is read at the next.
    pub(crate) sync_wanted: AtomicBool,
    /// The user asked for what is new ([`Client::sync_asked`]): the next automatic sync reads the servers
    /// found changed on any network.
    pub(crate) sync_asked: AtomicBool,
    /// The user asked for what is new, or a song would not play: the next sync reads the whole library, not
    /// only what changed.
    pub(crate) sync_whole: AtomicBool,
    /// Plays are going to the scrobbling accounts (scrobblers.rs).
    pub(crate) scrobbling: AtomicBool,
    pub(crate) playback_reports: crate::scrobblers::PlaybackReports,
    /// This client, for work that goes on after the call that started it ([`Client::read_soon`]).
    pub(crate) me: std::sync::Weak<Client>,
    /// Told the profile's second address, so covers are keyed alike through both.
    pub(crate) covers: Arc<crate::covers::CoverNet>,
}

crosses_threads!(Client {
    core, transport, profile, second, chosen_on, choosing, login_asking, login_tried, login_known, nets, lyrics,
    recordings, prefetch, replaying, row_edits, dropped, car, autoeq_fetching, autoeq_failed_ms, labs_failed_ms,
    kept_checked_ms, favourites_missed, syncing, folder_revision, sync_wanted, sync_asked, sync_whole, scrobbling, playback_reports, me, covers,
    #[cfg(not(target_arch = "wasm32"))] guests_songs,
});

/// Changes made here the server has not taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Unsent {
    /// Queued until the server takes them.
    pub waiting: u32,
    /// Dropped since this profile opened: refused by the server, or put off for good.
    pub dropped: u32,
}

/// The client of the server profile in use, as the platform switches profiles: where what outlives one
/// profile (a player, AutoMix's measuring) finds the client it works through now.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct CurrentClient(RwLock<Option<Arc<Client>>>);

#[cfg_attr(feature = "ffi", uniffi::export)]
impl CurrentClient {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new() -> Arc<CurrentClient> {
        Arc::default()
    }

    /// `client` is the profile's in use from now on.
    pub fn set(&self, client: Arc<Client>) {
        *self.0.write() = Some(client);
    }
}

impl CurrentClient {
    /// The client in use; None before the first profile opens.
    pub fn get(&self) -> Option<Arc<Client>> {
        self.0.read().clone()
    }
}

impl Client {
    pub fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// What its requests go through: its profile's connections.
    pub fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    /// The queue of this client's core.
    pub fn session(&self) -> &Arc<nori_queue::Session> {
        &self.core.session
    }

    /// The settings of this client's core.
    pub(crate) fn settings(&self) -> &crate::settings_store::Settings {
        &self.core.session.settings
    }

    /// Read once when choosing a stream or a batch of songs to prefetch.
    pub fn network(&self) -> transport::Network {
        self.transport.network()
    }

    /// Whether the network is metered now, as the platform says.
    pub fn metered(&self) -> bool {
        self.network() == transport::Network::Metered
    }

    /// Whether the device has no network now, as the platform says.
    pub fn offline(&self) -> bool {
        self.network() == transport::Network::Offline
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(core: Arc<Core>, transport: Arc<dyn Transport>, covers: Arc<crate::covers::CoverNet>) -> Arc<Self> {
        let client = Arc::new_cyclic(|me| Client { me: me.clone(), core, transport, covers, profile: RwLock::new(NetProfile::default()), second: AtomicBool::new(false), chosen_on: Default::default(), choosing: Default::default(), login_asking: Default::default(), login_tried: Default::default(), login_known: Default::default(), #[cfg(not(target_arch = "wasm32"))] guests_songs: Default::default(), nets: parking_lot::Mutex::new(crate::remote::own_nets), lyrics: Default::default(), recordings: Default::default(), prefetch: Default::default(), replaying: Default::default(), row_edits: Default::default(), dropped: Default::default(), car: Default::default(), autoeq_fetching: AtomicBool::new(false), autoeq_failed_ms: Default::default(), labs_failed_ms: Default::default(), kept_checked_ms: Default::default(), favourites_missed: Default::default(), syncing: AtomicBool::new(false), folder_revision: AtomicU32::new(0), sync_wanted: AtomicBool::new(false), sync_asked: AtomicBool::new(false), sync_whole: AtomicBool::new(false), scrobbling: AtomicBool::new(false), playback_reports: Default::default() });
        client.covers.serves(&client);
        client
    }

    /// Sets the profile's addresses, folder and bitrate cap.
    pub fn set_profile(&self, profile: NetProfile) {
        if !blank(&profile.alt_url) {
            self.covers.alike(&profile.url, &profile.alt_url);
        }
        {
            let mut active = self.profile.write();
            if active.music_folder_ids != profile.music_folder_ids {
                self.folder_revision.fetch_add(1, Ordering::Release);
            }
            *active = profile;
        }
        *self.chosen_on.lock() = None;
    }

    /// Whether requests go to the second address.
    pub fn on_second_address(&self) -> bool {
        self.second.load(Ordering::Relaxed)
    }

    /// Makes the kept pages whose key starts with one of `prefixes` ([`crate::browse::home_refresh_drops`])
    /// old, a random draw's too, here and in each of a group's members, which keep the pages a group shows:
    /// a manual refresh. They show until the source answers, and stay when it can't be reached.
    pub fn drop_cached(&self, prefixes: Vec<String>) -> NetResult<()> {
        let members = self.core.others();
        for p in &prefixes {
            for (_, c) in &members {
                c.core.cache_over(p)?;
            }
            self.core.cache_over(p)?;
            // The plugins' shelves are Home's too.
            if crate::cache_policy::HOME.starts_with(p.as_str()) {
                self.core.shelves_answered.lock().clear();
            }
        }
        Ok(())
    }

    /// Sends one change to the profile's provider; once it took it (or queued it), the pages it changes
    /// are stale ([`Client::stale`]).
    pub async fn write(&self, w: Write) -> NetResult<()> {
        self.write_change(w, None).await
    }
}

impl Client {
    pub(crate) async fn write_change(&self, w: Write, ticket: Option<Arc<()>>) -> NetResult<()> {
        let (stale, playlist) = self.stale(&w);
        let deleted = matches!(w, Write::DeletePlaylist { .. });
        let starred = match &w {
            Write::Star { kind, id, on } => Some((*kind, self.core.paired_files().then(|| (id.clone(), *on)))),
            _ => None,
        };
        let provider = self.core.provider();
        let result = match ticket {
            Some(ticket) => provider.write_star(self, w, ticket).await,
            None => provider.write(self, w).await,
        };
        if matches!(result, Err(transport::NetError::LibraryUnconfirmed)) && self.core.paired_files() {
            // The owner may have committed the edit before the reply was lost.
            // Recheck the list and its contents on demand without replaying the edit.
            for prefix in stale { self.core.stale_kept(prefix); }
            if let Some(key) = &playlist { self.core.stale_kept(key); }
        }
        result?;
        if let Some(key) = playlist {
            self.core.playlist_written(&key, deleted)?;
        }
        for s in stale {
            self.core.cache_stale(s)?;
        }
        if let Some((kind, mark)) = starred {
            self.star_moved(kind, mark)?;
        }
        Ok(())
    }
}

pub use nori_db::{db_file_name, db_forget_server, DB_FILE};

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::task::Poll;

    use parking_lot::Mutex;

    use super::*;
    use crate::transport::{Exchange, FailureKind, TransportError, TransportResponse};
    use crate::ServerConfig;

    pub const OK: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#;

    type Answer = Result<(u16, Vec<u8>), FailureKind>;

    /// A scripted transport: answers a request by its route if one matches, else in order; records every
    /// request.
    #[derive(Default)]
    pub struct Fake {
        pub answers: Mutex<VecDeque<Answer>>,
        /// A part of a URL, and the answer to every request whose URL has it.
        routes: Mutex<Vec<(String, String)>>,
        pub asked: Mutex<Vec<(String, u32)>>,
        requested: nori_tasks::Notify,
        pub sent: Mutex<Vec<Exchange>>,
        pub switched: Mutex<u32>,
        /// Each request pends once before answering, as a real one would.
        pub pends: Mutex<bool>,
        pub network_reads: Mutex<u32>,
        pub metered: Mutex<bool>,
        pub offline: Mutex<bool>,
        /// While true, every request waits, as one to a slow server would; set false through [`Fake::release`].
        pub held: Mutex<bool>,
        /// Hold just calls whose URL contains this text while others answer.
        pub held_route: Mutex<Option<String>>,
        released: nori_tasks::Notify,
    }

    impl Fake {
        pub fn answer(&self, body: &str) {
            self.answers.lock().push_back(Ok((200, body.as_bytes().to_vec())));
        }
        /// Answers every request whose URL contains `part` with `body`, before the ordered answers.
        pub fn route(&self, part: &str, body: &str) {
            self.routes.lock().push((part.into(), body.into()));
        }
        /// Stops answering requests whose URL contains `part` by a route.
        pub fn unroute(&self, part: &str) {
            self.routes.lock().retain(|(p, _)| p != part);
        }
        pub fn fail(&self, kind: FailureKind) {
            self.answers.lock().push_back(Err(kind));
        }
        pub fn asked(&self) -> Vec<String> {
            self.asked.lock().iter().map(|(u, _)| u.clone()).collect()
        }
        #[track_caller]
        pub fn wait_for_request(&self, part: &str) {
            let asked = self.requested.until(|| self.asked.lock().iter().any(|(url, _)| url.contains(part)));
            assert!(nori_tasks::block_within(nori_testdir::STUCK, asked), "no request for {part}: {:?}", self.asked());
        }
        pub fn release(&self) {
            *self.held.lock() = false;
            self.held_route.lock().take();
            self.released.notify();
        }
    }

    #[async_trait::async_trait]
    impl Transport for Fake {
        async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
            self.asked.lock().push((url.clone(), timeout_ms));
            self.requested.notify();
            self.released.until(|| !*self.held.lock() && !self.held_route.lock().as_ref().is_some_and(|part| url.contains(part))).await;
            if *self.pends.lock() {
                let mut pended = false;
                std::future::poll_fn(|cx| {
                    if std::mem::replace(&mut pended, true) {
                        return Poll::Ready(());
                    }
                    cx.waker().wake_by_ref();
                    Poll::Pending
                })
                .await;
            }
            let routed = self.routes.lock().iter().find(|(part, _)| url.contains(part.as_str())).map(|(_, body)| Ok((200, body.as_bytes().to_vec())));
            match routed.unwrap_or_else(|| self.answers.lock().pop_front().unwrap_or(Err(FailureKind::Connect))) {
                Ok((status, body)) => Ok(TransportResponse { status, body, headers: Vec::new() }),
                Err(kind) => Err(TransportError::Failed { kind, detail: Some(format!("{kind:?}")) }),
            }
        }
        async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
            self.sent.lock().push(request.clone());
            let mut r = self.get(request.url, request.timeout_ms).await?;
            if let Some(file) = request.to_file.filter(|_| r.status == 200) {
                std::fs::write(file, std::mem::take(&mut r.body)).unwrap();
            }
            r.body.truncate(request.most.map_or(usize::MAX, |most| most as usize));
            Ok(r)
        }
        fn address_changed(&self) {
            *self.switched.lock() += 1;
        }
        fn network(&self) -> transport::Network {
            *self.network_reads.lock() += 1;
            if *self.offline.lock() {
                transport::Network::Offline
            } else if *self.metered.lock() {
                transport::Network::Metered
            } else {
                transport::Network::Unmetered
            }
        }
    }

    /// Wait for wakes as a client would. Polling in a loop hides missed wakes.
    #[track_caller]
    pub fn block<F: Future>(f: F) -> F::Output {
        let mut result = None;
        assert!(nori_tasks::block_within(nori_testdir::STUCK, async { result = Some(f.await) }), "future did not finish");
        result.unwrap()
    }

    pub fn client(profile: NetProfile) -> (Arc<Client>, Arc<Fake>) {
        let core = Core::new(String::new(), "t".into(), Arc::default()).unwrap();
        core.configure(ServerConfig { url: profile.url.clone(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let fake = Arc::new(Fake::default());
        let c = Client::new(core, fake.clone(), Default::default());
        c.set_profile(profile);
        // As after its first request: no ping before a test's own.
        *c.chosen_on.lock() = Some((c.nets.lock())());
        (c, fake)
    }

    pub fn two_addresses() -> NetProfile {
        NetProfile { url: "http://lan:4533".into(), alt_url: "https://wan.example".into(), ..Default::default() }
    }
}
