//! Each extension point nori's tests check, in its plainest form (nori_plugins::testing).

// The headphones are a plugin of their own, and rows-only exports its lifecycle alone: the test
// plugin's other points go unused.
#![cfg_attr(any(feature = "headphones", feature = "usb", feature = "rows-only", feature = "library", feature = "receiver"), allow(dead_code))]

#[cfg(feature = "headphones")]
mod headphones;
#[cfg(feature = "headphones")]
nori_plugin_sdk::plugin!(headphones::Headphones, headphones::MANIFEST, device_control, hooks, lifecycle);
#[cfg(feature = "usb")]
mod usb;
#[cfg(feature = "usb")]
nori_plugin_sdk::plugin!(usb::Usb, usb::MANIFEST, lifecycle);
mod automix;
mod deciders;
mod lan;
mod lyrics;
#[cfg(feature = "library")]
mod library;
mod notification;
mod pipes;
mod preparation;
mod scrobbler;

use nori_plugin_sdk::http::{Method, Request};
use nori_plugin_sdk::sound_stage::{Format, Inputs};
use nori_plugin_sdk::types::Value;
use nori_plugin_sdk::slots::{InfoLine, Motion, Sleeve};
use nori_plugin_sdk::provider;
use nori_plugin_sdk::types::{Album, Artist, ArtistPage, Error, Explicit, Found, Item, Playlist, PlaylistPage, Song};
use nori_plugin_sdk::{settings, state, store, Account, Glyph, GuestStreams, Hooks, ItemKind, Lifecycle, Manifest, MenuAction, Place, Provider, Row, SignInCopy, Slot, Slots, SongLink, SoundStage};

#[derive(Default)]
struct Test {
    gain: f32,
    /// Blocks run: each block's gain grows with it, so a lost state is heard.
    blocks: u32,
    /// Its stage's other inputs as numbers: volume dB, route, the song's gain dB and loudness (NaN
    /// unknown), the frames its prepared data counts (-1 without). A gain below 0 writes them over
    /// a block's first samples instead of scaling it.
    heard: [f32; 5],
    /// A song being prepared: frames fed, the frame of the first, channels.
    prepared: Option<(u64, Option<u64>, u64)>,
    /// Samples of a song being analysed.
    analysed: Option<u64>,
    /// The open profile named "ended" starts with its session ended (true) and takes it up again at its
    /// first read (false), one named "signed in" is; any other profile has no account.
    ended: Option<bool>,
    /// Which of [`CHANNELS`] it acts as.
    channel: usize,
    /// The id of the profile open: the song `who` is titled after it, and streams from its address.
    opened: String,
    /// Saved playback positions by song id and last state (`provider-progress`).
    progress: std::collections::BTreeMap<String, (u64, nori_plugin_sdk::provider_progress::State)>,
    #[cfg(feature = "library")]
    library: library::Library,
}

/// Those its account may act as, the account's own first: name, handle.
/// Name, handle and picture.
const CHANNELS: [(&str, &str, &str); 2] = [("Ada", "@ada", "https://pictures.example/ada=s{size}"), ("Ada's covers", "@covers", "https://pictures.example/covers=s{size}")];

fn fetch(url: &str) -> String {
    let r = nori_plugin_sdk::http::fetch(&Request { method: Method::Get, url: url.into(), headers: Vec::new(), body: None, timeout_ms: None });
    match r {
        Ok(r) => format!("{} {}", r.status, String::from_utf8_lossy(&r.body)),
        Err(e) => format!("{:?}", e.kind),
    }
}

/// Two requests on their way together, their answers in order.
fn fetch_together(a: &str, b: &str) -> String {
    use std::future::Future;
    use std::task::Poll;
    let get = |url: &str| nori_plugin_sdk::fetching::send(Request { method: Method::Get, url: url.into(), headers: Vec::new(), body: None, timeout_ms: None });
    let (mut x, mut y) = (Box::pin(get(a)), Box::pin(get(b)));
    let (mut ax, mut ay) = (None, None);
    nori_plugin_sdk::fetching::run(std::future::poll_fn(|cx| {
        if ax.is_none() {
            if let Poll::Ready(v) = x.as_mut().poll(cx) {
                ax = Some(v);
            }
        }
        if ay.is_none() {
            if let Poll::Ready(v) = y.as_mut().poll(cx) {
                ay = Some(v);
            }
        }
        if ax.is_some() && ay.is_some() { Poll::Ready(()) } else { Poll::Pending }
    }));
    let said = |r: Option<Result<nori_plugin_sdk::http::Response, nori_plugin_sdk::types::Error>>| match r {
        Some(Ok(r)) => format!("{} {}", r.status, String::from_utf8_lossy(&r.body)),
        Some(Err(e)) => format!("{:?}", e.kind),
        None => "none".into(),
    };
    format!("{}|{}", said(ax), said(ay))
}

