//! Local API for desktop integrations. See docs/developers/local-api.md.
use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;
use std::io::{self, BufRead, BufReader, Read as _, Write};
use std::os::unix::{
    fs::{symlink, DirBuilderExt, PermissionsExt},
    net::{UnixListener, UnixStream},
};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use nori_core::browse::{AlbumSort, HistoryAfter, LibraryItem, StatsPeriod, StatsSource};
use nori_core::cache_policy::{Page, Read};
use nori_core::sources::{playlist_at, PlaylistChange, PlaylistChanged};
use nori_core::{Album, Artist, Keyed, Playlist, Song};
use nori_host::{session::Handle, Fetch};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::session::{Msg, Tx};
use crate::words;

#[derive(Default)]
struct Subscriptions {
    clients: Mutex<HashMap<std::thread::ThreadId, (Watch, std::sync::mpsc::SyncSender<()>)>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    Outputs,
    Player,
}

pub struct Bridge {
    subscriptions: Arc<Subscriptions>,
    path: PathBuf,
    closed: Arc<AtomicBool>,
}

impl Bridge {
    pub fn picking(&self) -> bool {
        self.subscriptions
            .clients
            .lock()
            .values()
            .any(|(w, _)| *w == Watch::Outputs)
    }

    pub fn changed(&self, what: Watch) {
        for (watch, tx) in self.subscriptions.clients.lock().values() {
            if *watch == what {
                let _ = tx.try_send(());
            }
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.subscriptions.clients.lock().clear();
        let _ = UnixStream::connect(&self.path);
        let active = self.path.with_file_name("active");
        if std::fs::read_link(&active).as_ref().ok() == Some(&self.path) {
            let _ = std::fs::remove_file(active);
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn start(h: Handle, plugins: Arc<nori_plugins::Plugins>, tx: Tx, id: u64) -> Option<Bridge> {
    if h.core.session.settings.with_prefs(|p| p.local_api) != Some(true) {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".nori-api");
    let server = Server {
        h,
        plugins,
        tx,
        id,
        items: Mutex::default(),
        subscriptions: Arc::default(),
        keys: RandomState::new(),
        dir,
    };
    match server.listen() {
        Ok(b) => Some(b),
        Err(e) => {
            eprintln!("Local API: {e}");
            None
        }
    }
}

struct Server {
    subscriptions: Arc<Subscriptions>,
    h: Handle,
    plugins: Arc<nori_plugins::Plugins>,
    tx: Tx,
    id: u64,
    dir: PathBuf,
    keys: RandomState,
    items: Mutex<Selections>,
}

// Keep the previous batch so a rollover cannot invalidate the first rows of a response.
#[derive(Default)]
struct Selections {
    current: HashMap<String, Item>,
    previous: HashMap<String, Item>,
}

#[derive(Clone)]
enum Item {
    Song(Box<Song>),
    Album(String, Option<String>),
    Artist(String, Option<String>),
    Playlist(Box<Playlist>),
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Now,
    Quick,
    History {
        after: Option<(i64, i64)>,
    },
    Week,
    Playlists,
    Queue {
        start: Option<usize>,
    },
    Devices,
    Search {
        query: String,
    },
    Control {
        action: Control,
    },
    Play {
        id: String,
        mode: Mode,
    },
    Favorite {
        id: String,
        on: bool,
    },
    Add {
        id: String,
        playlist: String,
    },
    Output {
        id: String,
    },
    Edit {
        revision: String,
        index: usize,
        action: Edit,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Control {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Play,
    Next,
    Enqueue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Edit {
    Jump,
    Remove,
    Up,
    Down,
}

type Answer = Result<Value, &'static str>;
const STALE: &str = "The selection changed. Refresh and try again.";
const READ: &str = "Could not read the library. Check the connection in nori.";

impl Server {
    fn listen(self) -> io::Result<Bridge> {
        let dir = &self.dir;
        if !dir.exists() {
            std::fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Expected a private directory at ~/.nori-api",
            ));
        }
        let path = dir.join(format!("{}-{}.sock", std::process::id(), self.id));
        let listener = UnixListener::bind(&path)?;
        let link = path.with_extension("link");
        symlink(&path, &link)?;
        std::fs::rename(link, dir.join("active"))?;
        let closed = Arc::new(AtomicBool::new(false));
        let bridge = Bridge {
            subscriptions: self.subscriptions.clone(),
            path,
            closed: closed.clone(),
        };
        let server = Arc::new(self);
        std::thread::Builder::new()
            .name("nori-api".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    if closed.load(Ordering::Acquire) {
                        break;
                    }
                    if Arc::strong_count(&server) > 8 {
                        continue;
                    }
                    let s = server.clone();
                    let closed = closed.clone();
                    nori_host::spawn("nori-request", move || {
                        let _ = s.respond(stream, &closed);
                    });
                }
            })?;
        Ok(bridge)
    }

    fn respond(&self, mut stream: UnixStream, closed: &AtomicBool) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut bytes = Vec::new();
        BufReader::new((&stream).take(16_385)).read_until(b'\n', &mut bytes)?;
        if bytes == b"watch-outputs\n" {
            return self.watch(stream, closed, Watch::Outputs);
        }
        if bytes == b"watch-player\n" {
            return self.watch(stream, closed, Watch::Player);
        }
        if closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let result = match serde_json::from_slice(&bytes) {
            Ok(request) if bytes.len() <= 16_384 => self.run(request),
            _ => Err("Invalid nori request."),
        };
        let reply = match result {
            Ok(data) => json!({"data":data}),
            Err(error) => json!({"error":error}),
        };
        stream.write_all(reply.to_string().as_bytes())
    }

    // Closing a card or command releases its subscription, including device discovery.
    fn watch(&self, mut stream: UnixStream, closed: &AtomicBool, what: Watch) -> io::Result<()> {
        stream.set_read_timeout(None)?;
        let mut writer = stream.try_clone()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let id = std::thread::current().id();
        {
            let mut clients = self.subscriptions.clients.lock();
            if closed.load(Ordering::Acquire) {
                return Ok(());
            }
            clients.insert(id, (what, tx));
        }
        if what == Watch::Outputs {
            self.send(Msg::OutputPicker);
        }
        std::thread::scope(|scope| {
            if std::thread::Builder::new()
                .name("nori-notify".into())
                .spawn_scoped(scope, move || {
                    for () in rx {
                        if writer.write_all(b"changed\n").is_err() {
                            break;
                        }
                    }
                    let _ = writer.shutdown(std::net::Shutdown::Both);
                })
                .is_ok()
            {
                let _ = stream.read(&mut [0u8]);
            }
            self.subscriptions.clients.lock().remove(&id);
            if what == Watch::Outputs {
                self.send(Msg::OutputPicker);
            }
        });
        Ok(())
    }

    fn remember(&self, key: impl std::hash::Hash, item: Item) -> String {
        let id = format!("{:016x}", self.keys.hash_one(key));
        let mut items = self.items.lock();
        if items.current.len() >= 2048 {
            items.previous = std::mem::take(&mut items.current);
        }
        items.current.insert(id.clone(), item);
        id
    }

    fn song(&self, s: &Song) -> Value {
        let id = self.remember(("song", &s.source, &s.id), Item::Song(Box::new(s.clone())));
        json!({"id":id,"kind":"song","title":s.title,"artist":s.artist,"album":s.album,
            "duration":s.duration,"favorite":self.h.song_starred(&s.key(),s.starred)})
    }

    fn playlist_pinned(&self, p: &Playlist) -> bool {
        self.h.core.playlist_pinned(p.id.clone(), playlist_at(p))
            || self.h.core.library_pinned(LibraryItem::Playlist {
                playlist: p.clone(),
            })
    }

    fn playlist(&self, p: &Playlist) -> Value {
        let id = self.remember(
            ("playlist", &p.source, &p.id, p.mixed),
            Item::Playlist(Box::new(p.clone())),
        );
        let pinned = self.playlist_pinned(p);
        json!({"pinned":pinned,"id":id,"kind":"playlist","title":p.name,"count":p.song_count})
    }

    fn album(&self, a: &Album) -> Value {
        let id = self.remember(
            ("album", &a.source, &a.id),
            Item::Album(a.id.clone(), a.source.clone()),
        );
        let pinned = self
            .h
            .core
            .library_pinned(LibraryItem::Album { album: a.clone() });
        json!({"id":id,"kind":"album","title":a.name,"artist":a.artist,"count":a.song_count,"pinned":pinned})
    }

    fn artist(&self, a: &Artist) -> Value {
        let id = self.remember(
            ("artist", &a.source, &a.id),
            Item::Artist(a.id.clone(), a.source.clone()),
        );
        let pinned = self
            .h
            .core
            .library_pinned(LibraryItem::Artist { artist: a.clone() });
        json!({"id":id,"kind":"artist","title":a.name,"pinned":pinned})
    }

    fn item(&self, id: &str) -> Result<Item, &'static str> {
        let items = self.items.lock();
        items
            .current
            .get(id)
            .or_else(|| items.previous.get(id))
            .cloned()
            .ok_or(STALE)
    }

    fn track(&self, id: &str) -> Result<Song, &'static str> {
        match self.item(id)? {
            Item::Song(s) => Ok(*s),
            _ => Err(STALE),
        }
    }

