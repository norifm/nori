//! Stream and download URLs and cache keys, and the prefetch list. Keys and network state are nori-net's.

use crate::client::Client;
use crate::{is_radio, ItemKey};

pub use nori_net::stream::*;

use crate::transfers::{DownloadQuality, HeldState};
use crate::transport::Network;

enum Choice {
    Download,
    Stream,
    Check(LegacyCheck),
}

/// Before streaming over a legacy download without an indexed original, verify the
/// server's copy on the loader thread. Queue metadata may describe the download itself.
pub struct LegacyCheck {
    id: ItemKey,
    saved: DownloadQuality,
}

impl LegacyCheck {
    /// Checks the original on the loader thread before replacing a download.
    pub fn blocking_improves(&self, client: &Client) -> bool {
        let Ok(other) = client.other_source(&self.id) else { return false };
        let source = other.as_deref().unwrap_or(client);
        let Some(song) = crate::transport::block_on(source.original_for_playback(&self.id.id)) else { return false };
        original_improves(&self.saved, &song)
    }
}

impl Client {
    /// Without a loader to confirm the original, prefer a legacy download when in doubt.
    pub fn resolve_now(&self, id: &ItemKey) -> Option<StreamTarget> {
        let network = self.network();
        self.resolve(id.clone(), !matches!(self.choice(id, network), Choice::Stream), network)
    }

    /// The candidate stream can require a metadata check before its first network request.
    pub fn resolve_playback(&self, id: &ItemKey) -> Option<(StreamTarget, Option<LegacyCheck>)> {
        let network = self.network();
        let choice = self.choice(id, network);
        let target = self.resolve(id.clone(), matches!(choice, Choice::Download), network)?;
        let check = match choice {
            Choice::Check(check) => Some(check),
            _ => None,
        };
        Some((target, check))
    }

    /// No extra network query for songs without a download.
    pub fn download_choice_key(&self, id: &ItemKey) -> Option<String> {
        if self.core.transfers().held().state(id) != HeldState::Done {
            return None;
        }
        self.resolve_playback(id).map(|(target, _)| target.key)
    }

    fn choice(&self, id: &ItemKey, network: Network) -> Choice {
        let saved = {
            let held = self.core.transfers().held();
            if held.state(id) != HeldState::Done {
                return Choice::Stream;
            }
            held.quality(id)
        };
        if self.prefer_local_copy(network) {
            return Choice::Download;
        }
        let metered = network == Network::Metered;
        let (wifi, mobile, _) = self.saved_qualities();
        let Some((want, blocked)) = self.in_song_source(id, |c| (c.quality(metered, wifi, mobile), metered && c.wifi_only())) else {
            return Choice::Download;
        };
        if blocked || !higher_tier(&want, &saved) {
            return Choice::Download;
        }
        if matches!(saved, DownloadQuality::Transcoded { exact: false, .. }) {
            let Some(song) = self.core.indexed_song_of(id) else {
                if self.is_provider(id) || !self.in_song_source(id, |c| c.core.provider().subsonic_api()).unwrap_or(false) {
                    return Choice::Download;
                }
                return Choice::Check(LegacyCheck { id: id.clone(), saved });
            };
            if !original_improves(&saved, &song) {
                return Choice::Download;
            }
        }
        Choice::Stream
    }

    /// Whether `id` is a provider's song, octo-fiesta's or a plugin's: its server answers only once the
    /// provider gives it.
    pub fn is_provider(&self, id: &ItemKey) -> bool {
        crate::is_provider_id(&id.id) || self.in_song_source(id, |c| matches!(c.core.kind(), crate::settings::ServerKind::Plugin { .. })).unwrap_or(false)
    }

    /// The user's (wifi, mobile, download) qualities.
    fn saved_qualities(&self) -> (StreamQuality, StreamQuality, StreamQuality) {
        let q = |s: &crate::settings::SavedQuality| StreamQuality { bit_rate: s.bit_rate.max(0) as u32, format: s.format.clone() };
        self.settings().in_effect(|p| (q(&p.wifi), q(&p.mobile), q(&p.download)))
    }