mod hooked;
#[cfg(feature = "unlinked")]
mod unlinked;

impl Lifecycle for Test {
    fn action(&mut self, id: String) {
        deciders::acted(&id);
        notification::acted(&id);
        if hooked::action(&id) {
            return;
        }
        if id == "put" {
            let header = |name: &str, value: &str| nori_plugin_sdk::types::Header { name: name.into(), value: value.into() };
            let sent = Request { method: Method::Put, url: "https://allowed.example/put".into(), headers: vec![header("content-type", "application/x-protobuf")], body: Some(vec![0, 159, 146, 150]), timeout_ms: None };
            let heard = match nori_plugin_sdk::http::fetch(&sent) {
                Ok(r) => r.headers.iter().map(|h| format!("{}={}", h.name, h.value)).collect(),
                Err(e) => vec![format!("{:?}", e.kind)],
            };
            nori_plugin_sdk::notices::show(nori_plugin_sdk::notices::Tone::Info, "put", &heard);
        }
        if id == "unclaimed" {
            nori_plugin_sdk::notices::show(nori_plugin_sdk::notices::Tone::Info, "unclaimed", &[unclaimed()]);
        }
        if id == "wait-none" {
            let first = nori_plugin_sdk::http::wait(&[]);
            nori_plugin_sdk::notices::show(nori_plugin_sdk::notices::Tone::Info, "waited", &[first.to_string()]);
        }
        if id == "together" {
            let heard = fetch_together("https://allowed.example/together/one", "https://allowed.example/together/two");
            nori_plugin_sdk::notices::show(nori_plugin_sdk::notices::Tone::Info, "together", &[heard]);
        }
        lan::action(&id);
        pipes::action(&id);
    }

    fn start(&mut self) {
        #[cfg(feature = "fails-to-start")]
        panic!("told to");
        settings::override_(&[("playback.speed".into(), Value::Level(1.25))]).unwrap();
        let _ = settings::override_(&[("playback.pitch".into(), Value::Level(2.0))]).map(|_| panic!("not its key"));
        // The second is none of its hosts: an address, as a name would be looked up to tell whether it is on the
        // LAN, and a test would wait for this machine's DNS.
        let heard = [fetch("https://allowed.example/a"), fetch("https://192.0.2.1/b")].join("|");
        store::set("heard", heard.as_bytes()).unwrap();
        // Told to (its row `start-unclaimed` set), it leaves as many requests unclaimed as a call may.
        if store::get("nori/row/start-unclaimed").is_some() {
            (0..16).for_each(|_| drop(unclaimed()));
        }
        #[cfg(feature = "unlinked")]
        unlinked::nori::plugin::made_up::ping();
    }
}

impl SoundStage for Test {
    fn configure(&mut self, _format: Format, inputs: Inputs) {
        self.gain = inputs.rows[0] as f32;
        let prepared = inputs.prepared.as_ref().and_then(|d| Some(u64::from_le_bytes(d.get(..8)?.try_into().ok()?) as f32)).unwrap_or(-1.0);
        self.heard = [inputs.volume_db, inputs.route as u8 as f32, inputs.gain_db.unwrap_or(f32::NAN), inputs.loudness_lufs.unwrap_or(f32::NAN), prepared];
    }

    fn process(&mut self, mut samples: Vec<f32>) -> Vec<f32> {
        if self.gain < 0.0 {
            let n = samples.len().min(5);
            samples[..n].copy_from_slice(&self.heard[..n]);
            return samples;
        }
        self.blocks += 1;
        let g = self.gain * self.blocks as f32;
        samples.iter_mut().for_each(|s| *s *= g);
        samples
    }

    fn reset(&mut self) {
        self.blocks = 0;
    }

    fn save(&mut self) -> Vec<u8> {
        // SAFETY: a number.
        unsafe { state::save(&self.blocks) }
    }

    fn restore(&mut self, bytes: Vec<u8>) {
        // SAFETY: a number.
        unsafe { state::restore(&mut self.blocks, &bytes) }
    }
}

