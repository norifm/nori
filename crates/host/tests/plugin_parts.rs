//! A page a plugin provider reads in many requests, one after another (a long playlist's pages), shows
//! what came while the rest are asked, and its saved copy in the next session.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nori_core::cache_policy::{Page, Read};
use nori_core::client::Client;
use nori_core::library::PageShown;
use nori_core::providers::flow::{SignInEvent, SignInWhy};
use nori_core::settings::{SavedServer, ServerKind};
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, Exchange, Network, Transport, TransportError, TransportResponse};
use nori_core::Core;
use nori_plugins::testing::{fixture, Quiet, FIXTURE};
use nori_plugins::Plugins;

/// Connections that hold each request until the test lets it go.
struct Held {
    asked: Mutex<Sender<String>>,
    go: Mutex<Receiver<()>>,
}

#[async_trait::async_trait]
impl Transport for Held {
    async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
        // The fixture's lifecycle fetches this before serving playlist pages.
        if url != "https://allowed.example/a" {
            self.asked.lock().unwrap().send(url).unwrap();
            let _ = self.go.lock().unwrap().recv();
        }
        Ok(TransportResponse { status: 200, body: Vec::new(), headers: Vec::new() })
    }

    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(e.url, e.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}

/// The songs of each playlist's or artist's page shown, and whether more were on their way.
struct Shown(Mutex<Sender<(Vec<String>, bool)>>);

impl PageShown for Shown {
    fn show(&self, page: Page) {
        let (songs, filling) = match page {
            Page::PlaylistPage { v } => (v.songs, v.filling),
            Page::ArtistPage { v } => (v.songs, v.filling),
            _ => return,
        };
        self.0.lock().unwrap().send((songs.into_iter().map(|s| s.title).collect(), filling)).unwrap();
    }
}

/// A client of profile `name` played from the fixture plugin, its database in `dir`, over connections the
/// test lets go one by one: the URLs asked, and where to let each go.
fn open(dir: &nori_testdir::TempDir, name: &str) -> (Arc<Client>, Receiver<String>, Sender<()>) {
    let (client, _, requests, go) = open_with(dir, name);
    (client, requests, go)
}

/// [`open`], with the plugins it plays from.
fn open_with(dir: &nori_testdir::TempDir, name: &str) -> (Arc<Client>, Arc<Plugins>, Receiver<String>, Sender<()>) {
    let settings = Settings::new();
    let path = nori_host::db_path(dir.path());
    settings.open(&path).unwrap();
    let ((asked, requests), (go, held)) = (channel(), channel());
    let net = Arc::new(Held { asked: Mutex::new(asked), go: Mutex::new(held) });
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(Quiet));
    plugins.set_transport(Some(net.clone()));
    plugins.install(&fixture("")).unwrap();
    plugins.turn(FIXTURE.into(), true);
    let kinds = nori_core::providers::Kinds::with_plugins(plugins.clone());
    let profile = SavedServer { id: "p".into(), name: name.into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() };
    let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings))).unwrap();
    core.use_kinds(kinds);
    core.configure_profile(profile).unwrap();
    (Client::new(core, net, Default::default()), plugins, requests, go)
}

const WAIT: Duration = nori_testdir::STUCK;

