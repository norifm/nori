//! Screens drawn into a TestBackend with keys and clicks dispatched. `NORI_TUI_DUMP=<dir>` writes the
//! drawn screens as text.

use nori_words::tr;
use nori_core::ItemKey;
use std::time::{Duration, Instant};

use nori_core::providers::flow::SignInWhy;
use nori_core::providers::LibraryWait;
use nori_core::settings::StoredPrefs;
use nori_core::{Album, Artist, Song};
use nori_engine::State;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::{App, Button, Cmd, Focus, Hit, Item, ListRef, LoginLine, Overlay, Panel, Shelf, SyncCmd, Target, View};
use crate::backend::{block_on, Data, Msg, Req};
use crate::settings_view::{groups, Facts, Line, Row, SettingsView, Switch};

/// An app over settings holding `prefs`, as the terminal opens them.
fn app_over(prefs: StoredPrefs) -> App {
    let settings = nori_core::settings_store::Settings::new();
    settings.open("").unwrap();
    settings.put(prefs);
    App::new(std::sync::Arc::new(nori_core::queue::Session::new(settings)))
}

/// An app with a profile's core open, which answers its seals.
fn app() -> App {
    let mut a = App::new(Default::default());
    let core = nori_core::Core::new(String::new(), "t".into(), a.shared.clone()).unwrap();
    core.configure(nori_core::ServerConfig { url: "http://music.example".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
    a.seals = crate::app::Seals(Some(core));
    a
}

/// A profile on the server at `host` saved and in use.
fn in_use(a: &mut App, host: &str) {
    a.prefs.servers = vec![nori_core::settings::SavedServer { id: "in-use".into(), url: format!("http://{host}"), ..Default::default() }];
    a.prefs.active_server_id = "in-use".into();
}

/// A server that answers every request with this.
struct Answers(&'static str);

const AGREED: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#;

#[async_trait::async_trait]
impl nori_core::transport::Transport for Answers {
    async fn get(&self, _: String, _: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        Ok(nori_core::transport::TransportResponse { status: 200, body: self.0.as_bytes().to_vec(), headers: Vec::new() })
    }
    async fn send(&self, request: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        self.get(request.url, request.timeout_ms).await
    }
    fn address_changed(&self) {}
    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Unmetered
    }
}

/// The client of the app's core, over a server answering `answer`.
fn client(a: &App, answer: &'static str) -> std::sync::Arc<nori_core::client::Client> {
    nori_core::client::Client::new(a.seals.0.clone().expect("a profile open"), std::sync::Arc::new(Answers(answer)), Default::default())
}

struct Unshown;

impl nori_core::library::StarsShown for Unshown {
    fn moved(&self) {}
}

/// Stars or unstars `key` in the app's core, as the session does for a press here or on another device,
/// and tells the app the marks moved.
fn star(a: &mut App, kind: nori_core::client::Starrable, key: ItemKey, on: bool) {
    let client = client(a, AGREED);
    block_on(client.star_in(key.source, kind, key.id, on, std::sync::Arc::new(Unshown))).unwrap();
    a.handle(Msg::Starred);
}

/// Runs the star the app asked for last.
fn star_asked(a: &mut App) {
    let Some(Cmd::Star(kind, key, on)) = a.cmds.last().cloned() else { panic!("no star asked: {:?}", a.cmds.last()) };
    star(a, kind, key, on);
}

#[test]
fn a_providers_radio_uses_the_playing_song() {
    let mut a = app();
    a.rules = nori_core::browse::ProfileRules { radio: true, account: false, ..Default::default() };
    a.song = Some(Song { id: "yt-song".into(), title: "Song".into(), ..Default::default() });
    let screen = draw(&mut a, 120, 36);
    assert!(!screen.contains("Instant mix"), "no words beside the player's buttons:\n{screen}");
    key(&mut a, KeyCode::Char('t'));
    assert!(matches!(a.cmds.last(), Some(Cmd::PlayFetch(crate::backend::Fetch::Radio(id, _), false)) if id == "yt-song"));
}

pub(crate) fn draw(a: &mut App, w: u16, h: u16) -> String {
    draw_with(a, w, h, None)
}

/// The instant every test draws and clicks at, so a draw shows the place the test set.
pub(crate) fn moment() -> Instant {
    thread_local! {
        static AT: Instant = Instant::now();
    }
    AT.with(|at| *at)
}

fn draw_with(a: &mut App, w: u16, h: u16, art: Option<&mut crate::art::Art>) -> String {
    draw_at(a, w, h, art, moment())
}

fn draw_at(a: &mut App, w: u16, h: u16, art: Option<&mut crate::art::Art>, now: Instant) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::ui::draw(f, a, art, now)).unwrap();
    a.drew(now);
    let buf = t.backend().buffer();
    LAST.with(|l| *l.borrow_mut() = Some(buf.clone()));
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let symbol = buf[(x, y)].symbol();
            out.push_str(symbol);
            // A wide character covers the next cell as well.
            x += if unicode_width::UnicodeWidthStr::width(symbol) == 2 { 2 } else { 1 };
        }
        out.push('\n');
    }
    out
}

thread_local! {
    /// The last screen drawn, with its colors, for the HTML dump.
    static LAST: std::cell::RefCell<Option<ratatui::buffer::Buffer>> = const { std::cell::RefCell::new(None) };
}

/// Writes a drawn screen to $NORI_TUI_DUMP, if set: as text, and as an HTML page with its colors.
pub(crate) fn dump(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("NORI_TUI_DUMP") {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}.txt")), text);
        if let Some(buf) = LAST.with(|l| l.borrow().clone()) {
            let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}.html")), html(&buf));
        }
    }
}

/// A screen as a page of colored cells, to look at in a browser.
fn html(buf: &ratatui::buffer::Buffer) -> String {
    use ratatui::style::{Color, Modifier};
    let hex = |c: Color, default: &str| match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Indexed(i) => format!("var(--c{i})"),
        _ => default.to_string(),
    };
    let mut out = String::from("<!doctype html><meta charset=utf-8><body style='margin:0;background:#000'><pre style='margin:0;font:14px/17px Menlo,monospace'>");
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let c = &buf[(x, y)];
            let wide = unicode_width::UnicodeWidthStr::width(c.symbol()) == 2;
            let (mut fg, mut bg) = (hex(c.fg, "#ccc"), hex(c.bg, "#000"));
            if c.modifier.contains(Modifier::REVERSED) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let style = format!("color:{fg};background:{bg}{}{}{}", if c.modifier.contains(Modifier::BOLD) { ";font-weight:700" } else { "" }, if c.modifier.contains(Modifier::UNDERLINED) { ";text-decoration:underline" } else { "" }, if c.modifier.contains(Modifier::DIM) { ";opacity:.6" } else { "" });
            let sym = c.symbol().replace('&', "&amp;").replace('<', "&lt;");
            let sym = if sym.starts_with('\x1b') { " ".to_string() } else { sym };
            out.push_str(&format!("<span style='{style}'>{sym}</span>"));
            x += if wide { 2 } else { 1 };
        }
        out.push('\n');
    }
    out.push_str("</pre>");
    out
}

pub(crate) fn key(a: &mut App, code: KeyCode) {
    a.handle(Msg::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn chars(a: &mut App, s: &str) {
    for c in s.chars() {
        key(a, KeyCode::Char(c));
    }
}

#[test]
fn downloads_open_saved_album_tracks() {
    let mut a = app();
    a.view = View::Downloads;
    a.focus = Focus::Main;
    let tracks = ["Saved one", "Saved two"].map(|title| Song {
        id: title.into(), title: title.into(), album_id: Some("saved-album".into()),
        album: "Saved album".into(), ..Default::default()
    }).to_vec();
    let stored = nori_core::library::downloaded_library(tracks.clone());
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::new(crate::backend::Downloads { stored, ..Default::default() })))));
    let screen = draw(&mut a, 120, 30);
    assert!(screen.contains("Saved album") && !screen.contains("Saved one"), "{screen}");
    a.downloads_sel.at = a.downloads.ready().unwrap().rows().iter().position(|r| matches!(r, crate::app::DownloadRow::Album(_))).unwrap();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::DownloadedAlbum("saved-album".into(), None))));
    let detail = nori_core::library::downloaded_album(tracks.clone()).unwrap();
    a.handle(Msg::Data(Req::DownloadedAlbum("saved-album".into(), None), Ok(Data::Album(Box::new(detail)))));
    let screen = draw(&mut a, 120, 30);
    assert!(screen.contains("Saved one") && screen.contains("Saved two"), "{screen}");
    key(&mut a, KeyCode::Enter);
    let from = Some(nori_core::PageOrigin::new(nori_core::OriginKind::Downloads, "saved-album"));
    assert_eq!(a.cmds.last(), Some(&Cmd::Play { songs: tracks, start: 0, shuffle: false, from }));
    key(&mut a, KeyCode::Esc);
    assert!(a.page().is_none());
}

fn click(a: &mut App, x: u16, y: u16) {
    let m = |kind| MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE };
    a.handle(Msg::Mouse(m(MouseEventKind::Down(MouseButton::Left)), moment()));
    a.handle(Msg::Mouse(m(MouseEventKind::Up(MouseButton::Left)), moment()));
}

/// Whether the seal of `button`, as last drawn, is filled: the symbol on the accent.
fn seal_filled(a: &App, button: crate::app::Button) -> bool {
    let r = hit_rect(a, Hit::Button(button));
    LAST.with(|l| {
        let buf = l.borrow();
        let buf = buf.as_ref().expect("drawn");
        let cells: Vec<_> = (r.x..r.x + r.width).map(|x| &buf[(x, r.y)]).collect();
        assert!(cells.iter().any(|c| c.symbol() == "好"), "the seal at {r:?}");
        cells.iter().any(|c| c.symbol() == "好" && c.bg == a.look.accent)
    })
}


fn hit_rect(a: &App, h: Hit) -> Rect {
    a.hits.iter().find(|(_, x)| *x == h).map(|(r, _)| *r).unwrap_or_else(|| panic!("{h:?} is not on screen"))
}

fn song(id: &str, title: &str, secs: u32) -> Song {
    Song { id: id.into(), title: title.into(), artist: "Artist".into(), album: "Album".into(), duration: secs, ..Default::default() }
}

/// Opens playlist `id`'s page, as its address would.
fn open_playlist(a: &mut App, id: &str) {
    a.open_page(crate::app::Page::Playlist { id: id.into(), at: nori_core::sources::PlaylistAt::Source { source: None }, editable: false, known: None, detail: crate::app::Load::Loading, sel: Default::default(), filter: Default::default(), order: nori_core::browse::PlaylistSongOrder::OWN, places: Vec::new() });
}

fn album(id: &str, name: &str) -> Album {
    Album { id: id.into(), name: name.into(), artist: "Someone".into(), year: 2001, ..Default::default() }
}

fn queue_of(n: usize, index: i32) -> crate::app::Queued {
    queued((0..n).map(|i| song(&format!("s{i}"), &format!("Song {i}"), 100)).collect(), vec![3], index)
}

/// `songs` as the queue at `index`, those at `by_hand` put in it by hand.
fn queued(songs: Vec<Song>, by_hand: Vec<u32>, index: i32) -> crate::app::Queued {
    let len = songs.len() as u32;
    let view = nori_core::playlist::PlaylistView { songs: Vec::new(), held_start: 0, held_end: 0, len, list_rev: 1, order: (0..len).collect(), queued: by_hand, index, shuffle: false, repeat: 0, bridging: false, rev: 1 };
    crate::app::Queued { view, songs: songs.into_iter().map(std::sync::Arc::new).collect(), previous: None }
}

fn playlists(a: &mut App, names: &[&str]) {
    let v = names.iter().enumerate().map(|(i, n)| nori_core::Playlist { id: format!("pl-{i}"), name: n.to_string(), ..Default::default() }).collect();
    a.handle(Msg::Data(Req::Playlists, Ok(Data::Playlists(nori_core::browse::SplitPlaylists { mine: v, shared: Vec::new() }))));
}

#[test]
fn window_layout() {
    let mut a = app();
    in_use(&mut a, "music.example");
    a.go(View::Home);
    playlists(&mut a, &["Morning", "Late night"]);
    let s = draw(&mut a, 120, 36);
    let lines: Vec<&str> = s.lines().collect();
    assert!(["Home", "Library", "Settings", "Search", "music.example"].iter().all(|w| lines[0].contains(w)), "the tabs and the server on the first row:\n{s}");
    assert!(lines[33].contains("Nothing playing") && lines[35].contains("enter open"), "the song playing, then the keys:\n{s}");
    // Nothing drawn out of box characters, and no glyph that has to be learned.
    for gone in ["╭", "╰", "│", "⌂", "◫", "◉", "♪", "≡", "✱", "⌕", "⤮", "↻", "❝", "⇄", "⤢", "🔊", "Morning"] {
        assert!(!s.contains(gone), "{gone}:\n{s}");
    }
    dump("empty", &s);
    dump("empty-80x24", &draw(&mut a, 80, 24));

    // At 50 columns the old cutoff left just the F of "F player" and hid the way to help.
    for (width, keys) in [
        (50, "enter open  m menu  x play  / search  ? keys"),
        (8, "? keys"),
        (7, ""),
        (70, "enter open  m menu  x play  / search  1-9 go  F player  ? keys"),
    ] {
        assert_eq!(draw(&mut a, width, 24).lines().last().unwrap().trim(), keys, "{width} columns");
    }
}

/// The words of the rows above the repair notice's hairline, without its key, as one line.
fn notice_words(screen: &str) -> String {
    let rows = screen.lines().take_while(|l| !l.starts_with('─'));
    rows.map(|l| l.replace("esc close", "").trim().to_string()).collect::<Vec<_>>().join(" ")
}

/// The repair notice names what was lost, whole, over the first screen and the app; passing notes show
/// beside it and go, and it stays until Esc or a click closes it, which only closes it.
#[test]
fn the_repair_notice_stands_until_closed() {
    use nori_core::db::repair::{Repair, UserData};
    let said = "nori found its data damaged and repaired it. Some of it was lost: play history, the queue.";
    let mut a = app();
    a.repair = Some(Repair { lost: vec![UserData::History, UserData::Queue], saved: true });
    a.session_ended();
    let s = draw(&mut a, 60, 30);
    dump("repair-notice-welcome", &s);
    assert_eq!(notice_words(&s), said, "wrapped whole over the first screen:\n{s}");
    a.go(View::Home);
    a.say("Offline index ready", false);
    let s = draw(&mut a, 120, 30);
    dump("repair-notice", &s);
    assert!(s.contains(said) && s.contains("Offline index ready"), "a passing note shows beside it:\n{s}");
    a.tick(Instant::now() + crate::app::NOTE_FOR * 2);
    let s = draw(&mut a, 120, 30);
    assert!(s.contains(said) && !s.contains("Offline index ready"), "the note goes, the notice stays:\n{s}");
    for (w, h) in [(1, 1), (20, 6), (200, 3)] {
        draw(&mut a, w, h);
    }
    // On the first screen Esc quits; with the notice up it closes the notice instead.
    a.session_ended();
    a.cmds.clear();
    key(&mut a, KeyCode::Esc);
    assert!(!a.quit && a.repair.is_none() && a.cmds == [Cmd::RepairSaid], "{:?}", a.cmds);
    assert!(!draw(&mut a, 120, 30).contains("repaired it"), "closed");
    a.repair = Some(Repair { lost: Vec::new(), saved: true });
    a.go(View::Home);
    draw(&mut a, 120, 30);
    let r = hit_rect(&a, Hit::Button(Button::CloseNotice));
    a.cmds.clear();
    click(&mut a, r.x, r.y);
    assert!(a.repair.is_none() && a.cmds == [Cmd::RepairSaid] && a.view == View::Home, "{:?}", a.cmds);
}

/// Another device having unpaired this computer stands like the repair notice, under it in turn: Esc closes
/// the repair first, then this, which the runner tells sync.
#[test]
fn the_unpaired_notice_stands_after_the_repair_until_closed() {
    use nori_core::db::repair::Repair;
    let said = "MacBook unpaired this computer.";
    let mut a = app();
    a.go(View::Home);
    a.repair = Some(Repair { lost: Vec::new(), saved: true });
    a.unpaired = Some("MacBook".into());
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("repaired it") && !s.contains(said), "the repair first:\n{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.cmds, [Cmd::RepairSaid]);
    let s = draw(&mut a, 120, 30);
    dump("unpaired-notice", &s);
    assert_eq!(notice_words(&s), said, "then this one:\n{s}");
    a.tick(Instant::now() + crate::app::NOTE_FOR * 2);
    assert!(draw(&mut a, 120, 30).contains(said), "it does not pass");
    a.cmds.clear();
    key(&mut a, KeyCode::Esc);
    assert!(!a.quit && a.unpaired.is_none() && a.cmds == [Cmd::Sync(crate::app::SyncCmd::UnpairedSeen)], "{:?}", a.cmds);
    assert!(!draw(&mut a, 120, 30).contains(said), "closed");
}

#[test]
fn small_terminals() {
    let mut a = app();
    a.go(View::Settings);
    a.say("A note far longer than the page is wide, so it takes the whole width", false);
    let s = draw(&mut a, 40, 14);
    assert!(s.lines().last().unwrap().starts_with(" A note far longer"), "a note in place of the keys:\n{s}");

    // Tiny terminal no panic.
    let mut a = app();
    a.song = Some(song("1", "One", 200));
    a.queue = Some(queue_of(5, 1));
    for (w, h) in [(20, 6), (40, 10), (1, 1), (80, 4), (60, 20), (200, 3)] {
        for n in '1'..='9' {
            key(&mut a, KeyCode::Char(n));
            draw(&mut a, w, h);
        }
        a.devices.on = true;
        a.devices.jam = Some(jam());
        for p in [Panel::Queue, Panel::Lyrics, Panel::Devices] {
            a.set_panel(p);
            draw(&mut a, w, h);
            a.set_panel(p);
        }
        a.full = true;
        draw(&mut a, w, h);
        a.full = false;
    }

    // Narrow: the song playing keeps its song, play and seek bar, without the volume.
    let mut a = app();
    a.go(View::Home);
    a.song = Some(song("1", "One", 200));
    let s = draw(&mut a, 50, 24);
    assert!(s.contains("One") && s.contains('▶') && s.contains("0:00") && !s.contains("Volume"), "{s}");
    dump("narrow", &s);
    // Short, it is one line.
    let s = draw(&mut a, 50, 10);
    assert!(s.contains("One") && !s.contains("0:00"), "{s}");
}

#[test]
fn keys_and_focus() {
    let mut a = app();
    key(&mut a, KeyCode::Char('2'));
    assert_eq!(a.view, View::Albums);
    assert!(a.cmds.contains(&Cmd::Load(albums_req())));
    key(&mut a, KeyCode::Char('3'));
    assert_eq!(a.view, View::Artists);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artists)));
    a.cmds.clear();
    key(&mut a, KeyCode::Char(' '));
    key(&mut a, KeyCode::Char('n'));
    key(&mut a, KeyCode::Char('p'));
    key(&mut a, KeyCode::Char('+'));
    assert_eq!(a.cmds, [Cmd::Toggle, Cmd::Next, Cmd::Previous, Cmd::Volume(1.0)]);
    key(&mut a, KeyCode::Char('-'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Volume(0.95)));
    // The search field takes every key while it is typed in, and the server is asked once typing pauses.
    key(&mut a, KeyCode::Char('/'));
    assert_eq!(a.view, View::Search);
    chars(&mut a, "n q");
    assert_eq!(a.search.text, "n q", "n and q are letters in the field");
    assert!(!a.quit);
    assert_eq!(a.cmds.last(), Some(&Cmd::SearchTyped("n q".into())));
    let due = a.search.ask_at.expect("the server is asked later");
    a.tick(due + Duration::from_millis(1));
    assert_eq!(a.cmds.last(), Some(&Cmd::SearchServer("n q".into())));
    // Escape clears the field, then gives the keys back.
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('?'));
    assert!(matches!(a.overlay, Some(Overlay::Help { .. })));
    let s = draw(&mut a, 100, 70);
    assert!(s.contains("Play or pause") && s.contains("Take it out") && s.contains("queue or its lyrics"), "{s}");
    dump("help", &s);
    key(&mut a, KeyCode::Char('x'));
    assert!(a.overlay.is_none());
    key(&mut a, KeyCode::Char('q'));
    assert!(a.quit);

    // Tab moves between the full player's panels, and has nothing to move on a page.
    let mut a = app();
    a.go(View::Home);
    key(&mut a, KeyCode::Tab);
    assert!(!a.full && a.focus == Focus::Main);
    key(&mut a, KeyCode::Char('F'));
    assert_eq!((a.full, a.panel, a.focus), (true, Panel::Lyrics, Focus::Panel));
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.panel, Panel::Playing, "the devices come only with remote control on");
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.panel, Panel::Queue);
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.panel, Panel::Lyrics);
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.full, a.focus), (false, Focus::Main));

    // The Playlists tab lists them: a queues one, enter opens it as a page.
    key(&mut a, KeyCode::Char('5'));
    assert_eq!(a.view, View::Playlists);
    assert!(a.cmds.contains(&Cmd::Load(Req::Playlists)));
    playlists(&mut a, &["Morning"]);
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Morning"), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Char('a'));
    assert!(matches!(a.cmds.last(), Some(Cmd::EnqueueFetch(crate::backend::Fetch::Playlist(id, _), false)) if id == "pl-0"), "{:?}", a.cmds);
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Playlist("pl-0".into(), nori_core::sources::PlaylistAt::Source { source: None }))));
    assert!(a.page().is_some() && a.view == View::Playlists);
    key(&mut a, KeyCode::Esc);
    assert!(a.page().is_none());
    // Favorites asks for the starred songs.
    key(&mut a, KeyCode::Char('6'));
    assert!(a.cmds.contains(&Cmd::Load(Req::Favorites)));
    a.handle(Msg::Data(Req::Favorites, Ok(Data::Favorites(vec![Song { starred: true, ..song("f1", "Kept", 100) }]))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Favorites") && s.contains("Kept"), "{s}");
    // 7 to 9: downloads, the equalizer, settings.
    for (k, v) in [('7', View::Downloads), ('8', View::Equalizer), ('9', View::Settings)] {
        key(&mut a, KeyCode::Char(k));
        assert_eq!(a.view, v);
    }

    // Focus redraw.
    let mut a = app();
    a.dirty = false;
    a.handle(Msg::Focus(false));
    assert!(!a.dirty, "focus lost changes nothing");
    a.handle(Msg::Focus(true));
    assert!(a.dirty, "focus back redraws");
    // A no-op message after a real change in the same batch keeps the redraw.
    a.dirty = false;
    a.handle(Msg::Engine(nori_engine::Event::State(State::Paused)));
    a.handle(Msg::Focus(false));
    assert!(a.dirty);
}

/// An artist's page shows its about part, as Android's does: the biography four lines long until More, the
/// pages to read on, and the similar artists after the releases, each opening its page.
#[test]
fn an_artist_page_shows_its_biography_and_similar_artists() {
    let mut a = app();
    a.open_artist("ar".into(), None);
    assert!(a.cmds.contains(&Cmd::Load(Req::ArtistAbout("ar".into(), None))), "its about part is read with it");
    let artist = Artist { id: "ar".into(), name: "Mira Vale".into(), ..Default::default() };
    let detail = nori_core::ArtistDetail::new(artist, vec![album("al-1", "Glass Harbour"), album("al-2", "Low Tide")], vec![]);
    a.handle(Msg::Data(Req::Artist("ar".into(), None), Ok(Data::Artist(Box::new(detail)))));
    let bio = "Mira Vale is a songwriter and producer from the northern coast, known for slow, tidal records built from field recordings of harbours, ferries and rain. Her first album, Glass Harbour, was made over two winters in a converted net loft, with a borrowed upright piano and a tape machine. Critics called it a quiet record that rewards a long listen. She has since toured with a string quartet and scored two films, and her live shows are known for their long, unhurried sets.";
    let about = nori_core::pages::ArtistAbout {
        biography: Some(bio.into()),
        last_fm: Some("https://www.last.fm/music/Mira+Vale".into()),
        musicbrainz: Some("https://musicbrainz.org/artist/mb".into()),
        similar: ["Harbour Lights", "Ferry Songs"].iter().enumerate().map(|(i, n)| Artist { id: format!("ar{i}"), name: n.to_string(), ..Default::default() }).collect(),
    };
    a.handle(Msg::Data(Req::ArtistAbout("ar".into(), None), Ok(Data::ArtistAbout(Box::new(about)))));
    let s = draw(&mut a, 120, 40);
    dump("artist-about", &s);
    assert!(s.contains("Mira Vale is a songwriter") && s.contains("…") && !s.contains("unhurried sets"), "four lines until More:\n{s}");
    assert!(s.contains("More") && s.contains("last.fm") && s.contains("MusicBrainz") && s.contains("Similar artists") && s.contains("Ferry Songs"), "{s}");
    let r = hit_rect(&a, Hit::Button(crate::app::Button::Biography));
    click(&mut a, r.x, r.y);
    let s = draw(&mut a, 120, 40);
    assert!(s.contains("unhurried sets.") && s.contains("Less"), "More shows it whole:\n{s}");
    let r = hit_rect(&a, Hit::Button(crate::app::Button::AboutLink(1)));
    click(&mut a, r.x, r.y);
    assert!(a.cmds.contains(&Cmd::OpenLink("https://musicbrainz.org/artist/mb".into())));
    // The last line: the second similar artist.
    for _ in 0..10 {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artist("ar1".into(), None))), "a similar artist opens");
}

/// An album opened from its row shows what the row knew (its name, who made it, its counts) while it is read,
/// as Android's pages do; its answer takes over.
#[test]
fn an_album_opens_on_what_its_row_knew() {
    let mut a = app();
    a.go(View::Albums);
    let known = Album { song_count: 12, duration: 2890, ..album("al-0", "Glass Harbour") };
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(vec![known]))));
    draw(&mut a, 160, 40);
    let r = hit_rect(&a, Hit::Row(ListRef::Section(View::Albums), a.library.lists.albums_sel.at));
    click(&mut a, r.x + 2, r.y);
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Glass Harbour") && s.contains("Someone") && s.contains("2001 · 12 songs · 48:10") && !s.contains('░'), "no placeholders inside the quick-load time: {s}");
    a.sketch_from = a.sketch_from.map(|at| at - crate::app::QUICK_LOAD);
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Glass Harbour") && s.contains('░'), "past it, the songs' places: {s}");
    let songs = vec![song("s1", "Only Song", 100)];
    a.handle(Msg::Data(Req::Album("al-0".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-0", "Glass Harbour"), songs, vec![]))))));
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Only Song") && !s.contains('░'), "{s}");
    assert_eq!(a.sketch_from, None, "nothing waits once the answer shows");
}

#[test]
fn album_list_keys_and_clicks() {
    let mut a = app();
    a.heard(Some(song("1", "One", 200)));
    a.go(View::Albums);
    let albums: Vec<Album> = (0..100).map(|i| album(&format!("al-{i}"), &format!("Album {i}"))).collect();
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(albums))));
    let s = draw(&mut a, 160, 40);
    let row = s.lines().find(|l| l.contains("Album 0")).unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains("Someone") && row.contains("2001"), "one row: the name, who made it, the year:\n{s}");
    let id = |a: &App| match a.selected() {
        Some(Item::Album(al)) => al.id,
        other => format!("{other:?}"),
    };
    assert_eq!(id(&a), "al-0", "the first album, past the places");
    // ↓ a row down, and ← → seek here as everywhere.
    key(&mut a, KeyCode::Down);
    assert_eq!(id(&a), "al-1");
    key(&mut a, KeyCode::Right);
    assert_eq!(id(&a), "al-1");
    assert!(a.cmds.iter().any(|c| matches!(c, Cmd::Seek(_))));
    // One click on an album opens it; esc comes back.
    let r = hit_rect(&a, Hit::Row(ListRef::Section(View::Albums), a.library.lists.albums_sel.at + 1));
    a.cmds.clear();
    click(&mut a, r.x + 2, r.y);
    assert!(a.cmds.contains(&Cmd::Load(Req::Album("al-2".into(), None))), "{:?}", a.cmds);
    key(&mut a, KeyCode::Esc);
    assert!(a.page().is_none());
    // The wheel moves three rows.
    draw(&mut a, 160, 40);
    let list = hit_rect(&a, Hit::List(ListRef::Section(View::Albums)));
    let at = a.library.lists.albums_sel.at;
    let wheel = MouseEvent { kind: MouseEventKind::ScrollDown, column: list.x + 1, row: list.y + 1, modifiers: KeyModifiers::NONE };
    a.handle(Msg::Mouse(wheel, moment()));
    assert_eq!(a.library.lists.albums_sel.at, at + 3);
    // The sections' chips are clicked, the chosen one again stays chosen; ] goes to the next.
    let r = hit_rect(&a, Hit::Chip(View::Songs));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Songs);
    draw(&mut a, 160, 40);
    let r = hit_rect(&a, Hit::Chip(View::Songs));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Songs, "chosen again: still chosen");
    draw(&mut a, 160, 40);
    let r = hit_rect(&a, Hit::Chip(View::All));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::All);
    draw(&mut a, 160, 40);
    let r = hit_rect(&a, Hit::Chip(View::Songs));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Songs);
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.view, View::Playlists);
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.view, View::Genres);
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.view, View::Folders);
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.view, View::Radio);
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.view, View::Radio, "the last stays");
    // The library's tab opens the section last open.
    a.go(View::Home);
    draw(&mut a, 160, 40);
    let r = hit_rect(&a, Hit::Tab(View::Radio));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Radio);
}

/// The library's places are its first row, over the sections' chips, as the phone's: Favorites, Downloads
/// with what they weigh, History; Shuffle heads the albums and the songs. The albums and the songs have the
/// phone's orders, S the next, kept for the next time; Artist puts each artist's albums under them.
#[test]
fn the_library_has_its_places_and_orders() {
    let mut a = app();
    a.go(View::Albums);
    assert!(a.cmds.contains(&Cmd::Load(Req::DownloadsSize)));
    a.handle(Msg::Data(Req::DownloadsSize, Ok(Data::DownloadsSize(511 * 1024 * 1024))));
    let albums = vec![Album { artist_id: Some("ar-a".into()), artist: "Ann".into(), ..album("al-1", "First") }, Album { artist_id: Some("ar-a".into()), artist: "Ann".into(), ..album("al-2", "Second") }, Album { artist_id: Some("ar-b".into()), artist: "Bo".into(), source: Some("tube".into()), ..album("al-3", "Third") }];
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(albums.clone()))));
    let s = draw(&mut a, 120, 30);
    dump("library", &s);
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    let at = lines.iter().position(|l| l.starts_with("Favorites")).unwrap_or_else(|| panic!("{s}"));
    assert_eq!(lines[at], "Favorites   Downloads 511 MB   History", "{s}");
    assert!(lines[at + 1].is_empty() && lines[at + 2].starts_with("All   Albums   Artists") && lines[at + 3].is_empty(), "{s}");
    assert!(lines[at + 4].starts_with("3 albums") && lines[at + 4].ends_with("Sort by  Title ↑") && lines[at + 5] == "Shuffle", "{s}");
    // The places open, H opens History, shuffling plays the library.
    let r = hit_rect(&a, Hit::Place(crate::app::Place::Favorites));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Favorites);
    key(&mut a, KeyCode::Char('H'));
    assert_eq!(a.view, View::History);
    a.go(View::Albums);
    key(&mut a, KeyCode::Char('g'));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::ShuffleAlbums));
    // The songs list's shuffles what the list keeps.
    a.go(View::Songs);
    a.library.lists.songs_favorites = true;
    let filter = nori_core::browse::LibraryFilter { genre: Some("Jazz".into()), ..Default::default() };
    a.library.lists.songs_filter = filter.clone();
    key(&mut a, KeyCode::Char('g'));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::ShuffleSongs { starred: true, filter }));
    a.library.lists.songs_favorites = false;
    a.library.lists.songs_filter = Default::default();
    a.go(View::Albums);
    // S: the next of the core's orders, kept, read again; Artist is a shelf per artist.
    let order = |sort| nori_core::browse::AlbumOrder { sort, reversed: false };
    let orders: Vec<nori_core::browse::AlbumSort> = nori_core::browse::album_sorts();
    assert_eq!(a.library.album_order.sort, orders[0], "Title first");
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    let artist = nori_core::browse::AlbumSort::ArtistRows;
    assert_eq!(a.library.album_order.sort, artist);
    let no_filter = nori_core::browse::LibraryFilter::default();
    assert_eq!(a.cmds, [Cmd::Keep(nori_core::browse::album_sort_kept(artist)), Cmd::Load(Req::Albums { order: order(artist), favorites: false, filter: no_filter.clone(), offset: 0 })]);
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(albums[..1].to_vec()))));
    let pending = draw(&mut a, 120, 30);
    assert!(pending.contains("Third") && !pending.contains('░'), "the last list stays and a late answer in the old order is skipped");
    a.handle(Msg::Data(Req::Albums { order: order(artist), favorites: false, filter: no_filter.clone(), offset: 0 }, Ok(Data::Albums(albums.clone()))));
    let s = draw(&mut a, 120, 30);
    let lines: Vec<&str> = s.lines().map(str::trim_end).collect();
    let ann = lines.iter().position(|l| l.trim_start().starts_with("Ann")).unwrap_or_else(|| panic!("{s}"));
    assert!(lines[ann].ends_with("2 albums") && lines[ann + 1].contains("  First") && lines[ann + 2].contains("  Second") && lines[ann + 3].trim_start().starts_with("Bo"), "{s}");
    assert!(s.contains("Sort by  Artist"), "{s}");
    key(&mut a, KeyCode::Char('V'));
    assert!(draw(&mut a, 120, 30).contains("Sort by  Artist ↓"));
    key(&mut a, KeyCode::Char('V'));
    assert!(draw(&mut a, 120, 30).contains("Sort by  Artist ↑"));
    // An artist's line opens the artist, in the source of their albums.
    a.library.lists.albums_sel.at = a.library_lines().iter().position(|l| *l == crate::app::LibLine::Shelf(2)).unwrap();
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artist("ar-b".into(), Some("tube".into())))), "{:?}", a.cmds);
    // *: only the favorites, in the order chosen; another order keeps them so.
    a.go(View::Albums);
    key(&mut a, KeyCode::Char('*'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Albums { order: order(artist), favorites: true, filter: no_filter.clone(), offset: 0 })));
    key(&mut a, KeyCode::Char('S'));
    let year = orders[2];
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Albums { order: order(year), favorites: true, filter: no_filter.clone(), offset: 0 })));
    a.handle(Msg::Data(Req::Albums { order: order(year), favorites: true, filter: no_filter.clone(), offset: 0 }, Ok(Data::Albums(albums[..1].to_vec()))));
    assert!(!a.library.lists.album_pages.more(), "the favorites come whole");
    assert!(draw(&mut a, 120, 30).contains("Favorites only   Sort by  Year"));

    // The songs: the core's sorts, round; the favorites a filter over any of them.
    let mut a = app();
    a.go(View::Songs);
    assert!(a.cmds.contains(&Cmd::Load(songs_req())));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Songs { sort: nori_core::browse::SongSort::Artist, starred: false, filter: no_filter.clone(), offset: 0 })));
    for _ in 0..nori_core::browse::song_sorts().len() - 1 {
        key(&mut a, KeyCode::Char('S'));
    }
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Songs { sort: nori_core::browse::SongSort::Title, starred: false, filter: no_filter.clone(), offset: 0 })), "round to the first");
    key(&mut a, KeyCode::Char('*'));
    key(&mut a, KeyCode::Char('S'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Songs { sort: nori_core::browse::SongSort::Artist, starred: true, filter: no_filter.clone(), offset: 0 })));
    a.handle(Msg::Data(Req::Songs { sort: nori_core::browse::SongSort::Artist, starred: true, filter: no_filter, offset: 0 }, Ok(Data::Songs(vec![song("1", "Kept", 100)], true))));
    assert!(draw(&mut a, 120, 30).contains("Favorites only   Sort by  Artist"));

    // Artists and playlists cycle their orders with S too.
    a.go(View::Artists);
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    assert_eq!(a.library.artist_sort, nori_core::browse::ArtistSort::Recent);
    assert_eq!(a.cmds, [Cmd::Keep(nori_core::browse::artist_sort_kept(nori_core::browse::ArtistSort::Recent)), Cmd::Load(Req::Artists)]);
    assert!(draw(&mut a, 120, 30).contains("Sort by  Played"));

    a.go(View::Playlists);
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    assert_eq!(a.library.playlist_sort, nori_core::browse::PlaylistSort::Recent);
    assert_eq!(a.cmds, [Cmd::Keep(nori_core::browse::playlist_sort_kept(nori_core::browse::PlaylistSort::Recent)), Cmd::Load(Req::Playlists)]);
    assert!(draw(&mut a, 120, 30).contains("Sort by  Played"));
}

/// The All page lists a shelf per section under its heading, which opens the section.
#[test]
fn the_all_page_shows_a_shelf_per_section() {
    use nori_core::overview::{LibraryShelf, LibraryShelfItems};
    use nori_core::settings::LibrarySection;
    let mut a = app();
    a.go(View::All);
    let asked = Req::Library { sort: nori_core::browse::LibrarySort::Favorite, reversed: false, seed: a.library.all_seed };
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(asked.clone())));
    let mix = nori_core::Playlist { id: "pl-1".into(), name: "Road trip".into(), ..Default::default() };
    let shelves = vec![
        LibraryShelf { section: LibrarySection::Playlists, items: LibraryShelfItems::Playlists { v: vec![mix] }, covers: Vec::new() },
        LibraryShelf { section: LibrarySection::Albums, items: LibraryShelfItems::Albums { v: vec![album("a1", "Kind")] }, covers: Vec::new() },
        LibraryShelf { section: LibrarySection::Decades, items: LibraryShelfItems::Decades { v: vec![nori_core::browse::Decade { start: 1990, song_count: 4 }] }, covers: Vec::new() },
    ];
    a.handle(Msg::Data(asked, Ok(Data::Library(shelves))));
    let shown = draw(&mut a, 120, 30);
    dump("all", &shown);
    assert!(shown.contains("Road trip") && shown.contains("Kind") && shown.contains("Decades") && shown.contains("Sort by  Favorites ↓"), "{shown}");
    let lines = a.library_lines();
    assert_eq!(lines[..4], [crate::app::LibLine::Section(0), crate::app::LibLine::Entry(0), crate::app::LibLine::Gap, crate::app::LibLine::Section(1)]);
    assert_eq!(a.library.all_sel.at, 1, "the first entry, past its heading");
    // A heading opens its section; an entry what it is.
    a.library.all_sel.at = 3;
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.view, View::Albums);
}

#[test]
fn the_all_list_keeps_order_and_direction() {
    use nori_core::browse::{library_sort_kept, sort_reversed_kept, LibrarySort, SortedList};
    let mut a = app();
    a.go(View::All);
    a.cmds.clear();
    let name = library_sort_kept(LibrarySort::ByName);
    let reverse = sort_reversed_kept(SortedList::Library, true);
    let seed = a.library.all_seed;
    let ascending = Req::Library { sort: LibrarySort::ByName, reversed: false, seed };
    let descending = Req::Library { sort: LibrarySort::ByName, reversed: true, seed };
    for _ in 0..3 {
        a.cmds.clear();
        key(&mut a, KeyCode::Char('S'));
    }
    assert_eq!(a.cmds, [Cmd::Keep(name.clone()), Cmd::Load(ascending.clone())]);
    assert!(draw(&mut a, 120, 30).contains("Sort by  Name ↑"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('V'));
    assert_eq!(a.cmds, [Cmd::Keep(reverse.clone()), Cmd::Load(descending.clone())]);
    a.handle(Msg::Data(ascending, Ok(Data::Library(Vec::new()))));
    assert!(a.library.all.ready().is_none(), "late reply in the previous direction");
    let mut prefs = StoredPrefs::default();
    for pref in [name, reverse] {
        prefs.list_prefs.insert(pref.key, pref.value);
    }
    let mut reopened = app_over(prefs);
    reopened.go(View::All);
    let descending = Req::Library { sort: LibrarySort::ByName, reversed: true, seed: reopened.library.all_seed };
    assert_eq!(reopened.cmds.last(), Some(&Cmd::Load(descending.clone())));
    assert!(draw(&mut reopened, 120, 30).contains("Sort by  Name ↓"));
    reopened.cmds.clear();
    reopened.handle(Msg::Reload(Req::Playlists));
    assert!(reopened.cmds.contains(&Cmd::Load(descending)));
    reopened.cmds.clear();
    key(&mut reopened, KeyCode::Char('S'));
    assert_eq!(reopened.cmds, [
        Cmd::Keep(library_sort_kept(LibrarySort::Random)),
        Cmd::Keep(sort_reversed_kept(SortedList::Library, false)),
        Cmd::Load(Req::Library { sort: LibrarySort::Random, reversed: false, seed: reopened.library.all_seed }),
    ]);
    // A shuffle is not turned around, and is drawn anew each time the page opens.
    reopened.cmds.clear();
    key(&mut reopened, KeyCode::Char('V'));
    assert!(reopened.cmds.is_empty(), "{:?}", reopened.cmds);
    let seed = reopened.library.all_seed;
    reopened.go(View::Albums);
    reopened.go(View::All);
    assert_ne!(reopened.library.all_seed, seed);
}

/// The library's head: its places, a blank line, the sections' chips (All first), a blank line, then the
/// section shown, the same blank line under each row whichever section it is.
#[test]
fn the_library_head_keeps_one_gap() {
    let mut a = app();
    let playlists = nori_core::browse::SplitPlaylists { mine: vec![nori_core::Playlist { id: "p1".into(), name: "Mine".into(), ..Default::default() }], shared: Vec::new() };
    let genres = vec![nori_core::browse::GenreTile { name: "Jazz".into(), song_count: 3, cover_art: None }];
    let rows = vec![nori_core::overview::LibraryShelf { section: nori_core::settings::LibrarySection::Albums, items: nori_core::overview::LibraryShelfItems::Albums { v: vec![album("a1", "Kind")] }, covers: Vec::new() }];
    let views = [View::All, View::Albums, View::Artists, View::Songs, View::Playlists, View::Genres];
    for view in views {
        a.go(view);
        match view {
            View::All => a.handle(Msg::Data(Req::Library { sort: nori_core::browse::LibrarySort::Favorite, reversed: false, seed: a.library.all_seed }, Ok(Data::Library(rows.clone())))),
            View::Albums => a.handle(Msg::Data(albums_req(), Ok(Data::Albums(vec![album("a1", "Kind")])))),
            View::Artists => a.handle(Msg::Data(Req::Artists, Ok(Data::Artists(vec![nori_core::Artist { id: "ar1".into(), name: "Ann".into(), ..Default::default() }])))),
            View::Songs => a.handle(Msg::Data(songs_req(), Ok(Data::Songs(vec![song("s1", "Only Song", 100)], true)))),
            View::Playlists => a.handle(Msg::Data(Req::Playlists, Ok(Data::Playlists(playlists.clone())))),
            _ => a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(genres.clone())))),
        }
        let s = draw(&mut a, 120, 30);
        dump(&format!("library-head-{}", format!("{view:?}").to_lowercase()), &s);
        let lines: Vec<&str> = s.lines().map(str::trim).collect();
        let at = lines.iter().position(|l| l.starts_with("Favorites")).unwrap_or_else(|| panic!("{view:?}: {s}"));
        assert!(lines[at + 1].is_empty() && lines[at + 2].starts_with("All   Albums   Artists"), "{view:?}: {s}");
        assert!(lines[at + 3].is_empty() && !lines[at + 4].is_empty(), "{view:?}: one blank line under the chips, as under the places:\n{s}");
    }
}

#[test]
fn albums_and_songs_filter_by_metadata_and_clear() {
    use nori_core::browse::{LibraryFacets, LibraryFilter};
    let mut a = app();
    a.go(View::Albums);
    assert!(a.cmds.contains(&Cmd::Load(Req::LibraryFacets { albums: true })), "{:?}", a.cmds);
    a.do_action(crate::keys::Action::Filter);
    assert_eq!(a.cmds.iter().filter(|cmd| matches!(cmd, Cmd::Load(Req::LibraryFacets { .. }))).count(), 1, "the first read is still in flight");
    let facets = LibraryFacets {
        genres: vec!["Jazz".into(), "Rock".into()],
        years: vec![2020, 1998],
        groupings: vec!["Live".into()],
        moods: vec!["Calm".into()],
        release_types: vec!["Album".into(), "EP".into()],
        has_compilations: true,
    };
    a.handle(Msg::Data(Req::LibraryFacets { albums: true }, Ok(Data::LibraryFacets(facets.into_choices(true)))));
    a.cmds.clear();
    // T opens the filter menu, the favorites first; Down and Enter pick Genre, Down picks Jazz, Enter applies.
    key(&mut a, KeyCode::Char('T'));
    let menu = draw(&mut a, 120, 30);
    dump("albums-filter", &menu);
    assert!(menu.contains("Filter albums") && menu.contains("Favorites only · Off") && menu.contains("Genre · Any") && menu.contains("Release type · Any") && menu.contains("Compilation · Any"), "{menu}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let want = LibraryFilter { genre: Some("Jazz".into()), ..Default::default() };
    assert_eq!(a.library.lists.albums_filter, want);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Albums { order: a.library.album_order, favorites: false, filter: want.clone(), offset: 0 })));
    a.handle(Msg::Data(Req::Albums { order: a.library.album_order, favorites: false, filter: want, offset: 0 }, Ok(Data::Albums(vec![album("a1", "Kind")]))));
    let shown = draw(&mut a, 120, 30);
    assert!(shown.contains("Jazz   Sort by  Title"), "{shown}");
    // The favorites switched on in the same menu, the genre kept.
    key(&mut a, KeyCode::Char('T'));
    key(&mut a, KeyCode::Enter);
    assert!(a.library.lists.albums_favorites);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Albums { order: a.library.album_order, favorites: true, filter: LibraryFilter { genre: Some("Jazz".into()), ..Default::default() }, offset: 0 })));
    // Clear filters, the favorites too, from the bottom of the filter menu.
    key(&mut a, KeyCode::Char('T'));
    for _ in 0..7 {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert!(a.library.lists.albums_filter.is_empty() && !a.library.lists.albums_favorites);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Albums { order: a.library.album_order, favorites: false, filter: LibraryFilter::default(), offset: 0 })));
}

#[test]
fn home_filter_returns_to_the_original_shelves_and_ignores_late_answers() {
    let mut a = app();
    a.go(View::Home);
    let filter = nori_core::home::HomeFilter { source: None, label: "Lo-fi".into(), id: "quiet".into() };
    let shelves = |name: &str| Data::HomeShelves(vec![Some(Shelf { row: None, title: name.into(), items: vec![Item::Album(album("a", "Record"))] })]);
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeFilters(vec![filter.clone()]))));
    a.handle(Msg::Data(Req::Home, Ok(shelves("Original"))));
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let req = Req::FilteredHome(filter);
    assert!(a.cmds.contains(&Cmd::Load(req.clone())));
    a.handle(Msg::Data(req.clone(), Ok(shelves("Quiet music"))));
    assert!(draw(&mut a, 120, 35).contains("Quiet music"));
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    a.handle(Msg::Data(req, Ok(shelves("Late answer"))));
    let shown = draw(&mut a, 120, 35);
    assert!(shown.contains("Original") && !shown.contains("Late answer"), "{shown}");
}

#[test]
fn a_feed_shelf_shows_songs_and_playlists_too() {
    let mut a = app();
    a.go(View::Home);
    let songs = vec![song("s1", "Quick One", 200), song("s2", "Quick Two", 180)];
    let list = nori_core::Playlist { id: "p1".into(), name: "Mixed Bag".into(), ..Default::default() };
    let cards = Item::songs(songs.clone()).chain([Item::Playlist(list)]).collect();
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![Some(Shelf { row: None, title: "Quick picks".into(), items: cards })]))));
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Quick Two") && s.contains("Mixed Bag"), "{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Play { songs, start: 1, shuffle: false, from: None }], "the shelf's songs from the second");
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Playlist("p1".into(), nori_core::sources::PlaylistAt::Source { source: None }))), "{:?}", a.cmds);
}

#[test]
fn a_playlist_write_refreshes_the_shelf_and_search_left_open() {
    let mut a = app();
    let p = nori_core::Playlist { id: "p".into(), name: "Orchard".into(), ..Default::default() };
    a.go(View::Search);
    a.search.text = "orchard".into();
    a.handle(Msg::Search(answered("orchard", nori_core::SearchResult { playlists: vec![p.clone()], ..Default::default() }, None)));
    a.go(View::Home);
    let row = nori_core::settings::HomeRow::Playlists;
    let shelf = Shelf { row: Some(row), title: "Playlists".into(), items: vec![Item::Playlist(p)] };
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![Some(shelf)]))));
    key(&mut a, KeyCode::Enter);
    let read = Req::Row { row, offset: 0 };
    assert!(a.cmds.contains(&Cmd::Load(read.clone())));
    open_playlist(&mut a, "p");
    a.cmds.clear();
    a.handle(Msg::Reload(Req::Playlists));
    assert!(a.cmds.contains(&Cmd::Load(read)), "{:?}", a.cmds);
    assert!(a.cmds.contains(&Cmd::SearchServer("orchard".into())), "{:?}", a.cmds);
}

/// A plugin's shelf comes seconds after Home opened, between shelves that show: what is selected stays
/// selected, or Enter would open something else.
#[test]
fn a_late_shelf_leaves_homes_selection_on_its_entry() {
    use nori_core::settings::HomeRow;
    let mut a = app();
    a.go(View::Home);
    let shelf = |row, title: &str| Some(Shelf { row, title: title.into(), items: (0..3).map(|i| Item::Album(album(&format!("{title}-{i}"), &format!("{title} {i}")))).collect() });
    let (newest, frequent) = (shelf(Some(HomeRow::Newest), "New"), shelf(Some(HomeRow::Frequent), "Top"));
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![newest.clone(), frequent.clone()]))));
    let on = |a: &App| match a.home.item() { Some(Item::Album(al)) => al.id, _ => String::new() };
    for _ in 0..6 {
        key(&mut a, KeyCode::Down);
    }
    assert_eq!(on(&a), "Top-1");
    let mut artists = shelf(None, "Mood");
    artists.as_mut().unwrap().items.push(Item::Artist(nori_core::Artist { id: "ar".into(), name: "Moody".into(), ..Default::default() }));
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![newest.clone(), artists, frequent.clone()]))));
    let s = draw(&mut a, 100, 40);
    in_order(&s, &["New 2", "Mood 0", "Moody", "Top 0"]);
    assert_eq!(on(&a), "Top-1");
    // And as the plugin is turned off.
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![newest, frequent]))));
    assert_eq!(on(&a), "Top-1");
}

#[test]
fn offline_mode_from_devices_and_back_from_home() {
    let mut a = app();
    a.devices.show_offline = true;
    a.go(View::Home);
    let shelf = |title: &str| Some(Shelf {
        row: Some(nori_core::settings::HomeRow::Newest), title: "Recently added".into(),
        items: vec![Item::Album(album("1", title))],
    });
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![shelf("Server album")]))));
    dump("online-home", &draw(&mut a, 114, 28));
    key(&mut a, KeyCode::Char('C'));
    assert_eq!(a.panel, Panel::Devices);
    dump("online-devices", &draw(&mut a, 114, 28));
    key(&mut a, KeyCode::Char('G'));
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Setting("offlineMode".into(), "true".into())));
    let mut prefs = a.prefs.clone();
    prefs.offline_mode = true;
    a.prefs_changed(prefs.clone(), prefs);
    dump("offline-devices", &draw(&mut a, 114, 28));
    key(&mut a, KeyCode::Esc);
    assert!(!draw(&mut a, 114, 28).contains("Server album"));
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![shelf("Downloaded album")]))));
    let shown = draw(&mut a, 114, 28);
    dump("offline-home", &shown);
    assert!(shown.contains("Downloaded album") && shown.contains("Turn off"), "{shown}");
    a.library_waits_changed(Some(LibraryWait::Owner));
    let shown = draw(&mut a, 114, 28);
    assert!(shown.contains("Downloaded album") && shown.contains("Turn off"), "{shown}");
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Setting("offlineMode".into(), "false".into())));
}

#[test]
fn home_shelves() {
    let mut a = app();
    a.go(View::Home);
    let shelf = |n: usize, p: &str| (0..n).map(|i| Item::Album(album(&format!("{p}-{i}"), &format!("{p} {i}")))).collect::<Vec<_>>();
    let id = |a: &App| match a.home.item() { Some(Item::Album(al)) => al.id.clone(), _ => String::new() };
    let newest = Some(Shelf { row: Some(nori_core::settings::HomeRow::Newest), title: "Recently added".into(), items: shelf(12, "New") });
    let frequent = Some(Shelf { row: Some(nori_core::settings::HomeRow::Frequent), title: "Most played".into(), items: shelf(3, "Top") });
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![newest, None, frequent]))));
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Recently added") && s.contains("Most played") && s.contains("New 0") && s.contains("Top 2"), "{s}");
    assert!(s.contains("Listen now") && !s.contains("New 5"), "a shelf lists its first five:\n{s}");
    dump("home", &s);
    assert_eq!(a.home.line(), Some(crate::app::HomeLine::Shelf(crate::app::ShelfAt::Row(0))), "the first shelf's heading");
    for _ in 0..3 {
        key(&mut a, KeyCode::Down);
    }
    assert_eq!(id(&a), "New-2");
    for _ in 0..3 {
        key(&mut a, KeyCode::Down);
    }
    assert_eq!(a.home.line(), Some(crate::app::HomeLine::Shelf(crate::app::ShelfAt::Row(2))), "over the gap to the next heading");
    key(&mut a, KeyCode::Up);
    assert_eq!(id(&a), "New-4", "and back over it");
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Album("New-4".into(), None))));
    // A heading opens its whole shelf.
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('g'));
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Recently added") && s.contains("New 11"), "{s}");
}

#[test]
fn mouse() {
    let mut a = app();
    a.song = Some(song("1", "One", 200));
    a.now.state = State::Playing;
    a.now.at = moment();
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("One") && s.contains("3:20"), "{s}");
    dump("player", &s);
    let bar = hit_rect(&a, Hit::Seek);
    let at = |share: f32| bar.x + ((bar.width - 1) as f32 * share) as u16;
    let m = |kind, x| Msg::Mouse(MouseEvent { kind, column: x, row: bar.y, modifiers: KeyModifiers::NONE }, moment());
    a.handle(m(MouseEventKind::Down(MouseButton::Left), at(0.25)));
    a.handle(m(MouseEventKind::Drag(MouseButton::Left), at(0.5)));
    assert!(matches!(a.drag, Some(crate::app::Drag::Seek(s)) if (s - 0.5).abs() < 0.02), "the bar follows the drag");
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Seek(_))), "nothing is sought while dragging");
    a.handle(m(MouseEventKind::Up(MouseButton::Left), at(0.5)));
    let Some(Cmd::Seek(ms)) = a.cmds.last() else { panic!("{:?}", a.cmds) };
    assert!((ms - 100_000).abs() < 3_000, "{ms}");
    // Play and pause by the song.
    let toggle = hit_rect(&a, Hit::Button(crate::app::Button::Toggle));
    click(&mut a, toggle.x + 1, toggle.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Toggle));
    // The volume: a click where it should be, the wheel over it.
    let vol = hit_rect(&a, Hit::Volume);
    click(&mut a, vol.x + vol.width / 2, vol.y);
    assert!(matches!(a.cmds.last(), Some(Cmd::Volume(v)) if (v - 0.5).abs() < 0.06), "{:?}", a.cmds.last());
    let level = a.volume;
    a.handle(Msg::Mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: vol.x, row: vol.y, modifiers: KeyModifiers::NONE }, moment()));
    assert_eq!(a.cmds.last(), Some(&Cmd::Volume(level - 0.05)));
    // The song opens the full player, whose panels are clicked by name, and whose transport has next.
    let title = hit_rect(&a, Hit::Button(crate::app::Button::Full));
    click(&mut a, title.x + 1, title.y);
    draw(&mut a, 160, 30);
    let lyrics = hit_rect(&a, Hit::Button(crate::app::Button::Panel(Panel::Queue)));
    click(&mut a, lyrics.x + 1, lyrics.y);
    assert_eq!((a.full, a.panel), (true, Panel::Queue));
    let next = hit_rect(&a, Hit::Button(crate::app::Button::Next));
    click(&mut a, next.x + 1, next.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Next));

    // Mouse off ignores clicks.
    let mut a = app();
    draw(&mut a, 160, 30);
    key(&mut a, KeyCode::Char('M'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Mouse(false)));
    let r = hit_rect(&a, Hit::Tab(View::Settings));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.view, View::Home);

    // Song table double click plays.
    let mut a = app();
    a.go(View::Songs);
    let songs: Vec<Song> = (0..30).map(|i| Song { starred: i == 2, ..song(&format!("s{i}"), &format!("Song {i}"), 200) }).collect();
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(songs, true))));
    a.heard(Some(song("s1", "Song 1", 200)));
    let s = draw(&mut a, 160, 40);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("Song 1").contains('▶') && line("Song 2").contains('好') && !line("Song 3").contains('好'), "the song heard and the favorite are marked:\n{s}");
    dump("songs", &s);
    // Under Shuffle and its gap.
    let row = hit_rect(&a, Hit::Row(ListRef::Section(View::Songs), 4 + 2));
    a.cmds.clear();
    click(&mut a, row.x + 5, row.y);
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Play { .. })), "one click selects");
    click(&mut a, row.x + 5, row.y);
    assert!(matches!(a.cmds.last(), Some(Cmd::Play { start: 4, .. })), "{:?}", a.cmds);
}

/// The look's seasons, as the phone's tiles: each its kanji in its season's accent, then its name, the one
/// worn ticked. No dots.
#[test]
fn the_seasons_show_their_kanji_in_their_accent() {
    use nori_look::theme::Season;
    let mut a = app_over(StoredPrefs { theme: nori_core::settings::ThemeMode::Dark, season: nori_core::settings::ThemeSeason::Winter, ..StoredPrefs::default() });
    a.go(View::Settings);
    draw(&mut a, 100, 30);
    let look = groups().position(|g| g.id == crate::settings_view::Gid::Core(nori_core::settings_pages::SettingsPage::Look)).expect("the look");
    a.settings.jump(look);
    let s = draw(&mut a, 100, 30);
    dump("seasons", &s);
    let buf = LAST.with(|l| l.borrow().clone()).unwrap();
    for (kanji, name, season) in [("春", "Spring", Season::Spring), ("夏", "Summer", Season::Summer), ("秋", "Autumn", Season::Autumn), ("冬", "Winter", Season::Winter)] {
        let y = s.lines().position(|l| l.contains(&format!("{kanji}  {name}"))).unwrap_or_else(|| panic!("{name} missing:\n{s}"));
        let line = s.lines().nth(y).unwrap();
        assert!(!line.contains('●'), "{name} shows no dots: {line}");
        assert_eq!(line.contains('✓'), season == Season::Winter, "only the season worn is ticked: {line}");
        let x = (0..buf.area.width).find(|&x| buf[(x, y as u16)].symbol() == kanji).unwrap();
        assert_eq!(buf[(x, y as u16)].fg, crate::art::argb(season.palette(true).accent), "{name}'s kanji in its accent");
    }
}

/// About credits the core, the terminal's own libraries and the data it fetches, but no typeface or icons:
/// the terminal draws in its own font.
#[test]
fn about_credits_the_libraries_and_data() {
    let mut a = app();
    a.go(View::Settings);
    draw(&mut a, 160, 40);
    let about = groups().position(|g| g.id == crate::settings_view::Gid::About).expect("about");
    a.settings.jump(about);
    let s = draw(&mut a, 160, 200);
    dump("about", &s);
    for heading in ["THE CORE", "THE TERMINAL CLIENT", "DATA"] {
        assert!(s.lines().any(|l| l.trim_start().starts_with(heading)), "{heading} missing:\n{s}");
    }
    for credit in ["rusqlite", "ratatui and crossterm", "cpal", "Wasmtime and Cranelift", "AutoEQ", "LRCLIB", "Beat This!"] {
        assert!(s.contains(credit), "{credit} not credited:\n{s}");
    }
    for absent in ["Literata", "Shippori Mincho", "Iconoir", "Slint"] {
        assert!(!s.contains(absent), "{absent} credited in a terminal:\n{s}");
    }
}

#[test]
fn the_download_folder_can_be_chosen_and_reset() {
    let mut a = app();
    a.go(View::Settings);
    draw(&mut a, 132, 32);
    let data = groups().position(|g| g.id == crate::settings_view::Gid::Core(nori_core::settings_pages::SettingsPage::Data)).unwrap();
    a.settings.jump(data);
    select_row(&mut a, |r| matches!(r, Row::Action { action: crate::settings_view::Act::DownloadFolder(_), .. }));
    let page = draw(&mut a, 132, 32);
    dump("download-folder", &page);
    assert!(page.contains("Download location") && page.contains("App storage"), "{page}");
    for answer in [KeyCode::Esc, KeyCode::Enter] {
        key(&mut a, KeyCode::Enter);
        chars(&mut a, "/Music");
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.pop(), Some(Cmd::CheckDownloadLocation(Some("/Music".into()))));
        let before = a.cmds.len();
        a.handle(Msg::DownloadLocationChecked(Ok((Some("/Music".into()), 0))));
        let dialog = draw(&mut a, 80, 24);
        dump("download-folder-use", &dialog);
        assert_download_folder_warning(&dialog);
        assert!(dialog.contains("Use folder") && !dialog.contains("Move downloads") && !dialog.contains("all profiles"), "{dialog}");
        assert_eq!(a.cmds.len(), before, "wait for confirmation");
        key(&mut a, answer);
        if answer == KeyCode::Esc {
            assert!(a.overlay.is_none() && a.cmds.len() == before);
        }
    }
    assert!(a.overlay.is_none());
    assert_eq!(a.cmds.pop(), Some(Cmd::SetDownloadLocation { parent: Some("/Music".into()), move_existing: false }));
    a.handle(Msg::DownloadLocationSet(Ok(())));
    a.prefs.download_folders.selected = Some("/Music".into());
    a.settings.invalidate();
    let page = draw(&mut a, 132, 32);
    dump("download-folder-selected", &page);
    assert!(page.contains("/Music"), "{page}");

    let before = a.cmds.len();
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.cmds.len() == before);

    for move_existing in [None, Some(false), Some(true)] {
        key(&mut a, KeyCode::Enter);
        for _ in "/Music".chars() {
            key(&mut a, KeyCode::Backspace);
        }
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.pop(), Some(Cmd::CheckDownloadLocation(None)));
        a.handle(Msg::DownloadLocationChecked(Ok((None, 2))));
        let dialog = draw(&mut a, 132, 32);
        dump("download-folder-move", &dialog);
        assert!(!dialog.contains("Other apps can see"), "{dialog}");
        for words in [
            "Move existing downloads?",
            "This includes all profiles.",
            "Downloads in progress will move",
            "once they finish.",
            "Keep in place",
            "Move downloads",
        ] {
            assert!(dialog.contains(words), "{dialog}");
        }
        match move_existing {
            None => key(&mut a, KeyCode::Esc),
            Some(false) => key(&mut a, KeyCode::Enter),
            Some(true) => {
                let (r, _) = a.hits.iter().find(|(_, hit)| *hit == Hit::Row(ListRef::Picker, 1)).expect("move row");
                let (x, y) = (r.x, r.y);
                click(&mut a, x, y);
            }
        }
        assert!(a.overlay.is_none());
        let Some(move_existing) = move_existing else {
            assert_eq!(a.cmds.len(), before, "dismiss leaves the location alone");
            continue;
        };
        assert_eq!(a.cmds.pop(), Some(Cmd::SetDownloadLocation { parent: None, move_existing }));
        if move_existing {
            let busy = draw(&mut a, 132, 32);
            assert!(busy.contains("Moving downloads…"), "{busy}");
            a.handle(Msg::DownloadLocationSet(Err(std::io::ErrorKind::StorageFull.into())));
            let failed = draw(&mut a, 132, 32);
            assert!(failed.contains("Could not move all downloads. Check the storage and free space."), "{failed}");
            assert!(!failed.contains("Moving downloads…"), "{failed}");
        } else {
            a.handle(Msg::DownloadLocationSet(Ok(())));
        }
    }

    a.handle(Msg::DownloadLocationChecked(Ok((None, 0))));
    assert!(a.overlay.is_none());
    assert_eq!(a.cmds.pop(), Some(Cmd::SetDownloadLocation { parent: None, move_existing: false }));
}

fn assert_download_folder_warning(dialog: &str) {
    assert!(dialog.contains("Other apps can see these files. nori manages them and"), "{dialog}");
    assert!(dialog.contains("deletes them when you remove the downloads."), "{dialog}");
}

#[test]
fn the_download_folder_warning_precedes_keep_and_move() {
    let mut a = app();
    a.prefs.download_folders.selected = Some("/Music".into());
    a.go(View::Settings);
    let parent = Some("/Other".to_string());
    for answer in [None, Some(false), Some(true)] {
        let before = a.cmds.len();
        a.handle(Msg::DownloadLocationChecked(Ok((parent.clone(), 2))));
        let dialog = draw(&mut a, 80, 24);
        dump("download-folder-custom-move", &dialog);
        assert_download_folder_warning(&draw(&mut a, 80, 9));
        assert_download_folder_warning(&dialog);
        for words in ["Move existing downloads?", "This includes all profiles.", "once they finish.", "Keep in place", "Move downloads"] {
            assert!(dialog.contains(words), "{dialog}");
        }
        assert_eq!(a.cmds.len(), before, "wait for confirmation");
        if let Some(move_existing) = answer {
            if move_existing {
                key(&mut a, KeyCode::Down);
            }
            key(&mut a, KeyCode::Enter);
            assert_eq!(a.cmds.pop(), Some(Cmd::SetDownloadLocation { parent: parent.clone(), move_existing }));
            a.handle(Msg::DownloadLocationSet(Ok(())));
        } else {
            key(&mut a, KeyCode::Esc);
            assert_eq!(a.cmds.len(), before);
        }
        assert!(a.overlay.is_none());
    }
}

/// Walk every row up to the target, skipping only headings.
fn down_to_setting(a: &mut App, lines: &[Line<'_>], target: usize) {
    for (i, line) in lines.iter().enumerate().take(target + 1).skip(a.settings.row.at + 1) {
        if matches!(line, Line::Row(_)) {
            key(a, KeyCode::Down);
            assert_eq!(a.settings.row.at, i, "next settings row");
        }
    }
    assert_eq!(a.settings.row.at, target);
}

#[test]
fn narrow_settings_keep_the_selected_highlighting_visible() {
    let mut a = app();
    a.go(View::Settings);
    for width in [100, 46, 100] {
        let screen = draw(&mut a, width, 260);
        dump(&format!("highlighting-{width}"), &screen);
        let row = screen.lines().find(|line| line.contains("Prefer highlighting")).expect("highlighting row");
        assert!(row.contains("Syllables"), "missing selection at {width} columns: {row}");
        if width == 100 {
            assert!(row.contains("Lines") && row.contains("Words"));
        }
    }
}

#[test]
fn settings_page() {
    let mut a = app();
    a.go(View::Settings);
    a.settings.set_facts(Facts { devices: vec!["hw:0".into()], ..Facts::default() });
    let s = draw(&mut a, 170, 260);
    dump("settings", &s);
    let pages = a.settings.pages(&a.prefs).to_vec();
    // Only builds configured with a support service have the final group.
    assert_eq!(pages.len(), 11 + usize::from(nori_core::support::support_offered()));
    for (g, page) in groups().zip(&pages) {
        assert!(s.contains(g.title), "{}: group missing", g.title);
        for section in &page.sections {
            if !section.title.is_empty() {
                assert!(s.contains(&section.title.to_uppercase()), "{}: section {} missing", g.title, section.title);
            }
            for row in &section.rows {
                let title = match row {
                    Row::Toggle { title, .. } | Row::Choice { title, .. } | Row::Link { title, .. } | Row::Action { title, .. } => title.trim(),
                    _ => continue,
                };
                assert!(s.contains(title), "{}: {title} missing:\n{s}", g.title);
            }
        }
    }
    // What only a phone can do, or a desk has no use for, is not listed here.
    for phone in ["System audio effects", "Save battery", "Swipe", "Black background", "Covers fetched ahead", "offload", "Search delay", "bitrate cap"] {
        assert!(!s.contains(phone), "{phone} listed in a terminal:\n{s}");
    }
    // The page never rests on a heading; a switch shows its state, and enter asks the core to change it by
    // its own name.
    let lines: Vec<_> = SettingsView::lines(&pages).collect();
    assert!(matches!(lines[a.settings.row.at], Line::Row(_)));
    // ← and → change a choice (AutoMix's mode); here they do not seek.
    let at = lines.iter().position(|l| matches!(l, Line::Row(Row::Choice { target: Target::Setting(name), .. }) if name == "autoMix")).unwrap();
    down_to_setting(&mut a, &lines, at);
    a.cmds.clear();
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.last(), Some(&Cmd::Setting("autoMix".into(), "DJ".into())));
    // A switch further down: enter asks the core to change it by its own name.
    let (at, name) = lines
        .iter()
        .enumerate()
        .skip(at)
        .find_map(|(i, l)| match l {
            Line::Row(Row::Toggle { switch: Switch::Setting(name), on: false, enabled: true, .. }) => Some((i, name.clone())),
            _ => None,
        })
        .unwrap();
    down_to_setting(&mut a, &lines, at);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Setting(name, "true".into())));
    // The output device is the terminal's own: kept for the next start.
    let at = lines.iter().position(|l| matches!(l, Line::Row(Row::Choice { target: Target::Device, .. }))).unwrap();
    key(&mut a, KeyCode::Char('g'));
    down_to_setting(&mut a, &lines, at);
    a.cmds.clear();
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.last(), Some(&Cmd::Device("hw:0".into())));
    // Transparent on stops painting the page.
    let at = lines.iter().position(|l| matches!(l, Line::Row(Row::Toggle { switch: Switch::Transparent, .. }))).unwrap();
    key(&mut a, KeyCode::Char('g'));
    down_to_setting(&mut a, &lines, at);
    a.cmds.clear();
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.last(), Some(&Cmd::Paint(false)));
}

#[test]
fn advanced_output_opens_and_returns_to_sound() {
    let mut a = app_over(StoredPrefs { sound_bypass: true, ..StoredPrefs::default() });
    a.go(View::Settings);
    let sound = draw(&mut a, 136, 70);
    assert!(sound.contains("EQ and effects bypassed") && sound.contains("Target loudness"), "{sound}");
    assert!(!sound.contains("Compressor") && !sound.contains("Volume boost") && !sound.contains("Sample rate limit"), "{sound}");

    select_row(&mut a, |r| matches!(r, Row::Link { title, .. } if title == "Advanced"));
    let at = a.settings.row.at;
    key(&mut a, KeyCode::Enter);
    let advanced = draw(&mut a, 100, 25);
    assert!(advanced.contains("Sample rate limit") && !advanced.contains("Target loudness"), "{advanced}");
    select_row(&mut a, |r| matches!(r, Row::Choice { target: Target::Setting(n), .. } if n == "compressor"));
    assert!(a.settings.step(true).is_empty(), "compressor is bypassed");
    select_row(&mut a, |r| matches!(r, Row::Slider { target: Target::Level(_), .. }));
    assert!(a.settings.step(true).is_empty(), "volume boost is bypassed");
    select_row(&mut a, |r| matches!(r, Row::Toggle { switch: Switch::Setting(n), .. } if n == "soundBypass"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Setting("soundBypass".into(), "false".into())));
    key(&mut a, KeyCode::Esc);
    assert!(!a.settings.deep());
    assert_eq!(a.settings.row.at, at);
}

#[test]
fn load_error_shown() {
    let mut a = app();
    a.go(View::Albums);
    a.handle(Msg::Data(albums_req(), Err("The server did not answer: HTTP 522".into())));
    let s = draw(&mut a, 120, 24);
    assert!(s.contains("Could not load this page") && s.contains("HTTP 522") && s.contains("R tries again"), "{s}");
    dump("error", &s);
    a.cmds.clear();
    key(&mut a, KeyCode::Char('R'));
    assert!(a.cmds.contains(&Cmd::Load(albums_req())));
    a.unreachable = Some("The server did not answer: HTTP 522".into());
    let s = draw(&mut a, 120, 24);
    assert!(s.contains("unreachable"), "{s}");
}

/// A list is read again each time it is opened: it shows as it was until the answer, and one that failed
/// tries again by itself, as does the page in view once the network is back.
#[test]
fn a_list_come_back_to_is_read_again() {
    let mut a = app();
    let playlists = |names: &[&str]| {
        let mine = names.iter().map(|n| nori_core::Playlist { id: n.to_string(), name: n.to_string(), ..Default::default() }).collect();
        Msg::Data(Req::Playlists, Ok(Data::Playlists(nori_core::browse::SplitPlaylists { mine, shared: Vec::new() })))
    };
    let ask = Cmd::Load(Req::Playlists);
    a.go(View::Playlists);
    a.handle(playlists(&["Morning"]));
    a.go(View::Home);
    a.cmds.clear();
    a.go(View::Playlists);
    assert!(a.cmds.contains(&ask) && draw(&mut a, 120, 24).contains("Morning"));
    a.handle(Msg::Data(Req::Playlists, Err("HTTP 522".into())));
    assert!(draw(&mut a, 120, 24).contains("Morning"), "a refresh that fails leaves the list");
    a.handle(playlists(&["Morning", "Evening"]));
    assert!(draw(&mut a, 120, 24).contains("Evening"));

    a.go(View::Genres);
    a.handle(Msg::Data(Req::Genres, Err("HTTP 522".into())));
    a.cmds.clear();
    a.handle(Msg::NetworkBack);
    assert!(a.cmds.contains(&Cmd::Load(Req::Genres)), "what failed is asked for again");
    a.handle(Msg::Data(Req::Genres, Err("HTTP 522".into())));
    a.go(View::Home);
    a.cmds.clear();
    a.go(View::Genres);
    assert!(a.cmds.contains(&Cmd::Load(Req::Genres)));
    assert!(!draw(&mut a, 120, 24).contains("Could not load this page"));
    a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(Vec::new()))));
    a.cmds.clear();
    a.handle(Msg::NetworkBack);
    assert!(a.cmds.is_empty(), "nothing failed");
}

#[test]
fn queue_panel_editing() {
    let mut a = app();
    a.queue = Some(queue_of(5, 1));
    key(&mut a, KeyCode::Char('Q'));
    assert_eq!((a.full, a.panel, a.focus), (true, Panel::Queue, Focus::Panel));
    a.queue_next = (3, 1930);
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("▶ Song 1") && s.contains("Playing next  3 songs · 32:10") && s.contains("Clear   Save") && s.contains("Shuffle   Repeat") && s.contains("c clear") && s.contains("w save"), "{s}");
    dump("queue", &s);
    a.queue_from = Some("Blue".into());
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Playing next  From Blue") && !s.contains("3 songs"), "the album what plays next comes from, in place of its size: {s}");
    assert_eq!(a.queue_sel.at, 1, "the queue opens on the song playing");
    let sent = a.cmds.len();
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.len(), sent, "the song playing is not taken out");
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Remove(2)));
    key(&mut a, KeyCode::Char('u'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Undo), "u puts it back");
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Clear), "c clears what plays after");
    let s = draw(&mut a, 160, 30);
    assert!(!s.contains("Previous queue") && !s.contains("Restore"), "nothing to restore: {s}");
    key(&mut a, KeyCode::Char('z'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Clear));
    a.queue.as_mut().unwrap().previous = Some(nori_core::PreviousQueue { id: 7, songs: 14, ..Default::default() });
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Previous queue · 14 songs") && s.contains("z Restore") && s.contains("▶ Song 1"), "{s}");
    key(&mut a, KeyCode::Char('z'));
    assert_eq!(a.cmds.last(), Some(&Cmd::RestoreQueue(7)), "z takes it back");
    key(&mut a, KeyCode::Char('v'));
    assert_eq!(a.cmds.last(), Some(&Cmd::DismissQueue(7)), "v lets it go");
    key(&mut a, KeyCode::Char('w'));
    let ids: Vec<String> = (0..5).map(|i| format!("s{i}")).collect();
    assert!(matches!(&a.overlay, Some(Overlay::Picker { target: Target::Playlist { songs, .. }, .. }) if songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>() == ids), "w offers the whole queue to a playlist");
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('K'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Move(2, 1)));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Jump(1)));
    key(&mut a, KeyCode::Char('s'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Shuffle(true)));
    let q = &mut a.queue.as_mut().unwrap().view;
    q.shuffle = true;
    q.order = vec![1, 4, 0, 3, 2];
    key(&mut a, KeyCode::Char('J'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Move(4, 0)));
    key(&mut a, KeyCode::Char('r'));
    assert_eq!(a.cmds.last(), Some(&Cmd::CycleRepeat));
    // Q again goes back to the page, which has the keys.
    key(&mut a, KeyCode::Char('Q'));
    assert_eq!((a.full, a.focus), (false, Focus::Main));
}

/// Clear is offered only while songs follow the one playing, and never to a jam guest.
#[test]
fn queue_clear_needs_songs_after() {
    let mut a = app();
    a.queue = Some(queue_of(3, 2));
    key(&mut a, KeyCode::Char('Q'));
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Shuffle   Repeat") && !s.contains("Clear"), "{s}");
    let sent = a.cmds.len();
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(a.cmds.len(), sent, "nothing after the song playing");
}

/// Autoplay and AutoMix head the queue as Android's pills, lit while on; e and y open their choices, as
/// Settings does, and a jam guest has neither.
#[test]
fn queue_offers_automix_and_autofill() {
    use nori_core::settings::{AutoFillKind, AutoMixMode};
    let mut a = app();
    let p = StoredPrefs { auto_mix: AutoMixMode::Off, auto_fill: Some(AutoFillKind::Songs), ..a.prefs.clone() };
    a.prefs_changed(p.clone(), p);
    a.queue = Some(queue_of(3, 0));
    key(&mut a, KeyCode::Char('Q'));
    let s = draw(&mut a, 160, 30);
    dump("queue-settings", &s);
    assert!(s.contains("y Autoplay   e AutoMix") && s.contains("Shuffle   Repeat"), "{s}");
    key(&mut a, KeyCode::Char('e'));
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("no choices") };
    assert_eq!(options.iter().map(|o| o.1.as_str()).collect::<Vec<_>>(), ["OFF", "DJ"]);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::QueueSetting("autoMix".into(), "DJ".into())));
    key(&mut a, KeyCode::Char('y'));
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("no choices") };
    assert_eq!(options.iter().map(|o| o.1.as_str()).collect::<Vec<_>>(), ["OFF", "SONGS", "ALBUMS"]);
    key(&mut a, KeyCode::Esc);
    // While another device plays the queue, they are that device's.
    let on = |a: &App| a.queue_settings().into_iter().map(|(_, on)| on).collect::<Vec<_>>();
    assert_eq!(on(&a), [false, true]);
    a.devices.active = Some(("phone".into(), "Phone".into()));
    a.devices.modes = Some(nori_core::settings_model::QueueModes { auto_mix: "DJ".into(), auto_fill: "OFF".into() });
    assert_eq!(on(&a), [true, false]);
    key(&mut a, KeyCode::Char('e'));
    let Some(Overlay::Picker { options, sel, .. }) = &a.overlay else { panic!("no choices") };
    assert_eq!(options[sel.at].0, "DJ");
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::QueueSetting("autoMix".into(), "OFF".into())));
    a.devices.modes = None;
    assert!(a.queue_settings().is_empty(), "a device that doesn't tell them");
    a.devices.active = None;
    a.rules.asks = true;
    let s = draw(&mut a, 160, 30);
    assert!(!s.contains("e AutoMix"), "a guest's queue is the host's:\n{s}");
}

/// A song without an album's name is called a single when it has a release to open, else nothing.
#[test]
fn full_player_names_a_single() {
    let cases = [(Some("al-1"), "Artist · Single"), (None, "Artist")];
    for (album_id, line) in cases {
        let mut a = app();
        a.heard(Some(Song { album: String::new(), album_id: album_id.map(Into::into), ..song("s1", "First", 200) }));
        key(&mut a, KeyCode::Char('P'));
        let s = draw(&mut a, 170, 40);
        assert!(s.contains(line) && (album_id.is_some() || !s.contains("Single")), "{album_id:?}:\n{s}");
    }
}

#[test]
fn full_player_shows_the_song_and_the_mix() {
    let mut a = app();
    let next = song("s2", "Second", 180);
    a.shared.register(vec![next.clone()]);
    a.heard(Some(Song { year: 2020, suffix: "flac".into(), ..song("s1", "First", 200) }));
    a.now.state = State::Playing;
    a.now.mixing = true;
    a.transition = Some(nori_core::automix::planner::TransitionNote {
        outgoing_id: ItemKey::own("s1"),
        incoming_id: ItemKey::own("s2"),
        kind: nori_core::automix::planner::TransitionKind::BeatMatched,
        start_ms: 190_000,
        duration_ms: 8_000,
        tempo_ratio: 1.02,
        reason: "bars aligned".into(),
    });
    assert!(!a.transition_shown(), "nothing to say about it on a page");
    // F: the player over the whole window.
    key(&mut a, KeyCode::Char('F'));
    assert!(a.full && a.lyrics_shown() && a.transition_shown());
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("First") && s.contains("Mixing into the next") && s.contains("beat-matched") && s.contains("Next: “Second”") && s.contains("FLAC"), "{s}");
    assert!(!s.contains("Listen now") && !s.contains("Albums"), "the player replaces the page and its tabs:\n{s}");
    dump("full", &s);
    dump("full-80x24", &draw(&mut a, 80, 24));
    key(&mut a, KeyCode::Esc);
    assert!(!a.full);
    // P: the song alone; the panels' names switch.
    key(&mut a, KeyCode::Char('P'));
    assert_eq!((a.full, a.panel), (true, Panel::Playing));
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("First") && s.contains("Mixing into the next") && s.lines().next().unwrap().starts_with(" Playing  Queue  Lyrics") && !s.contains("Looking for lyrics"), "the song alone:\n{s}");
    dump("full-playing", &s);
    let queue = hit_rect(&a, Hit::Button(Button::Panel(Panel::Queue)));
    click(&mut a, queue.x + 1, queue.y);
    assert_eq!(a.panel, Panel::Queue);
    key(&mut a, KeyCode::Esc);
    draw(&mut a, 170, 40);
    // The last: the song's title opens the full player too.
    let full = a.hits.iter().rev().find(|h| h.1 == Hit::Button(Button::Full)).expect("full screen").0;
    click(&mut a, full.x + 1, full.y);
    assert_eq!((a.full, a.panel), (true, Panel::Queue), "full screen opens on the panel last shown");
}

#[test]
fn full_player_mix_replaces_art_and_seeks_the_displayed_pair() {
    use nori_host::player::MixSource;
    let mut a = app();
    let mut art = crate::art::Art::new(ratatui_image::picker::Picker::halfblocks());
    let pixels = (0..4096).flat_map(|i| {
        let (x, y) = (i % 64 - 32i32, i / 64 - 32);
        if x * x + y * y < 16 * 16 { [242, 154, 109, 255] } else { [35, 29, (86 + y) as u8, 255] }
    }).collect();
    art.put("sky".into(), &std::sync::Arc::new(nori_covers::memory::Image { width: 64, height: 64, pixels }));
    let first = Song { cover_art: Some("sky".into()), artist: "Violet Hours".into(), album: "Night Drive".into(), suffix: "flac".into(), ..song("a", "Satellite", 240) };
    a.heard(Some(first.clone()));
    a.now.position_ms = 102_000;
    a.now.state = State::Paused;
    key(&mut a, KeyCode::Char('P'));
    let before = draw_with(&mut a, 60, 38, Some(&mut art));
    assert!(!before.contains("∿"));
    dump("before", &before);
    key(&mut a, KeyCode::Char('W'));
    assert!(!a.player_mix.open);

    a.effective.auto_mix = nori_core::settings::AutoMixMode::Dj;
    let (from, to) = (ItemKey::own("a"), ItemKey::own("b"));
    a.shared.set(vec![from.clone(), to.clone(), from.clone()], Some(0), false, None);
    a.shared.register(vec![first, song("b", "Daybreak", 180)]);
    a.shared.window();
    let (one, two, again) = a.shared.playlist(|list| (list.seqs()[0], list.seqs()[1], list.seqs()[2]));
    let plan = nori_core::automix::plan::plan(None, None, 240_000, 180_000, &Default::default());
    a.shared.planner.handed(&from, &to, &plan);
    a.shared.planner.plan_for(&from, one).unwrap();
    a.now.mix_out = Some(nori_engine::MixSpan { start_ms: plan.out_start_ms, length_ms: plan.duration_ms });
    let source = MixSource { index: 0, seq: Some(one), revision: a.shared.rev(), span: a.now.mix_out, live_from: None };
    assert!(source.summary(&a.shared).is_some());
    assert!(MixSource { seq: Some(again), ..source }.summary(&a.shared).is_none());
    a.transition = a.shared.transition_notes(Some(0), &from, false).0;
    a.player_mix.source = Some(source);
    draw(&mut a, 80, 24);
    let without_art = hit_rect(&a, Hit::Button(Button::Mix));
    let planned = draw_with(&mut a, 60, 38, Some(&mut art));
    assert!(planned.contains("∿ Mix  W"), "{planned}");
    dump("planned", &planned);
    let button = hit_rect(&a, Hit::Button(Button::Mix));
    click(&mut a, button.x, button.y);
    assert!(a.player_mix.open);
    let mut view = source.screen(&a.shared, None).unwrap().mix.unwrap();
    // Supply two peak envelopes without decoding audio.
    view.outgoing.bpm = 124;
    view.incoming.bpm = 122;
    view.outgoing.wave = (0..44).map(|i| ((160 + i * 31 % 96) * (44 - i) / 44) as u8).collect();
    view.incoming.wave = view.outgoing.wave.iter().rev().copied().collect();
    a.player_mix.view = Some(Box::new(view));
    let compact = draw(&mut a, 80, 24);
    assert_eq!(hit_rect(&a, Hit::Button(Button::Mix)), without_art, "without a cover the button must stay under the pointer");
    assert!(compact.contains("Volume") && compact.contains("124 BPM"), "{compact}");
    dump("no-art", &compact);
    let open = draw_with(&mut a, 60, 38, Some(&mut art));
    assert!(open.contains("Daybreak") && open.contains("124 BPM") && open.contains("◆") && open.contains("▶"), "{open}");
    dump("open", &open);
    a.now.mixing = true;
    assert_eq!(hit_rect(&a, Hit::Button(Button::Mix)), button);
    a.now.position_ms = plan.out_start_ms + plan.duration_ms / 3;
    a.player_mix.position_ms = Some(a.now.position_ms);
    let live = draw_with(&mut a, 60, 38, Some(&mut art));
    assert!(live.contains("∿ Mixing") && live.contains("┃"), "{live}");
    dump("live", &live);
    let r = a.hits.iter().find(|(_, h)| matches!(h, Hit::MixGraph(_))).unwrap().0;
    click(&mut a, r.x, r.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::SeekMix { from: one, to: two, position: 0.25 }));
    key(&mut a, KeyCode::Esc);
    assert!(a.full && !a.player_mix.open && a.player_mix.view.is_none());
    key(&mut a, KeyCode::Char('W'));
    assert!(a.player_mix.open);
    key(&mut a, KeyCode::Char('W'));
    key(&mut a, KeyCode::Esc);
    assert!(!a.full);
}

#[test]
fn lyrics_panel() {
    use nori_core::lyrics_follow::LyricsNow;
    use nori_core::{LyricLine, LyricWord, Lyrics};
    let mut a = app();
    a.heard(Some(song("s1", "First", 200)));
    key(&mut a, KeyCode::Char('L'));
    a.handle(Msg::Lyrics(LyricsNow::Looking { song: ItemKey::own("s1") }));
    assert!(draw(&mut a, 160, 30).contains("Looking for lyrics"));
    let words = vec![LyricWord { start_ms: 1000, end_ms: 1500, start: 0, end: 5 }, LyricWord { start_ms: 1500, end_ms: 2000, start: 6, end: 11 }];
    let lines = vec![
        LyricLine { start_ms: 1000, end_ms: 2000, text: "Hello world".into(), words, ..Default::default() },
        LyricLine { start_ms: 3000, end_ms: 4000, text: "Second line".into(), ..Default::default() },
    ];
    let pick = nori_core::race::LyricsPick { lyrics: Lyrics { synced: true, word_timed: true, lines, ..Default::default() }, origin: nori_core::lyrics_sources::LyricsOrigin::Server };
    a.handle(Msg::Lyrics(LyricsNow::Shown { song: ItemKey::own("s0"), pick: pick.clone() }));
    assert!(a.lyrics.found().is_none(), "another song's words");
    a.handle(Msg::Lyrics(LyricsNow::Shown { song: ItemKey::own("s1"), pick }));
    let l = a.lyrics.found().unwrap();
    l.advance(1250, true, true);
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Hello world") && s.contains("Second line"), "{s}");
    dump("lyrics", &s);
    // Reading ahead leaves the clock alone. Follow and Esc return to it without a seek.
    key(&mut a, KeyCode::Down);
    let reading = draw(&mut a, 160, 30);
    dump("reading", &reading);
    assert!(reading.contains("Follow lyrics"));
    let button = hit_rect(&a, Hit::Button(crate::app::Button::FollowLyrics));
    let before = a.cmds.len();
    click(&mut a, button.x, button.y);
    assert!(!draw(&mut a, 160, 30).contains("Follow lyrics"));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Esc);
    assert!(a.lyrics_shown() && a.lyrics_sel.is_none());
    key(&mut a, KeyCode::Down);
    let (_, since) = a.lyrics_sel.unwrap();
    let until = since + Duration::from_millis(nori_look::lyrics::READING_MS as u64);
    a.tick(until - Duration::from_millis(1));
    assert!(a.lyrics_sel.is_some());
    a.tick(until);
    assert!(a.lyrics_sel.is_none());
    assert_eq!(a.cmds.len(), before);
    // Enter on a line seeks to it.
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(3000)));
    let mut plain = a.lyrics.found().unwrap().pick.clone();
    plain.lyrics.synced = false;
    a.handle(Msg::Lyrics(LyricsNow::Shown { song: ItemKey::own("s1"), pick: plain }));
    key(&mut a, KeyCode::Down);
    a.tick(until + Duration::from_secs(30));
    assert!(a.lyrics_sel.is_some());
    assert!(!draw(&mut a, 160, 30).contains("Follow lyrics"));
}

#[test]
fn backing_vocals_are_drawn_under_their_line() {
    use nori_core::lyrics_follow::LyricsNow;
    use nori_core::{LyricLine, LyricWord, Lyrics};
    let mut a = app();
    a.heard(Some(song("s1", "First", 200)));
    key(&mut a, KeyCode::Char('L'));
    let word = |start_ms, end_ms, start, end| LyricWord { start_ms, end_ms, start, end };
    let lines = vec![
        LyricLine {
            start_ms: 2000,
            end_ms: 7200,
            text: "I was walking home".into(),
            words: vec![word(2000, 2600, 0, 2), word(2600, 3200, 2, 6), word(3200, 5600, 6, 14), word(5600, 6290, 14, 18)],
            backing: "(walking home)".into(),
            backing_words: vec![word(4800, 5400, 0, 9), word(5400, 7200, 9, 14)],
            ..Default::default()
        },
        LyricLine { start_ms: 8000, end_ms: 10000, text: "Hey you".into(), ..Default::default() },
    ];
    let pick = nori_core::race::LyricsPick { lyrics: Lyrics { synced: true, word_timed: true, lines, ..Default::default() }, origin: nori_core::lyrics_sources::LyricsOrigin::Server };
    a.handle(Msg::Lyrics(LyricsNow::Shown { song: ItemKey::own("s1"), pick }));
    a.lyrics.found().unwrap().advance(5900, true, true);
    let s = draw(&mut a, 160, 30);
    let rows: Vec<&str> = s.lines().collect();
    let at = rows.iter().position(|r| r.contains("I was walking home")).unwrap_or_else(|| panic!("{s}"));
    assert!(rows[at + 1].contains("(walking home)") && !s.contains("((walking"), "as the source writes them, under their line:\n{s}");
    dump("lyrics-backing", &s);
}

#[test]
fn equalizer_screen() {
    let mut a = app();
    a.prefs.eq_enabled = true;
    a.prefs.eq_graphic[2] = 12.0;
    a.prefs.eq_graphic[5] = -6.0;
    a.go(View::Equalizer);
    assert_eq!(a.cmds.last(), Some(&Cmd::SoundPage(nori_core::tuning::SoundPage::Equalizer, true)), "the session is told it is in sight");
    let s = draw(&mut a, 160, 44);
    assert!(s.contains("●") && s.contains("0 dB") && s.contains("1k") && s.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)) && s.contains(" Presets ") && !s.contains("▾") && s.contains("OUTPUT") && s.contains("Mono") && s.contains("Limiter"), "{s}");
    dump("equalizer", &s);
    // ← and → walk the chips and the faders and change nothing; redrawing asks nothing either.
    let before = a.cmds.len();
    for _ in 0..8 {
        key(&mut a, KeyCode::Right);
        draw(&mut a, 160, 44);
    }
    key(&mut a, KeyCode::Left);
    assert_eq!(a.cmds.len(), before, "{:?}", &a.cmds[before..]);
    // ↑ on a fader raises its band half a decibel.
    let rows = crate::settings_view::eq_rows(&a.prefs);
    let first = rows.iter().position(|r| matches!(r, crate::settings_view::EqRow::Slider(0))).unwrap();
    for _ in first..a.eq_sel.at {
        key(&mut a, KeyCode::Left);
    }
    assert_eq!(a.eq_sel.at, first);
    key(&mut a, KeyCode::Up);
    assert_eq!(a.cmds.last(), Some(&Cmd::Graphic(0, 0.5)));
    // A band's point dragged to the top of the curve is at the top of the range; it stays at its frequency.
    draw(&mut a, 160, 44);
    let point = hit_rect(&a, Hit::Row(ListRef::Eq, first + 3));
    let m = |kind, x, y| Msg::Mouse(MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE }, moment());
    a.handle(m(MouseEventKind::Down(MouseButton::Left), point.x + 1, point.y));
    assert_eq!(a.eq_sel.at, first + 3, "pressed, the point is chosen");
    a.handle(m(MouseEventKind::Drag(MouseButton::Left), point.x + 30, a.eq_plot.y));
    a.handle(m(MouseEventKind::Up(MouseButton::Left), point.x + 30, a.eq_plot.y));
    let reach = nori_core::dsp::CURVE_DB.min(nori_core::settings::EQ_RANGES.gain.max);
    assert!(matches!(a.cmds.last(), Some(Cmd::Graphic(3, db)) if (db - reach).abs() <= 1.0), "{:?}", a.cmds.last());
    // A click on a switch switches it.
    let on = hit_rect(&a, Hit::Row(ListRef::Eq, 0));
    click(&mut a, on.x + 2, on.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Setting("eq".into(), "false".into())));
    // Leaving it says so, and going on to Settings shows its Sound group before the equalizer leaves.
    a.cmds.clear();
    a.go(View::Settings);
    use nori_core::tuning::SoundPage;
    assert_eq!(a.cmds[..2], [Cmd::SoundPage(SoundPage::Sound, true), Cmd::SoundPage(SoundPage::Equalizer, false)], "{:?}", a.cmds);
    a.cmds.clear();
    a.go(View::Home);
    assert_eq!(a.cmds.iter().filter(|c| matches!(c, Cmd::SoundPage(..))).collect::<Vec<_>>(), [&Cmd::SoundPage(SoundPage::Sound, false)]);
    a.cmds.clear();
    a.go(View::Albums);
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::SoundPage(..))), "{:?}", a.cmds);
    a.go(View::Equalizer);
    // The parametric one draws its own bands, and d takes the one chosen out.
    let mut p = StoredPrefs { eq_enabled: true, eq_mode: nori_core::settings::EqMode::Parametric, ..StoredPrefs::default() };
    p.eq_bands = (0..3).map(|i| nori_core::settings::SoundBand { kind: nori_core::EqKind::Peaking, freq: 100.0 * 10f32.powi(i), gain_db: 0.0, q: 1.0, channel: nori_core::settings::BandChannel::Both }).collect();
    a.prefs_changed(p.clone(), p);
    a.go(View::Equalizer);
    let s = draw(&mut a, 160, 44);
    assert!(s.contains("Add band") && s.contains("Parametric"), "{s}");
    let rows = crate::settings_view::eq_rows(&a.prefs);
    a.eq_sel.at = rows.iter().position(|r| matches!(r, crate::settings_view::EqRow::Band(1))).unwrap();
    let s = draw(&mut a, 160, 44);
    assert!(s.contains("1k  +0.0 dB  ·  Peak  ·  Q 1.00  ·  both sides"), "the chosen band in words: {s}");
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Sound(crate::app::SoundToolCmd::RemoveBand(1))));
    let band = |a: &App| match a.cmds.last() {
        Some(Cmd::Band(1, b)) => *b,
        other => panic!("{other:?}"),
    };
    // [ ] move it along the scale, } narrows it, t and c give it the next kind and side.
    key(&mut a, KeyCode::Char(']'));
    assert!(band(&a).freq > 1000.0 && band(&a).freq < 1300.0, "{:?}", band(&a));
    key(&mut a, KeyCode::Char('['));
    assert!(band(&a).freq < 1000.0, "{:?}", band(&a));
    key(&mut a, KeyCode::Char('}'));
    assert!(band(&a).q > 1.0, "{:?}", band(&a));
    key(&mut a, KeyCode::Char('t'));
    assert_eq!(band(&a).kind, nori_core::EqKind::LowShelf);
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(band(&a).channel, nori_core::settings::BandChannel::Left);
    // A point dragged moves both its frequency and its gain.
    let point = hit_rect(&a, Hit::Row(ListRef::Eq, a.eq_sel.at));
    a.handle(m(MouseEventKind::Down(MouseButton::Left), point.x + 1, point.y));
    a.handle(m(MouseEventKind::Drag(MouseButton::Left), point.x + 12, a.eq_plot.y + 1));
    assert!(band(&a).freq > 1500.0 && band(&a).gain_db > 6.0, "{:?}", band(&a));
    a.handle(m(MouseEventKind::Up(MouseButton::Left), point.x + 12, a.eq_plot.y + 1));
    // A click on the curve away from the points adds a band there.
    let plot = a.eq_plot;
    click(&mut a, plot.x + plot.width - 3, plot.y + plot.height - 2);
    assert!(matches!(a.cmds.last(), Some(Cmd::Sound(crate::app::SoundToolCmd::AddBand(freq, gain))) if *freq > 12_000.0 && *gain < -6.0), "{:?}", a.cmds.last());
}

/// On a terminal too short for the whole equalizer, walking every control keeps the one selected on
/// screen: the page scrolls to it instead of dropping the curve or the band being edited.
#[test]
fn equalizer_keeps_the_selected_control_in_sight() {
    use crate::settings_view::EqRow;
    for mode in [nori_core::settings::EqMode::Graphic, nori_core::settings::EqMode::Parametric] {
        let mut a = app();
        let mut p = StoredPrefs { eq_enabled: true, eq_mode: mode, limiter: true, eq_preamp_db: Some(-2.0), ..StoredPrefs::default() };
        p.eq_bands = (0..3).map(|i| nori_core::settings::SoundBand { kind: nori_core::EqKind::Peaking, freq: 100.0 * 10f32.powi(i), gain_db: 0.0, q: 1.0, channel: nori_core::settings::BandChannel::Both }).collect();
        a.prefs_changed(p.clone(), p);
        a.go(View::Equalizer);
        let rows = crate::settings_view::eq_rows(&a.prefs);
        for (i, row) in rows.iter().enumerate() {
            let s = draw(&mut a, 100, 16);
            assert_eq!(a.eq_sel.at, i);
            assert!(a.hits.iter().any(|(_, h)| *h == Hit::Row(ListRef::Eq, i)), "{row:?} is off screen:\n{s}");
            if let Some((band, _)) = row.band(&a.prefs) {
                assert!(s.contains(crate::text::band_line(&a.prefs, band).as_str()), "{row:?}'s words are off screen:\n{s}");
            }
            key(&mut a, KeyCode::Right);
        }
        // Back at the top, the bar and the switch are where they were.
        for i in (0..rows.len() - 1).rev() {
            key(&mut a, KeyCode::Left);
            assert_eq!(a.eq_sel.at, i);
        }
        let s = draw(&mut a, 100, 16);
        assert!(s.contains("Graphic  Parametric") && a.hits.iter().any(|(_, h)| *h == Hit::Row(ListRef::Eq, rows.iter().position(|r| *r == EqRow::Reset).unwrap())), "{s}");
    }
}

/// Reset asks first when it would discard bands or a pre-amp set by hand, and does nothing with nothing to
/// reset; saving asks before replacing a profile and keeps a blank name's sheet open; the profiles' list says
/// when there are none and asks before deleting one. Escape goes back a step.
#[test]
fn equalizer_sheets() {
    use crate::settings_view::EqRow;
    let mut a = app();
    a.prefs.eq_enabled = true;
    a.prefs.eq_graphic[2] = 4.0;
    a.go(View::Equalizer);
    let at = |a: &App, row: EqRow| crate::settings_view::eq_rows(&a.prefs).iter().position(|r| *r == row).unwrap();
    a.eq_sel.at = at(&a, EqRow::Reset);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, cmd, .. }) if title == "Reset the graphic equalizer?" && **cmd == Cmd::Sound(crate::app::SoundToolCmd::ResetBands)), "asked first");
    key(&mut a, KeyCode::Esc);
    // Flat with the pre-amp automatic, there is nothing to reset.
    a.prefs.eq_graphic[2] = 0.0;
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.cmds.is_empty(), "{:?}", a.cmds);
    // A pre-amp set by hand is something to discard.
    a.prefs.eq_preamp_db = Some(-3.0);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { .. })), "a manual pre-amp is asked about");
    key(&mut a, KeyCode::Esc);

    let studio = nori_core::SoundProfile { name: "Studio".into(), sound: nori_core::settings::StoredPrefs::default().sound(), outputs: vec!["USB: K3".into()] };
    a.eq_sel.at = at(&a, EqRow::SaveAs);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Input { title, text, .. }) if title == "Save the sound as…" && text.is_empty()));
    assert_eq!(a.cmds.last(), Some(&Cmd::SoundProfiles { open: false }), "the names are read again");
    a.sound_profiles_read(vec![studio.clone()], false);
    assert!(matches!(&a.overlay, Some(Overlay::Input { .. })), "reading the names leaves the sheet");
    key(&mut a, KeyCode::Char(' '));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text == " "), "a blank name saves nothing");
    key(&mut a, KeyCode::Backspace);
    for c in "Studio ".chars() {
        key(&mut a, KeyCode::Char(c));
    }
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, lines, yes, cmd, .. }) if title == "Replace “Studio”?" && yes == "Replace" && lines[0] == "The current sound takes its place. It stays assigned to K3." && **cmd == Cmd::SaveSoundProfile("Studio".into())), "the trimmed name is asked about");
    key(&mut a, KeyCode::Esc);
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text == "Studio") && !a.cmds.contains(&Cmd::SaveSoundProfile("Studio".into())), "Escape goes back to the name");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::SaveSoundProfile("Studio".into())));
    a.sound_profile_unsaved("Studio".into());
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text == "Studio"), "a failed save keeps the name");
    key(&mut a, KeyCode::Esc);
    a.sound_profile_saved("Studio", vec![nori_core::SoundProfile { name: "Bright".into(), ..studio.clone() }, studio.clone()]);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { sel, target: Target::SoundProfile, .. }) if sel.at == 1), "saved, the list shows it");
    key(&mut a, KeyCode::Esc);

    a.eq_sel.at = at(&a, EqRow::Profiles);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::SoundProfiles { open: true }));
    a.sound_profiles_read(Vec::new(), true);
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("No saved profiles") && s.contains("Save the sound as…"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Input { title, .. }) if title == "Save the sound as…"), "Save as from the empty list");
    key(&mut a, KeyCode::Esc);
    a.sound_profiles_read(vec![studio], true);
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("Studio  ·  Used on K3"), "the outputs it is used on: {s}");
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, lines, cmd, .. }) if title == "Delete “Studio”?" && lines[0] == "K3 will stop using it. This can’t be undone." && **cmd == Cmd::DeleteSoundProfile("Studio".into())), "asked first, with its outputs");
    key(&mut a, KeyCode::Esc);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { target: Target::SoundProfile, .. })), "Escape goes back to the list");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::LoadSoundProfile("Studio".into())));
}

#[test]
fn seeking() {
    let mut a = app();
    a.go(View::Songs);
    a.song = Some(song("1", "One", 200));
    a.now = crate::app::Now { state: State::Playing, position_ms: 10_000, at: moment() - Duration::from_secs(5), ..Default::default() };
    // A click in the middle of the seek bar.
    draw(&mut a, 160, 30);
    let bar = hit_rect(&a, Hit::Seek);
    // Read 3 s before the screen took it: shown from when the seek is sent, not from when it was read.
    let read = moment() - Duration::from_secs(3);
    let press = |kind| Msg::Mouse(MouseEvent { kind, column: bar.x + bar.width / 2, row: bar.y, modifiers: KeyModifiers::NONE }, read);
    a.handle(press(MouseEventKind::Down(MouseButton::Left)));
    let sent = Instant::now();
    a.handle(press(MouseEventKind::Up(MouseButton::Left)));
    let Some(&Cmd::Seek(ms)) = a.cmds.last() else { panic!("{:?}", a.cmds) };
    assert!((ms - 100_000).abs() < 3_000, "the middle of the bar: {ms}");
    assert_eq!(a.now.position_ms, ms, "shown at once");
    assert!((sent..=Instant::now()).contains(&a.now.at), "from when the seek was sent, not {:?} before", sent - a.now.at);
    let later = moment() + Duration::from_secs(1);
    a.follow_now(crate::app::Now { state: State::Playing, position_ms: 120_000, at: later, ..Default::default() });
    assert_eq!(a.now.position(later), 120_000);

    a.now.state = State::Paused;
    a.handle(press(MouseEventKind::ScrollUp));
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(125_000)));
    a.handle(press(MouseEventKind::ScrollDown));
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(120_000)));

    // Seek bounds.
    let mut a = app();
    // On a list ← and → seek (on the cards of Home and Albums they move: , and . seek there).
    a.go(View::Songs);
    a.cmds.clear();
    key(&mut a, KeyCode::Right);
    assert!(a.cmds.is_empty(), "nothing playing, nothing to seek");
    a.song = Some(song("1", "One", 200));
    a.now.state = State::Paused;
    a.now.position_ms = 3_000;
    key(&mut a, KeyCode::Left);
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(0)));
    a.handle(Msg::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT)));
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(30_000)));
    a.go(View::Home);
    key(&mut a, KeyCode::Char('.'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Seek(35_000)), ". seeks over the cards too");
}

/// Signed out of a provider, whose seals are kept on this device, an album page and its songs carry
/// the seal, and pressing it seals the item.
#[test]
fn a_signed_out_provider_seals_on_this_device() {
    let mut a = app();
    a.rules = nori_core::browse::ProfileRules { account: false, stars: true, stars_here: true, ..Default::default() };
    a.go(View::Albums);
    a.open_album("yt-al".into(), None);
    let songs = vec![song("yt-1", "One", 200), Song { starred: true, ..song("yt-2", "Two", 200) }];
    a.handle(Msg::Data(Req::Album("yt-al".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("yt-al", "Three"), songs, vec![]))))));
    let s = draw(&mut a, 170, 40);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(s.contains("Three 好") && line("Two").contains('好') && !line("One").contains('好'), "{s}");
    let star = hit_rect(&a, Hit::Button(crate::app::Button::Star));
    click(&mut a, star.x + 1, star.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Star(nori_core::client::Starrable::Album, ItemKey::own("yt-al"), true)));
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::OfferSignIn)));
}

/// A server that refuses the profile's login asks once to sign in again, over its form as it is saved, and
/// says so among the profiles; the question closes once the server takes the login.
#[test]
fn a_refused_login_asks_to_sign_in_again() {
    let mut a = app();
    a.prefs.servers = vec![nori_core::settings::SavedServer { id: "home".into(), name: "Home".into(), url: "http://music.test".into(), user: "ann".into(), ..Default::default() }];
    a.prefs.active_server_id = "home".into();
    let taken = nori_core::browse::profile_rules(false);
    let refused = nori_core::browse::ProfileRules { signed_out: vec!["home".into()], ..taken.clone() };
    a.rules_changed(refused.clone());
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("Sign in to Home") && s.contains("Home signed you out"), "{s}");
    a.rules_changed(taken.clone());
    assert!(a.overlay.is_none(), "taken again");

    a.rules_changed(refused.clone());
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::EditProfile("home".into())));
    a.rules_changed(refused);
    assert!(a.overlay.is_none(), "asked once");
    a.go(View::Settings);
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("ann · signed out · in use"), "{s}");
    a.edit_profile("home");
    assert!(a.view == View::Login && a.login.typed.url == "http://music.test" && a.login.typed.user == "ann");
}

fn account(user: &str, why: SignInWhy) -> Overlay {
    use nori_core::providers::SignIn;
    let mut flow = nori_core::providers::flow::SignInFlow::default();
    flow.on(nori_core::providers::flow::SignInEvent::Offer { why });
    let ways = vec![SignIn::WebPage { start_url: "https://a.example/sign-in".into() }];
    Overlay::Account { kind: nori_core::settings::ServerKind::Plugin { id: "dev.example.music".into() }, ways, user: user.into(), pasting: false, text: String::new(), flow, no_window: None }
}

/// The account sheet signs in with the provider's page, or with cookies pasted; an ended session's can
/// be told not to come back; a signed-in one signs out.
#[test]
fn the_account_sheet_signs_in_and_out() {
    let mut a = app();
    a.overlay = Some(account("", SignInWhy::Ended));
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("Sign in to dev.example.music") && s.contains("dev.example.music signed you out") && s.contains("don't show again"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignInWindow)) && matches!(&a.overlay, Some(Overlay::Account { flow, .. }) if flow.busy()));
    key(&mut a, KeyCode::Char('p'));
    assert!(matches!(a.overlay, Some(Overlay::Account { pasting: false, .. })), "no keys while the window is open");
    a.handle(Msg::SignedIn(nori_core::providers::SignInResult::Refused));
    assert!(draw(&mut a, 100, 30).contains("didn't accept"));

    key(&mut a, KeyCode::Char('p'));
    a.handle(Msg::Paste("SID=x; SAPISID=y".into()));
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("1. In a private browser window, sign in to dev.example.music.") && s.contains("https://nori.fm/paste") && !s.contains("SAPISID"), "the steps show, pasted cookies stay hidden:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignIn(c)) if c == "SID=x; SAPISID=y"));
    a.handle(Msg::SignedIn(nori_core::providers::SignInResult::SignedIn { name: "Ann".into() }));
    assert!(a.overlay.is_none());

    a.overlay = Some(account("", SignInWhy::Blocked));
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("dev.example.music is blocking playback without an account.") && !s.contains("don't show again"), "{s}");

    a.overlay = Some(account("", SignInWhy::Ended));
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(a.cmds.last(), Some(Cmd::StopReminding)) && a.overlay.is_none());

    a.overlay = Some(account("Ann", SignInWhy::Asked));
    assert!(draw(&mut a, 100, 30).contains("Signed in as Ann"));
    key(&mut a, KeyCode::Char('d'));
    assert!(a.overlay.is_some(), "only an ended session's sheet can be quieted");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignOut)) && a.overlay.is_none());
}

#[test]
fn jellyfin_quick_connect_keeps_pasted_cookies_out_of_search() {
    let mut a = app();
    a.view = View::Home;
    let mut sheet = account("", SignInWhy::Asked);
    let Overlay::Account { kind, ways, .. } = &mut sheet else { unreachable!() };
    *kind = nori_core::settings::ServerKind::Jellyfin;
    *ways = vec![nori_core::providers::SignIn::Code];
    a.overlay = Some(sheet);

    key(&mut a, KeyCode::Char('p'));
    a.handle(Msg::Paste("SID=x; SAPISID=y".into()));
    assert!(matches!(&a.overlay, Some(Overlay::Account { pasting: false, text, .. }) if text.is_empty()));
    assert_eq!(a.view, View::Home);
    assert!(a.search.text.is_empty() && !a.cmds.iter().any(|c| matches!(c, Cmd::SearchTyped(_))));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignInCode)));
}

/// A provider offering a code first: enter asks for one, the sheet shows it with its page while it is
/// checked, and once it expired enter asks for a new one; signed in, the sheet closes.
#[test]
fn the_account_sheet_signs_in_with_a_code() {
    use nori_core::providers::code::SignInCode;
    use nori_core::providers::flow::SignInEvent;
    use nori_core::providers::SignIn;
    let mut a = app();
    let Overlay::Account { kind, user, pasting, text, flow, no_window, .. } = account("", SignInWhy::Asked) else { unreachable!() };
    a.overlay = Some(Overlay::Account { kind, ways: vec![SignIn::Code, SignIn::WebPage { start_url: "https://a.example".into() }, SignIn::Paste], user, pasting, text, flow, no_window });
    assert!(draw(&mut a, 100, 30).contains("enter get a code · w sign-in window"));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignInCode)) && a.checks_code());
    assert!(draw(&mut a, 100, 30).contains("Getting a code"));
    let code = SignInCode { code: "AB12".into(), url: "https://a.example/activate/AB12".into() };
    a.handle(Msg::CodeStep { code: 1, event: SignInEvent::CodeShown { code } });
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("https://a.example/activate/AB12") && s.contains("AB12") && s.contains("Waiting for you to allow it"), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.is_empty(), "no new code while this one is checked");
    assert!(s.contains("l copy link") && s.contains("o open in browser"), "{s}");
    key(&mut a, KeyCode::Char('l'));
    assert!(matches!(a.cmds.pop(), Some(Cmd::CopyLink(url)) if url == "https://a.example/activate/AB12"));
    key(&mut a, KeyCode::Char('o'));
    assert!(matches!(a.cmds.pop(), Some(Cmd::OpenSignInLink(url)) if url == "https://a.example/activate/AB12"));
    a.handle(Msg::Note { text: tr("Couldn’t open the browser. Copy the link to open it yourself.").into(), error: true });
    let failed = draw(&mut a, 100, 30);
    assert!(failed.contains("Couldn’t open the browser") && failed.contains("l copy link") && a.checks_code(), "{failed}");
    a.handle(Msg::CodeStep { code: 1, event: SignInEvent::CodeExpired });
    assert!(!a.checks_code() && draw(&mut a, 100, 30).contains("This code expired"));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SignInCode)) && a.checks_code(), "a new code");
    a.handle(Msg::SignedIn(nori_core::providers::SignInResult::SignedIn { name: "Ann".into() }));
    assert!(a.overlay.is_none() && !a.checks_code());
}

#[test]
fn cookie_paste_keeps_the_link_when_the_window_fails() {
    use nori_core::providers::flow::SignInEvent;
    let mut a = app();
    let mut sheet = account("", SignInWhy::Asked);
    let Overlay::Account { flow, .. } = &mut sheet else { unreachable!() };
    flow.on(SignInEvent::Open { start: Some("https://a.example/continue".into()) });
    flow.on(SignInEvent::Sent);
    a.overlay = Some(sheet);
    a.sign_in_window_failed(crate::app::NoWindow::Unavailable);
    let s = draw(&mut a, 100, 30);
    assert!(s.contains("sign-in window couldn't open") && s.contains("https://a.example/continue") && s.contains("ctrl-l copy link"), "{s}");
    a.handle(Msg::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL)));
    assert!(matches!(a.cmds.pop(), Some(Cmd::CopyLink(url)) if url == "https://a.example/continue"));
    a.handle(Msg::Paste("SID=xyz".into()));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.pop(), Some(Cmd::SignIn(cookies)) if cookies == "SID=xyz"));
}

#[test]
fn star_marks_from_the_core_redraw_the_seals() {
    let mut a = app();
    a.go(View::Songs);
    // "Theirs" is song 1 of the profile's second account.
    let theirs = Song { source: Some("acct2".into()), ..song("1", "Theirs", 200) };
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(vec![song("1", "One", 200), Song { starred: true, ..song("2", "Two", 200) }, theirs], false))));
    a.heard(Some(song("1", "One", 200)));
    let s = draw(&mut a, 170, 40);
    let line = |s: &str, name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(!line(&s, "One").contains('好') && line(&s, "Two").contains('好'), "{s}");
    assert!(!seal_filled(&a, crate::app::Button::StarSong), "the player's seal is quiet:\n{s}");
    // Another device stars the song playing and unstars the other; the second account's song 1 is not
    // the song playing.
    star(&mut a, nori_core::client::Starrable::Song, nori_core::ItemKey::own("1"), true);
    star(&mut a, nori_core::client::Starrable::Song, nori_core::ItemKey::own("2"), false);
    let s = draw(&mut a, 170, 40);
    assert!(line(&s, "One").contains('好') && !line(&s, "Two").contains('好') && !line(&s, "Theirs").contains('好'), "the row:\n{s}");
    assert!(seal_filled(&a, crate::app::Button::StarSong), "and the player's seal, filled:\n{s}");
}

/// A row's seal is the core's answer, not its record's flag: a song its source lists among the
/// favourites shows sealed though the list it was read with says otherwise.
#[test]
fn a_row_shows_the_seal_its_source_lists() {
    let mut a = app();
    a.go(View::Songs);
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(vec![song("1", "One", 200), song("2", "Two", 200)], false))));
    let favourites = r#"{"subsonic-response":{"status":"ok","starred2":{"song":[{"id":"2","title":"Two"}]}}}"#;
    block_on(client(&a, favourites).read_now(nori_core::cache_policy::Read::StarredItems)).unwrap();
    a.handle(Msg::Starred);
    let s = draw(&mut a, 170, 40);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(!line("One").contains('好') && line("Two").contains('好'), "{s}");
}

/// A playlist's seal is a favorite as any other: the core keeps it where it can (on this device for the
/// account's own, which a Subsonic server can't star), and the seal fills as it marks it. Another source's playlist of the same id keeps its own.
#[test]
fn a_playlists_seal_is_a_favorite() {
    let mut a = app();
    let own = nori_core::Playlist { id: "pl-1".into(), starred: Some(false), ..Default::default() };
    a.open_playlist(&own);
    let pl = nori_core::PlaylistDetail::new(own.clone(), vec![song("1", "One", 200)]);
    a.handle(Msg::Data(Req::Playlist("pl-1".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(pl), false))));
    draw(&mut a, 170, 40);
    let star = hit_rect(&a, Hit::Button(crate::app::Button::Star));
    click(&mut a, star.x + 1, star.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Star(nori_core::client::Starrable::Playlist, nori_core::Keyed::key(&own), true)));
    star_asked(&mut a);
    draw(&mut a, 170, 40);
    assert!(seal_filled(&a, crate::app::Button::Star), "shown at once");
    let other = nori_core::Playlist { id: "pl-1".into(), source: Some("b".into()), starred: Some(false), ..Default::default() };
    a.open_playlist(&other);
    let at = nori_core::sources::PlaylistAt::Source { source: Some("b".into()) };
    a.handle(Msg::Data(Req::Playlist("pl-1".into(), at), Ok(Data::Playlist(Box::new(nori_core::PlaylistDetail::new(other, vec![song("1", "One", 200)])), false))));
    draw(&mut a, 170, 40);
    assert!(!seal_filled(&a, crate::app::Button::Star), "another source's playlist of the same id");
}

/// A playlist filling in says how many songs it has and that more are on the way, and its rows grow in
/// place as they come.
#[test]
fn a_playlist_filling_in_grows_in_place() {
    use nori_core::browse::PlaylistSongOrder;
    use nori_core::menus::PageAction;
    use nori_core::sources::PlaylistAt;
    let mut a = app();
    open_playlist(&mut a, "long");
    let page = |titles: &[&str], filling: bool| {
        let songs = titles.iter().enumerate().map(|(i, t)| song(&i.to_string(), t, 200)).collect();
        let mut d = nori_core::PlaylistDetail::new(nori_core::Playlist { id: "long".into(), ..Default::default() }, songs);
        d.filling = filling;
        d.total = if filling { 50 } else { d.songs.len() as u32 };
        Msg::Data(Req::Playlist("long".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(d), false)))
    };
    assert!(!draw(&mut a, 170, 40).contains("No songs yet"));
    a.handle(page(&[], true));
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("more on the way") && !s.contains("No songs yet"), "{s}");
    a.handle(page(&[], false));
    a.cmds.clear();
    let s = draw(&mut a, 170, 40);
    chars(&mut a, "xX");
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.is_empty(), "an empty play would cancel a pending one: {:?}", a.cmds);
    assert!(s.contains("No songs yet") && s.contains("Play   Shuffle"), "{s}");
    assert!(!a.hits.iter().any(|(_, hit)| matches!(hit, Hit::Button(Button::PlayAll | Button::ShuffleAll))));
    a.playlist_menu();
    assert!(a.overlay.is_none(), "no play or queue actions on the title either");
    a.handle(page(&["One"], true));
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("50 songs · more on the way") && s.contains("One") && !s.contains("No songs yet"), "{s}");
    for (button, shuffle) in [(Button::PlayAll, false), (Button::ShuffleAll, true)] {
        let r = hit_rect(&a, Hit::Button(button));
        click(&mut a, r.x, r.y);
        assert!(matches!(a.cmds.last(), Some(Cmd::Play { songs, shuffle: mode, .. }) if songs.len() == 1 && *mode == shuffle));
    }
    a.page_act(PageAction::AddToQueue);
    assert!(matches!(a.cmds.last(), Some(Cmd::EnqueueFetch(crate::backend::Fetch::Playlist(id, _), false)) if id == "long"));
    a.handle(page(&["One", "Two"], true));
    key(&mut a, KeyCode::Char('V'));
    a.page_act(PageAction::AddToQueue);
    let order = PlaylistSongOrder { reversed: true, ..PlaylistSongOrder::OWN };
    assert_eq!(a.cmds.last(), Some(&Cmd::EnqueueFetch(crate::backend::Fetch::SortedPlaylist("long".into(), PlaylistAt::Source { source: None }, order), false)));
    a.handle(page(&["One", "Two"], false));
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("Two") && !s.contains("more on the way"), "{s}");
}

#[test]
fn a_service_playlist_removes_the_selected_copy_before_dispatch() {
    use nori_core::settings::{SavedServer, ServerKind};
    use nori_core::sources::{PlaylistAt, PlaylistChange};
    let mut a = app();
    let dir = nori_testdir::TempDir::new("cli-playlist-preview");
    let plugins = fixture_host(&dir, Default::default());
    let core = a.seals.0.as_ref().unwrap();
    core.use_kinds(nori_core::providers::Kinds::with_plugins(plugins));
    core.configure_profile(SavedServer {
        id: "t".into(), kind: ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }, ..Default::default()
    }).unwrap();
    let c = client(&a, AGREED);
    let list = nori_core::Playlist { id: "test-repeat".into(), name: "Evening".into(), ..Default::default() };
    a.open_playlist(&list);
    let songs = vec![song("a", "Cherry", 170), song("b", "Rain", 202), song("a", "Cherry", 170)];
    let detail = nori_core::PlaylistDetail::new(list.clone(), songs);
    let req = Req::Playlist(list.id.clone(), PlaylistAt::Source { source: None });
    a.handle(Msg::Data(req, Ok(Data::Playlist(Box::new(detail), true))));
    let before = draw(&mut a, 106, 22);
    dump("playlist-pending-before", &before);
    assert_eq!(before.matches("Cherry").count(), 2);
    let press = c.prepare_playlist_change(list, PlaylistChange::Edit {
        songs: vec!["a".into(), "b".into(), "a".into()], index: 2, edit: nori_core::menus::PlaylistEdit::Remove,
    });
    a.preview_playlist(&press);
    let after = draw(&mut a, 106, 22);
    dump("playlist-pending-after", &after);
    assert_eq!(after.matches("Cherry").count(), 1);
    assert!(after.find("Cherry") < after.find("Rain"));
    assert!(matches!(a.selected(), Some(Item::Song(v, _)) if v.len() == 2 && v[1].id == "b"));
}

/// A playlist sorted by title shows and plays in that order, keeps it for that playlist, and a row's menu
/// still names the row the playlist holds: only Remove, as Move up and down act on its own order.
#[test]
fn a_sorted_playlist_plays_as_shown_and_removes_its_own_row() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::browse::{PlaylistSongOrder, PlaylistSongSort};
    use nori_core::menus::PlaylistEdit;
    let pl = nori_core::Playlist { id: "own-1".into(), name: "Rain".into(), ..Default::default() };
    let mut a = app();
    a.open_playlist(&pl);
    let songs = vec![song("c", "Cherry", 100), song("a", "Apple", 300), song("b", "Banana", 200)];
    let detail = nori_core::PlaylistDetail::new(pl.clone(), songs.clone());
    a.handle(Msg::Data(Req::Playlist("own-1".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(detail), true))));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("Sort by  Custom order ↑"), "{s}");
    in_order(&s, &["Cherry", "Apple", "Banana"]);
    a.page_act(nori_core::menus::PageAction::AddToQueue);
    assert_eq!(a.cmds.last(), Some(&Cmd::Enqueue(songs.clone(), false)), "a complete playlist needs no fetch");
    // Cherry stays selected while the order changes under it.
    key(&mut a, KeyCode::Char('S'));
    let title = PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: false };
    assert_eq!(a.cmds.last(), Some(&Cmd::Keep(nori_core::browse::playlist_song_order_kept(pl.clone(), title))));
    let s = draw(&mut a, 120, 30);
    dump("terminal-after", &s);
    assert!(s.contains("Sort by  Title ↑"), "{s}");
    in_order(&s, &["Apple", "Banana", "Cherry"]);
    assert!(matches!(a.selected(), Some(Item::Song(v, 2)) if *v == [songs[1].clone(), songs[2].clone(), songs[0].clone()]), "Cherry, third as shown");
    // Banana: shown second, third in the playlist.
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Char('m'));
    let Some(Overlay::Menu { lines, .. }) = &a.overlay else { panic!("no menu") };
    assert!(!lines.iter().any(|l| matches!(l, MenuLine::Act(MenuAct::Edit(PlaylistEdit::MoveUp | PlaylistEdit::MoveDown)))), "{lines:?}");
    let remove = lines.iter().position(|l| *l == MenuLine::Act(MenuAct::Edit(PlaylistEdit::Remove))).expect("Remove offered");
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = remove;
    }
    key(&mut a, KeyCode::Enter);
    let ids = vec!["c".to_string(), "a".into(), "b".into()];
    let change = nori_host::session::PlaylistChange::Edit { songs: ids, index: 2, edit: PlaylistEdit::Remove };
    assert!(a.cmds.contains(&Cmd::EditPlaylist { playlist: pl.clone(), change, said: crate::text::removed_from("Rain") }), "{:?}", a.cmds);
    // A row plays the songs as shown from it, and Play all from the first shown.
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    let shown: Vec<&str> = vec!["a", "b", "c"];
    assert!(matches!(a.cmds.last(), Some(Cmd::Play { songs, start: 1, from: Some(_), .. }) if songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>() == shown), "{:?}", a.cmds);
    key(&mut a, KeyCode::Char('x'));
    assert!(matches!(a.cmds.last(), Some(Cmd::Play { songs, start: 0, .. }) if songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>() == shown), "{:?}", a.cmds);
    let add = hit_rect(&a, Hit::Button(Button::Page(nori_core::menus::PageAction::AddToQueue)));
    click(&mut a, add.x, add.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Enqueue(vec![songs[1].clone(), songs[2].clone(), songs[0].clone()], false)));
    // V turns it around; reopened, the playlist shows the order kept for it.
    key(&mut a, KeyCode::Char('V'));
    assert!(draw(&mut a, 120, 30).contains("Sort by  Title ↓"));
    let Some(Cmd::Keep(kept)) = a.cmds.last().cloned() else { panic!("{:?}", a.cmds) };
    a.prefs.list_prefs.insert(kept.key, kept.value);
    let reopened = crate::app::Page::playlist(pl.clone(), Default::default(), &a.prefs.list_prefs);
    assert!(matches!(reopened, crate::app::Page::Playlist { order, .. } if order == PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: true }));
}

#[test]
fn a_playlist_refresh_retires_a_menu_held_over_duplicate_songs() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::menus::PlaylistEdit;
    let pl = nori_core::Playlist { id: "own-1".into(), name: "Rain".into(), ..Default::default() };
    let mut a = app();
    a.open_playlist(&pl);
    let load = |songs| {
        let detail = nori_core::PlaylistDetail::new(pl.clone(), songs);
        Msg::Data(Req::Playlist(pl.id.clone(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(detail), true)))
    };
    let apple = song("a", "Apple", 300);
    let banana = song("b", "Banana", 200);
    a.handle(load(vec![apple.clone(), apple.clone(), banana.clone()]));
    key(&mut a, KeyCode::Char('S'));
    let remove = |a: &mut App| {
        key(a, KeyCode::Char('m'));
        let Some(Overlay::Menu { lines, sel, .. }) = &mut a.overlay else { panic!("no menu") };
        sel.at = lines.iter().position(|l| *l == MenuLine::Act(MenuAct::Edit(PlaylistEdit::Remove))).unwrap();
    };
    remove(&mut a);
    a.handle(load(vec![apple, banana]));
    assert!(a.overlay.is_none(), "the remaining copy occupies the same row");
    remove(&mut a);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::EditPlaylist { change: nori_host::session::PlaylistChange::Edit { index: 0, songs, .. }, .. }) if songs == &["a", "b"]));
}

/// A playlist of one song offers no order to change to: S leaves it as it is.
#[test]
fn a_playlist_of_one_song_has_no_order_to_pick() {
    let pl = nori_core::Playlist { id: "own-1".into(), name: "Rain".into(), ..Default::default() };
    let mut a = app();
    a.open_playlist(&pl);
    let detail = nori_core::PlaylistDetail::new(pl.clone(), vec![song("a", "Apple", 300)]);
    a.handle(Msg::Data(Req::Playlist("own-1".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(detail), true))));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Keep(_))), "{:?}", a.cmds);
}

/// The account's own playlist: a row's menu moves it or takes it out, the page's renames it; another
/// user's offers neither.
#[test]
fn an_own_playlists_rows_move_and_go() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::menus::PlaylistEdit;
    let pl = nori_core::Playlist { id: "own-1".into(), name: "Rain".into(), ..Default::default() };
    let page = |editable: bool| {
        let mut a = app();
        a.open_playlist(&pl);
        let detail = nori_core::PlaylistDetail::new(pl.clone(), vec![song("1", "One", 200), song("2", "Two", 200), song("3", "Three", 200)]);
        a.handle(Msg::Data(Req::Playlist("own-1".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(detail), editable))));
        draw(&mut a, 170, 40);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Char('m'));
        a
    };
    let lines = |a: &App| match &a.overlay {
        Some(Overlay::Menu { lines, .. }) => lines.clone(),
        _ => panic!("no menu"),
    };
    let mut a = page(true);
    let edits: Vec<MenuLine> = [PlaylistEdit::MoveUp, PlaylistEdit::MoveDown, PlaylistEdit::Remove].map(|e| MenuLine::Act(MenuAct::Edit(e))).into();
    assert!(lines(&a).windows(3).any(|w| w == edits.as_slice()), "{:?}", lines(&a));
    assert!(lines(&a).contains(&MenuLine::Act(MenuAct::EditPlaylist)));
    let up = lines(&a).iter().position(|l| *l == edits[0]).unwrap();
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = up;
    }
    key(&mut a, KeyCode::Enter);
    let songs = vec!["1".to_string(), "2".into(), "3".into()];
    let change = nori_host::session::PlaylistChange::Edit { songs, index: 1, edit: PlaylistEdit::MoveUp };
    assert!(a.cmds.contains(&Cmd::EditPlaylist { playlist: pl.clone(), change, said: "Moved".into() }), "{:?}", a.cmds);
    let mut editor = page(true);
    let server = client(&editor, r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.64.0","playlists":{}}}"#);
    block_on(server.clone().read_now(nori_core::cache_policy::Read::PlaylistList)).unwrap();
    editor.client = std::sync::Arc::downgrade(&server);
    key(&mut editor, KeyCode::Esc);
    draw(&mut editor, 100, 30);
    let title = hit_rect(&editor, Hit::PlaylistTitle);
    editor.handle(Msg::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: title.x, row: title.y, modifiers: KeyModifiers::NONE }, moment()));
    let edit = lines(&editor).iter().position(|l| *l == MenuLine::Act(MenuAct::EditPlaylist)).unwrap();
    if let Some(Overlay::Menu { sel, .. }) = &mut editor.overlay {
        sel.at = edit;
    }
    key(&mut editor, KeyCode::Enter);
    let drawn = draw(&mut editor, 100, 30);
    dump("playlist-editor", &drawn);
    assert!(drawn.contains("Edit playlist") && drawn.contains("Rain"), "{drawn}");
    key(&mut editor, KeyCode::Char('y'));
    key(&mut editor, KeyCode::Tab);
    editor.handle(Msg::Paste("cover.png".into()));
    key(&mut editor, KeyCode::Enter);
    assert!(matches!(editor.cmds.last(), Some(Cmd::PlaylistDetails { playlist, name, picture: Some(path) }) if playlist == &pl && name == "Rainy" && path == "cover.png"));
    let a = page(false);
    assert!(!lines(&a).iter().any(|l| matches!(l, MenuLine::Act(MenuAct::Edit(_) | MenuAct::EditPlaylist))), "{:?}", lines(&a));
}

#[test]
fn buttons() {
    let mut a = app();
    a.go(View::Albums);
    a.open_album("al-3".into(), None);
    let songs = vec![song("1", "One", 200), song("2", "Two", 200)];
    a.handle(Msg::Data(Req::Album("al-3".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-3", "Three"), songs, vec![]))))));
    a.heard(Some(song("1", "One", 200)));
    let s = draw(&mut a, 170, 40);
    assert!(s.contains("Three 好") && s.contains("Download"), "{s}");
    a.cmds.clear();
    let star = hit_rect(&a, Hit::Button(crate::app::Button::Star));
    click(&mut a, star.x + 1, star.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Star(nori_core::client::Starrable::Album, ItemKey::own("al-3"), true)));
    star_asked(&mut a);
    draw(&mut a, 170, 40);
    assert!(seal_filled(&a, crate::app::Button::Star), "shown once the core marked it");
    let down = hit_rect(&a, Hit::Button(crate::app::Button::Page(nori_core::menus::PageAction::Download { act: nori_core::menus::DownloadAct::All })));
    click(&mut a, down.x + 1, down.y);
    assert!(matches!(a.cmds.last(), Some(Cmd::DownloadFetch(crate::backend::Fetch::Album(id, _))) if id == "al-3"));
    // The seal by the song in the player.
    let seal = hit_rect(&a, Hit::Button(crate::app::Button::StarSong));
    click(&mut a, seal.x, seal.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Star(nori_core::client::Starrable::Song, ItemKey::own("1"), true)));
    star_asked(&mut a);
    draw(&mut a, 170, 40);
    assert!(seal_filled(&a, crate::app::Button::Star) && seal_filled(&a, crate::app::Button::StarSong), "the album's and the player's seal are filled");

    // Play button follows state.
    let mut t = Terminal::new(TestBackend::new(100, 20)).unwrap();
    let mut frame = |a: &mut App| {
        t.draw(|f| crate::ui::draw(f, a, None, moment())).unwrap();
        a.dirty = false;
        let buf = t.backend().buffer();
        (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect::<String>()
    };
    let mut a = app();
    a.heard(Some(song("s1", "First", 200)));
    a.now.state = State::Paused;
    assert_eq!(button(&frame(&mut a)), "play");
    // Space asks the engine, and is drawn.
    key(&mut a, KeyCode::Char(' '));
    assert!(a.cmds.contains(&Cmd::Toggle), "{:?}", a.cmds);
    assert!(a.dirty);
    // The engine's answer alone, with no key pressed, redraws the button.
    a.handle(Msg::Engine(nori_engine::Event::State(State::Playing)));
    assert!(a.dirty, "an engine event is drawn");
    assert_eq!(button(&frame(&mut a)), "pause");
    a.handle(Msg::Engine(nori_engine::Event::State(State::Paused)));
    assert!(a.dirty);
    assert_eq!(button(&frame(&mut a)), "play");
}

#[test]
fn covers_sent_once() {
    // The full player's cover, sent once per change.
    use ratatui_image::picker::Picker;
    use ratatui_image::picker::ProtocolType;
    let image = |v: u8| std::sync::Arc::new(nori_covers::memory::Image { width: 64, height: 64, pixels: vec![v; 64 * 64 * 4].into_boxed_slice() });
    for protocol in [ProtocolType::Sixel, ProtocolType::Kitty, ProtocolType::Iterm2] {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(protocol);
        let mut art = crate::art::Art::new(picker);
        let mut t = Terminal::new(TestBackend::new(140, 40)).unwrap();
        let mut a = app();
        a.heard(Some(Song { cover_art: Some("c1".into()), ..song("s1", "First", 200) }));
        assert!(a.cmds.contains(&Cmd::Cover("c1".into())), "the heard song's cover is asked for");
        a.full = true;
        // What the terminal is sent in a frame: ratatui's diff, as written to it.
        fn sent(t: &mut Terminal<TestBackend>, a: &mut App, art: &mut crate::art::Art) -> usize {
            let before = t.backend().buffer().clone();
            t.draw(|f| crate::ui::draw(f, a, Some(art), moment())).unwrap();
            let after = t.backend().buffer();
            before.diff(after).into_iter().filter(|(_, _, c)| c.symbol().starts_with('\x1b')).count()
        }
        art.put("c1".into(), &image(100));
        assert!(sent(&mut t, &mut a, &mut art) > 0, "{protocol:?}: the first cover is sent");
        // (kitty's next frame swaps the transmission for a bare placement: one cell, once)
        sent(&mut t, &mut a, &mut art);
        assert_eq!(sent(&mut t, &mut a, &mut art), 0, "{protocol:?}: and not again while it stays");
        a.heard(Some(Song { cover_art: Some("c2".into()), ..song("s2", "Second", 200) }));
        art.put("c2".into(), &image(200));
        assert!(sent(&mut t, &mut a, &mut art) > 0, "{protocol:?}: the next song's cover is sent");
        // A pane back from another tmux window: every picture made again and the whole screen written
        // (term::repaint: a blank frame, then the next draw writes everything).
        art.resend();
        t.draw(|_| {}).unwrap();
        assert!(sent(&mut t, &mut a, &mut art) > 0, "{protocol:?}: sent again after resend");
    }
}

/// Two servers may number their covers alike: another profile's picture of `c1` is not this one's.
#[test]
fn another_profile_draws_its_own_covers() {
    let mut art = crate::art::Art::new(ratatui_image::picker::Picker::halfblocks());
    art.of_profile("one");
    art.put("c1".into(), &std::sync::Arc::new(nori_covers::memory::Image { width: 8, height: 8, pixels: vec![9u8; 8 * 8 * 4].into_boxed_slice() }));
    art.of_profile("one");
    assert!(art.get("c1").is_some(), "the same profile opened again keeps its covers");
    art.of_profile("two");
    assert!(art.get("c1").is_none());
}

/// The play/pause button by the song playing, as drawn.
fn button(s: &str) -> &'static str {
    let bar = s.lines().rev().find(|l| l.contains("First")).expect("the song playing is drawn");
    if bar.contains('⏸') {
        "pause"
    } else if bar.contains('▶') {
        "play"
    } else {
        panic!("no play or pause button: {bar}")
    }
}

#[test]
fn queue_origin_is_page() {
    use nori_core::{OriginKind, PageOrigin, Playlist, PlaylistDetail};
    let mut a = app();
    a.go(View::Albums);
    a.open_album("al-3".into(), None);
    let songs = vec![song("1", "One", 200), song("2", "Two", 200)];
    a.handle(Msg::Data(Req::Album("al-3".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-3", "Three"), songs.clone(), vec![]))))));
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("Three") && s.contains("Play   Shuffle") && !s.contains("ALBUM"), "{s}");
    dump("album", &s);
    // A row tapped plays the album's songs from it, as the album's own queue; so does the page's Play.
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('x'));
    let from = |c: &Cmd| match c {
        Cmd::Play { from, start, .. } => Some((from.clone(), *start)),
        _ => None,
    };
    let album_page = Some(PageOrigin::new(OriginKind::Album, "al-3"));
    assert_eq!(a.cmds.iter().filter_map(from).collect::<Vec<_>>(), [(album_page.clone(), 1), (album_page, 0)]);
    // A playlist's page is its own, not the album's its songs come from.
    key(&mut a, KeyCode::Esc);
    a.open_playlist(&nori_core::Playlist { id: "pl-1".into(), ..Default::default() });
    let pl = PlaylistDetail::new(Playlist { id: "pl-1".into(), ..Default::default() }, songs);
    a.handle(Msg::Data(Req::Playlist("pl-1".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(pl), false))));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.iter().filter_map(from).collect::<Vec<_>>(), [(Some(PageOrigin::new(OriginKind::Playlist, "pl-1")), 0)]);
}

/// An artist with no albums (a provider's) lists its songs; Enter plays them from the row,
/// as the artist's queue.
#[test]
fn an_artist_without_albums_lists_its_songs() {
    use nori_core::{Artist, ArtistDetail, OriginKind, PageOrigin};
    let mut a = app();
    a.open_artist("ar-1".into(), None);
    let songs = vec![song("v1", "First Video", 200), song("v2", "Second Video", 300)];
    let d = ArtistDetail::new(Artist { id: "ar-1".into(), name: "Studio".into(), ..Default::default() }, vec![], songs);
    a.handle(Msg::Data(Req::Artist("ar-1".into(), None), Ok(Data::Artist(Box::new(d)))));
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("2 songs") && s.contains("First Video") && s.contains("Second Video"), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let played: Vec<_> = a.cmds.iter().filter_map(|c| match c {
        Cmd::Play { songs, start, from, .. } => Some((songs.len(), *start, from.clone())),
        _ => None,
    }).collect();
    assert_eq!(played, [(2, 1, Some(PageOrigin::new(OriginKind::Artist, "ar-1")))]);
}

#[test]
fn search_sketch_waits_for_the_first_usable_answer() {
    use nori_core::search::SearchShown;
    let mut a = app();
    a.go(View::Search);
    a.search.text = "one".into();
    let mut pending = answered("one", Default::default(), None);
    pending.answer = SearchShown::Asking { index: None };
    a.handle(Msg::Search(pending.clone()));
    let now = moment();
    let due = now + crate::app::QUICK_LOAD;
    let frame = |a: &mut App, at| draw_at(a, 100, 30, None, at);
    let quick = frame(&mut a, now);
    assert!(!quick.contains('░') && !quick.contains("Nothing found") && !quick.contains("Asking the server"));
    assert_eq!(a.next_wake(now), Some(due));
    assert!(frame(&mut a, due).contains('░'));
    let color = || LAST.with(|l| l.borrow().as_ref().unwrap().clone());
    let before = color();
    let later = due + Duration::from_millis(400);
    frame(&mut a, later);
    assert!(before != color(), "the sheen moves");
    assert!(a.next_wake(later).is_some_and(|at| at > later));
    a.handle(Msg::Focus(false));
    assert_eq!(a.next_wake(later), None);
    a.handle(Msg::Focus(true));
    frame(&mut a, later);
    let mut early = answered("one", nori_core::SearchResult { songs: vec![song("1", "First answer", 200)], ..Default::default() }, None);
    early.answer = SearchShown::Asking { index: early.answer.into_result() };
    a.handle(Msg::Search(early));
    let first = frame(&mut a, later);
    assert!(first.contains("First answer") && !first.contains('░'));
    let start = color();
    assert!(a.next_wake(later).is_some());
    let end = later + Duration::from_millis(nori_core::stage::stage().fade_ms as u64);
    frame(&mut a, end);
    assert!(start != color(), "the answer fades in");
    assert_eq!(a.next_wake(end), None);
    a.handle(Msg::Search(answered("one", Default::default(), None)));
    assert!(frame(&mut a, end).contains("Nothing found"));

    a.prefs.motion = nori_core::settings::Motion::Reduced;
    // Asked anew: a view made before the one shown is dropped.
    pending.turn = u64::MAX;
    a.handle(Msg::Search(pending));
    frame(&mut a, end);
    let slow = end + crate::app::QUICK_LOAD;
    assert!(frame(&mut a, slow).contains('░'));
    assert_eq!(a.next_wake(slow), None, "reduced motion stays still");
}

#[test]
fn an_answer_made_before_a_kind_was_picked_does_not_undo_it() {
    use nori_core::search::{Answer, SearchKind, Session};
    let mut a = app();
    a.go(View::Search);
    a.search.text = "one".into();
    let found = nori_core::SearchResult { albums: vec![Default::default()], ..Default::default() };
    let mut s = Session { text: "one".into(), answer: Answer::Server(found), ..Default::default() };
    let late = s.view();
    s.pick(Some(SearchKind::Albums));
    a.search.view = Some(s.view());
    a.handle(Msg::Search(late));
    assert_eq!(a.search.view.as_ref().unwrap().kind, Some(SearchKind::Albums));
}

#[test]
fn a_quick_search_has_no_fade_and_leaving_a_slow_one_stops_its_clock() {
    let mut a = app();
    a.go(View::Search);
    let now = moment();
    draw(&mut a, 100, 30);
    a.handle(Msg::Data(Req::Browse, Ok(Data::Browse(Default::default()))));
    draw(&mut a, 100, 30);
    assert_eq!(a.next_wake(now), None);
    a.search.text = "one".into();
    a.handle(Msg::Search(nori_core::search::SearchView {
        query: "one".into(), answer: nori_core::search::SearchShown::Asking { index: None }, ..Default::default()
    }));
    draw(&mut a, 100, 30);
    let slow = now + crate::app::QUICK_LOAD;
    assert!(draw_at(&mut a, 100, 30, None, slow).contains('░'));
    a.handle(Msg::Search(answered("one", Default::default(), None)));
    draw_at(&mut a, 100, 30, None, slow);
    a.go(View::Home);
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(Vec::new()))));
    let home = draw_at(&mut a, 100, 30, None, slow);
    assert!(home.contains("Nothing here yet") && !home.contains('░'));
    assert_eq!(a.next_wake(slow), None);
}

#[test]
fn search_results_list() {
    let mut a = app();
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "one");
    let found = nori_core::SearchResult {
        songs: vec![song("s1", "One", 200)],
        albums: vec![album("al-1", "One Album")],
        artists: vec![nori_core::Artist { id: "ar-1".into(), name: "The Ones".into(), ..Default::default() }],
        playlists: vec![nori_core::Playlist { id: "yt-VLone".into(), name: "One Mix".into(), comment: Some("Ann • 17 views".into()), ..Default::default() }],
    };
    a.search.view = Some(answered("one", found.clone(), None));
    let due = a.search.ask_at.expect("the server is asked later");
    a.tick(due + Duration::from_millis(1));
    assert!(!a.cmds.contains(&Cmd::SearchUsed), "a typing pause keeps nothing");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::SearchUsed), "a query sent is kept");
    let s = draw(&mut a, 160, 40);
    in_order(&s, &[" All ", "Top result", "One Album", "The Ones", "One Mix"]);
    assert!(s.contains("Ann • 17 views"), "an uncounted playlist shows its own line: {s}");
    assert!(s.contains("Songs 1") && s.contains("Playlists 1"), "counts include the top result: {s}");
    dump("search", &s);
    let narrow = draw(&mut a, 48, 30);
    let tabs = narrow.lines().find(|line| line.contains(" All ")).unwrap();
    assert!(tabs.contains("Playlists") && !tabs.contains("Songs 1"), "{tabs}");
    assert!(matches!(a.selected(), Some(crate::app::Item::Song(..))), "the top result, not its title");
    key(&mut a, KeyCode::Down);
    assert!(matches!(a.selected(), Some(crate::app::Item::Album(_))), "over the albums' title");
    // ] picks the next kind's chip; with Albums picked, every album and nothing else; [ steps back.
    a.cmds.clear();
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.cmds, [Cmd::SearchPick(Some(nori_core::search::SearchKind::Songs))]);
    a.search.view = Some(answered("one", found, Some(nori_core::search::SearchKind::Albums)));
    a.search.settle(true);
    let s = draw(&mut a, 160, 40);
    assert!(s.contains("One Album") && !s.contains("Top result") && !s.contains("The Ones"), "{s}");
    key(&mut a, KeyCode::Char('['));
    assert_eq!(a.cmds.last(), Some(&Cmd::SearchPick(Some(nori_core::search::SearchKind::Songs))));
    // The runner shows the view the pick answers with; here the albums stay.
    a.search.settle(true);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Album("al-1".into(), None))), "{:?}", a.cmds);
    assert!(a.cmds.contains(&Cmd::SearchUsed), "and one whose result is opened");
}

#[test]
fn a_double_clicked_search_result_takes_the_keys() {
    let mut a = app();
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "blue");
    let found = nori_core::SearchResult { albums: vec![album("al-blue", "Blue")], ..Default::default() };
    a.handle(Msg::Search(answered("blue", found, None)));
    draw(&mut a, 120, 36);
    let row = hit_rect(&a, Hit::Row(ListRef::Search, 1));
    click(&mut a, row.x, row.y);
    click(&mut a, row.x, row.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Album("al-blue".into(), None))));
    a.cmds.clear();
    key(&mut a, KeyCode::Char(']'));
    assert!(a.cmds.is_empty(), "the hidden search keeps its query and kind");
    key(&mut a, KeyCode::Esc);
    assert!(matches!(a.selected(), Some(Item::Album(album)) if album.id == "al-blue"));
    assert_eq!(a.search.text, "blue");
}

/// The plugins' groups stand below the server's answer whatever became of it, and a selection moved into one
/// stays on its item as results come in above.
#[test]
fn plugin_groups_show_below_the_answer_and_keep_the_selection() {
    use nori_core::search::{Answer, SearchGroup, SearchKind, Session};
    use nori_core::SearchResult;
    let mut a = app();
    a.go(View::Search);
    (a.search.text, a.search.editing) = ("one".into(), false);
    let mut s = Session { text: "one".into(), answer: Answer::Asking(None), ..Default::default() };
    let rain = nori_core::Playlist { id: "pl".into(), name: "Rainy".into(), ..Default::default() };
    s.add_group(SearchGroup { plugin: "mood".into(), title: "Moods".into(), result: SearchResult { songs: vec![song("a", "Umbrella", 60), song("b", "Drizzle", 60)], playlists: vec![rain], ..Default::default() } });
    let show = |a: &mut App, s: &Session| {
        a.handle(Msg::Search(s.view()));
        draw(a, 100, 30)
    };
    let on = |a: &App| match a.selected() { Some(Item::Song(s, i)) => s[i].id.clone(), other => panic!("{other:?}") };
    let shown = show(&mut a, &s);
    assert!(shown.contains("Moods") && shown.contains("Umbrella") && shown.contains("Rainy") && shown.contains("Asking the server"), "before the server answers:\n{shown}");
    assert_eq!(on(&a), "a", "the first item, not the heading");
    s.answer = Answer::Failed { index: None, error: None };
    let shown = show(&mut a, &s);
    assert!(shown.contains("Server search failed") && shown.contains("Drizzle"), "{shown}");
    s.answer = Answer::Server(SearchResult::default());
    let shown = show(&mut a, &s);
    assert!(!shown.contains("Nothing found") && shown.contains("Drizzle"), "{shown}");

    // Its playlists are asked again too as one changes.
    a.cmds.clear();
    a.handle(Msg::Reload(Req::Playlists));
    assert!(a.cmds.contains(&Cmd::SearchServer("one".into())), "{:?}", a.cmds);
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    assert_eq!(on(&a), "b");
    // The same song among nori's own results is another row.
    s.answer = Answer::Server(SearchResult { songs: vec![song("b", "Drizzle", 60), song("c", "One", 60)], ..Default::default() });
    let shown = show(&mut a, &s);
    in_order(&shown, &["Top result", "Moods"]);
    let own = a.search.rows().iter().position(|r| matches!(r, crate::app::SearchRow::Group(..))).unwrap();
    assert_eq!((on(&a), a.search.sel.at), ("b".into(), own + 2), "still the group's");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.iter().find(|c| matches!(c, Cmd::Play { .. })), Some(Cmd::Play { songs, start: 0, .. }) if songs.len() == 1 && songs[0].id == "b"), "{:?}", a.cmds);
    s.pick(Some(SearchKind::Songs));
    let shown = show(&mut a, &s);
    assert!(shown.contains("Umbrella") && !shown.contains("Rainy"), "{shown}");
}

#[test]
fn search_library_keeps_cloud_rows_and_skips_them() {
    let mut a = app();
    a.view = View::Search;
    a.focus = Focus::Main;
    a.search.text = "Blue".into();
    let mut outside = song("ext-blue", "Blue", 30);
    outside.is_external = true;
    let found = nori_core::SearchResult { songs: vec![outside, song("inside", "Blue sky", 20)], ..Default::default() };
    let mut view = answered("Blue", found, None);
    a.search.view = Some(view.clone());
    let mixed = draw(&mut a, 120, 32);
    assert!(!mixed.contains("○ Library") && mixed.contains("Blue"), "{mixed}");
    view.library_only = true;
    a.search.view = Some(view);
    a.search.sel.at = 1;
    assert!(a.selected().is_none());
    a.search.settle(true);
    assert!(matches!(a.selected(), Some(Item::Song(s, 0)) if s[0].id == "inside"));
    let shown = draw(&mut a, 120, 32);
    assert!(shown.contains("Blue sky") && shown.contains("Top result"), "{shown}");
    dump("search-library", &shown);
}

#[test]
fn the_songs_picked_ask_for_their_next_page_near_the_end_and_show_it_coming() {
    use nori_core::search::{search_ranked, SearchKind, Session};
    let mut a = app();
    a.view = View::Search;
    a.focus = Focus::Main;
    a.search.text = "one".into();
    let size = nori_core::search::page_size(SearchKind::Songs) as usize;
    let songs: Vec<_> = (0..size).map(|i| song(&format!("s{i}"), &format!("One {i}"), 200)).collect();
    let found = nori_core::SearchResult { songs, ..Default::default() };
    let mut s = Session { text: "one".into(), ..Default::default() };
    s.answered(search_ranked(found, "one"), [size, 0]);
    s.pick(Some(SearchKind::Songs));
    a.search.view = Some(s.view());
    a.search.settle(true);
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    assert!(a.cmds.contains(&Cmd::SearchMore(SearchKind::Songs)), "a full page, moved in near its end: {:?}", a.cmds);

    // While it reads, a sketch line ends the list, nothing more is asked and the line is never selected.
    assert_eq!(s.more_to_ask(SearchKind::Songs), Some((size as i32, size as i32)));
    a.search.view = Some(s.view());
    a.cmds.clear();
    key(&mut a, KeyCode::End);
    let shown = draw(&mut a, 120, 40);
    assert!(shown.contains("Loading…"), "{shown}");
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::SearchMore(_))), "{:?}", a.cmds);
    assert!(matches!(a.selected(), Some(Item::Song(s, 0)) if s[0].id == format!("s{}", size - 1)), "the last song, not the sketch line");

    // A page that failed is asked again as the selection moves.
    s.more_failed(SearchKind::Songs, size as i32);
    a.search.view = Some(s.view());
    a.cmds.clear();
    key(&mut a, KeyCode::Up);
    assert!(a.cmds.contains(&Cmd::SearchMore(SearchKind::Songs)), "{:?}", a.cmds);
}

/// The search's view of `found` for `query`, as the core gives it, with `kind` picked.
fn answered(query: &str, found: nori_core::SearchResult, kind: Option<nori_core::search::SearchKind>) -> nori_core::search::SearchView {
    use nori_core::search::{search_ranked, Answer, Session};
    let mut s = Session { text: query.into(), answer: Answer::Server(search_ranked(found, query)), ..Default::default() };
    s.pick(kind);
    s.view()
}

#[test]
fn escape_clears_the_search_field_then_leaves_it() {
    let mut a = app();
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "blue");
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.search.text.as_str(), a.search.editing), ("", true));
    key(&mut a, KeyCode::Esc);
    assert!(!a.search.editing);
}

#[test]
fn idle() {
    let mut a = app();
    let now = Instant::now();
    assert_eq!(a.next_wake(now), None, "idle: no timer at all");
    a.now.state = State::Paused;
    assert_eq!(a.next_wake(now), None, "paused: no timer at all");
    a.now = crate::app::Now { state: State::Playing, position_ms: 12_300, at: now, fading_until: None, speed: 1.0, mixing: false, mix_in_ms: None, mix_out: None, buffering: false };
    let wake = a.next_wake(now).unwrap();
    let ms = wake.duration_since(now).as_millis();
    assert!((690..=710).contains(&ms), "the next whole second of the song: {ms}");
    a.now.buffering = true;
    assert_eq!(a.next_wake(now), None, "waiting for the network: the clock stands still");
    a.now.buffering = false;
    a.lyrics_wake = Some(now + Duration::from_millis(50));
    a.handle(Msg::Focus(false));
    assert_eq!(a.next_wake(now), None, "out of sight: neither the clock nor the lyrics wake");
    a.dirty = false;
    a.handle(Msg::Focus(true));
    assert!(a.dirty && a.next_wake(now).is_some(), "back in sight: drawn at once, the clock running again");
    // The session ends with the lyrics due full screen: nothing plays, so nothing is left to wake for.
    (a.full, a.panel, a.lyrics_wake) = (true, Panel::Lyrics, Some(now - Duration::from_secs(1)));
    a.session_ended();
    assert_eq!((a.next_wake(now), a.view), (None, View::Login));

    // Pause freezes clock.
    let mut a = app();
    let start = Instant::now() - Duration::from_secs(5);
    a.now = crate::app::Now { state: State::Playing, position_ms: 10_000, at: start, ..Default::default() };
    let before = Instant::now();
    a.handle(Msg::Engine(nori_engine::Event::State(State::Paused)));
    let after = Instant::now();
    let at = a.now.position(after);
    // Where it played to by the time it paused, read on either side of the pause.
    let ran = |t: Instant| 10_000 + t.duration_since(start).as_millis() as i64;
    assert!((ran(before) - 1..=ran(after) + 1).contains(&at), "stopped about 15 s in, not back at 10 s: {at}");
    assert_eq!(a.now.position(Instant::now() + Duration::from_secs(60)), at, "paused: the clock stands, a minute on too");
}

#[test]
fn clock_wakes_only_where_drawn() {
    let mut a = app();
    let now = moment();
    a.now = crate::app::Now { state: State::Playing, position_ms: 12_300, at: now, fading_until: None, speed: 1.0, mixing: false, mix_in_ms: None, mix_out: None, buffering: false };
    a.song = Some(Song { id: "s".into(), title: "Song".into(), duration: 200, ..Default::default() });
    // A still sketch leaves the clock as the only reason to wake.
    a.reduced_motion = true;
    draw(&mut a, 60, 10);
    let sketched = a.sketch_from.expect("the placeholders wait to show") + crate::app::QUICK_LOAD;
    assert_eq!(a.next_wake(now), Some(sketched), "the placeholders wake once, to show");
    let later = sketched + Duration::from_millis(1);
    draw_at(&mut a, 60, 10, None, later);
    assert_eq!(a.next_wake(later), None, "a bar without a clock needs no tick");
    draw_at(&mut a, 100, 40, None, later);
    assert!(a.next_wake(later).is_some(), "the bar's clock ticks each second");
    draw_at(&mut a, 60, 10, None, later);
    assert_eq!(a.next_wake(later), None, "a resize back drops the tick");
}

/// A second of playback writes the clock alone, on the bar and in the full player, and shows what a whole
/// frame would; the next frame lands on a screen the clock left as the last frame drew it.
#[test]
fn the_clock_alone_shows_what_a_whole_frame_would() {
    use crate::art::Colors;
    let start = moment();
    for (full, colors) in [(false, Colors::True), (false, Colors::Indexed), (true, Colors::True), (true, Colors::None)] {
        let mut a = app();
        a.now = crate::app::Now { state: State::Playing, position_ms: 58_000, at: start, fading_until: None, speed: 1.0, mixing: false, mix_in_ms: None, mix_out: None, buffering: false };
        a.song = Some(Song { id: "s".into(), title: "Song".into(), duration: 100, ..Default::default() });
        (a.colors, a.reduced_motion, a.home.offline) = (colors, true, true);
        if full {
            a.set_panel(Panel::Queue);
        }
        let mut clock = crate::term::Clock::default();
        let mut t = Terminal::new(TestBackend::new(110, 40)).unwrap();
        let frame = |t: &mut Terminal<TestBackend>, clock: &mut crate::term::Clock, a: &mut App, now| {
            clock.undo(t).unwrap();
            let done = t.draw(|f| crate::ui::draw(f, a, None, now)).unwrap();
            clock.framed(done.buffer, a.shown.clock_at);
        };
        frame(&mut t, &mut clock, &mut a, start);
        for second in 1..=5 {
            // A little into the second: on its very start either may still say the one before.
            let now = start + Duration::from_millis(second * 1000 + 20);
            let at = a.clock_alone(now).expect("the clock alone moved");
            clock.tick(&mut t, |f| crate::ui::draw_clock(f, &mut a, at, now)).unwrap();
            let ticked = t.backend().buffer().clone();
            draw_at(&mut a, 110, 40, None, now);
            LAST.with(|l| assert_eq!(l.borrow().as_ref(), Some(&ticked), "{second} s on, full {full}, {colors:?}"));
        }
        // Back to an earlier place: every cell the clock wrote is what the next frame starts from.
        frame(&mut t, &mut clock, &mut a, start);
        let back = t.backend().buffer().clone();
        draw_at(&mut a, 110, 40, None, start);
        LAST.with(|l| assert_eq!(l.borrow().as_ref(), Some(&back)));
        // What else is due, or may cover it, takes a whole frame.
        let now = start + Duration::from_secs(1);
        a.say("Noted", false);
        assert!(a.clock_alone(now).is_some() && a.clock_alone(now + crate::app::NOTE_FOR * 2).is_none(), "a note gone");
        a.overlay = Some(crate::app::Overlay::Help { scroll: 0 });
        assert!(a.clock_alone(now).is_none(), "under an overlay");
        if full {
            // The Jam question has no Overlay, but covers the seek bar in a short player.
            a.overlay = None;
            a.devices.jam = Some(nori_core::remote::JamView { peer_prompt: true, ..jam() });
            let s = draw_at(&mut a, 80, 12, None, now);
            if colors == Colors::True { dump("jam-clock", &s); }
            assert!(s.contains("IP address") && a.clock_alone(now).is_none(), "{s}");
            draw_at(&mut a, 80, 40, None, now);
            assert!(a.clock_alone(now).is_some(), "the question no longer covers the clock");
        }
    }
}

#[test]
fn downloads_refresh_in_sight_with_progress_only() {
    use nori_core::transfers::DownloadSections;
    let mut a = app();
    let now = Instant::now();
    a.view = View::Downloads;
    let song = Song { id: "s".into(), title: "Song".into(), ..Default::default() };
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::new(crate::backend::Downloads { active: vec![song.clone()], ..Default::default() })))));
    a.handle(Msg::Focus(false));
    assert_eq!(a.next_wake(now), None, "out of sight: no refresh");
    a.handle(Msg::Focus(true));
    let due = a.next_wake(now).expect("in sight: the refresh is due");
    a.cmds.clear();
    a.tick(due);
    assert!(matches!(a.cmds.last(), Some(Cmd::Load(Req::DownloadProgress { finished: 0 }))), "a tick reads progress, not the stored library");

    let sections = Box::new(DownloadSections { queued: vec![song.clone()], ..Default::default() });
    a.cmds.clear();
    a.handle(Msg::Data(Req::DownloadProgress { finished: 0 }, Ok(Data::DownloadProgress(sections, vec![]))));
    assert!(a.cmds.is_empty() && a.downloads_at.is_some(), "progress shown, the next tick set");
    assert!(a.downloads.ready().is_some_and(|d| d.queued.len() == 1 && d.active.is_empty()), "the queue as it stands");
}

#[test]
fn terminal_replies() {
    use crate::term::sixel_feature;
    // Ghostty (no sixel) under tmux: tmux claims sixel but would show a placeholder.
    assert!(!sixel_feature("bpaste,ccolour,clipboard,cstyle,focus,RGB,title"));
    assert!(!sixel_feature(""));
    assert!(sixel_feature("256,bpaste,ccolour,clipboard,cstyle,extkeys,focus,mouse,rectfill,RGB,sixel,strikethrough,title"));

    // Late query reply swallowed.
    // A late kitty graphics reply: alt+_, its letters, alt+\\. Only the key after it counts.
    let mut r = crate::runner::Replies::default();
    let k = |c: char, m: KeyModifiers| KeyEvent::new(KeyCode::Char(c), m);
    let mut taken = Vec::new();
    let mut keys = vec![k('_', KeyModifiers::ALT)];
    keys.extend("Gi=31;OK".chars().map(|c| k(c, KeyModifiers::NONE)));
    keys.push(k('\\', KeyModifiers::ALT));
    keys.push(k('n', KeyModifiers::NONE));
    for key in keys {
        if !r.swallows(&key, moment()) {
            taken.push(key.code);
        }
    }
    assert_eq!(taken, [KeyCode::Char('n')]);

    // Graphics cell does not hide frame.
    use ratatui_image::picker::{Picker, ProtocolType};
    for protocol in [ProtocolType::Sixel, ProtocolType::Kitty, ProtocolType::Iterm2, ProtocolType::Halfblocks] {
        let mut a = app();
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(protocol);
        let mut art = crate::art::Art::new(picker);
        let px = vec![120u8; 64 * 64 * 4].into_boxed_slice();
        art.put("c1".into(), &std::sync::Arc::new(nori_covers::memory::Image { width: 64, height: 64, pixels: px }));
        a.heard(Some(Song { cover_art: Some("c1".into()), ..song("s1", "First", 200) }));
        a.queue = Some(queue_of(5, 0));
        // The TestBackend is written through ratatui's diff, as a terminal is: whatever the diff skips is
        // missing from it.
        let s = draw_with(&mut a, 140, 40, Some(&mut art));
        assert!(s.contains("First") && s.contains("3:20") && s.contains("? keys"), "{protocol:?} hid the frame:\n{s}");
    }
}

fn device(id: &str, name: &str, kind: nori_core::remote::wire::DeviceKind, playing: Option<&str>) -> nori_core::remote::RemoteDevice {
    use nori_core::remote::wire::{DeviceState, Entry};
    let state = playing.map(|title| DeviceState { playing: true, index: Some(0), entries: vec![Entry { title: title.into(), artist: "Artist".into(), ..Default::default() }], ..Default::default() });
    let now = state.as_ref().and_then(|s| s.entries.first().cloned());
    nori_core::remote::RemoteDevice { id: id.into(), name: name.into(), kind, state, now, age_ms: 0, nearby: true, refused: None, elsewhere: false, page: None }
}

/// A hosted jam with two listeners and two requests, the first a provider's song.
fn jam() -> nori_core::remote::JamView {
    use nori_core::remote::wire::{Entry, JamMember, Pending, Role};
    let member = |id: &str, name: &str, role| JamMember { id: id.into(), name: name.into(), role };
    let ask = |request, from: &str, title: &str, provider| Pending { request, from: from.to_lowercase(), from_name: from.into(), song: Entry { title: title.into(), ..Default::default() }, provider };
    nori_core::remote::JamView {
        peer_prompt: false,
        device: None,
        hosting: true,
        remote_songs_offered: true,
        remote_songs: false,
        auto_accept: false,
        link: Some("http://octo:5274/nori/jam#s=http%3A%2F%2Focto%3A5274&k=c1a952e53165572a6349ca04fa2e3b8a".into()),
        you: "me".into(),
        members: vec![member("me", "Mac", Role::Host), member("gus", "gus", Role::Guest), member("dee", "Dee", Role::Admin)],
        pending: vec![ask(7, "Gus", "Wish", true), ask(12, "Dee", "Blue", false)],
        queue: None,
        age_ms: 0,
        refused: None,
        along: true,
        listening: nori_core::remote::Listening::Watching,
        ask_first: false,
        nearby: false,
        knocking: Vec::new(),
        guests: nori_core::remote::JamGuests::Listen,
        waiting: false,
        host_gone: false,
        unplayable: Vec::new(),
        needs_plugin: None,
        asked: Vec::new(),
    }
}

#[test]
fn room_settings_replace_the_invite() {
    let mut a = app();
    a.devices.jam = Some(jam());
    a.overlay = Some(Overlay::Invite { link: a.devices.jam.as_ref().unwrap().link.clone().unwrap() });
    key(&mut a, KeyCode::Char('s'));
    let screen = draw(&mut a, 100, 30);
    assert!(!screen.contains("Allow remote songs"), "only on octo-fiesta:\n{screen}");
    key(&mut a, KeyCode::Char('r'));
    assert!(a.cmds.is_empty());
    a.devices.remote_songs_offered = true;
    let screen = draw(&mut a, 100, 30);
    dump("jam-settings", &screen);
    assert!(screen.contains("Allow remote songs: off"));
    key(&mut a, KeyCode::Char('l'));
    assert!(matches!(a.cmds.last(), Some(Cmd::JamAlong(false))));
    key(&mut a, KeyCode::Char('r'));
    assert!(matches!(a.cmds.last(), Some(Cmd::JamRemoteSongs(true))));
    key(&mut a, KeyCode::Char('f'));
    assert!(matches!(a.cmds.last(), Some(Cmd::JamAskFirst(true))));
    assert!(screen.contains("Show to people nearby: off"), "{screen}");
    key(&mut a, KeyCode::Char('n'));
    assert!(matches!(a.cmds.last(), Some(Cmd::JamNearby(true))));
    a.devices.jam.as_mut().unwrap().nearby = true;
    assert!(draw(&mut a, 100, 30).contains("Show to people nearby: on"));
    assert!(screen.contains("Auto-accept song requests: off"));
    key(&mut a, KeyCode::Char('a'));
    assert!(matches!(a.cmds.last(), Some(Cmd::JamAutoAccept(true))));
    a.devices.remote_songs_offered = false;
    let screen = draw(&mut a, 100, 30);
    assert!(!screen.contains("Allow remote songs"));
    assert!(screen.contains("Auto-accept song requests"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('r'));
    assert!(a.cmds.is_empty());
    key(&mut a, KeyCode::Esc);
    assert!(matches!(a.overlay, Some(Overlay::Invite { .. })));
}

#[test]
fn a_hidden_library_cannot_take_keys_for_the_song_it_used_to_show() {
    let mut a = app();
    a.go(View::Favorites);
    a.handle(Msg::Data(Req::Favorites, Ok(Data::Favorites(vec![song("one", "First", 100)]))));
    assert!(a.selected().is_some());
    a.library_waits_changed(Some(LibraryWait::Owner));
    a.cmds.clear();
    let shown = draw(&mut a, 96, 25);
    for code in [KeyCode::Char('m'), KeyCode::Char('f'), KeyCode::Char('x'), KeyCode::Char('R'), KeyCode::Enter] {
        key(&mut a, code);
        assert!(a.overlay.is_none() && a.cmds.is_empty(), "the waiting screen cannot act on a hidden song with {code:?}");
    }
    assert!(a.selected().is_none());
    assert!(!shown.contains("First") && !shown.contains("enter open"), "{shown}");
    key(&mut a, KeyCode::Char('9'));
    assert_eq!(a.view, View::Settings, "settings stay reachable");
}

#[test]
fn devices_panel_keeps_the_chosen_action_when_devices_appear() {
    use crate::app::DeviceRow;
    use nori_core::remote::wire::DeviceKind;
    let mut a = app();
    a.devices.on = true;
    key(&mut a, KeyCode::Char('C'));
    let highlighted = |a: &App| a.devices.rows()[a.devices.sel.at];
    assert_eq!(highlighted(&a), DeviceRow::Here);
    key(&mut a, KeyCode::Down);
    assert_eq!(highlighted(&a), DeviceRow::Pair);
    let phone = |id| device(id, "Phone", DeviceKind::Phone, None);
    a.update_devices(|d| d.list.push(phone("one")));
    a.update_devices(|d| d.targets.push(nori_plugins::CastTarget {
        plugin: "speaker".into(), id: "room".into(), name: "Kitchen".into(), look: Default::default(),
    }));
    assert_eq!(highlighted(&a), DeviceRow::Here, "losing Pair must never select a newly discovered output");

    key(&mut a, KeyCode::Down);
    assert_eq!(highlighted(&a), DeviceRow::Device(0));
    a.update_devices(|d| d.list.insert(0, phone("two")));
    assert_eq!(highlighted(&a), DeviceRow::Device(1), "names can be the same");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Pick(Some("one".into()))));
    a.update_devices(|d| d.list.retain(|d| d.id != "one"));
    assert_eq!(highlighted(&a), DeviceRow::Here, "losing a device never selects another one");
}

#[test]
fn devices_choose_local_sound_and_return_to_the_same_row() {
    use crate::app::DeviceRow;
    let mut a = app();
    a.devices.show_offline = true;
    key(&mut a, KeyCode::Char('C'));
    assert_eq!(a.devices.rows()[..2], [DeviceRow::Here, DeviceRow::Manage], "this computer is one row");
    let s = draw(&mut a, 100, 26);
    assert!(s.contains("✓ This computer") && !s.contains("Output device") && !s.contains("System default"), "{s}");
    let outputs = || Msg::Data(Req::Outputs, Ok(Data::Outputs(vec!["Studio DAC".into(), "Speakers".into()])));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Load(Req::Outputs)));
    key(&mut a, KeyCode::Esc);
    a.handle(outputs());
    assert!(a.overlay.is_none(), "late discovery must not reopen a dismissed picker");

    key(&mut a, KeyCode::Enter);
    a.handle(outputs());
    let s = draw(&mut a, 100, 26);
    assert!(s.contains("✓ System default") && s.contains("Studio DAC"), "{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Device("Studio DAC".into())));
    assert!(a.overlay.is_none() && a.full && a.panel == Panel::Devices);
    assert_eq!(a.devices.rows()[a.devices.sel.at], DeviceRow::Here);
    a.settings.own.device = "Studio DAC".into();
    let s = draw(&mut a, 100, 26);
    assert!(s.lines().any(|l| l.contains("✓ This computer") && l.contains("Studio DAC ›")), "a speaker chosen for nori is named on the row:\n{s}");
    key(&mut a, KeyCode::Enter);
    a.handle(outputs());
    assert!(draw(&mut a, 80, 20).contains("✓ Studio DAC"));
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Device(String::new())));

    key(&mut a, KeyCode::Enter);
    a.update_devices(|d| d.active = Some(("desk".into(), "Desk".into())));
    a.handle(outputs());
    assert!(a.overlay.is_none(), "the local picker closes when playback moves away");
    assert_eq!(a.devices.rows()[a.devices.sel.at], DeviceRow::Here);
    a.devices.on = true;
    assert!(!draw(&mut a, 100, 26).contains("Studio DAC ›"), "the music is not on this computer's speakers");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Pick(None)), "playing elsewhere, the row brings the music back");
    assert!(a.overlay.is_none());

    a.devices.active = None;
    a.devices.silent = true;
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.cmds.is_empty(), "a silent session has no speakers to choose");
}

#[test]
fn a_guest_can_choose_local_sound_without_moving_the_jam() {
    use crate::app::DeviceRow;
    let mut a = guest();
    key(&mut a, KeyCode::Char('C'));
    assert_eq!(a.devices.rows()[..2], [DeviceRow::Here, DeviceRow::Jam]);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Load(Req::Outputs)));
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::LeaveJam));
}

#[test]
fn paired_host_keeps_the_invite_and_names_the_device_under_the_jam() {
    let mut a = app();
    a.devices.on = true;
    a.devices.jam = Some(nori_core::remote::JamView { device: Some("Studio Mac".into()), ..jam() });
    key(&mut a, KeyCode::Char('C'));
    let screen = draw(&mut a, 160, 30);
    let mut lines = screen.lines().skip_while(|line| !line.contains("Your Jam"));
    assert!(lines.next().unwrap().contains(tr("invite")), "{screen}");
    assert!(lines.next().unwrap().contains("On Studio Mac"), "{screen}");
}

#[test]
fn devices_panel() {
    use nori_core::remote::wire::DeviceKind;
    let mut a = app();
    key(&mut a, KeyCode::Char('C'));
    assert!(!a.full, "nothing to show while remote control and jams are off");
    assert!(a.note.as_ref().is_some_and(|n| n.0 == crate::text::remote_off()));
    key(&mut a, KeyCode::Char('F'));
    assert!(!draw(&mut a, 160, 30).lines().next().unwrap().contains("Devices"), "no tab either");
    key(&mut a, KeyCode::Esc);

    a.devices.on = true;
    a.devices.jam_start = Some(nori_core::remote::JamStart::Offered);
    a.devices.list = vec![device("desk", "Desk", DeviceKind::Desktop, Some("Wish")), device("pixel", "Pixel", DeviceKind::Phone, None)];
    key(&mut a, KeyCode::Char('C'));
    assert_eq!((a.full, a.panel, a.focus), (true, Panel::Devices, Focus::Panel));
    let s = draw(&mut a, 160, 30);
    dump("devices", &s);
    let row = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(row("This computer").contains("✓ This computer"), "this computer first, ticked while it plays:\n{s}");
    let under = |name: &str| s.lines().skip_while(|l| !l.contains(name)).nth(1).unwrap_or_default().to_string();
    assert!(under("Desk").contains("Playing Wish"), "what each plays, under it:\n{s}");
    assert!(!s.contains("Idle"), "{s}");
    assert!(s.contains("Start a Jam") && s.lines().next().unwrap().contains("Devices"), "{s}");

    // Enter moves the music there; the keys step device by device.
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Pick(Some("desk".into()))));
    a.devices.active = Some(("desk".into(), "Desk".into()));
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().any(|l| l.contains("✓ Desk")) && !s.contains("✓ This computer"), "the tick follows the music:\n{s}");
    in_order(&s, &["This computer", "✓ Desk"]);
    key(&mut a, KeyCode::Up);
    assert_eq!(a.devices.rows()[a.devices.sel.at], crate::app::DeviceRow::Here);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Pick(None)), "back here");
    key(&mut a, KeyCode::Char('G'));
    key(&mut a, KeyCode::Char('o'));
    assert!(matches!(a.overlay, Some(Overlay::Join { .. })));
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::JamStart));

    // Reopened, it selects the device playing.
    key(&mut a, KeyCode::Char('C'));
    key(&mut a, KeyCode::Char('C'));
    assert_eq!(a.devices.rows()[a.devices.sel.at], crate::app::DeviceRow::Device(0));
    // Clicking a device twice moves the music there.
    draw(&mut a, 160, 30);
    let pixel = a.devices.rows().iter().position(|r| *r == crate::app::DeviceRow::Device(1)).unwrap();
    let r = hit_rect(&a, Hit::Row(ListRef::Devices, pixel));
    click(&mut a, r.x + 2, r.y);
    click(&mut a, r.x + 2, r.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Pick(Some("pixel".into()))));
}

#[test]
fn a_devices_page_leaves_it_or_connects_to_it() {
    use nori_core::remote::{wire::DeviceKind, DevicePage};
    let mut a = app();
    a.devices.on = true;
    a.devices.list = vec![device("desk", "Desk", DeviceKind::Desktop, Some("Wish")), device("pixel", "Pixel", DeviceKind::Phone, None)];
    a.devices.list[0].page = Some(DevicePage::Disconnect);
    a.devices.active = Some(("desk".into(), "Desk".into()));
    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 160, 30);
    let row = |s: &str, name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(row(&s, "This computer").contains("Move the music here"), "{s}");
    assert!(row(&s, "✓ Desk").contains('›') && !row(&s, "Pixel").contains('›'), "{s}");
    assert!(s.contains("Playing Wish"), "the device controlled says its song:\n{s}");

    // Enter on the device controlled opens its page; Esc goes back to the list.
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 160, 30);
    dump("device-page", &s);
    in_order(&s, &["Desk", "Wish", "Artist", "Disconnect", "Keeps playing there"]);
    assert!(!s.contains("Pixel") && a.cmds.is_empty(), "{s}");
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none() && a.full && a.panel == Panel::Devices);
    key(&mut a, KeyCode::Enter);
    a.update_devices(|d| d.list[0].state.as_mut().unwrap().playing = false);
    assert!(draw(&mut a, 160, 30).contains("Your own queue comes back"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Disconnect("desk".into())));
    assert!(a.overlay.is_none() && a.full);

    // Left playing: Enter picks it, `m` and the arrow open its page.
    a.update_devices(|d| {
        d.active = None;
        d.list[0] = device("desk", "Desk", DeviceKind::Desktop, Some("Wish"));
        d.list[0].page = Some(DevicePage::Connect);
    });
    a.heard(Some(song("s1", "Bloom", 200)));
    a.now = crate::app::Now { state: State::Playing, at: moment(), ..Default::default() };
    let s = draw(&mut a, 160, 30);
    assert!(row(&s, "✓ This computer").contains("Playing Bloom ›"), "music on two devices, each says its own:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Pick(Some("desk".into()))));
    key(&mut a, KeyCode::Char('m'));
    assert!(draw(&mut a, 160, 30).contains("Control what plays there"));
    key(&mut a, KeyCode::Esc);
    draw(&mut a, 160, 30);
    let r = hit_rect(&a, Hit::Button(crate::app::Button::DevicePage(0)));
    click(&mut a, r.x + 2, r.y);
    draw(&mut a, 160, 30);
    let r = hit_rect(&a, Hit::Row(ListRef::Picker, 0));
    click(&mut a, r.x + 2, r.y);
    assert_eq!(a.cmds.pop(), Some(Cmd::Connect("desk".into())));

    // The device stops, and with it goes its page.
    key(&mut a, KeyCode::Char('m'));
    assert!(a.overlay.is_some());
    a.update_devices(|d| d.list[0].page = None);
    assert!(a.overlay.is_none(), "back to the list");
}

#[test]
fn seek_bar_marks_the_mixes() {
    let mut a = app();
    a.heard(Some(song("s1", "First", 40)));
    let mix_out = Some(nori_engine::MixSpan { start_ms: 30_000, length_ms: 10_000 });
    a.now = crate::app::Now { state: State::Playing, position_ms: 10_000, at: moment(), mix_out, ..Default::default() };
    draw(&mut a, 160, 30);
    let r = a.seek_rect;
    let buf = LAST.with(|l| l.borrow().clone()).unwrap();
    let fg: Vec<_> = (r.x..r.x + r.width).map(|x| buf[(x, r.y)].fg).collect();
    let quarter = r.width as usize / 4;
    assert!(fg[..quarter].iter().all(|&c| c == a.look.ink), "played in ink: {fg:?}");
    assert!(fg[quarter + 1..3 * quarter - 1].iter().all(|&c| c == a.look.hair), "to come on the hairline: {fg:?}");
    assert!(fg[3 * quarter + 1..].iter().all(|&c| c == a.look.quiet), "the mix in quiet ink: {fg:?}");
    (a.now.mix_in_ms, a.now.mix_out) = (Some(20_000), None);
    draw(&mut a, 160, 30);
    let buf = LAST.with(|l| l.borrow().clone()).unwrap();
    let fg: Vec<_> = (r.x..r.x + r.width).map(|x| buf[(x, r.y)].fg).collect();
    assert!(fg[quarter + 1..2 * quarter - 1].iter().all(|&c| c == a.look.quiet), "still coming in, in quiet ink: {fg:?}");
    assert!(fg[2 * quarter + 1..].iter().all(|&c| c == a.look.hair), "the rest on the hairline: {fg:?}");
}

#[test]
fn another_device_playing_shows_in_the_player_bar() {
    let mut a = app();
    a.devices.on = true;
    a.devices.active = Some(("desk".into(), "Desk".into()));
    a.heard(Some(song("s1", "First", 200)));
    a.now = crate::app::Now { state: State::Playing, position_ms: 61_000, at: moment(), ..Default::default() };
    a.volume = 0.4;
    // The device shows the song unstarred, though this session marked it.
    star(&mut a, nori_core::client::Starrable::Song, nori_core::ItemKey::own("s1"), true);
    a.devices.hearts.insert(nori_core::ItemKey::own("s1"), false);
    let s = draw(&mut a, 160, 30);
    dump("playing-on", &s);
    assert!(s.contains("Playing on Desk") && !seal_filled(&a, crate::app::Button::StarSong) && s.contains("First") && s.contains("1:01"), "{s}");
    let volume = s.lines().find_map(|l| l.split_once("Volume ")).expect("the volume").1.to_string();
    assert_eq!(volume.matches('━').count(), 4, "40 % of 10 cells:{volume}");
    // The heart goes to the device, and fills at once.
    let heart = hit_rect(&a, Hit::Button(crate::app::Button::StarSong));
    click(&mut a, heart.x, heart.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::Star(nori_core::client::Starrable::Song, ItemKey::own("s1"), true)));
    draw(&mut a, 160, 30);
    assert!(seal_filled(&a, crate::app::Button::StarSong));
    // This computer's volume, set from afar, does not show over the device's.
    a.handle(Msg::Volume(0.9));
    assert_eq!(a.volume, 0.4);
    // The line opens the devices.
    let line = hit_rect(&a, Hit::Button(crate::app::Button::Panel(Panel::Devices)));
    click(&mut a, line.x + 3, line.y);
    assert_eq!((a.full, a.panel), (true, Panel::Devices));
}

#[test]
fn the_devices_list_the_jam_and_the_queue_only_who_asked_for_a_song() {
    use crate::app::DeviceRow;
    let mut a = app();
    a.devices.on = true;
    a.devices.jam_start = Some(nori_core::remote::JamStart::Hosting);
    a.devices.jam = Some(jam());
    a.devices.added.insert(2, "Gus".into());
    a.queue = Some(queue_of(5, 1));
    key(&mut a, KeyCode::Char('Q'));
    let s = draw(&mut a, 160, 30);
    dump("jam-queue", &s);
    let row = |text: &str| s.lines().find(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} missing:\n{s}")).to_string();
    assert!(row("Song 2").contains("Song 2 · Gus  Artist") && !row("Song 3").contains("· Gus"), "who asked for it:\n{s}");
    assert!(!s.contains("Your Jam") && !s.contains("asked by") && !s.contains("End the Jam"), "{s}");
    assert_eq!(a.queue_sel.at, 1, "opens on the song playing");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Jump(1)));

    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 160, 30);
    dump("jam-devices", &s);
    let row = |text: &str| s.lines().find(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} missing:\n{s}")).to_string();
    assert!(row("Your Jam").contains("invite") && row("gus, Dee (admin)").contains("  gus"), "{s}");
    assert!(row("Wish · asked by Gus").contains("  Wish") && row("Blue · asked by Dee").contains("  Blue"), "{s}");
    assert!(!s.contains("⏎ add · d no"), "the keys only on the request chosen:\n{s}");
    // The note is whole under the provider's song and wraps in a narrower panel.
    let under = |s: &str, n: usize| s.lines().skip_while(|l| !l.contains("Wish · asked")).skip(1).take(n).map(str::trim).collect::<Vec<_>>().join(" ");
    assert_eq!(under(&s, 1), crate::text::jam_downloads(), "{s}");
    assert_eq!(s.matches(crate::text::jam_downloads()).count(), 1, "only under the provider's song:\n{s}");
    let narrow = draw(&mut a, 36, 40);
    assert_eq!(under(&narrow, 2), crate::text::jam_downloads(), "wrapped:\n{narrow}");
    assert!(s.contains("End the Jam"), "{s}");

    let at = |a: &mut App, row| a.devices.sel.at = a.devices.rows().iter().position(|r| *r == row).unwrap();
    at(&mut a, DeviceRow::Ask(0));
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().any(|l| l.contains("Wish · asked by Gus") && l.contains("⏎ add · d no")) && s.matches("⏎ add").count() == 1, "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::JamDecide(7, true)));
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::JamDecide(7, false)));
    key(&mut a, KeyCode::Down);
    assert_eq!(a.devices.rows()[a.devices.sel.at], DeviceRow::Ask(1), "past the first's note");
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::JamDecide(12, false)));
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Remove(_))), "a refusal is no song taken out");
    at(&mut a, DeviceRow::JamEnd);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::JamEnd));
    at(&mut a, DeviceRow::Jam);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Invite { link }) if link.starts_with("http://octo:5274/nori/jam#")));

    // The player bar says who waits for an answer, else that the jam is on.
    a.overlay = None;
    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().rev().nth(2).unwrap().contains("Jam · Gus asked for “Wish”"), "by the song playing:\n{s}");
    a.devices.jam.as_mut().unwrap().pending[0].song.title = "A title far too long for the line it stands on".into();
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().rev().nth(2).unwrap().contains("Jam · Gus asked for “A title far"), "cut to the room there is:\n{s}");
    a.devices.jam.as_mut().unwrap().pending.clear();
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().rev().nth(2).unwrap().contains("Jam · 2 joined"), "by the song playing:\n{s}");
}

#[test]
fn a_jam_starts_around_the_song_picked() {
    let mut a = app();
    a.go(View::Songs);
    let songs = vec![song("1", "One", 200), song("2", "Two", 200)];
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(songs.clone(), false))));
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    key(&mut a, KeyCode::Char('i'));
    assert!(a.cmds.is_empty() && a.note.as_ref().is_some_and(|n| n.0 == tr("Turn on Jams in Settings → Devices.")), "jams off");
    a.devices.on = true;
    a.devices.jam_start = Some(nori_core::remote::JamStart::Unsupported);
    key(&mut a, KeyCode::Char('i'));
    assert!(a.cmds.is_empty() && a.note.as_ref().is_some_and(|n| n.0 == crate::text::jam_unsupported()), "no relay");

    a.devices.jam_start = Some(nori_core::remote::JamStart::Offered);
    key(&mut a, KeyCode::Char('i'));
    let origin = Some(nori_core::PageOrigin::new(nori_core::OriginKind::Songs, ""));
    assert_eq!(a.cmds, [Cmd::Play { songs, start: 1, shuffle: false, from: origin }, Cmd::JamStart]);
    // Opened, it shows its invite over the queue.
    a.devices.jam = Some(jam());
    a.handle(Msg::Jam(Ok(())));
    assert!(matches!(a.overlay, Some(Overlay::Invite { .. })) && a.panel == Panel::Queue);
    // A jam on already: the invite again, nothing replayed.
    a.overlay = None;
    a.cmds.clear();
    key(&mut a, KeyCode::Char('i'));
    assert!(a.cmds.is_empty() && matches!(a.overlay, Some(Overlay::Invite { .. })));
    use nori_core::remote::JamError;
    a.handle(Msg::Jam(Err(JamError::Local { reason: "No local network address is available".into() })));
    assert!(a.note.as_ref().is_some_and(|n| n.1 && n.0.contains("Check your local network") && !n.0.contains("octo-fiesta")));
    a.handle(Msg::Jam(Err(JamError::NoSyncServer)));
    assert!(a.note.as_ref().is_some_and(|n| n.1 && n.0.contains("sync server")));
}

/// The screen as a camera sees it on a dark terminal: a cell's upper and lower halves lit where the code
/// is drawn white, every other cell dark; `px` pixels a module.
fn photographed(buf: &ratatui::buffer::Buffer, px: usize) -> (usize, usize, Vec<u8>) {
    use ratatui::style::Color;
    let (w, h) = (buf.area.width as usize * px, buf.area.height as usize * 2 * px);
    let lit = |c: Color| if c == Color::Rgb(255, 255, 255) { 255 } else { 0 };
    let mut out = vec![0u8; w * h];
    for (y, row) in out.chunks_mut(w).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let cell = &buf[((x / px) as u16, (y / (2 * px)) as u16)];
            let upper = y % (2 * px) < px;
            *p = match cell.symbol() {
                "▀" if upper => lit(cell.fg),
                "▀" => lit(cell.bg),
                _ => 0,
            };
        }
    }
    (w, h, out)
}

#[test]
fn the_invite_code_scans_from_the_screen() {
    let link = jam().link.unwrap();
    let mut a = app();
    a.overlay = Some(Overlay::Invite { link: link.clone() });
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    t.draw(|f| crate::ui::draw(f, &mut a, None, moment())).unwrap();
    let buf = t.backend().buffer().clone();
    let s: String = (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect();
    dump("invite", &s);
    assert!(s.contains(&link) && s.contains("Scan with a phone"), "{s}");
    let (w, h, px) = photographed(&buf, 4);
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| px[y * w + x]);
    let grids = image.detect_grids();
    assert_eq!(grids.len(), 1, "one code on the screen");
    assert_eq!(grids[0].decode().map(|(_, text)| text).ok(), Some(link.clone()));

    // Too small a window: the link alone, and why.
    let s = draw(&mut a, 60, 20);
    assert!(s.contains(crate::text::invite_room()) && !s.contains('▀'), "{s}");
}

/// A jam Desk hosts and this terminal is a guest in, as Gus: Dee listens too, and each asked for a song.
fn guest_jam() -> nori_core::remote::JamView {
    use nori_core::remote::wire::{Entry, JamMember, Pending, Role};
    let member = |id: &str, name: &str, role| JamMember { id: id.into(), name: name.into(), role };
    let ask = |request, from: &str, id: &str, title: &str| Pending { request, from: from.to_lowercase(), from_name: from.into(), song: Entry { id: id.into(), title: title.into(), ..Default::default() }, provider: true };
    nori_core::remote::JamView {
        peer_prompt: false,
        device: None,
        hosting: false,
        remote_songs_offered: false,
        remote_songs: false,
        auto_accept: false,
        link: None,
        you: "gus".into(),
        members: vec![member("desk", "Desk", Role::Host), member("gus", "Gus", Role::Guest), member("dee", "Dee", Role::Guest)],
        pending: vec![ask(1, "Gus", "2", "Two"), ask(2, "Dee", "1", "One")],
        queue: None,
        age_ms: 0,
        refused: None,
        along: true,
        listening: nori_core::remote::Listening::Watching,
        ask_first: false,
        nearby: false,
        knocking: Vec::new(),
        guests: nori_core::remote::JamGuests::Listen,
        waiting: false,
        host_gone: false,
        unplayable: Vec::new(),
        needs_plugin: None,
        asked: Vec::new(),
    }
}

#[test]
fn the_host_lets_in_or_refuses_who_knocks_and_hears_why_guests_only_ask() {
    use nori_core::remote::{wire::{JamMember, Role, Unreachable}, JamGuests};
    use crate::app::DeviceRow;
    let mut a = app();
    a.devices.on = true;
    a.devices.jam_start = Some(nori_core::remote::JamStart::Hosting);
    let mut j = jam();
    j.ask_first = true;
    j.knocking = vec![JamMember { id: "ana".into(), name: "Ana".into(), role: Role::Guest }];
    j.guests = JamGuests::Unreachable { why: Unreachable::SharingOff };
    a.devices.jam = Some(j);
    a.queue = Some(queue_of(3, 0));
    key(&mut a, KeyCode::Char('C'));
    let at = |a: &mut App, row| a.devices.sel.at = a.devices.rows().iter().position(|r| *r == row).unwrap();
    draw(&mut a, 160, 30);
    at(&mut a, DeviceRow::Knock(0));
    let s = draw(&mut a, 160, 30);
    assert!(s.lines().any(|l| l.contains("Ana wants to join") && l.contains("⏎ let in · d no")), "{s}");
    assert!(s.contains("Turn on sharing in Navidrome"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::JamAdmit("ana".into(), true)));
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::JamAdmit("ana".into(), false)));
    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Jam · Ana wants to join"), "the player bar says it on every page:\n{s}");

    // A plain guest sees nobody knocking; an admin lets them in too.
    let mut g = guest();
    g.devices.jam.as_mut().unwrap().knocking = vec![JamMember { id: "ana".into(), name: "Ana".into(), role: Role::Guest }];
    g.queue = Some(queue_of(3, 0));
    assert!(!g.devices.rows().contains(&DeviceRow::Knock(0)));
    g.devices.jam.as_mut().unwrap().members[1].role = Role::Admin;
    assert!(g.devices.rows().contains(&DeviceRow::Knock(0)));
}

#[test]
fn jam_peer_modal_requires_an_explicit_answer() {
    for mut view in [jam(), guest_jam()] {
        let mut a = app();
        view.peer_prompt = true;
        a.devices.jam = Some(view);
        let s = draw(&mut a, 80, 24);
        assert!(s.contains("Use P2P for this Jam?") && s.contains("IP address") && s.contains("Esc Cancel"), "{s}");
        key(&mut a, KeyCode::Enter);
        assert!(a.cmds.is_empty());
        key(&mut a, KeyCode::Esc);
        assert_eq!(a.cmds.pop(), Some(Cmd::JamPeerAnswer(false)));
        key(&mut a, KeyCode::Char('Y'));
        assert_eq!(a.cmds.pop(), Some(Cmd::JamPeerAnswer(true)));
    }
}

/// Who waits is asked about over the page, one at a time, until the devices list them.
#[test]
fn a_jam_request_is_answered_over_the_page() {
    use nori_core::remote::{wire::Op, JamCall};
    let mut a = app();
    a.devices.on = true;
    let knock = JamCall::Knock { member: "ana".into(), name: "Ana".into() };
    let song = |provider| JamCall::Song { request: 7, name: "Gus".into(), title: "Wish".into(), cover: None, provider };
    a.devices.jam = Some(nori_core::remote::JamView { asked: vec![knock, song(false)], ..jam() });
    let s = draw(&mut a, 120, 30);
    dump("jam-knock", &s);
    assert!(s.contains("Ana wants to join") && s.contains("Y Let in") && s.contains("Z Decline") && s.contains("+1"), "{s}");
    assert!(!s.contains("asked for"), "said once, over the page: {s}");
    key(&mut a, KeyCode::Char('Y'));
    key(&mut a, KeyCode::Char('Z'));
    let admit = |accept| Cmd::JamAnswer(Box::new(Op::Admit { member: "ana".into(), accept }));
    assert_eq!(a.cmds, [admit(true), admit(false)]);
    a.cmds.clear();
    a.devices.jam.as_mut().unwrap().asked = vec![song(true)];
    let s = draw(&mut a, 120, 30);
    dump("jam-song", &s);
    assert!(s.contains("Gus asked for “Wish”") && s.contains(crate::text::jam_downloads()) && s.contains("Y Accept"), "{s}");
    for (yes, button) in [(true, Button::JamAnswer(true)), (false, Button::JamAnswer(false))] {
        let at = hit_rect(&a, Hit::Button(button));
        click(&mut a, at.x, at.y);
        assert_eq!(a.cmds.pop(), Some(Cmd::JamAnswer(Box::new(Op::Decide { request: 7, accept: yes }))));
        draw(&mut a, 120, 30);
    }
    // The devices list everyone who waits themselves.
    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 120, 30);
    assert!(!s.contains("Y Accept") && s.contains("Wish · asked by Gus"), "{s}");
    a.devices.jam.as_mut().unwrap().asked.clear();
    key(&mut a, KeyCode::Esc);
    assert!(!draw(&mut a, 120, 30).contains("Y Accept"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('Y'));
    assert!(a.cmds.is_empty(), "nobody waits");
}

/// Enter twice in the devices lets both in, and a third opens or leaves nothing by surprise.
#[test]
fn once_one_who_waits_is_answered_the_next_is_selected() {
    use crate::app::DeviceRow;
    use nori_core::remote::wire::{JamMember, Role};
    let member = |id: &str, role| JamMember { id: id.into(), name: id.to_uppercase(), role };
    let mut a = app();
    a.devices.on = true;
    a.devices.jam = Some(nori_core::remote::JamView { pending: Vec::new(), knocking: vec![member("ana", Role::Guest), member("bo", Role::Guest)], ..jam() });
    a.set_panel(Panel::Devices);
    let first = a.devices.rows().iter().position(|r| *r == DeviceRow::Knock(0)).unwrap();
    a.devices.sel.at = first;
    for who in ["ana", "bo"] {
        a.cmds.clear();
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds, [Cmd::JamAdmit(who.into(), true)]);
        a.update_devices(|d| { d.jam.as_mut().unwrap().knocking.remove(0); });
    }
    assert_eq!(a.devices.rows()[a.devices.sel.at], DeviceRow::Here);

    // A silent admin guest has no row of its own: not the jam's, which it would leave.
    a.devices.silent = true;
    a.devices.jam = Some(nori_core::remote::JamView { hosting: false, you: "me".into(), members: vec![member("host", Role::Host), member("me", Role::Admin)], pending: Vec::new(), knocking: vec![member("ana", Role::Guest)], ..jam() });
    a.devices.sel.at = a.devices.rows().iter().position(|r| *r == DeviceRow::Knock(0)).unwrap();
    a.update_devices(|d| d.jam.as_mut().unwrap().knocking.clear());
    assert_eq!(a.devices.rows()[a.devices.sel.at], DeviceRow::Listen);
}

#[test]
fn a_guest_sees_it_waits_its_host_gone_needs_the_plugin_and_songs_skipped_here() {
    let mut a = guest();
    a.queue = Some(queue_of(3, 0));
    a.devices.jam.as_mut().unwrap().waiting = true;
    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Waiting for the host to let you in"), "{s}");
    assert!(!s.contains("joined") && !s.contains("No one yet") && !s.contains("Gus, Dee"), "who is in there is not known yet:\n{s}");
    let j = a.devices.jam.as_mut().unwrap();
    j.waiting = false;
    j.host_gone = true;
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("The host left.") && !s.contains("Waiting for the host"), "{s}");
    let j = a.devices.jam.as_mut().unwrap();
    j.host_gone = false;
    j.needs_plugin = Some("Tunes".into());
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Install Tunes to listen from another network"), "{s}");
    a.devices.jam.as_mut().unwrap().needs_plugin = None;
    let skipped = a.queue.as_ref().unwrap().songs[1].id.clone();
    a.devices.jam.as_mut().unwrap().unplayable = vec![skipped];
    key(&mut a, KeyCode::Char('Q'));
    let s = draw(&mut a, 160, 30);
    assert_eq!(s.matches("· skipped here").count(), 1, "{s}");
    assert!(s.lines().any(|l| l.contains("Song 1 · skipped here")), "{s}");
}

/// An app open on a jam guest's profile, in `guest_jam`.
fn guest() -> App {
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(true);
    a.devices.jam = Some(guest_jam());
    a
}

#[test]
fn joining_a_jam_with_its_invite_link() {
    let link = "https://octo.example/nori/jam#s=https%3A%2F%2Focto.example&k=c1a952e5";
    let mut a = app();
    key(&mut a, KeyCode::Char('o'));
    chars(&mut a, "hello");
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 120, 30);
    dump("join", &s);
    assert!(s.contains(crate::text::join_how()) && s.contains("hello▏") && s.contains("Not a Jam invite"), "{s}");
    assert!(a.cmds.is_empty());
    a.handle(Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
    a.handle(Msg::Paste(link.into()));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::JoinJam(link.into())]);
    assert!(draw(&mut a, 120, 30).contains(crate::text::joining()));
    key(&mut a, KeyCode::Char('x'));
    assert!(matches!(&a.overlay, Some(Overlay::Join { text, .. }) if text == link), "no typing while it joins");
    a.handle(Msg::Joined(Err(crate::text::jam_join_failed(&nori_host::JoinError::Failed(nori_core::remote::JamError::Request { error: nori_core::transport::NetError::Http { status: 404 } })))));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("Jam not found. Ask for a new link.") && !s.contains(crate::text::joining()), "{s}");
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());

    // The link pasted anywhere offers to join; other text searches.
    a.handle(Msg::Paste(link.into()));
    assert!(matches!(&a.overlay, Some(Overlay::Join { text, .. }) if text == link));
    a.overlay = None;
    a.handle(Msg::Paste("blue".into()));
    assert!(a.overlay.is_none() && a.view == View::Search && a.search.text == "blue");

    // And from the settings, under Other devices.
    a.go(View::Settings);
    let pages = a.settings.pages(&a.prefs).to_vec();
    let lines: Vec<_> = SettingsView::lines(&pages).collect();
    let at = lines.iter().position(|l| matches!(l, Line::Row(Row::Button { title, .. }) if title == tr("Join a Jam"))).expect("the button");
    down_to_setting(&mut a, &lines, at);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::Join { .. })));
}

#[test]
fn join_a_jam_lists_the_jams_nearby_at_the_top() {
    let jam = |host: &str, k: &str| nori_core::sync::NearbyJam { service: format!("{host}-jam"), host: host.into(), link: format!("nori://jam?s=https%3A%2F%2Fsync.example&k={k}&h=h") };
    let mut a = app();
    key(&mut a, KeyCode::Char('o'));
    assert!(!draw(&mut a, 120, 30).contains("NEARBY"), "none listed while none is found");
    a.settings.own.sync.jams = vec![jam("Pixel", "k1"), jam("Desk", "k2")];
    let s = draw(&mut a, 120, 30);
    dump("join-nearby", &s);
    let nearby = s.lines().position(|l| l.contains("NEARBY")).expect("the jams nearby");
    let how = s.lines().position(|l| l.contains(crate::text::join_how())).unwrap();
    assert!(nearby < how && s.contains("› Pixel’s Jam") && s.contains("  Desk’s Jam"), "above the link, the first picked:\n{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    assert!(draw(&mut a, 120, 30).contains("› Desk’s Jam"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::JoinJam(jam("Desk", "k2").link)], "enter joins the one picked");
    a.handle(Msg::Joined(Err("gone".into())));
    chars(&mut a, "x");
    assert!(!draw(&mut a, 120, 30).contains("› "), "typing a link picks none");
}

/// The devices panel lists the jam another of the user's devices hosts, and Enter there joins it.
#[test]
fn the_devices_panel_joins_a_jam_on_another_device() {
    use crate::app::DeviceRow;
    let link = "nori://jam?s=https%3A%2F%2Fsync.example&k=k1&h=h".to_string();
    let mut a = app();
    a.devices.on = true;
    key(&mut a, KeyCode::Char('C'));
    a.update_devices(|d| d.jams.push(nori_core::sync::NearbyJam { service: "desk".into(), host: "Desk".into(), link: link.clone() }));
    assert!(draw(&mut a, 120, 30).contains("Desk’s Jam"));
    a.devices.sel.at = a.devices.rows().iter().position(|r| *r == DeviceRow::Hosted(0)).unwrap();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::JoinJam(link)]);
    assert!(matches!(a.overlay, Some(Overlay::Join { busy: true, .. })), "says how joining goes");
    a.update_devices(|d| d.jam = Some(jam()));
    assert!(!a.devices.rows().contains(&DeviceRow::Hosted(0)), "in a jam no other is offered");
}

#[test]
fn a_guest_browses_the_hosts_library_and_asks_for_songs() {
    let mut a = guest();
    a.go(View::Songs);
    assert!(!a.cmds.contains(&Cmd::Load(Req::Playlists)), "the host's playlists are not the guest's");
    let songs = vec![song("1", "One", 200), song("2", "Two", 200), song("3", "Three", 200)];
    star(&mut a, nori_core::client::Starrable::Song, nori_core::ItemKey::own("3"), true);
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(songs.clone(), true))));
    let s = draw(&mut a, 160, 30);
    dump("guest-songs", &s);
    let row = |text: &str| s.lines().find(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} missing:\n{s}")).to_string();
    assert!(row("Two").contains("Asked"), "the song this guest asked for:\n{s}");
    assert!(!row("One ").contains("Asked") && !row("Three").contains('好'), "another's request, and no seals:\n{s}");
    for gone in ["Downloads", "Playlists", "Favorites"] {
        assert!(!s.contains(gone), "{gone} is the account's:\n{s}");
    }
    assert!(s.contains("Settings"), "this computer's own, a guest's too:\n{s}");
    assert!(s.contains("Jam · Desk · 2 joined") && !s.contains('▶'), "the jam, and no controls:\n{s}");

    // Picking a song plays it, which the session asks the host for; the account's keys do nothing.
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Play { songs, start: 0, shuffle: false, from: Some(nori_core::PageOrigin::new(nori_core::OriginKind::Songs, "")) }]);
    a.cmds.clear();
    for k in ['f', 'D', ' ', 'n', 's', 'i', '5'] {
        key(&mut a, KeyCode::Char(k));
    }
    assert!(a.cmds.is_empty() && a.view == View::Songs, "{:?} {:?}", a.cmds, a.view);
    key(&mut a, KeyCode::Char('a'));
    assert_eq!(a.cmds, [Cmd::Enqueue(vec![song("1", "One", 200)], false)]);
}

/// A jam guest's player offers what its role reaches (Spotify's Jam): listening along, play and pause of
/// its own, saying so while it paused here; an admin's skips are the host's too. Shuffle and repeat
/// stay the host's.
#[test]
fn a_guests_controls_go_by_its_role() {
    use nori_core::remote::wire::Role;
    use nori_core::remote::{Controls, JamControls};
    let mut a = guest();
    a.go(View::Songs);
    a.song = Some(song("h1", "Host song", 200));
    a.devices.controls = Some(JamControls { controls: Controls::of(Role::Guest, true), audio: Some(nori_core::remote::JamAudio::Paused),
        asks: true,
        playing: false, paused_here: true, waiting: false });
    let s = draw(&mut a, 160, 30);
    dump("guest-paused-here", &s);
    assert!(s.contains(" ▶ ") && s.contains(crate::text::jam_paused_here()), "play, and paused here:\n{s}");
    // Listening along, its music does not come: said for as long as it lasts.
    let here = a.devices.controls.unwrap();
    a.devices.controls = Some(JamControls { playing: true, paused_here: false, waiting: true, ..here });
    let s = draw(&mut a, 160, 30);
    assert!(s.contains(crate::text::waiting_for_server()) && !s.contains(crate::text::jam_paused_here()), "waiting for its music:\n{s}");
    a.devices.controls = Some(here);
    a.full = true;
    let s = draw(&mut a, 160, 30);
    assert!(!s.contains('⏮') && !s.contains("Shuffle"), "play only:\n{s}");
    a.full = false;
    a.cmds.clear();
    for k in [' ', 'n', 's'] {
        key(&mut a, KeyCode::Char(k));
    }
    assert_eq!(a.cmds, [Cmd::Toggle], "its play, not a skip");

    a.devices.controls = Some(JamControls { controls: Controls::of(Role::Admin, true), audio: Some(nori_core::remote::JamAudio::Listening),
        asks: false, playing: true, paused_here: false, waiting: false });
    assert!(draw(&mut a, 160, 30).contains("Jam · Desk"));
    a.full = true;
    let s = draw(&mut a, 160, 30);
    assert!(s.contains('⏮') && s.contains('⏭'), "the host's skips:\n{s}");
    a.full = false;
    a.cmds.clear();
    for k in [' ', 'n', 's'] {
        key(&mut a, KeyCode::Char(k));
    }
    assert_eq!(a.cmds, [Cmd::Toggle, Cmd::Next]);
}

#[test]
fn a_guests_devices_show_the_jam() {
    use crate::app::DeviceRow;
    let mut a = guest();
    a.devices.added.insert(2, "Gus".into());
    a.queue = Some(queue_of(4, 1));
    key(&mut a, KeyCode::Char('Q'));
    let s = draw(&mut a, 160, 30);
    dump("guest-queue", &s);
    assert!(s.contains("Song 2 · Gus") && !s.contains("Listen here"), "{s}");
    // Opens on the song playing, which a guest cannot jump to or take out.
    assert_eq!(a.queue_sel.at, 1);
    for k in [KeyCode::Enter, KeyCode::Char('d'), KeyCode::Char('J')] {
        key(&mut a, k);
    }
    assert!(a.cmds.is_empty(), "{:?}", a.cmds);

    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 160, 30);
    dump("guest-devices", &s);
    let row = |text: &str| s.lines().find(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} missing:\n{s}")).to_string();
    in_order(&s, &["Desk’s Jam", "Gus, Dee", "Listen here", "You asked for", "Two · waiting for Desk"]);
    assert!(!s.contains("One") && row("Desk’s Jam").contains("Leave") && !s.contains("⏎ add"), "only its own request, nothing to decide:\n{s}");
    let at = |a: &mut App, row| a.devices.sel.at = a.devices.rows().iter().position(|r| *r == row).unwrap();
    at(&mut a, DeviceRow::Ask(0));
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('d'));
    assert!(a.cmds.is_empty(), "the host decides");

    // Listen here: asked for, then playing here, or why not.
    at(&mut a, DeviceRow::Listen);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Listen(true)));
    a.devices.jam.as_mut().unwrap().listening = nori_core::remote::Listening::HostOff;
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Listen here") && s.contains("⏎ stop") && s.contains("The host turned off listening along"), "{s}");
    a.devices.jam.as_mut().unwrap().listening = nori_core::remote::Listening::Playing;
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Playing here") && s.contains("⏎ stop") && !s.contains("The host doesn't"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Listen(false)));

    // Leave.
    at(&mut a, DeviceRow::Jam);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::LeaveJam));
    // The player bar's jam opens the devices.
    key(&mut a, KeyCode::Esc);
    a.panel = Panel::Lyrics;
    draw(&mut a, 160, 30);
    let line = hit_rect(&a, Hit::Button(crate::app::Button::Panel(Panel::Devices)));
    click(&mut a, line.x + 3, line.y);
    assert_eq!((a.full, a.panel), (true, Panel::Devices));
}

/// The main screens with a library in them, at a terminal's usual size and a wide one: each shows what it
/// is about. `NORI_TUI_DUMP` keeps them for a look.
#[test]
fn the_main_screens() {
    let albums: Vec<Album> = ["Blue Train", "Kind of Blue", "Mingus Ah Um", "Time Out", "Moanin'", "Saxophone Colossus", "Somethin' Else", "Speak No Evil", "Maiden Voyage", "Head Hunters", "The Black Saint", "Out to Lunch"]
        .iter()
        .enumerate()
        .map(|(i, n)| Album { artist: ["John Coltrane", "Miles Davis", "Charles Mingus"][i % 3].into(), year: 1957 + i as u32, song_count: 6 + i as u32, ..album(&format!("al-{i}"), n) })
        .collect();
    let tracks: Vec<Song> = ["Blue Train", "Moment's Notice", "Locomotion", "I'm Old Fashioned", "Lazy Bird"]
        .iter()
        .enumerate()
        .map(|(i, t)| Song { track: i as u32 + 1, album: "Blue Train".into(), artist: "John Coltrane".into(), suffix: "flac".into(), bit_depth: 16, sampling_rate: 44_100, starred: i == 1, ..song(&format!("t{i}"), t, 300 + 37 * i as u32) })
        .collect();
    let screens = |a: &mut App, w: u16, h: u16, mode: &str| {
        // Kept as drawn: the dump's colors are the last frame's.
        let shot = |a: &mut App, name: &'static str| {
            let s = draw(a, w, h);
            dump(&format!("{name}-{w}x{h}-{mode}"), &s);
            (name, s)
        };
        let mut out = Vec::new();
        a.go(View::Home);
        let played = Some(Shelf { row: None, title: "Recently played".into(), items: albums[..6].iter().cloned().map(Item::Album).collect() });
        let added = Some(Shelf { row: None, title: "Recently added".into(), items: albums[6..].iter().cloned().map(Item::Album).collect() });
        a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![played, added]))));
        out.push(shot(a, "home"));
        a.go(View::Albums);
        a.handle(Msg::Data(albums_req(), Ok(Data::Albums(albums.clone()))));
        out.push(shot(a, "library"));
        a.open_album("al-0".into(), None);
        a.handle(Msg::Data(Req::Album("al-0".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(albums[0].clone(), tracks.clone(), vec![]))))));
        out.push(shot(a, "album"));
        a.do_action(crate::keys::Action::Panel(Panel::Queue));
        out.push(shot(a, "player"));
        a.go(View::Settings);
        out.push(shot(a, "settings"));
        // The look's group: its season and appearance.
        let look = groups().position(|g| g.id == crate::settings_view::Gid::Core(nori_core::settings_pages::SettingsPage::Look)).expect("the look");
        a.settings.jump(look);
        out.push(shot(a, "appearance"));
        a.go(View::Search);
        chars(a, "blue");
        let found = nori_core::SearchResult { songs: tracks[..2].to_vec(), albums: albums[..2].to_vec(), artists: vec![nori_core::Artist { id: "ar-1".into(), name: "John Coltrane".into(), album_count: Some(12), ..Default::default() }], playlists: vec![] };
        a.search.view = Some(answered("blue", found, None));
        out.push(shot(a, "search"));
        out
    };
    let modes = [("dark", nori_core::settings::ThemeMode::Dark), ("light", nori_core::settings::ThemeMode::Light)];
    for ((w, h), (mode, theme)) in [(80, 24), (160, 48)].into_iter().flat_map(|size| modes.map(|m| (size, m))) {
        let mut a = app_over(StoredPrefs { theme, season: nori_core::settings::ThemeSeason::Autumn, ..StoredPrefs::default() });
        in_use(&mut a, "music.example");
        a.heard(Some(tracks[1].clone()));
        a.queue = Some(queued(tracks.clone(), vec![], 1));
        a.now = crate::app::Now { state: State::Playing, position_ms: 95_000, at: moment(), fading_until: None, speed: 1.0, mixing: false, mix_in_ms: None, mix_out: None, buffering: false };
        for (name, s) in screens(&mut a, w, h, mode) {
            let want = match name {
                "home" => "Kind of Blue",
                "library" => "Mingus Ah Um",
                "album" => "Locomotion",
                "player" => "Locomotion",
                "settings" => "Playback",
                "appearance" => "Season",
                _ => "John Coltrane",
            };
            assert!(s.to_lowercase().contains(&want.to_lowercase()), "{name} at {w}x{h}:\n{s}");
            assert!(s.contains("Moment's Notice"), "{name} at {w}x{h} shows the song playing:\n{s}");
        }
    }
}

/// The albums' first page in the first order.
fn albums_req() -> Req {
    Req::Albums { order: nori_core::browse::AlbumOrder::saved(Default::default(), false), favorites: false, filter: Default::default(), offset: 0 }
}

/// The songs' first page by title.
fn songs_req() -> Req {
    Req::Songs { sort: nori_core::browse::SongSort::Title, starred: false, filter: Default::default(), offset: 0 }
}

/// Home: the queue another device left first, to carry on with or close, as the phone's Continue card;
/// For you's mixes; each library row whole from its heading, a page at a time.
#[test]
fn home_offers_the_queue_left_and_the_mixes() {
    use nori_core::library::{QueueBy, QueueOffer};
    use nori_core::mixes::board::{MixName, MixTile};
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(false);
    a.go(View::Home);
    assert!(a.cmds.contains(&Cmd::LookForOffer), "{:?}", a.cmds);
    let mut songs = vec![song("o1", "Left Off", 200), song("o2", "Next Up", 200)];
    songs[1].artist = "فيروز".into();
    let offer = QueueOffer { by: QueueBy::Nori, songs: songs.clone(), index: 1, position_ms: 42_000 };
    a.handle(Msg::Offer(Some(offer.clone())));
    let tiles = vec![MixTile { id: "favourites".into(), name: MixName::Favourites, covers: vec![], favourites: true }, MixTile { id: "quick".into(), name: MixName::QuickPicks, covers: vec![], favourites: false }];
    a.handle(Msg::Data(Req::Home, Ok(Data::Mixes(tiles))));
    a.handle(Msg::Data(Req::Home, Ok(Data::HomeShelves(vec![Some(Shelf { row: Some(nori_core::settings::HomeRow::Newest), title: "Recently added".into(), items: vec![Item::Album(album("al-1", "One"))] })]))));
    let s = draw(&mut a, 120, 30);
    dump("home-offer", &s);
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    let at = lines.iter().position(|l| l.starts_with("Continue")).unwrap_or_else(|| panic!("{s}"));
    // Ratatui drops zero-width isolates from the cells without moving the buttons.
    assert!(lines[at].contains("Next Up  فيروز · 2 of 2") && lines[at].ends_with("Resume   Close"), "{s}");
    assert!(lines[at + 2] == "For you" && lines[at + 3].starts_with("Favorites") && lines[at + 4].starts_with("Quick picks"), "{s}");
    // Enter on it plays the queue where it was left; d closes it; neither comes back.
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::TakeOffer(offer.clone())]);
    assert!(a.home.offer.shown().is_none() && a.home.line() == Some(crate::app::HomeLine::Shelf(crate::app::ShelfAt::ForYou)));
    a.handle(Msg::Offer(Some(offer.clone())));
    key(&mut a, KeyCode::Char('g'));
    key(&mut a, KeyCode::Char('d'));
    assert_eq!(a.cmds.last(), Some(&Cmd::DismissOffer(offer.clone())));
    // An offer whose song is playing here is gone.
    a.handle(Msg::Offer(Some(offer)));
    a.heard(Some(song("o2", "Next Up", 200)));
    assert!(a.home.offer.shown().is_none(), "the player shows its song");
    // A mix opens as a page.
    key(&mut a, KeyCode::Char('g'));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Load(Req::Mix("quick".into()))]);
    key(&mut a, KeyCode::Esc);
    // The library row's heading: its full view, read from the start and a page on near its end.
    key(&mut a, KeyCode::Down);
    assert_eq!(a.home.line(), Some(crate::app::HomeLine::Shelf(crate::app::ShelfAt::Row(0))));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    let row = nori_core::settings::HomeRow::Newest;
    assert_eq!(a.cmds, [Cmd::Load(Req::Row { row, offset: 0 })]);
    let page: Vec<Item> = (0..60).map(|i| Item::Album(album(&format!("n{i}"), &format!("New {i}")))).collect();
    a.handle(Msg::Data(Req::Row { row, offset: 0 }, Ok(Data::Row(page, false))));
    assert!(draw(&mut a, 120, 30).contains("New 0"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('G'));
    assert_eq!(a.cmds, [Cmd::Load(Req::Row { row, offset: 60 })]);
    // A page that fails keeps what is listed, and is asked for again as the selection moves on.
    a.handle(Msg::Data(Req::Row { row, offset: 60 }, Err("offline".into())));
    assert!(draw(&mut a, 120, 30).contains("New 59"));
    a.cmds.clear();
    key(&mut a, KeyCode::Up);
    assert_eq!(a.cmds, [Cmd::Load(Req::Row { row, offset: 60 })]);
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    assert!(a.cmds.is_empty(), "one page on its way: {:?}", a.cmds);
    a.handle(Msg::Data(Req::Row { row, offset: 60 }, Ok(Data::Row(vec![Item::Album(album("n60", "New 60"))], true))));
    assert!(matches!(a.page(), Some(crate::app::Page::Row { items, pages, .. }) if items.len() == 61 && !pages.more()));
}

/// A page's head, as the phone's: its title with the seal, who made it with Play and Shuffle, then the
/// list's head with what it holds and what the core offers (`page_actions`), its download entry by what is
/// downloaded; a mix also Save as playlist and New mix; an artist's albums under their shelves.
#[test]
fn page_heads_offer_what_the_core_says() {
    use nori_core::menus::{DownloadAct, PageAction, SongDownload};
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(false);
    a.open_album("al-1".into(), None);
    let songs = vec![song("1", "One", 200), song("2", "Two", 200), song("3", "Three", 200)];
    a.handle(Msg::Data(Req::Album("al-1".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-1", "Record"), songs.clone(), vec![]))))));
    assert_eq!(a.cmds.last(), Some(&Cmd::ReadDownloads(vec![ItemKey::own("1"), ItemKey::own("2"), ItemKey::own("3")])), "what is downloaded, read");
    let s = draw(&mut a, 120, 30);
    dump("album-head", &s);
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    let at = lines.iter().position(|l| l.starts_with("Record")).unwrap_or_else(|| panic!("{s}"));
    assert!(lines[at + 1].starts_with("Someone") && lines[at + 1].ends_with("Play   Shuffle"), "{s}");
    assert!(lines[at + 2].starts_with("2001 · 3 songs") && lines[at + 2].ends_with("Download   Add to queue   Share link"), "{s}");
    assert!(!s.contains("ALBUM"), "no caption over the title:\n{s}");
    // One of three downloaded: the others; two pending: stop them; all three: their removal.
    a.knows_downloads(vec![ItemKey::own("1")], vec![SongDownload::Done]);
    assert!(draw(&mut a, 120, 30).contains("Download the other 2   Add to queue"));
    a.knows_downloads(vec![ItemKey::own("2"), ItemKey::own("3")], vec![SongDownload::Pending, SongDownload::Pending]);
    assert!(draw(&mut a, 120, 30).contains("Stop download   Add to queue"));
    let stop = hit_rect(&a, Hit::Button(Button::Page(PageAction::Download { act: DownloadAct::Stop })));
    a.cmds.clear();
    click(&mut a, stop.x, stop.y);
    assert_eq!(a.cmds, vec![Cmd::DownloadStop(vec![ItemKey::own("2"), ItemKey::own("3")])]);
    a.knows_downloads(vec![ItemKey::own("2"), ItemKey::own("3")], vec![SongDownload::Done, SongDownload::Done]);
    assert!(draw(&mut a, 120, 30).contains("Remove downloads   Add to queue"));
    let remove = hit_rect(&a, Hit::Button(Button::Page(PageAction::Download { act: DownloadAct::Remove })));
    a.cmds.clear();
    click(&mut a, remove.x, remove.y);
    assert!(a.cmds.is_empty() && draw(&mut a, 120, 30).contains("Remove 3 downloads?"), "a removal asks first");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, vec![Cmd::DownloadRemove(songs.iter().map(nori_core::Keyed::key).collect())]);
    let add = hit_rect(&a, Hit::Button(Button::Page(PageAction::AddToQueue)));
    click(&mut a, add.x, add.y);
    assert!(matches!(a.cmds.last(), Some(Cmd::EnqueueFetch(crate::backend::Fetch::Album(id, _), false)) if id == "al-1"));

    // A mix: Save as playlist after Play and Shuffle, New mix in its list's head.
    let sheet = nori_core::mixes::board::MixSheet { id: "discover".into(), name: nori_core::mixes::board::MixName::Discover, songs: songs.clone(), covers: vec![], refreshable: true, favourites: false, seconds: 600 };
    a.open_page(crate::app::Page::Mix { id: "discover".into(), detail: crate::app::Load::Loading, sel: Default::default() });
    a.handle(Msg::Data(Req::Mix("discover".into()), Ok(Data::Mix(Box::new(sheet)))));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("Discover") && s.contains("Play   Shuffle   Save as playlist") && s.contains("New mix   Remove downloads   Add to queue"), "{s}");
    let save = hit_rect(&a, Hit::Button(Button::SaveMix));
    click(&mut a, save.x, save.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::SaveMix { title: "Discover".into(), songs: songs.clone() }));
    let redraw = hit_rect(&a, Hit::Button(Button::Page(PageAction::Refresh)));
    click(&mut a, redraw.x, redraw.y);
    assert_eq!(a.cmds.last(), Some(&Cmd::RedrawMix("discover".into())));
    a.handle(Msg::Reload(Req::Mix("discover".into())));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Mix("discover".into()))), "drawn again, read again");
    let empty = nori_core::mixes::board::MixSheet { id: "discover".into(), name: nori_core::mixes::board::MixName::Discover, songs: vec![], covers: vec![], refreshable: true, favourites: false, seconds: 0 };
    a.handle(Msg::Data(Req::Mix("discover".into()), Ok(Data::Mix(Box::new(empty)))));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("No songs yet") && s.contains("New mix") && !s.contains("Save as playlist"), "{s}");
    assert!(!a.hits.iter().any(|(_, hit)| matches!(hit, Hit::Button(Button::PlayAll | Button::ShuffleAll))));

    // An artist: the albums under their shelves, the first selected.
    let albums = vec![Album { year: 2001, ..album("a1", "Long Player") }, Album { year: 2003, release_types: vec!["Single".into()], ..album("a2", "Short One") }];
    a.open_artist("ar-1".into(), None);
    let d = nori_core::ArtistDetail::new(nori_core::Artist { id: "ar-1".into(), name: "Band".into(), ..Default::default() }, albums, vec![]);
    a.handle(Msg::Data(Req::Artist("ar-1".into(), None), Ok(Data::Artist(Box::new(d)))));
    let s = draw(&mut a, 120, 30);
    dump("artist", &s);
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    let at = lines.iter().position(|l| l.starts_with("Albums")).unwrap_or_else(|| panic!("{s}"));
    assert!(lines[at + 1].starts_with("Long Player") && lines[at + 2].starts_with("Singles") && lines[at + 3].starts_with("Short One"), "{s}");
    assert!(s.contains("2 releases") && s.contains("Download everything   Add to queue"), "{s}");
    assert!(matches!(a.selected(), Some(Item::Album(al)) if al.id == "a1"));
}

#[test]
fn the_player_menu_restarts_the_same_queue_entry_with_its_original_recording() {
    use crate::menu::{MenuAct, MenuLine};
    let mut a = app();
    let c = client(&a, AGREED);
    a.client = std::sync::Arc::downgrade(&c);
    let mut track = song("1", "Glass Harbour", 200);
    track.source = Some("library".into());
    // The original must belong to an open member before the player can offer it.
    let member = nori_core::settings::SavedServer { id: "library".into(), url: "http://music.example".into(), ..Default::default() };
    c.core().clone().open_source(String::new(), member, std::sync::Arc::new(Answers(AGREED)), Default::default()).unwrap();
    let id = nori_core::Keyed::key(&track);
    let queue = vec![id.clone(), nori_core::ItemKey::own("1"), id.clone()];
    a.shared.set(queue.clone(), Some(2), false, None);
    a.song = Some(track);
    a.full = true;
    key(&mut a, KeyCode::Char('m'));
    let plain = draw(&mut a, 120, 40);
    dump("original-before", &plain);
    assert!(!plain.contains("Play original"));
    key(&mut a, KeyCode::Esc);

    c.recording_opened(&id, true);
    a.devices.active = Some(("other".into(), "Other device".into()));
    key(&mut a, KeyCode::Char('m'));
    assert!(!draw(&mut a, 120, 40).contains("Play original"));
    key(&mut a, KeyCode::Esc);
    a.devices.active = None;
    key(&mut a, KeyCode::Char('m'));
    let alternate = draw(&mut a, 120, 40);
    dump("original-after", &alternate);
    assert!(alternate.contains("Play original"), "{alternate}");
    let Some(Overlay::Menu { lines, sel, .. }) = &mut a.overlay else { panic!("no player menu") };
    sel.at = lines.iter().position(|l| *l == MenuLine::Act(MenuAct::Song(nori_core::menus::SongAction::PlayOriginal))).unwrap();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Jump(2)));
    assert_eq!(a.shared.playlist(|p| p.ids().to_vec()), queue);
    key(&mut a, KeyCode::Char('m'));
    assert!(!draw(&mut a, 120, 40).contains("Play original"));
}

/// The full player's menu has the sleep timer: its choices are the core's, "Off" first while one runs,
/// and a pick goes to the session.
#[test]
fn the_players_menu_sets_the_sleep_timer() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::menus::{SleepChoice, SongAction};
    let mut a = app();
    a.song = Some(song("1", "One", 200));
    a.full = true;
    let pick = |a: &mut App, line: MenuLine| {
        key(a, KeyCode::Char('m'));
        let Some(Overlay::Menu { lines, sel, .. }) = &mut a.overlay else { panic!("no menu") };
        if !lines.contains(&line) {
            sel.at = lines.iter().position(|l| matches!(l, MenuLine::More(_))).expect("more");
            key(a, KeyCode::Enter);
        }
        let Some(Overlay::Menu { lines, sel, .. }) = &mut a.overlay else { panic!("no menu") };
        sel.at = lines.iter().position(|l| *l == line).unwrap_or_else(|| panic!("{line:?} in {lines:?}"));
        key(a, KeyCode::Enter);
    };
    pick(&mut a, MenuLine::Act(MenuAct::Song(SongAction::SleepTimer)));
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("no choices") };
    assert_eq!(options[0].0, "15 minutes", "nothing to turn off");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sleep(SleepChoice { minutes: 30, end_of_track: false, songs: 0 })));
    a.shared.sleep_pick(SleepChoice { minutes: 30, end_of_track: false, songs: 0 }, 0);
    pick(&mut a, MenuLine::Act(MenuAct::Song(SongAction::SleepTimer)));
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("no choices") };
    assert_eq!(options[0].0, "Off", "a timer runs");
}

/// A mix on For you has its menu, as an album's: Play, Play next and Add to queue, which queues it whole.
#[test]
fn a_mixs_menu_plays_it_next() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::mixes::board::{MixName, MixTile};
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(false);
    a.go(View::Home);
    a.handle(Msg::Data(Req::Home, Ok(Data::Mixes(vec![MixTile { id: "quick".into(), name: MixName::QuickPicks, covers: vec![], favourites: false }]))));
    assert_eq!(a.home.line(), Some(crate::app::HomeLine::Shelf(crate::app::ShelfAt::ForYou)));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Char('m'));
    let Some(Overlay::Menu { title, lines, .. }) = &a.overlay else { panic!("no menu: {}", draw(&mut a, 120, 30)) };
    assert_eq!((title.as_str(), &lines[..]), ("Quick picks", &[MenuLine::Act(MenuAct::Play), MenuLine::Act(MenuAct::PlayNext), MenuLine::Act(MenuAct::AddToQueue)][..]));
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = 1;
    }
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::EnqueueFetch(crate::backend::Fetch::Mix("quick".into()), true)]);
}

/// m opens the menu of what is selected: a song's lines as the core lists them, the less used under More,
/// then on a page the page's own; an album's Play, Play next and Add to queue. Enter does the line.
#[test]
fn the_menu_lists_what_the_core_offers() {
    use crate::menu::{MenuAct, MenuLine};
    use nori_core::menus::SongAction;
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(false);
    a.open_album("al-1".into(), None);
    let songs = vec![Song { album_id: Some("al-1".into()), artist_id: Some("ar-1".into()), ..song("1", "One", 200) }, song("2", "Two", 200)];
    a.handle(Msg::Data(Req::Album("al-1".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-1", "Record"), songs.clone(), vec![]))))));
    key(&mut a, KeyCode::Char('m'));
    let Some(Overlay::Menu { lines, .. }) = &a.overlay else { panic!("no menu") };
    let core: Vec<MenuLine> = nori_core::menus::song_menu(songs[0].clone(), false, false, nori_core::menus::SongDownload::None, false, false, true, true, true, true, true, a.rules.radio, false, Some(nori_core::PageOrigin::new(nori_core::OriginKind::Album, "al-1")))
        .into_iter()
        .filter(|i| !i.more && !matches!(i.action, SongAction::Details | SongAction::Share | SongAction::AddToLibrary))
        .map(|i| MenuLine::Act(MenuAct::Song(i.action)))
        .collect();
    assert_eq!(lines[..core.len()], core[..], "the core's lines, in its order");
    let MenuLine::More(folded) = &lines[core.len()] else { panic!("missing More") };
    assert!(lines.contains(&MenuLine::Act(MenuAct::Song(SongAction::Radio))) && folded.contains(&MenuLine::Act(MenuAct::Song(SongAction::ExcludeFromMixes { on: true }))), "{folded:?}");
    assert_eq!(lines[core.len() + 1], MenuLine::Heading("Record".into()), "then the page's");
    let s = draw(&mut a, 120, 40);
    dump("menu", &s);
    assert!(s.contains("Add to favorites") && !s.contains("Go to album") && s.contains("Go to artist") && s.contains("More") && s.contains("Instant mix") && !s.contains("Remove downloads") && s.contains("Download"), "{s}");
    // More unfolds in its place; a line does its thing and closes the menu.
    let more = core.len();
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = more;
    }
    key(&mut a, KeyCode::Enter);
    assert!(draw(&mut a, 120, 40).contains("Exclude from mixes"));
    a.cmds.clear();
    if let Some(Overlay::Menu { sel, lines, .. }) = &mut a.overlay {
        sel.at = lines.iter().position(|l| *l == MenuLine::Act(MenuAct::Song(SongAction::Radio))).unwrap();
    }
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    assert!(matches!(a.cmds.last(), Some(Cmd::PlayFetch(crate::backend::Fetch::Radio(id, _), false)) if id == "1"), "{:?}", a.cmds);
    // Add to playlist: the core's choices after a new one, which asks for its name; one that has the song
    // takes nothing.
    key(&mut a, KeyCode::Char('m'));
    let at = match &a.overlay {
        Some(Overlay::Menu { lines, .. }) => lines.iter().position(|l| *l == MenuLine::Act(MenuAct::Song(SongAction::AddToPlaylist))).unwrap(),
        _ => panic!(),
    };
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = at;
    }
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Load(Req::PlaylistChoices(songs))) = a.cmds.last().cloned() else { panic!("{:?}", a.cmds) };
    let asked = Req::PlaylistChoices(songs.clone());
    assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["1"], "the song whole");
    let one = songs[0].clone();
    let choice = |id: &str, name: &str, adds, holds| nori_core::menus::PlaylistChoice {
        playlist: nori_core::Playlist { id: id.into(), name: name.into(), song_count: Some(3), ..Default::default() },
        adds,
        holds,
        refused: None,
    };
    a.handle(Msg::Data(asked, Ok(Data::PlaylistChoices(vec![choice("pl-0", "Road trip", vec![], 1), choice("pl-1", "Rain", vec![0], 0)]))));
    assert!(matches!(&a.overlay, Some(Overlay::Picker { options, .. }) if options.iter().map(|o| o.0.as_str()).collect::<Vec<_>>() == ["New playlist", "Road trip · has it ✓", "Rain · 3 songs"]));
    key(&mut a, KeyCode::Down);
    let before = a.cmds.len();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.len() == before && matches!(a.overlay, Some(Overlay::Picker { .. })), "a playlist that has it takes nothing");
    key(&mut a, KeyCode::Char('/'));
    key(&mut a, KeyCode::Char('A'));
    key(&mut a, KeyCode::Char('I'));
    key(&mut a, KeyCode::Enter);
    let rain = nori_core::Playlist { id: "pl-1".into(), name: "Rain".into(), song_count: Some(3), ..Default::default() };
    assert_eq!(a.cmds.last(), Some(&Cmd::AddToPlaylist { playlist: rain, songs: vec![one.clone()] }));
    key(&mut a, KeyCode::Char('m'));
    if let Some(Overlay::Menu { sel, .. }) = &mut a.overlay {
        sel.at = at;
    }
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Load(asked)) = a.cmds.last().cloned() else { panic!("expected playlist choices load") };
    a.handle(Msg::Data(asked, Ok(Data::PlaylistChoices(vec![]))));
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "Mine");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::NewPlaylist { name: "Mine".into(), songs: vec![one] }));

    // An album's menu, from a list.
    let mut a = app();
    a.go(View::Albums);
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(vec![album("al-9", "Nine")]))));
    key(&mut a, KeyCode::Char('m'));
    assert!(matches!(&a.overlay, Some(Overlay::Menu { lines, .. }) if *lines == [MenuLine::Act(MenuAct::Play), MenuLine::Act(MenuAct::PlayNext), MenuLine::Act(MenuAct::AddToQueue), MenuLine::Act(MenuAct::AddAlbumToPlaylist)]));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::EnqueueFetch(crate::backend::Fetch::Album(id, _), true)) if id == "al-9"));

    key(&mut a, KeyCode::Char('m'));
    for _ in 0..3 {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    let album = Req::PlaylistAlbum(crate::backend::Fetch::Album("al-9".into(), None));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(album.clone())));
    let tracks = vec![song("1", "First", 30), song("2", "Second", 42)];
    a.handle(Msg::Data(album, Ok(Data::Songs(tracks.clone(), true))));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::PlaylistChoices(tracks.clone()))));
    a.handle(Msg::Data(Req::PlaylistChoices(tracks.clone()), Ok(Data::PlaylistChoices(vec![]))));
    chars(&mut a, "/Summer");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::NewPlaylist { text, .. }) if text == "Summer"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::NewPlaylist { name: "Summer".into(), songs: tracks }));

    // An artist's, the same.
    let mut a = app();
    a.go(View::Artists);
    a.handle(Msg::Data(Req::Artists, Ok(Data::Artists(vec![Artist { id: "ar-1".into(), name: "One".into(), ..Default::default() }]))));
    key(&mut a, KeyCode::Char('m'));
    assert!(matches!(&a.overlay, Some(Overlay::Menu { title, lines, .. }) if title == "One" && *lines == [MenuLine::Act(MenuAct::Play), MenuLine::Act(MenuAct::PlayNext), MenuLine::Act(MenuAct::AddToQueue)]));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::PlayFetch(crate::backend::Fetch::Artist(id, _), false)) if id == "ar-1"));
    // M switches the mouse.
    key(&mut a, KeyCode::Char('M'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Mouse(false)));
}

/// Settings › Plugins with the plugins, repos and offers given.
fn plugins_app(plugins: Vec<nori_plugins::PluginCard>, repos: Vec<nori_plugins::Repo>, shelf: crate::settings_view::Shelf) -> App {
    let mut a = app();
    a.go(View::Settings);
    a.cmds.clear();
    (a.settings.own.plugins, a.settings.own.repos, a.settings.own.shelf) = (plugins, repos, shelf);
    a.settings.invalidate();
    a
}

/// Selects the first settings row `pick` matches.
pub(crate) fn select_row(a: &mut App, pick: impl Fn(&Row) -> bool) {
    let pages = a.settings.pages(&a.prefs).to_vec();
    let at = SettingsView::lines(&pages).position(|l| matches!(l, Line::Row(r) if pick(r))).expect("the row is listed");
    a.settings.row.at = at;
}

fn official() -> nori_plugins::Repo {
    nori_plugins::Repo { url: nori_plugins::OFFICIAL.into(), official: true, name: None }
}

fn card(id: &str, name: &str, rows: Vec<nori_plugins::PluginRow>) -> nori_plugins::PluginCard {
    nori_plugins::PluginCard { id: id.into(), version: "1.2.0".into(), name: name.into(), about: Some(format!("{name} does things")), enabled: false, repo: None, held: false, stopped: None, points: Vec::new(), overrides: Vec::new(), net: vec!["api.example.com".into()], server: false, any_host: None, lan: false, pipes: Vec::new(), pipes_asked: Vec::new(), package_id: None, bluetooth: false, usb: false, permissions: Vec::new(), hooks: Vec::new(), wakes: Vec::new(), commands: Vec::new(), cache_bytes: 0, asset_bytes: 0, rows }
}

fn plugin_row(id: &str, kind: nori_plugins::RowKind, value: Option<nori_plugins::Value>) -> nori_plugins::PluginRow {
    nori_plugins::PluginRow { id: id.into(), kind, label: format!("{kind:?} row"), options: Vec::new(), min: None, max: None, step: None, value, hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None }
}

/// Selects a link of the page by its title and opens it.
fn follow(a: &mut App, name: &str) {
    select_row(a, |r| matches!(r, Row::Link { title, .. } if title == name));
    key(a, KeyCode::Enter);
}

/// Opens installed plugin `id`'s page from the list.
fn open_plugin(a: &mut App, id: &str) {
    select_row(a, |r| matches!(r, Row::Plugin { id: at, .. } if at == id));
    key(a, KeyCode::Enter);
}

#[test]
fn no_plugins_offers_the_browser_then_repos_and_a_file() {
    use crate::app::PluginCmd;
    let mut a = plugins_app(Vec::new(), vec![official()], Default::default());
    let s = draw(&mut a, 140, 300);
    dump("plugins-empty", &s);
    for said in ["Plugins", "No plugins installed.", "Get plugins"] {
        assert!(s.contains(said), "{said} missing:\n{s}");
    }
    assert!(!s.contains("Add repo"), "repos are a page of their own:\n{s}");

    follow(&mut a, "Get plugins");
    // Leaving Settings' own groups for the plugins' pages tells the session (`Cmd::SoundPage`).
    a.cmds.retain(|c| !matches!(c, Cmd::SoundPage(..)));
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Look)), "the browser asks the repos");
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Looking…") && s.contains("[ Install from a file ]") && s.contains("esc back"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Button { title, .. } if title == "Install from a file"));
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "/tmp/gain.noriplugin");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::Plugin(PluginCmd::Install(p))) if p == "/tmp/gain.noriplugin"));

    follow(&mut a, "Repos");
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("nori's own") && s.contains("[ Add repo ]"), "{s}");
    // nori's own repo can't be removed.
    select_row(&mut a, |r| matches!(r, Row::Repo { .. }));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('d'));
    assert!(a.cmds.is_empty() && a.overlay.is_none());

    // Back goes down the pages, to the row each was opened from.
    key(&mut a, KeyCode::Esc);
    assert!(a.settings.browsing());
    key(&mut a, KeyCode::Esc);
    assert!(!a.settings.deep());
    let pages = a.settings.pages(&a.prefs).to_vec();
    assert!(matches!(SettingsView::lines(&pages).nth(a.settings.row.at).unwrap(), Line::Row(Row::Link { .. })), "back on Get plugins");
}

/// A plugin's page shows its assets and the way to fetch them on mobile data, and a row it turned off as
/// a line that takes no input; a device it controls has its settings on its own page.
#[test]
fn a_plugins_page_shows_its_assets_and_rows_turned_off() {
    use crate::app::PluginCmd;
    use nori_plugins::{AssetLine, AssetState, Battery, ControlledDevice, Noise, RowKind, Value};
    let gain = nori_plugins::PluginCard {
        points: vec!["device-control".into()],
        ..card("dev.example.gain", "Gain", vec![plugin_row("on", RowKind::Switch, Some(Value::Switch(true))), plugin_row("help", RowKind::Link, None)])
    };
    let mut a = plugins_app(vec![gain.clone()], vec![official()], Default::default());
    a.settings.own.off.insert(("dev.example.gain".into(), "on".into()));
    a.settings.own.assets.insert("dev.example.gain".into(), vec![AssetLine { name: "model".into(), size: 3 << 20, state: AssetState::WaitingForWifi }]);
    a.settings.own.controlled = vec![ControlledDevice { id: "AA".into(), name: "Test Buds".into(), battery: Battery { single: Some(80), ..Default::default() }, level: Some(80), noise: Some(Noise::Off), noise_modes: vec![Noise::Off, Noise::Canceling], noise_cycle: vec![Noise::Off, Noise::Canceling], card: gain }];
    a.settings.invalidate();
    open_plugin(&mut a, "dev.example.gain");
    let s = draw(&mut a, 140, 300);
    dump("plugins-page-devices", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("model").contains("Waiting for Wi-Fi") && s.contains("FILES"), "{s}");
    assert!(s.contains("Link row") && !s.contains("TEST BUDS") && !s.contains("Switch row"), "the device's settings are on its page: {s}");

    a.settings.enter(crate::settings_view::PluginPage::Device("AA".into()), &a.prefs.clone());
    let s = draw(&mut a, 140, 300);
    dump("device-page", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(s.contains("Test Buds") && line("Battery").contains("80%") && line("Switch row").contains("On") && !s.contains("Link row"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Info { title, .. } if title == "Switch row"));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Plugin(_))), "a row turned off takes no input: {:?}", a.cmds);
    select_row(&mut a, |r| matches!(r, Row::Choice { title, .. } if title == "Noise control"));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Noise("AA".into(), Noise::Canceling))));
    key(&mut a, KeyCode::Esc);
    select_row(&mut a, |r| matches!(r, Row::Button { title, .. } if title == "Download on mobile data"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::AllowMobileAssets("dev.example.gain".into()))));
}

/// The list holds a line per plugin: enter opens it, ← → switch it, K J move it, d removes it.
#[test]
fn the_list_of_plugins_keeps_each_to_a_line() {
    use crate::app::PluginCmd;
    use nori_plugins::{RowKind, Value};
    let rows = vec![plugin_row("on", RowKind::Switch, Some(Value::Switch(true)))];
    let mut a = plugins_app(vec![card("dev.example.gain", "Gain", rows), card("dev.example.other", "Other", Vec::new())], vec![official()], Default::default());
    let s = draw(&mut a, 140, 300);
    dump("plugins-list", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("Gain does things").contains("1.2.0") && line("Gain does things").contains("Off ›"), "{s}");
    assert!(!s.contains("Switch row"), "its rows are on its page:\n{s}");
    assert!(line("All plugins").contains("On"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Toggle { switch: Switch::AllOff, .. }));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.split_off(0), vec![Cmd::Setting("pluginsOff".into(), "true".into()), Cmd::Plugin(PluginCmd::Switched)], "the setting, then the plugins told");

    select_row(&mut a, |r| matches!(r, Row::Plugin { id, .. } if id == "dev.example.gain"));
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("K J move"), "the row's keys at the foot:\n{s}");
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Turn("dev.example.gain".into(), true))));
    key(&mut a, KeyCode::Char('J'));
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Place("dev.example.gain".into(), 1))));
    key(&mut a, KeyCode::Char('K'));
    assert!(a.cmds.is_empty(), "the first can't go higher");
    key(&mut a, KeyCode::Char('d'));
    assert!(a.cmds.is_empty(), "removing asks first");
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Remove Gain?") && s.contains("enter remove · esc cancel"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Uninstall("dev.example.gain".into()))));
    key(&mut a, KeyCode::Enter);
    assert!(a.settings.deep(), "enter opens its page");
}

#[test]
fn searching_plugin_choices_keeps_the_original_index() {
    use crate::app::PluginCmd;
    use nori_plugins::{RowKind, Value};
    let options = ["Automatic", "Argentina", "Brazil", "Canada", "France", "India", "Japan", "Poland", "Spain", "Türkiye", "Zimbabwe"];
    let row = nori_plugins::PluginRow {
        label: "Recommendation country".into(), options: options.map(String::from).to_vec(),
        ..plugin_row("home_country", RowKind::Choice, Some(Value::Choice(0)))
    };
    let mut a = plugins_app(vec![card("dev.music", "Music", vec![row])], vec![official()], Default::default());
    open_plugin(&mut a, "dev.music");
    select_row(&mut a, |r| matches!(r, Row::Choice { title, .. } if title == "Recommendation country"));
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "/turk");
    let screen = draw(&mut a, 96, 32);
    dump("plugin-country", &screen);
    assert!(screen.contains("Türkiye") && !screen.contains("Argentina"), "{screen}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Set("dev.music".into(), "home_country".into(), Value::Choice(9)))));
}

#[test]
fn a_plugins_page_draws_a_row_of_each_kind() {
    use crate::app::PluginCmd;
    use nori_plugins::{RowKind, Value};
    let rows = vec![
        plugin_row("on", RowKind::Switch, Some(Value::Switch(true))),
        nori_plugins::PluginRow { options: vec!["Soft".into(), "Loud".into()], ..plugin_row("mode", RowKind::Choice, Some(Value::Choice(0))) },
        nori_plugins::PluginRow { min: Some(-6.0), max: Some(6.0), step: Some(0.5), decimals: 1, ..plugin_row("gain", RowKind::Level, Some(Value::Level(1.5))) },
        plugin_row("key", RowKind::Secret, Some(Value::Text("hunter2".into()))),
        plugin_row("name", RowKind::Text, None),
        plugin_row("sync", RowKind::Action, None),
        plugin_row("state", RowKind::Status, Some(Value::Text("All good".into()))),
        plugin_row("more", RowKind::Section, None),
        plugin_row("hint", RowKind::Note, None),
    ];
    let mut a = plugins_app(vec![card("dev.example.gain", "Gain", rows)], vec![official()], Default::default());
    open_plugin(&mut a, "dev.example.gain");
    let s = draw(&mut a, 140, 300);
    dump("plugins-page", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("Gain").contains("1.2.0") && s.contains("Gain does things"), "{s}");
    assert!(s.contains("Connects to api.example.com") && s.contains("WHAT IT MAY DO"), "{s}");
    assert!(line("Switch row").contains("On"));
    assert!(line("Choice row").contains("Soft") && line("Choice row").contains("Loud"));
    assert!(line("Level row: 1.5").contains('●'));
    assert!(line("Secret row").contains("Set ›") && !s.contains("hunter2"), "a secret stays hidden");
    assert!(line("Text row").contains("Not set ›"));
    assert!(s.contains("[ Action row ]"), "{s}");
    assert!(line("Status row").contains("All good"));
    assert!(s.contains("SECTION ROW") && s.contains("Note row"), "{s}");

    // Rows set the plugin's values by the plugin's row ids.
    let set = |row: &str, v: Value| Some(Cmd::Plugin(PluginCmd::Set("dev.example.gain".into(), row.into(), v)));
    select_row(&mut a, |r| matches!(r, Row::Toggle { title, .. } if title == "On"));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Turn("dev.example.gain".into(), true))));
    select_row(&mut a, |r| matches!(r, Row::Toggle { title, .. } if title == "Switch row"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), set("on", Value::Switch(false)));
    select_row(&mut a, |r| matches!(r, Row::Choice { title, .. } if title == "Choice row"));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), set("mode", Value::Choice(1)));
    select_row(&mut a, |r| matches!(r, Row::Slider { target: Target::Plugin { .. }, .. }));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), set("gain", Value::Level(2.0)));
    select_row(&mut a, |r| matches!(r, Row::Text { title, .. } if title == "Text row"));
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "Ann");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), set("name", Value::Text("Ann".into())));
    select_row(&mut a, |r| matches!(r, Row::Button { title, .. } if title == "Action row"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Act("dev.example.gain".into(), "sync".into()))));
}

/// What the repos offer in several categories shows one at a time, chosen by chips.
#[test]
fn the_browser_shows_one_category_at_a_time() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    use nori_plugins::Category;
    let of = |name: &str, category| nori_plugins::Offer { category, ..offer(name, &official(), None) };
    let shelf = Shelf::Read(nori_plugins::Offers { offers: vec![of("Tube", Category::Service), of("Orbit", Category::Playback), of("Speed", Category::Playback)], failed: Vec::new() });
    let mut a = plugins_app(Vec::new(), vec![official()], shelf);
    follow(&mut a, "Get plugins");
    let s = draw(&mut a, 140, 60);
    dump("plugins-categories", &s);
    assert!(s.contains("Services") && s.contains("Playback") && !s.contains("More"), "a chip per category there is:\n{s}");
    assert!(s.contains("Tube about") && !s.contains("Orbit about"), "the first category's alone:\n{s}");
    select_row(&mut a, |r| matches!(r, Row::Choice { title, .. } if title == "Show"));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::ShowCategory(Category::Playback))));
    a.settings.own.category_shown = Some(Category::Playback);
    a.settings.invalidate();
    let s = draw(&mut a, 140, 60);
    assert!(s.contains("Orbit about") && s.contains("Speed about") && !s.contains("Tube about"), "{s}");
}

/// m on a plugin's page moves or removes it; removing closes the page.
#[test]
fn a_plugins_menu_moves_and_removes_it() {
    use crate::app::PluginCmd;
    let cards = vec![card("dev.example.a", "A", Vec::new()), card("dev.example.b", "B", Vec::new())];
    let mut a = plugins_app(cards, vec![official()], Default::default());
    open_plugin(&mut a, "dev.example.b");
    a.cmds.clear();
    key(&mut a, KeyCode::Char('m'));
    let s = draw(&mut a, 140, 40);
    dump("plugins-menu", &s);
    assert!(s.contains("Move up") && !s.contains("Move down") && s.contains("Remove"), "the last can only go up:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Place("dev.example.b".into(), 0))));
    key(&mut a, KeyCode::Char('m'));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, .. }) if title == "Remove B?"), "asked first");
    draw(&mut a, 140, 40);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Uninstall("dev.example.b".into()))));
    a.settings.plugin_gone("dev.example.b");
    assert!(!a.settings.deep(), "its page closes");
}

/// The browser lists what the repos offer by name, searched and narrowed through the core; each
/// opens its page, whose Install asks for the right offer of those read, whatever order they show in.
#[test]
fn the_browser_searches_narrows_and_opens_the_offer_shown() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    let friend = nori_plugins::Repo { url: "https://friend.example/nori/index.json".into(), official: false, name: Some("friend.example".into()) };
    let shelf = Shelf::Read(nori_plugins::Offers {
        offers: vec![offer("Lyrics plus", &official(), None), offer("Gain", &official(), Some("1.0.0")), offer("Radio", &friend, Some("2.0.0"))],
        failed: vec![nori_plugins::RepoFailure { repo: nori_plugins::Repo { url: "https://gone.example/index.json".into(), official: false, name: Some("gone.example".into()) }, problem: nori_plugins::RepoProblem::NotFound }],
    });
    let gain = nori_plugins::PluginCard { repo: Some(nori_plugins::OFFICIAL.into()), version: "1.0.0".into(), ..card("dev.example.gain", "Gain", Vec::new()) };
    let mut a = plugins_app(vec![gain], vec![official(), friend.clone()], shelf);
    let s = draw(&mut a, 140, 300);
    assert!(s.contains("UPDATES") && s.contains("1.0.0 → 2.0.0"), "an update waits on the list:\n{s}");
    follow(&mut a, "Get plugins");
    // Leaving Settings' own groups for the plugins' pages tells the session (`Cmd::SoundPage`).
    a.cmds.retain(|c| !matches!(c, Cmd::SoundPage(..)));
    assert!(a.cmds.is_empty(), "what was read isn't asked again");
    let s = draw(&mut a, 140, 40);
    dump("plugins-browser", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("Lyrics plus").contains("nori's own") && line("Lyrics plus").contains("Install ›"), "{s}");
    assert!(line("Gain about").contains("Update ›"), "{s}");
    assert!(line("Radio about").contains("Installed ›") && line("Radio about").contains("friend.example"), "{s}");
    assert!(s.contains("gone.example · Repository index missing. Check the address."), "one quiet line:\n{s}");
    in_order(&s, &["Gain about", "Lyrics plus", "Radio about"]);

    // The chips narrow to a repo.
    select_row(&mut a, |r| matches!(r, Row::Choice { title, .. } if title == "Repos"));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::ShowRepo(Some(nori_plugins::OFFICIAL.into())))));
    a.settings.own.repo_shown = Some(nori_plugins::OFFICIAL.into());
    a.settings.invalidate();
    assert!(!draw(&mut a, 140, 40).contains("Radio about"));
    a.settings.own.repo_shown = None;

    // / searches; what was typed comes back to edit.
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "gai");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Search("gai".into()))));
    a.settings.own.query = "gai".into();
    a.settings.invalidate();
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Gain about") && !s.contains("Lyrics plus") && !s.contains("Radio about"), "{s}");
    key(&mut a, KeyCode::Char('/'));
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text == "gai"));
    key(&mut a, KeyCode::Esc);

    select_row(&mut a, |r| matches!(r, Row::Offer { title, .. } if title == "Gain"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::SoundPage(nori_core::tuning::SoundPage::Plugin, true)), "a plugin's page is a sound page");
    assert!(matches!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Readme(id, Some(_)))) if id == "dev.example.gain"), "its README, off the UI's way");
    let s = draw(&mut a, 140, 60);
    dump("plugins-offer-page", &s);
    assert!(s.contains("[ Update to 2.0.0 ]"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Get(1, 0))), "enter lands on Update, its place in the offers read");

    // A repo added is renamed with e, and removed with d.
    key(&mut a, KeyCode::Esc);
    follow(&mut a, "Repos");
    let s = draw(&mut a, 140, 40);
    dump("plugins-repos", &s);
    assert!(s.contains("2 plugins") && s.contains("friend.example") && s.contains("1 plugin"), "what each offers:\n{s}");
    select_row(&mut a, |r| matches!(r, Row::Repo { removable: true, .. }));
    key(&mut a, KeyCode::Char('e'));
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text == "friend.example"), "its name to edit");
    "friend.example".chars().for_each(|_| key(&mut a, KeyCode::Backspace));
    chars(&mut a, "Friend");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::RenameRepo(friend.url.clone(), "Friend".into()))));
    a.settings.own.repos[1].name = Some("Friend".into());
    a.settings.invalidate();
    let s = draw(&mut a, 140, 40);
    dump("plugins-repos-renamed", &s);
    assert!(s.contains("Friend ") && !s.contains("friend.example "), "called as the core names it:\n{s}");
    key(&mut a, KeyCode::Char('d'));
    draw(&mut a, 140, 40);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::RemoveRepo(friend.url.clone()))));
    assert_eq!(a.cmds, [Cmd::SoundPage(nori_core::tuning::SoundPage::Plugin, false)], "the plugin's page left");
    a.cmds.clear();
    // Adding a repo warns as it asks; the sheet stays while it is looked for and says why it wasn't added.
    select_row(&mut a, |r| matches!(r, Row::Button { title, .. } if title == "Add repo"));
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 140, 40);
    dump("plugins-add-repo", &s);
    assert!(s.contains("This repo isn't nori's") && s.contains("user/repo or https://…/index.json"), "the warning and what to type:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.is_empty(), "nothing typed, nothing looked for");
    chars(&mut a, " someone/plugins");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::AddRepo("someone/plugins".into()))));
    chars(&mut a, "x");
    let s = draw(&mut a, 140, 40);
    dump("plugins-add-repo-looking", &s);
    assert!(s.contains("Looking…") && s.contains("someone/plugins▏"), "no typing while it is looked for:\n{s}");
    a.handle(Msg::RepoAdded(nori_plugins::RepoAdd::Failed { problem: nori_plugins::RepoProblem::NotFound }));
    let s = draw(&mut a, 140, 40);
    dump("plugins-add-repo-failed", &s);
    assert!(s.contains("Repository index missing. Check the address.") && !s.contains("Looking…"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::AddRepo("someone/plugins".into()))), "asked again");
    a.handle(Msg::RepoAdded(nori_plugins::RepoAdd::Added { repo: friend.clone() }));
    assert!(a.overlay.is_none(), "added, the sheet goes");
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Look)), "and the repos are read again");
}

/// A plugin only offered has a page with Install; its README comes after, wrapped to the page, and one
/// for a page left since is dropped.
#[test]
fn an_offered_plugins_page_shows_its_readme() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    use nori_plugins::ReadmeBlock;
    let shelf = Shelf::Read(nori_plugins::Offers { offers: vec![offer("Lyrics plus", &official(), None)], failed: Vec::new() });
    let mut a = plugins_app(Vec::new(), vec![official()], shelf);
    follow(&mut a, "Get plugins");
    select_row(&mut a, |r| matches!(r, Row::Offer { .. }));
    key(&mut a, KeyCode::Enter);
    let id = "dev.example.lyrics-plus";
    // Leaving Settings' own groups for the plugins' pages tells the session (`Cmd::SoundPage`).
    a.cmds.retain(|c| !matches!(c, Cmd::SoundPage(..)));
    assert!(matches!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Readme(asked, Some(_)))) if asked == id));
    a.settings.readme_came(id, vec![
        ReadmeBlock::Text { text: "word ".repeat(40) },
        ReadmeBlock::Heading { level: 2, text: "Use it".into() },
        ReadmeBlock::Item { text: "One thing".into() },
        ReadmeBlock::Code { text: "let a;\nlet b;".into() },
    ]);
    // A reply for the previous page arriving last must not overwrite this one.
    a.settings.readme_came("dev.example.elsewhere", vec![ReadmeBlock::Text { text: "Not this".into() }]);
    let s = draw(&mut a, 60, 40);
    dump("plugins-readme", &s);
    assert!(s.contains("[ Install ]") && s.contains("ABOUT") && s.contains("USE IT") && s.contains("• One thing") && s.contains("let b;"), "{s}");
    assert!(!s.contains("Not this"), "{s}");
    assert!(s.lines().filter(|l| l.contains("word word")).count() >= 2, "wrapped, not cut:\n{s}");
    assert_eq!(a.settings.readme_wanted(), None, "asked once");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Get(0, 0))));
}

/// While a package is on its way its page says so and nothing is got again: on a slow connection each
/// Enter fetched the plugin again, and each fetch asked to install it once more.
#[test]
fn nothing_is_got_while_a_package_is_on_its_way() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    let shelf = Shelf::Read(nori_plugins::Offers { offers: vec![offer("Lyrics plus", &official(), None)], failed: Vec::new() });
    let mut a = plugins_app(Vec::new(), vec![official()], shelf);
    follow(&mut a, "Get plugins");
    select_row(&mut a, |r| matches!(r, Row::Offer { .. }));
    key(&mut a, KeyCode::Enter);
    a.settings.own.getting = Some("dev.example.lyrics-plus".into());
    a.settings.invalidate();
    let s = draw(&mut a, 60, 40);
    assert!(s.contains("Installing…"), "{s}");
    a.cmds.clear();
    select_row(&mut a, |r| matches!(r, Row::Info { title, .. } if title == "Installing…"));
    key(&mut a, KeyCode::Enter);
    select_row(&mut a, |r| matches!(r, Row::Action { detail, .. } if detail == "2026-06-01"));
    key(&mut a, KeyCode::Enter);
    assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Plugin(PluginCmd::Get(..)))), "{:?}", a.cmds);

    a.handle(Msg::Preview(Err(nori_plugins::Refusal::Api(6))));
    let s = draw(&mut a, 60, 40);
    assert!(!s.contains("Installing…"), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Get(0, 1))), "the version chosen is got");
}

#[test]
fn words_wrap_to_the_width() {
    let wrapped = crate::text::wrapped;
    for (text, width, lines) in [
        ("one two three", 7, vec!["one two", "three"]),
        ("one two", 0, vec!["one two"]),
        ("a\n\nb", 9, vec!["a", "", "b"]),
        ("wholeword x", 4, vec!["wholeword", "x"]),
    ] {
        assert_eq!(wrapped(text, width), lines, "{text} at {width}");
    }
}

#[test]
fn a_refused_plugin_says_why() {
    let mut a = app();
    a.handle(Msg::Installed(Err(nori_plugins::Refusal::Needs(vec!["timers".into()]))));
    assert!(matches!(&a.note, Some((t, true, _)) if t == "This plugin requires features unavailable in this version of nori (timers)."), "{:?}", a.note);
}

/// A plugin `name` that `repo` offers at 2.0.0 and 1.0.0, installed here at `installed`.
fn offer(name: &str, repo: &nori_plugins::Repo, installed: Option<&str>) -> nori_plugins::Offer {
    let version = |v: &str, day: &str| nori_plugins::Version { repo: repo.url.clone(), version: v.into(), released: Some(day.into()), url: format!("https://pkg.example/{v}"), sha256: String::new(), key: None, signature: None };
    nori_plugins::Offer {
        repo: repo.clone(),
        id: format!("dev.example.{}", name.to_lowercase().replace(' ', "-")),
        name: name.into(),
        about: Some(format!("{name} about")),
        source: Some("https://code.example/gain".into()),
        readme: None,
        icon: None,
        points: Vec::new(),
        category: nori_plugins::Category::Other,
        versions: vec![version("2.0.0", "2026-10-01"), version("1.0.0", "2026-06-01")],
        installed: installed.map(str::to_string),
        state: match installed {
            None => nori_plugins::OfferState::New,
            Some("2.0.0") => nori_plugins::OfferState::Installed,
            Some(_) => nori_plugins::OfferState::Update,
        },
    }
}

/// A plugin from a repo can be kept at its version, and its page lists where its code is and its
/// versions, an older one to install.
#[test]
fn a_repo_plugins_page_holds_and_lists_its_versions() {
    use crate::app::PluginCmd;
    let gain = nori_plugins::PluginCard { version: "1.0.0".into(), repo: Some(nori_plugins::OFFICIAL.into()), held: true, ..card("dev.example.gain", "Gain", Vec::new()) };
    let shelf = crate::settings_view::Shelf::Read(nori_plugins::Offers { offers: vec![offer("Gain", &official(), Some("1.0.0"))], failed: Vec::new() });
    let mut a = plugins_app(vec![gain], vec![official()], shelf);
    open_plugin(&mut a, "dev.example.gain");
    let s = draw(&mut a, 140, 300);
    dump("plugins-versions", &s);
    let line = |name: &str| s.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{s}")).to_string();
    assert!(line("Keep this version").contains("On"));
    assert!(line("Source").contains("https://code.example/gain") && s.contains("VERSIONS"), "{s}");
    assert!(line("2026-10-01").contains("[ Install ]") && line("2026-06-01").contains("[ Installed ]"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Toggle { title, .. } if title == "Keep this version"));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Hold("dev.example.gain".into(), false))));
    select_row(&mut a, |r| matches!(r, Row::Action { detail, .. } if detail == "2026-10-01"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Get(0, 0))), "its sheet comes before installing");
    let gain = || vec![nori_plugins::Updated { id: "dev.example.gain".into(), from: "1.0.0".into(), to: "2.0.0".into() }];
    a.handle(Msg::Updated(nori_plugins::Looked { updated: gain(), waiting: Vec::new() }));
    assert!(matches!(&a.note, Some((t, false, _)) if t == "Updated Gain to 2.0.0"), "{:?}", a.note);
    a.handle(Msg::Updated(nori_plugins::Looked { updated: Vec::new(), waiting: gain() }));
    assert!(matches!(&a.note, Some((t, false, _)) if t == "Updates waiting in Settings › Plugins: Gain"), "{:?}", a.note);
}

/// What plugins say back to the host, kept.
#[derive(Default)]
struct Heard(std::sync::Mutex<Vec<(String, Vec<String>)>>);
impl nori_plugins::Client for Heard {
    fn layer_changed(&self, _: u32) {}
    fn devices_changed(&self) {}
    fn status(&self, _: String, _: String, _: String, _: Vec<String>) {}
    fn shown(&self, _: String, _: String, _: bool, _: bool) {}
    fn notice(&self, _: String, _: bool, words: String, args: Vec<String>) {
        self.0.lock().unwrap().push((words, args));
    }
    fn browse(&self, _: String, _: bool) {}
    fn multicast(&self, _: bool) {}
    fn streaming(&self, _: bool) {}
    fn pressed(&self, _: nori_core::deciders::Press) {}
    fn cast(&self, _: Option<nori_plugins::Cast>) {}
    fn control(&self, _: nori_plugins::Control) {}
    fn sign_in(&self, _: String, _: String, _: String) -> bool {
        false
    }
    fn wake(&self, _: Vec<nori_plugins::WakeEvent>) {}
    fn commands(&self, _: Vec<nori_plugins::Command>) {}
    fn watch_screen(&self, _: bool) {}
    fn asset(&self, _: String, _: String, _: nori_plugins::AssetState) {}
    fn buttons_changed(&self) {}
    fn last_exit(&self) -> nori_plugins::LastExit {
        nori_plugins::LastExit::Unknown
    }
    fn asks_before_updates(&self) -> bool {
        false
    }
}

/// The test plugin installed in `dir`, on, over settings of its own.
fn fixture_host(dir: &nori_testdir::TempDir, client: std::sync::Arc<Heard>) -> std::sync::Arc<nori_plugins::Plugins> {
    let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), client);
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins
}

/// A plugin's sheet says what it is and reaches before anything is installed; Install installs it, on.
#[test]
fn a_plugin_says_what_it_is_before_it_is_installed() {
    let dir = nori_testdir::TempDir::new("cli-plugin-preview");
    let plugins = nori_plugins::open(dir.join("plugins"), nori_core::settings_store::Settings::new(), std::sync::Arc::new(Heard::default()));
    let preview = plugins.preview_file(nori_plugins::testing::fixture("").to_string_lossy().into_owned(), "en".into()).unwrap();
    assert!(plugins.installed().is_empty());
    let mut a = plugins_app(Vec::new(), vec![official()], Default::default());
    a.handle(Msg::Preview(Ok(preview.clone())));
    let s = draw(&mut a, 140, 40);
    dump("plugins-preview", &s);
    assert!(s.contains(&format!("Install Test {}?", preview.card.version)) && s.contains("enter install · esc cancel"), "{s}");
    let Some(Overlay::Confirm { lines, .. }) = &a.overlay else { panic!("no sheet") };
    assert_eq!(lines, &["It's a playback helper, a music source, a sound effect, a mixer, a lyrics source, a scrobbler, a notification control. It changes playback values.", "Connects to allowed.example and devices on your network. Connects to your server. Asks to connect to any website. Talks to Discord on this computer: sees your Discord name and sets your activity. Changes playback.speed. Sees what plays and the queue. Controls playback and the queue. Searches your library. Uses your server's API as you. Wakes at each lyric line while music plays. Starts nori while it is closed (on a phone). Lets other apps run: ping. Keeps up to 1 MB of cache. Downloads 1 MB of files.", "Unsigned", "It turns on once installed."]);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, .. }) if title.contains("any website")), "its * asks before it installs");
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Plugin(crate::app::PluginCmd::InstallPreview(p))) = a.cmds.pop() else { panic!("not installed") };
    assert_eq!(plugins.install_preview(*p), Ok(nori_plugins::testing::FIXTURE.into()));
    assert!(plugins.installed().iter().all(|i| i.enabled) && plugins.installed().len() == 1);
    a.handle(Msg::Installed(Ok(nori_plugins::testing::FIXTURE.into())));
    assert!(matches!(&a.note, Some((t, false, _)) if t == "Plugin installed"), "{:?}", a.note);
    drop(plugins);
    nori_plugins::testing::marks_released(&dir.join("plugins"));
}

/// A sheet taller than the terminal scrolls with j, and Enter goes ahead from wherever it shows.
#[test]
fn a_tall_sheet_scrolls_and_enter_confirms_at_once() {
    use crate::app::PluginCmd;
    let lines: Vec<String> = (0..12).map(|n| format!("line {n}")).collect();
    let mut a = plugins_app(Vec::new(), vec![official()], Default::default());
    a.overlay = Some(Overlay::Confirm { other: None, scroll: 0, link: Some("https://example.org".into()), title: "Allow?".into(), lines, yes: "Allow".into(), cmd: Box::new(Cmd::Plugin(PluginCmd::Uninstall("dev.example.a".into()))) });
    let s = draw(&mut a, 60, 12);
    assert!(s.contains("line 0 ") && !s.contains("line 11 ") && s.contains("enter allow · esc cancel"), "{s}");
    key(&mut a, KeyCode::Char('l'));
    assert_eq!(a.cmds.pop(), Some(Cmd::CopyLink("https://example.org".into())));
    a.say(crate::text::link_copied(), false);
    let s = draw(&mut a, 60, 12);
    dump("notice-over-sheet", &s);
    assert!(s.contains(crate::text::link_copied()) && s.contains("enter allow · esc cancel"), "{s}");
    for _ in 0..24 {
        key(&mut a, KeyCode::Char('j'));
    }
    let s = draw(&mut a, 60, 12);
    assert!(s.contains("line 11 ") && !s.contains("line 0 "), "{s}");
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Uninstall("dev.example.a".into()))));
}

/// A plugin's action comes after nori's own in a song's menu, and runs on that song.
#[test]
fn a_plugins_action_ends_a_songs_menu() {
    use crate::menu::{MenuAct, MenuLine};
    let dir = nori_testdir::TempDir::new("cli-plugin-menu");
    let heard = std::sync::Arc::new(Heard::default());
    let plugins = fixture_host(&dir, heard.clone());
    let mut a = app();
    a.slots.menu = plugins.menu_entries(nori_plugins::ItemKind::Song, "en".into()).into_iter().map(|e| (nori_plugins::ItemKind::Song, e)).collect();
    a.open_album("al-1".into(), None);
    let songs = vec![song("1", "One", 200), song("2", "Two", 200)];
    a.handle(Msg::Data(Req::Album("al-1".into(), None), Ok(Data::Album(Box::new(nori_core::AlbumDetail::new(album("al-1", "Record"), songs.clone(), vec![]))))));
    key(&mut a, KeyCode::Char('m'));
    let s = draw(&mut a, 120, 40);
    dump("menu-plugin", &s);
    let Some(Overlay::Menu { lines, sel, .. }) = &mut a.overlay else { panic!("no menu") };
    let at = lines.iter().position(|l| matches!(l, MenuLine::Act(MenuAct::Plugin(e, _)) if e.label == "Count letters")).unwrap_or_else(|| panic!("{s}"));
    assert!(matches!(lines[at - 1], MenuLine::More(_)), "after nori's own");
    assert_eq!(lines[at + 1], MenuLine::Heading("Record".into()), "before the page's");
    assert!(s.contains(" Count letters"), "{s}");
    sel.at = at;
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Plugin(crate::app::PluginCmd::Menu(entry, items))) = a.cmds.pop() else { panic!("{:?}", a.cmds) };
    assert_eq!(items, nori_plugins::Items::Songs(vec![songs[0].clone()]));
    block_on(plugins.run_menu(entry, items)).unwrap();
    assert_eq!(*heard.0.lock().unwrap(), [("count".to_string(), vec!["One".to_string()])]);
}

/// The plugins' lines in the song's info and under the output show in the player, asked when it
/// opens and when the song changes.
#[test]
fn a_plugins_lines_show_in_the_player() {
    let dir = nori_testdir::TempDir::new("cli-plugin-slots");
    let plugins = fixture_host(&dir, std::sync::Arc::new(Heard::default()));
    let mut a = app();
    a.slots.asked = true;
    a.heard(Some(song("1", "Blue", 200)));
    let asked = |a: &mut App| match a.cmds.iter().rposition(|c| matches!(c, Cmd::Plugin(crate::app::PluginCmd::Ask(_)))) {
        Some(i) => match a.cmds.remove(i) {
            Cmd::Plugin(crate::app::PluginCmd::Ask(s)) => Some(*s),
            _ => None,
        },
        None => None,
    };
    assert_eq!(asked(&mut a).map(|s| s.id), Some("1".into()), "on the song's change");
    key(&mut a, KeyCode::Char('F'));
    let song = asked(&mut a).expect("on the player's opening");
    let (info, status) = (block_on(plugins.song_info(song.clone(), "en".into())), block_on(plugins.player_status()));
    a.handle(Msg::Slots { song: "other".into(), info: info.clone(), status: status.clone() });
    assert!(!draw(&mut a, 120, 40).contains("Testing"), "another song's lines are dropped");
    a.handle(Msg::Slots { song: song.id, info, status });
    let s = draw(&mut a, 120, 40);
    dump("player-plugin-lines", &s);
    let under = |name: &str| s.lines().skip_while(|l| !l.contains(name)).nth(1).unwrap_or_default().to_string();
    assert!(under("Artist · Album").contains("Test · 4 letters"), "{s}");
    assert!(under("This computer").contains("Testing"), "{s}");
}

/// Headphones a plugin controls: their battery beside the output, and on the devices panel their
/// batteries and noise control, which Enter moves to the next mode.
#[test]
fn a_controlled_device_shows_its_battery_and_sets_its_noise_control() {
    use nori_plugins::{Battery, ControlledDevice, Noise};
    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.devices.controlled = vec![ControlledDevice {
        id: "AA".into(),
        name: "WH-1000XM5".into(),
        battery: Battery { left: Some(60), right: Some(40), case: Some(90), single: None },
        level: Some(40),
        noise: Some(Noise::Canceling),
        noise_modes: vec![Noise::Off, Noise::Canceling, Noise::Transparency], noise_cycle: vec![Noise::Off, Noise::Canceling, Noise::Transparency],
        card: card("dev.example.sony", "Sony", Vec::new()),
    }];
    let s = draw(&mut a, 160, 30);
    dump("player-controlled-device", &s);
    assert!(s.contains("WH-1000XM5 · 40%") && !s.contains("This computer"), "the default output is the headphones: {s}");
    key(&mut a, KeyCode::Char('C'));
    assert_eq!((a.full, a.panel), (true, Panel::Devices), "the panel shows for a controlled device alone");
    let s = draw(&mut a, 160, 30);
    dump("devices-controlled", &s);
    assert!(s.lines().any(|l| l.contains("WH-1000XM5") && l.contains("L 60% · R 40% · Case 90%")), "{s}");
    assert!(!s.contains("Noise control"), "{s}");
    a.settings.own.controlled = a.devices.controlled.clone();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Noise control") && s.contains("ANC"), "{s}");
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('b'));
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(crate::app::PluginCmd::Noise("AA".into(), Noise::Transparency))));
}

/// The panel leads on to a device's settings, a plugin's flags are one row of its options, those on lit,
/// and `b` moves the headphones playing to the next mode of their cycle.
#[test]
fn a_controlled_devices_settings_and_noise_key() {
    use nori_plugins::{Battery, ControlledDevice, Noise, RowKind, Value};
    let flags = nori_plugins::PluginRow { options: vec!["ANC".into(), "Normal".into()], ..plugin_row("cycle", RowKind::Flags, Some(Value::Flags(0b01))) };
    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.devices.controlled = vec![ControlledDevice {
        id: "AA".into(),
        name: "Buds".into(),
        battery: Battery::default(),
        level: None,
        noise: Some(Noise::Canceling),
        noise_modes: vec![Noise::Canceling, Noise::Off, Noise::Transparency],
        noise_cycle: vec![Noise::Canceling, Noise::Transparency],
        card: card("dev.example.buds", "Buds", vec![flags.clone()]),
    }];
    key(&mut a, KeyCode::Char('b'));
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(crate::app::PluginCmd::Noise("AA".into(), Noise::Transparency))), "Normal is not in its cycle");
    assert!(a.devices.rows().contains(&crate::app::DeviceRow::Controlled(0)));
    key(&mut a, KeyCode::Char('C'));
    let at = a.devices.rows().iter().position(|r| *r == crate::app::DeviceRow::Controlled(0)).unwrap();
    a.settings.own.controlled = a.devices.controlled.clone();
    a.go(View::Albums);
    a.pages.push(crate::app::Page::Album { id: "al".into(), source: None, known: None, detail: Default::default(), sel: Default::default() });
    key(&mut a, KeyCode::Char('C'));
    a.devices.sel.at = at;
    key(&mut a, KeyCode::Enter);
    assert_eq!((a.view, a.full), (View::Settings, false), "the device's page shows");
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Buds") && s.contains("Flags row"), "{s}");
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.view, a.pages.len(), a.full, a.panel), (View::Albums, 1, true, Panel::Devices), "back where it was opened");
    assert!(!a.settings.deep());

    a.devices.sel.at = at;
    key(&mut a, KeyCode::Enter);
    a.settings.own.controlled.clear();
    assert!(a.settings.device_gone());
    a.over_player_left();
    assert_eq!((a.view, a.full), (View::Albums, true), "its device gone, the page closes as Back does");

    let rows = crate::settings_view::plugin_rows("dev.example.buds", &flags, None, false);
    assert!(matches!(&rows[..], [Row::Flags { lit, .. }] if lit == &[true, false]), "{rows:?}");
    let s = {
        let mut a = plugins_app(vec![card("dev.example.buds", "Buds", vec![flags.clone()])], vec![official()], Default::default());
        open_plugin(&mut a, "dev.example.buds");
        draw(&mut a, 140, 60)
    };
    assert!(s.lines().any(|l| l.contains("Flags row") && l.contains("ANC") && l.contains("Normal")), "its options on its line: {s}");
}

/// On a flags row ← → move the cursor along its options, changing nothing, and enter switches the one
/// it is on alone, the others staying as they are.
#[test]
fn a_flags_row_switches_the_option_under_its_cursor() {
    use nori_plugins::{RowKind, Value};
    let flags = |bits| nori_plugins::PluginRow { options: vec!["ANC".into(), "Ambient".into(), "Off".into()], ..plugin_row("cycle", RowKind::Flags, Some(Value::Flags(bits))) };
    let mut a = plugins_app(vec![card("dev.example.buds", "Buds", vec![flags(0b001)])], vec![official()], Default::default());
    open_plugin(&mut a, "dev.example.buds");
    select_row(&mut a, |r| matches!(r, Row::Flags { .. }));
    a.cmds.clear();
    let set = |bits| Some(Cmd::Plugin(crate::app::PluginCmd::Set("dev.example.buds".into(), "cycle".into(), Value::Flags(bits))));
    let line = |a: &mut App| draw(a, 140, 60).lines().find(|l| l.contains("Flags row")).map(str::to_string).expect("the row shows");
    assert!(line(&mut a).contains("[ANC]"), "the cursor starts on the first");

    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), None, "moving changes nothing");
    assert!(line(&mut a).contains("[Ambient]"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), set(0b011), "Ambient on beside ANC");

    a.settings.own.plugins[0].rows[0] = flags(0b011);
    a.settings.invalidate();
    assert!(line(&mut a).contains("[Ambient]"), "the cursor stays where it was");
    key(&mut a, KeyCode::Right);
    key(&mut a, KeyCode::Right);
    let s = draw(&mut a, 140, 60);
    dump("plugin-flags-row", &s);
    assert!(s.contains("[Off]"), "the cursor stops at the last: {s}");
    assert!(s.contains("← → move  enter switch"), "the foot names its keys: {s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), set(0b111), "all three on");
    key(&mut a, KeyCode::Left);
    key(&mut a, KeyCode::Left);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), set(0b010), "ANC alone off");
}

/// A plugin's page row opens its page over the one it is on, under its name and hint, its own page rows
/// opening theirs in turn; Esc goes back one page, and a page whose row went closes with those over it.
#[test]
fn a_plugins_pages_open_over_each_other_and_esc_goes_back_one() {
    use nori_plugins::{RowKind, Value};
    let on = |page: &str| Some(page.to_string());
    let rows = vec![
        plugin_row("wear", RowKind::Switch, Some(Value::Switch(true))),
        nori_plugins::PluginRow { label: "Sound".into(), hint: Some("Before the speaker".into()), ..plugin_row("sound", RowKind::Page, None) },
        nori_plugins::PluginRow { label: "Bass boost".into(), page: on("sound"), ..plugin_row("bass", RowKind::Switch, Some(Value::Switch(false))) },
        nori_plugins::PluginRow { label: "Room".into(), page: on("sound"), ..plugin_row("room", RowKind::Page, None) },
        nori_plugins::PluginRow { label: "Room size".into(), page: on("room"), ..plugin_row("size", RowKind::Switch, Some(Value::Switch(true))) },
    ];
    let buds = card("dev.example.buds", "Buds", rows);
    let mut a = plugins_app(vec![buds.clone()], vec![official()], Default::default());
    open_plugin(&mut a, "dev.example.buds");
    let s = draw(&mut a, 140, 60);
    dump("plugin-page-subpages", &s);
    assert!(s.lines().any(|l| l.contains("Sound") && l.contains('›')) && !s.contains("Bass boost") && !s.contains("SOUND"), "a row that opens its page, not a heading: {s}");

    follow(&mut a, "Sound");
    let s = draw(&mut a, 140, 60);
    dump("plugin-subpage", &s);
    assert!(s.lines().any(|l| l.contains("Sound") && l.contains("Before the speaker")) && s.contains("Bass boost") && !s.contains("Room size") && !s.contains("Switch row"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Toggle { title, .. } if title == "Bass boost"));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(crate::app::PluginCmd::Set("dev.example.buds".into(), "bass".into(), Value::Switch(true)))));
    follow(&mut a, "Room");
    assert!(draw(&mut a, 140, 60).contains("Room size"));

    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 140, 60);
    assert!(s.contains("Bass boost") && !s.contains("Room size"), "back one page: {s}");
    follow(&mut a, "Room");
    a.settings.own.plugins[0].rows.retain(|r| r.id != "sound");
    assert!(a.settings.pages_gone());
    let s = draw(&mut a, 140, 60);
    assert!(s.contains("Switch row") && !s.contains("Bass boost") && !s.contains("Room size"), "the page whose row went closes, and the one over it: {s}");
    key(&mut a, KeyCode::Esc);
    assert!(!a.settings.deep());
}

/// A device's page opens its plugin's pages over it, with the device's rows; Esc from them comes back to
/// the device's page, and from there to the player that opened it.
#[test]
fn a_devices_pages_open_over_it_and_esc_returns_to_the_player() {
    use nori_plugins::{Battery, ControlledDevice, Noise, RowKind, Value};
    let rows = vec![
        nori_plugins::PluginRow { label: "Sound".into(), ..plugin_row("sound", RowKind::Page, None) },
        nori_plugins::PluginRow { label: "LDAC".into(), page: Some("sound".into()), ..plugin_row("ldac", RowKind::Switch, Some(Value::Switch(true))) },
    ];
    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.devices.controlled = vec![ControlledDevice { id: "AA".into(), name: "Buds".into(), battery: Battery::default(), level: None, noise: Some(Noise::Off), noise_modes: vec![Noise::Off], noise_cycle: Vec::new(), card: card("dev.example.buds", "Buds", rows) }];
    a.settings.own.controlled = a.devices.controlled.clone();
    a.go(View::Albums);
    key(&mut a, KeyCode::Char('C'));
    a.devices.sel.at = a.devices.rows().iter().position(|r| *r == crate::app::DeviceRow::Controlled(0)).unwrap();
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Buds") && s.contains("Sound") && !s.contains("LDAC"), "{s}");
    follow(&mut a, "Sound");
    let s = draw(&mut a, 140, 40);
    dump("device-subpage", &s);
    assert!(s.lines().any(|l| l.contains("LDAC") && l.contains("On")), "the device's own rows: {s}");
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.view, a.full), (View::Settings, false), "back on the device's page");
    assert!(!draw(&mut a, 140, 40).contains("LDAC"));
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.view, a.full, a.panel), (View::Albums, true, Panel::Devices), "back on the player that opened it");
}

/// A row's hint is a quiet line under it, a level shows its unit at its digits, a link where it goes;
/// the devices panel shows the rows of a plugin that asks to be there, and sets them.
#[test]
fn a_plugins_rows_show_hint_unit_and_link() {
    use nori_plugins::{RowKind, Value};
    let rows = vec![
        nori_plugins::PluginRow { min: Some(-6.0), max: Some(6.0), step: Some(0.25), decimals: 2, unit: Some("dB".into()), hint: Some("Louder is closer".into()), ..plugin_row("gain", RowKind::Level, Some(Value::Level(1.5))) },
        nori_plugins::PluginRow { url: Some("https://help.example/gain".into()), ..plugin_row("help", RowKind::Link, None) },
    ];
    let gain = card("dev.example.gain", "Gain", rows);
    let mut a = plugins_app(vec![gain.clone()], vec![official()], Default::default());
    open_plugin(&mut a, "dev.example.gain");
    let s = draw(&mut a, 140, 300);
    dump("plugins-row-words", &s);
    let has_hint = |screen: &str| screen.lines().skip_while(|l| !l.contains("Level row: 1.50 dB")).nth(1).is_some_and(|l| l.contains("Louder is closer"));
    assert!(has_hint(&s), "{s}");
    assert!(s.lines().any(|l| l.contains("Link row") && l.contains("https://help.example/gain")), "{s}");

    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.devices.plugins = vec![gain];
    key(&mut a, KeyCode::Char('C'));
    assert_eq!((a.full, a.panel), (true, Panel::Devices), "the panel shows for a plugin's rows alone");
    let s = draw(&mut a, 160, 30);
    dump("devices-plugin", &s);
    assert!(!s.contains("GAIN") && has_hint(&s) && !s.contains("Output device"), "{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    assert_eq!(a.devices.rows()[a.devices.sel.at], crate::app::DeviceRow::Plugin(0, 0));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(crate::app::PluginCmd::Set("dev.example.gain".into(), "gain".into(), Value::Level(1.75)))));
    key(&mut a, KeyCode::Down);
    assert_eq!(a.devices.rows()[a.devices.sel.at], crate::app::DeviceRow::Plugin(0, 1), "the hint is passed over");
}

#[test]
fn an_incompatible_plugin_explains_its_missing_device_rows() {
    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.devices.plugins = vec![nori_plugins::PluginCard { enabled: true, stopped: Some(nori_plugins::Stopped::Incompatible), ..card("dev.example.gain", "Gain", Vec::new()) }];
    key(&mut a, KeyCode::Char('C'));
    let s = draw(&mut a, 160, 30);
    dump("devices-incompatible", &s);
    assert!(s.contains("Gain") && s.contains(crate::text::plugin_stopped(nori_plugins::Stopped::Incompatible)), "{s}");
}

/// A plugin's cast shows beside this computer, playing; picking this computer asks it to end.
#[test]
fn the_devices_panel_lists_a_plugins_cast() {
    let mut a = app();
    a.song = Some(song("1", "Blue", 200));
    a.handle(Msg::Cast(Some(nori_plugins::Cast { plugin: "fm.nori.cast".into(), kind: nori_plugins::CastKind::Sink, device: "Kitchen".into(), look: Default::default(), playing: true, position_ms: 0, volume: Some(40), bursts: false })));
    key(&mut a, KeyCode::Char('C'));
    assert_eq!((a.full, a.panel), (true, Panel::Devices), "the panel shows for a cast alone");
    let s = draw(&mut a, 160, 30);
    dump("devices-cast", &s);
    assert!(s.contains("✓ Kitchen") && !s.contains("Casting · 40 %") && !s.contains("✓ This computer"), "{s}");
    // The volume keys move the cast's volume by its own setting.
    a.volume = 0.4;
    a.effective.cast_volume_step = 1;
    key(&mut a, KeyCode::Char('+'));
    assert_eq!(a.cmds.pop(), Some(Cmd::Volume(0.41)));
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(crate::app::PluginCmd::EndCast)));
    a.handle(Msg::Cast(None));
    assert!(!a.devices.shown(), "gone with the cast");
}

/// The first screen reaches Settings › Plugins with no profile (p on the welcome), and adding another
/// profile has its link; and back.
#[test]
fn the_first_screen_opens_the_plugins() {
    let mut a = app();
    a.choose_provider();
    assert_eq!(a.cmds.split_off(0), vec![Cmd::Plugin(crate::app::PluginCmd::Read), Cmd::Plugin(crate::app::PluginCmd::Look)], "the repos are asked once");
    key(&mut a, KeyCode::Char('p'));
    assert_eq!((a.view, a.settings.alone.clone()), (View::Settings, crate::settings_view::Alone::Plugins));
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.view, View::Login);
    with_profile(&mut a);
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("Plugins ›") && s.contains("p plugins") && !s.contains(crate::text::welcome_title()), "adding another profile chooses plainly:\n{s}");
    let r = hit_rect(&a, Hit::Button(Button::LoginPlugins));
    a.handle(Msg::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x, row: r.y, modifiers: KeyModifiers::NONE }, moment()));
    assert_eq!(a.view, View::Settings);
    assert!(a.cmds.contains(&Cmd::Plugin(crate::app::PluginCmd::Read)));
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Get plugins") && !s.contains("Playback"), "the plugins alone:\n{s}");
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.view, View::Login);
    key(&mut a, KeyCode::Char('p'));
    assert_eq!(a.view, View::Settings);
}


/// A profile saved, so the first screen is the plain choice of what another plays from.
fn with_profile(a: &mut App) {
    a.prefs.servers = vec![nori_core::settings::SavedServer { id: "s1".into(), url: "https://music.example".into(), ..Default::default() }];
}

/// An app on the first screen with the fixture plugin on, so its provider is a kind of profile.
fn app_with_provider(dir: &nori_testdir::TempDir) -> App {
    let mut a = app();
    let plugins = nori_plugins::open(dir.join("plugins"), a.shared.settings.clone(), std::sync::Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    // Let the fixture finish starting before the form's timed readiness check.
    let worker = plugins.worker(nori_plugins::testing::FIXTURE).unwrap();
    block_on(worker.call(|_, _| Ok(()))).expect("the fixture started");
    a.settings.own.kinds = nori_core::providers::Kinds::with_plugins(plugins);
    a.view = View::Login;
    a
}

/// The first screen lists the kinds; each opens its own form, and back from it chooses again.
#[test]
fn the_kind_chosen_reaches_its_form() {
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-login-kinds");
    let mut a = app_with_provider(&dir);
    with_profile(&mut a);
    let s = draw(&mut a, 100, 40);
    dump("login-providers", &s);
    assert!(s.contains("Choose a provider") && s.contains("OpenSubsonic") && s.contains("Navidrome and other servers") && s.contains("Test") && !s.contains("Server address"), "{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.login.flow.kind(), Some(&ServerKind::Jellyfin));
    let jellyfin = draw(&mut a, 100, 40);
    assert!(jellyfin.contains("Server address") && jellyfin.contains("Quick Connect") && !jellyfin.contains("Navidrome"), "{jellyfin}");
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.login.flow.kind(), Some(&ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }));
    let s = draw(&mut a, 100, 40);
    dump("login-plugin-kind", &s);
    assert!(s.contains("From a plugin") && !s.contains("Server address"), "{s}");
    // The test plugin asks nothing and has no sign-in, so it is added at once; it can never be sent, so
    // its page shows, with why.
    assert!(a.cmds.is_empty() && a.login.flow.failure().is_some() && !a.login_choosing());
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.login.flow.clone(), a.quit), (Default::default(), false), "back chooses again");
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Up);
    a.login.focus = LoginLine::Field(nori_core::providers::FormField::Password);
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("Server address") && s.contains("esc choose again"), "{s}");
    assert_eq!(a.login.focus, LoginLine::Field(nori_core::providers::FormField::Address), "on the first field it asks");
    chars(&mut a, "music.example");
    key(&mut a, KeyCode::Tab);
    chars(&mut a, "ann");
    key(&mut a, KeyCode::Tab);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::Login(p)) if p.kind == ServerKind::Subsonic && p.url == "https://music.example" && p.user == "ann" && p.proxy.is_none()), "{:?}", a.cmds);
}

/// Advanced settings fold away every option a computer honors, in the core's order: texts typed, switches
/// turned with Enter or space, lines of headers, and the client certificate's and the proxy's popups. What
/// is set stays through folding and goes out with Connect.
#[test]
fn the_forms_advanced_settings_hold_every_option() {
    use nori_core::providers::FormField::{self, *};
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-login-advanced");
    let mut a = app();
    a.view = View::Login;
    a.provider_chosen(ServerKind::Subsonic);
    let id = a.login.typed.id.clone();
    let ctrl = |a: &mut App, c: char| a.handle(Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
    let on = |a: &mut App, what: FormField| a.login.focus = LoginLine::Field(what);
    chars(&mut a, "music.example");
    key(&mut a, KeyCode::Tab);
    chars(&mut a, "ann");
    for _ in 0..2 {
        key(&mut a, KeyCode::Tab);
    }
    let s = draw(&mut a, 100, 48);
    dump("login-advanced-folded", &s);
    assert!(a.login.focus == LoginLine::Advanced && s.contains("Advanced settings ▸") && !s.contains("Proxy"), "{s}");
    key(&mut a, KeyCode::Enter);
    let shown: Vec<LoginLine> = a.login_lines().into_iter().skip(4).collect();
    let all = [Name, SecondAddress, ApiKey, LegacyAuth, SelfSigned, ClientCert, Headers, Proxy];
    assert_eq!(shown, all.map(LoginLine::Field), "no Wi-Fi only on a computer");
    let s = draw(&mut a, 100, 48);
    dump("login-advanced-open", &s);
    assert!(s.contains("Advanced settings ▾") && s.contains("Second address") && s.contains("Self-signed certificate") && s.contains("Client certificate") && s.contains("Proxy"), "{s}");
    on(&mut a, SecondAddress);
    chars(&mut a, "http://10.0.0.2:4533");
    assert!(draw(&mut a, 100, 48).contains("Used when the first one doesn’t respond."), "its hint while it has the keys");
    on(&mut a, Headers);
    chars(&mut a, "X-Token: t0ken");
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "X-Other: 1");
    on(&mut a, SelfSigned);
    key(&mut a, KeyCode::Char(' '));
    on(&mut a, LegacyAuth);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 100, 48);
    dump("login-advanced-set", &s);
    assert!(s.contains("X-Token: t0ken ⏎ X-Other: 1") && s.contains("Self-signed certificate On") && s.contains("Legacy authentication   Off"), "{s}");

    // The certificate's popup: a file that won't open says why and stays; one that does is kept.
    on(&mut a, ClientCert);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Tab);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Cert(d)) if d.error == Some(crate::app::CertWrong::NoFile)));
    let p12 = format!("{}/../cert/tests/data/client-aes.p12", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    key(&mut a, KeyCode::Tab);
    chars(&mut a, &p12);
    key(&mut a, KeyCode::Tab);
    chars(&mut a, "secret");
    let s = draw(&mut a, 100, 48);
    dump("login-cert-popup", &s);
    assert!(s.contains("File (.p12)") && s.contains("••••••") && !s.contains("secret"), "{s}");
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::ImportCert { profile, path, password }) = a.cmds.pop() else { panic!("the file read: {:?}", a.cmds) };
    assert_eq!((profile.id.as_str(), path.as_str(), password.as_str()), (id.as_str(), p12.as_str(), "secret"));
    a.cert_imported(Err(nori_core::cert::CertError::Password));
    let s = draw(&mut a, 100, 48);
    assert!(s.contains(crate::text::cert_wrong(crate::app::CertWrong::Refused(nori_core::cert::CertError::Password))), "the popup says why: {s}");
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::ImportCert { profile, path, password }) = a.cmds.pop() else { panic!("read again") };
    a.cert_imported(nori_core::cert::import_client_cert_file(dir.path(), *profile, std::path::Path::new(&path), password));
    assert!(a.overlay.is_none() && a.login.typed.client_cert.starts_with(&format!("{id}-")), "kept by the profile's id");

    // The proxy's popup: Enter saves what the core reads (or says what is wrong), Esc keeps the form's,
    // ctrl+d removes it.
    on(&mut a, Proxy);
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "http://proxy.lan");
    for _ in 0..3 {
        key(&mut a, KeyCode::Enter);
    }
    let s = draw(&mut a, 100, 48);
    assert!(matches!(a.overlay, Some(Overlay::Proxy(_))) && s.contains(crate::text::proxy_error(nori_core::proxy::ProxyError::NotSocks5)), "the popup stays and says why: {s}");
    key(&mut a, KeyCode::Tab);
    ctrl(&mut a, 'u');
    chars(&mut a, "proxy.lan:1081");
    key(&mut a, KeyCode::Tab);
    chars(&mut a, "me");
    key(&mut a, KeyCode::Tab);
    chars(&mut a, "s3cret");
    let s = draw(&mut a, 100, 48);
    dump("login-proxy-popup", &s);
    assert!(s.contains("SOCKS5 address") && s.contains("••••••") && !s.contains("s3cret") && !s.contains("ctrl+d"), "the password hidden, nothing to remove: {s}");
    key(&mut a, KeyCode::Enter);
    let login = nori_core::proxy::ProxyLogin { user: "me".into(), password: "s3cret".into() };
    let proxy = Some(nori_core::proxy::SavedProxy { host: "proxy.lan".into(), port: 1081, login: Some(login) });
    assert!(a.overlay.is_none() && a.login.typed.proxy == proxy);
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "9");
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none() && a.login.typed.proxy == proxy, "Esc keeps the form's");

    a.login.focus = LoginLine::Advanced;
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 100, 48);
    dump("login-advanced-proxy", &s);
    assert!(s.contains("proxy.lan:1081") && s.contains("http://10.0.0.2:4533") && s.contains("Client certificate      imported"), "folding loses nothing: {s}");
    on(&mut a, Password);
    chars(&mut a, "pw");
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Login(p)) = a.cmds.last() else { panic!("sent: {:?}", a.cmds) };
    let headers = std::collections::HashMap::from([("X-Token".to_string(), "t0ken".to_string()), ("X-Other".to_string(), "1".to_string())]);
    assert_eq!((p.id.as_str(), p.url.as_str(), p.user.as_str(), p.password.as_str(), p.alt_url.as_str()), (id.as_str(), "https://music.example", "ann", "pw", "http://10.0.0.2:4533"));
    assert_eq!((&p.headers, p.allow_self_signed, p.legacy_auth, &p.proxy, p.client_cert_password.as_str()), (&headers, true, false, &proxy, "secret"));
}

/// Local files ask nothing: chosen, the profile is sent at once, to read this computer's Music folder.
#[test]
fn local_files_are_added_with_nothing_to_type() {
    use nori_core::settings::ServerKind;
    let mut a = app();
    a.settings.own.kinds.set_files(std::sync::Arc::new(nori_core::local::Disk::folders()));
    a.view = View::Login;
    a.provider_chosen(ServerKind::Local);
    let Some(Cmd::Login(p)) = a.cmds.last() else { panic!("sent: {:?}", a.cmds) };
    assert_eq!((&p.kind, p.folders.len()), (&ServerKind::Local, 0), "the core fills in the Music folder");
}

/// Home and the library, read while a library of files was still being scanned, are read again once the
/// scan fills the offline index; a list not on screen is read when it next is.
#[test]
fn pages_are_read_again_once_the_index_fills() {
    let mut a = app();
    a.go(View::Albums);
    a.handle(Msg::Data(Req::Albums { order: a.library.album_order, favorites: false, filter: Default::default(), offset: 0 }, Ok(Data::Albums(Vec::new()))));
    a.go(View::Home);
    a.cmds.clear();
    a.handle(Msg::Indexed);
    assert!(a.cmds.contains(&Cmd::Load(Req::Home)), "{:?}", a.cmds);
    a.cmds.clear();
    a.go(View::Albums);
    assert!(a.cmds.iter().any(|c| matches!(c, Cmd::Load(Req::Albums { .. }))), "{:?}", a.cmds);
}

/// The list open when the index fills is read again in place: what it shows, its cursor and its `/`
/// filter stay until the newer answer replaces the rows.
#[test]
fn the_open_list_keeps_its_place_when_the_index_fills() {
    let mut a = app();
    a.go(View::Artists);
    let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
    let mut artists = vec![artist("1", "Alpha Waves"), artist("2", "Kestrel"), artist("3", "Wave Rider")];
    a.handle(Msg::Data(Req::Artists, Ok(Data::Artists(artists.clone()))));
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "wave");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Down);
    let at = a.library.lists.artists_sel.at;
    a.cmds.clear();
    a.handle(Msg::Indexed);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artists)), "read again: {:?}", a.cmds);
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Wave Rider") && !s.contains("Kestrel"), "still shown, filtered:\n{s}");
    assert_eq!((a.library.find.text.as_str(), a.library.lists.artists_sel.at), ("wave", at));
    // The index found one more, shown through the same filter.
    artists.push(artist("4", "Waveform"));
    a.handle(Msg::Data(Req::Artists, Ok(Data::Artists(artists))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Waveform") && !s.contains("Kestrel"), "{s}");
    assert_eq!((a.library.find.text.as_str(), a.library.lists.artists_sel.at), ("wave", at), "the answer keeps the place");
}

/// A list scrolled past its first page, read again once the index fills, keeps its rows and its cursor
/// while each page comes back, the pages it had read asked for in turn.
#[test]
fn a_list_read_past_its_first_page_keeps_its_place_when_the_index_fills() {
    let mut a = app();
    a.go(View::Songs);
    let at = |offset| match songs_req() {
        Req::Songs { sort, starred, filter, .. } => Req::Songs { sort, starred, filter, offset },
        _ => unreachable!(),
    };
    let page = |from: u32, name: &str| (from..from + 100).map(|i| song(&i.to_string(), &format!("{name} {i}"), 100)).collect::<Vec<_>>();
    a.handle(Msg::Data(at(0), Ok(Data::Songs(page(0, "Old"), false))));
    key(&mut a, KeyCode::End);
    assert!(a.cmds.contains(&Cmd::Load(at(100))), "the second page, near the end: {:?}", a.cmds);
    a.handle(Msg::Data(at(100), Ok(Data::Songs(page(100, "Old"), false))));
    a.library.lists.songs_sel.at = 150;
    a.cmds.clear();
    a.handle(Msg::Indexed);
    assert!(a.cmds.contains(&Cmd::Load(at(0))), "{:?}", a.cmds);
    a.cmds.clear();
    a.handle(Msg::Data(at(0), Ok(Data::Songs(page(0, "New"), false))));
    let titles = |a: &App| a.library.lists.songs.ready().map(|v| v.iter().map(|s| s.title.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let updating = titles(&a);
    assert_eq!((updating.len(), a.library.lists.songs_sel.at), (200, 150));
    assert_eq!(updating[99], "New 99");
    assert_eq!(updating[150], "Old 150", "the row under the cursor stays until its page arrives");
    assert!(a.cmds.contains(&Cmd::Load(at(100))), "the page the cursor is on, read again now: {:?}", a.cmds);
    a.handle(Msg::Data(at(100), Ok(Data::Songs(page(100, "New"), false))));
    assert_eq!(titles(&a)[a.library.lists.songs_sel.at], "New 150");
    assert_eq!(titles(&a).len(), 200);
}

/// Find in Songs looks through the songs not read yet: the session is asked for what it holds, what is
/// listed narrowing with each letter until the answer comes; cleared, or Songs left, it lists all again.
/// In Albums, which the server lists, the pages are read on while Find keeps too few to fill the list.
#[test]
fn find_reaches_the_pages_not_read() {
    use nori_core::browse::LibraryFilter;
    let mut a = app();
    a.go(View::Songs);
    let asked = |find: &str, offset| match songs_req() {
        Req::Songs { sort, starred, filter, .. } => Req::Songs { sort, starred, filter: LibraryFilter { find: find.into(), ..filter }, offset },
        _ => unreachable!(),
    };
    let rows = |v: std::ops::Range<u32>, name: &str| v.map(|i| song(&i.to_string(), &format!("{name} {i}"), 100)).collect::<Vec<_>>();
    a.handle(Msg::Data(asked("", 0), Ok(Data::Songs(rows(0..200, "Night"), false))));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "ri");
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(asked("ri", 0))));
    a.handle(Msg::Data(asked("r", 0), Ok(Data::Songs(rows(900..901, "Rare"), true))));
    assert!(!draw(&mut a, 120, 36).contains("Rare 900"), "the answer to an earlier letter");
    a.handle(Msg::Data(asked("ri", 0), Ok(Data::Songs(rows(5000..5002, "River"), true))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("River 5001") && !s.contains("Night"), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.cmds, [Cmd::Load(asked("", 0))], "cleared");
    a.handle(Msg::Data(asked("", 0), Ok(Data::Songs(rows(0..200, "Night"), false))));
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "x");
    a.go(View::Albums);
    a.cmds.retain(|c| matches!(c, Cmd::Load(Req::Albums { .. })));
    a.go(View::Songs);
    assert!(a.cmds.contains(&Cmd::Load(asked("", 0))), "left with words in Find: {:?}", a.cmds);

    a.go(View::Albums);
    let page = |from: u32, name: &str| (from..from + 500).map(|i| Album { id: i.to_string(), name: format!("{name} {i}"), ..Default::default() }).collect::<Vec<_>>();
    let at = |a: &mut App, offset: u32, name: &str| {
        let req = a.cmds.iter().find_map(|c| match c {
            Cmd::Load(r @ Req::Albums { offset: o, .. }) if *o == offset => Some(r.clone()),
            _ => None,
        });
        let req = req.unwrap_or_else(|| panic!("albums from {offset}: {:?}", a.cmds));
        a.cmds.clear();
        a.handle(Msg::Data(req, Ok(Data::Albums(page(offset, name)))));
    };
    at(&mut a, 0, "Night");
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "ri");
    at(&mut a, 500, "Night");
    at(&mut a, 1000, "River");
    assert!(draw(&mut a, 120, 36).contains("River 1000"));
    assert!(a.cmds.is_empty(), "enough to fill the list: {:?}", a.cmds);
}

#[test]
fn back_clears_a_kept_songs_find_for_rows_and_shuffle() {
    use nori_core::browse::LibraryFilter;
    for back in [KeyCode::Esc, KeyCode::Backspace, KeyCode::Char('h')] {
        let mut a = app();
        let filter = LibraryFilter { genre: Some("Jazz".into()), ..Default::default() };
        a.library.lists.songs_filter = filter.clone();
        a.library.lists.songs_favorites = true;
        let asked = |find: &str| Req::Songs { sort: nori_core::browse::SongSort::Title, starred: true, filter: LibraryFilter { find: find.into(), ..filter.clone() }, offset: 0 };
        let favorite = |id, title| Song { starred: true, genre: Some("Jazz".into()), ..song(id, title, 100) };
        let songs = vec![favorite("1", "Night"), favorite("2", "River")];
        a.go(View::Songs);
        a.handle(Msg::Data(asked(""), Ok(Data::Songs(songs.clone(), true))));
        chars(&mut a, "/river");
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.last(), Some(&Cmd::Load(asked("river"))));
        a.handle(Msg::Data(asked("river"), Ok(Data::Songs(songs[1..].to_vec(), true))));
        let shown = draw(&mut a, 96, 22);
        assert!(shown.contains("River") && !shown.contains("Night"), "{shown}");

        a.cmds.clear();
        key(&mut a, back);
        assert!(!a.library.find.shown());
        assert_eq!(a.cmds, [Cmd::Load(asked(""))], "{back:?}");
        // An earlier letter's reply must not take the first page of the cleared list.
        a.handle(Msg::Data(asked("rive"), Ok(Data::Songs(vec![favorite("3", "Drive")], true))));
        a.handle(Msg::Data(asked(""), Ok(Data::Songs(songs, true))));
        let shown = draw(&mut a, 96, 22);
        assert!(shown.contains("Night") && shown.contains("River") && !shown.contains("Drive"), "{shown}");
        key(&mut a, KeyCode::Char('g'));
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.last(), Some(&Cmd::ShuffleSongs { starred: true, filter }));
    }
}

#[test]
fn the_jam_guest_password_is_masked_and_the_warning_follows_it_on_short_screens() {
    use nori_core::providers::FormField::{JamPassword, JamUser};
    let prefs = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let mut a = syncing_app(prefs, grouped());
    a.edit_profile("a");
    a.login.advanced = true;
    a.login.focus = LoginLine::Field(JamUser);
    chars(&mut a, "guest");
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.login.focus, LoginLine::Field(JamPassword));
    chars(&mut a, "no-peeking");
    let shown = draw(&mut a, 80, 24);
    assert!(shown.contains("Jam guest username") && shown.contains("Jam guest password") && shown.contains("••••••••••"), "{shown}");
    let lines = shown.replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!shown.contains("no-peeking") && lines.contains(crate::text::jam_guest_warning()), "{shown}");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::SaveProfile { draft, .. }) if draft.jam_user == "guest" && draft.jam_password == "no-peeking"));
}

/// An API key takes the place of the user and password: their lines go while one is typed.
#[test]
fn an_api_key_stands_in_for_the_user_and_password() {
    use nori_core::providers::FormField::*;
    let mut a = app();
    a.view = View::Login;
    a.provider_chosen(nori_core::settings::ServerKind::Subsonic);
    a.login.advanced = true;
    a.login.focus = LoginLine::Field(ApiKey);
    chars(&mut a, "k3y");
    let lines = a.login_lines();
    assert!(!lines.contains(&LoginLine::Field(User)) && !lines.contains(&LoginLine::Field(Password)) && a.login.focus == LoginLine::Field(ApiKey), "{lines:?}");
    key(&mut a, KeyCode::Backspace);
    key(&mut a, KeyCode::Backspace);
    key(&mut a, KeyCode::Backspace);
    assert!(a.login_lines().contains(&LoginLine::Field(User)));
}

/// A provider with nothing to ask is added from the first screen, which stays until that's answered.
#[test]
fn nothing_to_ask_adds_at_once() {
    use nori_core::providers::{ProviderInfo, SignIn, SignInCopy};
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-login-add-now");
    let mut a = app_with_provider(&dir);
    let kind = ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() };
    use nori_core::providers::flow::{AddFlow, AddPage, AddSend};
    a.login.flow = AddFlow { page: AddPage::Adding { kind: kind.clone() }, send: AddSend::Sending { added: Some(nori_core::providers::AfterAdding::Remind) } };
    let s = draw(&mut a, 100, 40);
    assert!(s.contains(crate::text::welcome_title()) && !s.contains("Connect"), "no lone button:\n{s}");
    a.handle(Msg::LoggedIn(Err("no way".into())));
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("no way") && !a.login_choosing(), "its page, with why:\n{s}");
    // With an account it waits: sign in, or go on as a guest.
    a.login = Default::default();
    let web = vec![SignIn::WebPage { start_url: "https://a.example".into() }];
    a.provider_opened(&ProviderInfo { kind: kind.clone(), fields: Vec::new(), sign_in: web.clone(), identities: None, sign_in_copy: SignInCopy::EachDevice });
    assert!(!a.login.flow.choosing() && a.login.flow.failure().is_none(), "not added yet");
    // A name is nothing to ask there.
    let name = vec![nori_core::providers::FieldSpec { what: nori_core::providers::FormField::Name, advanced: false }];
    a.provider_opened(&ProviderInfo { kind, fields: name, sign_in: web, identities: None, sign_in_copy: SignInCopy::EachDevice });
    assert!(a.login_account() && !a.login_lines().iter().any(|l| matches!(l, LoginLine::Field(_))), "nothing to fill on its page, its options folded");
}

/// On the account page Enter signs in and g goes on as a guest.
#[test]
fn the_account_pages_keys_say_how_it_goes_on() {
    use nori_core::providers::{ProviderInfo, SignIn, SignInCopy};
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-login-account-keys");
    for code in [KeyCode::Enter, KeyCode::Char('g')] {
        let mut a = app_with_provider(&dir);
        let kind = ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() };
        a.provider_opened(&ProviderInfo { kind: kind.clone(), fields: Vec::new(), sign_in: vec![SignIn::WebPage { start_url: "https://a.example".into() }], identities: None, sign_in_copy: SignInCopy::EachDevice });
        let page = draw(&mut a, 100, 40);
        dump("login-account", &page);
        assert!(page.contains("Continue as guest"), "{page}");
        assert_eq!(a.login.flow.failure(), None, "waits for a key");
        key(&mut a, code);
        // The test plugin's profile is never ready: the key sent it, and it was turned back.
        assert_eq!(a.login.flow.failure(), Some(&nori_core::providers::flow::AddFailure::Missing));
    }
}

/// From the top of the provider list, move down to the requested offer and choose it.
fn choose_provider_offer(a: &mut App, id: &str) {
    let lines = a.provider_lines();
    let at = lines.iter().position(|line| matches!(line, crate::app::ProviderLine::Offered { id: offered, .. } if offered == id)).unwrap_or_else(|| panic!("{id} missing from {lines:?}"));
    for _ in 0..at {
        key(a, KeyCode::Down);
    }
    key(a, KeyCode::Enter);
}

/// With every plugin off a provider is still listed, and choosing it leads to the switch.
#[test]
fn every_plugin_off_leads_a_provider_to_the_switch() {
    use crate::settings_view::Shelf;
    let mut a = app();
    let repo = nori_plugins::Repo { url: nori_plugins::OFFICIAL.into(), official: true, name: None };
    let offer = nori_plugins::Offer { repo, id: "a.new".into(), name: "New".into(), about: None, source: None, readme: None, icon: None, points: vec!["provider".into()], category: nori_plugins::Category::Service, versions: Vec::new(), installed: None, state: nori_plugins::OfferState::New };
    let mut expected = a.provider_lines();
    expected.push(crate::app::ProviderLine::Offered { id: offer.id.clone(), name: offer.name.clone() });
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![offer], failed: Vec::new() });
    assert_eq!(a.provider_lines(), expected);
    a.prefs.plugins_off = true;
    assert_eq!(a.provider_lines(), expected);
    a.view = View::Login;
    with_profile(&mut a);
    choose_provider_offer(&mut a, "a.new");
    assert_eq!(a.settings.alone, crate::settings_view::Alone::Plugins, "the plugins' page, not the offer's");
}

/// A form is titled with its provider, not nori.
#[test]
fn a_form_is_titled_with_its_provider() {
    let mut a = app();
    a.view = View::Login;
    a.provider_chosen(nori_core::settings::ServerKind::Subsonic);
    let s = draw(&mut a, 100, 40);
    assert!(s.contains(" OpenSubsonic ") && !s.contains("nori ·"), "{s}");
}

/// What a repo offers shows after the kinds, quieter, and only what would add one that isn't on.
#[test]
fn the_first_screen_lists_offers_quietly() {
    use crate::app::ProviderLine;
    use crate::settings_view::Shelf;
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-login-offers");
    let mut a = app_with_provider(&dir);
    with_profile(&mut a);
    let sound = offer("Sound", &official(), None);
    let source = nori_plugins::Offer { points: vec!["provider".into()], ..offer("Radio", &official(), None) };
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![sound, source], failed: Vec::new() });
    assert_eq!(a.provider_lines(), [
        ProviderLine::Kind(ServerKind::Subsonic),
        ProviderLine::Kind(ServerKind::Jellyfin),
        ProviderLine::Kind(ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }),
        ProviderLine::Offered { id: "dev.example.radio".into(), name: "Radio".into() },
        ProviderLine::NewGroup,
    ]);
    let s = draw(&mut a, 100, 40);
    dump("login-providers", &s);
    let ink_of = |word: &str| {
        let buf = LAST.with(|l| l.borrow().clone()).unwrap();
        let line = s.lines().position(|l| l.contains(word)).unwrap() as u16;
        let x = (0..buf.area.width).find(|&x| buf[(x, line)].symbol() == &word[..1]).unwrap();
        buf[(x, line)].fg
    };
    assert_ne!(ink_of("Radio"), ink_of("Test"), "not on, it is quieter");
}

/// A repo that can't be read leaves the kinds there are.
#[test]
fn a_repo_failing_leaves_the_kinds() {
    use crate::settings_view::Shelf;
    let dir = nori_testdir::TempDir::new("cli-login-failed");
    let mut a = app_with_provider(&dir);
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: Vec::new(), failed: vec![nori_plugins::RepoFailure { repo: official(), problem: nori_plugins::RepoProblem::Unreachable }] });
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("OpenSubsonic") && !s.contains("Test"), "{s}");
    let more = s.lines().position(|line| line.contains("More plugins")).unwrap();
    click(&mut a, 22, more as u16);
    let expanded = draw(&mut a, 100, 40);
    assert!(expanded.contains("OpenSubsonic") && expanded.contains("Test") && expanded.contains("Try again"), "{expanded}");
}

/// Choosing an offer not installed opens its page; installed from there it is turned on, and back
/// without installing leaves it. One installed but off just turns on.
#[test]
fn choosing_an_offer_installs_or_turns_it_on() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    let dir = nori_testdir::TempDir::new("cli-login-offer-chosen");
    let mut a = app_with_provider(&dir);
    with_profile(&mut a);
    let radio = nori_plugins::Offer { points: vec!["provider".into()], ..offer("Radio", &official(), None) };
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![radio], failed: Vec::new() });
    let id = "dev.example.radio".to_string();
    choose_provider_offer(&mut a, &id);
    assert_eq!((a.view, a.settings.alone.clone()), (View::Settings, crate::settings_view::Alone::Offer(id.clone())), "its page");
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("Radio about"), "{s}");
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.view, a.settings.alone.clone()), (View::Login, crate::settings_view::Alone::No), "back chooses again");

    key(&mut a, KeyCode::Enter);
    a.cmds.clear();
    a.handle(Msg::Installed(Ok("dev.example.other".into())));
    assert_eq!(a.view, View::Settings, "another plugin doesn't count");
    a.handle(Msg::Installed(Ok(id.clone())));
    assert_eq!(a.view, View::Login);
    assert!(a.cmds.contains(&Cmd::Plugin(PluginCmd::TurnOnChosen(id.clone()))), "{:?}", a.cmds);
    assert!(!a.settings.deep() && a.settings.alone == crate::settings_view::Alone::No);

    a.cmds.clear();
    a.settings.own.plugins = vec![card(&id, "Radio", Vec::new())];
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::TurnOnChosen(id.clone()))), "off, it just turns on");
    assert_eq!(a.view, View::Login);

    // Its kind isn't there (every plugin off): the first screen stays.
    a.provider_chosen(nori_core::settings::ServerKind::Plugin { id });
    assert_eq!(a.login.flow, Default::default());
}

#[test]
fn a_backup_asks_for_its_file_then_its_password() {
    for (restore, title) in [(false, tr("Back up")), (true, crate::text::restore())] {
        let mut a = plugins_app(Vec::new(), vec![official()], Default::default());
        select_row(&mut a, |r| matches!(r, Row::Action { title: t, .. } if t == title));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        assert!(a.overlay.is_none() && a.cmds.is_empty(), "no file, nothing asked or done");
        key(&mut a, KeyCode::Enter);
        chars(&mut a, "/tmp/nori.noribackup");
        key(&mut a, KeyCode::Enter);
        assert!(matches!(a.overlay, Some(crate::app::Overlay::Input { secret: true, .. })), "the password is hidden");
        chars(&mut a, "pw");
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.last(), Some(&Cmd::Backup { restore, path: "/tmp/nori.noribackup".into(), password: "pw".into() }));
    }
}

/// Picks the line of the open picker that sends `value`.
fn pick(a: &mut App, value: &str) {
    let Some(Overlay::Picker { options, sel, .. }) = &mut a.overlay else { panic!("a picker") };
    sel.at = options.iter().position(|o| o.1 == value).unwrap_or_else(|| panic!("{value} in {options:?}"));
    key(a, KeyCode::Enter);
}

/// Two profiles in no group make a new group from Move to group, as dropping one on the other does: the
/// name is asked, and the group holds the one picked, then the one moved.
#[test]
fn two_profiles_make_a_group_from_move_to_group() {
    use nori_core::settings::SavedServer;
    let sv = |id: &str| SavedServer { id: id.into(), name: id.to_uppercase(), url: format!("http://{id}"), ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv("a"), sv("b")], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "b"));
    key(&mut a, KeyCode::Char('a'));
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("New group with A"), "{s}");
    pick(&mut a, "a");
    assert!(matches!(&a.overlay, Some(Overlay::Input { target: crate::app::Target::GroupWith { .. }, .. })), "its name asked");
    for c in "Both".chars() {
        key(&mut a, KeyCode::Char(c));
    }
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Grouped { onto: "a".into(), id: "b".into(), name: "Both".into() }));
}

/// Enter opens the group's accounts. A role change leaves the last library visible.
#[test]
fn a_group_menu_switches_its_sources() {
    use nori_core::settings::{SavedServer, ServerKind};
    let g = SavedServer { id: "g".into(), name: "Home".into(), kind: ServerKind::Group, members: vec!["a".into(), "b".into()], hides_sources: true, ..Default::default() };
    let a1 = SavedServer { id: "a".into(), name: "Navidrome".into(), url: "http://a".into(), ..Default::default() };
    let b = SavedServer { id: "b".into(), name: "Local Music".into(), kind: ServerKind::Local, ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![g, a1, b], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "g"));
    key(&mut a, KeyCode::Enter);
    let s = draw(&mut a, 140, 40);
    dump("group", &s);
    assert!(s.contains("Show source badges · off"), "{s}");
    a.cmds.clear();
    pick(&mut a, "on");
    assert_eq!(a.cmds.pop(), Some(Cmd::SourcesShown("g".into(), true)));
    key(&mut a, KeyCode::Char('m'));
    pick(&mut a, "member:b");
    pick(&mut a, "up");
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile {
        id: "b".into(), to: nori_core::settings::ProfilePlace::Group { group: "g".into(), before: Some("a".into()) }, emptied: vec![],
    }));
    key(&mut a, KeyCode::Enter);
    pick(&mut a, "member:b");
    pick(&mut a, "hide");
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaybackOnly { group: "g".into(), member: "b".into(), on: true }));
    a.prefs.servers[0].playback_only.push("b".into());
    key(&mut a, KeyCode::Char('m'));
    let s = draw(&mut a, 140, 40);
    dump("playback-only", &s);
    assert!(s.contains("Local Music") && s.contains("Playback only"), "{s}");
    key(&mut a, KeyCode::Enter);
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("no member menu") };
    assert!(!options.iter().any(|(_, v)| v == "hide"), "the last library stays visible");
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    pick(&mut a, "show");
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaybackOnly { group: "g".into(), member: "b".into(), on: false }));
}

/// J move a profile a row, into a folder or out of it; a offers the groups and No group to any profile.
/// Moving a group's last member out asks first to remove the group, as removing it does.
#[test]
fn a_profile_moves_into_and_out_of_a_group() {
    use nori_core::settings::{ProfilePlace, SavedServer, ServerKind};
    let sv = |id: &str| SavedServer { id: id.into(), name: id.to_uppercase(), url: format!("http://{id}"), ..Default::default() };
    let g = SavedServer { id: "g".into(), name: "Home".into(), kind: ServerKind::Group, members: vec!["a".into()], ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![g, sv("a"), sv("b")], active_server_id: "b".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    let listed = |a: &mut App| {
        let pages = a.settings.pages(&a.prefs).to_vec();
        SettingsView::lines(&pages).filter_map(|l| match l { Line::Row(Row::Server { id, .. }) => Some(id.clone()), _ => None }).collect::<Vec<_>>()
    };
    assert_eq!(listed(&mut a), ["g", "b"], "members start in the group menu");
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "g"));
    key(&mut a, KeyCode::Right);
    assert_eq!(listed(&mut a), ["g", "a", "b"], "a under its group");
    let s = draw(&mut a, 140, 40);
    dump("profiles-folder-open", &s);
    assert!(s.contains("▾ Home") && s.contains("    A"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "g"));
    key(&mut a, KeyCode::Left);
    assert_eq!(listed(&mut a), ["g", "b"], "shut");
    let s = draw(&mut a, 140, 40);
    dump("profiles-folder-shut", &s);
    assert!(s.contains("▸ Home"), "{s}");
    assert_eq!(s.matches("Sync this profile").count(), 2, "only visible profiles have sync switches");
    key(&mut a, KeyCode::Right);
    assert_eq!(listed(&mut a), ["g", "a", "b"], "open again");

    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "b"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('K'));
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile { id: "b".into(), to: ProfilePlace::Group { group: "g".into(), before: Some("a".into()) }, emptied: Vec::new() }), "into the folder, past its member");

    key(&mut a, KeyCode::Char('a'));
    let s = draw(&mut a, 140, 40);
    dump("profile-move-to-group", &s);
    assert!(s.contains("Move B to a group") && s.contains("Home"), "{s}");
    pick(&mut a, "g");
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile { id: "b".into(), to: ProfilePlace::Group { group: "g".into(), before: None }, emptied: Vec::new() }));

    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "g"));
    key(&mut a, KeyCode::Enter);
    pick(&mut a, "member:a");
    pick(&mut a, "out");
    assert!(matches!(a.overlay, Some(Overlay::Confirm { .. })));
    key(&mut a, KeyCode::Esc);
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    key(&mut a, KeyCode::Char('a'));
    pick(&mut a, "");
    let s = draw(&mut a, 140, 40);
    dump("profile-move-empties-group", &s);
    assert!(s.contains("Remove Home?"), "the group's last member: its removal asked first:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile { id: "a".into(), to: ProfilePlace::Alone { before: Some("b".into()) }, emptied: vec!["g".into()] }));
}

/// i on a profile offers choosing a picture of its own, a file's path asked; one it has shows among its
/// icons, and Remove picture goes back to the letter.
#[test]
fn a_profile_takes_a_picture_from_a_file() {
    use nori_core::settings::{ProfileIcon, SavedServer};
    let sv = SavedServer { id: "a".into(), name: "Ann".into(), url: "http://a".into(), ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv.clone()], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('i'));
    let Some(Overlay::Picker { options, .. }) = &a.overlay else { panic!("the icons") };
    assert_eq!(options.last().map(|o| o.0.as_str()), Some("Choose picture"), "nothing to remove: {options:?}");
    pick(&mut a, crate::settings_view::PICTURE_CHOOSE);
    chars(&mut a, "/tmp/me.jpg");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::ProfilePicture("a".into(), "/tmp/me.jpg".into())));

    let shown = nori_core::settings::profile_with_picture(sv, "a-1.png".into());
    a.prefs.servers = vec![shown];
    a.settings.invalidate();
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    key(&mut a, KeyCode::Char('i'));
    let s = draw(&mut a, 140, 40);
    dump("profile-icon-picture", &s);
    assert!(s.contains("Your picture") && s.contains("Remove picture"), "{s}");
    let Some(Overlay::Picker { options, sel, .. }) = &a.overlay else { panic!("the icons") };
    assert_eq!(options[sel.at].0, "Your picture", "the one it shows");
    pick(&mut a, "8");
    assert_eq!(a.cmds.pop(), Some(Cmd::ProfileIcon("a".into(), ProfileIcon::Picture)));
    key(&mut a, KeyCode::Char('i'));
    pick(&mut a, crate::settings_view::PICTURE_REMOVE);
    assert_eq!(a.cmds.pop(), Some(Cmd::ProfileIcon("a".into(), ProfileIcon::Letter)));
}

/// The profiles are listed in their saved order; K and J move one a row, where the core places it. A jam
/// guest's stay put.
#[test]
fn a_profile_moves_with_k_and_j() {
    let sv = |id: &str| nori_core::settings::SavedServer { id: id.into(), name: id.to_uppercase(), url: format!("http://{id}"), ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv("a"), sv("b"), sv("c")], active_server_id: "b".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    a.cmds.clear();
    let s = draw(&mut a, 140, 40);
    let at = |name: &str| s.lines().position(|l| l.contains(&format!("{name}  "))).unwrap_or_else(|| panic!("{name} missing:\n{s}"));
    assert!(at("A") < at("B") && at("B") < at("C"), "{s}");
    assert!(s.contains("K J move"), "the row's keys at the foot:\n{s}");
    key(&mut a, KeyCode::Char('K'));
    assert!(a.cmds.is_empty(), "the first can't go higher");
    key(&mut a, KeyCode::Char('J'));
    let alone = |before: &str| nori_core::settings::ProfilePlace::Alone { before: Some(before.into()) };
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile { id: "a".into(), to: alone("c"), emptied: Vec::new() }));
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "c"));
    key(&mut a, KeyCode::Char('J'));
    assert!(a.cmds.is_empty(), "the last can't go lower");
    key(&mut a, KeyCode::Char('K'));
    assert_eq!(a.cmds.pop(), Some(Cmd::PlaceProfile { id: "c".into(), to: alone("b"), emptied: Vec::new() }));
    // The devices over the settings have the keys: the profile behind them stays.
    a.devices.on = true;
    a.set_panel(Panel::Devices);
    a.cmds.clear();
    key(&mut a, KeyCode::Char('K'));
    assert!(a.cmds.is_empty(), "{:?}", a.cmds);
    key(&mut a, KeyCode::Esc);

    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(true), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "b"));
    key(&mut a, KeyCode::Char('K'));
    key(&mut a, KeyCode::Char('J'));
    assert!(a.cmds.is_empty(), "{:?}", a.cmds);
    assert!(!draw(&mut a, 140, 40).contains("K J move"));
}

/// d on a profile or a group asks first, as Android does, then removes it; a jam guest's profiles stay.
#[test]
fn a_profile_or_group_is_removed_after_asking() {
    let sv = |id: &str| nori_core::settings::SavedServer { id: id.into(), name: id.to_uppercase(), url: format!("http://{id}"), ..Default::default() };
    let group = nori_core::settings::SavedServer { id: "g".into(), name: "Home".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["m".into()], ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv("a"), group, sv("m")], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    for (id, name) in [("a", "A"), ("g", "Home")] {
        select_row(&mut a, |r| matches!(r, Row::Server { id: at, .. } if at == id));
        assert!(draw(&mut a, 140, 40).contains("d remove"), "the row's keys at the foot");
        key(&mut a, KeyCode::Char('d'));
        let s = draw(&mut a, 140, 40);
        dump(&format!("profile-remove-{id}"), &s);
        assert!(matches!(&a.overlay, Some(Overlay::Confirm { title, .. }) if *title == format!("Remove {name}?")) && s.contains("goes with it"), "asked first:\n{s}");
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.pop(), Some(Cmd::RemoveProfile(id.into())));
    }
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(true), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('d'));
    assert!(a.overlay.is_none() && a.cmds.is_empty(), "{:?}", a.cmds);
}

/// i on a profile or a group offers the icons the core has, as Android names them, the one it shows picked;
/// picking one sets it. A jam guest's profiles keep theirs.
#[test]
fn a_profile_or_group_picks_its_icon() {
    use nori_core::settings::ProfileIcon;
    let sv = nori_core::settings::SavedServer { id: "a".into(), name: "Ann".into(), url: "http://a".into(), icon: ProfileIcon::Sing, ..Default::default() };
    let group = nori_core::settings::SavedServer { id: "g".into(), name: "Home".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["m".into()], ..Default::default() };
    let member = nori_core::settings::SavedServer { id: "m".into(), url: "http://m".into(), ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv, group, member], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    for (id, shown, pick) in [("a", "Singing", ProfileIcon::Think), ("g", "Letter · H", ProfileIcon::Talking)] {
        select_row(&mut a, |r| matches!(r, Row::Server { id: at, .. } if at == id));
        assert!(draw(&mut a, 140, 40).contains("i icon"), "the row's keys at the foot");
        key(&mut a, KeyCode::Char('i'));
        let s = draw(&mut a, 140, 40);
        dump(&format!("profile-icon-{id}"), &s);
        let Some(Overlay::Picker { title, options, sel, .. }) = &a.overlay else { panic!("no picker:\n{s}") };
        assert_eq!(title, "Icon");
        assert_eq!(options.len(), ProfileIcon::ALL.len() + 1, "then Choose picture");
        assert_eq!(options[sel.at].0, shown, "the one it shows picked:\n{s}");
        assert!(s.contains("Thinking") && s.contains("Looking up"), "{s}");
        let (from, to) = (sel.at, ProfileIcon::ALL.iter().position(|&i| i == pick).unwrap());
        for _ in from..to {
            key(&mut a, KeyCode::Down);
        }
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.cmds.pop(), Some(Cmd::ProfileIcon(id.into(), pick)));
    }
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(true), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    key(&mut a, KeyCode::Char('i'));
    assert!(!matches!(a.overlay, Some(Overlay::Picker { .. })), "no picker for a jam guest");
}

/// A group of two accounts on one server lists them by account: on its line while shut, as its members'
/// rows while open.
#[test]
fn a_groups_members_are_called_by_their_accounts() {
    let account = |id: &str, user: &str| nori_core::settings::SavedServer { id: id.into(), url: "http://10.0.2.2:4533".into(), user: user.into(), ..Default::default() };
    let group = nori_core::settings::SavedServer { id: "g".into(), name: "Home".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["a".into(), "b".into()], ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![group, account("a", "admin"), account("b", "bob")], active_server_id: "g".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "g"));
    key(&mut a, KeyCode::Right);
    let open = draw(&mut a, 140, 40);
    assert!(open.contains("    admin") && open.contains("    bob"), "{open}");
    key(&mut a, KeyCode::Left);
    let shut = draw(&mut a, 140, 40);
    assert!(shut.contains("admin, bob"), "{shut}");
}

/// New group, last of the provider choice once there are profiles, asks a name, makes it, an empty folder,
/// and shows it in Settings.
#[test]
fn a_new_group_is_made_by_its_name() {
    let sv = |id: &str, name: &str| nori_core::settings::SavedServer { id: id.into(), name: name.into(), url: format!("http://{id}"), ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv("extra", "Extra")], active_server_id: "extra".into(), ..StoredPrefs::default() });
    a.choose_provider();
    let last = a.provider_lines().len() - 1;
    assert_eq!(a.provider_lines()[last], crate::app::ProviderLine::NewGroup);
    a.login.choice = crate::app::Sel::on(last);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    for c in "Mine".chars() {
        key(&mut a, KeyCode::Char(c));
    }
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::NewGroup("Mine".into())) && a.view == View::Settings, "{:?}", a.cmds);
}

/// A profile's m lists its server, then its scrobbling accounts: picking one switches it, another line
/// removes an account, and adding picks a kind, asks each field it asks in turn, then signs in, Last.fm
/// after its page allowed nori.
#[test]
fn a_profiles_scrobbling_accounts_are_switched_removed_and_added() {
    use crate::app::ScrobblerChange;
    use nori_core::settings::{SavedScrobbler, ScrobblerKind};
    let lb = SavedScrobbler { id: "x".into(), kind: ScrobblerKind::ListenBrainz, on: true, user: "lee".into(), ..Default::default() };
    let sv = nori_core::settings::SavedServer { id: "a".into(), url: "http://a".into(), scrobblers: vec![lb], ..Default::default() };
    let mut a = app_over(StoredPrefs { servers: vec![sv], active_server_id: "a".into(), ..StoredPrefs::default() });
    a.go(View::Settings);
    a.settings.set_facts(crate::settings_view::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() });
    select_row(&mut a, |r| matches!(r, Row::Server { id, .. } if id == "a"));
    a.cmds.clear();
    let change = |a: &mut App| match a.cmds.pop() {
        Some(Cmd::Scrobbler { profile, change }) if profile == "a" => change,
        other => panic!("{other:?}"),
    };
    key(&mut a, KeyCode::Char('m'));
    let s = draw(&mut a, 140, 40);
    assert!(s.contains("OpenSubsonic · built in · on") && s.contains("ListenBrainz · lee · on") && s.contains("Remove ListenBrainz · lee") && s.contains("Add scrobbler"), "{s}");
    // m, then picks the line `n` down.
    let pick = |a: &mut App, n: usize| {
        key(a, KeyCode::Char('m'));
        for _ in 0..n {
            key(a, KeyCode::Down);
        }
        key(a, KeyCode::Enter);
    };
    key(&mut a, KeyCode::Esc);
    // Its Edit form first.
    pick(&mut a, 1);
    assert_eq!(change(&mut a), ScrobblerChange::Itself(false));
    pick(&mut a, 2);
    assert_eq!(change(&mut a), ScrobblerChange::Switch { id: "x".into(), on: false });
    pick(&mut a, 3);
    assert_eq!(change(&mut a), ScrobblerChange::Remove("x".into()));

    // Add scrobbler, then a kind: n lines down the kinds.
    let add = |a: &mut App, n: usize| {
        pick(a, 4);
        for _ in 0..n {
            key(a, KeyCode::Down);
        }
        key(a, KeyCode::Enter);
    };
    add(&mut a, 1);
    for typed in ["ann", "pw", ""] {
        assert!(a.cmds.is_empty(), "{:?}", a.cmds);
        chars(&mut a, typed);
        key(&mut a, KeyCode::Enter);
    }
    let form = nori_core::scrobblers::ScrobblerForm { kind: ScrobblerKind::LibreFm, user: "ann".into(), password: "pw".into(), ..Default::default() };
    assert_eq!(change(&mut a), ScrobblerChange::SignIn(Box::new(form)));
    assert!(a.overlay.is_none());

    // Last.fm asks its key and secret, then for the page allowing nori, and signs in with its token on Done.
    add(&mut a, 2);
    for typed in ["key", "secret"] {
        chars(&mut a, typed);
        key(&mut a, KeyCode::Enter);
    }
    let form = nori_core::scrobblers::ScrobblerForm { kind: ScrobblerKind::LastFm, key: "key".into(), secret: "secret".into(), ..Default::default() };
    assert_eq!(change(&mut a), ScrobblerChange::Approve(Box::new(form.clone())));
    let page = "https://www.last.fm/api/auth/?api_key=key&token=tk";
    let approval = Ok(nori_core::scrobblers::ScrobblerApproval { token: "tk".into(), page: page.into() });
    a.handle(Msg::ScrobblerApproval { profile: "a".into(), form: Box::new(form.clone()), approval });
    let s = draw(&mut a, 140, 40);
    assert!(s.contains(page), "{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(change(&mut a), ScrobblerChange::SignIn(Box::new(nori_core::scrobblers::ScrobblerForm { approved: "tk".into(), ..form })));
}

#[test]
fn monthly_support_stops_and_keeps_going_in_the_app() {
    let mut a = app();
    a.support = crate::support::Support::new("PL");
    a.prefs.support = nori_core::settings::Supporter { login: "cus_1.k".into(), paid: vec![1_792_065_600], monthly: true, ends: None };
    a.go(View::Support);
    // The monthly payment is the first line: enter offers its card and receipts, then stopping it.
    let s = draw(&mut a, 90, 30);
    dump("support-monthly", &s);
    assert!(s.contains("Monthly support") && s.contains("On ›"));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { target: Target::SupportMonthly, options, .. }) if options.iter().map(|o| o.1.as_str()).eq(["card", "stop"])));
    dump("support-monthly-picker", &draw(&mut a, 90, 30));
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::SupportMonthly { stop: true }]);
    a.handle(Msg::SupportMonthly(Ok(Some(9))));
    assert!(a.note.as_ref().is_some_and(|n| n.0 == "Thank you for 9 months of support."));
    // Set to stop, it says when it ends and offers keeping it going instead.
    a.prefs.support = nori_core::settings::Supporter { monthly: false, ends: Some(1_797_768_000), ..a.prefs.support.clone() };
    let s = draw(&mut a, 90, 30);
    dump("support-monthly-ends", &s);
    assert!(s.contains("Ends December 20"));
    a.support.sel.at = 0;
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { options, .. }) if options.iter().map(|o| o.1.as_str()).eq(["card", "keep"])));
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::SupportMonthly { stop: false }]);
}

#[test]
fn support_types_other_picks_a_currency_and_gives_in_the_browser() {
    let mut a = app();
    a.support = crate::support::Support::new("PL");
    a.go(View::Support);
    assert!(a.cmds.contains(&Cmd::SupportRefresh), "it asks what was paid as it opens");
    // Amount is selected: → steps to the next amount, enter types Other.
    key(&mut a, KeyCode::Right);
    assert_eq!(a.support.choice.amount, Some(8_000));
    key(&mut a, KeyCode::Enter);
    chars(&mut a, "12,50");
    key(&mut a, KeyCode::Enter);
    assert_eq!((a.support.choice.pick, a.support.choice.amount), (nori_core::support::SupportPick::Other, Some(1_250)));
    // Currency, two lines down: enter picks from all of them.
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { target: Target::SupportCurrency, .. })));
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.support.choice.currency.code, "EUR");
    assert!(draw(&mut a, 90, 30).contains("Give €12.50"));
    a.cmds.clear();
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.as_slice(), [Cmd::SupportGive(c)] if c.amount == Some(1_250)));
    // Its checkout page waits under Give until a new seal comes.
    a.prefs.support.paid = vec![1_767_614_400, 1_775_822_400, 1_784_548_800, 1_792_065_600];
    a.handle(Msg::SupportGiven(Ok(Some("https://checkout.stripe.com/c/pay/cs_test".into()))));
    let s = draw(&mut a, 90, 50);
    dump("support-given", &s);
    assert!(s.contains("checkout.stripe.com/c/pay/cs_test"));
    a.prefs.support.paid.push(1_792_065_600);
    a.handle(Msg::SupportRefreshed);
    assert_eq!(a.support.given, None);
    // The seals that came while the page was open are thanked for, the newest's season shown; a key ends it.
    assert!(matches!(a.overlay, Some(Overlay::Thanks { season: nori_look::theme::Season::Autumn })));
    let s = draw(&mut a, 90, 50);
    dump("support-thanks", &s);
    assert!(s.contains(tr("Thank you")));
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    a.handle(Msg::SupportRefreshed);
    assert!(a.overlay.is_none(), "a seal is thanked for once");
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.view, View::Settings);
}

/// A plugin safe mode stopped is off on the list, saying why, and turning it on or its page's Restart
/// starts it again.
#[test]
fn a_plugin_safe_mode_stopped_restarts() {
    use crate::app::PluginCmd;
    use crate::settings_view::Shelf;
    let paused = nori_plugins::PluginCard { enabled: true, stopped: Some(nori_plugins::Stopped::ThisStart), ..card("dev.example.gain", "Gain", Vec::new()) };
    let mut a = plugins_app(vec![paused], vec![official()], Shelf::Unasked);
    let s = draw(&mut a, 140, 300);
    let line = s.lines().find(|l| l.contains("Gain")).unwrap_or_else(|| panic!("Gain missing:\n{s}")).to_string();
    assert!(line.contains("Off until nori starts again") && line.contains("Off ›"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Plugin { .. }));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Turn("dev.example.gain".into(), true))));

    open_plugin(&mut a, "dev.example.gain");
    a.cmds.clear();
    select_row(&mut a, |r| matches!(r, Row::Action { button, .. } if button == "Restart"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.pop(), Some(Cmd::Plugin(PluginCmd::Turn("dev.example.gain".into(), true))));
}


/// A delayed catalog replaces the checking row in place, even with more sources than fit on screen.
#[test]
fn welcome_catalog_keeps_the_card_and_footer_still() {
    use crate::settings_view::Shelf;
    let mut a = app();
    a.choose_provider();
    a.settings.own.shelf = Shelf::Asking(vec![]);
    let waiting = draw(&mut a, 80, 20);
    let line = |screen: &str, label: &str| screen.lines().position(|l| l.contains(label)).unwrap();
    let footer = hit_rect(&a, Hit::Button(Button::WelcomePair));
    let mut offers: Vec<_> = (0..20).map(|i| nori_plugins::Offer { points: vec!["provider".into()], ..offer(&format!("Radio {i:02}"), &official(), None) }).collect();
    offers.push(nori_plugins::Offer { id: "fm.nori.soundcloud".into(), points: vec!["provider".into()], ..offer("SoundCloud", &official(), None) });
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers, failed: vec![] });
    let ready = draw(&mut a, 80, 20);
    assert_eq!(line(&waiting, "Checking sources…"), line(&ready, "More plugins"));
    assert_eq!(line(&waiting, "SoundCloud"), line(&ready, "SoundCloud"));
    assert!(!ready.contains("Radio"));
    let more = line(&ready, "More plugins") as u16;
    click(&mut a, 14, more);
    for _ in 0..24 {
        key(&mut a, KeyCode::Down);
    }
    let end = draw(&mut a, 80, 20);
    assert!(end.contains("Radio 19"), "{end}");
    assert_eq!(hit_rect(&a, Hit::Button(Button::WelcomePair)), footer);
    key(&mut a, KeyCode::Esc);
    let closed = draw(&mut a, 80, 20);
    assert_eq!(line(&closed, "More plugins"), more as usize);
    assert!(!closed.contains("Radio"));
}

/// A retry can add an earlier provider while More is open. The runner drains
/// catalog replies and input together before it draws the next frame.
#[test]
fn welcome_catalog_keeps_the_highlighted_source() {
    use crate::settings_view::Shelf;
    use nori_core::providers::flow::WelcomeSource;
    let provider = |name| nori_plugins::Offer { points: vec!["provider".into()], ..offer(name, &official(), None) };
    let radio = provider("Radio");
    let mut a = app();
    a.choose_provider();
    a.settings.own.shelf = Shelf::Asking(vec![radio.clone()]);
    a.more_plugins = true;
    let at = a.welcome_lines().1.len() - 1;
    a.login.choice.at = at;
    draw(&mut a, 90, 30);
    let hit = hit_rect(&a, Hit::Row(ListRef::Providers, at));
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![provider("Audio"), radio.clone()], failed: vec![] });
    click(&mut a, hit.x, hit.y);
    assert_eq!(a.welcome.picked, [WelcomeSource::Offered { plugin: radio.id }]);
    draw(&mut a, 90, 30);
    assert_eq!(a.login.choice.at, at + 1);
    key(&mut a, KeyCode::Enter);
    assert!(a.welcome.picked.is_empty());

    key(&mut a, KeyCode::Down);
    draw(&mut a, 90, 30);
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![provider("Audio"), provider("Music"), provider("Radio")], failed: vec![] });
    draw(&mut a, 90, 30);
    assert_eq!(a.login.choice.at, a.welcome_lines().1.len(), "Continue keeps focus");

    key(&mut a, KeyCode::Up);
    draw(&mut a, 90, 30);
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![provider("Audio"), provider("Music"), provider("Video")], failed: vec![] });
    key(&mut a, KeyCode::Enter);
    assert!(a.welcome.picked.is_empty(), "a vanished source cannot select its replacement");

    // Picking a source changes More's count, not which row it is.
    a.login.choice.at = a.welcome_lines().1.iter().position(|row| matches!(row, crate::app::WelcomeLine::More { .. })).unwrap() + 1;
    draw(&mut a, 90, 30);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.welcome.picked.len(), 1);
    assert!(!a.more_plugins, "More closes before the count is redrawn");
}

/// A third provider stays behind More even when installed, and collapsing keeps the pick.
#[test]
fn the_welcome_picks_where_the_music_is() {
    use crate::settings_view::Shelf;
    use nori_core::providers::flow::{WelcomePage, WelcomeSource};
    use nori_core::settings::ThemeMode;
    let dir = nori_testdir::TempDir::new("cli-welcome");
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = app_with_provider(&dir);
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![], failed: vec![] });
        let s = draw(&mut a, 90, 30);
        assert!(s.contains(crate::text::welcome_title()) && s.contains("Your library") && s.contains("Navidrome") && s.contains(crate::text::restore()) && !s.contains("秋"), "{s}");
        assert!(s.contains("YouTube Music") && s.contains("SoundCloud") && s.contains("More plugins") && !s.contains("Test"), "{s}");
        let restore = hit_rect(&a, Hit::Button(Button::WelcomeRestore));
        key(&mut a, KeyCode::Char('c'));
        assert_eq!(a.welcome.page, WelcomePage::Picking, "no Continue before a pick");
        for _ in 0..4 {
            key(&mut a, KeyCode::Down);
        }
        key(&mut a, KeyCode::Enter);
        let open = draw(&mut a, 90, 30);
        assert!(open.contains("Show less") && open.lines().any(|l| l.contains("Test") && l.contains('○')), "{open}");
        assert_eq!(hit_rect(&a, Hit::Button(Button::WelcomeRestore)), restore);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Enter);
        let s = draw(&mut a, 90, 30);
        dump(&format!("welcome-{name}"), &s);
        assert!(s.lines().any(|l| l.contains("Test") && l.contains('●')), "{s}");
        let buf = LAST.with(|l| l.borrow().clone()).unwrap();
        let at = s.lines().position(|l| l.contains('●')).unwrap() as u16;
        let x = (0..buf.area.width).find(|&x| buf[(x, at)].symbol() == "●").unwrap();
        assert_eq!(buf[(x, at)].fg, a.look.accent, "picked in the accent");
        key(&mut a, KeyCode::Esc);
        assert!(!a.quit && !draw(&mut a, 90, 30).contains("Test"));
        assert_eq!(a.welcome.picked, [WelcomeSource::Kind { kind: nori_core::settings::ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() } }]);
    }
    let mut a = app_with_provider(&dir);
    key(&mut a, KeyCode::Char('r'));
    assert!(matches!(&a.overlay, Some(Overlay::Input { target: Target::BackupFile { restore: true }, .. })), "r restores a backup");
    a.overlay = None;
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Button(Button::WelcomeRestore));
    click(&mut a, r.x, r.y);
    assert!(matches!(&a.overlay, Some(Overlay::Input { target: Target::BackupFile { restore: true }, .. })), "and so does a click");
    a.overlay = None;
    a.say("Wrong password", true);
    let s = draw(&mut a, 90, 30);
    let restore = s.lines().position(|l| l.contains(crate::text::restore())).unwrap();
    assert!(s.lines().nth(restore + 1).is_some_and(|l| l.contains("Wrong password")), "under it:\n{s}");
}

/// One source picked signs in on its own form, and back from it is the sources; a profile added from it
/// starts the questions over the app.
#[test]
fn one_source_picked_signs_in_on_its_form() {
    use nori_core::providers::flow::WelcomePage;
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-welcome-one");
    let mut a = app_with_provider(&dir);
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('c'));
    assert_eq!((a.login.flow.kind(), a.welcome.page.clone()), (Some(&ServerKind::Subsonic), WelcomePage::SigningIn), "its form at once");
    let s = draw(&mut a, 90, 30);
    assert!(s.contains("Server address"), "{s}");
    key(&mut a, KeyCode::Esc);
    assert_eq!((a.welcome.page.clone(), a.login_choosing()), (WelcomePage::Picking, true), "back to the sources");
    key(&mut a, KeyCode::Char('c'));
    a.welcome_added(ServerKind::Subsonic);
    assert!(a.setup.is_some() && a.view == View::Home && a.welcome == Default::default(), "the questions, over the app");
}

/// Several sources picked: plugins offered install with no sheet (one refused is said and dropped), then
/// each signs in from a list, Connect or a check at its end; Continue once one is in starts the questions.
#[test]
fn several_sources_sign_in_from_a_list() {
    use crate::settings_view::Shelf;
    use nori_core::providers::flow::WelcomePage;
    use nori_core::settings::ServerKind;
    let dir = nori_testdir::TempDir::new("cli-welcome-several");
    let mut a = app_with_provider(&dir);
    let radio = nori_plugins::Offer { points: vec!["provider".into()], ..offer("Radio", &official(), None) };
    a.settings.own.shelf = Shelf::Read(nori_plugins::Offers { offers: vec![radio.clone()], failed: Vec::new() });
    // Both servers, the disclosure after the two pins, then both other plugins.
    for i in 0..7 {
        if i != 2 && i != 3 {
            key(&mut a, KeyCode::Enter);
        }
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.split_off(0), vec![Cmd::Plugin(crate::app::PluginCmd::InstallPicked(vec![radio.id.clone()]))], "the offer installs, with no sheet");
    let s = draw(&mut a, 90, 30);
    dump("welcome-installing", &s);
    assert!(s.contains(crate::text::installing()) && s.lines().any(|l| l.contains("Radio") && l.contains("···")), "{s}");
    a.handle(Msg::PickedInstalled { plugin: radio.id.clone(), on: false });
    assert_eq!(a.welcome.page, WelcomePage::SigningIn);
    let s = draw(&mut a, 90, 30);
    dump("welcome-sign-in", &s);
    assert!(s.contains(tr("Sign in")) && s.contains("Couldn't install Radio") && s.matches(crate::text::welcome_connect()).count() == 3, "{s}");
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(a.welcome.page, WelcomePage::SigningIn, "no Continue before a profile is in");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.login.flow.kind(), Some(&ServerKind::Subsonic), "a source's form");
    key(&mut a, KeyCode::Esc);
    assert!(a.login_choosing() && a.welcome.page == WelcomePage::SigningIn, "back to the list");
    a.view = View::Home;
    a.welcome_added(ServerKind::Subsonic);
    assert_eq!(a.view, View::Login, "the other sign-ins stay over the app");
    let s = draw(&mut a, 90, 30);
    dump("welcome-signed-in", &s);
    assert!(s.lines().any(|l| l.contains("OpenSubsonic") && l.contains('✓')) && s.matches(crate::text::welcome_connect()).count() == 2, "{s}");
    key(&mut a, KeyCode::Char('c'));
    assert!(a.setup.is_some() && a.view == View::Home, "the questions");
}

/// The first-run questions draw in a terminal too narrow for their bar, Skip kept inside it.
#[test]
fn the_first_question_draws_in_a_narrow_terminal() {
    let mut a = app();
    a.setup_start();
    for w in 1..=8 {
        draw(&mut a, w, 30);
    }
}

/// Every view draws in a terminal of any size, however small.
#[test]
fn every_view_draws_in_a_tiny_terminal() {
    use View::*;
    for view in [Home, Search, Albums, Artists, Songs, Playlists, Genres, Favorites, Downloads, History, Stats, Equalizer, Settings, Support, Login] {
        let mut a = app();
        a.view = view;
        for (w, h) in [(1, 1), (2, 3), (5, 2), (8, 4), (12, 6), (20, 3), (3, 20)] {
            draw(&mut a, w, h);
        }
    }
}

/// The first run's question: a preview of four albums laid out as the answer chosen plays them, the
/// answers with the chosen one checked, and Continue once one is; a pick sets its settings by name at once
/// and stays, Continue goes on to the look, Back shows the pick again.
#[test]
fn the_first_question_previews_how_songs_follow() {
    use nori_core::settings::ThemeMode;
    use nori_core::setup::SetupStep;
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = app();
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        a.setup_start();
        let s = draw(&mut a, 90, 30);
        dump(&format!("setup-listening-{name}"), &s);
        for words in ["Between songs", "No mixing", "Songs play whole, one after another", "AutoMix", "Loops, tempo bends and drops, like a DJ", "Skip", "━━ •", "Continue"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
        assert!(!s.contains("‹ Back") && !s.contains('✓'), "nothing before it, nothing answered:\n{s}");
        assert!(s.contains("The Miseducation … │ 1992 Deluxe │ channel ORANGE │ CASIOPEA"), "apart before an answer:\n{s}");
        for (down, answer, value, shown, file) in [
            (0, "No mixing", "OFF", "The Miseducation … │ 1992 Deluxe", "no-mixing"),
            (1, "AutoMix", "DJ", "The Miseducation …▒▓1992 Deluxe▒▓", "automix"),
        ] {
            for _ in 0..down {
                key(&mut a, KeyCode::Down);
            }
            key(&mut a, KeyCode::Enter);
            assert_eq!(a.cmds.split_off(0), [Cmd::Setting("autoMix".into(), value.into())], "set at once, by name");
            assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Listening), "a pick stays");
            let s = draw(&mut a, 90, 30);
            dump(&format!("setup-listening-{file}-{name}"), &s);
            assert!(s.contains(shown), "{answer:?}:\n{s}");
            assert_eq!(s.contains("╵ ╵ ╵"), value == "DJ", "the beat only with AutoMix:\n{s}");
            assert!(s.lines().find(|l| l.contains('✓')).is_some_and(|l| l.contains(&format!("│ {answer} "))), "checked:\n{s}");
        }
    }
    let mut a = app();
    a.setup_start();
    key(&mut a, KeyCode::Char('c'));
    for _ in 0..2 {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Listening), "no Continue before an answer");
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Row(crate::app::ListRef::Setup, 1));
    click(&mut a, r.x + 4, r.y);
    assert_eq!(a.cmds, [Cmd::Setting("autoMix".into(), "DJ".into())], "a click picks");
    a.cmds.clear();
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Online), "Continue goes on");
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.setup.as_ref().map(|s| s.line), Some(1), "back on the pick");
    key(&mut a, KeyCode::Char('s'));
    assert!(a.cmds.is_empty() && a.setup.as_ref().map(|s| s.step()) == Some(SetupStep::Online), "skip keeps the settings");
    key(&mut a, KeyCode::Esc);
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Button(Button::SetupContinue));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Online), "and so does a click on it");
}

/// The online lookups: each one's own switch as Settings has it, flipped at once; Continue goes on.
#[test]
fn the_online_lookups_are_switched_as_settings_has_them() {
    use nori_core::setup::SetupStep;
    let mut a = app();
    a.setup_start();
    key(&mut a, KeyCode::Char('s'));
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Online));
    let s = draw(&mut a, 90, 30);
    dump("setup-online", &s);
    for words in ["Online extras", "Find missing lyrics online", "Similar music from ListenBrainz", "Skip", crate::text::setup_continue()] {
        assert!(s.contains(words), "{words}:\n{s}");
    }
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.split_off(0), vec![Cmd::Setting("lyricsOnline".into(), "false".into())], "switched off, as Settings does");
    let rows = a.setup_rows().iter().map(|s| s.rows.len()).sum::<usize>();
    for _ in 0..rows {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Look), "Continue goes on");
    key(&mut a, KeyCode::Esc);
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Button(Button::SetupContinue));
    click(&mut a, r.x + 1, r.y);
    assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Look), "and so does a click on it");
}

/// The look: Settings' own season and appearance rows, each change sent as it is made; Continue goes on
/// to pairing, or Start listening ends the run where the computer is in a group.
#[test]
fn the_look_is_taken_as_it_is_picked() {
    use nori_core::settings::ThemeMode;
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = app();
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        a.setup_start();
        key(&mut a, KeyCode::Char('s'));
        key(&mut a, KeyCode::Char('s'));
        let s = draw(&mut a, 90, 30);
        dump(&format!("setup-look-{name}"), &s);
        for words in ["Make it yours", "SEASON", "Spring", "Winter", "Follow the seasons", "THEME", "Appearance", "System", "Day", "Night", "Midnight", crate::text::setup_continue(), "‹ Back"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
        assert!(!s.contains("Skip"), "none on the last:\n{s}");
    }
    let mut a = app();
    a.sync_shown(crate::pairing::SyncShown { paired: true, ..Default::default() });
    a.setup_start();
    key(&mut a, KeyCode::Char('s'));
    key(&mut a, KeyCode::Char('s'));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.split_off(0), vec![Cmd::Setting("season".into(), "SPRING".into())], "a season, as Settings picks it");
    let rows = a.setup_rows().iter().map(|s| s.rows.len()).sum::<usize>();
    for _ in 1..rows {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Right);
    assert!(matches!(&a.cmds[..], [Cmd::Setting(n, _)] if n == "theme"), "the appearance, as Settings steps it: {:?}", a.cmds);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(a.setup.is_none(), "Start listening ends the run");
}

/// Genres is a library section beside Playlists: each genre with its songs counted, the empty list said;
/// Enter opens a genre's songs, which play from the genre.
#[test]
fn genres_list_and_open_their_songs() {
    let mut a = app();
    a.go(View::Genres);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Genres)));
    a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(Vec::new()))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("0 genres"), "{s}");
    dump("genres-empty", &s);
    let tile = |name: &str, song_count| nori_core::browse::GenreTile { name: name.into(), song_count, cover_art: None };
    a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(vec![tile("Jazz Fusion", 22), tile("Rock", 4)]))));
    let s = draw(&mut a, 120, 36);
    let tabs = s.lines().find(|l| l.contains("Playlists")).unwrap_or_default();
    assert!(tabs.contains("Genres"), "a section beside Playlists:\n{s}");
    assert!(s.lines().any(|l| l.contains("Jazz Fusion") && l.contains("22 songs")), "{s}");
    dump("genres", &s);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Genre("Rock".into()))));
    let songs = vec![song("r1", "Paper Moon", 200), song("r2", "Glass Harbour", 180)];
    a.handle(Msg::Data(Req::Genre("Rock".into()), Ok(Data::Genre(Box::new(crate::app::ScopePage { songs, summary: None })))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Rock") && s.contains("Paper Moon") && s.contains("2 songs"), "{s}");
    dump("genre", &s);
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Play { songs, start: 0, from: Some(from), .. }) = a.cmds.last() else { panic!("{:?}", a.cmds.last()) };
    assert_eq!((songs.len(), from.kind, from.id.as_str()), (2, nori_core::OriginKind::Genre, "Rock"));
}

/// Jazz's page as read: four songs (two from Giant Steps, one from Kind of Blue, one on no album) and
/// what its lists hold in the offline index (`summary`; None without one).
fn jazz_page(summary: Option<nori_core::browse::ScopeSummary>) -> Box<crate::app::ScopePage> {
    let songs = vec![song("s1", "So What", 300), song("s2", "Giant Steps", 280), song("s3", "Naima", 260), song("s4", "Bootleg Blues", 240)];
    Box::new(crate::app::ScopePage { songs, summary })
}

/// What Jazz's lists hold: two albums, two artists, four songs.
fn jazz_summary() -> nori_core::browse::ScopeSummary {
    nori_core::browse::ScopeSummary { albums: 2, artists: 2, songs: 4, ..Default::default() }
}

/// `req` as Jazz's page asks the Library's read, its genre locked in.
fn jazz(req: Req) -> Req {
    Req::Scoped(nori_core::browse::genre_scope("Jazz".into()), Box::new(req))
}

/// Opens Jazz's page as the genres' list does, read as `page` (`jazz_page`).
fn open_jazz(a: &mut App, page: Box<crate::app::ScopePage>) {
    a.go(View::Genres);
    let tile = nori_core::browse::GenreTile { name: "Jazz".into(), song_count: 4, cover_art: None };
    a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(vec![tile]))));
    key(a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Genre("Jazz".into()))));
    a.cmds.clear();
    a.handle(Msg::Data(Req::Genre("Jazz".into()), Ok(Data::Genre(page))));
}

/// The view a page shows.
fn view_of(a: &App) -> Option<nori_core::browse::SongsView> {
    a.page().and_then(crate::app::Page::songs_view)
}

/// Where each of `words` shows on screen `s`, which must have them in that order.
fn in_order(s: &str, words: &[&str]) {
    let at: Vec<usize> = words.iter().map(|w| s.find(w).unwrap_or_else(|| panic!("{w} in {s}"))).collect();
    assert!(at.windows(2).all(|p| p[0] < p[1]), "{words:?} in that order:\n{s}");
}

fn jazz_albums() -> Vec<Album> {
    vec![Album { artist: "John Coltrane".into(), year: 1960, ..album("al-giant", "Giant Steps") }, Album { artist: "Miles Davis".into(), year: 1959, ..album("al-kind", "Kind of Blue") }]
}

#[test]
fn the_open_genre_keeps_find_and_its_place_when_the_index_fills() {
    use nori_core::browse::SongsView;
    let mut a = app();
    open_jazz(&mut a, jazz_page(Some(jazz_summary())));
    key(&mut a, KeyCode::Char(']'));
    let artist = |name: &str| Artist { id: name.into(), name: name.into(), ..Default::default() };
    let mut artists = vec![artist("Alpha Waves"), artist("Wave Rider")];
    a.handle(Msg::Data(jazz(Req::Artists), Ok(Data::Artists(artists.clone()))));
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "wave");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    a.handle(Msg::Indexed);
    assert_eq!(a.cmds, [Cmd::Load(Req::Sync), Cmd::Load(Req::Genre("Jazz".into()))]);
    let summary = nori_core::browse::ScopeSummary { artists: 4, ..jazz_summary() };
    a.handle(Msg::Data(Req::Genre("Jazz".into()), Ok(Data::Genre(jazz_page(Some(summary))))));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(jazz(Req::Artists))));
    let shown = draw(&mut a, 120, 36);
    in_order(&shown, &["4 artists", "Alpha Waves", "Wave Rider"]);
    artists.extend([artist("Wavelength"), artist("Kestrel")]);
    a.handle(Msg::Data(jazz(Req::Artists), Ok(Data::Artists(artists))));
    let shown = draw(&mut a, 120, 36);
    assert!(shown.contains("Wavelength") && !shown.contains("Kestrel"), "{shown}");
    assert_eq!(view_of(&a), Some(SongsView::Artists));
    assert!(matches!(a.selected(), Some(Item::Artist(ar)) if ar.name == "Wave Rider"));
}

/// A genre's page is the Library's Albums, Artists and Songs lists with the genre locked in, as Android's:
/// its views say what each holds, `[ ]` step through them and the choice is kept; each list is read as the
/// Library reads its own, the genre in its filter, the first time it shows. Play plays all its songs.
#[test]
fn a_genres_page_shows_the_librarys_lists_locked_to_it() {
    use nori_core::browse::{AlbumOrder, SongsView};
    let mut a = app();
    open_jazz(&mut a, jazz_page(Some(jazz_summary())));
    let order = AlbumOrder::saved(Default::default(), a.rules.indexed);
    let albums = Req::Albums { order, favorites: false, filter: Default::default(), offset: 0 };
    assert_eq!(a.cmds, [Cmd::Load(jazz(albums.clone())), Cmd::Load(jazz(Req::LibraryFacets { albums: true }))], "the Library's read, the genre locked");
    a.handle(Msg::Data(jazz(albums), Ok(Data::Albums(jazz_albums()))));
    let s = draw(&mut a, 120, 36);
    dump("genre-albums", &s);
    let views = s.lines().find(|l| l.contains("2 albums") && l.contains("artists")).unwrap_or_else(|| panic!("the views in the caption's place:\n{s}"));
    in_order(views, &["2 albums", "2 artists", "4 songs"]);
    assert!(s.contains("Sort by  Title ↑") && s.contains("[ ] view") && s.contains("S sort"), "the Library's albums' line and keys:\n{s}");
    in_order(&s, &["Jazz", "Play", "2 albums", "Giant Steps", "Kind of Blue"]);
    assert!(!s.contains("So What"), "the albums alone:\n{s}");

    // Enter on an album opens its page; back, the list is as it was.
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Album("al-kind".into(), None))));
    key(&mut a, KeyCode::Esc);
    assert_eq!(view_of(&a), Some(SongsView::Albums));

    // ] shows its artists, read as the Library's are, and keeps the choice.
    a.cmds.clear();
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.cmds, [Cmd::Load(jazz(Req::Artists)), Cmd::Keep(nori_core::browse::songs_view_kept(SongsView::Artists))]);
    let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), album_count: Some(3), ..Default::default() };
    a.handle(Msg::Data(jazz(Req::Artists), Ok(Data::Artists(vec![artist("ar-trane", "John Coltrane"), artist("ar-miles", "Miles Davis")]))));
    let s = draw(&mut a, 120, 36);
    dump("genre-artists", &s);
    in_order(&s, &["2 artists", "Sort by  Name", "John Coltrane", "Miles Davis"]);
    assert!(!s.contains("Kind of Blue"), "{s}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artist("ar-miles".into(), None))), "{:?}", a.cmds);
    key(&mut a, KeyCode::Esc);

    // ] again: its songs, as the Library lists them; one plays from them.
    a.cmds.clear();
    key(&mut a, KeyCode::Char(']'));
    let songs = Req::Songs { sort: nori_core::browse::song_sort_saved(Default::default()), starred: false, filter: Default::default(), offset: 0 };
    assert_eq!(a.cmds[..2], [Cmd::Load(jazz(songs.clone())), Cmd::Load(jazz(Req::LibraryFacets { albums: false }))]);
    a.handle(Msg::Data(jazz(songs), Ok(Data::Songs(vec![song("s2", "Giant Steps", 280), song("s3", "Naima", 260), song("s1", "So What", 300)], true))));
    let s = draw(&mut a, 120, 36);
    dump("genre-songs", &s);
    in_order(&s, &["3 songs", "Sort by  Title", "Giant Steps", "Naima", "So What"]);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Play { songs, start: 1, from: Some(from), .. }) = a.cmds.last() else { panic!("{:?}", a.cmds.last()) };
    assert_eq!((songs.len(), from.kind, from.id.as_str()), (3, nori_core::OriginKind::Genre, "Jazz"), "from the songs listed");
    a.cmds.clear();
    key(&mut a, KeyCode::Char(']'));
    assert!(a.cmds.is_empty() && view_of(&a) == Some(SongsView::Songs), "the last view stays: {:?}", a.cmds);

    // [ goes back to the artists as they were, read once.
    key(&mut a, KeyCode::Char('['));
    assert_eq!(a.cmds, [Cmd::Keep(nori_core::browse::songs_view_kept(SongsView::Artists))]);
    assert!(draw(&mut a, 120, 36).contains("Miles Davis"));

    // Play and Shuffle play every song of the genre, whichever the view.
    key(&mut a, KeyCode::Char('x'));
    let Some(Cmd::Play { songs, start: 0, shuffle: false, .. }) = a.cmds.last() else { panic!("{:?}", a.cmds.last()) };
    assert_eq!(songs.len(), 4);

    // The settings keep the choice (as the runner does): the next genre's page opens on it.
    let kept = nori_core::browse::songs_view_kept(SongsView::Songs);
    a.prefs.list_prefs.insert(kept.key, kept.value);
    open_jazz(&mut a, jazz_page(Some(jazz_summary())));
    assert_eq!(view_of(&a), Some(SongsView::Songs));
    assert!(matches!(a.cmds.first(), Some(Cmd::Load(Req::Scoped(_, req))) if matches!(**req, Req::Songs { .. })), "{:?}", a.cmds);

    // The Library's own lists are untouched: none read, none narrowed.
    let l = &a.library.lists;
    assert!(matches!((&l.albums, &l.artists, &l.songs), (crate::app::Load::Idle, crate::app::Load::Idle, crate::app::Load::Idle)));
}

/// A page's list has the Library's controls, its own Favorites, Filter and Find: the Filter offers what the
/// page holds (`PageAsk::ScopeFacets`, its genre locked, so not offered), and a value picked asks the
/// Library's read with it and the genre. The order is the Library's: changing it on the page keeps it and
/// lists the Library's own list in it as well.
#[test]
fn a_genres_lists_filter_find_and_sort_as_the_librarys() {
    use nori_core::browse::{genre_scope, AlbumOrder, LibraryFacets, LibraryFilter};
    use nori_host::pages::PageAsk;
    let mut a = app();
    a.rules.stars = true;
    // The Library's albums read before.
    a.go(View::Albums);
    let order = AlbumOrder::saved(Default::default(), a.rules.indexed);
    let library_albums = Req::Albums { order, favorites: false, filter: Default::default(), offset: 0 };
    a.handle(Msg::Data(library_albums.clone(), Ok(Data::Albums(vec![album("a1", "Kestrel"), album("a2", "Lumen")]))));
    open_jazz(&mut a, jazz_page(Some(jazz_summary())));
    a.handle(Msg::Data(jazz(library_albums.clone()), Ok(Data::Albums(jazz_albums()))));
    let facets = LibraryFacets { years: vec![1960, 1959], moods: vec!["Calm".into()], release_types: vec!["Album".into()], ..Default::default() };
    a.handle(Msg::Data(jazz(Req::LibraryFacets { albums: true }), Ok(Data::LibraryFacets(facets.into_choices(true)))));
    assert!(a.library.lists.albums_facets.ready().is_none(), "the page's own");

    // T: Favorites, then what its albums carry; no genre, the page's.
    a.cmds.clear();
    key(&mut a, KeyCode::Char('T'));
    let menu = draw(&mut a, 120, 36);
    dump("genre-albums-filter", &menu);
    assert!(menu.contains("Filter albums") && menu.contains("Favorites only · Off") && menu.contains("Year · Any") && menu.contains("Mood · Any") && !menu.contains("Genre ·"), "{menu}");
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    in_order(&draw(&mut a, 120, 36), &["1960", "1959"]);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let year = LibraryFilter { year_from: 1960, year_to: 1960, ..Default::default() };
    let filtered = Req::Albums { order, favorites: false, filter: year.clone(), offset: 0 };
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(jazz(filtered.clone()))));
    let asked = crate::backend::scoped_ask(genre_scope("Jazz".into()), filtered.clone());
    let locked = LibraryFilter { genre: Some("Jazz".into()), ..year.clone() };
    assert_eq!(asked, Some(PageAsk::Albums { order, offset: 0, favorites: false, filter: locked }), "the Library's read, the genre and the year");
    a.handle(Msg::Data(jazz(filtered), Ok(Data::Albums(jazz_albums()[..1].to_vec()))));
    let s = draw(&mut a, 120, 36);
    dump("genre-albums-filtered", &s);
    assert!(s.contains("1960   Sort by  Title") && s.contains("Giant Steps") && !s.contains("Kind of Blue"), "{s}");
    assert!(a.library.lists.albums_filter.is_empty() && a.library.lists.albums.ready().is_some_and(|v| v.len() == 2), "the Library's own as it was");

    // / finds among them; esc lets it go.
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "zzz");
    assert!(draw(&mut a, 120, 36).contains("Nothing matches"));
    key(&mut a, KeyCode::Esc);
    assert!(draw(&mut a, 120, 36).contains("Giant Steps"));

    // S: the Library's next order, kept; the page's list and the Library's own are read in it.
    a.cmds.clear();
    key(&mut a, KeyCode::Char('S'));
    let next = a.library.album_order;
    assert_ne!(next, order);
    let reads: Vec<&Req> = a.cmds.iter().filter_map(|c| if let Cmd::Load(r) = c { Some(r) } else { None }).collect();
    assert_eq!(reads, [&Req::Albums { order: next, favorites: false, filter: Default::default(), offset: 0 }, &jazz(Req::Albums { order: next, favorites: false, filter: year, offset: 0 })]);
    assert!(a.cmds.iter().any(|c| matches!(c, Cmd::Keep(_))), "{:?}", a.cmds);

    // The page's Songs Filter offers what its songs carry.
    let songs = Req::Songs { sort: nori_core::browse::song_sort_saved(Default::default()), starred: false, filter: Default::default(), offset: 0 };
    assert_eq!(crate::backend::scoped_ask(genre_scope("Jazz".into()), Req::LibraryFacets { albums: false }), Some(PageAsk::ScopeFacets { albums: false, scope: genre_scope("Jazz".into()) }));
    assert_eq!(crate::backend::scoped_ask(genre_scope("Jazz".into()), Req::Artists), Some(PageAsk::ScopeArtists(genre_scope("Jazz".into()))));
    let Some(PageAsk::Songs { filter, .. }) = crate::backend::scoped_ask(genre_scope("Jazz".into()), songs) else { panic!() };
    assert_eq!(filter, genre_scope("Jazz".into()));
}

/// A decade's page shows the Library's lists with its years locked in, as a genre's.
#[test]
fn a_decades_page_shows_the_librarys_lists_locked_to_its_years() {
    use nori_core::browse::{decade_scope, AlbumOrder};
    let mut a = app();
    a.open_page(crate::app::Page::decade(1950, &Default::default()));
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Decade(1950))));
    a.cmds.clear();
    a.handle(Msg::Data(Req::Decade(1950), Ok(Data::Decade(jazz_page(Some(jazz_summary()))))));
    let albums = Req::Albums { order: AlbumOrder::saved(Default::default(), a.rules.indexed), favorites: false, filter: Default::default(), offset: 0 };
    let fifties = |r: Req| Req::Scoped(decade_scope(1950), Box::new(r));
    assert_eq!(a.cmds.first(), Some(&Cmd::Load(fifties(albums.clone()))));
    let Some(nori_host::pages::PageAsk::Albums { filter, .. }) = crate::backend::scoped_ask(decade_scope(1950), albums.clone()) else { panic!() };
    assert_eq!((filter.year_from, filter.year_to), (1950, 1959));
    a.handle(Msg::Data(fifties(albums), Ok(Data::Albums(jazz_albums()))));
    let s = draw(&mut a, 120, 36);
    dump("decade-albums", &s);
    in_order(&s, &["1950s", "2 albums", "2 artists", "4 songs", "Giant Steps"]);

    a.open_page(crate::app::Page::genre("Jazz".into(), &Default::default()));
    a.cmds.clear();
    a.handle(Msg::Indexed);
    assert!(!a.cmds.contains(&Cmd::Load(Req::Decade(1950))));
    a.cmds.clear();
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.cmds, [Cmd::Load(Req::Decade(1950))]);
    assert!(draw(&mut a, 120, 36).contains("Giant Steps"));
}

/// Without an offline index, or with neither albums nor artists, a genre's page lists its songs alone, as it
/// always did: no views, no list of the Library's read.
#[test]
fn a_genres_page_without_an_index_lists_its_songs_alone() {
    let mut a = app();
    for summary in [None, Some(nori_core::browse::ScopeSummary { songs: 4, ..Default::default() })] {
        open_jazz(&mut a, jazz_page(summary));
        assert!(a.cmds.is_empty() && view_of(&a).is_none(), "{:?}", a.cmds);
        let s = draw(&mut a, 120, 36);
        assert!(s.contains("4 songs") && s.contains("So What") && s.contains("Bootleg Blues") && !s.contains("[ ] view") && !s.contains("Sort by"), "{s}");
        a.cmds.clear();
        key(&mut a, KeyCode::Char(']'));
        assert!(!a.cmds.iter().any(|c| matches!(c, Cmd::Keep(_))), "no view to step to: {:?}", a.cmds);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Enter);
        let Some(Cmd::Play { songs, start: 1, .. }) = a.cmds.last() else { panic!("{:?}", a.cmds.last()) };
        assert_eq!(songs.len(), 4);
    }
}

/// An empty search offers what Android's does: the recent searches, the biggest genres and a way to all of
/// them, the decades; each opens what it names.
#[test]
fn an_empty_search_browses_genres_and_decades() {
    use nori_core::browse::SongsView;
    let mut a = app();
    key(&mut a, KeyCode::Char('/'));
    assert!(a.cmds.contains(&Cmd::Load(Req::Browse)), "{:?}", a.cmds);
    let quick = draw(&mut a, 120, 36);
    assert!(!quick.contains('░'));
    let slow = draw_at(&mut a, 120, 36, None, moment() + crate::app::QUICK_LOAD);
    assert!(slow.contains('░') && !slow.contains("Nothing found"));
    let tile = |name: &str, n| nori_core::browse::GenreTile { name: name.into(), song_count: n, cover_art: None };
    let browse = crate::app::SearchBrowse { recent: vec!["blue".into()], genres: vec![tile("Jazz", 22)], decades: vec![nori_core::browse::Decade { start: 1990, song_count: 12 }] };
    a.handle(Msg::Data(Req::Browse, Ok(Data::Browse(browse))));
    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 120, 36);
    dump("search-browse", &s);
    in_order(&s, &["Recent searches", "blue", "Jazz", "All genres", "1990s"]);
    assert!(s.lines().any(|l| l.contains("1990s") && l.contains("12 songs")), "{s}");
    let line = |a: &mut App, n: usize| {
        (a.focus, a.search.editing) = (crate::app::Focus::Main, false);
        a.search.sel.at = n;
        key(a, KeyCode::Enter);
    };
    line(&mut a, 3);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Genre("Jazz".into()))));
    a.handle(Msg::Data(Req::Genre("Jazz".into()), Ok(Data::Genre(jazz_page(Some(jazz_summary()))))));
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(view_of(&a), Some(SongsView::Artists));
    key(&mut a, KeyCode::Char('['));
    assert_eq!(view_of(&a), Some(SongsView::Albums));
    key(&mut a, KeyCode::Esc);
    assert!(matches!(a.selected(), Some(Item::Genre(g)) if g.name == "Jazz"));
    line(&mut a, 6);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Decade(1990))));
    a.pages.clear();
    line(&mut a, 4);
    assert_eq!(a.view, View::Genres);
    a.go(View::Search);
    line(&mut a, 1);
    assert_eq!((a.search.text.as_str(), a.cmds.last()), ("blue", Some(&Cmd::SearchTyped("blue".into()))), "a recent search searched again");
}

/// A long playlist filters as `/` and the words typed narrow it, as Android's filter field; a song played
/// from the narrowed list plays the playlist from that song. Esc clears it; a short playlist has none, so
/// `/` searches there.
#[test]
fn a_long_playlist_filters_as_typed() {
    let mut a = app();
    open_playlist(&mut a, "pl");
    let titles = ["Paper Moon", "Glass Harbour", "Moonrise", "Second Wind", "Low Tide", "Copper", "Salt", "Fen", "Kestrel", "Night Swim", "Blue Hour", "Northern Lights", "Half Moon Bay", "Marrow"];
    let songs: Vec<Song> = titles.iter().enumerate().map(|(i, t)| song(&format!("s{i}"), t, 200)).collect();
    let pl = nori_core::PlaylistDetail::new(nori_core::Playlist { id: "pl".into(), name: "Long one".into(), ..Default::default() }, songs);
    a.handle(Msg::Data(Req::Playlist("pl".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(pl), false))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("/ filter") && s.contains("Marrow"), "offered on a long playlist:\n{s}");
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "moon");
    let s = draw(&mut a, 120, 36);
    dump("playlist-filter-typing", &s);
    assert!(s.contains("/ moon▏") && s.contains("Paper Moon") && s.contains("Moonrise") && s.contains("Half Moon Bay"), "{s}");
    assert!(!s.contains("Glass Harbour") && !s.contains("Marrow"), "narrowed:\n{s}");
    assert!(s.lines().any(|l| l.split_whitespace().any(|word| word == "13") && l.contains("Half Moon Bay")), "each row keeps its place in the playlist:\n{s}");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::Play { songs, start, .. }) = a.cmds.last() else { panic!("{:?}", a.cmds.last()) };
    assert_eq!(songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), titles, "the playlist, including hidden rows");
    assert_eq!(*start, 2, "from Moonrise");
    let s = draw(&mut a, 120, 36);
    dump("playlist-filter-kept", &s);
    assert!(s.contains("/ moon") && !s.contains("moon▏"), "kept, with the keys back on the list:\n{s}");
    // Reversing the list and queuing it still includes the rows hidden by Find.
    key(&mut a, KeyCode::Char('V'));
    a.page_act(nori_core::menus::PageAction::AddToQueue);
    assert!(matches!(a.cmds.last(), Some(Cmd::Enqueue(all, false)) if all.iter().map(|s| s.title.as_str()).eq(titles.into_iter().rev())));
    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Marrow") && !s.contains("/ moon"), "esc clears it first:\n{s}");
    assert_eq!(a.pages.len(), 1);

    open_playlist(&mut a, "short");
    let pl = nori_core::PlaylistDetail::new(nori_core::Playlist { id: "short".into(), ..Default::default() }, vec![song("1", "One", 200)]);
    a.handle(Msg::Data(Req::Playlist("short".into(), nori_core::sources::PlaylistAt::Source { source: None }), Ok(Data::Playlist(Box::new(pl), false))));
    key(&mut a, KeyCode::Char('/'));
    assert_eq!(a.view, View::Search, "a short playlist has no filter");
}

/// The artists filter as typed, as Android's field over them; `/` in an empty filter goes on to Search.
#[test]
fn artists_filter_as_typed() {
    let mut a = app();
    a.go(View::Artists);
    let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
    a.handle(Msg::Data(Req::Artists, Ok(Data::Artists(vec![artist("1", "Alpha Waves"), artist("2", "Kestrel"), artist("3", "Lumen"), artist("4", "Waveform")]))));
    key(&mut a, KeyCode::Char('/'));
    chars(&mut a, "wave");
    let s = draw(&mut a, 120, 36);
    dump("artists-filter", &s);
    assert!(s.contains("Alpha Waves") && s.contains("Waveform") && !s.contains("Kestrel") && !s.contains("Lumen"), "{s}");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.contains(&Cmd::Load(Req::Artist("1".into(), None))), "{:?}", a.cmds);
    a.pages.clear();
    key(&mut a, KeyCode::Esc);
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Kestrel"), "cleared:\n{s}");
    key(&mut a, KeyCode::Char('/'));
    key(&mut a, KeyCode::Char('/'));
    assert_eq!(a.view, View::Search);
}

/// Every library list narrows as `/` is typed into, its own rows only; the playlists keep their headings
/// only over playlists kept, and the favorites play the songs kept.
#[test]
fn library_lists_filter_as_typed() {
    let mut a = app();
    let playlists = nori_core::browse::SplitPlaylists {
        mine: vec![nori_core::Playlist { id: "p1".into(), name: "Night Drive".into(), ..Default::default() }],
        shared: vec![nori_core::Playlist { id: "p2".into(), name: "Morning".into(), ..Default::default() }],
    };
    let genre = |name: &str| nori_core::browse::GenreTile { name: name.into(), song_count: 3, cover_art: None };
    let cases = [
        (View::Albums, "night", "Night Moves", "Daybreak"),
        (View::Songs, "night", "Night Song", "Day Song"),
        (View::Playlists, "night", "Night Drive", "Morning"),
        (View::Genres, "jazz", "Jazz", "Metal"),
        (View::Favorites, "night", "Night Seal", "Day Seal"),
    ];
    for (view, typed, kept, gone) in cases {
        a.go(view);
        match view {
            View::Albums => a.handle(Msg::Data(albums_req(), Ok(Data::Albums(vec![album("a1", "Night Moves"), album("a2", "Daybreak")])))),
            View::Songs => a.handle(Msg::Data(songs_req(), Ok(Data::Songs(vec![song("s1", "Night Song", 100), song("s2", "Day Song", 100)], true)))),
            View::Playlists => a.handle(Msg::Data(Req::Playlists, Ok(Data::Playlists(playlists.clone())))),
            View::Genres => a.handle(Msg::Data(Req::Genres, Ok(Data::Genres(vec![genre("Jazz"), genre("Metal")])))),
            _ => a.handle(Msg::Data(Req::Favorites, Ok(Data::Favorites(vec![song("f1", "Day Seal", 100), song("f2", "Night Seal", 100)])))),
        }
        key(&mut a, KeyCode::Char('/'));
        chars(&mut a, typed);
        let s = draw(&mut a, 120, 36);
        assert!(s.contains(kept) && !s.contains(gone), "{view:?}:\n{s}");
        if view == View::Playlists {
            assert!(!s.contains(tr("Shared playlists")), "no heading over none:\n{s}");
        }
        if view == View::Favorites {
            key(&mut a, KeyCode::Enter);
            key(&mut a, KeyCode::Enter);
            let played = a.cmds.iter().find_map(|c| match c {
                Cmd::Play { songs, start, .. } => Some((songs.iter().map(|s| s.title.clone()).collect::<Vec<_>>(), *start)),
                _ => None,
            });
            assert_eq!(played, Some((vec!["Night Seal".to_string()], 0)));
        }
        key(&mut a, KeyCode::Esc);
        key(&mut a, KeyCode::Esc);
        let s = draw(&mut a, 120, 36);
        assert!(s.contains(gone), "{view:?} cleared:\n{s}");
    }
}

/// A year of listening, as the core counts it.
fn stats_page(source: nori_core::browse::StatsSource) -> nori_core::browse::StatsPage {
    use nori_core::{ListeningStats, TopEntry, TopSong};
    let top = |name: &str, plays, ms| TopEntry { name: name.into(), plays, listened_ms: ms, ..Default::default() };
    let mut hours = vec![0u32; 24];
    for (h, n) in [(8, 42), (9, 30), (12, 25), (18, 51), (19, 64), (20, 88), (21, 97), (22, 70)] {
        hours[h] = n;
    }
    let stats = ListeningStats {
        plays: 1284,
        skips: 211,
        listened_ms: 279_480_000,
        distinct_songs: 642,
        distinct_artists: 118,
        distinct_albums: 203,
        top_songs: vec![TopSong { song: song("1", "Glass Harbour", 200), plays: 41, listened_ms: 0 }, TopSong { song: song("2", "Paper Moon", 200), plays: 33, listened_ms: 0 }],
        top_artists: vec![top("Alpha Waves", 188, 39_480_000), top("Lumen", 121, 25_410_000)],
        top_albums: vec![top("Second Wind", 97, 0)],
        top_genres: vec![top("Electronic", 402, 0), top("Jazz", 164, 0)],
        plays_per_hour: hours,
        plays_per_weekday: vec![160, 150, 171, 188, 240, 220, 155],
        active_days: 214,
        longest_streak_days: 19,
        first_play: None,
    };
    nori_core::browse::StatsPage::new(source, stats)
}

/// History opens the listening stats (`#`, as Android's Listening stats under History): this device's year
/// first; `[ ]` choose how far back and `*` whose plays, the server's new plays asked for once; esc goes
/// back to History.
#[test]
fn history_opens_the_listening_stats() {
    use nori_core::browse::{ServerHistory, StatsPeriod, StatsSource};
    let mut a = app();
    a.rules.sections.push(nori_core::browse::LibrarySection::History);
    a.go(View::History);
    a.handle(Msg::Data(Req::History(None), Ok(Data::History(nori_core::browse::HistoryPage { entries: Vec::new(), next: None }))));
    let s = draw(&mut a, 120, 36);
    assert!(s.contains("Listening stats") && s.contains("Clear history"), "{s}");
    key(&mut a, KeyCode::Char('#'));
    assert_eq!(a.view, View::Stats);
    let asked = |period, source, sync| Some(Cmd::Load(Req::Stats { period, source, sync }));
    assert_eq!(a.cmds.last().cloned(), asked(StatsPeriod::Year, StatsSource::Device, false));
    a.handle(Msg::Data(Req::Stats { period: StatsPeriod::Year, source: StatsSource::Device, sync: false }, Ok(Data::Stats(Box::new(stats_page(StatsSource::Device)), None))));
    let s = draw(&mut a, 120, 40);
    dump("stats", &s);
    for want in ["Listening", "1284 plays · 77h 38m listened", "211 skips", "When you listen", "Most around 21:00, mostly on Fridays", "Top songs", "Top artists", "Glass Harbour"] {
        assert!(s.contains(want), "{want}:\n{s}");
    }
    assert!(!s.contains("Alpha Waves"));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::Play { songs, start: 0, .. }) if songs.len() == 1 && songs[0].id == "1"));
    key(&mut a, KeyCode::Char('#'));
    let s = draw(&mut a, 70, 32);
    dump("stats-narrow", &s);
    assert!(s.contains("Alpha Waves") && s.contains("10h 58m") && !s.contains("Glass Harbour"), "{s}");

    key(&mut a, KeyCode::Char('*'));
    assert_eq!(a.cmds.last().cloned(), asked(StatsPeriod::Year, StatsSource::ServerAccount, true), "the server's plays asked for the first time");
    a.handle(Msg::Data(Req::Stats { period: StatsPeriod::Year, source: StatsSource::ServerAccount, sync: true }, Ok(Data::Stats(Box::new(stats_page(StatsSource::ServerAccount)), Some(ServerHistory::Unavailable)))));
    let s = draw(&mut a, 120, 40);
    dump("stats-server", &s);
    assert!(s.contains("1284 plays · ≈77h 38m listened") && s.contains("Navidrome 0.59") && !s.contains("skips") && s.contains("≈10h 58m"), "{s}");
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.cmds.last().cloned(), asked(StatsPeriod::AllTime, StatsSource::ServerAccount, false), "asked once");
    // An answer to an earlier choice is not shown.
    a.handle(Msg::Data(Req::Stats { period: StatsPeriod::Year, source: StatsSource::Device, sync: false }, Ok(Data::Stats(Box::new(stats_page(StatsSource::Device)), None))));
    assert!(draw(&mut a, 120, 40).contains("Navidrome 0.59"));
    let stats = nori_core::history::recent_summary(vec![song("1", "Glass Harbour", 200)], 10);
    let recent = nori_core::browse::StatsPage::recent(ServerHistory::Recent, Some(stats));
    a.handle(Msg::Data(Req::Stats { period: StatsPeriod::AllTime, source: StatsSource::ServerAccount, sync: false }, Ok(Data::Stats(Box::new(recent), Some(ServerHistory::Recent)))));
    let s = draw(&mut a, 120, 40);
    dump("stats-recent", &s);
    assert!(s.contains("≈3m listened") && s.contains("recent account") && !s.contains("Year") && !s.contains("period") && !s.contains("When you listen"), "{s}");
    let sent = a.cmds.len();
    key(&mut a, KeyCode::Char(']'));
    assert_eq!(a.cmds.len(), sent);
    key(&mut a, KeyCode::Char('*'));
    assert_eq!(a.cmds.last().cloned(), asked(StatsPeriod::AllTime, StatsSource::Device, false));
    key(&mut a, KeyCode::Esc);
    assert_eq!(a.view, View::History);
}

#[test]
fn listening_stats_expand_one_ranking_and_open_the_right_member() {
    use nori_core::browse::{StatsPeriod, StatsSource};
    let mut a = app();
    a.rules.sections.push(nori_core::browse::LibrarySection::History);
    a.go(View::Stats);
    let mut page = stats_page(StatsSource::Device);
    page.stats.top_songs.clear();
    page.stats.top_artists = (1..=7).map(|i| nori_core::TopEntry {
        name: format!("Singer {i}"), id: i.to_string(), source: Some("two".into()), ..Default::default()
    }).collect();
    a.handle(Msg::Data(Req::Stats { period: StatsPeriod::Year, source: StatsSource::Device, sync: false }, Ok(Data::Stats(Box::new(page), None))));
    let s = draw(&mut a, 100, 32);
    assert!(s.contains("Show all") && !s.contains("Singer 6"));
    key(&mut a, KeyCode::End);
    key(&mut a, KeyCode::Enter);
    assert!(draw(&mut a, 100, 32).contains("Singer 6"));
    key(&mut a, KeyCode::End);
    key(&mut a, KeyCode::Enter);
    assert!(!draw(&mut a, 100, 32).contains("Singer 6"));
    key(&mut a, KeyCode::Home);
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.page(), Some(crate::app::Page::Artist { id, source: Some(src), .. }) if id == "1" && src == "two"));
}

/// History is read again on each visit, as the desktop's is: what played since shows.
#[test]
fn history_reads_again_on_each_visit() {
    let mut a = app();
    a.rules.sections.push(nori_core::browse::LibrarySection::History);
    let asked = |a: &App| a.cmds.iter().filter(|c| **c == Cmd::Load(Req::History(None))).count();
    a.go(View::History);
    assert_eq!(asked(&a), 1);
    a.handle(Msg::Data(Req::History(None), Ok(Data::History(nori_core::browse::HistoryPage { entries: Vec::new(), next: None }))));
    a.go(View::Home);
    a.go(View::History);
    assert_eq!(asked(&a), 2, "opened again, it asks again");
    let mut song = Song::only_id("s".into());
    song.title = "Played Since".into();
    let entry = nori_core::model::HistoryEntry { song, started_ms: 0, heard_ms: 60_000, completed: true, skipped: false };
    a.handle(Msg::Data(Req::History(None), Ok(Data::History(nori_core::browse::HistoryPage { entries: vec![entry], next: None }))));
    assert!(draw(&mut a, 120, 36).contains("Played Since"));
}

/// `c` clears the queue elsewhere: on History it clears the history only when pressed twice in a row,
/// the first press saying so; another key in between drops it. The labelled button clears at once.
#[test]
fn history_clears_on_a_second_c() {
    let mut a = app();
    a.rules.sections.push(nori_core::browse::LibrarySection::History);
    a.go(View::History);
    a.handle(Msg::Data(Req::History(None), Ok(Data::History(nori_core::browse::HistoryPage { entries: Vec::new(), next: None }))));
    let cleared = |a: &App| a.cmds.iter().filter(|c| **c == Cmd::ClearHistory).count();
    key(&mut a, KeyCode::Char('c'));
    let s = draw(&mut a, 120, 36);
    dump("history-clear-asked", &s);
    assert_eq!(cleared(&a), 0, "one press clears nothing");
    assert!(s.contains(crate::text::history_clear_again()), "{s}");
    key(&mut a, KeyCode::Char('j'));
    assert!(!draw(&mut a, 120, 36).contains(crate::text::history_clear_again()), "another key drops it");
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(cleared(&a), 0, "asked again after another key");
    key(&mut a, KeyCode::Char('c'));
    assert_eq!(cleared(&a), 1, "the second c in a row clears");
    a.do_action(crate::keys::Action::ClearHistory);
    assert_eq!(cleared(&a), 2, "the button clears at once");
}

#[test]
fn a_failed_playlist_load_closes_its_picker() {
    let mut a = app();
    let songs = vec![Song::only_id("s".into())];
    a.pick_playlist(songs.clone());
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Picker { options, .. }) if options.is_empty()));
    let asked = Req::PlaylistChoices(songs.clone());
    let error = crate::text::playlist_load_failed(&nori_core::transport::NetError::Http { status: 403 });
    a.handle(Msg::Data(asked.clone(), Err(error)));
    assert!(a.overlay.is_none());
    assert!(a.note.as_ref().is_some_and(|n| n.1 && n.0.contains("denied access")));

    a.pick_playlist(songs);
    a.handle(Msg::Data(asked, Ok(Data::PlaylistChoices(Vec::new()))));
    assert!(matches!(&a.overlay, Some(Overlay::Picker { options, .. }) if options.len() == 1 && options[0].0 == "New playlist"));
}

#[test]
fn playback_errors_keep_their_cause_when_playback_stops() {
    use nori_core::model::PlaybackError as E;
    let mut a = app();
    for (kind, cause) in [(E::Output, "audio output"), (E::Network, "music server"), (E::MissingFile, "file is missing"), (E::SignIn, "Sign in to play"), (E::Audio, "unsupported or damaged")] {
        a.handle(Msg::Engine(nori_engine::Event::Error { id: None, kind, message: "decoder diagnostic".into() }));
        a.handle(Msg::Engine(nori_engine::Event::Stopped { plays: 1 }));
        assert!(a.note.as_ref().is_some_and(|n| n.1 && n.0.contains(cause) && !n.0.contains("diagnostic")), "{kind:?}: {:?}", a.note);
    }
}

#[test]
fn downloads_show_the_reason_for_each_failed_song() {
    use nori_core::transfers::{DownloadFailure, DownloadSections};
    let mut a = app();
    a.view = View::Downloads;
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::default()))));
    let failed = [("1", "Blue"), ("2", "Rain")].into_iter().map(|(id, title)| Song { id: id.into(), title: title.into(), ..Default::default() }).collect();
    let sections = Box::new(DownloadSections { failed, ..Default::default() });
    a.handle(Msg::Data(Req::DownloadProgress { finished: 0 }, Ok(Data::DownloadProgress(sections, vec![Some(DownloadFailure::NotFound), Some(DownloadFailure::Storage)]))));
    let drawn = draw(&mut a, 120, 30);
    assert!(drawn.contains("Blue · Song file missing") && drawn.contains("Rain · Could not save the file"), "{drawn}");
}

/// Downloads waiting for a network move only once the session says so: nothing is asked every second.
#[test]
fn downloads_waiting_for_a_network_are_not_asked_about() {
    use nori_core::transfers::{DownloadSections, Notice, NoticeKind, Progress};
    let mut a = app();
    a.view = View::Downloads;
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::default()))));
    for (kind, asked) in [(NoticeKind::Many, true), (NoticeKind::Waiting, false), (NoticeKind::Many, true)] {
        let work = Progress::Fetching(Notice { kind, position: 1, total: 4, eta_s: -1, ..Default::default() });
        a.handle(Msg::Data(Req::Work, Ok(Data::Work(Some(Box::new(work))))));
        let sections = Box::new(DownloadSections { queued: vec![Song { id: "1".into(), title: "Blue".into(), ..Default::default() }], ..Default::default() });
        a.handle(Msg::Data(Req::DownloadProgress { finished: 0 }, Ok(Data::DownloadProgress(sections, Vec::new()))));
        assert_eq!((a.work_at.is_some(), a.downloads_at.is_some()), (asked, asked), "{kind:?}");
    }
}

#[test]
fn playlists_separate_mine_and_shared_when_other_users_exist() {
    let mut a = app();
    a.go(View::Playlists);
    let pl = |id: &str, name: &str| nori_core::Playlist { id: id.into(), name: name.into(), song_count: Some(5), ..Default::default() };
    let answer = |mine, shared| Msg::Data(Req::Playlists, Ok(Data::Playlists(nori_core::browse::SplitPlaylists { mine, shared })));
    // Own playlists only: flat list, no section headings.
    a.handle(answer(vec![pl("1", "Morning"), pl("2", "Smart Mix")], Vec::new()));
    let flat = draw(&mut a, 100, 24);
    assert!(flat.contains("Morning") && flat.contains("Smart Mix") && !flat.contains("My playlists") && !flat.contains("Shared playlists"), "{flat}");

    // With shared playlists: two sections.
    a.handle(answer(vec![pl("1", "Morning"), pl("2", "Smart Mix")], vec![pl("3", "Bob's Jazz")]));
    let split = draw(&mut a, 100, 24);
    dump("playlists-split", &split);
    in_order(&split, &["My playlists", "Morning", "Smart Mix", "Shared playlists", "Bob's Jazz"]);
}

#[test]
fn filter_value_picker_filters_long_lists_with_slash() {
    use nori_core::browse::LibraryFacets;
    let mut a = app();
    a.go(View::Albums);
    a.handle(Msg::Data(
        Req::LibraryFacets { albums: true },
        Ok(Data::LibraryFacets(LibraryFacets {
            genres: (0..12).map(|i| if i == 9 { "Post-Punk".into() } else { format!("Genre {i:02}") }).collect(),
            has_compilations: true,
            ..Default::default()
        }.into_choices(true))),
    ));
    a.do_action(crate::keys::Action::Filter);
    // Pick Genre (after Favorites in the filter menu).
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let shown = draw(&mut a, 100, 30);
    assert!(shown.contains("/ Filter values"), "long facet offers search:\n{shown}");
    key(&mut a, KeyCode::Char('/'));
    for ch in "punk".chars() {
        key(&mut a, KeyCode::Char(ch));
    }
    let narrowed = draw(&mut a, 100, 30);
    dump("filter-value-search", &narrowed);
    assert!(narrowed.contains("Post-Punk") && !narrowed.contains("Genre 00"), "{narrowed}");
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none());
    assert_eq!(a.library.lists.albums_filter.genre.as_deref(), Some("Post-Punk"));
}

/// Two clicks are a double click by when the terminal read them, not by when the screen took them: one
/// read 400 ms after the first is, even if both are taken at once, and one read 600 ms after is not.
#[test]
fn a_double_click_is_timed_by_the_clicks() {
    for (apart, plays) in [(400, true), (600, false)] {
        let mut a = app();
        a.go(View::Songs);
        a.handle(Msg::Data(songs_req(), Ok(Data::Songs((0..30).map(|i| song(&format!("s{i}"), &format!("Song {i}"), 200)).collect(), true))));
        draw(&mut a, 160, 40);
        // Under Shuffle and its gap.
        let r = hit_rect(&a, Hit::Row(ListRef::Section(View::Songs), 4 + 2));
        let down = |at| Msg::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 5, row: r.y, modifiers: KeyModifiers::NONE }, at);
        a.cmds.clear();
        a.handle(down(moment()));
        a.handle(down(moment() + Duration::from_millis(apart)));
        assert_eq!(a.cmds.iter().any(|c| matches!(c, Cmd::Play { .. })), plays, "clicks read {apart} ms apart: {:?}", a.cmds);
    }
}

/// Playback waiting for the server says so, as 1.1.1 did and Android and the iPhone do; so does the queue
/// going on with the downloads once the server dropped, once, as it starts.
#[test]
fn the_player_says_when_it_waits_or_plays_downloads() {
    let mut a = app();
    a.song = Some(song("1", "One", 200));
    a.now.state = State::Paused;
    a.handle(Msg::Engine(nori_engine::Event::Waiting(true)));
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Waiting for the server…"), "{s}");
    dump("note-waiting", &s);

    let mut a = app();
    a.song = Some(song("1", "One", 200));
    a.now.state = State::Playing;
    a.now.at = moment();
    let queue = |bridging| {
        let mut q = queue_of(4, 0);
        q.view.bridging = bridging;
        q
    };
    a.queue_now(queue(false));
    assert!(a.note.is_none(), "nothing to say while the server answers");
    a.queue_now(queue(true));
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Playing downloads until you’re online"), "{s}");
    dump("note-bridging", &s);
    a.note = None;
    a.queue_now(queue(true));
    assert!(a.note.is_none(), "said once, as it starts");
}

/// Unfavoriting a song in Favorites, here or on another device, takes it off the list: read again in place,
/// the list and the cursor staying while it comes. Away from Favorites, the list is read again when shown.
#[test]
fn an_unfavorited_song_leaves_favorites() {
    use nori_core::client::Starrable;
    let mut a = app();
    let listed = |ids: &[&str]| ids.iter().map(|id| Song { starred: true, ..song(id, &format!("Song {id}"), 100) }).collect::<Vec<_>>();
    a.go(View::Favorites);
    assert!(a.cmds.contains(&Cmd::Load(Req::Favorites)));
    a.handle(Msg::Data(Req::Favorites, Ok(Data::Favorites(listed(&["1", "2", "3"])))));
    a.library.favorites_sel.at = 1;
    a.cmds.clear();
    star(&mut a, Starrable::Song, ItemKey::own("2"), false);
    assert_eq!(a.cmds.last(), Some(&Cmd::Load(Req::Favorites)), "read again");
    assert_eq!(a.library.favorites.ready().map(Vec::len), Some(3), "the list stays while it comes");
    a.handle(Msg::Data(Req::Favorites, Ok(Data::Favorites(listed(&["1", "3"])))));
    let s = draw(&mut a, 160, 30);
    assert!(s.contains("Song 3") && !s.contains("Song 2"), "{s}");
    assert_eq!(a.library.favorites_sel.at, 1, "the cursor stays");

    a.go(View::Home);
    a.cmds.clear();
    star(&mut a, Starrable::Song, ItemKey::own("3"), false);
    assert!(!a.cmds.contains(&Cmd::Load(Req::Favorites)), "not shown: not read");
    a.go(View::Favorites);
    assert!(a.cmds.contains(&Cmd::Load(Req::Favorites)), "read again when shown");
}

/// A Spanish user sees no English: every screen and the keys' help, drawn in Spanish, show none of the
/// catalog's English words that Spanish words differently. The language is the whole app's, so the screens
/// are drawn in a process of their own ([`screens_in_spanish`]).
#[test]
fn every_screen_reads_in_spanish() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["tests::screens_in_spanish", "--exact", "--ignored", "--test-threads=1", "--nocapture"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

/// English words a screen must not show in Spanish: those the catalog translates to something else.
fn english_words() -> Vec<(String, String)> {
    let es: serde_json::Value = serde_json::from_str(include_str!("../../../i18n/es.json")).unwrap();
    let strings = es["strings"].as_object().unwrap();
    strings
        .iter()
        .filter_map(|(en, v)| Some((en.clone(), v.as_str()?.to_string())))
        .filter(|(en, es)| en != es && en.chars().filter(|c| c.is_alphabetic()).count() > 2 && !en.contains(['{', '%']))
        .collect()
}

/// Every word the Spanish catalog uses, in lower case: a drawn word outside it is a literal no catalog
/// entry translates.
fn spanish_words() -> std::collections::HashSet<String> {
    fn walk(v: &serde_json::Value, out: &mut std::collections::HashSet<String>) {
        match v {
            serde_json::Value::String(s) => out.extend(s.split(|c: char| !c.is_alphabetic()).map(str::to_lowercase)),
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let es: serde_json::Value = serde_json::from_str(include_str!("../../../i18n/es.json")).unwrap();
    let mut out = std::collections::HashSet::new();
    walk(&es, &mut out);
    out
}

/// The words on a drawn screen no Spanish entry has: plain-letter words of three letters or more, not one
/// of `names` (the test's own data, key names, names no language changes), and not the start or the end
/// of a Spanish word (one the layout cut).
fn bare_on(screen: &str, spanish: &std::collections::HashSet<String>, names: &[&str]) -> Vec<String> {
    screen
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| w.len() > 2 && w.chars().all(|c| c.is_ascii_alphabetic()) && !names.contains(w))
        .filter(|w| {
            let w = w.to_lowercase();
            !spanish.iter().any(|s| s.starts_with(&w) || s.ends_with(&w))
        })
        .map(str::to_string)
        .collect()
}

/// The English left on a drawn screen: a part of a line between wide gaps or `·` that is an English word,
/// or an English sentence (of three words or more) anywhere.
fn english_on(screen: &str, words: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for line in screen.lines() {
        let line: String = line.chars().map(|c| if matches!(c, '│' | '─' | '╭' | '╮' | '╰' | '╯' | '▏' | '▸' | '▾' | '›' | '‹') { ' ' } else { c }).collect();
        for part in line.split("  ").flat_map(|p| p.split(" · ")) {
            let part = part.trim();
            let part = part.rsplit_once(" (").filter(|(_, n)| n.trim_end_matches(')').parse::<u32>().is_ok()).map_or(part, |(p, _)| p);
            if words.iter().any(|(en, _)| en == part) {
                found.push(part.to_string());
            }
        }
        for (en, _) in words.iter().filter(|(en, _)| en.matches(' ').count() >= 2) {
            if line.contains(en.as_str()) && !found.contains(en) {
                found.push(en.clone());
            }
        }
    }
    found
}

#[test]
#[ignore = "run by every_screen_reads_in_spanish, in a process of its own"]
fn screens_in_spanish() {
    nori_words::set_language("es");
    let words = english_words();
    let spanish = spanish_words();
    // The test's own data, key names, and names no language changes.
    let names = ["Kestrel", "Kept", "Ana", "Lux", "Lumen", "Mine", "Theirs", "Someone", "ann", "bob", "pgup", "pgdn", "shift", "space", "delete", "nori"];
    let mut a = app();
    a.rules.sections.extend([nori_core::browse::LibrarySection::History, nori_core::browse::LibrarySection::Downloads]);
    let mut left = Vec::new();
    let mut look = |a: &mut App, name: &str| {
        let s = draw(a, 120, 40);
        dump(&format!("es-{name}"), &s);
        left.extend(english_on(&s, &words).into_iter().map(|w| format!("{name}: {w}")));
        left.extend(bare_on(&s, &spanish, &names).into_iter().map(|w| format!("{name}: {w} (in no catalog entry)")));
    };
    for view in [View::Home, View::Artists, View::Genres, View::Favorites, View::History, View::Stats, View::Downloads, View::Equalizer, View::Settings, View::Search, View::Support] {
        a.go(view);
        look(&mut a, view.name());
    }
    a.go(View::Albums);
    // Names no word of the catalog has.
    a.handle(Msg::Data(albums_req(), Ok(Data::Albums(vec![album("a1", "Kestrel")]))));
    look(&mut a, "albums");
    a.go(View::Songs);
    a.handle(Msg::Data(songs_req(), Ok(Data::Songs(vec![Song { artist: "Ana Lux".into(), album: "Lumen".into(), ..song("1", "Kept", 100) }], true))));
    look(&mut a, "songs");
    a.go(View::Playlists);
    let playlist = |id: &str| nori_core::Playlist { id: id.into(), name: id.into(), ..Default::default() };
    a.handle(Msg::Data(Req::Playlists, Ok(Data::Playlists(nori_core::browse::SplitPlaylists { mine: vec![playlist("Mine")], shared: vec![playlist("Theirs")] }))));
    look(&mut a, "playlists");
    a.go(View::History);
    a.handle(Msg::Data(Req::History(None), Ok(Data::History(nori_core::browse::HistoryPage { entries: Vec::new(), next: None }))));
    key(&mut a, KeyCode::Char('c'));
    look(&mut a, "history-clear");
    a.full = true;
    for panel in [Panel::Playing, Panel::Queue, Panel::Lyrics] {
        a.panel = panel;
        look(&mut a, &format!("{panel:?}"));
    }
    a.full = false;
    key(&mut a, KeyCode::Char('?'));
    for page in 0..6 {
        if let Some(Overlay::Help { scroll }) = &mut a.overlay {
            *scroll = page * 30;
        }
        look(&mut a, &format!("help-{page}"));
    }
    // Pairing and sync: Your devices, the Pair a device sheet's every stage, and what happened as a notice.
    {
        use nori_core::sync::{PairingRefused as P, PairingView as V, Refusal as R, SyncEvent as E, SyncState as S};
        let words = || vec!["Ana".to_string(), "Lux".into(), "Lumen".into()];
        let group = || crate::pairing::SyncShown { me: Some(seen("Mine", 0, true)), name: "Mine".into(), devices: vec![seen("Ana", 0, true), seen("Lux", 5, false), seen("Kept", 180, false), seen("bob", 9_000, false)], needed: vec![("Lumen".into(), true)], ..grouped() };
        let states = [S::Connecting, S::Connected, S::Offline { retry_ms: 0 }, S::Resting, S::Stopped { refused: R::Version }, S::Stopped { refused: R::Invalid }, S::Stopped { refused: R::AuthKey }, S::Refused { refused: R::DailyWall, retry_ms: 0 }];
        for (i, state) in states.into_iter().enumerate() {
            let prefs = StoredPrefs { servers: vec![profile("a", "Mine")], active_server_id: "a".into(), ..StoredPrefs::default() };
            let mut a = syncing_app(prefs, crate::pairing::SyncShown { state, paired: i > 0, ..group() });
            select_row(&mut a, |r| matches!(r, Row::Link { title, .. } if title == crate::text::your_devices()));
            key(&mut a, KeyCode::Enter);
            look(&mut a, &format!("your-devices-{i}"));
        }
        // The user's own sync server, its auth key asked for from the pairing sheet and from Settings.
        let own = StoredPrefs { servers: vec![profile("a", "Mine")], active_server_id: "a".into(), ..StoredPrefs::default() };
        let mut a = syncing_app(own.clone(), group());
        a.moved();
        look(&mut a, "sync-upgrade");
        let mut a = syncing_app(own, crate::pairing::SyncShown { server: nori_core::sync::ServerInUse { own: Some("https://a.example".into()), fixed: false }, ..group() });
        select_row(&mut a, |r| matches!(r, Row::Link { title, .. } if title == crate::text::your_devices()));
        key(&mut a, KeyCode::Enter);
        look(&mut a, "your-devices-own-server");
        a.overlay = Some(Overlay::auth_key(String::new(), false));
        look(&mut a, "auth-key");
        let confirmation = |profiles, leaves| V::Confirm { confirmation: nori_core::sync::Confirmation { name: "Ana".into(), profiles, leaves, words: words(), asks_keep_copy: true } };
        let views = [
            V::Starting, V::Code { link: "nori".into(), short: Some("K7M-2QX-9HD".into()) }, V::Code { link: "nori".into(), short: None },
            V::Join { name: "Ana".into(), words: words() }, V::Waiting { name: "Ana".into(), side: nori_core::sync::PairSide::Show }, confirmation(1, Some(1)), confirmation(3, Some(2)), confirmation(0, None),
        ];
        let refused = [P::NotACode, P::Newer, P::Older, P::Expired, P::AlreadyPaired, P::Gone, P::Tampered, P::Spent, P::Server { reason: R::Unavailable }, P::SyncOff, P::NoDevice { server: "Lux".into() }, P::WrongCode];
        for (i, pairing) in views.into_iter().chain(refused.into_iter().map(|reason| V::Refused { reason })).enumerate() {
            for (side, servers) in [("new", Vec::new()), ("old", vec![profile("a", "Mine")])] {
                let mut a = pair_open(crate::pairing::SyncShown { pairing: pairing.clone(), ..if side == "old" { group() } else { Default::default() } }, servers);
                look(&mut a, &format!("pair-{side}-{i}"));
            }
        }
        let (ana, lux, mine) = (|| String::from("Ana"), || String::from("Lux"), || String::from("Mine"));
        let events = [
            E::NewDevice { name: ana() }, E::DeviceLeft { name: ana() }, E::Unpaired { name: ana() }, E::UpdateThis, E::UpdateOther { name: ana() }, E::CopyTooLarge,
            E::Conflict { id: mine(), profile: mine(), kept: ana(), other: lux() }, E::RemovedWhileChanged { id: mine(), profile: mine(), removed: ana(), changed: lux() }, E::CertificateDropped { profile: mine() },
        ];
        for e in events {
            let mut a = app();
            a.say(crate::text::sync_event(&e), false);
            look(&mut a, &format!("{e:?}"));
        }
    }
    left.sort();
    left.dedup();
    assert!(left.is_empty(), "English on Spanish screens:\n{}", left.join("\n"));
}

#[test]
fn an_artists_page_offers_its_instant_mix() {
    use nori_core::menus::PageAction;
    let mut a = app();
    a.rules = nori_core::browse::profile_rules(false);
    a.open_artist("ar-1".into(), None);
    let d = nori_core::ArtistDetail::new(Artist { id: "ar-1".into(), name: "Studio".into(), ..Default::default() }, vec![], vec![song("1", "One", 200)]);
    a.handle(Msg::Data(Req::Artist("ar-1".into(), None), Ok(Data::Artist(Box::new(d)))));
    draw(&mut a, 160, 40);
    let mix = hit_rect(&a, Hit::Button(Button::Page(PageAction::InstantMix)));
    click(&mut a, mix.x, mix.y);
    assert!(matches!(a.cmds.last(), Some(Cmd::PlayFetch(crate::backend::Fetch::ArtistRadio(id, None), false)) if id == "ar-1"), "{:?}", a.cmds);
}

// ---- pairing and profile sync ----

/// 2026-11-24 13:00 UTC.
const SYNC_NOW: i64 = 1_795_525_200_000;

fn seen(name: &str, ago_min: i64, online: bool) -> nori_core::sync::Seen {
    nori_core::sync::Seen { device: name.to_lowercase(), name: name.into(), kind: nori_core::remote::wire::DeviceKind::Phone, last_ms: SYNC_NOW - ago_min * 60_000, online, own_name: name.into(), chosen_name: None }
}

/// This computer in a group with a phone online and an iPhone seen three hours ago.
/// A screen's words as they read, their lines joined.
fn said(screen: &str) -> String {
    screen.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A computer on the user's own sync server, which its group's other devices keep it on when `fixed`.
fn own_server(fixed: bool) -> crate::pairing::SyncShown {
    crate::pairing::SyncShown { server: nori_core::sync::ServerInUse { own: Some("https://sync.example".into()), fixed }, ..Default::default() }
}

fn grouped() -> crate::pairing::SyncShown {
    crate::pairing::SyncShown {
        paired: true,
        state: nori_core::sync::SyncState::Connected,
        devices: vec![seen("Pixel 8", 0, true), seen("iPod", 180, false)],
        server: nori_core::sync::ServerInUse { own: None, fixed: true },
        keeps_copy: true,
        me: Some(seen("Desk", 0, true)),
        name: "Desk".into(),
        now_ms: SYNC_NOW,
        ..Default::default()
    }
}

fn profile(id: &str, name: &str) -> nori_core::settings::SavedServer {
    nori_core::settings::SavedServer { id: id.into(), name: name.into(), url: format!("https://{id}.example"), user: "ann".into(), ..Default::default() }
}

/// An app in Settings with `sync` shown and the profiles `servers`, the first in use.
fn syncing_app(prefs: StoredPrefs, sync: crate::pairing::SyncShown) -> App {
    let mut a = app();
    a.prefs_changed(prefs.clone(), prefs);
    a.settings.set_facts(Facts { rules: nori_core::browse::profile_rules(false), ..Facts::default() });
    a.go(View::Settings);
    a.sync_shown(sync);
    a
}

fn your_devices(a: &mut App) -> String {
    select_row(a, |r| matches!(r, Row::Link { title, .. } if title == crate::text::your_devices()));
    key(a, KeyCode::Enter);
    draw(a, 100, 40)
}

/// Enter or e on a device of the group asks for its name, from the one chosen for it or its own, which shows
/// while the field is empty; d unpairs another, not this computer. With sync off neither does anything.
#[test]
fn a_device_of_the_group_is_renamed() {
    let prefs = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let kitchen = nori_core::sync::Seen { name: "Kitchen".into(), chosen_name: Some("Kitchen".into()), ..seen("Pixel 8", 0, true) };
    let group = crate::pairing::SyncShown { devices: vec![kitchen], ..grouped() };
    let pick = |a: &mut App, name: &str| select_row(a, |r| matches!(r, Row::Action { title, .. } if title == name));
    let mut a = syncing_app(prefs.clone(), group.clone());
    your_devices(&mut a);
    pick(&mut a, "Kitchen");
    key(&mut a, KeyCode::Char('e'));
    let s = draw(&mut a, 100, 40);
    dump("rename-device", &s);
    assert!(matches!(&a.overlay, Some(Overlay::Input { title, text, .. }) if title == "Kitchen" && text == "Kitchen"));
    assert!(said(&s).contains("Shown on all your devices.") && !s.contains("Pixel 8"), "{s}");
    a.handle(Msg::Paste("x".repeat(80)));
    key(&mut a, KeyCode::Char('y'));
    assert!(matches!(&a.overlay, Some(Overlay::Input { text, .. }) if text.chars().count() == 64), "no more than the group keeps");
    while matches!(&a.overlay, Some(Overlay::Input { text, .. }) if !text.is_empty()) {
        key(&mut a, KeyCode::Backspace);
    }
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("Pixel 8"), "its own name, while the field is empty:\n{s}");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::RenameDevice("pixel 8".into(), String::new()))));

    pick(&mut a, "Desk");
    key(&mut a, KeyCode::Char('d'));
    assert!(a.overlay.is_none(), "this computer has a row of its own to unpair it");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('2'));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::RenameDevice("desk".into(), "Desk2".into()))));

    let mut a = syncing_app(StoredPrefs { sync: false, ..prefs }, group);
    your_devices(&mut a);
    pick(&mut a, "Kitchen");
    for k in [KeyCode::Enter, KeyCode::Char('e'), KeyCode::Char('d')] {
        key(&mut a, k);
        assert!(a.overlay.is_none(), "{k:?}");
    }
}

/// Your devices, in Day and in Night: not paired, what pairing is for over Pair a device, then the sync server
/// and the copy kept there; after a restore, that pairing wasn't restored. Paired: this computer and the
/// group's others with when each was seen, Reset pairing asking first, and the server they meet on.
#[test]
fn your_devices_lists_the_group_or_says_this_computer_is_alone() {
    use nori_core::settings::ThemeMode;
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = syncing_app(StoredPrefs { theme: mode, servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() }, crate::pairing::SyncShown { name: "Desk".into(), ..Default::default() });
        let s = your_devices(&mut a);
        dump(&format!("your-devices-alone-{name}"), &s);
        for words in ["Your devices", "Share profiles and control playback", "Pair a device", "[ Pair ]", "SYNC SERVER", "Use a sync server", "nori’s server", "Your own server", "End-to-end encrypted", "Keep an encrypted copy"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
        assert!(!s.contains("Unpair this device") && !s.contains("Sync server address"), "nothing of a group, nor of a server of one's own:\n{s}");
        a.sync_shown(grouped());
        let s = draw(&mut a, 100, 40);
        dump(&format!("your-devices-{name}"), &s);
        for words in ["Desk", "This computer · Connected", "Pixel 8", "Online", "iPod", "Seen 3 hours ago", "Unpair this device", "nori’s server", "Unpair to use another server", "Keep an encrypted copy", "Only your devices can read it"] {
            assert!(said(&s).contains(words), "{words}:\n{s}");
        }
    }
    let mut a = syncing_app(StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() }, crate::pairing::SyncShown { not_restored: true, ..Default::default() });
    let s = your_devices(&mut a);
    assert!(s.contains("Pairing wasn’t restored."), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Action { title, .. } if title == crate::text::pair_a_device()));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Show, .. })), "a computer in no group shows its code");
    assert_eq!(a.cmds, [Cmd::Sync(SyncCmd::Look(true)), Cmd::Sync(SyncCmd::Show)]);
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    assert!(a.cmds.ends_with(&[Cmd::Sync(SyncCmd::Cancel), Cmd::Sync(SyncCmd::Look(false))]), "closing stops the pairing and the looking");

    a.sync_shown(grouped());
    select_row(&mut a, |r| matches!(r, Row::Action { title, .. } if title == "iPod"));
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(&a.overlay, Some(Overlay::Confirm {title,cmd,..}) if title=="Unpair iPod?" && **cmd==Cmd::Sync(SyncCmd::RemoveDevice("ipod".into()))));
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    select_row(&mut a, |r| matches!(r, Row::Action { title, .. } if title == crate::text::unpair_this_device()));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::AskReset)), "asked first, with what it does");
    select_row(&mut a, |r| matches!(r, Row::Toggle { switch: Switch::KeepCopy, .. }));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::KeepCopy(false))));
    // The server is picked before any pairing: the user's own asks for its address, nori's needs none.
    a.sync_shown(crate::pairing::SyncShown::default());
    select_row(&mut a, |r| matches!(r, Row::Choice { target: Target::SyncServerPick, .. }));
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::AskServer)));
    a.overlay = Some(Overlay::sync_address(String::new()));
    chars(&mut a, "sync.example");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Server("sync.example".into()))));
    a.sync_shown(own_server(false));
    let s = draw(&mut a, 100, 40);
    dump("your-devices-own-server", &s);
    assert!(s.contains("Sync server address") && s.contains("https://sync.example"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Choice { target: Target::SyncServerPick, .. }));
    key(&mut a, KeyCode::Left);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Server(String::new()))));
    a.sync_shown(grouped());
    assert!(!draw(&mut a, 100, 40).contains("Auth key"), "nori's own server has none");

    // On a server of the user's own, its auth key: the one held, to edit.
    let held = "34567-89ABC-DEFGH-JKMNP-QRSTH";
    let own = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let mut a = syncing_app(own, crate::pairing::SyncShown { auth_key: held.into(), server: own_server(true).server, ..grouped() });
    let s = your_devices(&mut a);
    dump("your-devices-auth-key", &s);
    assert!(s.contains("Auth key") && s.contains(held) && s.contains("Your own server · https://sync.example"), "{s}");
    select_row(&mut a, |r| matches!(r, Row::Text { target: Target::AuthKey { .. }, .. }));
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Backspace);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::AuthKey { typed: held[..held.len() - 1].into(), pairing: false })));
    select_row(&mut a, |r| matches!(r, Row::Action { title, .. } if title == "iPod"));
    key(&mut a, KeyCode::Char('d'));
    assert!(draw(&mut a, 100, 40).contains("change the auth key"), "a lost device still knows this one");

    let off = StoredPrefs { sync: false, servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let mut a = syncing_app(off, crate::pairing::SyncShown::default());
    let s = your_devices(&mut a);
    assert!(!s.contains("nori’s server") && !s.contains("Keep an encrypted copy"), "no server while sync is off:\n{s}");
    select_row(&mut a, |r| matches!(r, Row::Action { title, .. } if title == crate::text::pair_a_device()));
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none(), "nothing pairs with the sync server off");
}

/// Settings › Devices leads to Your devices, saying whether this computer is paired.
#[test]
fn the_devices_section_opens_your_devices() {
    let prefs = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let line = |sync: crate::pairing::SyncShown| {
        let mut a = syncing_app(prefs.clone(), sync);
        let s = draw(&mut a, 170, 260);
        s.lines().find(|l| l.contains(crate::text::your_devices())).map(str::to_string).unwrap_or_else(|| panic!("listed:\n{s}"))
    };
    assert!(line(crate::pairing::SyncShown::default()).contains("Not paired ›"));
    assert!(line(grouped()).contains("3 devices ›"));
    assert!(line(crate::pairing::SyncShown { paired: true, ..Default::default() }).contains("1 device ›"), "after Reset pairing, a group of its own");
}

/// The plugins synced profiles need are listed with one Install for them all; one installed from a file
/// on the other device says so, and alone has nothing to install.
#[test]
fn your_devices_lists_the_plugins_profiles_need_with_one_install() {
    let prefs = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let needing = |needed: Vec<(&str, bool)>, installing: bool| {
        let mut a = syncing_app(prefs.clone(), crate::pairing::SyncShown { needed: needed.into_iter().map(|(n, f)| (n.to_string(), f)).collect(), installing, ..grouped() });
        let s = your_devices(&mut a);
        (a, s)
    };
    let (mut a, s) = needing(vec![("YouTube Music", false), ("Mine", true)], false);
    for words in ["PLUGINS YOUR PROFILES NEED", "YouTube Music", "Mine", "Installed from a file on your other device", "[ Install ]"] {
        assert!(s.contains(words), "{words}:\n{s}");
    }
    select_row(&mut a, |r| matches!(r, Row::Button { title, .. } if title == crate::text::install()));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::InstallNeeded)));
    let (_, s) = needing(vec![("YouTube Music", false)], true);
    assert!(s.contains(crate::text::installing()) && !s.contains("[ Install ]"), "not twice at once:\n{s}");
    let (_, s) = needing(vec![("Mine", true)], false);
    assert!(!s.contains("[ Install ]"), "nothing to fetch:\n{s}");
}

fn pair_open(sync: crate::pairing::SyncShown, servers: Vec<nori_core::settings::SavedServer>) -> App {
    let prefs = StoredPrefs { active_server_id: servers.first().map(|s| s.id.clone()).unwrap_or_default(), servers, ..StoredPrefs::default() };
    let mut a = syncing_app(prefs, sync);
    a.pair_open();
    a.cmds.clear();
    a
}

fn code_view() -> nori_core::sync::PairingView {
    let link = "nori://pair#v=1&s=aHR0cHM6Ly9zeW5jLmV4YW1wbGU&r=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&l=QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQA&n=RGVzaw&p=a&e=1795525500000";
    nori_core::sync::PairingView::Code { link: link.into(), short: Some("K7M-2QX-9HD".into()) }
}

/// The new device's side, in Day and in Night: its code as a QR code a camera reads, how long it works
/// and its link, copied by a key; even a computer with no profiles can switch sides. Once the other device
/// took it, the question to join, with the three words.
#[test]
fn the_pair_sheet_shows_this_computers_code() {
    use nori_core::settings::ThemeMode;
    let view = code_view();
    let nori_core::sync::PairingView::Code { link, .. } = view.clone() else { unreachable!() };
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = pair_open(crate::pairing::SyncShown { pairing: view.clone(), ..Default::default() }, Vec::new());
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        let mut t = Terminal::new(TestBackend::new(120, 60)).unwrap();
        t.draw(|f| crate::ui::draw(f, &mut a, None, moment())).unwrap();
        let buf = t.backend().buffer().clone();
        let s: String = (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect();
        LAST.with(|l| *l.borrow_mut() = Some(buf.clone()));
        dump(&format!("pair-code-{name}"), &s);
        for words in ["Pair a device", "K 7 M   2 Q X   9 H D", "Scan or type this on your other device", "y copy link"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
        assert!(s.contains(tr("Another device")), "a new install can take a code:\n{s}");
        let (w, h, px) = photographed(&buf, 4);
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| px[y * w + x]);
        let grids = image.detect_grids();
        assert_eq!(grids.len(), 1, "one code on the screen");
        assert_eq!(grids[0].decode().map(|(_, text)| text).ok(), Some(link.clone()));
    }
    let mut a = pair_open(crate::pairing::SyncShown { pairing: view.clone(), ..Default::default() }, Vec::new());
    key(&mut a, KeyCode::Char('y'));
    assert_eq!(a.cmds, [Cmd::CopyLink(link.clone())]);
    key(&mut a, KeyCode::Tab);
    assert!(matches!(a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Take, .. })), "a fresh install can take a code");
    key(&mut a, KeyCode::Tab);
    let join = nori_core::sync::PairingView::Join { name: "MacBook".into(), words: vec!["acorn".into(), "bison".into(), "cedar".into()] };
    a.sync_shown(crate::pairing::SyncShown { pairing: join, ..Default::default() });
    let s = draw(&mut a, 100, 40);
    dump("pair-join", &s);
    for words in ["Join MacBook’s devices?", "acorn bison cedar", crate::text::check_words()] {
        assert!(s.contains(words), "{words}:\n{s}");
    }
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Sync(SyncCmd::Join)]);
    a.sync_shown(crate::pairing::SyncShown { pairing: nori_core::sync::PairingView::Waiting { name: "MacBook".into(), side: nori_core::sync::PairSide::Show }, ..Default::default() });
    assert!(draw(&mut a, 100, 40).contains("Waiting for MacBook to confirm…"));
    // Its code ran out: New code makes another.
    a.sync_shown(crate::pairing::SyncShown { pairing: nori_core::sync::PairingView::Refused { reason: nori_core::sync::PairingRefused::Expired }, ..Default::default() });
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("This code expired.") && s.contains("New code"), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Sync(SyncCmd::Show)]);
    // The new device is in the group: the sheet closes and says so.
    a.sync_shown(crate::pairing::SyncShown { pairing: nori_core::sync::PairingView::Paired, paired: true, ..Default::default() });
    assert!(a.overlay.is_none());
    assert_eq!(a.note.as_ref().map(|n| n.0.as_str()), Some(crate::text::paired()));
}

/// A computer in no group may join by its owner's sync server alone: from its code, the address and then the
/// auth key are asked for, and the sheet comes back to wait; nori's own server has no key to ask for.
#[test]
fn the_pair_sheet_asks_for_the_users_own_sync_server() {
    let mut a = pair_open(crate::pairing::SyncShown { pairing: code_view(), ..Default::default() }, Vec::new());
    let s = draw(&mut a, 100, 44);
    dump("pair-own-server", &s);
    assert!(s.contains(tr("s use your own sync server")), "{s}");
    a.cmds.clear();
    key(&mut a, KeyCode::Char('s'));
    chars(&mut a, "sync.example");
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Input { title, .. }) if title == "Auth key"));
    assert!(a.cmds.is_empty(), "both at once, once both are typed: {:?}", a.cmds);
    chars(&mut a, "34567 89abc");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::OwnServer { address: "sync.example".into(), key: "34567 89abc".into() })));
    assert!(matches!(a.overlay, Some(Overlay::Pair { .. })), "back on its code");
    key(&mut a, KeyCode::Char('s'));
    key(&mut a, KeyCode::Esc);
    assert!(matches!(a.overlay, Some(Overlay::Pair { .. })), "Escape goes back to it too");
    key(&mut a, KeyCode::Char('s'));
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.starts_with(&[Cmd::Sync(SyncCmd::Server(String::new()))]) && matches!(a.overlay, Some(Overlay::Pair { .. })), "{:?}", a.cmds);
    a.sync_shown(grouped());
    key(&mut a, KeyCode::Char('s'));
    assert!(matches!(a.overlay, Some(Overlay::Pair { .. })), "a computer in a group has its server");
}

/// The device with the profiles' side: the devices waiting nearby, picked with the arrows, and a pasted
/// link under them; a link refused says why under it, and tab goes to this computer's code.
#[test]
fn the_pair_sheet_takes_a_link_or_a_device_waiting_nearby() {
    let nearby = vec![
        nori_core::sync::NearbyDevice { service: "a".into(), name: "MacBook".into(), kind: nori_core::remote::wire::DeviceKind::Desktop, link: "nori://pair#mac".into() },
        nori_core::sync::NearbyDevice { service: "b".into(), name: "Pixel 8".into(), kind: nori_core::remote::wire::DeviceKind::Phone, link: "nori://pair#pixel".into() },
    ];
    let mut a = pair_open(crate::pairing::SyncShown { nearby, ..grouped() }, vec![profile("a", "Home")]);
    assert!(matches!(a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Take, .. })), "a computer in a group takes a code");
    let s = draw(&mut a, 100, 40);
    dump("pair-take", &s);
    for words in ["Another device", "This device", "WAITING NEARBY", "› MacBook", "Pixel 8", "CODE OR LINK"] {
        assert!(s.contains(words), "{words}:\n{s}");
    }
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Take { link: "nori://pair#pixel".into(), nearby: true })));
    chars(&mut a, "nori://pair#typed");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Take { link: "nori://pair#typed".into(), nearby: false })), "a link typed goes before the list");
    a.sync_shown(crate::pairing::SyncShown { pairing: nori_core::sync::PairingView::Refused { reason: nori_core::sync::PairingRefused::Gone }, ..grouped() });
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("This code no longer works.") && s.contains("nori://pair#typed"), "the link stays to fix, under its refusal:\n{s}");
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Show)));
    assert!(matches!(a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Show, .. })));
    assert!(!draw(&mut a, 100, 40).contains("nori://pair#typed"));
    key(&mut a, KeyCode::Tab);
    assert!(draw(&mut a, 100, 40).contains("nori://pair#typed"), "returning restores the draft");
}

/// The question on the device with the profiles: who and how many sign-ins, the three words to compare,
/// the group the new device leaves, and at a first pairing the kept copy, on unless switched off.
#[test]
fn the_pair_sheet_asks_before_giving_the_sign_ins() {
    use nori_core::settings::ThemeMode;
    let confirm = nori_core::sync::PairingView::Confirm {
        confirmation: nori_core::sync::Confirmation { name: "Pixel 8".into(), profiles: 2, leaves: Some(1), words: vec!["acorn".into(), "bison".into(), "cedar".into()], asks_keep_copy: true },
    };
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = pair_open(crate::pairing::SyncShown { pairing: confirm.clone(), ..Default::default() }, vec![profile("a", "Home")]);
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        let s = draw(&mut a, 100, 40);
        dump(&format!("pair-confirm-{name}"), &s);
        for words in ["Give Pixel 8 your sign-ins for 2 profiles?", "acorn bison cedar", crate::text::check_words(), "Pixel 8 will stop syncing with its 1 other device.", "[✓] Keep an encrypted copy", "enter pair"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
    }
    let mut a = pair_open(crate::pairing::SyncShown { pairing: confirm, ..Default::default() }, vec![profile("a", "Home")]);
    key(&mut a, KeyCode::Char(' '));
    assert!(draw(&mut a, 100, 40).contains("[ ] Keep an encrypted copy"));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Confirm { keep: false })));
    a.sync_shown(crate::pairing::SyncShown { pairing: nori_core::sync::PairingView::Sent, ..grouped() });
    assert!(a.overlay.is_none(), "the key went: the group's notice says the new device came");
}

/// A pairing link pasted anywhere opens the sheet taking it.
#[test]
fn a_pairing_link_pasted_anywhere_pairs() {
    let mut a = syncing_app(StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() }, grouped());
    a.go(View::Home);
    let nori_core::sync::PairingView::Code { link, .. } = code_view() else { unreachable!() };
    a.handle(Msg::Paste(link.clone()));
    assert!(matches!(&a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Take, .. })));
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Take { link, nearby: false })));
}

#[test]
fn the_library_returns_under_the_devices_panel() {
    for (view, request) in [(View::Home, Req::Home), (View::Favorites, Req::Favorites)] {
        let mut a = app();
        a.devices.on = true;
        a.library_waits_changed(Some(LibraryWait::Owner));
        a.go(view);
        key(&mut a, KeyCode::Char('C'));
        a.cmds.clear();
        let loads = |a: &App| a.cmds.iter().filter(|c| **c == Cmd::Load(request.clone())).count();
        a.library_waits_changed(None);
        assert_eq!(loads(&a), 0, "no read under the panel");
        key(&mut a, KeyCode::Esc);
        assert_eq!(loads(&a), 1, "read {view:?} after pairing from Devices");
        key(&mut a, KeyCode::Char('C'));
        key(&mut a, KeyCode::Esc);
        assert_eq!(loads(&a), 1, "opening and closing the panel does not repeat the read");

        a.open_album("record".into(), None);
        a.library_waits_changed(Some(LibraryWait::Owner));
        a.library_waits_changed(None);
        assert_eq!(loads(&a), 1, "no read under an album");
        key(&mut a, KeyCode::Esc);
        assert_eq!(loads(&a), 2, "read the list when leaving the album");
    }
}

#[test]
fn the_library_opens_when_the_holder_returns() {
    let mut a = app();
    a.library_waits_changed(Some(LibraryWait::Owner));
    a.go(View::All);
    let s = draw(&mut a, 96, 25);
    dump("library-wait", &s);
    assert!(s.contains("These files are on another device. Open nori there."), "{s}");
    let loads = |a: &App| a.cmds.iter().filter(|c| matches!(c, Cmd::Load(Req::Library { .. }))).count();
    assert_eq!(loads(&a), 0);
    a.library_waits_changed(None);
    a.library_waits_changed(None);
    assert_eq!(loads(&a), 1);
    a.library.all = crate::app::Load::Ready(Vec::new());
    a.library_waits_changed(Some(LibraryWait::Owner));
    a.library_waits_changed(None);
    assert_eq!(loads(&a), 2, "the owner could edit a page already shown while away");
}

/// A visitor, who plays what a shared link carries, has no library: Home and Library offer adding a profile.
#[test]
fn a_visitors_library_offers_adding_a_profile() {
    for view in [View::Home, View::Albums] {
        let mut a = app();
        a.library_waits_changed(Some(LibraryWait::Profile));
        a.go(view);
        let s = draw(&mut a, 96, 25);
        assert!(s.contains("Nothing here yet") && s.contains("Add profile"), "{s}");
        assert!(a.hits.iter().any(|(_, h)| *h == Hit::Button(Button::AddProfile)));
        a.focus = Focus::Main;
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.view, View::Login, "from {view:?}");
    }
}

#[test]
fn a_guests_library_opens_when_the_host_lets_them_in() {
    let mut a = guest();
    a.library_waits_changed(Some(LibraryWait::Host));
    a.go(View::Albums);
    let s = draw(&mut a, 96, 25);
    dump("library-wait-host", &s);
    assert!(s.contains("Waiting for the host to let you in") && !s.contains("another device"), "{s}");
    let loads = |a: &App| a.cmds.iter().filter(|c| matches!(c, Cmd::Load(Req::Albums { .. }))).count();
    assert_eq!(loads(&a), 0);
    a.library_waits_changed(None);
    assert_eq!(loads(&a), 1);
}

#[test]
fn the_profiles_show_which_local_library_is_on_another_device() {
    let files = |id: &str| nori_core::settings::SavedServer { id: id.into(), name: id.into(), kind: nori_core::settings::ServerKind::Local, ..Default::default() };
    let prefs = StoredPrefs { servers: vec![files("Studio"), files("Rehearsals")], active_server_id: "Studio".into(), ..Default::default() };
    let mut a = syncing_app(prefs, grouped());
    let local = draw(&mut a, 114, 32);
    dump("profiles-both-here", &local);
    assert_eq!(local.matches("on this computer").count(), 2, "{local}");
    a.sync_shown(crate::pairing::SyncShown { libraries_elsewhere: vec!["Rehearsals".into()], ..grouped() });
    let shared = draw(&mut a, 114, 32);
    dump("profiles-elsewhere", &shared);
    assert_eq!(shared.matches("on this computer").count(), 1, "{shared}");
    assert!(shared.contains("On another device"), "{shared}");
}

/// Two profiles that may be one show both, with Merge and Keep both; Sync this profile sits under each
/// profile, and turning it off on one that syncs asks whether the other devices keep it; removing one
/// that syncs says it goes from every device.
#[test]
fn the_profiles_offer_merges_and_sync_each_one() {
    let offer = nori_core::sync::MergeOffer { a: "a".into(), b: "b".into() };
    let prefs = StoredPrefs { servers: vec![profile("a", "Home"), profile("b", "Away")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let mut a = syncing_app(prefs, crate::pairing::SyncShown { offers: vec![offer.clone()], synced: vec!["a".into()], ..grouped() });
    let s = draw(&mut a, 170, 260);
    dump("profiles-sync", &s);
    for words in ["The same account?", "Home · Away", "[ Merge ]", "[ Keep both ]", "Sync this profile"] {
        assert!(s.contains(words), "{words}:\n{s}");
    }
    select_row(&mut a, |r| matches!(r, Row::Action { action: crate::settings_view::Act::Merge(_), .. }));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Merge(offer.clone()))));
    select_row(&mut a, |r| matches!(r, Row::Button { action: crate::settings_view::Act::KeepApart(_), .. }));
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::KeepApart(offer))));

    select_row(&mut a, |r| matches!(r, Row::Toggle { switch: Switch::SyncProfile { id, .. }, .. } if id == "a"));
    key(&mut a, KeyCode::Enter);
    let Some(Overlay::Confirm { title, lines, yes, other, .. }) = &a.overlay else { panic!("asked first") };
    assert_eq!((title.as_str(), lines[0].as_str(), yes.as_str(), other.as_ref().map(|o| o.0.as_str())), ("Stop syncing Home?", "Keep it on your other devices?", "Remove there", Some("Keep there")));
    let s = draw(&mut a, 100, 40);
    assert!(s.contains("enter remove there · k keep there · esc cancel"), "{s}");
    key(&mut a, KeyCode::Char('k'));
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Profile { id: "a".into(), on: false, elsewhere: false })));
    select_row(&mut a, |r| matches!(r, Row::Toggle { switch: Switch::SyncProfile { id, .. }, .. } if id == "b"));
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none(), "one that doesn't sync asks nothing");
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::Profile { id: "b".into(), on: false, elsewhere: false })));

    for (id, note) in [("a", "It’s removed from all your devices."), ("b", "What nori keeps for it on this computer goes with it.")] {
        select_row(&mut a, |r| matches!(r, Row::Server { id: i, .. } if i == id));
        key(&mut a, KeyCode::Char('d'));
        let Some(Overlay::Confirm { lines, cmd, .. }) = &a.overlay else { panic!("asked first") };
        assert_eq!((lines[0].as_str(), cmd.as_ref()), (note, &Cmd::RemoveProfile(id.into())));
        key(&mut a, KeyCode::Esc);
    }
}

/// A saved profile's form is looked at before it is sent: an address the other devices do not have asks
/// who uses it, and either answer sends the form with it.
#[test]
fn another_address_for_a_synced_profile_asks_who_uses_it() {
    let prefs = StoredPrefs { servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() };
    let mut a = syncing_app(prefs, crate::pairing::SyncShown { synced: vec!["a".into()], ..grouped() });
    a.edit_profile("a");
    a.login.typed.url = "http://10.0.0.2:4533".into();
    a.login.focus = LoginLine::Field(nori_core::providers::FormField::Password);
    key(&mut a, KeyCode::Enter);
    let saves = |a: &App| a.cmds.iter().rev().find_map(|c| if let Cmd::SaveProfile { draft, asked } = c { Some((draft.clone(), *asked)) } else { None });
    let (draft, asked) = saves(&a).expect("the form is looked at");
    assert_eq!((draft.url.as_str(), asked), ("http://10.0.0.2:4533", false));
    for (press, own) in [(KeyCode::Enter, false), (KeyCode::Char('t'), true)] {
        a.address_asked((*draft).clone());
        let s = draw(&mut a, 100, 40);
        dump("address-asked", &s);
        for words in ["Use this address on all devices?", "Otherwise they keep their own.", "enter all devices · t this device only · esc cancel"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
        key(&mut a, press);
        assert!(a.overlay.is_none());
        let (sent, asked) = saves(&a).expect("sent with the answer");
        assert_eq!((sent.url.as_str(), sent.own_address, asked), ("http://10.0.0.2:4533", own, true));
    }
    a.address_asked(*draft);
    let before = a.cmds.len();
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none() && a.cmds.len() == before && a.view == View::Login, "back in the form");
}

/// Once after the update that made devices pair, the app opens on why, which sync server and the copy there,
/// with the keys on Pair a device. Later and Escape answer it too; the first run asks by itself.
#[test]
fn the_update_asks_to_pair() {
    use nori_core::settings::ThemeMode;
    let open = |mode| {
        let mut a = syncing_app(StoredPrefs { theme: mode, servers: vec![profile("a", "Home")], active_server_id: "a".into(), ..StoredPrefs::default() }, crate::pairing::SyncShown::default());
        a.cmds.clear();
        a.moved();
        a
    };
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = open(mode);
        let s = draw(&mut a, 90, 34);
        dump(&format!("sync-upgrade-{name}"), &s);
        for words in ["Pair your devices", "Your devices now need to be paired once", "nori’s server", "Your own server", "End-to-end encrypted", "Keep an encrypted copy", "Only your devices can read it", "› Pair a device ‹", "Later"] {
            assert!(said(&s).contains(words), "{words}:\n{s}");
        }
        assert!(!s.contains("Use a sync server") && !s.contains(crate::text::setup_start()), "{s}");
        key(&mut a, KeyCode::Enter);
        assert!(a.setup.is_none() && matches!(a.overlay, Some(Overlay::Pair { .. })));
        assert_eq!(a.cmds.first(), Some(&Cmd::Sync(SyncCmd::MovedSeen)), "it does not come back");
    }
    let mut a = open(ThemeMode::Dark);
    key(&mut a, KeyCode::Esc);
    assert!(a.setup.is_none() && a.overlay.is_none());
    assert_eq!(a.cmds, [Cmd::Sync(SyncCmd::MovedSeen)]);
    let mut a = open(ThemeMode::Dark);
    // Up from Pair a device, past the lines explaining the rows: the copy, then the server.
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::Sync(SyncCmd::KeepCopy(false))]);
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Right);
    assert_eq!(a.cmds.last(), Some(&Cmd::Sync(SyncCmd::AskServer)));
    let mut a = app();
    a.setup_start();
    a.moved();
    assert!(!a.setup.as_ref().unwrap().update, "the first run goes on");
}

/// The first run's last page, while this computer is in no group: Pair a device over Start listening, the
/// sync server's switch and address under Advanced; the look before it goes on with Continue.
#[test]
fn the_first_run_ends_offering_to_pair() {
    use nori_core::settings::ThemeMode;
    use nori_core::setup::SetupStep;
    for (mode, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = app();
        let p = StoredPrefs { theme: mode, ..a.prefs.clone() };
        a.prefs_changed(p.clone(), p);
        a.setup_start();
        key(&mut a, KeyCode::Char('s'));
        key(&mut a, KeyCode::Char('s'));
        assert!(draw(&mut a, 90, 30).contains(crate::text::setup_continue()), "the look goes on");
        let rows = a.setup_rows().iter().map(|s| s.rows.len()).sum::<usize>();
        for _ in 0..rows {
            key(&mut a, KeyCode::Down);
        }
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Pair));
        let s = draw(&mut a, 90, 30);
        dump(&format!("setup-pair-{name}"), &s);
        for words in ["Pair a device", "Use a sync server", "nori’s server", "Your own server", "End-to-end encrypted", "Keep an encrypted copy", crate::text::setup_start(), "‹ Back"] {
            assert!(s.contains(words), "{words}:\n{s}");
        }
    }
    // The pairing page, past the look.
    let at_pairing = || {
        let mut a = app();
        a.setup_start();
        key(&mut a, KeyCode::Char('s'));
        key(&mut a, KeyCode::Char('s'));
        draw(&mut a, 90, 30);
        let r = hit_rect(&a, Hit::Button(Button::SetupContinue));
        click(&mut a, r.x + 1, r.y);
        assert_eq!(a.setup.as_ref().map(|s| s.step()), Some(SetupStep::Pair));
        a
    };
    let mut a = at_pairing();
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Button(Button::WelcomePair));
    click(&mut a, r.x + 1, r.y);
    assert!(a.setup.is_none() && matches!(a.overlay, Some(Overlay::Pair { .. })), "Pair a device ends the run on the sheet");
    let mut a = at_pairing();
    let rows = a.setup_rows().iter().map(|s| s.rows.len()).sum::<usize>();
    for _ in 0..rows + 1 {
        key(&mut a, KeyCode::Down);
    }
    key(&mut a, KeyCode::Enter);
    assert!(a.setup.is_none() && a.overlay.is_none(), "Start listening ends it");
    let mut a = app();
    a.sync_shown(crate::pairing::SyncShown { paired: true, ..Default::default() });
    a.setup_start();
    assert!(!a.setup.as_ref().unwrap().steps.contains(&SetupStep::Pair), "a computer in a group has paired");
}

/// A new computer pairs from the welcome, beside restoring a backup: either brings its profiles.
#[test]
fn the_welcome_offers_pairing() {
    let dir = nori_testdir::TempDir::new("cli-welcome-pair");
    let mut a = app_with_provider(&dir);
    let s = draw(&mut a, 90, 30);
    assert!(s.contains(crate::text::restore()) && s.contains(crate::text::pair_a_device()) && s.contains("r restore · d pair · q quit"), "{s}");
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(a.overlay, Some(Overlay::Pair { role: nori_core::sync::PairSide::Show, .. })), "its code, as it has nothing to give");
    assert!(a.cmds.contains(&Cmd::Sync(SyncCmd::Show)));
    key(&mut a, KeyCode::Esc);
    draw(&mut a, 90, 30);
    let r = hit_rect(&a, Hit::Button(Button::WelcomePair));
    click(&mut a, r.x + 1, r.y);
    assert!(matches!(a.overlay, Some(Overlay::Pair { .. })), "and so does a click");
}

/// An import is reviewed on its page: matched a page at a time, a missing song given a stand-in from its
/// search, and Create playlist offered only once every song was looked for.
#[test]
fn an_import_is_reviewed_before_its_playlist_is_made() {
    use nori_core::m3u::{ImportList, ImportPick, LinkMatches};
    let mut a = app();
    a.focus = Focus::Main;
    let entry = |title: &str| nori_core::M3uEntry { duration_s: None, artist: "Band".into(), title: title.into(), path: String::new() };
    let list = ImportList { name: Some("Road trip".into()), songs: vec![entry("One"), entry("Two")] };
    a.open_import(crate::app::Load::Ready(list.clone()), None);
    let Some(Cmd::ImportMatch { serial, songs, from: 0 }) = a.cmds.pop() else { panic!("matched first: {:?}", a.cmds) };
    assert_eq!(songs, list.songs);
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("Road trip") && s.contains("Finding songs: 0 of 2") && s.contains("───") && !s.contains("Create playlist"), "{s}");

    // Matched while another page shows over it.
    a.pages.push(crate::app::Page::Album { id: "al".into(), source: None, known: None, detail: Default::default(), sel: Default::default() });
    let one = song("1", "One", 200);
    a.handle(Msg::ImportMatched(serial, 0, Ok(LinkMatches { found: vec![Some(one.clone()), None], next: None })));
    a.pages.pop();
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("1 of 2 found") && s.contains("Two · Band") && s.contains("Not found") && s.contains("Create playlist"), "{s}");

    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    let Some(Cmd::StandIns { row: 1, query, .. }) = a.cmds.pop() else { panic!("the stand-ins searched: {:?}", a.cmds) };
    assert!(query.contains("Two"), "{query}");
    let two = song("2", "Two (live)", 210);
    a.handle(Msg::StandIns(serial, 1, Ok(vec![two.clone()])));
    key(&mut a, KeyCode::Enter);
    assert!(draw(&mut a, 120, 30).contains("2 of 2 found"));

    let create = hit_rect(&a, Hit::Button(Button::CreateImport));
    click(&mut a, create.x, create.y);
    assert!(draw(&mut a, 120, 30).contains("Road trip▏"), "its name asked, the list's to start with");
    for c in " 2".chars() {
        key(&mut a, KeyCode::Char(c));
    }
    key(&mut a, KeyCode::Enter);
    let picks = vec![ImportPick::Found { song: one }, ImportPick::Found { song: two }];
    assert_eq!(a.cmds.last(), Some(&Cmd::ImportPlaylist { serial, name: "Road trip 2".into(), link: None, list, picks }));
    a.handle(Msg::ImportMade(serial, false));
    assert!(draw(&mut a, 120, 30).contains("2 of 2 found"), "not made: the songs chosen stay");
    a.handle(Msg::ImportMade(serial, true));
    assert!(a.page().is_none(), "back where the import began");
}

/// A sync says what changed; the songs it could not find open to choose songs for, and Done answers them.
#[test]
fn a_sync_says_what_changed_and_asks_about_songs_not_found() {
    use nori_core::imported::{ImportAsk, ImportUpdated};
    use nori_core::m3u::ImportPick;
    let mut a = app();
    a.focus = Focus::Main;
    let pl = nori_core::Playlist { id: "pl".into(), name: "Road trip".into(), ..Default::default() };
    let entry = nori_core::M3uEntry { duration_s: None, artist: "Band".into(), title: "Gone".into(), path: String::new() };
    let asked = vec![ImportAsk { at: 3, entry }];
    a.handle(Msg::Synced(pl.clone(), Ok(ImportUpdated::Done { added: 2, removed: 1, ask: asked.clone() })));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("2 added · 1 removed") && s.contains("Gone · Band") && s.contains("Not found") && s.contains("Done"), "{s}");
    let done = hit_rect(&a, Hit::Button(Button::CreateImport));
    click(&mut a, done.x, done.y);
    let Some(Cmd::ImportAnswer { serial, playlist, asked: answered, picks }) = a.cmds.last().cloned() else { panic!("{:?}", a.cmds) };
    assert_eq!((playlist, answered, picks), (pl, asked, vec![ImportPick::Missing]));
    a.handle(Msg::ImportMade(serial, true));
    assert!(a.page().is_none(), "back on the playlist");
}

/// After a crash the note offers its report: `B` opens it once, and does nothing more after.
#[test]
fn a_crash_is_offered_for_a_report_once() {
    let mut a = app();
    a.offer_crash("Rust panic at crates/x.rs:1:1".into());
    let screen = draw(&mut a, 120, 30);
    assert!(screen.contains("nori closed unexpectedly (B: report it)"), "{screen}");
    key(&mut a, KeyCode::Char('B'));
    key(&mut a, KeyCode::Char('B'));
    let reports: Vec<&Cmd> = a.cmds.iter().filter(|c| matches!(c, Cmd::ReportCrash(_))).collect();
    assert_eq!(reports, [&Cmd::ReportCrash("Rust panic at crates/x.rs:1:1".into())]);
}

#[test]
fn downloads_menu_keeps_library_actions_out_of_the_list() {
    use nori_core::settings_pages::LibraryDownload;
    use nori_host::session::Chore;
    let mut a = app();
    a.view = View::Downloads;
    a.focus = Focus::Main;
    let data = |mode, automatic| Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::new(crate::backend::Downloads { mode, automatic, ..Default::default() }))));
    a.handle(data(LibraryDownload::Account, false));
    let drawn = draw(&mut a, 120, 30);
    dump("downloads-empty", &drawn);
    assert!(drawn.contains("Nothing downloaded yet") && drawn.contains("⋯ More  F2"), "{drawn}");
    assert!(!drawn.contains("Download the whole library") && !drawn.contains("Library downloads"));
    let menu = hit_rect(&a, Hit::Button(Button::DownloadsMenu));
    click(&mut a, menu.x, menu.y);
    let shown = draw(&mut a, 120, 30);
    dump("downloads-more", &shown);
    assert!(shown.contains("Library downloads") && shown.contains("Storage"), "{shown}");
    key(&mut a, KeyCode::Esc);
    assert!(a.overlay.is_none());
    key(&mut a, KeyCode::F(2));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { cmd, other: Some((_, other)), .. })
        if matches!(**cmd, Cmd::Action(Chore::DownloadLibrary)) && matches!(**other, Cmd::Action(Chore::KeepLibrary))));
    for width in [60, 120] {
        let review = draw(&mut a, width, 30);
        assert!(review.contains("esc cancel") && review.contains("download new songs automatically"), "{review}");
        dump("downloads-review", &review);
    }
    key(&mut a, KeyCode::Esc);
    a.handle(data(LibraryDownload::SignIn, false));
    a.cmds.clear();
    key(&mut a, KeyCode::F(2));
    key(&mut a, KeyCode::Enter);
    assert!(a.overlay.is_none() && a.cmds.is_empty());
    assert!(draw(&mut a, 120, 30).contains("Sign in to download your library."));
    a.handle(data(LibraryDownload::SignIn, true));
    key(&mut a, KeyCode::F(2));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { cmd, .. }) if matches!(**cmd, Cmd::Action(Chore::StopKeepingLibrary))));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::Action(Chore::StopKeepingLibrary))));
}

#[test]
fn downloads_menu_opens_storage_in_settings() {
    let mut a = app();
    a.go(View::Downloads);
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::default()))));
    key(&mut a, KeyCode::F(2));
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.view, View::Settings);
    assert!(a.overlay.is_none());
    let data = crate::settings_view::Gid::Core(nori_core::settings_pages::SettingsPage::Data);
    assert_eq!(groups().nth(a.settings.group_at()).map(|g| g.id), Some(data));
    let screen = draw(&mut a, 100, 30);
    assert!(screen.contains("Download location"), "{screen}");
}

/// The queue lists its head and counts the rest; d stops a waiting song, c asks before stopping several,
/// and Retry all queues the failed ones again.
#[test]
fn downloads_stop_and_retry_from_the_queue() {
    let mut a = app();
    a.view = View::Downloads;
    a.focus = Focus::Main;
    let song = |id: &str| Song { id: id.into(), title: format!("Song {id}"), ..Default::default() };
    let d = crate::backend::Downloads { queued: vec![song("w1"), song("w2")], queued_more: 380, failed: vec![song("f1")], ..Default::default() };
    a.handle(Msg::Data(Req::Downloads, Ok(Data::Downloads(Box::new(d)))));
    let drawn = draw(&mut a, 120, 30);
    assert!(drawn.contains("Waiting (382)") && drawn.contains("380 more") && drawn.contains("Retry all"), "{drawn}");
    let row = |a: &App, f: &dyn Fn(&crate::app::DownloadRow) -> bool| a.downloads.ready().unwrap().rows().iter().position(f).unwrap();
    a.downloads_sel.at = row(&a, &|r| matches!(r, crate::app::DownloadRow::Queued(_, 0)));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(a.cmds.last(), Some(Cmd::DownloadStop(ids)) if ids == &[ItemKey { source: None, id: "w1".into() }]), "{:?}", a.cmds);
    a.downloads_sel.at = row(&a, &|r| matches!(r, crate::app::DownloadRow::RetryAll));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::DownloadRetryFailed)));
    a.cmds.clear();
    key(&mut a, KeyCode::Char('c'));
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { cmd, .. }) if matches!(**cmd, Cmd::DownloadStopAll)), "383 songs ask first");
    assert!(a.cmds.is_empty());
}

/// The share sheet sets how long its link works, whether it lets people download and whether it opens in
/// nori, which starts as the sheet was last left; the link made shows.
#[test]
fn a_share_link_is_made_as_the_sheet_sets_it() {
    use nori_core::share::{ShareKind, ShareLasts};
    let mut a = app();
    assert!(a.prefs.share_in_nori, "on until the sheet turns it off");
    let sheet =
        |in_nori| Some(Overlay::Share(Box::new(crate::app::ShareDraft::new(ShareKind::Album, None, "al1".into(), "Blue".into(), "Joni".into(), in_nori))));
    a.overlay = sheet(true);
    key(&mut a, KeyCode::Left);
    key(&mut a, KeyCode::Char(' '));
    assert!(draw(&mut a, 80, 24).contains("[x] Open in nori"));
    key(&mut a, KeyCode::Enter);
    assert!(
        matches!(a.cmds.last(), Some(Cmd::Share { kind: ShareKind::Album, id, name, lasts: ShareLasts::Month, downloads: true, in_nori: true, .. }) if id == "al1" && name == "Blue"),
        "{:?}",
        a.cmds.last()
    );
    a.handle(Msg::Shared(Some("https://app.norifm.com/share#t=a&i=al1&n=Blue".into())));
    assert!(matches!(&a.overlay, Some(Overlay::ShareLink { link }) if link == "https://app.norifm.com/share#t=a&i=al1&n=Blue"));
    a.overlay = sheet(true);
    key(&mut a, KeyCode::Char('n'));
    assert!(draw(&mut a, 80, 24).contains("[ ] Open in nori"));
    key(&mut a, KeyCode::Enter);
    assert!(matches!(a.cmds.last(), Some(Cmd::Share { in_nori: false, downloads: false, .. })), "{:?}", a.cmds.last());
}

/// A nori link pasted, or typed where links are taken, opens what it names: its album or playlist where
/// the library has it, else its public link in the browser, else it says the library has none.
#[test]
fn a_nori_link_opens_what_it_names() {
    use nori_core::share::{ShareKind, SharedAt};
    let link = "https://app.norifm.com/share#t=a&i=al1&n=Blue";
    let mut a = app();
    a.handle(Msg::Paste(link.into()));
    assert!(matches!(a.cmds.last(), Some(Cmd::OpenShared(l)) if l == link), "{:?}", a.cmds.last());
    a.cmds.clear();
    a.overlay = Some(Overlay::Join { text: "nori://share?t=p&i=p1&n=Road".into(), at: 0, error: None, busy: false });
    key(&mut a, KeyCode::Enter);
    assert!(
        a.overlay.is_none() && matches!(a.cmds.last(), Some(Cmd::OpenShared(l)) if l == "nori://share?t=p&i=p1&n=Road"),
        "the field for links takes it too"
    );

    a.handle(Msg::SharedAt(SharedAt::Here { source: Some("b".into()), kind: ShareKind::Album, id: "al1".into(), name: "Blue".into() }));
    assert!(matches!(a.page(), Some(crate::app::Page::Album { id, source: Some(s), .. }) if id == "al1" && s == "b"));
    a.handle(Msg::SharedAt(SharedAt::Here { source: None, kind: ShareKind::Playlist, id: "p1".into(), name: "Road".into() }));
    assert!(matches!(a.page(), Some(crate::app::Page::Playlist { id, .. }) if id == "p1"));

    a.cmds.clear();
    a.handle(Msg::SharedAt(SharedAt::Elsewhere { name: "Hejira".into(), public: Some("https://music.example/share/x".into()) }));
    assert!(matches!(a.cmds.last(), Some(Cmd::OpenLink(u)) if u == "https://music.example/share/x"));
    assert!(draw(&mut a, 100, 24).contains("“Hejira” isn’t in this library. Opened in the browser."));
    a.cmds.clear();
    a.handle(Msg::SharedAt(SharedAt::Elsewhere { name: "Hejira".into(), public: None }));
    assert!(a.cmds.is_empty() && draw(&mut a, 100, 24).contains("“Hejira” isn’t in this library"));
}

/// Sync progress wakes the loop only while Settings is shown in sight; leaving Settings or ending
/// the session stops polling and drops stale sync state.
#[test]
fn sync_progress_polls_only_on_settings() {
    use nori_core::providers::local::{SyncProgress, SyncUnit};
    let mut a = app();
    let p = SyncProgress { read: 42, of: Some(100), unit: SyncUnit::Files };

    // On Home, a sync update records state without arming a wake timer or marking dirty.
    a.view = View::Home;
    a.dirty = false;
    a.handle(Msg::Data(Req::Sync, Ok(Data::Sync(true, Some(p)))));
    assert!(a.settings.facts.syncing);
    assert_eq!(a.settings.facts.sync, Some(p));
    assert!(a.sync_at.is_none());
    assert!(a.next_wake(Instant::now()).is_none());
    assert!(!a.dirty);

    // Entering Settings asks for fresh sync progress; once answered, it arms the 1s poll.
    a.cmds.clear();
    a.go(View::Settings);
    assert!(a.cmds.contains(&Cmd::Load(Req::Sync)), "{:?}", a.cmds);
    a.cmds.clear();
    a.handle(Msg::Data(Req::Sync, Ok(Data::Sync(true, Some(p)))));
    let due = a.sync_at.expect("polling armed on Settings");
    assert!(a.next_wake(Instant::now()).is_some());

    // Hidden under the full player or out of focus: no wakeups and tick does not poll.
    a.full = true;
    assert!(a.next_wake(Instant::now()).is_none());
    a.tick(due + Duration::from_secs(1));
    assert!(!a.cmds.contains(&Cmd::Load(Req::Sync)));
    a.full = false;
    a.in_sight = false;
    assert!(a.next_wake(Instant::now()).is_none());
    a.in_sight = true;
    assert!(a.next_wake(Instant::now()).is_some());
    a.tick(due + Duration::from_secs(1));
    assert!(a.cmds.contains(&Cmd::Load(Req::Sync)));

    // Leaving Settings stops polling; ending the session also clears sync state.
    a.handle(Msg::Data(Req::Sync, Ok(Data::Sync(true, Some(p)))));
    assert!(a.sync_at.is_some());
    a.go(View::Home);
    assert!(a.sync_at.is_none());
    a.go(View::Settings);
    a.handle(Msg::Data(Req::Sync, Ok(Data::Sync(true, Some(p)))));
    a.session_ended();
    assert!(a.sync_at.is_none());
    assert!(!a.settings.facts.syncing);
    assert_eq!(a.settings.facts.sync, None);
}

/// The library's radio stations: a new one is asked for by its name and address, enter plays the one chosen
/// alone, its menu deletes it, and the one playing is marked and shows what it announces, live.
#[test]
fn radio_stations_are_listed_played_added_and_deleted() {
    let station = |id: &str, name: &str| nori_core::RadioStation { id: id.into(), name: name.into(), stream_url: format!("https://radio.example/{id}"), ..Default::default() };
    let mut a = app();
    a.go(View::Radio);
    assert!(a.cmds.contains(&Cmd::Load(Req::Stations)), "{:?}", a.cmds);
    a.handle(Msg::Data(Req::Stations, Ok(Data::Stations(Vec::new()))));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("New station") && s.contains("No stations yet"), "{s}");

    key(&mut a, KeyCode::Enter);
    chars(&mut a, "FIP");
    key(&mut a, KeyCode::Enter);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    assert!(a.cmds.is_empty() && a.overlay.is_some(), "no address yet: asked again");
    chars(&mut a, "radio.example/fip");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.cmds, [Cmd::StationAdd { name: "FIP".into(), url: "https://radio.example/fip".into() }]);

    a.handle(Msg::Reload(Req::Stations));
    a.handle(Msg::Data(Req::Stations, Ok(Data::Stations(vec![station("1", "FIP"), station("2", "NTS")]))));
    key(&mut a, KeyCode::Down);
    a.cmds.clear();
    key(&mut a, KeyCode::Enter);
    let played = a.cmds.iter().find_map(|c| {
        if let Cmd::Play { songs, .. } = c { Some(songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>()) } else { None }
    });
    assert_eq!(played.as_deref(), Some(&["radio:2".to_string()][..]), "the station alone: {:?}", a.cmds);

    a.heard(Some(nori_core::on_air(station("2", "NTS").song(), Some("Floating Points - Vacuum Boogie"), None)));
    let s = draw(&mut a, 120, 30);
    assert!(s.contains("▶ NTS") && s.contains("Vacuum Boogie") && s.contains("Floating Points") && s.contains("Live") && !s.contains("▶ FIP"), "{s}");
    assert!(!s.contains("好"), "no song to star: {s}");

    a.cmds.clear();
    key(&mut a, KeyCode::Char('f'));
    key(&mut a, KeyCode::Char('D'));
    assert!(a.cmds.is_empty(), "no song to star or download: {:?}", a.cmds);
    a.open_menu();
    let Some(Overlay::Menu { lines, item, .. }) = a.overlay.take() else { panic!("no menu") };
    let delete = lines.iter().find_map(|l| match l {
        crate::menu::MenuLine::Act(act @ crate::menu::MenuAct::DeleteStation(_)) => {
            Some(act.clone())
        }
        _ => None,
    });
    a.menu_act(delete.expect("its Delete"), *item);
    assert!(matches!(&a.overlay, Some(Overlay::Confirm { cmd, .. }) if **cmd == Cmd::StationDelete(station("2", "NTS"))), "deleting asks first");
}

#[test]
#[ignore = "pictures"]
fn output_pictures() {
    use nori_core::remote::wire::DeviceKind;
    use nori_core::settings::ThemeMode;
    for (theme, tone) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
        let mut a = app_over(StoredPrefs { theme, ..Default::default() });
        a.devices.on = true;
        a.devices.jam_start = Some(nori_core::remote::JamStart::Offered);
        a.set_panel(Panel::Devices);
        let shot = |a: &mut App, name| dump(&format!("terminal-{name}-{tone}"), &draw(a, 100, 26));
        shot(&mut a, "idle");
        a.devices.controlled.push(nori_plugins::ControlledDevice {
            id: "AA".into(), name: "WH-1000XM5".into(), battery: nori_plugins::Battery { single: Some(82), ..Default::default() },
            level: Some(82), noise: None, noise_modes: vec![], noise_cycle: vec![], card: card("dev.example.sony", "Sony", Vec::new()),
        });
        shot(&mut a, "headphones");
        a.devices.controlled.clear();
        a.devices.jam = Some(jam());
        shot(&mut a, "hosting");
        a.devices.jam = None;
        a.devices.jams.push(nori_core::sync::NearbyJam { service: "desk".into(), host: "Ana".into(), link: String::new() });
        shot(&mut a, "nearby");
        a.devices.jams.clear();
        a.devices.list.push(device("mac", "Studio Mac", DeviceKind::Desktop, Some("The Moon Rose")));
        for name in ["Kitchen", "Living room TV", "Office", "Bedroom", "Patio", "Hall", "Den", "Loft"] {
            a.devices.targets.push(nori_plugins::CastTarget { id: name.into(), name: name.into(), plugin: "nori.dlna".into(), look: Default::default() });
        }
        shot(&mut a, "more");
        a.devices.sel.at = a.devices.rows().iter().position(|r| matches!(r, crate::app::DeviceRow::More(4))).unwrap();
        key(&mut a, KeyCode::Enter);
        shot(&mut a, "expanded");
    }
}