/// A request started, then dropped before its answer, as a race's loser is: "started", or why it wasn't.
fn unclaimed() -> String {
    let mut sent = Box::pin(nori_plugin_sdk::fetching::send(Request { method: Method::Get, url: "https://allowed.example/unclaimed".into(), headers: Vec::new(), body: None, timeout_ms: None }));
    match std::future::Future::poll(sent.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(Err(e)) => format!("{:?}", e.kind),
        _ => "started".into(),
    }
}

/// A song titled `title`, starred.
fn song(title: String) -> Song {
    Song {
        id: format!("test-{title}"),
        title,
        artist: String::new(),
        artist_id: None,
        artists: Vec::new(),
        album: String::new(),
        album_id: None,
        cover: None,
        duration: 0,
        track: 0,
        disc: 0,
        year: 0,
        genre: None,
        // The host's own favorite.
        starred: true,
        external: false,
        explicit: Explicit::Unknown,
        replay_gain: None,
        bpm: 0,
        rating: 0,
    }
}

/// The library's songs, in its order.
const LIBRARY: [&str; 3] = ["one", "two", "three"];

impl nori_plugin_sdk::PlaylistRows for Test {
    fn edit_row(&mut self, id: String, order: Vec<String>, from: u32, to: Option<u32>) -> Result<(), Error> {
        if id == "test-repeat" && order == ["a", "b", "a"] && from == 2 && to == Some(0) {
            return Ok(());
        }
        Err(Error { kind: nori_plugin_sdk::types::ErrorKind::Refused, detail: "wrong occurrence".into() })
    }
}

impl nori_plugin_sdk::PlaybackRange for Test {
    fn source_at(&mut self, id: String, kbps: Option<u32>, from: u64, download: bool) -> Result<(provider::StreamSource, u32), Error> {
        let mut src = self.source(id.clone(), kbps, provider::StreamUse::Playback)?;
        if id == "test-prefix" && download {
            src.url.push_str(&format!("?from={from}"));
        } else if id == "test-prefix" && from >= 100 {
            src.part = Some(900);
            return Ok((src, 7000));
        }
        Ok((src, 0))
    }
}

impl nori_plugin_sdk::Listening for Test {
    fn recent_plays(&mut self) -> Result<Vec<Song>, Error> {
        let play = || Song { duration: 180, artist: CHANNELS[self.channel].0.into(), ..song("Single".into()) };
        Ok(vec![play(), play()])
    }
}

impl nori_plugin_sdk::ProviderProgress for Test {
    fn save_progress(&mut self, progress: nori_plugin_sdk::provider_progress::Progress) -> Result<(), Error> {
        if progress.id == "test-refused" {
            return Err(Error { kind: nori_plugin_sdk::types::ErrorKind::Refused, detail: "refused".into() });
        }
        if matches!(progress.state, nori_plugin_sdk::provider_progress::State::Ended) {
            self.progress.remove(&progress.id);
        } else {
            self.progress.insert(progress.id, (progress.position_ms, progress.state));
        }
        Ok(())
    }

    fn resume(&mut self, id: String) -> Option<u64> {
        self.progress.get(&id).map(|(ms, _)| *ms)
    }
}

/// A profile with no Subsonic server, whose search finds one song named after what was searched, whose
/// library is two artists and three songs, whose songs stream from allowed.example in parts, and whose
/// account acts as one of two channels, each with a playlist and a picture of its own.
impl Provider for Test {
    fn info(&mut self) -> Option<provider::ProviderInfo> {
        Some(provider::ProviderInfo { fields: Vec::new(), sign_in: Vec::new(), identities: Some(provider::IdentityKind::Channel) })
    }

    fn identities(&mut self) -> Result<Vec<provider::Identity>, Error> {
        Ok(CHANNELS.iter().enumerate().map(|(i, (name, handle, picture))| provider::Identity { name: name.to_string(), detail: Some(handle.to_string()), picture: Some(picture.to_string()), chosen: i == self.channel }).collect())
    }

    fn account_picture(&mut self) -> Option<String> {
        Some(CHANNELS[self.channel].2.to_string())
    }

    fn choose_identity(&mut self, index: u32) -> Result<(), Error> {
        self.channel = (index as usize).min(CHANNELS.len() - 1);
        Ok(())
    }

    fn open(&mut self, profile: provider::Profile) {
        self.ended = match profile.name.as_str() {
            "ended" => Some(true),
            "signed in" => Some(false),
            _ => None,
        };
        #[cfg(feature = "library")]
        self.library.open(&profile);
        self.opened = profile.id;
    }