    /// Whether this client's saved server profile is marked Wi-Fi only.
    pub(crate) fn wifi_only(&self) -> bool {
        self.settings().prefs(|p| {
            p.servers
                .iter()
                .find(|s| crate::settings::server_db_id(&s.id) == self.core.id)
                .is_some_and(|s| s.wifi_only)
        })
    }
}

/// A legacy download may already be the untouched lossy original.
fn original_improves(saved: &DownloadQuality, song: &crate::Song) -> bool {
    let DownloadQuality::Transcoded { bit_rate, format, size, .. } = saved else { return false };
    if song.suffix.eq_ignore_ascii_case(format) && song.size > 0 && song.size == *size {
        return false;
    }
    crate::is_lossless(&song.suffix) || song.bit_rate > *bit_rate
}

/// Allow for variable bitrate when only the measured average is known.
fn higher_tier(want: &StreamQuality, dl: &DownloadQuality) -> bool {
    let DownloadQuality::Transcoded { bit_rate: dl_kbps, exact, .. } = dl else { return false };
    if want.bit_rate == 0 {
        return true;
    }
    if *exact {
        want.bit_rate > *dl_kbps
    } else {
        want.bit_rate > dl_kbps.saturating_add(dl_kbps / 4)
    }
}

impl Client {
    /// [`Self::precache_now`] over `ids`; `skip` names songs that should not be prefetched (pending
    /// downloads, downloads that will be played on this network, and songs with a local file here).
    fn fetches(&self, ids: Vec<ItemKey>, network: Network, wifi: &StreamQuality, mobile: &StreamQuality, skip: impl Fn(&ItemKey) -> bool) -> Vec<Fetch> {
        self.core.session.precache_list(ids, |id| skip(id) || self.file_of(id).is_some() || self.playback_source(id).is_some())
            .into_iter()
            .filter_map(|id| {
                let t = self.stream_target(&id, network, wifi.clone(), mobile.clone())?;
                Some(Fetch { id, url: t.url, key: t.key })
            })
            .collect()
    }

    /// `f` asked of the client of `song`'s source; None for a source the profile does not have.
    pub(crate) fn in_song_source<R>(&self, song: &ItemKey, f: impl FnOnce(&Client) -> R) -> Option<R> {
        let other = self.other_source(song).ok()?;
        Some(f(other.as_deref().unwrap_or(self)))
    }

    /// The client of `song`'s source when that is another than this client's (None: this one's own).
    pub(crate) fn other_source(&self, song: &ItemKey) -> crate::client::NetResult<Option<std::sync::Arc<Client>>> {
        song.source.as_ref().map(|s| self.core.source(s).ok_or_else(|| crate::providers::nowhere("such source"))).transpose()
    }

    /// Offline mode and the bridge can both be active while the device still has a network.
    fn prefer_local_copy(&self, network: Network) -> bool {
        network == Network::Offline || self.offline_mode() || self.core.session.playlist(|p| p.bridging())
    }

    /// The whole copy of `id` in the stream cache to play at its saved quality when playing offline.
    fn cached_instead(&self, id: &ItemKey, network: Network) -> Option<StreamTarget> {
        if !self.prefer_local_copy(network) {
            return None;
        }
        let key = self.core.cached_copy(id)?;
        // Its address at that same quality, should the cache drop it before it is read.
        let name = key.rsplit_once(':')?.1;
        let digits = name.bytes().take_while(u8::is_ascii_digit).count();
        let quality = StreamQuality { bit_rate: name[..digits].parse().unwrap_or(0), format: name[digits..].into() };
        let url = self.in_song_source(id, |c| c.core.provider().stream(c, id.id.clone(), quality).url)?;
        Some(StreamTarget { url, key })
    }

    /// The network's quality, capped on the second address (as opus unless a format is set).
    fn quality(&self, metered: bool, wifi: StreamQuality, mobile: StreamQuality) -> StreamQuality {
        let q = if metered { mobile } else { wifi };
        let cap = self.profile.read().alt_max_bit_rate;
        if self.on_second_address() && cap > 0 && (q.bit_rate == 0 || q.bit_rate > cap) {
            return StreamQuality { bit_rate: cap, format: if q.format.is_empty() { "opus".into() } else { q.format } };
        }
        q
    }