fn titles(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// A long playlist shows what came before each next page is asked, marked as filling, then whole; a queue
/// started from its first page takes the rest from that read, which is not asked again.
#[test]
fn a_long_playlist_fills_in_and_its_queue_takes_the_rest() {
    let dir = nori_testdir::TempDir::new("plugin-parts");
    let (client, requests, go) = open(&dir, "");
    let (shown, pages) = channel();
    let shown = Arc::new(Shown(Mutex::new(shown)));
    let read = Read::PlaylistById { id: "test-long".into() };
    let reading = {
        let (client, read, shown) = (client.clone(), read.clone(), shown.clone());
        std::thread::spawn(move || block_on(client.read_cached(read, shown)))
    };
    assert_eq!(pages.recv_timeout(WAIT).expect("the first page, shown before the second came"), (titles(&["first"]), true));
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/second");

    let ids = vec![nori_core::ItemKey::own("test-first")];
    let started = client.session().set(ids, Some(0), false, Some(nori_core::PageOrigin::new(nori_core::OriginKind::Playlist, "test-long")));
    assert!(started.follows, "played from the first page");
    let following = {
        let client = client.clone();
        std::thread::spawn(move || block_on(client.queue_follow()))
    };

    go.send(()).unwrap();
    assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first", "second"]), true));
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/third");
    go.send(()).unwrap();
    reading.join().unwrap().unwrap();
    assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first", "second", "third"]), false));
    let followed = following.join().unwrap().expect("the rest joined the queue");
    assert_eq!(followed.edit.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["second", "third"]);
    assert_eq!(client.session().playlist(|p| p.ids().len()), 3);
    assert!(requests.try_recv().is_err(), "the page was not asked again for the queue");

    block_on(client.read_cached(read, shown)).unwrap();
    assert_eq!(pages.try_iter().collect::<Vec<_>>(), [(titles(&["first", "second", "third"]), false)], "kept whole: no part shows over it");
}

/// An artist's page shows its first songs while the rest are asked. A queue started from one of them takes
/// the rest, whichever list the client names it from, and Play waits for them all; nothing is asked twice.
#[test]
fn an_artists_page_fills_in_and_its_queue_takes_the_rest() {
    use nori_core::{ItemKey, OriginKind, PageOrigin};
    for kind in [OriginKind::Artist, OriginKind::ArtistTop] {
        let dir = nori_testdir::TempDir::new("plugin-artist-parts");
        let (client, requests, go) = open(&dir, "");
        let (shown, pages) = channel();
        let shown = Arc::new(Shown(Mutex::new(shown)));
        let reading = {
            let (client, shown) = (client.clone(), shown.clone());
            std::thread::spawn(move || block_on(client.read_artist(None, "test-singer".into(), shown)))
        };
        assert_eq!(pages.recv_timeout(WAIT).expect("the first song, before the rest came"), (titles(&["first"]), true));
        assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/songs");

        // The queue holds a song of its own beside the page's: the rest join by what it was not given, so a
        // song taken out meanwhile stays out.
        let ids = ["test-other", "test-first"].map(ItemKey::own).to_vec();
        assert!(client.session().set(ids, Some(0), false, Some(PageOrigin::new(kind, "test-singer"))).follows);
        let removed = kind == OriginKind::Artist;
        if removed {
            client.session().remove(1, 2);
        } else {
            // The second song was queued by hand before it appeared on the artist's page.
            client.session().take(2, vec![ItemKey::own("test-second")], vec![nori_core::playlist::Hand::Last]);
        }
        let ahead = |f: fn(Arc<Client>) -> Vec<nori_core::Song>| {
            let client = client.clone();
            std::thread::spawn(move || f(client).into_iter().map(|s| s.title).collect::<Vec<_>>())
        };
        let following = ahead(|c| block_on(c.queue_follow()).expect("the rest joined the queue").edit.songs);
        let playing = ahead(|c| block_on(nori_host::Fetch::Artist("test-singer".into(), None).songs(&c)).unwrap());
        go.send(()).unwrap();
        reading.join().unwrap().unwrap();
        assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first", "second", "third"]), false));
        assert_eq!(following.join().unwrap(), if removed { titles(&["second", "third"]) } else { titles(&["third"]) });
        assert_eq!(playing.join().unwrap(), titles(&["first", "second", "third"]));
        let first = client.session().songs(vec![ItemKey::own("test-first")]);
        assert_eq!((client.session().playlist(|p| p.ids().len()), first.first().map(|s| s.duration)), (if removed { 3 } else { 4 }, Some(200)), "its length came with the rest");

        block_on(client.read_artist(None, "test-singer".into(), shown)).unwrap();
        assert_eq!(pages.try_iter().collect::<Vec<_>>(), [(titles(&["first", "second", "third"]), false)], "kept whole: no part shows over it");
        assert!(requests.try_recv().is_err(), "asked once");
    }
}

/// A song picked from an album can also appear on an artist page that's still loading.
#[test]
fn a_late_artist_page_cannot_overwrite_album_details() {
    use futures_util::FutureExt;
    use nori_core::{ItemKey, Keyed, OriginKind, PageOrigin, Song};
    let dir = nori_testdir::TempDir::new("plugin-artist-replaced");
    let (client, requests, go) = open(&dir, "");
    let (shown, pages) = channel();
    let reading = {
        let client = client.clone();
        std::thread::spawn(move || block_on(client.read_artist(None, "test-singer".into(), Arc::new(Shown(Mutex::new(shown))))))
    };
    assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first"]), true));
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/songs");
    let queue = client.session();
    assert!(queue.set(vec![ItemKey::own("test-first")], Some(0), false, Some(PageOrigin::new(OriginKind::Artist, "test-singer"))).follows);
    let mut following = std::pin::pin!(client.queue_follow());
    assert!(following.as_mut().now_or_never().is_none());

    let picked = Song { id: "test-second".into(), title: "second".into(), album: "Album".into(), duration: 215, ..Default::default() };
    queue.register(vec![picked.clone()]);
    queue.set(vec![picked.key()], Some(0), false, Some(PageOrigin::new(OriginKind::Album, "album")));
    go.send(()).unwrap();
    reading.join().unwrap().unwrap();
    assert!(block_on(following).is_none());
    assert_eq!(queue.songs(queue.snapshot().1), [picked]);
}

/// A manual append cannot follow the page. It waits for the full list and reverses that list.
#[test]
fn a_playlist_queued_while_filling_reverses_the_whole_list() {
    use nori_core::browse::PlaylistSongOrder;
    use nori_host::{Fetch, PlaylistAt};
    use std::future::Future;
    use std::task::{Context, Waker};
    let dir = nori_testdir::TempDir::new("plugin-queue-playlist");
    let (client, requests, go) = open(&dir, "");
    let (shown, pages) = channel();
    let reading = {
        let client = client.clone();
        std::thread::spawn(move || block_on(client.read_cached(Read::PlaylistById { id: "test-long".into() }, Arc::new(Shown(Mutex::new(shown))))))
    };
    go.send(()).unwrap();
    assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first"]), true));
    assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(&["first", "second"]), true));
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/second");
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/third");

    let order = PlaylistSongOrder { reversed: true, ..PlaylistSongOrder::OWN };
    let fetch = Fetch::SortedPlaylist("test-long".into(), PlaylistAt::Source { source: None }, order);
    let mut songs = std::pin::pin!(fetch.songs(&client));
    assert!(songs.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    // Release the last page and the two requests for the manual append.
    for _ in 0..3 {
        go.send(()).unwrap();
    }
    reading.join().unwrap().unwrap();
    assert_eq!(block_on(songs).unwrap().into_iter().map(|s| s.title).collect::<Vec<_>>(), ["third", "second", "first"]);
}