    fn rules(&mut self, profile: provider::Profile, _: bool) -> Option<provider::ProfileRules> {
        #[cfg(feature = "library")]
        if self.library.user.is_some() {
            use provider::LibrarySection::{Albums, Artists, Songs};
            return Some(provider::ProfileRules { account: true, downloads: false, radio: false, feed: false, stars: true, scrobbles: false, sections: vec![Songs, Albums, Artists], measures: false, ahead: None });
        }
        // A profile with a Home of its own.
        if profile.name == "feed" {
            return Some(provider::ProfileRules { account: false, downloads: false, radio: false, feed: true, stars: false, scrobbles: false, sections: Vec::new(), measures: false, ahead: None });
        }
        (profile.name == "ended").then(|| {
            let account = self.ended == Some(false);
            provider::ProfileRules { account, downloads: false, radio: false, feed: false, stars: account, scrobbles: false, sections: Vec::new(), measures: false, ahead: None }
        })
    }

    fn account(&mut self) -> Option<provider::AccountState> {
        self.ended.map(|e| if e { provider::AccountState::Ended } else { provider::AccountState::SignedIn })
    }

    fn reminds(&mut self) -> bool {
        self.ended == Some(true)
    }

    fn read(&mut self, request: provider::Request) -> Result<provider::Page, Error> {
        // As a provider whose session still works once asked again.
        if self.ended.is_some() {
            self.ended = Some(false);
        }
        Ok(match request {
            provider::Request::Song(id) if id == "trap" => panic!("told to"),
            #[cfg(feature = "home")]
            provider::Request::HomeFeed => {
                use nori_plugin_sdk::home_filters;
                let name = match (home_filters::selected().as_deref(), nori_plugin_sdk::rows::get("home_region")) {
                    (Some("quiet"), _) => "Lo-fi picks",
                    (_, Some(Value::Choice(1))) => "Away",
                    _ => {
                        home_filters::offer(&[("quiet".into(), "Lo-fi".into()), ("quiet".into(), "Duplicate".into()), ("".into(), "Invalid".into())]);
                        "Here"
                    }
                };
                provider::Page::Feed(vec![nori_plugin_sdk::types::Shelf {
                    title: "Picks".into(), songs: vec![song(name.into())], albums: Vec::new(), artists: Vec::new(), playlists: Vec::new(),
                }])
            }
            #[cfg(not(feature = "home"))]
            provider::Request::HomeFeed => return Err(Error { kind: nori_plugin_sdk::types::ErrorKind::Network, detail: "no feed".into() }),
            provider::Request::Song(id) if id == "who" => provider::Page::OneSong(Some(song(self.opened.clone()))),
            // A playlist of three pages, a request each: what came is shown before each next one is asked.
            provider::Request::Playlist(id) if id == "test-long" => {
                let list = |titles: &[&str]| PlaylistPage {
                    playlist: Playlist { id: id.clone(), name: "Long".into(), comment: None, owner: None, song_count: Some(3), duration: 0, cover: None, starred: None },
                    songs: titles.iter().map(|t| song(t.to_string())).collect(),
                };
                nori_plugin_sdk::parts::show_playlist(&list(&["first"]));
                fetch("https://allowed.example/second");
                nori_plugin_sdk::parts::show_playlist(&list(&["first", "second"]));
                fetch("https://allowed.example/third");
                provider::Page::Playlist(list(&["first", "second", "third"]))
            }
            // An artist whose first song shows while the other two, and its length, are asked.
            provider::Request::Artist(id) if id == "test-singer" => {
                let artist = Artist { id: id.clone(), name: "Singer".into(), cover: None, image_url: None, album_count: None, starred: false, external: false };
                let songs = |titles: &[&str]| titles.iter().map(|t| song(t.to_string())).collect::<Vec<_>>();
                nori_plugin_sdk::parts::show_search(&Found { artists: vec![artist.clone()], albums: Vec::new(), songs: songs(&["first"]), playlists: Vec::new() });
                fetch("https://allowed.example/songs");
                let top_songs = songs(&["first", "second", "third"]).into_iter().map(|s| Song { duration: 200, ..s }).collect();
                provider::Page::Artist(ArtistPage { artist, albums: Vec::new(), top_songs })
            }
            #[cfg(feature = "library")]
            provider::Request::Search((query, ..)) if query == "brook" => return Err(Error { kind: nori_plugin_sdk::types::ErrorKind::Network, detail: "service unavailable".into() }),
            provider::Request::Search((query, ..)) => provider::Page::Found(Found { songs: vec![song(query)], albums: Vec::new(), artists: Vec::new(), playlists: Vec::new() }),
            provider::Request::Artists => provider::Page::Artists(["Followed", "Subscribed"].map(|name| Artist { id: format!("test-{name}"), name: name.into(), cover: None, image_url: None, album_count: None, starred: true, external: false }).into()),
            // One playlist, the channel's.
            provider::Request::Playlists => provider::Page::Playlists(vec![Playlist { id: format!("test-list-{}", self.channel), name: CHANNELS[self.channel].0.into(), comment: None, owner: None, song_count: Some(1), duration: 0, cover: None, starred: None }]),
            provider::Request::Songs((count, offset)) => provider::Page::Songs(LIBRARY.iter().skip(offset as usize).take(count as usize).map(|t| song(t.to_string())).collect()),
            _ => provider::Page::None,
        })
    }