    /// The quality [`Self::resolve`] streams at on this network.
    pub fn streaming_quality(&self, metered: bool) -> StreamQuality {
        let (wifi, mobile, _) = self.saved_qualities();
        self.quality(metered, wifi, mobile)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The key a stream would use now, including a cached copy while offline.
    pub fn stream_key(&self, id: ItemKey) -> Option<String> {
        self.resolve(id, false, self.network()).map(|t| t.key)
    }

    /// Where `id` opens: the download (`downloaded`) at download quality, else a stream for the network;
    /// None for a song of a source the profile does not have.
    pub fn resolve(&self, id: ItemKey, downloaded: bool, network: Network) -> Option<StreamTarget> {
        let (wifi, mobile, download) = self.saved_qualities();
        if downloaded {
            self.download_target(id, download)
        } else {
            self.stream_target(&id, network, wifi, mobile)
        }
    }

    /// The URL and cache key of `id`'s download, through its source; None for a source the profile does
    /// not have.
    pub fn download_target(&self, id: ItemKey, quality: StreamQuality) -> Option<StreamTarget> {
        if nori_model::is_shared(&id.id) {
            return None;
        }
        let url = self.in_song_source(&id, |c| {
            // A group can allow downloads while this Jellyfin account forbids them.
            if c.core.kind() == crate::settings::ServerKind::Jellyfin && !c.core.rules.read().downloads {
                // A completed copy can still play offline, with no URL for a new transfer.
                return (self.core.transfers().held().state(&id) == HeldState::Done).then(String::new);
            }
            Some(c.core.provider().stream(c, id.id.clone(), quality).url)
        })??;
        Some(StreamTarget { url, key: self.core.download_key(&id) })
    }
}

impl Client {
    /// The URL and cache key to stream `id`, through the source it comes from, at that source's quality
    /// on this network, or as it is cached where the network is not to be used ([`Self::cached_instead`]).
    pub(crate) fn stream_target(&self, id: &ItemKey, network: Network, wifi: StreamQuality, mobile: StreamQuality) -> Option<StreamTarget> {
        if nori_model::is_shared(&id.id) {
            // Never send a public link to the profile's server, even if the queue lost its address.
            let url = crate::share::stream_of(&id.id, self.core.session.song(id)?.path)?;
            return Some(StreamTarget { url, key: stream_cache_key(&id.id, "", "0") });
        }
        if is_radio(&id.id) {
            let path = self.core.session.song(id).and_then(|s| s.path);
            if let Some(url) = path.filter(|p| ["http://", "https://"].iter().any(|s| p.get(..s.len()).is_some_and(|h| h.eq_ignore_ascii_case(s)))) {
                return Some(StreamTarget { url, key: id.text().into_owned() });
            }
        }
        if let Some(cached) = self.cached_instead(id, network) {
            return Some(cached);
        }
        self.in_song_source(id, |c| {
            let s = c.core.provider().stream(c, id.id.clone(), c.quality(network == Network::Metered, wifi, mobile));
            StreamTarget { url: s.url, key: stream_cache_key(&id.id, &c.core.id, &s.quality) }
        })
    }