/// After a restart the playlist's saved copy shows before anything is asked; the same answer shows
/// nothing more.
#[test]
fn a_long_playlist_shows_its_saved_copy_after_a_restart() {
    let dir = nori_testdir::TempDir::new("plugin-saved");
    let read = Read::PlaylistById { id: "test-long".into() };
    let whole = (titles(&["first", "second", "third"]), false);
    {
        let (client, _requests, go) = open(&dir, "");
        go.send(()).unwrap();
        go.send(()).unwrap();
        let (shown, pages) = channel();
        block_on(client.read_cached(read.clone(), Arc::new(Shown(Mutex::new(shown))))).unwrap();
        assert_eq!(pages.try_iter().last(), Some(whole.clone()));
    }
    let (client, requests, go) = open(&dir, "");
    let (shown, pages) = channel();
    let reading = {
        let (client, read, shown) = (client.clone(), read.clone(), Arc::new(Shown(Mutex::new(shown))));
        std::thread::spawn(move || block_on(client.read_cached(read, shown)))
    };
    assert_eq!(pages.recv_timeout(WAIT).expect("the saved copy, before the source answered"), whole);
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/second", "asked anew");
    go.send(()).unwrap();
    go.send(()).unwrap();
    reading.join().unwrap().unwrap();
    assert!(pages.try_iter().next().is_none(), "the same answer: nothing moves");
}