    fn source(&mut self, id: String, _: Option<u32>, _: provider::StreamUse) -> Result<provider::StreamSource, Error> {
        if cfg!(feature = "library") { panic!("library lookup requested a stream"); }
        if id == "who" {
            return Ok(provider::StreamSource { url: format!("https://allowed.example/as/{}", self.opened), length: None, part: None });
        }
        // Played with an account only; one refused even so; one whose asking ends the session.
        if id == "test-expiring" {
            self.ended = Some(true);
        }
        if id == "test-vip" || id == "test-expiring" || id == "test-members" && self.ended != Some(false) {
            return Err(Error { kind: nori_plugin_sdk::types::ErrorKind::Unauthorized, detail: "no account".into() });
        }
        Ok(provider::StreamSource { url: format!("https://allowed.example/song/{id}"), length: Some(1000), part: Some(100) })
    }

    fn sign_in(&mut self, answer: String) -> Option<provider::SignInResult> {
        (answer == "another account").then_some(provider::SignInResult::SignedIn(answer))
    }

    #[cfg(feature = "library")]
    fn sign_out(&mut self) {
        self.library.user = None;
    }

    fn start_code(&mut self) -> Result<provider::SignInCode, Error> {
        Ok(provider::SignInCode { code: "TEST-1".into(), url: "https://allowed.example/activate/TEST-1".into(), every: 2, lasts: Some(60), state: "poll".into() })
    }

    /// Allowed at once, signed in under the code and the state it was handed back.
    fn check_code(&mut self, code: provider::SignInCode) -> Option<provider::CodeCheck> {
        Some(provider::CodeCheck::Done(provider::SignInResult::SignedIn(format!("{} {}", code.code, code.state))))
    }
}

/// Its account is the same wherever it is signed in.
impl Account for Test {
    fn id(&mut self) -> Option<String> {
        (self.ended == Some(false)).then(|| "ada-account".into())
    }
}

impl Slots for Test {
    /// The song titled "loop" plays a loop with a poster; any other keeps nori's cover.
    fn artwork(&mut self, song: Song) -> Option<Sleeve> {
        (song.title == "loop").then(|| Sleeve::Loop(Motion { video: "https://allowed.example/loop.m3u8".into(), poster: Some("https://allowed.example/first/{size}.jpg".into()) }))
    }

    /// Says what it ran on.
    fn menu(&mut self, action: String, items: Vec<Item>) {
        let titles: Vec<String> = items.into_iter().map(|i| match i {
            Item::Song(s) => s.title,
            Item::Album(a) => a.name,
            Item::Artist(a) => a.name,
            Item::Playlist(p) => p.name,
        }).collect();
        nori_plugin_sdk::notices::show(nori_plugin_sdk::notices::Tone::Info, &action, &titles);
    }

    fn song_info(&mut self, song: Song) -> Vec<InfoLine> {
        vec![InfoLine { words: format!("{} letters", song.title.len()), link: None }]
    }

    /// "fresh" holds an item of each kind and "empty" none; "broken" fails.
    fn shelf(&mut self, id: String) -> Vec<Item> {
        match id.as_str() {
            "fresh" => vec![
                Item::Album(Album { id: "al".into(), name: "Album".into(), artist: String::new(), artist_id: None, cover: None, song_count: 0, duration: 0, year: 0, released: None, kind: None, genre: None, starred: false, external: false }),
                Item::Song(song("one".into())),
                Item::Playlist(Playlist { id: "pl".into(), name: "Playlist".into(), comment: None, owner: None, song_count: None, duration: 0, cover: None, starred: None }),
                Item::Artist(Artist { id: "ar".into(), name: "Artist".into(), cover: None, image_url: None, album_count: None, starred: false, external: false }),
                Item::Song(song("two".into())),
            ],
            "broken" => panic!("told to"),
            _ => Vec::new(),
        }
    }