    /// The songs to prefetch now ([`nori_queue::Session::precache`], minus downloaded or queued downloads
    /// and songs with a file here), with URL and key.
    pub fn precache_now(&self) -> Vec<Fetch> {
        let network = self.network();
        if network == Network::Offline {
            return Vec::new();
        }
        let (wifi, mobile, _) = self.saved_qualities();
        let ids = self.core.session.precache(network == Network::Metered);
        // Past the next song (which the player fetches itself), a song's provider may take fewer than the
        // settings.
        let ids = ids
            .into_iter()
            .filter(|id| match self.in_song_source(id, |c| c.core.provider().ahead()).flatten() {
                Some(ahead) => self.core.session.upcoming(1 + ahead as u32).iter().skip(1).any(|n| n == id),
                None => true,
            })
            .collect();
        self.fetches(ids, network, &wifi, &mobile, |id| {
            let state = self.core.transfers().held().state(id);
            match state {
                crate::transfers::HeldState::Pending => true,
                crate::transfers::HeldState::Done => !matches!(self.choice(id, network), Choice::Stream),
                crate::transfers::HeldState::Absent => false,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::client::tests::{block, client, two_addresses};
    use crate::client::NetProfile;
    use crate::transport::FailureKind;

    fn q(bit_rate: u32, format: &str) -> StreamQuality {
        StreamQuality { bit_rate, format: format.into() }
    }

    #[test]
    fn stream_quality() {
        let (c, fake) = client(NetProfile { alt_max_bit_rate: 128, ..two_addresses() });
        let t = c.stream_target(&ItemKey::own("s1"), Network::Unmetered, q(0, ""), q(192, "opus")).unwrap();
        assert_eq!(t.key, "s1\u{1f}t:0");
        assert!(t.url.contains("/rest/stream?") && t.url.ends_with("&id=s1"));
        assert_eq!(c.stream_target(&ItemKey::own("s1"), Network::Metered, q(0, ""), q(192, "opus")).unwrap().key, "s1\u{1f}t:192opus");

        fake.fail(FailureKind::Connect);
        assert!(block(c.choose_address()));
        let t = c.stream_target(&ItemKey::own("s1"), Network::Unmetered, q(0, ""), q(192, "opus")).unwrap();
        assert_eq!(t.key, "s1\u{1f}t:128opus");
        assert!(t.url.starts_with("https://wan.example/rest/stream?") && t.url.ends_with("&id=s1&maxBitRate=128&format=opus"));
        assert_eq!(c.stream_target(&ItemKey::own("s1"), Network::Unmetered, q(96, "mp3"), q(0, "")).unwrap().key, "s1\u{1f}t:96mp3", "under the cap");
        assert_eq!(c.stream_target(&ItemKey::own("s1"), Network::Unmetered, q(320, "mp3"), q(0, "")).unwrap().key, "s1\u{1f}t:128mp3");
    }

    /// A song cached on mobile data plays without a network, though Wi-Fi's quality is another.
    #[test]
    fn a_cached_copy_plays_offline_at_any_quality() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.session().settings.open("").unwrap();
        let shelf = std::sync::Arc::new(crate::cached::Shelf::default());
        shelf.0.lock().push("s1\u{1f}t:192opus".into());
        c.core.stream_cache_opened(shelf);
        c.core.session.register(vec![crate::Song { id: "s1".into(), title: "S".into(), ..Default::default() }]);
        c.core.stream_cached("s1\u{1f}t:192opus".into());
        let id = ItemKey::own("s1");
        assert_eq!(c.resolve_now(&id).unwrap().key, "s1\u{1f}t:0", "online: as the settings ask");
        *fake.offline.lock() = true;
        let t = c.resolve_now(&id).unwrap();
        assert_eq!(c.stream_key(id.clone()).unwrap(), t.key);
        assert!(t.key == "s1\u{1f}t:192opus" && t.url.ends_with("&id=s1&maxBitRate=192&format=opus"), "{t:?}");
        assert_eq!(c.resolve_now(&ItemKey::own("s2")).unwrap().key, "s2\u{1f}t:0", "not cached");
        *fake.offline.lock() = false;
        c.session().settings.put(crate::settings::StoredPrefs { offline_mode: true, ..Default::default() });
        assert_eq!(c.resolve_now(&id).unwrap().key, "s1\u{1f}t:192opus", "offline mode spends no data on it either");
    }

    #[test]
    fn each_playback_decision_uses_one_read_of_the_network() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let session = c.session();
        session.settings.open("").unwrap();
        session.settings.edit_by_name("songsAheadWifi", "4");
        session.settings.edit_by_name("mobile", "192:opus");
        let ids = (0..5).map(|i| ItemKey::own(format!("song-{i}"))).collect();
        session.set(ids, Some(0), false, None);

        *fake.network_reads.lock() = 0;
        let ahead = c.precache_now();
        assert!(ahead.len() >= 2);
        assert!(ahead.iter().all(|song| song.key.ends_with(":0")));
        assert_eq!(*fake.network_reads.lock(), 1);

        *fake.metered.lock() = true;
        let (target, _) = c.resolve_playback(&ahead[0].id).unwrap();
        assert!(target.key.ends_with(":192opus"));
        assert_eq!(*fake.network_reads.lock(), 2);

        *fake.offline.lock() = true;
        assert!(c.precache_now().is_empty());
        assert_eq!(*fake.network_reads.lock(), 3);
    }

    #[test]
    fn resolve_now_follows_network_and_downloads() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let dir = nori_testdir::TempDir::new("resolve-now");
        c.session().settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        c.session().settings.edit_by_name("mobile", "192:opus");
        *fake.metered.lock() = true;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:192opus");
        *fake.metered.lock() = false;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:0");
        c.core.download_queue(vec![crate::Song { id: "s1".into(), ..Default::default() }]).unwrap();
        c.core.download_settle(vec![ItemKey::own("s1")], vec![true]).unwrap();
        *fake.metered.lock() = true;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t", "a download plays whatever the network");
    }

    #[test]
    fn prefetch_skips_radio_and_more() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let ids = crate::tests::keys(&["a", "radio:1", "ext-2", "queued", "done", "b"]);
        let skip = |id: &ItemKey| matches!(id.id.as_str(), "queued" | "done");
        let f = c.fetches(ids, Network::Metered, &q(0, ""), &q(192, "opus"), skip);
        assert_eq!(f.iter().map(|f| (f.id.id.as_str(), f.key.as_str())).collect::<Vec<_>>(), [("a", "a\u{1f}t:192opus"), ("b", "b\u{1f}t:192opus")]);
        assert!(f[0].url.ends_with("&id=a&maxBitRate=192&format=opus"), "{}", f[0].url);
    }