/// While a long read holds the plugin on the network, whether to offer signing in again (asked as a
/// profile opens, on the UI thread) answers at once, as the plugin said with its rules.
#[test]
fn the_offer_to_sign_in_again_never_waits_behind_a_read() {
    let dir = nori_testdir::TempDir::new("plugin-reminds");
    let (client, requests, go) = open(&dir, "ended");
    let (shown, _pages) = channel();
    let reading = {
        let (client, shown) = (client.clone(), Arc::new(Shown(Mutex::new(shown))));
        std::thread::spawn(move || block_on(client.read_cached(Read::PlaylistById { id: "test-long".into() }, shown)))
    };
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/second");
    let (said, due) = channel();
    let asking = client.clone();
    std::thread::spawn(move || said.send(asking.sign_in_due(None)).unwrap());
    assert_eq!(due.recv_timeout(WAIT).expect("answered while the read is held"), Some(SignInEvent::Offer { why: SignInWhy::Ended }));
    go.send(()).unwrap();
    go.send(()).unwrap();
    reading.join().unwrap().unwrap();
}

/// A song's address asked while a long playlist is read is said before the playlist's next page is asked;
/// the read then goes on from there, asking nothing again and showing no part twice.
#[test]
fn a_song_goes_before_the_rest_of_a_long_playlist() {
    let dir = nori_testdir::TempDir::new("plugin-song-first");
    let (client, plugins, requests, go) = open_with(&dir, "");
    let (shown, pages) = channel();
    let reading = {
        let (client, shown) = (client.clone(), Arc::new(Shown(Mutex::new(shown))));
        std::thread::spawn(move || block_on(client.read_cached(Read::PlaylistById { id: "test-long".into() }, shown)))
    };
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "https://allowed.example/second");

    let worker = plugins.worker(FIXTURE).unwrap();
    let resolver = client.stream_resolver().unwrap();
    let (said, address) = channel();
    std::thread::spawn(move || said.send(resolver.resolve("plugin-song:p|0/one")));
    // Asked while the second page is on its way.
    let asked = Instant::now();
    while !worker.song_waits() {
        assert!(asked.elapsed() < WAIT, "the song waits its turn behind the playlist");
        std::thread::yield_now();
    }
    go.send(()).unwrap();
    // The third page is let go only after it: a song that waited for the whole playlist would never come.
    let source = address.recv_timeout(WAIT);
    // Each part is seen before the next comes, or the whole page would take the last one's place.
    for part in [&["first"][..], &["first", "second"]] {
        assert_eq!(pages.recv_timeout(WAIT).unwrap(), (titles(part), true));
    }
    go.send(()).unwrap();
    assert_eq!(source.expect("while the third page is not here yet").unwrap().unwrap(), "https://allowed.example/song/one");
    reading.join().unwrap().unwrap();
    assert_eq!(requests.try_iter().collect::<Vec<_>>(), ["https://allowed.example/third"], "the second page is not asked again");
    assert_eq!(pages.try_iter().collect::<Vec<_>>(), [(titles(&["first", "second", "third"]), false)]);
}