    /// Two songs named after `query`, once the web or the account's server answers where it names one.
    fn search(&mut self, query: String) -> Vec<Item> {
        match query.as_str() {
            "none" => return Vec::new(),
            "trap" => panic!("told to"),
            "web" => drop(fetch("https://allowed.example/search")),
            // Two in turn, as a plugin that looks up what it found.
            "server" => (0..2).for_each(|_| drop(nori_plugin_sdk::subsonic::call("search3", &[]))),
            _ => {}
        }
        ["b", "a"].map(|n| Item::Song(song(format!("{query} {n}")))).into()
    }

    fn player_status(&mut self) -> Option<String> {
        Some("Testing".into())
    }
}

impl Hooks for Test {
    fn on(&mut self, event: nori_plugin_sdk::hooks::Event) {
        use nori_plugin_sdk::hooks::Event;
        match event {
            Event::Discovered(_) | Event::MediaButton(_) | Event::OutputPicker(_) => lan::on(event),
            _ => hooked::on(event),
        }
    }

    fn served(&mut self, request: nori_plugin_sdk::hooks::ServedRequest) -> Option<nori_plugin_sdk::hooks::ServedResponse> {
        lan::served(request)
    }
}

const MANIFEST: Manifest = Manifest {
    stage: Some(if cfg!(feature = "song") { Slot::Song } else { Slot::Master }),
    net: &["allowed.example", "lan", "server", "*"],
    overrides: &["playback.speed"],
    rows: &[
        Row::level("gain", -1.0, 2.0, 0.1, 0.5),
        #[cfg(feature = "home")]
        Row::choice("home_region", &["here", "away"], 0),
    ],
    menu: &[MenuAction::new("count", Glyph::Info, &[ItemKind::Song])],
    places: if cfg!(feature = "companion") { &[Place::Search] } else { &[Place::Artwork, Place::SongInfo, Place::PlayerStatus, Place::Devices] },
    shelves: if cfg!(feature = "companion") { &["fresh", "empty", "broken"] } else { &[] },
    signin: hooked::SIGNIN,
    permissions: hooked::PERMISSIONS,
    hooks: hooked::HOOKS,
    wake: hooked::WAKE,
    commands: hooked::COMMANDS,
    cache_mb: hooked::CACHE_MB,
    assets: hooked::ASSETS,
    pipes: pipes::PIPES,
    song_link: Some(SongLink { ids: "test-", url: "https://songs.example/{id}" }),
    sign_in_copy: SignInCopy::Copied,
    guest_streams: GuestStreams::GuestLookup,
    ..Manifest::new(if cfg!(feature = "second") { "fm.nori.test.second" } else { "fm.nori.test" })
};

#[cfg(feature = "rows-only")]
nori_plugin_sdk::plugin!(Test, MANIFEST, lifecycle);
#[cfg(not(any(feature = "headphones", feature = "usb", feature = "rows-only", feature = "library", feature = "receiver")))]
nori_plugin_sdk::plugin!(Test, MANIFEST, lifecycle, hooks, sound_stage, provider, slots, preparation, automix, deciders, lyrics, scrobbler, notification, account, listening, playlist_rows, provider_progress, playback_range);
#[cfg(feature = "library")]
const LIBRARY_MANIFEST: Manifest = Manifest { net: &["allowed.example"], ..Manifest::new("fm.nori.test") };
#[cfg(feature = "library")]
nori_plugin_sdk::plugin!(Test, LIBRARY_MANIFEST, provider, library_index);

#[cfg(feature = "receiver")]
nori_plugin_sdk::plugin!(Test, MANIFEST, provider, receiver);

#[cfg(feature = "receiver")]
impl nori_plugin_sdk::Receiver for Test {
    fn receive(&mut self, input: nori_plugin_sdk::receiver::Event, now_us: i64) -> Vec<nori_plugin_sdk::receiver::Action> {
        use nori_plugin_sdk::receiver::{Action, Event};
        match input {
            Event::Text((_, name)) => self.opened = name,
            Event::Wake => return vec![Action::Send((1, format!("{}@{now_us}", self.opened)))],
            // Even a granted import must trap in the isolated receiver.
            Event::Command(_) => nori_plugin_sdk::session::next(),
            _ => {}
        }
        Vec::new()
    }
}