    fn page(&self, read: Read) -> Result<Page, &'static str> {
        let mut page = None;
        let _ = nori_host::session::read_pages_in(&self.h.client, None, read, |p| page = Some(p));
        page.ok_or(READ)
    }

    fn search(&self, query: String) -> Answer {
        if query.trim().is_empty() {
            return Ok(json!([]));
        }
        let found = match self.page(Read::Search {
            query: query.clone(),
            songs: 40,
            albums: 12,
            artists: 8,
        }) {
            Ok(Page::Found { v }) => v,
            _ => self.h.core.local_search(query, 40).map_err(|_| READ)?,
        };
        let mut rows: Vec<_> = found.songs.iter().map(|s| self.song(s)).collect();
        rows.extend(found.albums.iter().map(|a| self.album(a)));
        rows.extend(found.artists.iter().map(|a| self.artist(a)));
        rows.extend(found.playlists.iter().map(|p| self.playlist(p)));
        sort_pins(&mut rows);
        Ok(Value::Array(rows))
    }

    fn play(&self, id: String, mode: Mode) -> Answer {
        let h = &self.h;
        let fetch = match self.item(&id)? {
            Item::Song(s) => {
                match mode {
                    Mode::Play => h.play(vec![*s], 0, false, None),
                    _ => h.enqueue(vec![*s], matches!(mode, Mode::Next)),
                }
                return Ok(json!(true));
            }
            Item::Artist(id, source) => Fetch::Artist(id, source),
            Item::Album(id, source) => Fetch::Album(id, source),
            Item::Playlist(p) => Fetch::Playlist(p.id.clone(), playlist_at(&p)),
        };
        match mode {
            Mode::Play => h.play_later(fetch, false),
            _ => h.enqueue_later(fetch, matches!(mode, Mode::Next)),
        }
        Ok(json!(true))
    }

    fn week(&self) -> Answer {
        let stats = self
            .h
            .core
            .stats_page(StatsPeriod::Week, StatsSource::Device, 0)
            .map_err(|_| READ)?
            .stats;
        Ok(json!({"ms":stats.listened_ms,"plays":stats.plays}))
    }

    fn history(&self, after: Option<(i64, i64)>) -> Answer {
        let page = self
            .h
            .core
            .history_page(after.map(|(started_ms, row)| HistoryAfter { started_ms, row }))
            .map_err(|_| READ)?;
        let rows: Vec<_> = page.entries.iter().map(|e| self.song(&e.song)).collect();
        Ok(json!({"rows":rows,"next":page.next.map(|at| (at.started_ms,at.row))}))
    }

    fn playlists(&self) -> Answer {
        let Page::Playlists { v } = self.page(Read::PlaylistList)? else {
            return Err(READ);
        };
        Ok(Value::Array(
            v.iter()
                .filter(|p| {
                    self.h.client.playlist_editable_in(
                        p,
                        &self.h.core.user_of(&p.source).unwrap_or_default(),
                    )
                })
                .map(|p| self.playlist(p))
                .collect(),
        ))
    }

    fn quick(&self) -> Answer {
        let core = &self.h.core;
        let (lists, stars) = core.session.settings.prefs(|p| {
            (
                !p.pinned_playlists.is_empty() || !p.library_pinned_playlists.is_empty(),
                !p.library_pinned_albums.is_empty() || !p.library_pinned_artists.is_empty(),
            )
        });
        let mut rows = Vec::new();
        if lists {
            if let Ok(Page::Playlists { v }) = self.page(Read::PlaylistList) {
                rows.extend(
                    v.iter()
                        .filter(|p| p.song_count != Some(0) && self.playlist_pinned(p))
                        .map(|p| self.playlist(p)),
                );
            }
        }
        if stars {
            if let Ok(Page::StarredPage { v }) = self.page(Read::StarredItems) {
                for album in v.albums {
                    if core.library_pinned(LibraryItem::Album {
                        album: album.clone(),
                    }) {
                        rows.push(self.album(&album));
                    }
                }
                for artist in v.artists {
                    if core.library_pinned(LibraryItem::Artist {
                        artist: artist.clone(),
                    }) {
                        rows.push(self.artist(&artist));
                    }
                }
            }
        }
        const PICKS: usize = 9;
        sort_pins(&mut rows);
        rows.truncate(PICKS);
        if rows.len() < PICKS {
            // A pinned album may also appear in Recent. Read a full page so it
            // only takes one slot, keeping the server's most recent order.
            match self.page(Read::AlbumList {
                kind: AlbumSort::Recent,
                size: PICKS as i32,
                offset: 0,
                genre: None,
            }) {
                Ok(Page::Albums { v }) => {
                    for album in v {
                        let row = self.album(&album);
                        if !rows.iter().any(|r| r["id"] == row["id"]) {
                            rows.push(row);
                        }
                        if rows.len() == PICKS {
                            break;
                        }
                    }
                }
                _ if rows.is_empty() => return Err(READ),
                _ => {}
            }
        }
        Ok(Value::Array(rows))
    }

    fn devices(&self) -> Vec<Value> {
        if self.h.now().jam {
            return Vec::new();
        }
        let remote = self.h.remote();
        let active = remote.as_ref().and_then(|r| r.active()).map(|m| m.id);
        let cast = self.plugins.cast();
        let mut rows =
            vec![json!({"id":"","title":"This Mac","active":active.is_none() && cast.is_none()})];
        for t in self.plugins.cast_targets() {
            rows.push(json!({"id":words::target_id(&t),"title":t.name,"active":cast.as_ref().is_some_and(|c|c.plugin==t.plugin && c.device==t.name)}));
        }
        if let Some(r) = remote {
            let devices = r.devices();
            let names =
                nori_core::remote::device_names(devices.clone(), r.me(), words::kind_words());
            for (d, name) in devices.into_iter().zip(names) {
                rows.push(json!({"id":d.id,"title":name,"active":active.as_ref()==Some(&d.id),"song":d.now.map(|s|s.title)}));
            }
            for o in r.outputs() {
                rows.push(json!({"id":words::reached_id(&o),"title":o.output.name,"via":o.via,"active":false}));
            }
        }
        rows
    }

    fn send(&self, msg: Msg) {
        self.tx.send(Msg::From(self.id, Box::new(msg)));
    }

    fn queue(&self, start: Option<usize>, edit: Option<(String, usize, Edit)>) -> Answer {
        let q = self.h.queue_shown(None);
        let device = self.h.elsewhere().map(|e| e.mirror.id);
        let revision = format!(
            "{:x}",
            self.keys.hash_one((device, q.view.rev, q.jam, q.rows.now))
        );
        if let Some((held, index, action)) = edit {
            if held != revision || index >= q.songs.len() {
                return Err(STALE);
            }
            match action {
                Edit::Jump => self.h.jump(index),
                Edit::Remove => self.h.remove(index),
                Edit::Up | Edit::Down if q.rows.reorderable => {
                    let to =
                        neighbor(&q.rows.order, index, matches!(action, Edit::Up)).ok_or(STALE)?;
                    self.h.move_song(index, to);
                }
                _ => return Err(STALE),
            }
            return Ok(json!(true));
        }
        let start = start
            .filter(|&s| s < q.rows.order.len())
            .unwrap_or(q.rows.now.max(0) as usize);
        let count = 200;
        let rows: Vec<_> = q
            .rows
            .order
            .iter()
            .skip(start)
            .take(count)
            .filter_map(|&index| {
                let song = q.songs.get(index as usize)?;
                Some(json!({"index":index,"song":self.song(song),"current":q.heard()==Some(index)}))
            })
            .collect();
        Ok(
            json!({"start":start,"revision":revision,"rows":rows,"reorder":q.rows.reorderable,"total":q.view.len,
          "previous":(start>0).then(||start.saturating_sub(count)), "next":(start+count<q.rows.order.len()).then_some(start+count)}),
        )
    }

    fn run(&self, request: Request) -> Answer {
        let h = &self.h;
        match request {
            Request::Now => {
                let n = h.now();
                return Ok(
                    json!({"song":n.song.as_ref().map(|s|self.song(s)),"playing":n.playing,
                    "buffering":n.buffering,"device":n.device,"position":n.position_now().max(0)}),
                );
            }
            Request::Control { action } => match action {
                Control::Toggle => h.toggle(),
                Control::Play => h.resume(),
                Control::Pause => h.halt(),
                Control::Previous => h.previous(),
                Control::Next => h.next(),
            },
            Request::Week => return self.week(),
            Request::Quick => return self.quick(),
            Request::History { after } => return self.history(after),
            Request::Playlists => return self.playlists(),
            Request::Queue { start } => return self.queue(start, None),
            Request::Edit {
                revision,
                index,
                action,
            } => return self.queue(None, Some((revision, index, action))),
            Request::Devices => return Ok(Value::Array(self.devices())),
            Request::Output { id } => {
                if !self.devices().iter().any(|d| d["id"] == id) {
                    return Err(STALE);
                }
                self.send(Msg::PickOutput(id));
            }
            Request::Search { query } => return self.search(query),
            Request::Play { id, mode } => return self.play(id, mode),
            Request::Favorite { id, on } => {
                h.star_song(self.track(&id)?.key(), on, h.playback().mirrored())
            }
            Request::Add { id, playlist } => {
                let Item::Playlist(p) = self.item(&playlist)? else {
                    return Err(STALE);
                };
                let change = PlaylistChange::Add {
                    songs: vec![self.track(&id)?],
                };
                let result = h
                    .playlist_change(*p.clone(), change)
                    .map_err(|_| "Could not save this playlist.")?;
                if matches!(result, PlaylistChanged::Refused { .. }) {
                    return Err("This playlist cannot accept that song.");
                }
                self.send(Msg::Playlist {
                    text: words::added_to_playlist(&p.name),
                    change: crate::session::PlaylistChange::Changed(
                        nori_host::pages::PageAsk::Playlist(p.id.clone(), playlist_at(&p)),
                    ),
                });
            }
        }
        Ok(json!(true))
    }
}