    #[test]
    fn downloads() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        assert_eq!(c.resolve(ItemKey::own("s1"), true, Network::Metered).unwrap().key, "dl:s1\u{1f}t");
        assert_eq!(c.resolve(ItemKey::own("s1"), false, Network::Unmetered).unwrap().key, "s1\u{1f}t:0", "not downloaded: streamed");

        // Download keys and stream copies.
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let t = c.download_target(ItemKey::own("s:1"), q(0, "")).unwrap();
        assert_eq!(t.key, "dl:s:1\u{1f}t");
        assert!(t.url.ends_with("&id=s%3A1"));
    }

    #[test]
    fn higher_streaming_quality_prefers_server_over_lower_download() {
        let dir = nori_testdir::TempDir::new("prefer-server-quality");
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let app_db = dir.join("app.db").to_string_lossy().into_owned();
        let settings = std::sync::Arc::new(crate::settings_store::Settings::default());
        settings.open(&app_db).unwrap();
        settings.edit_by_name("wifi", "0:");
        settings.edit_by_name("mobile", "128:opus");
        settings.edit_by_name("download", "128:opus");
        let session = std::sync::Arc::new(nori_queue::Session::new(settings.clone()));
        let core = crate::Core::new(db.clone(), "t".into(), session.clone()).unwrap();
        core.configure(crate::ServerConfig { url: "http://lan:4533".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let fake = std::sync::Arc::new(crate::client::tests::Fake::default());
        let c = Client::new(core.clone(), fake.clone(), Default::default());
        c.set_profile(NetProfile { alt_max_bit_rate: 128, ..two_addresses() });

        let flac = crate::Song { id: "s1".into(), suffix: "flac".into(), bit_rate: 950, size: 25_000_000, sampling_rate: 44_100, bit_depth: 16, ..Default::default() };
        core.download_queue(vec![flac.clone()]).unwrap();
        core.download_settle(vec![ItemKey::own("s1")], vec![true]).unwrap();
        core.download_record_quality(ItemKey::own("s1"), crate::FileQuality { suffix: "opus".into(), content_type: "audio/opus".into(), bit_rate: 112, size: 2_500_000, sampling_rate: 48_000, bit_depth: 0, channel_count: 2 }).unwrap();

        // Wi-Fi (Original > 128k opus download): stream server original.
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:0");
        assert!(matches!(c.choice(&ItemKey::own("s1"), Network::Unmetered), Choice::Stream));

        // Mobile (128k opus == 128k opus download): play local download, zero mobile bandwidth.
        *fake.metered.lock() = true;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t");
        assert!(matches!(c.choice(&ItemKey::own("s1"), Network::Metered), Choice::Download));

        // Mobile lower than download (96k < 128k): still play download.
        settings.edit_by_name("mobile", "96:opus");
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t");

        // Mobile higher than download (192k > 128k): intended edge case streams 192k.
        settings.edit_by_name("mobile", "192:opus");
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:192opus");

        // Offline: always play download, precache returns nothing.
        *fake.offline.lock() = true;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t");
        settings.edit_by_name("songsAheadMobile", "2");
        session.set(vec![ItemKey::own("s0"), ItemKey::own("next"), ItemKey::own("s1")], Some(0), false, None);
        assert!(c.precache_now().is_empty());
        *fake.offline.lock() = false;

        // Precache follows the same rule: Wi-Fi prefetches s1 at original; mobile at 128k skips s1.
        *fake.metered.lock() = false;
        assert!(c.precache_now().iter().any(|f| f.id == ItemKey::own("s1") && f.key == "s1\u{1f}t:0"));
        settings.edit_by_name("offlineMode", "true").unwrap();
        assert_eq!(c.resolve_playback(&ItemKey::own("s1")).unwrap().0.key, "dl:s1\u{1f}t", "offline mode keeps the download even on Wi-Fi");
        assert!(c.precache_now().iter().all(|f| f.id != ItemKey::own("s1")), "no prefetch of the original in offline mode");
        settings.edit_by_name("offlineMode", "false").unwrap();
        settings.edit_by_name("mobile", "128:opus");
        *fake.metered.lock() = true;
        assert!(c.precache_now().iter().all(|f| f.id != ItemKey::own("s1")), "mobile at download quality skips prefetching s1");
        *fake.metered.lock() = false;

        // The server can be unreachable while Wi-Fi stays connected.
        session.set(vec![ItemKey::own("parked")], Some(0), false, None);
        core.bridge_start().unwrap().unwrap();
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t", "the bridge plays the download");
        session.unbridge().unwrap();
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:0", "online again, stream the original");

        // Same bitrate different codec (128k mp3 vs 128k opus download) stays on download; 320k mp3 streams.
        settings.edit_by_name("wifi", "128:mp3");
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t");
        settings.edit_by_name("wifi", "320:mp3");
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:320mp3");
        settings.edit_by_name("wifi", "0:");

        // Second address with alt_max_bit_rate cap: cap == 128 plays download, cap == 192 streams 192k.
        fake.fail(FailureKind::Connect);
        assert!(block(c.choose_address()));
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t", "WAN cap 128 matches 128k download");
        c.set_profile(NetProfile { alt_max_bit_rate: 192, ..two_addresses() });
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "s1\u{1f}t:192opus", "WAN cap 192 exceeds 128k download");

        // Wi-Fi-only server on metered network plays download even if mobile quality is Original.
        let mut prefs = settings.current().unwrap();
        prefs.servers = vec![crate::settings::SavedServer { id: "t".into(), wifi_only: true, ..Default::default() }];
        prefs.mobile = crate::settings::SavedQuality { bit_rate: 0, format: String::new() };
        settings.put(prefs);
        *fake.metered.lock() = true;
        assert_eq!(c.resolve_now(&ItemKey::own("s1")).unwrap().key, "dl:s1\u{1f}t", "wifi_only profile stays on download over mobile");
        *fake.metered.lock() = false;
        let mut prefs = settings.current().unwrap();
        prefs.servers.clear();
        settings.put(prefs);

        // Untouched original lossy song (e.g. 128k MP3 served untouched when download was 192:opus) stays on download.
        settings.edit_by_name("download", "192:opus");
        let orig_mp3 = crate::Song { id: "s2".into(), suffix: "mp3".into(), bit_rate: 128, size: 3_000_000, sampling_rate: 44_100, ..Default::default() };
        core.download_queue(vec![orig_mp3.clone()]).unwrap();
        core.download_settle(vec![ItemKey::own("s2")], vec![true]).unwrap();
        core.download_record_quality(ItemKey::own("s2"), orig_mp3.file_quality()).unwrap();
        assert_eq!(c.resolve_now(&ItemKey::own("s2")).unwrap().key, "dl:s2\u{1f}t", "untouched original lossy download is never re-streamed");

        // The downloader started at a different quality from the queue setting.
        settings.edit_by_name("download", "128:opus");
        core.download_queue(vec![crate::Song { id: "s3".into(), ..flac.clone() }]).unwrap();
        core.download_record_target(ItemKey::own("s3"), "0:".into()).unwrap();
        core.download_settle(vec![ItemKey::own("s3")], vec![true]).unwrap();
        assert_eq!(c.resolve_now(&ItemKey::own("s3")).unwrap().key, "dl:s3\u{1f}t", "the downloader recorded Original quality");

        // Merely constructing a retry URL must not change the quality of an active request.
        settings.edit_by_name("download", "192:opus");
        let active = ItemKey::own("active");
        core.download_queue(vec![crate::Song { id: active.id.clone(), ..flac.clone() }]).unwrap();
        let _ = c.download_target(active.clone(), q(128, "opus"));
        core.download_settle(vec![active.clone()], vec![true]).unwrap();
        settings.edit_by_name("mobile", "192:opus");
        assert!(matches!(c.choice(&active, Network::Metered), Choice::Download), "the 192k request finished, the 128k retry never ran");

        // Legacy rows (dl_quality NULL) reopened from SQLite.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            // s1 as legacy probed VBR Opus (115 kbps) without dl_quality.
            conn.execute("UPDATE downloads SET dl_quality=NULL, bit_rate=115, suffix='opus', probed=1 WHERE id='s1'", []).unwrap();
            // s4 as legacy unprobed download.
            conn.execute(
                "INSERT INTO downloads(server, id, ts, done, suffix, bit_rate, size, named, probed, dl_quality) VALUES('t', 's4', 99, 1, 'flac', 900, 1000, 1, 0, NULL)",
                [],
            ).unwrap();
            // s5 as legacy probed untouched 320k MP3.
            conn.execute(
                "INSERT INTO downloads(server, id, ts, done, suffix, bit_rate, size, named, probed, dl_quality) VALUES('t', 's5', 100, 1, 'mp3', 320, 8000000, 1, 1, NULL)",
                [],
            ).unwrap();
        }
        let reloaded_core = crate::Core::new(db, "t".into(), session.clone()).unwrap();
        reloaded_core.configure(crate::ServerConfig { url: "http://lan:4533".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let rc = Client::new(reloaded_core, fake.clone(), Default::default());
        rc.set_profile(NetProfile { url: "http://lan:4533".into(), ..Default::default() });
        session.register(vec![
            rc.core.download_song(&ItemKey::own("s1")).unwrap(),
            crate::Song { id: "s5".into(), suffix: "mp3".into(), bit_rate: 320, size: 8_000_000, ..Default::default() },
        ]);
        // Legacy probed VBR Opus (115k) with FLAC on server: Wi-Fi streams Original, mobile 128k stays on download (VBR margin), mobile 192k streams.
        let (target, check) = rc.resolve_playback(&ItemKey::own("s1")).unwrap();
        assert_eq!(target.key, "s1\u{1f}t:0");
        fake.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"s1","title":"Q","suffix":"flac","bitRate":950,"size":25000000,"isDir":false}}}"#);
        assert!(check.unwrap().blocking_improves(&rc));
        assert!(fake.asked().last().unwrap().contains("getSong"));
        *fake.metered.lock() = true;
        settings.edit_by_name("mobile", "128:opus");
        assert_eq!(rc.resolve_playback(&ItemKey::own("s1")).unwrap().0.key, "dl:s1\u{1f}t", "VBR margin keeps 115k probed download at 128k mobile");
        settings.edit_by_name("mobile", "192:opus");
        assert_eq!(rc.resolve_playback(&ItemKey::own("s1")).unwrap().0.key, "s1\u{1f}t:192opus");
        *fake.metered.lock() = false;
        // Legacy unprobed download stays on download.
        assert_eq!(rc.resolve_now(&ItemKey::own("s4")).unwrap().key, "dl:s4\u{1f}t");
        let (_, check) = rc.resolve_playback(&ItemKey::own("s5")).unwrap();
        let check = check.unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"s5","title":"Q","suffix":"mp3","bitRate":320,"size":8000000,"isDir":false}}}"#);
        assert!(!check.blocking_improves(&rc));
        fake.answer("not a song");
        assert!(!check.blocking_improves(&rc));
        // Legacy probed untouched 320k MP3 stays on download.
        assert_eq!(rc.resolve_now(&ItemKey::own("s5")).unwrap().key, "dl:s5\u{1f}t");
    }

}