// Use the same natural title order for all kinds. A stable sort preserves
// the provider's ranking for the other search results.
fn sort_pins(rows: &mut [Value]) {
    rows.sort_by(|a, b| match (a["pinned"] == true, b["pinned"] == true) {
        (true, true) => nori_core::db::natural_cmp(
            a["title"].as_str().unwrap_or_default(),
            b["title"].as_str().unwrap_or_default(),
        ),
        (a, b) => b.cmp(&a),
    });
}

fn neighbor(order: &[u32], index: usize, up: bool) -> Option<usize> {
    let at = order.iter().position(|&i| i as usize == index)?;
    order
        .get(if up { at.checked_sub(1)? } else { at + 1 })
        .map(|&i| i as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn socket_edits_only_the_queue_it_showed() {
        use nori_host::desktop::{DesktopOpen, Output, Root};
        let temp = nori_testdir::TempDir::new("rc");
        let root = Root::new(temp.path());
        let mut prefs = root.open_settings().unwrap();
        let profile = nori_core::settings::SavedServer {
            id: "test".into(),
            url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        prefs.active_server_id = profile.id.clone();
        prefs.servers = vec![profile.clone()];
        prefs.remote_control = false;
        root.app.settings.put(prefs);
        let host = nori_host::desktop::open(DesktopOpen {
            root: &root,
            profile,
            output: Output::Silent,
            volume: 0.0,
            covers: None,
            offline: true,
            mpris: None,
            kind: nori_core::remote::wire::DeviceKind::Desktop,
            out: Arc::new(|_| {}),
        })
        .unwrap();
        let song = |id: &str| Song {
            id: id.into(),
            title: id.into(),
            ..Default::default()
        };
        host.enqueue(vec![song("a"), song("b"), song("a")], false);
        let dir = temp.join("rc");
        let (tx, rx) = Tx::new(slint::Weak::default());
        let server = Server {
            h: host.clone(),
            plugins: root.plugins().host.clone(),
            tx,
            id: 1,
            dir: dir.clone(),
            keys: RandomState::new(),
            items: Mutex::default(),
            subscriptions: Arc::default(),
        };
        let bridge = server.listen().unwrap();
        let ask = |request: Value| {
            let mut socket = UnixStream::connect(dir.join("active")).unwrap();
            socket.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
            socket.write_all(request.to_string().as_bytes()).unwrap();
            socket.shutdown(std::net::Shutdown::Write).unwrap();
            serde_json::from_reader::<_, Value>(socket).unwrap()
        };
        assert_eq!(
            ask(json!({"op":"week"})),
            json!({"data":{"ms":0,"plays":0}})
        );
        let queue = ask(json!({"op":"queue"}));
        let edit =
            json!({"op":"edit","action":"remove","index":2,"revision":queue["data"]["revision"]});
        assert_eq!(ask(edit.clone())["data"], true);
        assert_eq!(ask(edit)["error"], STALE);
        let left = host.queue_shown(None);
        assert_eq!(
            left.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        let mut picker = UnixStream::connect(dir.join("active")).unwrap();
        picker.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        picker.write_all(b"watch-outputs\n").unwrap();
        rx.recv_timeout(nori_testdir::STUCK).unwrap();
        assert!(bridge.picking());
        bridge.changed(Watch::Outputs);
        let mut event = [0; 8];
        picker.read_exact(&mut event).unwrap();
        assert_eq!(&event, b"changed\n");
        drop(picker);
        rx.recv_timeout(nori_testdir::STUCK).unwrap();
        assert!(!bridge.picking());
        drop(bridge);
        assert!(!dir.join("active").is_symlink());
        assert!(UnixStream::connect(dir.join("active")).is_err());
    }

    #[test]
    fn pins_share_one_title_order_before_ranked_results() {
        let mut rows = [
            json!({"title":"Z","pinned":false}),
            json!({"title":"Mix 10","kind":"playlist","pinned":true}),
            json!({"title":"A","pinned":false}),
            json!({"title":"Mix 2","kind":"album","pinned":true}),
            json!({"title":"Blue","kind":"artist","pinned":true}),
        ];
        sort_pins(&mut rows);
        assert_eq!(
            rows.map(|v| v["title"].as_str().unwrap().to_owned()),
            ["Blue", "Mix 2", "Mix 10", "Z", "A"]
        );
    }

    #[test]
    fn moves_follow_play_order() {
        let order = [4, 2, 1, 3, 0];
        assert_eq!(neighbor(&order, 1, true), Some(2));
        assert_eq!(neighbor(&order, 1, false), Some(3));
        assert_eq!(neighbor(&order, 4, true), None);
        assert_eq!(neighbor(&order, 0, false), None);
        assert_eq!(neighbor(&order, 8, false), None);
    }
}
