//! Window state and UI callbacks, on Slint's event loop thread. Worker results arrive as [`Msg`]s through
//! the inbox ([`session::Tx`]). The only repeating timer is the seek bar's, and only while playing.

use nori_host::desktop::{Opened, Opening, Root};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nori_core::browse::{AlbumOrder, AlbumSort, LibraryFacets, LibraryFilter, LibrarySort, SortDirection, SortedList};
use nori_core::lyrics_follow::LyricsNow;
use nori_core::menus::{PageKind, PlaylistEdit};
use nori_core::offer::Offered;
use nori_core::paged::Paged;
use nori_core::search::{SearchShown, SearchView};
use nori_core::settings::{InUseAfter, ProfileIcon, ProfilePlace, SavedServer, SignIn};
use nori_core::Song;
use nori_core::providers::flow::{WelcomeDo, WelcomeEvent, WelcomeFlow, WelcomePage, WelcomeSource};
use nori_covers::loader::{Shown, Ticket};
use nori_covers::memory::Image as Picture;
use nori_engine::{Event, State};
use nori_host::remote::Elsewhere;
use nori_look::cover::CoverColours;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};

use crate::compositor::{Compositor, Focus, Raised};
use crate::keyed::{list_key, unchoose};
use crate::keys;
use crate::session::{self, CoverKey, CoverSize, Data, Fetch, Msg, PlaylistChange, PlaylistInput, Req, Session, Tx};
use nori_core::menus::PlaylistRefusal;
use nori_core::sources::{PlaylistAt, PlaylistChanged};
use nori_core::home::HomePlace;
use nori_host::pages::{HomePart, PageAsk, PageGot, ShelfItems};
use nori_host::player::{Playback, QueueShown};
use crate::settings::{Act, SourceMark, Target};
use crate::sung::Part;
use crate::words;
use nori_core::providers::flow::{AddDo, AddEvent, AddFlow, AddPage, SignInEvent, SignInFlow, SignInShown};
use nori_core::providers::AfterAdding;

use crate::{AppWindow, ArtistLink, CaptionBar, Card, CountedTab, Credits, Detail, DownloadLine, FilterChip, FilterChoice, FilterRow, FolderCrumb, FolderNode, IdentityLine, LibraryTabs, LoginKind, LyricPiece, Motion, PageLayout, Panel, Pick, PlayerBar, PlaylistChoice, Shelf, ShelfShape, SketchArt, SketchKind, SketchPart, SongGo, SongPlace, SongRow, TopBar, View, WorkCard};

/// Cover fetch sizes, px square.
const SMALL_PX: u32 = 256;
const LARGE_PX: u32 = 800;
const HERO_PX: u32 = 1600;
/// Bytes of decoded covers kept per class.
const SMALL_BYTES: usize = 32 * 1024 * 1024;
const LARGE_BYTES: usize = 24 * 1024 * 1024;
/// Pending cover requests kept; the oldest beyond this are cancelled.
const PENDING_KEPT: usize = 1000;
/// A pending cover not looked up for this long is off screen, and its request is cancelled.
const GONE: Duration = Duration::from_millis(1500);
/// How long a row leaving the queue takes to fold away (app.slint's QueueView).
const QUEUE_FOLD_MS: u64 = 180;
/// More queue rows than this coming or going at once (a clear, a long list enqueued, another queue) replace
/// the list in one change rather than opening and folding one by one: the list takes each row added or
/// removed as a change of its own, and adding 20,000 songs or clearing them held the window for seconds.
const QUEUE_MANY: usize = 50;

/// Where a page or tab was left, for Back and Forward to return to: its scroll ([`crate::Scroll`]) and the
/// row or card of its list chosen with the keys ([`crate::KeyPick`]), with the section it is in on a page of
/// them ([`Section`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Spot {
    // Restore the player over this page, never the song or playback position.
    player: Option<Panel>,
    scroll: f32,
    chosen: Option<usize>,
    section: usize,
}

impl Spot {
    /// Where `ui` shows its page now.
    fn of(ui: &AppWindow) -> Self {
        let pick = ui.global::<crate::KeyPick>();
        let chosen = usize::try_from(pick.get_at()).ok();
        Spot {
            player: ui.get_full_player().then(|| ui.get_full_panel()),
            scroll: ui.global::<crate::Scroll>().get_at(),
            chosen,
            section: pick.get_section().max(0) as usize,
        }
    }

    fn restore_player(self, ui: &AppWindow) {
        if let Some(panel) = self.player.filter(|_| ui.get_has_song()) {
            ui.set_full_panel(panel);
            ui.set_full_player(true);
        }
    }

    /// The next page or tab `ui` shows starts here.
    fn start(self, ui: &AppWindow) {
        let scroll = ui.global::<crate::Scroll>();
        scroll.set_want(self.scroll);
        scroll.set_at(self.scroll);
        scroll.set_asked(scroll.get_asked().wrapping_add(1));
        let pick = ui.global::<crate::KeyPick>();
        pick.set_section(self.section as i32);
        pick.set_at(self.chosen.map_or(-1, |at| at as i32));
    }
}

/// A history destination includes the selection when a view hosts several pages.
#[derive(Clone, Debug, PartialEq)]
enum Where {
    View(View),
    Page(PageAsk),
    Folder(FolderKey),
    Artist { id: String, source: Option<String> },
    Search(String, Option<nori_core::search::SearchKind>),
    Downloads(Option<nori_core::library::DownloadKind>),
    Scope(PageAsk, nori_core::browse::SongsView),
    Settings(i32, String),
    Equalizer(crate::EqPanel),
    Shelf(i32),
}

impl Where {
    /// The view it shows.
    fn view(&self) -> View {
        match self {
            Where::View(view) => *view,
            Where::Page(_) | Where::Scope(..) => View::Page,
            Where::Downloads(_) => View::Downloads,
            Where::Folder(_) => View::Folders,
            Where::Artist { .. } => View::Artists,
            Where::Search(..) => View::Search,
            Where::Settings(..) => View::Settings,
            Where::Equalizer(_) => View::Equalizer,
            Where::Shelf(_) => View::Shelf,
        }
    }

    /// Whether Back and Forward return to it: the sign-in's and an import's forms are left for good.
    fn kept(&self) -> bool {
        !matches!(self.view(), View::Login | View::Import)
    }

    /// Whether going to `to` from here stays where it is: the same place, or the view shown again.
    fn holds(&self, to: &Where) -> bool {
        self == to || matches!(to, Where::View(view) if *view == self.view())
    }
}

/// How many places Back keeps; the oldest go.
const HISTORY_KEPT: usize = 200;

/// The places shown before, each with where it was left, and those Back left, for Forward: as a browser's,
/// every view, page and folder gone to is a step back.
#[derive(Default)]
struct History {
    back: Vec<(Where, Spot)>,
    ahead: Vec<(Where, Spot)>,
}

impl History {
    fn can_back(&self, view: View) -> bool {
        !self.back.is_empty() || up_from(view).is_some()
    }

    /// `to` is shown, from `from` left at `at`: Back returns there, and Forward has nothing left.
    fn moved(&mut self, from: Where, at: Spot, to: &Where) -> bool {
        // A link in Now Playing can point at the very page under the player.
        if at.player.is_none() && from.holds(to) {
            return false;
        }
        self.ahead.clear();
        if from.kept() {
            self.back.push((from, at));
            if self.back.len() > HISTORY_KEPT {
                self.back.remove(0);
            }
        }
        true
    }

    /// Back from `here`, left at `at`: the place before it and where it was left.
    fn back(&mut self, here: Where, at: Spot) -> Option<(Where, Spot)> {
        let before = self.back.pop()?;
        if here.kept() {
            self.ahead.push((here, at));
        }
        Some(before)
    }

    /// Back with nothing before (the window opened there): Forward returns to `here`.
    fn up(&mut self, here: Where, at: Spot) {
        if here.kept() {
            self.ahead.push((here, at));
        }
    }

    /// Forward from `here`, left at `at`: the place Back last left and where it was left.
    fn forward(&mut self, here: Where, at: Spot) -> Option<(Where, Spot)> {
        let after = self.ahead.pop()?;
        if here.kept() {
            self.back.push((here, at));
        }
        Some(after)
    }

    /// The tab lit while `view` is shown: a page's is the view it was opened under, as Android keeps the tab
    /// a page was opened under.
    fn lit(&self, view: View) -> View {
        if view != View::Page {
            return view;
        }
        self.back.iter().rev().map(|(place, _)| place.view()).find(|v| *v != View::Page).unwrap_or(View::Home)
    }

    /// Another profile: its places are not this one's.
    fn clear(&mut self) {
        self.back.clear();
        self.ahead.clear();
    }
}

/// Android's monotone cubic curve, in a 690 by 100 view box. Flat tangents at
/// turns keep the line inside the hourly samples, even beside a single spike.
fn listening_curve(hours: &[f32]) -> String {
    use std::fmt::Write;
    if hours.len() != 24 || !hours.iter().any(|&v| v > 0.0) {
        return String::new();
    }
    let y = |i: usize| 100.0 * (1.0 - hours[i]);
    let slope = |i: usize| {
        if i == 0 || i + 1 == hours.len() {
            return 0.0;
        }
        let (a, b) = (y(i) - y(i - 1), y(i + 1) - y(i));
        if a * b > 0.0 { 2.0 * a * b / (a + b) } else { 0.0 }
    };
    let mut path = format!("M0 {:.2}", y(0));
    for i in 1..hours.len() {
        let x = i * 30;
        write!(path, " C{} {:.2} {} {:.2} {x} {:.2}", x - 20, y(i - 1) + slope(i - 1) / 3.0, x - 10, y(i) - slope(i) / 3.0, y(i)).unwrap();
    }
    path
}

/// Shows the listening stats `page`; `server`: how the server account's plays stood when asked for.
fn show_stats(ui: &AppWindow, page: &nori_core::browse::StatsPage, server_history: Option<nori_core::browse::ServerHistory>) {
    use nori_core::browse::{ServerHistory, StatKind, StatsSource};
    let server = page.source == StatsSource::ServerAccount;
    let st = &page.stats;
    let mut covers = Vec::<SharedString>::new();
    for id in st.top_songs.iter().filter_map(|t| t.song.cover_art.as_deref()) {
        if !id.is_empty() && !covers.iter().any(|s| s == id) {
            covers.push(id.into());
            if covers.len() == 3 {
                break;
            }
        }
    }
    let mut music = Vec::new();
    let mut activity = Vec::new();
    let mut has_activity = page.busiest_hour.is_some();
    for tile in &page.tiles {
        match tile.kind {
            StatKind::Songs | StatKind::Artists | StatKind::Albums => music.push(words::stats_count(tile)),
            StatKind::Skips | StatKind::ActiveDays | StatKind::DayStreak => {
                has_activity |= tile.value > 0;
                activity.push(words::stats_count(tile));
            }
        }
    }
    ui.set_stats_summary(crate::ListeningSummary {
        plays: words::stats_plays(st.plays).into(),
        time: if server { SharedString::default() } else { words::stats_time(st.listened_ms).into() },
        music: music.join(if covers.is_empty() { "  ·  " } else { "\n" }).into(),
        covers: ModelRc::new(VecModel::from(covers)),
        activity: if has_activity { activity.join("  ·  ").into() } else { SharedString::default() },
        day: page.busiest_weekday.map(words::stats_day).unwrap_or_default().into(),
        peak_label: page.busiest_hour.map(words::stats_hour).unwrap_or_default().into(),
        peak: page.busiest_hour.unwrap_or_default() as i32,
        curve: listening_curve(&page.hours).into(),
        note: if server { words::stats_server_note(server_history) } else { "" }.into(),
        warning: server && matches!(server_history, Some(ServerHistory::Unavailable | ServerHistory::Unreached)),
    });
    let line = |title: &str, sub: String, plays: u32, art: Option<&str>| crate::RankLine {
        title: title.into(),
        sub: sub.into(),
        count: plays.to_string().into(),
        art: art.unwrap_or_default().into(),
    };
    let songs = st.top_songs.iter().map(|t| line(&t.song.title, t.song.artist.clone(), t.plays, t.song.cover_art.as_deref()));
    let artists = st.top_artists.iter().map(|t| {
        let time = if server { String::new() } else { nori_core::numbers::clock(t.listened_ms / 1000, false) };
        line(&t.name, time, t.plays, None)
    });
    let albums = st.top_albums.iter().map(|t| line(&t.name, String::new(), t.plays, t.cover_art.as_deref()));
    let genres = st.top_genres.iter().map(|t| line(&t.name, String::new(), t.plays, None));
    let tops = [
        (words::top_songs(), songs.collect::<Vec<_>>()),
        (words::top_artists(), artists.collect()),
        (words::top_albums(), albums.collect()),
        (words::top_genres(), genres.collect()),
    ];
    let tops = tops.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| crate::TopList {
        title: title.into(),
        artwork: rows.iter().any(|row| !row.art.is_empty()),
        rows: ModelRc::new(VecModel::from(rows)),
    });
    ui.set_stats_tops(ModelRc::new(VecModel::from(tops.collect::<Vec<_>>())));
    ui.set_stats_ready(true);
}

/// Fixed words as a model.
fn words_model<const N: usize>(words: [&str; N]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(words.map(SharedString::from).to_vec()))
}

/// An artist's line of counts: its albums, their songs and its own.
fn artist_caption(d: &nori_core::ArtistDetail) -> String {
    words::artist_caption(d.albums.len(), d.albums.iter().map(|a| a.song_count as usize).sum(), d.songs.len())
}

/// An artist's releases, a shelf per kind, each album under its year.
fn release_shelves(d: &nori_core::ArtistDetail) -> Vec<Shelf> {
    let card = |a: &nori_core::Album| Card { sub: if a.year > 0 { a.year.to_string().into() } else { "".into() }, sub_artist: SharedString::default(), ..album_card(a) };
    d.groups.iter().map(|g| Shelf { title: words::release_shelf(g).into(), cards: cards(g.albums.iter().filter_map(|&i| d.albums.get(i as usize)).map(card)), loaded: true, ..Default::default() }).collect()
}

/// `fresh` shelves in `shown`, a page's: as the shelves' newer answer, their cards slide to their places
/// and the new ones fade in ([`moved`]); `set` takes the page's first.
fn newer_shelves(shown: ModelRc<Shelf>, fresh: Vec<Shelf>, set: impl FnOnce(ModelRc<Shelf>)) {
    match shown.as_any().downcast_ref::<VecModel<Shelf>>().filter(|m| m.row_count() > 0) {
        Some(m) => {
            let fresh = fresh
                .into_iter()
                .map(|s| {
                    let old = m.iter().find(|o| o.title == s.title);
                    Shelf { cards: cards(moved(old.as_ref(), s.cards.iter().collect()).into_iter()), ..s }
                })
                .collect();
            put_shelves(m, fresh);
        }
        None => set(ModelRc::new(VecModel::from(fresh))),
    }
}

/// Where Back leads from `view` with nothing before it (the window opened there): up to what holds it. From
/// a page of Settings' (the equalizer, support, the licenses), Settings; from the listening stats, History;
/// from an import, Playlists; from Home, nowhere; from anything else, Home.
fn up_from(view: View) -> Option<View> {
    match view {
        View::Equalizer | View::Support | View::Licences | View::HomeRows => Some(View::Settings),
        View::Stats => Some(View::History),
        View::Import => Some(View::Playlists),
        View::Home => None,
        _ => Some(View::Home),
    }
}

fn can_swipe(ui: &AppWindow, history: &History, forward: bool) -> bool {
    if ui.get_dialog_open() || ui.get_search_preview_shown() {
        return false;
    }
    if !ui.get_pages_shown() {
        return !forward && ui.get_can_step_out();
    }
    if forward { !history.ahead.is_empty() } else { history.can_back(ui.get_view()) }
}

/// Weak handle to the app for callbacks and timers.
#[derive(Clone)]
struct AppHandle(Weak<RefCell<App>>);

impl AppHandle {
    /// Runs `f` on the app; dropped if the app is gone or already borrowed (a re-entrant callback, named
    /// by where it is wired).
    #[track_caller]
    fn with(&self, f: impl FnOnce(&mut App)) {
        let Some(app) = self.0.upgrade() else { return };
        match app.try_borrow_mut() {
            Ok(mut a) => f(&mut a),
            Err(_) => nori_core::alog::info(&format!("a callback came while the window's state was busy ({}); dropped", std::panic::Location::caller())),
        };
    }
}

/// Wires a Slint callback to an [`App`] method: `on!(ui.on_go, h, |a, v| a.go(v))`.
macro_rules! on {
    ($ui:ident.$setter:ident, $h:expr, |$a:ident $(, $arg:ident)*| $body:expr) => {{
        let h = $h.clone();
        $ui.$setter(move |$($arg),*| h.with(|$a| $body));
    }};
}

/// The kinds of item plugins add menu actions to, by `Card::kind`.
const MENU_KINDS: [nori_plugins::ItemKind; 4] = [nori_plugins::ItemKind::Album, nori_plugins::ItemKind::Artist, nori_plugins::ItemKind::Playlist, nori_plugins::ItemKind::Song];
/// A song menu line's kind (`SongGo::kind`) for plugin action 0; the next ones follow.
const PLUGIN_MENU: i32 = 100;
const PLUGIN_SCALE: i32 = 1000;

/// Library lists as loaded, before the find filter.
#[derive(Default)]
struct Lists {
    // Identifies the rows already displayed, independently of a pending sort/filter change.
    album_query: Option<(AlbumOrder, bool, LibraryFilter)>,
    albums: Vec<nori_core::Album>,
    artists: Vec<nori_core::Artist>,
    playlists: Vec<nori_core::Playlist>,
    genres: Vec<nori_core::browse::GenreTile>,
    decades: Vec<nori_core::browse::Decade>,
    favorite_albums: Vec<Card>,
    favorite_artists: Vec<Card>,
    /// Others' playlists saved to the account's library, where its source keeps such.
    favorite_playlists: Vec<Card>,
}

/// A genre's or a decade's page with lists to show (`browse::songs_views`): the Library's Albums, Artists and
/// Songs lists with `filter` (`browse::genre_scope` or `decade_scope`) locked in theirs (`browse::scoped`).
/// They are the Library's lists, read and shown by its code: what is the Library's own is kept aside
/// (`library`) while the page narrows them its own way, and put back as it is left.
struct Scope {
    page: PageAsk,
    filter: LibraryFilter,
    summary: nori_core::browse::ScopeSummary,
    library: LibraryAside,
    /// Opened before its answer ([`Scope::opening`]): its views and counts still to come.
    reading: bool,
}

impl Scope {
    /// Page `page` (a genre's or a decade's) holding `summary`, where it offers views; none without an offline
    /// index (no summary), or with neither albums nor artists: it lists its songs alone.
    fn of(page: PageAsk, summary: Option<nori_core::browse::ScopeSummary>) -> Option<Scope> {
        let summary = summary.filter(|s| !nori_core::browse::songs_views(s).is_empty())?;
        Some(Scope { reading: false, summary, ..Scope::opening(page)? })
    }

    /// Page `page` (a genre's or a decade's) as it opens with an offline index, before its answer: its head and
    /// the list such pages were left on stand where they will, its views and counts to come.
    fn opening(page: PageAsk) -> Option<Scope> {
        use nori_core::browse::{decade_scope, genre_scope};
        let filter = match &page {
            PageAsk::Genre(name) => genre_scope(name.clone()),
            PageAsk::Decade(start) => decade_scope(*start),
            _ => return None,
        };
        Some(Scope { page, filter, summary: Default::default(), library: LibraryAside::default(), reading: true })
    }

    /// Its name: the genre's, or the decade's.
    fn title(&self) -> String {
        match &self.page {
            PageAsk::Genre(name) => name.clone(),
            PageAsk::Decade(start) => words::decade(*start),
            _ => String::new(),
        }
    }

    /// The view it shows, with the list settings `prefs`: the one such pages were left on, where it offers it.
    fn view(&self, prefs: HashMap<String, String>) -> nori_core::browse::SongsView {
        nori_core::browse::songs_view_shown(nori_core::browse::songs_view_saved(prefs), &self.summary)
    }

    /// `filter` (the Filter's choice) as the list shown reads it: on a page (`scope`), with its genre or its
    /// years locked in.
    fn locked(scope: Option<&Scope>, filter: &LibraryFilter) -> LibraryFilter {
        match scope {
            Some(scope) => nori_core::browse::scoped(scope.filter.clone(), filter.clone()),
            None => filter.clone(),
        }
    }

    /// The read of the Artists list shown: the Library's, or the page's.
    fn artists(scope: Option<&Scope>) -> PageAsk {
        scope.map_or(PageAsk::Artists, |s| PageAsk::ScopeArtists(s.filter.clone()))
    }

    /// The read of what the Filter of the Albums (`albums`) or the Songs list shown offers: the Library's, or
    /// the page's, its genre aside.
    fn facets(scope: Option<&Scope>, albums: bool) -> PageAsk {
        scope.map_or(PageAsk::LibraryFacets { albums }, |s| PageAsk::ScopeFacets { albums, scope: s.filter.clone() })
    }
}

/// The same counted tabs as Search, restricted to the lists available on this page.
fn show_scope_tabs(ui: &AppWindow, summary: &nori_core::browse::ScopeSummary) {
    use nori_core::browse::{songs_views, SongsView};
    let views = songs_views(summary);
    let label = |v: &SongsView| {
        let (name, count) = match v {
            SongsView::Albums => (crate::i18n_gen::tr("Albums"), summary.albums),
            SongsView::Artists => (crate::i18n_gen::tr("Artists"), summary.artists),
            SongsView::Songs => (crate::i18n_gen::tr("Songs"), summary.songs),
        };
        CountedTab { label: name.into(), count: count.to_string().into() }
    };
    ui.set_scope_views(ModelRc::new(VecModel::from(views.iter().map(label).collect::<Vec<_>>())));
    ui.set_scope_view(views.iter().position(|v| Some(*v) == scope_view_of(ui.get_view())).map_or(-1, |at| at as i32));
}

/// The Library's lists as read and how its Filter narrows them, aside while a genre's or a decade's page
/// uses the lists ([`Scope`]).
#[derive(Default)]
struct LibraryAside {
    albums_favorites: bool,
    albums_filter: LibraryFilter,
    albums_facets: Option<LibraryFacets>,
    songs_favorites: bool,
    songs_filter: LibraryFilter,
    songs_facets: Option<LibraryFacets>,
    album_query: Option<(AlbumOrder, bool, LibraryFilter)>,
    albums: Vec<nori_core::Album>,
    artists: Vec<nori_core::Artist>,
}

/// Uniquely identifies a folder across single-server and group profiles: `(source, id)`.
type FolderKey = (Option<String>, String);

/// State of the Folders two-pane explorer: root folders, cached loaded directories, expanded
/// tree nodes, breadcrumb path from root to the selected folder, and the selected folder's songs.
#[derive(Default)]
struct FolderExplorer {
    descending: bool,
    roots: Vec<nori_core::Artist>,
    loaded: HashMap<FolderKey, nori_core::Directory>,
    expanded: HashSet<FolderKey>,
    loading: HashSet<FolderKey>,
    trail: Vec<FolderKey>,
    names: HashMap<FolderKey, String>,
    /// Whether a folder not read yet holds folders, where its listing says ([`nori_core::Artist::holds_folders`]).
    holds: HashMap<FolderKey, bool>,
    /// Folders a read ahead could not read: they keep their arrow, and are not read ahead again.
    unreadable: HashSet<FolderKey>,
    songs: Vec<Song>,
}

impl FolderExplorer {
    fn selected(&self) -> Option<&FolderKey> {
        self.trail.last()
    }

    fn name_of(&self, key: &FolderKey) -> String {
        self.names.get(key).cloned().unwrap_or_else(|| words::folder_title(&key.1))
    }

    /// Keeps folder `key` as read; whether that changed what was kept.
    fn keep(&mut self, key: FolderKey, mut d: nori_core::Directory) -> bool {
        nori_core::pages::order_folders(&mut d.folders, self.descending);
        if self.loaded.get(&key) == Some(&d) {
            return false;
        }
        self.names.insert(key.clone(), words::folder_title(&d.name));
        self.listed(&d.folders);
        self.loaded.insert(key, d);
        true
    }

    /// Keeps the names of folders as listed, and whether they hold folders where the listing says.
    fn listed(&mut self, folders: &[nori_core::Artist]) {
        for f in folders {
            let key = (f.source.clone(), f.id.clone());
            self.names.insert(key.clone(), words::folder_title(&f.name));
            if let Some(holds) = f.holds_folders() {
                self.holds.insert(key, holds);
            }
        }
    }

    /// Whether the tree shows folder `key` with an arrow: unless it is known to hold no folders.
    fn has_children(&self, key: &FolderKey) -> bool {
        match self.loaded.get(key) {
            Some(d) => !d.folders.is_empty(),
            None => self.holds.get(key).copied().unwrap_or(true),
        }
    }

    /// The chosen folder's folders as the right pane lists them, each with how many items it holds: as
    /// read, else as listed where the listing says (the device's folders), else 0 until read.
    fn children_cards(&self) -> Vec<Card> {
        let Some(d) = self.selected().and_then(|k| self.loaded.get(k)) else { return Vec::new() };
        let count = |f: &nori_core::Artist| self.loaded.get(&(f.source.clone(), f.id.clone())).map(nori_core::Directory::item_count).or(f.folder_items()).unwrap_or(0) as i32;
        d.folders.iter().map(|f| Card { count: count(f), ..folder_card(f) }).collect()
    }

    /// The folders to read ahead, in order: the chosen folder's, whose rows on the right count what each
    /// holds where their listing does not say, then the folders of open folders shown in the tree, top
    /// to bottom, that only reading them would tell whether they hold folders. Not the roots: a server
    /// that leaves out their counts lists artists there, which hold albums, and reading them all would
    /// ask the server once per artist each visit.
    fn to_read_ahead(&self) -> Vec<FolderKey> {
        let unread = |key: &FolderKey| !self.loaded.contains_key(key) && !self.unreadable.contains(key) && !self.loading.contains(key);
        let chosen = self.selected().and_then(|k| self.loaded.get(k)).map(|d| &d.folders[..]).unwrap_or_default();
        let mut out: Vec<FolderKey> = chosen.iter().filter(|f| f.folder_items().is_none()).map(|f| (f.source.clone(), f.id.clone())).filter(|k| unread(k)).collect();
        let mut taken: HashSet<FolderKey> = out.iter().cloned().collect();
        let mut seen = HashSet::new();
        let mut stack: Vec<(FolderKey, bool)> = self.roots.iter().rev().map(|r| ((r.source.clone(), r.id.clone()), true)).collect();
        while let Some((key, root)) = stack.pop() {
            if !seen.insert(key.clone()) {
                continue;
            }
            match self.loaded.get(&key) {
                Some(d) if self.expanded.contains(&key) => stack.extend(d.folders.iter().rev().map(|f| ((f.source.clone(), f.id.clone()), false))),
                Some(_) => {}
                None if !root && !self.holds.contains_key(&key) && unread(&key) && taken.insert(key.clone()) => out.push(key),
                None => {}
            }
        }
        out
    }

    /// Finds the root-to-target path through loaded directories; returns `None` if unreachable.
    fn path_to(&self, target: &FolderKey) -> Option<Vec<FolderKey>> {
        fn walk(
            loaded: &HashMap<FolderKey, nori_core::Directory>,
            key: &FolderKey,
            target: &FolderKey,
            path: &mut Vec<FolderKey>,
            seen: &mut HashSet<FolderKey>,
        ) -> bool {
            if !seen.insert(key.clone()) {
                return false;
            }
            path.push(key.clone());
            if key == target {
                return true;
            }
            if let Some(dir) = loaded.get(key) {
                for child in &dir.folders {
                    let ck = (child.source.clone(), child.id.clone());
                    if walk(loaded, &ck, target, path, seen) {
                        return true;
                    }
                }
            }
            path.pop();
            false
        }
        let mut seen = HashSet::new();
        for root in &self.roots {
            let rk = (root.source.clone(), root.id.clone());
            let mut path = Vec::new();
            if walk(&self.loaded, &rk, target, &mut path, &mut seen) {
                return Some(path);
            }
        }
        None
    }

    /// Flattens the visible directory tree for the left pane, applying `find` when `filtering` is set.
    fn tree_rows(&self, find: &nori_core::pages::Find, filtering: bool) -> Vec<FolderNode> {
        fn collect(
            me: &FolderExplorer,
            key: &FolderKey,
            depth: i32,
            find: &nori_core::pages::Find,
            filtering: bool,
            seen: &mut HashSet<FolderKey>,
            out: &mut Vec<FolderNode>,
        ) -> bool {
            if !seen.insert(key.clone()) {
                return false;
            }
            let name = me.name_of(key);
            let loaded = me.loaded.get(key);
            let has_children = me.has_children(key);
            let expanded = me.expanded.contains(key);
            let selected = me.selected() == Some(key);
            if !filtering {
                out.push(FolderNode {
                    id: key.1.as_str().into(),
                    source: card_source(&key.0),
                    name: name.into(),
                    depth,
                    expanded,
                    has_children,
                    selected,
                });
                if expanded {
                    if let Some(dir) = loaded {
                        for child in &dir.folders {
                            let ck = (child.source.clone(), child.id.clone());
                            collect(me, &ck, depth + 1, find, false, seen, out);
                        }
                    }
                }
                return true;
            }
            let self_hit = find.keeps(&[name.as_str()]);
            let mut child_rows = Vec::new();
            let mut child_hit = false;
            if let Some(dir) = loaded {
                for child in &dir.folders {
                    let ck = (child.source.clone(), child.id.clone());
                    if collect(me, &ck, depth + 1, find, true, seen, &mut child_rows) {
                        child_hit = true;
                    }
                }
            }
            if !self_hit && !child_hit {
                return false;
            }
            out.push(FolderNode {
                id: key.1.as_str().into(),
                source: card_source(&key.0),
                name: name.into(),
                depth,
                expanded: expanded || child_hit,
                has_children,
                selected,
            });
            out.extend(child_rows);
            true
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for root in &self.roots {
            let rk = (root.source.clone(), root.id.clone());
            collect(self, &rk, 0, find, filtering, &mut seen, &mut out);
        }
        out
    }

    fn crumbs(&self) -> Vec<FolderCrumb> {
        self.trail
            .iter()
            .map(|k| FolderCrumb {
                id: k.1.as_str().into(),
                source: card_source(&k.0),
                name: self.name_of(k).into(),
            })
            .collect()
    }
}

/// Decoded covers, looked up by the `art` callback while drawing. A missing cover is requested once;
/// its arrival bumps `covers-rev` so pictures look again. Least recently drawn are evicted first.
#[derive(Default)]
struct Art {
    /// The profile whose covers these are: two servers may number their covers alike.
    profile: String,
    images: HashMap<CoverKey, (Image, Instant)>,
    mosaics: HashMap<Vec<String>, Mosaic>,
    /// Page colours of large covers, by cover id.
    colours: HashMap<String, Rc<CoverColours>>,
    /// The covers waiting for a ticket (`wanted`) or for their ticket's answer (`tickets`).
    asked: HashSet<CoverKey>,
    wanted: Vec<CoverKey>,
    /// Pending cover requests, oldest first; dropping a ticket cancels the fetch.
    tickets: VecDeque<(CoverKey, Ticket)>,
    /// When a pending cover was last looked up; stale ones are off screen.
    missing: HashMap<CoverKey, Instant>,
    /// Covers drawn from a stand-in while their own picture comes.
    standing: HashSet<CoverKey>,
}

enum Mosaic {
    Ready(Image),
    Updating(Image),
}

impl Mosaic {
    fn image(&self) -> &Image {
        match self { Self::Ready(image) | Self::Updating(image) => image }
    }
}

impl Art {
    /// Keeps the covers for profile `id`, letting another profile's go.
    fn of_profile(&mut self, id: &str) {
        if self.profile != id {
            *self = Self { profile: id.to_string(), ..Self::default() };
        }
    }

    /// Requests the covers found missing with `request`, which gives no ticket when none can be fetched
    /// now: those are forgotten, to be asked again when next drawn. Requests for covers off screen since
    /// `now - GONE` are cancelled.
    fn ask(&mut self, now: Instant, mut request: impl FnMut(&CoverKey) -> Option<Ticket>) {
        let wanted = std::mem::take(&mut self.wanted);
        let (asked, missing) = (&mut self.asked, &mut self.missing);
        self.tickets.retain(|(k, _)| {
            let shown = missing.get(k).is_some_and(|t| now.duration_since(*t) < GONE);
            if !shown {
                asked.remove(k);
                missing.remove(k);
            }
            shown
        });
        // The loader serves newest first; reversed so the top left of a frame comes first.
        for k in wanted.into_iter().rev() {
            match request(&k) {
                Some(t) => self.tickets.push_back((k, t)),
                None => {
                    self.asked.remove(&k);
                }
            }
        }
        // Dropping a ticket cancels it; the cover may be requested again.
        while self.tickets.len() > PENDING_KEPT {
            let (k, _) = self.tickets.pop_front().expect("longer than the limit");
            self.asked.remove(&k);
            self.missing.remove(&k);
        }
    }

    /// Keeps `image`, the cover's own picture, for `key`.
    fn insert(&mut self, key: CoverKey, image: Image, colours: Option<Box<CoverColours>>, now: Instant) {
        self.standing.remove(&key);
        self.missing.remove(&key);
        self.tickets.retain(|(k, _)| *k != key);
        self.keep(key, image, colours, now);
    }

    /// Draws `image` for `key` while the cover's own picture is still on its way.
    fn stand_in(&mut self, key: CoverKey, image: Image, colours: Option<Box<CoverColours>>, now: Instant) {
        self.standing.insert(key.clone());
        self.keep(key, image, colours, now);
    }

    fn keep(&mut self, key: CoverKey, image: Image, colours: Option<Box<CoverColours>>, now: Instant) {
        let id = key.id.clone();
        let large = key.size != CoverSize::Card;
        if !large {
            for (covers, mosaic) in &mut self.mosaics {
                if covers.contains(&id) {
                    *mosaic = Mosaic::Updating(mosaic.image().clone());
                }
            }
        }
        self.images.insert(key.clone(), (image, now));
        if let Some(c) = colours {
            self.colours.insert(id.clone(), Rc::from(c));
        }
        let limit = if large { LARGE_BYTES } else { SMALL_BYTES };
        let class = |k: &CoverKey| (k.size != CoverSize::Card) == large;
        let bytes = |image: &Image| { let size = image.size(); size.width as usize * size.height as usize * 4 };
        let mut kept: usize = self.images.iter().filter(|(k, _)| class(k)).map(|(_, (image, _))| bytes(image)).sum();
        while kept > limit {
            let oldest = self
                .images
                .iter()
                .filter(|(k, _)| class(k))
                .min_by_key(|(_, (_, drawn))| *drawn)
                .map(|(k, _)| k.clone());
            let Some(old) = oldest else { break };
            let (image, _) = self.images.remove(&old).expect("the oldest cover");
            kept -= bytes(&image);
            self.asked.remove(&old);
            if large && !self.images.keys().any(|k| k.id == old.id && k.size != CoverSize::Card) {
                self.colours.remove(&old.id);
            }
        }
    }
}

/// app.slint's size code: 0 card, 1 large, 2 hero.
fn cover_size(size: i32) -> CoverSize {
    match size.clamp(0, 2) {
        0 => CoverSize::Card,
        1 => CoverSize::Large,
        _ => CoverSize::Hero,
    }
}

fn cover_px(size: CoverSize) -> u32 {
    match size {
        CoverSize::Card => SMALL_PX,
        CoverSize::Large => LARGE_PX,
        CoverSize::Hero => HERO_PX,
    }
}

/// The `art` callback: the cover if decoded, else an empty image and a queued request.
fn cover_image(art: &RefCell<Art>, app: &AppHandle, id: SharedString, size: i32) -> Image {
    if id.is_empty() {
        return Image::default();
    }
    let k = CoverKey { id: id.to_string(), size: cover_size(size) };
    let mut a = art.borrow_mut();
    if let Some((i, drawn)) = a.images.get_mut(&k) {
        *drawn = Instant::now();
        let i = i.clone();
        // Still on screen: its own picture stays asked for.
        if a.standing.contains(&k) {
            a.missing.insert(k, Instant::now());
        }
        return i;
    }
    a.missing.insert(k.clone(), Instant::now());
    if a.asked.insert(k.clone()) {
        if a.wanted.is_empty() {
            // Requested after this frame is drawn, not from inside it.
            let app = app.clone();
            Timer::single_shot(Duration::ZERO, move || app.with(App::ask_covers));
        }
        a.wanted.push(k);
    }
    Image::default()
}

/// Drops the mosaics no tile in `tiles` shows; those still shown stay drawn.
fn keep_shown_mosaics(art: &mut Art, tiles: &[nori_core::mixes::board::MixTile]) {
    art.mosaics.retain(|ids, _| tiles.iter().any(|t| t.covers.iter().take(4).eq(ids.iter())));
}

fn pick_image(art: &RefCell<Art>, app: &AppHandle, covers: ModelRc<SharedString>, compose: impl FnOnce(&[Image]) -> Option<Image>) -> Image {
    let ids: Vec<String> = covers.iter().take(4).map(|id| id.to_string()).collect();
    if ids.len() < 4 {
        return ids.first().map_or_else(Image::default, |id| cover_image(art, app, id.as_str().into(), 0));
    }
    {
        let mut cache = art.borrow_mut();
        if let Some(Mosaic::Ready(image)) = cache.mosaics.get(&ids) {
            let image = image.clone();
            let now = Instant::now();
            for id in &ids {
                if let Some((_, drawn)) = cache.images.get_mut(&CoverKey { id: id.clone(), size: CoverSize::Card }) {
                    *drawn = now;
                }
            }
            return image;
        }
    }
    let images: Vec<_> = ids.iter().map(|id| cover_image(art, app, id.as_str().into(), 0)).collect();
    let Some(image) = compose(&images) else {
        return art.borrow().mosaics.get(&ids).map_or_else(Image::default, |mosaic| mosaic.image().clone());
    };
    art.borrow_mut().mosaics.insert(ids, Mosaic::Ready(image.clone()));
    image
}

#[cfg(any(test, target_os = "linux", target_os = "windows"))]
pub(crate) fn mosaic(images: &[Image]) -> Option<Image> {
    use skia_safe::{AlphaType, ColorType, Data, FilterMode, ImageInfo, Paint, Rect, SamplingOptions};
    let side = SMALL_PX;
    let width = side * 2;
    let mut surface = skia_safe::surfaces::raster_n32_premul((width as i32, width as i32))?;
    let paint = Paint::default();
    for (i, image) in images.iter().enumerate() {
        let image = if let Some(image) = i_slint_renderer_skia::image_to_skia(image) {
            image
        } else {
            let pixels = image.to_rgba8()?;
            let (w, h) = (pixels.width(), pixels.height());
            let info = ImageInfo::new((w as i32, h as i32), ColorType::RGBA8888, AlphaType::Unpremul, None);
            skia_safe::images::raster_from_data(&info, Data::new_copy(pixels.as_bytes()), w as usize * 4)?
        };
        let (w, h) = (image.width() as u32, image.height() as u32);
        let crop = w.min(h) as f32;
        let source = Rect::from_xywh((w as f32 - crop) / 2.0, (h as f32 - crop) / 2.0, crop, crop);
        let target = Rect::from_xywh((i % 2) as f32 * side as f32, (i / 2) as f32 * side as f32, side as f32, side as f32);
        surface.canvas().draw_image_rect_with_sampling_options(&image, Some((&source, skia_safe::canvas::SrcRectConstraint::Strict)), target, SamplingOptions::new(FilterMode::Linear, skia_safe::MipmapMode::None), &paint);
    }
    Some(i_slint_renderer_skia::image_from_skia(surface.image_snapshot()))
}

/// The full player's blurred cover dyed to match its paper.
fn wash(c: &CoverColours, dye: &nori_look::theme::Dye) -> Image {
    let Some(w) = &c.wash else { return Image::default() };
    let side = (w.len() as f64).sqrt() as u32;
    let mut w = w.clone();
    dye.dye_wash(&mut w);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
    for (px, argb) in buf.make_mut_slice().iter_mut().zip(&w) {
        let [a, r, g, b] = argb.to_be_bytes();
        *px = Rgba8Pixel { r, g, b, a };
    }
    Image::from_rgba8(buf)
}

fn colour(argb: u32) -> Color {
    Color::from_argb_encoded(argb)
}

/// The cross-fade of the look, 340 ms as Android's chrome has it: run by a timer only while it lasts.
#[derive(Default)]
struct Fade {
    /// The look it fades from, and when it began.
    from: Option<(crate::look::Look, Instant)>,
    /// What was painted last.
    shown: Option<crate::look::Look>,
    timer: Timer,
}

const FADE: Duration = Duration::from_millis(340);
/// How long the backdrop takes to cross-fade to another song's wash.
const WASH_FADE: Duration = Duration::from_millis(800);

impl Fade {
    fn start(&mut self, from: crate::look::Look) {
        self.from = Some((from, Instant::now()));
    }

    /// The look on the way to `to` now, and whether it has arrived.
    fn at(&self, to: &crate::look::Look) -> (crate::look::Look, bool) {
        let Some((from, began)) = &self.from else { return (to.clone(), true) };
        let t = (began.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        (from.towards(to, t * t * (3.0 - 2.0 * t)), t >= 1.0)
    }
}

/// A song's moving cover, and what plays it while the sleeve shows.
struct Moving {
    song: Song,
    artwork: nori_plugins::Artwork,
    kept: crate::motion::Kept,
    playing: Option<crate::motion::Playing>,
}

/// The page shown (the page view's, or the artist beside the Artists list), and what its read brought.
enum PageShown {
    Album,
    Artist,
    /// The playlist, once read, while the profile may change it (the core's `playlist_editable`); whether
    /// it follows the link it was imported from; and, once read, the order its songs show in.
    Playlist { editable: Option<nori_core::Playlist>, imported: bool, order: Option<Box<PlaylistShown>> },
    /// The mix's id and name, once read: it can be drawn again and kept as a playlist.
    Mix(Option<(String, String)>),
    /// A genre's or a decade's songs.
    Songs,
}

/// A playlist page's songs in the order picked for them (`browse::playlist_songs_in_order`). `page_songs`
/// holds them in that order, so a tap, Play and the filter follow it, while an edit names the row the
/// playlist itself holds (`places`).
struct PlaylistShown {
    /// The playlist read, whose order is kept per playlist.
    playlist: nori_core::Playlist,
    order: nori_core::browse::PlaylistSongOrder,
    /// Each shown row's index in the playlist's own list.
    places: Vec<u32>,
    /// The orders its menu offers.
    sorts: Vec<nori_core::browse::PlaylistSongSort>,
}

/// What the queue's undo would put back.
enum Taken {
    /// A song taken out.
    Song(nori_core::ItemKey),
    /// What a clear took.
    Cleared,
}

/// Home's parts as they came: the library's rows (with any song items), the sources' own Home shelves,
/// and the order they show in (`HomeShelves::places`).
type HomeParts = (Vec<(Shelf, Vec<Song>)>, Vec<nori_core::FeedShelf>, Vec<HomePlace>);

/// What follows once a profile opening on its own thread is open.
struct OpenThen {
    profile: String,
    added: Option<AfterAdding>,
    /// The page to show instead of Home, when the profile in use opens again.
    view: Option<View>,
}

enum DownloadLocationChange {
    Checking,
    Choosing(Option<PathBuf>),
    Applying { move_existing: bool },
}

pub struct App {
    me: AppHandle,
    ui: slint::Weak<AppWindow>,
    compositor: Compositor,
    tx: Tx,
    inbox: mpsc::Receiver<Msg>,
    /// Media controls for the process; each session drives them while open.
    mpris: Option<Arc<nori_mpris::Mpris>>,
    /// The icon in the system tray, while the settings show it.
    tray: Option<nori_mpris::Tray>,
    /// Where sessions play, the command line's; None for the device the settings keep.
    play_to: Option<nori_host::desktop::Output>,
    /// The queue session over the settings, and the plugins.
    root: Arc<Root>,
    session: Option<Session>,
    art: Rc<RefCell<Art>>,
    lyric_faces: Option<crate::sung::Faces>,
    /// Id and record of the song being heard.
    heard: Option<nori_core::ItemKey>,
    song: Option<Song>,
    queue: Option<QueueShown>,
    /// Songs behind the clickable lists: the page's, the Songs view's, the search's.
    page_songs: Vec<Song>,
    /// The artist page's Show all pressed: every song listed, not the first few.
    page_songs_all: bool,
    page_fetch: Option<Fetch>,
    /// The page shown, set with `page_fetch`.
    page: Option<PageShown>,
    /// The source of the artist chosen beside the Artists list.
    chosen_artist_source: Option<String>,
    /// The Folders two-pane explorer state.
    folders: FolderExplorer,
    /// The queue another device or app left on the server, offered at the top of Home (the core's `queue_offer`).
    offer: Offered,
    /// Home's mixes, whose cards take their first cover's colors once known.
    mixes: Vec<nori_core::mixes::board::MixTile>,
    songs: Vec<Song>,
    /// The search's songs listed: beside the top result, or every one with Songs picked.
    search_songs: Vec<Song>,
    /// The search's answer shown, as the core laid it out, and its kind chips after All.
    search_found: nori_core::SearchResult,
    search_layout: nori_core::search::SearchLayout,
    search_kinds: Vec<nori_core::search::SearchKind>,
    /// The search field's preview of the answer shown, line by line as the main window lists it.
    search_preview: Vec<nori_core::search::PreviewLine>,
    /// The equalizer page's AutoEQ search and what it found, and the saved sound profiles shown.
    autoeq_query: String,
    autoeq_hits: Vec<nori_core::AutoEqEntry>,
    /// The output playing now, as the engine names it.
    output: String,
    /// The token allowed on a scrobbling service's page for the account being added, once asked for.
    scrobbler_approved: Option<String>,
    /// The songs of Home's sections, by section (none for a section of albums or playlists).
    shelf_songs: Vec<Vec<Song>>,
    /// The song card whose menu is open, by its song's id and source (list 5): found again where Home moved it.
    card_song: Option<(String, String)>,
    /// How many of this session's downloads were done when the Downloads page read what is downloaded:
    /// it reads that again only once more are.
    downloads_finished: Option<usize>,
    download_location_change: Option<DownloadLocationChange>,
    /// The songs of the Downloads page's queue lines, by the place their buttons send.
    download_keys: Vec<nori_core::ItemKey>,
    /// What the share sheet is open on: its kind, source and id.
    sharing: Option<(nori_core::share::ShareKind, Option<String>, String)>,
    downloads_stored: Option<nori_core::library::DownloadedLibrary>,
    downloads_kinds: Vec<nori_core::library::DownloadKind>,
    downloads_kind: Option<nori_core::library::DownloadKind>,
    /// The row of each of Home's sections; None for a source's own shelf.
    shelf_rows: Vec<Option<nori_core::settings::HomeRow>>,
    /// The Home row shown whole (Show all), read a page at a time.
    row_view: Option<RowView>,
    /// Home's parts as they came.
    home_parts: HomeParts,
    home_filters: Vec<nori_core::home::HomeFilter>,
    selected_home: Option<nori_core::home::HomeFilter>,
    filtered_home: Option<HomeParts>,
    profiles: Vec<nori_core::SoundProfile>,
    /// The sign-in window's process while it is open (nori-sign-in).
    sign_in_window: Option<nori_sign_in_window::SignInWindow>,
    /// The account sheet opened on a profile other than the one in use: its account and profile, until the
    /// sheet closes.
    apart: Option<(nori_host::account::Account, SavedServer)>,
    /// The code sign-in running while the account sheet shows its code, with its number; and how many
    /// have run.
    code: Option<(u32, Arc<nori_core::providers::code::CodeSignIn>)>,
    codes: u32,
    /// The reads the view shown waits for: their answers end its loading and show their failure.
    want: Vec<Req>,
    shelves: Rc<VecModel<Shelf>>,
    /// The rows of the shelves shown.
    home_rows: Vec<nori_core::settings::HomeRow>,
    /// The id of the saved profile the Edit page shows (its form, account and scrobbling); None while the
    /// form adds one.
    editing: Option<String>,
    /// The sign-in form on its kind's page, or the Edit page's.
    form: Option<crate::form::Form>,
    /// The album list's pages, its order, and whether only the favorites.
    album_pages: Paged<u32>,
    album_order: AlbumOrder,
    albums_favorites: bool,
    albums_filter: LibraryFilter,
    albums_facets: Option<LibraryFacets>,
    /// The songs list's pages, its order (a `browse::song_sorts` name, turned around or not), and whether
    /// only the favorites.
    song_pages: Paged<u32>,
    song_sort: String,
    song_reversed: bool,
    songs_favorites: bool,
    songs_filter: LibraryFilter,
    songs_facets: Option<LibraryFacets>,
    artist_sort: nori_core::browse::ArtistSort,
    artist_reversed: bool,
    playlist_sort: nori_core::browse::PlaylistSort,
    playlist_reversed: bool,
    genre_sort: nori_core::browse::GenreSort,
    genre_reversed: bool,
    /// The Library's All page as read: a shelf per section.
    library: Vec<nori_core::overview::LibraryShelf>,
    /// The All page's shuffle, drawn anew each time the page opens, so a refresh keeps it.
    library_seed: u64,
    library_sort: LibrarySort,
    library_reversed: bool,
    /// Which list the open metadata filter dialog edits (`true`: Albums, `false`: Songs), and the facet
    /// currently being chosen (None: the facet list).
    filter_for_albums: bool,
    filter_picking: Option<String>,
    filter_query: String,
    /// The history's pages: where each starts.
    history_pages: Paged<Option<nori_core::browse::HistoryAfter>>,
    /// The Library hub section last shown, reopened when clicking the Library tab.
    library_section: View,
    /// What the listening stats show: how far back, whose plays, and how the server account's plays stood
    /// once asked for (they are asked for once a page).
    stats_period: nori_core::browse::StatsPeriod,
    stats_source: nori_core::browse::StatsSource,
    stats_server: Option<nori_core::browse::ServerHistory>,
    /// The player pill and the top pill: windows of their own, laid over the blurred page.
    player: Option<PlayerBar>,
    top: Option<TopBar>,
    /// The caption buttons' window, where nori draws the title bar (Windows, Linux).
    caption: Option<CaptionBar>,
    /// Cover id whose wash is the window backdrop.
    backdrop: Option<String>,
    /// The paper that wash and the mixes' cards were dyed on.
    dyed_on: Option<crate::look::Papers>,
    /// The covers whose colors the open page and Now Playing wear.
    page_cover: Option<CoverColours>,
    now_cover: Option<CoverColours>,
    /// The cover the open page wears the colors of (`page_tint`), and a request for its colors while the
    /// page no longer draws it.
    page_tint: Option<nori_look::cover::PageTint>,
    page_tint_asked: Option<Ticket>,
    /// The places shown before and those Back left, for Back and Forward.
    history: History,
    /// The page shown (`View::Page`), as asked for.
    page_ask: Option<PageAsk>,
    /// A genre's or a decade's page shown as one of the Library's lists locked to it (`View::Albums`,
    /// `Artists` or `Songs` while this is set).
    scope: Option<Scope>,
    /// The last cards opened, newest last: a page shows what its card knew until it is read.
    known: VecDeque<Card>,
    /// The look worn (or fading in), and the cross-fade to it.
    look: Option<crate::look::Look>,
    fade: Fade,
    tick: Timer,
    /// The pace the song plays at, for the seek bar's steps.
    pace: f32,
    /// The window is off screen (minimized, covered): the seek bar, lyrics and playing bars stand still.
    hidden: bool,
    /// Motion is E-ink: the playing bars stand still.
    still: bool,
    /// The Support page's choice and the payment it gave.
    support: crate::support::Support,
    /// Lyrics are on screen (Now Playing's lyrics or the side sheet): only then are they fetched.
    lyrics_viewed: bool,
    lists: Lists,
    find: String,
    facts: crate::settings::Facts,
    /// Settings › Plugins as last read.
    plugged: crate::settings::Plugged,
    /// The plugin its install sheet shows.
    preview: Option<nori_plugins::PluginPreview>,
    /// The pipes the sheet asking for them shows, their plugin, and the package they are asked for.
    pipes_shown: Option<(String, nori_plugins::PackageId, Vec<nori_plugins::PipeGrant>)>,
    /// The page adding a profile shows and the profile on its way (the core's).
    add: AddFlow,
    /// The account sheet and the last sign-in (the core's).
    sign_in: SignInFlow,
    /// The profile in use while its plugin doesn't run here, opened once it does.
    waiting: Option<SavedServer>,
    /// The profile opening on a thread of its own, and what follows once it is open.
    opening: Option<Opening<Msg, OpenThen>>,
    /// The first run's welcome (the core's), and the sources its first page lists, by row.
    welcome: WelcomeFlow,
    welcome_sources: Vec<WelcomeSource>,
    /// The first run's questions, from the welcome's first profile until they are answered.
    setup: Option<crate::setup::Setup>,
    /// The plugins' menu actions by `Card::kind` ([`MENU_KINDS`]).
    plugin_menus: [Vec<nori_plugins::MenuEntry>; 4],
    /// The song whose details are shown, for the plugins' lines that come after.
    details_song: Option<String>,
    /// The plugin's still sleeve being fetched for the song playing.
    sleeve: Option<Ticket>,
    /// The song playing's moving cover.
    moving: Option<Moving>,
    /// Now Playing was open when last seen: its opening asks the plugins' status lines.
    full_seen: bool,
    /// The sound page the session was last told is in sight.
    sound_page: Option<nori_core::tuning::SoundPage>,
    lyrics: Option<crate::lyrics::SongLyrics>,
    lyrics_timer: Timer,
    /// The side panel's width its lyrics were last broken into rows for: it covers a thin window and follows
    /// its width.
    lyrics_side_w: f32,
    /// Active lyric line pieces in the side panel and Now Playing, and its backing vocals', updated in
    /// place each frame.
    pieces: [Rc<VecModel<LyricPiece>>; 2],
    backing_pieces: [Rc<VecModel<LyricPiece>>; 2],
    /// Queue rows, edited in place; leaving rows fold first, then the list settles to `queue_next`.
    queue_rows: Rc<VecModel<SongRow>>,
    queue_next: Option<Vec<SongRow>>,
    queue_timer: Timer,
    /// What was last taken out of the queue, while its undo is offered.
    taken: Option<Taken>,
    undo_timer: Timer,
    note: Timer,
    /// What the note's button answers, while it shows one.
    note_asks: std::cell::Cell<Option<Asked>>,
    /// Follows what the downloads are doing, each second while they do something.
    work: Timer,
    /// Follows the library's sync, each second while it runs.
    sync: Timer,
    search: Timer,
    /// The hosted jam's invite link its QR code was drawn for, and whether a jam is hosted.
    jam_link: String,
    jam_hosting: bool,
    /// The songs the playlist picker is open for (one whose menu asked, or the queue's), and the playlists
    /// offered for them.
    picking: Vec<Song>,
    picker_serial: u64,
    /// The profile whose Move to group dialog is open.
    placing: Option<String>,
    /// Two profiles in no group dropped on each other, waiting for their new group's name: the one dropped
    /// on, then the one dropped.
    grouping: Option<(String, String)>,
    /// A group's last member moving out of it, waiting for the ask sheet's yes to remove the group: the
    /// member, where it goes, and the group.
    emptying: Option<(String, ProfilePlace, Vec<String>)>,
    /// The downloads asked to be removed, waiting for the ask sheet's yes.
    removing: Vec<nori_core::ItemKey>,
    picker: Vec<nori_core::menus::PlaylistChoice>,
    playlist_editor: u64,
    picked_cover: Option<Vec<u8>>,
    /// The sleep timer's choices as offered.
    sleep_choices: Vec<nori_core::menus::SleepChoice>,
    /// Whose playback the player shows and controls, as last read.
    playback: Playback,
    /// A jam guest's controls by its role: what the player offers, and whether it paused here.
    jam_controls: Option<nori_core::remote::JamControls>,
    /// The songs this guest asked for that wait for the host.
    asked: HashSet<String>,
    /// Those the signed-in account may act as, as last read, for the account sheet.
    identities: Vec<nori_core::providers::Identity>,
    /// The import under review, and the lists of a picked file to choose one from.
    review: Option<crate::import::Review>,
    import_lists: Vec<nori_core::m3u::ImportList>,
    /// The link the import opening reads its list from; none for a file's.
    import_link: Option<String>,
    /// Counts the imports opened: an answer for one left is dropped, and its matching stops.
    import_serial: Arc<std::sync::atomic::AtomicU32>,
}

/// Wraps `f` to run on the main window while it is open.
fn to_main(ui: &AppWindow, f: impl Fn(&AppWindow) + 'static) -> impl Fn() + 'static {
    let main = ui.as_weak();
    move || {
        if let Some(m) = main.upgrade() {
            f(&m)
        }
    }
}

fn to_main_with<A>(ui: &AppWindow, f: impl Fn(&AppWindow, A) + 'static) -> impl Fn(A) + 'static {
    let main = ui.as_weak();
    move |v| {
        if let Some(m) = main.upgrade() {
            f(&m, v)
        }
    }
}

/// Where in the main window a menu asked for at `x` in the player pill opens: above the pill.
pub(crate) fn over_pill(m: &AppWindow, x: f32) -> (f32, f32) {
    let chrome = m.global::<crate::Chrome>();
    (chrome.get_player_x() + x, chrome.get_window_height() - chrome.get_bottom_room())
}

/// Every item's right press (`Go.card-menu`): a song card opens its song's menu, as a row's (list 5), any
/// other card its own.
fn card_menus(ui: &AppWindow, h: &AppHandle) {
    ui.on_trimmed(|s| s.trim().into());
    ui.on_filter_playlists(|choices, query| {
        let names = choices.iter().map(|c| c.title.to_string()).collect();
        let indices = nori_core::browse::matching_choices(names, &query);
        ModelRc::new(VecModel::from(indices.into_iter().map(|i| i as i32).collect::<Vec<_>>()))
    });
    let (main, app) = (ui.as_weak(), h.clone());
    ui.global::<crate::Go>().on_card_menu(move |card, picture, x, y| {
        let Some(m) = main.upgrade() else { return };
        if card.kind != 3 {
            app.with(|a| {
                m.set_menu_add_album((card.kind == 0 || card.kind == 7) && a.session.as_ref().is_some_and(|s| s.rules().playlists));
                m.set_menu_download(card.kind == 7 && a.session.as_ref().is_some_and(|s| s.rules().downloads));
                m.set_menu_editable(card.kind == 2 && a.editable(&card_playlist(&card)));
            });
            return m.invoke_card_menu_at(card, picture, x, y);
        }
        let mut found = false;
        app.with(|a| {
            let at = a.shelf_song_at(&card.id, &card.source);
            found = at.is_some();
            a.card_song = found.then(|| (card.id.to_string(), card.source.to_string()));
        });
        if found {
            m.invoke_row_menu_at(5, 0, SharedString::default(), card.title, card.sub, card.art, card.source, x, y);
        }
    });
}

/// The player pill's window; its buttons forward to the main window.
fn player(ui: &AppWindow, art: impl Fn(SharedString, i32) -> Image + 'static) -> Option<PlayerBar> {
    let bar = PlayerBar::new().map_err(|e| nori_core::alog::info(&format!("no player window: {e}"))).ok()?;
    bar.global::<Motion>().set_move(ui.global::<Motion>().get_move());
    words::bind(bar.global::<crate::L10n>());
    bar.on_art(move |id, size, _rev| art(id, size));
    bar.on_toggle(to_main(ui, |m| m.invoke_toggle()));
    bar.on_star(to_main(ui, |m| m.invoke_star()));
    bar.on_noise_next(to_main(ui, |m| m.invoke_noise_next()));
    bar.on_next(to_main(ui, |m| m.invoke_next()));
    bar.on_previous(to_main(ui, |m| m.invoke_previous()));
    bar.on_toggle_shuffle(to_main(ui, |m| m.invoke_toggle_shuffle()));
    bar.on_cycle_repeat(to_main(ui, |m| m.invoke_cycle_repeat()));
    bar.on_open_full(to_main(ui, |m| {
        if m.get_has_song() {
            m.set_full_player(true);
            m.invoke_player_changed();
        }
    }));
    bar.on_wheel_seek(to_main_with(ui, |m, n| m.invoke_wheel_seek(n)));
    bar.on_wheel_volume(to_main_with(ui, |m, n| m.invoke_wheel_volume(n)));
    bar.on_seek(to_main_with(ui, |m, v| m.invoke_seek(v)));
    bar.on_set_volume(to_main_with(ui, |m, v| m.invoke_set_volume(v)));
    bar.on_song_menu(to_main_with(ui, |m, x| {
        let (x, y) = over_pill(m, x);
        m.invoke_song_menu_at(x, y);
    }));
    let go = bar.global::<crate::Go>();
    let to_artist = to_main_with(ui, |m, (id, source)| m.global::<crate::Go>().invoke_artist(id, source));
    go.on_artist(move |id, source| to_artist((id, source)));
    let to_album = to_main_with(ui, |m, (id, source)| m.global::<crate::Go>().invoke_album(id, source));
    go.on_album(move |id, source| to_album((id, source)));
    let main = ui.as_weak();
    go.on_card_menu(move |card, picture, x, _| {
        if let Some(m) = main.upgrade() {
            let (x, y) = over_pill(&m, x);
            m.global::<crate::Go>().invoke_card_menu(card, picture, x, y);
        }
    });
    bar.on_set_inspector(to_main_with(ui, |m, i| {
        m.set_inspector(i);
        m.invoke_player_changed();
    }));
    Some(bar)
}

/// The Library hub's sections and places a profile offers (`rules`).
fn library_tabs(rules: &nori_core::browse::ProfileRules) -> LibraryTabs {
    use nori_core::settings::LibrarySection::*;
    let shown = nori_core::browse::library_sections_shown(rules.sections.clone());
    let has = |s| shown.contains(&s);
    let place = |s| rules.sections.contains(&s);
    LibraryTabs {
        all: has(All),
        albums: has(Albums),
        artists: has(Artists),
        songs: has(Songs),
        playlists: has(Playlists),
        genres: has(Genres),
        decades: has(Decades),
        folders: has(Folders),
        favorites: has(Favourites),
        downloads: place(Downloads),
        history: place(History),
    }
}

/// Which of a genre's or a decade's views the Library's `view` is.
fn scope_view_of(view: View) -> Option<nori_core::browse::SongsView> {
    use nori_core::browse::SongsView;
    match view {
        View::Albums => Some(SongsView::Albums),
        View::Artists => Some(SongsView::Artists),
        View::Songs => Some(SongsView::Songs),
        _ => None,
    }
}

fn is_library_section(view: View) -> bool {
    matches!(view, View::All | View::Albums | View::Artists | View::Songs | View::Playlists | View::Genres | View::Decades | View::Folders)
}

fn library_section_offered(tabs: &LibraryTabs, view: View) -> bool {
    match view {
        View::All => tabs.all,
        View::Albums => tabs.albums,
        View::Artists => tabs.artists,
        View::Songs => tabs.songs,
        View::Playlists => tabs.playlists,
        View::Genres => tabs.genres,
        View::Decades => tabs.decades,
        View::Folders => tabs.folders,
        View::Downloads => tabs.downloads,
        View::History => tabs.history,
        _ => false,
    }
}

/// Whether the profile offers `view` for a shortcut to go to: Home, Search and Settings always.
fn go_offered(tabs: &LibraryTabs, view: View) -> bool {
    match view {
        View::Favorites => tabs.favorites,
        v if is_library_section(v) => library_section_offered(tabs, v),
        _ => true,
    }
}

/// The section of [`keys::GO`] `[` (`on` false) or `]` leads to from `view`, past those the profile lacks; none
/// past the ends or from elsewhere, as the terminal's `[` and `]` step.
fn go_step(tabs: &LibraryTabs, view: View, on: bool) -> Option<View> {
    let at = keys::GO.iter().position(|&v| v == view)?;
    let offered = |v: &View| go_offered(tabs, *v);
    if on { keys::GO[at + 1..].iter().copied().find(offered) } else { keys::GO[..at].iter().rev().copied().find(offered) }
}

/// A page's own row of chips, which `[` and `]` step through before the sections: how many it has, the one
/// chosen, and how one is chosen, as a click on it. Search's kinds, the downloads' kinds, the stats' periods
/// and Settings' categories, as the terminal's `[` and `]` step its.
struct ChipRow {
    len: usize,
    at: usize,
    pick: fn(&AppWindow, i32),
}

impl ChipRow {
    fn of(m: &AppWindow) -> Option<ChipRow> {
        let row = |len: usize, at: i32, pick| (len > 1).then(|| ChipRow { len, at: at.clamp(0, len as i32 - 1) as usize, pick });
        match m.get_view() {
            // A genre's or a decade's page's views, as the Library's sections step.
            View::Albums | View::Artists | View::Songs if m.get_scope_views().row_count() > 0 => row(m.get_scope_views().row_count(), m.get_scope_view(), |m, i| m.invoke_scope_view_picked(i)),
            View::Home => row(m.get_home_filters().row_count(), m.get_home_filter(), |m, i| m.invoke_home_filter_picked(i)),
            View::Search => row(m.get_search_chips().row_count(), m.get_search_chip(), |m, i| m.invoke_search_chip_picked(i)),
            View::Downloads => row(m.get_downloads_chips().row_count(), m.get_downloads_chip(), |m, i| m.invoke_downloads_chip_picked(i)),
            View::Stats => row(m.get_stats_periods().row_count(), m.get_stats_period(), |m, i| m.invoke_stats_period_chosen(i)),
            // Support stands in Settings' rail.
            View::Settings | View::Support => row(m.get_settings_tabs().row_count(), m.get_settings_tab(), |m, i| m.invoke_settings_tab_chosen(i)),
            _ => None,
        }
    }

    /// The chip before (`on` false) or after the one chosen; none past the ends.
    fn step(&self, on: bool) -> Option<usize> {
        if on { (self.at + 1 < self.len).then_some(self.at + 1) } else { self.at.checked_sub(1) }
    }
}

fn first_library_section(tabs: &LibraryTabs) -> View {
    [View::All, View::Albums, View::Artists, View::Songs, View::Playlists, View::Genres, View::Decades, View::Folders, View::Downloads, View::History]
        .into_iter()
        .find(|&v| library_section_offered(tabs, v))
        .unwrap_or(View::Albums)
}

/// The caption buttons' window on Windows and Linux; macOS keeps its traffic lights.
fn caption(compositor: &Compositor) -> Option<CaptionBar> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let bar = CaptionBar::new().map_err(|e| nori_core::alog::info(&format!("no caption buttons: {e}"))).ok()?;
    words::bind(bar.global::<crate::L10n>());
    let c = compositor.clone();
    bar.on_minimize_window(move || c.minimize_window());
    let c = compositor.clone();
    bar.on_zoom_window(move || c.zoom_window());
    let c = compositor.clone();
    bar.on_close_window(move || c.close_window());
    let weak = bar.as_weak();
    compositor.on_maximized(move |maximized| {
        if let Some(bar) = weak.upgrade() { bar.set_window_maximized(maximized); }
    });
    Some(bar)
}

fn top(ui: &AppWindow) -> Option<TopBar> {
    let bar = TopBar::new().map_err(|e| nori_core::alog::info(&format!("no top pill: {e}"))).ok()?;
    words::bind(bar.global::<crate::L10n>());
    bar.on_go(to_main_with(ui, |m, v| m.invoke_go(v)));
    bar.on_open_library(to_main(ui, |m| m.invoke_open_library()));
    bar.on_back(to_main(ui, |m| m.invoke_back_step()));
    bar.on_open_profiles(to_main(ui, |m| m.invoke_show_profiles()));
    bar.on_search_edited(to_main_with(ui, |m, text| m.invoke_search_edited(text)));
    bar.on_search_step(to_main_with(ui, |m, by| m.invoke_search_step(by)));
    bar.on_search_accepted(to_main(ui, |m| m.invoke_search_accepted()));
    bar.on_search_escaped(to_main(ui, |m| m.invoke_search_escaped()));
    bar.on_search_chip_step(to_main_with(ui, |m, by| m.invoke_search_chip_step(by)));
    bar.on_drag_window(to_main(ui, |m| m.invoke_drag_window()));
    bar.on_zoom_window(to_main(ui, |m| m.invoke_zoom_window()));
    let (pill, main) = (bar.as_weak(), ui.as_weak());
    bar.on_search_placed(move || {
        let (Some(bar), Some(ui)) = (pill.upgrade(), main.upgrade()) else { return };
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_search_end(bar.get_search_end());
        chrome.set_search_w(bar.get_search_width());
    });
    Some(bar)
}

/// The album list once its page from `offset` came (`page`), and the page to ask for next: while pages
/// come full and new, each once (`pages`).
/// A Home row shown whole: its section on Home, what has come of it (as cards, and its songs where it holds
/// songs) and its pages (`browse::home_row_page`), the first the shelf's own.
struct RowView {
    at: usize,
    row: nori_core::settings::HomeRow,
    cards: Vec<Card>,
    songs: Vec<Song>,
    pages: Paged<u32>,
}

/// The next offset to request and whether the visible list changed.
fn albums_paged(list: &mut Vec<nori_core::Album>, pages: &mut Paged<u32>, sort: AlbumSort, favorites: bool, offset: u32, page: &[nori_core::Album]) -> (Option<u32>, bool) {
    let kept = &list[..list.len().min(offset as usize)];
    // A server that ignores the offset would bring the same page without end.
    let repeats = nori_core::browse::album_page_repeats(kept, page);
    let next = nori_core::browse::next_album_page(sort, favorites, offset, nori_host::pages::ALBUM_PAGE, page.len() as u32).filter(|_| !repeats);
    if !pages.answered(&offset, next) {
        return (None, false);
    }
    // While refreshing an unchanged prefix, keep later pages and their
    // scroll range in place. A shorter final answer must still trim the tail.
    let start = offset as usize;
    let end = start + page.len();
    let unchanged = !repeats && (next.is_some() || end == list.len()) && list.get(start..end) == Some(page);
    if !unchanged {
        list.truncate(start);
        if !repeats {
            list.extend_from_slice(page);
        }
    }
    (pages.ask(), !unchanged)
}

fn filter_chips(f: &LibraryFilter, favorites: bool) -> ModelRc<FilterChip> {
    let mut out = Vec::new();
    if favorites {
        out.push(FilterChip { field: "favorites".into(), label: words::favorites_only().into() });
    }
    if let Some(g) = &f.genre {
        out.push(FilterChip { field: "genre".into(), label: g.as_str().into() });
    }
    if f.year_from > 0 {
        let label = if f.year_to > f.year_from { format!("{}–{}", f.year_from, f.year_to) } else { f.year_from.to_string() };
        out.push(FilterChip { field: "year".into(), label: label.into() });
    }
    if let Some(g) = &f.grouping {
        out.push(FilterChip { field: "grouping".into(), label: g.as_str().into() });
    }
    if let Some(m) = &f.mood {
        out.push(FilterChip { field: "mood".into(), label: m.as_str().into() });
    }
    if let Some(r) = &f.release_type {
        out.push(FilterChip { field: "release_type".into(), label: r.as_str().into() });
    }
    if let Some(c) = f.compilation {
        out.push(FilterChip { field: "compilation".into(), label: words::compilations(c).into() });
    }
    ModelRc::new(VecModel::from(out))
}

/// The library's Home shelves of `rows`, empty until read.
fn home_shelves(rows: &[nori_core::settings::HomeRow]) -> Vec<Shelf> {
    let shapes = nori_core::browse::home_shapes(rows.to_vec());
    rows.iter().zip(shapes).map(|(&r, shape)| Shelf { title: words::home_row(r).into(), cards: ModelRc::default(), loaded: false, shape: shelf_shape(shape) }).collect()
}

/// Home's sections as shown: each shelf, its songs (a song card plays the shelf's songs from it), and
/// its row (None for a source's own shelf).
struct HomeShown {
    shelves: Vec<Shelf>,
    songs: Vec<Vec<Song>>,
    rows: Vec<Option<nori_core::settings::HomeRow>>,
}

/// Home's sections in the order woven (`HomeShelves::places`) from `parts`, whose rows are `rows`: a
/// row's shelf, or a source's own Home shelf as it lists it, its songs first, then its albums, playlists
/// and artists. An empty shelf of a source's own is left out. `shown(at)` is the section shown at `at`
/// now, whose cards stay in place.
fn home_shown(parts: &HomeParts, rows: &[nori_core::settings::HomeRow], shown: impl Fn(usize) -> Option<Shelf>) -> HomeShown {
    let (row_shelves, feed, places) = parts;
    let mut out = HomeShown { shelves: Vec::new(), songs: Vec::new(), rows: Vec::new() };
    for place in places {
        match *place {
            HomePlace::Row { at } => {
                let (Some((shelf, songs)), Some(&row)) = (row_shelves.get(at as usize), rows.get(at as usize)) else { continue };
                out.shelves.push(shelf.clone());
                out.songs.push(songs.clone());
                out.rows.push(Some(row));
            }
            HomePlace::Feed { at } => {
                let Some(f) = feed.get(at as usize).filter(|f| !(f.songs.is_empty() && f.albums.is_empty() && f.playlists.is_empty() && f.artists.is_empty())) else { continue };
                // Its songs as rows, the rest under them as cards.
                for (title, songs, fresh) in feed_sections(vec![f.clone()]) {
                    let shape = if songs.is_empty() { ShelfShape::Cards } else { ShelfShape::Songs };
                    let old = shown(out.shelves.len()).filter(|o| o.title == title.as_str());
                    out.shelves.push(Shelf { title: title.into(), cards: cards(moved(old.as_ref(), fresh).into_iter()), loaded: true, shape });
                    out.songs.push(songs);
                    out.rows.push(None);
                }
            }
        }
    }
    out
}

/// What the view `req` fills stands in place of it while it reads (the core's `sketch`): the parts of its
/// page, its head known (a page shows what the card that opened it knew).
fn sketch(req: &Req) -> Vec<SketchPart> {
    use nori_core::sketch::Reading;
    sketch_of(match req {
        Req::Home(_) | Req::FilteredHome(_) | Req::Page(PageAsk::Albums { offset: 0, order: AlbumOrder { sort: AlbumSort::ArtistRows, .. }, .. }) => Some(Reading::Home),
        Req::Page(PageAsk::History(None) | PageAsk::Downloads) => Some(Reading::Songs),
        Req::Page(PageAsk::Decades | PageAsk::Stats { .. }) => Some(Reading::Genres),
        Req::Page(PageAsk::ScopeArtists(_)) => Some(Reading::Artists),
        Req::Page(ask) => ask.reading(),
    })
}

/// What stands in for what `reading` reads (the core's `sketch`), as app.slint draws it.
fn sketch_of(reading: Option<nori_core::sketch::Reading>) -> Vec<SketchPart> {
    use nori_core::sketch::{Art, Sketch};
    let art = |a| match a {
        Art::Square => SketchArt::Square,
        Art::Round => SketchArt::Round,
        Art::Number => SketchArt::Number,
        Art::Bare => SketchArt::Bare,
    };
    let part = |s| match s {
        Sketch::Head { art: a } => SketchPart { kind: SketchKind::Head, art: art(a) },
        Sketch::Shelf { art: a } => SketchPart { kind: SketchKind::Shelf, art: art(a) },
        Sketch::Grid { art: a } => SketchPart { kind: SketchKind::Grid, art: art(a) },
        Sketch::Rows { art: a } => SketchPart { kind: SketchKind::Rows, art: art(a) },
    };
    reading.map(|r| nori_core::sketch::sketch(r, true).into_iter().map(part).collect()).unwrap_or_default()
}

/// A Home shelf's shape (`browse::home_shapes`) as app.slint draws it.
fn shelf_shape(shape: nori_core::browse::HomeShape) -> ShelfShape {
    use nori_core::browse::HomeShape;
    match shape {
        HomeShape::Cards => ShelfShape::Cards,
        HomeShape::Tiles => ShelfShape::Tiles,
        HomeShape::Songs => ShelfShape::Songs,
    }
}

/// A source's feed as Home's sections, as Android splits it: each shelf's songs, then the rest of it
/// (albums, playlists, artists) under the same title; a part with nothing in it is none. Each section's
/// title, songs and cards (a section of songs, the songs').
fn feed_sections(feed: Vec<nori_core::FeedShelf>) -> Vec<(String, Vec<Song>, Vec<Card>)> {
    feed.into_iter()
        .flat_map(|f| {
            let song_cards = f.songs.iter().map(song_card).collect();
            let rest: Vec<Card> = f.albums.iter().map(album_card).chain(f.playlists.iter().map(playlist_card)).chain(f.artists.iter().map(artist_card)).collect();
            let songs = (!f.songs.is_empty()).then(|| (f.title.clone(), f.songs, song_cards));
            let rest = (!rest.is_empty()).then(|| (f.title, Vec::new(), rest));
            songs.into_iter().chain(rest)
        })
        .collect()
}

/// The core's times and curves (`stage`) for the window's placeholders and its motion.
fn wear_stage(ui: &AppWindow) {
    let stage = nori_core::stage::stage();
    let sketch = ui.global::<crate::Sketch>();
    sketch.set_after(stage.quick_load_ms);
    sketch.set_pass(stage.sheen_ms.into());
    sketch.set_ease(stage.fade_ms.into());
    ui.set_search_sketch(ModelRc::new(VecModel::from(sketch_of(Some(nori_core::sketch::Reading::Search)))));
    let motion = ui.global::<Motion>();
    motion.set_move(stage.move_ms.into());
    motion.set_fade_in(stage.fade_ms.into());
    motion.set_page(stage.page_ms.into());
    motion.set_page_shift(stage.page_shift);
}

/// Hands each later launch's ask to `show`, and the server it names to `app`, which opens it as a first
/// launch naming it would.
pub fn serve_launches(app: &Rc<RefCell<App>>, held: &nori_host::desktop::instance::Held, show: impl Fn(nori_host::desktop::instance::Ask) + Send + 'static) {
    let tx = app.borrow().tx.clone();
    held.serve(move |mut ask| {
        if let Some(given) = ask.take_server() {
            tx.send(Msg::ServerGiven(given));
        }
        show(ask);
    });
}

impl nori_mpris::Window for crate::compositor::Remote {
    fn show(&self, activation: Option<String>) {
        crate::compositor::Remote::show(self, activation);
    }
    fn toggle(&self, activation: Option<String>) {
        crate::compositor::Remote::toggle(self, activation);
    }
    fn quit(&self) {
        let _ = slint::quit_event_loop();
    }
}

/// Builds the app state and wires the window. Keep the returned app alive while the window runs.
/// Starts the app in `ui`; `crashed` is what the run before left of its crash, when this run was started
/// again after it, offered for a report. `output`: where sessions play, the command line's; None for the
/// device the settings keep.
pub fn start(ui: &AppWindow, root: Arc<Root>, compositor: Compositor, crashed: Option<String>, output: Option<nori_host::desktop::Output>) -> Rc<RefCell<App>> {
    let shelves = Rc::new(VecModel::from(Vec::new()));
    ui.set_shelves(ModelRc::from(shelves.clone()));
    words::bind(ui.global::<crate::L10n>());
    ui.set_greeting(crate::words::listen_now().into());
    ui.set_show_all_text(crate::words::show_all().into());
    ui.set_mixing_label(crate::words::mixing().into());
    ui.set_first_run_words(words::first_run());
    ui.set_open_in_browser_text(crate::i18n_gen::tr("Open in browser").into());
    ui.set_copy_link_text(crate::i18n_gen::tr("Copy link").into());
    ui.set_paste_guide(nori_core::providers::paste_guide().into());
    wear_stage(ui);
    let (tx, inbox) = Tx::new(ui.as_weak());
    let art = Rc::new(RefCell::new(Art::default()));
    let app = Rc::new_cyclic(|me: &Weak<RefCell<App>>| {
        let me = AppHandle(me.clone());
        let art_cb = |art: &Rc<RefCell<Art>>| {
            let (art, me) = (art.clone(), me.clone());
            move |id, size| cover_image(&art, &me, id, size)
        };
        let main_art = art_cb(&art);
        ui.on_art(move |id, size, _rev| main_art(id, size));
        let (pick_art, pick_app) = (art.clone(), me.clone());
        let pick_compositor = compositor.clone();
        ui.on_pick_art(move |covers, _rev| pick_image(&pick_art, &pick_app, covers, |images| pick_compositor.mosaic(images)));
        let mpris = nori_mpris::Mpris::for_app(crate::APP_ID, Arc::new(compositor.remote())).ok().map(Arc::new);
        #[cfg(target_os = "windows")]
        if let Some(m) = mpris.clone() {
            compositor.on_window(move |hwnd| m.attach(hwnd));
        }
        let plugged = crate::settings::Plugged { data: root.data().to_path_buf(), ..Default::default() };
        RefCell::new(App {
            ui: ui.as_weak(),
            top: top(ui),
            player: player(ui, art_cb(&art)),
            caption: caption(&compositor),
            me,
            compositor,
            tx,
            inbox,
            mpris,
            tray: None,
            play_to: output,
            root,
            session: None,
            art,
            lyric_faces: crate::sung::Faces::inter(),
            heard: None,
            song: None,
            queue: None,
            page_songs: Vec::new(),
            page_songs_all: false,
            page_fetch: None,
            page: None,
            chosen_artist_source: None,
            folders: FolderExplorer::default(),
            offer: Offered::default(),
            mixes: Vec::new(),
            songs: Vec::new(),
            search_songs: Vec::new(),
            search_found: Default::default(),
            search_layout: Default::default(),
            search_kinds: Vec::new(),
            search_preview: Vec::new(),
            autoeq_query: String::new(),
            autoeq_hits: Vec::new(),
            output: String::new(),
            scrobbler_approved: None,
            shelf_songs: Vec::new(),
            card_song: None,
            downloads_finished: None,
            download_location_change: None,
            download_keys: Vec::new(),
            sharing: None,
            downloads_stored: None,
            downloads_kinds: Vec::new(),
            downloads_kind: None,
            shelf_rows: Vec::new(),
            row_view: None,
            home_parts: Default::default(),
            home_filters: Vec::new(),
            selected_home: None,
            filtered_home: None,
            profiles: Vec::new(),
            sign_in_window: None,
            apart: None,
            code: None,
            codes: 0,
            want: Vec::new(),
            shelves,
            home_rows: Vec::new(),
            editing: None,
            form: None,
            album_pages: Paged::new(0),
            song_pages: Paged::new(0),
            song_sort: String::new(),
            song_reversed: false,
            songs_favorites: false,
            songs_filter: LibraryFilter::default(),
            songs_facets: None,
            artist_sort: nori_core::browse::ArtistSort::ByName,
            artist_reversed: false,
            playlist_sort: nori_core::browse::PlaylistSort::ByName,
            playlist_reversed: false,
            genre_sort: nori_core::browse::GenreSort::Songs,
            genre_reversed: false,
            library: Default::default(),
            library_sort: LibrarySort::Favorite,
            library_reversed: false,
            library_seed: 0,
            filter_for_albums: true,
            filter_picking: None,
            filter_query: String::new(),
            history_pages: Paged::new(None),
            library_section: View::All,
            stats_period: nori_core::browse::StatsPeriod::OPENED,
            stats_source: nori_core::browse::StatsSource::Device,
            stats_server: None,
            album_order: AlbumOrder { sort: AlbumSort::ByName, reversed: false },
            albums_favorites: false,
            albums_filter: LibraryFilter::default(),
            albums_facets: None,
            backdrop: None,
            dyed_on: None,
            page_cover: None,
            now_cover: None,
            page_tint: None,
            page_tint_asked: None,
            history: History::default(),
            page_ask: None,
            scope: None,
            known: VecDeque::new(),
            look: None,
            fade: Fade::default(),
            tick: Timer::default(),
            pace: 1.0,
            hidden: false,
            still: false,
            support: Default::default(),
            lyrics_viewed: false,
            facts: crate::settings::Facts::default(),
            plugged,
            preview: None,
            pipes_shown: None,
            add: AddFlow::default(),
            sign_in: SignInFlow::default(),
            waiting: None,
            opening: None,
            welcome: WelcomeFlow::default(),
            welcome_sources: Vec::new(),
            setup: None,
            plugin_menus: Default::default(),
            details_song: None,
            sleeve: None,
            moving: None,
            full_seen: false,
            lists: Lists::default(),
            find: String::new(),
            sound_page: None,
            lyrics: None,
            lyrics_timer: Timer::default(),
            lyrics_side_w: 0.0,
            pieces: [Rc::new(VecModel::default()), Rc::new(VecModel::default())],
            backing_pieces: [Rc::new(VecModel::default()), Rc::new(VecModel::default())],
            queue_rows: Rc::new(VecModel::default()),
            queue_next: None,
            queue_timer: Timer::default(),
            taken: None,
            undo_timer: Timer::default(),
            note: Timer::default(),
            note_asks: Default::default(),
            work: Timer::default(),
            sync: Timer::default(),
            search: Timer::default(),
            jam_link: String::new(),
            jam_hosting: false,
            picking: Vec::new(),
            picker_serial: 0,
            placing: None,
            grouping: None,
            emptying: None,
            removing: Vec::new(),
            picker: Vec::new(),
            playlist_editor: 0,
            picked_cover: None,
            sleep_choices: Vec::new(),
            playback: Playback::Here,
            jam_controls: None,
            asked: HashSet::new(),
            identities: Vec::new(),
            review: None,
            import_lists: Vec::new(),
            import_link: None,
            import_serial: Arc::default(),
        })
    });
    let h = app.borrow().me.clone();
    wire(ui, &h);
    app.borrow().output_shown();
    let (me, root) = (Rc::downgrade(&app), app.borrow().root.clone());
    app.borrow().compositor.on_exit(move || {
        if let Some(app) = me.upgrade() {
            stop(&app);
        }
        root.closed();
    });
    ui.set_display_position_ms(ui.get_position_ms());
    h.with(|a| {
        ui.set_queue(ModelRc::from(a.queue_rows.clone()));
        ui.set_lyric_pieces_side(ModelRc::from(a.pieces[0].clone()));
        ui.set_lyric_pieces_full(ModelRc::from(a.pieces[1].clone()));
        ui.set_lyric_backing_pieces_side(ModelRc::from(a.backing_pieces[0].clone()));
        ui.set_lyric_backing_pieces_full(ModelRc::from(a.backing_pieces[1].clone()));
        if let (Some(top), Some(player)) = (&a.top, &a.player) {
            a.compositor.roles(ui.window(), top.window(), player.window(), a.caption.as_ref().map(|c| c.window()));
            let compositor = a.compositor.clone();
            top.on_typing(move |on| compositor.set_typing(on));
            let weak = top.as_weak();
            a.compositor.on_press_away(move || {
                if let Some(top) = weak.upgrade() { top.invoke_end_search(); }
            });
        }
        // Outside the app: the step calls back into it.
        let main = ui.as_weak();
        a.compositor.on_history(move |forward| {
            if let Some(m) = main.upgrade() {
                if m.get_history_swipe() != 0. { m.set_history_accepted(true); }
                if forward { m.invoke_forward_step() } else { m.invoke_back_step() }
            }
        });
        {
            let me = a.me.clone();
            let drag = a.me.clone();
            a.compositor.on_swipe(move |forward| {
                me.0.upgrade().is_some_and(|app| app.try_borrow().is_ok_and(|a| can_swipe(&a.ui(), &a.history, forward)))
            }, move |progress| {
                drag.with(|a| {
                    let ui = a.ui();
                    if progress != 0. { ui.set_history_accepted(false); }
                    ui.set_history_swipe(Compositor::arrow_progress(progress));
                });
            });
        }
        let me = a.me.clone();
        a.compositor.on_close(move || me.with(|a| a.close_window()));
        let me = a.me.clone();
        a.compositor.on_shown(move |shown| me.with(|a| {
            a.hidden = !shown;
            if let Some(s) = &a.session {
                s.in_sight(shown);
            }
            a.follow_work();
            a.follow_sync();
            a.follow();
        }));
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            let weak = ui.as_weak();
            a.compositor.on_mosaics_ready(move || {
                if let Some(ui) = weak.upgrade() { ui.set_covers_rev(ui.get_covers_rev().wrapping_add(1)); }
            });
        }
        // Before the window is made, so it starts with the frame it keeps.
        a.title_bar();
        shortcuts(ui, &a.compositor);
        // Now Playing's lyrics: the line they are scrolled to sharp, the rest blurred by the compositor.
        let weak = ui.as_weak();
        a.compositor.set_focus_source(move || lyrics_focus(&weak.upgrade()?));
        let weak = ui.as_weak();
        a.compositor.set_raised_source(move || weak.upgrade().map_or_else(Vec::new, |ui| over_page(&ui)));
        // Plugins reach the web before a session opens, over the active profile's connections; the session's own take over.
        a.kinds().set_transport(a.root.http());
        let tx = a.tx.clone();
        a.root.plugins().watched.hear(move |n| tx.send(Msg::Note { text: n.words, error: n.problem }));
        let tx = a.tx.clone();
        a.root.plugins().watched.on_changed(move || tx.send(Msg::PluginsChanged));
        let tx = a.tx.clone();
        a.root.plugins().watched.hear_casts(move |_| tx.send(Msg::Cast));
        let tx = a.tx.clone();
        a.root.plugins().watched.sign_in_with(move |plugin, profile, url| tx.send(Msg::PluginSignIn { plugin, profile, url }));
        if let Some((safe, names)) = a.root.safe_start() {
            a.say(&words::plugins_safe(&safe, &names), true);
        }
        if let Some(crash) = crashed {
            a.ask(crate::i18n_gen::tr("nori closed unexpectedly"), crate::i18n_gen::tr("Report"), Asked::Crash(crash));
        }
        a.plugins_read();
        let wake = a.me.clone();
        a.compositor.on_wake(move || {
            wake.with(|a| {
                a.repaint();
                // Back from the browser, the payment given there may have gone through.
                if a.ui().get_view() == View::Support {
                    a.support_refresh();
                }
            })
        });
        a.window_settings();
        let prefs = a.root.app.settings.current().unwrap_or_default();
        match prefs.active_server().cloned() {
            Some(p) => a.open(p, None),
            None => {
                a.choose_provider();
                a.update_plugins();
            }
        }
        a.show_repair();
    });
    app
}

/// What stands over the page while it shows: an open dialog's pane, the downloads' card.
fn over_page(ui: &AppWindow) -> Vec<Raised> {
    let over = ui.global::<crate::OverPage>();
    let raised = |p: crate::Pane| Raised { rect: [p.x, p.y, p.width, p.height], radius: p.radius };
    [ui.get_dialog_open().then(|| raised(over.get_dialog())), ui.get_working().then(|| raised(over.get_work()))].into_iter().flatten().collect()
}

/// Where Now Playing's synced lyrics are sharp: the band of the line they are scrolled to, the next one before the
/// first is sung and the last once all are. None while they are not shown or scrolled by hand.
fn lyrics_focus(ui: &AppWindow) -> Option<Focus> {
    if !ui.get_full_player() || ui.get_full_panel() != Panel::Lyrics || ui.get_lyrics_lines().row_count() == 0 || !ui.get_lyrics_synced() || ui.get_full_lyrics_browsed() {
        return None;
    }
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    let x = if ui.get_stacked_player() { 0.0 } else { size.width / 2.0 };
    // The sharp band sits where each line comes to rest.
    Some(Focus { region: if ui.get_stacked_player() { [x, 64.0, size.width, ui.get_full_lyrics_height()] } else { [x, 48.0, size.width - x - 100.0, size.height - 48.0 - 56.0] }, band_top: ui.get_full_lyric_top() - 8.0, band_h: ui.get_full_lyric_h() + 16.0, pitch: 90.0, raised: Vec::new() })
}

/// Runs shortcut `action` (keys.rs), from a key or a macOS menu item. False where it does nothing now (a
/// dialog is open, the sign-in is shown), so the key goes on to whatever else takes it.
fn shortcut(m: &AppWindow, action: keys::Action) -> bool {
    use keys::Action::*;
    if action == Quit {
        let _ = slint::quit_event_loop();
        return true;
    }
    // The sheet is a dialog of its own: its keys close it again.
    if action == Shortcuts && (m.get_shortcuts_open() || !m.get_dialog_open()) {
        if !m.get_shortcuts_open() {
            m.set_shortcut_groups(shortcut_groups());
        }
        m.set_shortcuts_open(!m.get_shortcuts_open());
        return true;
    }
    // Space still plays and pauses over a dialog, as before the table; the rest wait for it to close.
    if m.get_dialog_open() && action != TogglePlay {
        return false;
    }
    match action {
        Back => m.invoke_back_step(),
        Forward => m.invoke_forward_step(),
        // The sign-in and the first run's pages have no player nor sections yet.
        _ if !m.get_pages_shown() && !m.get_full_player() => return false,
        TogglePlay => m.invoke_toggle(),
        Next => m.invoke_next(),
        Previous => m.invoke_previous(),
        SeekBack | SeekForward | SeekBackLong | SeekForwardLong => {
            let s = if matches!(action, SeekBackLong | SeekForwardLong) { 30_000 } else { 5_000 };
            m.invoke_seek_by(if matches!(action, SeekBack | SeekBackLong) { -s } else { s });
        }
        VolumeUp => m.invoke_wheel_volume(1),
        VolumeDown => m.invoke_wheel_volume(-1),
        Shuffle => m.invoke_toggle_shuffle(),
        Repeat => m.invoke_cycle_repeat(),
        // On a list with a Find field, that first; from a field, the search.
        Search if !m.get_full_player() && !m.get_search_preview_open() && m.invoke_find_in_page() => {}
        Search | Settings | Go(_) => {
            let view = match action {
                Search => View::Search,
                Settings => View::Settings,
                Go(n) => keys::GO[n as usize],
                _ => unreachable!(),
            };
            if !go_offered(&m.get_library_tabs(), view) {
                return false;
            }
            m.invoke_go(view);
        }
        // The page's chips first, then the sections; past a row's ends the key is taken and nothing moves.
        SectionBack | SectionOn if !m.get_full_player() && ChipRow::of(m).is_some() => {
            let Some(row) = ChipRow::of(m) else { return false };
            if let Some(to) = row.step(action == SectionOn) {
                (row.pick)(m, to as i32);
            }
        }
        SectionBack | SectionOn if !m.get_full_player() => match go_step(&m.get_library_tabs(), m.get_view(), action == SectionOn) {
            Some(view) => m.invoke_go(view),
            None => return false,
        },
        SectionBack | SectionOn => return false,
        Queue => m.set_inspector(if m.get_inspector() == Panel::Queue { Panel::None } else { Panel::Queue }),
        Lyrics => m.set_inspector(if m.get_inspector() == Panel::Lyrics { Panel::None } else { Panel::Lyrics }),
        // The panel is there only with something to play on (as its button in the player bar).
        Devices if m.get_inspector() == Panel::Devices => m.set_inspector(Panel::None),
        Devices if m.get_devices_on() => m.set_inspector(Panel::Devices),
        Devices => return false,
        NowPlaying if m.get_has_song() => m.set_full_player(!m.get_full_player()),
        NowPlaying | Shortcuts => return false,
        Up | Down | Left | Right | PageUp | PageDown | Top | Bottom | Open | Menu | Enqueue | PlayNext | PlayAll | ShuffleAll | Star | Unpick => return list_key(m, action),
        Quit => unreachable!(),
    }
    true
}

/// The shortcuts sheet's groups, in the app's language.
fn shortcut_groups() -> ModelRc<crate::ShortcutGroup> {
    let groups = keys::sheet().into_iter().map(|(title, rows)| crate::ShortcutGroup {
        title: title.into(),
        rows: ModelRc::new(VecModel::from(rows.into_iter().map(|(keys, words)| crate::Detail { label: words.into(), value: keys.into(), link: SharedString::new() }).collect::<Vec<_>>())),
    });
    ModelRc::new(VecModel::from(groups.collect::<Vec<_>>()))
}

/// The keys answer the shortcuts' table: a chord that works from a text field (Ctrl+F) as the compositor
/// hands it each key, the rest as the page passes on the keys it did not take. Menu bar items run the same.
fn shortcuts(ui: &AppWindow, compositor: &Compositor) {
    let main = ui.as_weak();
    compositor.on_shortcut(move |text, mods| {
        let Some(m) = main.upgrade() else { return false };
        take_lost_keys(&m);
        keys::actions(text, mods, true).any(|a| shortcut(&m, a))
    });
    page_shortcuts(ui);
    for b in keys::BINDINGS.iter().filter(|b| keys::in_mac_menu(b.action)) {
        let a = b.action;
        compositor.menu().action(&crate::menu::MenuBar::id(a), to_main(ui, move |m| {
            take_lost_keys(m);
            shortcut(m, a);
        }));
    }
    let on = |id: &str, f: fn(&AppWindow)| compositor.menu().action(id, to_main(ui, f));
    on(&crate::menu::MenuBar::id(keys::Action::TogglePlay), |m| m.invoke_toggle());
    on("shuffle", |m| m.invoke_toggle_shuffle());
    on("repeat", |m| m.invoke_cycle_repeat());
    on("join-jam", |m| m.set_join_open(true));
}

/// A text field that had the keys and let them go (Escape), or went with its page, leaves nothing in the
/// window to take them, not even the page's shortcuts: the page takes them back.
fn take_lost_keys(m: &AppWindow) {
    if i_slint_core::window::WindowInner::from_pub(m.window()).focus_item.borrow().upgrade().is_none() {
        m.invoke_take_keys();
    }
}

/// The keys the page passes on, as the table has them.
fn page_shortcuts(ui: &AppWindow) {
    let main = ui.as_weak();
    ui.on_shortcut(move |text, primary, shift, alt, in_field| {
        let Some(m) = main.upgrade() else { return false };
        keys::actions(&text, keys::Mods { primary, shift, alt }, in_field).any(|a| shortcut(&m, a))
    });
}

/// The app is quitting: saves the volume and queue, stops the engine.
fn stop(app: &RefCell<App>) {
    let settings = app.borrow().root.app.settings.clone();
    if let Some(s) = app.borrow_mut().session.take() {
        settings.keep_app_value(session::own::VOLUME, s.volume().to_string());
        s.close();
    }
}

/// What the note's button answers.
enum Asked {
    /// The session's last AutoEQ notice.
    Curve,
    /// Opens this page: a newer release's.
    Page(String),
    /// Opens a new bug report about this crash of the run before ([`nori_core::report::crash_issue_link`]).
    Crash(String),
}

/// The words of a kind of profile's page: `about`, the plugin's own, in place of the note. Which boxes it
/// asks is its form's ([`crate::form::Form::open`]).
fn login_form(kinds: &nori_core::providers::Kinds, info: &nori_core::providers::ProviderInfo, about: Option<&str>, step: nori_core::providers::FirstStep) -> LoginKind {
    use nori_core::providers::FirstStep;
    let w = words::provider_of(kinds, &info.kind);
    let account = step == FirstStep::Account;
    LoginKind {
        sign_in: if account { words::provider_sign_in(&w.name).into() } else { SharedString::default() },
        guest: if account { words::continue_as_guest().into() } else { SharedString::default() },
        name: w.name.into(),
        note: about.unwrap_or(w.note).into(),
        add: w.add.into(),
        ..Default::default()
    }
}

/// The proxy's sheet saved what was typed in it: the proxy the core reads there, now the form's, the
/// sheet closed; or None, the sheet saying what is wrong.
pub(crate) fn proxy_sheet_saved(ui: &AppWindow, address: String, user: String, password: String) -> Option<Option<nori_core::proxy::SavedProxy>> {
    match nori_core::proxy::proxy_from_form(address, user, password) {
        Ok(proxy) => {
            form_proxy_drawn(ui, proxy.as_ref());
            ui.set_login_proxy_open(false);
            Some(proxy)
        }
        Err(e) => {
            ui.set_login_proxy_error(words::proxy_error(e).into());
            None
        }
    }
}

/// `proxy` in the proxy's sheet when that opens.
pub(crate) fn form_proxy_drawn(ui: &AppWindow, proxy: Option<&nori_core::proxy::SavedProxy>) {
    let login = proxy.and_then(|p| p.login.clone()).unwrap_or_default();
    ui.set_login_proxy(nori_core::proxy::proxy_address(proxy.cloned()).into());
    ui.set_login_proxy_user(login.user.into());
    ui.set_login_proxy_password(login.password.into());
}

/// Refresh a visible download card once a second while work remains.
fn progress_timer(timer: &Timer, visible: bool, working: bool, refresh: impl FnMut() + 'static) {
    if !visible || !working {
        timer.stop();
    } else if !timer.running() {
        timer.start(TimerMode::Repeated, Duration::from_secs(1), refresh);
    }
}

/// The progress card for `p`: its words, the song's cover, and its bar (the bytes, then the work after them).
fn work_card(p: &nori_core::transfers::Progress) -> WorkCard {
    use nori_core::transfers::Progress;
    let [title, line, header] = words::progress(p);
    let (cover, kind, stages, stage, permille) = match p {
        Progress::Fetching(n) => (n.cover.clone(), 0, 1, 0, n.permille),
        Progress::Processing { work, after_fetching } => (String::new(), if work.lyrics > 0 { 1 } else { 2 }, 1 + *after_fetching as i32, *after_fetching as i32, work.permille),
    };
    WorkCard { title: title.into(), line: line.into(), header: header.into(), cover: cover.into(), kind, stages, stage, permille }
}

fn matching_choices(options: ModelRc<SharedString>, query: SharedString) -> ModelRc<i32> {
    let labels = options.iter().map(|o| o.to_string()).collect();
    let indices = nori_core::browse::matching_choices(labels, &query);
    ModelRc::new(VecModel::from(indices.into_iter().map(|i| i as i32).collect::<Vec<_>>()))
}

fn wire(ui: &AppWindow, h: &AppHandle) {
    on!(ui.on_messages_arrived, h, |a| a.drain_inbox());
    on!(ui.on_go, h, |a, v| a.go(v));
    on!(ui.on_shelf_song, h, |a, shelf, id| {
        let shelf = shelf.max(0) as usize;
        // Shown whole, the row's songs as they have come.
        if let Some(v) = a.row_view.as_ref().filter(|v| v.at == shelf) {
            if let Some(at) = v.songs.iter().position(|s| s.id == id.as_str()) {
                let songs = v.songs.clone();
                a.on_session(|s| s.play(songs, at, false, None));
            }
            return;
        }
        let songs = a.shelf_songs.get(shelf).map_or(&[][..], Vec::as_slice);
        if let Some(at) = songs.iter().position(|s| s.id == id.as_str()) {
            a.home_song(shelf, at, -1);
        }
    });
    card_menus(ui, h);
    on!(ui.on_shelf_more_asked, h, |a| a.row_more());
    on!(ui.on_home_song, h, |a, shelf, i, how| a.home_song(shelf.max(0) as usize, i.max(0) as usize, how));
    let menu = h.clone();
    ui.on_home_song_menu(move |shelf, i| {
        let mut lines = ModelRc::default();
        menu.with(|a| lines = a.home_song_menu(shelf.max(0) as usize, i.max(0) as usize));
        lines
    });
    let menu = h.clone();
    ui.on_library_song_menu(move |shelf, i| {
        let mut lines = ModelRc::default();
        menu.with(|a| lines = a.library_song_menu(shelf.max(0) as usize, i.max(0) as usize));
        lines
    });
    on!(ui.on_back, h, |a| a.back());
    on!(ui.on_forward, h, |a| a.forward());
    on!(ui.on_note_act, h, |a| a.note_act());
    on!(ui.on_standing_note_closed, h, |a| a.repair_said());
    on!(ui.on_open_album, h, |a, card| a.open_card(card));
    on!(ui.on_open_artist, h, |a, card| a.open_card(card));
    on!(ui.on_open_playlist, h, |a, card| a.open_card(card));
    on!(ui.on_open_mix, h, |a, id| a.open_page(PageAsk::Mix(id.into())));
    ui.on_open_link(|url| nori_host::desktop::open_in_browser(&url));
    on!(ui.on_play_album, h, |a, id, source| a.play_fetch(Fetch::Album(id.into(), source_of(&source))));
    on!(ui.on_play_artist, h, |a, id, source| a.play_fetch(Fetch::Artist(id.into(), source_of(&source))));
    on!(ui.on_play_playlist, h, |a, id, source, mixed| a.play_fetch(Fetch::Playlist(id.into(), playlist_of(&source, mixed))));
    on!(ui.on_play_mix, h, |a, id| a.play_fetch(Fetch::Mix(id.into())));
    on!(ui.on_queue_card, h, |a, kind, id, source, mixed, next| a.queue_card(kind, id.into(), &source, mixed, next));
    on!(ui.on_play_card, h, |a, kind, id, source, mixed, shuffle| a.play_card(kind, id.into(), &source, mixed, shuffle));
    let plugin_menus = ui.global::<crate::PluginMenus>();
    plugin_menus.on_matches(matching_choices);
    on!(plugin_menus.on_run, h, |a, kind, i, id, title| a.plugin_card_menu(kind, i as usize, None, id.into(), title.into()));
    on!(plugin_menus.on_rate, h, |a, kind, i, step, id, title| a.plugin_card_menu(kind, i as usize, Some(step), id.into(), title.into()));
    {
        let h = h.clone();
        plugin_menus.on_entries(move |kind, id, _| {
            let mut lines = ModelRc::default();
            h.with(|a| lines = a.card_plugin_lines(kind, &id));
            lines
        });
    }
    {
        let h = h.clone();
        plugin_menus.on_rating(move |id, _| {
            let mut r = 0;
            h.with(|a| r = a.album_rating(&id));
            r
        });
    }
    let icons = ui.global::<crate::ProfileIcons>();
    let picker = h.clone();
    icons.on_picker(move |id| {
        let mut shown = crate::IconPicker::default();
        picker.with(|a| shown = a.icon_picker(&id));
        shown
    });
    on!(icons.on_picked, h, |a, id, at| a.profile_icon_picked(&id, at.max(0) as usize));
    on!(icons.on_choose_picture, h, |a, id| a.choose_picture(id.into()));
    on!(icons.on_remove_picture, h, |a, id| a.profile_icon_set(&id, nori_core::settings::ProfileIcon::Letter));
    let drops = h.clone();
    ui.global::<crate::ProfileDrops>().on_takes(move |held, onto| {
        let mut takes = false;
        drops.with(|a| takes = a.profile_takes(&held, &onto));
        takes
    });
    on!(ui.on_profile_dropped, h, |a, id, onto| a.profile_dropped(&id, &onto));
    let marks = h.clone();
    ui.global::<crate::SourceMarks>().on_mark(move |source| {
        let mut mark = crate::Mark::default();
        marks.with(|a| mark = a.source_mark(&source_of(&source)));
        mark
    });
    on!(ui.on_song, h, |a, list, i, id, how| a.song(list, i as usize, &id, how));
    let menu = h.clone();
    ui.on_song_menu(move |list, i, id| {
        let mut lines = ModelRc::default();
        menu.with(|a| lines = a.song_menu(list, i as usize, &id));
        lines
    });
    let menu = h.clone();
    ui.on_player_menu(move || {
        let mut lines = ModelRc::default();
        menu.with(|a| lines = a.player_menu());
        lines
    });
    on!(ui.on_player_act, h, |a, kind, _id| a.player_act(kind));
    on!(ui.on_sleep, h, |a, i| a.sleep(i as usize));
    on!(ui.on_lyrics_nudge, h, |a, dir| a.lyrics_nudge(dir));
    on!(ui.on_pick_album_playlist, h, |a, id, source| a.pick_playlist(PlaylistInput::Album(id.into(), source_of(&source))));
    on!(ui.on_add_to_playlist, h, |a, i| a.add_to_playlist(Ok(i as usize)));
    on!(ui.on_add_to_new_playlist, h, |a, name| a.add_to_playlist(Err(name.into())));
    on!(ui.on_editing_playlist, h, |a, c| {
        a.playlist_editor += 1;
        a.picked_cover = None;
        a.ui().set_cover_allowed(a.session.as_ref().is_some_and(|s| s.client.clone().playlist_cover_allowed(card_playlist(&c))));
    });
    on!(ui.on_choose_cover, h, |a| a.choose_cover());
    on!(ui.on_save_playlist, h, |a, card, name| a.save_playlist(card, name.as_str()));
    on!(ui.on_delete_playlist, h, |a, card| a.delete_playlist(card));
    on!(ui.on_editor_closed, h, |a| a.picked_cover = None);
    on!(ui.on_play_page, h, |a, shuffle| a.play_page(shuffle));
    on!(ui.on_page_star, h, |a| a.star_page());
    on!(ui.on_page_act, h, |a, act| a.page_act(act));
    on!(ui.on_page_save, h, |a| a.save_mix());
    on!(ui.on_take_offer, h, |a| a.close_offer(true));
    on!(ui.on_dismiss_offer, h, |a| a.close_offer(false));
    on!(ui.on_more, h, |a| a.more_songs());
    on!(ui.on_search_edited, h, |a, t| a.search_edited(&t));
    on!(ui.on_search_step, h, |a, by| a.search_step(by));
    on!(ui.on_search_accepted, h, |a| a.search_accepted());
    on!(ui.on_search_preview_pick, h, |a, i| a.search_pick(i as usize));
    on!(ui.on_search_preview_changed, h, |a| a.mirror());
    on!(ui.on_search_again, h, |a, t| a.search_again(&t));
    on!(ui.on_search_escaped, h, |a| a.search_escaped());
    on!(ui.on_home_filter_picked, h, |a, i| a.select_home(i as usize));
    on!(ui.on_search_chip_step, h, |a, by| a.search_chip_step(by));
    on!(ui.on_search_chip_picked, h, |a, i| a.search_chip(i as usize));
    on!(ui.on_search_near_end, h, |a| a.search_near_end());
    on!(ui.on_search_top_open, h, |a| a.search_top(false));
    on!(ui.on_search_top_play, h, |a| a.search_top(true));
    on!(ui.on_forget_searches, h, |a| a.forget_searches());
    on!(ui.on_toggle, h, |a| a.on_session(|s| s.toggle()));
    on!(ui.on_noise_next, h, |a| a.noise_next());
    on!(ui.on_star, h, |a| {
        if let Some(song) = a.song.clone() {
            a.star(&song);
        }
    });
    on!(ui.on_next, h, |a| a.on_session(|s| s.next()));
    on!(ui.on_previous, h, |a| a.on_session(|s| s.previous()));
    on!(ui.on_wheel_seek, h, |a, steps| {
        if let Some(s) = a.song.as_ref().filter(|s| s.duration > 0) {
            let ms = nori_core::stage::wheel_seek(a.position_now(), steps, s.duration as i64 * 1000);
            position_shown(&a.ui(), a.player.as_ref(), ms as i32);
            a.seek_to(ms);
        }
    });
    on!(ui.on_wheel_volume, h, |a, steps| {
        let v = nori_core::stage::wheel_volume(a.ui().get_volume(), steps);
        a.set_volume(v);
    });
    on!(ui.on_seek, h, |a, f| a.seek(f));
    on!(ui.on_set_volume, h, |a, v| a.set_volume(v));
    on!(ui.on_toggle_shuffle, h, |a| {
        let on = !a.ui().get_shuffle();
        a.on_session(|s| s.shuffle(on));
        a.say(if on { crate::i18n_gen::tr("Shuffle on") } else { crate::i18n_gen::tr("Shuffle off") }, false);
        a.follow();
    });
    on!(ui.on_cycle_repeat, h, |a| {
        a.on_session(|s| s.cycle_repeat());
        let shown = a.session.as_ref().map_or(0, |s| s.now().repeat);
        a.say([crate::i18n_gen::tr("Repeat off"), crate::i18n_gen::tr("Repeat one"), crate::i18n_gen::tr("Repeat all")][shown.min(2) as usize], false);
        a.follow();
    });
    on!(ui.on_lyric_tapped, h, |a, line| a.lyric_tapped(line));
    on!(ui.on_jump, h, |a, i| a.on_session(|s| s.jump(i.max(0) as usize)));
    on!(ui.on_seek_by, h, |a, ms| {
        if a.session.is_some() {
            a.seek_to((a.position_now() + ms as i64).max(0));
        }
    });
    on!(ui.on_drag_window, h, |a| a.compositor.drag_window());
    on!(ui.on_all_songs, h, |a, list| {
        if list == 0 {
            a.page_songs_all = true;
            a.show_page_songs();
        }
    });
    on!(ui.on_zoom_window, h, |a| a.compositor.zoom_window());
    on!(ui.on_page_moved, h, |a| {
        a.place_player();
        // A panel covering the window breaks its lyrics again at the window's new width.
        if a.ui().get_sheet_w() != a.lyrics_side_w && a.ui().get_inspector() == Panel::Lyrics {
            a.lyrics_step(true);
        }
    });
    on!(ui.on_player_changed, h, |a| {
        a.motion_follow();
        // Another view or the full player: no menu of the last one stays open over it.
        a.compositor.close_menus();
        a.repaint();
        position_shown(&a.ui(), a.player.as_ref(), a.position_now() as i32);
        a.lyrics_seen();
        a.lyrics_step(true);
        a.mirror();
        a.place_player();
        a.devices_watched();
        let full = a.ui().get_full_player();
        if full && !a.full_seen {
            a.ask_player_status();
        }
        a.full_seen = full;
    });
    on!(ui.on_pick_device, h, |a, id| a.pick_device(id.to_string()));
    let go = ui.global::<crate::Go>();
    on!(go.on_artist, h, |a, id, source| a.open_page(PageAsk::Artist(id.into(), source_of(&source))));
    on!(go.on_album, h, |a, id, source| a.open_page(PageAsk::Album(id.into(), source_of(&source))));
    on!(ui.on_jam_play, h, |a, kind, id, source, mixed| {
        let Some(what) = card_fetch(kind, id.into(), &source, mixed) else { return };
        a.on_session(|s| {
            s.play_later(what, false);
            s.jam_open();
        });
    });
    use nori_core::remote::wire::Op;
    let jam = ui.global::<crate::Jam>();
    on!(jam.on_start, h, |a| a.on_session(|s| s.jam_open()));
    on!(jam.on_end, h, |a| {
        if let Some(r) = a.session.as_ref().and_then(|s| s.remote()) {
            r.jam_close();
        }
    });
    on!(jam.on_copy_link, h, |a| a.jam_copy_link());
    on!(ui.on_copy_pairing, h, |a| a.copy(a.ui().get_pairing_link().into(), words::link_copied()));
    on!(jam.on_leave, h, |a| a.leave_jam());
    on!(ui.on_forget_device, h, |a, id| {
        if let Some(remote) = a.session.as_ref().and_then(|s| s.remote()) {
            remote.forget(id.to_string());
        }
        a.devices_shown();
        a.jam_shown();
    });
    on!(ui.on_pair, h, |a, link| a.pair(link.trim().to_string()));
    on!(ui.on_import_playlist_link, h, |a, link| a.import_playlist_link(link.trim().to_string()));
    on!(ui.on_import_playlist_file, h, |a| a.import_playlist_file());
    on!(ui.on_import_list_chosen, h, |a, i| a.import_list_chosen(i as usize));
    on!(ui.on_import_create, h, |a, name| a.import_create(name.trim()));
    on!(ui.on_import_done, h, |a| a.import_done());
    on!(ui.on_import_row_clicked, h, |a, i| a.stand_ins_open(i as usize));
    on!(ui.on_stand_in_search, h, |a, query| a.stand_ins_search(query.trim().to_string()));
    on!(ui.on_stand_in_picked, h, |a, i| a.stand_in_chosen(Some(i as usize)));
    on!(ui.on_stand_in_left_out, h, |a| a.stand_in_chosen(None));
    on!(ui.on_join_jam, h, |a, link| a.join_jam(link.trim().to_string()));
    on!(ui.on_sign_in, h, |a, answer| a.sign_in(answer.to_string()));
    on!(ui.on_sign_in_window, h, |a| a.sign_in_window());
    on!(ui.on_sign_out, h, |a| a.sign_out());
    on!(ui.on_choose_identity, h, |a, i| a.choose_identity(i));
    on!(ui.on_rename_profile, h, |a, id, name| a.rename_profile(&id, &name));
    on!(ui.on_scrobbler_add, h, |a, i| a.scrobbler_add(i as usize));
    on!(ui.on_scrobbler_help_opened, h, |a| {
        let kind = nori_core::scrobblers::scrobbler_kinds().get(a.ui().get_scrobbler_adding() as usize).copied();
        if let Some(page) = kind.and_then(nori_core::scrobblers::scrobbler_help_page) {
            nori_host::desktop::open_in_browser(&page);
        }
    });
    on!(ui.on_scrobbler_sign_in, h, |a| a.scrobbler_sign_in());
    on!(ui.on_scrobbler_open_page, h, |a| a.open_sign_in_link(a.ui().get_scrobbler_page()));
    on!(ui.on_scrobbler_copy_link, h, |a| {
        let ui = a.ui();
        let link = ui.get_scrobbler_page();
        if !link.is_empty() {
            ui.set_scrobbler_link_note(a.copy_link_feedback(link));
        }
    });
    on!(ui.on_sign_in_quiet, h, |a| a.sign_in_quiet());
    on!(ui.on_signin_closed, h, |a| {
        a.sign_in_on(SignInEvent::Close);
    });
    on!(ui.on_open_sign_in_page, h, |a| a.open_sign_in_link(a.ui().get_signin_page_url()));
    on!(ui.on_copy_signin_link, h, |a| a.copy_signin_link());
    on!(ui.on_support_picked, h, |a, at| {
        a.support.pick(at);
        a.support_shown();
    });
    on!(ui.on_support_typed, h, |a, text| {
        a.support.typed(text.into());
        a.support_shown();
    });
    on!(ui.on_support_monthly_set, h, |a, on| {
        a.support.monthly(on);
        a.support_shown();
    });
    on!(ui.on_support_currency_picked, h, |a, at| {
        a.support.currency(at.max(0) as usize);
        a.support_shown();
    });
    on!(ui.on_support_give, h, |a| a.support_give());
    on!(ui.on_support_card, h, |a| a.support_card());
    on!(ui.on_support_stop, h, |a| a.support_monthly(true));
    on!(ui.on_support_keep, h, |a| a.support_monthly(false));
    on!(ui.on_support_open_again, h, |a| {
        if let Some((url, _)) = &a.support.given {
            nori_host::desktop::open_in_browser(url);
        }
    });
    on!(ui.on_sign_in_code, h, |a| a.sign_in_code());
    on!(ui.on_open_code_page, h, |a| a.open_sign_in_link(a.ui().get_signin_link()));
    on!(ui.on_copy_code, h, |a| a.copy_code());
    on!(jam.on_listen, h, |a, on| {
        if let Some(r) = a.session.as_ref().and_then(|s| s.remote()) {
            r.listen(on);
        }
    });
    on!(jam.on_set_remote_songs, h, |a, on| {
        if let Some(r) = a.session.as_ref().and_then(|s| s.remote()) {
            r.jam_remote_songs(on);
        }
    });
    on!(jam.on_set_auto_accept, h, |a, on| {
        if let Some(r) = a.session.as_ref().and_then(|s| s.remote()) {
            r.jam_auto_accept(on);
        }
    });
    on!(jam.on_set_along, h, |a, on| {
        if let Some(r) = a.session.as_ref().and_then(|s| s.remote()) {
            r.jam_along(on);
        }
    });
    on!(jam.on_decide, h, |a, request, accept| {
        if let Ok(request) = request.parse() {
            a.jam_act(Op::Decide { request, accept });
        }
    });
    on!(jam.on_promote, h, |a, member, admin| a.jam_act(Op::Promote { member: member.into(), admin }));
    on!(jam.on_send_out, h, |a, member| a.jam_act(Op::Kick { member: member.into() }));
    on!(ui.on_login, h, |a| a.login(AfterAdding::Remind));
    on!(ui.on_proxy_saved, h, |a, address, user, password| a.on_form(|f, ui, _| f.proxy_saved(ui, address.into(), user.into(), password.into())));
    on!(ui.on_option_typed, h, |a, field, text| a.on_form(|f, ui, _| f.typed(ui, field, text.into())));
    on!(ui.on_option_toggled, h, |a, field, on| a.on_form(|f, _, _| f.toggled(field, on)));
    on!(ui.on_option_opened, h, |a, field| a.on_form(|f, ui, _| f.opened(ui, field)));
    on!(ui.on_cert_saved, h, |a, path, password| a.on_form(|f, ui, data| f.cert_saved(ui, data, &path, password.into())));
    on!(ui.on_cert_removed, h, |a| a.on_form(|f, ui, _| f.cert_removed(ui)));
    ui.on_folder_add({
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                let ui = ui.as_weak();
                crate::form::pick_folder(move |picked| {
                    let Some(path) = picked else { return };
                    let _ = ui.upgrade_in_event_loop(move |ui| ui.invoke_folder_picked(path.to_string_lossy().as_ref().into()));
                });
            }
        }
    });
    on!(ui.on_folder_picked, h, |a, folder| a.on_form(|f, ui, _| f.folder_added(ui, folder.into())));
    on!(ui.on_folder_removed, h, |a, at| a.on_form(|f, ui, _| f.folder_removed(ui, at.max(0) as usize)));
    // Back from a profile's Edit page goes to Settings, where it was opened.
    on!(ui.on_cancel_login, h, |a| {
        let back = if a.editing.is_some() { View::Settings } else { View::Home };
        a.edited();
        a.go(back);
    });
    on!(ui.on_find_edited, h, |a, t| {
        a.find = t.to_string();
        a.narrowed();
    });
    on!(ui.on_choose_artist, h, |a, id, source| {
        let source = source_of(&source);
        // Initial selection when the list loads is not a navigation step, nor one on a genre's or decade's page.
        if a.scope.is_none() {
            a.moved(Where::Artist { id: id.to_string(), source: source.clone() });
        }
        a.choose_artist(id.to_string(), source);
    });
    on!(ui.on_play_chosen_artist, h, |a, shuffle| a.play_chosen_artist(shuffle));
    on!(ui.on_album_sort_chosen, h, |a, at| a.sort_albums(at as usize));
    on!(ui.on_albums_filter_opened, h, |a| a.open_meta_filter(true));
    on!(ui.on_albums_filter_removed, h, |a, field| a.remove_meta_filter(true, field.as_str()));
    on!(ui.on_song_sort_chosen, h, |a, at| a.sort_songs(at as usize));
    on!(ui.on_artist_sort_chosen, h, |a, at| a.sort_artists(at as usize));
    on!(ui.on_playlist_sort_chosen, h, |a, at| a.sort_playlists(at as usize));
    on!(ui.on_page_sort_chosen, h, |a, at| a.sort_page(at as usize));
    on!(ui.on_reverse_decades, h, |a| {
        let ui = a.ui();
        ui.set_oldest_first(!ui.get_oldest_first());
        a.narrowed();
    });
    on!(ui.on_reverse_folders, h, |a| {
        let descending = !a.folders.descending;
        a.folders.descending = descending;
        a.ui().set_folders_descending(descending);
        nori_core::pages::order_folders(&mut a.folders.roots, descending);
        for dir in a.folders.loaded.values_mut() {
            nori_core::pages::order_folders(&mut dir.folders, descending);
        }
        a.show_folders();
        a.show_folder_children();
    });
    on!(ui.on_genre_sort_chosen, h, |a, at| a.sort_genres(at as usize));
    on!(ui.on_library_sort_chosen, h, |a, at| a.sort_library(at as usize));
    on!(ui.on_library_shelf_opened, h, |a, at| a.library_shelf_opened(at.max(0) as usize));
    on!(ui.on_library_song, h, |a, shelf, i, how| a.library_song(shelf.max(0) as usize, i.max(0) as usize, how));
    on!(ui.on_songs_filter_opened, h, |a| a.open_meta_filter(false));
    on!(ui.on_songs_filter_removed, h, |a, field| a.remove_meta_filter(false, field.as_str()));
    on!(ui.on_meta_filter_field_opened, h, |a, field| a.pick_meta_filter_field(field.as_str()));
    on!(ui.on_meta_filter_back, h, |a| {
        a.filter_picking = None;
        a.filter_query.clear();
        a.show_meta_filter_dialog();
    });
    on!(ui.on_meta_filter_picked, h, |a, value| a.apply_meta_filter_value(value.as_str()));
    on!(ui.on_meta_filter_query_edited, h, |a, q| {
        a.filter_query = q.to_string();
        a.show_meta_filter_dialog();
    });
    on!(ui.on_meta_filter_query_accepted, h, |a| a.accept_meta_filter_query());
    on!(ui.on_meta_filter_cleared, h, |a| a.clear_meta_filter());
    on!(ui.on_meta_filter_favorites_toggled, h, |a| a.toggle_favorites_filter());
    on!(ui.on_shuffle_library, h, |a, albums| a.shuffle_library(albums));
    on!(ui.on_open_place, h, |a, view| a.open_place(view));
    on!(ui.on_open_library, h, |a| a.open_library());
    on!(ui.on_open_genre, h, |a, name| a.open_page(PageAsk::Genre(name.into())));
    on!(ui.on_play_genre, h, |a, name| a.play_fetch(Fetch::Genre(name.into())));
    on!(ui.on_open_decade, h, |a, start| a.open_page(PageAsk::Decade(start as u32)));
    on!(ui.on_play_decade, h, |a, start| a.play_fetch(Fetch::Decade(start as u32)));
    on!(ui.on_scope_view_picked, h, |a, at| a.pick_scope_view(at));
    on!(ui.on_choose_folder, h, |a, id, source| a.go_folder(id.into(), source_of(&source), None));
    on!(ui.on_toggle_folder, h, |a, id, source| a.toggle_folder(id.into(), source_of(&source)));
    on!(ui.on_open_subfolder, h, |a, id, source| a.open_subfolder(id.into(), source_of(&source)));
    on!(ui.on_play_folder, h, |a, id, source, shuffle| a.play_folder(id.into(), source_of(&source), shuffle));
    on!(ui.on_download_folder, h, |a, id, source| a.on_session(|s| s.download_later(Fetch::Folder(id.into(), source_of(&source)))));
    on!(ui.on_pick_folder_playlist, h, |a, id, source| a.pick_playlist(PlaylistInput::Folder(id.into(), source_of(&source))));
    on!(ui.on_open_downloaded_album, h, |a, id, source| a.open_page(PageAsk::DownloadedAlbum(id.into(), source_of(&source))));
    on!(ui.on_open_downloaded_artist, h, |a, id, name, source| a.open_page(PageAsk::DownloadedArtist { id: id.into(), name: name.into(), source: source_of(&source) }));
    on!(ui.on_open_downloaded_playlist, h, |a, id, source, mixed| a.open_page(PageAsk::DownloadedPlaylist { id: id.into(), source: source_of(&source), mixed }));
    on!(ui.on_play_downloaded_album, h, |a, id, source| a.play_fetch(Fetch::DownloadedAlbum(id.into(), source_of(&source))));
    on!(ui.on_play_downloaded_artist, h, |a, id, name, source| a.play_fetch(Fetch::DownloadedArtist { id: id.into(), name: name.into(), source: source_of(&source) }));
    on!(ui.on_play_downloaded_playlist, h, |a, id, source, mixed| a.play_fetch(Fetch::DownloadedPlaylist { id: id.into(), source: source_of(&source), mixed }));
    on!(ui.on_downloads_chip_picked, h, |a, i| a.downloads_chip_picked(i as usize));
    on!(ui.on_clear_history, h, |a| a.clear_history());
    on!(ui.on_open_stats, h, |a| a.go(View::Stats));
    on!(ui.on_stats_source_chosen, h, |a, at| {
        a.stats_source = nori_core::browse::StatsSource::ALL[at as usize];
        a.read_stats();
    });
    on!(ui.on_stats_period_chosen, h, |a, at| {
        a.stats_period = nori_core::browse::StatsPeriod::ALL[at as usize];
        a.read_stats();
    });
    on!(ui.on_open_accounts, h, |a| {
        let accounts = crate::settings::tabs(&a.facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::Servers));
        let tab = accounts.unwrap_or(0) as i32;
        a.moved(Where::Settings(tab, String::new()));
        a.ui().set_settings_query("".into());
        a.ui().set_settings_tab(tab);
        a.show_view(View::Settings, Spot::default());
    });
    on!(ui.on_clear_queue, h, |a| a.clear_queue());
    on!(ui.on_keep_queue, h, |a| a.keep_queue());
    on!(ui.on_analyse_downloads, h, |a| a.on_session(|s| s.analyse_downloads()));
    on!(ui.on_downloads_stop_all, h, |a| a.stop_all_downloads());
    on!(ui.on_downloads_retry_all, h, |a| a.on_session(|s| s.downloads_retry_failed()));
    on!(ui.on_download_line_act, h, |a, at, retry| a.download_line_act(at, retry));
    on!(ui.on_share_made, h, |a| a.share_made());
    on!(ui.on_remove_queued, h, |a, i| a.remove_queued(i.max(0) as usize));
    on!(ui.on_move_queued, h, |a, from, to| {
        a.on_session(|s| s.move_song(from.max(0) as usize, to.max(0) as usize));
        a.follow();
    });
    on!(ui.on_undo_removed, h, |a| {
        match a.taken.take() {
            Some(Taken::Song(id)) => a.on_session(|s| s.put_back(&id)),
            Some(Taken::Cleared) => a.on_session(|s| s.put_back_cleared()),
            None => {}
        }
        a.undo_timer.stop();
        a.ui().set_queue_undo("".into());
        a.follow();
    });
    on!(ui.on_close_plugins, h, |a| a.close_plugins());
    on!(ui.on_welcome_picked, h, |a, i| a.welcome_picked(i.max(0) as usize));
    on!(ui.on_welcome_continue, h, |a| a.welcome_on(WelcomeEvent::Continue));
    on!(ui.on_welcome_back, h, |a| a.welcome_on(WelcomeEvent::Back));
    on!(ui.on_setup_answer, h, |a, i| a.setup_answer(i.max(0) as usize));
    on!(ui.on_setup_next, h, |a| a.setup_next());
    on!(ui.on_setup_back, h, |a| {
        if let Some(s) = &mut a.setup {
            s.back();
        }
        a.setup_shown();
    });
    on!(ui.on_settings_find, h, |a, query| {
        let prefs = a.root.app.settings.current().unwrap_or_default();
        a.settings_results(&prefs, &query, crate::look::Today::now());
    });
    on!(ui.on_settings_tab_chosen, h, |a, t| {
        let tab = crate::settings::tabs(&a.facts.rules.settings).get(t.max(0) as usize).copied();
        if tab == Some(crate::settings::Tab::Support) {
            return a.go(View::Support);
        }
        if a.ui().get_view() == View::Settings {
            a.moved(Where::Settings(t, String::new()));
            a.ui().set_settings_query("".into());
        }
        a.ui().set_settings_tab(t);
        a.plugins_read();
        if tab == Some(crate::settings::Tab::Plugins) {
            a.plugins_look();
        }
        a.follow_sound_page(View::Settings);
        // From Support, which Settings' rail stays beside, back to Settings itself.
        if a.ui().get_view() == View::Support {
            return a.go(View::Settings);
        }
        a.settings_shown();
    });
    on!(ui.on_setting_toggled, h, |a, name, on| match (crate::settings::PluginAct::of(&name), crate::settings::ProfilePart::of(&name)) {
        (Some(act), _) => a.plugin_set(act, nori_plugins::Value::Switch(on)),
        (None, Some(part)) => a.profile_part(part, on),
        (None, None) => {
            let (name, value) = crate::settings::toggled(&name, on);
            a.setting(name, &value);
        }
    });
    on!(ui.on_setting_chosen, h, |a, name, i| match crate::settings::PluginAct::of(&name) {
        Some(act) => a.plugin_set(act, nori_plugins::Value::Choice(i.max(0) as u32)),
        None => a.setting_chosen(&name, i.max(0) as usize),
    });
    on!(ui.on_download_location_chosen, h, |a, move_existing| a.download_location_chosen(move_existing));
    on!(ui.on_download_location_dismissed, h, |a| a.download_location_change = None);
    on!(ui.on_setting_action, h, |a, name| match (crate::settings::PluginAct::of(&name), crate::settings::ProfilePart::of(&name)) {
        (Some(act), _) => a.plugin_act(act),
        (None, Some(part)) => a.profile_part(part, true),
        (None, None) => a.setting_action(&name),
    });
    // A plugin's level is kept once let go.
    on!(ui.on_setting_slid, h, |a, name, v, last| match crate::settings::PluginAct::of(&name) {
        Some(act) if last => a.plugin_set(act, nori_plugins::Value::Level(v as f64)),
        Some(_) => {}
        None => a.slid(&name, v, last),
    });
    on!(ui.on_setting_typed, h, |a, name, text| match (crate::settings::PluginAct::of(&name), crate::settings::Act::of(&name)) {
        _ if name == words::REMOVE_DOWNLOADS => a.remove_asked(),
        _ if name == words::DOWNLOAD_ASK => a.on_session(|s| s.download_answered(true)),
        _ if name == words::STOP_ALL => a.on_session(|s| s.downloads_stop_all()),
        _ if name == crate::settings::GROUP_NAME => a.group_made(&text),
        _ if name == crate::settings::GROUPING_NAME => a.profiles_grouped(&text),
        _ if name == crate::settings::EMPTYING_GROUP => a.group_emptied(),
        _ if name.starts_with(crate::settings::REMOVE_PROFILE) => a.remove_profile(&name[crate::settings::REMOVE_PROFILE.len()..]),
        (Some(act), _) => a.plugin_typed(act, text.to_string()),
        (None, Some(act)) => a.backup_typed(act, text.to_string()),
        (None, None) => a.setting(&name, &text),
    });
    on!(ui.on_row_placed, h, |a, kind, id, by| a.row_placed(kind, &id, by));
    on!(ui.on_eq_panel_picked, h, |a, panel| {
        let ui = a.ui();
        a.history.moved(a.here(), Spot::of(&ui), &Where::Equalizer(panel));
        ui.set_eq_panel(panel);
    });
    on!(ui.on_eq_set, h, |a, name, value| {
        a.setting(&name, &value);
    });
    on!(ui.on_eq_typed, h, |a, i, field, text| {
        use nori_core::settings::BandField;
        let field = [BandField::Frequency, BandField::Gain, BandField::Q][field.clamp(0, 2) as usize];
        a.eq_typed(i.max(0) as u32, field, &text)
    });
    on!(ui.on_eq_band, h, |a, i, pos, gain, q, kind, channel, last| a.eq_band(i.max(0) as u32, nori_core::settings_store::BandPoint { pos, gain_db: gain, q, kind, channel }, last));
    on!(ui.on_eq_add, h, |a, pos, gain| a.eq_add(pos, gain));
    on!(ui.on_eq_tool, h, |a, name, i| a.eq_tool(&name, i.max(0) as usize));
    on!(ui.on_eq_autoeq_search, h, |a, q| a.autoeq_search(&q));
    on!(ui.on_eq_autoeq_pick, h, |a, i| a.autoeq_pick(i.max(0) as usize));
    on!(ui.on_eq_autoeq_download, h, |a| a.autoeq_download());
    on!(ui.on_eq_profile_apply, h, |a, i| a.profile_apply(i.max(0) as usize));
    on!(ui.on_eq_profile_delete, h, |a, i| a.profile_delete(i.max(0) as usize));
    on!(ui.on_eq_profile_save, h, |a, name| a.profile_save(&name));
    on!(ui.on_eq_sized, h, |a, w, hh| {
        let ui = a.ui();
        ui.set_eq_curve_w(w);
        ui.set_eq_curve_h(hh);
        if let Some(p) = a.root.app.settings.current() {
            crate::eq::curve_only(&ui, &p);
        }
    });
}

impl App {
    /// Build the tray menu after switching languages. Its labels are fixed at creation.
    fn window_settings(&mut self) {
        let (shown, language) = self.root.app.settings.in_effect(|p| (p.tray_icon, p.language));
        let language = language.resolve(&nori_core::settings::system_locale_from_env());
        let reworded = language != crate::i18n_gen::language();
        if reworded {
            crate::i18n_gen::set_language(language);
            let ui = self.ui();
            ui.set_greeting(crate::words::listen_now().into());
            ui.set_show_all_text(crate::words::show_all().into());
            ui.set_mixing_label(crate::words::mixing().into());
            ui.set_open_in_browser_text(crate::i18n_gen::tr("Open in browser").into());
            ui.set_copy_link_text(crate::i18n_gen::tr("Copy link").into());
            ui.set_first_run_words(words::first_run());
            let windows = [Some(ui.global::<crate::L10n>()), self.player.as_ref().map(|b| b.global()), self.top.as_ref().map(|b| b.global()), self.caption.as_ref().map(|b| b.global())];
            for l10n in windows.into_iter().flatten() {
                l10n.set_rev(l10n.get_rev().wrapping_add(1));
            }
        }
        if !shown || reworded {
            self.tray = None;
        }
        let Some(mpris) = self.mpris.as_ref().filter(|_| shown && self.tray.is_none()) else { return };
        match mpris.tray(Arc::new(self.compositor.remote()), crate::icon::tray(), words::tray()) {
            Ok(tray) => self.tray = Some(tray),
            Err(e) => nori_core::alog::info(&format!("no tray icon: {e}")),
        }
    }

    /// The window's close button: the window hidden while closing keeps nori playing, else nori quits.
    fn close_window(&self) {
        if self.root.app.settings.in_effect(|p| p.close_keeps_playing) {
            self.compositor.hide_window();
        } else {
            let _ = slint::quit_event_loop();
        }
    }

    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("the window is open while its state is")
    }

    fn on_session(&self, f: impl FnOnce(&Session)) {
        if let Some(s) = &self.session {
            f(s);
        }
    }

    fn drain_inbox(&mut self) {
        while let Ok(m) = self.inbox.try_recv() {
            match m {
                Msg::From(id, m) if self.session.as_ref().is_some_and(|s| s.id == id) => self.take(*m),
                // Left in flight by an earlier session.
                Msg::From(id, m) => {
                    let _ = Opening::keep(&mut self.opening, id, *m);
                }
                m => self.take(m),
            }
        }
    }

    /// Adds the whole page to the queue.
    fn enqueue_page(&self) {
        if !self.page_songs.is_empty() {
            self.on_session(|s| s.enqueue(self.page_songs.clone(), false));
        }
    }

    fn setting_chosen(&mut self, name: &str, i: usize) {
        if name == crate::settings::DOWNLOAD_FOLDER {
            if self.download_location_change.is_some() {
                return;
            }
            let custom = self.root.app.settings.prefs(|p| p.download_folders.selected.is_some());
            if i == 0 && custom {
                self.check_download_location(None);
            } else if i == 1 + usize::from(custom) {
                self.download_location_change = Some(DownloadLocationChange::Checking);
                let tx = self.tx.clone();
                crate::form::pick_folder(move |picked| tx.send(Msg::DownloadFolderPicked(picked)));
            }
            return;
        }
        if name == crate::settings::APPEARANCE {
            self.setting("theme", crate::settings::appearance_theme(i));
            return;
        }
        // The season tiles are the seasons alone; the core's options put Follow before them.
        let i = if name == "season" { i + 1 } else { i };
        let target = Target::of(name);
        let Some(v) = crate::settings::option_value(target, i, &self.facts) else { return };
        match target {
            Target::Device => {
                // The output opens with the engine, so a new device applies from the next start.
                self.root.app.settings.keep_app_value(session::own::DEVICE, v.clone());
                self.facts.device = v;
                self.say(crate::i18n_gen::tr("The new output is used from the next start"), false);
                self.settings_shown();
            }
            Target::Setting(name) => self.setting(name, &v),
        }
    }

    fn check_download_location(&mut self, parent: Option<PathBuf>) {
        let current = self.root.app.settings.prefs(|p| p.download_folders.selected.as_deref().map(Path::new) == parent.as_deref());
        if current {
            return;
        }
        self.download_location_change = Some(DownloadLocationChange::Checking);
        let (root, tx) = (self.root.clone(), self.tx.clone());
        nori_host::spawn("nori-check-download-location", move || {
            let result = root.download_location(parent.as_deref());
            tx.send(Msg::DownloadLocationChecked(parent, result));
        });
    }

    fn download_location_checked(&mut self, parent: Option<PathBuf>, result: std::io::Result<u64>) {
        self.download_location_change = None;
        match result {
            Ok(0) => self.apply_download_location(parent, false),
            Ok(_) => {
                use crate::settings::Tab;
                use nori_core::settings_pages::SettingsPage;
                let ui = self.ui();
                let tab = ui.get_settings_tab().max(0) as usize;
                if ui.get_view() != View::Settings || crate::settings::tabs(&self.facts.rules.settings).get(tab) != Some(&Tab::Page(SettingsPage::Data)) {
                    return;
                }
                self.download_location_change = Some(DownloadLocationChange::Choosing(parent));
                ui.set_download_location_open(true);
            }
            Err(_) => self.say(crate::i18n_gen::tr("Choose a folder nori can write to"), true),
        }
    }

    fn download_location_chosen(&mut self, move_existing: bool) {
        if let Some(DownloadLocationChange::Choosing(parent)) = self.download_location_change.take() {
            self.apply_download_location(parent, move_existing);
        }
    }

    fn apply_download_location(&mut self, parent: Option<PathBuf>, move_existing: bool) {
        self.download_location_change = Some(DownloadLocationChange::Applying { move_existing });
        self.ui().set_download_location_moving(move_existing);
        let (root, tx) = (self.root.clone(), self.tx.clone());
        nori_host::spawn("nori-set-download-location", move || {
            tx.send(Msg::DownloadLocationApplied(root.set_download_location(parent.as_deref(), move_existing)));
        });
    }

    fn say(&self, text: &str, error: bool) {
        self.note_asks.take();
        self.note_for(text, error, "", Duration::from_millis(if error { 5000 } else { 2500 }));
    }

    /// A note with a button answering `asked`, up long enough to be answered.
    fn ask(&self, text: &str, action: &str, asked: Asked) {
        self.note_asks.set(Some(asked));
        self.note_for(text, false, action, Duration::from_secs(8));
    }

    fn note_for(&self, text: &str, error: bool, action: &str, up: Duration) {
        let ui = self.ui();
        ui.set_note(text.into());
        ui.set_note_error(error);
        ui.set_note_action(action.into());
        let weak = self.ui.clone();
        self.note.start(TimerMode::SingleShot, up, move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_note("".into());
                ui.set_note_action("".into());
            }
        });
    }

    /// The note's button: the session's last AutoEQ notice answered, a release's page opened, or a crash's
    /// report.
    fn note_act(&self) {
        match self.note_asks.take() {
            Some(Asked::Curve) => self.on_session(|s| s.curve_answer()),
            Some(Asked::Page(url)) => nori_host::desktop::open_in_browser(&url),
            Some(Asked::Crash(crash)) => {
                let source = self.session.as_ref().map(|s| s.account().client().core().source_report()).unwrap_or_default();
                nori_host::desktop::open_in_browser(&nori_host::desktop::folder::Client::Desktop.crash_issue_link(source, crash));
            }
            None => {}
        }
        let ui = self.ui();
        ui.set_note("".into());
        ui.set_note_action("".into());
    }

    /// The app's data was found damaged, as it opened or as a profile's core did: said until the user
    /// closes it.
    fn show_repair(&self) {
        if let Some(repair) = self.root.app.settings.repair() {
            let ui = self.ui();
            ui.set_standing_note(words::repaired(&repair).into());
            ui.set_standing_note_error(!repair.saved);
        }
    }

    /// The user closed the repair notice.
    fn repair_said(&self) {
        self.ui().set_standing_note("".into());
        self.root.app.settings.repair_said();
    }

    /// Opens `profile` on a thread of its own ([`Msg::Opened`]); `added` says what follows when it was just
    /// added.
    fn open(&mut self, profile: SavedServer, added: Option<AfterAdding>) {
        self.opening = None;
        if let Some(s) = self.session.take() {
            s.close_for(Some(&profile));
        }
        self.follow_sync();
        self.profiles_shown();
        self.waiting = self.kinds().waits(profile.clone()).map(|_| profile.clone());
        if self.waiting.is_some() {
            // The first screen, where its plugin's row installs it or turns it on; one built for an older
            // nori is updated now, and the profile opens once it is (`open_waiting`).
            self.update_plugins();
            return self.choose_provider();
        }
        let id = Session::next_id();
        self.opening = Some(Opening::new(id, OpenThen { profile: profile.id.clone(), added, view: None }));
        let (root, tx, mpris, output) = (self.root.clone(), self.tx.clone(), self.mpris.clone(), self.play_to.clone());
        nori_host::spawn("nori-open", move || {
            // A panic opening it is logged by the hook, and leaves the first screen rather than none.
            let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Session::open(&root, profile, tx.clone(), mpris, output, id)));
            tx.send(Msg::Opened(id, Box::new(opened.unwrap_or_else(|_| Err("it stopped opening".into())))));
        });
    }

    /// Session `id` opened, or why it did not: the one waited for is shown with what it said meanwhile, and
    /// one another open took the place of closes.
    fn opened(&mut self, id: u64, opened: Result<Session, String>) {
        let (opened, then, early) = match Opening::finished(&mut self.opening, id, opened) {
            Opened::Taken { session, then, early } => (session, then, early),
            Opened::Stale(Ok(s)) => return s.close_for(self.root.app.settings.current().and_then(|p| p.active_server().cloned()).as_ref()),
            Opened::Stale(Err(_)) => return,
        };
        let (id, added) = (then.profile, then.added);
        let ui = self.ui();
        match opened {
            Ok(s) => {
                self.art.borrow_mut().of_profile(&id);
                self.show_repair();
                s.check();
                s.update_check(false);
                s.analysis_offer();
                if self.hidden {
                    s.in_sight(false);
                }
                ui.set_volume(s.volume());
                ui.set_downloads(s.rules().downloads);
                // Albums and artists carry seals where songs do, as on Android.
                ui.set_page_can_star(s.rules().stars);
                ui.set_favorites_offered(s.rules().stars);
                let tabs = library_tabs(&s.rules());
                self.library_section = first_library_section(&tabs);
                self.reset_folders();
                ui.set_library_tabs(tabs);
                ui.set_can_shuffle(s.rules().account);
                self.scope_left();
                self.albums_filter = LibraryFilter::default();
                self.albums_facets = None;
                self.songs_filter = LibraryFilter::default();
                self.songs_facets = None;
                self.filter_picking = None;
                self.filter_query.clear();
                ui.set_meta_filter_open(false);
                // The last profile's places are not this one's: Back and Forward start again.
                self.history.clear();
                self.compositor.end_transition();
                self.lists.album_query = None;
                // Reuse is local to one profile, even when two servers share IDs.
                self.lists.albums.clear();
                self.lists.artists.clear();
                self.chosen_artist_source = None;
                ui.set_artist_chosen("".into());
                ui.set_artist_chosen_source("".into());
                ui.set_artist_shelves(ModelRc::default());
                // An import's matches are the last profile's songs: it ends.
                self.import_serial.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                (self.review, self.import_link) = (None, None);
                ui.set_import_progress(-1.0);
                self.session = Some(s);
                self.update_plugins();
                // The last profile's song leaves the screen; the new one's, if it has one, comes with follow.
                self.song_shown(None);
                // The new profile's core has no lyrics view open yet.
                self.lyrics_viewed = false;
                self.queue = None;
                self.home_rows.clear();
                self.home_parts = Default::default();
                self.set_home_filters(Vec::new());
                self.shelves.set_vec(Vec::new());
                ui.set_picks(ModelRc::default());
                ui.set_picks_loaded(false);
                self.playback = Playback::Here;
                self.follow();
                self.jam_shown();
                self.show_view(View::Home, Spot::default());
                self.follow_sync();
                match self.session.as_ref().and_then(|s| s.client.sign_in_due(added)) {
                    Some(offer @ SignInEvent::Offer { .. }) => self.offer_sign_in(offer),
                    Some(SignInEvent::Code) => {
                        self.offer_sign_in(SignInEvent::Offer { ended: false });
                        self.sign_in_code();
                    }
                    Some(SignInEvent::Close) => {}
                    Some(_) => {
                        self.offer_sign_in(SignInEvent::Offer { ended: false });
                        self.sign_in_window();
                    }
                    None => {}
                }
                if !self.account() {
                    // A jam guest's: the host's library, and the jam in the queue panel.
                    ui.set_inspector(Panel::Queue);
                }
                for m in early {
                    self.take(m);
                }
                if let Some(view) = then.view {
                    self.go(view);
                }
            }
            Err(said) => {
                self.choose_provider();
                self.add_on(AddEvent::Unopened { said });
            }
        }
    }

    fn login(&mut self, after: AfterAdding) {
        let ui = self.ui();
        let Some(form) = &self.form else { return };
        let boxes = [ui.get_login_name(), ui.get_login_url(), ui.get_login_user(), ui.get_login_password()].map(|t| t.to_string());
        let prefs = self.root.app.settings.current().unwrap_or_default();
        // The profile as saved now: its scrobbling and account may have changed on the page since it opened.
        let saved = self.editing.as_ref().and_then(|id| prefs.servers.iter().find(|s| &s.id == id)).cloned();
        let draft = form.draft(boxes, saved);
        let ready = self.kinds().server_ready(draft.clone());
        let list = nori_core::settings::ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id };
        let added = self.kinds().adds_profile(list, draft.clone()).then_some(after);
        if let AddDo::Send { .. } = self.add_on(AddEvent::Send { ready, added }) {
            let how = if self.editing.is_some() { SignIn::Edited } else { SignIn::Added };
            let (root, tx) = (self.root.clone(), self.tx.clone());
            std::thread::spawn(move || tx.send(Msg::LoggedIn(session::check_login(&root, draft, how))));
        }
    }

    /// What is done to the form ([`crate::form::Form`]), while it shows.
    fn on_form(&mut self, act: impl FnOnce(&mut crate::form::Form, &AppWindow, &Path)) {
        let ui = self.ui();
        let data = self.root.data().to_path_buf();
        if let Some(form) = &mut self.form {
            act(form, &ui, &data);
        }
    }

    /// Takes `event` on the pages of adding a profile and shows where that leaves them.
    fn add_on(&mut self, event: AddEvent) -> AddDo {
        let then = self.add.on(event);
        let ui = self.ui();
        ui.set_login_choosing(self.add.choosing());
        ui.set_login_busy(self.add.busy());
        ui.set_login_error(self.add.failure().map_or("", words::add_failure).into());
        self.plugged.choosing = self.add.choosing() && ui.get_view() == View::Login;
        then
    }

    /// Takes `event` on the account sheet and shows where that leaves it; false for an answer not to send.
    fn sign_in_on(&mut self, event: SignInEvent) -> bool {
        let send = self.sign_in.on(event);
        if self.sign_in.shown == SignInShown::Closed {
            // The plugin goes back to the profile in use.
            self.apart = None;
        }
        if !self.sign_in.checks_code() {
            self.code = None;
        }
        let ui = self.ui();
        ui.set_signin_open(self.sign_in.shown != SignInShown::Closed);
        ui.set_signin_busy(self.sign_in.busy());
        ui.set_signin_ended(self.sign_in.shown == SignInShown::Offered { ended: true });
        let (step, code, expired) = match &self.sign_in.shown {
            SignInShown::Code { code, expired } => (true, code.as_ref(), *expired),
            _ => (false, None, false),
        };
        let link = code.filter(|_| self.sign_in.checks_code()).map_or("", |c| c.url.as_str());
        if ui.get_signin_link() != link {
            ui.set_signin_link_note("".into());
        }
        ui.set_signin_link(link.into());
        ui.set_signin_code_step(step);
        ui.set_signin_code(code.map_or("", |c| c.code.as_str()).into());
        ui.set_signin_code_expired(expired);
        let error = match &self.sign_in.attempt {
            nori_core::providers::flow::SignInAttempt::Failed { result } if step => words::code_failed(result),
            nori_core::providers::flow::SignInAttempt::Failed { result } => words::sign_in_failed(result),
            _ => String::new(),
        };
        ui.set_signin_error(error.into());
        send
    }

    /// The account sheet's code step: a new code asked for, shown and checked while the step shows.
    fn sign_in_code(&mut self) {
        let Some(account) = self.sheet_account() else { return };
        let client = account.client().clone();
        if !self.sign_in_on(SignInEvent::Code) {
            return;
        }
        self.codes += 1;
        let heard = CodeHeard { account, tx: self.tx.clone(), code: self.codes };
        self.code = Some((self.codes, client.sign_in_with_code(Arc::new(heard))));
    }

    fn open_sign_in_link(&self, url: SharedString) {
        if url.is_empty() {
            return;
        }
        let ui = self.ui();
        if url == ui.get_scrobbler_page() {
            ui.set_scrobbler_link_note("".into());
        } else {
            ui.set_signin_link_note("".into());
        }
        let tx = self.tx.clone();
        let url = url.to_string();
        nori_host::desktop::open_in_browser_then(url.clone(), move |opened| {
            if !opened {
                tx.send(Msg::SignInBrowserFailed(url));
            }
        });
    }

    fn copy_signin_link(&self) {
        let ui = self.ui();
        let link = if ui.get_signin_code_step() { ui.get_signin_link() } else { ui.get_signin_page_url() };
        if !link.is_empty() {
            ui.set_signin_link_note(self.copy_link_feedback(link));
        }
    }

    fn copy_link_feedback(&self, link: SharedString) -> SharedString {
        if self.compositor.copy(link.into()).is_ok() { crate::i18n_gen::tr("Link copied").into() } else { crate::i18n_gen::tr("Couldn’t copy the link").into() }
    }

    fn copy_code(&self) {
        if let SignInShown::Code { code: Some(c), .. } = &self.sign_in.shown {
            self.copy(c.code.clone(), words::code_copied());
        }
    }

    /// Goes to `view`, at its top: a step Back returns from.
    fn go(&mut self, view: View) {
        self.moved(Where::View(view));
        self.show_view(view, Spot::default());
    }

    /// Where the window is now.
    fn here(&self) -> Where {
        let ui = self.ui();
        if let Some(scope) = &self.scope {
            if let Some(view) = scope_view_of(ui.get_view()) {
                return Where::Scope(scope.page.clone(), view);
            }
            return Where::Page(scope.page.clone());
        }
        match ui.get_view() {
            View::Artists if !ui.get_artist_chosen().is_empty() => Where::Artist {
                id: ui.get_artist_chosen().into(),
                source: self.chosen_artist_source.clone(),
            },
            View::Downloads => Where::Downloads(self.downloads_kind),
            View::Search => Where::Search(ui.get_search_query().into(), self.search_kind()),
            View::Settings => Where::Settings(ui.get_settings_tab(), ui.get_settings_query().into()),
            View::Equalizer => Where::Equalizer(ui.get_eq_panel()),
            View::Shelf => Where::Shelf(ui.get_shown_shelf()),
            View::Page => self.page_ask.clone().map_or(Where::View(View::Home), Where::Page),
            View::Folders => self.folders.selected().cloned().map_or(Where::View(View::Folders), Where::Folder),
            view => Where::View(view),
        }
    }

    // The hand already gave the outgoing page its direction. Leave the new
    // page at its final position so controls are clickable throughout the fade.
    fn transition_to(&self, to: View) {
        let ui = self.ui();
        let from = ui.get_view();
        let motion = ui.global::<Motion>();
        if motion.get_reduced() || !ui.get_pages_shown() || ui.get_dialog_open() || ui.get_search_preview_shown()
            || matches!(from, View::Import | View::Login) || matches!(to, View::Import | View::Login)
        {
            self.compositor.end_transition();
            return;
        }
        self.compositor.transition(Duration::from_millis(motion.get_fade_in().max(0) as u64));
    }

    /// `to` is about to show: where the window is goes into the history, as it was left.
    fn moved(&mut self, to: Where) {
        let ui = self.ui();
        if self.history.moved(self.here(), Spot::of(&ui), &to) {
            self.transition_to(to.view());
        }
        // Links in Now Playing leave it only after we have saved its panel.
        ui.set_full_player(false);
        self.uncover();
    }

    /// A panel covering the window (a narrow one) gives way wherever the window goes, so what it goes to shows.
    fn uncover(&self) {
        let ui = self.ui();
        if ui.get_panel_covers() && ui.get_inspector() != Panel::None {
            ui.set_inspector(Panel::None);
        }
    }

    /// Shows `place` as it was left at `at`.
    fn show_where(&mut self, place: Where, at: Spot) {
        let ui = self.ui();
        self.uncover();
        at.restore_player(&ui);
        self.transition_to(place.view());
        match place {
            Where::Artist { id, source } => {
                if ui.get_view() != View::Artists {
                    self.show_view(View::Artists, at);
                } else {
                    self.start_at(at);
                }
                if ui.get_artist_chosen().as_str() != id || self.chosen_artist_source != source {
                    self.choose_artist(id, source);
                }
            }
            Where::Downloads(kind) => {
                self.downloads_kind = kind;
                self.show_view(View::Downloads, at);
            }
            Where::Scope(page, view) => {
                if !self.scope.as_ref().is_some_and(|s| s.page == page) {
                    self.show_page(page, at);
                }
                if let Some(scope) = &self.scope {
                    let ready = !scope.reading;
                    if !ready || nori_core::browse::songs_views(&scope.summary).contains(&view) {
                        self.show_scope_view(view, ready);
                        self.start_at(at);
                    }
                }
            }
            Where::Search(query, kind) => {
                self.show_view(View::Search, at);
                if ui.get_search_query().as_str() != query {
                    self.search_again(&query);
                }
                if self.search_kind() != kind {
                    if let Some(s) = &self.session {
                        let view = s.search_pick(kind);
                        self.show_search(view);
                    }
                }
            }
            Where::Equalizer(panel) => {
                ui.set_eq_panel(panel);
                self.show_view(View::Equalizer, at);
            }
            Where::Settings(tab, query) => {
                ui.set_settings_query(query.into());
                ui.set_settings_tab(tab);
                self.show_view(View::Settings, at);
            }
            Where::Shelf(index) => {
                ui.set_shown_shelf(index);
                self.show_view(View::Shelf, at);
            }
            Where::View(view) => self.show_view(view, at),
            Where::Page(ask) => self.show_page(ask, at),
            Where::Folder((source, id)) => {
                if self.ui().get_view() != View::Folders {
                    self.show_view(View::Folders, at);
                }
                self.choose_folder(id, source, None);
            }
        }
    }

    /// Shows view `view` as it was left at `at`.
    fn show_view(&mut self, view: View, at: Spot) {
        if view != self.ui().get_view() || self.scope.is_some() {
            self.page_left();
        }
        self.scope_left();
        self.start_at(at);
        // A new page starts unfiltered.
        if !self.find.is_empty() {
            self.find.clear();
            self.ui().set_find_text("".into());
            self.narrowed();
        }
        self.follow_sound_page(view);
        self.plugged.stack.clear();
        self.plugged.choosing &= view == View::Login;
        let ui = self.ui();
        ui.set_failed("".into());
        ui.set_loading(false);
        if ui.get_artist_reading() {
            ui.set_artist_reading(false);
            ui.set_artist_chosen("".into());
        }
        if ui.get_folder_reading() {
            ui.set_folder_reading(false);
        }
        self.want.clear();
        if view == View::Login {
            ui.set_can_cancel_login(self.session.is_some());
            ui.set_view(View::Login);
            self.sync.stop();
            return;
        }
        if is_library_section(view) {
            self.library_section = view;
        }
        ui.set_view(view);
        if view != View::Settings {
            ui.set_settings_query("".into());
            self.sync.stop();
        }
        nori_host::page_shown(&format!("{view:?}"));
        // The search page's field is the top pill's: it takes the keys, but on a search Back returns to with
        // something of it chosen, which the keys move on from.
        if let Some(top) = &self.top {
            if view == View::Search && at.chosen.is_none() {
                top.invoke_focus_search();
            } else {
                top.invoke_end_search();
            }
        }
        if view == View::Search && at.chosen.is_some() {
            ui.invoke_take_keys();
        }
        if view == View::Search && self.top.as_ref().is_none_or(|t| t.get_search_text().trim().is_empty()) {
            self.search_edited("");
        }
        // These views draw one list: the last view's goes.
        if matches!(view, View::Songs | View::Favorites | View::History | View::Downloads) {
            self.songs.clear();
            self.show_songs();
        }
        self.read_view(view, true);
    }

    /// Reads what `view` shows, where it is scrolled to and narrowed by left as they are.
    fn read_view(&mut self, view: View, reuse: bool) {
        let ui = self.ui();
        let req = match view {
            View::Home => {
                self.look_for_offer();
                self.home_req()
            }
            View::Albums => {
                self.album_order = AlbumOrder::saved(self.root.app.settings.current().unwrap_or_default().list_prefs, self.session.as_ref().is_some_and(|s| s.rules().indexed));
                self.show_album_sorts();
                self.load_facets_if_needed(true);
                self.album_pages.reset();
                let (order, favorites, filter) = (self.album_order, self.albums_favorites, self.locked(&self.albums_filter));
                self.album_pages.ask().map(|offset| Req::Page(PageAsk::Albums { order, offset, favorites, filter: filter.clone() }))
            }
            View::Shelf => self.row_open(),
            View::Artists => {
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                self.artist_sort = nori_core::browse::artist_sort_saved(lists.clone());
                self.artist_reversed = nori_core::browse::sort_reversed_saved(lists, nori_core::browse::SortedList::Artists);
                self.show_artist_sorts();
                Some(self.artists_req())
            }
            View::All => {
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                // A new shuffle each time the page opens; its refreshes keep it.
                self.library_seed = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), 0);
                self.library_sort = nori_core::browse::library_sort_saved(lists.clone());
                self.library_reversed = nori_core::browse::sort_reversed_saved(lists, SortedList::Library);
                self.show_library_sorts();
                Some(self.library_req())
            }
            View::Playlists => {
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                self.playlist_sort = nori_core::browse::playlist_sort_saved(lists.clone());
                self.playlist_reversed = nori_core::browse::sort_reversed_saved(lists, nori_core::browse::SortedList::Playlists);
                self.show_playlist_sorts();
                Some(Req::Page(PageAsk::Playlists))
            }
            View::Favorites => {
                // The favorites come whole.
                self.song_pages.end();
                Some(Req::Page(PageAsk::Favorites))
            }
            View::Songs => {
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                self.song_sort = nori_core::browse::song_sort_saved(lists.clone());
                self.song_reversed = nori_core::browse::sort_reversed_saved(lists, nori_core::browse::SortedList::Songs);
                self.load_facets_if_needed(false);
                self.read_songs();
                None
            }
            View::Genres => {
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                self.genre_sort = nori_core::browse::genre_sort_saved(lists.clone());
                self.genre_reversed = nori_core::browse::sort_reversed_saved(lists, nori_core::browse::SortedList::Genres);
                self.show_genre_sorts();
                Some(Req::Page(PageAsk::Genres))
            }
            View::Decades => Some(Req::Page(PageAsk::Decades)),
            View::Folders => Some(Req::Page(PageAsk::Folders)),
            View::Search => Some(Req::Page(PageAsk::Browse)),
            View::History => {
                self.history_pages.reset();
                self.history_pages.ask().map(|after| Req::Page(PageAsk::History(after)))
            }
            View::Downloads => {
                self.downloads_finished = None;
                Some(Req::Page(PageAsk::Downloads))
            }
            View::Stats => {
                (self.stats_period, self.stats_source, self.stats_server) = (nori_core::browse::StatsPeriod::OPENED, nori_core::browse::StatsSource::Device, None);
                ui.set_stats_sources(words_model(nori_core::browse::StatsSource::ALL.map(words::stats_source)));
                ui.set_stats_periods(words_model(nori_core::browse::StatsPeriod::ALL.map(words::stats_period)));
                ui.set_stats_ready(false);
                Some(self.stats_req())
            }
            View::Settings => {
                self.refresh_sync();
                self.settings_shown();
                self.on_session(|s| s.facts());
                None
            }
            View::Equalizer => {
                self.settings_shown();
                None
            }
            View::Licences => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                ui.set_sub_title(words::licences().into());
                ui.set_licence_close(words::close().into());
                ui.set_sub_rows(crate::settings::licence_rows(&prefs, &self.facts, crate::look::Today::now()));
                None
            }
            View::HomeRows => {
                ui.set_sub_title(crate::settings::tab_name(crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::HomeRows)).into());
                self.settings_shown();
                None
            }
            // Each time it opens, what was paid elsewhere (a monthly payment, another device).
            View::Support => {
                // Shown in Settings' column, beside its rail with Support raised.
                if let Some(t) = crate::settings::tabs(&self.facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Support) {
                    ui.set_settings_tab(t as i32);
                }
                self.support_shown();
                self.support_refresh();
                None
            }
            _ => None,
        };
        if let Some(r) = req {
            // The retained list is ready immediately. Refresh in the background
            // without replacing visible cards with a loading sketch.
            let ready = reuse && match &r {
                Req::Page(PageAsk::Albums { order, favorites, filter, .. }) => {
                    self.lists.album_query.as_ref().is_some_and(|(o, f, q)| (o, f, q) == (order, favorites, filter))
                        && !self.lists.albums.is_empty()
                }
                Req::Page(PageAsk::Artists) => !self.lists.artists.is_empty(),
                _ => false,
            };
            if ready { self.request(r); } else { self.load(r); }
        }
    }

    fn load(&mut self, req: Req) {
        if self.session.is_none() { return; }
        let ui = self.ui();
        let parts = sketch(&req);
        if matches!(req, Req::Page(PageAsk::Artist(..))) && ui.get_view() == View::Artists {
            ui.set_artist_reading(true);
            ui.set_artist_sketch(ModelRc::new(VecModel::from(parts)));
        } else if let Req::Page(PageAsk::Folder(id, source)) = &req {
            if ui.get_view() == View::Folders {
                // A folder shown already, read ahead, is read again behind what it shows.
                let shown = self.folders.loaded.contains_key(&(source.clone(), id.clone()));
                if !shown && self.folders.selected().is_some_and(|(s, i)| i == id && s == source) {
                    ui.set_folder_reading(true);
                    ui.set_folder_sketch(ModelRc::new(VecModel::from(parts)));
                }
            } else if !parts.is_empty() {
                ui.set_loading(true);
                ui.set_sketch(ModelRc::new(VecModel::from(parts)));
            }
        } else if !parts.is_empty() || matches!(req, Req::Page(PageAsk::LibraryShelves { .. } | PageAsk::Browse)) {
            ui.set_loading(true);
            ui.set_sketch(ModelRc::new(VecModel::from(parts)));
        }
        self.request(req);
    }

    fn request(&mut self, req: Req) {
        let Some(s) = &self.session else { return };
        if !self.want.contains(&req) {
            self.want.push(req.clone());
        }
        s.load(req);
    }

    fn set_home_filters(&mut self, filters: Vec<nori_core::home::HomeFilter>) {
        if self.home_filters == filters {
            return;
        }
        let mut labels = Vec::<SharedString>::new();
        if !filters.is_empty() {
            labels.push(words::all().into());
            labels.extend(filters.iter().map(|f| f.label.as_str().into()));
        }
        self.home_filters = filters;
        self.ui().set_home_filters(ModelRc::new(VecModel::from(labels)));
        let index = self.selected_home.as_ref().and_then(|f| self.home_filters.iter().position(|v| v == f));
        if let Some(i) = index {
            self.ui().set_home_filter(i as i32 + 1);
        } else {
            self.select_home(0);
        }
    }

    fn select_home(&mut self, index: usize) {
        let filter = index.checked_sub(1).and_then(|i| self.home_filters.get(i)).cloned();
        if self.selected_home == filter {
            return;
        }
        self.selected_home = filter.clone();
        self.ui().set_home_filter(index as i32);
        self.filtered_home = None;
        if let Some(filter) = filter {
            if let Some(session) = &self.session {
                session.load(Req::FilteredHome(filter));
            }
        }
        self.show_home();
    }

    fn show_home(&mut self) {
        let shown = match (&self.selected_home, &self.filtered_home) {
            (Some(filter), None) => HomeShown {
                shelves: vec![Shelf { title: filter.label.as_str().into(), loaded: false, ..Default::default() }],
                songs: vec![Vec::new()],
                rows: vec![None],
            },
            (_, parts) => home_shown(parts.as_ref().unwrap_or(&self.home_parts), &self.home_rows, |at| self.shelves.row_data(at)),
        };
        put_shelves(&self.shelves, shown.shelves);
        self.shelf_songs = shown.songs;
        self.shelf_rows = shown.rows;
    }

    /// Home's read: the shelves of the rows the profile shows, drawn anew when those changed.
    fn home_req(&mut self) -> Option<Req> {
        let rows = self.session.as_ref()?.home_rows();
        if rows != self.home_rows {
            self.home_parts = (home_shelves(&rows).into_iter().map(|s| (s, Vec::new())).collect(), Vec::new(), (0..rows.len() as u32).map(|at| HomePlace::Row { at }).collect());
            self.home_rows = rows.clone();
            self.show_home();
        }
        Some(Req::Home(rows))
    }

    /// Opens the page of `card` (an album's, artist's or playlist's), which shows what the card knew until
    /// it is read, as Android's pages do.
    fn open_card(&mut self, card: Card) {
        let Some(ask) = card_page(&card) else { return };
        self.remember_card(card);
        self.open_page(ask);
    }

    fn remember_card(&mut self, card: Card) {
        self.known.retain(|c| (c.kind, &c.id) != (card.kind, &card.id));
        self.known.push_back(card);
        if self.known.len() > KNOWN_CARDS {
            self.known.pop_front();
        }
    }

    fn open_page(&mut self, ask: PageAsk) {
        if self.ui().get_view() == View::Search {
            self.search_used();
        }
        self.moved(Where::Page(ask.clone()));
        self.show_page(ask, Spot::default());
    }

    /// The page shown is left: no dialog or menu opened over it stays open over the next.
    fn page_left(&mut self) {
        // The Folders tree's arrows are read only while it shows.
        if let Some(s) = &self.session {
            s.read_ahead(Vec::new());
        }
        self.compositor.page_changing();
        if matches!(self.download_location_change, Some(DownloadLocationChange::Choosing(_))) {
            self.download_location_change = None;
        }
        self.ui().invoke_close_dialogs();
        self.compositor.close_menus();
        if self.plugged.dialog.is_some() {
            self.plugin_act(crate::settings::PluginAct::DeviceClose);
        }
        if self.sign_in.shown != SignInShown::Closed {
            self.sign_in_on(SignInEvent::Close);
        }
    }

    /// The next page or tab shown starts at `at`: a new one at the top with nothing chosen.
    fn start_at(&self, at: Spot) {
        let ui = self.ui();
        ui.global::<Motion>().set_history_arriving(self.compositor.transitioning());
        at.start(&ui);
    }

    /// Shows page `ask` as it was left at `at`, the way back already kept ([`History`]).
    fn show_page(&mut self, ask: PageAsk, at: Spot) {
        self.page_left();
        self.scope_left();
        self.start_at(at);
        if !self.find.is_empty() {
            self.find.clear();
            self.ui().set_find_text("".into());
            self.narrowed();
        }
        let ui = self.ui();
        self.page_songs.clear();
        self.page_songs_all = false;
        let (fetch, page) = match &ask {
            PageAsk::Album(id, source) => (Fetch::Album(id.clone(), source.clone()), PageShown::Album),
            PageAsk::Artist(id, source) => (Fetch::Artist(id.clone(), source.clone()), PageShown::Artist),
            PageAsk::Playlist(id, at) => (Fetch::Playlist(id.clone(), at.clone()), PageShown::Playlist { editable: None, imported: false, order: None }),
            PageAsk::Mix(id) => (Fetch::Mix(id.clone()), PageShown::Mix(None)),
            PageAsk::Genre(name) => (Fetch::Genre(name.clone()), PageShown::Songs),
            PageAsk::Decade(start) => (Fetch::Decade(*start), PageShown::Songs),
            PageAsk::Folder(id, source) => (Fetch::Folder(id.clone(), source.clone()), PageShown::Songs),
            PageAsk::DownloadedAlbum(id, source) => (Fetch::DownloadedAlbum(id.clone(), source.clone()), PageShown::Album),
            PageAsk::DownloadedArtist { id, name, source } => (Fetch::DownloadedArtist { id: id.clone(), name: name.clone(), source: source.clone() }, PageShown::Artist),
            PageAsk::DownloadedPlaylist { id, source, mixed } => (Fetch::DownloadedPlaylist { id: id.clone(), source: source.clone(), mixed: *mixed }, PageShown::Playlist { editable: None, imported: false, order: None }),
            _ => return,
        };
        nori_host::page_shown(&ask.shown());
        self.page_ask = Some(ask.clone());
        (self.page_fetch, self.page) = (Some(fetch), Some(page));
        self.want.clear();
        ui.set_page_id(match &ask {
            PageAsk::Album(id, _) | PageAsk::Artist(id, _) | PageAsk::Playlist(id, _) | PageAsk::Mix(id) | PageAsk::Genre(id) | PageAsk::Folder(id, _) | PageAsk::DownloadedAlbum(id, _) | PageAsk::DownloadedArtist { id, .. } | PageAsk::DownloadedPlaylist { id, .. } => id.as_str().into(),
            _ => "".into(),
        });
        ui.set_page_mixed(matches!(&ask, PageAsk::Playlist(_, PlaylistAt::Device) | PageAsk::DownloadedPlaylist { mixed: true, .. }));
        ui.set_page_source(match &ask {
            PageAsk::Album(_, source) | PageAsk::DownloadedAlbum(_, source) | PageAsk::Artist(_, source) | PageAsk::DownloadedArtist { source, .. } | PageAsk::Playlist(_, PlaylistAt::Source { source }) | PageAsk::DownloadedPlaylist { source, .. } | PageAsk::Folder(_, source) => card_source(source),
            _ => SharedString::default(),
        });
        ui.set_page_kind(match &ask {
            PageAsk::Album(..) | PageAsk::DownloadedAlbum(..) => PageLayout::Album,
            PageAsk::Artist(..) | PageAsk::DownloadedArtist { .. } => PageLayout::Artist,
            _ => PageLayout::List,
        });
        ui.set_page_mix(matches!(ask, PageAsk::Mix(_)));
        ui.set_page_genre(matches!(ask, PageAsk::Genre(_)));
        // A playlist's seal, until it is read: kept on the account or on this device (the core's), as on Android.
        ui.set_page_seals(matches!(ask, PageAsk::Playlist(..)) && self.account());
        ui.set_page_title("".into());
        ui.set_page_sub("".into());
        ui.set_page_sub_awaited(ask.reading().is_some_and(nori_core::sketch::head_line_awaited));
        ui.set_page_sub_artist("".into());
        ui.set_page_caption("".into());
        ui.set_page_art("".into());
        ui.set_page_covers(ModelRc::default());
        ui.set_page_acts(ModelRc::default());
        ui.set_page_can_save(false);
        ui.set_page_editable(false);
        ui.set_page_sorts(ModelRc::default());
        ui.set_page_songs(ModelRc::default());
        ui.set_page_filling(false);
        ui.set_page_shelves(ModelRc::default());
        ui.set_page_bio("".into());
        ui.set_page_links(ModelRc::default());
        ui.set_page_similar(ModelRc::default());
        (self.page_tint, self.page_tint_asked) = (None, None);
        self.page_colours(None);
        if let Some(c) = self.known.iter().rev().find(|c| card_page(c).as_ref() == Some(&ask)).cloned() {
            self.show_known(&c);
        }
        // A mix opens on its tile's name, covers and colors until its songs are read, as on Android.
        if let Some(t) = self.mixes.iter().find(|t| matches!(&ask, PageAsk::Mix(id) if *id == t.id)).cloned() {
            ui.set_page_title(words::mix_name(t.name).into());
            ui.set_page_covers(ModelRc::new(VecModel::from(t.covers.iter().map(SharedString::from).collect::<Vec<_>>())));
            self.set_page_art(t.covers.first().cloned());
        }
        self.follow_sound_page(View::Page);
        ui.set_view(View::Page);
        self.sync.stop();
        ui.set_failed("".into());
        self.mirror();
        let about = match &ask {
            PageAsk::Artist(id, source) => Some(PageAsk::ArtistAbout(id.clone(), source.clone())),
            _ => None,
        };
        // A genre's or a decade's page with an offline index opens as it will stand, rather than under an album's
        // head until its answer.
        match self.session.as_ref().filter(|s| s.rules().indexed).and_then(|_| Scope::opening(ask.clone())) {
            Some(scope) => {
                self.scope_open(scope);
                self.request(Req::Page(ask));
            }
            None => self.load(Req::Page(ask)),
        }
        // After the page: a provider answers both from one read of the artist.
        if let Some(about) = about {
            self.load(Req::Page(about));
        }
    }

    /// The page's head as card `c` knew it ([`known_head`]), in its cover's colors.
    fn show_known(&mut self, c: &Card) {
        known_head(&self.ui(), c);
        self.set_page_art(Some(c.art.to_string()).filter(|a| !a.is_empty()));
    }

    /// The cover lends the page its colors.
    fn page_colours(&mut self, c: Option<&CoverColours>) {
        self.page_cover = c.cloned();
        self.repaint();
    }

    /// Cross-fades the window backdrop to this cover's wash (into the hidden layer; app.slint animates), and
    /// dresses Now Playing in its colors.
    fn now_colours(&mut self, art: &str, c: Option<&CoverColours>) {
        if self.backdrop.as_deref() == Some(art) && c.is_some() {
            return;
        }
        let Some(c) = c else {
            self.backdrop = None;
            self.now_cover = None;
            self.repaint();
            return;
        };
        self.backdrop = Some(art.to_string());
        self.wash_to(c, WASH_FADE);
        self.now_cover = Some(c.clone());
        #[cfg(target_os = "macos")]
        if let Some(w) = self.session.as_ref().and_then(|s| s.widgets.as_ref()) {
            w.player_changed(self.now_cover.clone(), self.compositor.system_dark());
        }
        self.repaint();
    }

    /// Cross-fades the window backdrop to `c`'s wash on the paper worn, over `fade`.
    fn wash_to(&self, c: &CoverColours, fade: Duration) {
        let ui = self.ui();
        let on_b = !ui.get_wash_on_b();
        let dyed = self.dyed_wash(c).unwrap_or_default();
        if on_b {
            ui.set_wash_b(dyed);
        } else {
            ui.set_wash_a(dyed);
        }
        ui.set_wash_fade(fade.as_millis() as i64);
        ui.set_wash_on_b(on_b);
    }

    /// What was dyed on the paper worn before, dyed on the one worn now, with the page's colors.
    fn dye_again(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(w) = self.session.as_ref().and_then(|s| s.widgets.as_ref()) {
            w.theme_changed(self.compositor.system_dark());
        }
        if let Some(c) = &self.now_cover {
            self.wash_to(c, FADE);
        }
        if self.ui().get_picks_loaded() {
            self.show_picks();
        }
    }

    /// A cover's wash on the season's paper, as its page is dyed; none where pages wear no cover.
    fn dyed_wash(&self, c: &CoverColours) -> Option<Image> {
        let prefs = self.root.app.settings.effective().unwrap_or_default();
        crate::look::dye(&prefs, self.compositor.system_dark(), crate::look::Today::now(), c).map(|d| wash(c, &d))
    }

    /// The look of the page the app is on: the season's, or a cover's.
    fn page_look(&self) -> crate::look::Look {
        let ui = self.ui();
        let prefs = self.root.app.settings.effective().unwrap_or_default();
        let (dark, today) = (self.compositor.system_dark(), crate::look::Today::now());
        let cover = if ui.get_full_player() {
            self.now_cover.as_ref()
        } else if self.shows() == View::Page {
            self.page_cover.as_ref()
        } else {
            None
        };
        match cover {
            Some(c) => crate::look::cover(&self.root.app, &prefs, dark, today, c),
            None => crate::look::plain(&self.root.app, &prefs, dark, today),
        }
    }

    /// Dresses every window in the page's look, cross-fading from the one worn unless motion is reduced.
    fn repaint(&mut self) {
        let want = self.page_look();
        let prefs = self.root.app.settings.effective().unwrap_or_default();
        self.ui().set_covers_tint(prefs.theme.covers_tint_pages());
        let papers = crate::look::papers(&prefs, self.compositor.system_dark(), crate::look::Today::now());
        let paper_changed = self.dyed_on.replace(papers.clone()).is_some_and(|before| before != papers);
        // nori's Motion setting, as on Android: animations run unless it asks for less.
        let motion = prefs.motion;
        let reduced = motion != nori_core::settings::Motion::Full;
        self.still = motion == nori_core::settings::Motion::Eink;
        self.advancing();
        self.ui().global::<Motion>().set_reduced(reduced);
        if let Some(p) = &self.player {
            p.global::<Motion>().set_reduced(reduced);
        }
        if let Some(t) = &self.top {
            t.global::<Motion>().set_reduced(reduced);
        }
        if paper_changed {
            self.dye_again();
        }
        match self.look.clone() {
            Some(now) if now != want && !reduced => {
                let from = self.fade.shown.clone().unwrap_or(now);
                self.fade.start(from);
                let me = self.me.clone();
                self.fade.timer.start(TimerMode::Repeated, Duration::from_millis(16), move || me.with(|a| a.fade_step()));
            }
            Some(now) if now == want => return,
            _ => {
                self.fade.timer.stop();
                self.paint(&want);
                self.fade.shown = Some(want.clone());
            }
        }
        self.look = Some(want);
    }

    fn fade_step(&mut self) {
        let Some(want) = self.look.clone() else { return };
        let (look, done) = self.fade.at(&want);
        self.paint(&look);
        self.fade.shown = Some(look);
        if done {
            self.fade.timer.stop();
        }
    }

    fn paint(&self, look: &crate::look::Look) {
        look.paint(&self.ui());
        if let Some(p) = &self.player {
            look.paint_pill(p);
        }
        if let Some(t) = &self.top {
            look.paint_pill(t);
        }
        if let Some(c) = &self.caption {
            look.paint(c);
        }
        self.compositor.set_page_colour(look.page(), look.pill_idle_icon());
    }

    fn data(&mut self, req: Req, r: Result<Data, String>) {
        let ui = self.ui();
        if let Req::FilteredHome(filter) = &req {
            if self.selected_home.as_ref() != Some(filter) {
                return;
            }
            match r {
                Ok(Data::Home(HomePart::Shelves(home))) => {
                    self.filtered_home = Some((Vec::new(), home.feed, home.places));
                    self.show_home();
                }
                Err(e) => {
                    self.select_home(0);
                    self.say(&e, true);
                }
                _ => {}
            }
            return;
        }
        if let Req::Page(PageAsk::Albums { order, favorites, filter, .. }) = &req {
            if (*order, *favorites, filter) != (self.album_order, self.albums_favorites, &self.locked(&self.albums_filter)) {
                return;
            }
        }
        // A genre's or a decade's page opened before its answer waits for it whatever list it shows, what stands in
        // for that list kept until the list is read.
        let awaited = self.scope.as_ref().is_some_and(|s| s.reading && req == Req::Page(s.page.clone()));
        let shown = self.want.contains(&req) || awaited;
        if shown && matches!(req, Req::Page(PageAsk::Artist(..))) && ui.get_view() == View::Artists {
            ui.set_artist_reading(false);
        } else if let Req::Page(PageAsk::Folder(id, source)) = &req {
            let key = (source.clone(), id.clone());
            // The reading ahead waits for folders opened; it goes on once they came, or failed.
            if self.folders.loading.remove(&key) && self.folders.loading.is_empty() {
                self.read_ahead();
            }
            if self.folders.selected() == Some(&key) {
                ui.set_folder_reading(false);
            }
        } else if shown && !awaited && !matches!(req, Req::Page(PageAsk::ArtistAbout(..))) {
            ui.set_loading(false);
        }
        let d = match r {
            Ok(d) => d,
            Err(e) => {
                let show_err = match &req {
                    Req::Page(PageAsk::Folder(id, source)) if ui.get_view() == View::Folders => self.folders.selected().is_some_and(|(s, i)| i == id && s == source),
                    _ => true,
                };
                // Its list waited on it: the failure shows in its place.
                if awaited {
                    ui.set_loading(false);
                }
                if self.page_failed(&req) && shown && show_err {
                    ui.set_failed(e.into());
                }
                return;
            }
        };
        match d {
            // A star draws the tiles again from the core (`Msg::Starred`): offline mode's Home keeps none.
            Data::Home(HomePart::Mixes(tiles)) if ui.get_offline_mode() && !tiles.is_empty() => {}
            Data::Home(HomePart::Mixes(tiles)) => {
                // A like reads the tiles again; unchanged, nothing on Home is drawn anew, unless "For you" is still
                // waiting for them (the profile opened again with the same tiles).
                if tiles == self.mixes && ui.get_picks_loaded() {
                    return;
                }
                keep_shown_mosaics(&mut self.art.borrow_mut(), &tiles);
                self.mixes = tiles;
                self.show_picks();
            }
            // Shelves of rows the profile no longer shows are an older read's.
            Data::Home(HomePart::Shelves(home)) if matches!(&req, Req::Home(rows) if *rows == self.home_rows) => {
                for ((shelf, row_songs), items) in self.home_parts.0.iter_mut().zip(home.rows) {
                    let Some(items) = items else { continue };
                    let (fresh, songs) = match items {
                        ShelfItems::Albums { v } => (v.iter().map(album_card).collect(), Vec::new()),
                        ShelfItems::Playlists { v } => (v.iter().map(playlist_card).collect(), Vec::new()),
                        ShelfItems::Songs { v } => (v.iter().map(song_card).collect(), v),
                    };
                    let old = shelf.clone();
                    *shelf = Shelf { cards: cards(moved(Some(&old), fresh).into_iter()), loaded: true, ..old };
                    *row_songs = songs;
                }
                (self.home_parts.1, self.home_parts.2) = (home.feed, home.places);
                self.set_home_filters(home.filters);
                self.show_home();
            }
            Data::Home(HomePart::Shelves(_)) => {}
            Data::Page(got) if matches!(req, Req::Page(PageAsk::HomeRow { .. })) => self.row_page(&req, got),
            Data::Page(PageGot::Albums(v)) => {
                // Pages of the list, each asked for once the one before came full.
                let Req::Page(PageAsk::Albums { order, offset, favorites, filter }) = req else { return };
                if offset == 0 {
                    let query = (order, favorites, filter.clone());
                    if self.lists.album_query.as_ref() != Some(&query) {
                        self.lists.album_query = Some(query);
                        self.lists.albums.clear();
                    }
                }
                let (next, changed) = albums_paged(&mut self.lists.albums, &mut self.album_pages, order.sort, favorites && filter.is_empty(), offset, &v);
                if let Some(next) = next {
                    self.on_session(|s| s.load(Req::Page(PageAsk::Albums { order, offset: next, favorites, filter })));
                }
                if changed || self.lists.albums.is_empty() {
                    self.narrowed();
                }
            }
            // The Library's artists or a genre's or decade's page's, whichever shows.
            Data::Page(PageGot::Artists(_)) if req != self.artists_req() => {}
            Data::Page(PageGot::Artists(v)) => {
                if self.lists.artists == v && !ui.get_artist_chosen().is_empty() {
                    return;
                }
                self.lists.artists = v;
                let ordered = self.ordered_artists();
                self.narrowed();
                // The Artists view opens on its first artist, unless one of these is chosen already (the last
                // profile's is not).
                let chosen = ui.get_artist_chosen();
                if !ordered.iter().any(|a| a.id == chosen.as_str() && a.source == self.chosen_artist_source) {
                    match ordered.first() {
                        Some(first) => self.choose_artist(first.id.clone(), first.source.clone()),
                        None => {
                            ui.set_artist_chosen("".into());
                            ui.set_artist_chosen_source("".into());
                            self.chosen_artist_source = None;
                        }
                    }
                }
            }
            Data::Page(PageGot::Playlists(v)) => {
                self.lists.playlists = v;
                self.narrowed();
            }
            Data::Page(PageGot::LibraryShelves(v)) => {
                if req != self.library_req() {
                    return;
                }
                self.library = v;
                self.narrowed();
            }
            // Songs, Favorites, History and Downloads draw one list: an answer is taken only by its own view.
            Data::Page(PageGot::Favorites(v)) => {
                self.lists.favorite_albums = v.albums.iter().map(album_card).collect();
                self.lists.favorite_artists = v.artists.iter().map(artist_card).collect();
                self.lists.favorite_playlists = v.playlists.iter().map(shared_playlist_card).collect();
                self.show_favorites();
                if ui.get_view() != View::Favorites {
                    return;
                }
                self.songs = v.songs;
                ui.set_more_songs(false);
                self.show_songs();
            }
            Data::Page(PageGot::Songs { songs: v, exhausted }) => {
                let Req::Page(PageAsk::Songs { sort, reversed, favorites, offset, filter }) = req else { return };
                if ui.get_view() != View::Songs || (sort, reversed, favorites, &filter) != (self.song_sort.clone(), self.song_reversed, self.songs_favorites, &self.locked(&self.songs_filter)) {
                    return;
                }
                if !self.song_pages.answered(&offset, (!exhausted).then_some(offset + v.len() as u32)) {
                    return;
                }
                self.songs.truncate(offset as usize);
                self.songs.extend(v);
                ui.set_more_songs(self.song_pages.more());
                self.show_songs();
            }
            Data::Page(PageGot::LibraryFacets(facets)) => {
                let Req::Page(PageAsk::LibraryFacets { albums } | PageAsk::ScopeFacets { albums, .. }) = req else { return };
                // What the Library's Filter offers, or a genre's or decade's page's, whichever shows.
                if req != self.facets_req(albums) {
                    return;
                }
                if albums {
                    self.albums_facets = Some(facets);
                    self.show_album_sorts();
                } else {
                    self.songs_facets = Some(facets);
                    self.show_song_sorts();
                }
                if ui.get_meta_filter_open() && self.filter_for_albums == albums {
                    self.show_meta_filter_dialog();
                }
            }
            // Page details apply only if that page is still shown.
            Data::Page(PageGot::Album(d)) if shown => {
                ui.set_page_starred(self.session.as_ref().is_some_and(|s| s.core.starred_in(d.album.source.clone(), nori_core::client::Starrable::Album, &d.album.id, d.album.starred)));
                ui.set_page_title(d.album.name.as_str().into());
                ui.set_page_sub(d.album.artist.as_str().into());
                ui.set_page_sub_artist(d.album.artist_id.clone().unwrap_or_default().into());
                let mut caption = Vec::new();
                if d.album.year > 0 {
                    caption.push(d.album.year.to_string());
                }
                caption.push(words::songs_caption(d.songs.len(), d.seconds));
                if let Some(q) = d.songs.first().and_then(words::quality) {
                    caption.push(q);
                }
                ui.set_page_caption(caption.join(" · ").into());
                self.set_page_art(d.album.cover_art.clone());
                let moves = self.newer_songs(d.songs);
                self.page_actions(PageKind::Album);
                self.show_page_rows(&moves);
            }
            // The artist chosen beside the Artists list, in its own pane.
            Data::Page(PageGot::Artist(d)) if shown && ui.get_view() == View::Artists => {
                ui.set_artist_name(d.artist.name.as_str().into());
                ui.set_artist_caption(artist_caption(&d).into());
                newer_shelves(ui.get_artist_shelves(), release_shelves(&d), |m| ui.set_artist_shelves(m));
            }
            Data::Page(PageGot::Artist(d)) if shown => {
                ui.set_page_starred(self.session.as_ref().is_some_and(|s| s.core.starred_in(d.artist.source.clone(), nori_core::client::Starrable::Artist, &d.artist.id, d.artist.starred)));
                ui.set_page_title(d.artist.name.as_str().into());
                ui.set_page_sub("".into());
                ui.set_page_caption(artist_caption(&d).into());
                self.set_page_art(d.artist.cover_art.clone().or_else(|| d.albums.first().and_then(|a| a.cover_art.clone())));
                newer_shelves(ui.get_page_shelves(), release_shelves(&d), |m| ui.set_page_shelves(m));
                let moves = self.newer_songs(d.songs);
                self.page_actions(PageKind::Artist);
                self.show_page_rows(&moves);
            }
            Data::Page(PageGot::Playlist(d)) if shown => {
                // Its seal, where it shows one: saved to the account's library, or sealed on this device where
                // the account can't keep it (the core's), as on Android.
                ui.set_page_seals(d.playlist.starred.is_some());
                let listed = d.playlist.starred.unwrap_or(false);
                ui.set_page_starred(self.session.as_ref().is_some_and(|s| s.core.starred_in(d.playlist.source.clone(), nori_core::client::Starrable::Playlist, &d.playlist.id, listed)));
                ui.set_page_title(d.playlist.name.as_str().into());
                let notes = self.root.app.settings.in_effect(|p| p.playlist_notes);
                ui.set_page_sub(nori_core::pages::playlist_description(d.playlist.comment.clone(), notes).unwrap_or_default().into());
                // Filling, as many as its source says, its length still unknown.
                let caption = match (d.songs.is_empty(), d.filling) {
                    (true, _) => String::new(),
                    (false, true) => words::songs(d.total as usize),
                    (false, false) => words::songs_caption(d.total as usize, d.seconds),
                };
                ui.set_page_caption(caption.into());
                self.set_page_art(d.playlist.cover_art.clone());
                // Its songs in the order it was left in, read again with each answer.
                let lists = self.root.app.settings.current().unwrap_or_default().list_prefs;
                let order = nori_core::browse::playlist_song_order_saved(lists, d.playlist.clone());
                let ordered = nori_core::browse::playlist_songs_in_order(&d.songs, order);
                let songs = in_places(d.songs, &ordered.places);
                let shown = PlaylistShown { playlist: d.playlist.clone(), order, places: ordered.places, sorts: ordered.sorts };
                let editable = Some(d.playlist).filter(|p| self.editable(p));
                ui.set_page_editable(editable.is_some());
                let imported = d.imported && editable.is_some();
                self.page = Some(PageShown::Playlist { editable, imported, order: Some(Box::new(shown)) });
                ui.set_page_filling(d.filling);
                let moves = self.newer_songs(songs);
                self.page_actions(PageKind::Playlist { imported });
                self.show_page_sorts();
                self.show_page_rows(&moves);
            }
            Data::Page(PageGot::Mix(m)) if shown => {
                ui.set_page_title(words::mix_name(m.name).into());
                ui.set_page_caption(if m.songs.is_empty() { String::new() } else { words::songs_caption(m.songs.len(), m.seconds) }.into());
                ui.set_page_covers(ModelRc::new(VecModel::from(m.covers.iter().map(SharedString::from).collect::<Vec<_>>())));
                ui.set_page_can_save(self.session.as_ref().is_some_and(|s| s.rules().playlists) && !m.songs.is_empty());
                self.set_page_art(m.covers.first().cloned());
                self.page_songs = m.songs;
                self.page = Some(PageShown::Mix(Some((m.id.clone(), words::mix_name(m.name).to_string()))));
                self.page_actions(PageKind::Mix { refreshable: m.refreshable });
                self.show_page_songs();
            }
            Data::Page(PageGot::Genres(v)) => {
                self.lists.genres = v;
                self.narrowed();
            }
            Data::Page(PageGot::Browse { genres, decades }) if shown => {
                ui.set_search_genres(cards(genres.iter().map(genre_card)));
                ui.set_decades(decade_lines(&decades));
            }
            Data::Page(PageGot::Decades(v)) if shown => {
                self.lists.decades = v;
                self.narrowed();
            }
            Data::Page(PageGot::Decade { songs, summary }) if shown => {
                let Req::Page(PageAsk::Decade(start)) = req else { return };
                self.scope_read(PageAsk::Decade(start), words::decade(start), songs, summary);
            }
            Data::Page(PageGot::Folders(mut v)) => {
                nori_core::pages::order_folders(&mut v, self.folders.descending);
                self.folders.listed(&v);
                self.folders.roots = v;
                let still_root = self.folders.trail.first().is_some_and(|r| self.folders.roots.iter().any(|f| f.id == r.1 && f.source == r.0));
                if !still_root {
                    self.folders.trail.clear();
                    self.folders.songs.clear();
                    if let Some(first) = self.folders.roots.first().cloned() {
                        self.choose_folder(first.id, first.source, None);
                    } else {
                        self.show_chosen_folder();
                    }
                }
                self.show_folders();
            }
            Data::Page(PageGot::Folder(d)) if shown => {
                let Req::Page(PageAsk::Folder(id, source)) = req else { return };
                self.folder_read((source, id), *d);
            }
            Data::Page(PageGot::History(page)) => {
                let Req::Page(PageAsk::History(after)) = req else { return };
                if ui.get_view() != View::History || !self.history_pages.answered(&after, page.next.map(Some)) {
                    return;
                }
                if after.is_none() {
                    self.songs.clear();
                }
                self.songs.extend(page.entries.into_iter().map(|e| e.song));
                ui.set_more_songs(self.history_pages.more());
                self.show_songs();
            }
            Data::Page(PageGot::Stats { page, server }) if shown && ui.get_view() == View::Stats => {
                self.stats_server = server.or(self.stats_server);
                show_stats(&ui, &page, self.stats_server);
            }
            Data::Downloads(d, failures) if ui.get_view() == View::Downloads => {
                self.download_keys = download_sections_shown(&ui, &d.sections, &failures);
                self.downloads_finished = Some(d.sections.finished_count());
                self.downloads_stored = Some(d.stored);
                self.show_downloads();
            }
            Data::DownloadProgress(s, failures) if ui.get_view() == View::Downloads => self.download_keys = download_sections_shown(&ui, &s, &failures),
            Data::Page(PageGot::Genre { songs, summary }) if shown => {
                let Req::Page(PageAsk::Genre(name)) = req else { return };
                self.scope_read(PageAsk::Genre(name.clone()), name, songs, summary);
            }
            Data::Page(PageGot::ArtistAbout(a)) if shown => show_about(&ui, &a),
            Data::Downloads(..) | Data::DownloadProgress(..) | Data::Page(PageGot::Album(_) | PageGot::Artist(_) | PageGot::ArtistAbout(_) | PageGot::Playlist(_) | PageGot::Mix(_) | PageGot::Genre { .. } | PageGot::Browse { .. } | PageGot::Decades(_) | PageGot::Decade { .. } | PageGot::Folder(_) | PageGot::Downloads(_) | PageGot::DownloadProgress(_) | PageGot::Stats { .. }) => {}
        }
    }

    /// Sets the page picture (a mix's first cover). The page wears the colors of the cover `page_tint` keeps:
    /// an album's, artist's or playlist's page keeps those of the first it showed.
    fn set_page_art(&mut self, art: Option<String>) {
        self.ui().set_page_art(art.as_deref().unwrap_or_default().into());
        let item = match &self.page_fetch {
            Some(Fetch::Album(id, _) | Fetch::DownloadedAlbum(id, _) | Fetch::Artist(id, _) | Fetch::DownloadedArtist { id, .. } | Fetch::Playlist(id, _) | Fetch::DownloadedPlaylist { id, .. }) => Some(id.clone()),
            _ => None,
        };
        let tint = nori_look::cover::page_tint(self.page_tint.take(), item, art.clone());
        let worn = tint.cover.clone().unwrap_or_default();
        let c = self.art.borrow().colours.get(&worn).cloned();
        if c.is_some() || tint.cover == art {
            self.page_tint_asked = None;
        } else if self.page_tint_asked.is_none() {
            self.page_tint_asked = self.session.as_ref().and_then(|s| s.cover(CoverKey { id: worn, size: CoverSize::Large }, LARGE_PX, true));
        }
        self.page_tint = Some(tint);
        self.page_colours(c.as_deref());
    }

    /// The list head's glyphs for the page's songs (the core's `page_actions`), how many are not downloaded
    /// read once, and its Shuffle and Play.
    fn page_actions(&mut self, kind: PageKind) {
        use nori_core::menus::{artist_mix_offered, page_actions, DownloadAct, PageAction, SongDownload};
        let Some(s) = &self.session else { return };
        let ids: Vec<nori_core::ItemKey> = self.page_songs.iter().map(nori_core::Keyed::key).collect();
        let states = s.download_states(&ids);
        let missing = states.iter().filter(|d| **d != SongDownload::Done).count();
        let pending = states.iter().filter(|d| **d == SongDownload::Pending).count();
        let rules = s.rules();
        let mix = matches!(&self.page_fetch, Some(Fetch::Artist(id, _)) if artist_mix_offered(&rules, id));
        let shares = rules.share_pages && self.page_shared().is_some();
        let mut acts: Vec<i32> = page_actions(kind, ids.len() as u32, missing as u32, pending as u32, rules.downloads, mix, shares)
            .into_iter()
            .filter_map(|a| match a {
                PageAction::Download { act: DownloadAct::All } => Some(0),
                PageAction::Download { act: DownloadAct::Missing } => Some(1),
                PageAction::Download { act: DownloadAct::Remove } => Some(2),
                PageAction::DownloadEverything => Some(3),
                PageAction::AddToQueue => Some(4),
                PageAction::Refresh => Some(5),
                PageAction::InstantMix => Some(6),
                PageAction::Update => Some(7),
                PageAction::Share => Some(8),
                PageAction::Download { act: DownloadAct::Stop } => Some(9),
                PageAction::Edit => None,
            })
            .collect();
        if matches!(kind, PageKind::Playlist { .. }) && self.page_playlist().is_some_and(|p| nori_core::m3u::local_playlist_id(p.id.clone())) {
            acts.push(10);
        }
        self.ui().set_page_acts(ModelRc::new(VecModel::from(acts)));
        self.hero_shown();
    }

    /// A list head glyph pressed ([`App::page_actions`]'s numbers).
    fn page_act(&mut self, act: i32) {
        let Some(fetch) = self.page_fetch.clone() else { return };
        match act {
            0 | 3 => self.on_session(|s| s.download_later(fetch)),
            1 if matches!(fetch, Fetch::Playlist(..)) => self.on_session(|s| s.download_later(fetch)),
            1 => {
                let Some(s) = &self.session else { return };
                let ids: Vec<nori_core::ItemKey> = self.page_songs.iter().map(nori_core::Keyed::key).collect();
                let states = s.download_states(&ids);
                let missing = self.page_songs.iter().zip(states).filter(|(_, d)| *d != nori_core::menus::SongDownload::Done).map(|(s, _)| s.clone()).collect();
                s.download(missing);
            }
            2 => return self.ask_remove(self.page_songs.iter().map(nori_core::Keyed::key).collect()),
            9 => {
                let Some(s) = &self.session else { return };
                let ids: Vec<nori_core::ItemKey> = self.page_songs.iter().map(nori_core::Keyed::key).collect();
                let states = s.download_states(&ids);
                let pending: Vec<nori_core::ItemKey> = ids.into_iter().zip(states).filter(|(_, d)| *d == nori_core::menus::SongDownload::Pending).map(|(id, _)| id).collect();
                if !pending.is_empty() {
                    s.downloads_stop(&pending);
                }
            }
            4 if matches!(fetch, Fetch::Artist(..)) => self.on_session(|s| s.enqueue_later(fetch, false)),
            4 => self.enqueue_page(),
            5 => self.redraw_mix(),
            7 => return self.sync_playlist(),
            10 => {
                // The file lists the playlist in its own order, whatever order the page shows.
                let own: Vec<Song> = match self.page_order() {
                    Some(o) => in_own_order(self.page_songs.iter().cloned(), &o.places),
                    None => self.page_songs.clone(),
                };
                let Some(text) = self.page_playlist().and_then(|p| nori_core::m3u::export(p, &own)) else {
                    return self.say(words::failed(), true);
                };
                let tx = self.tx.clone();
                nori_host::spawn("nori-export-file", move || {
                    let dialog = rfd::AsyncFileDialog::new().add_filter("M3U", &["m3u8", "m3u"]).set_file_name("playlist.m3u8");
                    let Some(file) = pollster::block_on(dialog.save_file()) else { return };
                    if let Err(e) = std::fs::write(file.path(), text) {
                        tx.send(Msg::Note { text: e.to_string(), error: true });
                    }
                });
                return;
            }
            8 => {
                if let Some((kind, source, id)) = self.page_shared() {
                    let ui = self.ui();
                    let (title, line, cover) = (ui.get_page_title(), ui.get_page_sub(), ui.get_page_art());
                    self.ask_share(kind, source, id, &title, &line, &cover);
                }
                return;
            }
            6 => {
                if let Fetch::Artist(id, source) = fetch {
                    self.on_session(|s| s.play_later(Fetch::ArtistRadio(id, source), false));
                }
            }
            _ => {}
        }
        if act != 5 {
            self.page_head();
        }
        self.mark_playing();
    }

    /// What the page's Share links to: an album, or a playlist a server keeps.
    fn page_shared(&self) -> Option<(nori_core::share::ShareKind, Option<String>, String)> {
        use nori_core::share::ShareKind;
        match self.page_fetch.as_ref()? {
            Fetch::Album(id, source) | Fetch::DownloadedAlbum(id, source) => Some((ShareKind::Album, source.clone(), id.clone())),
            Fetch::Playlist(id, nori_core::sources::PlaylistAt::Source { source }) => Some((ShareKind::Playlist, source.clone(), id.clone())),
            Fetch::DownloadedPlaylist { id, source, mixed: false } => Some((ShareKind::Playlist, source.clone(), id.clone())),
            _ => None,
        }
    }

    /// The list head's glyphs again, after the page's downloads changed.
    fn page_head(&mut self) {
        self.page_actions(match &self.page {
            Some(PageShown::Album) => PageKind::Album,
            Some(PageShown::Artist) => PageKind::Artist,
            Some(PageShown::Mix(Some(_))) => PageKind::Mix { refreshable: true },
            Some(PageShown::Playlist { imported, .. }) => PageKind::Playlist { imported: *imported },
            Some(PageShown::Mix(None) | PageShown::Songs) | None => PageKind::Playlist { imported: false },
        });
    }

    /// Home's "For you": each mix's card on the season's paper dyed with the mix (the core's
    /// `mix_card_colours`), or once its first cover's colors are known with those, as the mix's page wears them.
    fn show_picks(&self) {
        use nori_core::mixes::board::{mix_card_colours, mix_tile_colours};
        let prefs = self.root.app.settings.effective().unwrap_or_default();
        let (dark, today) = (self.compositor.system_dark(), crate::look::Today::now());
        let papers = crate::look::papers(&prefs, dark, today);
        let art = self.art.borrow();
        let picks: Vec<Pick> = self
            .mixes
            .iter()
            .map(|t| {
                let card = mix_card_colours(t.id.clone(), papers.light, papers.dark, papers.dark_theme);
                let (page, ink) = match t.covers.first().and_then(|c| art.colours.get(c)) {
                    Some(c) => {
                        let look = crate::look::cover(&self.root.app, &prefs, dark, today, c);
                        (look.page(), look.ink())
                    }
                    None => (card.page, card.ink),
                };
                Pick {
                    favorite: t.favourites,
                    title: words::mix_name(t.name).into(),
                    covers: ModelRc::new(VecModel::from(t.covers.iter().map(SharedString::from).collect::<Vec<_>>())),
                    seed: colour(mix_tile_colours(t.id.clone())[0]),
                    page: colour(page),
                    ink: colour(ink),
                    id: t.id.as_str().into(),
                }
            })
            .collect();
        let ui = self.ui();
        ui.set_picks(ModelRc::new(VecModel::from(picks)));
        ui.set_picks_loaded(true);
    }

    /// Asks whether another device or app left a queue worth carrying on here, as Home comes into sight.
    fn look_for_offer(&self) {
        let Some(s) = &self.session else { return };
        let (h, tx) = (nori_host::session::Handle::clone(s), self.tx.clone());
        nori_host::spawn("nori-queue-offer", move || {
            let kept = h.queue_offer_kept();
            tx.send(Msg::Offer(kept.clone()));
            let found = h.queue_offer();
            if found != kept {
                tx.send(Msg::Offer(found));
            }
        });
    }

    /// Home's Continue card: the offered song, where it stands in its queue, and its cover.
    fn offer_shown(&self) {
        let ui = self.ui();
        let song = self.offer.shown().filter(|_| !ui.get_offline_mode()).and_then(|o| o.songs.get(o.index as usize).map(|s| (o, s)));
        ui.set_offer_shown(song.is_some());
        if let Some((o, s)) = song {
            ui.set_offer_title(s.title.as_str().into());
            ui.set_offer_line(words::offer_place(&s.artist, o.index as usize + 1, o.songs.len()).into());
            ui.set_offer_art(s.cover_art.clone().unwrap_or_default().into());
        }
    }

    /// The offered queue taken up (played from its song and place) or turned down: either way it is not
    /// offered again.
    fn close_offer(&mut self, take: bool) {
        let (Some(o), Some(s)) = (self.offer.close(), &self.session) else { return };
        s.queue_offer_closed(o, take);
        self.offer_shown();
    }

    /// The mix shown drawn again, then shown anew.
    fn redraw_mix(&self) {
        let (Some(PageShown::Mix(Some((id, _)))), Some(s)) = (&self.page, &self.session) else { return };
        let id = id.clone();
        let (client, core, tx) = (s.client.clone(), s.core.clone(), self.tx.clone());
        nori_host::spawn("nori-mix-redraw", move || {
            nori_core::transport::block_on(client.mix_ensure(id.clone(), true));
            if let nori_core::mixes::board::MixLookup::Ready { sheet } = core.mix_page(id.clone()) {
                tx.send(Msg::Data(Req::Page(PageAsk::Mix(id)), Ok(Data::Page(PageGot::Mix(Box::new(sheet))))));
            }
        });
    }

    /// The mix shown kept on the account as a playlist, named by the core (`saved_mix_name`): "nori <mix>",
    /// counted on when that is taken.
    fn save_mix(&self) {
        let (Some(PageShown::Mix(Some((_, title)))), Some(s)) = (&self.page, &self.session) else { return };
        let title = title.clone();
        let (client, tx) = (s.client.clone(), self.tx.clone());
        let handle = nori_host::session::Handle::clone(s);
        let songs = self.page_songs.clone();
        nori_host::spawn("nori-mix-save", move || {
            use nori_core::cache_policy::{Page, Read};
            let existing = match nori_core::transport::block_on(client.read_now(Read::PlaylistList)) {
                Ok(Page::Playlists { v }) => v.into_iter().map(|p| p.name).collect(),
                _ => Vec::new(),
            };
            let name = nori_core::menus::saved_mix_name(title, existing);
            let note = match handle.playlist_make(name.clone(), songs) {
                Ok(()) => Msg::Playlist { text: words::playlist_created(&name), change: PlaylistChange::Made },
                Err(e) => Msg::Note { text: words::playlist_failed(&words::net_error(&e)), error: true },
            };
            tx.send(note);
        });
    }

    /// The page's Shuffle and Play for the queue it started (the core's `hero_buttons`).
    fn hero_shown(&self) {
        let (Some(fetch), Some(s)) = (&self.page_fetch, &self.session) else { return };
        let ui = self.ui();
        let b = s.page_buttons(&fetch.origin(), ui.get_playing(), ui.get_buffering());
        ui.set_page_shuffle_lit(b.shuffle_lit);
        ui.set_page_pausing(b.pausing);
    }

    /// `songs` as the page's own; where each stood in the songs the page showed, when they are its newer
    /// answer (`pages::newer_places`); none for the page's first.
    fn newer_songs(&mut self, songs: Vec<Song>) -> Vec<Option<u32>> {
        let ids = |v: &[Song]| v.iter().map(|s| s.id.clone()).collect();
        let places = if self.page_songs.is_empty() { Vec::new() } else { nori_core::pages::newer_places(ids(&self.page_songs), ids(&songs)) };
        self.page_songs = songs;
        places
    }

    /// The page's songs as listed: an artist's first few until Show all (`songs_shown`).
    fn show_page_songs(&self) {
        self.show_page_rows(&[]);
    }

    /// Page `page` (a genre's or a decade's, titled `title`) read: its head, Play and Shuffle over its `songs`,
    /// its picture its tile's mosaic on the All page (`ScopeSummary::covers`: four as a mix's, fewer the
    /// first), and the Library's list it was left on locked to it. Without an offline index, or with neither
    /// albums nor artists, its songs alone, as it always listed them.
    fn scope_read(&mut self, page: PageAsk, title: String, songs: Vec<Song>, summary: Option<nori_core::browse::ScopeSummary>) {
        let ui = self.ui();
        ui.set_page_title(title.into());
        ui.set_page_caption(if songs.is_empty() { String::new() } else { words::songs_caption(songs.len(), songs.iter().map(|s| s.duration as u64).sum()) }.into());
        let covers = summary.as_ref().map(|s| s.covers.clone()).unwrap_or_default();
        ui.set_page_covers(ModelRc::new(VecModel::from(covers.iter().map(SharedString::from).collect::<Vec<_>>())));
        self.set_page_art(covers.first().cloned().or_else(|| songs.iter().find_map(|s| s.cover_art.clone())));
        self.page_songs = songs;
        self.page_actions(PageKind::Playlist { imported: false });
        if self.scope.as_ref().is_some_and(|s| s.reading && s.page == page) {
            return self.scope_answered(summary);
        }
        let Some(mut scope) = Scope::of(page, summary) else { return self.show_page_songs() };
        // The page opens with nothing else holding the Library's lists (`show_page` left any before).
        self.scope_left();
        self.swap_library(&mut scope.library);
        let view = scope.view(self.root.app.settings.current().unwrap_or_default().list_prefs);
        self.scope = Some(scope);
        self.show_scope_view(view, true);
    }

    /// A genre's or a decade's page opens before its answer ([`Scope::opening`]): its name over the Library's
    /// lists locked to it, on the one such pages were left on, which stands in for it until then.
    fn scope_open(&mut self, mut scope: Scope) {
        use nori_core::{browse::SongsView, sketch::Reading};
        let ui = self.ui();
        ui.set_page_title(scope.title().into());
        ui.set_scope_reading(true);
        self.swap_library(&mut scope.library);
        let view = nori_core::browse::songs_view_saved(self.root.app.settings.current().unwrap_or_default().list_prefs);
        self.scope = Some(scope);
        // The lists shown are still the Library's: drawn again from the page's, empty until read.
        self.narrowed();
        // Its list is read once the answer says which it offers (`scope_answered`); read now, its pages, each
        // drawn on this thread, held the window still halfway through its fade.
        self.show_scope_view(view, false);
        let reading = match view {
            SongsView::Albums => Reading::Albums,
            SongsView::Artists => Reading::Artists,
            SongsView::Songs => Reading::Songs,
        };
        ui.set_loading(true);
        ui.set_sketch(ModelRc::new(VecModel::from(sketch_of(Some(reading)))));
    }

    /// The answer of the page opened before it came, `summary` its views and counts: the list it offers, read;
    /// without views (no index, or no albums and no artists) its songs alone.
    fn scope_answered(&mut self, summary: Option<nori_core::browse::ScopeSummary>) {
        let ui = self.ui();
        ui.set_scope_reading(false);
        let Some(summary) = summary.filter(|s| !nori_core::browse::songs_views(s).is_empty()) else {
            self.scope_left();
            ui.set_view(View::Page);
            ui.set_loading(false);
            return self.show_page_songs();
        };
        let prefs = self.root.app.settings.current().unwrap_or_default().list_prefs;
        let Some(scope) = self.scope.as_mut() else { return };
        (scope.summary, scope.reading) = (summary, false);
        // Back can restore a different tab from the last one saved for a new page.
        let view = scope_view_of(ui.get_view()).filter(|v| nori_core::browse::songs_views(&scope.summary).contains(v)).unwrap_or_else(|| scope.view(prefs));
        if scope_view_of(ui.get_view()) != Some(view) {
            return self.show_scope_view(view, true);
        }
        // Opened on it already: read where it stands, a place Back returned to kept.
        show_scope_tabs(&ui, &scope.summary);
        self.read_view(ui.get_view(), false);
    }

    /// The Library's lists and Filter given to a genre's or a decade's page for the ones in `aside`, or back.
    fn swap_library(&mut self, aside: &mut LibraryAside) {
        use std::mem::swap;
        swap(&mut self.albums_favorites, &mut aside.albums_favorites);
        swap(&mut self.albums_filter, &mut aside.albums_filter);
        swap(&mut self.albums_facets, &mut aside.albums_facets);
        swap(&mut self.songs_favorites, &mut aside.songs_favorites);
        swap(&mut self.songs_filter, &mut aside.songs_filter);
        swap(&mut self.songs_facets, &mut aside.songs_facets);
        swap(&mut self.lists.album_query, &mut aside.album_query);
        swap(&mut self.lists.albums, &mut aside.albums);
        swap(&mut self.lists.artists, &mut aside.artists);
    }

    /// The genre's or decade's page is left: the Library's lists are its own again.
    fn scope_left(&mut self) {
        let Some(mut scope) = self.scope.take() else { return };
        self.swap_library(&mut scope.library);
        self.ui().set_scope_views(ModelRc::default());
        self.ui().set_scope_reading(false);
        // The lists shown are still the page's: drawn again from the Library's own, as the refresh that follows
        // redraws only what it finds changed.
        self.narrowed();
    }

    /// The genre's or decade's page shows the Library's `view` locked to it, from its top, read as the Library
    /// reads it (`read`; not before the page's answer).
    fn show_scope_view(&mut self, view: nori_core::browse::SongsView, read: bool) {
        use nori_core::browse::SongsView;
        let to = match view {
            SongsView::Albums => View::Albums,
            SongsView::Artists => View::Artists,
            SongsView::Songs => View::Songs,
        };
        let ui = self.ui();
        if ui.get_view() != View::Page {
            self.start_at(Spot::default());
        }
        if !self.find.is_empty() {
            self.find.clear();
            ui.set_find_text("".into());
        }
        self.want.clear();
        if to == View::Songs {
            self.songs.clear();
            self.show_songs();
        }
        ui.set_artist_chosen("".into());
        ui.set_view(to);
        if let Some(scope) = &self.scope {
            show_scope_tabs(&ui, &scope.summary);
        }
        if read {
            self.read_view(to, false);
        }
    }

    /// The `at`th of the page's views picked: shown, and kept for every genre's and decade's page.
    fn pick_scope_view(&mut self, at: i32) {
        let Some(scope) = &self.scope else { return };
        let Some(&view) = nori_core::browse::songs_views(&scope.summary).get(at as usize) else { return };
        if scope_view_of(self.ui().get_view()) == Some(view) {
            return;
        }
        self.history.moved(self.here(), Spot::of(&self.ui()), &Where::Scope(scope.page.clone(), view));
        let kept = nori_core::browse::songs_view_kept(view);
        let settings = &self.root.app.settings;
        let mut prefs = settings.current().unwrap_or_default();
        prefs.list_prefs.insert(kept.key, kept.value);
        settings.put(prefs);
        self.show_scope_view(view, true);
    }

    /// `filter` as the list shown reads it ([`Scope::locked`]).
    fn locked(&self, filter: &LibraryFilter) -> LibraryFilter {
        Scope::locked(self.scope.as_ref(), filter)
    }

    fn artists_req(&self) -> Req {
        Req::Page(Scope::artists(self.scope.as_ref()))
    }

    fn facets_req(&self, albums: bool) -> Req {
        Req::Page(Scope::facets(self.scope.as_ref(), albums))
    }

    /// The view shown as far as a page is concerned: a genre's or a decade's page shows one of the Library's.
    fn shows(&self) -> View {
        if self.scope.is_some() { View::Page } else { self.ui().get_view() }
    }

    /// [`App::show_page_songs`], each row that was listed before sliding from where it stood (`places`, by
    /// song) and each new one fading in, unless the find text narrows the list.
    fn show_page_rows(&self, places: &[Option<u32>]) {
        let ui = self.ui();
        let all = self.page_songs_all || ui.get_page_kind() != PageLayout::Artist;
        let n = nori_core::browse::songs_shown(self.page_songs.len() as u32, all) as usize;
        let rows = self.rows(&self.page_songs[..n], ui.get_page_kind() != PageLayout::Artist);
        let rows = if self.find.is_empty() { slid(rows, places) } else { rows };
        show_in(ui.get_page_songs(), rows, |m| ui.set_page_songs(m));
        ui.set_page_songs_more(n < self.page_songs.len());
        ui.set_page_filter_offered(ui.get_page_kind() == PageLayout::List && nori_core::pages::filter_offered(self.page_songs.len() as u32, !self.find.is_empty()));
    }

    /// Search's songs as listed: a next page is added below the rows shown, which keep their covers and
    /// the list its scroll (a new list would draw every row anew from the top).
    fn show_search_songs(&self) {
        let ui = self.ui();
        let rows = self.rows(&self.search_songs, false);
        match ui.get_search_songs().as_any().downcast_ref::<VecModel<SongRow>>() {
            Some(m) => put_rows(m, rows),
            None => ui.set_search_songs(ModelRc::new(VecModel::from(rows))),
        }
    }

    /// The Songs tab's or Favorites' songs.
    fn show_songs(&self) {
        let ui = self.ui();
        show_in(ui.get_songs(), self.rows(&self.songs, false), |m| ui.set_songs(m));
    }

    /// The chosen folder's songs in the Folders explorer right pane.
    fn show_folder_songs(&self) {
        let ui = self.ui();
        show_in(ui.get_folder_songs(), self.rows_with(&self.folders.songs, true, false), |m| ui.set_folder_songs(m));
    }

    /// `page`: the songs are a page's, whose head says when every one is downloaded.
    fn rows(&self, songs: &[Song], page: bool) -> Vec<SongRow> {
        self.rows_with(songs, page, true)
    }

    fn rows_with(&self, songs: &[Song], page: bool, filter: bool) -> Vec<SongRow> {
        use nori_core::menus::DownloadGlyph;
        let heard = self.heard.as_ref();
        let find = nori_core::pages::Find::new(&self.find);
        let ids: Vec<nori_core::ItemKey> = songs.iter().map(nori_core::Keyed::key).collect();
        let marks = self.session.as_ref().map(|s| s.download_glyphs(&ids, page)).unwrap_or_default();
        let stars = self.session.as_ref().is_some_and(|s| s.rules().stars);
        let row = |(i, s): (usize, &Song)| SongRow {
            by: if self.asked.contains(&s.id) { words::asked().into() } else { SharedString::default() },
            mark: match marks.get(i) {
                Some(DownloadGlyph::Done) => 2,
                Some(DownloadGlyph::Ring | DownloadGlyph::Failed) => 1,
                _ => 0,
            },
            sealed: stars && self.starred(s),
            ..row(s, i, heard.is_some_and(|h| nori_core::Keyed::is(s, h)))
        };
        songs.iter().enumerate().filter(|(_, s)| !filter || find.keeps_song(s)).map(row).collect()
    }

    /// Why a playlist does not take some songs, in words.
    fn refusal_line(&self, why: &PlaylistRefusal) -> String {
        match why {
            PlaylistRefusal::OtherSource { source } => words::takes_only_its_songs(&self.source_name(source)),
        }
    }

    /// The mark of the profile's source `source` (None: the profile's own), as its circle shows it.
    fn source_mark(&self, source: &Option<String>) -> crate::Mark {
        let Some(sv) = self.source_profile(source) else { return crate::Mark::default() };
        crate::settings::profile_mark(&self.plugged, &sv, &words::profile_label(&sv, self.kinds()))
    }

    /// The saved profile the profile's source `source` is (None: the profile's own).
    fn source_profile(&self, source: &Option<String>) -> Option<nori_core::settings::SavedServer> {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        nori_core::settings::source_profile(prefs.servers, prefs.active_server_id, source.clone())
    }

    /// What the profile's source `source` is called (None: the profile's own): as a member of the group in use.
    fn source_name(&self, source: &Option<String>) -> String {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let members = prefs.active_server().map(|g| nori_core::settings::group_members(prefs.servers.clone(), g.clone())).unwrap_or_default();
        self.source_profile(source).map(|p| words::member_label(&members, &p, self.kinds())).unwrap_or_default()
    }

    /// The favorite albums and artists the find field keeps.
    fn show_favorites(&self) {
        let ui = self.ui();
        let find = nori_core::pages::Find::new(&self.find);
        put_cards(ui.get_favorite_albums(), kept_cards(&find, &self.lists.favorite_albums), |m| ui.set_favorite_albums(m));
        put_cards(ui.get_favorite_artists(), kept_cards(&find, &self.lists.favorite_artists), |m| ui.set_favorite_artists(m));
        put_cards(ui.get_favorite_playlists(), kept_cards(&find, &self.lists.favorite_playlists), |m| ui.set_favorite_playlists(m));
    }

    /// Re-applies the find filter to every list.
    fn narrowed(&self) {
        let ui = self.ui();
        ui.set_find_note(words::nothing_has(&self.find).into());
        let find = nori_core::pages::Find::new(&self.find);
        if ui.get_view() == View::Decades {
            let mut shown: Vec<_> = self.lists.decades.iter().filter(|d| find.keeps(&[&words::decade(d.start)])).cloned().collect();
            if ui.get_oldest_first() { shown.reverse(); }
            ui.set_decades(decade_lines(&shown));
            return;
        }
        let pick = |v: &[Card]| kept_cards(&find, v);
        let albums: Vec<nori_core::Album> = self.lists.albums.iter().filter(|a| find.keeps(&[&a.name, &a.artist])).cloned().collect();
        ui.set_albums_in_rows(self.album_order.sort == AlbumSort::ArtistRows);
        if self.album_order.sort == AlbumSort::ArtistRows {
            let starts = nori_core::browse::artist_rows(albums.clone());
            let ends = starts.iter().skip(1).copied().chain([albums.len() as u32]);
            let shown = ui.get_album_rows();
            let rows = starts.iter().zip(ends).enumerate().map(|(i, (&from, to))| {
                let row = &albums[from as usize..to as usize];
                let title: SharedString = row[0].artist.as_str().into();
                let fresh: Vec<Card> = row.iter().map(album_card).collect();
                // The shelf drawn there keeps its cards' model, so the covers that stay are not drawn anew.
                let cards = match shown.row_data(i).filter(|s| s.title == title) {
                    Some(s) => {
                        put_cards(s.cards.clone(), fresh, |_| {});
                        s.cards
                    }
                    None => cards(fresh.into_iter()),
                };
                Shelf { title, cards, loaded: true, ..Default::default() }
            });
            let rows: Vec<Shelf> = rows.collect();
            match shown.as_any().downcast_ref::<VecModel<Shelf>>() {
                Some(m) => put_rows(m, rows),
                None => ui.set_album_rows(ModelRc::new(VecModel::from(rows))),
            }
        } else if ui.get_album_rows().row_count() > 0 {
            ui.set_album_rows(ModelRc::default());
        }
        put_cards(ui.get_albums(), albums.iter().map(album_card).collect(), |m| ui.set_albums(m));
        let artists: Vec<Card> = self.ordered_artists().iter().map(artist_card).collect();
        put_cards(ui.get_artists(), pick(&artists), |m| ui.set_artists(m));
        let ordered_playlists = self.session.as_ref().and_then(|s| s.core.playlists_in_order(self.lists.playlists.clone(), self.playlist_sort, self.playlist_reversed).ok()).unwrap_or_else(|| self.lists.playlists.clone());
        let split = self.session.as_ref().map(|s| s.core.split_playlists(ordered_playlists)).unwrap_or_default();
        let keep_playlist = |p: &nori_core::Playlist| {
            let owner = p.owner.as_deref().unwrap_or("");
            find.keeps(&[p.name.as_str(), owner])
        };
        put_cards(ui.get_playlists(), split.mine.iter().filter(|p| keep_playlist(p)).map(playlist_card).collect(), |m| ui.set_playlists(m));
        put_cards(ui.get_shared_playlists(), split.shared.iter().filter(|p| keep_playlist(p)).map(shared_playlist_card).collect(), |m| ui.set_shared_playlists(m));
        let ordered_genres: Vec<Card> = nori_core::browse::sort_genre_tiles(self.lists.genres.clone(), self.genre_sort, self.genre_reversed).iter().map(genre_card).collect();
        put_cards(ui.get_genres(), pick(&ordered_genres), |m| ui.set_genres(m));
        self.show_folders();
        let shelves: Vec<Shelf> = self.library.iter().map(|s| library_shelf(s, &find)).filter(|s| s.cards.row_count() > 0).collect();
        ui.set_library_shelves(ModelRc::new(VecModel::from(shelves)));
        self.show_favorites();
        self.show_songs();
        self.show_page_songs();
    }

    /// Whether the Albums (`albums`) or the Songs list offers its metadata filter: the profile is indexed and
    /// the list's songs are tagged, or a filter is on.
    fn described(&self, albums: bool) -> bool {
        let (facets, filter) = if albums { (&self.albums_facets, &self.albums_filter) } else { (&self.songs_facets, &self.songs_filter) };
        self.session.as_ref().is_some_and(|s| s.rules().indexed) && (facets.as_ref().is_some_and(|f| !f.is_empty()) || !filter.is_empty())
    }

    /// Whether the profile keeps favorites, which the Filter narrows a list to.
    fn stars(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.rules().stars)
    }

    /// The Albums page's sort menu, the order in use marked, and its Filter with a chip for each filter on.
    fn show_album_sorts(&self) {
        let ui = self.ui();
        ui.set_albums_filter_offered(self.stars() || self.described(true));
        ui.set_albums_filter_chips(filter_chips(&self.albums_filter, self.albums_favorites));
        show_album_order(&ui, self.album_order);
        if self.lists.albums.is_empty() {
            ui.set_albums_in_rows(self.album_order.sort == AlbumSort::ArtistRows);
        }
    }

    /// Reads the albums again in the order chosen in the sort menu, and keeps it.
    fn sort_albums(&mut self, at: usize) {
        let Some(&sort) = nori_core::browse::album_sorts().get(at) else { return };
        let order = self.album_order.picked(sort, self.session.as_ref().is_some_and(|s| s.rules().indexed));
        if order == self.album_order {
            return;
        }
        self.album_order = order;
        self.keep_sort(nori_core::browse::album_sort_kept(sort), SortedList::Albums, order.reversed);
        self.reload_albums();
    }

    /// The Filter's Favorites switched: the list it is open for shows only the favorites, or all again, in the same order.
    fn toggle_favorites_filter(&mut self) {
        if self.filter_for_albums {
            self.albums_favorites = !self.albums_favorites;
            self.reload_albums();
        } else {
            self.songs_favorites = !self.songs_favorites;
            self.read_songs();
        }
        self.show_meta_filter_dialog();
    }

    /// Reads the album list again from the top, in its order and filter.
    fn reload_albums(&mut self) {
        self.want.retain(|r| !matches!(r, Req::Page(PageAsk::Albums { .. })));
        self.show_album_sorts();
        self.album_pages.reset();
        if let Some(offset) = self.album_pages.ask() {
            self.load(Req::Page(PageAsk::Albums { order: self.album_order, offset, favorites: self.albums_favorites, filter: self.locked(&self.albums_filter) }));
        }
    }

    /// The Songs tab's order menu, the order in use marked with the way it runs, and its Filter with a chip for each filter on.
    fn show_song_sorts(&self) {
        use nori_core::browse::{song_sort_direction, song_sorts, sort_way, SortDirection};
        let ui = self.ui();
        ui.set_songs_filter_offered(self.stars() || self.described(false));
        ui.set_songs_filter_chips(filter_chips(&self.songs_filter, self.songs_favorites));
        let sorts = song_sorts();
        ui.set_song_sorts(ModelRc::new(VecModel::from(sorts.iter().map(|s| SharedString::from(words::song_sort(&s.name))).collect::<Vec<_>>())));
        let way = |name: &str, reversed| match sort_way(song_sort_direction(name.into()), reversed) {
            SortDirection::Ascending => 1,
            SortDirection::Descending => -1,
            SortDirection::Shuffled => 0,
        };
        ui.set_song_sort_ways(ModelRc::new(VecModel::from(sorts.iter().map(|s| way(&s.name, s.name == self.song_sort && self.song_reversed)).collect::<Vec<i32>>())));
        ui.set_song_sort(sorts.iter().position(|s| s.name == self.song_sort).unwrap_or(0) as i32);
    }

    /// Order `at` of the menu chosen: another order in its own way, the same one turned around (the core's
    /// `sort_picked`); kept, and the songs read again in it.
    fn sort_songs(&mut self, at: usize) {
        use nori_core::browse::song_sort_kept;
        let Some((sort, reversed)) = song_order_picked(&self.song_sort, self.song_reversed, at) else { return };
        (self.song_sort, self.song_reversed) = (sort, reversed);
        self.keep_sort(song_sort_kept(self.song_sort.clone()), SortedList::Songs, reversed);
        self.read_songs();
    }

    /// Reads the songs list from its first page, in the order and filter chosen.
    fn read_songs(&mut self) {
        self.show_song_sorts();
        self.song_pages.reset();
        if let Some(offset) = self.song_pages.ask() {
            self.load(Req::Page(PageAsk::Songs { sort: self.song_sort.clone(), reversed: self.song_reversed, favorites: self.songs_favorites, offset, filter: self.locked(&self.songs_filter) }));
        }
    }

    fn ordered_artists(&self) -> Vec<nori_core::Artist> {
        self.session
            .as_ref()
            .and_then(|s| s.core.artists_in_order(self.lists.artists.clone(), self.artist_sort, self.artist_reversed).ok())
            .unwrap_or_else(|| self.lists.artists.clone())
    }

    fn keep_sort(&self, order: nori_core::browse::ListPref, list: SortedList, reversed: bool) {
        let settings = &self.root.app.settings;
        let mut prefs = settings.current().unwrap_or_default();
        for kept in [order, nori_core::browse::sort_reversed_kept(list, reversed)] {
            prefs.list_prefs.insert(kept.key, kept.value);
        }
        settings.put(prefs);
    }

    fn show_artist_sorts(&self) {
        use nori_core::browse::{artist_sort_direction, artist_sorts};
        let ui = self.ui();
        let (labels, ways, order) = sort_menu(&artist_sorts(), self.artist_sort, self.artist_reversed, words::artist_sort, artist_sort_direction);
        ui.set_artist_sorts(labels);
        ui.set_artist_sort_ways(ways);
        ui.set_artist_sort(order);
    }

    fn sort_artists(&mut self, at: usize) {
        use nori_core::browse::{artist_sort_direction, artist_sort_kept, artist_sorts};
        let Some((sort, reversed)) = order_picked(&artist_sorts(), self.artist_sort, self.artist_reversed, at, artist_sort_direction) else { return };
        (self.artist_sort, self.artist_reversed) = (sort, reversed);
        self.keep_sort(artist_sort_kept(sort), SortedList::Artists, reversed);
        self.show_artist_sorts();
        self.narrowed();
    }

    fn show_playlist_sorts(&self) {
        use nori_core::browse::{playlist_sort_direction, playlist_sorts};
        let ui = self.ui();
        let (labels, ways, order) = sort_menu(&playlist_sorts(), self.playlist_sort, self.playlist_reversed, words::playlist_sort, playlist_sort_direction);
        ui.set_playlist_sorts(labels);
        ui.set_playlist_sort_ways(ways);
        ui.set_playlist_sort(order);
    }

    fn sort_playlists(&mut self, at: usize) {
        use nori_core::browse::{playlist_sort_direction, playlist_sort_kept, playlist_sorts};
        let Some((sort, reversed)) = order_picked(&playlist_sorts(), self.playlist_sort, self.playlist_reversed, at, playlist_sort_direction) else { return };
        (self.playlist_sort, self.playlist_reversed) = (sort, reversed);
        self.keep_sort(playlist_sort_kept(sort), SortedList::Playlists, reversed);
        self.show_playlist_sorts();
        self.narrowed();
    }

    fn show_genre_sorts(&self) {
        use nori_core::browse::{genre_sort_direction, genre_sorts};
        let ui = self.ui();
        let (labels, ways, order) = sort_menu(&genre_sorts(), self.genre_sort, self.genre_reversed, words::genre_sort, genre_sort_direction);
        ui.set_genre_sorts(labels);
        ui.set_genre_sort_ways(ways);
        ui.set_genre_sort(order);
    }

    fn sort_genres(&mut self, at: usize) {
        use nori_core::browse::{genre_sort_direction, genre_sort_kept, genre_sorts};
        let Some((sort, reversed)) = order_picked(&genre_sorts(), self.genre_sort, self.genre_reversed, at, genre_sort_direction) else { return };
        (self.genre_sort, self.genre_reversed) = (sort, reversed);
        self.keep_sort(genre_sort_kept(sort), SortedList::Genres, reversed);
        self.show_genre_sorts();
        self.narrowed();
    }

    fn show_library_sorts(&self) {
        use nori_core::browse::{library_sort_direction, library_sorts};
        let ui = self.ui();
        let (labels, ways, order) = sort_menu(&library_sorts(), self.library_sort, self.library_reversed, words::library_sort, library_sort_direction);
        ui.set_library_sorts(labels);
        ui.set_library_sort_ways(ways);
        ui.set_library_sort(order);
    }

    fn sort_library(&mut self, at: usize) {
        use nori_core::browse::{library_sort_direction, library_sort_kept, library_sorts};
        let Some((sort, reversed)) = order_picked(&library_sorts(), self.library_sort, self.library_reversed, at, library_sort_direction) else { return };
        (self.library_sort, self.library_reversed) = (sort, reversed);
        self.keep_sort(library_sort_kept(sort), SortedList::Library, reversed);
        self.show_library_sorts();
        self.load(self.library_req());
    }

    fn library_req(&self) -> Req {
        Req::Page(PageAsk::LibraryShelves { sort: self.library_sort, reversed: self.library_reversed, seed: self.library_seed })
    }

    /// Opens the section the All page's shelf `at` stands for, in that section's own order.
    fn library_shelf_opened(&mut self, at: usize) {
        use nori_core::settings::LibrarySection as S;
        let view = match self.library.get(at).map(|s| s.section) {
            Some(S::Playlists) => View::Playlists,
            Some(S::Albums) => View::Albums,
            Some(S::Artists) => View::Artists,
            Some(S::Songs) => View::Songs,
            Some(S::Genres) => View::Genres,
            Some(S::Decades) => View::Decades,
            _ => return,
        };
        self.go(view);
    }

    /// The songs of the All page's shelf `shelf`.
    fn library_songs(&self, shelf: usize) -> &[Song] {
        match self.library.get(shelf).map(|s| &s.items) {
            Some(nori_core::overview::LibraryShelfItems::Songs { v }) => v,
            _ => &[],
        }
    }

    /// Plays the All page's songs shelf `shelf` from song `i` (`how` -1), or does menu line `how` to that song.
    fn library_song(&mut self, shelf: usize, i: usize, how: i32) {
        let songs = self.library_songs(shelf).to_vec();
        let Some(one) = songs.get(i).cloned() else { return };
        match how {
            -1 => self.on_session(|s| s.play(songs, i, false, None)),
            _ => self.song_act(one, how),
        }
    }

    fn library_song_menu(&self, shelf: usize, i: usize) -> ModelRc<SongGo> {
        match self.library_songs(shelf).get(i) {
            Some(one) => ModelRc::new(VecModel::from(self.menu_lines(one.clone(), false, None))),
            None => ModelRc::default(),
        }
    }

    fn load_facets_if_needed(&self, albums: bool) {
        let missing = if albums { self.albums_facets.is_none() } else { self.songs_facets.is_none() };
        if missing && self.session.as_ref().is_some_and(|s| s.rules().indexed) {
            let req = self.facets_req(albums);
            self.on_session(|s| s.load(req));
        }
    }

    fn open_meta_filter(&mut self, albums: bool) {
        self.filter_for_albums = albums;
        self.filter_picking = None;
        self.filter_query.clear();
        self.load_facets_if_needed(albums);
        self.show_meta_filter_dialog();
        self.ui().set_meta_filter_open(true);
    }

    fn pick_meta_filter_field(&mut self, field: &str) {
        self.filter_picking = Some(field.to_string());
        self.filter_query.clear();
        self.show_meta_filter_dialog();
    }

    fn show_meta_filter_dialog(&self) {
        let ui = self.ui();
        let albums = self.filter_for_albums;
        let filter = if albums { &self.albums_filter } else { &self.songs_filter };
        let favorites = if albums { self.albums_favorites } else { self.songs_favorites };
        let empty = LibraryFacets::default();
        let facets = if albums { self.albums_facets.as_ref() } else { self.songs_facets.as_ref() }.filter(|_| self.described(albums)).unwrap_or(&empty);
        ui.set_meta_filter_any(!filter.is_empty() || favorites);
        ui.set_meta_filter_favorites_offered(self.stars());
        ui.set_meta_filter_favorites(favorites);
        if let Some(field) = &self.filter_picking {
            ui.set_meta_filter_picking(true);
            ui.set_meta_filter_title(words::filter_field(field).into());
            let mut choices = Vec::new();
            let push = |out: &mut Vec<FilterChoice>, value: &str, label: &str, chosen: bool| {
                out.push(FilterChoice { value: value.into(), label: label.into(), chosen });
            };
            match field.as_str() {
                "genre" => {
                    push(&mut choices, "", words::filter_any(), filter.genre.is_none());
                    for g in &facets.genres {
                        push(&mut choices, g, g, filter.genre.as_deref() == Some(g.as_str()));
                    }
                }
                "year" => {
                    push(&mut choices, "", words::filter_any(), filter.year_from == 0);
                    for &y in &facets.years {
                        let s = y.to_string();
                        push(&mut choices, &s, &s, filter.year_from == y && filter.year_to == y);
                    }
                }
                "grouping" => {
                    push(&mut choices, "", words::filter_any(), filter.grouping.is_none());
                    for g in &facets.groupings {
                        push(&mut choices, g, g, filter.grouping.as_deref() == Some(g.as_str()));
                    }
                }
                "mood" => {
                    push(&mut choices, "", words::filter_any(), filter.mood.is_none());
                    for m in &facets.moods {
                        push(&mut choices, m, m, filter.mood.as_deref() == Some(m.as_str()));
                    }
                }
                "release_type" => {
                    push(&mut choices, "", words::filter_any(), filter.release_type.is_none());
                    for r in &facets.release_types {
                        push(&mut choices, r, r, filter.release_type.as_deref() == Some(r.as_str()));
                    }
                }
                "compilation" => {
                    push(&mut choices, "", words::filter_any(), filter.compilation.is_none());
                    push(&mut choices, "1", words::compilations(true), filter.compilation == Some(true));
                    push(&mut choices, "0", words::compilations(false), filter.compilation == Some(false));
                }
                _ => {}
            }
            let searchable = nori_core::browse::filter_search_offered(choices.len() as u32);
            ui.set_meta_filter_search_offered(searchable);
            if ui.get_meta_filter_query().as_str() != self.filter_query {
                ui.set_meta_filter_query(self.filter_query.as_str().into());
            }
            if searchable && !self.filter_query.trim().is_empty() {
                choices.retain(|c| !c.value.is_empty() && nori_core::browse::filter_value_matches(c.label.as_str(), &self.filter_query));
            }
            ui.set_meta_filter_choices(ModelRc::new(VecModel::from(choices)));
        } else {
            ui.set_meta_filter_picking(false);
            ui.set_meta_filter_search_offered(false);
            if !ui.get_meta_filter_query().is_empty() {
                ui.set_meta_filter_query(SharedString::default());
            }
            ui.set_meta_filter_title(words::filter_title(albums).into());
            let mut rows = Vec::new();
            let mut add = |field: &str, value: Option<String>| {
                let active = value.is_some();
                rows.push(FilterRow {
                    field: field.into(),
                    label: words::filter_field(field).into(),
                    value: value.unwrap_or_else(|| words::filter_any().into()).into(),
                    active,
                });
            };
            if !facets.genres.is_empty() || filter.genre.is_some() {
                add("genre", filter.genre.clone());
            }
            if !facets.years.is_empty() || filter.year_from > 0 {
                add("year", (filter.year_from > 0).then(|| filter.year_from.to_string()));
            }
            if !facets.groupings.is_empty() || filter.grouping.is_some() {
                add("grouping", filter.grouping.clone());
            }
            if !facets.moods.is_empty() || filter.mood.is_some() {
                add("mood", filter.mood.clone());
            }
            if albums && (!facets.release_types.is_empty() || filter.release_type.is_some()) {
                add("release_type", filter.release_type.clone());
            }
            if albums && (facets.has_compilations || filter.compilation.is_some()) {
                add("compilation", filter.compilation.map(|c| words::compilations(c).into()));
            }
            ui.set_meta_filter_rows(ModelRc::new(VecModel::from(rows)));
        }
    }

    fn accept_meta_filter_query(&mut self) {
        let first = self.ui().get_meta_filter_choices().row_data(0).map(|c| c.value.to_string());
        if let Some(value) = first {
            self.apply_meta_filter_value(&value);
        }
    }

    fn apply_meta_filter_value(&mut self, value: &str) {
        let Some(field) = self.filter_picking.take() else { return };
        self.filter_query.clear();
        let filter = if self.filter_for_albums { &mut self.albums_filter } else { &mut self.songs_filter };
        let opt = (!value.is_empty()).then(|| value.to_string());
        match field.as_str() {
            "genre" => filter.genre = opt,
            "year" => {
                let y = value.parse::<u32>().unwrap_or(0);
                (filter.year_from, filter.year_to) = (y, y);
            }
            "grouping" => filter.grouping = opt,
            "mood" => filter.mood = opt,
            "release_type" => filter.release_type = opt,
            "compilation" => filter.compilation = match value {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
            _ => {}
        }
        self.show_meta_filter_dialog();
        if self.filter_for_albums {
            self.reload_albums();
        } else {
            self.read_songs();
        }
    }

    fn remove_meta_filter(&mut self, albums: bool, field: &str) {
        let filter = if albums { &mut self.albums_filter } else { &mut self.songs_filter };
        match field {
            "favorites" if albums => self.albums_favorites = false,
            "favorites" => self.songs_favorites = false,
            "genre" => filter.genre = None,
            "year" => (filter.year_from, filter.year_to) = (0, 0),
            "grouping" => filter.grouping = None,
            "mood" => filter.mood = None,
            "release_type" => filter.release_type = None,
            "compilation" => filter.compilation = None,
            _ => return,
        }
        if self.ui().get_meta_filter_open() && self.filter_for_albums == albums {
            self.show_meta_filter_dialog();
        }
        if albums {
            self.reload_albums();
        } else {
            self.read_songs();
        }
    }

    fn clear_meta_filter(&mut self) {
        if self.filter_for_albums {
            (self.albums_filter, self.albums_favorites) = (LibraryFilter::default(), false);
            self.reload_albums();
        } else {
            (self.songs_filter, self.songs_favorites) = (LibraryFilter::default(), false);
            self.read_songs();
        }
        self.filter_picking = None;
        self.filter_query.clear();
        self.show_meta_filter_dialog();
    }

    /// The library's Shuffle: random albums, each whole (`albums`), or random songs.
    fn shuffle_library(&self, albums: bool) {
        let Some(s) = &self.session else { return };
        let (h, tx) = (nori_host::session::Handle::clone(s), self.tx.clone());
        nori_host::spawn("nori-shuffle", move || {
            if let Err(text) = play_shuffled(&h, albums) {
                tx.send(Msg::Note { text, error: true });
            }
        });
    }

    /// Opens Downloads or History, a place the library keeps, from the section shown; Back returns to it.
    fn open_place(&mut self, view: View) {
        self.go(view);
    }

    /// Opens the Library hub on the last-visited section (or the profile's first offered section).
    fn open_library(&mut self) {
        let tabs = self.ui().get_library_tabs();
        let target = if library_section_offered(&tabs, self.library_section) {
            self.library_section
        } else {
            first_library_section(&tabs)
        };
        self.go(target);
    }

    /// The listening stats as chosen; the server account's plays are asked for the first time they show.
    fn stats_req(&self) -> Req {
        let (period, source) = (self.stats_period, self.stats_source);
        let ui = self.ui();
        ui.set_stats_source(nori_core::browse::StatsSource::ALL.iter().position(|s| *s == source).unwrap_or(0) as i32);
        ui.set_stats_period(nori_core::browse::StatsPeriod::ALL.iter().position(|p| *p == period).unwrap_or(0) as i32);
        let sync = source == nori_core::browse::StatsSource::ServerAccount && self.stats_server.is_none();
        Req::Page(PageAsk::Stats { period, source, sync })
    }

    fn read_stats(&mut self) {
        self.start_at(Spot::default());
        let req = self.stats_req();
        self.want.retain(|r| !matches!(r, Req::Page(PageAsk::Stats { .. })));
        self.load(req);
    }

    /// Forgets what was played here, and shows the history empty.
    fn clear_history(&mut self) {
        let Some(s) = &self.session else { return };
        if let Err(e) = s.core.history_clear() {
            return self.say(&e.to_string(), true);
        }
        self.go(View::History);
    }

    /// Page `req` could not be read. A paged list's later page is asked for again as the list goes on
    /// (scrolled, or opened again) and keeps what it lists; true when the failure is to be shown.
    fn page_failed(&mut self, req: &Req) -> bool {
        match req {
            Req::Page(PageAsk::Albums { offset, .. }) => {
                self.album_pages.failed(offset);
                *offset == 0
            }
            Req::Page(PageAsk::Songs { offset, .. }) => {
                self.song_pages.failed(offset);
                *offset == 0
            }
            // A page without its about part or facets is still the page.
            Req::Page(PageAsk::ArtistAbout(..) | PageAsk::LibraryFacets { .. } | PageAsk::ScopeFacets { .. }) => false,
            Req::Page(PageAsk::HomeRow { offset, .. }) => {
                if let Some(v) = &mut self.row_view {
                    v.pages.failed(offset);
                }
                *offset == 0
            }
            _ => true,
        }
    }

    /// Shows an artist beside the Artists list, in a pane of its own: a page opened since keeps its own.
    fn choose_artist(&mut self, id: String, source: Option<String>) {
        let ui = self.ui();
        ui.set_artist_chosen(id.as_str().into());
        ui.set_artist_chosen_source(source.clone().unwrap_or_default().into());
        self.chosen_artist_source = source.clone();
        let name = self.lists.artists.iter().find(|a| a.id == id && a.source == source).map_or("", |a| a.name.as_str());
        ui.set_artist_name(name.into());
        ui.set_artist_caption("".into());
        ui.set_artist_shelves(ModelRc::default());
        // The artist chosen before is no longer shown.
        self.want.retain(|r| !matches!(r, Req::Page(PageAsk::Artist(..))));
        self.load(Req::Page(PageAsk::Artist(id, source)));
    }

    /// The chosen folder's folders on the right, each row set anew only where its count changed.
    fn show_folder_children(&self) {
        let ui = self.ui();
        put_cards(ui.get_folder_children(), self.folders.children_cards(), |m| ui.set_folder_children(m));
    }

    /// Keeps folder `key` as read, and shows it where it is chosen, counted on the right, or in the tree;
    /// read again unchanged, nothing is drawn anew.
    fn folder_read(&mut self, key: FolderKey, d: nori_core::Directory) {
        if self.folders.keep(key.clone(), d) {
            self.show_folders_read(&[key]);
        }
    }

    /// Folders the tree read ahead ([`Session::read_ahead`]), shown at once.
    fn folders_ahead(&mut self, read: Vec<(Option<String>, String, Option<Box<nori_core::Directory>>)>) {
        let mut changed = Vec::new();
        for (source, id, d) in read {
            let key = (source, id);
            match d {
                Some(d) => {
                    if self.folders.keep(key.clone(), *d) {
                        changed.push(key);
                    }
                }
                None => {
                    self.folders.unreadable.insert(key);
                }
            }
        }
        if !changed.is_empty() {
            self.show_folders_read(&changed);
        }
    }

    /// Shows what reading the folders `read` changed: the chosen one, the counts of its folders on the
    /// right, the tree.
    fn show_folders_read(&mut self, read: &[FolderKey]) {
        let chosen = self.folders.selected().cloned();
        let listed = chosen.as_ref().and_then(|k| self.folders.loaded.get(k)).map(|d| &d.folders[..]).unwrap_or_default();
        let counted = read.iter().any(|key| listed.iter().any(|f| f.id == key.1 && f.source == key.0));
        if chosen.as_ref().is_some_and(|c| read.contains(c)) {
            self.show_chosen_folder();
        } else if counted {
            self.show_folder_children();
        }
        self.show_folders();
    }

    fn reset_folders(&mut self) {
        self.folders = FolderExplorer::default();
        let ui = self.ui();
        ui.set_folders_descending(self.folders.descending);
        ui.set_folder_tree(ModelRc::default());
        ui.set_folder_chosen("".into());
        ui.set_folder_crumbs(ModelRc::default());
        ui.set_folder_caption("".into());
        ui.set_folder_children(ModelRc::default());
        ui.set_folder_songs(ModelRc::default());
        ui.set_folder_reading(false);
    }

    fn show_folders(&self) {
        let ui = self.ui();
        let find = nori_core::pages::Find::new(&self.find);
        let rows = self.folders.tree_rows(&find, !self.find.trim().is_empty());
        show_tree(&ui, rows);
        ui.set_folder_crumbs(ModelRc::new(VecModel::from(self.folders.crumbs())));
        self.read_ahead();
    }

    /// Reads ahead the folders whose arrows only a read tells, in the background: none off this tab, nor
    /// while a folder opened is being read, which goes first ([`Session::read_ahead`]).
    fn read_ahead(&self) {
        if let Some(s) = &self.session {
            let shown = self.ui().get_view() == View::Folders && self.folders.loading.is_empty();
            s.read_ahead(if shown { self.folders.to_read_ahead() } else { Vec::new() });
        }
    }

    fn show_chosen_folder(&mut self) {
        let ui = self.ui();
        let Some(key) = self.folders.selected().cloned() else {
            ui.set_folder_chosen("".into());
            ui.set_folder_crumbs(ModelRc::default());
            ui.set_folder_caption("".into());
            ui.set_folder_children(ModelRc::default());
            self.folders.songs.clear();
            ui.set_folder_songs(ModelRc::default());
            return;
        };
        ui.set_folder_chosen(key.1.as_str().into());
        ui.set_folder_crumbs(ModelRc::new(VecModel::from(self.folders.crumbs())));
        if let Some(d) = self.folders.loaded.get(&key).cloned() {
            ui.set_folder_reading(false);
            ui.set_folder_caption(words::folder_caption(d.folders.len(), d.songs.len(), d.songs.iter().map(|s| s.duration as u64).sum()).into());
            self.show_folder_children();
            self.folders.songs = d.songs;
            self.show_folder_songs();
        } else {
            ui.set_folder_caption("".into());
            ui.set_folder_children(ModelRc::default());
            self.folders.songs.clear();
            ui.set_folder_songs(ModelRc::default());
        }
    }

    /// Selects `id` (under `source`) in the Folders explorer; when opened from a parent row in the
    /// right pane, expands that parent in the left tree so the child stays visible there.
    fn choose_folder(&mut self, id: String, source: Option<String>, from_parent: Option<FolderKey>) {
        let key = (source.clone(), id.clone());
        if let Some(s) = &self.session {
            s.folders_used();
        }
        if let Some(pos) = self.folders.trail.iter().position(|k| k == &key) {
            self.folders.trail.truncate(pos + 1);
        } else if let Some(parent) = from_parent.filter(|p| self.folders.selected() == Some(p)) {
            self.folders.expanded.insert(parent);
            self.folders.trail.push(key.clone());
        } else if let Some(path) = self.folders.path_to(&key) {
            self.folders.trail = path;
        } else {
            self.folders.trail = vec![key.clone()];
        }
        self.ui().set_failed("".into());
        self.show_chosen_folder();
        self.show_folders();
        // One read ahead shows at once, and is read again behind it: it may be a day old.
        self.folders.loading.insert(key);
        self.load(Req::Page(PageAsk::Folder(id, source)));
        self.read_ahead();
    }

    fn open_subfolder(&mut self, id: String, source: Option<String>) {
        let parent = self.folders.selected().cloned();
        self.go_folder(id, source, parent);
    }

    /// Goes to folder `id` in the explorer ([`Self::choose_folder`]): a step Back returns from, to the folder
    /// shown before.
    fn go_folder(&mut self, id: String, source: Option<String>, from_parent: Option<FolderKey>) {
        self.moved(Where::Folder((source.clone(), id.clone())));
        self.choose_folder(id, source, from_parent);
    }

    fn toggle_folder(&mut self, id: String, source: Option<String>) {
        let key = (source.clone(), id.clone());
        if let Some(s) = &self.session {
            s.folders_used();
        }
        if !self.folders.expanded.remove(&key) {
            self.folders.expanded.insert(key.clone());
            if !self.folders.loaded.contains_key(&key) && self.folders.loading.insert(key) {
                self.load(Req::Page(PageAsk::Folder(id, source)));
            }
        }
        self.show_folders();
    }

    fn play_folder(&self, id: String, source: Option<String>, shuffle: bool) {
        let songs = self.folders.loaded.get(&(source.clone(), id.clone())).map(|d| d.songs.as_slice()).unwrap_or(&[]);
        self.play_fetched(Fetch::Folder(id, source), songs, shuffle);
    }

    /// Refreshes the lists' marks: the song playing, downloads and seals.
    fn mark_playing(&self) {
        self.show_page_songs();
        self.show_search_songs();
        if !self.songs.is_empty() {
            self.show_songs();
        }
        if !self.folders.songs.is_empty() {
            self.show_folder_songs();
        }
    }

    fn more_songs(&mut self) {
        if self.ui().get_view() == View::History {
            if let Some(after) = self.history_pages.ask() {
                self.load(Req::Page(PageAsk::History(after)));
            }
        } else if let Some(offset) = self.song_pages.ask() {
            self.load(Req::Page(PageAsk::Songs { sort: self.song_sort.clone(), reversed: self.song_reversed, favorites: self.songs_favorites, offset, filter: self.locked(&self.songs_filter) }));
        }
    }

    fn search_edited(&mut self, text: &str) {
        let Some(s) = &self.session else { return };
        // Away from the search page, what it finds shows in the field's preview.
        let ui = self.ui();
        if ui.get_view() != View::Search {
            ui.set_search_preview_open(!text.trim().is_empty());
        }
        let view = s.search_typed(text);
        let query = view.query.clone();
        self.show_search(view);
        let delay = nori_core::search::live_delay_ms(&query, nori_core::search::LIVE_SEARCH_DELAY_MS) as u64;
        let me = self.me.clone();
        self.search.start(TimerMode::SingleShot, Duration::from_millis(delay), move || {
            me.with(|a| a.on_session(|s| s.search_server(query.clone())));
        });
    }

    /// A recent search clicked: it is typed in the top pill's field and searched again.
    fn search_again(&mut self, text: &str) {
        if let Some(top) = &self.top {
            top.set_search_text(text.into());
        }
        self.search_edited(text);
    }

    /// The page of the kind picked nears its end: the server's next page of it, if it has one.
    fn search_near_end(&mut self) {
        use nori_core::search::SearchKind;
        let ui = self.ui();
        let kind = match ui.get_search_picked() {
            0 => SearchKind::Songs,
            1 => SearchKind::Albums,
            _ => return,
        };
        if ui.get_search_more() && !ui.get_search_loading_more() {
            self.on_session(|s| s.search_more(kind));
        }
    }

    fn forget_searches(&mut self) {
        if let Some(s) = &self.session {
            let _ = s.core.search_forget();
        }
        self.ui().set_recent_searches(ModelRc::default());
    }

    fn show_search(&mut self, v: SearchView) {
        let ui = self.ui();
        if v.query.trim().is_empty() {
            let recent = self.session.as_ref().and_then(|s| s.core.search_history().ok()).unwrap_or_default();
            ui.set_recent_searches(ModelRc::new(VecModel::from(recent.into_iter().map(SharedString::from).collect::<Vec<_>>())));
        }
        let page = search_shown(&ui, v);
        if let Some(t) = &self.top {
            t.set_search_busy(ui.get_search_busy());
        }
        self.search_songs = page.songs;
        self.search_found = page.found;
        self.search_layout = page.layout;
        self.search_kinds = page.kinds;
        self.search_preview = page.preview;
        self.show_search_songs();
    }

    fn search_kind(&self) -> Option<nori_core::search::SearchKind> {
        (self.ui().get_search_chip() as usize).checked_sub(1).and_then(|i| self.search_kinds.get(i).copied())
    }

    /// Kind chip `i` picked (0 All): its results shown whole, in place.
    fn search_chip(&mut self, i: usize) {
        let kind = i.checked_sub(1).and_then(|k| self.search_kinds.get(k).copied());
        let Some(s) = &self.session else { return };
        let next = kind.filter(|&k| Some(k) != self.search_kind());
        self.history.moved(self.here(), Spot::of(&self.ui()), &Where::Search(self.ui().get_search_query().into(), next));
        let v = s.search_pick(kind);
        self.start_at(Spot::default());
        self.show_search(v);
    }

    /// Downloads kind chip `i` picked (0 All): narrows the Downloads page in place.
    fn downloads_chip_picked(&mut self, i: usize) {
        let picked = i.checked_sub(1).and_then(|at| self.downloads_kinds.get(at).copied());
        let next = if picked == self.downloads_kind { None } else { picked };
        self.history.moved(self.here(), Spot::of(&self.ui()), &Where::Downloads(next));
        self.downloads_kind = next;
        self.start_at(Spot::default());
        self.show_downloads();
    }

    fn show_downloads(&mut self) {
        use nori_core::library::{download_kinds, DownloadKind};
        let ui = self.ui();
        let Some(stored) = self.downloads_stored.as_ref() else { return };
        self.downloads_kinds = download_kinds(stored);
        if self.downloads_kind.is_some_and(|k| !self.downloads_kinds.contains(&k)) {
            self.downloads_kind = None;
        }
        let chips: Vec<SharedString> = if self.downloads_kinds.is_empty() {
            Vec::new()
        } else {
            std::iter::once(SharedString::from(words::all()))
                .chain(self.downloads_kinds.iter().map(|&k| SharedString::from(words::download_kind(k))))
                .collect()
        };
        let chip = self.downloads_kind.and_then(|k| self.downloads_kinds.iter().position(|&x| x == k).map(|p| (p + 1) as i32)).unwrap_or(0);
        let picked = match self.downloads_kind {
            None => -1,
            Some(DownloadKind::Albums) => 0,
            Some(DownloadKind::Artists) => 1,
            Some(DownloadKind::Songs) => 2,
            Some(DownloadKind::Playlists) => 3,
        };
        ui.set_downloads_chips(ModelRc::new(VecModel::from(chips)));
        ui.set_downloads_chip(chip);
        ui.set_downloads_picked(picked);
        ui.set_downloaded_albums(cards(stored.albums.iter().map(album_card)));
        ui.set_downloaded_artists(cards(stored.artists.iter().map(artist_card)));
        ui.set_downloaded_playlists(cards(stored.playlists.iter().map(playlist_card)));
        self.songs = match self.downloads_kind {
            Some(DownloadKind::Songs) => stored.all_songs.clone(),
            None => stored.songs.clone(),
            _ => Vec::new(),
        };
        ui.set_more_songs(false);
        self.show_songs();
    }

    /// Tab (`by` 1) or Shift+Tab (-1) in the field on the search page: the next or the previous chip, round
    /// the ends.
    fn search_chip_step(&mut self, by: i32) {
        let n = self.search_kinds.len() as i32 + 1;
        if n > 1 {
            self.search_chip((self.ui().get_search_chip() + by).rem_euclid(n) as usize);
        }
    }

    /// The top result opened (a song plays), or played.
    fn search_top(&mut self, play: bool) {
        use nori_core::search::SearchKind;
        let Some(top) = self.search_layout.top else { return };
        self.search_used();
        if top.kind == SearchKind::Songs {
            if let Some(song) = self.search_found.songs.get(top.at as usize).cloned() {
                self.play_found(song);
            }
            return;
        }
        let card = top_card(&self.search_found, top);
        if !play {
            return self.open_card(card);
        }
        if let Some(what) = card_fetch(card.kind, card.id.to_string(), &card.source, card.mixed) {
            self.play_fetch(what);
        }
    }

    /// A song found, played alone: a search's results are not an album, and queueing the rest would have a
    /// provider fetch every one of them.
    fn play_found(&self, song: Song) {
        let query = self.ui().get_search_query().to_string();
        self.on_session(|s| s.play(vec![song], 0, false, Some(nori_core::PageOrigin::new(nori_core::OriginKind::Search, query))));
    }

    /// Escape in the field: the preview shut; on the search page, the field cleared, then the search left
    /// for the tab it was opened from.
    fn search_escaped(&mut self) {
        let ui = self.ui();
        let typed = self.top.as_ref().is_some_and(|t| !t.get_search_text().is_empty());
        if ui.get_search_preview_open() || ui.get_view() != View::Search {
            ui.set_search_preview_open(false);
        } else if typed {
            if let Some(top) = &self.top {
                top.set_search_text("".into());
            }
            self.search_edited("");
            return;
        } else {
            self.back();
        }
        if let Some(top) = &self.top {
            top.invoke_end_search();
        }
    }

    /// The arrows in the search field: the preview's line `by` lines on, past the groups' heads.
    fn search_step(&mut self, by: i32) {
        let ui = self.ui();
        if !ui.get_search_preview_open() {
            // On the search's page, down leaves the field for the first of what it found, where the keys move on.
            if by > 0 && ui.get_view() == View::Search {
                unchoose(&ui);
                if list_key(&ui, keys::Action::Down) {
                    if let Some(top) = &self.top {
                        top.invoke_end_search();
                    }
                    ui.invoke_take_keys();
                }
            }
            return;
        }
        ui.set_search_preview_at(preview_step(&ui.get_search_preview(), ui.get_search_library_only(), ui.get_search_preview_at(), by));
    }

    /// Enter in the search field: the preview's line walked to, or the search page.
    fn search_accepted(&mut self) {
        let ui = self.ui();
        let at = ui.get_search_preview_at();
        if ui.get_search_preview_open() && at >= 0 {
            self.search_pick(at as usize);
        } else {
            ui.set_search_preview_open(false);
            self.search_used();
            self.go(View::Search);
        }
    }

    /// The query searched for was sent or a result of it used: it becomes a recent search.
    fn search_used(&self) {
        self.on_session(|s| s.search_used());
    }

    /// Line `i` of the search field's preview picked: its page, its song played, or every result.
    fn search_pick(&mut self, i: usize) {
        use nori_core::search::PreviewLine;
        let ui = self.ui();
        ui.set_search_preview_open(false);
        if let Some(top) = &self.top {
            top.invoke_end_search();
        }
        let card = ui.get_search_preview().row_data(i).unwrap_or_default();
        let line = self.search_preview.get(i).copied();
        // Opening a collection records its query in open_page. A song keeps the query itself.
        if matches!(line, Some(PreviewLine::All)) {
            self.search_used();
        }
        match line {
            Some(PreviewLine::Artist { .. } | PreviewLine::Album { .. } | PreviewLine::Playlist { .. }) => {
                // Record the results without briefly opening Search and requesting its browse page.
                let Some(ask) = card_page(&card) else { return };
                self.remember_card(card);
                self.search_used();
                let results = Where::Search(ui.get_search_query().into(), self.search_kind());
                self.moved(results.clone());
                self.history.moved(results, Spot::default(), &Where::Page(ask.clone()));
                self.show_page(ask, Spot::default());
            }
            Some(PreviewLine::Song { .. }) => self.song(4, i, "", -1),
            Some(PreviewLine::All) => self.go(View::Search),
            Some(PreviewLine::Top | PreviewLine::Head { .. }) | None => {}
        }
    }

    fn play_fetch(&self, what: Fetch) {
        self.on_session(|s| s.play_later(what, false));
    }

    /// Card `id` of `kind` (`Card::kind`, or 4 a mix) next or at the end of the queue; a song card, the
    /// song alone.
    fn queue_card(&self, kind: i32, id: String, source: &SharedString, mixed: bool, next: bool) {
        if kind == 3 {
            if let Some(song) = self.shelf_songs.iter().flatten().find(|s| s.id == id) {
                self.on_session(|s| s.enqueue(vec![song.clone()], next));
            }
            return;
        }
        if let Some(what) = card_fetch(kind, id, source, mixed) {
            self.on_session(|s| s.enqueue_later(what, next));
        }
    }

    /// Card `id` of `kind` (`Card::kind`, or 4 a mix) plays, shuffled or in order.
    fn play_card(&self, kind: i32, id: String, source: &SharedString, mixed: bool, shuffle: bool) {
        if let Some(what) = card_fetch(kind, id, source, mixed) {
            self.on_session(|s| s.play_later(what, shuffle));
        }
    }

    fn list_song(&self, list: i32, i: usize) -> Option<Song> {
        match list {
            0 => self.page_songs.get(i),
            1 => self.songs.get(i),
            3 => self.queue.as_ref().and_then(|q| q.songs.get(i)),
            4 => self.preview_song(i).and_then(|at| self.search_found.songs.get(at)),
            5 => self.card_song.as_ref().and_then(|(id, source)| self.shelf_song_at(id, source)).and_then(|(shelf, at)| self.shelf_songs_of(shelf).get(at)),
            6 => self.folders.songs.get(i),
            _ => self.search_songs.get(i),
        }
        .cloned()
    }

    /// Song `id`, drawn at row `i` of `list`, and its index there now ([`nori_core::menus::held_at`]). The
    /// preview's and the song cards' (4, 5) are found by their row.
    fn list_song_of(&self, list: i32, i: usize, id: &str) -> Option<(usize, Song)> {
        let songs: &[Song] = match list {
            0 => &self.page_songs,
            1 => &self.songs,
            3 => self.queue.as_ref().map_or(&[], |q| &q.songs[..]),
            4 | 5 => return self.list_song(list, i).map(|one| (i, one)),
            6 => &self.folders.songs,
            _ => &self.search_songs,
        };
        let at = nori_core::menus::held_at(songs, i, |s| s.id == id)?;
        Some((at, songs[at].clone()))
    }

    /// The search song at line `i` of the preview, by its place in the search's songs.
    fn preview_song(&self, i: usize) -> Option<usize> {
        match self.search_preview.get(i) {
            Some(nori_core::search::PreviewLine::Song { at }) => Some(*at as usize),
            _ => None,
        }
    }

    /// The menu of song `id` at row `i` of `list`, made as it opens. A song of a playlist the profile may
    /// change also offers to take it out, after Add to playlist.
    fn song_menu(&self, list: i32, i: usize, id: &str) -> ModelRc<SongGo> {
        let Some((i, one)) = self.list_song_of(list, i, id) else { return ModelRc::default() };
        // The page's own songs are list 0: their menu leaves out the page's album or artist.
        let ui = self.ui();
        let page = (list == 0).then(|| ui.get_page_id().to_string()).filter(|id| !id.is_empty()).and_then(|id| match ui.get_page_kind() {
            PageLayout::Album => Some(nori_core::PageOrigin::new(nori_core::OriginKind::Album, id)),
            PageLayout::Artist => Some(nori_core::PageOrigin::new(nori_core::OriginKind::Artist, id)),
            PageLayout::List => None,
        });
        let mut lines = self.menu_lines(one, false, page);
        if list == 0 {
            // Its place in the playlist's own order; sorted, it only offers removal.
            let own = self.page_order().is_none_or(|o| o.order.is_own());
            let edits = self.own_songs(i).map_or_else(Vec::new, |(songs, at)| nori_core::menus::playlist_edits(at as u32, songs.len() as u32, self.page_playlist().is_some(), own));
            let at = lines.iter().position(|l| l.kind == 7).map_or(lines.len(), |p| p + 1);
            lines.splice(at..at, edits.into_iter().map(|e| {
                let (title, kind) = match e {
                    PlaylistEdit::MoveUp => (words::move_up(), 20),
                    PlaylistEdit::MoveDown => (words::move_down(), 21),
                    PlaylistEdit::Remove => (words::remove_from_playlist(), 18),
                };
                SongGo { title: title.into(), kind, id: SharedString::default(), place: SongPlace::Main, enabled: true, filled: false, ..Default::default() }
            }));
        }
        ModelRc::new(VecModel::from(lines))
    }

    /// The menu of the song playing, with the player's lines.
    fn player_menu(&self) -> ModelRc<SongGo> {
        self.song.clone().map_or_else(ModelRc::default, |one| ModelRc::new(VecModel::from(self.menu_lines(one, true, None))))
    }

    /// `one`'s menu as the core lists it (menus.rs's `song_menu`), its rows first in their groups' order and
    /// then its glyphs (`SongPlace`); `player`: opened from the player, `page` the album or artist page it is
    /// opened on.
    fn menu_lines(&self, one: Song, player: bool, page: Option<nori_core::PageOrigin>) -> Vec<SongGo> {
        use nori_core::menus::{song_menu, SongAction as A, SongDownload, SongMenuPlace};
        let Some(s) = self.session.as_ref() else { return Vec::new() };
        let one = s.song_shown(one);
        let starred = self.heart(&one);
        let download = if s.rules().downloads { s.download_state(&nori_core::Keyed::key(&one)) } else { SongDownload::None };
        let lyrics = player && self.lyrics.as_ref().is_some_and(|l| !l.is_empty());
        let excluded = s.core.mix_excluded_songs().is_ok_and(|keys| keys.contains(&nori_core::Keyed::key(&one)));
        let quality = words::quality(&one);
        let song_id = one.id.clone();
        let listed_rating = one.user_rating;
        let shown_on = nori_plugins::Items::Songs(vec![one.clone()]);
        let account = s.rules().account;
        let items = song_menu(one, starred.unwrap_or_default(), excluded, download, player, lyrics, starred.is_some(), account, s.rules().shares, s.rules().playlists, s.rules().downloads, s.rules().radio, s.rules().asks, page);
        let lines = items.into_iter().map(|m| {
            let (kind, id) = match &m.action {
                A::Favourite { .. } => (0, String::new()),
                A::GoToAlbum { id } => (1, id.clone()),
                A::GoToArtist { id, .. } => (2, id.clone()),
                A::Download => (3, String::new()),
                A::Radio => (4, String::new()),
                A::PlayNext => (5, String::new()),
                A::AddToQueue => (6, String::new()),
                A::AddToPlaylist => (7, String::new()),
                A::RemoveDownload => (8, String::new()),
                A::StopDownload => (9, String::new()),
                A::AddToLibrary => (10, String::new()),
                A::ExcludeFromMixes { on } => (if *on { 12 } else { 19 }, String::new()),
                A::Share => (13, String::new()),
                A::Details => (14, String::new()),
                A::Lyrics => (16, String::new()),
                A::SleepTimer => (17, String::new()),
            };
            let filled = matches!(m.action, A::Favourite { on: false });
            let place = match m.place {
                SongMenuPlace::Title => SongPlace::Title,
                SongMenuPlace::Names => SongPlace::Names,
                SongMenuPlace::Glyphs => SongPlace::Glyphs,
                SongMenuPlace::Line if m.more => SongPlace::Rest,
                SongMenuPlace::Line => SongPlace::Main,
            };
            SongGo { title: words::song_action(&m.action).into(), kind, id: id.into(), place, enabled: m.enabled, filled, ..Default::default() }
        });
        let rating = s.core.rating(&song_id, listed_rating) as i32;
        let plugins = self.plugin_menus[3].iter().enumerate().filter(|(_, e)| nori_plugins::menu_entry_shown(e, &shown_on, account)).map(|(i, e)| SongGo {
            title: e.label.as_str().into(),
            kind: PLUGIN_MENU + i as i32,
            id: SharedString::default(),
            place: SongPlace::Rest,
            enabled: true,
            filled: false,
            scale: e.scale as i32,
            value: if e.scale > 0 { rating } else { 0 },
        });
        let note = quality.map(|q| SongGo { title: q.into(), place: SongPlace::Note, ..Default::default() });
        let mut lines: Vec<SongGo> = lines.chain(plugins).chain(note).collect();
        lines.sort_by_key(|l| [SongPlace::Main, SongPlace::Names, SongPlace::Rest, SongPlace::Title, SongPlace::Note, SongPlace::Glyphs].iter().position(|p| *p == l.place));
        lines
    }

    /// Plays song `id` at row `i` of `list` (`how` -1), or does its menu's line `how` (`SongGo::kind`).
    fn song(&mut self, list: i32, i: usize, id: &str, how: i32) {
        if list == 5 {
            if let Some((shelf, at)) = self.card_song.as_ref().and_then(|(id, source)| self.shelf_song_at(id, source)) {
                self.home_song(shelf, at, how);
            }
            return;
        }
        let Some((i, one)) = self.list_song_of(list, i, id) else { return };
        if (list == 2 || list == 4) && how == -1 {
            self.search_used();
            return self.play_found(one);
        }
        let (songs, origin) = match list {
            0 => (self.page_songs.clone(), self.page_fetch.as_ref().map(Fetch::origin)),
            1 => (self.songs.clone(), (self.ui().get_view() == View::Downloads).then(|| nori_core::PageOrigin::new(nori_core::OriginKind::Downloads, ""))),
            3 => (self.queue.as_ref().map(|q| q.songs.to_vec()).unwrap_or_default(), None),
            6 => (self.folders.songs.clone(), self.folders.selected().map(|(_, id)| nori_core::PageOrigin::new(nori_core::OriginKind::Folder, id.clone()))),
            _ => (self.search_songs.clone(), None),
        };
        match how {
            -1 if list == 3 => self.on_session(|s| s.jump(i)),
            -1 if list == 0 && matches!(self.page_fetch, Some(Fetch::Album(..) | Fetch::DownloadedAlbum(..))) => self.on_session(|s| {
                s.keep_playing(songs, i, origin);
            }),
            -1 => self.on_session(|s| s.play(songs, i, false, origin)),
            18 => self.edit_playlist(i, PlaylistEdit::Remove),
            20 => self.edit_playlist(i, PlaylistEdit::MoveUp),
            21 => self.edit_playlist(i, PlaylistEdit::MoveDown),
            _ => self.song_act(one, how),
        }
    }

    /// Song `i` of Home's section `shelf`: played with the section's songs after it (`how` -1), or its menu's
    /// line `how` (`SongGo::kind`).
    /// Shows Home's section `shown-shelf` whole: a source's feed shelf as it is, a row of the profile's from
    /// its first page (the shelf's own, shown meanwhile), then a page after another as the grid nears its end.
    fn row_open(&mut self) -> Option<Req> {
        let ui = self.ui();
        let at = ui.get_shown_shelf().max(0) as usize;
        let shelf = self.shelves.row_data(at).map(|s| s.cards).unwrap_or_default();
        ui.set_shelf_cards(shelf.clone());
        ui.set_shelf_more(false);
        self.row_view = None;
        let row = (*self.shelf_rows.get(at)?)?;
        let mut pages = Paged::new(0);
        let offset = pages.ask()?;
        let songs = self.shelf_songs.get(at).cloned().unwrap_or_default();
        self.row_view = Some(RowView { at, row, cards: shelf.iter().collect(), songs, pages });
        Some(Req::Page(PageAsk::HomeRow { row, offset }))
    }

    /// The next page of the row shown whole, when more may follow and none is on its way.
    fn row_more(&mut self) {
        let Some(v) = &mut self.row_view else { return };
        if let Some(offset) = v.pages.ask() {
            let row = v.row;
            self.load(Req::Page(PageAsk::HomeRow { row, offset }));
        }
    }

    /// A page of the row shown whole: in place from its offset (the stored page, then the server's), and
    /// whether more follow (`browse::home_row_more`).
    fn row_page(&mut self, req: &Req, got: PageGot) {
        let &Req::Page(PageAsk::HomeRow { row, offset }) = req else { return };
        let Some(v) = self.row_view.as_mut().filter(|v| v.row == row) else { return };
        let (fresh, songs, count): (Vec<Card>, Vec<Song>, usize) = match got {
            PageGot::Albums(a) => (a.iter().map(album_card).collect(), Vec::new(), a.len()),
            PageGot::Playlists(p) => (p.iter().map(playlist_card).collect(), Vec::new(), p.len()),
            PageGot::Songs { songs, .. } => (songs.iter().map(song_card).collect(), songs.clone(), songs.len()),
            _ => return,
        };
        let more = nori_core::browse::home_row_page(row, offset).is_some_and(|shelf| nori_core::browse::home_row_more(shelf, count as u32));
        if !v.pages.answered(&offset, more.then_some(offset + count as u32)) {
            return;
        }
        v.cards.truncate(offset as usize);
        v.cards.extend(fresh);
        v.songs.truncate(offset as usize);
        v.songs.extend(songs);
        let (cards, more) = (v.cards.clone(), v.pages.more());
        let ui = self.ui();
        ui.set_shelf_cards(ModelRc::new(VecModel::from(cards)));
        ui.set_shelf_more(more);
    }

    fn home_song(&mut self, shelf: usize, i: usize, how: i32) {
        let songs = self.shelf_songs_of(shelf);
        let Some(one) = songs.get(i).cloned() else { return };
        match how {
            -1 => {
                let songs = songs.to_vec();
                self.on_session(|s| s.play(songs, i, false, None));
            }
            _ => self.song_act(one, how),
        }
    }

    /// The songs of Home's shelf `shelf`: on its Show all, all its pages that have come.
    fn shelf_songs_of(&self, shelf: usize) -> &[Song] {
        match self.row_view.as_ref().filter(|v| v.at == shelf && self.ui().get_view() == View::Shelf) {
            Some(v) => &v.songs,
            None => self.shelf_songs.get(shelf).map_or(&[], Vec::as_slice),
        }
    }

    /// Song card `id` of `source`'s shelf and place there.
    fn shelf_song_at(&self, id: &str, source: &str) -> Option<(usize, usize)> {
        (0..self.shelf_songs.len()).find_map(|shelf| Some((shelf, self.shelf_songs_of(shelf).iter().position(|s| s.id == id && card_source(&s.source) == source)?)))
    }

    fn home_song_menu(&self, shelf: usize, i: usize) -> ModelRc<SongGo> {
        match self.shelf_songs.get(shelf).and_then(|v| v.get(i)) {
            Some(one) => ModelRc::new(VecModel::from(self.menu_lines(one.clone(), false, None))),
            None => ModelRc::default(),
        }
    }

    /// The player's menu line `how` (`SongGo::kind`), for the song playing.
    fn player_act(&mut self, how: i32) {
        match how {
            16 => self.lyrics_sheet(true),
            17 => {
                let running = self.session.as_ref().is_some_and(|s| s.sleep() != nori_core::sleep::Sleep::Off);
                self.sleep_choices = nori_core::menus::sleep_choices(running);
                let ui = self.ui();
                ui.set_sleep_choices(ModelRc::new(VecModel::from(self.sleep_choices.iter().map(|c| SharedString::from(words::sleep_choice(c))).collect::<Vec<_>>())));
                ui.invoke_show_sleep();
            }
            _ => {
                if let Some(one) = self.song.clone() {
                    self.song_act(one, how);
                }
            }
        }
    }

    /// Menu line `how` (`SongGo::kind`) for `one`, wherever its menu opened.
    fn song_act(&mut self, one: Song, how: i32) {
        match how {
            0 => self.star(&one),
            3 => self.on_session(|s| s.download(vec![one])),
            4 => self.on_session(|s| s.play_later(Fetch::Radio(one.id, one.source), false)),
            5 | 6 => self.on_session(|s| s.enqueue(vec![one], how == 5)),
            7 => self.pick_playlist(PlaylistInput::Songs(vec![one])),
            8 => self.ask_remove(vec![nori_core::Keyed::key(&one)]),
            9 => self.on_session(|s| s.downloads_remove(&[nori_core::Keyed::key(&one)])),
            10 => self.on_session(|s| s.star(one.source, nori_core::client::Starrable::Song, one.id, true)),
            12 | 19 => {
                let done = self.session.as_ref().is_some_and(|s| s.core.mix_excluded_set(nori_core::Keyed::key(&one), how == 12).is_ok());
                if done {
                    self.say(if how == 12 { words::excluded_from_mixes() } else { words::back_in_mixes() }, false);
                }
            }
            13 => self.ask_share(nori_core::share::ShareKind::Song, one.source.clone(), one.id.clone(), &one.title, &one.artist, &one.cover_art.clone().unwrap_or_default()),
            14 => {
                let one = match &self.session {
                    Some(s) => s.song_shown(one),
                    None => one,
                };
                let ui = self.ui();
                let rows = words::details(&one).into_iter().map(|(label, value)| Detail { label: label.into(), value: value.into(), link: SharedString::default() });
                ui.set_details(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
                ui.set_details_open(true);
                self.details_song = Some(one.id.clone());
                if self.plugins_fill(nori_plugins::Place::SongInfo) {
                    let (host, tx) = (self.plugin_host().clone(), self.tx.clone());
                    nori_host::spawn("nori-plugin-info", move || tx.send(Msg::SongInfo { song: one.id.clone(), groups: nori_core::transport::block_on(host.song_info(one, crate::i18n_gen::language().into())) }));
                }
            }
            k if k >= PLUGIN_SCALE => {
                let idx = ((k - PLUGIN_SCALE) / 10) as usize;
                let step = (k - PLUGIN_SCALE) % 10;
                self.plugin_scale_run(3, idx, step, nori_plugins::Items::Songs(vec![one]));
            }
            k if k >= PLUGIN_MENU => self.plugin_menu_run(3, (k - PLUGIN_MENU) as usize, nori_plugins::Items::Songs(vec![one])),
            _ => {}
        }
        if matches!(how, 3 | 8 | 9 | 10) {
            self.mark_playing();
        }
    }

    /// The sleep timer's choice `i`.
    fn sleep(&mut self, i: usize) {
        let Some(c) = self.sleep_choices.get(i).copied() else { return };
        self.on_session(|s| s.sleep_pick(c));
    }

    /// Fills the lyrics' sheet from the lyrics shown, opening it when `open`.
    fn lyrics_sheet(&self, open: bool) {
        let Some(l) = &self.lyrics else { return };
        let pick = l.pick();
        let ui = self.ui();
        ui.set_lyrics_from(words::lyrics_from(&pick.origin, pick.lyrics.synced, pick.lyrics.word_timed, &|id| self.plugin_name(id)).into());
        ui.set_lyrics_timing(words::lyrics_timing(pick.lyrics.timing).into());
        ui.set_lyrics_shift(words::lyrics_shift(pick.lyrics.timing.offset_ms()).into());
        ui.set_lyrics_yours(matches!(pick.lyrics.timing, nori_core::LyricsTiming::Yours { .. }));
        if open {
            ui.set_lyrics_sheet_open(true);
        }
    }

    /// The lyrics shown a step sooner (`dir` > 0), later (< 0) or back to the check's timing (0); they
    /// come back as [`Msg::Lyrics`].
    fn lyrics_nudge(&mut self, dir: i32) {
        if let Some(s) = &self.session {
            s.lyrics_nudge(dir);
        }
    }

    /// Shows what the session's lyrics view shows for the song heard; another song's is let go.
    fn lyrics_now(&mut self, now: LyricsNow) {
        if now.song() != self.heard.as_ref() {
            return;
        }
        let ui = self.ui();
        match now {
            LyricsNow::Shown { pick, .. } => {
                let l = crate::lyrics::SongLyrics::new(pick, self.position_now(), self.lyric_faces.clone());
                ui.set_lyrics_lines(l.lines());
                ui.set_lyrics_lane(l.lane());
                ui.set_lyrics_synced(l.synced());
                ui.set_lyrics_note(if l.is_empty() { words::no_lyrics_for_song().into() } else { l.credit(&|id| self.plugin_name(id)).into() });
                ui.set_lyrics_waiting(false);
                self.lyrics = Some(l);
                self.lyrics_sheet(false);
                self.lyrics_step(true);
            }
            // The last song's lines stay (faded out while waiting) until this one's come.
            LyricsNow::Looking { .. } => {
                self.lyrics = None;
                ui.set_lyrics_active(-1);
                ui.set_lyrics_note(crate::i18n_gen::tr("Looking for lyrics…").into());
                ui.set_lyrics_waiting(true);
            }
            LyricsNow::Failed { .. } | LyricsNow::NoSong => {
                self.lyrics = None;
                ui.set_lyrics_lines(ModelRc::default());
                ui.set_lyrics_active(-1);
                ui.set_lyrics_note(if matches!(now, LyricsNow::Failed { .. }) { words::lyrics_failed().into() } else { "".into() });
                ui.set_lyrics_waiting(false);
            }
        }
    }

    /// Opens the playlist picker for `songs`: the core is asked which playlists they may go into and what
    /// each has of them, shown when they come.
    fn pick_playlist(&mut self, input: PlaylistInput) {
        let Some(session) = &self.session else { return };
        self.picker_serial += 1;
        session.playlist_choices(self.picker_serial, input);
        self.picking.clear();
        let ui = self.ui();
        ui.set_picker_query("".into());
        ui.set_picker_naming(false);
        ui.set_picker_loading(true);
        ui.set_picker_open(true);
        self.picker_shown(Vec::new());
    }

    /// The queue's songs in play order go into a playlist picked next.
    fn keep_queue(&mut self) {
        let songs: Vec<Song> = self.queue.as_ref().map(|q| q.rows.order.iter().filter_map(|&i| q.songs.get(i as usize).cloned()).collect()).unwrap_or_default();
        if !songs.is_empty() {
            self.pick_playlist(PlaylistInput::Songs(songs));
        }
    }

    /// The picker's playlists, each saying what it has of the songs.
    fn picker_shown(&mut self, choices: Vec<nori_core::menus::PlaylistChoice>) {
        let asked = self.picking.len() as u32;
        let shown = choices.iter().map(|c| PlaylistChoice {
            title: c.playlist.name.as_str().into(),
            sub: match &c.refused {
                Some(why) => self.refusal_line(why),
                None => words::playlist_holds(c.holds, asked, c.playlist.song_count),
            }
            .into(),
            art: c.playlist.cover_art.clone().unwrap_or_default().into(),
            full: c.adds.is_empty(),
        });
        self.ui().set_picker_choices(ModelRc::new(VecModel::from(shown.collect::<Vec<_>>())));
        self.picker = choices;
    }

    /// Whether the profile may change `p`: nori's own always; a source's as the core's `playlist_editable`
    /// says, signed in to that source as its user, by that source's rules.
    fn editable(&self, p: &nori_core::Playlist) -> bool {
        let Some(s) = &self.session else { return false };
        let user = self.source_profile(&p.source).map(|sv| sv.user).unwrap_or_default();
        s.client.playlist_editable_in(p, &user)
    }

    /// Adds the songs the picker is open for to its playlist `i`, or to a new one named `name`.
    fn add_to_playlist(&mut self, to: Result<usize, String>) {
        self.ui().set_picker_open(false);
        let songs = std::mem::take(&mut self.picking);
        if songs.is_empty() {
            return;
        }
        match to {
            Ok(i) => {
                let Some(c) = self.picker.get(i) else { return };
                let (playlist, songs) = (c.playlist.clone(), c.adds.clone());
                let (done, change) = (words::added_to_playlist(&playlist.name), PlaylistChange::Changed(playlist_ask(&playlist)));
                self.playlist_change(move |h| h.playlist_change(playlist, nori_core::sources::PlaylistChange::Add { songs }), done, change);
            }
            Err(name) => {
                let name = name.trim().to_string();
                if !name.is_empty() {
                    let done = words::playlist_created(&name);
                    self.playlist_change(move |h| h.playlist_make(name, songs).map(|()| PlaylistChanged::Done { kept: Default::default() }), done, PlaylistChange::Made);
                }
            }
        }
    }

    /// Reviews the import of the public Spotify playlist or album `link` names, once read.
    fn import_playlist_link(&mut self, link: String) {
        let ui = self.ui();
        ui.set_link_import_open(false);
        ui.set_link_import_link("".into());
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        let serial = self.import_opened();
        self.import_link = Some(link.clone());
        let tx = self.tx.clone();
        nori_host::spawn("nori-link-read", move || tx.send(Msg::ImportRead(serial, handle.playlist_link_read(link))));
    }

    /// Asks for a playlist file and reads its lists ([`Msg::ImportFile`]).
    fn import_playlist_file(&self) {
        let tx = self.tx.clone();
        nori_host::spawn("nori-import-file", move || {
            let Some(file) = pollster::block_on(rfd::AsyncFileDialog::new().pick_file()) else { return };
            let lists = std::fs::read(file.path()).map(|bytes| nori_core::m3u::playlist_file_read(Some(file.file_name()), bytes)).unwrap_or_default();
            tx.send(Msg::ImportFile(lists));
        });
    }

    /// A picked file's lists: none is said, one is reviewed, several are offered to choose from.
    fn import_file_read(&mut self, mut lists: Vec<nori_core::m3u::ImportList>) {
        match lists.len() {
            0 => self.say(words::import_file_empty(), true),
            1 => {
                self.import_opened();
                self.import_review(lists.remove(0), false);
            }
            _ => {
                self.ui().set_import_lists(ModelRc::new(VecModel::from(lists.iter().map(crate::import::list_line).collect::<Vec<_>>())));
                self.import_lists = lists;
            }
        }
    }

    fn import_list_chosen(&mut self, i: usize) {
        self.ui().set_import_lists(ModelRc::default());
        if i < self.import_lists.len() {
            let list = std::mem::take(&mut self.import_lists).swap_remove(i);
            self.import_opened();
            self.import_review(list, false);
        }
    }

    /// A new import opens on its own page, reading: the serial its answers carry.
    fn import_opened(&mut self) -> u32 {
        (self.review, self.import_link) = (None, None);
        self.go(View::Import);
        let ui = self.ui();
        ui.set_import_title("".into());
        ui.set_import_line("".into());
        ui.set_import_rows(ModelRc::default());
        ui.set_import_can_create(false);
        ui.set_import_answering(false);
        ui.set_import_progress(-1.0);
        ui.set_sketch(ModelRc::new(VecModel::from(sketch_of(Some(nori_core::sketch::Reading::Songs)))));
        ui.set_loading(true);
        self.import_serial.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// `list` under review: shown, and its songs matched a page at a time ([`Msg::ImportMatched`]) while
    /// this import stays open.
    fn import_review(&mut self, list: nori_core::m3u::ImportList, cut: bool) {
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        // The page's own waiting ends; another page shown meanwhile keeps its own.
        if self.ui().get_view() == View::Import {
            self.ui().set_loading(false);
        }
        let songs = list.songs.clone();
        self.review = Some(crate::import::Review::new(list, cut, self.import_link.clone()));
        self.review_shown();
        let (tx, open) = (self.tx.clone(), self.import_serial.clone());
        let serial = open.load(std::sync::atomic::Ordering::Relaxed);
        nori_host::spawn("nori-import-match", move || {
            let mut from = Some(0);
            while let Some(at) = from.filter(|_| open.load(std::sync::atomic::Ordering::Relaxed) == serial) {
                let page = handle.playlist_link_match(songs.clone(), at);
                from = page.as_ref().ok().and_then(|p| p.next);
                tx.send(Msg::ImportMatched(serial, at, page));
            }
        });
    }

    /// Whether an answer for import `serial` is for the one open, on its page or not: its songs go on being
    /// looked for while another page shows.
    fn import_current(&self, serial: u32) -> bool {
        serial == self.import_serial.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn import_read(&mut self, serial: u32, read: Result<nori_core::m3u::LinkRead, nori_core::transport::NetError>) {
        if !self.import_current(serial) {
            return;
        }
        match read {
            Ok(nori_core::m3u::LinkRead::List { list, cut }) => self.import_review(list, cut),
            Ok(other) => self.import_failed(words::link_unread(&other).to_string()),
            Err(e) => self.import_failed(words::net_error(&e)),
        }
    }

    fn import_matched(&mut self, serial: u32, from: u32, page: Result<nori_core::m3u::LinkMatches, nori_core::transport::NetError>) {
        if !self.import_current(serial) {
            return;
        }
        match (page, self.review.as_mut()) {
            (Ok(page), Some(review)) => {
                review.review.matched(from, page.found);
                self.review_shown();
            }
            (Err(e), _) => self.import_failed(words::net_error(&e)),
            (Ok(_), None) => {}
        }
    }

    fn import_failed(&mut self, why: String) {
        self.review = None;
        let ui = self.ui();
        ui.set_import_rows(ModelRc::default());
        ui.set_import_progress(-1.0);
        if ui.get_view() == View::Import {
            ui.set_loading(false);
            ui.set_failed(why.into());
        } else {
            self.say(&why, true);
        }
    }

    fn review_shown(&self) {
        let (ui, Some(review)) = (self.ui(), self.review.as_ref()) else { return };
        ui.set_import_title(review.title().into());
        ui.set_import_line(review.line().into());
        ui.set_import_rows(ModelRc::new(VecModel::from(review.rows())));
        ui.set_import_can_create(review.review.ready());
        ui.set_import_answering(review.answering.is_some());
        ui.set_import_progress(review.progress().unwrap_or(-1.0));
    }

    /// Row `i`'s stand-ins: the profile's search for its words.
    fn stand_ins_open(&mut self, i: usize) {
        let Some(review) = self.review.as_mut() else { return };
        let Some(entry) = review.review.list.songs.get(i).cloned() else { return };
        review.standing = Some(i);
        let ui = self.ui();
        ui.set_stand_in_title(entry.title.as_str().into());
        ui.set_stand_in_artist(entry.artist.as_str().into());
        let query = nori_core::m3u::import_query(entry);
        ui.set_stand_in_query(query.as_str().into());
        ui.set_stand_in_open(true);
        self.stand_ins_search(query);
    }

    fn stand_ins_search(&mut self, query: String) {
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        let Some((i, entry)) = self.review.as_ref().and_then(|r| r.standing.map(|i| (i, r.review.list.songs[i].clone()))) else { return };
        let ui = self.ui();
        ui.set_stand_in_busy(true);
        ui.set_stand_in_rows(ModelRc::default());
        let (tx, serial) = (self.tx.clone(), self.import_serial.load(std::sync::atomic::Ordering::Relaxed));
        nori_host::spawn("nori-stand-ins", move || tx.send(Msg::StandIns(serial, i, handle.playlist_import_candidates(entry, query))));
    }

    fn stand_ins_found(&mut self, serial: u32, i: usize, found: Result<Vec<Song>, nori_core::transport::NetError>) {
        let current = self.import_current(serial);
        let Some(review) = self.review.as_mut().filter(|r| current && r.standing == Some(i)) else { return };
        review.stand_ins = found.unwrap_or_default();
        let rows: Vec<_> = review.stand_ins.iter().map(crate::import::song_line).collect();
        let ui = self.ui();
        ui.set_stand_in_busy(false);
        ui.set_stand_in_rows(ModelRc::new(VecModel::from(rows)));
    }

    /// The song standing for the row whose stand-ins show: stand-in `chosen`, or none (left out).
    fn stand_in_chosen(&mut self, chosen: Option<usize>) {
        let Some(review) = self.review.as_mut() else { return };
        let Some(i) = review.standing.take() else { return };
        let song = chosen.and_then(|c| review.stand_ins.get(c)).cloned();
        review.review.choose(i, song);
        self.ui().set_stand_in_open(false);
        self.review_shown();
    }

    /// The import made a playlist named `name` of the songs chosen; Back goes to the playlists.
    fn import_create(&mut self, name: &str) {
        if name.is_empty() {
            return;
        }
        let Some(review) = self.review.take().filter(|r| r.review.ready()) else { return };
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        self.ui().set_import_naming(false);
        let name = name.to_string();
        let tx = self.tx.clone();
        nori_host::spawn("nori-import-create", move || {
            tx.send(match handle.playlist_import_make(name.clone(), review.link, review.review.list, review.review.picks) {
                Ok(()) => Msg::Playlist { text: words::playlist_created(&name), change: PlaylistChange::Made },
                Err(e) => Msg::Note { text: words::playlist_failed(&words::net_error(&e)), error: true },
            })
        });
        self.go(View::Playlists);
    }

    /// The imported playlist shown read again from its link ([`Msg::Synced`]).
    fn sync_playlist(&mut self) {
        let Some(p) = self.page_playlist().cloned() else { return };
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        self.say(words::syncing(), false);
        let tx = self.tx.clone();
        nori_host::spawn("nori-import-sync", move || tx.send(Msg::Synced(p.clone(), handle.playlist_import_update(p))));
    }

    /// What syncing `playlist` did: said, its page read again, and the songs it could not find offered
    /// to choose songs for.
    fn synced(&mut self, playlist: nori_core::Playlist, done: Result<nori_core::imported::ImportUpdated, nori_core::transport::NetError>) {
        use nori_core::imported::ImportUpdated;
        match done {
            Ok(ImportUpdated::Done { added, removed, ask }) => {
                self.playlist_changed(&words::synced(added, removed), PlaylistChange::Changed(playlist_ask(&playlist)));
                if !ask.is_empty() {
                    self.import_opened();
                    self.ui().set_loading(false);
                    self.review = Some(crate::import::Review::missed(playlist, ask));
                    self.review_shown();
                }
            }
            Ok(ImportUpdated::Unreadable) => self.say(words::sync_unreadable(), true),
            // Syncing by itself already: its page is read again once it ends.
            Ok(ImportUpdated::Busy) => {}
            Err(e) => self.say(&words::sync_failed(&words::net_error(&e)), true),
        }
    }

    /// Imported playlists synced by themselves: the playlists read again, and the one shown in place.
    fn imports_synced(&mut self) {
        self.on_session(|s| s.load(Req::Page(PageAsk::Playlists)));
        if self.ui().get_view() != View::Page {
            return;
        }
        let Some(ask) = self.page_playlist().map(playlist_ask) else { return };
        self.load(Req::Page(ask));
        self.ui().set_loading(false);
    }

    /// The songs a sync asked about, answered with what was chosen for them; Back goes to the playlist.
    fn import_done(&mut self) {
        let Some(review) = self.review.take() else { return };
        let Some((playlist, asked)) = review.answering else { return };
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        let (picks, chosen) = (review.review.picks.clone(), review.review.found());
        let tx = self.tx.clone();
        nori_host::spawn("nori-import-answer", move || {
            let (text, change) = (words::added_to_playlist(&playlist.name), PlaylistChange::Changed(playlist_ask(&playlist)));
            match handle.playlist_import_answer(playlist, asked, picks) {
                Ok(()) if chosen > 0 => tx.send(Msg::Playlist { text, change }),
                Ok(()) => {}
                Err(e) => tx.send(Msg::Note { text: words::playlist_failed(&words::net_error(&e)), error: true }),
            }
        });
        self.back();
    }

    /// The playlist shown, while the profile may change it.
    fn page_playlist(&self) -> Option<&nori_core::Playlist> {
        match &self.page {
            Some(PageShown::Playlist { editable, .. }) => editable.as_ref(),
            _ => None,
        }
    }

    /// The order the playlist page's songs show in, once read.
    fn page_order(&self) -> Option<&PlaylistShown> {
        match &self.page {
            Some(PageShown::Playlist { order, .. }) => order.as_deref(),
            _ => None,
        }
    }

    /// The page's songs as the playlist itself holds them, and where shown row `row` stands among them;
    /// none for a row the page does not show.
    fn own_songs(&self, row: usize) -> Option<(Vec<&Song>, usize)> {
        let Some(o) = self.page_order() else { return (row < self.page_songs.len()).then(|| (self.page_songs.iter().collect(), row)) };
        let &at = o.places.get(row)?;
        Some((in_own_order(self.page_songs.iter(), &o.places), at as usize))
    }

    /// The playlist page's orders in its menu ([`PlaylistShown`]), none on another page or where the core
    /// offers none.
    fn show_page_sorts(&self) {
        use nori_core::browse::playlist_song_sort_direction;
        let ui = self.ui();
        let Some(o) = self.page_order() else { return ui.set_page_sorts(ModelRc::default()) };
        let (labels, ways, at) = sort_menu(&o.sorts, o.order.sort, o.order.reversed, words::playlist_song_sort, playlist_song_sort_direction);
        ui.set_page_sorts(labels);
        ui.set_page_sort_ways(ways);
        ui.set_page_sort(at);
    }

    /// Order `at` of the playlist page's menu picked: the order shown turns around, another starts its own way
    /// (`playlist_song_order_picked`), kept for this playlist; the rows slide to their new places.
    fn sort_page(&mut self, at: usize) {
        use nori_core::browse::{playlist_song_order_kept, playlist_song_order_picked, playlist_songs_in_order};
        let Some(PageShown::Playlist { order: Some(o), .. }) = &mut self.page else { return };
        let Some(&picked) = o.sorts.get(at) else { return };
        o.order = playlist_song_order_picked(o.order, picked);
        let kept = playlist_song_order_kept(o.playlist.clone(), o.order);
        let own = in_own_order(self.page_songs.iter().cloned(), &o.places);
        let ordered = playlist_songs_in_order(&own, o.order);
        (o.places, o.sorts) = (ordered.places, ordered.sorts);
        let songs = in_places(own, &o.places);
        let settings = &self.root.app.settings;
        let mut prefs = settings.current().unwrap_or_default();
        prefs.list_prefs.insert(kept.key, kept.value);
        settings.put(prefs);
        let moves = self.newer_songs(songs);
        self.show_page_sorts();
        self.show_page_rows(&moves);
    }

    /// Moves the playlist's entry shown at row `row`, or takes it out. The playlist is changed in its own
    /// order, whatever order its page shows.
    fn edit_playlist(&self, row: usize, edit: PlaylistEdit) {
        let Some(p) = self.page_playlist().cloned() else { return };
        let Some((own, index)) = self.own_songs(row) else { return };
        let songs = own.into_iter().map(|s| s.id.clone()).collect();
        let done = if edit == PlaylistEdit::Remove { words::removed_from_playlist(&p.name) } else { words::moved().into() };
        let change = PlaylistChange::Changed(playlist_ask(&p));
        self.playlist_change(move |h| h.playlist_change(p, nori_core::sources::PlaylistChange::Edit { songs, index: index as u32, edit }), done, change);
    }

    fn save_playlist(&mut self, card: Card, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.ui().set_rename_open(false);
        let p = card_playlist(&card);
        let cover = self.picked_cover.take();
        let (done, name) = (crate::i18n_gen::tr("Playlist saved").into(), name.to_string());
        let change = PlaylistChange::Changed(playlist_ask(&p));
        self.playlist_change(move |h| h.playlist_change(p, nori_core::sources::PlaylistChange::Details { name, cover }), done, change);
    }

    fn delete_playlist(&self, card: Card) {
        self.ui().set_delete_open(false);
        let p = card_playlist(&card);
        let (done, change) = (words::playlist_deleted(&p.name), PlaylistChange::Deleted(playlist_ask(&p)));
        self.playlist_change(move |h| h.playlist_change(p, nori_core::sources::PlaylistChange::Delete), done, change);
    }

    /// Changes a playlist where it is kept, off this thread; `done` is said once that took it.
    fn playlist_change(&self, change_it: impl FnOnce(&nori_host::session::Handle) -> Result<PlaylistChanged, nori_core::transport::NetError> + Send + 'static, done: String, change: PlaylistChange) {
        let Some(handle) = self.session.as_ref().map(|s| nori_host::session::Handle::clone(s)) else { return };
        let tx = self.tx.clone();
        nori_host::spawn("nori-playlist-write", move || {
            let note = match change_it(&handle) {
                Ok(PlaylistChanged::Done { .. }) => Msg::Playlist { text: done, change },
                Ok(PlaylistChanged::Refused { why }) => Msg::PlaylistRefused(why),
                Err(e) => Msg::Note { text: words::playlist_failed(&words::net_error(&e)), error: true },
            };
            tx.send(note);
        });
    }

    /// Refresh the collection in place, or leave the deleted playlist's page.
    fn playlist_changed(&mut self, text: &str, change: PlaylistChange) {
        use nori_core::settings::HomeRow;
        self.say(text, false);
        let ui = self.ui();
        let view = ui.get_view();
        self.on_session(|s| {
            match view {
                View::All => s.load(self.library_req()),
                View::Home => s.load(Req::Home(self.home_rows.clone())),
                View::Shelf => {
                    if let Some(row @ HomeRow::Playlists) = self.row_view.as_ref().map(|v| v.row) {
                        s.load(Req::Page(PageAsk::HomeRow { row, offset: 0 }));
                    }
                }
                _ => s.load(Req::Page(PageAsk::Playlists)),
            }
            if !self.search_found.playlists.is_empty() {
                s.search_server(ui.get_search_query().to_string());
            }
        });
        let shown = self.page_playlist().filter(|_| view == View::Page).map(playlist_ask);
        match change {
            PlaylistChange::Changed(ask) if shown.as_ref() == Some(&ask) => {
                self.load(Req::Page(ask));
                // Read again in place: the page stays while it comes.
                self.ui().set_loading(false);
            }
            PlaylistChange::Deleted(ask) if shown.as_ref() == Some(&ask) => self.back(),
            _ => {}
        }
    }

    fn play_page(&self, shuffle: bool) {
        let Some(fetch) = self.page_fetch.clone() else { return };
        self.play_fetched(fetch, &self.page_songs, shuffle);
    }

    /// Plays the artist chosen beside the Artists list: all its songs.
    fn play_chosen_artist(&self, shuffle: bool) {
        let id = self.ui().get_artist_chosen();
        if !id.is_empty() {
            self.play_fetched(Fetch::Artist(id.into(), self.chosen_artist_source.clone()), &[], shuffle);
        }
    }

    /// Plays what `fetch` reads, of which `songs` are listed; Play on the queue it started pauses and resumes it.
    fn play_fetched(&self, fetch: Fetch, songs: &[Song], shuffle: bool) {
        // The queue this page started: Play pauses and resumes it; Shuffle always starts a fresh shuffled queue.
        let ui = self.ui();
        if !shuffle && self.session.as_ref().is_some_and(|s| s.page_buttons(&fetch.origin(), ui.get_playing(), ui.get_buffering()).play_press == nori_core::pages::HeroPress::Toggle) {
            self.on_session(|s| s.toggle());
            return;
        }
        // An artist's Play is all its songs, not the few its page lists.
        if songs.is_empty() || matches!(fetch, Fetch::Artist(..)) {
            self.on_session(|s| s.play_later(fetch, shuffle));
        } else {
            let origin = fetch.origin();
            self.on_session(|s| s.play(songs.to_vec(), 0, shuffle, Some(origin)));
        }
    }

    fn set_volume(&mut self, v: f32) {
        self.on_session(|s| s.set_volume(v));
        self.ui().set_volume(v);
        self.mirror();
    }

    fn seek(&mut self, fraction: f32) {
        let Some(song) = &self.song else { return };
        let ms = (fraction as f64 * song.duration as f64 * 1000.0) as i64;
        position_shown(&self.ui(), self.player.as_ref(), ms as i32);
        self.seek_to(ms);
    }

    /// Seeks to `ms`; the lyrics show that place at once.
    fn seek_to(&mut self, ms: i64) {
        if let Some(s) = &self.session {
            self.playback.seek(s, ms);
        }
        self.lyrics_step(true);
    }

    /// The account's device playing while it is another one, which the controls reach.
    fn there(&self) -> Option<&Elsewhere> {
        match &self.playback {
            Playback::There(e) => Some(e),
            _ => None,
        }
    }

    /// Whether `s` shows starred: as the device playing shows it, while that is another one.
    fn starred(&self, s: &Song) -> bool {
        self.session.as_ref().is_some_and(|x| x.starred(s, self.there()))
    }

    /// Flips the seal of the album, artist or playlist on the page shown.
    fn star_page(&self) {
        let ui = self.ui();
        let kind = match ui.get_page_kind() {
            PageLayout::Album => nori_core::client::Starrable::Album,
            PageLayout::Artist => nori_core::client::Starrable::Artist,
            PageLayout::List => {
                if let (true, Some(Fetch::Playlist(id, at))) = (ui.get_page_seals(), &self.page_fetch) {
                    let on = !ui.get_page_starred();
                    ui.set_page_starred(on);
                    // nori's own is kept in the profile open.
                    let source = match at {
                        PlaylistAt::Source { source } => source.clone(),
                        PlaylistAt::Device => None,
                    };
                    let id = id.clone();
                    self.on_session(|s| s.star(source, nori_core::client::Starrable::Playlist, id, on));
                }
                return;
            }
        };
        let on = !ui.get_page_starred();
        ui.set_page_starred(on);
        let id = ui.get_page_id().to_string();
        let source = match &self.page_fetch {
            Some(Fetch::Album(_, source) | Fetch::Artist(_, source)) => source.clone(),
            _ => None,
        };
        self.on_session(|s| s.star(source, kind, id, on));
    }

    /// Flips `s`'s heart, once: through the device playing while it has the song, else here.
    fn star(&mut self, s: &Song) {
        let on = !self.starred(s);
        self.on_session(|x| x.star_song(nori_core::Keyed::key(s), on, self.there()));
        self.mark_playing();
    }

    /// Moves the seek bar on, and again when it next moves a step on screen or its labels a second, as
    /// Android's does (`nori_look::motion`).
    fn seek_step(&mut self) {
        let ui = self.ui();
        let at = self.position_now();
        position_shown(&ui, self.player.as_ref(), at as i32);
        let width = match self.player.as_ref().filter(|_| !ui.get_full_player()) {
            Some(p) => p.get_seek_width() * p.window().scale_factor(),
            None => ui.get_full_seek_width() * ui.window().scale_factor(),
        };
        let step = nori_look::motion::step_px(ui.global::<Motion>().get_reduced());
        let wait = nori_look::motion::wait_ms(at, ui.get_duration_ms() as i64, width, self.pace, step, 0.0);
        let me = self.me.clone();
        self.tick.start(TimerMode::SingleShot, Duration::from_millis(wait as u64), move || me.with(|a| a.seek_step()));
    }

    /// Where the song shown is now: here, on the device playing or in the jam.
    fn position_now(&self) -> i64 {
        match (&self.playback, &self.session) {
            (Playback::There(e) | Playback::Jam(Some(e)), _) => e.position_ms(),
            (Playback::Here, Some(s)) => s.engine.status_with(|st| st.position_now()),
            _ => 0,
        }
    }

    /// The open profile is a jam guest's.
    fn guest(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.guest)
    }

    /// The place shown still moves: here while playing and heard or while a pause's fade is heard,
    /// elsewhere while the music plays.
    fn place_runs(&self) -> bool {
        match (&self.playback, &self.session) {
            (Playback::Here, Some(s)) => s.engine.status_with(|st| st.runs_now()),
            _ => self.ui().get_playing(),
        }
    }

    /// Whether the player offers `control`: a jam guest's by its role (the core's jam controls), this
    /// computer's own player all of them.
    fn offers(&self, control: fn(&nori_core::remote::Controls) -> nori_core::remote::Reach) -> bool {
        !self.guest() || self.jam_controls.is_some_and(|c| control(&c.controls) != nori_core::remote::Reach::Nowhere)
    }

    /// Whether the open profile has the account's things (hearts, playlists, settings): a jam guest's has
    /// not (the core's `ProfileRules`).
    fn account(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.rules().account)
    }

    /// `s`'s seal as the lists show it; none where songs carry no seals (`ProfileRules::stars`).
    fn heart(&self, s: &Song) -> Option<bool> {
        self.session.as_ref().is_some_and(|x| x.rules().stars).then(|| self.starred(s))
    }

    /// Joins the jam `link` invites to, as a guest profile of its own.
    /// Signs the account of the profile in use in with cookies pasted from a browser.
    fn sign_in(&mut self, answer: String) {
        let Some(account) = self.sheet_account() else { return };
        if answer.trim().is_empty() || !self.sign_in_on(SignInEvent::Sent) {
            return;
        }
        let tx = self.tx.clone();
        nori_host::spawn("nori-sign-in", move || tx.send(Msg::SignedIn(account.sign_in(answer))));
    }

    /// A server row's Edit: the profile's page, as Android's: the fields its provider asks, saved over it,
    /// then its account where the provider signs in to one, then where its plays go.
    fn edit_profile(&mut self, id: String) {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let Some(profile) = prefs.servers.iter().find(|s| s.id == id).cloned() else { return };
        let providers = self.kinds().providers();
        let ui = self.ui();
        ui.set_login_name(profile.name.as_str().into());
        ui.set_login_url(profile.url.as_str().into());
        ui.set_login_user(profile.user.as_str().into());
        ui.set_login_password("".into());
        let label = words::profile_label(&profile, self.kinds());
        ui.set_login_profile(profile.id.as_str().into());
        ui.set_login_mark(crate::settings::profile_mark(&self.plugged, &profile, &label));
        if profile.is_group() {
            // A group has no form: its page holds its picture and its switch.
            ui.set_login_form(LoginKind { name: label.into(), ..Default::default() });
            ui.set_login_plain(ModelRc::default());
            ui.set_login_advanced(ModelRc::default());
            ui.set_login_error("".into());
            self.form = None;
        } else if let Some(info) = providers.iter().find(|i| i.kind == profile.kind).or(providers.first()) {
            // A saved profile is renamed from its menu (its form doesn't show its name); with nothing else
            // to ask, nothing is saved here.
            let words = login_form(self.kinds(), info, None, nori_core::providers::FirstStep::Form);
            ui.set_login_form(LoginKind { name: words::profile_label(&profile, self.kinds()).into(), note: SharedString::default(), ..words });
            let form = crate::form::Form::open(&ui, info.clone(), nori_core::providers::FirstStep::Form, profile.clone(), false);
            let mut kind = ui.get_login_form();
            kind.add = if form.saves() { words::save().into() } else { SharedString::default() };
            ui.set_login_form(kind);
            self.form = Some(form);
            self.add_on(AddEvent::Edit { kind: info.kind.clone() });
        }
        ui.set_login_adding(false);
        ui.set_login_editing(true);
        let kinds: Vec<crate::ScrobblerKindLine> = nori_core::scrobblers::scrobbler_kinds()
            .into_iter()
            .map(|k| crate::ScrobblerKindLine { name: words::scrobbler(k).into(), cost: words::scrobbler_cost(k).into() })
            .collect();
        ui.set_scrobbler_kinds(ModelRc::new(VecModel::from(kinds)));
        ui.set_scrobbler_step(0);
        self.editing = Some(id);
        self.profile_parts_shown();
        self.go(View::Login);
    }

    /// The Edit page is left: the form adds again.
    fn edited(&mut self) {
        self.editing = None;
        self.ui().set_login_editing(false);
    }

    /// What a row of the Edit page under its form does: `on` is a switch's new state.
    fn profile_part(&mut self, part: crate::settings::ProfilePart, on: bool) {
        use crate::settings::ProfilePart;
        let Some(id) = self.editing.clone() else { return };
        let settings = &self.root.app.settings;
        match part.clone() {
            ProfilePart::Account => {
                let prefs = settings.current().unwrap_or_default();
                let Some(profile) = prefs.servers.iter().find(|s| s.id == id).cloned() else { return };
                return if id == prefs.active_server_id { self.ask_sign_in() } else { self.account_apart(profile) };
            }
            ProfilePart::ServerScrobbles => nori_host::server_scrobble_switched(settings, &id, on),
            ProfilePart::Scrobbler(account) => nori_host::scrobbler_switched(settings, &id, &account, on),
            ProfilePart::RemoveScrobbler(account) => nori_host::scrobbler_removed(settings, &id, &account),
            ProfilePart::AddScrobbler => return self.ui().set_scrobbler_step(1),
            ProfilePart::ShowSources => {
                nori_host::sources_shown(settings, &id, on);
                self.profiles_shown();
            }
        }
        self.profile_parts_shown();
    }

    /// Removes profile `id`, as its ask sheet confirmed; the one in use gives way to the next, or the first
    /// screen when it was the last.
    fn remove_profile(&mut self, id: &str) {
        let active = self.root.app.settings.current().and_then(|p| p.active_server().cloned()).filter(|p| p.id == id);
        if active.is_some() {
            self.opening = None;
            if let Some(s) = self.session.take() {
                s.close_for(None);
            }
        }
        match self.root.remove_profile(id) {
            Ok(nori_host::desktop::ProfileRemoved::Elsewhere) => {}
            Ok(nori_host::desktop::ProfileRemoved::Opens(next)) => self.open(*next, None),
            Ok(nori_host::desktop::ProfileRemoved::Last) => self.choose_provider(),
            Err(e) => {
                nori_core::alog::info(&format!("removing a profile: {e}"));
                self.say(crate::i18n_gen::tr("Could not save the profiles."), true);
                // Still saved: it opens again.
                if let Some(p) = active {
                    self.open(p, None);
                }
            }
        }
        self.profiles_shown();
        self.settings_shown();
    }

    /// The account changed under the open profile: its seals and downloads follow, and a session the
    /// source ended asks to sign in again.
    fn account_changed(&mut self) {
        let Some(s) = self.session.as_ref() else { return };
        let Some(state) = s.account_changed() else { return };
        let rules = s.rules();
        let offer = s.client.sign_in_due(None);
        let ui = self.ui();
        ui.set_downloads(rules.downloads);
        ui.set_page_can_star(rules.stars);
        ui.set_favorites_offered(rules.stars);
        ui.set_library_tabs(library_tabs(&rules));
        ui.set_can_shuffle(rules.account);
        self.mirror();
        match offer {
            Some(SignInEvent::Close) => {
                self.sign_in_on(SignInEvent::Close);
            }
            Some(offer) if state == nori_core::providers::AccountState::Ended => self.offer_sign_in(offer),
            _ => {}
        }
    }

    /// The first screen: what a new profile plays from.
    fn choose_provider(&mut self) {
        let ui = self.ui();
        ui.set_provider_top(crate::settings::provider_top());
        self.go(View::Login);
        self.add_on(AddEvent::Start);
        self.plugins_look();
        self.plugins_shown();
    }

    /// `kind`'s page, or, with nothing to ask, the kind added at once from the first screen; a kind that
    /// can't be added now stays there.
    fn provider_chosen(&mut self, kind: nori_core::settings::ServerKind) {
        if self.add.busy() {
            return;
        }
        let Some(info) = self.kinds().providers().into_iter().find(|i| i.kind == kind) else { return };
        let then = self.add_on(AddEvent::Chose { info: info.clone() });
        // Asking nothing, its page shows only if adding it at once fails.
        let step = self.add.step().unwrap_or(nori_core::providers::FirstStep::AddNow);
        let ui = self.ui();
        ui.set_login_form(login_form(self.kinds(), &info, self.plugged.about_of(&kind), step));
        let profile = SavedServer { id: nori_core::settings::new_server_id(), kind: info.kind.clone(), ..Default::default() };
        self.form = Some(crate::form::Form::open(&ui, info, step, profile, true));
        ui.set_login_adding(true);
        if then == AddDo::Connect {
            self.login(AfterAdding::Remind);
        }
    }

    /// Turns on plugin `id`, chosen from the first screen, and opens its form, unless the profile waiting
    /// for it opened instead.
    fn provider_turned_on(&mut self, id: String) {
        self.plugin_host().turn(id.clone(), true);
        self.plugins_read();
        if self.plugged.choosing {
            self.provider_chosen(nori_core::settings::ServerKind::Plugin { id });
        }
    }

    /// Opens the waiting profile once its plugin runs.
    fn open_waiting(&mut self) {
        match self.waiting.clone() {
            Some(profile) if self.kinds().waits(profile.clone()).is_none() => self.open(profile, None),
            _ => {}
        }
    }

    /// Why the waiting profile doesn't open, in its plugin's name.
    fn waiting_line(&self) -> Option<String> {
        let profile = self.waiting.as_ref()?;
        let nori_core::settings::ServerKind::Plugin { id } = &profile.kind else { return None };
        let wait = self.kinds().waits(profile.clone())?;
        let name = nori_plugins::plugin_display_name(id.clone(), self.plugged.cards.clone(), self.plugged.offers().to_vec());
        Some(words::profile_waits(&name, wait))
    }

    /// Takes down the sheet over the first screen.
    fn close_plugins(&mut self) {
        if let AddPage::Offered { .. } = self.add.page {
            self.add_on(AddEvent::Back);
        }
        self.plugged.stack.clear();
        self.ui().set_plugins_open(false);
        self.plugins_shown();
    }

    /// The kinds of profile this computer opens: nori's own and its plugins'.
    fn kinds(&self) -> &Arc<nori_core::providers::Kinds> {
        &self.root.plugins().kinds
    }

    fn plugin_host(&self) -> &Arc<nori_plugins::Plugins> {
        &self.root.plugins().host
    }

    /// Reads the plugins and repos again.
    fn plugins_read(&mut self) {
        let host = self.plugin_host().clone();
        let lang = crate::i18n_gen::language();
        let mut cards = host.cards(lang.into());
        // What was installed since the repos were asked shows as installed.
        if let crate::settings::Shelf::Read(offers) = &mut self.plugged.shelf {
            host.offers_stand(&mut offers.offers);
        }
        let watched = self.root.plugins().watched.clone();
        self.plugged.off = watched.as_said(&mut cards);
        self.plugged.assets = cards.iter().map(|c| (c.id.clone(), host.assets(c.id.clone()))).filter(|(_, a)| !a.is_empty()).collect();
        self.plugged.cards = cards;
        self.plugged.repos = host.repos();
        self.plugin_menus = MENU_KINDS.map(|k| host.menu_entries(k, lang.into()));
        let ui = self.ui();
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let today = crate::look::Today::now();
        self.plugged.controlled = host.controlled(lang.into());
        for d in &mut self.plugged.controlled {
            self.plugged.off.extend(watched.as_said(std::slice::from_mut(&mut d.card)));
        }
        let mut shown_here = host.device_cards(lang.into());
        self.plugged.off.extend(watched.as_said(&mut shown_here));
        self.plugged.panel = shown_here;
        // What a page showed gone, the page closes and stays closed when it comes back.
        self.plugged.pages_settled();
        ui.set_device_controls(crate::settings::controlled_rows(&self.plugged.controlled, &prefs, &self.facts, today));
        ui.set_device_plugin_rows(crate::settings::device_rows(&self.plugged.panel, &self.plugged.controlled, &self.plugged.off, &prefs, &self.facts, today));
        dialog_drawn(&ui, &mut self.plugged, &prefs, &self.facts, today);
        let menus = ui.global::<crate::PluginMenus>();
        menus.set_rev(menus.get_rev().wrapping_add(1));
        self.devices_shown();
        self.plugins_shown();
        self.open_waiting();
    }

    /// Draws Settings › Plugins and the page over it as they stand, asking what they show for the first time.
    fn plugins_shown(&mut self) {
        self.plugged.all_off = self.root.app.settings.current().unwrap_or_default().plugins_off;
        let host = self.plugin_host().clone();
        if let Some((id, offer)) = self.plugged.readme_wanted() {
            let tx = self.tx.clone();
            let host = host.clone();
            nori_host::spawn("nori-plugin-readme", move || {
                let blocks = nori_core::transport::block_on(host.readme(id.clone(), offer));
                tx.send(Msg::PluginReadme { id, blocks });
            });
        }
        let icons = self.plugged.icons_wanted();
        if !icons.is_empty() {
            let tx = self.tx.clone();
            nori_host::spawn("nori-plugin-icons", move || {
                let side = session::ICON_SIDE as usize;
                for (id, offer) in icons {
                    let png = nori_core::transport::block_on(host.icon(id.clone(), offer));
                    let pixels = png.and_then(|png| nori_covers::decode::Decoder::new().decode(&png, side, side, nori_covers::Alpha::Straight).ok());
                    tx.send(Msg::PluginIcon { id, pixels });
                }
            });
        }
        let ui = self.ui();
        let prefs = self.root.app.settings.current().unwrap_or_default();
        ui.set_plugin_rows(crate::settings::plugin_rows(&self.plugged, &prefs, &self.facts, crate::look::Today::now()));
        ui.set_plugin_top(crate::settings::plugin_top(&self.plugged, prefs.plugins_off));
        if self.plugged.choosing {
            self.welcome_shown();
            ui.set_provider_rows(crate::settings::provider_rows(&self.plugged, self.kinds(), &prefs, &self.facts, crate::look::Today::now()));
            if let Some(line) = self.waiting_line() {
                ui.set_login_error(line.into());
            }
        }
        self.settings_shown();
    }

    /// Asks the repos what they offer, once: a plugin page needs it.
    fn plugins_look(&mut self) {
        if matches!(self.plugged.shelf, crate::settings::Shelf::Unasked) {
            self.plugin_act(crate::settings::PluginAct::Look);
        }
    }

    /// `change` to the pages open over Settings › Plugins, shown from their top.
    fn plugin_pages(&mut self, change: impl FnOnce(&mut Vec<crate::settings::PluginPage>)) {
        change(&mut self.plugged.stack);
        let ui = self.ui();
        ui.set_plugin_page_seen(ui.get_plugin_page_seen() + 1);
        self.plugins_look();
        self.plugins_shown();
    }

    /// Whether a running plugin fills `place`: only then are the plugins asked for it.
    fn plugins_fill(&self, place: nori_plugins::Place) -> bool {
        self.plugin_host().running().iter().any(|i| i.manifest.places.contains(&place))
    }

    /// Runs plugin menu action `i` of the menus of `Card::kind` `kind` on `items`, off this thread; what
    /// it says arrives as a notice.
    fn plugin_menu_run(&self, kind: usize, i: usize, items: nori_plugins::Items) {
        let Some(entry) = self.plugin_menus.get(kind).and_then(|m| m.get(i)).cloned() else { return };
        self.plugin_menu_entry(entry, items);
    }

    /// Runs plugin scale menu action `i` with `step` (0..=5) on `items`.
    fn plugin_scale_run(&self, kind: usize, i: usize, step: i32, items: nori_plugins::Items) {
        let Some(mut entry) = self.plugin_menus.get(kind).and_then(|m| m.get(i)).cloned() else { return };
        entry.action = format!("{}:{step}", entry.action);
        self.plugin_menu_entry(entry, items);
    }

    fn plugin_menu_entry(&self, entry: nori_plugins::MenuEntry, items: nori_plugins::Items) {
        let host = self.plugin_host().clone();
        let tx = self.tx.clone();
        nori_host::spawn("nori-plugin-menu", move || {
            if let Err(e) = nori_core::transport::block_on(host.run_menu(entry, items)) {
                tx.send(Msg::Note { text: words::plugin_menu_failed(e).into(), error: true });
            }
        });
    }

    /// Album `id`'s rating as shown on its card menu.
    fn album_rating(&self, id: &str) -> i32 {
        let listed = self.lists.albums.iter().find(|a| a.id == id).map_or(0, |a| a.user_rating);
        self.session.as_ref().map_or(listed, |s| s.core.rating(id, listed)) as i32
    }

    /// The album, artist or playlist (`Card::kind` `kind`) `id` named `name`, as a plugin's menu action takes it.
    fn card_items(&self, kind: i32, id: &str, name: String) -> Option<nori_plugins::Items> {
        use nori_plugins::Items;
        Some(match kind {
            0 => Items::Albums(vec![self.lists.albums.iter().find(|a| a.id == id).cloned().unwrap_or(nori_core::Album { id: id.into(), name, ..Default::default() })]),
            1 => Items::Artists(vec![nori_core::Artist { id: id.into(), name, ..Default::default() }]),
            2 => Items::Playlists(vec![self.lists.playlists.iter().find(|p| p.id == id).cloned().unwrap_or(nori_core::Playlist { id: id.into(), name, ..Default::default() })]),
            _ => return None,
        })
    }

    /// The plugins' actions on the menu of card `items` (`Card::kind` `kind`).
    fn card_plugin_entries<'a>(&'a self, kind: i32, items: &'a nori_plugins::Items) -> impl Iterator<Item = &'a nori_plugins::MenuEntry> {
        let account = self.session.as_ref().is_some_and(|s| s.rules().account);
        self.plugin_menus.get(kind as usize).into_iter().flatten().filter(move |e| nori_plugins::menu_entry_shown(e, items, account))
    }

    /// The lines of card `id`'s menu (`Card::kind` `kind`) that plugins add.
    fn card_plugin_lines(&self, kind: i32, id: &str) -> ModelRc<crate::PluginMenuEntry> {
        let Some(items) = self.card_items(kind, id, String::new()) else { return ModelRc::default() };
        let lines = self.card_plugin_entries(kind, &items).map(|e| crate::PluginMenuEntry { label: e.label.as_str().into(), scale: e.scale as i32 });
        ModelRc::new(VecModel::from(lines.collect::<Vec<_>>()))
    }

    /// Runs plugin menu action `i` of an album's, artist's or playlist's menu (`Card::kind` `kind`) on
    /// item `id` named `name`.
    fn plugin_card_menu(&self, kind: i32, i: usize, step: Option<i32>, id: String, name: String) {
        let Some(items) = self.card_items(kind, &id, name) else { return };
        let Some(mut entry) = self.card_plugin_entries(kind, &items).nth(i).cloned() else { return };
        if let Some(step) = step {
            entry.action = format!("{}:{step}", entry.action);
            if let Some(s) = &self.session {
                s.core.record_rating_optimistic(&id, step.clamp(0, 5) as u8);
            }
        }
        self.plugin_menu_entry(entry, items);
    }

    /// Asks the plugins for their lines under the player's output, off this thread: on a new song, and as
    /// Now Playing opens.
    fn ask_player_status(&self) {
        if !self.plugins_fill(nori_plugins::Place::PlayerStatus) {
            return self.ui().set_plugin_status(ModelRc::default());
        }
        let (host, tx, song) = (self.plugin_host().clone(), self.tx.clone(), self.heard.clone());
        nori_host::spawn("nori-plugin-status", move || tx.send(Msg::PlayerStatus { song, lines: nori_core::transport::block_on(host.player_status()) }));
    }

    /// Asks the plugins for `song`'s sleeve, off this thread; a still one is fetched and drawn as its
    /// cover in Now Playing, and so is a loop's first frame, until the loop plays over it.
    fn ask_sleeve(&mut self, song: Song) {
        self.sleeve = None;
        self.moving = None;
        self.ui().set_sleeved(false);
        if !self.plugins_fill(nori_plugins::Place::Artwork) {
            return;
        }
        let (host, tx) = (self.plugin_host().clone(), self.tx.clone());
        nori_host::spawn("nori-plugin-artwork", move || {
            let Some(artwork) = nori_core::transport::block_on(host.artwork(song.clone())) else { return };
            let picture = match artwork.looping {
                false => Some(artwork.url.clone()),
                true => {
                    // After a run that ended decoding a loop, its poster stands still.
                    if !nori_core::recovery::skips(nori_core::recovery::Step::MovingCover) {
                        tx.send(Msg::Loop { song: song.clone(), artwork: artwork.clone() });
                    }
                    artwork.poster.as_ref().map(|p| p.replace("{size}", &cover_px(CoverSize::Large).to_string()))
                }
            };
            if let Some(url) = picture {
                tx.send(Msg::Artwork { song: nori_core::Keyed::key(&song), url });
            }
        });
    }

    /// The moving cover plays only while its sleeve shows: the full player open on a window in sight,
    /// music playing and Motion not off. Otherwise its thread goes and the last picture stays.
    fn motion_follow(&mut self) {
        let ui = self.ui();
        let shows = !self.hidden && ui.get_full_player() && ui.get_playing() && !ui.global::<Motion>().get_reduced();
        let Some(moving) = &mut self.moving else { return };
        if !shows {
            moving.playing = None;
            return;
        }
        let Some(net) = self.session.as_ref().map(|s| s.bytes.clone()) else { return };
        if moving.playing.is_some() {
            return;
        }
        let (song, artwork) = (moving.song.clone(), moving.artwork.clone());
        let (frames, fails) = (self.tx.clone(), self.tx.clone());
        let id = nori_core::Keyed::key(&song);
        moving.playing = Some(crate::motion::play(
            net,
            artwork.url.clone(),
            moving.kept.clone(),
            move || frames.send(Msg::LoopFrame { song: id.clone() }),
            move |failed| {
                nori_core::alog::info(&format!("moving cover: {failed:?}"));
                let status = match failed {
                    crate::motion::Failed::Status(s) => Some(s),
                    crate::motion::Failed::Unplayable(_) => None,
                };
                fails.send(Msg::LoopFailed { song: song.clone(), artwork: artwork.clone(), status });
            },
        ));
    }

    /// Opens the ask sheet: `title` and `note`, a field holding `field` (none: no field), shown in it too
    /// while it is cleared, and `button`, which sends what is typed back by `name` (`setting_typed`).
    fn ask_sheet(&self, title: &str, note: &str, name: &str, button: &str, field: Option<&str>, secret: bool) {
        let ui = self.ui();
        ui.set_ask_title(title.into());
        ui.set_ask_note(note.into());
        ui.set_ask_name(name.into());
        ui.set_ask_button(button.into());
        ui.set_ask_field(field.is_some());
        ui.set_ask_secret(secret);
        ui.set_ask_text(field.unwrap_or_default().into());
        ui.set_ask_placeholder(field.unwrap_or_default().into());
        ui.set_ask_stays(false);
        ui.set_ask_status("".into());
        ui.set_ask_failed(false);
        ui.set_ask_open(true);
    }

    /// Asks for a line of text: the sheet sends it back by `name` (`setting_typed`).
    fn ask_field(&self, title: &str, name: &str, secret: bool) {
        self.ask_sheet(title, "", name, crate::words::save(), Some(""), secret);
    }

    /// What the ask sheet took for a backup: its file, then its password, which makes or restores it.
    fn backup_typed(&mut self, act: Act, text: String) {
        match act {
            Act::Backup { restore } if !text.trim().is_empty() => self.ask_field(words::backup_password(), &crate::settings::backup_password(restore, text.trim()), true),
            Act::BackupPassword { restore: false, path } => {
                let tx = self.tx.clone();
                self.root.make_backup(path.into(), text, move |r| tx.send(Msg::BackedUp(r)));
            }
            Act::BackupPassword { restore: true, path } => {
                self.welcome_restore(words::backup_working(), false, true);
                let tx = self.tx.clone();
                self.root.restore_backup(path.into(), text, move |r| tx.send(Msg::Restored(r.map(Box::new))));
            }
            _ => {}
        }
    }

    /// Asks before downloads `ids` are removed: the sheet's button sends it back to [`App::remove_asked`].
    fn ask_remove(&mut self, ids: Vec<nori_core::ItemKey>) {
        let (title, note) = words::remove_downloads(ids.len());
        self.ask_sheet(&title, note, words::REMOVE_DOWNLOADS, words::remove(), None, false);
        self.removing = ids;
    }

    /// The removal [`App::ask_remove`] asked about, confirmed.
    fn remove_asked(&mut self) {
        let ids = std::mem::take(&mut self.removing);
        self.on_session(|s| s.downloads_remove(&ids));
        if self.page.is_some() {
            self.page_head();
        }
        self.mark_playing();
    }

    /// Stops every unfinished download, asking first when there are several (the core's `stop_all_asks`).
    fn stop_all_downloads(&self) {
        let Some(s) = &self.session else { return };
        let unfinished = s.core.download_queue_counts().map_or(0, |c| c.waiting + c.failed);
        if nori_core::menus::stop_all_asks(unfinished) {
            let (title, note) = words::stop_all(unfinished);
            self.ask_sheet(title, &note, words::STOP_ALL, words::stop_all_button(), None, false);
        } else {
            s.downloads_stop_all();
        }
    }

    /// A queue line's button: a failed song tried again, or any song stopped and let go.
    fn download_line_act(&mut self, at: i32, retry: bool) {
        let Some(id) = usize::try_from(at).ok().and_then(|at| self.download_keys.get(at)).cloned() else { return };
        let Some(s) = &self.session else { return };
        if retry {
            if let Some(song) = s.core.download_song(&id) {
                s.download(vec![song]);
            }
        } else {
            s.downloads_stop(&[id]);
        }
    }

    /// Opens the share sheet on the `kind` `id` of `source`, shown as `title` over `line` beside `cover`.
    fn ask_share(&mut self, kind: nori_core::share::ShareKind, source: Option<String>, id: String, title: &str, line: &str, cover: &str) {
        use nori_core::share::ShareLasts;
        self.sharing = Some((kind, source, id));
        let ui = self.ui();
        ui.set_share_title(title.into());
        ui.set_share_line(line.into());
        ui.set_share_cover(cover.into());
        ui.set_share_caption(words::share_lasts().to_uppercase().into());
        let lasts: Vec<SharedString> = ShareLasts::ALL.iter().map(|l| words::share_lasts_choice(*l).into()).collect();
        ui.set_share_lasts(ModelRc::new(VecModel::from(lasts)));
        ui.set_share_last(ShareLasts::ALL.iter().position(|l| *l == ShareLasts::default()).unwrap_or(0) as i32);
        ui.set_share_downloads(false);
        ui.set_share_busy(false);
        ui.set_share_open(true);
    }

    /// The share sheet's link, made as it is set; copied when it comes, and the sheet closes.
    fn share_made(&self) {
        let (Some((kind, source, id)), Some(client)) = (self.sharing.clone(), self.session.as_ref().map(|s| s.client.clone())) else { return };
        let ui = self.ui();
        let lasts = nori_core::share::ShareLasts::ALL.get(ui.get_share_last().max(0) as usize).copied().unwrap_or_default();
        let downloads = ui.get_share_downloads();
        ui.set_share_busy(true);
        let tx = self.tx.clone();
        nori_host::spawn("nori-share", move || {
            let link = nori_core::transport::block_on(client.share_link(source, kind, id, lasts, downloads)).ok();
            tx.send(Msg::Shared(link));
        });
    }

    /// Asks before `act` is done: the sheet's button sends it back to [`App::plugin_typed`].
    fn confirm(&self, title: &str, note: &str, button: &str, act: crate::settings::PluginAct) {
        self.ask_sheet(title, note, &act.name(), button, None, false);
    }

    fn plugin_name(&self, id: &str) -> String {
        self.plugged.cards.iter().find(|c| c.id == id).map_or_else(|| id.to_string(), |c| c.name.clone())
    }

    /// Updates the plugins once a day, from the open profile's connection. Called once the window is up
    /// with its session (or the sign-in), which ends the start for safe mode.
    fn update_plugins(&self) {
        self.root.plugins().host.started();
        let tx = self.tx.clone();
        self.root.update_plugins(move |looked| tx.send(Msg::PluginsUpdated(looked)));
    }

    /// Sets a plugin's row, or switches the plugin or its version's hold, to `v`.
    fn plugin_set(&mut self, act: crate::settings::PluginAct, v: nori_plugins::Value) {
        use crate::settings::PluginAct;
        if let (PluginAct::AllOff, nori_plugins::Value::Switch(off)) = (&act, &v) {
            self.setting("pluginsOff", &off.to_string());
            self.plugin_host().switched();
            return self.plugins_read();
        }
        if let (PluginAct::Chip, nori_plugins::Value::Choice(i)) = (&act, &v) {
            self.plugged.repo_shown = (*i as usize).checked_sub(1).and_then(|at| self.plugged.repos.get(at)).map(|r| r.url.clone());
            return self.plugins_shown();
        }
        if let (PluginAct::Category, nori_plugins::Value::Choice(i)) = (&act, &v) {
            let (all, _) = crate::settings::categories(&crate::settings::found(&self.plugged), None);
            self.plugged.category_shown = all.get(*i as usize).copied();
            return self.plugins_shown();
        }
        let host = self.plugin_host();
        match (act, v) {
            (PluginAct::Turn(id), nori_plugins::Value::Switch(on)) => host.turn(id, on),
            (PluginAct::Hold(id), nori_plugins::Value::Switch(on)) => host.hold(id, on),
            (PluginAct::Row(id, row), v) => {
                if host.set(id, row, v) {
                    self.set_home_filters(Vec::new());
                    self.home_parts.1.clear();
                    self.home_parts.2.retain(|p| matches!(p, HomePlace::Row { .. }));
                    self.show_home();
                }
            }
            (PluginAct::Flags(id, row, bits), _) => {
                host.set(id, row, nori_plugins::Value::Flags(bits));
            }
            (PluginAct::Noise(device), nori_plugins::Value::Choice(i)) => {
                let Some(&mode) = self.plugged.controlled.iter().find(|d| d.id == device).and_then(|d| d.noise_modes.get(i as usize)) else { return };
                return host.set_noise(device, mode);
            }
            _ => return,
        }
        self.plugins_read();
    }

    /// A button of Settings › Plugins.
    fn plugin_act(&mut self, act: crate::settings::PluginAct) {
        use crate::settings::PluginAct;
        if matches!(act, PluginAct::DeviceOpen(_) | PluginAct::DeviceClose | PluginAct::DialogPage(..) | PluginAct::DialogBack) {
            self.plugged.dialog_act(act);
            return self.plugins_read();
        }
        let host = self.plugin_host().clone();
        let ask = |title: &str, name: String, secret: bool| self.ask_field(title, &name, secret);
        match act {
            PluginAct::Row(id, row) => {
                let Some(r) = self.plugged.cards.iter().find(|c| c.id == id).and_then(|c| c.rows.iter().find(|r| r.id == row)) else { return };
                match r.kind {
                    nori_plugins::RowKind::Text | nori_plugins::RowKind::Secret => {
                        let (title, secret) = (r.label.clone(), r.kind == nori_plugins::RowKind::Secret);
                        return ask(&title, PluginAct::Row(id, row).name(), secret);
                    }
                    _ => host.act(id, row),
                }
            }
            PluginAct::Move(id, by) => {
                let Some(at) = self.plugged.cards.iter().position(|c| c.id == id) else { return };
                host.place(id, (at as i32 + by).max(0) as u32);
            }
            PluginAct::Remove(id) => return self.confirm(&words::remove_plugin(&self.plugin_name(&id)), words::remove_plugin_note(), words::remove(), PluginAct::Remove(id)),
            PluginAct::AllowPipes(id) => {
                let Some(c) = self.plugged.cards.iter().find(|c| c.id == id) else { return };
                let Some(package) = c.package_id.clone() else { return };
                let (title, note) = (words::allow_pipes(&c.name), words::pipes_reach().to_string());
                self.pipes_shown = Some((id.clone(), package, c.pipes_asked.clone()));
                return self.confirm(&title, &note, words::allow(), PluginAct::AllowPipes(id));
            }
            PluginAct::Install => return ask(words::plugin_path(), PluginAct::Install.name(), false),
            PluginAct::AddRepo => {
                self.ask_sheet(words::add_repo(), words::trust_repo(), &PluginAct::AddRepo.name(), words::add(), Some(""), false);
                let ui = self.ui();
                ui.set_ask_placeholder(words::REPO_HINT.into());
                ui.set_ask_stays(true);
                return;
            }
            PluginAct::RemoveRepo(url) => {
                let name = self.plugged.repos.iter().find(|r| r.url == url).map_or_else(|| url.clone(), words::repo_name);
                return self.confirm(&words::remove_plugin(&name), "", words::remove(), PluginAct::RemoveRepo(url));
            }
            PluginAct::RenameRepo(url) => {
                let Some(name) = self.plugged.repos.iter().find(|r| r.url == url).and_then(|r| r.name.clone()) else { return };
                return self.ask_sheet(words::rename_repo(), "", &PluginAct::RenameRepo(url).name(), words::rename(), Some(name.as_str()), false);
            }
            PluginAct::Open(url) => return nori_host::desktop::open_in_browser(&url),
            PluginAct::Browser => return self.plugin_pages(|s| s.push(crate::settings::PluginPage::Browser)),
            PluginAct::Repos => return self.plugin_pages(|s| s.push(crate::settings::PluginPage::Repos)),
            PluginAct::Page(id) => return self.plugin_pages(|s| s.push(crate::settings::PluginPage::Plugin(id))),
            PluginAct::SubPage(plugin, page) => return self.plugin_pages(|s| s.push(crate::settings::PluginPage::Sub { plugin, page })),
            PluginAct::Back => {
                self.plugged.stack.pop();
                // Back from the page of the plugin the first screen offered closes its sheet.
                if self.plugged.stack.is_empty() && matches!(self.add.page, AddPage::Offered { .. }) {
                    return self.close_plugins();
                }
                return self.plugin_pages(|_| {});
            }
            PluginAct::Choose(kind) => return self.provider_chosen(kind),
            PluginAct::TurnOn(id) => return self.provider_turned_on(id),
            PluginAct::OfferPage(id) => {
                self.add_on(AddEvent::OfferOpened { plugin: id.clone() });
                self.ui().set_plugins_open(true);
                return self.plugin_pages(|s| *s = vec![crate::settings::PluginPage::Plugin(id)]);
            }
            PluginAct::Sheet => {
                self.plugged.stack.clear();
                self.plugins_look();
                self.ui().set_plugins_open(true);
            }
            PluginAct::ChooseAgain => return self.form_back(),
            PluginAct::AddSigningIn => return self.login(AfterAdding::SignIn),
            PluginAct::AddAsGuest => return self.login(AfterAdding::Guest),
            PluginAct::Look => {
                self.plugged.shelf = crate::settings::Shelf::Asking;
                let tx = self.tx.clone();
                nori_host::spawn("nori-plugin-offers", move || tx.send(Msg::PluginOffers(nori_core::transport::block_on(host.offers()))));
            }
            PluginAct::Get(offer, version) => {
                let crate::settings::Shelf::Read(offers) = &self.plugged.shelf else { return };
                let Some((id, v)) = offers.offers.get(offer as usize).and_then(|o| Some((o.id.clone(), o.versions.get(version as usize)?.clone()))) else { return };
                if self.plugged.getting.is_some() {
                    return;
                }
                self.plugged.getting = Some(id);
                let tx = self.tx.clone();
                nori_host::spawn("nori-plugin-get", move || tx.send(Msg::PluginPreview(nori_core::transport::block_on(host.preview_version(v, crate::i18n_gen::language().into())))));
                return self.plugins_shown();
            }
            PluginAct::AllowMobile(id) => host.allow_mobile_assets(id),
            PluginAct::AllowAnyHost(id) => {
                let Some(c) = self.plugged.cards.iter().find(|c| c.id == id) else { return };
                return self.confirm(&words::allow_any_host(&c.name), words::any_host_reach(), words::allow(), PluginAct::AllowAnyHost(id));
            }
            PluginAct::Turn(_) | PluginAct::Hold(_) | PluginAct::AllOff | PluginAct::InstallPreview | PluginAct::InstallAnyHost | PluginAct::Noise(_) | PluginAct::Flags(..) | PluginAct::DeviceOpen(_) | PluginAct::DeviceClose | PluginAct::DialogPage(..) | PluginAct::DialogBack | PluginAct::Search | PluginAct::Chip | PluginAct::Category => return,
        }
        self.plugins_read();
    }

    /// What the ask sheet took for `act`: a plugin's text, a path to install, a repo's address (the
    /// sheet stays while it is looked for) or name.
    fn plugin_typed(&mut self, act: crate::settings::PluginAct, text: String) {
        use crate::settings::PluginAct;
        let host = self.plugin_host().clone();
        match act {
            PluginAct::Row(id, row) => {
                host.set(id, row, nori_plugins::Value::Text(text));
            }
            PluginAct::Install => {
                let (tx, path) = (self.tx.clone(), text.trim().to_string());
                nori_host::spawn("nori-plugin-preview", move || tx.send(Msg::PluginPreview(host.preview_file(path, crate::i18n_gen::language().into()))));
                return;
            }
            // One asking to connect to any website installs once the sheet after this one allows it.
            PluginAct::InstallPreview if self.preview.as_ref().is_some_and(|p| p.card.any_host.is_some()) => {
                let name = self.preview.as_ref().map(|p| p.card.name.clone()).unwrap_or_default();
                return self.confirm(&words::allow_any_host(&name), words::any_host_reach(), words::allow(), PluginAct::InstallAnyHost);
            }
            PluginAct::InstallPreview | PluginAct::InstallAnyHost => {
                let Some(p) = self.preview.take() else { return };
                self.plugged.getting = Some(p.card.id.clone());
                let tx = self.tx.clone();
                nori_host::spawn("nori-plugin-install", move || tx.send(Msg::PluginInstalled(host.install_preview(p))));
                return self.plugins_shown();
            }
            PluginAct::AddRepo if !text.trim().is_empty() && !self.plugged.adding_repo => {
                self.plugged.adding_repo = true;
                let ui = self.ui();
                ui.set_ask_status(words::looking().into());
                ui.set_ask_failed(false);
                let tx = self.tx.clone();
                nori_host::spawn("nori-plugin-repo", move || tx.send(Msg::RepoAdded(nori_core::transport::block_on(host.add_repo(text)))));
                return;
            }
            PluginAct::RenameRepo(url) => {
                host.rename_repo(url, text);
                self.plugins_read();
                return self.plugin_act(PluginAct::Look);
            }
            // What the sheets asked, answered.
            PluginAct::Remove(id) => {
                self.plugged.gone(&id);
                // It waits for an install under way, so off the window's thread.
                nori_host::spawn("nori-plugin-remove", move || host.uninstall(id));
            }
            PluginAct::AllowAnyHost(id) => {
                let Some(package) = self.plugged.cards.iter().find(|c| c.id == id).and_then(|c| c.package_id.clone()) else { return };
                if let Err(e) = host.allow_any_host(id, package) {
                    nori_core::alog::info(&format!("plugins: any website not allowed: {e}"));
                }
            }
            PluginAct::AllowPipes(id) => {
                let Some((_, package, shown)) = self.pipes_shown.take().filter(|(of, ..)| *of == id) else { return };
                // Refused once another package is in its place: its card, read again, asks for that one's.
                if let Err(e) = host.allow_pipes(id, package, shown) {
                    nori_core::alog::info(&format!("plugins: pipes not allowed: {e}"));
                }
            }
            PluginAct::RemoveRepo(url) => {
                host.remove_repo(url);
                self.plugins_read();
                return self.plugin_act(PluginAct::Look);
            }
            PluginAct::Search => {
                self.plugged.query = text;
                return self.plugins_shown();
            }
            _ => return,
        }
        self.plugins_read();
    }

    /// The ended session's sheet no longer comes back at start.
    fn sign_in_quiet(&mut self) {
        self.on_session(|s| s.client.stop_reminding());
        self.sign_in_on(SignInEvent::Close);
    }

    /// The account sheet, as asked for: the account's row, a seal tapped while signed out.
    fn ask_sign_in(&mut self) {
        if let Some(offer) = self.sheet_account().map(|a| a.client().sign_in_offer()) {
            self.offer_sign_in(offer);
        }
    }

    /// The account the sheet works on: the profile it was opened on apart from the one in use, else the
    /// open session's.
    fn sheet_account(&self) -> Option<nori_host::account::Account> {
        self.apart.as_ref().map(|(a, _)| a.clone()).or_else(|| self.session.as_ref().map(|s| s.account().clone()))
    }

    /// The profile the account sheet is about, as the settings keep it now.
    fn sheet_profile(&self) -> Option<SavedServer> {
        let prefs = self.root.app.settings.current()?;
        match &self.apart {
            Some((_, p)) => prefs.servers.iter().find(|s| s.id == p.id).cloned(),
            None => prefs.active_server().cloned(),
        }
    }

    /// The account sheet of saved profile `profile`, not the one in use: a client of its own signs it in
    /// and out, so nothing else opens.
    fn account_apart(&mut self, profile: SavedServer) {
        let tx = self.tx.clone();
        match self.root.account(&profile, Box::new(move || tx.send(Msg::Pictured))) {
            Ok(account) => {
                let offer = account.client().sign_in_offer();
                self.apart = Some((account, profile));
                self.offer_sign_in(offer);
            }
            Err(said) => self.say(&said, true),
        }
    }

    /// The account sheet, opened by `offer`.
    fn offer_sign_in(&mut self, offer: SignInEvent) {
        let Some(profile) = self.sheet_profile() else { return };
        self.sign_in_on(offer);
        let ended = self.sign_in.shown == SignInShown::Offered { ended: true };
        let user = if ended { String::new() } else { profile.user.clone() };
        let info = self.kinds().providers().into_iter().find(|i| i.kind == profile.kind);
        let service = words::provider_of(self.kinds(), &profile.kind).name;
        let ui = self.ui();
        ui.set_signin_user(user.into());
        ui.set_signin_page_url(info.as_ref().and_then(|i| i.page()).unwrap_or_default().into());
        ui.set_signin_link_note("".into());
        ui.set_signin_code_first(info.as_ref().is_some_and(|i| i.sign_in.first() == Some(&nori_core::providers::SignIn::Code)));
        ui.set_signin_window_too(info.as_ref().is_some_and(|i| i.page().is_some()));
        ui.set_signin_code_words(words::code_words(&service));
        ui.set_signin_paste_steps(words::paste_steps(&service).into());
        ui.set_signin_service(service.into());
        ui.set_signin_pasting(false);
        self.identities.clear();
        self.identities_shown();
        if !ended && !profile.user.is_empty() && info.is_some_and(|i| i.identities.is_some()) {
            self.read_identities();
        }
    }

    /// Asks who the signed-in account may act as: [`Msg::Identities`] answers.
    fn read_identities(&self) {
        let Some(account) = self.sheet_account() else { return };
        let tx = self.tx.clone();
        nori_host::spawn("nori-identities", move || tx.send(Msg::Identities(account.identities().unwrap_or_default())));
    }

    /// The account sheet's channels, each with its picture once it came, the one the account acts as checked.
    fn identities_shown(&mut self) {
        self.want_pictures(self.identities.iter().filter_map(|i| i.picture.clone()).collect());
        let lines: Vec<IdentityLine> = self
            .identities
            .iter()
            .map(|i| IdentityLine {
                name: i.name.as_str().into(),
                detail: i.detail.clone().unwrap_or_default().into(),
                picture: i.picture.as_ref().and_then(|p| self.plugged.pictures.get(p)).cloned().unwrap_or_default(),
                letter: i.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                chosen: i.chosen,
            })
            .collect();
        let kind = self.root.app.settings.current().and_then(|p| p.active_server().map(|s| s.kind.clone()));
        let kind = kind.and_then(|k| self.kinds().providers().into_iter().find(|i| i.kind == k)).and_then(|i| i.identities);
        let ui = self.ui();
        ui.set_signin_identities_title(kind.map_or("", words::identities_title).into());
        ui.set_signin_identities(ModelRc::new(VecModel::from(lines)));
    }

    /// The account acts as its `index`th identity from now on, checked at once; the profile opens again as it.
    fn choose_identity(&mut self, index: i32) {
        let Some(account) = self.sheet_account() else { return };
        let tx = self.tx.clone();
        for (i, id) in self.identities.iter_mut().enumerate() {
            id.chosen = i as i32 == index;
        }
        self.identities_shown();
        nori_host::spawn("nori-identity", move || tx.send(Msg::IdentityChosen(account.choose_identity(index.max(0) as u32).map_err(|e| words::net_error(&e)))));
    }

    /// Asks for the account pictures in `addresses` not yet decoded; each shows where it is drawn once it came.
    fn want_pictures(&mut self, addresses: Vec<String>) {
        for a in addresses {
            if !self.plugged.pictures.contains_key(&a) {
                let image = cover_image(&self.art, &self.me, a.as_str().into(), 0);
                if image.size().width > 0 {
                    self.plugged.pictures.insert(a, image);
                }
            }
        }
    }

    /// Whether `id` is a saved profile's or an identity's picture.
    fn is_picture(&self, id: &str) -> bool {
        let saved = self.root.app.settings.prefs(|p| p.servers.iter().any(|s| self.plugged.picture_of(s).as_deref() == Some(id)));
        saved || self.identities.iter().any(|i| i.picture.as_deref() == Some(id))
    }

    /// A sync of the library started or ended ([`Msg::Syncing`]): followed, and once it ends the index's
    /// counts read again while Settings is open.
    fn sync_said(&mut self) {
        self.follow_sync();
        if !self.facts.syncing && self.ui().get_view() == View::Settings {
            self.on_session(|s| s.facts());
        }
    }

    /// Reads whether the library's sync runs and how far it is, and starts or stops Settings' polling timer.
    fn refresh_sync(&mut self) -> bool {
        let on_settings = self.ui().get_view() == View::Settings;
        let (syncing, sync) = self.session.as_ref().map_or((false, None), |s| (s.syncing(), s.sync_progress()));
        let me = self.me.clone();
        progress_timer(&self.sync, !self.hidden && on_settings, syncing, move || me.with(App::follow_sync));
        let changed = (self.facts.syncing, self.facts.sync) != (syncing, sync);
        if changed {
            (self.facts.syncing, self.facts.sync) = (syncing, sync);
        }
        changed
    }

    /// Whether the library's sync runs and how far it is, on Settings, each second while it runs.
    fn follow_sync(&mut self) {
        if self.refresh_sync() && self.ui().get_view() == View::Settings {
            self.settings_shown();
        }
    }

    fn follow_work(&mut self) {
        if !self.hidden {
            self.work_shown();
        }
        let me = self.me.clone();
        progress_timer(&self.work, !self.hidden, self.ui().get_working(), move || me.with(App::work_shown));
    }

    /// The progress card as the downloads stand now; gone, and no longer followed, once they are done.
    fn work_shown(&mut self) {
        let progress = self.session.as_ref().and_then(|s| s.progress());
        let ui = self.ui();
        match &progress {
            Some(p) => {
                ui.set_work(work_card(p));
                ui.set_working(true);
            }
            None => {
                self.work.stop();
                ui.set_working(false);
                // The downloads settled: the devices panel may offer offline mode now.
                self.devices_shown();
            }
        }
        // The Downloads page's head: the song in flight of how many while songs arrive, what most saved ones
        // wait for while they are worked on; its pace and how far it is.
        use nori_core::transfers::Progress;
        let (running, pace, permille) = match &progress {
            Some(Progress::Fetching(n)) => (words::done_of(n.position, n.total), words::pace(n.speed_bps, n.eta_s), n.permille),
            Some(p @ Progress::Processing { work, .. }) => {
                let [title, _, left] = words::progress(p);
                (title, left, work.permille)
            }
            None => (String::new(), String::new(), -1),
        };
        ui.set_downloads_stoppable(matches!(progress, Some(Progress::Fetching(_))));
        ui.set_downloads_working(matches!(progress, Some(Progress::Processing { .. })));
        ui.set_downloads_done_of(running.into());
        ui.set_downloads_pace(pace.into());
        ui.set_downloads_permille(permille);
        // The Downloads page follows them, read from this computer's store: what is downloaded only once
        // more is. An open album/playlist/mix page also refreshes its head glyph and row marks as songs
        // start, finish, or are cancelled.
        if ui.get_view() == View::Downloads {
            let ask = self.downloads_finished.map_or(PageAsk::Downloads, |finished| PageAsk::DownloadProgress { finished });
            self.on_session(|s| s.load(Req::Page(ask)));
        } else if self.shows() == View::Page && self.page.is_some() && !self.page_songs.is_empty() {
            self.page_head();
            self.mark_playing();
        }
    }

    /// Saved profile `id` renamed; blank, it is called after its provider again.
    /// The Edit page's account and scrobbling rows, as the settings keep the profile now.
    fn profile_parts_shown(&mut self) {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let Some(profile) = self.editing.as_ref().and_then(|id| prefs.servers.iter().find(|s| &s.id == id)).cloned() else { return };
        // The open profile's rules as its session has them; another's as the core reads the saved profile.
        let itself = match &self.session {
            Some(s) if prefs.active_server_id == profile.id => s.rules().scrobbles,
            _ => self.kinds().rules_of(profile.clone(), false).scrobbles,
        };
        let rows = crate::settings::profile_rows(self.kinds(), &profile, itself, &prefs, &self.facts, crate::look::Today::now());
        self.ui().set_profile_rows(rows);
    }

    /// The scrobbling dialog's form for adding kind `i` of [`nori_core::scrobblers::scrobbler_kinds`],
    /// with the fields that kind asks, empty.
    fn scrobbler_add(&mut self, i: usize) {
        use nori_core::scrobblers::{ScrobblerField, ScrobblerSignIn};
        let Some(&kind) = nori_core::scrobblers::scrobbler_kinds().get(i) else { return };
        let fields: Vec<ScrobblerField> = nori_core::scrobblers::scrobbler_fields(kind).into_iter().map(|a| a.field).collect();
        let ui = self.ui();
        let key = if fields.contains(&ScrobblerField::Token) { crate::i18n_gen::tr("User token") } else if fields.contains(&ScrobblerField::ApiKey) { crate::i18n_gen::tr("API key") } else { "" };
        ui.set_scrobbler_key_label(key.into());
        ui.set_scrobbler_key_hidden(fields.contains(&ScrobblerField::Token));
        ui.set_scrobbler_asks_secret(fields.contains(&ScrobblerField::Secret));
        ui.set_scrobbler_asks_user(fields.contains(&ScrobblerField::User));
        ui.set_scrobbler_asks_address(fields.contains(&ScrobblerField::Address));
        ui.set_scrobbler_address_hint(words::scrobbler_address_hint(kind).into());
        ui.set_scrobbler_help(words::scrobbler_help(kind).into());
        ui.set_scrobbler_browser(nori_core::scrobblers::scrobbler_sign_in(kind) == ScrobblerSignIn::Browser);
        ui.set_scrobbler_advanced(false);
        for set in [AppWindow::set_scrobbler_key, AppWindow::set_scrobbler_secret, AppWindow::set_scrobbler_user, AppWindow::set_scrobbler_password, AppWindow::set_scrobbler_url, AppWindow::set_scrobbler_failed] {
            set(&ui, "".into());
        }
        self.scrobbler_approved = None;
        ui.set_scrobbler_page("".into());
        ui.set_scrobbler_link_note("".into());
        ui.set_scrobbler_adding(i as i32);
        ui.set_scrobbler_step(2);
    }

    /// The form's kind, and what is typed into it.
    fn scrobbler_form(&self) -> Option<nori_core::scrobblers::ScrobblerForm> {
        let ui = self.ui();
        let kind = *nori_core::scrobblers::scrobbler_kinds().get(ui.get_scrobbler_adding() as usize)?;
        Some(nori_core::scrobblers::ScrobblerForm {
            kind,
            url: ui.get_scrobbler_url().into(),
            key: ui.get_scrobbler_key().into(),
            secret: ui.get_scrobbler_secret().into(),
            user: ui.get_scrobbler_user().into(),
            password: ui.get_scrobbler_password().into(),
            approved: self.scrobbler_approved.clone().unwrap_or_default(),
        })
    }

    /// The scrobbling dialog's form sent, on a thread of its own: a kind signing in on its page asks for
    /// the token to allow there first, which opens the page; then, or for the others, the account signs in.
    fn scrobbler_sign_in(&mut self) {
        use nori_core::scrobblers::ScrobblerSignIn;
        let ui = self.ui();
        let Some(form) = self.scrobbler_form() else { return };
        if ui.get_scrobbler_busy() || !nori_core::scrobblers::scrobbler_form_ready(&form) {
            return;
        }
        let Some(client) = self.session.as_ref().map(|s| s.client.clone()) else { return };
        ui.set_scrobbler_busy(true);
        ui.set_scrobbler_failed("".into());
        let tx = self.tx.clone();
        if nori_core::scrobblers::scrobbler_sign_in(form.kind) == ScrobblerSignIn::Browser && self.scrobbler_approved.is_none() {
            nori_host::spawn("nori-scrobbler", move || {
                let approval = nori_core::transport::block_on(client.scrobbler_approval(form)).map_err(|e| words::scrobbler_approval_failed(&e).to_string());
                tx.send(Msg::ScrobblerApproval(approval));
            });
            return;
        }
        let Some(profile) = self.editing.clone() else { return };
        nori_host::spawn("nori-scrobbler", move || {
            let account = nori_core::transport::block_on(client.sign_in_scrobbler(form)).map_err(|e| words::scrobbler_failure(&e).to_string());
            tx.send(Msg::ScrobblerSignedIn { profile, account });
        });
    }

    /// A new group called `name`, an empty folder open after the profiles.
    fn group_made(&mut self, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        nori_host::group_made(&self.root.app.settings, name);
        // Made from the kinds of a new profile: back to the profiles, where it stands.
        if self.ui().get_view() == View::Login {
            self.go(View::Settings);
        }
        self.profiles_shown();
        self.settings_shown();
    }

    fn rename_profile(&mut self, id: &str, name: &str) {
        nori_host::profile_renamed(&self.root.app.settings, id, name);
        self.ui().set_profile_renaming("".into());
        self.profiles_shown();
        self.settings_shown();
    }

    /// The provider's own sign-in page in a window of its own (this program again, `--sign-in`: the system's
    /// web view); where that cannot start, the sheet unfolds pasting with why.
    fn sign_in_window(&mut self) {
        let Some(kind) = self.sheet_profile().map(|sv| sv.kind) else { return };
        self.sign_in_page(kind, None);
    }

    /// Opens `kind`'s sign-in window, at `start` where its plugin asked for that page.
    fn sign_in_page(&mut self, kind: nori_core::settings::ServerKind, start: Option<String>) {
        let Some(account) = self.sheet_account() else { return };
        if self.sign_in_window.as_mut().is_some_and(|w| w.open_now()) {
            return;
        }
        let ui = self.ui();
        let start = start.or_else(|| {
            self.kinds().providers().iter().find(|i| i.kind == kind).and_then(|i| i.page().map(str::to_string))
        });
        let Some(start) = start else {
            self.sign_in_window_failed(nori_sign_in_window::NoWindow::Unavailable);
            return;
        };
        if self.ui().get_signin_code_step() {
            self.sign_in_on(SignInEvent::Open { start: None });
        }
        ui.set_signin_page_url(start.as_str().into());
        ui.set_signin_link_note("".into());
        let tx = self.tx.clone();
        let title = words::provider_sign_in(&words::provider_of(self.kinds(), &kind).name);
        let done = move |id, result: Result<Option<String>, _>| {
            tx.send(Msg::SignInWindowDone(id, result.map(|cookies| cookies.map(|cookies| account.sign_in(cookies)))));
        };
        let proxy = self.sheet_profile().and_then(|p| p.proxy);
        match nori_sign_in_window::SignInWindow::open(self.kinds().clone(), kind, title, start, proxy, done) {
            Ok(window) => {
                self.sign_in_on(SignInEvent::Sent);
                self.sign_in_window = Some(window);
            }
            Err(why) => self.sign_in_window_failed(why),
        }
    }

    fn sign_in_window_failed(&mut self, why: nori_sign_in_window::NoWindow) {
        self.sign_in_on(SignInEvent::Unsent);
        let ui = self.ui();
        ui.set_signin_pasting(true);
        ui.set_signin_user("".into());
        ui.set_signin_error(words::no_sign_in_window(why).into());
    }

    fn sign_out(&mut self) {
        let Some(account) = self.sheet_account() else { return };
        let tx = self.tx.clone();
        nori_host::spawn("nori-sign-out", move || {
            account.sign_out();
            tx.send(Msg::SignedOut);
        });
    }

    fn signed_out(&mut self) {
        self.identities.clear();
        self.identities_shown();
        self.sign_in_on(SignInEvent::SignedOut);
        self.account_kept();
    }

    /// The sheet's account signed in or out: the profile in use opens again as it is now; another
    /// profile's row shows who it is.
    fn account_kept(&mut self) {
        if self.apart.is_some() {
            self.profiles_shown();
            self.settings_shown();
        } else {
            self.reopen();
        }
        self.profile_parts_shown();
    }

    /// Saved profile `id` changed (its form saved, or it joined a group): the session open takes it in
    /// place where it reaches it, playing on ([`nori_host::session::Handle::profile_saved`]); with none
    /// open, the profile in use it reaches opens.
    fn profile_saved(&mut self, id: &str) {
        match &self.session {
            Some(s) => {
                let reached = s.profile_saved(id);
                self.account_changed();
                if reached {
                    self.library_changed();
                }
            }
            None => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                if nori_core::settings::in_use_holds(nori_core::settings::ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id }, id.to_string()) {
                    self.reopen();
                }
            }
        }
    }

    /// The library's pages read again where one shows: the offline index filled (what was read before a
    /// library of files was first scanned had nothing to show), or the profile in use taken anew in place.
    fn library_changed(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(w) = self.session.as_ref().and_then(|s| s.widgets.as_ref()) {
            w.library_changed();
        }
        self.albums_facets = None;
        self.songs_facets = None;
        // Read again where the list is scrolled to and narrowed by kept.
        let view = self.ui().get_view();
        if matches!(view, View::Home | View::All | View::Albums | View::Artists | View::Playlists | View::Songs | View::Genres | View::Decades | View::Folders | View::Favorites) {
            self.read_view(view, false);
        }
    }

    /// Opens the profile in use again, as the settings now keep it (its account signed in or out), on the
    /// page it was on; one that did not open leaves the first screen saying why in sight.
    fn reopen(&mut self) {
        if let Some(p) = self.root.app.settings.current().and_then(|p| p.active_server().cloned()) {
            let view = self.ui().get_view();
            self.open(p, None);
            if let Some(o) = &mut self.opening {
                o.then.view = Some(view);
            }
        }
    }

    /// Pairs with the device whose code `link` is, on the pairing sheet: [`Msg::Paired`] says how it went.
    fn pair(&mut self, link: String) {
        let ui = self.ui();
        let Some(remote) = self.session.as_ref().and_then(|s| s.remote()) else { return };
        if !nori_core::remote::pairing_valid(link.clone()) {
            return ui.set_pair_error(words::pair_failed(nori_core::remote::PairError::NotACode, None).into());
        }
        ui.set_pair_busy(true);
        ui.set_pair_error("".into());
        let tx = self.tx.clone();
        nori_host::spawn("nori-pair", move || {
            let name = nori_core::remote::pairing_name(link.clone());
            let paired = nori_core::transport::block_on(remote.pair(link)).map(|d| d.name).map_err(|e| words::pair_failed(e, name.as_deref()));
            tx.send(Msg::Paired(paired))
        });
    }

    fn join_jam(&mut self, link: String) {
        let ui = self.ui();
        // A pairing code pasted to join pairs, on the pairing sheet.
        if nori_core::remote::pairing_valid(link.clone()) {
            ui.set_join_open(false);
            ui.set_pair_link(link.as_str().into());
            ui.set_pairing_open(true);
            return self.pair(link);
        }
        if !nori_core::remote::is_invite(&link) {
            return ui.set_join_error(words::not_an_invite().into());
        }
        ui.set_join_busy(true);
        ui.set_join_error("".into());
        let (http, tx, remote, settings) = (self.root.http(), self.tx.clone(), self.session.as_ref().and_then(|s| s.remote()), self.root.app.settings.clone());
        nori_host::spawn("nori-jam-join", move || {
            let joined = nori_host::jam_join(http, &settings, link, &nori_host::device_name(), remote);
            tx.send(Msg::Joined(joined.map_err(|e| words::jam_join_failed(&e))))
        });
    }

    /// The guest profile joined with: opened in place of the user's own, which is opened again on leaving.
    fn joined(&mut self, pass: nori_core::remote::JamPass) {
        let ui = self.ui();
        ui.set_join_busy(false);
        ui.set_join_open(false);
        ui.set_join_link("".into());
        let guest = nori_host::jam_joined(&self.root.app.settings, pass, words::jam_guest());
        self.open(guest, None);
    }

    /// Leaves the jam this guest is in, at once; the relay is told on the way.
    fn leave_jam(&mut self) {
        if let Some(r) = self.session.as_ref().and_then(|s| s.remote()) {
            r.jam_leave();
        }
        self.left(words::jam_left());
    }

    /// The guest profile is dropped, and the user's own opened again; `said` says why.
    fn left(&mut self, said: &str) {
        let back = nori_host::jam_left(&self.root.app.settings);
        self.playback = Playback::Here;
        self.asked.clear();
        match back {
            Some(p) => self.open(p, None),
            None => {
                self.opening = None;
                if let Some(s) = self.session.take() {
                    s.close_for(None);
                }
                self.choose_provider();
            }
        }
        self.say(said, false);
    }

    fn take(&mut self, m: Msg) {
        match m {
            Msg::Engine(e) => {
                match &e {
                    // A seek landed: the lyrics follow from the new place.
                    Event::Position { .. } => self.lyrics_step(true),
                    // The output playing: the equalizer page suggests its headphones' AutoEQ curves.
                    Event::Output { name } => {
                        self.output = name.clone();
                        self.output_shown();
                        if self.ui().get_view() == View::Equalizer {
                            self.eq_extras();
                        }
                    }
                    Event::Buffering(b) if matches!(self.playback, Playback::Here) => {
                        self.ui().set_buffering(*b);
                        self.advancing();
                    }
                    Event::Error { kind, .. } => self.say(words::playback_error(*kind), true),
                    Event::Waiting(true) => self.say(words::waiting_for_server(), true),
                    _ => {}
                }
                self.follow();
            }
            Msg::ServerGiven(given) => {
                if let Some(p) = nori_host::server_given(&self.root.app.settings, &given) {
                    self.open(p, None);
                }
            }
            Msg::Data(req, r) => {
                self.data(req, r);
                self.mirror();
                self.account_changed();
            }
            Msg::FolderAhead(read) => self.folders_ahead(read),
            Msg::Cover { key, image, colours, shown } => self.cover(key, &image, colours, shown),
            // A keystroke may have changed the field since the host sent this answer.
            Msg::Search(v) => {
                if v.query == self.ui().get_search_query().as_str() {
                    self.show_search(v);
                }
            }
            Msg::Lyrics(now) => self.lyrics_now(now),
            Msg::Facts(f) => {
                // The folders shut, and the sync, are followed here.
                self.facts = crate::settings::Facts { folded: std::mem::take(&mut self.facts.folded), syncing: self.facts.syncing, sync: self.facts.sync, ..*f };
                self.settings_shown();
            }
            Msg::Note { text, error } => self.say(&text, error),
            Msg::ImportRead(serial, read) => self.import_read(serial, read),
            Msg::Synced(playlist, done) => self.synced(playlist, done),
            Msg::Imported => self.imports_synced(),
            Msg::ImportMatched(serial, from, page) => self.import_matched(serial, from, page),
            Msg::ImportFile(lists) => self.import_file_read(lists),
            Msg::StandIns(serial, i, found) => self.stand_ins_found(serial, i, found),
            #[cfg(unix)]
            Msg::PickOutput(id) => self.pick_device(id),
            #[cfg(unix)]
            Msg::OutputPicker => self.devices_watched(),
            #[cfg(target_os = "macos")]
            Msg::WidgetOpen(route) => self.widget_open(route),
            Msg::Indexed(text) => {
                self.say(&text, false);
                self.library_changed();
            }
            Msg::Playlist { text, change } => self.playlist_changed(&text, change),
            Msg::PlaylistRefused(why) => self.say(&self.refusal_line(&why), true),
            Msg::Shared(Some(link)) => {
                self.ui().set_share_open(false);
                self.copy(link, words::link_copied());
            }
            Msg::Choices(serial, choices) => {
                let ui = self.ui();
                if ui.get_picker_open() && ui.get_picker_loading() && self.picker_serial == serial {
                    ui.set_picker_loading(false);
                    match choices {
                        Ok(picker) if picker.songs.is_empty() => {
                            ui.set_picker_open(false);
                            self.say(crate::i18n_gen::tr("Nothing to play"), false);
                        }
                        Ok(picker) => {
                            self.picking = picker.songs;
                            self.picker_shown(picker.choices);
                        }
                        Err(e) => {
                            ui.set_picker_open(false);
                            self.picking.clear();
                            self.say(&words::playlist_load_failed(&e), true);
                        }
                    }
                }
            }
            Msg::Offer(offer) => {
                let (playing, here) = (self.ui().get_playing(), self.heard.clone());
                self.offer.found(offer, here, playing);
                self.offer_shown();
            }
            Msg::Shared(None) => {
                self.ui().set_share_busy(false);
                self.say(words::share_failed(), true);
            }
            Msg::DownloadAsk(ask) => {
                let (title, note) = words::download_ask(&ask);
                self.ask_sheet(&title, &note, words::DOWNLOAD_ASK, words::download(), None, false);
            }
            Msg::Ask { text, action } => self.ask(&text, &action, Asked::Curve),
            Msg::Update { version, page } => self.ask(&crate::i18n_gen::tr("nori {version} is out").replace("{version}", &version), crate::i18n_gen::tr("Get it"), Asked::Page(page)),
            Msg::AnalysisOffer(offer) => {
                let (title, why, time) = words::analysis_offer(&offer);
                let ui = self.ui();
                ui.set_analysis_title(title.into());
                ui.set_analysis_why(why.into());
                ui.set_analysis_time(time.into());
                ui.set_analysis_open(true);
            }
            Msg::Reachable(Err(e)) => self.say(&e, true),
            Msg::Opened(id, opened) => self.opened(id, *opened),
            Msg::Reachable(Ok(())) | Msg::From(..) => {}
            Msg::Cast => {
                self.devices_shown();
                self.output_shown();
            }
            Msg::Remote => {
                self.playback_read();
                self.devices_shown();
                self.jam_shown();
                // Another device or the jam may have changed the queue (a song accepted, added from afar).
                self.follow();
            }
            Msg::Jam(Ok(())) => {
                // The jam shows in the queue panel.
                self.ui().set_inspector(Panel::Queue);
                self.jam_shown();
            }
            Msg::SetupCovers(covers) => {
                if let Some(setup) = self.setup.as_mut() {
                    setup.covers_decoded(covers);
                }
                self.setup_shown();
            }
            Msg::WelcomeInstalled { plugin, on } => {
                self.plugins_read();
                self.welcome_on(if on { WelcomeEvent::Installed { plugin } } else { WelcomeEvent::InstallRefused { plugin } });
            }
            Msg::Jam(Err(e)) => self.say(&words::jam_failed(&e, true), true),
            Msg::Joined(Ok(pass)) => self.joined(pass),
            Msg::Joined(Err(e)) => {
                let ui = self.ui();
                ui.set_join_busy(false);
                ui.set_join_error(e.into());
            }
            Msg::Paired(paired) => {
                let ui = self.ui();
                ui.set_pair_busy(false);
                match paired {
                    Ok(name) => {
                        ui.set_pairing_open(false);
                        ui.set_pair_link("".into());
                        self.say(&words::paired_with(&name), false);
                    }
                    Err(e) => ui.set_pair_error(e.into()),
                }
                self.devices_shown();
                self.jam_shown();
            }
            Msg::JamEnded(host) => self.left(&words::jam_ended(host.as_deref())),
            Msg::Working => self.follow_work(),
            Msg::Overridden => {
                self.window_settings();
                self.repaint();
            }
            Msg::Rules => self.account_changed(),
            Msg::Syncing => self.sync_said(),
            Msg::Pictured => {
                self.profiles_shown();
                self.settings_shown();
            }
            Msg::Identities(v) => {
                self.identities = v;
                self.identities_shown();
            }
            Msg::IdentityChosen(Ok(())) => {
                self.reopen();
                self.read_identities();
            }
            Msg::IdentityChosen(Err(e)) => {
                self.say(&format!("{} ({e})", words::identity_failed()), true);
                self.read_identities();
            }
            Msg::Starred => {
                self.on_session(|s| s.mpris_changed());
                self.follow();
                self.mark_playing();
                // The Favorites page lists what is liked now: a like from the player or a row joins or leaves it.
                if self.ui().get_view() == View::Favorites {
                    self.load(Req::Page(PageAsk::Favorites));
                    // Read again in place: the list stays while it comes.
                    self.ui().set_loading(false);
                }
                if self.ui().get_view() == View::All {
                    self.load(self.library_req());
                    self.ui().set_loading(false);
                }
                // A plugin's Artists and Albums are the account's subscriptions and saved releases: a like
                // changes which it lists. Read again in place.
                if self.ui().get_view() == View::Artists {
                    self.load(self.artists_req());
                    self.ui().set_loading(false);
                }
                if self.ui().get_view() == View::Albums {
                    self.reload_albums();
                    self.ui().set_loading(false);
                }
                if let Some(s) = &self.session {
                    let core = s.core.clone();
                    let taste = self.root.app.settings.in_effect(|p| p.taste_model);
                    let id = nori_core::mixes::board::FAVOURITES_MIX;
                    if let nori_core::mixes::board::MixLookup::Ready { sheet } = core.mix_page(id.into()) {
                        self.data(Req::Page(PageAsk::Mix(id.into())), Ok(Data::Page(PageGot::Mix(Box::new(sheet)))));
                    }
                    let home = Req::Home(self.home_rows.clone());
                    self.data(home, Ok(Data::Home(HomePart::Mixes(core.mix_cards(taste)))));
                }
            }
            Msg::Volume(v) if self.there().is_none() => self.ui().set_volume(v),
            Msg::Volume(_) => {}
            Msg::AutoEqCurve(name, curve) => {
                let ui = self.ui();
                ui.set_eq_autoeq_busy(false);
                let note = match curve {
                    Ok(Some(text)) => match self.root.app.settings.sound_tool(nori_core::settings_store::SoundTool::Import { text }) {
                        Ok(change) => {
                            if let Some(change) = change {
                                self.on_session(|s| s.applied(change.effect));
                            }
                            words::autoeq_applied(&name)
                        }
                        Err(e) => words::sound_error(&e).into(),
                    },
                    Ok(None) => words::autoeq_no_curve().into(),
                    Err(e) => e,
                };
                ui.set_eq_autoeq_note(note.into());
                self.settings_shown();
            }
            Msg::AutoEqList(done) => {
                let ui = self.ui();
                ui.set_eq_autoeq_busy(false);
                if let Err(e) = done {
                    ui.set_eq_autoeq_note(e.into());
                }
                self.settings_shown();
            }
            Msg::PluginInstalled(r) => {
                self.plugged.getting = None;
                self.plugins_read();
                match r {
                    Ok(id) => {
                        self.say(words::plugin_installed(), false);
                        if self.add.page == (AddPage::Offered { plugin: id.clone() }) {
                            self.close_plugins();
                            self.provider_turned_on(id);
                        }
                    }
                    Err(e) => self.say(&words::plugin_refused(&e), true),
                }
            }
            // What it is and may reach, before it is installed.
            Msg::PluginPreview(Ok(p)) => {
                self.plugged.getting = None;
                self.plugins_shown();
                self.confirm(&words::install_version(&p.card.name, &p.card.version), &words::preview_note(&p, self.add.page == (AddPage::Offered { plugin: p.card.id.clone() }) || !self.plugged.cards.iter().any(|c| c.id == p.card.id), &self.plugged.repos).join("\n\n"), words::install(), crate::settings::PluginAct::InstallPreview);
                self.preview = Some(p);
            }
            Msg::PluginPreview(Err(e)) => {
                self.plugged.getting = None;
                self.plugins_shown();
                self.say(&words::plugin_refused(&e), true);
            }
            Msg::SongInfo { song, groups } => {
                let ui = self.ui();
                if !ui.get_details_open() || self.details_song.as_ref() != Some(&song) {
                    return;
                }
                let mut rows: Vec<Detail> = ui.get_details().iter().collect();
                rows.extend(groups.into_iter().flat_map(|g| {
                    let name = SharedString::from(g.name);
                    g.lines.into_iter().map(move |l| Detail { label: name.clone(), value: l.words.into(), link: l.link.unwrap_or_default().into() })
                }));
                ui.set_details(ModelRc::new(VecModel::from(rows)));
            }
            Msg::PlayerStatus { song, lines } if song == self.heard => {
                self.ui().set_plugin_status(ModelRc::new(VecModel::from(lines.into_iter().map(SharedString::from).collect::<Vec<_>>())));
            }
            Msg::PlayerStatus { .. } => {}
            Msg::Artwork { song, url } if Some(&song) == self.heard.as_ref() => {
                let Some(covers) = self.session.as_ref().and_then(|s| s.covers.clone()) else { return };
                let (tx, px) = (self.tx.clone(), cover_px(CoverSize::Large));
                self.sleeve = Some(covers.request(&url, px, px, move |r| {
                    if let Ok(image) = r {
                        tx.send(Msg::Sleeve { song, image });
                    }
                }));
            }
            Msg::Artwork { .. } => {}
            Msg::Sleeve { song, image } if Some(&song) == self.heard.as_ref() => {
                let ui = self.ui();
                ui.set_sleeve(self.compositor.picture(&image.pixels, image.width, image.height));
                ui.set_sleeved(true);
            }
            Msg::Sleeve { .. } => {}
            Msg::Loop { song, artwork } if self.heard.as_ref().is_some_and(|h| nori_core::Keyed::is(&song, h)) => {
                self.moving = Some(Moving { song, artwork, kept: Default::default(), playing: None });
                self.motion_follow();
            }
            Msg::Loop { .. } => {}
            Msg::LoopFrame { song } => {
                let Some(playing) = self.moving.as_ref().and_then(|m| m.playing.as_ref()) else { return };
                if Some(&song) == self.heard.as_ref() {
                    let image = playing.shown.lock().unwrap_or_else(|e| e.into_inner());
                    let ui = self.ui();
                    ui.set_sleeve(self.compositor.picture(&image.pixels, image.width, image.height));
                    ui.set_sleeved(true);
                }
                playing.busy.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            Msg::LoopFailed { song, artwork, status } => {
                // A failure of the song before leaves the new one's loop playing.
                if self.heard.as_ref().is_some_and(|h| nori_core::Keyed::is(&song, h)) {
                    self.moving = None;
                }
                if let Some(status) = status {
                    let host = self.plugin_host().clone();
                    nori_host::spawn("nori-plugin-artwork", move || host.artwork_failed(artwork, song, status));
                }
            }
            Msg::PluginReadme { id, blocks } => {
                self.plugged.readme_came(&id, blocks);
                self.plugins_shown();
            }
            Msg::PluginIcon { id, pixels } => {
                let side = session::ICON_SIDE;
                let icon = pixels.map(|px| slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, side, side)));
                self.plugged.icons.read.insert(id, icon);
                self.plugins_shown();
            }
            Msg::PluginOffers(o) => {
                self.plugged.shelf = crate::settings::Shelf::Read(o);
                self.plugins_read();
            }
            Msg::RepoAdded(added) => {
                self.plugged.adding_repo = false;
                let ui = self.ui();
                match added {
                    nori_plugins::RepoAdd::Added { .. } => {
                        ui.set_ask_open(false);
                        self.plugins_read();
                        self.plugin_act(crate::settings::PluginAct::Look);
                    }
                    nori_plugins::RepoAdd::Failed { problem } => {
                        ui.set_ask_status(words::repo_problem(problem).into());
                        ui.set_ask_failed(true);
                    }
                }
            }
            Msg::PluginsChanged => {
                if self.session.is_none() {
                    self.window_settings();
                }
                self.plugins_read();
                self.output_shown();
                self.devices_shown();
            }
            Msg::PlaylistPicture(serial, result) => {
                if self.playlist_editor == serial && self.ui().get_rename_open() {
                    self.ui().set_picking_cover(false);
                    let Some(result) = result else { return };
                    match result {
                        Ok(session::PlaylistPicture { png, pixels }) => {
                            self.picked_cover = Some(png);
                            self.ui().set_picked_cover(self.compositor.picture(&pixels, 144, 144));
                        }
                        Err(e) => self.say(words::picture_error(e), true),
                    }
                }
            }
            Msg::PicturePicked { id, picked } => self.picture_picked(&id, picked),
            Msg::DownloadFolderPicked(picked) => {
                self.download_location_change = None;
                if let Some(parent) = picked {
                    self.check_download_location(Some(parent));
                }
            }
            Msg::DownloadLocationChecked(parent, result) => self.download_location_checked(parent, result),
            Msg::DownloadLocationApplied(result) => {
                let moving = matches!(self.download_location_change.take(), Some(DownloadLocationChange::Applying { move_existing: true }));
                self.ui().set_download_location_moving(false);
                self.settings_shown();
                if result.is_err() {
                    let text = if moving {
                        crate::i18n_gen::tr("Could not move all downloads. Check the storage and free space.")
                    } else {
                        crate::i18n_gen::tr("Choose a folder nori can write to")
                    };
                    self.say(text, true);
                }
            }
            Msg::BackedUp(r) => match r {
                Ok(()) => self.say(words::backup_saved(), false),
                Err(f) => self.say(&words::backup_failed(&f), true),
            },
            Msg::Restored(Ok(r)) => {
                self.on_session(|s| s.backup_restored(&r.settings));
                self.window_settings();
                self.settings_shown();
                self.jam_shown();
                self.plugins_read();
                self.welcome_restore(&words::restored(&r), r.warning.is_some(), false);
                // On the welcome, the profiles it brought back open the app.
                if self.session.is_none() && self.opening.is_none() {
                    if let Some(p) = r.settings.prefs.active_server().cloned() {
                        self.open(p, None);
                    }
                }
            }
            Msg::Restored(Err(f)) => self.welcome_restore(&words::backup_failed(&f), true, false),
            Msg::PluginsUpdated(looked) => {
                let name = |id: String| self.plugged.cards.iter().find(|c| c.id == id).map_or(id, |c| c.name.clone());
                let said = if looked.waiting.is_empty() {
                    words::plugins_updated(&looked.updated.into_iter().map(|u| (name(u.id), u.to)).collect::<Vec<_>>())
                } else {
                    words::plugins_waiting(&looked.waiting.into_iter().map(|u| name(u.id)).collect::<Vec<_>>())
                };
                self.say(&said, false);
                self.plugins_read();
            }
            Msg::PluginSignIn { plugin, profile, url } => {
                // The account of the profile the plugin serves: the session's, or a member's of its group.
                let Some(account) = self.session.as_ref().and_then(|s| s.sign_in_account(&profile)) else { return };
                let Some(prefs) = self.root.app.settings.current() else { return };
                let Some(saved) = prefs.servers.iter().find(|s| s.id == profile).cloned() else { return };
                let shown_on = self.sheet_profile().map(|p| p.id);
                self.apart = (prefs.active_server_id != profile).then_some((account, saved));
                if self.sign_in.shown == SignInShown::Closed || shown_on.as_deref() != Some(profile.as_str()) {
                    self.offer_sign_in(SignInEvent::Offer { ended: false });
                }
                self.sign_in_page(nori_core::settings::ServerKind::Plugin { id: plugin }, Some(url));
            }
            Msg::SignInBrowserFailed(url) => {
                let ui = self.ui();
                if ui.get_signin_open() && (ui.get_signin_link() == url || ui.get_signin_page_url() == url) {
                    ui.set_signin_link_note(crate::i18n_gen::tr("Couldn’t open the browser. Copy the link to open it yourself.").into());
                }
                if ui.get_scrobbler_page() == url {
                    ui.set_scrobbler_link_note(crate::i18n_gen::tr("Couldn’t open the browser. Copy the link to open it yourself.").into());
                }
            }
            Msg::CodeStep { code, event } => {
                if self.code.as_ref().is_some_and(|c| c.0 == code) {
                    self.sign_in_on(event);
                }
            }
            Msg::SignInWindowDone(pid, result) => {
                if self.sign_in_window.take_if(|w| w.id() == pid).is_some() {
                    match result {
                        Ok(Some(result)) => {
                            let signed_in = matches!(result, nori_core::providers::SignInResult::SignedIn { .. });
                            self.sign_in_on(SignInEvent::Answered { result });
                            if signed_in {
                                self.account_kept();
                            }
                        }
                        Ok(None) => {
                            self.sign_in_on(SignInEvent::Unsent);
                        }
                        Err(why) => self.sign_in_window_failed(why),
                    }
                }
            }
            Msg::SupportGiven(Ok(Some(url))) => {
                let seals = self.root.app.settings.current().unwrap_or_default().support.paid.len();
                self.support.given = Some((url, seals));
                self.support_shown();
            }
            Msg::SupportGiven(Ok(None)) => {}
            Msg::SupportGiven(Err(e)) => self.say(&e, true),
            Msg::SupportRefreshed => self.support_shown(),
            Msg::SupportMonthly(r) => {
                self.support.asking = false;
                match r {
                    Ok(months) => self.support.thanked_months = months,
                    Err(e) => {
                        self.ui().set_support_monthly_open(false);
                        self.say(&e, true);
                    }
                }
                self.support_shown();
            }
            Msg::SignedOut => self.signed_out(),
            Msg::SignedIn(r) => {
                let signed_in = matches!(r, nori_core::providers::SignInResult::SignedIn { .. });
                self.sign_in_on(SignInEvent::Answered { result: r });
                if signed_in {
                    self.ui().set_signin_text("".into());
                    self.account_kept();
                }
            }
            Msg::ScrobblerSignedIn { profile, account } => {
                let ui = self.ui();
                ui.set_scrobbler_busy(false);
                match account {
                    Ok(account) => {
                        nori_host::scrobbler_kept(&self.root.app.settings, &profile, account);
                        if self.editing.as_deref() == Some(profile.as_str()) {
                            ui.set_scrobbler_step(0);
                            self.profile_parts_shown();
                        }
                    }
                    Err(why) => ui.set_scrobbler_failed(why.into()),
                }
            }
            Msg::ScrobblerApproval(approval) => {
                let ui = self.ui();
                ui.set_scrobbler_busy(false);
                match approval {
                    Ok(a) => {
                        self.scrobbler_approved = Some(a.token);
                        ui.set_scrobbler_page(a.page.into());
                        self.open_sign_in_link(ui.get_scrobbler_page());
                    }
                    Err(why) => ui.set_scrobbler_failed(why.into()),
                }
            }
            Msg::LoggedIn(r) => match r {
                Ok(p) => {
                    let added = match self.add_on(AddEvent::Accepted) {
                        AddDo::Open { added } => added,
                        _ => None,
                    };
                    let edited = self.editing.is_some();
                    self.edited();
                    self.ui().set_login_password("".into());
                    // A saved profile's form saved: what is in use stays in use, taking the change where it
                    // reaches it, and the page it came from again.
                    if edited {
                        self.profile_saved(&p.id);
                        self.profiles_shown();
                        return self.go(View::Settings);
                    }
                    let kind = p.kind.clone();
                    self.open(p, added);
                    if self.welcome.page == WelcomePage::SigningIn {
                        self.welcome_on(WelcomeEvent::Added { kind });
                    }
                }
                Err(said) => {
                    self.add_on(AddEvent::Refused { said });
                }
            },
        }
    }

    /// Requests the covers found missing while drawing.
    fn ask_covers(&mut self) {
        let (session, mixes) = (self.session.as_ref(), &self.mixes);
        self.art.borrow_mut().ask(Instant::now(), |k| {
            // A mix card's first cover brings its colors, which the card wears.
            let colours = k.size != CoverSize::Card || mixes.iter().any(|m| m.covers.first() == Some(&k.id));
            session?.cover(k.clone(), cover_px(k.size), colours)
        });
    }

    fn cover(&mut self, key: CoverKey, image: &Picture, colours: Option<Box<CoverColours>>, shown: Shown) {
        let id = key.id.clone();
        let large = key.size != CoverSize::Card;
        let picture = self.compositor.picture(&image.pixels, image.width, image.height);
        let small = key.size == CoverSize::Card;
        match shown {
            Shown::Own => self.art.borrow_mut().insert(key, picture.clone(), colours, Instant::now()),
            Shown::StandIn => self.art.borrow_mut().stand_in(key, picture.clone(), colours, Instant::now()),
        }
        if small && self.is_picture(&id) {
            self.plugged.pictures.insert(id.clone(), picture);
            self.profiles_shown();
            self.settings_shown();
            self.identities_shown();
        }
        let ui = self.ui();
        ui.set_covers_rev(ui.get_covers_rev().wrapping_add(1));
        if let Some(p) = &self.player {
            p.set_covers_rev(ui.get_covers_rev());
        }
        if large {
            let c = self.art.borrow().colours.get(&id).cloned();
            if ui.get_now_art() == id.as_str() {
                self.now_colours(&id, c.as_deref());
            }
            if self.shows() == View::Page && self.page_tint.as_ref().is_some_and(|t| t.cover.as_ref() == Some(&id)) {
                self.page_tint_asked = None;
                self.page_colours(c.as_deref());
            }
        }
        if self.mixes.iter().any(|m| m.covers.first() == Some(&id)) && self.art.borrow().colours.contains_key(&id) {
            self.show_picks();
        }
    }

    /// Copies the main window's state to the pills' windows.
    fn mirror(&self) {
        let ui = self.ui();
        if let Some(p) = &self.player {
            p.set_has_song(ui.get_has_song());
            p.set_now_title(ui.get_now_title());
            p.set_now_artist(ui.get_now_artist());
            p.set_now_album(ui.get_now_album());
            p.set_now_artist_id(ui.get_now_artist_id());
            p.set_now_album_id(ui.get_now_album_id());
            p.set_now_source(ui.get_now_source());
            p.set_now_credits(ui.get_now_credits());
            p.set_now_starred(ui.get_now_starred());
            p.set_noise_on(ui.get_noise_on());
            p.set_noise_mode(ui.get_noise_mode());
            p.set_noise_label(ui.get_noise_label());
            p.set_now_art(ui.get_now_art());
            p.set_playing(ui.get_playing());
            p.set_buffering(ui.get_buffering());
            p.set_position_ms(ui.get_position_ms());
            p.set_duration_ms(ui.get_duration_ms());
            p.set_mix_from(ui.get_mix_from());
            p.set_mix_to(ui.get_mix_to());
            p.set_live(ui.get_live());
            p.set_shuffle(ui.get_shuffle());
            p.set_repeat(ui.get_repeat());
            p.set_volume(ui.get_volume());
            p.set_inspector(ui.get_inspector());
            p.set_last_panel(ui.get_shown_panel());
            p.set_covers_rev(ui.get_covers_rev());
            p.set_devices_on(ui.get_devices_on());
            p.set_jam(ui.global::<crate::Jam>().get_strip());
            p.set_guest(ui.global::<crate::Jam>().get_guest());
            p.set_can_play(ui.global::<crate::Jam>().get_can_play());
            p.set_can_skip(ui.global::<crate::Jam>().get_can_skip());
            p.set_can_seek(ui.global::<crate::Jam>().get_can_seek());
            p.set_playing_on(ui.get_playing_on());
        }
        if let Some(t) = &self.top {
            t.set_view(ui.get_view());
            t.set_tab(self.history.lit(self.shows()));
            t.set_can_back(self.history.can_back(self.shows()));
            t.set_tabs(ui.get_library_tabs());
            t.set_previewing(ui.get_search_preview_shown());
            t.set_search_busy(ui.get_search_busy());
        }
    }

    /// Positions the pills; hidden over Now Playing, the login page and the first run's pages.
    fn place_player(&self) {
        let ui = self.ui();
        ui.set_traffic_lights(self.compositor.traffic_lights());
        let shown = !ui.get_full_player() && ui.get_view() != View::Login && self.setup.is_none() && !ui.get_welcome_signing();
        self.compositor.show_pills(shown && self.top.is_some(), shown && self.player.is_some(), !ui.global::<Motion>().get_reduced());
        self.compositor.set_sidebar(ui.get_dock_w(), !ui.global::<Motion>().get_reduced());
        let chrome = ui.global::<crate::Chrome>();
        let crate::compositor::PillLayout { top, player, wide, narrow } = self.compositor.pills(ui.global::<crate::Theme>().get_panel_w());
        chrome.set_wide_column(wide);
        chrome.set_narrow_column(narrow);
        chrome.set_top_x(top.0);
        chrome.set_top_w(top.1);
        chrome.set_player_x(player.0);
        chrome.set_player_w(player.1);
        if let Some(t) = &self.top {
            t.set_room(top.1);
        }
        if let Some(p) = &self.player {
            p.set_room(player.1);
        }
        if let Some(c) = &self.caption {
            c.set_beside_pill(shown && self.top.is_some());
        }
    }

    /// Updates the lyrics view from the playback position and schedules the next update.
    fn lyrics_step(&mut self, force: bool) {
        let ui = self.ui();
        let at = self.position_now();
        let runs = self.place_runs();
        let Some(l) = &mut self.lyrics else { return };
        let full = ui.get_full_player() && ui.get_full_panel() == Panel::Lyrics;
        let side = ui.get_inspector() == Panel::Lyrics;
        let now = l.advance(at, full || side, force);
        ui.set_lyric_glide(now.glide_ms.into());
        ui.set_lyrics_active(now.active);
        ui.set_lyric_sweeping(now.sweeping);
        let mut pieces = |view, part, on: bool, size, w, lit| if on && now.sweeping { l.pieces(view, part, &now, size, w, lit) } else { Vec::new() };
        // Every line is drawn in the rows the sung pieces take, a hair narrower than the view so the
        // window's own wrapping never breaks them again. Backing vocals are lit to 70 %, as app.slint draws them.
        self.lyrics_side_w = ui.get_sheet_w();
        let (side_w, full_w) = (self.lyrics_side_w - 44.0 - 2.0, ui.get_full_lyrics_width() - 2.0);
        renew(&self.pieces[0], pieces(0, Part::Lead, side, 22.0, side_w, 1.0));
        renew(&self.pieces[1], pieces(1, Part::Lead, full, 44.0, full_w, 1.0));
        renew(&self.backing_pieces[0], pieces(0, Part::Backing, side, 22.0, side_w, 0.7));
        renew(&self.backing_pieces[1], pieces(1, Part::Backing, full, 44.0, full_w, 0.7));
        if let Some([lead, backing]) = side.then(|| l.rows(0, 22.0, side_w)).flatten() {
            ui.set_lyrics_side_rows(lead);
            ui.set_lyrics_side_backing_rows(backing);
        }
        if let Some([lead, backing]) = full.then(|| l.rows(1, 44.0, full_w)).flatten() {
            ui.set_lyrics_full_rows(lead);
            ui.set_lyrics_full_backing_rows(backing);
        }
        ui.set_lyric_sung(now.sung.into());
        ui.set_lyric_now(now.now.into());
        ui.set_lyric_mix(now.mix);
        ui.set_lyric_rest(now.rest.into());
        match now.wait.filter(|_| runs && !self.hidden) {
            Some(ms) => {
                let me = self.me.clone();
                self.lyrics_timer.start(TimerMode::SingleShot, Duration::from_millis(ms), move || me.with(|a| a.lyrics_step(false)));
            }
            None => self.lyrics_timer.stop(),
        }
    }

    fn lyric_tapped(&mut self, line: i32) {
        let (Some(l), Ok(line)) = (&self.lyrics, usize::try_from(line)) else { return };
        let ms = l.tap(line);
        self.seek_to(ms);
    }

    /// Shows `rows` in the queue: leaving rows fold away first, then the list settles.
    fn queue_shown(&mut self, rows: Vec<SongRow>) {
        if let Some(next) = self.queue_next.take() {
            self.queue_settle(next);
        }
        self.queue_timer.stop();
        let m = &self.queue_rows;
        let keep: HashSet<i32> = rows.iter().map(|r| r.index).collect();
        let gone: Vec<usize> = (0..m.row_count()).filter(|&i| m.row_data(i).is_some_and(|r| !keep.contains(&r.index))).collect();
        // Many going at once go without folding: marking each as leaving is a change of its own.
        if gone.is_empty() || gone.len() == m.row_count() || gone.len() > QUEUE_MANY {
            self.queue_settle(rows);
            return;
        }
        for i in gone {
            if let Some(mut r) = m.row_data(i) {
                r.leaving = true;
                m.set_row_data(i, r);
            }
        }
        self.queue_next = Some(rows);
        let me = self.me.clone();
        self.queue_timer.start(TimerMode::SingleShot, Duration::from_millis(QUEUE_FOLD_MS), move || {
            me.with(|a| {
                if let Some(next) = a.queue_next.take() {
                    a.queue_settle(next);
                }
            })
        });
    }

    /// Settles the queue shown on `rows`, and tells the list where the song playing is now: it makes only
    /// the rows in sight, so it cannot look for it.
    fn queue_settle(&self, rows: Vec<SongRow>) {
        settle(&self.queue_rows, rows);
        let playing = self.queue_rows.iter().position(|r| r.playing);
        self.ui().set_queue_playing(playing.map_or(-1, |i| i as i32));
    }

    /// Takes the song at list index `index` out of the queue shown (here, or on the device playing), and
    /// offers its undo for a few seconds.
    fn remove_queued(&mut self, index: usize) {
        let song = self.queue.as_ref().and_then(|q| q.songs.get(index).cloned());
        let Some(song) = song else { return };
        // It starts folding away at the click, not once the queue is read again.
        let m = &self.queue_rows;
        if let Some(at) = (0..m.row_count()).find(|&i| m.row_data(i).is_some_and(|r| r.index == index as i32)) {
            if let Some(mut r) = m.row_data(at) {
                r.leaving = true;
                m.set_row_data(at, r);
            }
        }
        self.on_session(|s| s.remove(index));
        self.offer_undo(words::removed(&song.title), Taken::Song(nori_core::Keyed::key(&song)));
    }

    /// Takes the songs after the one playing out of the queue shown (here, or on the device playing), and
    /// offers their undo for a few seconds.
    fn clear_queue(&mut self) {
        let count = self.queue.as_ref().map_or(0, |q| q.upcoming().count());
        if count == 0 {
            return;
        }
        self.on_session(|s| s.clear_upcoming());
        self.offer_undo(words::cleared(count), Taken::Cleared);
    }

    /// Shows `text` with Undo beside it for as long as the core offers to put `taken` back.
    fn offer_undo(&mut self, text: String, taken: Taken) {
        self.ui().set_queue_undo(text.into());
        self.taken = Some(taken);
        let weak = self.me.clone();
        self.undo_timer.start(TimerMode::SingleShot, Duration::from_millis(nori_core::undo::UNDO_MS as u64), move || {
            weak.with(|a| {
                a.taken = None;
                a.ui().set_queue_undo("".into());
            })
        });
        self.follow();
    }

    /// Follows the other devices while their panel is open (remote control, plugins' devices), and
    /// lists them.
    fn devices_watched(&self) {
        let ui = self.ui();
        let open = devices_open(&ui);
        #[cfg(unix)]
        let open = open || self.session.as_ref().and_then(|s| s.local_api.as_ref()).is_some_and(|b| b.picking());
        if let Some(s) = &self.session {
            s.output_picker(open);
        }
        // A jam guest follows its jam all along.
        if let Some(r) = self.session.as_ref().and_then(|s| s.remote()).filter(|_| !self.guest()) {
            r.watch(open);
        }
        if open {
            self.devices_shown();
        }
    }

    /// The devices panel's rows: this computer, then the remote's devices, the one playing ticked.
    fn devices_shown(&self) {
        #[cfg(unix)]
        if let Some(bridge) = self.session.as_ref().and_then(|s| s.local_api.as_ref()) {
            bridge.changed(crate::local_api::Watch::Outputs);
        }
        let ui = self.ui();
        let remote = self.session.as_ref().and_then(|s| s.remote());
        let cast = self.cast();
        // A jam guest's music is the jam's; it moves to no other device.
        let host = &self.root.plugins().host;
        let targets = host.cast_targets();
        ui.set_devices_on((remote.is_some() || cast.is_some() || host.finds_outputs() || ui.get_device_controls().row_count() + ui.get_device_plugin_rows().row_count() > 0) && !self.guest());
        if !devices_open(&ui) || (remote.is_none() && cast.is_none() && targets.is_empty()) {
            return;
        }
        let active = self.there().map(|e| e.mirror.id.as_str());
        let here = matches!(nori_core::destination::destination(remote.clone(), cast.as_ref().map(Into::into)), nori_core::destination::Destination::Here { .. });
        let mut rows = vec![words::device_row(None, here)];
        rows.extend(cast.as_ref().map(words::cast_row));
        rows.extend(targets.iter().map(words::target_row));
        if let Some(r) = remote {
            let mut devices = r.devices();
            let names = nori_core::remote::device_names(devices.clone(), r.me(), words::kind_words());
            devices.iter_mut().zip(names).for_each(|(d, name)| d.name = name);
            rows.extend(devices.iter().map(|d| words::device_row(Some(d), active == Some(d.id.as_str()))));
            rows.extend(r.outputs().iter().map(words::reached_row));
        }
        devices_set(&ui, rows);
    }

    /// The controlled device this computer's output plays on.
    fn output_device(&self) -> Option<&nori_plugins::ControlledDevice> {
        nori_plugins::output_device(&self.plugged.controlled, (!self.output.is_empty()).then_some(self.output.as_str()))
    }

    /// The headphones this computer plays on, when a plugin controls their noise and the music is this
    /// computer's own: not another device's, a cast's or a jam's.
    fn noise_headphones(&self) -> Option<&nori_plugins::ControlledDevice> {
        let remote = self.session.as_ref().and_then(|s| s.remote());
        let cast = self.cast();
        let here = matches!(nori_core::destination::destination(remote, cast.as_ref().map(Into::into)), nori_core::destination::Destination::Here { hosting: false });
        self.output_device().filter(|d| here && !d.noise_modes.is_empty())
    }

    /// The noise button: the headphones on to their next mode.
    fn noise_next(&self) {
        let Some(d) = self.noise_headphones() else { return };
        if let Some(next) = nori_plugins::next_noise(d.noise_cycle.clone(), d.noise) {
            self.root.plugins().host.set_noise(d.id.clone(), next);
        }
    }

    /// A plugin's cast, while one runs.
    fn cast(&self) -> Option<nori_plugins::Cast> {
        self.root.plugins().host.cast()
    }

    /// Where the sound goes, for the output buttons: the device playing while it is another one, else this
    /// computer's output as the core's `output_look` reads it (this computer until the first song opens one).
    fn output_shown(&self) {
        use nori_core::outputs::{output_look, OutputGlyph};
        use nori_core::destination::Destination;
        let remote = self.session.as_ref().and_then(|s| s.remote());
        let cast = self.cast();
        let (elsewhere, glyph, name) = match (nori_core::destination::destination(remote, cast.as_ref().map(Into::into)), self.there(), cast) {
            (Destination::Mirroring { .. }, Some(e), _) => (true, words::device_glyph(e.mirror.kind), e.mirror.name.clone()),
            (Destination::Cast { .. }, _, Some(c)) => (true, if c.look == nori_plugins::CastLook::Headphones { 1 } else { 3 }, c.device),
            // Headphones a plugin controls by their own name, with their battery.
            _ if self.output_device().is_some() => {
                let d = self.output_device().expect("just found");
                (false, 2, d.level.map_or_else(|| d.name.clone(), |l| words::with_level(&d.name, l)))
            }
            _ if self.output.is_empty() => (false, 0, words::this_computer().to_string()),
            _ => {
                let look = output_look(self.output.clone());
                let glyph = match look.glyph {
                    OutputGlyph::Phone => 0,
                    OutputGlyph::Headphones => 1,
                    OutputGlyph::Bluetooth => 2,
                    OutputGlyph::Cast => 3,
                };
                (false, glyph, words::output_name(look.port, look.name))
            }
        };
        let set = |o: crate::Output| {
            o.set_elsewhere(elsewhere);
            o.set_glyph(glyph);
            o.set_name(name.as_str().into());
        };
        set(self.ui().global::<crate::Output>());
        if let Some(p) = &self.player {
            set(p.global::<crate::Output>());
        }
        self.noise_shown();
    }

    /// The noise button in both players. Gone, it keeps its last mode to fade out with.
    fn noise_shown(&self) {
        use nori_plugins::Noise;
        let ui = self.ui();
        let d = self.noise_headphones();
        ui.set_noise_on(d.is_some());
        if let Some(d) = d {
            ui.set_noise_mode(match d.noise {
                None | Some(Noise::Off) => 0,
                Some(Noise::Canceling) => 1,
                Some(Noise::Transparency) => 2,
                Some(Noise::Adaptive) => 3,
            });
            ui.set_noise_label(d.noise.map_or("", words::noise).into());
        }
        if let Some(p) = &self.player {
            p.set_noise_on(ui.get_noise_on());
            p.set_noise_mode(ui.get_noise_mode());
            p.set_noise_label(ui.get_noise_label());
        }
    }

    /// Moves the music to device `id`, or here ("").
    fn pick_device(&self, id: String) {
        if id == words::CAST_ROW {
            return;
        }
        let host = &self.root.plugins().host;
        if let Some(target) = host.cast_targets().into_iter().find(|t| words::target_id(t) == id) {
            return host.cast_to(target);
        }
        if let Some(r) = self.session.as_ref().and_then(|s| s.remote()) {
            if let Some(output) = r.outputs().into_iter().find(|o| words::reached_id(o) == id) {
                if self.cast().is_some() {
                    host.cast_button(nori_plugins::CastButton::Stop);
                }
                return r.cast_on(output);
            }
        }
        // The music goes to one place: wherever it goes now, a cast's device stops.
        if self.cast().is_some() {
            self.root.plugins().host.cast_button(nori_plugins::CastButton::Stop);
        }
        if let Some(r) = self.session.as_ref().and_then(|s| s.remote()) {
            r.pick((!id.is_empty()).then_some(id));
        }
    }

    #[cfg(target_os = "macos")]
    fn widget_open(&mut self, route: crate::macos_widgets::WidgetRoute) {
        use crate::macos_widgets::WidgetRoute;
        self.compositor.remote().show(None);
        let ui = self.ui();
        // Page navigation records the player before closing it.
        if matches!(route, WidgetRoute::Player | WidgetRoute::Queue | WidgetRoute::Devices) {
            ui.set_full_player(matches!(route, WidgetRoute::Player));
        }
        match route {
            WidgetRoute::Player => {}
            WidgetRoute::Queue => ui.set_inspector(Panel::Queue),
            WidgetRoute::Devices => ui.set_inspector(Panel::Devices),
            WidgetRoute::Stats => self.go(View::Stats),
            WidgetRoute::History => self.go(View::History),
            WidgetRoute::Library => self.go(View::Home),
            WidgetRoute::Settings => self.go(View::Settings),
            WidgetRoute::Album { id, source } => self.open_page(PageAsk::Album(id, source)),
        }
    }

    /// Reads whose playback the player shows: this computer's, the device playing while it is another
    /// one, or the jam. Moving to another device or back, the player starts over from what it then shows.
    fn playback_read(&mut self) {
        let Some(s) = &self.session else { return };
        let playback = s.playback();
        let ui = self.ui();
        let there = match &playback {
            Playback::There(e) => Some(e.mirror.name.clone()),
            _ => None,
        };
        ui.set_playing_on(there.as_deref().map_or_else(String::new, words::playing_on).into());
        let moved = there.is_some() != self.there().is_some();
        let here = matches!(playback, Playback::Here);
        let was_here = matches!(self.playback, Playback::Here);
        self.playback = playback;
        self.output_shown();
        if here != was_here {
            self.queue_settings_shown();
        }
        if moved {
            self.queue = None;
            ui.set_buffering(false);
            if self.there().is_none() {
                ui.set_volume(s.volume());
            }
            let song = s.now().song;
            self.song_shown(song);
        }
        if moved {
            self.on_session(|s| s.mpris_changed());
        }
    }

    /// The gear menu's profiles in their saved order, the one in use checked where it stands, its mark
    /// on the top pill, and whether covers show their source's mark.
    fn profiles_shown(&mut self) {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let list = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() };
        self.ui().global::<crate::SourceMarks>().set_shown(nori_core::settings::source_marks_shown(list));
        let wanted = prefs.servers.iter().filter_map(|s| self.plugged.picture_of(s)).collect();
        self.want_pictures(wanted);
        let ui = self.ui();
        let profiles = crate::settings::profile_items(&self.plugged, &prefs, self.kinds());
        // A group's member in use is listed in its group: its mark shows on the pill all the same.
        if let (Some(t), Some(on)) = (&self.top, prefs.active_server()) {
            t.set_profile_mark(crate::settings::profile_mark(&self.plugged, on, &words::profile_label(on, self.kinds())));
        }
        ui.set_offline_offered(self.session.is_some() && !self.guest());
        ui.set_profiles(ModelRc::new(VecModel::from(profiles)));
        ui.set_profiles_editable(self.facts.rules.settings.contains(&nori_core::settings_pages::SettingsPart::ServerOptions));
    }

    /// nori's caption buttons, or the system's title bar where the setting asks for it.
    fn title_bar(&self) {
        let system = self.root.app.settings.effective().is_some_and(|p| p.system_title_bar);
        let own = self.caption.is_some() && !system;
        self.ui().set_caption_buttons(own);
        if self.compositor.set_own_title_bar(own) {
            self.place_player();
        }
    }

    /// AutoMix and autofill over the queue, as Settings has them; none while another device plays it.
    fn queue_settings_shown(&self) {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        self.ui().set_queue_settings(crate::settings::queue_settings(prefs, !matches!(self.playback, Playback::Here)));
    }

    /// Redraws the settings or equalizer page from the current settings.
    fn settings_shown(&mut self) {
        self.repaint();
        self.title_bar();
        let ui = self.ui();
        let prefs = self.root.app.settings.current().unwrap_or_default();
        ui.set_offline_label(crate::i18n_gen::tr("Offline mode").into());
        ui.set_offline_status(crate::i18n_gen::tr("Offline mode: downloads only").into());
        ui.set_offline_off(crate::i18n_gen::tr("Turn off").into());
        if ui.get_offline_mode() != prefs.offline_mode {
            ui.set_offline_mode(prefs.offline_mode);
            ui.set_offer_shown(false);
            self.mixes.clear();
            self.show_picks();
            self.set_home_filters(Vec::new());
            self.home_rows.clear();
            if ui.get_view() == View::Home {
                if let Some(req) = self.home_req() {
                    self.load(req);
                }
                self.look_for_offer();
            }
        }
        self.queue_settings_shown();
        self.devices_shown();
        self.profiles_shown();
        let today = crate::look::Today::now();
        let view = ui.get_view();
        if view == View::Settings {
            let tabs = crate::settings::tabs(&self.facts.rules.settings);
            ui.set_settings_tabs(ModelRc::new(VecModel::from(tabs.iter().map(|t| SharedString::from(crate::settings::tab_name(*t))).collect::<Vec<_>>())));
            let tab = ui.get_settings_tab();
            let plugins = tabs.get(tab.max(0) as usize) == Some(&crate::settings::Tab::Plugins);
            ui.set_plugins_tab(plugins);
            ui.set_plugin_top(crate::settings::plugin_top(&self.plugged, prefs.plugins_off));
            self.settings_results(&prefs, &ui.get_settings_query(), today);
        }
        if view == View::Equalizer {
            crate::eq::fill(&ui, &prefs);
            self.eq_extras();
        }
        if view == View::HomeRows {
            ui.set_sub_rows(crate::settings::home_rows(&prefs, &self.facts, self.kinds(), &self.plugged, today));
        }
        self.setup_rows_shown(&prefs, today);
    }

    fn settings_results(&self, prefs: &nori_core::settings::StoredPrefs, query: &str, today: crate::look::Today) {
        let ui = self.ui();
        ui.set_settings(if !query.trim().is_empty() {
            crate::settings::matching_groups(prefs, &self.facts, self.kinds(), &self.plugged, query, today)
        } else if ui.get_plugins_tab() {
            crate::settings::plugin_rows(&self.plugged, prefs, &self.facts, today)
        } else {
            crate::settings::rows(prefs, &self.facts, self.kinds(), &self.plugged, ui.get_settings_tab(), today)
        });
    }

    fn setting(&mut self, name: &str, value: &str) {
        // The first screen has no session, and its plugins' switch still works.
        let changed = match &self.session {
            Some(s) => s.setting(name, value),
            None => self.root.app.settings.edit_by_name(name, value),
        };
        if changed.is_none() {
            self.say(&format!("{name}: not a setting"), true);
        }
        #[cfg(unix)]
        if name == "localApi" {
            if let Some(session) = &mut self.session {
                session.local_api_changed(&self.root);
                self.devices_watched();
            }
        }
        if matches!(name, "language" | "trayIcon" | "pluginsOff") {
            self.window_settings();
        }
        self.settings_shown();
        self.jam_shown();
    }

    /// How restoring a backup goes: under the welcome's Restore while it shows, else in a note.
    fn welcome_restore(&self, line: &str, failed: bool, busy: bool) {
        let ui = self.ui();
        ui.set_welcome_restore_busy(busy);
        if ui.get_view() == View::Login && ui.get_welcome() {
            ui.set_welcome_restore_line(line.into());
            ui.set_welcome_restore_failed(failed);
        } else if !busy {
            self.say(line, failed);
        }
    }

    /// The first run's question shown, over the app; gone once the run is over.
    fn setup_shown(&mut self) {
        let ui = self.ui();
        ui.set_setup_open(self.setup.is_some());
        if let Some(s) = &self.setup {
            s.show(&ui);
        }
        let prefs = self.root.app.settings.current().unwrap_or_default();
        self.setup_rows_shown(&prefs, crate::look::Today::now());
        self.place_player();
    }

    /// The first run's page of Settings' own rows, as Settings has them, while it shows: the online lookups,
    /// or the last page's season and appearance.
    fn setup_rows_shown(&self, prefs: &nori_core::settings::StoredPrefs, today: crate::look::Today) {
        use nori_core::setup::SetupStep;
        let rows = match self.setup.as_ref().map(|s| s.step()) {
            Some(SetupStep::Look) => crate::settings::setup_look_rows(prefs, &self.facts, self.kinds(), &self.plugged, today),
            Some(SetupStep::Online) => crate::settings::setup_online_rows(prefs, &self.facts, self.kinds(), &self.plugged, today),
            _ => ModelRc::default(),
        };
        self.ui().set_setup_rows(rows);
    }

    /// Takes `event` on the first run's welcome and does what it asks: installs the plugins picked, or, once a
    /// profile is in, starts the questions. One source picked shows its own form.
    fn welcome_on(&mut self, event: WelcomeEvent) {
        let moves = matches!(event, WelcomeEvent::Continue | WelcomeEvent::Installed { .. } | WelcomeEvent::InstallRefused { .. });
        match self.welcome.on(event) {
            WelcomeDo::Nothing => {}
            WelcomeDo::Install { plugins } => self.install_picked(plugins),
            WelcomeDo::Questions => {
                self.welcome = WelcomeFlow::default();
                self.setup = Some(crate::setup::Setup::new(nori_core::setup::setup_steps(false)));
                let tx = self.tx.clone();
                nori_host::spawn("nori-setup-covers", move || tx.send(Msg::SetupCovers(crate::setup::decode_covers())));
                self.setup_shown();
            }
        }
        if let Some(kind) = self.welcome.one().filter(|_| moves) {
            self.choose_provider();
            self.provider_chosen(kind);
        }
        self.welcome_shown();
    }

    /// Installs and turns on the plugins picked on the welcome, without their sheets: picking them was the ask.
    fn install_picked(&self, plugins: Vec<String>) {
        let (host, tx) = (self.plugin_host().clone(), self.tx.clone());
        let offers = self.plugged.offers().to_vec();
        let installed: Vec<String> = self.plugged.cards.iter().map(|c| c.id.clone()).collect();
        nori_host::spawn("nori-welcome-install", move || {
            for plugin in plugins {
                let version = offers.iter().find(|o| o.id == plugin).and_then(|o| o.versions.first().cloned());
                // Installed without its sheet: the pipes it names wait until its page allows them.
                let on = installed.contains(&plugin) || version.is_some_and(|v| nori_core::transport::block_on(host.install_version(v)).is_ok());
                if on {
                    host.turn(plugin.clone(), true);
                }
                tx.send(Msg::WelcomeInstalled { plugin, on });
            }
        });
    }

    /// Row `i` of the welcome's page shown: a source picked or dropped, or a picked one's sign-in opened.
    fn welcome_picked(&mut self, i: usize) {
        match self.welcome.page {
            WelcomePage::Picking => {
                let Some(source) = self.welcome_sources.get(i).cloned() else { return };
                self.welcome_on(WelcomeEvent::Toggled { source });
            }
            WelcomePage::SigningIn => {
                let Some(WelcomeSource::Kind { kind }) = self.welcome.picked.get(i).cloned() else { return };
                if !self.welcome.added.contains(&kind) {
                    self.choose_provider();
                    self.provider_chosen(kind);
                }
            }
            WelcomePage::Installing { .. } | WelcomePage::Done => {}
        }
    }

    /// Back from a kind's form: to the welcome's sign-ins it was opened from (the sources, for the one picked),
    /// else to the kinds to choose from.
    fn form_back(&mut self) {
        if self.welcome.page != WelcomePage::SigningIn {
            return self.choose_provider();
        }
        if self.welcome.one().is_some() {
            self.welcome_on(WelcomeEvent::Back);
            return self.choose_provider();
        }
        match self.session {
            Some(_) => self.go(View::Home),
            None => self.choose_provider(),
        }
        self.welcome_shown();
    }

    /// The welcome's pages as its flow stands: the sources and which are picked or installing, then the sign-ins.
    fn welcome_shown(&mut self) {
        let ui = self.ui();
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let w = &self.welcome;
        let installing = match &w.page {
            WelcomePage::Installing { left } => left.clone(),
            _ => Vec::new(),
        };
        self.welcome_sources = crate::settings::welcome_sources(&self.plugged, self.kinds());
        let row = |s: &WelcomeSource, mark| crate::settings::source_row(&self.plugged, self.kinds(), s, mark);
        let sources: Vec<crate::SourceRow> = self
            .welcome_sources
            .iter()
            .map(|s| match s {
                WelcomeSource::Offered { plugin } if installing.contains(plugin) => row(s, SourceMark::Installing),
                _ => row(s, SourceMark::Pick(w.picked.contains(s))),
            })
            .collect();
        let sign_ins: Vec<crate::SourceRow> = w
            .picked
            .iter()
            .map(|s| match s {
                WelcomeSource::Kind { kind } if w.added.contains(kind) => row(s, SourceMark::Added),
                _ => row(s, SourceMark::Connect),
            })
            .collect();
        let refused: Vec<String> = w.refused.iter().map(|id| nori_plugins::plugin_display_name(id.clone(), self.plugged.cards.clone(), self.plugged.offers().to_vec())).collect();
        ui.set_welcome(crate::settings::first_run(&prefs));
        ui.set_welcome_sources(ModelRc::new(VecModel::from(sources)));
        ui.set_welcome_installing(!installing.is_empty());
        ui.set_welcome_can_continue(w.page == WelcomePage::Picking && !w.picked.is_empty());
        ui.set_welcome_refused(if refused.is_empty() { SharedString::default() } else { words::welcome_refused(&refused).into() });
        ui.set_welcome_signing(w.page == WelcomePage::SigningIn && w.one().is_none());
        ui.set_welcome_sign_ins(ModelRc::new(VecModel::from(sign_ins)));
        ui.set_welcome_signed(!w.added.is_empty());
        ui.set_welcome_can_back(w.added.is_empty());
        self.place_player();
    }

    /// Answer `i` picked for the question shown: its settings changed at once, as any setting is.
    fn setup_answer(&mut self, i: usize) {
        let Some(answer) = self.setup.as_mut().and_then(|s| s.answer(i)) else { return };
        for pick in nori_core::setup::setup_settings(answer) {
            self.setting(&pick.name, &pick.value);
        }
        self.setup_shown();
    }

    /// The next page; past the last, the run is over.
    fn setup_next(&mut self) {
        if !self.setup.as_mut().is_some_and(|s| s.next()) {
            self.setup = None;
        }
        self.setup_shown();
    }

    /// The `Jam` global from the jam this computer hosts; nothing is asked of a remote while jams are off.
    fn jam_shown(&mut self) {
        let ui = self.ui();
        let g = ui.global::<crate::Jam>();
        let guest = self.guest();
        let jams = guest || self.root.app.settings.in_effect(|p| p.remote_control);
        let remote = self.session.as_ref().and_then(|s| s.remote()).filter(|_| jams);
        let unsupported = remote.as_ref().is_some_and(|r| r.jam_start() == nori_core::remote::JamStart::Unsupported);
        let view = remote.as_ref().and_then(|r| r.jam_view());
        let pairing = remote.as_ref().and_then(|r| r.pairing_link()).unwrap_or_default();
        if ui.get_pairing_link() != pairing.as_str() {
            ui.set_pairing_qr(if pairing.is_empty() { Image::default() } else { crate::jam::qr(&pairing) });
            ui.set_pairing_link(pairing.as_str().into());
        }
        if pairing.is_empty() {
            ui.set_pairing_open(false);
        }
        let paired: Vec<_> = remote.as_ref().filter(|_| !pairing.is_empty()).map(|r| r.paired().iter().map(words::paired_row).collect()).unwrap_or_default();
        show_in(ui.get_paired(), paired, |m| ui.set_paired(m));
        g.set_on(remote.is_some() && !unsupported && !guest);
        g.set_guest(guest);
        g.set_note(if unsupported { words::jam_unsupported().into() } else { "".into() });
        g.set_hosting(view.as_ref().is_some_and(|v| v.hosting));
        g.set_along(view.as_ref().is_some_and(|v| v.along));
        g.set_remote_songs_offered(view.as_ref().is_some_and(|v| v.remote_songs_offered));
        g.set_remote_songs(view.as_ref().is_some_and(|v| v.remote_songs));
        g.set_auto_accept(view.as_ref().is_some_and(|v| v.auto_accept));
        let listening = view.as_ref().filter(|_| guest).map_or(nori_core::remote::Listening::Watching, |v| v.listening);
        g.set_here(listening != nori_core::remote::Listening::Watching);
        g.set_along_note(words::jam_along(listening).into());
        self.jam_controls = remote.as_ref().filter(|_| guest).and_then(|r| r.jam_controls());
        g.set_can_play(self.offers(|c| c.play_pause));
        g.set_can_skip(self.offers(|c| c.skip));
        g.set_can_seek(self.offers(|c| c.seek));
        let link = view.as_ref().and_then(|v| v.link.clone()).unwrap_or_default();
        if link != self.jam_link {
            g.set_qr(if link.is_empty() { Image::default() } else { crate::jam::qr(&link) });
            g.set_link(link.as_str().into());
            let home = nori_core::remote::parse_invite(&link).and_then(|(servers, _)| servers.into_iter().next()).filter(|s| nori_core::remote::is_home_only(s));
            g.set_reach(home.map_or_else(String::new, |s| words::jam_home_only(&s)).into());
            self.jam_link = link;
        }
        let shown = view.as_ref().map(crate::jam::shown);
        g.set_host(shown.as_ref().map_or_else(String::new, |s| s.host.clone()).into());
        let asked = shown.as_ref().map(|s| s.asked.clone()).unwrap_or_default();
        if asked != self.asked {
            self.asked = asked;
            self.mark_playing();
        }
        let strip = shown.as_ref().map_or_else(String::new, |s| s.strip.clone());
        // Paused here while the jam plays on: play joins it again.
        let strip = if self.jam_controls.is_some_and(|c| c.paused_here) { words::jam_paused_here().to_string() } else { strip };
        g.set_strip(strip.into());
        g.set_listening(shown.as_ref().map_or_else(String::new, |s| s.listening.clone()).into());
        let (people, asks) = shown.map_or_else(Default::default, |s| (s.people, s.asks));
        g.set_people(ModelRc::new(VecModel::from(people)));
        g.set_asks(ModelRc::new(VecModel::from(asks)));
        let hosting = view.as_ref().is_some_and(|v| v.hosting);
        if self.jam_hosting != hosting {
            // The queue's "added by" chips come and go with the jam.
            self.jam_hosting = hosting;
            self.queue = None;
            self.follow();
        }
        self.mirror();
    }

    /// A jam op of the host's own: accepting or refusing a request, a role, sending someone out.
    fn jam_act(&self, op: nori_core::remote::wire::Op) {
        if let Some(r) = self.session.as_ref().and_then(|s| s.remote()) {
            r.jam_act(op);
        }
    }

    fn jam_copy_link(&self) {
        self.copy(self.jam_link.clone(), words::link_copied());
    }

    fn copy(&self, text: String, said: &str) {
        match self.compositor.copy(text) {
            Ok(()) => self.say(said, false),
            Err(e) => self.say(&e.to_string(), true),
        }
    }

    /// Tells the session when the sound page in sight changes as `view` shows; the new one first, so
    /// the buffer holds from one to the next.
    fn follow_sound_page(&mut self, view: View) {
        let now = self.sound_page_of(view);
        if now == self.sound_page {
            return;
        }
        let was = std::mem::replace(&mut self.sound_page, now);
        self.on_session(|s| {
            if let Some(page) = now {
                s.sound_page(page, true);
            }
            if let Some(page) = was {
                s.sound_page(page, false);
            }
        });
    }

    /// The equalizer page (with its AutoEQ search), Settings on its Sound tab, or the plugins' tab.
    fn sound_page_of(&self, view: View) -> Option<nori_core::tuning::SoundPage> {
        use nori_core::tuning::SoundPage;
        match view {
            View::Equalizer => Some(SoundPage::Equalizer),
            View::Settings => {
                match crate::settings::tabs(&self.facts.rules.settings).get(self.ui().get_settings_tab().max(0) as usize) {
                    Some(crate::settings::Tab::Plugins) => Some(SoundPage::Plugin),
                    Some(crate::settings::Tab::Page(page)) => SoundPage::of_settings(*page),
                    Some(crate::settings::Tab::Support) | None => None,
                }
            }
            _ => None,
        }
    }

    /// Edits a level in place; redraws the page when the slider is released.
    fn slid(&mut self, name: &str, v: f32, last: bool) {
        let Some(level) = crate::settings::level_of(name) else { return };
        if let Some((effect, _)) = self.root.app.settings.edit_level(level, v) {
            self.on_session(|s| s.applied(effect));
        }
        if last {
            self.settings_shown();
        }
    }

    /// Sets band `i` as the curve or its editor left it; the curve updates at once, the page on release.
    /// `pos` is its place across the curve (a graphic band keeps its own).
    fn eq_band(&mut self, i: u32, point: nori_core::settings_store::BandPoint, last: bool) {
        let settings = self.root.app.settings.clone();
        if let Some(effect) = settings.edit_point(i, point) {
            self.on_session(|s| s.applied(effect));
        }
        if last {
            self.settings_shown();
        } else if let Some(p) = settings.current() {
            crate::eq::curve_only(&self.ui(), &p);
        }
    }

    /// What was typed for `field` of band `i` (`settings::band_typed`); the page shows the band as kept, or
    /// as it was when the words read as nothing.
    fn eq_typed(&mut self, i: u32, field: nori_core::settings::BandField, text: &str) {
        if let Some(effect) = self.root.app.settings.edit_typed(i, field, text) {
            self.on_session(|s| s.applied(effect));
        }
        self.settings_shown();
    }

    /// Adds a parametric band where the curve was clicked.
    fn eq_add(&mut self, pos: f32, gain_db: f32) {
        let freq = nori_core::dsp::band_freq_at(pos);
        self.sound_tool(nori_core::settings_store::SoundTool::AddBand { freq, gain_db });
    }

    fn eq_tool(&mut self, name: &str, i: usize) {
        use nori_core::settings_store::SoundTool;
        let tool = match name {
            "preset" => nori_core::dsp::eq_presets().get(i).cloned().map(|preset| SoundTool::Preset { preset }),
            "auto-preamp" => Some(SoundTool::AutoPreamp { automatic: true }),
            "manual-preamp" => Some(SoundTool::AutoPreamp { automatic: false }),
            "remove-band" => Some(SoundTool::RemoveBand { index: i as u32 }),
            "reset" => Some(SoundTool::ResetBands),
            _ => None,
        };
        if let Some(tool) = tool {
            self.sound_tool(tool);
        }
    }

    fn sound_tool(&mut self, tool: nori_core::settings_store::SoundTool) {
        match self.root.app.settings.sound_tool(tool) {
            Ok(Some(change)) => {
                self.on_session(|s| s.applied(change.effect));
            }
            Ok(None) => {}
            Err(e) => self.say(words::sound_error(&e), true),
        }
        self.settings_shown();
    }

    /// The equalizer page's headphones (the AutoEQ list, searched) and saved profiles.
    /// The Support page as the settings and its choice have it.
    fn support_shown(&mut self) {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let ui = self.ui();
        self.support.fill(&ui, &prefs, crate::look::Today::now());
    }

    /// Asks the support service what this app has paid, off this thread; the settings keep the answer. Not
    /// reached, the book stays as it was.
    fn support_refresh(&self) {
        let Some(s) = &self.session else { return };
        let (client, tx) = (s.account().client().clone(), self.tx.clone());
        nori_host::spawn("nori-support-refresh", move || {
            if nori_core::transport::block_on(client.support_refresh()).is_ok() {
                tx.send(Msg::SupportRefreshed);
            }
        });
    }

    /// Starts paying what is chosen on Stripe's checkout page and opens it in the browser, off this thread.
    fn support_give(&self) {
        let Some(s) = &self.session else { return };
        let (client, tx, choice) = (s.account().client().clone(), self.tx.clone(), self.support.choice.clone());
        let southern = crate::look::Today::now().southern;
        nori_host::spawn("nori-support-give", move || {
            let given = nori_host::support::checkout(&client, &choice, southern);
            if let Ok(Some(url)) = &given {
                nori_host::desktop::open_in_browser(url);
            }
            tx.send(Msg::SupportGiven(given.map_err(|e| words::support_failed(&e))));
        });
    }

    /// Opens Stripe's page for the monthly payment's card and receipts, off this thread.
    fn support_card(&self) {
        let Some(s) = &self.session else { return };
        let (client, tx) = (s.account().client().clone(), self.tx.clone());
        nori_host::spawn("nori-support-card", move || match nori_core::transport::block_on(client.support_manage()) {
            Ok(url) => nori_host::desktop::open_in_browser(&url),
            Err(e) => tx.send(Msg::Note { text: words::support_failed(&e), error: true }),
        });
    }

    /// Stops the monthly payment (`stop`) or keeps one set to stop going, off this thread.
    fn support_monthly(&mut self, stop: bool) {
        let Some(client) = self.session.as_ref().map(|s| s.account().client().clone()) else { return };
        if self.support.asking {
            return;
        }
        self.support.asking = true;
        self.support_shown();
        let tx = self.tx.clone();
        nori_host::spawn("nori-support-monthly", move || {
            let done = if stop {
                nori_core::transport::block_on(client.support_stop()).map(|s| Some(s.months))
            } else {
                nori_core::transport::block_on(client.support_keep()).map(|_| None)
            };
            tx.send(Msg::SupportMonthly(done.map_err(|e| words::support_failed(&e))));
        });
    }

    fn eq_extras(&mut self) {
        let Some(s) = &self.session else { return };
        let ui = self.ui();
        let count = s.core.autoeq_count().unwrap_or(0);
        ui.set_eq_autoeq_count(count as i32);
        ui.set_eq_autoeq_search_words(words::autoeq_search(count).into());
        self.profiles = s.core.profiles().unwrap_or_default();
        let lines = self.profiles.iter().map(|p| crate::EqLine { title: p.name.as_str().into(), detail: words::profile_use(&p.outputs).into() }).collect::<Vec<_>>();
        ui.set_eq_profiles(ModelRc::new(VecModel::from(lines)));
        // Nothing searched: the curves that may be the headphones playing now, best first.
        if self.autoeq_query.trim().is_empty() {
            self.autoeq_hits = s.core.autoeq_for_output(self.output.clone(), 3);
            ui.set_eq_autoeq_for(words::autoeq_for(&self.output).into());
            self.show_autoeq_hits();
        }
    }

    fn show_autoeq_hits(&self) {
        let lines = self.autoeq_hits.iter().map(|e| crate::EqLine { title: e.name.as_str().into(), detail: words::autoeq_caption(e).into() }).collect::<Vec<_>>();
        self.ui().set_eq_autoeq_hits(ModelRc::new(VecModel::from(lines)));
    }

    /// Searches the AutoEQ list for `query` (the core's own limits and too-short rule).
    fn autoeq_search(&mut self, query: &str) {
        let Some(s) = &self.session else { return };
        self.autoeq_query = query.to_string();
        if query.trim().is_empty() {
            return self.eq_extras();
        }
        self.autoeq_hits = s.core.autoeq_browse(query.to_string()).hits;
        self.show_autoeq_hits();
    }

    /// Fetches hit `i`'s curve; it becomes the equalizer when it comes ([`Msg::AutoEqCurve`]).
    fn autoeq_pick(&mut self, i: usize) {
        let (Some(s), Some(entry)) = (&self.session, self.autoeq_hits.get(i).cloned()) else { return };
        let ui = self.ui();
        ui.set_eq_autoeq_busy(true);
        ui.set_eq_autoeq_note("".into());
        let (client, tx) = (s.client.clone(), self.tx.clone());
        nori_host::spawn("nori-autoeq", move || {
            let name = entry.name.clone();
            let curve = nori_core::transport::block_on(client.autoeq_curve(entry)).map_err(|e| words::net_error(&e));
            tx.send(Msg::AutoEqCurve(name, curve));
        });
    }

    /// Fetches the AutoEQ list (asked for: on any network).
    fn autoeq_download(&mut self) {
        let Some(s) = &self.session else { return };
        self.ui().set_eq_autoeq_busy(true);
        let (client, tx) = (s.client.clone(), self.tx.clone());
        nori_host::spawn("nori-autoeq", move || {
            let done = nori_core::transport::block_on(client.autoeq_update(true, false)).map(|_| ()).map_err(|e| words::net_error(&e));
            tx.send(Msg::AutoEqList(done));
        });
    }

    /// Makes saved profile `i`'s sound the one in use.
    fn profile_apply(&mut self, i: usize) {
        let Some(sound) = self.profiles.get(i).and_then(|p| nori_core::settings::sound_from_json(p.json.clone())) else { return };
        let store = &self.root.app.settings;
        let Some(prefs) = store.current() else { return };
        let effect = store.put(prefs.with_sound(sound));
        self.on_session(|s| s.applied(effect));
        self.settings_shown();
    }

    fn profile_save(&mut self, name: &str) {
        let name = name.trim();
        let (Some(s), Some(prefs)) = (&self.session, self.root.app.settings.current()) else { return };
        if name.is_empty() {
            return;
        }
        if let Err(e) = s.core.profile_save_sound(name.to_string(), prefs.sound()) {
            self.say(words::sound_error(&e), true);
        }
        self.settings_shown();
    }

    fn profile_delete(&mut self, i: usize) {
        let (Some(s), Some(p)) = (&self.session, self.profiles.get(i)) else { return };
        let _ = s.core.profile_delete(p.name.clone());
        self.settings_shown();
    }

    /// Row `id` of a ranked list (`kind`: a lyrics service, a profile, a Home row) dragged `by` rows (down +); a
    /// profile goes where the core lets it go there, in a folder or the list (`profile_slot`).
    fn row_placed(&mut self, kind: i32, id: &str, by: i32) {
        let Some(p) = self.root.app.settings.current() else { return };
        if kind == crate::settings::SERVER {
            let Some(slot) = nori_core::providers::profile_moved_by(&p.servers, &self.facts.folded, id, by) else { return };
            return self.profile_moving(id, slot);
        }
        if kind == crate::settings::HOME_ROW {
            return self.setting("homeMove", &format!("{id}:{by}"));
        }
        let s = nori_core::settings_model::state(&p, nori_core::settings_model::Output::default());
        let order: Vec<String> = s.lyrics_sources.into_iter().map(|x| x.id).collect();
        let Some(at) = order.iter().position(|x| x == id) else { return };
        let to = (at as i32 + by).clamp(0, order.len() as i32 - 1) as usize;
        if to != at {
            self.setting("lyricsPlace", &format!("{id}:{to}"));
        }
    }

    /// The icon picker of profile `id`'s circle.
    fn icon_picker(&self, id: &str) -> crate::IconPicker {
        let prefs = self.root.app.settings.current().unwrap_or_default();
        let Some(p) = prefs.servers.iter().find(|s| s.id == id) else { return crate::IconPicker::default() };
        crate::settings::icon_picker(&self.plugged, p, &words::profile_label(p, self.kinds()), &words::provider_of(self.kinds(), &p.kind).name)
    }

    /// Profile `id`'s circle shows the icon at `at` among those offered.
    fn profile_icon_picked(&mut self, id: &str, at: usize) {
        let Some(p) = self.root.app.settings.prefs(|p| p.servers.iter().find(|s| s.id == id).cloned()) else { return };
        let Some(&icon) = crate::settings::picker_icons(&p).get(at) else { return };
        self.profile_icon_set(id, icon);
    }

    /// Profile `id`'s circle shows `icon`; any but its picture lets the picture go.
    fn profile_icon_set(&mut self, id: &str, icon: ProfileIcon) {
        nori_host::profile_icon_set(&self.root.app.settings, id, icon);
        self.profile_looks_shown();
    }

    /// The profiles' circles drawn again where they show: the list and the menu.
    fn profile_looks_shown(&mut self) {
        self.settings_shown();
        // The Edit page's circle, while it shows.
        let prefs = self.root.app.settings.current().unwrap_or_default();
        if let Some(profile) = self.editing.as_ref().and_then(|id| prefs.servers.iter().find(|s| &s.id == id)) {
            let mark = crate::settings::profile_mark(&self.plugged, profile, &words::profile_label(profile, self.kinds()));
            self.ui().set_login_mark(mark);
        }
    }

    fn choose_cover(&self) {
        let ui = self.ui();
        if ui.get_picking_cover() {
            return;
        }
        ui.set_picking_cover(true);
        let (tx, serial) = (self.tx.clone(), self.playlist_editor);
        nori_host::spawn("nori-playlist-picture", move || {
            let Some(file) = pick_picture() else { return tx.send(Msg::PlaylistPicture(serial, None)) };
            let picked = nori_covers::picture::picked_file(file.path()).and_then(nori_covers::picture::playlist_picture).and_then(|png| {
                let pixels = nori_covers::Decoder::new().decode(&png, 144, 144, nori_covers::Alpha::Straight).map_err(|_| nori_covers::PictureError::Unreadable)?;
                Ok(session::PlaylistPicture { png, pixels })
            });
            tx.send(Msg::PlaylistPicture(serial, Some(picked)));
        });
    }

    /// Profile `id`'s circle takes a picture from a file the user picks, made square and kept away from
    /// the window's thread ([`Msg::PicturePicked`]).
    fn choose_picture(&mut self, id: String) {
        let data = self.root.data().to_path_buf();
        let tx = self.tx.clone();
        nori_host::spawn("nori-picture", move || {
            let Some(file) = pick_picture() else { return };
            tx.send(Msg::PicturePicked { picked: nori_covers::profile_picture_file_kept(&data, &id, file.path()), id });
        });
    }

    /// The picture picked for profile `id`'s circle, kept: it shows now; else the note says why not.
    fn picture_picked(&mut self, id: &str, picked: Result<String, nori_covers::PictureError>) {
        match picked {
            Ok(name) => {
                nori_host::profile_picture_shown(&self.root.app.settings, id, name);
                self.profile_looks_shown();
            }
            Err(e) => self.say(words::picture_error(e), true),
        }
    }

    /// Whether saved profile `held`, dragged onto the row of `onto`, can be dropped there.
    fn profile_takes(&self, held: &str, onto: &str) -> bool {
        let servers = self.root.app.settings.prefs(|p| p.servers.clone());
        nori_core::providers::profile_drop(servers, held.to_string(), onto.to_string()).is_some()
    }

    /// Saved profile `id` dropped on the row of `onto`: it goes into that group, or makes a new one with
    /// that profile once named.
    fn profile_dropped(&mut self, id: &str, onto: &str) {
        let servers = self.root.app.settings.prefs(|p| p.servers.clone());
        match nori_core::providers::profile_drop(servers, id.to_string(), onto.to_string()) {
            Some(nori_core::providers::ProfileDrop::Into) => self.profile_moving(id, ProfilePlace::Group { group: onto.to_string(), before: None }),
            Some(nori_core::providers::ProfileDrop::NewGroup) => {
                self.grouping = Some((onto.to_string(), id.to_string()));
                self.ask_field(crate::words::new_group(), crate::settings::GROUPING_NAME, false);
            }
            None => {}
        }
    }

    /// Saved profile `id` moving to `to`; moving a group's last member out asks first to remove the group
    /// (each group, for a profile still in two).
    fn profile_moving(&mut self, id: &str, to: ProfilePlace) {
        let servers = self.root.app.settings.prefs(|p| p.servers.clone());
        let groups = nori_core::settings::profile_place_empties(servers, id.to_string(), to.clone());
        if groups.is_empty() {
            return self.profile_placed(id, to, Vec::new());
        }
        let named = groups.iter().map(|g| words::profile_label(g, self.kinds())).collect::<Vec<_>>().join(", ");
        let (title, note) = words::remove_profile(&named);
        self.emptying = Some((id.to_string(), to, groups.into_iter().map(|g| g.id).collect()));
        self.ask_sheet(&title, note, crate::settings::EMPTYING_GROUP, crate::words::remove(), None, false);
    }

    /// Saved profile `id` moved to `to`, emptying the groups `agreed`, which go, and the profile open as the
    /// move leaves it (`settings::in_use_after`).
    fn profile_placed(&mut self, id: &str, to: ProfilePlace, agreed: Vec<String>) {
        match nori_host::profile_placed(&self.root.app.settings, id, to, &agreed) {
            Ok(Some(after)) => {
                // The session open on a group that goes closes before its rows do.
                if after == InUseAfter::Went {
                    self.opening = None;
                    if let Some(s) = self.session.take() {
                        s.close_for(None);
                    }
                }
                self.root.groups_removed(&agreed);
                match after {
                    InUseAfter::Same => {}
                    InUseAfter::Joined => self.profile_saved(id),
                    InUseAfter::Reopens => self.reopen(),
                    InUseAfter::Went => match self.root.app.settings.current().and_then(|p| p.active_server().cloned()) {
                        Some(next) => self.open(next, None),
                        None => self.choose_provider(),
                    },
                }
            }
            Ok(None) => {}
            Err(e) => self.profiles_unsaved(e),
        }
        self.profiles_shown();
        self.settings_shown();
    }

    /// A change to the saved profiles that couldn't be written, so nothing changed: said.
    fn profiles_unsaved(&self, e: nori_core::CoreError) {
        nori_core::alog::info(&format!("moving a profile: {e}"));
        self.say(crate::i18n_gen::tr("Could not save the profiles."), true);
    }

    /// The groups emptied by their last member's move, agreed to on the ask sheet: the member moves and the
    /// groups go with it.
    fn group_emptied(&mut self) {
        let Some((id, to, groups)) = self.emptying.take() else { return };
        self.profile_placed(&id, to, groups);
    }

    /// The two profiles dropped on each other, a new group called `name`.
    fn profiles_grouped(&mut self, name: &str) {
        let Some((onto, id)) = self.grouping.take() else { return };
        if name.trim().is_empty() {
            return;
        }
        nori_host::profiles_grouped(&self.root.app.settings, &onto, &id, name);
        self.profile_looks_shown();
    }

    fn setting_action(&mut self, name: &str) {
        match Act::of(name) {
            Some(Act::Equalizer(panel)) => {
                self.ui().set_eq_panel(panel);
                self.go(View::Equalizer);
            }
            Some(Act::CopyReport) => {
                let source = self.session.as_ref().map(|s| s.account().client().core().source_report());
                self.copy(crate::settings::about_report(source), words::report_copied())
            }
            Some(Act::Licences) => self.go(View::Licences),
            Some(Act::HomeRows) => self.go(View::HomeRows),
            Some(Act::Licence(at)) => {
                let Some((name, owner, terms, text)) = crate::settings::licence(at) else { return };
                let ui = self.ui();
                ui.set_licence_name(name.into());
                ui.set_licence_owner(owner.into());
                ui.set_licence_terms(terms.into());
                ui.set_licence_text(text.into());
                ui.set_licence_open(true);
            }
            Some(Act::AddServer) => {
                self.edited();
                let ui = self.ui();
                for set in [AppWindow::set_login_name, AppWindow::set_login_user, AppWindow::set_login_password] {
                    set(&ui, "".into());
                }
                self.form = None;
                ui.set_login_url("https://".into());
                self.choose_provider();
            }
            Some(Act::Server(id)) => {
                let Some(p) = nori_host::profile_picked(&self.root.app.settings, &id) else { return };
                self.open(p, None);
            }
            Some(Act::Edit(id)) => self.edit_profile(id),
            Some(Act::Fold(id)) => {
                let folded = &mut self.facts.folded;
                match folded.iter().position(|f| *f == id) {
                    Some(at) => drop(folded.remove(at)),
                    None => folded.push(id),
                }
                self.settings_shown();
            }
            Some(Act::NewGroup) => self.ask_sheet(crate::words::new_group(), crate::words::new_group_how(), crate::settings::GROUP_NAME, crate::words::create_group(), Some(""), false),
            Some(Act::Move(id)) => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                let places = crate::settings::move_places(&self.plugged, &prefs, self.kinds(), &id);
                let ui = self.ui();
                ui.set_move_title(crate::i18n_gen::tr("Move to group").into());
                ui.set_move_places(ModelRc::new(VecModel::from(places)));
                ui.set_move_open(true);
                self.placing = Some(id);
            }
            Some(Act::Place(at)) => {
                let Some(id) = self.placing.take() else { return };
                let servers = self.root.app.settings.prefs(|p| p.servers.clone());
                if let Some(to) = nori_core::providers::profile_places(servers, id.clone()).into_iter().nth(at) {
                    self.profile_moving(&id, to);
                }
            }
            Some(Act::Remove(id)) => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                let Some(p) = prefs.servers.iter().find(|s| s.id == id) else { return };
                let (title, note) = words::remove_profile(&words::profile_label(p, self.kinds()));
                self.ask_sheet(&title, note, &format!("{}{id}", crate::settings::REMOVE_PROFILE), crate::words::remove(), None, false);
            }
            Some(Act::Rename(id)) => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                let Some(p) = prefs.servers.iter().find(|s| s.id == id) else { return };
                let ui = self.ui();
                ui.set_profile_rename_name(p.name.as_str().into());
                ui.set_profile_rename_blank(words::profile_label(&SavedServer { name: String::new(), ..p.clone() }, self.kinds()).into());
                ui.set_profile_renaming(id.as_str().into());
            }
            Some(Act::Backup { restore }) => self.ask_field(words::backup_path(restore), name, false),
            Some(Act::BackupPassword { .. }) => {}
            Some(Act::CheckUpdate) => {
                self.on_session(|s| s.update_check(true));
                self.say(crate::i18n_gen::tr("Checking…"), false);
            }
            Some(Act::Chore(c)) => {
                self.on_session(|s| s.action(c));
                self.on_session(|s| s.facts());
            }
            None => {}
        }
    }

    /// Shows `song` as the one playing, and asks for its lyrics.
    fn song_shown(&mut self, song: Option<Song>) {
        let ui = self.ui();
        let changed = self.heard != song.as_ref().map(nori_core::Keyed::key);
        self.heard = song.as_ref().map(nori_core::Keyed::key);
        self.song = song;
        if changed {
            self.ask_player_status();
            match self.song.clone() {
                Some(one) => self.ask_sleeve(one),
                None => {
                    self.sleeve = None;
                    self.moving = None;
                    ui.set_sleeved(false);
                }
            }
        }
        let song = self.song.clone().unwrap_or_default();
        ui.set_has_song(self.song.is_some());
        ui.set_now_title(words::title(&song.title).into());
        ui.set_now_artist(song.artist.as_str().into());
        ui.set_now_album(words::album(&song.album, song.album_id.as_deref()).into());
        ui.set_now_artist_id(song.artist_id.clone().unwrap_or_default().into());
        ui.set_now_album_id(song.album_id.clone().unwrap_or_default().into());
        ui.set_now_source(card_source(&song.source));
        ui.set_now_credits(credits(&song));
        ui.set_duration_ms((song.duration as i64 * 1000) as i32);
        ui.set_live(nori_core::is_radio(&song.id));
        let art = song.cover_art.clone().unwrap_or_default();
        ui.set_now_art(art.as_str().into());
        let c = self.art.borrow().colours.get(&art).cloned();
        self.now_colours(&art, c.as_deref());
        // Request the large cover for the backdrop colours even when no view shows it.
        if c.is_none() {
            let _ = cover_image(&self.art, &self.me, art.as_str().into(), 1);
        }
        self.mark_playing();
        if changed {
            let now = self.session.as_ref().map_or(LyricsNow::NoSong, |s| s.lyrics_heard(self.heard.clone()));
            self.lyrics_now(now);
        }
    }

    /// Fetches lyrics only while they are on screen: the song's as they come in sight, and the core warms
    /// the songs ahead meanwhile.
    fn lyrics_seen(&mut self) {
        let ui = self.ui();
        let viewed = !self.hidden && (ui.get_full_player() && ui.get_full_panel() == Panel::Lyrics || ui.get_inspector() == Panel::Lyrics);
        if viewed == self.lyrics_viewed {
            return;
        }
        self.lyrics_viewed = viewed;
        if let Some(s) = &self.session {
            s.lyrics_view(viewed);
        }
    }

    /// Back to the place shown before ([`History`]); a plugin's page on Settings goes back to the one before
    /// it, and with nothing before, Back leads up to what holds the view ([`up_from`]).
    fn back(&mut self) {
        let view = self.ui().get_view();
        if view == View::Settings && !self.plugged.stack.is_empty() {
            return self.plugin_act(crate::settings::PluginAct::Back);
        }
        if !self.history.can_back(view) { return; }
        let (here, at) = (self.here(), Spot::of(&self.ui()));
        match self.history.back(here.clone(), at) {
            Some((place, was)) => self.show_where(place, was),
            None => {
                let Some(up) = up_from(view) else { return };
                self.history.up(here, at);
                self.show_where(Where::View(up), Spot::default());
            }
        }
    }

    /// Forward: the place Back last left, as it was left.
    fn forward(&mut self) {
        if self.history.ahead.is_empty() { return; }
        let (here, at) = (self.here(), Spot::of(&self.ui()));
        if let Some((place, was)) = self.history.forward(here, at) {
            self.show_where(place, was);
        }
    }

    /// Whether the playing bars move now: the music plays, not waiting for bytes, and Motion is not E-ink.
    fn advancing(&self) {
        let ui = self.ui();
        ui.global::<crate::Playing>().set_advancing(ui.get_playing() && !ui.get_buffering() && !self.hidden && !self.still);
    }

    /// Syncs the window with what the player shows: this computer's playback and queue, the device's
    /// playing elsewhere, or the jam's.
    fn follow(&mut self) {
        self.motion_follow();
        let Some(s) = &self.session else { return };
        let ui = self.ui();
        let now = s.now();
        #[cfg(unix)]
        if let Some(bridge) = &s.local_api {
            bridge.changed(crate::local_api::Watch::Player);
        }
        #[cfg(target_os = "macos")]
        if let Some(w) = &s.widgets {
            w.player_changed(self.now_cover.clone(), self.compositor.system_dark());
        }
        // Copy the queue only when it changed.
        let queue = s.queue_stale(self.queue.as_ref()).then(|| s.queue_shown(self.queue.as_ref()));
        let playing = now.playing;
        ui.set_playing(playing);
        ui.set_mixing(now.mixing && now.state == State::Playing);
        let (mix_from, mix_to) = now.mix_on_bar().unwrap_or_default();
        ui.set_mix_from(mix_from);
        ui.set_mix_to(mix_to);
        if self.shows() == View::Page {
            self.hero_shown();
        }
        position_shown(&ui, self.player.as_ref(), now.position_now() as i32);
        self.lyrics_seen();
        // A queue changed may have changed the song's record too (a seal corrected).
        if queue.is_some() || now.song.as_ref().map(nori_core::Keyed::key) != self.heard {
            self.song_shown(now.song.clone());
        }
        // Music started, or the player came to show the offered song: Home lets the offer go.
        if self.offer.shown().is_some() && !self.offer.still(self.heard.clone(), playing) {
            self.offer_shown();
        }
        ui.set_now_starred(self.song.as_ref().is_some_and(|s| self.starred(s)));
        if !matches!(self.playback, Playback::Here) {
            ui.set_buffering(now.buffering);
            if let Some(v) = now.volume {
                ui.set_volume(v);
            }
        }
        self.advancing();
        if let Some(q) = queue {
            let previous = (ui.get_shuffle() != q.view.shuffle && !ui.global::<Motion>().get_reduced())
                .then(|| self.queue_rows.iter().enumerate().map(|(i, r)| (r.index, i as i32)).collect::<HashMap<_, _>>());
            ui.set_shuffle(q.view.shuffle);
            ui.set_repeat(q.view.repeat as i32);
            // Every song in play order, as Android's queue: those played (dimmed, above), the one playing, the rest.
            let now = q.rows.now;
            let rows = q.rows.order.iter().enumerate().filter_map(|(at, &i)| {
                let s = q.songs.get(i as usize)?;
                let at = at as i32;
                // Bound travel to nearby rows even on a shuffle of thousands of entries.
                let shift = previous.as_ref().and_then(|old| old.get(&(i as i32))).map_or(0, |old| (old - at).clamp(-3, 3));
                Some(SongRow { shift, by: q.by.get(&s.id).cloned().unwrap_or_default().into(), played: at < now, ..row(s, i as usize, at == now) })
            }).collect();
            self.queue_shown(rows);
            let offers = nori_core::menus::queue_actions(q.rows.order.len() as u32, q.upcoming().count() as u32, self.session.as_ref().is_some_and(|s| s.rules().playlists), ui.global::<crate::Jam>().get_guest());
            ui.set_queue_clearable(offers.contains(&nori_core::menus::QueueAction::Clear));
            ui.set_queue_keepable(offers.contains(&nori_core::menus::QueueAction::AddToPlaylist));
            ui.set_queue_from(q.rows.from.clone().unwrap_or_default().into());
            ui.set_queue_next(words::queue_next(q.rows.next_songs, q.rows.next_seconds).into());
            self.queue_settings_shown();
            // The server dropped and the queue went on with the downloads.
            if q.view.bridging && !self.queue.as_ref().is_some_and(|q| q.view.bridging) {
                self.say(words::bridging(), false);
            }
            self.queue = Some(q);
        }
        // The seek bar steps only while playing.
        self.pace = now.pace;
        let ticks = playing && !self.hidden;
        if ticks && !self.tick.running() {
            self.seek_step();
        } else if !ticks {
            self.tick.stop();
        }
        self.lyrics_step(true);
        self.mirror();
    }
}

/// The Downloads page's line and queue, as the downloads stand; the songs of its lines, in order.
fn download_sections_shown(ui: &AppWindow, s: &nori_core::transfers::DownloadSections, failures: &[Option<nori_core::transfers::DownloadFailure>]) -> Vec<nori_core::ItemKey> {
    let failed = s.failed.len() + s.failed_more as usize;
    ui.set_downloads_line(words::download_queue(s.unfinished() as usize - failed, failed).into());
    ui.set_downloads_unfinished(s.unfinished() > 0);
    ui.set_downloads_waiting(s.unfinished() as usize > failed);
    ui.set_downloads_failed(failed > 0);
    let (lines, keys) = download_lines(s, failures);
    ui.set_download_lines(ModelRc::new(VecModel::from(lines)));
    keys
}

/// The queue's lines: downloading, waiting and failed, each under its name and with how many more it has
/// than it lists; and their songs, by the place their buttons send.
fn download_lines(s: &nori_core::transfers::DownloadSections, failures: &[Option<nori_core::transfers::DownloadFailure>]) -> (Vec<DownloadLine>, Vec<nori_core::ItemKey>) {
    let (mut lines, mut keys) = (Vec::new(), Vec::new());
    let sections: [(&str, &[Song], u32, i32); 3] = [(words::downloading_now(), &s.active, 0, 0), (words::waiting(), &s.queued, s.queued_more, 1), (words::failed(), &s.failed, s.failed_more, 2)];
    // Those downloading but saved already (3) have nothing left to stop.
    let phase_of = |phase: i32, i: usize| if phase == 0 && i < s.saved as usize { 3 } else { phase };
    for (title, songs, more, phase) in sections {
        if songs.is_empty() {
            continue;
        }
        lines.push(DownloadLine { kind: 0, title: title.into(), ..Default::default() });
        for (i, song) in songs.iter().enumerate() {
            let line = if phase == 2 { words::download_failure(failures.get(i).copied().flatten()).to_string() } else { song.artist.clone() };
            lines.push(DownloadLine { kind: 1, title: song.title.clone().into(), line: line.into(), phase: phase_of(phase, i), at: keys.len() as i32 });
            keys.push(nori_core::Keyed::key(song));
        }
        if more > 0 {
            lines.push(DownloadLine { kind: 2, title: words::downloads_more(more).into(), ..Default::default() });
        }
    }
    (lines, keys)
}

fn position_shown(ui: &AppWindow, player: Option<&PlayerBar>, position_ms: i32) {
    ui.set_position_ms(position_ms);
    if ui.get_full_player() || player.is_none() { ui.set_display_position_ms(position_ms); }
    if let Some(player) = player.filter(|_| !ui.get_full_player()) { player.set_position_ms(position_ms); }
}

/// `fresh` as shelf `old`'s newer answer: each card's move from its old place and whether it is new, so
/// the cards it kept slide to their places and the others fade in. A first fill moves nothing.
fn moved(old: Option<&Shelf>, fresh: Vec<Card>) -> Vec<Card> {
    let Some(old) = old.filter(|o| o.loaded && o.cards.row_count() > 0) else { return fresh };
    let key = |c: &Card| format!("{}:{}", c.kind, c.id);
    let places = nori_core::pages::newer_places(old.cards.iter().map(|c| key(&c)).collect(), fresh.iter().map(key).collect());
    fresh
        .into_iter()
        .zip(places)
        .enumerate()
        .map(|(i, (c, from))| match from {
            Some(from) => Card { shift: from as i32 - i as i32, new: false, ..c },
            None => Card { shift: 0, new: true, ..c },
        })
        .collect()
}

/// `rows` as a page's newer answer: each song listed before (`places`, by song) slides from where it stood,
/// each new one fades in.
fn slid(mut rows: Vec<SongRow>, places: &[Option<u32>]) -> Vec<SongRow> {
    for (at, row) in rows.iter_mut().enumerate() {
        match places.get(row.index as usize) {
            Some(Some(from)) => row.shift = *from as i32 - at as i32,
            Some(None) => row.new = true,
            None => {}
        }
    }
    rows
}

/// Puts `fresh` in `model` row by row, so the shelves already drawn stay and their cards can move.
fn put_shelves(model: &VecModel<Shelf>, fresh: Vec<Shelf>) {
    let n = fresh.len();
    for (i, shelf) in fresh.into_iter().enumerate() {
        if i < model.row_count() { model.set_row_data(i, shelf) } else { model.push(shelf) }
    }
    while model.row_count() > n {
        model.remove(model.row_count() - 1);
    }
}

fn cards(it: impl Iterator<Item = Card>) -> ModelRc<Card> {
    ModelRc::new(VecModel::from(it.collect::<Vec<_>>()))
}

/// The cards whose title or line `find` keeps.
fn kept_cards(find: &nori_core::pages::Find, v: &[Card]) -> Vec<Card> {
    v.iter().filter(|c| find.keeps(&[c.title.as_str(), c.sub.as_str()])).cloned().collect()
}

/// Puts `fresh` in the cards `shown` draws, row by row, so the cards that stay keep their covers and only
/// the ones that changed are drawn anew; a list not drawn from a model of its own is set (`set`).
fn put_cards(shown: ModelRc<Card>, fresh: Vec<Card>, set: impl FnOnce(ModelRc<Card>)) {
    match shown.as_any().downcast_ref::<VecModel<Card>>() {
        Some(m) => put_rows(m, fresh),
        None => set(ModelRc::new(VecModel::from(fresh))),
    }
}

/// Puts `fresh` in `m`: sets only the rows that differ, then adds or drops rows at the end.
fn put_rows<T: Clone + PartialEq + 'static>(m: &VecModel<T>, fresh: Vec<T>) {
    let n = fresh.len();
    for (i, row) in fresh.into_iter().enumerate() {
        if i >= m.row_count() {
            m.push(row);
        } else if m.row_data(i).as_ref() != Some(&row) {
            m.set_row_data(i, row);
        }
    }
    while m.row_count() > n {
        m.remove(m.row_count() - 1);
    }
}

/// An item's source as a card carries it: empty for the profile's own.
fn card_source(source: &Option<String>) -> SharedString {
    source.as_deref().unwrap_or_default().into()
}

/// The page of playlist `p`: nori's own, or its source's.
fn playlist_ask(p: &nori_core::Playlist) -> PageAsk {
    PageAsk::Playlist(p.id.clone(), nori_core::sources::playlist_at(p))
}

/// Where a playlist card's or callback's playlist is kept: nori's own on this device (`mixed`), else in
/// its source (empty: the profile's own).
fn playlist_of(source: &SharedString, mixed: bool) -> PlaylistAt {
    if mixed { PlaylistAt::Device } else { PlaylistAt::Source { source: source_of(source) } }
}

/// A card's or callback's source: empty is the profile's own.
fn source_of(source: &SharedString) -> Option<String> {
    (!source.is_empty()).then(|| source.to_string())
}

fn album_card(a: &nori_core::Album) -> Card {
    let sub_artist = a.artist_id.clone().unwrap_or_default().into();
    Card {
        id: a.id.as_str().into(),
        source: card_source(&a.source),
        title: a.name.as_str().into(),
        sub: nori_core::lines::album_subtitle(&a.artist, a.year).into(),
        art: a.cover_art.clone().unwrap_or_default().into(),
        sub_artist,
        kind: 0,
        remote: a.is_external,
        artist: a.artist.as_str().into(),
        year: a.year as i32,
        count: a.song_count as i32,
        seconds: a.duration as i32,
       
        ..Default::default()
    }
}

/// A page's head as card `c` knew it, until the page is read: its title, an album's artist, the counts it
/// had; its cover is set apart, with its colors.
fn known_head(ui: &AppWindow, c: &Card) {
    ui.set_page_title(c.title.clone());
    if c.kind == 0 {
        ui.set_page_sub(c.artist.clone());
        ui.set_page_sub_artist(c.sub_artist.clone());
    }
    ui.set_page_caption(words::known_caption(c.kind, c.year, c.count, c.seconds).into());
}

/// An artist page's about part: its biography, the pages to read more on, and the similar artists.
fn show_about(ui: &AppWindow, a: &nori_core::pages::ArtistAbout) {
    ui.set_page_bio(a.biography.clone().unwrap_or_default().into());
    let links = [(words::LAST_FM, &a.last_fm), (words::MUSICBRAINZ, &a.musicbrainz)].into_iter().filter_map(|(name, url)| Some(crate::PageLink { name: name.into(), url: url.as_deref()?.into() }));
    ui.set_page_links(ModelRc::new(VecModel::from(links.collect::<Vec<_>>())));
    ui.set_page_similar(cards(a.similar.iter().map(artist_card)));
}

/// The last cards opened that [`App::known`] keeps.
const KNOWN_CARDS: usize = 8;

/// The page card `c` opens; none for a song's.
fn card_page(c: &Card) -> Option<PageAsk> {
    let id = c.id.to_string();
    match c.kind {
        0 => Some(PageAsk::Album(id, source_of(&c.source))),
        1 => Some(PageAsk::Artist(id, source_of(&c.source))),
        2 => Some(PageAsk::Playlist(id, playlist_of(&c.source, c.mixed))),
        _ => None,
    }
}

/// The songs card `id` of `Card::kind` (or 4, a mix; 6, a genre) from `source` stands for, fetched whole
/// (a playlist of nori's own, `mixed`, from this device); a song card's are at hand.
fn card_fetch(kind: i32, id: String, source: &SharedString, mixed: bool) -> Option<Fetch> {
    match kind {
        0 => Some(Fetch::Album(id, source_of(source))),
        1 => Some(Fetch::Artist(id, source_of(source))),
        2 => Some(Fetch::Playlist(id, playlist_of(source, mixed))),
        4 => Some(Fetch::Mix(id)),
        6 => Some(Fetch::Genre(id)),
        7 => Some(Fetch::Folder(id, source_of(source))),
        _ => None,
    }
}

/// The search's answer as the page and the field's preview hold it.
struct SearchPage {
    found: nori_core::SearchResult,
    layout: nori_core::search::SearchLayout,
    kinds: Vec<nori_core::search::SearchKind>,
    /// The songs listed (rows the caller draws, with their marks).
    songs: Vec<Song>,
    preview: Vec<nori_core::search::PreviewLine>,
}

/// Shows the search's view `v` on the page and in the field's preview, but for the songs' rows and the
/// recent searches.
fn search_shown(ui: &AppWindow, v: SearchView) -> SearchPage {
    use nori_core::search::SearchKind;
    ui.set_search_blank(v.query.trim().is_empty());
    ui.set_search_nothing(matches!(v.answer, SearchShown::NothingFound));
    ui.set_search_query(v.query.trim().into());
    ui.set_search_busy(matches!(v.answer, SearchShown::Asking { .. }));
    ui.set_search_pending(matches!(v.answer, SearchShown::Asking { index: None }));
    ui.set_search_more(v.kind.is_some_and(|k| v.more_to_load.contains(&k)));
    ui.set_search_loading_more(v.kind.is_some() && v.loading_more == v.kind);
    let note = match &v.answer {
        SearchShown::Failed { fallback, .. } => words::search_fallback(fallback.reason.as_deref()),
        _ => String::new(),
    };
    ui.set_search_note(note.into());
    let more: Vec<SearchKind> = nori_core::search::SEARCH_KINDS.into_iter().filter(|&k| v.has_more(k)).collect();
    let found = v.answer.into_result().unwrap_or_default();
    let preview = nori_core::search::search_preview(&v.layout);
    ui.set_search_preview(ModelRc::new(VecModel::from(preview_cards(&preview, &found))));
    ui.set_search_preview_at(-1);
    let mut chips = Vec::new();
    if !v.kinds.is_empty() {
        chips.push(CountedTab { label: words::all().into(), ..Default::default() });
        for &kind in &v.kinds {
            let count = nori_core::search::chip_count(&found, kind, more.contains(&kind));
            chips.push(CountedTab { label: words::search_kind(kind).into(), count: count.into() });
        }
    }
    // In place, so a chip whose count changes rolls it (`RollingCount`) instead of being drawn anew.
    match ui.get_search_chips().as_any().downcast_ref::<VecModel<CountedTab>>() {
        Some(m) => put_rows(m, chips),
        None => ui.set_search_chips(ModelRc::new(VecModel::from(chips))),
    }
    ui.set_search_chip(v.kind.and_then(|k| v.kinds.iter().position(|&c| c == k)).map_or(0, |i| i as i32 + 1));
    ui.set_search_library_only(v.library_only);
    let mut links = vec![0; nori_core::search::SEARCH_KINDS.len()];
    for section in v.layout.sections.iter().filter(|s| s.more) {
        if let Some(i) = v.kinds.iter().position(|&k| k == section.kind) {
            links[kind_number(section.kind) as usize] = i as i32 + 1;
        }
    }
    ui.set_search_links(ModelRc::new(VecModel::from(links)));
    ui.set_search_picked(v.kind.map_or(-1, kind_number));
    ui.set_search_has_top(v.layout.top.is_some());
    if let Some(t) = v.layout.top {
        ui.set_search_top(top_card(&found, t));
        ui.set_search_top_kind(words::top_kind(t.kind).into());
    }
    let items = |kind| v.layout.sections.iter().find(|s| s.kind == kind).map(|s| s.items.clone()).unwrap_or_default();
    // In place, as the songs: a next page of albums adds cards under those shown.
    put_cards(ui.get_search_albums(), items(SearchKind::Albums).iter().map(|&i| album_card(&found.albums[i as usize])).collect(), |m| ui.set_search_albums(m));
    ui.set_search_artists(cards(items(SearchKind::Artists).iter().map(|&i| artist_card(&found.artists[i as usize]))));
    ui.set_search_playlists(cards(items(SearchKind::Playlists).iter().map(|&i| playlist_card(&found.playlists[i as usize]))));
    let songs = items(SearchKind::Songs).iter().map(|&i| found.songs[i as usize].clone()).collect();
    SearchPage { found, layout: v.layout, kinds: v.kinds, songs, preview }
}

/// The search field's preview `lines` of `found` as the main window draws them: a group's head as kind -1,
/// every result as kind 5, the rest as their cards.
fn preview_cards(lines: &[nori_core::search::PreviewLine], found: &nori_core::SearchResult) -> Vec<Card> {
    use nori_core::search::PreviewLine;
    let words_card = |kind: i32, title: &str| Card { id: SharedString::default(), title: title.into(), sub: SharedString::default(), art: SharedString::default(), sub_artist: SharedString::default(), kind, ..Default::default() };
    lines
        .iter()
        .map(|l| match *l {
            PreviewLine::Top => words_card(-1, words::top_result_group()),
            PreviewLine::Head { kind } => words_card(-1, words::preview_group(kind)),
            PreviewLine::Artist { at } => artist_card(&found.artists[at as usize]),
            PreviewLine::Album { at } => album_card(&found.albums[at as usize]),
            PreviewLine::Playlist { at } => playlist_card(&found.playlists[at as usize]),
            PreviewLine::Song { at } => song_card(&found.songs[at as usize]),
            PreviewLine::All => words_card(5, words::all_results()),
        })
        .collect()
}

/// The preview's line `by` lines on from `at` (-1 for none), past the groups' heads and round its ends.
fn preview_step(cards: &ModelRc<Card>, library_only: bool, at: i32, by: i32) -> i32 {
    let stops: Vec<i32> = cards.iter().enumerate().filter(|(_, c)| c.kind >= 0 && !(library_only && c.remote)).map(|(i, _)| i as i32).collect();
    if stops.is_empty() {
        return -1;
    }
    let n = stops.len() as i32;
    let from = stops.iter().position(|&s| s == at).map(|k| k as i32).unwrap_or(if by > 0 { -1 } else { 0 });
    stops[(from + by).rem_euclid(n) as usize]
}

/// A kind as the search page's Slint names it (`search-picked`).
fn kind_number(kind: nori_core::search::SearchKind) -> i32 {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => 0,
        SearchKind::Albums => 1,
        SearchKind::Artists => 2,
        SearchKind::Playlists => 3,
    }
}

/// The search's top result `t` of `found` as its card: its name, and its line led by its maker.
fn top_card(found: &nori_core::SearchResult, t: nori_core::search::SearchItem) -> Card {
    use nori_core::search::SearchKind;
    let at = t.at as usize;
    match t.kind {
        SearchKind::Songs => song_card(&found.songs[at]),
        SearchKind::Albums => album_card(&found.albums[at]),
        SearchKind::Artists => artist_card(&found.artists[at]),
        SearchKind::Playlists => playlist_card(&found.playlists[at]),
    }
}

fn show_album_order(ui: &AppWindow, order: AlbumOrder) {
    let (labels, ways, at) = sort_menu(&nori_core::browse::album_sorts(), order.sort, order.reversed, words::album_sort, nori_core::browse::album_sort_direction);
    ui.set_album_sorts(labels);
    ui.set_album_sort_ways(ways);
    ui.set_album_sort(at);
}

fn sort_menu<S: Copy + Eq>(
    sorts: &[S], current: S, reversed: bool, label: fn(S) -> &'static str, direction: fn(S) -> SortDirection,
) -> (ModelRc<SharedString>, ModelRc<i32>, i32) {
    let labels = sorts.iter().map(|&s| SharedString::from(label(s))).collect::<Vec<_>>();
    let ways = sorts.iter().map(|&s| match nori_core::browse::sort_way(direction(s), s == current && reversed) {
        SortDirection::Ascending => 1,
        SortDirection::Descending => -1,
        SortDirection::Shuffled => 0,
    }).collect::<Vec<i32>>();
    let order = sorts.iter().position(|&s| s == current).unwrap_or(0) as i32;
    (ModelRc::new(VecModel::from(labels)), ModelRc::new(VecModel::from(ways)), order)
}

fn order_picked<S: Copy + Eq>(sorts: &[S], current: S, reversed: bool, at: usize, direction: fn(S) -> SortDirection) -> Option<(S, bool)> {
    use nori_core::browse::{sort_picked, SortPick};
    let &sort = sorts.get(at)?;
    let now = SortPick { order: sorts.iter().position(|&s| s == current).unwrap_or(0) as u32, reversed };
    let picked = sort_picked(now, at as u32, direction(sort) != SortDirection::Shuffled);
    Some((sort, picked.reversed))
}

/// `own`, a playlist's songs in its own order, in the order `places` shows them
/// ([`nori_core::browse::PlaylistSongsOrdered::places`]).
fn in_places<T>(own: Vec<T>, places: &[u32]) -> Vec<T> {
    let mut slots: Vec<Option<T>> = own.into_iter().map(Some).collect();
    places.iter().filter_map(|&at| slots.get_mut(at as usize)?.take()).collect()
}

/// [`in_places`] undone: the songs `shown` at `places` back in the playlist's own order.
fn in_own_order<T>(shown: impl IntoIterator<Item = T>, places: &[u32]) -> Vec<T> {
    let mut slots: Vec<Option<T>> = std::iter::repeat_with(|| None).take(places.len()).collect();
    for (one, &at) in shown.into_iter().zip(places) {
        if let Some(slot) = slots.get_mut(at as usize) {
            *slot = Some(one);
        }
    }
    slots.into_iter().flatten().collect()
}

/// The songs list's order (a `browse::song_sorts` name) and whether it runs turned around, after order `at`
/// of the menu is chosen while it is in order `now`: another order in its own way, the same one turned
/// around (the core's `sort_picked`).
fn song_order_picked(now: &str, reversed: bool, at: usize) -> Option<(String, bool)> {
    use nori_core::browse::{song_sort_direction, song_sorts, sort_picked, SortDirection, SortPick};
    let sorts = song_sorts();
    let chosen = sorts.get(at)?;
    let now = SortPick { order: sorts.iter().position(|s| s.name == now).unwrap_or(0) as u32, reversed };
    let picked = sort_picked(now, at as u32, song_sort_direction(chosen.name.clone()) != SortDirection::Shuffled);
    Some((chosen.name.clone(), picked.reversed))
}

/// Plays the library shuffled (`Client::shuffle_library`), or says why it could not. Blocks.
fn play_shuffled(h: &nori_host::session::Handle, albums: bool) -> Result<(), String> {
    let (songs, from) = nori_core::transport::block_on(h.client.shuffle_library(albums)).map_err(|e| words::net_error(&e))?;
    h.play(songs, 0, false, Some(from));
    Ok(())
}

/// The decades as their lines: a decade's name, its first year, how many songs it has.
fn decade_lines(decades: &[nori_core::browse::Decade]) -> ModelRc<crate::DecadeLine> {
    let lines = decades.iter().map(|d| crate::DecadeLine { start: d.start as i32, name: words::decade(d.start).into(), count: d.song_count as i32 });
    ModelRc::new(VecModel::from(lines.collect::<Vec<_>>()))
}

/// A genre's card: its songs counted, a cover of them.
fn genre_card(g: &nori_core::browse::GenreTile) -> Card {
    Card { id: g.name.as_str().into(), title: g.name.as_str().into(), sub: words::songs(g.song_count as usize).into(), art: g.cover_art.clone().unwrap_or_default().into(), kind: 6, count: g.song_count as i32, ..Default::default() }
}

/// A folder entry's card: its id, name, and source (in a group).
fn folder_card(f: &nori_core::Artist) -> Card {
    Card { id: f.id.as_str().into(), title: words::folder_title(&f.name).into(), source: card_source(&f.source), ..Default::default() }
}

/// A decade's card: its name and songs; its first year is what it opens.
fn decade_card(d: &nori_core::browse::Decade) -> Card {
    Card { id: d.start.to_string().into(), title: words::decade(d.start).into(), sub: words::songs(d.song_count as usize).into(), kind: 8, year: d.start as i32, count: d.song_count as i32, ..Default::default() }
}

/// The All page's shelf `s` as the page shows it, its cards those `find` keeps: songs as rows, the rest as
/// cards, under its section's name.
fn library_shelf(s: &nori_core::overview::LibraryShelf, find: &nori_core::pages::Find) -> Shelf {
    use nori_core::overview::LibraryShelfItems as I;
    let (shape, shown): (ShelfShape, Vec<Card>) = match &s.items {
        I::Playlists { v } => (ShelfShape::Cards, v.iter().map(playlist_card).collect()),
        I::Albums { v } => (ShelfShape::Cards, v.iter().map(album_card).collect()),
        I::Artists { v } => (ShelfShape::Cards, v.iter().map(artist_card).collect()),
        I::Songs { v } => (ShelfShape::Songs, v.iter().map(song_card).collect()),
        I::Genres { v } => (ShelfShape::Tiles, v.iter().map(genre_card).collect()),
        I::Decades { v } => (ShelfShape::Tiles, v.iter().map(decade_card).collect()),
    };
    // A mosaic of its albums' covers where it has no picture of its own.
    let covered = shown.into_iter().zip(s.covers.iter().map(Some).chain(std::iter::repeat(None))).map(|(card, covers)| match covers {
        Some(covers) if !covers.is_empty() => Card { covers: ModelRc::new(VecModel::from(covers.iter().map(SharedString::from).collect::<Vec<_>>())), ..card },
        _ => card,
    });
    let found = covered.filter(|c| find.keeps(&[c.title.as_str()]));
    Shelf { title: words::library_section(s.section).into(), cards: cards(found), loaded: true, shape }
}

fn artist_card(a: &nori_core::Artist) -> Card {
    let count = a.album_count.unwrap_or(0) as i32;
    Card { id: a.id.as_str().into(), source: card_source(&a.source), title: a.name.as_str().into(), sub: a.album_count.filter(|&n| n > 0).map(words::albums).unwrap_or_default().into(), art: a.cover_art.clone().unwrap_or_default().into(), sub_artist: SharedString::default(), kind: 1, remote: a.is_external, count, ..Default::default() }
}

fn pick_picture() -> Option<rfd::FileHandle> {
    let dialog = rfd::AsyncFileDialog::new().add_filter(crate::i18n_gen::tr("Pictures"), &["jpg", "jpeg", "png", "webp", "gif"]);
    pollster::block_on(dialog.pick_file())
}

fn card_playlist(c: &Card) -> nori_core::Playlist {
    nori_core::Playlist {
        id: c.id.to_string(), name: c.title.to_string(), source: source_of(&c.source), mixed: c.mixed,
        owner: (!c.owner.is_empty()).then(|| c.owner.to_string()),
        read_only: (c.readonly || c.writable).then_some(c.readonly),
        ..Default::default()
    }
}

/// A playlist's card: its song count, or its own line (a provider's, who made it) when not counted.
fn playlist_card(p: &nori_core::Playlist) -> Card {
    let sub = match (p.song_count, &p.comment) {
        (Some(0) | None, Some(line)) => line.clone(),
        (Some(n), _) => words::songs(n as usize),
        (None, None) => String::new(),
    };
    Card { id: p.id.as_str().into(), source: card_source(&p.source), owner: p.owner.as_deref().unwrap_or_default().into(), readonly: p.read_only == Some(true), writable: p.read_only == Some(false), title: p.name.as_str().into(), sub: sub.into(), art: p.cover_art.clone().unwrap_or_default().into(), sub_artist: SharedString::default(), kind: 2, remote: nori_core::is_provider_id(&p.id), count: p.song_count.unwrap_or(0) as i32, seconds: p.duration as i32, mixed: p.mixed, ..Default::default() }
}

/// A shared playlist's card: its owner before the song count so multi-user playlists tell who made them.
fn shared_playlist_card(p: &nori_core::Playlist) -> Card {
    let mut card = playlist_card(p);
    if let Some(owner) = p.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
        card.sub = match p.song_count.filter(|n| *n > 0) {
            Some(n) => format!("{owner} · {}", words::songs(n as usize)).into(),
            None => owner.into(),
        };
    }
    card
}

/// A song's card on a Home section: played from it, with the section's songs after.
fn song_card(s: &Song) -> Card {
    let sub_artist = s.artist_id.clone().unwrap_or_default().into();
    Card { id: s.id.as_str().into(), source: card_source(&s.source), title: s.title.as_str().into(), sub: s.artist.as_str().into(), art: s.cover_art.clone().unwrap_or_default().into(), sub_artist, kind: 3, remote: s.is_external, ..Default::default() }
}

fn row(s: &Song, index: usize, playing: bool) -> SongRow {
    SongRow {
        title: words::title(&s.title).into(),
        artist: s.artist.as_str().into(),
        credits: credits(s),
        album: s.album.as_str().into(),
        artist_id: s.artist_id.clone().unwrap_or_default().into(),
        album_id: s.album_id.clone().unwrap_or_default().into(),
        time: nori_core::numbers::clock(s.duration as i64, false).into(),
        art: s.cover_art.clone().unwrap_or_default().into(),
        source: card_source(&s.source),
       
        index: index as i32,
        playing,
        played: false,
        leaving: false,
        fresh: false,
        by: SharedString::default(),
        mark: 0,
        sealed: false,
        remote: s.is_external,
        shift: 0,
        new: false,
        id: s.id.as_str().into(),
    }
}

/// How `s`'s artist line links its artists (menus.rs's `artist_line`).
fn credits(s: &Song) -> Credits {
    use nori_core::menus::{artist_line, ArtistLine};
    let link = |text: String, id: Option<String>| ArtistLink { text: text.into(), id: id.unwrap_or_default().into() };
    let model = |v: Vec<ArtistLink>| ModelRc::new(VecModel::from(v));
    match artist_line(s) {
        ArtistLine::One => Credits::default(),
        ArtistLine::Split(pieces) => Credits { pieces: model(pieces.into_iter().map(|p| link(p.text, p.id)).collect()), choices: ModelRc::default() },
        ArtistLine::Several(artists) => Credits { pieces: ModelRc::default(), choices: model(artists.into_iter().map(|a| link(a.name, Some(a.id))).collect()) },
    }
}

/// Sets `m` to `rows`, updating in place when the length matches.
fn renew<T: Clone + PartialEq + 'static>(m: &VecModel<T>, rows: Vec<T>) {
    if m.row_count() != rows.len() {
        m.set_vec(rows);
        return;
    }
    for (i, r) in rows.into_iter().enumerate() {
        if m.row_data(i).as_ref() != Some(&r) {
            m.set_row_data(i, r);
        }
    }
}

/// Shows the Folders tree's `rows` row by row, so an arrow that turned only redraws its row, and a folder
/// opened gains its rows without the tree losing its scroll ([`splice`]).
fn show_tree(ui: &AppWindow, rows: Vec<FolderNode>) {
    match ui.get_folder_tree().as_any().downcast_ref::<VecModel<FolderNode>>() {
        Some(m) => splice(m, rows),
        None => ui.set_folder_tree(ModelRc::new(VecModel::from(rows))),
    }
}

/// Updates `m` to `rows` in place, never resetting it: the rows between the ends both share are changed,
/// removed or inserted. A reset drops every row Slint drew, and a Flickable that checks its bounds before
/// they are made again finds its content as short as its padding and goes back to the top. The Folders tree
/// did when a folder opened from its arrow had its folders read after the click.
fn splice<T: Clone + PartialEq + 'static>(m: &VecModel<T>, rows: Vec<T>) {
    let shared = m.row_count().min(rows.len());
    let head = (0..shared).take_while(|&i| m.row_data(i).as_ref() == Some(&rows[i])).count();
    let tail = (0..shared - head).take_while(|&i| m.row_data(m.row_count() - 1 - i).as_ref() == Some(&rows[rows.len() - 1 - i])).count();
    let (gone, came) = (m.row_count() - head - tail, rows.len() - head - tail);
    let changed = gone.min(came);
    for (i, r) in rows.into_iter().enumerate().skip(head).take(came) {
        if i < head + changed {
            m.set_row_data(i, r);
        } else {
            m.insert(i, r);
        }
    }
    for _ in changed..gone {
        m.remove(head + came);
    }
}

/// Updates `m` to `rows` in place: removes rows not in `rows`, inserts new ones marked fresh (they
/// animate open), keeps the rest. A reorder, or more than [`QUEUE_MANY`] rows added or removed, replaces
/// the whole list.
fn settle(m: &VecModel<SongRow>, mut rows: Vec<SongRow>) {
    let keep: HashSet<i32> = rows.iter().map(|r| r.index).collect();
    let shown: HashMap<i32, bool> = m.iter().map(|r| (r.index, r.fresh)).collect();
    let changed = shown.keys().filter(|i| !keep.contains(i)).count() + rows.iter().filter(|r| !shown.contains_key(&r.index)).count();
    if changed > QUEUE_MANY {
        for r in &mut rows {
            r.fresh = shown.get(&r.index).copied().unwrap_or(false);
        }
        m.set_vec(rows);
        return;
    }
    for i in (0..m.row_count()).rev() {
        if m.row_data(i).is_some_and(|r| !keep.contains(&r.index)) {
            m.remove(i);
        }
    }
    let had: HashSet<i32> = m.iter().map(|r| r.index).collect();
    if had.is_empty() {
        m.set_vec(rows);
        return;
    }
    let order: Vec<i32> = rows.iter().map(|r| r.index).filter(|i| had.contains(i)).collect();
    if order != m.iter().map(|r| r.index).collect::<Vec<_>>() {
        // Keep visible delegates alive for a shuffle. A model reset recreates them at their
        // destination, and animating at creation would replay the shuffle as the list scrolls.
        if rows.len() == m.row_count() && rows.iter().any(|r| r.shift != 0) {
            for (at, row) in rows.into_iter().enumerate() {
                if m.row_data(at).as_ref() != Some(&row) {
                    m.set_row_data(at, row);
                }
            }
            return;
        }
        m.set_vec(rows);
        return;
    }
    for (j, mut r) in rows.into_iter().enumerate() {
        match m.row_data(j) {
            Some(old) if old.index == r.index => {
                r.fresh = old.fresh;
                if old != r {
                    m.set_row_data(j, r);
                }
            }
            _ => {
                r.fresh = true;
                m.insert(j, r);
            }
        }
    }
}

/// Whether a devices panel shows: the full player's, or the side sheet's beside the pages.
fn devices_open(ui: &AppWindow) -> bool {
    if ui.get_full_player() { ui.get_full_panel() == Panel::Devices } else { ui.get_inspector() == Panel::Devices }
}

fn devices_set(ui: &AppWindow, rows: Vec<crate::DeviceRow>) {
    show_in(ui.get_devices(), rows, |m| ui.set_devices(m));
}

/// Shows `rows` in a list whose model is `shown`: in place where it is a [`VecModel`], so the rows drawn
/// stay (and a menu open on one stays open), else as a new model through `set`.
fn show_in<T: Clone + PartialEq + 'static>(shown: ModelRc<T>, rows: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    match shown.as_any().downcast_ref::<VecModel<T>>() {
        Some(m) => renew(m, rows),
        None => set(ModelRc::new(VecModel::from(rows))),
    }
}

/// What the `code`th code sign-in says, as the app's messages; signed in, the session finishes it as any
/// sign-in.
struct CodeHeard {
    account: nori_host::account::Account,
    tx: Tx,
    code: u32,
}

impl nori_core::providers::code::CodeHeard for CodeHeard {
    fn heard(&self, event: SignInEvent) {
        self.tx.send(match event {
            SignInEvent::Answered { result } => {
                self.account.signed_in(&result);
                Msg::SignedIn(result)
            }
            event => Msg::CodeStep { code: self.code, event },
        });
    }
}

/// Draws the dialog over the window as `p` holds it; it closes once what it showed went.
fn dialog_drawn(ui: &AppWindow, p: &mut crate::settings::Plugged, prefs: &nori_core::settings::StoredPrefs, f: &crate::settings::Facts, today: crate::look::Today) {
    match crate::settings::dialog_shown(p, prefs, f, today) {
        Some(d) => {
            ui.set_device_name(d.title.into());
            ui.set_device_back(d.back);
            ui.set_device_rows(d.rows);
            ui.set_device_open(true);
        }
        None => {
            p.dialog = None;
            ui.set_device_open(false);
        }
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod search_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The Folders tree draws an arrow only on folders that may hold folders, and reads ahead, top to
    /// bottom, the shown folders of open folders whose listing does not say, so a folder of songs has
    /// no arrow before it is opened.
    #[test]
    fn the_folder_tree_knows_its_leaves_before_they_open() {
        let folder = |id: &str, count: Option<u32>| nori_core::Artist { id: id.into(), name: id.into(), album_count: count, ..Default::default() };
        let key = |id: &str| (None, id.to_string());
        let mut f = FolderExplorer { roots: vec![folder("ann", Some(2)), folder("cy", None), folder("di", Some(0))], ..Default::default() };
        f.listed(&f.roots.clone());
        let arrows = |f: &FolderExplorer| f.tree_rows(&nori_core::pages::Find::new(""), false).iter().map(|n| (n.id.to_string(), n.has_children)).collect::<Vec<_>>();
        let ahead = |f: &FolderExplorer| f.to_read_ahead().into_iter().map(|k| k.1).collect::<Vec<_>>();
        assert_eq!(arrows(&f), [("ann".into(), true), ("cy".into(), true), ("di".into(), false)], "a root its listing says is empty has none");
        assert!(ahead(&f).is_empty(), "roots are not read ahead");

        // A Subsonic folder lists its folders without saying what they hold.
        let ann = nori_core::Directory { id: "ann".into(), folders: vec![folder("first", None), folder("second", None)], ..Default::default() };
        f.listed(&ann.folders);
        f.loaded.insert(key("ann"), ann);
        assert!(ahead(&f).is_empty(), "a closed folder's folders are not shown, so not read");
        f.expanded.insert(key("ann"));
        assert_eq!(ahead(&f), ["first", "second"], "an open folder's are, in the tree's order");

        f.loaded.insert(key("first"), nori_core::Directory { id: "first".into(), songs: vec![Song::default()], ..Default::default() });
        f.unreadable.insert(key("second"));
        assert_eq!(arrows(&f)[1..3], [("first".into(), false), ("second".into(), true)], "a folder read ahead with songs only has none");
        assert!(ahead(&f).is_empty(), "nor is a folder read again that was or could not be");
        f.unreadable.clear();
        f.loading.insert(key("second"));
        assert!(ahead(&f).is_empty(), "nor one being read");
        f.loading.clear();
        f.expanded.remove(&key("ann"));
        assert!(ahead(&f).is_empty(), "folding a folder drops its folders from the reading");

        // The chosen folder's folders are read first, open or not, even where their listing says whether
        // they hold folders: their rows on the right count their items, 0 (nothing shown) until read or
        // where their listing counts them (the device's folders), which are not read.
        let listed = nori_core::Artist { folder_song_count: Some(4), ..folder("listed", Some(1)) };
        let cy = nori_core::Directory { id: "cy".into(), folders: vec![folder("deep", None), folder("known", Some(0)), folder("first", None), listed], ..Default::default() };
        f.loaded.insert(key("cy"), cy);
        f.trail = vec![key("cy")];
        f.expanded.insert(key("ann"));
        assert_eq!(ahead(&f), ["deep", "known", "second"], "the chosen folder's first, then the tree's, each once; not one its listing counts");
        let counts = |f: &FolderExplorer| f.children_cards().iter().map(|c| (c.id.to_string(), c.count)).collect::<Vec<_>>();
        assert_eq!(counts(&f), [("deep".into(), 0), ("known".into(), 0), ("first".into(), 1), ("listed".into(), 5)], "read, or as listed");
        f.loaded.insert(key("deep"), nori_core::Directory { folders: vec![folder("a", None)], songs: vec![Song::default(); 2], ..Default::default() });
        assert_eq!(counts(&f)[0], ("deep".into(), 3), "its folders and its songs");
    }

    /// The test plugin's song action is on the songs' menus alone, and its page's rows on the devices panel.
    #[test]
    fn a_plugins_menu_actions_and_device_rows_come_from_its_manifest() {
        let dir = nori_testdir::TempDir::new("desktop-plugin-slots");
        let host = nori_plugins::open(dir.path().join("plugins"), nori_core::settings_store::Settings::new(), Arc::new(nori_host::desktop::Watched::default()));
        let id = host.install_from(nori_plugins::testing::fixture("").to_string_lossy().into_owned()).unwrap();
        host.turn(id, true);
        let labels: Vec<Vec<String>> = MENU_KINDS.iter().map(|k| host.menu_entries(*k, "en".into()).into_iter().map(|e| e.label).collect()).collect();
        assert_eq!(labels, [vec![], vec![], vec![], vec!["Count letters".to_string()]]);
        let rows = crate::settings::device_rows(&host.device_cards("en".into()), &[], &Default::default(), &Default::default(), &Default::default(), crate::look::Today { month: 10, day: 19, southern: false });
        let titles: Vec<String> = rows.iter().map(|r| r.title.to_string()).collect();
        assert_eq!(titles, ["TEST", "Gain"]);
        assert_eq!(rows.iter().map(|r| r.button.to_string()).collect::<Vec<_>>(), ["", "0.5"], "the slider's value at its end");
    }

    /// The target of the request `stream` sends, read once its whole head is in; empty when the stream
    /// ends before.
    fn request_target(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read as _;
        let mut head = Vec::new();
        let mut b = [0u8];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut b).ok() != Some(1) {
                return String::new();
            }
            head.push(b[0]);
        }
        String::from_utf8_lossy(&head).lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("").to_string()
    }

    fn dressed() -> crate::look::Look {
        crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), true, crate::look::Today { month: 10, day: 19, southern: false })
    }

    /// A window in the theme's colors, as the app paints it, its items' menus wired as the app's.
    pub(crate) fn window() -> AppWindow {
        let ui = AppWindow::new().unwrap();
        dressed().paint(&ui);
        card_menus(&ui, &AppHandle(Weak::new()));
        wear_stage(&ui);
        // A page stands at once: Slint builds a page on its first draw or look, and a test reading it then would
        // read the start of its change of page. That change's own test gives it the core's time.
        ui.global::<Motion>().set_page(0);
        words::bind(ui.global::<crate::L10n>());
        ui
    }

    /// Presses `key` holding `mods`, as the compositor sends them: Control is ⌘ on macOS.
    pub(crate) fn chord(ui: &AppWindow, mods: &[slint::platform::Key], key: impl Into<SharedString>) {
        use slint::platform::WindowEvent::{KeyPressed, KeyReleased};
        let key = key.into();
        for m in mods {
            ui.window().dispatch_event(KeyPressed { text: (*m).into() });
        }
        ui.window().dispatch_event(KeyPressed { text: key.clone() });
        ui.window().dispatch_event(KeyReleased { text: key });
        for m in mods {
            ui.window().dispatch_event(KeyReleased { text: (*m).into() });
        }
    }

    /// What the player and the page are asked to do, as words, for the keys' tests.
    fn heard(ui: &AppWindow) -> Rc<RefCell<Vec<String>>> {
        let heard = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = heard.clone();
        ui.on_go(move |v| seen.borrow_mut().push(format!("go {v:?}")));
        let seen = heard.clone();
        ui.on_toggle(move || seen.borrow_mut().push("toggle".into()));
        let seen = heard.clone();
        ui.on_next(move || seen.borrow_mut().push("next".into()));
        let seen = heard.clone();
        ui.on_previous(move || seen.borrow_mut().push("previous".into()));
        let seen = heard.clone();
        ui.on_seek_by(move |ms| seen.borrow_mut().push(format!("seek {ms}")));
        let seen = heard.clone();
        ui.on_wheel_volume(move |n| seen.borrow_mut().push(format!("volume {n}")));
        let seen = heard.clone();
        ui.on_back(move || seen.borrow_mut().push("back".into()));
        heard
    }

    /// [ and ] step through Home, the Library's sections and Favorites past those the profile lacks, and stop
    /// at the ends; from a page they leave the keys alone.
    #[test]
    fn brackets_step_through_the_sections() {
        let tabs = LibraryTabs { albums: true, songs: true, folders: true, favorites: true, ..Default::default() };
        let on = |view| go_step(&tabs, view, true);
        let back = |view| go_step(&tabs, view, false);
        assert_eq!(on(View::Home), Some(View::Albums), "past All, which the profile lacks");
        assert_eq!(on(View::Albums), Some(View::Songs));
        assert_eq!(on(View::Songs), Some(View::Folders));
        assert_eq!(on(View::Folders), Some(View::Favorites));
        assert_eq!(on(View::Favorites), None, "the last");
        assert_eq!(back(View::Albums), Some(View::Home));
        assert_eq!(back(View::Home), None, "the first");
        assert_eq!(on(View::Page), None);
        assert_eq!(on(View::Downloads), None, "Downloads has no number");
    }

    /// [ and ] step a page's own chips first, as the terminal's do: Search's kinds, the downloads' kinds, the
    /// stats' periods, Settings' categories; at a row's ends they stay, and elsewhere they step the sections.
    #[test]
    fn brackets_step_a_pages_chips() {
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_search_chip_picked(move |i| seen.borrow_mut().push(format!("kind {i}")));
        let seen = heard.clone();
        ui.on_downloads_chip_picked(move |i| seen.borrow_mut().push(format!("downloads {i}")));
        let seen = heard.clone();
        ui.on_stats_period_chosen(move |i| seen.borrow_mut().push(format!("period {i}")));
        let seen = heard.clone();
        ui.on_settings_tab_chosen(move |i| seen.borrow_mut().push(format!("category {i}")));
        let words = |n: usize| ModelRc::new(VecModel::from((0..n).map(|i| SharedString::from(format!("Chip {i}"))).collect::<Vec<_>>()));
        ui.set_search_chips(ModelRc::new(VecModel::from(vec![CountedTab::default(); 4])));
        ui.set_search_chip(1);
        ui.set_downloads_chips(words(3));
        ui.set_downloads_chip(2);
        ui.set_stats_periods(words(3));
        ui.set_stats_period(0);
        ui.set_settings_tabs(words(5));
        ui.set_settings_tab(3);
        ui.set_library_tabs(LibraryTabs { albums: true, artists: true, ..Default::default() });
        ui.show().unwrap();
        for (view, keys) in [(View::Search, ["]", "["]), (View::Downloads, ["]", "["]), (View::Stats, ["[", "]"]), (View::Support, ["]", "["]), (View::Albums, ["]", "["])] {
            ui.set_view(view);
            settled(&ui);
            for key in keys {
                chord(&ui, &[], key);
            }
        }
        assert_eq!(
            *heard.borrow(),
            ["kind 2", "kind 0", "downloads 1", "period 1", "category 4", "category 2", "go Artists", "go Home"],
            "the downloads' last and the stats' first stay"
        );
    }

    /// The page's keys run the shortcuts' table on every platform, not only from the macOS menu bar: search
    /// and a section with Ctrl, the next section with ], seeking, the volume and Next. A section the profile
    /// lacks (Ctrl+2's All) is not gone to; over a dialog only Space answers, and on the sign-in nothing does.
    #[test]
    fn the_keys_run_the_shortcuts() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        ui.set_view(View::Home);
        ui.set_library_tabs(LibraryTabs { albums: true, ..Default::default() });
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[Key::Control], "f");
        chord(&ui, &[Key::Control], "2");
        chord(&ui, &[Key::Control], "3");
        chord(&ui, &[], "]");
        chord(&ui, &[], " ");
        chord(&ui, &[], Key::LeftArrow);
        chord(&ui, &[Key::Shift], Key::RightArrow);
        chord(&ui, &[Key::Control], Key::RightArrow);
        chord(&ui, &[Key::Control], Key::DownArrow);
        chord(&ui, &[Key::Alt], Key::LeftArrow);
        // On macOS the menu bar answers the chords with ⌘ (and page history is ⌘[), so the page leaves them.
        let expected: &[&str] = if cfg!(target_os = "macos") {
            &["go Albums", "toggle", "seek -5000", "seek 30000"]
        } else {
            &["go Search", "go Albums", "go Albums", "toggle", "seek -5000", "seek 30000", "next", "volume -1", "back"]
        };
        assert_eq!(*heard.borrow(), expected);

        heard.borrow_mut().clear();
        ui.set_join_open(true);
        settled(&ui);
        chord(&ui, &[Key::Control], "1");
        chord(&ui, &[], Key::RightArrow);
        chord(&ui, &[], " ");
        assert_eq!(*heard.borrow(), ["toggle"], "over a dialog");
        ui.set_join_open(false);
        settled(&ui);
        chord(&ui, &[], Key::RightArrow);
        assert_eq!(*heard.borrow(), ["toggle", "seek 5000"], "the page has the keys again");

        heard.borrow_mut().clear();
        ui.set_view(View::Login);
        settled(&ui);
        chord(&ui, &[], " ");
        chord(&ui, &[Key::Control], "1");
        assert!(heard.borrow().is_empty(), "the sign-in: {:?}", heard.borrow());
    }

    #[test]
    fn c_shows_the_devices_when_there_are_any() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        ui.set_view(View::Home);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[Key::Shift], "C");
        assert_eq!(ui.get_inspector(), Panel::None, "nothing to play on");
        ui.set_devices_on(true);
        chord(&ui, &[Key::Shift], "C");
        assert_eq!(ui.get_inspector(), Panel::Devices);
        chord(&ui, &[Key::Shift], "Q");
        assert_eq!(ui.get_inspector(), Panel::Queue, "from one panel to another");
        chord(&ui, &[Key::Shift], "C");
        chord(&ui, &[Key::Shift], "C");
        assert_eq!(ui.get_inspector(), Panel::None, "again closes it");
    }

    /// F1 opens the shortcuts sheet, its groups as the table has them, over the page; F1 or Escape closes it,
    /// and the page has the keys again.
    #[test]
    fn f1_shows_the_shortcuts() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        ui.set_view(View::Home);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::F1);
        let shot = settled(&ui);
        assert!(ui.get_shortcuts_open() && ui.get_dialog_open());
        let titles: Vec<String> = ui.get_shortcut_groups().iter().map(|g| g.title.to_string()).collect();
        assert_eq!(titles, ["Controls", "View", "Lists and pages"]);
        assert!(middle(&ui, "Back or forward 5 seconds").is_some(), "its rows show");
        keep_shot(&shot, "keyboard-shortcuts");
        chord(&ui, &[], Key::F1);
        settled(&ui);
        assert!(!ui.get_shortcuts_open(), "F1 again");
        chord(&ui, &[], Key::F1);
        settled(&ui);
        chord(&ui, &[], Key::Escape);
        settled(&ui);
        assert!(!ui.get_shortcuts_open(), "Escape");
        chord(&ui, &[], " ");
        assert_eq!(*heard.borrow(), ["toggle"]);
    }

    /// Keys typed alone are the terminal's, while the page has the keys; in a text field of the page they type
    /// (and Backspace and Escape edit) instead, and once the field lets go they are shortcuts again.
    #[test]
    fn single_keys_are_shortcuts_outside_text_fields() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_toggle_shuffle(move || seen.borrow_mut().push("shuffle".into()));
        let typed = Rc::new(RefCell::new(Vec::new()));
        let seen = typed.clone();
        ui.on_find_edited(move |t| seen.borrow_mut().push(t.to_string()));
        ui.set_library_tabs(LibraryTabs { albums: true, ..Default::default() });
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        ui.set_page_filter_offered(true);
        ui.show().unwrap();
        settled(&ui);
        for key in ["n", "s", "3"] {
            chord(&ui, &[], key);
        }
        chord(&ui, &[], Key::Escape);
        chord(&ui, &[], Key::Backspace);
        assert_eq!(*heard.borrow(), ["next", "shuffle", "go Albums", "back", "back"]);
        chord(&ui, &[Key::Shift], "?");
        settled(&ui);
        assert!(ui.get_shortcuts_open(), "? shows the shortcuts");
        chord(&ui, &[], Key::Escape);
        settled(&ui);
        assert!(!ui.get_shortcuts_open());

        heard.borrow_mut().clear();
        let field = middle(&ui, "Filter").expect("the page's filter field");
        press(ui.window(), field.0, field.1, slint::platform::PointerEventButton::Left);
        settled(&ui);
        chord(&ui, &[], "n");
        chord(&ui, &[], Key::Backspace);
        chord(&ui, &[], Key::Backspace);
        chord(&ui, &[], Key::Escape);
        chord(&ui, &[Key::Control], Key::RightArrow);
        assert!(heard.borrow().is_empty(), "the field's keys: {:?}", heard.borrow());
        assert_eq!(typed.borrow().first().map(String::as_str), Some("n"), "n is typed");
    }

    /// A text field lets go of the keys on Escape, and one that goes with its page leaves none: either way the
    /// page takes them back as the next key comes, and its shortcuts answer again.
    #[test]
    fn the_page_takes_back_the_keys_a_field_leaves() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let typed = Rc::new(RefCell::new(Vec::new()));
        let seen = typed.clone();
        ui.on_find_edited(move |t| seen.borrow_mut().push(t.to_string()));
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        ui.set_page_filter_offered(true);
        ui.show().unwrap();
        settled(&ui);
        // As the compositor does before it hands the window a key.
        let key = |text: &str| {
            take_lost_keys(&ui);
            chord(&ui, &[], text);
        };
        let field = middle(&ui, "Filter").expect("the page's filter field");
        for leave in ["Escape", "the page"] {
            press(ui.window(), field.0, field.1, slint::platform::PointerEventButton::Left);
            settled(&ui);
            key("p");
            assert!(heard.borrow().is_empty(), "typed: {:?}", heard.borrow());
            if leave == "Escape" {
                key(&SharedString::from(Key::Escape));
            } else {
                ui.set_view(View::Albums);
                settled(&ui);
            }
            key("n");
            assert_eq!(*heard.borrow(), ["next"], "after {leave}");
            heard.borrow_mut().clear();
            ui.set_view(View::Page);
            settled(&ui);
        }
        assert_eq!(*typed.borrow(), ["p", "pp"], "the field typed until it let go");
    }

    /// A list's keys: Down chooses the first song and moves on, Enter plays from it, a and A queue it, f
    /// favorites it, End reaches the last, which comes into view, and the Menu key opens its menu; the arrows
    /// still seek. Escape lets go of it, and again goes back.
    #[test]
    fn the_keys_move_in_a_list_of_songs() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_song(move |list, i, id, how| seen.borrow_mut().push(format!("song {list} {i} {id} {how}")));
        let titles: Vec<String> = (1..=60).map(|n| format!("Track {n}")).collect();
        let rows: Vec<SongRow> = titles.iter().enumerate().map(|(i, t)| SongRow { title: t.into(), id: format!("s{i}").into(), index: i as i32, ..Default::default() }).collect();
        ui.set_songs(ModelRc::new(VecModel::from(rows)));
        ui.set_view(View::Songs);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "j");
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 1);
        keep_shot(&settled(&ui), "keys-song-chosen");
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], "a");
        chord(&ui, &[Key::Shift], "A");
        chord(&ui, &[], "f");
        chord(&ui, &[], Key::RightArrow);
        assert_eq!(*heard.borrow(), ["song 1 1 s1 -1", "song 1 1 s1 6", "song 1 1 s1 5", "song 1 1 s1 0", "seek 5000"]);
        chord(&ui, &[], Key::End);
        settled(&ui);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 59);
        // The list draws only the rows in view: the last is drawn once the list scrolled to it.
        let last = middle(&ui, "Track 60").expect("the last row is drawn");
        assert!(last.1 > 0.0 && last.1 < 820.0, "and in the window: {last:?}");
        assert!(middle(&ui, "Track 1").is_none(), "the first went out of view");
        chord(&ui, &[], Key::Menu);
        settled(&ui);
        assert_eq!(i_slint_core::window::WindowInner::from_pub(ui.window()).active_popups().len(), 1, "its menu");
        chord(&ui, &[], Key::Escape);
        settled(&ui);
        heard.borrow_mut().clear();
        chord(&ui, &[], Key::Escape);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), -1, "let go");
        assert!(heard.borrow().is_empty());
        chord(&ui, &[], Key::Escape);
        assert_eq!(*heard.borrow(), ["back"]);

        // A page's songs, each played by its own index.
        heard.borrow_mut().clear();
        let rows: Vec<SongRow> = titles.iter().enumerate().map(|(i, t)| SongRow { title: t.into(), id: format!("s{i}").into(), index: i as i32 + 100, ..Default::default() }).collect();
        ui.set_page_songs(ModelRc::new(VecModel::from(rows)));
        ui.set_page_kind(PageLayout::Album);
        ui.set_view(View::Page);
        settled(&ui);
        chord(&ui, &[], Key::End);
        settled(&ui);
        let last = middle(&ui, "Track 60").expect("the page's last row is drawn");
        assert!(last.1 > 76.0 && last.1 < 820.0 - 96.0, "clear of the pills: {last:?}");
        chord(&ui, &[], Key::Return);
        assert_eq!(*heard.borrow(), ["song 0 159 s59 -1"]);
    }

    /// In a grid of cards the arrows move by a card and by a row once one is chosen (before that, left and
    /// right seek), and Enter opens it as a click does.
    #[test]
    fn the_keys_move_in_a_grid_of_cards() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(format!("open {}", c.title)));
        ui.set_albums(cards((1..=30).map(|n| Card { title: format!("Album {n}").into(), id: format!("a{n}").into(), ..Default::default() })));
        ui.set_view(View::Albums);
        ui.show().unwrap();
        settled(&ui);
        let columns = ui.global::<crate::KeyPick>().get_columns();
        assert!(columns > 2, "{columns} columns");
        chord(&ui, &[], Key::LeftArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::RightArrow);
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 1 + columns);
        keep_shot(&settled(&ui), "keys-card-chosen");
        chord(&ui, &[], Key::LeftArrow);
        chord(&ui, &[], Key::UpArrow);
        chord(&ui, &[], Key::UpArrow);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 0, "the first row stays");
        chord(&ui, &[], Key::Return);
        settled(&ui);
        assert_eq!(*heard.borrow(), ["seek -5000", "open Album 1"]);

        // Away and Back again, as the app's Back does it (`History`): the last card is chosen still, and the
        // grid is scrolled where it was.
        chord(&ui, &[], Key::End);
        settled(&ui);
        let left = Spot::of(&ui);
        assert!(left.scroll > 0.0 && left.chosen == Some(29), "{left:?}");
        ui.set_view(View::Artists);
        Spot::default().start(&ui);
        settled(&ui);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), -1, "another page starts with nothing chosen");
        ui.set_view(View::Albums);
        left.start(&ui);
        settled(&ui);
        assert_eq!(Spot::of(&ui), left, "back where it was left");
    }

    /// `/` takes the list's Find field (and from it, searches); Down there, or Enter, goes on to the first of
    /// what it found, where the keys move on.
    #[test]
    fn find_leads_down_to_its_list() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_find_edited(move |t| seen.borrow_mut().push(format!("find {t}")));
        ui.set_library_tabs(LibraryTabs { albums: true, ..Default::default() });
        ui.set_albums(cards((1..=30).map(|n| Card { title: format!("Album {n}").into(), id: format!("a{n}").into(), ..Default::default() })));
        ui.set_view(View::Albums);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], "/");
        chord(&ui, &[], "j");
        assert_eq!(*heard.borrow(), ["find j"], "/ took the field, where j is typed");
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 0, "down: the first album");
        chord(&ui, &[], "j");
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), ui.global::<crate::KeyPick>().get_columns(), "the keys move in the grid");
        chord(&ui, &[], "/");
        chord(&ui, &[], Key::Return);
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 0, "Enter: the first again");
        chord(&ui, &[], "/");
        chord(&ui, &[], "/");
        assert_eq!(heard.borrow().last().map(String::as_str), Some("find j/"), "from the field, / is typed");
        if !cfg!(target_os = "macos") {
            chord(&ui, &[Key::Control], "f");
            assert_eq!(heard.borrow().last().map(String::as_str), Some("go Search"), "and Ctrl+F searches");
        }
    }

    /// The search's All: the top result, the songs, then a shelf of each kind, each opened or played as a click
    /// does; down from the search field leads into them.
    #[test]
    fn the_keys_move_through_what_search_found() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_song(move |list, i, id, how| seen.borrow_mut().push(format!("song {list} {i} {id} {how}")));
        let seen = heard.clone();
        ui.on_search_top_open(move || seen.borrow_mut().push("top".into()));
        let seen = heard.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(format!("open {}", c.title)));
        ui.set_view(View::Search);
        ui.set_search_picked(-1);
        ui.set_search_has_top(true);
        ui.set_search_top(Card { title: "Alpha Waves".into(), kind: 1, ..Default::default() });
        ui.set_search_songs(song_rows(&["One", "Two", "Three"]));
        ui.set_search_albums(cards((1..=12).map(|n| Card { title: format!("Album {n}").into(), id: format!("a{n}").into(), ..Default::default() })));
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], "a");
        for _ in 0..2 {
            chord(&ui, &[], Key::DownArrow);
        }
        let pick = ui.global::<crate::KeyPick>();
        assert_eq!((pick.get_section(), pick.get_at()), (2, 0), "down past the songs, the first album");
        for _ in 0..9 {
            chord(&ui, &[], Key::RightArrow);
        }
        settled(&ui);
        let tenth = middle(&ui, "Album 10").expect("the shelf scrolled to the tenth");
        assert!(tenth.0 > 0.0 && tenth.0 < 1280.0, "in the window: {tenth:?}");
        keep_shot(&settled(&ui), "keys-search-chosen");
        chord(&ui, &[], Key::Return);
        assert_eq!(*heard.borrow(), ["top", "song 2 1  -1", "song 2 1  6", "open Album 10"], "the second song (the helper gives no ids)");
    }

    #[test]
    fn home_filters_appear_only_when_offered_and_all_clears_the_choice() {
        use i_slint_backend_testing::ElementHandle;
        let rig = super::search_tests::rig(900.0, 540.0, false);
        let ui = &rig.ui;
        rig.top.set_view(View::Home);
        page_shortcuts(ui);
        ui.set_view(View::Home);
        ui.set_greeting("Listen now".into());
        ui.set_picks_loaded(true);
        let shelf = Shelf { title: "Quick picks".into(), loaded: true, shape: ShelfShape::Cards,
            cards: cards(super::search_tests::fixture("first").albums.iter().map(album_card)) };
        ui.set_shelves(ModelRc::new(VecModel::from(vec![shelf])));
        let chip = |name| ElementHandle::find_by_accessible_label(ui, name).find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab));
        rig.shot("home-no-filters");
        assert!(chip("Lo-fi").is_none());
        let weak = ui.as_weak();
        ui.on_home_filter_picked(move |at| weak.unwrap().set_home_filter(at));
        ui.set_home_filters(strings(&["All", "Lo-fi", "Focus", "Chill", "Workout", "Energize", "Relax", "Sleep", "Commute", "Party"]));
        rig.shot("home-all");
        click_middle(ui, &chip("Lo-fi").expect("the second filter"));
        assert_eq!(ui.get_home_filter(), 1);
        rig.shot("home-lofi");
        click_middle(ui, &chip("All").expect("the first filter"));
        assert_eq!(ui.get_home_filter(), 0);
        chord(ui, &[], "]");
        assert_eq!(ui.get_home_filter(), 1);
        chord(ui, &[], "[");
        assert_eq!(ui.get_home_filter(), 0);
        ui.set_home_filters(ModelRc::default());
        rig.settle();
        assert!(chip("Lo-fi").is_none());
    }

    /// Home: For you, then a shelf at a time; Enter opens a mix or a card.
    #[test]
    fn the_keys_move_through_home() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_open_mix(move |id| seen.borrow_mut().push(format!("mix {id}")));
        let seen = heard.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(format!("open {}", c.title)));
        let seen = heard.clone();
        ui.on_home_song(move |shelf, at, how| seen.borrow_mut().push(format!("home {shelf} {at} {how}")));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.set_picks(ModelRc::new(VecModel::from((1..=8).map(|n| crate::Pick { id: format!("m{n}").into(), title: format!("Mix {n}").into(), ..Default::default() }).collect::<Vec<_>>())));
        let shelf = |title: &str, shape, n| Shelf { title: title.into(), loaded: true, shape, cards: cards((1..=n).map(|i| Card { title: format!("{title} {i}").into(), id: format!("{title}{i}").into(), kind: if shape == ShelfShape::Songs { 3 } else { 0 }, ..Default::default() })) };
        ui.set_shelves(ModelRc::new(VecModel::from(vec![shelf("Recent", ShelfShape::Cards, 10), shelf("Tracks", ShelfShape::Songs, 9)])));
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        // The last mix starts outside the window. It must be reachable on the shelf itself.
        for _ in 1..8 { chord(&ui, &[], Key::RightArrow); }
        settled(&ui);
        let last = middle(&ui, "Mix 8").expect("the last mix is drawn");
        assert!(last.0 > 0.0 && last.0 < 1280.0);
        chord(&ui, &[], Key::Return);
        for _ in 2..8 { chord(&ui, &[], Key::LeftArrow); }
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[Key::Shift], "A");
        settled(&ui);
        let row = middle(&ui, "Tracks 5").expect("the songs' shelf is drawn");
        assert!(row.1 > 0.0 && row.1 < 820.0, "and in the window: {row:?}");
        assert_eq!(*heard.borrow(), ["mix m8", "mix m2", "open Recent 2", "home 1 4 5"], "the songs' second column, its second song");

        ui.window().set_size(slint::LogicalSize::new(1000.0, 820.0));
        ui.set_inspector(Panel::Queue);
        settled(&ui);
        let picked = middle(&ui, "Tracks 5").expect("the selected song stays visible");
        assert!(picked.0 > 0.0 && picked.0 < 648.0, "the only column shows the keyboard choice: {picked:?}");
    }

    /// Every page the keys move in answers them alike: ↓ chooses the first row and End the last, each drawn
    /// as the one selected and in the window; Escape lets go. A page added to `Keyed::of` belongs here.
    #[test]
    fn every_list_answers_the_keys_alike() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        heard(&ui);
        let many = |what: &str, kind: i32| cards((1..=60).map(|n| Card { title: format!("{what} {n}").into(), id: format!("{what}{n}").into(), kind, ..Default::default() }));
        let songs = |n: usize| song_rows(&(1..=n).map(|i| format!("Song {i}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
        ui.set_songs(songs(80));
        ui.set_page_kind(PageLayout::List);
        ui.set_page_songs(songs(80));
        ui.set_search_songs(songs(5));
        ui.set_search_has_top(true);
        ui.set_search_top(Card { title: "Alpha Waves".into(), kind: 1, ..Default::default() });
        ui.set_search_albums(many("Found", 0));
        ui.set_search_artists(many("Singer", 1));
        ui.set_search_playlists(many("List", 2));
        ui.set_library_shelves(ModelRc::new(VecModel::from(vec![Shelf { title: "Albums".into(), loaded: true, shape: ShelfShape::Cards, cards: many("Kept", 0) }])));
        ui.set_shelf_cards(many("Fed", 0));
        ui.set_albums(many("Album", 0));
        ui.set_artists(many("Artist", 1));
        ui.set_playlists(many("Playlist", 2));
        ui.set_genres(many("Genre", 6));
        ui.set_decades(ModelRc::new(VecModel::from((0..12).map(|i| crate::DecadeLine { start: 2020 - 10 * i, name: format!("{}s", 2020 - 10 * i).into(), count: 1 }).collect::<Vec<_>>())));
        ui.set_picks_loaded(true);
        ui.set_picks(ModelRc::new(VecModel::from((1..=4).map(|n| crate::Pick { id: format!("m{n}").into(), title: format!("Mix {n}").into(), ..Default::default() }).collect::<Vec<_>>())));
        let shelf = |title: &str, shape, n| Shelf { title: title.into(), loaded: true, shape, cards: cards((1..=n).map(|i| Card { title: format!("{title} {i}").into(), id: format!("{title}{i}").into(), kind: if shape == ShelfShape::Songs { 3 } else { 0 }, ..Default::default() })) };
        ui.set_shelves(ModelRc::new(VecModel::from((0..6).map(|i| shelf(&format!("Shelf{i}"), if i % 2 == 0 { ShelfShape::Cards } else { ShelfShape::Songs }, 9)).collect::<Vec<_>>())));
        let node = |i: usize| crate::FolderNode { id: format!("f{i}").into(), name: format!("Folder {i}").into(), ..Default::default() };
        ui.set_folder_tree(ModelRc::new(VecModel::from((0..40).map(node).collect::<Vec<_>>())));
        ui.show().unwrap();
        let selected = |ui: &AppWindow| {
            i_slint_backend_testing::ElementQuery::from_root(ui)
                .match_predicate(|e| e.accessible_item_selected() == Some(true))
                .find_all()
                .into_iter()
                .filter(|e| e.is_valid() && e.size().height > 0.0)
                .map(|e| (e.absolute_position().y, e.absolute_position().y + e.size().height))
                .collect::<Vec<_>>()
        };
        let pages = [
            (View::Songs, -1),
            (View::Favorites, -1),
            (View::History, -1),
            (View::Downloads, -1),
            (View::Page, -1),
            (View::Search, -1),
            (View::Search, 0),
            (View::Search, 1),
            (View::Search, 2),
            (View::Search, 3),
            (View::All, -1),
            (View::Shelf, -1),
            (View::Albums, -1),
            (View::Artists, -1),
            (View::Playlists, -1),
            (View::Home, -1),
            (View::Genres, -1),
            (View::Decades, -1),
            (View::Folders, -1),
        ];
        for (view, picked) in pages {
            ui.set_view(view);
            ui.set_search_picked(picked);
            ui.set_downloads_picked(picked);
            crate::keyed::unchoose(&ui);
            settled(&ui);
            assert!(crate::keyed::Keyed::of(&ui).is_some(), "{view:?} {picked}: the keys move in it");
            for (key, what) in [(Key::DownArrow, "the first"), (Key::End, "the last")] {
                chord(&ui, &[], key);
                settled(&ui);
                let shown = selected(&ui);
                assert_eq!(shown.len(), 1, "{view:?} {picked}: {what} drawn as the one selected: {shown:?}");
                let (top, foot) = shown[0];
                if matches!(view, View::Favorites | View::Downloads) {
                    let player = 820.0 - ui.global::<crate::Chrome>().get_bottom_room();
                    assert!(top >= ui.global::<crate::Frame>().get_head_end() && foot <= player, "{view:?}: {what} between the title and player");
                }
                assert!(top >= 0.0 && foot <= 820.0, "{view:?} {picked}: {what} in the window: {top}..{foot}");
            }
            chord(&ui, &[], Key::Escape);
            settled(&ui);
            assert_eq!(selected(&ui), [], "{view:?} {picked}: Escape lets go");
        }
    }

    /// Down from the row before a shorter last one goes to its last card, from a column past its end too.
    #[test]
    fn down_reaches_a_shorter_last_row() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let albums = |n: i32| cards((1..=n).map(|i| Card { title: format!("Album {i}").into(), id: format!("a{i}").into(), ..Default::default() }));
        ui.set_albums(albums(30));
        ui.set_view(View::Albums);
        ui.show().unwrap();
        settled(&ui);
        let pick = ui.global::<crate::KeyPick>();
        let columns = pick.get_columns();
        // Two whole rows and one card under them.
        ui.set_albums(albums(2 * columns + 1));
        settled(&ui);
        pick.set_at(2 * columns - 1);
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(pick.get_at(), 2 * columns, "the last row's only card");
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(pick.get_at(), 2 * columns, "the last row stays");
        pick.set_at(columns - 1);
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(pick.get_at(), 2 * columns - 1, "a whole row below: straight down");
    }

    /// A menu the keys open lights its first line; up and down light another, Enter does it, and Escape or
    /// Backspace closes the menu.
    #[test]
    fn the_keys_move_in_a_menu() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_song(move |list, i, id, how| seen.borrow_mut().push(format!("song {list} {i} {id} {how}")));
        ui.on_song_menu(|_, _, _| {
            let line = |title: &str, kind, place| SongGo { title: title.into(), kind, place, enabled: true, ..Default::default() };
            ModelRc::new(VecModel::from(vec![line("Play next", 5, SongPlace::Main), line("Add to queue", 6, SongPlace::Main), line("Favorite", 0, SongPlace::Title)]))
        });
        let seen = heard.clone();
        ui.on_queue_card(move |kind, id, _, _, next| seen.borrow_mut().push(format!("queue {kind} {id} {next}")));
        let main = ui.as_weak();
        ui.global::<crate::Go>().on_card_menu(move |card, picture, x, y| main.unwrap().invoke_card_menu_at(card, picture, x, y));
        let rows: Vec<SongRow> = ["One", "Two"].iter().enumerate().map(|(i, t)| SongRow { title: (*t).into(), id: format!("s{i}").into(), index: i as i32, ..Default::default() }).collect();
        ui.set_songs(ModelRc::new(VecModel::from(rows)));
        ui.set_view(View::Songs);
        ui.show().unwrap();
        settled(&ui);
        let popups = || i_slint_core::window::WindowInner::from_pub(ui.window()).active_popups().len();
        let lit = || ui.global::<crate::MenuKeys>().get_at();
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "m");
        settled(&ui);
        assert_eq!((popups(), lit()), (1, 0), "the song's menu, Play lit");
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        assert_eq!(lit(), 2, "Play, then its two rows; the favorite in its head is not a row");
        keep_shot(&settled(&ui), "keys-menu-lit");
        chord(&ui, &[], Key::UpArrow);
        chord(&ui, &[], Key::Return);
        settled(&ui);
        assert_eq!(*heard.borrow(), ["song 1 0 s0 5"], "Enter did Play next, and not the list's");
        assert_eq!(popups(), 0, "and closed the menu");
        chord(&ui, &[], "m");
        settled(&ui);
        chord(&ui, &[], Key::Backspace);
        settled(&ui);
        assert_eq!(popups(), 0, "Backspace closes it");
        assert_eq!(heard.borrow().len(), 1, "and goes nowhere: {:?}", heard.borrow());

        ui.set_albums(cards((1..=4).map(|n| Card { title: format!("Album {n}").into(), id: format!("a{n}").into(), ..Default::default() })));
        ui.set_view(View::Albums);
        Spot::default().start(&ui);
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "m");
        settled(&ui);
        assert_eq!((popups(), lit()), (1, 0), "the album's menu");
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        settled(&ui);
        assert_eq!(heard.borrow().last().map(String::as_str), Some("queue 0 a1 false"), "Add to queue");
        chord(&ui, &[], "m");
        settled(&ui);
        chord(&ui, &[], Key::Escape);
        settled(&ui);
        assert_eq!(popups(), 0, "Escape closes it");
        assert_eq!(ui.global::<crate::KeyPick>().get_at(), 0, "and leaves the album chosen");
    }

    /// x plays the card chosen and X shuffles it, a and A queue it; with nothing chosen on a page, x and X are
    /// its Play and Shuffle.
    #[test]
    fn x_plays_what_is_chosen() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_play_card(move |kind, id, _, _, shuffle| seen.borrow_mut().push(format!("play {kind} {id} {shuffle}")));
        let seen = heard.clone();
        ui.on_queue_card(move |kind, id, _, _, next| seen.borrow_mut().push(format!("queue {kind} {id} {next}")));
        let seen = heard.clone();
        ui.on_play_page(move |shuffle| seen.borrow_mut().push(format!("page {shuffle}")));
        let seen = heard.clone();
        ui.on_song(move |list, i, _, how| seen.borrow_mut().push(format!("song {list} {i} {how}")));
        ui.set_albums(cards((1..=6).map(|n| Card { title: format!("Album {n}").into(), id: format!("a{n}").into(), ..Default::default() })));
        ui.set_view(View::Albums);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], "x");
        assert!(heard.borrow().is_empty(), "nothing chosen, and no page: {:?}", heard.borrow());
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "x");
        chord(&ui, &[Key::Shift], "X");
        chord(&ui, &[], "a");
        chord(&ui, &[Key::Shift], "A");
        assert_eq!(*heard.borrow(), ["play 0 a1 false", "play 0 a1 true", "queue 0 a1 false", "queue 0 a1 true"]);

        heard.borrow_mut().clear();
        ui.set_page_songs(song_rows(&["One", "Two"]));
        ui.set_page_kind(PageLayout::Album);
        ui.set_view(View::Page);
        Spot::default().start(&ui);
        settled(&ui);
        chord(&ui, &[], "x");
        chord(&ui, &[Key::Shift], "X");
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "x");
        assert_eq!(*heard.borrow(), ["page false", "page true", "song 0 0 -1"], "the page, then its song chosen");
    }

    /// The artists' column: Enter shows the artist's releases beside it and leads the keys to them, where Enter
    /// opens an album; ← returns to the artist, where Enter again opens its page (a click and a double click).
    #[test]
    fn enter_on_an_artist_leads_to_its_albums() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_choose_artist(move |id, _| seen.borrow_mut().push(format!("choose {id}")));
        let seen = heard.clone();
        ui.on_open_artist(move |c| seen.borrow_mut().push(format!("open {}", c.id)));
        let seen = heard.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(format!("album {}", c.id)));
        ui.set_artists(cards((1..=40).map(|n| Card { title: format!("Artist {n}").into(), id: format!("ar{n}").into(), kind: 1, ..Default::default() })));
        ui.set_view(View::Artists);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        // The app shows the artist's releases beside.
        ui.set_artist_chosen("ar2".into());
        let shelf = |title: &str, n: usize| Shelf { title: title.into(), loaded: true, shape: ShelfShape::Cards, cards: cards((1..=n).map(|i| Card { title: format!("{title} {i}").into(), id: format!("{title}{i}").into(), ..Default::default() })) };
        ui.set_artist_shelves(ModelRc::new(VecModel::from(vec![shelf("Album", 5), shelf("Single", 2)])));
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        let pick = ui.global::<crate::KeyPick>();
        assert_eq!((pick.get_section(), pick.get_at()), (1, 0), "the first album");
        keep_shot(&settled(&ui), "keys-artist-albums");
        chord(&ui, &[], Key::RightArrow);
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::LeftArrow);
        chord(&ui, &[], Key::LeftArrow);
        assert_eq!((pick.get_section(), pick.get_at()), (0, 1), "back on the artist shown");
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::RightArrow);
        assert_eq!(*heard.borrow(), ["choose ar2", "album Album2", "open ar2", "seek 5000"]);
        chord(&ui, &[], Key::End);
        settled(&ui);
        let last = middle(&ui, "Artist 40").expect("the last is drawn");
        assert!(last.1 > 0.0 && last.1 < 820.0, "in the window: {last:?}");
    }

    /// The genres and the decades: the keys move down them, Enter opens one, and x plays a genre as its menu does;
    /// the last comes into view. A decade has no menu, and ← seeks beside them as beside songs.
    #[test]
    fn the_keys_move_through_genres_and_decades() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_open_genre(move |id| seen.borrow_mut().push(format!("genre {id}")));
        let seen = heard.clone();
        ui.on_open_decade(move |start| seen.borrow_mut().push(format!("decade {start}")));
        let seen = heard.clone();
        ui.on_play_card(move |kind, id, _, _, shuffle| seen.borrow_mut().push(format!("play {kind} {id} {shuffle}")));
        ui.set_genres(cards((1..=60).map(|n| Card { title: format!("Genre {n}").into(), id: format!("g{n}").into(), kind: 6, ..Default::default() })));
        ui.set_decades(ModelRc::new(VecModel::from(vec![crate::DecadeLine { start: 2020, name: "2020s".into(), count: 3 }, crate::DecadeLine { start: 2010, name: "2010s".into(), count: 2 }])));
        ui.set_view(View::Genres);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], "x");
        assert_eq!(*heard.borrow(), ["genre g2", "play 6 g2 false"]);
        chord(&ui, &[], Key::End);
        keep_shot(&settled(&ui), "keys-genres");
        let last = middle(&ui, "Genre 60").expect("the last is drawn");
        assert!(last.1 > 0.0 && last.1 < 820.0, "in the window: {last:?}");

        heard.borrow_mut().clear();
        ui.set_view(View::Decades);
        ui.global::<crate::KeyPick>().set_at(-1);
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], "m");
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::LeftArrow);
        assert_eq!(*heard.borrow(), ["decade 2010", "seek -5000"]);
    }

    /// The folders' explorer with the keys: ↓ into the tree, → opens a folder, Enter shows it and leads the
    /// keys to it, where Enter opens a subfolder or plays a song, and ← returns to the tree.
    #[test]
    fn the_keys_move_through_folders() {
        use slint::platform::Key;
        let ui = shown_window(1280.0, 820.0);
        page_shortcuts(&ui);
        let heard = heard(&ui);
        let seen = heard.clone();
        ui.on_toggle_folder(move |id, _| seen.borrow_mut().push(format!("fold {id}")));
        let seen = heard.clone();
        ui.on_choose_folder(move |id, _| seen.borrow_mut().push(format!("choose {id}")));
        let seen = heard.clone();
        ui.on_open_subfolder(move |id, _| seen.borrow_mut().push(format!("open {id}")));
        let seen = heard.clone();
        ui.on_song(move |list, at, _, how| seen.borrow_mut().push(format!("song {list} {at} {how}")));
        let node = |id: &str, depth, has_children, expanded| crate::FolderNode { id: id.into(), name: id.into(), depth, has_children, expanded, ..Default::default() };
        let tree = |nodes: Vec<crate::FolderNode>| ModelRc::new(VecModel::from(nodes));
        ui.set_folder_tree(tree(vec![node("A", 0, true, false), node("B", 0, false, false)]));
        ui.set_view(View::Folders);
        ui.show().unwrap();
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::RightArrow);
        // The app opens A beside its subfolder.
        ui.set_folder_tree(tree(vec![node("A", 0, true, true), node("A1", 1, false, false), node("B", 0, false, false)]));
        chord(&ui, &[], Key::RightArrow);
        chord(&ui, &[], Key::Return);
        ui.set_folder_tree(tree(vec![node("A", 0, true, true), crate::FolderNode { selected: true, ..node("A1", 1, false, false) }, node("B", 0, false, false)]));
        ui.set_folder_chosen("A1".into());
        ui.set_folder_children(cards(std::iter::once(Card { id: "A1a".into(), title: "A1a".into(), ..Default::default() })));
        ui.set_folder_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        settled(&ui);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        chord(&ui, &[], Key::DownArrow);
        keep_shot(&settled(&ui), "keys-folders-song");
        chord(&ui, &[], Key::Return);
        chord(&ui, &[], Key::UpArrow);
        chord(&ui, &[], Key::UpArrow);
        chord(&ui, &[], Key::Return);
        assert_eq!(*heard.borrow(), ["fold A", "choose A1", "song 6 1 -1", "open A1a"]);
        chord(&ui, &[], Key::LeftArrow);
        let pick = ui.global::<crate::KeyPick>();
        assert_eq!((pick.get_section(), pick.get_at()), (0, 1), "back on the folder shown in the tree");
        keep_shot(&settled(&ui), "keys-folders-tree");
        chord(&ui, &[], Key::LeftArrow);
        assert_eq!(pick.get_at(), 0, "out to A");
    }

    #[test]
    fn download_refreshes_pause_off_screen() {
        i_slint_backend_testing::init_no_event_loop();
        let timer = Timer::default();
        let paints = Rc::new(std::cell::Cell::new(0));
        for (visible, working, expected) in [(true, true, 1), (false, true, 1), (true, true, 2), (true, false, 2)] {
            let count = paints.clone();
            progress_timer(&timer, visible, working, move || count.set(count.get() + 1));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            assert_eq!(paints.get(), expected);
        }
    }

    /// Back, from the mouse, takes one step out of what is shown: Now Playing, the first run's screens and
    /// the sign-in pages before the pages; Forward moves only among the pages.
    #[test]
    fn the_mouse_steps_out_of_what_is_shown_first() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, ..Default::default() },
        ))).unwrap();
        type Show = fn(&AppWindow);
        let shown: [(&str, Show, &str); 7] = [
            ("a page", |ui| ui.set_view(View::Page), "back"),
            ("a tab", |ui| ui.set_view(View::Albums), "back"),
            ("Now Playing over a page", |ui| {
                ui.set_view(View::Page);
                ui.set_full_player(true);
            }, "Now Playing closed"),
            ("the first run's second question over Home", |ui| {
                ui.set_setup_open(true);
                ui.set_setup_at(1);
            }, "setup-back"),
            ("the first run's sign-in step", |ui| {
                ui.set_welcome_signing(true);
                ui.set_welcome_can_back(true);
            }, "welcome-back"),
            ("a profile's Edit page", |ui| {
                ui.set_view(View::Login);
                ui.set_login_editing(true);
            }, "cancel-login"),
            ("a new profile's form", |ui| {
                ui.set_view(View::Login);
                ui.set_login_adding(true);
            }, "provider-again"),
        ];
        for (what, show, step) in shown {
            let ui = AppWindow::new().unwrap();
            show(&ui);
            {
                let mut history = History::default();
                assert!(can_swipe(&ui, &history, false), "{what}");
                assert!(!can_swipe(&ui, &history, true), "nothing ahead");
                history.up(Where::View(View::Songs), Spot::default());
                assert_eq!(can_swipe(&ui, &history, true), step == "back", "{what}");
                ui.set_ask_open(true);
                assert!(!can_swipe(&ui, &history, false) && !can_swipe(&ui, &history, true), "dialog over {what}");
                ui.set_ask_open(false);
            }
            let did = Rc::new(RefCell::new(Vec::<String>::new()));
            let seen = did.clone();
            ui.on_back(move || seen.borrow_mut().push("back".into()));
            let seen = did.clone();
            ui.on_forward(move || seen.borrow_mut().push("forward".into()));
            let seen = did.clone();
            ui.on_setup_back(move || seen.borrow_mut().push("setup-back".into()));
            let seen = did.clone();
            ui.on_welcome_back(move || seen.borrow_mut().push("welcome-back".into()));
            let seen = did.clone();
            ui.on_cancel_login(move || seen.borrow_mut().push("cancel-login".into()));
            let seen = did.clone();
            ui.on_setting_action(move |name| seen.borrow_mut().push(name.into()));
            let full = ui.get_full_player();
            ui.invoke_forward_step();
            let forward = did.borrow_mut().drain(..).collect::<Vec<_>>();
            ui.invoke_back_step();
            if full && !ui.get_full_player() {
                did.borrow_mut().push("Now Playing closed".into());
            }
            assert_eq!(*did.borrow(), [step], "{what}");
            assert_eq!(forward, if step == "back" { vec!["forward"] } else { vec![] }, "{what}: forward");
        }
    }

    /// With nothing before it, Back leads up to what holds the view: Settings' pages to Settings, the stats to
    /// History, an import to Playlists, the rest to Home, and from Home nowhere.
    #[test]
    fn back_leads_up_with_nothing_before() {
        let steps = [
            (View::Equalizer, Some(View::Settings)),
            (View::Support, Some(View::Settings)),
            (View::Licences, Some(View::Settings)),
            (View::HomeRows, Some(View::Settings)),
            (View::Stats, Some(View::History)),
            (View::Import, Some(View::Playlists)),
            (View::Settings, Some(View::Home)),
            (View::Page, Some(View::Home)),
            (View::Albums, Some(View::Home)),
            (View::Downloads, Some(View::Home)),
            (View::Home, None),
        ];
        for (view, to) in steps {
            assert_eq!(up_from(view), to, "{view:?}");
        }
    }

    /// A right press on every kind of place an album, artist, playlist or mix is drawn opens its menu, the same
    /// one (`Go.card-menu`) wherever it is: its cards, a page's own head, a link naming it.
    #[test]
    fn a_right_press_on_any_item_opens_its_menu() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let card = |kind: i32, id: &str| Card { id: id.into(), title: format!("Title {id}").into(), kind, ..Default::default() };
        let shelf = |c: Card| Shelf { loaded: true, cards: cards([c].into_iter()), ..Default::default() };
        let row = |album: &str, artist: &str| SongRow { title: "Song".into(), album: format!("Album {album}").into(), album_id: album.into(), artist: format!("Artist {artist}").into(), artist_id: artist.into(), ..Default::default() };
        let rows = |r: SongRow| ModelRc::new(VecModel::from(vec![r]));
        type Find = fn(&AppWindow) -> Vec<ElementHandle>;
        type Show = Box<dyn Fn(&AppWindow)>;
        let cards_drawn: Find = |ui| ElementHandle::find_by_element_type_name(ui, "CardView").collect();
        let places: Vec<(&str, Show, Find, (i32, &str))> = vec![
            ("a Home shelf", Box::new(move |ui| {
                ui.set_view(View::Home);
                ui.set_picks_loaded(true);
                ui.set_shelves(ModelRc::new(VecModel::from(vec![shelf(card(0, "a1"))])));
            }), cards_drawn, (0, "a1")),
            ("For you on Home", Box::new(|ui| {
                ui.set_view(View::Home);
                ui.set_picks_loaded(true);
                ui.set_picks(ModelRc::new(VecModel::from(vec![crate::Pick { id: "m1".into(), title: "Mix".into(), ..Default::default() }])));
            }), |ui| ElementHandle::find_by_element_type_name(ui, "PickCard").collect(), (4, "m1")),
            ("the albums' grid", Box::new(move |ui| {
                ui.set_view(View::Albums);
                ui.set_albums(cards([card(0, "a2")].into_iter()));
            }), cards_drawn, (0, "a2")),
            ("an artist page's releases", Box::new(move |ui| {
                ui.set_view(View::Page);
                ui.set_page_kind(PageLayout::Artist);
                ui.set_page_shelves(ModelRc::new(VecModel::from(vec![shelf(card(0, "a3"))])));
            }), cards_drawn, (0, "a3")),
            ("an album page's cover", Box::new(|ui| {
                ui.set_view(View::Page);
                ui.set_page_kind(PageLayout::Album);
                ui.set_page_id("a4".into());
                ui.set_page_title("Title a4".into());
            }), |ui| ElementHandle::find_by_element_id(ui, "AppWindow::head-art").collect(), (0, "a4")),
            ("a playlist page's cover", Box::new(|ui| {
                ui.set_view(View::Page);
                ui.set_page_kind(PageLayout::List);
                ui.set_page_id("p1".into());
            }), |ui| ElementHandle::find_by_element_id(ui, "AppWindow::head-art").collect(), (2, "p1")),
            ("a mix page's cover", Box::new(|ui| {
                ui.set_view(View::Page);
                ui.set_page_kind(PageLayout::List);
                ui.set_page_mix(true);
                ui.set_page_id("m2".into());
            }), |ui| ElementHandle::find_by_element_id(ui, "AppWindow::head-art").collect(), (4, "m2")),
            ("an artist page's name", Box::new(|ui| {
                ui.set_view(View::Page);
                ui.set_page_kind(PageLayout::Artist);
                ui.set_page_id("ar1".into());
                ui.set_page_title("Artist".into());
            }), |ui| ElementHandle::find_by_element_id(ui, "AppWindow::artist-name").collect(), (1, "ar1")),
            ("the artists' list", Box::new(move |ui| {
                ui.set_view(View::Artists);
                ui.set_artists(cards([card(1, "ar2")].into_iter()));
            }), |ui| ElementHandle::find_by_accessible_label(ui, "Title ar2").collect(), (1, "ar2")),
            ("a search's albums", Box::new(move |ui| {
                ui.set_view(View::Search);
                ui.set_search_albums(cards([card(0, "a5")].into_iter()));
            }), cards_drawn, (0, "a5")),
            ("the favorites' albums", Box::new(move |ui| {
                ui.set_view(View::Favorites);
                ui.set_favorite_albums(cards([card(0, "a6")].into_iter()));
            }), cards_drawn, (0, "a6")),
            ("a song row's album", Box::new(move |ui| {
                ui.set_view(View::Songs);
                ui.set_songs(rows(row("a7", "ar3")));
            }), |ui| ElementHandle::find_by_accessible_label(ui, "Album a7").collect(), (0, "a7")),
            ("a song row's artist", Box::new(move |ui| {
                ui.set_view(View::Songs);
                ui.set_songs(rows(row("a8", "ar4")));
            }), |ui| ElementHandle::find_by_accessible_label(ui, "Artist ar4").collect(), (1, "ar4")),
            ("a queue row's album", Box::new(move |ui| {
                ui.set_has_song(true);
                ui.set_inspector(Panel::Queue);
                ui.set_queue(rows(row("a9", "ar5")));
            }), |ui| ElementHandle::find_by_accessible_label(ui, "Album a9").collect(), (0, "a9")),
            ("Now Playing's album", Box::new(|ui| {
                ui.set_has_song(true);
                ui.set_full_player(true);
                ui.set_now_album("Album a10".into());
                ui.set_now_album_id("a10".into());
            }), |ui| ElementHandle::find_by_accessible_label(ui, "Album a10").collect(), (0, "a10")),
        ];
        for (place, show, find, (kind, id)) in places {
            let ui = window();
            ui.window().set_size(slint::PhysicalSize::new(1280, 820));
            show(&ui);
            let asked = Rc::new(RefCell::new(Vec::new()));
            let (seen, main) = (asked.clone(), ui.as_weak());
            ui.global::<crate::Go>().on_card_menu(move |c, picture, x, y| {
                seen.borrow_mut().push((c.kind, c.id.to_string()));
                main.unwrap().invoke_card_menu_at(c, picture, x, y);
            });
            ui.show().unwrap();
            let settle = || {
                for _ in 0..2 {
                    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                    slint::platform::update_timers_and_animations();
                    ui.window().take_snapshot().unwrap();
                }
            };
            settle();
            let drawn: Vec<ElementHandle> = find(&ui).into_iter().filter(|e| e.size().width > 0.0 && e.computed_opacity() > 0.0).collect();
            let at = drawn.first().unwrap_or_else(|| panic!("{place}: not drawn"));
            let (p, size) = (at.absolute_position(), at.size());
            press(ui.window(), p.x + size.width.min(40.0) / 2.0, p.y + size.height.min(40.0) / 2.0, slint::platform::PointerEventButton::Right);
            assert_eq!(*asked.borrow(), [(kind, id.to_string())], "{place}");
            assert_eq!((ui.get_menu_card().kind, ui.get_menu_card().id.as_str()), (kind, id), "{place}: the menu open");
            if let Some(dir) = std::env::var_os("NORI_DESKTOP_SHOTS").filter(|_| ["the albums' grid", "an album page's cover"].contains(&place)) {
                for (name, dark) in [("day", false), ("night", true)] {
                    crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), dark, crate::look::Today { month: 11, day: 26, southern: false }).paint(&ui);
                    settle();
                    let shot = ui.window().take_snapshot().unwrap();
                    let mut ppm = format!("P6 {} {} 255\n", shot.width(), shot.height()).into_bytes();
                    ppm.extend(shot.as_bytes().chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
                    let file = format!("{}-{name}.ppm", if place.contains("grid") { "grid" } else { "album-head" });
                    let _ = std::fs::write(std::path::Path::new(&dir).join(file), ppm);
                }
            }
            ui.hide().unwrap();
        }
    }

    #[test]
    fn back_from_an_album_retraces_the_artist_then_now_playing() {
        let ui = testing_window();
        ui.set_view(View::Albums);
        ui.set_has_song(true);
        ui.set_full_panel(Panel::Queue);
        ui.set_full_player(true);
        let albums = Where::View(View::Albums);
        let artist = Where::Page(PageAsk::Artist("ar".into(), None));
        let album = Where::Page(PageAsk::Album("al".into(), None));
        let mut history = History::default();
        history.moved(albums.clone(), Spot::of(&ui), &artist);
        ui.set_full_player(false);
        ui.set_full_panel(Panel::Lyrics);
        history.moved(artist.clone(), Spot::of(&ui), &album);
        let (page, spot) = history.back(album, Spot::of(&ui)).unwrap();
        assert_eq!(page, artist);
        assert_eq!(spot.player, None);
        let (page, spot) = history.back(artist.clone(), spot).unwrap();
        assert_eq!(page, albums);
        spot.restore_player(&ui);
        assert!(ui.get_full_player());
        assert_eq!(ui.get_full_panel(), Panel::Queue);
        ui.invoke_back_step();
        assert!(!ui.get_full_player());
        assert_eq!(history.forward(albums, Spot::of(&ui)).unwrap().0, artist);
        ui.set_has_song(false);
        spot.restore_player(&ui);
        assert!(!ui.get_full_player(), "the queue was cleared");
    }

    #[test]
    fn back_keeps_distinct_selections_in_the_same_view() {
        let artist = |id: &str| Where::Artist { id: id.into(), source: None };
        for (one, two) in [
            (artist("a"), artist("b")),
            (Where::Settings(1, String::new()), Where::Settings(2, String::new())),
            (Where::Settings(1, "gain".into()), Where::Equalizer(crate::EqPanel::Bands)),
            (Where::Equalizer(crate::EqPanel::Bands), Where::Equalizer(crate::EqPanel::Output)),
            (Where::Downloads(None), Where::Downloads(Some(nori_core::library::DownloadKind::Albums))),
            (Where::Scope(PageAsk::Decade(1990), nori_core::browse::SongsView::Albums), Where::Scope(PageAsk::Decade(1990), nori_core::browse::SongsView::Songs)),
            (Where::Shelf(0), Where::Shelf(1)),
            (Where::Search("test".into(), None), Where::Search("test".into(), Some(nori_core::search::SearchKind::Albums))),
        ] {
            let mut history = History::default();
            let top = Spot::default();
            assert!(history.moved(one.clone(), top, &two));
            assert!(!history.moved(two.clone(), top, &two));
            assert_eq!(history.back(two.clone(), top), Some((one.clone(), top)));
            assert_eq!(history.forward(one, top), Some((two.clone(), top)));
            let player = Spot { player: Some(Panel::Lyrics), ..top };
            assert!(history.moved(two.clone(), player, &two));
            assert_eq!(history.back(two.clone(), top), Some((two, player)));
        }
    }

    /// Back retraces every place gone to, views, pages and folders alike, each as it was left, and Forward the
    /// places Back left; going somewhere new forgets those ahead. The sign-in and an import are not returned to.
    #[test]
    fn back_retraces_every_place_gone_to() {
        let (artist, album) = (Where::Page(PageAsk::Artist("ar".into(), None)), Where::Page(PageAsk::Album("al".into(), None)));
        let folder = |id: &str| Where::Folder((None, id.into()));
        let at = |scroll: f32, chosen: Option<usize>| Spot { scroll, chosen, ..Spot::default() };
        let top = Spot::default();
        let mut history = History::default();
        history.moved(Where::View(View::Genres), at(300.0, Some(7)), &Where::View(View::Albums));
        history.moved(Where::View(View::Albums), at(50.0, Some(2)), &artist);
        history.moved(artist.clone(), at(120.0, None), &album);
        assert_eq!(history.back(album.clone(), at(40.0, Some(3))), Some((artist.clone(), at(120.0, None))), "the album opened from the artist goes back to it, scrolled as it was");
        assert_eq!(history.back(artist.clone(), top), Some((Where::View(View::Albums), at(50.0, Some(2)))), "then the albums, the card chosen still");
        assert_eq!(history.back(Where::View(View::Albums), top), Some((Where::View(View::Genres), at(300.0, Some(7)))), "then the section before, not Home");
        assert_eq!(history.forward(Where::View(View::Genres), top), Some((Where::View(View::Albums), top)), "forward retraces what Back left");
        assert_eq!(history.forward(Where::View(View::Albums), top), Some((artist.clone(), top)));
        history.moved(artist.clone(), top, &Where::View(View::Folders));
        assert_eq!(history.forward(Where::View(View::Folders), top), None, "somewhere new forgets the places ahead");
        history.moved(folder("a"), top, &folder("a/b"));
        assert_eq!(history.back(folder("a/b"), top), Some((folder("a"), top)), "up from a subfolder to its folder");
        history.moved(folder("a"), top, &Where::View(View::Folders));
        assert_eq!(history.back.last().map(|(w, _)| w.clone()), Some(artist.clone()), "the folders shown again is no step");
        history.moved(Where::View(View::Login), top, &Where::View(View::Settings));
        assert_eq!(history.back.last().map(|(w, _)| w.clone()), Some(artist.clone()), "the sign-in is not returned to");
    }

    /// A page lights the tab it was opened under, however deep: a mix or an album opened from Home keeps Home.
    #[test]
    fn a_page_lights_the_tab_it_was_opened_from() {
        let mut history = History::default();
        let mix = Where::Page(PageAsk::Mix("quick".into()));
        history.moved(Where::View(View::Home), Spot::default(), &mix);
        assert_eq!(history.lit(View::Page), View::Home);
        history.moved(mix, Spot::default(), &Where::Page(PageAsk::Album("al".into(), None)));
        assert_eq!(history.lit(View::Page), View::Home, "an album opened from the mix");
        history.moved(Where::View(View::Favorites), Spot::default(), &Where::Page(PageAsk::Mix("x".into())));
        assert_eq!(history.lit(View::Page), View::Favorites);
        assert_eq!(history.lit(View::Albums), View::Albums, "a tab lights itself");
    }

    /// Support opens beside Settings' rail, raised in it, as every other category does.
    #[test]
    fn support_stands_beside_the_settings_rail() {
        use i_slint_backend_testing::ElementHandle;
        let rig = super::search_tests::rig(1440.0, 900.0, false);
        rig.ui.set_settings_tabs(ModelRc::new(VecModel::from(vec![SharedString::from("Playback"), SharedString::from("Support nori")])));
        rig.ui.set_settings_tab(1);
        rig.ui.set_view(View::Support);
        rig.settle();
        let tab = |label: &str| {
            ElementHandle::find_by_accessible_label(&rig.ui, label).find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab)).map(|e| e.accessible_checked())
        };
        assert_eq!(tab("Support nori"), Some(Some(true)), "Support raised in the rail");
        assert_eq!(tab("Playback"), Some(Some(false)));
    }

    /// What to give follows the book while it is short, and stays whole in the window however many seals.
    #[test]
    fn what_to_give_follows_the_book_and_stays_in_the_window() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        ui.set_settings_tabs(ModelRc::new(VecModel::from(vec![SharedString::from("Playback"), SharedString::from("Support nori")])));
        ui.set_settings_tab(1);
        ui.set_view(View::Support);
        ui.show().unwrap();
        let mut support = crate::support::Support::default();
        let today = crate::look::Today { month: 11, day: 18, southern: false };
        // 2023-08 onward, a payment a month.
        let paid = |n: i64| (0..n).map(|i| 1_692_100_800 + i * 2_629_800).collect::<Vec<i64>>();
        let mut give_ends = |seals: i64| {
            let prefs = nori_core::settings::StoredPrefs { support: nori_core::settings::Supporter { paid: paid(seals), ..Default::default() }, ..Default::default() };
            support.fill(&ui, &prefs, today);
            ui.window().take_snapshot().unwrap();
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            let give = ElementHandle::find_by_accessible_label(&ui, &ui.get_support_give_words()).next().expect("Give");
            give.absolute_position().y + give.size().height
        };
        let (few, more, many) = (give_ends(1), give_ends(16), give_ends(200));
        assert!(few + 100.0 < more, "it follows the book: {few} {more}");
        assert!(many <= 820.0 && many >= more, "whole in the window: {many}");
    }

    #[test]
    fn a_seal_paid_while_the_page_is_open_is_thanked_for_and_carried_to_its_place() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        ui.set_view(View::Support);
        ui.show().unwrap();
        let mut support = crate::support::Support::default();
        let today = crate::look::Today { month: 11, day: 19, southern: false };
        let paid = |n: i64| (0..n).map(|i| 1_692_100_800 + i * 2_629_800).collect::<Vec<i64>>();
        let prefs = |n| nori_core::settings::StoredPrefs { support: nori_core::settings::Supporter { paid: paid(n), ..Default::default() }, ..Default::default() };
        support.fill(&ui, &prefs(10), today);
        slint::platform::update_timers_and_animations();
        assert_eq!(ui.get_support_thanked(), -1, "the seals the page opened with are not thanked for");
        support.fill(&ui, &prefs(11), today);
        assert_eq!(ui.get_support_thanked(), 10, "the newest seal is thanked for");
        let shots = std::env::var_os("NORI_DESKTOP_SHOTS");
        for frame in 0..110 {
            let shot = ui.window().take_snapshot().unwrap();
            if let Some(dir) = &shots {
                let mut ppm = format!("P6 {} {} 255\n", shot.width(), shot.height()).into_bytes();
                ppm.extend(shot.as_bytes().chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
                let _ = std::fs::write(std::path::Path::new(dir).join(format!("thanks-{frame:03}.ppm")), ppm);
            }
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(40));
            slint::platform::update_timers_and_animations();
        }
        assert_eq!(ui.get_support_thanked(), -1, "the thanks ended");
        assert!(ui.get_support_landed(), "the seal was carried to its place");
    }

    #[test]
    fn a_long_continue_title_moves_nothing_under_it() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.set_offer_shown(true);
        ui.set_offer_line("The Weeknd · 9 of 22".into());
        ui.show().unwrap();
        // The rows from the card's line down, under where a two-line title ends.
        let under_title = |title: &str| {
            ui.set_offer_title(title.into());
            ui.window().take_snapshot().unwrap();
            slint::platform::update_timers_and_animations();
            let shot = ui.window().take_snapshot().unwrap();
            shot.as_bytes()[251 * 1280 * 4..].to_vec()
        };
        let two_lines = under_title("Reflections Laughing (feat. Florence + The Machine)");
        let too_long = under_title("Reflections Laughing (feat. Florence + The Machine, Travis Scott) and a good deal more words than fit");
        assert!(two_lines == too_long, "the card's line and button moved");
    }

    #[test]
    fn back_returns_to_where_home_was_scrolled() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        let scroll = ui.global::<crate::Scroll>();
        scroll.set_want(600.0);
        scroll.set_asked(1);
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.show().unwrap();
        ui.window().take_snapshot().unwrap();
        slint::platform::update_timers_and_animations();
        assert_eq!(scroll.get_at(), 0.0, "an empty Home cannot be scrolled that far yet");
        ui.set_shelves(ModelRc::new(VecModel::from((0..12).map(|_| Shelf {
            loaded: true, cards: cards((0..8).map(|i| Card { id: i.to_string().into(), ..Default::default() })), ..Default::default()
        }).collect::<Vec<_>>())));
        ui.window().take_snapshot().unwrap();
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        slint::platform::update_timers_and_animations();
        assert_eq!(scroll.get_at(), 600.0, "once its shelves come, Home is where it was left");
    }

    fn pill() -> crate::PlayerBar {
        let bar = crate::PlayerBar::new().unwrap();
        dressed().paint(&bar);
        bar
    }

    /// Each entry of a row's menu sends what it stands for: a profile's, and a switch's (a scrobbling account's).
    #[test]
    fn a_rows_menu_sends_each_entry() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        // The pills as the compositor places them in a 1280 px window: Settings stands in their column.
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(120.0);
        chrome.set_top_w(1040.0);
        ui.set_settings_tabs(ModelRc::new(VecModel::from(vec![SharedString::from("Profiles")])));
        ui.set_view(View::Settings);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_setting_action(move |name| seen.borrow_mut().push(name.to_string()));
        ui.show().unwrap();
        let click = |x: f32, y: f32| {
            let position = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(500));
            slint::platform::update_timers_and_animations();
        };
        let strings = |list: &[&str]| ModelRc::new(VecModel::from(list.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()));
        for (kind, labels, values) in [
            (crate::settings::SERVER, ["Rename", "Edit", "Remove"].as_slice(), ["rename:7", "edit:7", "remove:7"].as_slice()),
            (1, ["Remove"].as_slice(), ["scrobbler-remove:a"].as_slice()),
        ] {
            let row = crate::SettingRow { kind, name: "7".into(), title: "Home".into(), enabled: true, first: true, last: true, options: strings(labels), values: strings(values), ..Default::default() };
            ui.set_settings(ModelRc::new(VecModel::from(vec![crate::SettingRow { kind: 0, title: "ACCOUNTS".into(), ..Default::default() }, row])));
            did.borrow_mut().clear();
            // The row's "…" at the column's end (the pill's), then each entry of the menu under it, opened again
            // before each.
            ui.window().take_snapshot().unwrap();
            let row = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Home").next().expect("the row");
            let y = row.absolute_position().y + row.size().height / 2.0;
            for at in 0..labels.len() {
                click(1129.0, y);
                click(1039.0, y + 42.0 + 32.0 * at as f32);
            }
            assert_eq!(*did.borrow(), values, "kind {kind}");
        }
    }

    #[test]
    fn the_download_folder_shows_the_selected_location_and_a_way_back() {
        use crate::settings::{self, Tab};
        let ui = shown_window(1280.0, 1220.0);
        ui.global::<crate::Chrome>().set_top_x(120.0);
        ui.global::<crate::Chrome>().set_top_w(1040.0);
        let facts = settings::Facts::default();
        let tabs = settings::tabs(&facts.rules.settings);
        let tab = tabs.iter().position(|t| *t == Tab::Page(nori_core::settings_pages::SettingsPage::Data)).unwrap() as i32;
        ui.set_settings_tabs(strings(&tabs.iter().map(|t| settings::tab_name(*t)).collect::<Vec<_>>()));
        ui.set_settings_tab(tab);
        ui.set_view(View::Settings);
        let picked = Rc::new(RefCell::new(Vec::new()));
        let seen = picked.clone();
        ui.on_setting_chosen(move |name, index| seen.borrow_mut().push((name.to_string(), index)));
        ui.show().unwrap();
        let mut prefs = nori_core::settings::StoredPrefs::default();
        for (folder, label, choice) in [(None, "App storage", 1), (Some("/Volumes/SD Card/Music"), "/Volumes/SD Card/Music", 0)] {
            prefs.download_folders.selected = folder.map(str::to_string);
            ui.set_settings(settings::rows(&prefs, &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), tab, crate::look::Today::now()));
            let shot = settled(&ui);
            let row = ui.get_settings().iter().find(|r| r.name == settings::DOWNLOAD_FOLDER).expect("folder choice");
            assert_eq!(row.title, "Download location");
            assert_eq!(row.options.row_data(row.chosen as usize).unwrap(), label);
            assert_eq!(row.options.row_data(0).unwrap(), "App storage");
            assert_eq!(row.options.iter().last().unwrap(), "Choose folder…");
            keep_shot(&shot, if folder.is_some() { "download-folder-selected" } else { "download-folder" });
            let lines = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "SettingLine").collect();
            let line = line_named(ui.get_settings(), lines, settings::DOWNLOAD_FOLDER);
            let y = line.absolute_position().y + line.size().height / 2.0;
            let x = line.absolute_position().x + line.size().width - 40.0;
            press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
            settled(&ui);
            press(ui.window(), x, y + 42.0 + 32.0 * choice as f32, slint::platform::PointerEventButton::Left);
            assert_eq!(picked.borrow_mut().pop(), Some((settings::DOWNLOAD_FOLDER.into(), choice)));
        }
    }

    #[test]
    fn the_download_folder_dialog_keeps_moves_or_dismisses() {
        let ui = shown_window(1280.0, 820.0);
        let choices = Rc::new(RefCell::new(Vec::new()));
        let seen = choices.clone();
        ui.on_download_location_chosen(move |move_existing| seen.borrow_mut().push(move_existing));
        let dismissed = Rc::new(std::cell::Cell::new(0));
        let seen = dismissed.clone();
        ui.on_download_location_dismissed(move || seen.set(seen.get() + 1));
        ui.show().unwrap();

        for button in ["Keep in place", "Move downloads"] {
            ui.set_download_location_open(true);
            let shot = settled(&ui);
            assert!(ui.get_dialog_open());
            if button == "Keep in place" {
                keep_shot(&shot, "download-folder-move-confirmation");
            }
            click(&ui, button);
            assert!(!ui.get_dialog_open());
        }

        ui.set_download_location_open(true);
        settled(&ui);
        let text = slint::platform::Key::Escape.into();
        ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text });
        settled(&ui);
        assert!(!ui.get_dialog_open());

        ui.set_download_location_open(true);
        settled(&ui);
        press(ui.window(), 10.0, 210.0, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert!(!ui.get_dialog_open());
        assert_eq!(*choices.borrow(), [false, true]);
        assert_eq!(dismissed.get(), 2);

        ui.set_download_location_moving(true);
        keep_shot(&settled(&ui), "download-folder-moving");
        assert!(ui.get_dialog_open());
        assert!(middle(&ui, "Moving downloads…").is_some());
    }

    /// Music library toggles on Settings -> Profiles respond to real clicks in the Slint UI, persist to
    /// disk, keep the last library on, and send `musicFolderId` to the server.
    #[test]
    fn music_folder_toggles_work_end_to_end_in_settings() {
        use i_slint_backend_testing::ElementHandle;
        use std::io::Write as _;
        use std::net::TcpListener;
        use std::sync::Mutex;

        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let target = request_target(&mut stream);
                seen_srv.lock().unwrap_or_else(|e| e.into_inner()).push(target.clone());
                let body = if target.contains("/rest/getMusicFolders") {
                    r#"{"subsonic-response":{"status":"ok","version":"1.16.1","musicFolders":{"musicFolder":[{"id":1,"name":"Music"},{"id":2,"name":"Other"}]}}}"#
                } else if target.contains("/rest/getArtists") {
                    r#"{"subsonic-response":{"status":"ok","version":"1.16.1","artists":{"index":[]}}}"#
                } else {
                    r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let dir = nori_testdir::TempDir::new("desktop-music-folders-ui");
        let db = nori_host::db_path(dir.path());
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&db).unwrap();
        let profile = SavedServer { id: "p1".into(), url: format!("http://{addr}"), user: "admin".into(), password: "pw".into(), ..Default::default() };
        settings.put(nori_core::settings::StoredPrefs { servers: vec![profile.clone()], active_server_id: "p1".into(), remote_control: false, ..settings.current().unwrap() });
        let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let session = nori_host::session::Session::open(nori_host::session::Open {
            queue,
            data: dir.path(),
            http: nori_http::Http::new(),
            member_net: Arc::new(|_: &str| None),
            retake: Arc::new(|_: &SavedServer, _: &[SavedServer]| {}),
            profile,
            kinds: nori_core::providers::Kinds::builtin(),
            output: Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)),
            volume: nori_host::Level::new(1.0, None),
            memory_mb: 8,
            covers: None,
            offline: false,
            mpris: None,
            device: nori_core::remote::RemoteMe { name: "Test".into(), kind: nori_core::remote::wire::DeviceKind::Desktop },
            discovery: None,
            tasks: nori_host::tasks(),
            keeps_music: false,
            decoders: nori_engine::Platform::default(),
            out: Arc::new(|_| {}),
        }).unwrap();
        let folders: Vec<(String, String)> = match nori_core::transport::block_on(session.client.read_now(nori_core::cache_policy::Read::MusicFolders)).unwrap() {
            nori_core::cache_policy::Page::Folders { v } => v.into_iter().map(|f| (f.name, f.id)).collect(),
            _ => panic!("expected folders"),
        };
        assert_eq!(folders, [("Music".into(), "1".into()), ("Other".into(), "2".into())]);

        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        // The pills as the compositor places them in a 1280 px window: Settings stands in their column.
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(120.0);
        chrome.set_top_w(1040.0);
        ui.set_settings_tabs(ModelRc::new(VecModel::from(vec![SharedString::from("Profiles")])));
        ui.set_view(View::Settings);

        let facts = crate::settings::Facts { folders, ..Default::default() };
        let today = crate::look::Today { month: 11, day: 25, southern: false };
        let tab = crate::settings::tabs(&facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::Servers)).unwrap() as i32;
        let session = Rc::new(session);
        let refresh: Rc<dyn Fn()> = {
            let (ui, settings, facts) = (ui.as_weak(), settings.clone(), facts.clone());
            let kinds = nori_core::providers::Kinds::builtin();
            let plugged = crate::settings::Plugged::default();
            Rc::new(move || {
                let ui = ui.unwrap();
                let prefs = settings.current().unwrap();
                ui.set_settings(crate::settings::rows(&prefs, &facts, &kinds, &plugged, tab, today));
            })
        };
        refresh();
        {
            let session = session.clone();
            let refresh = refresh.clone();
            ui.on_setting_toggled(move |name, on| {
                let (name, value) = crate::settings::toggled(&name, on);
                assert!(session.setting(name, &value).is_some(), "{name}={value}");
                refresh();
            });
        }
        ui.show().unwrap();
        let before_shot = ui.window().take_snapshot().unwrap();

        let toggle_at = |label: &str| {
            let el = ElementHandle::find_by_accessible_label(&ui, label).next().expect(label);
            let pos = el.absolute_position();
            let size = el.size();
            // The Toggle sits at the right end of the column beside the rail, the pill's end (120 + 1040 - 14 - 19).
            (1127.0, pos.y + size.height / 2.0)
        };
        let click = |(x, y): (f32, f32)| {
            let position = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
            slint::platform::update_timers_and_animations();
        };
        let folder_states = || {
            ui.get_settings().iter().filter(|r| r.kind == 1).map(|r| (r.title.to_string(), r.on, r.enabled)).collect::<Vec<_>>()
        };

        assert_eq!(folder_states(), [("Music".into(), true, true), ("Other".into(), true, true)]);
        // Click "Music" off.
        click(toggle_at("Music"));
        let after_shot = ui.window().take_snapshot().unwrap();
        assert_eq!(folder_states(), [("Music".into(), false, true), ("Other".into(), true, true)]);
        assert_ne!(before_shot.as_bytes(), after_shot.as_bytes(), "toggle visually changed");
        assert_eq!(settings.current().unwrap().active_server().unwrap().music_folder_ids, ["2"]);

        // Clicking the last library left on ("Other") keeps it on.
        click(toggle_at("Other"));
        assert_eq!(folder_states(), [("Music".into(), false, true), ("Other".into(), true, true)]);
        assert_eq!(settings.current().unwrap().active_server().unwrap().music_folder_ids, ["2"]);

        // Server reads now include musicFolderId=2.
        nori_core::transport::block_on(session.client.read_now(nori_core::cache_policy::Read::ArtistIndex)).unwrap();
        assert!(seen.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|u| u.contains("/rest/getArtists") && u.contains("musicFolderId=2")));

        // Persists across restart.
        settings.writer.flush();
        let reopened = nori_core::settings_store::Settings::new();
        assert_eq!(reopened.open(&db).unwrap().active_server().unwrap().music_folder_ids, ["2"]);

        // Click "Music" back on -> all libraries shown again.
        click(toggle_at("Music"));
        assert_eq!(folder_states(), [("Music".into(), true, true), ("Other".into(), true, true)]);
        assert!(settings.current().unwrap().active_server().unwrap().music_folder_ids.is_empty());

        session.close();
    }

    /// A long description wraps inside its row, whatever the row's kind: the row grows, and the next row
    /// starts under it.
    #[test]
    fn a_long_description_grows_its_row() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(520.0, 820.0));
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(16.0);
        chrome.set_top_w(488.0);
        ui.set_view(View::Settings);
        ui.show().unwrap();
        let long = "Search and play YouTube Music. Best effort: YouTube can stop it working at any time. Sign in with Google to see your own Home, your library and your likes.";
        let quiet = "0.81 · nori’s own";
        let one = |label: &str| {
            let found: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(&ui, label).collect();
            assert_eq!(found.len(), 1, "{label}");
            let (at, size) = (found[0].absolute_position(), found[0].size());
            (at.y, size.height)
        };
        use crate::settings::{RANKED, SERVER};
        let mut cut = Vec::new();
        for (kind, name) in [(1, "switch"), (3, "action"), (4, "info"), (12, "button"), (17, "plugin"), (RANKED, "ranked"), (SERVER, "profile")] {
            let row = crate::SettingRow { kind, name: "row".into(), title: "Row".into(), detail: long.into(), line: quiet.into(), button: "Get".into(), enabled: true, first: true, ..Default::default() };
            let next = crate::SettingRow { kind: 4, title: "Next".into(), enabled: true, last: true, ..Default::default() };
            ui.set_settings(ModelRc::new(VecModel::from(vec![crate::SettingRow { kind: 0, title: "GROUP".into(), button: if kind == RANKED { "Details".into() } else { Default::default() }, ..Default::default() }, row, next])));
            ui.window().take_snapshot().unwrap();
            if kind == RANKED {
                assert!(ElementHandle::find_by_accessible_label(&ui, long).next().is_none());
                click_middle(&ui, &ElementHandle::find_by_accessible_label(&ui, "Details").next().unwrap());
                ui.window().take_snapshot().unwrap();
            }
            let (_, detail_h) = one(long);
            let (_, line) = one("Row");
            // The row's last words: its quiet line where it shows one, else the description.
            let (last_y, last_h) = if ElementHandle::find_by_accessible_label(&ui, quiet).next().is_some() { one(quiet) } else { one(long) };
            let (next_y, _) = one("Next");
            assert!(detail_h > 1.5 * line, "{name}: the description is {detail_h} px tall, a line {line}");
            // Both rows' padding stands between them.
            if next_y - (last_y + last_h) < 20.0 {
                cut.push(format!("{name}: the next row's words at {next_y}, this row's end at {}", last_y + last_h));
            }
        }
        assert!(cut.is_empty(), "{cut:#?}");
    }

    #[test]
    fn albums_come_page_after_page() {
        let page = |from: usize, n: usize| (from..from + n).map(|i| nori_core::Album { id: i.to_string(), ..Default::default() }).collect::<Vec<_>>();
        let full = nori_host::pages::ALBUM_PAGE as usize;
        let fresh = || {
            let mut pages = Paged::new(0);
            pages.ask();
            (Vec::new(), pages)
        };
        let (mut list, mut pages) = fresh();
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, 0, &page(0, full)), (Some(full as u32), true));
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, 0, &page(0, full)).0, None, "the server's copy of the first page");
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, full as u32, &page(full, 100)).0, None, "the last page");
        assert_eq!(list.len(), full + 100);
        assert_eq!(list.last().map(|c| c.id.to_string()), Some((full + 99).to_string()));
        pages.reset();
        pages.ask();
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, 0, &page(0, full)), (Some(full as u32), false));
        assert_eq!(list.len(), full + 100, "returning to the grid keeps the scrolled-to row");
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, full as u32, &page(full, 30)), (None, true));
        assert_eq!(list.len(), full + 30);
        let (mut list, mut pages) = fresh();
        albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, 0, &page(0, full));
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, full as u32, &page(0, full)).0, None, "a server that ignores the offset");
        assert_eq!(list.len(), full);
        assert!(!pages.more());
        let (mut list, mut pages) = fresh();
        albums_paged(&mut list, &mut pages, AlbumSort::ByName, false, 0, &page(0, full));
        pages.failed(&(full as u32));
        assert_eq!(pages.ask(), Some(full as u32), "a page that failed is asked again");
        let (mut list, mut pages) = fresh();
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::Random, false, 0, &page(0, full)).0, None, "a random order is one page");
        let (mut list, mut pages) = fresh();
        assert_eq!(albums_paged(&mut list, &mut pages, AlbumSort::ByName, true, 0, &page(0, full)).0, None, "the favorites come whole");
    }

    #[test]
    fn cover_bursts_keep_the_cache_bounded() {
        let now = Instant::now();
        for size in [CoverSize::Card, CoverSize::Large, CoverSize::Hero] {
            let mut art = Art::default();
            let side = cover_px(size);
            let image = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(side, side));
            let limit = if size == CoverSize::Card { SMALL_BYTES } else { LARGE_BYTES } / (side as usize * side as usize * 4);
            for i in 0..limit + 20 {
                art.insert(CoverKey { id: i.to_string(), size }, image.clone(), None, now + Duration::from_millis(i as u64));
            }
            assert_eq!(art.images.len(), limit, "a burst must evict covers even when they were recently drawn");
            assert!(!art.images.contains_key(&CoverKey { id: "0".into(), size }));
            assert!(art.images.contains_key(&CoverKey { id: (limit + 19).to_string(), size }));
        }
    }

    /// Two servers may number their covers alike: another profile's picture of `al-1` is not this one's.
    #[test]
    fn another_profile_draws_its_own_covers() {
        let mut art = Art::default();
        let key = CoverKey { id: "al-1".into(), size: CoverSize::Card };
        art.of_profile("one");
        art.insert(key.clone(), Image::default(), None, Instant::now());
        art.of_profile("one");
        assert!(art.images.contains_key(&key), "the same profile opened again keeps its covers");
        art.of_profile("two");
        assert!(!art.images.contains_key(&key));
    }

    #[test]
    fn a_cover_with_no_ticket_is_asked_again_when_drawn() {
        let mut art = Art::default();
        let now = Instant::now();
        let key = CoverKey { id: "a".into(), size: CoverSize::Card };
        art.asked.insert(key.clone());
        art.wanted.push(key.clone());
        art.missing.insert(key.clone(), now);
        art.ask(now, |_| None);
        assert!(!art.asked.contains(&key), "not fetched, so the next draw asks for it again");
    }

    #[test]
    fn cover_colours_last_until_both_large_sizes_leave() {
        let mut art = Art::default();
        let now = Instant::now();
        let image = |size| { let side = cover_px(size); Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(side, side)) };
        let key = |id: &str, size| CoverKey { id: id.into(), size };
        let colours = nori_look::cover::derive(&[0xff406080], 1, 1, false);
        art.insert(key("shared", CoverSize::Card), image(CoverSize::Card), None, now);
        art.insert(key("shared", CoverSize::Large), image(CoverSize::Large), Some(Box::new(colours)), now);
        art.insert(key("shared", CoverSize::Hero), image(CoverSize::Hero), None, now + Duration::from_millis(1));
        let large = image(CoverSize::Large);
        let count = (LARGE_BYTES - (HERO_PX * HERO_PX * 4) as usize) / (LARGE_PX * LARGE_PX * 4) as usize;
        for i in 0..count {
            art.insert(key(&i.to_string(), CoverSize::Large), large.clone(), None, now + Duration::from_millis(i as u64 + 2));
        }
        assert!(!art.images.contains_key(&key("shared", CoverSize::Large)));
        assert!(art.images.contains_key(&key("shared", CoverSize::Hero)));
        assert!(art.colours.contains_key("shared"));
        art.insert(key("last", CoverSize::Large), large, None, now + Duration::from_millis(count as u64 + 2));
        assert!(!art.images.contains_key(&key("shared", CoverSize::Hero)));
        assert!(!art.colours.contains_key("shared"));
        assert!(art.images.contains_key(&key("shared", CoverSize::Card)));
    }

    /// A page's head drawn from its tile's picture keeps asking for its own, and wears the stand-in's
    /// colours until it comes.
    #[test]
    fn a_stand_in_is_drawn_until_the_cover_comes() {
        let art = RefCell::new(Art::default());
        let app = AppHandle(Weak::new());
        let head = CoverKey { id: "al".into(), size: CoverSize::Hero };
        let small = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(SMALL_PX, SMALL_PX));
        let colours = nori_look::cover::derive(&[0xff406080], 1, 1, false);
        cover_image(&art, &app, "al".into(), 2);
        art.borrow_mut().stand_in(head.clone(), small, Some(Box::new(colours)), Instant::now());
        assert_eq!(cover_image(&art, &app, "al".into(), 2).size().width, SMALL_PX, "the stand-in drawn");
        let a = art.borrow();
        assert!(a.colours.contains_key("al") && a.missing.contains_key(&head) && a.asked.contains(&head), "its own still asked for");
        drop(a);
        art.borrow_mut().insert(head.clone(), Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(HERO_PX, HERO_PX)), None, Instant::now());
        assert_eq!(cover_image(&art, &app, "al".into(), 2).size().width, HERO_PX);
        assert!(!art.borrow().missing.contains_key(&head) && art.borrow().standing.is_empty());
    }

    fn image_pixels(image: &Image) -> SharedPixelBuffer<Rgba8Pixel> {
        if let Some(pixels) = image.to_rgba8() { return pixels; }
        let image = i_slint_renderer_skia::image_to_skia(image).unwrap();
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(image.width() as u32, image.height() as u32);
        let info = skia_safe::ImageInfo::new((image.width(), image.height()), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
        assert!(image.read_pixels(&info, pixels.make_mut_bytes(), image.width() as usize * 4, (0, 0), skia_safe::image::CachingHint::Disallow));
        pixels
    }

    #[test]
    fn visible_mosaic_keeps_source_covers() {
        let art = RefCell::new(Art::default());
        let now = Instant::now();
        let image = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(SMALL_PX, SMALL_PX));
        let limit = SMALL_BYTES / (SMALL_PX * SMALL_PX * 4) as usize;
        for i in 0..limit {
            art.borrow_mut().insert(CoverKey { id: i.to_string(), size: CoverSize::Card }, image.clone(), None, now);
        }
        let covers = ModelRc::new(VecModel::from((0..4).map(|i| SharedString::from(i.to_string())).collect::<Vec<_>>()));
        let app = AppHandle(Weak::new());
        pick_image(&art, &app, covers.clone(), mosaic);
        for i in 0..4 {
            art.borrow_mut().images.get_mut(&CoverKey { id: i.to_string(), size: CoverSize::Card }).unwrap().1 = now - Duration::from_secs(1);
        }
        pick_image(&art, &app, covers, |_| panic!("an unchanged mosaic stays cached"));
        art.borrow_mut().insert(CoverKey { id: "new".into(), size: CoverSize::Card }, image, None, Instant::now());
        for i in 0..4 {
            assert!(art.borrow().images.contains_key(&CoverKey { id: i.to_string(), size: CoverSize::Card }), "visible mosaic source {i} must remain cached");
        }
    }

    #[test]
    fn pick_updates_replace_the_changed_quadrant() {
        let art = RefCell::new(Art::default());
        let now = Instant::now();
        let solid = |r, g, b| {
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
            pixels.make_mut_slice().fill(Rgba8Pixel { r, g, b, a: 255 });
            Image::from_rgba8(pixels)
        };
        for (i, image) in [solid(255, 0, 0), solid(0, 255, 0), solid(0, 0, 255), solid(255, 255, 0)].into_iter().enumerate() {
            art.borrow_mut().insert(CoverKey { id: i.to_string(), size: CoverSize::Card }, image, None, now);
        }
        let covers = ModelRc::new(VecModel::from((0..4).map(|i| SharedString::from(i.to_string())).collect::<Vec<_>>()));
        let app = AppHandle(Weak::new());
        let before = image_pixels(&pick_image(&art, &app, covers.clone(), mosaic));
        art.borrow_mut().insert(CoverKey { id: "0".into(), size: CoverSize::Card }, solid(255, 0, 255), None, now);
        let pending = image_pixels(&pick_image(&art, &app, covers.clone(), |_| None));
        assert_eq!(pending.as_slice(), before.as_slice(), "the displayed mosaic remains while its replacement is pending");
        let after = image_pixels(&pick_image(&art, &app, covers, mosaic));
        for (i, expected) in [(255, 0, 255), (0, 255, 0), (0, 0, 255), (255, 255, 0)].into_iter().enumerate() {
            let offset = ((i / 2) * SMALL_PX as usize + 20) * after.width() as usize + (i % 2) * SMALL_PX as usize + 20;
            let p = after.as_slice()[offset];
            assert_eq!((p.r, p.g, p.b, p.a), (expected.0, expected.1, expected.2, 255));
            assert_eq!(before.as_slice()[offset] != p, i == 0);
        }
    }

    #[test]
    fn new_tiles_keep_the_mosaics_still_shown() {
        let mut art = Art::default();
        let image = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(4, 4));
        let covers = |c: &str| (0..4).map(|i| format!("{c}{i}")).collect::<Vec<_>>();
        for c in ["a", "b"] {
            art.mosaics.insert(covers(c), Mosaic::Ready(image.clone()));
        }
        let tile = |c: &str| nori_core::mixes::board::MixTile { id: c.into(), name: nori_core::mixes::board::MixName::Discover, covers: covers(c), favourites: false };
        keep_shown_mosaics(&mut art, &[tile("a"), tile("c")]);
        assert!(art.mosaics.contains_key(&covers("a")));
        assert!(!art.mosaics.contains_key(&covers("b")));
    }

    #[test]
    fn playing_bars_move_between_seek_steps() {
        let ui = testing_window();
        ui.set_has_song(true);
        ui.set_inspector(Panel::Queue);
        let queue = (0..32).map(|i| SongRow { title: format!("Track {i}").into(), index: i, playing: i == 0, ..Default::default() });
        ui.set_queue(ModelRc::new(VecModel::from(queue.collect::<Vec<_>>())));
        ui.show().unwrap();
        settled(&ui);
        settled(&ui);
        let frame = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(17));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        let playing = ui.global::<crate::Playing>();
        playing.set_advancing(true);
        let mut last = frame();
        for _ in 0..6 {
            let next = frame();
            assert!(next.as_slice() != last.as_slice(), "the bars move on each refresh");
            last = next;
        }
        playing.set_advancing(false);
        let paused = frame();
        assert!(frame().as_slice() == paused.as_slice() && !ui.window().has_active_animations());
        playing.set_advancing(true);
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(1100.0, 360.0), delta_x: 0.0, delta_y: -500.0,
        });
        settled(&ui);
        settled(&ui);
        assert!(middle(&ui, "Track 0").is_none_or(|(_, y)| y < 0.0), "the playing row scrolled away");
        assert!(!ui.window().has_active_animations(), "a playing row outside the viewport needs no frames");
    }

    #[test]
    fn opening_lyrics_mid_song_places_the_active_line_before_gliding() {
        let ui = testing_window();
        ui.set_lyrics_synced(true);
        ui.set_lyric_glide(nori_look::lyrics::GLIDE_MS.into());
        ui.set_lyrics_lines(ModelRc::new(VecModel::from((0..30).map(|i| crate::SungLine { text: format!("Verse {i}").into(), ..Default::default() }).collect::<Vec<_>>())));
        ui.set_full_panel(Panel::Lyrics);
        ui.show().unwrap();
        for active in [16, 23] {
            ui.set_lyrics_active(active);
            ui.set_full_player(true);
            let line = || middle(&ui, &format!("Verse {active}")).unwrap().1;
            for _ in 0..3 {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
                slint::platform::update_timers_and_animations();
                ui.window().take_snapshot().unwrap();
            }
            let opened = line();
            settled(&ui);
            assert!((opened - line()).abs() < 1., "line {active} moved from {opened} to {}", line());
            ui.set_full_player(false);
            settled(&ui);
        }
    }

    #[test]
    fn lyrics_glide_to_the_next_line() {
        let ui = testing_window();
        ui.set_lyrics_synced(true);
        ui.set_lyric_glide(nori_look::lyrics::GLIDE_MS.into());
        ui.set_lyrics_lines(ModelRc::new(VecModel::from((0..8).map(|i| crate::SungLine { text: format!("Line {i}").into(), ..Default::default() }).collect::<Vec<_>>())));
        ui.set_full_panel(Panel::Lyrics);
        ui.show().unwrap();
        for (view, inspector, full) in [("side", Panel::Lyrics, false), ("full", Panel::None, true)] {
            ui.set_inspector(inspector);
            ui.set_full_player(full);
            ui.set_lyrics_active(0);
            settled(&ui);
            settled(&ui);
            let line = |name| middle(&ui, name).unwrap().1;
            let target = line("Line 0");
            let mut heights = vec![line("Line 1")];
            let focus = ui.get_full_lyric_top();
            ui.set_lyrics_active(1);
            for _ in 0..12 {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
                slint::platform::update_timers_and_animations();
                ui.window().take_snapshot().unwrap();
                heights.push(line("Line 1"));
                assert_eq!(ui.get_full_lyric_top(), focus, "the sharp band stays in place");
            }
            // The line accelerates into the move. A fast first step looks like a cut.
            assert!(heights[1] - heights[5] < heights[5] - heights[9], "{view} {heights:?} to {target}");
            assert!(heights[1..].windows(2).all(|pair| pair[0] > pair[1] && pair[1] > target), "{view} {heights:?} to {target}");
            // Seeking back during a glide should turn around from the visible line, in both players.
            let frames = nori_look::lyrics::GLIDE_MS as usize / 16 + 2;
            let back = slide(&ui, || line("Line 0"), || ui.set_lyrics_active(0), frames);
            assert!((back.last().unwrap() - target).abs() < 1.0, "{view} {back:?}");
            let forward = slide(&ui, || line("Line 1"), || ui.set_lyrics_active(1), frames);
            assert!((forward.last().unwrap() - target).abs() < 1.0, "{view} {forward:?}");
            settled(&ui);
            assert!((line("Line 1") - target).abs() < 1.0, "{view}");
        }
    }

    #[test]
    fn lyrics_are_sharp_only_at_the_line_aimed_at_from_the_intro_on() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_full_player(true);
        ui.set_full_panel(Panel::Lyrics);
        ui.set_lyrics_synced(true);
        ui.set_lyrics_lines(ModelRc::new(VecModel::from((0..6).map(|i| crate::SungLine { text: format!("line {i}").into(), ..Default::default() }).collect::<Vec<_>>())));
        ui.show().unwrap();
        let band = |active: i32| {
            ui.set_lyrics_active(active);
            for _ in 0..2 {
                ui.window().take_snapshot().unwrap();
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
            }
            lyrics_focus(&ui).map(|f| (f.band_top, f.band_h))
        };
        let sung = |active| band(active).unwrap_or_else(|| panic!("line {active} sung: the others are blurred"));
        let intro = band(-1).expect("before the first line, the lines are blurred");
        let first = sung(0);
        assert_eq!(intro, first, "through the intro the first line, where it will be sung, is the sharp one");
        assert_eq!(sung(2), first, "each line sung is scrolled to the same place");
        assert_eq!(band(6), Some(first), "once all are over, the last line is aimed at and the rest stay blurred");
        ui.set_details_open(true);
        assert_eq!(band(2), Some(first), "under a dialog the lyrics stay in focus");
        let raised = over_page(&ui);
        // Details' pane: 440 px wide, centered, 80 px down, its corners a cover's and its padding.
        assert!(matches!(raised[..], [Raised { rect: [420.0, _, 440.0, h], radius: 24.0 }] if h > 0.0), "the dialog's pane stays sharp: {raised:?}");
        ui.set_details_open(false);
        assert_eq!(over_page(&ui), [], "a closed dialog leaves nothing sharp");
        ui.set_working(true);
        ui.global::<crate::Chrome>().set_player_x(16.);
        ui.window().take_snapshot().unwrap();
        assert!(matches!(over_page(&ui)[..], [Raised { rect: [16., _, 48., 48.], radius: 24. }]));
        ui.global::<crate::Chrome>().set_player_x(120.);
        ui.window().take_snapshot().unwrap();
        assert!(matches!(over_page(&ui)[..], [Raised { rect: [12., _, 48., 48.], radius: 24. }]));
        ui.global::<crate::Chrome>().set_player_x(340.);
        ui.window().take_snapshot().unwrap();
        let raised = over_page(&ui);
        assert!(matches!(raised[..], [Raised { rect: [12.0, y, w, 64.0], radius: 18.0 }] if y > 0.0 && w > 0.0), "the downloads' card stays clear: {raised:?}");
    }

    #[test]
    fn lyric_rows_are_drawn_as_broken() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_lyrics_synced(true);
        ui.set_inspector(Panel::Lyrics);
        ui.show().unwrap();
        // How many pixel rows of the panel a lyric line takes: drawn, against the line with no words.
        let tall = |text: &str| {
            let shot = |text: &str| {
                ui.set_lyrics_lines(ModelRc::new(VecModel::from(vec![crate::SungLine { text: text.into(), ..Default::default() }])));
                ui.set_lyrics_side_rows(ModelRc::new(VecModel::from(vec![SharedString::from(text)])));
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
                ui.window().take_snapshot().unwrap()
            };
            let (bare, drawn) = (shot("."), shot(text));
            let w = bare.width() as usize;
            let rows: Vec<usize> = (0..bare.height() as usize)
                .filter(|y| (w - 300..w).any(|x| bare.as_slice()[y * w + x] != drawn.as_slice()[y * w + x]))
                .collect();
            rows.last().unwrap() - rows.first().unwrap()
        };
        // A row wider than the panel, as one measured a hair differently from the window can be.
        let long = tall("every word of this row stays on it however wide it runs");
        let short = tall("every word");
        assert!(short > 10 && long <= short + 4, "one row each, never wrapped again: {long} px against {short} px");
    }

    /// The library pages share one head: the find field in one place at the frame's margin, Favorites too,
    /// the title at that margin, and what a page scrolls goes under the head into the paper.
    #[test]
    fn library_pages_share_one_head() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        )))
        .unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_library_tabs(crate::LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        let cards = |n: usize, what: &str| ModelRc::new(VecModel::from((0..n).map(|i| crate::Card { id: i.to_string().into(), title: format!("{what} {i}").into(), ..Default::default() }).collect::<Vec<_>>()));
        ui.set_albums(cards(40, "Album"));
        ui.set_artists(cards(40, "Artist"));
        ui.set_playlists(cards(40, "Playlist"));
        ui.set_favorite_albums(cards(12, "Liked album"));
        ui.set_favorite_artists(cards(12, "Liked artist"));
        ui.set_songs(ModelRc::new(VecModel::from((0..40).map(|i| crate::SongRow { id: i.to_string().into(), title: format!("Song {i}").into(), ..Default::default() }).collect::<Vec<_>>())));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        let x_of = |label: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).find(|e| e.is_valid()).map(|e| e.absolute_position().x);
        let mut titles = Vec::new();
        for (view, title) in [(View::Albums, "Library"), (View::Artists, "Library"), (View::Songs, "Library"), (View::Playlists, "Library"), (View::Favorites, "Favorites")] {
            ui.set_view(view);
            let before = settle();
            let field: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Field").filter(|e| e.is_valid() && e.size().width > 0.0).map(|e| (e.absolute_position().x, e.size().width)).collect();
            assert_eq!(field, [(1280.0 - 40.0 - 226.0, 226.0)], "{view:?}'s find field");
            titles.push((view, title, x_of(title)));
            if matches!(view, View::Albums | View::Favorites) {
                let title_at = middle(&ui, title);
                let at = slint::LogicalPosition::new(600.0, 400.0);
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: at, delta_x: 0.0, delta_y: -70.0 });
                let shot = settle();
                let w = shot.width() as usize;
                assert_eq!(middle(&ui, title), title_at, "{view:?} keeps its title beside Find");
                let head = ui.global::<crate::Frame>().get_head_end() as usize * w;
                assert!(before.as_slice()[..head] == shot.as_slice()[..head], "{view:?} scrolled leaves its head clear");
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: at, delta_x: 0.0, delta_y: 70.0 });
                settle();
            }
        }
        assert!(titles.iter().all(|&(_, _, x)| x == Some(40.0)), "every title at the margin: {titles:?}");
    }

    #[test]
    fn both_players_animate_the_mix_mark_even_when_a_skip_interrupts_it() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        )))
        .unwrap();
        let (ui, bar) = window_and_pill();
        ui.set_view(View::Home);
        ui.set_full_player(true);
        ui.set_now_title("Playing track".into());
        ui.set_duration_ms(200_000);
        bar.set_duration_ms(200_000);
        let mark = |start: f32| {
            let end = if start > 0.0 { 1.0 } else { 0.0 };
            ui.set_mix_from(start);
            ui.set_mix_to(end);
            bar.set_mix_from(start);
            bar.set_mix_to(end);
        };
        let frame = |ms| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            bar.window().take_snapshot().unwrap();
        };
        mark(0.9);
        frame(0);
        frame(1000);
        use i_slint_backend_testing::ElementHandle;
        let marks = [ElementHandle::find_by_element_type_name(&ui, "MixMark").next().unwrap(), ElementHandle::find_by_element_type_name(&bar, "MixMark").next().unwrap()];
        let widths = || marks.each_ref().map(|m| m.size().width);
        let initial = widths();
        mark(0.0);
        frame(0);
        frame(140);
        let fading = widths();
        for (i, m) in marks.iter().enumerate() {
            assert!(m.computed_opacity() > 0.0 && m.computed_opacity() < 1.0);
            assert!(fading[i] > 0.0 && fading[i] < initial[i]);
        }
        mark(0.8);
        frame(0);
        assert_eq!(widths(), fading);
        frame(1000);
        for (i, m) in marks.iter().enumerate() {
            assert_eq!(m.computed_opacity(), 1.0);
            assert!((m.size().width - 2.0 * initial[i]).abs() < 0.1);
        }
    }

    #[test]
    fn the_page_and_sidebar_tops_move_and_maximize_the_window() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_caption_buttons(true);
        ui.set_inspector(Panel::Queue);
        let (drags, zooms) = (Rc::new(RefCell::new(0)), Rc::new(RefCell::new(0)));
        let (dragged, zoomed) = (drags.clone(), zooms.clone());
        ui.on_drag_window(move || *dragged.borrow_mut() += 1);
        ui.on_zoom_window(move || *zoomed.borrow_mut() += 1);
        ui.show().unwrap();
        settled(&ui);
        let left = slint::platform::PointerEventButton::Left;
        let at = |x: f32, y: f32| slint::LogicalPosition::new(x, y);
        // The page's strip, the sidebar's above its tabs, and the sidebar's queue under them.
        for (x, y, top) in [(400.0, 20.0, true), (1100.0, 20.0, true), (1100.0, 400.0, false)] {
            let (drags_before, zooms_before) = (*drags.borrow(), *zooms.borrow());
            press(ui.window(), x, y, left);
            press(ui.window(), x, y, left);
            settled(&ui);
            assert_eq!(*drags.borrow(), drags_before, "clicks at {x}, {y} leave the window where it is");
            assert_eq!(*zooms.borrow() > zooms_before, top, "a double click at {x}, {y}");
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at(x, y), button: left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at(x + 20.0, y + 4.0) });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at(x + 40.0, y + 8.0) });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at(x + 40.0, y + 8.0), button: left });
            settled(&ui);
            assert_eq!(*drags.borrow() - drags_before, usize::from(top), "a press moved at {x}, {y} moves the window, once");
        }
    }

    #[test]
    fn resizing_does_not_animate_layout() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        for (view, full, panel) in [(View::Home, false, Panel::None), (View::Albums, false, Panel::Queue), (View::Home, true, Panel::Queue), (View::Home, true, Panel::Lyrics)] {
            let ui = window();
            ui.window().set_size(slint::PhysicalSize::new(1280, 820));
            ui.set_view(view);
            ui.set_full_player(full);
            ui.set_inspector(panel);
            ui.set_full_panel(panel);
            ui.set_picks_loaded(true);
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
            pixels.make_mut_slice().fill(Rgba8Pixel { r: 120, g: 180, b: 240, a: 255 });
            let image = Image::from_rgba8(pixels);
            let pick_image = image.clone();
            ui.on_art(move |_, _, _| image.clone());
            ui.on_pick_art(move |_, _| pick_image.clone());
            let cards = ModelRc::new(VecModel::from((0..50).map(|i| crate::Card {
                id: i.to_string().into(), art: "cover".into(), title: format!("Album {i}").into(), ..Default::default()
            }).collect::<Vec<_>>()));
            ui.set_albums(cards.clone());
            ui.set_shelves(ModelRc::new(VecModel::from(vec![crate::Shelf { loaded: true, cards, title: "Recently played".into(), ..Default::default() }])));
            ui.set_picks(ModelRc::new(VecModel::from(vec![crate::Pick { title: "Favorites".into(), covers: ModelRc::new(VecModel::from(vec!["cover".into(); 4])), ..Default::default() }; 8])));
            ui.set_now_art("cover".into());
            ui.set_now_title("Playing track".into());
            ui.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            for (width, height) in [(1600, 900), (960, 600), (1440, 820)] {
                ui.window().set_size(slint::PhysicalSize::new(width, height));
                let immediate = ui.window().take_snapshot().unwrap();
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
                let settled = ui.window().take_snapshot().unwrap();
                let changed = immediate.as_slice().iter().zip(settled.as_slice()).filter(|(a, b)| a != b).count();
                assert_eq!(changed, 0, "resize {width}x{height}, view {view:?}, full {full}, panel {panel:?} must be laid out immediately");
            }
            if full {
                continue;
            }
            ui.set_inspector(if panel == Panel::None { Panel::Queue } else { Panel::None });
            let start = ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
            slint::platform::update_timers_and_animations();
            let middle = ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let end = ui.window().take_snapshot().unwrap();
            assert!(start.as_slice() != middle.as_slice(), "opening or closing a panel still animates");
            assert!(middle.as_slice() != end.as_slice(), "the panel passes through an intermediate layout");
        }
    }

    /// A page's song rows show their songs: a row with a song draws more than an empty one.
    #[test]
    fn song_rows_show_their_songs() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let drawn = |song: SongRow| {
            let ui = window();
            ui.window().set_size(slint::PhysicalSize::new(1280, 820));
            ui.set_view(View::Page);
            ui.set_page_songs(ModelRc::new(VecModel::from(vec![song])));
            ui.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let shot = ui.window().take_snapshot().unwrap();
            // The first row under the header.
            let (w, rows) = (shot.width() as usize, 380..420);
            rows.flat_map(|y| shot.as_slice()[y * w..(y + 1) * w].to_vec()).collect::<Vec<_>>()
        };
        let song = SongRow { title: "Glass Harbour".into(), time: "3:21".into(), index: 0, ..Default::default() };
        assert_ne!(drawn(song), drawn(SongRow::default()), "the row draws its song");
    }

    /// A song's menu does what its entries say: the seal beside the title stars the song and the menu stays
    /// open on it while the row takes its seal, the album's line opens it, Play plays it, and Details beside
    /// the seal is told by its kind.
    #[test]
    fn a_songs_menu_entries_act() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Page);
        let sealed = Rc::new(std::cell::Cell::new(false));
        let menu = {
            let sealed = sealed.clone();
            move || {
                vec![
                    crate::SongGo { kind: 1, title: "Go to album".into(), id: "al".into(), place: SongPlace::Names, enabled: true, ..Default::default() },
                    crate::SongGo { kind: 0, title: "Favorite".into(), place: SongPlace::Title, enabled: true, filled: sealed.get(), ..Default::default() },
                    crate::SongGo { kind: 14, title: "Details".into(), place: SongPlace::Title, enabled: true, ..Default::default() },
                ]
            }
        };
        ui.on_song_menu(move |_, _, _| ModelRc::new(VecModel::from(menu())));
        let row = |sealed| vec![SongRow { title: "Glass Harbour".into(), sealed, ..Default::default() }];
        ui.set_page_songs(ModelRc::new(VecModel::from(row(false))));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        let weak = ui.as_weak();
        // As the app does: the seal flips and the rows are shown again.
        ui.on_song(move |list, i, _, how| {
            seen.borrow_mut().push(format!("song {list} {i} {how}"));
            if how == 0 {
                sealed.set(!sealed.get());
                let ui = weak.unwrap();
                show_in(ui.get_page_songs(), row(sealed.get()), |m| ui.set_page_songs(m));
            }
        });
        let seen = did.clone();
        ui.global::<crate::Go>().on_album(move |id, _| seen.borrow_mut().push(format!("album {id}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        let press = |x: f32, y: f32, button| {
            let at = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
            settle();
        };
        use slint::platform::PointerEventButton::{Left, Right};
        // The menu opens where the row is pressed: the song at its head with its two glyphs at the end, then
        // Play, and the album's line a group below.
        let row = (400.0, 400.0);
        // Its 6 px inset, the song's head (46 px, the glyphs 32 px at its end), its hairline, 32 px rows, and
        // 7 px between groups.
        let glyph = |n: f32| (row.0 + 260.0 - 6.0 - (2.0 - n) * 32.0 + 16.0, row.1 + 6.0 + 23.0);
        let play = row.1 + 6.0 + 53.0 + 16.0;
        let album = play + 32.0 + 7.0;
        press(row.0, row.1, Right);
        press(glyph(0.0).0, glyph(0.0).1, Left);
        press(glyph(0.0).0, glyph(0.0).1, Left);
        press(row.0 + 40.0, play, Left);
        assert_eq!(*did.borrow(), ["song 0 0 0", "song 0 0 0", "song 0 0 -1"], "the menu stays open on the seal");
        did.borrow_mut().clear();
        press(row.0, row.1, Right);
        press(row.0 + 40.0, album, Left);
        press(row.0, row.1, Right);
        press(glyph(1.0).0, glyph(1.0).1, Left);
        assert_eq!(*did.borrow(), ["album al", "song 0 0 14"]);
    }

    /// A click on a page's song row plays it, as on the web and Android; so does one on a queue row.
    #[test]
    fn a_click_on_a_song_row_plays_it() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Page);
        ui.set_has_song(true);
        ui.set_page_songs(ModelRc::new(VecModel::from(vec![SongRow { title: "Glass Harbour".into(), ..Default::default() }])));
        ui.set_queue(ModelRc::new(VecModel::from((0..6).map(|i| SongRow { title: format!("Song {i}").into(), index: 100 + i, playing: i == 0, ..Default::default() }).collect::<Vec<_>>())));
        ui.set_inspector(Panel::Queue);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_song(move |list, i, _, how| seen.borrow_mut().push(format!("song {list} {i} {how}")));
        let seen = did.clone();
        ui.on_jump(move |i| seen.borrow_mut().push(format!("jump {i}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        use slint::platform::PointerEventButton::Left;
        press(ui.window(), 400.0, 400.0, Left);
        settle();
        press(ui.window(), 1100.0, 271.0, Left);
        settle();
        let did = did.borrow();
        assert_eq!(did.len(), 2, "{did:?}");
        assert_eq!(did[0], "song 0 0 -1");
        let i: i32 = did[1].trim_start_matches("jump ").parse().unwrap_or_else(|_| panic!("the queue's row: {did:?}"));
        assert!((100..106).contains(&i), "{did:?}");
    }

    /// What a click acts on is drawn pressed while it is held, as Android's ripple: a card's cover, its play
    /// button and a song row each look other than under the pointer alone, and wholly so the moment the button
    /// goes down, so a short click shows it too. `NORI_DESKTOP_SHOTS` keeps both.
    #[test]
    fn a_held_card_play_button_and_song_row_draw_pressed() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let album = nori_core::Album { id: "al".into(), name: "Glass Harbour".into(), artist: "Mira Vale".into(), cover_art: Some("glass".into()), ..Default::default() };
        let ui = AppWindow::new().unwrap();
        crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), false, crate::look::Today { month: 10, day: 19, southern: false }).paint(&ui);
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_favorite_albums(cards(std::iter::once(album_card(&album))));
        ui.set_page_songs(ModelRc::new(VecModel::from(vec![SongRow { title: "Paper Moon".into(), ..Default::default() }])));
        ui.on_art(|id, _, _| if id.is_empty() { Image::default() } else { Image::from_rgba8(cover_pixels()) });
        ui.show().unwrap();
        // The pixels round a point under the pointer, then with its button held there.
        let hover_then_hold = |name: &str, x: f32, y: f32| {
            let at = slint::LogicalPosition::new(x, y);
            let around = |shot: slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
                let w = shot.width() as usize;
                (y as usize - 6..y as usize + 6).flat_map(|r| shot.as_slice()[r * w + x as usize - 6..r * w + x as usize + 6].to_vec()).collect::<Vec<_>>()
            };
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            let shot = settled(&ui);
            keep_shot(&shot, &format!("{name}-hovered"));
            let hovered = around(shot);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: slint::platform::PointerEventButton::Left });
            let at_once = ui.window().take_snapshot().unwrap();
            let shot = settled(&ui);
            assert!(at_once.as_slice() == shot.as_slice(), "the {name} is drawn pressed at once");
            keep_shot(&shot, &format!("{name}-held"));
            let held = around(shot);
            // Let go away from it, so nothing opens or plays.
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(4.0, 810.0) });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: slint::LogicalPosition::new(4.0, 810.0), button: slint::platform::PointerEventButton::Left });
            settled(&ui);
            (hovered, held)
        };
        ui.set_view(View::Favorites);
        settled(&ui);
        let title = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Glass Harbour").next().expect("the card");
        let (p, size) = (title.absolute_position(), title.size());
        // The cover over its title, and the play button in the cover's lower left corner: 34 px, 10 px in.
        let (cover_hovered, cover_held) = hover_then_hold("cover", p.x + size.width / 2.0, p.y - 80.0);
        let (play_hovered, play_held) = hover_then_hold("card-play", p.x + 27.0, p.y - 8.0 - 27.0);
        ui.set_view(View::Page);
        settled(&ui);
        let (row_hovered, row_held) = hover_then_hold("song-row", 400.0, 400.0);
        assert!(cover_hovered != cover_held, "the cover is drawn pressed");
        assert!(play_hovered != play_held, "the play button is drawn pressed");
        assert!(row_hovered != row_held, "the song row is drawn pressed");
    }

    /// A song menu's head keeps its glyphs a 32 px column at its end, each centered on the head, whatever the
    /// song, its lines and where the menu opens.
    #[test]
    fn a_songs_menu_head_keeps_its_glyphs_at_the_end() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let seal = |filled| crate::SongGo { kind: 0, title: "Favorite".into(), place: SongPlace::Title, enabled: true, filled, ..Default::default() };
        let details = crate::SongGo { kind: 14, title: "Details".into(), place: SongPlace::Title, enabled: true, ..Default::default() };
        let album = crate::SongGo { kind: 1, title: "Go to album".into(), id: "al".into(), place: SongPlace::Names, enabled: true, ..Default::default() };
        let artist = crate::SongGo { kind: 2, title: "Go to artist".into(), id: "ar".into(), place: SongPlace::Names, enabled: true, ..Default::default() };
        let long = "Reflections Laughing (feat. Florence + The Machine, Travis Scott) and a good deal more";
        // The song, its line under the title, the menu's lines, where the row is pressed, the window's height.
        let cases = [
            ("Glass Harbour", ("Mira", "Tides"), vec![album.clone(), seal(false), details.clone()], 400.0, 820),
            ("Glass Harbour", ("", ""), vec![seal(true), details.clone()], 400.0, 820),
            (long, ("Mira", "Tides"), vec![album.clone(), artist.clone(), seal(true), details.clone()], 400.0, 820),
            ("Up", ("Mira", ""), vec![album.clone(), seal(false)], 400.0, 820),
            (long, ("", ""), vec![artist.clone(), details.clone()], 400.0, 820),
            ("Glass Harbour", ("Mira", "Tides"), vec![album.clone(), seal(false), details.clone()], 1180.0, 820),
            (long, ("Mira", "Tides"), vec![seal(true), details.clone(), album.clone()], 1180.0, 560),
        ];
        let mut off = Vec::new();
        for (case, (title, (by, on), lines, x, height)) in cases.into_iter().enumerate() {
            let ui = window();
            ui.window().set_size(slint::PhysicalSize::new(1280, height));
            ui.set_view(View::Page);
            // A playlist's rows, which run to the frame's edge (an album's keep a reading width).
            ui.set_page_kind(PageLayout::List);
            let glyphs = lines.iter().filter(|m| m.place == SongPlace::Title).count();
            ui.on_song_menu(move |_, _, _| ModelRc::new(VecModel::from(lines.clone())));
            let row = SongRow { title: title.into(), artist: by.into(), album: on.into(), ..Default::default() };
            ui.set_page_songs(ModelRc::new(VecModel::from(vec![row])));
            ui.show().unwrap();
            let settle = || {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
                ui.window().take_snapshot().unwrap()
            };
            settle();
            let point = |x: f32, y: f32| slint::LogicalPosition::new(x, y);
            let button = slint::platform::PointerEventButton::Right;
            // The first row, under the head and the columns' heads.
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: point(x, 434.0), button });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: point(x, 434.0), button });
            settle();
            let (left, top) = {
                let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
                let popups = inner.active_popups();
                let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = popups[0].location else { panic!("the menu is in the window") };
                (at.x, at.y)
            };
            // The head's 40 px within its 6 px inset; the glyphs end at the inset.
            let centre = top + 6.0 + 20.0;
            for n in 0..glyphs {
                let box_left = left + 260.0 - 6.0 - (glyphs - n) as f32 * 32.0;
                let mid = (box_left + 16.0, centre);
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: point(mid.0, mid.1) });
                let shot = settle();
                let w = shot.width() as usize;
                let px = |x: isize, y: isize| shot.as_slice()[y as usize * w + x as usize];
                let panel = px((left + 260.0 - 3.0) as isize, centre as isize);
                // From the middle out, as far as the hovered glyph's plate reaches.
                let reach = |dx: isize, dy: isize| {
                    let (mut x, mut y) = (mid.0 as isize, mid.1 as isize);
                    while px(x + dx, y + dy) != panel { x += dx; y += dy; }
                    (x as f32, y as f32)
                };
                let plate = [reach(-1, 0).0, reach(1, 0).0, reach(0, -1).1, reach(0, 1).1];
                let want = [box_left, box_left + 31.0, centre - 16.0, centre + 15.0];
                if plate.iter().zip(want).any(|(a, b)| (a - b).abs() > 1.0) {
                    off.push(format!("case {case}, glyph {n}: its plate spans {plate:?}, not {want:?}"));
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }

    /// The player's menu opens above the pill with the lines it is given, and a line reaches the app by
    /// its kind.
    #[test]
    fn a_right_press_on_the_full_players_cover_opens_the_songs_menu() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_now_title("Song".into());
        ui.set_full_player(true);
        let asked = Rc::new(std::cell::Cell::new(0));
        let seen = asked.clone();
        ui.on_player_menu(move || { seen.set(seen.get() + 1); ModelRc::default() });
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        // On the cover, in the middle of the window's left half.
        use slint::platform::PointerEventButton::{Left, Right};
        let at = slint::LogicalPosition::new(320.0, 300.0);
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: Left });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button: Left });
        assert_eq!(asked.get(), 0, "a click on the cover opens no menu");
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: Right });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button: Right });
        assert_eq!(asked.get(), 1);
    }

    /// A profile row's circle opens its icon picker where the profile may be changed, and the icon picked
    /// reaches the app by its place; a profile without Edit opens none.
    #[test]
    fn a_profiles_circle_picks_its_icon() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        // The settings' column is as wide as the top pill, to 720.
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(120.0);
        chrome.set_top_w(1040.0);
        ui.set_view(View::Settings);
        let profile = |options: &[&str]| {
            let options: Vec<slint::SharedString> = options.iter().map(|o| (*o).into()).collect();
            crate::SettingRow { kind: 8, name: "a".into(), title: "Home".into(), options: ModelRc::new(VecModel::from(options)), letter: "Z".into(), enabled: true, first: true, last: true, ..Default::default() }
        };
        let sv = nori_core::settings::SavedServer { user: "zoe".into(), ..Default::default() };
        let picker = crate::settings::icon_picker(&crate::settings::Plugged::default(), &sv, "Home", "OpenSubsonic");
        let did = Rc::new(RefCell::new(Vec::new()));
        let icons = ui.global::<crate::ProfileIcons>();
        let seen = did.clone();
        icons.on_picker(move |id| {
            seen.borrow_mut().push(format!("picker {id}"));
            picker.clone()
        });
        let seen = did.clone();
        icons.on_picked(move |id, at| seen.borrow_mut().push(format!("picked {id} {at}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let click = |at: slint::LogicalPosition| {
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button: slint::platform::PointerEventButton::Left });
            settle();
        };
        let middle = |e: &i_slint_backend_testing::ElementHandle| {
            let (at, size) = (e.absolute_position(), e.size());
            slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
        };
        let circle = || i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "ProfileCircle").next().expect("the profile's circle");
        for (options, want) in [(&[][..], Vec::<String>::new()), (&["Rename"][..], vec!["picker a".into(), "picked a 2".into()])] {
            did.borrow_mut().clear();
            ui.set_settings(ModelRc::new(VecModel::from(vec![profile(options)])));
            settle();
            click(middle(&circle()));
            // A popup's elements give where they are in it, not in the window: the choice is picked as a
            // screen reader would.
            if let Some(singing) = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Singing").next() {
                singing.invoke_accessible_default_action();
                settle();
            }
            assert_eq!(*did.borrow(), want, "with {options:?}");
        }
        // With a picture of its own: a press on its × takes the picture away, one on the last tile chooses another.
        let sv = nori_core::settings::SavedServer { icon: nori_core::settings::ProfileIcon::Picture, own_picture: Some("a.png".into()), ..sv };
        let picker = crate::settings::icon_picker(&crate::settings::Plugged::default(), &sv, "Home", "OpenSubsonic");
        icons.on_picker(move |_| picker.clone());
        let seen = did.clone();
        icons.on_remove_picture(move |id| seen.borrow_mut().push(format!("removed {id}")));
        let seen = did.clone();
        icons.on_choose_picture(move |id| seen.borrow_mut().push(format!("choose {id}")));
        for (label, want) in [("Remove picture", "removed a"), ("Choose picture", "choose a")] {
            did.borrow_mut().clear();
            click(middle(&circle()));
            // The popup opens under the circle; its elements give where they are in it.
            let under = circle().absolute_position().y + circle().size().height + 6.0;
            let target = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().expect(label);
            let inside = middle(&target);
            click(slint::LogicalPosition::new(circle().absolute_position().x + inside.x, under + inside.y));
            assert_eq!(*did.borrow(), vec![want.to_string()], "a press on {label}");
        }
    }

    /// The headphones a plugin controls head the devices panel as one card, as Android's: their noise modes
    /// are chips that share its width, a press on one chooses it, and the last row opens their settings.
    #[test]
    fn a_controlled_devices_noise_modes_are_chips_across_its_card() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_devices_on(true);
        let words = |w: &[&str]| ModelRc::new(VecModel::from(w.iter().map(|o| slint::SharedString::from(*o)).collect::<Vec<_>>()));
        ui.set_device_controls(ModelRc::new(VecModel::from(vec![
            crate::SettingRow { kind: 22, title: "WH-1000XM5".into(), detail: "80%".into(), first: true, ..Default::default() },
            crate::SettingRow { kind: 23, name: "device-noise:AA".into(), options: words(&["Normal", "ANC", "Transparent"]), chosen: 1, enabled: true, ..Default::default() },
            crate::SettingRow { kind: 11, name: "device-open:AA".into(), title: "Device settings".into(), enabled: true, last: true, ..Default::default() },
        ])));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_setting_chosen(move |name, at| seen.borrow_mut().push(format!("{name} {at}")));
        let seen = did.clone();
        ui.on_setting_action(move |name| seen.borrow_mut().push(name.to_string()));
        ui.set_inspector(Panel::Devices);
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        let view = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "DevicesView").next().expect("the devices panel");
        let chips: Vec<(f32, f32)> = view.query_descendants().match_inherits("Chip").find_all().iter().map(|c| (c.absolute_position().x, c.size().width)).collect();
        let (left, right) = (view.absolute_position().x + 10.0 + 12.0, view.absolute_position().x + view.size().width - 10.0 - 12.0);
        assert_eq!(chips.len(), 3);
        assert!((chips[0].0 - left).abs() < 1.0 && (chips[2].0 + chips[2].1 - right).abs() < 1.0, "the chips run from {left} to {right}: {chips:?}");
        assert!(chips.windows(2).all(|c| (c[1].0 - (c[0].0 + c[0].1) - 6.0).abs() < 1.0), "6 px between them: {chips:?}");
        assert!(chips[2].1 > chips[1].1, "a longer word has the wider chip: {chips:?}");
        let click = |x: f32, y: f32| {
            press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
            settle();
        };
        let chip = view.query_descendants().match_inherits("Chip").find_all().remove(2);
        click(chip.absolute_position().x + chip.size().width / 2.0, chip.absolute_position().y + chip.size().height / 2.0);
        click(left + 20.0, chip.absolute_position().y + chip.size().height + 10.0 + 27.0);
        assert_eq!(*did.borrow(), ["device-noise:AA 2", "device-open:AA"]);
    }

    /// A controlled device's settings open in a dialog in the middle of the window, over the page: the panel
    /// keeps its card, the dialog shows the plugin's rows and sets them, Done or a press beside it closes it,
    /// and a switch from Day to Night repaints it open.
    #[test]
    fn a_controlled_devices_settings_open_in_a_dialog_over_the_page() {
        use i_slint_backend_testing::ElementHandle;
        use nori_core::settings::{StoredPrefs, ThemeMode};
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        let today = crate::look::Today { month: 10, day: 19, southern: false };
        let paint = |theme| crate::look::plain(&Default::default(), &StoredPrefs { theme, ..Default::default() }, false, today).paint(&ui);
        paint(ThemeMode::Light);
        ui.set_devices_on(true);
        let words = |w: &[&str]| ModelRc::new(VecModel::from(w.iter().map(|o| slint::SharedString::from(*o)).collect::<Vec<_>>()));
        let noise = |first| crate::SettingRow { kind: 23, name: "device-noise:AA".into(), options: words(&["Normal", "ANC", "Transparent"]), chosen: 1, enabled: true, first, ..Default::default() };
        ui.set_device_controls(ModelRc::new(VecModel::from(vec![
            crate::SettingRow { kind: 22, title: "WH-1000XM5".into(), detail: "80%".into(), first: true, ..Default::default() },
            noise(false),
            crate::SettingRow { kind: 11, name: "device-open:AA".into(), title: "Device settings".into(), enabled: true, last: true, ..Default::default() },
        ])));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_setting_action(move |name| seen.borrow_mut().push(name.to_string()));
        let seen = did.clone();
        ui.on_setting_toggled(move |name, on| seen.borrow_mut().push(format!("{name} {on}")));
        ui.set_inspector(Panel::Devices);
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        let middle = |e: &ElementHandle| (e.absolute_position().x + e.size().width / 2.0, e.absolute_position().y + e.size().height / 2.0);
        let click = |(x, y): (f32, f32)| {
            press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
            settle();
        };
        settle();
        let sheet = || ElementHandle::find_by_element_type_name(&ui, "Dialog").next().map(|d| d.query_descendants().match_inherits("MenuSheet").find_first().unwrap());
        assert!(sheet().is_none() && !ui.get_dialog_open());
        let view = ElementHandle::find_by_element_type_name(&ui, "DevicesView").next().expect("the devices panel");
        let chips = || view.query_descendants().match_inherits("Chip").find_all().len();
        let open = view.query_descendants().match_inherits("SettingLine").find_all().pop().expect("the way on to its settings");
        click(middle(&open));
        assert_eq!(did.borrow_mut().drain(..).collect::<Vec<_>>(), ["device-open:AA"]);

        // As app.rs answers it.
        ui.set_device_name("WH-1000XM5".into());
        ui.set_device_rows(ModelRc::new(VecModel::from(vec![
            crate::SettingRow { kind: 4, title: "Battery".into(), detail: "80%".into(), first: true, ..Default::default() },
            noise(false),
            crate::SettingRow { kind: 1, name: "plugin-row:dev.sony:wear".into(), title: "Wear detection".into(), on: true, enabled: true, last: true, ..Default::default() },
        ])));
        ui.set_device_open(true);
        settle();
        let pane = sheet().expect("the dialog");
        let (x, width) = (pane.absolute_position().x, pane.size().width);
        assert!(ui.get_dialog_open(), "it blurs and holds the page as the other dialogs do");
        assert!((x + width / 2.0 - 640.0).abs() < 1.0 && width == 480.0, "in the window's middle: {x} {width}");
        assert_eq!(chips(), 3, "the panel keeps the card's chips");
        let toggle = pane.query_descendants().match_inherits("Toggle").find_first().expect("the plugin's switch");
        click(middle(&toggle));
        assert_eq!(did.borrow_mut().drain(..).collect::<Vec<_>>(), ["plugin-row:dev.sony:wear false"]);

        // Day to Night, open: its paper is the new theme's.
        let paper = |shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
            let (px, py) = ((x + width / 2.0) as usize, pane.absolute_position().y as usize + 4);
            let p = shot.as_slice()[py * shot.width() as usize + px];
            slint::Color::from_rgb_u8(p.r, p.g, p.b)
        };
        let shots = std::env::var_os("NORI_DESKTOP_SHOTS");
        let mut papers = Vec::new();
        for (theme, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
            paint(theme);
            let shot = settle();
            papers.push(paper(&shot));
            assert_eq!(papers.last(), Some(&ui.global::<crate::Theme>().get_ground()), "{name}");
            if let Some(dir) = &shots {
                let mut ppm = format!("P6 {} {} 255\n", shot.width(), shot.height()).into_bytes();
                ppm.extend(shot.as_bytes().chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
                let _ = std::fs::write(std::path::Path::new(dir).join(format!("device-dialog-{name}.ppm")), ppm);
            }
        }
        assert_ne!(papers[0], papers[1], "Night's paper is not Day's");

        let done = pane.query_descendants().match_inherits("Capsule").find_first().expect("Done");
        click(middle(&done));
        click((40.0, 780.0));
        assert_eq!(did.borrow_mut().drain(..).collect::<Vec<_>>(), ["device-close", "device-close"], "Done, then a press beside it");
        ui.set_device_open(false);
        settle();
        assert!(sheet().is_none() && !ui.get_dialog_open());
        assert_eq!(chips(), 3, "the panel as it was");
    }

    /// Headphones whose plugin's settings are on pages, as the Sony plugin's are: Controls (its flags),
    /// Sound (a switch with a hint, and a page of its own), and a switch on the plugin's own page.
    fn paged_headphones() -> nori_plugins::ControlledDevice {
        use nori_plugins::{Battery, Noise, PluginCard, PluginRow, RowKind, Value};
        let row = |id: &str, kind, label: &str, page: Option<&str>| PluginRow { id: id.into(), kind, label: label.into(), options: Vec::new(), min: None, max: None, step: None, value: None, hint: None, unit: None, decimals: 0, url: None, page: page.map(Into::into), glyph: None };
        let rows = vec![
            row("touch", RowKind::Page, "Controls", None),
            PluginRow { options: vec!["Noise canceling".into(), "Ambient".into(), "Off".into()], value: Some(Value::Flags(0b011)), ..row("noise_cycle", RowKind::Flags, "Noise control button moves through", Some("touch")) },
            row("sound", RowKind::Page, "Sound", None),
            PluginRow { hint: Some("Higher quality, shorter range".into()), value: Some(Value::Switch(true)), ..row("ldac", RowKind::Switch, "LDAC", Some("sound")) },
            row("room", RowKind::Page, "Room", Some("sound")),
            PluginRow { options: vec!["Small".into(), "Large".into()], value: Some(Value::Choice(0)), ..row("room_size", RowKind::Segments, "Room size", Some("room")) },
            PluginRow { value: Some(Value::Switch(true)), ..row("auto_pause", RowKind::Switch, "Pause when taken off", None) },
        ];
        let card = PluginCard { id: "dev.sony".into(), version: "0.2.1".into(), name: "Sony".into(), about: None, enabled: true, repo: None, held: false, stopped: None, points: vec!["device-control".into()], overrides: Vec::new(), net: Vec::new(), server: false, any_host: None, lan: false, pipes: Vec::new(), pipes_asked: Vec::new(), package_id: None, bluetooth: true, permissions: Vec::new(), hooks: Vec::new(), wakes: Vec::new(), commands: Vec::new(), cache_bytes: 0, asset_bytes: 0, rows };
        nori_plugins::ControlledDevice { id: "AA".into(), name: "WH-1000XM5".into(), battery: Battery { single: Some(80), ..Default::default() }, level: Some(80), noise: Some(Noise::Canceling), noise_modes: vec![Noise::Off, Noise::Canceling], noise_cycle: Vec::new(), card }
    }

    /// The window on the testing backend at 1280 × 820, and how it settles, presses and finds an element's middle.
    fn testing_window() -> AppWindow {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui
    }

    fn settled(ui: &AppWindow) -> slint::SharedPixelBuffer<slint::Rgba8Pixel> {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap()
    }

    fn click_middle(ui: &AppWindow, e: &i_slint_backend_testing::ElementHandle) {
        let (at, size) = (e.absolute_position(), e.size());
        press(ui.window(), at.x + size.width / 2.0, at.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
        settled(ui);
    }

    /// The first run's online lookups: Settings' own switches, each flipped as Settings flips it, and Continue
    /// on with nothing to pick.
    #[test]
    fn the_online_lookups_are_settings_own_switches() {
        use nori_core::setup::SetupStep;
        let ui = testing_window();
        let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let today = crate::look::Today { month: 10, day: 19, southern: false };
        let mut setup = crate::setup::Setup::new(nori_core::setup::setup_steps(false));
        assert!(setup.next());
        assert_eq!(setup.step(), SetupStep::Online);
        ui.set_first_run_words(words::first_run());
        ui.set_setup_open(true);
        setup.show(&ui);
        let rows = crate::settings::setup_online_rows(&nori_core::settings::StoredPrefs::default(), &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), today);
        let names: Vec<String> = rows.iter().map(|r| r.name.to_string()).filter(|n| !n.is_empty()).collect();
        assert_eq!(names, ["lyricsOnline", "autoEqDownload", "similarListenBrainz"]);
        ui.set_setup_rows(rows);
        let did = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = did.clone();
        ui.on_setting_toggled(move |name, on| seen.borrow_mut().push(format!("{name} {on}")));
        let seen = did.clone();
        ui.on_setup_next(move || seen.borrow_mut().push("next".into()));
        ui.show().unwrap();
        keep_shot(&settled(&ui), "setup-online");
        let lines: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "SettingLine").collect();
        let toggle = line_named(ui.get_setup_rows(), lines, "similarListenBrainz").query_descendants().match_inherits("Toggle").find_first().expect("its switch");
        click_middle(&ui, &toggle);
        let pill = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "WidePill").next().expect("Continue");
        click_middle(&ui, &pill);
        assert_eq!(*did.borrow(), ["similarListenBrainz false", "next"]);
    }

    /// Writes `shot` to `NORI_DESKTOP_SHOTS`/`name`.ppm when that is set.
    fn keep_shot(shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, name: &str) {
        let Some(dir) = std::env::var_os("NORI_DESKTOP_SHOTS") else { return };
        let mut ppm = format!("P6 {} {} 255\n", shot.width(), shot.height()).into_bytes();
        ppm.extend(shot.as_bytes().chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), ppm);
    }

    /// The line of model `rows` named `name` among `lines` (each row's `SettingLine`, in order).
    fn line_named(rows: ModelRc<crate::SettingRow>, lines: Vec<i_slint_backend_testing::ElementHandle>, name: &str) -> i_slint_backend_testing::ElementHandle {
        let at = rows.iter().position(|r| r.name == name).unwrap_or_else(|| panic!("no row {name}: {:?}", rows.iter().map(|r| r.name.to_string()).collect::<Vec<_>>()));
        assert_eq!(lines.len(), rows.row_count(), "a line per row");
        lines.into_iter().nth(at).unwrap()
    }

    /// A device's plugin pages open in its dialog: a page row opens its page under its name with a way back,
    /// a page on it opens over it, back returns a page at a time, a flags row is its options as chips, a
    /// switch to Night repaints a page open, and Done or a press beside it closes the dialog from any page.
    #[test]
    fn a_devices_plugin_pages_open_in_its_dialog_with_back() {
        use i_slint_backend_testing::ElementHandle;
        use nori_core::settings::{StoredPrefs, ThemeMode};
        let ui = testing_window();
        let today = crate::look::Today { month: 10, day: 19, southern: false };
        let paint = |theme| crate::look::plain(&Default::default(), &StoredPrefs { theme, ..Default::default() }, false, today).paint(&ui);
        paint(ThemeMode::Light);
        let plugged = Rc::new(RefCell::new(crate::settings::Plugged { controlled: vec![paged_headphones()], ..Default::default() }));
        let did = Rc::new(RefCell::new(Vec::new()));
        let draw = {
            let (ui, plugged) = (ui.as_weak(), plugged.clone());
            move || dialog_drawn(&ui.unwrap(), &mut plugged.borrow_mut(), &Default::default(), &Default::default(), today)
        };
        let (seen, p, redraw) = (did.clone(), plugged.clone(), draw.clone());
        ui.on_setting_action(move |name| {
            seen.borrow_mut().push(name.to_string());
            if let Some(act) = crate::settings::PluginAct::of(&name) {
                p.borrow_mut().dialog_act(act);
                redraw();
            }
        });
        let seen = did.clone();
        ui.on_setting_toggled(move |name, on| seen.borrow_mut().push(format!("{name} {on}")));
        ui.show().unwrap();
        plugged.borrow_mut().dialog_act(crate::settings::PluginAct::DeviceOpen("AA".into()));
        draw();
        settled(&ui);
        let pane = || ElementHandle::find_by_element_type_name(&ui, "Dialog").next().map(|d| d.query_descendants().match_inherits("MenuSheet").find_first().unwrap());
        let lines = || pane().expect("the dialog").query_descendants().match_inherits("SettingLine").find_all();
        let back = || pane().expect("the dialog").query_descendants().match_inherits("IconButton").find_first();
        let open = |name: &str| click_middle(&ui, &line_named(ui.get_device_rows(), lines(), name));
        let shown = || (ui.get_device_name().to_string(), ui.get_device_back(), back().is_some());
        let names = || ui.get_device_rows().iter().map(|r| r.name.to_string()).filter(|n| !n.is_empty()).collect::<Vec<_>>();

        assert_eq!(shown(), ("WH-1000XM5".into(), false, false), "the device's own page: nothing to go back to");
        assert_eq!(names(), ["device-noise:AA", "device-page:dev.sony:touch", "device-page:dev.sony:sound", "plugin-row:dev.sony:auto_pause"], "its pages are rows, not sections");
        keep_shot(&settled(&ui), "device-dialog-main-day");
        open("device-page:dev.sony:sound");
        assert_eq!(shown(), ("Sound".into(), true, true));
        assert_eq!(names(), ["plugin-row:dev.sony:ldac", "device-page:dev.sony:room"], "the rows on it alone");
        keep_shot(&settled(&ui), "device-dialog-sound-day");
        open("device-page:dev.sony:room");
        assert_eq!((shown(), names()), (("Room".into(), true, true), vec!["plugin-row:dev.sony:room_size".to_string()]), "a page on a page");
        click_middle(&ui, &back().unwrap());
        assert_eq!(shown(), ("Sound".into(), true, true), "back one page");

        // Day to Night with a page open: its paper is the new theme's.
        let at = pane().unwrap();
        let paper = |shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
            let (px, py) = ((at.absolute_position().x + at.size().width / 2.0) as usize, at.absolute_position().y as usize + 4);
            let p = shot.as_slice()[py * shot.width() as usize + px];
            slint::Color::from_rgb_u8(p.r, p.g, p.b)
        };
        paint(ThemeMode::Dark);
        let shot = settled(&ui);
        keep_shot(&shot, "device-dialog-sound-night");
        assert_eq!((paper(&shot), shown()), (ui.global::<crate::Theme>().get_ground(), ("Sound".into(), true, true)));
        click_middle(&ui, &back().unwrap());
        keep_shot(&settled(&ui), "device-dialog-main-night");
        paint(ThemeMode::Light);
        assert_eq!(shown(), ("WH-1000XM5".into(), false, false));

        open("device-page:dev.sony:touch");
        let chips = pane().unwrap().query_descendants().match_inherits("Chip").find_all();
        assert_eq!((chips.len(), pane().unwrap().query_descendants().match_inherits("Toggle").find_all().len()), (3, 0), "the flags row is its options as chips, no switches");
        keep_shot(&settled(&ui), "device-dialog-controls-day");
        did.borrow_mut().clear();
        click_middle(&ui, &chips[2]);
        click_middle(&ui, &chips[0]);
        assert_eq!(*did.borrow(), ["plugin-flags:dev.sony:noise_cycle:7 true", "plugin-flags:dev.sony:noise_cycle:2 false"], "a chip switches its option alone");

        let done = pane().unwrap().query_descendants().match_inherits("Capsule").find_first().expect("Done");
        click_middle(&ui, &done);
        assert!(pane().is_none() && !ui.get_device_open(), "Done closes it from a page");
        plugged.borrow_mut().dialog_act(crate::settings::PluginAct::DeviceOpen("AA".into()));
        draw();
        settled(&ui);
        open("device-page:dev.sony:sound");
        open("device-page:dev.sony:room");
        press(ui.window(), 40.0, 780.0, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert!(pane().is_none(), "a press beside it closes it from a page on a page");
        assert_eq!(plugged.borrow().dialog, None);
    }

    #[test]
    fn search_a_long_plugin_choice() {
        use crate::settings::{PluginPage, Plugged};
        use i_slint_backend_testing::ElementHandle;
        use nori_plugins::{PluginRow, RowKind, Value};
        let ui = testing_window();
        ui.global::<crate::PluginMenus>().on_matches(matching_choices);
        ui.global::<crate::Chrome>().set_top_x(120.0);
        ui.global::<crate::Chrome>().set_top_w(1040.0);
        ui.set_view(View::Settings);
        ui.set_plugins_tab(true);
        let mut card = paged_headphones().card;
        card.points.clear();
        card.name = "YouTube Music".into();
        let mut options = vec!["Automatic".to_string()];
        options.extend((1..100).map(|i| format!("Option {i}")));
        options.push("Türkiye".into());
        card.rows = vec![PluginRow {
            id: "home_country".into(), kind: RowKind::Choice, label: "Recommendation country".into(),
            options, value: Some(Value::Choice(0)), ..card.rows.remove(0)
        }];
        let p = Plugged { stack: vec![PluginPage::Plugin(card.id.clone())], cards: vec![card], ..Default::default() };
        ui.set_plugin_top(crate::settings::plugin_top(&p, false));
        ui.set_settings(crate::settings::plugin_rows(&p, &Default::default(), &Default::default(), crate::look::Today::now()));
        let picked = Rc::new(RefCell::new(None));
        let seen = picked.clone();
        ui.on_setting_chosen(move |_, index| *seen.borrow_mut() = Some(index));
        ui.show().unwrap();
        settled(&ui);
        let chooser = ElementHandle::find_by_element_type_name(&ui, "Chooser").next().unwrap();
        click_middle(&ui, &chooser);
        for key in ["t", "u", "r", "k"] {
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key.into() });
        }
        keep_shot(&settled(&ui), "plugin-choice-search");
        ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Return.into() });
        assert_eq!(*picked.borrow(), Some(100));
    }

    /// Settings › Plugins opens a plugin's page rows as pages over its page, under the page's name with the
    /// way back, which returns to the plugin's page.
    #[test]
    fn a_plugins_pages_open_over_its_page_in_settings() {
        use i_slint_backend_testing::ElementHandle;
        use nori_core::settings::StoredPrefs;
        use crate::settings::{PluginAct, PluginPage, Plugged};
        let ui = testing_window();
        let today = crate::look::Today { month: 10, day: 19, southern: false };
        crate::look::plain(&Default::default(), &StoredPrefs::default(), false, today).paint(&ui);
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(120.0);
        chrome.set_top_w(1040.0);
        ui.set_view(View::Settings);
        ui.set_plugins_tab(true);
        // A plugin that isn't a device's: its pages are its own.
        let card = nori_plugins::PluginCard { points: Vec::new(), ..paged_headphones().card };
        let plugged = Rc::new(RefCell::new(Plugged { cards: vec![card], stack: vec![PluginPage::Plugin("dev.sony".into())], ..Default::default() }));
        let draw = {
            let (ui, plugged) = (ui.as_weak(), plugged.clone());
            move || {
                let (ui, p) = (ui.unwrap(), plugged.borrow());
                ui.set_plugin_top(crate::settings::plugin_top(&p, false));
                ui.set_settings(crate::settings::plugin_rows(&p, &Default::default(), &Default::default(), today));
            }
        };
        let (p, redraw) = (plugged.clone(), draw.clone());
        ui.on_setting_action(move |name| {
            match PluginAct::of(&name) {
                Some(PluginAct::SubPage(plugin, page)) => p.borrow_mut().stack.push(PluginPage::Sub { plugin, page }),
                Some(PluginAct::Back) => drop(p.borrow_mut().stack.pop()),
                _ => return,
            }
            redraw();
        });
        draw();
        ui.show().unwrap();
        settled(&ui);
        let lines = || ElementHandle::find_by_element_type_name(&ui, "SettingLine").collect::<Vec<_>>();
        let names = || ui.get_settings().iter().map(|r| r.name.to_string()).filter(|n| n.starts_with("plugin-row") || n.starts_with("plugin-subpage")).collect::<Vec<_>>();
        assert_eq!(names(), ["plugin-subpage:dev.sony:touch", "plugin-subpage:dev.sony:sound", "plugin-row:dev.sony:auto_pause"]);
        keep_shot(&settled(&ui), "settings-plugin-page");
        click_middle(&ui, &line_named(ui.get_settings(), lines(), "plugin-subpage:dev.sony:sound"));
        assert_eq!((ui.get_plugin_top().title.to_string(), ui.get_plugin_top().back), ("Sound".into(), true));
        assert_eq!(names(), ["plugin-row:dev.sony:ldac", "plugin-subpage:dev.sony:room"]);
        keep_shot(&settled(&ui), "settings-plugin-sound");
        let back = ElementHandle::find_by_element_type_name(&ui, "PluginHead").next().unwrap().query_descendants().match_inherits("IconButton").find_first().expect("back");
        click_middle(&ui, &back);
        assert_eq!(ui.get_plugin_top().title.to_string(), "Sony", "back on the plugin's page");
    }

    /// The main window and its player pill as the app joins them, the pill at x 140 and 1000 wide.
    fn window_and_pill() -> (AppWindow, crate::PlayerBar) {
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_window_width(1280.0);
        chrome.set_window_height(820.0);
        chrome.set_player_x(140.0);
        chrome.set_player_w(1000.0);
        ui.set_has_song(true);
        let bar = player(&ui, |_, _| Image::default()).unwrap();
        dressed().paint(&bar);
        bar.window().set_size(slint::PhysicalSize::new(1000, 64));
        bar.set_room(1000.0);
        bar.set_has_song(true);
        bar.set_now_title("Song".into());
        bar.set_now_artist("Artist".into());
        bar.set_now_artist_id("a1".into());
        ui.show().unwrap();
        bar.show().unwrap();
        (ui, bar)
    }

    pub(crate) fn press(window: &slint::Window, x: f32, y: f32, button: slint::platform::PointerEventButton) {
        let at = slint::LogicalPosition::new(x, y);
        window.dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
        window.dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
        window.dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
    }

    #[test]
    fn a_right_press_on_the_pills_title_opens_the_songs_menu() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let (ui, bar) = window_and_pill();
        ui.on_player_menu(|| ModelRc::new(VecModel::from(vec![crate::SongGo { kind: 17, title: "Sleep timer".into(), enabled: true, ..Default::default() }])));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_player_act(move |kind, _| seen.borrow_mut().push(kind));
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            bar.window().take_snapshot().unwrap();
        };
        settle();
        use slint::platform::PointerEventButton::{Left, Right};
        press(bar.window(), 75.0, 24.0, Right);
        settle();
        // The menu's one line, its foot on the pill's room, beside where the pill was pressed.
        press(ui.window(), 140.0 + 75.0 + 60.0, 820.0 - 96.0 - 6.0 - 16.0, Left);
        settle();
        assert_eq!(*did.borrow(), [17]);
    }

    #[test]
    fn a_right_press_on_an_artists_name_offers_to_play_the_artist() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let (ui, bar) = window_and_pill();
        let played = Rc::new(RefCell::new(Vec::new()));
        let seen = played.clone();
        ui.on_play_artist(move |id, _| seen.borrow_mut().push(id.to_string()));
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            bar.window().take_snapshot().unwrap();
        };
        settle();
        use slint::platform::PointerEventButton::{Left, Right};
        press(bar.window(), 75.0, 41.0, Right);
        settle();
        // Play, the first of its three lines over the pill: Play, Play next, Add to queue.
        press(ui.window(), 140.0 + 75.0 + 60.0, 820.0 - 96.0 - 6.0 - 16.0 - 2.0 * 32.0, Left);
        settle();
        assert_eq!(*played.borrow(), ["a1"]);
    }

    // Follow the laid-out element through a change, including the first frame after a reversal.
    // A correct endpoint alone misses a one-frame reset when the target changes mid-slide.
    #[track_caller]
    fn slide(ui: &AppWindow, position: impl Fn() -> f32, change: impl FnOnce(), frames: usize) -> Vec<f32> {
        let mut path = vec![position()];
        change();
        for i in 0..=frames {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(if i == 0 { 0 } else { 16 }));
            slint::platform::update_timers_and_animations();
            if i == 0 || i == frames { ui.window().take_snapshot().unwrap(); }
            path.push(position());
        }
        // Measure each step as a fraction of this leg, including a partial slide before reversal.
        let distance = path.last().unwrap() - path[0];
        assert!(distance.abs() > 1.0 && (path[1] - path[0]).abs() < 0.1, "{path:?}");
        assert!(path.windows(2).all(|p| (-0.001..0.45).contains(&((p[1] - p[0]) / distance))), "{path:?}");
        path
    }

    #[test]
    fn the_sidebar_narrows_the_page_and_escape_closes_it() {
        let ui = testing_window();
        ui.window().set_size(slint::PhysicalSize::new(1000, 820));
        ui.set_has_song(true);
        ui.set_devices_on(true);
        ui.show().unwrap();
        settled(&ui);
        ui.set_inspector(Panel::Queue);
        settled(&ui);
        let sheet = i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "AppWindow::sheet").next().unwrap();
        let x = || sheet.absolute_position().x;
        let escape = || {
            let key: SharedString = slint::platform::Key::Escape.into();
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.clone() });
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key });
        };
        slide(&ui, x, escape, 17);
        slide(&ui, x, || ui.set_inspector(Panel::Queue), 17);
        assert_eq!((x(), ui.get_dock_w()), (648.0, 352.0), "the page narrows");
        // Close partway and open a different panel before the first slide has finished.
        slide(&ui, x, escape, 6);
        assert!((648.0..1000.0).contains(&x()));
        slide(&ui, x, || ui.set_inspector(Panel::Lyrics), 17);
        assert_eq!(x(), 648.0);
        slide(&ui, x, escape, 17);
        assert_eq!((x(), ui.get_inspector(), ui.get_dock_w()), (1000.0, Panel::None, 0.0));
        ui.global::<Motion>().set_reduced(true);
        ui.set_inspector(Panel::Devices);
        ui.window().take_snapshot().unwrap();
        assert_eq!(x(), 648.0, "reduced motion opens on the first frame");
    }

    #[test]
    fn a_new_notice_catches_the_old_one_on_its_way_out() {
        let ui = testing_window();
        ui.show().unwrap();
        settled(&ui);
        ui.set_note("Saved".into());
        settled(&ui);
        let toast = i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "AppWindow::toast").next().unwrap();
        let y = || toast.absolute_position().y;
        slide(&ui, y, || ui.set_note("".into()), 18);
        let hidden = y();
        slide(&ui, y, || ui.set_note("Saved".into()), 18);
        let shown = y();
        assert!(hidden < 0.0 && shown >= 0.0);
        slide(&ui, y, || ui.set_note("".into()), 6);
        assert!(y() > hidden && y() < shown);
        slide(&ui, y, || ui.set_note("Removed".into()), 18);
        assert_eq!(y(), shown);
        slide(&ui, y, || ui.set_note("".into()), 18);
        assert_eq!(y(), hidden);
    }

    #[test]
    fn scrolling_the_queue_stops_at_the_last_song() {
        use slint::platform::WindowEvent;
        let ui = testing_window();
        ui.set_has_song(true);
        ui.set_picks_loaded(true);
        ui.set_now_title("Song 1".into());
        let jumped = Rc::new(RefCell::new(Vec::new()));
        let seen = jumped.clone();
        ui.on_jump(move |i| seen.borrow_mut().push(i));
        ui.show().unwrap();
        for full in [false, true] {
            ui.set_inspector(if full { Panel::None } else { Panel::Queue });
            ui.set_full_panel(Panel::Queue);
            ui.set_full_player(full);
            for count in [40, 4] {
                let rows = (0..count).map(|i| SongRow { title: format!("Song {}", i + 1).into(), index: i, playing: i == 0, ..Default::default() }).collect::<Vec<_>>();
                ui.set_queue(ModelRc::new(VecModel::from(rows)));
                settled(&ui);
                settled(&ui);
                let panel = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "QueueView").next().unwrap();
                let top = panel.absolute_position();
                let position = slint::LogicalPosition::new(top.x + 120.0, top.y + 200.0);
                ui.window().dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -30_000.0 });
                settled(&ui);
                let y = if count == 40 { top.y + panel.size().height - 87.0 } else { position.y };
                press(ui.window(), position.x, y, slint::platform::PointerEventButton::Left);
                ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 30_000.0 });
                settled(&ui);
                press(ui.window(), position.x, position.y, slint::platform::PointerEventButton::Left);
            }
        }
        assert_eq!(*jumped.borrow(), [39, 2, 2, 2, 39, 2, 2, 2]);
    }

    #[test]
    fn the_queue_follows_the_next_song_to_its_top() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_inspector(Panel::Queue);
        let row = |i: i32, playing: i32| SongRow { title: format!("Song {i}").into(), index: i, playing: i == playing, played: i < playing, ..Default::default() };
        let queue = Rc::new(VecModel::from((0..40).map(|i| row(i, 0)).collect::<Vec<_>>()));
        ui.set_queue(ModelRc::from(queue.clone()));
        let jumped = Rc::new(RefCell::new(Vec::new()));
        let seen = jumped.clone();
        ui.on_jump(move |i| seen.borrow_mut().push(i));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        // A click plays the row under it.
        let play_at = || {
            press(ui.window(), 1100.0, 271.0, slint::platform::PointerEventButton::Left);
            settle();
        };
        play_at();
        for i in 0..40 {
            queue.set_row_data(i, row(i as i32, 10));
        }
        settle();
        play_at();
        let j = jumped.borrow();
        assert_eq!(j.len(), 2, "{j:?}");
        assert_eq!(j[1], j[0] + 10, "{j:?}");
    }

    /// A long queue opens on the song playing, at its top, and makes only the rows in sight: made all at
    /// once, 10,000 songs froze the window for seconds whenever it opened.
    #[test]
    fn a_long_queue_opens_on_the_song_playing_with_only_its_rows_in_sight() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_picks_loaded(true);
        let jumped = Rc::new(RefCell::new(Vec::new()));
        let seen = jumped.clone();
        ui.on_jump(move |i| seen.borrow_mut().push(i));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let row = |i: i32, playing: i32| SongRow { title: format!("Song {i}").into(), index: i, playing: i == playing, played: i < playing, ..Default::default() };
        let click = || {
            press(ui.window(), 1100.0, 271.0, slint::platform::PointerEventButton::Left);
            settle();
        };
        // The row under the pointer with the song playing at the top, as a short queue shows it.
        let mut queue = Rc::new(VecModel::default());
        for (count, playing) in [(40, 0), (10_000, 5_000)] {
            ui.set_inspector(Panel::None);
            settle();
            queue = Rc::new(VecModel::from((0..count).map(|i| row(i, playing)).collect::<Vec<_>>()));
            ui.set_queue(ModelRc::from(queue.clone()));
            ui.set_queue_playing(playing);
            ui.set_inspector(Panel::Queue);
            settle();
            settle();
            let made = i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "QueueView::qrow").count();
            assert!((1..40).contains(&made), "{made} rows made for {count} songs");
            click();
        }
        // A song far down starts: the list goes to it.
        for i in 5_000..=7_000 {
            queue.set_row_data(i, row(i as i32, 7_000));
        }
        ui.set_queue_playing(7_000);
        settle();
        settle();
        click();
        let j = jumped.borrow();
        assert_eq!(j.len(), 3, "{j:?}");
        assert_eq!(j[1..], [j[0] + 5_000, j[0] + 7_000], "{j:?}");
    }

    /// A long list enqueued, then cleared, settles at once, and a few songs added still open one by one: the
    /// list took each of 20,000 rows added or removed as a change of its own, which held the window for seconds.
    #[test]
    fn a_long_list_enqueued_and_cleared_settles_at_once() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_picks_loaded(true);
        ui.set_inspector(Panel::Queue);
        let row = |i: i32| SongRow { title: format!("Song {i}").into(), index: i, playing: i == 0, ..Default::default() };
        let queue = Rc::new(VecModel::from(vec![row(0)]));
        ui.set_queue(ModelRc::from(queue.clone()));
        ui.show().unwrap();
        let frame = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        frame();
        let settled = |rows: Vec<SongRow>| {
            let t = std::time::Instant::now();
            settle(&queue, rows);
            frame();
            t.elapsed()
        };
        let added = settled((0..20_000).map(row).collect());
        assert_eq!(queue.row_count(), 20_000);
        let cleared = settled(vec![row(0)]);
        assert_eq!(queue.row_count(), 1);
        assert!(added < Duration::from_millis(400) && cleared < Duration::from_millis(400), "20,000 songs added in {added:?}, cleared in {cleared:?}");
        settled((0..3).map(row).collect());
        assert!((1..3).all(|i| queue.row_data(i).unwrap().fresh), "a few songs added open one by one");
    }

    /// Scrolled away from the song playing, the queue stays put when the next song starts; scrolled back to
    /// the song playing, it follows again. A wheel's notch scrolls over several frames, as the window gets
    /// it, and the list must not pull it back on any of them.
    #[test]
    fn a_queue_scrolled_away_stays_until_scrolled_back() {
        use slint::platform::WindowEvent;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_picks_loaded(true);
        ui.set_inspector(Panel::Queue);
        let row = |i: i32, playing: i32| SongRow { title: format!("Song {i}").into(), index: i, playing: i == playing, played: i < playing, ..Default::default() };
        // Songs just put in open once: a row made again as it scrolls back into sight is already open.
        let queue = Rc::new(VecModel::from((0..60).map(|i| SongRow { fresh: (11..15).contains(&i), ..row(i, 10) }).collect::<Vec<_>>()));
        ui.set_queue(ModelRc::from(queue.clone()));
        ui.set_queue_playing(10);
        ui.set_queue_from("Album".into());
        let jumped = Rc::new(RefCell::new(Vec::new()));
        let seen = jumped.clone();
        ui.on_jump(move |i| seen.borrow_mut().push(i));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let play = |playing: i32| {
            for i in 0..60 {
                queue.set_row_data(i, row(i as i32, playing));
            }
            ui.set_queue_playing(playing);
            settle();
        };
        let position = slint::LogicalPosition::new(1100.0, 400.0);
        let scroll = |dy: f32| {
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::internal(i_slint_core::input::BackendMouseEvent::Wheel {
                position: i_slint_core::lengths::logical_point_from_api(position), delta_x: 0.0, delta_y: dy,
                phase: i_slint_core::input::TouchPhase::Moved, event_time: None,
            }));
            for _ in 0..40 {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
                slint::platform::update_timers_and_animations();
                ui.window().take_snapshot().unwrap();
            }
        };
        let clicked = || {
            press(ui.window(), 1100.0, 271.0, slint::platform::PointerEventButton::Left);
            settle();
            *jumped.borrow().last().unwrap()
        };
        // Made, then opened, then open.
        settle();
        settle();
        settle();
        assert!((11..15).all(|i| !queue.row_data(i).unwrap().fresh));
        // Song 10 at the top.
        let at = clicked();
        // Ten rows down, song 11 starts: the list stays.
        scroll(-540.0);
        assert_eq!(clicked(), at + 10);
        play(11);
        assert_eq!(clicked(), at + 10);
        // Back up to song 11, which is 54 px further down than song 10 was, then song 12 starts: it is
        // followed to the top.
        scroll(486.0);
        play(12);
        assert_eq!(clicked(), at + 2);
        // From the song playing at the top, a notch of two rows, then a row in small steps.
        scroll(-108.0);
        assert_eq!(clicked(), at + 4);
        for _ in 0..6 {
            scroll(-9.0);
        }
        assert_eq!(clicked(), at + 5);
        // Return without changing songs, then keep following playback.
        click(&ui, "Show current song");
        settle();
        settle();
        assert_eq!(clicked(), at + 2);
        play(13);
        assert_eq!(clicked(), at + 3);
    }

    /// A queue row's right press opens the song's menu there: Play jumps to the row's song, and a line
    /// reaches the app as the queue's (list 3) by the row's list index.
    #[test]
    fn a_right_press_on_a_queue_row_opens_its_songs_menu() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_has_song(true);
        ui.set_inspector(Panel::Queue);
        let rows: Vec<SongRow> = (0..6).map(|i| SongRow { title: format!("Song {i}").into(), index: 100 + i, playing: i == 0, ..Default::default() }).collect();
        ui.set_queue(ModelRc::new(VecModel::from(rows)));
        let menu = vec![crate::SongGo { kind: 5, title: "Play next".into(), enabled: true, ..Default::default() }];
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        ui.on_song_menu(move |list, i, _| {
            seen.borrow_mut().push(format!("menu {list} {i}"));
            ModelRc::new(VecModel::from(menu.clone()))
        });
        let seen = asked.clone();
        ui.on_song(move |list, i, _, how| seen.borrow_mut().push(format!("song {list} {i} {how}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        use slint::platform::PointerEventButton::{Left, Right};
        let row = (1100.0, 271.0);
        // Its 6 px inset, the song's head (53 px with its hairline), then 32 px rows, the menu flipped left
        // of the pointer near the window's edge.
        let entry = |n: f32| row.1 + 6.0 + 53.0 + n * 32.0 + 16.0;
        let x = row.0 - 60.0;
        press(ui.window(), row.0, row.1, Right);
        settle();
        press(ui.window(), x, entry(1.0), Left);
        settle();
        press(ui.window(), row.0, row.1, Right);
        settle();
        press(ui.window(), x, entry(0.0), Left);
        settle();
        let asked = asked.borrow();
        assert_eq!(asked.len(), 4, "{asked:?}");
        let i: i32 = asked[0].trim_start_matches("menu 3 ").parse().unwrap_or_else(|_| panic!("the queue's menu: {asked:?}"));
        assert!((100..106).contains(&i), "{asked:?}");
        assert_eq!(asked[1..], [format!("song 3 {i} 5"), format!("menu 3 {i}"), format!("song 3 {i} -1")]);
    }

    /// The search preview's lines open their menus on a right press: an album's plays next by its id, a
    /// song's acts as the preview's (list 4) by its line.
    #[test]
    fn a_right_press_on_the_search_preview_opens_its_menus() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        // The field as the top pill reports it: 360 px, ending 84 px in from the pill's end.
        ui.global::<crate::Chrome>().set_search_end(84.0);
        ui.global::<crate::Chrome>().set_search_w(360.0);
        let card = |kind: i32, id: &str| Card { id: id.into(), title: id.into(), kind, ..Default::default() };
        ui.set_search_preview(ModelRc::new(VecModel::from(vec![card(-1, "Albums"), card(0, "al1"), card(3, "s1")])));
        ui.set_search_preview_open(true);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_queue_card(move |kind, id, _, _, next| seen.borrow_mut().push(format!("card {kind} {id} {next}")));
        let plugins = ui.global::<crate::PluginMenus>();
        plugins.on_entries(|kind, _, _| ModelRc::new(VecModel::from(if kind == 0 { vec![crate::PluginMenuEntry { label: "Count tracks".into(), scale: 0 }] } else { Vec::new() })));
        let seen = did.clone();
        plugins.on_run(move |kind, i, id, title| seen.borrow_mut().push(format!("plugin {kind} {i} {id} {title}")));
        let menu = vec![crate::SongGo { kind: 6, title: "Add to queue".into(), enabled: true, ..Default::default() }];
        ui.on_song_menu(move |_, _, _| ModelRc::new(VecModel::from(menu.clone())));
        let seen = did.clone();
        ui.on_song(move |list, i, _, how| seen.borrow_mut().push(format!("song {list} {i} {how}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        // Dismiss and refocus while the results are still leaving. They must stay under the field.
        let hits = i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "AppWindow::hits").next().unwrap();
        let top = || hits.absolute_position().y;
        let shown = top();
        slide(&ui, top, || ui.set_search_preview_open(false), 4);
        assert!(top() < shown);
        slide(&ui, top, || ui.set_search_preview_open(true), 12);
        assert_eq!(top(), shown);
        use slint::platform::PointerEventButton::{Left, Right};
        // The preview's lines under its 6 px inset, 64 px down at the top pill's right: the 24 px head,
        // then 48 px lines.
        let (x, album, song) = (864.0, 64.0 + 6.0 + 24.0 + 24.0, 64.0 + 6.0 + 24.0 + 48.0 + 24.0);
        let entry = |y: f32, n: f32| y + 6.0 + 53.0 + n * 32.0 + 16.0;
        press(ui.window(), x, album, Right);
        settle();
        press(ui.window(), x + 60.0, entry(album, 1.0), Left);
        settle();
        // A plugin's action follows the album's own lines.
        press(ui.window(), x, album, Right);
        settle();
        press(ui.window(), x + 60.0, entry(album, 3.0), Left);
        settle();
        press(ui.window(), x, song, Right);
        settle();
        press(ui.window(), x + 60.0, entry(song, 1.0), Left);
        settle();
        assert_eq!(*did.borrow(), ["card 0 al1 true", "plugin 0 0 al1 al1", "song 4 2 6"]);
    }

    /// A queue song dragged two rows down glides into its slot, then is moved once; on the frame the list
    /// takes its new order, the rows are already where they end, with nothing sliding back.
    #[test]
    fn a_dropped_queue_song_lands_where_it_is_let_go() {
        check_queue_drop(true, false);
    }

    #[test]
    fn a_dropped_queue_song_stays_put_if_the_first_frame_is_late() {
        check_queue_drop(false, true);
    }

    fn check_queue_drop(shuffle: bool, late: bool) {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        // Home's For you is read: no placeholder shimmers behind the queue.
        ui.set_picks_loaded(true);
        ui.set_has_song(true);
        ui.set_inspector(Panel::Queue);
        ui.set_shuffle(shuffle);
        let row = |i: i32, n: i32| SongRow { title: format!("Song {n}").into(), index: i, playing: i == 0, ..Default::default() };
        let queue = Rc::new(VecModel::from((0..6).map(|i| row(i, i)).collect::<Vec<_>>()));
        ui.set_queue(ModelRc::from(queue.clone()));
        ui.set_queue_playing(0);
        ui.set_queue_clearable(true);
        let moves = Rc::new(RefCell::new(Vec::new()));
        let (seen, model) = (moves.clone(), queue.clone());
        // As the app does: the session moves the song and the rows are read again, in their new order.
        ui.on_move_queued(move |from, to| {
            seen.borrow_mut().push((from, to));
            let mut order: Vec<i32> = (0..6).collect();
            let n = order.remove(from as usize);
            order.insert(to as usize, n);
            settle(&model, order.into_iter().enumerate().map(|(i, n)| row(if shuffle { n } else { i as i32 }, n)).collect());
        });
        ui.show().unwrap();
        let advance = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
        };
        let pass = |ms: u64| {
            advance(ms);
            ui.window().take_snapshot().unwrap()
        };
        pass(1000);
        let pointer = |e| ui.window().dispatch_event(e);
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        let at = |y: f32| slint::LogicalPosition::new(1100.0, y);
        pointer(PointerMoved { position: at(251.0) });
        pointer(PointerPressed { position: at(251.0), button: Left });
        for y in (251..=363).step_by(8) {
            pointer(PointerMoved { position: at(y as f32) });
            pass(16);
        }
        pointer(PointerReleased { position: at(363.0), button: Left });
        pass(60);
        assert!(moves.borrow().is_empty(), "still gliding into its slot");
        // The event loop can run timers without painting between them.
        if late { advance(100); } else { pass(100); }
        assert_eq!(*moves.borrow(), [(1, 3)], "Song 1 lands two rows down, once");
        let landed = pass(if late { 32 } else { 1 });
        let settled = pass(1000);
        assert!(landed.as_slice() == settled.as_slice(), "the rows land in place, without sliding back first");
    }

    /// A lyrics service dragged past two others moves two places down, once let go.
    #[test]
    fn a_lyrics_service_is_dragged_to_its_rank() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let tab = crate::settings::tabs(&facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::Lyrics)).unwrap() as i32;
        ui.set_view(View::Settings);
        ui.set_settings(crate::settings::rows(&nori_core::settings::StoredPrefs::default(), &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), tab, crate::look::Today { month: 10, day: 19, southern: false }));
        let moved = Rc::new(RefCell::new(Vec::new()));
        let seen = moved.clone();
        ui.on_row_placed(move |kind, id, by| seen.borrow_mut().push((kind, id.to_string(), by)));
        ui.show().unwrap();
        let pass = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        pass(1000);
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        let service = |n: usize| {
            let model = ui.get_settings();
            let title = model.iter().filter(|r| r.kind == crate::settings::RANKED).nth(n).unwrap().title;
            let row = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, &title).next().unwrap();
            row.absolute_position().y + row.size().height / 2.
        };
        // A row steps aside once the drag crosses its midpoint.
        let (start, end) = (service(0), service(2) + 2.);
        let at = |y: f32| slint::LogicalPosition::new(500.0, y);
        ui.window().dispatch_event(PointerMoved { position: at(start) });
        ui.window().dispatch_event(PointerPressed { position: at(start), button: Left });
        for i in 1..=12 {
            ui.window().dispatch_event(PointerMoved { position: at(start + (end - start) * i as f32 / 12.) });
            pass(16);
        }
        ui.window().dispatch_event(PointerReleased { position: at(end), button: Left });
        let landed = pass(32);
        assert!(landed.as_slice() == pass(300).as_slice(), "lyrics rows still moving after the drop");
        assert_eq!(*moved.borrow(), [(6, "LYRICS_PLUS".to_string(), 2)]);
    }

    /// A profile dragged above the one before it moves one place up, once let go; a jam guest's profiles
    /// stay in place.
    #[test]
    fn a_profile_is_dragged_to_its_place() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        ui.set_view(View::Settings);
        let sv = |id: &str| nori_core::settings::SavedServer { id: id.into(), name: id.into(), user: "ann".into(), ..Default::default() };
        let prefs = nori_core::settings::StoredPrefs { servers: vec![sv("a"), sv("b"), sv("c")], active_server_id: "a".into(), ..Default::default() };
        let rows = |guest: bool| {
            let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(guest), ..Default::default() };
            let tab = crate::settings::tabs(&facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::Servers)).unwrap() as i32;
            crate::settings::rows(&prefs, &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), tab, crate::look::Today { month: 10, day: 19, southern: false })
        };
        let moved = Rc::new(RefCell::new(Vec::new()));
        let seen = moved.clone();
        ui.on_row_placed(move |kind, id, by| seen.borrow_mut().push((kind, id.to_string(), by)));
        ui.show().unwrap();
        let pass = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        // Up the names' column from the foot of the page: each touch area pressed and dragged 70 px up,
        // until one moves a row.
        let drag = || {
            for at in touch_points(&ui, (480.0, 100.0, 40.0, 680.0)).into_iter().rev() {
                let up = slint::LogicalPosition::new(at.x, at.y - 70.0);
                ui.window().dispatch_event(PointerMoved { position: at });
                ui.window().dispatch_event(PointerPressed { position: at, button: Left });
                ui.window().dispatch_event(PointerMoved { position: up });
                pass(16);
                pass(180);
                ui.window().dispatch_event(PointerReleased { position: up, button: Left });
                let landed = pass(32);
                if !moved.borrow().is_empty() {
                    assert!(landed.as_slice() == pass(300).as_slice(), "ranked rows still moving after the drop");
                    break;
                }
            }
        };
        ui.set_settings(rows(false));
        pass(1000);
        drag();
        assert_eq!(moved.borrow().first().map(|m| (m.0, m.2)), Some((8, -1)), "{:?}", moved.borrow());
        moved.borrow_mut().clear();
        ui.set_settings(rows(true));
        pass(1000);
        drag();
        assert!(moved.borrow().is_empty(), "{:?}", moved.borrow());

        // Home uses the same drag on a separate page.
        ui.set_view(View::HomeRows);
        let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        ui.set_sub_rows(crate::settings::home_rows(&prefs, &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), crate::look::Today { month: 10, day: 19, southern: false }));
        pass(1000);
        drag();
        assert_eq!(moved.borrow().first().map(|m| m.0), Some(crate::settings::HOME_ROW));
    }

    /// A profile held over the middle of a row that takes it is dropped on that row once let go, and moves
    /// no row; over one that doesn't, it is placed as before.
    #[test]
    fn a_profile_is_dropped_on_another() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.global::<crate::Chrome>().set_top_x(190.0);
        ui.global::<crate::Chrome>().set_top_w(900.0);
        ui.set_view(View::Settings);
        let sv = |id: &str| nori_core::settings::SavedServer { id: id.into(), name: id.into(), user: "ann".into(), ..Default::default() };
        let prefs = nori_core::settings::StoredPrefs { servers: vec![sv("a"), sv("b"), sv("c")], active_server_id: "a".into(), ..Default::default() };
        let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let tab = crate::settings::tabs(&facts.rules.settings).iter().position(|t| *t == crate::settings::Tab::Page(nori_core::settings_pages::SettingsPage::Servers)).unwrap() as i32;
        ui.set_settings(crate::settings::rows(&prefs, &facts, &nori_core::providers::Kinds::builtin(), &Default::default(), tab, crate::look::Today { month: 10, day: 19, southern: false }));
        // Only c takes a.
        ui.global::<crate::ProfileDrops>().on_takes(|held, onto| held == "a" && onto == "c");
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_row_placed(move |_, id, by| seen.borrow_mut().push(format!("placed {id} {by}")));
        let seen = did.clone();
        ui.on_profile_dropped(move |id, onto| seen.borrow_mut().push(format!("dropped {id} {onto}")));
        ui.show().unwrap();
        let pass = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        pass(1000);
        let middles: Vec<f32> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "RankPlate").map(|e| e.absolute_position().y + e.size().height / 2.0).collect();
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        let at = |y: f32| slint::LogicalPosition::new(500.0, y);
        let drag = |from: f32, to: f32| {
            ui.window().dispatch_event(PointerMoved { position: at(from) });
            ui.window().dispatch_event(PointerPressed { position: at(from), button: Left });
            let steps = ((to - from) / 4.0).abs().ceil() as usize;
            for i in 1..=steps {
                ui.window().dispatch_event(PointerMoved { position: at(from + (to - from) * i as f32 / steps as f32) });
                pass(16);
            }
            ui.window().dispatch_event(PointerReleased { position: at(to), button: Left });
            pass(1000);
        };
        drag(middles[0], middles[2]);
        assert_eq!(*did.borrow(), ["dropped a c"]);
        did.borrow_mut().clear();
        drag(middles[0], middles[1] + 6.0);
        assert_eq!(*did.borrow(), ["placed a 1"], "b doesn't take a: past its middle, a goes after it");
    }

    /// A card opens on a click with jams on too, where a right press opens its menu.
    #[test]
    fn a_card_opens_on_a_click_with_jams_on() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.global::<crate::Jam>().set_on(true);
        ui.set_view(View::Albums);
        ui.set_albums(cards((0..4).map(|i| Card { id: i.to_string().into(), title: "Album".into(), ..Default::default() })));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(c.id.to_string()));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        // The first card's cover, under the page's title.
        let at = slint::LogicalPosition::new(100.0, 220.0);
        let button = slint::platform::PointerEventButton::Left;
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
        assert_eq!(*opened.borrow(), ["0"]);
    }

    #[test]
    fn a_press_on_the_sheet_stays_on_it() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_view(View::Albums);
        ui.set_albums(cards((0..24).map(|i| Card { id: i.to_string().into(), title: "Album".into(), ..Default::default() })));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(c.id.to_string()));
        ui.show().unwrap();
        let click = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            // The last column's cover in the second row.
            let at = slint::LogicalPosition::new(1180.0, 450.0);
            let button = slint::platform::PointerEventButton::Left;
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
        };
        click();
        assert_eq!(*opened.borrow(), ["13"], "the card is there");
        ui.set_inspector(Panel::Queue);
        click();
        assert_eq!(*opened.borrow(), ["13"], "the queue sheet over it takes the press");
    }

    #[test]
    fn a_menu_rises_clear_of_the_player() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_window_height(820.0);
        assert_eq!(chrome.invoke_menu_lift(200.0, 300.0), 0.0, "room below");
        assert_eq!(chrome.invoke_menu_lift(700.0, 200.0), 176.0, "its foot meets the player pill's top");
        assert_eq!(chrome.invoke_menu_lift(300.0, 900.0), 224.0, "taller than the room: its top meets the top pill");
    }

    #[test]
    fn playback_only_moves_the_visible_player() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        let player = pill();
        ui.set_display_position_ms(10_000);
        position_shown(&ui, Some(&player), 20_000);
        assert_eq!(ui.get_position_ms(), 20_000, "the control socket keeps the current position");
        assert_eq!(player.get_position_ms(), 20_000);
        assert_eq!(ui.get_display_position_ms(), 10_000, "the hidden fullscreen layout stays still");
        ui.set_full_player(true);
        position_shown(&ui, Some(&player), 30_000);
        assert_eq!(ui.get_display_position_ms(), 30_000, "opening fullscreen shows its current position");
        assert_eq!(player.get_position_ms(), 20_000, "the hidden compact controls stay still");
        ui.set_full_player(false);
        position_shown(&ui, None, 40_000);
        assert_eq!(ui.get_display_position_ms(), 40_000, "an embedded player follows playback");
    }

    // The glyphs drawn in `columns` x `rows` of a snapshot, left to right, as (first column, last column,
    // first row, last row): runs of columns with a pixel apart from the area's top-left one.
    fn glyphs(shot: &SharedPixelBuffer<Rgba8Pixel>, columns: std::ops::Range<usize>, rows: std::ops::Range<usize>) -> Vec<(usize, usize, usize, usize)> {
        let width = shot.width() as usize;
        let px = shot.as_slice();
        let ground = px[rows.start * width + columns.start];
        let inked = |x: usize, y: usize| {
            let p = px[y * width + x];
            (p.r as i32 - ground.r as i32).abs()
                + (p.g as i32 - ground.g as i32).abs()
                + (p.b as i32 - ground.b as i32).abs()
                + (p.a as i32 - ground.a as i32).abs()
                > 60
        };
        let mut found: Vec<(usize, usize, usize, usize)> = Vec::new();
        for x in columns {
            let inked_rows: Vec<usize> = rows.clone().filter(|&y| inked(x, y)).collect();
            let (Some(&top), Some(&bottom)) = (inked_rows.first(), inked_rows.last()) else { continue };
            match found.last_mut() {
                Some(g) if g.1 + 1 == x => *g = (g.0, x, g.2.min(top), g.3.max(bottom)),
                _ => found.push((x, x, top, bottom)),
            }
        }
        found
    }

    #[test]
    fn the_panel_tabs_stand_centered_and_lighting_one_moves_no_other() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_devices_on(true);
        ui.show().unwrap();
        // Where each of the side sheet's tabs is laid out, left edge and width.
        let tabs = |panel: Panel| {
            ui.set_inspector(panel);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "PanelTabs")
                .flat_map(|t| t.query_descendants().match_inherits("TabButton").find_all())
                .map(|b| (b.absolute_position().x, b.size().width))
                .collect::<Vec<_>>()
        };
        let devices = tabs(Panel::Devices);
        assert!(devices.len() >= 3, "{devices:?}");
        for panel in [Panel::Lyrics, Panel::Queue] {
            assert_eq!(tabs(panel), devices, "panel {panel:?}");
        }
        // Centered in the sidebar, at the window's right edge.
        let sidebar = 1280.0 - ui.global::<crate::Theme>().get_panel_w();
        let (first, last) = (devices[0], devices[devices.len() - 1]);
        assert!(((first.0 - sidebar) - (1280.0 - last.0 - last.1)).abs() < 1.0, "{devices:?} from {sidebar}");
    }

    #[test]
    fn back_keeps_its_place_on_home() {
        use i_slint_backend_testing::ElementHandle;
        let ui = testing_window();
        let bar = top(&ui).unwrap();
        dressed().paint(&bar);
        bar.window().set_size(slint::LogicalSize::new(1040.0, 48.0));
        bar.set_room(1040.0);
        bar.set_tab(View::Home);
        bar.show().unwrap();
        let visits = Rc::new(RefCell::new(0));
        let seen = visits.clone();
        ui.on_back(move || *seen.borrow_mut() += 1);
        let mut positions = Vec::new();
        for (view, count) in [(View::Home, 0), (View::Page, 1), (View::Home, 1)] {
            bar.set_view(view);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            keep_shot(&bar.window().take_snapshot().unwrap(), &format!("back-{view:?}"));
            let back = ElementHandle::find_by_accessible_label(&bar, "Back").next().unwrap();
            let home = ElementHandle::find_by_element_type_name(&bar, "TabButton").next().unwrap();
            positions.push((back.absolute_position().x, home.absolute_position().x));
            press(bar.window(), back.absolute_position().x + back.size().width / 2.0, 24.0, slint::platform::PointerEventButton::Left);
            assert_eq!(*visits.borrow(), count);
        }
        assert!(positions.windows(2).all(|p| p[0] == p[1]));
    }

    #[test]
    fn the_album_opens_while_playing_on_another_device() {
        use i_slint_backend_testing::ElementHandle;
        let ui = testing_window();
        let bar = player(&ui, |_, _| Image::default()).unwrap();
        dressed().paint(&bar);
        bar.window().set_size(slint::LogicalSize::new(1040.0, 64.0));
        bar.set_room(1040.0);
        bar.set_has_song(true);
        bar.set_now_title("INTRO!".into());
        bar.set_now_artist("Artist".into());
        bar.set_now_album("Album".into());
        bar.set_now_album_id("a7".into());
        bar.set_now_source("server".into());
        bar.set_playing_on("Playing on another device".into());
        bar.set_devices_on(true);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.global::<crate::Go>().on_album(move |id, source| seen.borrow_mut().push((id.to_string(), source.to_string())));
        bar.show().unwrap();
        keep_shot(&bar.window().take_snapshot().unwrap(), "remote-album");
        assert!(ElementHandle::find_by_accessible_label(&bar, "Playing on another device").next().is_some());
        let album = ElementHandle::find_by_accessible_label(&bar, "Album").next().unwrap();
        press(bar.window(), album.absolute_position().x + 5.0, album.absolute_position().y + 5.0, slint::platform::PointerEventButton::Left);
        assert_eq!(*opened.borrow(), [("a7".to_owned(), "server".to_owned())]);
    }

    #[test]
    fn album_captions_read_on_bright_and_dark_covers() {
        let ui = testing_window();
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::Album);
        ui.show().unwrap();
        let today = crate::look::Today { month: 10, day: 19, southern: false };
        let prefs = nori_core::settings::StoredPrefs::default();
        for (dark, color) in [(true, 0xffffeedd), (false, 0xff181428)] {
            let c = nori_look::cover::derive(&[color], 1, 1, false);
            crate::look::cover(&Default::default(), &prefs, dark, today, &c).paint(&ui);
            let frame = settled(&ui);
            let dim = ui.global::<crate::Theme>().get_dim().to_argb_u8();
            let ink = nori_look::color::luminance(u32::from_be_bytes([255, dim.red, dim.green, dim.blue])) + 0.05;
            let px = frame.as_slice()[220 * frame.width() as usize + 800];
            assert_eq!(Color::from_rgb_u8(px.r, px.g, px.b), ui.global::<crate::Theme>().get_ground());
            let bg = nori_look::color::luminance(u32::from_be_bytes([255, px.r, px.g, px.b])) + 0.05;
            assert!(ink.max(bg) / ink.min(bg) >= 4.5, "dark {dark}, caption contrast {}", ink.max(bg) / ink.min(bg));
        }
    }

    #[test]
    fn full_cover_keeps_the_seek_bars_edges_on_pause() {
        use i_slint_backend_testing::ElementHandle;
        let ui = testing_window();
        ui.on_art(|_, _, _| sample_cover("paper"));
        ui.set_now_art("paper".into());
        ui.set_has_song(true);
        ui.set_full_player(true);
        ui.show().unwrap();
        for (width, height) in [(1280, 820), (1000, 560)] {
            ui.window().set_size(slint::PhysicalSize::new(width, height));
            for playing in [true, false] {
                ui.set_playing(playing);
                settled(&ui);
                let shot = settled(&ui);
                let cover = ElementHandle::find_by_element_type_name(&ui, "Art").find(|e| e.size().width > 150.0).unwrap();
                let y = (cover.absolute_position().y + cover.size().height / 2.0) as usize;
                let row = &shot.as_slice()[y * width as usize..][..width as usize / 2];
                let mid = row.len() / 2;
                let edge = (ui.get_full_seek_width() / 2.0).round() as usize;
                assert!(edge >= 124 && edge < mid);
                // Inspect the painted pixels. A scale transform leaves the layout bounds unchanged.
                for x in [mid - edge + 2, mid + edge - 3] {
                    assert_ne!(row[x], row[0], "{width} × {height}, playing {playing}, x {x}");
                }
            }
        }
    }

    #[test]
    fn full_player_panels_share_the_tabs_left_edge() {
        use i_slint_backend_testing::ElementHandle;
        let ui = testing_window();
        ui.set_playing(true);
        ui.set_devices_on(true);
        ui.set_full_player(true);
        ui.set_full_panel(Panel::Queue);
        ui.set_queue_settings(crate::settings::queue_settings(Default::default(), false));
        ui.show().unwrap();
        settled(&ui);
        let tabs = ElementHandle::find_by_element_type_name(&ui, "PanelTabs").find(|e| e.absolute_position().x > 500.0).unwrap();
        let icon = tabs.query_descendants().match_inherits("Icon").find_first().unwrap();
        let first = ElementHandle::find_by_element_type_name(&ui, "QueueModePill").next().unwrap();
        let mode_icon = first.query_descendants().match_inherits("Icon").find_first().unwrap();
        assert!((mode_icon.absolute_position().x - icon.absolute_position().x).abs() <= 1.0);
        assert!(first.size().width <= 128.0);
        let back = ElementHandle::find_by_accessible_label(&ui, "Back").next().unwrap();
        assert_eq!(back.absolute_position().x, 16.0);
        assert_eq!(back.absolute_position().y, tabs.absolute_position().y);
        let cover = ElementHandle::find_by_element_type_name(&ui, "Art").find(|e| e.size().width > 300.0).unwrap();
        ui.set_traffic_lights(true);
        settled(&ui);
        assert_eq!(back.absolute_position().x, 16.0);
        assert!(back.absolute_position().y >= 44.0, "below the draggable title strip");
        assert!(back.absolute_position().x + back.size().width + 8.0 <= cover.absolute_position().x);
        ui.set_lyrics_lines(ModelRc::new(VecModel::from(vec![crate::SungLine { text: "First line".into(), ..Default::default() }])));
        ui.set_full_panel(Panel::Lyrics);
        settled(&ui);
        let lyric = ElementHandle::find_by_accessible_label(&ui, "First line").next().unwrap();
        assert_eq!(lyric.absolute_position().x, icon.absolute_position().x);
        ui.set_devices(ModelRc::new(VecModel::from(vec![crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() }])));
        ui.set_full_panel(Panel::Devices);
        settled(&ui);
        let device = ElementHandle::find_by_element_type_name(&ui, "PanelRow").next().unwrap();
        assert_eq!(device.absolute_position().x + 6.0, icon.absolute_position().x);
    }

    #[test]
    fn queue_modes_wait_for_a_choice_even_when_off() {
        let ui = testing_window();
        ui.set_has_song(true);
        let prefs = nori_core::settings::StoredPrefs { auto_fill: None, ..Default::default() };
        let modes = crate::settings::queue_settings(prefs, false);
        ui.set_queue_settings(modes.clone());
        ui.set_queue_keepable(true);
        ui.set_queue_next("8 songs".into());
        let choices = Rc::new(RefCell::new(Vec::new()));
        let seen = choices.clone();
        ui.on_setting_chosen(move |name, i| seen.borrow_mut().push((name, i)));
        ui.show().unwrap();
        settled(&ui);
        for full in [false, true] {
            ui.set_inspector(if full { Panel::None } else { Panel::Queue });
            ui.set_full_player(full);
            ui.set_full_panel(Panel::Queue);
            settled(&ui);
            let queue = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "QueueView").find(|e| e.size().width > 0.).unwrap();
            let center = |label: &'static str| {
                let button = queue.query_descendants().match_predicate(move |e| e.accessible_label().is_some_and(|l| l == label)).find_first().unwrap();
                button.absolute_position().x + button.size().width / 2.
            };
            assert!((center("Add to playlist") - center("Repeat")).abs() < 1., "right actions share a center");
            for mode in modes.iter() {
                let label = format!("{}: {}", mode.title, mode.options.row_data(0).unwrap());
                choose_option(&ui, &label, 2);
            }
            assert_eq!(&*choices.borrow(), &[("autoMix".into(), 2), ("autoFill".into(), 2)]);
            choices.borrow_mut().clear();
        }
    }

    #[test]
    fn the_queue_head_shows_what_the_queue_offers() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.show().unwrap();
        ui.set_inspector(Panel::Queue);
        // Clear stands on the "Playing next" line, so a song follows the one playing.
        ui.set_queue(ModelRc::new(VecModel::from(vec![SongRow { title: "Song".into(), playing: true, ..Default::default() }, SongRow { title: "Next".into(), index: 1, ..Default::default() }])));
        for (clearable, keepable) in [(false, false), (true, false), (false, true), (true, true)] {
            ui.set_queue_clearable(clearable);
            ui.set_queue_keepable(keepable);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let shown = |label: &'static str| {
                i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "QueueView")
                    .flat_map(|q| q.query_descendants().match_predicate(move |e| e.accessible_label().is_some_and(|l| l == label)).find_all())
                    .count()
                    == 1
            };
            assert_eq!((shown("Clear"), shown("Add to playlist")), (clearable, keepable));
        }
    }

    #[test]
    fn a_sideways_scroll_leaves_the_lyrics_in_place() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        // A row wider than either view, as one measured a hair narrower than the window draws it.
        let row = "All that I want is a little bit of buh-duh-dabba-dabba-dabba";
        let line = crate::SungLine { text: row.into(), backing: SharedString::default(), right: false, background: false };
        ui.set_lyrics_lines(ModelRc::new(VecModel::from(vec![line])));
        let rows = || ModelRc::new(VecModel::from(vec![SharedString::from(row)]));
        ui.set_lyrics_side_rows(rows());
        ui.set_lyrics_full_rows(rows());
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
        };
        ui.set_full_panel(Panel::Lyrics);
        for (view, inspector, full) in [("side", Panel::Lyrics, false), ("Now Playing", Panel::None, true)] {
            ui.set_inspector(inspector);
            ui.set_full_player(full);
            settle();
            let text = || {
                let found: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, row).map(|t| t.absolute_position()).collect();
                assert_eq!(found.len(), 1, "{view}");
                found[0]
            };
            let before = text();
            let position = slint::LogicalPosition::new(before.x + 40.0, before.y + 10.0);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x: -200.0, delta_y: 0.0 });
            settle();
            assert_eq!(text(), before, "{view}");
        }
    }

    #[test]
    fn the_pills_seal_matches_the_output_beside_it() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        for dark in [false, true] {
            let bar = crate::PlayerBar::new().unwrap();
            let look = crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), dark, crate::look::Today { month: 10, day: 19, southern: false });
            look.paint_pill(&bar);
            assert_eq!(bar.global::<crate::Theme>().get_idle_icon(), bar.global::<crate::Theme>().get_dim());
            assert_eq!(bar.global::<crate::Chrome>().get_tint(), crate::compositor::PILL_TINT);
            bar.window().set_size(slint::PhysicalSize::new(1200, 64));
            bar.set_room(1200.0);
            bar.set_has_song(true);
            bar.set_devices_on(true);
            bar.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let shot = bar.window().take_snapshot().unwrap();
            // Right of the transport: the seal, then where the sound goes.
            let found = glyphs(&shot, 806..1200, 8..56);
            let (seal, speaker) = (found[0], found[1]);
            let height = |g: (usize, usize, usize, usize)| g.3 - g.2 + 1;
            assert!(height(seal).abs_diff(height(speaker)) <= 1, "dark {dark}: seal {seal:?}, speaker {speaker:?}");
            // A glyph's ink: its pixel furthest from the pill under it.
            let ground = shot.as_slice()[8 * 1200 + 806];
            let apart = |p: Rgba8Pixel, q: Rgba8Pixel| (p.r as i32 - q.r as i32).abs() + (p.g as i32 - q.g as i32).abs() + (p.b as i32 - q.b as i32).abs();
            let ink = |g: (usize, usize, usize, usize)| (g.2..=g.3).flat_map(|y| (g.0..=g.1).map(move |x| (x, y)))
                .map(|(x, y)| shot.as_slice()[y * 1200 + x]).max_by_key(|&p| apart(p, ground)).unwrap();
            assert!(apart(ink(seal), ink(speaker)) <= 24, "dark {dark}: seal {:?}, speaker {:?}", ink(seal), ink(speaker));
        }
    }

    /// However narrow the pill, its buttons stay in it and clear of the seek bar: the song's words go before
    /// them, and last the devices, lyrics and the queue fold into one button for the panel shown last.
    #[test]
    fn the_pills_buttons_fit_however_narrow() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, ..Default::default() },
        ))).unwrap();
        let mut seen = Vec::new();
        for room in [376.0f32, 440.0, 540.0, 620.0, 1200.0] {
            for open in [Panel::None, Panel::Queue] {
                let bar = pill();
                bar.window().set_size(slint::LogicalSize::new(room, 64.0));
                bar.set_room(room);
                bar.set_has_song(true);
                bar.set_devices_on(true);
                bar.set_now_title("Paper Boats".into());
                bar.set_duration_ms(183_000);
                bar.set_inspector(open);
                bar.show().unwrap();
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
                let span = |label: &str| {
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(&bar, label)
                        .find(|e| e.is_valid() && e.computed_opacity() > 0.99)
                        .map(|e| (e.absolute_position().x, e.absolute_position().x + e.size().width))
                };
                let case = format!("room {room}, {open:?}");
                let seek_end = span("3:03").expect(&case).1;
                let shown: Vec<_> = ["Favorite", "Devices", "Lyrics", "Queue"].into_iter().filter(|l| span(l).is_some()).collect();
                for label in &shown {
                    let (from, to) = span(label).unwrap();
                    assert!(from >= seek_end && to <= room - 12.0 + 0.5, "{case}: {label} spans {from}..{to}, the seek bar ends at {seek_end}");
                }
                seen.push((room, open, span("Paper Boats").is_some(), shown));
            }
        }
        let panels = |o: Panel| seen.iter().filter(|s| s.1 == o).map(|s| (s.0, s.2, s.3.len())).collect::<Vec<_>>();
        // (room, the song's words shown, buttons shown): the words go first, then the three panels' buttons fold
        // into one, open or not.
        assert_eq!(panels(Panel::None), [(376.0, false, 2), (440.0, false, 2), (540.0, false, 4), (620.0, true, 4), (1200.0, true, 4)]);
        assert_eq!(panels(Panel::Queue), [(376.0, false, 2), (440.0, false, 2), (540.0, false, 4), (620.0, true, 4), (1200.0, true, 4)]);
    }

    /// A pill too narrow for the devices', lyrics' and queue's buttons keeps one: it is named after the panel shown
    /// last, opens it and closes whichever is open. The devices' panel, once remote control is off, gives way to
    /// the queue.
    #[test]
    fn a_narrow_pill_keeps_one_button_for_the_last_panel() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, ..Default::default() },
        ))).unwrap();
        // The narrowest pill: beside the sidebar in the narrowest window that docks it.
        for (last, devices, name, opens) in [
            (Panel::Lyrics, true, "Lyrics", Panel::Lyrics),
            (Panel::Devices, true, "Devices", Panel::Devices),
            (Panel::Queue, true, "Queue", Panel::Queue),
            (Panel::Devices, false, "Queue", Panel::Queue),
        ] {
            let bar = pill();
            bar.window().set_size(slint::LogicalSize::new(376.0, 64.0));
            bar.set_room(376.0);
            bar.set_has_song(true);
            bar.set_devices_on(devices);
            bar.set_last_panel(last);
            let asked = Rc::new(RefCell::new(Vec::new()));
            let seen = asked.clone();
            bar.on_set_inspector(move |p| seen.borrow_mut().push(p));
            bar.show().unwrap();
            let settle = || {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
            };
            settle();
            let shown = |label: &str| {
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&bar, label).find(|e| e.is_valid() && e.computed_opacity() > 0.99)
            };
            let panels: Vec<_> = ["Devices", "Lyrics", "Queue"].into_iter().filter(|l| shown(l).is_some()).collect();
            assert_eq!(panels, [name], "{last:?}, devices {devices}: one button");
            let button = shown(name).unwrap();
            let (p, size) = (button.absolute_position(), button.size());
            press(bar.window(), p.x + size.width / 2.0, p.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
            bar.set_inspector(opens);
            settle();
            press(bar.window(), p.x + size.width / 2.0, p.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
            assert_eq!(*asked.borrow(), [opens, Panel::None], "{last:?}, devices {devices}: it opens the panel, then closes it");
        }
    }

    #[test]
    fn text_without_a_colour_takes_the_themes_ink() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        for dark in [false, true] {
            let ui = AppWindow::new().unwrap();
            crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), dark, crate::look::Today { month: 10, day: 19, southern: false }).paint(&ui);
            let ink = ui.global::<crate::Palette>().get_foreground().color().to_argb_u8();
            let light = nori_look::color::luminance(u32::from_be_bytes([ink.alpha, ink.red, ink.green, ink.blue])) > 0.5;
            assert_eq!(light, dark, "dark {dark}: {ink:?}");
        }
    }

    #[test]
    fn the_pills_transport_stays_put_whatever_the_song_says() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = pill();
        let (w, h) = (1000u32, 64u32);
        bar.window().set_size(slint::PhysicalSize::new(w, h));
        bar.set_room(w as f32);
        bar.set_has_song(true);
        bar.show().unwrap();
        // The middle third, which only the transport and the seek bar draw into.
        let middle = |title: &str, artist: &str, album: &str| {
            bar.set_now_title(title.into());
            bar.set_now_artist(artist.into());
            bar.set_now_album(album.into());
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let shot = bar.window().take_snapshot().unwrap();
            let px = shot.as_slice();
            (0..h as usize).flat_map(|y| px[y * w as usize + w as usize / 3..y * w as usize + 2 * w as usize / 3].to_vec()).collect::<Vec<_>>()
        };
        let with_album = middle("Paper Boats", "fakemink", "Some Album");
        assert!(with_album == middle("Paper Boats", "fakemink", ""), "a song without an album");
        assert!(with_album == middle("A Long Title (Official Music Video) [Remastered]", "One, Two & Three", "A Long Album Name"), "a long song");
    }

    #[test]
    fn the_top_pills_search_is_typed_in_where_it_is() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = TopBar::new().unwrap();
        bar.window().set_size(slint::PhysicalSize::new(1000, 48));
        bar.set_room(1000.0);
        bar.show().unwrap();
        let typed = Rc::new(RefCell::new(Vec::<String>::new()));
        let typing = Rc::new(std::cell::Cell::new(false));
        let went = Rc::new(RefCell::new(Vec::<View>::new()));
        let g = went.clone();
        bar.on_go(move |v| g.borrow_mut().push(v));
        let t = typed.clone();
        bar.on_search_edited(move |s| t.borrow_mut().push(s.into()));
        let k = typing.clone();
        bar.on_typing(move |on| k.set(on));
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
            slint::platform::update_timers_and_animations();
        };
        let key = |text: &str| {
            bar.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.into() });
            bar.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: text.into() });
        };
        // The capsule sits left of the settings button at the pill's right end.
        let at = slint::LogicalPosition::new(900.0, 24.0);
        let button = slint::platform::PointerEventButton::Left;
        bar.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
        bar.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
        settle();
        assert!(typing.get(), "a click gives the field the keys");
        assert!(went.borrow().is_empty(), "the page stays, so what is typed shows in the preview");
        key("a");
        key("b");
        assert_eq!(bar.get_search_text(), "ab");
        assert_eq!(typed.borrow().last().map(String::as_str), Some("ab"));
        let said = Rc::new(RefCell::new(Vec::<String>::new()));
        let (st, ac, es) = (said.clone(), said.clone(), said.clone());
        bar.on_search_step(move |by| st.borrow_mut().push(format!("step {by}")));
        bar.on_search_accepted(move || ac.borrow_mut().push("enter".into()));
        bar.on_search_escaped(move || es.borrow_mut().push("escape".into()));
        key(&SharedString::from(slint::platform::Key::DownArrow));
        key(&SharedString::from(slint::platform::Key::UpArrow));
        key("\n");
        assert_eq!(bar.get_search_text(), "ab", "the arrows walk the preview, not the text");
        key(&SharedString::from(slint::platform::Key::Escape));
        settle();
        assert_eq!(*said.borrow(), ["step 1", "step -1", "enter", "escape"]);
        assert!(typing.get(), "the app decides what Escape does (`search_escaped`)");
        // On the search page, Tab and Shift+Tab step through the chips, and the field keeps the keys.
        let chips = said.clone();
        bar.on_search_chip_step(move |by| chips.borrow_mut().push(format!("chip {by}")));
        key(&SharedString::from(slint::platform::Key::Tab));
        bar.set_view(View::Search);
        key(&SharedString::from(slint::platform::Key::Tab));
        key(&SharedString::from(slint::platform::Key::Backtab));
        settle();
        assert_eq!(said.borrow()[4..], ["chip 1", "chip -1"], "Tab away from the search page moves the focus, not a chip");
        bar.invoke_end_search();
        settle();
        assert!(!typing.get(), "ending the search gives the keys back to the page");
    }

    /// While the search field is open, it takes the room the pill has: the settings and the profile's mark stay
    /// inside the pill at its right end, and the field does not run over the tabs, narrow or wide.
    #[test]
    fn the_top_pill_keeps_its_ends_inside_it_while_searching() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let all = LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true };
        let mut off = Vec::new();
        // The pill beside the sidebar in the least window on macOS, up to the widest pill; the current tab is
        // named, while there is room, even while the others are not.
        for room in [464.0f32, 559.0, 560.0, 616.0, 700.0, 819.0, 820.0, 960.0, 1040.0] {
            let mut preview_w = None;
            for (focused, previewing) in [(false, false), (true, false), (true, true), (false, true)] {
                let bar = TopBar::new().unwrap();
                dressed().paint(&bar);
                bar.window().set_size(slint::LogicalSize::new(room, 48.0));
                bar.set_room(room);
                bar.set_tabs(all.clone());
                bar.set_view(View::Favorites);
                bar.show().unwrap();
                if focused {
                    bar.invoke_focus_search();
                }
                bar.set_previewing(previewing);
                for _ in 0..3 {
                    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
                    slint::platform::update_timers_and_animations();
                    bar.window().take_snapshot().unwrap();
                }
                let case = format!("room {room}, focused {focused}, previewing {previewing}");
                if previewing {
                    match preview_w {
                        None => preview_w = Some(bar.get_search_width()),
                        Some(w) if (bar.get_search_width() - w).abs() > 0.5 => {
                            off.push(format!("{case}: previewing field shrank from {w} to {} without focus", bar.get_search_width()));
                        }
                        _ => {}
                    }
                }
                let span = |e: &ElementHandle| (e.absolute_position().x, e.absolute_position().x + e.size().width);
                let last_tab = ElementHandle::find_by_element_type_name(&bar, "TabButton").map(|e| span(&e).1).fold(0.0, f32::max);
                let search = ElementHandle::find_by_element_id(&bar, "TopContent::field").next().unwrap();
                let field = span(&search);
                if !focused && !previewing {
                    keep_shot(&bar.window().take_snapshot().unwrap(), &format!("compact-{room}"));
                    assert_eq!(search.size().width, 180.0, "{case}: keep the full search field beside the tabs");
                    if room < 560.0 {
                        for tab in ElementHandle::find_by_element_type_name(&bar, "TabButton") {
                            let icon = tab.query_descendants().match_inherits("Icon").find_first().unwrap();
                            let (left, right) = span(&tab);
                            let (start, end) = span(&icon);
                            assert!(((start - left) - (right - end)).abs() < 0.5, "{case}: icon {start}..{end} in {left}..{right}");
                        }
                    }
                }
                if (room - field.1 - bar.get_search_end()).abs() > 0.5 {
                    off.push(format!("{case}: the field ends at {}, the bar says {}", field.1, room - bar.get_search_end()));
                }
                let settings = span(&ElementHandle::find_by_element_type_name(&bar, "IconButton").last().unwrap());
                let mark = span(&ElementHandle::find_by_element_type_name(&bar, "PluginTile").next().unwrap());
                if (mark.1 - (room - 12.0)).abs() > 0.5 {
                    off.push(format!("{case}: the mark ends at {}, not {}", mark.1, room - 12.0));
                }
                if (field.1 + 2.0 - settings.0).abs() > 0.5 || settings.1 + 2.0 + 4.0 > mark.0 + 0.5 {
                    off.push(format!("{case}: field {field:?}, settings {settings:?}, mark {mark:?} are not side by side"));
                }
                if field.0 < last_tab + 2.0 - 0.5 {
                    off.push(format!("{case}: the field {field:?} runs over the tabs, which end at {last_tab}"));
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
        // The preview under the field, in the main window, hangs where the field is.
        let ui = window();
        let bar = top(&ui).unwrap();
        bar.window().set_size(slint::LogicalSize::new(700.0, 48.0));
        bar.set_room(700.0);
        bar.set_tabs(all);
        bar.show().unwrap();
        bar.invoke_focus_search();
        bar.set_previewing(true);
        for _ in 0..3 {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
            slint::platform::update_timers_and_animations();
            bar.window().take_snapshot().unwrap();
        }
        let chrome = ui.global::<crate::Chrome>();
        assert!(bar.get_search_width() > 36.0 && bar.get_search_width() <= 300.0, "the field takes what room there is: {}", bar.get_search_width());
        assert_eq!((chrome.get_search_end(), chrome.get_search_w()), (bar.get_search_end(), bar.get_search_width()));
    }

    #[test]
    fn the_top_pills_tabs_are_the_profiles_sections() {
        use nori_core::settings::LibrarySection::*;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = TopBar::new().unwrap();
        bar.window().set_size(slint::PhysicalSize::new(1000, 48));
        bar.set_room(1000.0);
        bar.show().unwrap();
        let tabs = |bar: &TopBar| i_slint_backend_testing::ElementHandle::find_by_element_type_name(bar, "TabButton").count();
        let server = nori_core::browse::profile_rules(false);
        let server_tabs = library_tabs(&server);
        assert!(server_tabs.downloads && server_tabs.history && server_tabs.genres && server_tabs.decades && server_tabs.folders, "server profile exposes places, genres, decades and folders");
        bar.set_tabs(server_tabs);
        assert_eq!(tabs(&bar), 3, "Home, Library and Favorites");
        let guest = nori_core::browse::profile_rules(true);
        bar.set_tabs(library_tabs(&guest));
        assert_eq!(tabs(&bar), 2, "Home and Library: guests have no Favorites");
        let empty = nori_core::browse::ProfileRules { sections: vec![], ..server.clone() };
        bar.set_tabs(library_tabs(&empty));
        assert_eq!(tabs(&bar), 1, "Home alone when a profile has no library sections");
        let provider = nori_core::browse::ProfileRules { sections: vec![Favourites, Playlists, History], ..server };
        bar.set_tabs(library_tabs(&provider));
        assert_eq!(tabs(&bar), 3, "Home, Library and Favorites");
    }

    #[test]
    fn the_search_preview_steps_past_its_heads_and_round_its_ends() {
        use nori_core::search::{SearchKind, PreviewLine as L};
        let lines = [L::Top, L::Artist { at: 0 }, L::Head { kind: SearchKind::Songs }, L::Song { at: 0 }, L::Song { at: 1 }, L::All];
        let mut found = search_tests::fixture("alpha");
        found.songs[0].is_external = true;
        let cards = ModelRc::new(VecModel::from(preview_cards(&lines, &found)));
        assert_eq!(preview_step(&cards, true, 1, 1), 4, "Library skips the cloud song");
        for (at, by, to) in [(-1, 1, 1), (-1, -1, 5), (1, 1, 3), (3, -1, 1), (5, 1, 1), (1, -1, 5)] {
            assert_eq!(preview_step(&cards, false, at, by), to, "from {at} by {by}");
        }
        assert_eq!(preview_step(&ModelRc::default(), false, -1, 1), -1);
    }

    #[test]
    fn the_wheel_moves_only_the_bar_under_it() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = pill();
        bar.window().set_size(slint::LogicalSize::new(1200.0, 64.0));
        bar.set_room(1200.0);
        bar.set_has_song(true);
        bar.set_duration_ms(200_000);
        let steps = Rc::new(RefCell::new(Vec::new()));
        let seen = steps.clone();
        bar.on_wheel_volume(move |n| seen.borrow_mut().push(("volume", n)));
        let seen = steps.clone();
        bar.on_wheel_seek(move |n| seen.borrow_mut().push(("seek", n)));
        bar.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        bar.window().take_snapshot().unwrap();
        let mut tracks: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&bar, "Bar")
            .map(|e| slint::LogicalPosition::new(e.absolute_position().x + e.size().width / 2.0, e.absolute_position().y + e.size().height / 2.0))
            .collect();
        tracks.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(tracks.len(), 2);
        let scroll = |position, delta_y| bar.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
        let hover = |position| bar.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        hover(tracks[0]);
        scroll(tracks[0], 90.0);
        hover(tracks[1]);
        scroll(tracks[1], -30.0);
        scroll(tracks[1], -30.0);
        scroll(tracks[1], 90.0);
        bar.set_can_seek(false);
        hover(tracks[0]);
        scroll(tracks[0], 90.0);
        assert_eq!(*steps.borrow(), [("seek", 1), ("volume", -1), ("volume", 1)], "{tracks:?}");
    }

    #[test]
    fn volume_and_seek_animate_between_updates() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = pill();
        bar.window().set_size(slint::PhysicalSize::new(1000, 64));
        bar.set_room(1000.0);
        bar.set_has_song(true);
        bar.set_duration_ms(200_000);
        bar.set_position_ms(50_000);
        bar.set_volume(0.2);
        bar.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        bar.window().take_snapshot().unwrap();
        bar.set_position_ms(50_100);
        slint::platform::update_timers_and_animations();
        bar.window().take_snapshot().unwrap();
        assert!(!bar.window().has_active_animations(), "subpixel playback does not animate a full layer every frame");
        let mut tracks: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&bar, "Bar").collect();
        tracks.sort_by(|a, b| a.absolute_position().x.total_cmp(&b.absolute_position().x));
        assert_eq!(tracks.len(), 2);
        for (track, seek) in tracks.iter().zip([true, false]) {
            // Read only the track's center line. The volume icon can change on the first frame.
            let p = track.absolute_position();
            let start = (p.y + track.size().height / 2.0) as usize * 1000 + p.x as usize;
            let sample = |ms| {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
                slint::platform::update_timers_and_animations();
                let shot = bar.window().take_snapshot().unwrap();
                shot.as_slice()[start..start + track.size().width as usize].to_vec()
            };
            let before = sample(1000);
            if seek { bar.set_position_ms(0); } else { bar.set_volume(0.8); }
            let frames: Vec<_> = (0..=17).map(|i| sample(if i == 0 { 0 } else { 16 })).collect();
            let after = sample(1000);
            // Count pixels still different from the settled fill. A reversal increases the count.
            let left: Vec<_> = frames.iter().map(|line| line.iter().zip(&after).filter(|(a, b)| a != b).count()).collect();
            assert!(frames[0] == before, "seek={seek} must start at the previous fill");
            assert!(left[0] > left[5] && left[5] > 0, "seek={seek} {left:?}");
            assert!(left.windows(2).all(|p| p[0] >= p[1] && p[0] - p[1] <= left[0] / 4 + 1) && left.last() == Some(&0), "seek={seek} {left:?}");
        }
    }

    /// The top bar's profiles menu draws them in the order given, the one in use where it stands and not
    /// picked again; a profile picked is the one switched to, and the rows under them do what they say.
    #[test]
    fn the_profiles_menu_switches_to_the_profile_picked() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_top_x(0.0);
        chrome.set_top_w(1280.0);
        let item = |name: &str, on: bool| crate::ProfileItem { name: name.into(), title: name.into(), detail: "elsewhere".into(), on, ..Default::default() };
        ui.set_profiles(ModelRc::new(VecModel::from(vec![item("1", false), item("2", true), item("3", false)])));
        ui.set_profiles_editable(true);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_setting_action(move |name| seen.borrow_mut().push(name.to_string()));
        let seen = did.clone();
        ui.on_open_accounts(move || seen.borrow_mut().push("accounts".into()));
        ui.show().unwrap();
        // Down the menu's column, opened again before each click.
        for y in (60..340).step_by(4) {
            ui.invoke_show_profiles();
            let position = slint::LogicalPosition::new(1100.0, y as f32);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
        }
        let mut switched: Vec<String> = did.borrow().clone();
        switched.dedup();
        assert_eq!(switched, ["server:1", "server:3", "add-server", "accounts"], "the profiles, then the rows under them");
    }

    /// The first screen sends what its rows and plus do, a quiet row too; the form goes back from there.
    #[test]
    fn the_first_screen_sends_what_is_chosen() {
        use crate::settings::{provider_rows, provider_top, Plugged, Shelf};
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        let repo = nori_plugins::Repo { url: nori_plugins::OFFICIAL.into(), official: true, name: None };
        let version = nori_plugins::Version { repo: repo.url.clone(), version: "1.0.0".into(), released: None, url: String::new(), sha256: String::new(), key: None, signature: None };
        let offer = nori_plugins::Offer { repo, id: "a.new".into(), name: "New".into(), about: None, source: None, readme: None, icon: None, points: vec!["provider".into()], category: nori_plugins::Category::Service, versions: vec![version], installed: None, state: nori_plugins::OfferState::New };
        let plugged = Plugged { shelf: Shelf::Read(nori_plugins::Offers { offers: vec![offer], failed: Vec::new() }), ..Default::default() };
        let (prefs, facts) = (nori_core::settings::StoredPrefs::default(), crate::settings::Facts::default());
        ui.set_provider_rows(provider_rows(&plugged, &nori_core::providers::Kinds::builtin(), &prefs, &facts, crate::look::Today::now()));
        ui.set_provider_top(provider_top());
        ui.set_login_choosing(true);
        ui.set_view(View::Login);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_setting_action(move |name| seen.borrow_mut().push(name.to_string()));
        ui.show().unwrap();
        let click = |x: f32, y: f32| {
            let position = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
        };
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
        };
        let press_all = || {
            settle();
            for at in touch_points(&ui, (0.0, 0.0, 1280.0, 820.0)) {
                click(at.x, at.y);
            }
        };
        press_all();
        let got = did.borrow().clone();
        assert!(got.iter().any(|n| n == "provider-own"), "{got:?}");
        assert!(got.iter().any(|n| n == "provider-offer:a.new"), "the quiet row is chosen too: {got:?}");
        assert!(got.iter().any(|n| n == "plugins-sheet"), "the plus: {got:?}");
        did.borrow_mut().clear();
        ui.set_login_form(LoginKind { asks_address: true, ..Default::default() });
        ui.set_login_choosing(false);
        ui.set_login_adding(true);
        // The profile form keeps its own Back button.
        click(60.0, 107.0);
        assert_eq!(*did.borrow(), ["provider-again"]);
        did.borrow_mut().clear();
        ui.set_login_form(LoginKind { sign_in: "Sign in".into(), guest: "Continue as guest".into(), ..Default::default() });
        press_all();
        for act in ["provider-sign-in", "provider-guest"] {
            assert!(did.borrow().iter().any(|n| n == act), "{act}: {:?}", did.borrow());
        }
        did.borrow_mut().clear();
        ui.set_login_adding(false);
        click(32.0, 60.0);
        assert!(did.borrow().is_empty(), "editing a profile, nothing to choose again");
    }

    /// The middle of each touch area drawn where it overlaps `area` (x, y, width, height), top to bottom
    /// and left to right: a press there reaches whatever can be pressed at that place.
    fn touch_points(ui: &AppWindow, area: (f32, f32, f32, f32)) -> Vec<slint::LogicalPosition> {
        let (ax, ay, aw, ah) = area;
        let mut points: Vec<slint::LogicalPosition> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(ui, "TouchArea")
            .filter_map(|e| {
                let (at, size) = (e.absolute_position(), e.size());
                let (x0, y0) = (at.x.max(ax), at.y.max(ay));
                let (x1, y1) = ((at.x + size.width).min(ax + aw), (at.y + size.height).min(ay + ah));
                (x0 < x1 && y0 < y1).then(|| slint::LogicalPosition::new((x0 + x1) / 2.0, (y0 + y1) / 2.0))
            })
            .collect();
        points.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        points
    }

    /// The account sheet of a provider offering a code first: its button asks for the code, which shows
    /// with Open and Copy while it is checked; expired, only a new code is offered.
    #[test]
    fn the_account_sheet_shows_a_code_to_allow() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_signin_open(true);
        ui.set_signin_service("SoundCloud".into());
        ui.set_signin_code_first(true);
        ui.set_signin_window_too(true);
        ui.set_signin_code_words(words::code_words("SoundCloud"));
        ui.set_open_in_browser_text(words::open_in_browser().into());
        ui.set_copy_link_text(words::copy_link().into());
        let did = Rc::new(RefCell::new(Vec::new()));
        for (name, seen) in ["code", "open", "copy", "link", "window", "open-cookie-page"].map(|n| (n, did.clone())) {
            let heard = move || seen.borrow_mut().push(name);
            match name {
                "code" => ui.on_sign_in_code(heard),
                "open" => ui.on_open_code_page(heard),
                "copy" => ui.on_copy_code(heard),
                "link" => ui.on_copy_signin_link(heard),
                "open-cookie-page" => ui.on_open_sign_in_page(heard),
                _ => ui.on_sign_in_window(heard),
            }
        }
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let pressed = || {
            did.borrow_mut().clear();
            settle();
            for position in touch_points(&ui, (440.0, 200.0, 400.0, 420.0)) {
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
            }
            let mut got = did.borrow().clone();
            got.sort();
            got.dedup();
            got
        };
        assert_eq!(pressed(), ["code", "window"], "a code first, a window instead");
        ui.set_signin_code_step(true);
        assert!(pressed().is_empty(), "nothing to press while the code is asked for");
        ui.set_signin_code("UJ6MYK".into());
        ui.set_signin_link("https://a.example/activate/UJ6MYK".into());
        assert_eq!(pressed(), ["copy", "link", "open"]);
        ui.set_signin_link_note(words::browser_unavailable().into());
        assert_eq!(pressed(), ["copy", "link", "open"], "browser failure keeps the code and link usable");
        ui.set_signin_code_expired(true);
        assert_eq!(pressed(), ["code"], "a new code");

        ui.set_signin_code_step(false);
        ui.set_signin_pasting(true);
        ui.set_signin_page_url("https://a.example/sign-in".into());
        ui.set_signin_error(words::no_sign_in_window(nori_sign_in_window::NoWindow::Unavailable).into());
        let fallback = pressed();
        assert!(fallback.contains(&"open-cookie-page") && fallback.contains(&"link"), "{fallback:?}");
    }

    /// A provider with an account and nothing to fill gets two ways on; any other gets its one button.
    #[test]
    fn a_page_offers_what_its_provider_needs() {
        use nori_core::providers::{FieldSpec, FormField, Kinds, ProviderInfo, SignIn};
        use nori_core::settings::ServerKind;
        let info = |fields, sign_in| ProviderInfo { kind: ServerKind::Plugin { id: "a.b".into() }, fields, sign_in, identities: None };
        let web = || vec![SignIn::WebPage { start_url: "https://a.example".into() }];
        let page = login_form(&Kinds::builtin(), &info(Vec::new(), web()), Some("Music from A"), nori_core::providers::FirstStep::Account);
        assert_eq!((page.guest.as_str(), page.sign_in.as_str(), page.note.as_str()), (words::continue_as_guest(), "Sign in to a.b", "Music from A"));
        let form = login_form(&Kinds::builtin(), &info(vec![FieldSpec { what: FormField::Address, advanced: false }], web()), None, nori_core::providers::FirstStep::Form);
        assert_eq!((form.guest.as_str(), form.name.as_str()), ("", "a.b"), "titled with the provider");
    }

    #[test]
    fn a_slow_read_shows_placeholders_that_shimmer_until_its_answer() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_picks_loaded(true);
        ui.set_view(View::Albums);
        ui.show().unwrap();
        let step = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        let idle = step(1000);
        ui.set_loading(true);
        ui.set_sketch(ModelRc::new(VecModel::from(sketch(&Req::Page(PageAsk::Albums { order: AlbumOrder { sort: AlbumSort::Newest, reversed: false }, offset: 0, favorites: false, filter: Default::default() })))));
        let blank = step(1);
        assert!(step(100).as_slice() == blank.as_slice(), "nothing shows inside the quick-load time");
        step(200);
        let shown = step(300);
        assert!(shown.as_slice() != blank.as_slice(), "past it, the albums' places");
        assert!(ui.window().has_active_animations(), "the shimmer runs while they show");
        assert!(step(500).as_slice() != shown.as_slice(), "and moves");
        ui.global::<Motion>().set_reduced(true);
        let still = step(100);
        assert!(step(500).as_slice() == still.as_slice() && !ui.window().has_active_animations(), "reduced motion: they stand still");
        ui.global::<Motion>().set_reduced(false);
        step(100);
        ui.set_loading(false);
        step(1);
        step(1000);
        assert!(!ui.window().has_active_animations(), "nothing runs once the answer shows");
        assert!(step(500).as_slice() == idle.as_slice(), "and the placeholders are gone");
    }

    /// The curves written in app.slint's `Curves` are the core's.
    #[test]
    fn the_curves_are_the_cores() {
        let slint = include_str!("../../desktop-ui/ui/app.slint");
        let written = |name: &str| -> Vec<f32> {
            let line = slint.lines().find(|l| l.trim_start().starts_with(&format!("out property <easing> {name}:"))).unwrap();
            let args = line.split("cubic-bezier(").nth(1).unwrap().split(')').next().unwrap();
            args.split(',').map(|n| n.trim().parse().unwrap()).collect()
        };
        let stage = nori_core::stage::stage();
        assert_eq!((written("move"), written("page")), (stage.move_ease, stage.page_ease));
    }

    /// A change of page, to a tab's root or a page pushed over it, moves for the core's time and then stands.
    #[test]
    fn a_change_of_page_takes_the_cores_time() {
        let _ = slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        )));
        let ui = window();
        ui.global::<Motion>().set_page(nori_core::stage::stage().page_ms.into());
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_picks_loaded(true);
        // Both pages show cards: an empty page moves nothing a frame could show.
        let cards = ModelRc::new(VecModel::from((0..6).map(|i| Card { id: i.to_string().into(), title: format!("Album {i}").into(), ..Default::default() }).collect::<Vec<_>>()));
        ui.set_albums(cards.clone());
        ui.set_shelf_cards(cards);
        ui.show().unwrap();
        let step = |ms: u64| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap()
        };
        let half = nori_core::stage::stage().page_ms as u64 / 2;
        for view in [View::Albums, View::Shelf] {
            ui.set_view(View::Home);
            step(1000);
            ui.set_view(view);
            step(0);
            let midway = step(half);
            let done = step(half);
            assert!(midway.as_slice() != done.as_slice(), "{view:?}: it moves");
            assert!(step(500).as_slice() == done.as_slice(), "{view:?}: and stands once the time is up");
        }
    }

    #[test]
    fn swipe_arrow_tracks_the_hand_and_retracts_only_on_cancel() {
        use i_slint_backend_testing::ElementHandle;
        let ui = testing_window();
        ui.set_view(View::Settings);
        ui.show().unwrap();
        settled(&ui);
        let at = |ms| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            let page = ElementHandle::find_by_element_type_name(&ui, "Fade").next().unwrap();
            let x = page.absolute_position().x;
            if ui.global::<Motion>().get_reduced() || ui.get_history_accepted() {
                assert_eq!(x, 0.);
            } else if ui.get_history_swipe() != 0. {
                let shift = ui.get_history_swipe() * ui.global::<Motion>().get_page_shift() * 0.375;
                assert!((x - shift).abs() <= 0.5, "the current page follows the pull, got {x} for {shift}");
            }
            ElementHandle::find_by_element_type_name(&ui, "HistoryArrow").next().map(|a| a.absolute_position().x)
        };
        assert_eq!(at(0), None);
        for direction in [1., -1.] {
            ui.set_history_accepted(false);
            ui.set_history_swipe(direction * 0.4);
            let near = at(0).unwrap();
            ui.set_history_swipe(direction);
            let far = at(0).unwrap();
            assert!((far - near) * direction > 0.);
            ui.set_history_swipe(0.);
            assert_eq!(at(0), Some(far));
            assert!((far - at(60).unwrap()) * direction > 0.);
            assert_eq!(at(160), None);

            ui.set_history_swipe(direction);
            assert_eq!(at(0), Some(far));
            ui.set_history_accepted(true);
            ui.set_history_swipe(0.);
            assert_eq!(at(0), None, "the outgoing layer already has the arrow");
        }
        ui.global::<Motion>().set_reduced(true);
        ui.set_history_accepted(false);
        ui.set_history_swipe(0.3);
        let still = at(0).unwrap();
        ui.set_history_swipe(1.);
        assert_eq!(at(0), Some(still));
        ui.set_history_swipe(0.);
        assert_eq!(at(0), None);
    }

    #[test]
    fn pushed_pages_slide_in_without_reversing_or_jumping() {
        let ui = testing_window();
        let stage = nori_core::stage::stage();
        ui.global::<Motion>().set_page(stage.page_ms.into());
        ui.set_picks_loaded(true);
        ui.show().unwrap();
        for view in [
            View::Albums, View::Shelf, View::Favorites, View::Genres, View::Decades,
            View::History, View::Stats, View::Import, View::Downloads, View::Page,
        ] {
            ui.set_view(View::Home);
            settled(&ui);
            ui.set_view(view);
            ui.window().take_snapshot().unwrap();
            let page = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Fade").next().unwrap();
            let mut path = vec![page.absolute_position().x];
            let duration = stage.page_ms as u64;
            for step in 1..=10 {
                let elapsed = duration * step / 10 - duration * (step - 1) / 10;
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(elapsed));
                slint::platform::update_timers_and_animations();
                path.push(page.absolute_position().x);
            }
            if matches!(view, View::Albums | View::Favorites | View::Genres | View::Decades) {
                assert!(path.iter().all(|&x| x == 0.0), "a tab or library section fades in place: {view:?} {path:?}");
            } else {
                assert_eq!(path[0], stage.page_shift, "{view:?}");
                assert!(path.windows(2).all(|p| (0.0..stage.page_shift / 3.0).contains(&(p[0] - p[1]))), "{view:?} {path:?}");
                assert_eq!(path.last(), Some(&0.0), "{view:?}");
            }
        }
    }

    #[test]
    fn mixing_is_only_visible_in_fullscreen() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_mixing_label(words::mixing().into());
        // Home's For you is read: no placeholder shimmers behind the player.
        ui.set_picks_loaded(true);
        ui.set_has_song(true);
        ui.set_playing(true);
        ui.set_now_title("Track".into());
        ui.show().unwrap();
        for full in [false, true] {
            ui.set_full_player(full);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let before = ui.window().take_snapshot().unwrap();
            ui.set_mixing(true);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let during = ui.window().take_snapshot().unwrap();
            assert_eq!(before.as_slice() != during.as_slice(), full, "mixing is shown below the fullscreen seek bar");
            ui.set_mixing(false);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let after = ui.window().take_snapshot().unwrap();
            assert!(before.as_slice() == after.as_slice(), "the indicator disappears when the transition finishes");
        }
    }

    #[test]
    fn fullscreen_does_not_draw_the_hidden_page() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Albums);
        ui.set_albums(ModelRc::new(VecModel::from(vec![crate::Card { art: "page".into(), ..Default::default() }; 50])));
        ui.set_now_art("playing".into());
        let requests = Rc::new(RefCell::new(Vec::<String>::new()));
        let called = requests.clone();
        ui.on_art(move |id, _, _| {
            called.borrow_mut().push(id.to_string());
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(16, 16))
        });
        ui.show().unwrap();
        ui.window().take_snapshot().unwrap();
        ui.set_full_player(true);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        requests.borrow_mut().clear();
        ui.set_covers_rev(1);
        ui.window().take_snapshot().unwrap();
        assert!(requests.borrow().iter().any(|id| id == "playing"));
        assert!(!requests.borrow().iter().any(|id| id == "page"), "the opaque player covers the page, so its covers must not be drawn");
        requests.borrow_mut().clear();
        ui.set_full_player(false);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        assert!(requests.borrow().iter().any(|id| id == "page"), "the page returns when the player closes");
    }

    #[test]
    fn album_views_release_offscreen_covers() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        for view in [View::Albums, View::Home, View::Shelf] {
            let ui = window();
            ui.window().set_size(slint::PhysicalSize::new(1280, 820));
            ui.set_view(view);
            ui.set_picks_loaded(true);
            let cards = ModelRc::new(VecModel::from((0..500).map(|i| crate::Card {
                id: i.to_string().into(), art: i.to_string().into(), title: format!("Album {i}").into(), ..Default::default()
            }).collect::<Vec<_>>()));
            ui.set_albums(cards.clone());
            ui.set_shelf_cards(cards.clone());
            ui.set_shelves(ModelRc::new(VecModel::from(vec![crate::Shelf { loaded: true, cards, ..Default::default() }])));
            let requests = Rc::new(RefCell::new(Vec::<String>::new()));
            let called = requests.clone();
            ui.on_art(move |id, _, _| {
                called.borrow_mut().push(id.to_string());
                Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(16, 16))
            });
            ui.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            assert!(requests.borrow().iter().any(|id| id == "0"));
            let initial = requests.borrow().iter().filter(|id| id.as_str() == "0").count();
            let position = slint::LogicalPosition::new(600.0, if view == View::Home { 250.0 } else { 400.0 });
            let (delta_x, delta_y) = if view == View::Home { (-6000.0, 0.0) } else { (0.0, -3000.0) };
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x, delta_y });
            ui.window().take_snapshot().unwrap();
            assert!(requests.borrow().iter().any(|id| id.parse::<usize>().is_ok_and(|i| i > 20)), "later albums are drawn in view {view:?}: {:?}", requests.borrow());
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x: -delta_x, delta_y: -delta_y });
            ui.window().take_snapshot().unwrap();
            assert!(requests.borrow().iter().filter(|id| id.as_str() == "0").count() > initial, "returning to a row must load it again after its offscreen component was released");
        }
    }

    /// A source's shelf woven in before the rows: each section keeps its own row, so Show all opens the
    /// row it was pressed on (and a source's shelf as it is).
    #[test]
    fn woven_sections_keep_their_rows() {
        use nori_core::settings::HomeRow;
        let rows = [HomeRow::Newest, HomeRow::Recent];
        let feed = nori_core::FeedShelf { title: "Picked".into(), albums: vec![nori_core::Album { id: "a".into(), ..Default::default() }], ..Default::default() };
        let parts: HomeParts = (home_shelves(&rows).into_iter().map(|s| (s, Vec::new())).collect(), vec![feed], vec![HomePlace::Feed { at: 0 }, HomePlace::Row { at: 1 }, HomePlace::Row { at: 0 }]);
        let shown = home_shown(&parts, &rows, |_| None);
        assert_eq!(shown.rows, [None, Some(HomeRow::Recent), Some(HomeRow::Newest)]);
        assert_eq!(shown.shelves.len(), shown.songs.len());
    }

    /// A row shown whole asks for its next page once its end comes within a screen, and only while more
    /// may follow.
    #[test]
    fn show_all_asks_for_more_near_its_end() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Shelf);
        ui.set_shelves(ModelRc::new(VecModel::from(vec![Shelf { title: "Newest".into(), loaded: true, ..Default::default() }])));
        ui.set_shelf_cards(cards((0..60).map(|i| Card { id: i.to_string().into(), ..Default::default() })));
        let asked = Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        ui.on_shelf_more_asked(move || count.set(count.get() + 1));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        let scroll = |by: f32| ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(600.0, 400.0), delta_x: 0.0, delta_y: by });
        scroll(-20000.0);
        settle();
        assert_eq!(asked.get(), 0, "the last page in, nothing more is asked");
        scroll(20000.0);
        settle();
        ui.set_shelf_more(true);
        settle();
        assert_eq!(asked.get(), 0, "at the top of 60 cards the end is more than a screen away");
        scroll(-20000.0);
        settle();
        assert!(asked.get() > 0, "near the end the next page is asked for");
    }

    #[test]
    fn show_all_opens_scrollable_collections() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_picks_loaded(true);
        ui.set_show_all_text(words::show_all().into());
        ui.set_mixing_label(words::mixing().into());
        let shelf = cards((0..100).map(|i| Card { id: i.to_string().into(), art: i.to_string().into(), ..Default::default() }));
        ui.set_shelf_cards(shelf.clone());
        ui.set_shelves(ModelRc::new(VecModel::from(vec![Shelf { title: "Recently played".into(), loaded: true, cards: shelf, ..Default::default() }])));
        let weak = ui.as_weak();
        ui.on_go(move |view| weak.unwrap().set_view(view));
        let weak = ui.as_weak();
        ui.on_back(move || weak.unwrap().set_view(View::Home));
        let requests = Rc::new(RefCell::new(Vec::new()));
        let seen = requests.clone();
        ui.on_art(move |id, _, _| { seen.borrow_mut().push(id.to_string()); Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(16, 16)) });
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let frame = ui.window().take_snapshot().unwrap();
        let dim = ui.global::<crate::Theme>().get_dim().to_argb_u8();
        let links: Vec<_> = frame.as_slice().iter().enumerate().filter(|(i, p)| i % 1280 > 1100 && (100..320).contains(&(i / 1280)) && p.r.abs_diff(dim.red) < 24 && p.g.abs_diff(dim.green) < 24 && p.b.abs_diff(dim.blue) < 24).map(|(i, _)| (i % 1280, i / 1280)).collect();
        assert!(!links.is_empty(), "Show all is visible in the shelf header");
        let position = slint::LogicalPosition::new(links[links.len() / 2].0 as f32, links[links.len() / 2].1 as f32);
        for event in [
            slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left },
            slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left },
        ] { ui.window().dispatch_event(event); }
        assert_eq!(ui.get_view(), View::Shelf, "the shelf's Show all link opens its collection");
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        requests.borrow_mut().clear();
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(600.0, 400.0), delta_x: 0.0, delta_y: -3000.0,
        });
        ui.window().take_snapshot().unwrap();
        assert!(requests.borrow().iter().any(|id| id.parse::<usize>().is_ok_and(|i| i > 20)), "the collection reveals later items by scrolling vertically");
        let bar = top(&ui).unwrap();
        bar.set_view(View::Shelf);
        bar.window().set_size(slint::LogicalSize::new(1040.0, 48.0));
        bar.set_room(1040.0);
        bar.show().unwrap();
        bar.window().take_snapshot().unwrap();
        press(bar.window(), 26.0, 24.0, slint::platform::PointerEventButton::Left);
        assert_eq!(ui.get_view(), View::Home, "the back button returns to Home");
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
    }

    /// Home's shelves are at most 1440 px wide, in the middle of the window, with cards from 150 px: a wide
    /// window gets room at its sides and a larger card before it gets another card in the row.
    #[test]
    fn home_keeps_to_the_middle_of_a_wide_window() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.set_shelves(ModelRc::new(VecModel::from(vec![Shelf { loaded: true, cards: cards((0..12).map(|i| Card { id: i.to_string().into(), ..Default::default() })), ..Default::default() }])));
        ui.show().unwrap();
        // Where the row's first card starts, and how wide a card is.
        let first = |width: u32| {
            ui.window().set_size(slint::PhysicalSize::new(width, 820));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let card = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "CardView").next().expect("a card");
            (card.absolute_position().x.round(), card.size().width.round())
        };
        assert_eq!(first(1728), (144.0, 161.0), "eight cards across 1440, in the middle");
        assert_eq!(first(1280), (40.0, 153.0), "seven cards across");
        assert_eq!(first(760), (32.0, 158.0), "four cards across");
    }

    /// A library grid keeps Home's frame: its margins grow with the window, 1440 px of it at most in the middle,
    /// and cards from 150 px; the cards start under the title, and under the bar where the list has one.
    #[test]
    fn library_grids_keep_homes_frame() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.set_album_sorts(ModelRc::new(VecModel::from(vec![SharedString::from("Title")])));
        ui.set_album_sort_ways(ModelRc::new(VecModel::from(vec![1])));
        let some = || cards((0..12).map(|i| Card { id: i.to_string().into(), ..Default::default() }));
        ui.set_albums(some());
        ui.set_playlists(some());
        ui.show().unwrap();
        let first = |view: View, width: u32| {
            ui.set_view(view);
            ui.window().set_size(slint::PhysicalSize::new(width, 820));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let card = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "CardView").next().expect("a card");
            let (at, size) = (card.absolute_position(), card.size());
            (at.x.round(), at.y.round(), size.width.round())
        };
        for (view, width, want, why) in [
            (View::Albums, 1728, (144.0, 238.0, 161.0), "eight across 1440 in the middle, under the library head and the bar"),
            (View::Albums, 1280, (40.0, 238.0, 153.0), "seven across"),
            (View::Albums, 760, (32.0, 238.0, 158.0), "four across"),
            (View::Playlists, 1728, (144.0, 182.0, 161.0), "under the library head alone"),
            (View::Playlists, 760, (32.0, 182.0, 158.0), "under the library head alone, narrow"),
        ] {
            assert_eq!(first(view, width), want, "{view:?} at {width}: {why}");
        }
    }

    #[test]
    fn page_headers_start_at_the_column_edge() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.set_page_kind(PageLayout::Album);
        ui.set_page_title("Glass Harbour".into());
        ui.set_shelves(ModelRc::new(VecModel::from(vec![Shelf { title: "Recently played".into(), loaded: true, ..Default::default() }])));
        ui.show().unwrap();
        let settle = |view: View, width: u32| {
            ui.set_view(view);
            ui.window().set_size(slint::PhysicalSize::new(width, 820));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
        };
        let at = |label: &str| {
            let found = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().unwrap_or_else(|| panic!("{label} shown"));
            let p = found.absolute_position();
            (p.x.round(), p.y.round())
        };
        for (width, gutter) in [(1728, 144.0), (760, 32.0)] {
            settle(View::Page, width);
            let cover = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Art").find(|a| a.size().width.round() == 240.0).expect("the page's cover");
            let p = cover.absolute_position();
            assert_eq!((p.x.round(), p.y.round()), (gutter, 84.0), "the cover at {width}");
            settle(View::Shelf, width);
            assert_eq!(at("Recently played").0, gutter, "the shelf's title at {width}");
        }
        ui.global::<crate::Chrome>().set_top_x(280.0);
        ui.global::<crate::Chrome>().set_top_w(1040.0);
        settle(View::Page, 1600);
        let cover = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Art").find(|a| a.size().width.round() == 240.0).expect("the page's cover");
        assert_eq!(cover.absolute_position().x.round(), 280.0, "the album in the pills' column");
        settle(View::Shelf, 1600);
        assert_eq!(at("Recently played").0, 80.0, "a full-width page at the gutter");
        settle(View::Equalizer, 1600);
        let (left, top) = at("Equalizer");
        assert_eq!((left, top > 0.0), ((1600.0 - 760.0) / 2.0, true), "the equalizer's title follows its centered editor");
    }

    /// An album opens on what its card knew, in Day and Night: its title, artist, counts and cover show before
    /// the album is read. `NORI_DESKTOP_SHOTS` keeps the page as it opened, before (a bare page) and after.
    #[test]
    fn an_album_opens_on_what_its_card_knew() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let album = nori_core::Album { id: "al".into(), name: "Glass Harbour".into(), artist: "Mira Vale".into(), artist_id: Some("ar".into()), year: 2019, song_count: 12, duration: 2890, cover_art: Some("glass".into()), ..Default::default() };
        let card = album_card(&album);
        for (dark, theme) in [(false, "day"), (true, "night")] {
            let ui = AppWindow::new().unwrap();
            crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), dark, crate::look::Today { month: 10, day: 19, southern: false }).paint(&ui);
            ui.window().set_size(slint::PhysicalSize::new(1280, 820));
            ui.set_view(View::Favorites);
            ui.set_favorite_albums(cards(std::iter::once(card.clone())));
            ui.on_art(|id, _, _| if id.is_empty() { Image::default() } else { Image::from_rgba8(cover_pixels()) });
            let opened = Rc::new(RefCell::new(None));
            let seen = opened.clone();
            ui.on_open_album(move |c| *seen.borrow_mut() = Some(c));
            ui.show().unwrap();
            settled(&ui);
            let title = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Glass Harbour").next().expect("the card");
            let (p, size) = (title.absolute_position(), title.size());
            // The card's cover, over its title.
            press(ui.window(), p.x + size.width / 2.0, p.y - 60.0, slint::platform::PointerEventButton::Left);
            let card = opened.borrow_mut().take().expect("the card opens its album");
            ui.set_page_kind(PageLayout::Album);
            ui.set_view(View::Page);
            settled(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("album-before-{theme}"));
            known_head(&ui, &card);
            ui.set_page_art(card.art.clone());
            settled(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("album-after-{theme}"));
            let shown = |text: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, text).next().is_some();
            assert!(shown("Glass Harbour") && shown("Mira Vale") && shown("2019 · 12 songs · 48:10"), "{theme}");
            assert_eq!(ui.get_page_sub_artist(), "ar", "the artist links to their page");
        }
    }

    /// An artist page shows its about part, as Android's does: the biography four lines long until More, the
    /// pages to read more on, and the similar artists as a shelf at its foot, each opening its page.
    /// `NORI_DESKTOP_SHOTS` keeps it, in Day and Night.
    #[test]
    fn an_artist_page_shows_its_biography_and_similar_artists() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bio = "Mira Vale is a songwriter and producer from the northern coast, known for slow, tidal records built from \
                   field recordings of harbours, ferries and rain. Her first album, Glass Harbour, was made over two winters in a \
                   converted net loft, with a borrowed upright piano and a tape machine. Critics called it a quiet record that \
                   rewards a long listen. She has since toured with a string quartet and scored two films, and her live shows \
                   are known for their long, unhurried sets. <a href=\"https://www.last.fm/music/Mira+Vale\">Read more on Last.fm</a>";
        let info = nori_core::ArtistInfo {
            biography: Some(bio.into()),
            last_fm_url: Some("https://www.last.fm/music/Mira+Vale".into()),
            music_brainz_id: Some("5b11f4ce-a62d-471e-81fc-a69a8278c7da".into()),
            similar: ["Harbour Lights", "Ferry Songs", "North Coast", "Rain Choir", "Net Loft", "Tidal"].iter().enumerate().map(|(i, n)| nori_core::Artist { id: format!("ar{i}"), name: n.to_string(), cover_art: Some(format!("ar{i}")), ..Default::default() }).collect(),
            ..Default::default()
        };
        let about = nori_core::pages::ArtistAbout::of(info);
        let releases = ModelRc::new(VecModel::from(vec![Shelf { title: "Albums".into(), cards: cards((0..4).map(|i| Card { id: format!("al{i}").into(), title: ["Glass Harbour", "Low Tide", "Net Loft", "Winter Ferry"][i].into(), sub: (2019 + i).to_string().into(), art: format!("al{i}").into(), ..Default::default() })), loaded: true, ..Default::default() }]));
        for (dark, theme) in [(false, "day"), (true, "night")] {
            let ui = AppWindow::new().unwrap();
            crate::look::plain(&Default::default(), &nori_core::settings::StoredPrefs::default(), dark, crate::look::Today { month: 10, day: 19, southern: false }).paint(&ui);
            ui.window().set_size(slint::PhysicalSize::new(1280, 1000));
            ui.on_art(|id, _, _| if id.is_empty() { Image::default() } else { Image::from_rgba8(cover_pixels()) });
            let opened = Rc::new(RefCell::new(Vec::new()));
            let seen = opened.clone();
            ui.on_open_artist(move |c| seen.borrow_mut().push(c.id.to_string()));
            let links = Rc::new(RefCell::new(Vec::new()));
            let seen = links.clone();
            ui.on_open_link(move |u| seen.borrow_mut().push(u.to_string()));
            ui.set_page_kind(PageLayout::Artist);
            ui.set_page_title("Mira Vale".into());
            ui.set_page_art("ar".into());
            ui.set_page_caption("4 releases · 41 songs".into());
            ui.set_page_shelves(releases.clone());
            show_about(&ui, &about);
            ui.set_view(View::Page);
            ui.show().unwrap();
            settled(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("artist-about-top-{theme}"));
            // Down past the head to the about part and the shelves.
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(640.0, 500.0), delta_x: 0.0, delta_y: -640.0 });
            settled(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("artist-about-{theme}"));
            let find = |label: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next();
            assert!(find("Similar artists").is_some() && find("Harbour Lights").is_some(), "{theme}: the similar artists' shelf");
            let text = find(about.biography.as_deref().unwrap()).expect("the biography");
            let under = text.absolute_position().y + text.size().height;
            let more = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "More").find(|m| (under..under + 60.0).contains(&m.absolute_position().y));
            let closed = text.size().height;
            click_middle(&ui, &more.expect("More, under a long biography"));
            assert!(text.size().height > closed + 10.0 && find("Less").is_some(), "{theme}: More shows it whole: {closed} then {}", text.size().height);
            click_middle(&ui, &find("MusicBrainz").unwrap());
            assert_eq!(*links.borrow(), ["https://musicbrainz.org/artist/5b11f4ce-a62d-471e-81fc-a69a8278c7da"]);
            let card = find("Ferry Songs").unwrap();
            let (p, size) = (card.absolute_position(), card.size());
            press(ui.window(), p.x + size.width / 2.0, p.y - 60.0, slint::platform::PointerEventButton::Left);
            settled(&ui);
            assert_eq!(*opened.borrow(), ["ar1"], "{theme}: a similar artist opens");
        }
    }

    /// A cover's pixels for renders: a diagonal of two colors.
    fn cover_pixels() -> SharedPixelBuffer<Rgba8Pixel> {
        let mut px = SharedPixelBuffer::<Rgba8Pixel>::new(64, 64);
        for (i, p) in px.make_mut_slice().iter_mut().enumerate() {
            let (x, y) = ((i % 64) as u8, (i / 64) as u8);
            *p = Rgba8Pixel { r: 40 + x * 2, g: 70 + y, b: 150 - y, a: 255 };
        }
        px
    }

    /// The favorites page lists the albums and the artists marked with the seal, a shelf each, over the songs;
    /// each card opens what it is, and a right press opens its menu.
    #[test]
    fn favorites_show_their_albums_artists_and_songs() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 1400));
        ui.set_view(View::Favorites);
        ui.set_favorite_albums(cards((0..3).map(|i| Card { id: format!("al{i}").into(), title: format!("Album {i}").into(), ..Default::default() })));
        ui.set_favorite_artists(cards((0..2).map(|i| Card { id: format!("ar{i}").into(), title: format!("Artist {i}").into(), kind: 1, ..Default::default() })));
        ui.set_songs(ModelRc::new(VecModel::from(vec![SongRow { title: "Glass Harbour".into(), ..Default::default() }])));
        let heard = Rc::new(RefCell::new(Vec::new()));
        let seen = heard.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(format!("open {}", c.id)));
        let seen = heard.clone();
        ui.on_open_artist(move |c| seen.borrow_mut().push(format!("open {}", c.id)));
        let seen = heard.clone();
        ui.on_play_album(move |id, _| seen.borrow_mut().push(format!("play {id}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        settle();
        let center = |label: &str| {
            let found = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().unwrap_or_else(|| panic!("{label} shown"));
            let (p, s) = (found.absolute_position(), found.size());
            (p.x + s.width / 2.0, p.y + s.height / 2.0)
        };
        keep_shot(&ui.window().take_snapshot().unwrap(), "library-favorites");
        assert!(middle(&ui, "Favorite songs").is_none());
        let (album, artist, song) = (center("Album 1"), center("Artist 0"), center("Glass Harbour"));
        assert!(album.1 < artist.1 && artist.1 < song.1, "albums, then artists, then songs: {album:?} {artist:?} {song:?}");
        use slint::platform::PointerEventButton::{Left, Right};
        // A card's cover, over its title.
        press(ui.window(), album.0, album.1 - 60.0, Left);
        press(ui.window(), artist.0, artist.1 - 60.0, Left);
        settle();
        assert_eq!(*heard.borrow(), ["open al1", "open ar0"]);
        press(ui.window(), album.0, album.1 - 60.0, Right);
        settle();
        // Play, the menu's first line: its 6 px inset, the head and its hairline, then 32 px lines.
        let (left, top) = {
            let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
            let popups = inner.active_popups();
            let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = popups[0].location else { panic!("the menu is in the window") };
            (at.x, at.y)
        };
        press(ui.window(), left + 40.0, top + 6.0 + 53.0 + 16.0, Left);
        settle();
        assert_eq!(heard.borrow().last().map(String::as_str), Some("play al1"), "the album's menu plays it");
    }

    /// An artist's row in the Artists list says how many albums the artist has, under the name.
    #[test]
    fn an_artists_row_counts_its_albums() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Artists);
        ui.set_artists(cards([("Beta Band", "2 albums"), ("Gamma Ray Trio", "")].into_iter().map(|(t, s)| Card { title: t.into(), sub: s.into(), kind: 1, ..Default::default() })));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let at = |label: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().map(|e| e.absolute_position().y);
        let (name, count) = (at("Beta Band").expect("the name"), at("2 albums").expect("the count"));
        assert!(count > name && count < name + 30.0, "the count right under the name: {name} {count}");
    }

    #[test]
    fn a_card_opens_when_its_shelf_is_read_again_under_the_press() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        let shelf = || Shelf { loaded: true, cards: cards((0..12).map(|i| Card { id: i.to_string().into(), ..Default::default() })), ..Default::default() };
        let shelves = Rc::new(VecModel::from(vec![shelf()]));
        ui.set_shelves(ModelRc::from(shelves.clone()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(c.id.to_string()));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        // The first card's cover, under Home's title and the shelf's.
        let at = slint::LogicalPosition::new(100.0, 250.0);
        let button = slint::platform::PointerEventButton::Left;
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
        // The scrolling shelf hands the press on after a moment.
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(200));
        slint::platform::update_timers_and_animations();
        shelves.set_row_data(0, shelf());
        slint::platform::update_timers_and_animations();
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
        assert_eq!(*opened.borrow(), ["0"]);
    }

    /// A shelf's newer answer slides the cards it kept from their old places to their new ones.
    #[test]
    fn a_shelfs_newer_answer_slides_its_cards_to_their_places() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        let shelf = |ids: &[&str], old: Option<&Shelf>| Shelf {
            loaded: true,
            cards: cards(moved(old, ids.iter().map(|&id| Card { id: id.into(), ..Default::default() }).collect()).into_iter()),
            ..Default::default()
        };
        let first = shelf(&["a", "b", "c"], None);
        let shelves = Rc::new(VecModel::from(vec![first.clone()]));
        ui.set_shelves(ModelRc::from(shelves.clone()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.on_open_album(move |c| seen.borrow_mut().push(c.id.to_string()));
        ui.show().unwrap();
        let wait = |ms| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
        };
        wait(1000);
        let click = || {
            let at = slint::LogicalPosition::new(100.0, 250.0);
            let button = slint::platform::PointerEventButton::Left;
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
        };
        shelves.set_row_data(0, shelf(&["x", "b", "a"], Some(&first)));
        wait(16);
        click();
        wait(1000);
        click();
        assert_eq!(*opened.borrow(), ["a", "x"]);
    }

    /// A feed's shelf is its songs, then the rest under the same title; an empty part is no section.
    #[test]
    fn a_feeds_shelves_part_into_songs_and_the_rest() {
        let song = |id: &str| Song { id: id.into(), ..Default::default() };
        let album = |id: &str| nori_core::Album { id: id.into(), ..Default::default() };
        let artist = nori_core::Artist { id: "ar".into(), ..Default::default() };
        let feed = vec![
            nori_core::FeedShelf { title: "Quick picks".into(), songs: vec![song("s1"), song("s2")], albums: vec![album("al")], artists: vec![artist], ..Default::default() },
            nori_core::FeedShelf { title: "Empty".into(), ..Default::default() },
            nori_core::FeedShelf { title: "Albums".into(), albums: vec![album("a2")], ..Default::default() },
        ];
        let got: Vec<_> = feed_sections(feed)
            .into_iter()
            .map(|(title, songs, cards)| (title, songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), cards.iter().map(|c| (c.kind, c.id.to_string())).collect::<Vec<_>>()))
            .collect();
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(got, [
            ("Quick picks".to_string(), ids(&["s1", "s2"]), vec![(3, "s1".to_string()), (3, "s2".into())]),
            ("Quick picks".into(), vec![], vec![(0, "al".into()), (1, "ar".into())]),
            ("Albums".into(), vec![], vec![(0, "a2".into())]),
        ]);
    }

    /// Home with one section of `shape`, read (`count` items, ids "0" up) or still being read.
    fn home_section(width: f32, shape: ShelfShape, count: Option<usize>) -> (AppWindow, Rc<VecModel<Shelf>>) {
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(width, 820.0));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        let kind = if shape == ShelfShape::Songs { 3 } else { 0 };
        let shelf = Shelf {
            title: "Section".into(),
            loaded: count.is_some(),
            cards: cards((0..count.unwrap_or(0)).map(|i| Card { id: i.to_string().into(), title: format!("Item {i}").into(), sub: "Artist".into(), kind, ..Default::default() })),
            shape,
        };
        let shelves = Rc::new(VecModel::from(vec![shelf]));
        ui.set_shelves(ModelRc::from(shelves.clone()));
        ui.show().unwrap();
        settle_home();
        (ui, shelves)
    }

    fn settle_home() {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
    }

    /// The places of a section's items (tiles or songs), in reading order down the columns.
    fn items(ui: &AppWindow, shape: ShelfShape) -> Vec<(f32, f32, f32, f32)> {
        let name = if shape == ShelfShape::Songs { "ShelfSong" } else { "CardView" };
        let mut v: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_element_type_name(ui, name)
            .map(|e| {
                let (at, size) = (e.absolute_position(), e.size());
                (at.x.round(), at.y.round(), size.width.round(), size.height.round())
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        v
    }

    /// Offline mode turns on from the profile menu and off from Home's Turn off, the strip saying
    /// what Home holds only while it is on.
    #[test]
    fn offline_mode_in_profiles_and_home() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let (ui, shelves) = home_section(1200.0, ShelfShape::Cards, Some(5));
        ui.set_greeting("Listen now".into());
        ui.set_offline_offered(true);
        ui.global::<crate::Chrome>().set_top_w(1200.);
        ui.set_offline_label("Offline mode".into());
        ui.set_offline_status("Offline mode: downloads only".into());
        ui.set_offline_off("Turn off".into());
        let weak = ui.as_weak();
        ui.on_setting_toggled(move |name, on| {
            assert_eq!(name.as_str(), "offlineMode");
            weak.unwrap().set_offline_mode(on);
        });
        let drawn = |name: &str| {
            for _ in 0..3 {
                ui.window().take_snapshot().unwrap();
                settle_home();
            }
            shot(&ui, name);
        };
        let turn_off = || i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "TextButton")
            .find(|e| e.size().width > 0.0);
        let row = |names: &[&str]| Shelf {
            title: "Recently added".into(), loaded: true, shape: ShelfShape::Cards,
            cards: cards(names.iter().map(|name| Card { title: (*name).into(), ..Default::default() })),
        };
        shelves.set_row_data(0, row(&["Paper Sleeve", "Her Loss", "2001", "Blue", "Discovery"]));
        drawn("desktop-online");
        assert!(turn_off().is_none(), "no Turn off while it is off");
        ui.invoke_show_profiles();
        drawn("profiles-offline");
        let (x, y) = {
            let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
            let popups = inner.active_popups();
            let popup = &popups[0];
            let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = popup.location else { panic!("inline profile menu") };
            let size = i_slint_core::item_tree::ItemRc::new_root(popup.component.clone()).geometry().size;
            (at.x + size.width - 30., at.y + size.height - 22.)
        };
        press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert!(ui.get_offline_mode(), "the profile menu turns it on");
        press(ui.window(), 18., 320., slint::platform::PointerEventButton::Left);
        shelves.set_row_data(0, row(&["Paper Sleeve", "Her Loss", "2001"]));
        drawn("desktop-offline");
        let button = turn_off().expect("Home offers Turn off across the full page width");
        let (at, size) = (button.absolute_position(), button.size());
        press(ui.window(), at.x + size.width / 2., at.y + size.height / 2., slint::platform::PointerEventButton::Left);
        assert!(!ui.get_offline_mode(), "Home's Turn off turns it off");
    }

    /// Tiles stand two to a column, songs three, the columns as wide as the page allows them at each width.
    #[test]
    fn home_tiles_and_songs_stand_in_columns() {
        i_slint_backend_testing::init_no_event_loop();
        // The width, then the first column's left edge, an item's width and height, the next column's left
        // edge and how far an item is below the one before.
        let cases = [
            (ShelfShape::Tiles, 1280.0, (40.0, 291.0, 60.0, 343.0, 72.0)),
            (ShelfShape::Tiles, 760.0, (32.0, 342.0, 60.0, 386.0, 72.0)),
            (ShelfShape::Tiles, 1728.0, (144.0, 278.0, 60.0, 434.0, 72.0)),
            (ShelfShape::Songs, 1280.0, (40.0, 385.0, 56.0, 447.0, 56.0)),
            (ShelfShape::Songs, 648.0, (32.0, 584.0, 56.0, 638.0, 56.0)),
            (ShelfShape::Songs, 760.0, (32.0, 337.0, 56.0, 391.0, 56.0)),
            (ShelfShape::Songs, 1728.0, (144.0, 344.0, 56.0, 509.0, 56.0)),
        ];
        for (shape, width, want) in cases {
            let (ui, _) = home_section(width, shape, Some(20));
            let v = items(&ui, shape);
            let rows = if shape == ShelfShape::Songs { 3 } else { 2 };
            let got = (v[0].0, v[0].2, v[0].3, v[rows].0, v[1].1 - v[0].1);
            assert_eq!(got, want, "{shape:?} at {width} px");
            assert!(v[..rows].iter().all(|i| i.0 == v[0].0), "{shape:?} at {width} px: a column's items line up");
        }
    }

    /// A section still being read holds as much room as it takes once read, whatever its shape.
    #[test]
    fn a_sections_plates_are_as_tall_as_the_section() {
        i_slint_backend_testing::init_no_event_loop();
        for shape in [ShelfShape::Cards, ShelfShape::Tiles, ShelfShape::Songs] {
            let height = |count| {
                let (ui, _) = home_section(1280.0, shape, count);
                let section = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "ShelfView").next().expect("the section");
                section.size().height.round()
            };
            let (plates, read) = (height(None), height(Some(20)));
            assert_eq!(plates, read, "{shape:?}");
            assert!(read > 150.0, "{shape:?}: {read}");
        }
    }

    /// A click on a tile opens its album and one on a song plays the section from it; a right press opens
    /// either's menu, a song's with its lines.
    #[test]
    fn home_tiles_and_songs_open_play_and_offer_their_menus() {
        i_slint_backend_testing::init_no_event_loop();
        for shape in [ShelfShape::Tiles, ShelfShape::Songs] {
            let (ui, _) = home_section(1280.0, shape, Some(20));
            let seen = Rc::new(RefCell::new(Vec::new()));
            let s = seen.clone();
            ui.on_open_album(move |c| s.borrow_mut().push(format!("open {}", c.id)));
            let s = seen.clone();
            ui.on_home_song(move |shelf, i, how| s.borrow_mut().push(format!("song {shelf} {i} {how}")));
            let s = seen.clone();
            ui.on_home_song_menu(move |shelf, i| {
                s.borrow_mut().push(format!("menu {shelf} {i}"));
                ModelRc::new(VecModel::from(vec![SongGo { kind: 6, title: "Add to queue".into(), place: SongPlace::Main, enabled: true, ..Default::default() }]))
            });
            let v = items(&ui, shape);
            // The sixth item, at its end, past its words.
            let at = slint::LogicalPosition::new(v[5].0 + v[5].2 - 8.0, v[5].1 + v[5].3 / 2.0);
            for button in [slint::platform::PointerEventButton::Left, slint::platform::PointerEventButton::Right] {
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
                settle_home();
            }
            let want: &[&str] = if shape == ShelfShape::Songs { &["song 0 5 -1", "menu 0 5"] } else { &["open 5"] };
            assert_eq!(*seen.borrow(), want, "{shape:?}");
            assert_eq!(i_slint_core::window::WindowInner::from_pub(ui.window()).active_popups().len(), 1, "{shape:?}: the right press opens its menu");
        }
    }

    /// A section's newer answer slides the tiles and songs it kept from their old places, across columns too.
    #[test]
    fn a_pages_newer_answer_slides_its_songs_and_fades_in_new_ones() {
        let row = |index: i32| SongRow { index, ..Default::default() };
        // "b" moved up, "c" came: places by song in the newer answer.
        let rows = slid((0..3).map(row).collect(), &nori_core::pages::newer_places(vec!["a".into(), "b".into()], vec!["b".into(), "a".into(), "c".into()]));
        assert_eq!(rows.iter().map(|r| (r.shift, r.new)).collect::<Vec<_>>(), [(1, false), (-1, false), (0, true)]);
        let first = slid((0..2).map(row).collect(), &[]);
        assert!(first.iter().all(|r| r.shift == 0 && !r.new), "a first answer moves nothing");
    }

    #[test]
    fn a_sections_newer_answer_slides_cards_tiles_and_songs_to_their_places() {
        i_slint_backend_testing::init_no_event_loop();
        for shape in [ShelfShape::Cards, ShelfShape::Tiles, ShelfShape::Songs] {
            let (ui, shelves) = home_section(1280.0, shape, Some(3));
            let kind = if shape == ShelfShape::Songs { 3 } else { 0 };
            let first = shelves.row_data(0).unwrap();
            let fresh = moved(Some(&first), ["2", "1", "0"].iter().map(|&id| Card { id: id.into(), kind, ..Default::default() }).collect());
            let seen = Rc::new(RefCell::new(Vec::new()));
            let s = seen.clone();
            ui.on_open_album(move |c| s.borrow_mut().push(c.id.to_string()));
            let s = seen.clone();
            ui.on_home_song(move |_, i, _| s.borrow_mut().push(i.to_string()));
            let v = items(&ui, shape);
            let at = slint::LogicalPosition::new(v[0].0 + v[0].2 - 8.0, v[0].1 + v[0].3 / 2.0);
            let click = || {
                let button = slint::platform::PointerEventButton::Left;
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button });
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button });
            };
            // Follow the item now first, from its old slot across columns or up the song list.
            let name = if shape == ShelfShape::Songs { "ShelfSong" } else { "CardView" };
            let position = || {
                let p = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, name).next().unwrap().absolute_position();
                if shape == ShelfShape::Songs { p.y } else { p.x }
            };
            let target = position();
            shelves.set_row_data(0, Shelf { cards: cards(fresh.into_iter()), ..first });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
            click();
            let mut path = vec![position()];
            for _ in 0..nori_core::stage::stage().move_ms / 16 + 2 {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
                slint::platform::update_timers_and_animations();
                path.push(position());
            }
            settle_home();
            path.push(position());
            assert!(path[0] > path[4] && path[4] > target, "{shape:?} {path:?}");
            let max_step = (path[0] - target) / 3.0;
            assert!(path.windows(2).all(|p| (-0.01..max_step).contains(&(p[0] - p[1]))), "{shape:?} {path:?}");
            assert_eq!(path.last(), Some(&target), "{shape:?} {path:?}");
            click();
            // The first place holds the old first item as it leaves, then the new one: the album "0" and then
            // "2", or the song now third (index 2) and then the first.
            let want = if shape == ShelfShape::Songs { ["2", "0"] } else { ["0", "2"] };
            assert_eq!(*seen.borrow(), want, "{shape:?}");
        }
    }

    #[test]
    fn shelves_drag_with_a_mouse() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.set_shelves(ModelRc::new(VecModel::from(vec![Shelf {
            loaded: true, cards: cards((0..60).map(|i| Card { id: i.to_string().into(), art: i.to_string().into(), ..Default::default() })), ..Default::default()
        }])));
        let requests = Rc::new(RefCell::new(Vec::new()));
        let seen = requests.clone();
        ui.on_art(move |id, _, _| { seen.borrow_mut().push(id.to_string()); Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(16, 16)) });
        ui.show().unwrap();
        ui.window().take_snapshot().unwrap();
        let initial = requests.borrow().iter().filter_map(|id| id.parse::<usize>().ok()).max().unwrap();
        let position = slint::LogicalPosition::new(1000.0, 250.0);
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
        for x in [900.0, 650.0, 300.0] {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, 250.0) });
        }
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: slint::LogicalPosition::new(300.0, 250.0), button: slint::platform::PointerEventButton::Left });
        ui.window().take_snapshot().unwrap();
        assert!(requests.borrow().iter().any(|id| id.parse::<usize>().is_ok_and(|i| i > initial)), "dragging must reveal cards beyond the original viewport");
    }

    #[test]
    fn home_keeps_pick_covers() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1800, 1100));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        ui.set_picks(ModelRc::new(VecModel::from((0..6).map(|i| crate::Pick {
            seed: Color::from_rgb_u8(255, 0, 0), page: Color::from_rgb_u8(0, 0, 255),
            covers: ModelRc::new(VecModel::from((0..4).map(|j| format!("pick-{i}-{j}").into()).collect::<Vec<_>>())),
            ..Default::default()
        }).collect::<Vec<_>>())));
        ui.set_shelves(ModelRc::new(VecModel::from((0..20).map(|i| Shelf {
            loaded: true, cards: cards((0..20).map(|j| Card { art: format!("album-{i}-{j}").into(), ..Default::default() })),
            ..Default::default()
        }).collect::<Vec<_>>())));
        ui.set_has_song(true);
        ui.set_now_art("playing-cover".into());
        // More queue covers than the cache holds: drawn all at once, they would evict Home's.
        let queued = SMALL_BYTES / (SMALL_PX * SMALL_PX * 4) as usize + 32;
        let last = format!("queue-{}", queued - 1);
        ui.set_queue(ModelRc::new(VecModel::from((0..queued as i32).map(|i| SongRow {
            index: i, art: format!("queue-{i}").into(), title: format!("Song {i}").into(),
            ..Default::default()
        }).collect::<Vec<_>>())));
        let art = Rc::new(RefCell::new(Art::default()));
        let requested = Rc::new(RefCell::new(HashSet::new()));
        let seen = requested.clone();
        let cache = art.clone();
        ui.on_art(move |id, size, _| {
            seen.borrow_mut().insert(id.to_string());
            cover_image(&cache, &AppHandle(Weak::new()), id, size)
        });
        let cache = art.clone();
        ui.on_pick_art(move |ids, _| pick_image(&cache, &AppHandle(Weak::new()), ids, mosaic));
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SMALL_PX, SMALL_PX);
        pixels.make_mut_slice().fill(Rgba8Pixel { r: 27, g: 91, b: 173, a: 255 });
        let image = Image::from_rgba8(pixels);
        ui.show().unwrap();
        ui.window().take_snapshot().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let load_covers = || {
            for _ in 0..4 {
                ui.set_covers_rev(ui.get_covers_rev() + 1);
                ui.window().take_snapshot().unwrap();
                let pending: Vec<_> = std::mem::take(&mut art.borrow_mut().wanted);
                if pending.is_empty() {
                    return;
                }
                for key in pending {
                    art.borrow_mut().insert(key, image.clone(), None, Instant::now());
                }
            }
            ui.set_covers_rev(ui.get_covers_rev() + 1);
            ui.window().take_snapshot().unwrap();
        };
        load_covers();
        assert!(art.borrow().wanted.is_empty(), "Home must keep loaded covers while stationary: {} covers requested again", art.borrow().wanted.len());
        let cache = art.borrow();
        assert!(cache.images.keys().any(|key| key.id.starts_with("pick-0-")), "the first pick loads its artwork");
        assert!(!cache.images.keys().any(|key| key.id.starts_with("album-19-")), "offscreen shelves must not load covers");
        drop(cache);
        assert!(!requested.borrow().iter().any(|id| id.starts_with("queue-")), "the closed queue must not request artwork");
        for full in [false, true] {
            ui.set_inspector(if full { Panel::None } else { Panel::Queue });
            ui.set_full_panel(Panel::Queue);
            ui.set_full_player(full);
            ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            requested.borrow_mut().clear();
            load_covers();
            assert!(art.borrow().wanted.is_empty(), "an open queue keeps visible covers cached");
            assert!(requested.borrow().contains("queue-0"), "the queue loads its first cover");
            assert!(!requested.borrow().contains(&last), "offscreen queue artwork must not evict visible covers");
            requested.borrow_mut().clear();
            let position = slint::LogicalPosition::new(if full { 1100.0 } else { 1600.0 }, 500.0);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position, delta_x: 0.0, delta_y: -30_000.0,
            });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            load_covers();
            assert!(requested.borrow().contains(&last), "scrolling the queue loads its last cover, full={full}");
            ui.set_full_player(false);
            ui.set_inspector(Panel::None);
            ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            requested.borrow_mut().clear();
            load_covers();
            assert!(!requested.borrow().iter().any(|id| id.starts_with("queue-")), "closing either queue releases its artwork bindings");
        }

        ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(1780.0, 950.0), delta_x: 0.0, delta_y: -30_000.0,
        });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        assert!(art.borrow().wanted.iter().any(|key| key.id.starts_with("album-19-")), "scrolling reveals the last shelf's covers");
    }

    #[test]
    fn a_paired_device_is_picked_and_forgotten_only_with_its_cross() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
        ui.set_devices_on(true);
        ui.set_inspector(Panel::Devices);
        let link = format!("nori://pair#k={}&d=mac&a=10.0.0.2%3A41234&n=Mac", "ab".repeat(32));
        ui.set_devices(ModelRc::new(VecModel::from(vec![crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() }])));
        ui.set_pairing_link(link.as_str().into());
        ui.set_pairing_qr(crate::jam::qr(&link));
        use nori_core::remote::{wire::DeviceKind, PairedReach};
        let paired = [("pixel", "Pixel", PairedReach::Answers, 0, DeviceKind::Phone), ("desk", "Desk", PairedReach::Away, 3, DeviceKind::Desktop)]
            .map(|(id, name, reach, seen_days, kind)| words::paired_row(&nori_core::remote::PairedDevice { id: id.into(), name: name.into(), kind, reach, active: false, seen_days }));
        ui.set_paired(ModelRc::new(VecModel::from(paired.to_vec())));
        let forgot = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = forgot.clone();
        ui.on_forget_device(move |id| heard.borrow_mut().push(id.to_string()));
        let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = picked.clone();
        ui.on_pick_device(move |id| heard.borrow_mut().push(id.to_string()));
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = asked.clone();
        ui.on_pair(move |link| heard.borrow_mut().push(link.to_string()));
        ui.show().unwrap();
        let settle = || {
            for _ in 0..3 {
                ui.window().take_snapshot().unwrap();
                i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
                slint::platform::update_timers_and_animations();
            }
        };
        let click = |label: &str| {
            settle();
            let found = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).last().unwrap_or_else(|| panic!("{label} shown"));
            let (at, size) = (found.absolute_position(), found.size());
            let at = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: slint::platform::PointerEventButton::Left });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button: slint::platform::PointerEventButton::Left });
            settle();
        };
        settle();
        shot(&ui, "after-devices");
        click("Nearby");
        assert_eq!(*picked.borrow(), ["pixel"], "a paired device that answers is picked, as a device above");
        assert!(!ui.get_forget_open());
        click("Not nearby · seen 3 days ago");
        assert!(!ui.get_forget_open() && picked.borrow().len() == 1, "one out of reach is neither picked nor forgotten");
        click("Forget Desk");
        assert!(ui.get_forget_open() && ui.get_forgetting().id == "desk", "asked first");
        assert!(forgot.borrow().is_empty());
        shot(&ui, "after-forget");
        click("Cancel");
        assert!(!ui.get_forget_open() && forgot.borrow().is_empty(), "kept");
        click("Forget Desk");
        click("Forget");
        assert_eq!(*forgot.borrow(), ["desk"], "that one only");
        assert!(!ui.get_forget_open());
        click("Pair a device…");
        assert!(ui.get_pairing_open());
        ui.set_pair_link(link.as_str().into());
        ui.set_pair_error("Can’t reach Mac. Is it on this network, with remote control on?".into());
        shot(&ui, "after-pairing");
        click("Pair");
        assert_eq!(*asked.borrow(), [link]);
    }

    /// Saves the window as `name`.raw (its size, then RGBA) under NORI_DESKTOP_SHOTS, when set.
    fn shot(ui: &AppWindow, name: &str) {
        let Some(dir) = std::env::var_os("NORI_DESKTOP_SHOTS") else { return };
        let shot = ui.window().take_snapshot().unwrap();
        let mut bytes = shot.width().to_le_bytes().to_vec();
        bytes.extend(shot.height().to_le_bytes());
        bytes.extend_from_slice(shot.as_bytes());
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.raw")), bytes).unwrap();
    }

    #[test]
    fn devices_open_in_the_full_player() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        for (full, panel, inspector, open) in [(false, Panel::Lyrics, Panel::Devices, true), (false, Panel::Devices, Panel::Queue, false), (true, Panel::Devices, Panel::None, true), (true, Panel::Lyrics, Panel::Devices, false)] {
            ui.set_full_player(full);
            ui.set_full_panel(panel);
            ui.set_inspector(inspector);
            assert_eq!(devices_open(&ui), open, "full {full}, panel {panel:?}, inspector {inspector:?}");
        }
    }

    #[test]
    fn pick_covers_have_no_background_seams() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.set_view(View::Home);
        ui.set_inspector(Panel::Devices);
        ui.set_picks_loaded(true);
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
        pixels.make_mut_slice().fill(Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 });
        let image = Image::from_rgba8(pixels);
        let pick = mosaic(&vec![image.clone(); 4]).unwrap();
        ui.on_pick_art(move |_, _| pick.clone());
        ui.on_art(move |_, _, _| image.clone());
        let pick = crate::Pick { seed: Color::from_rgb_u8(255, 0, 0), page: Color::from_rgb_u8(0, 0, 255), covers: ModelRc::new(VecModel::from(vec!["cover".into(); 4])), ..Default::default() };
        ui.set_picks(ModelRc::new(VecModel::from(vec![pick; 2])));
        ui.show().unwrap();
        for (logical_width, scale) in [(1280, 1.0), (1261, 1.0), (1258, 1.0), (1280, 1.25), (1261, 1.5), (1280, 2.0)] {
            ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
            let width = (logical_width as f32 * scale) as u32;
            ui.window().set_size(slint::PhysicalSize::new(width, (820.0 * scale) as u32));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let frame = ui.window().take_snapshot().unwrap();
            let pixels = frame.as_slice();
            let white = |p: &Rgba8Pixel| p.r == 255 && p.g == 255 && p.b == 255;
            let top = (0..frame.height() as usize).find(|&y| pixels[y * width as usize..(y + 1) * width as usize].iter().any(white)).expect("the pick is visible");
            let line = &pixels[(top + 20) * width as usize..(top + 21) * width as usize];
            let left = line.iter().position(white).unwrap();
            let right = line.iter().rposition(white).unwrap();
            // The rightmost white is in the second card; each card fills half the shelf.
            let side = (right - left - (22.0 * scale) as usize).div_ceil(2);
            for y in top + (14.0 * scale) as usize..top + side * 45 / 100 {
                for x in left + 2..left + side - 2 {
                    let p = pixels[y * width as usize + x];
                    assert!(p.r.abs_diff(p.g) <= 1, "background shows through at {x},{y}, width {width}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn pick_covers_scroll_together() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Home);
        ui.set_picks_loaded(true);
        let images: Vec<Image> = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)].into_iter().map(|(r, g, b)| {
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
            pixels.make_mut_slice().fill(Rgba8Pixel { r, g, b, a: 255 });
            Image::from_rgba8(pixels)
        }).collect();
        let pick = mosaic(&images).unwrap();
        ui.on_pick_art(move |_, _| pick.clone());
        ui.on_art(move |id, _, _| images[id.as_str().parse::<usize>().unwrap_or(0)].clone());
        let pick = crate::Pick { title: "Mix".into(), covers: ModelRc::new(VecModel::from(vec!["0".into(), "1".into(), "2".into(), "3".into()])), ..Default::default() };
        ui.set_picks(ModelRc::new(VecModel::from(vec![pick; 6])));
        let card = crate::Card { art: "0".into(), ..Default::default() };
        ui.set_shelves(ModelRc::new(VecModel::from((0..3).map(|_| crate::Shelf { loaded: true, cards: ModelRc::new(VecModel::from(vec![card.clone()])), ..Default::default() }).collect::<Vec<_>>())));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let profile = |ui: &AppWindow| {
            let frame = ui.window().take_snapshot().unwrap();
            let pixels = frame.as_slice();
            let x = 100;
            let top = (0..frame.height() as usize).find(|&y| { let p = pixels[y * frame.width() as usize + x]; p.r == 255 && p.g == 0 && p.b == 0 }).expect("the first cover is visible");
            let left = (0..frame.width() as usize).find(|&x| { let p = pixels[(top + 20) * frame.width() as usize + x]; p.r == 255 && p.g == 0 && p.b == 0 }).expect("the left edge is visible");
            (0..180).map(|dy| pixels[(top + dy) * frame.width() as usize + x])
                .chain((0..180).map(|dx| pixels[(top + 20) * frame.width() as usize + left + dx])).collect::<Vec<_>>()
        };
        let before = profile(&ui);
        for (position, delta_x, delta_y) in [(slint::LogicalPosition::new(1258.0, 600.0), 0.0, -0.25), (slint::LogicalPosition::new(800.0, 250.0), -0.25, 0.0)] {
            for _ in 0..4 {
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x, delta_y });
                let after = profile(&ui);
                // Gradient dithering may change a channel by one.
                assert!(before.iter().zip(after).all(|(a, b)| a.r.abs_diff(b.r) <= 1 && a.g.abs_diff(b.g) <= 1 && a.b.abs_diff(b.b) <= 1), "the mosaic must retain its seams and gradient while scrolling");
            }
        }
    }

    #[test]
    fn device_updates_keep_the_picker_rows() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        let here = crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() };
        let phone = crate::DeviceRow { id: "phone".into(), name: "Phone".into(), ..Default::default() };
        devices_set(&ui, vec![here.clone(), phone.clone()]);
        let model = ui.get_devices();
        devices_set(&ui, vec![here.clone(), phone.clone()]);
        assert!(model == ui.get_devices(), "a remote update must preserve a mouse press on a device row");
        let picked = crate::DeviceRow { active: true, ..phone };
        devices_set(&ui, vec![crate::DeviceRow { active: false, ..here.clone() }, picked.clone()]);
        assert!(model == ui.get_devices());
        assert_eq!(model.row_data(1), Some(picked));
        devices_set(&ui, vec![here.clone()]);
        assert!(model == ui.get_devices(), "a disconnected device leaves the existing picker");
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0), Some(here));
    }

    /// A playlist with no songs says so under its head, and its Play does nothing; once it has a song, Play
    /// plays it and the note goes.
    #[test]
    fn an_empty_playlist_says_so_and_does_not_play() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_title("Road trip".into());
        let played = Rc::new(std::cell::Cell::new(0));
        let plays = played.clone();
        ui.on_play_page(move |_| plays.set(plays.get() + 1));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let noted = || ElementHandle::find_by_accessible_label(&ui, "No songs yet").next().is_some();
        let play = || {
            let words = ElementHandle::find_by_accessible_label(&ui, "Play").next().expect("Play");
            let (p, size) = (words.absolute_position(), words.size());
            press(ui.window(), p.x + size.width / 2.0, p.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
            settle();
        };
        settle();
        assert!(noted(), "the empty list says so");
        play();
        assert_eq!(played.get(), 0, "an empty list does not play");
        ui.set_page_songs(ModelRc::new(VecModel::from(vec![SongRow { title: "Glass Harbour".into(), ..Default::default() }])));
        settle();
        assert!(!noted(), "a list with a song says nothing of none");
        play();
        assert_eq!(played.get(), 1, "a list with a song plays");
    }

    #[test]
    fn settings_follow_the_sidebar_in_both_directions() {
        let ui = testing_window();
        let tabs = crate::settings::tabs(&crate::settings::Facts::default().rules.settings);
        ui.set_settings_tabs(ModelRc::new(VecModel::from(tabs.iter().map(|t| SharedString::from(crate::settings::tab_name(*t))).collect::<Vec<_>>())));
        ui.set_settings(ModelRc::new(VecModel::from(vec![
            crate::SettingRow { kind: 0, title: "SEASON".into(), ..Default::default() },
            crate::SettingRow { kind: 1, title: "Follow the seasons".into(), first: true, last: true, enabled: true, ..Default::default() },
        ])));
        ui.set_view(View::Settings);
        let chrome = ui.global::<crate::Chrome>();
        chrome.set_wide_column(1040.0);
        chrome.set_narrow_column(744.0);
        chrome.set_top_x(120.0);
        chrome.set_top_w(1040.0);
        ui.show().unwrap();
        settled(&ui);
        settled(&ui);
        let at = || middle(&ui, "Follow the seasons").unwrap();
        let wide = at();
        for (panel, left, width) in [(Panel::Queue, 92.0, 744.0), (Panel::None, 120.0, 1040.0)] {
            let from = at();
            ui.set_inspector(panel);
            chrome.set_top_x(left);
            chrome.set_top_w(width);
            let mut steps = vec![from];
            for i in 0..=16 {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
                slint::platform::update_timers_and_animations();
                let shot = ui.window().take_snapshot().unwrap();
                keep_shot(&shot, &format!("settings-{panel:?}-{i:02}"));
                steps.push(at());
            }
            settled(&ui);
            if panel == Panel::Queue {
                for &tab in &tabs {
                    let name = crate::settings::tab_name(tab);
                    let label = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, name).next().expect(name);
                    let pos = label.absolute_position();
                    assert!(pos.x + label.size().width <= 824.0 && pos.y < at().1, "{name} at {pos:?}");
                }
            }
            let to = at();
            assert!((from.0 - to.0).abs() > 300.0 && (from.1 - to.1).abs() > 40.0, "{steps:?}");
            for pair in steps.windows(2) {
                let dx = (pair[1].0 - pair[0].0) / (to.0 - from.0);
                let dy = (pair[1].1 - pair[0].1) / (to.1 - from.1);
                assert!((-0.01..0.25).contains(&dx) && (dy - dx).abs() < 0.04, "{steps:?}");
            }
            assert_eq!(steps.last(), Some(&to));
        }
        assert_eq!(at(), wide);
        ui.global::<crate::Motion>().set_reduced(true);
        ui.set_inspector(Panel::Queue);
        chrome.set_top_x(92.0);
        chrome.set_top_w(744.0);
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        assert!(at().0 < wide.0 - 300.0);
    }

    #[test]
    fn settings_scroll_below_the_title_and_start_each_category_at_the_top() {
        let ui = testing_window();
        ui.set_view(View::Settings);
        ui.set_settings_tabs(words_model(["Playback", "Sound"]));
        ui.set_settings(ModelRc::new(VecModel::from((0..30).map(|i| crate::SettingRow {
            kind: 1, title: format!("Setting {i}").into(), enabled: true, ..Default::default()
        }).collect::<Vec<_>>())));
        ui.show().unwrap();
        for width in [1280.0, 1000.0] {
            ui.window().set_size(slint::LogicalSize::new(width, 720.0));
            let chrome = ui.global::<crate::Chrome>();
            let span = (width - 168.0).min(1040.0);
            chrome.set_top_x((width - span) / 2.0);
            chrome.set_top_w(span);
            ui.set_settings_tab(0);
            settled(&ui);
            let at = |label| middle(&ui, label).unwrap().1;
            let (title, tab, row) = (at("Settings"), at("Sound"), at("Setting 3"));
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(width * 0.6, 450.0), delta_x: 0.0, delta_y: -100.0,
            });
            settled(&ui);
            assert!(at("Setting 3") < row);
            assert_eq!((at("Settings"), at("Sound")), (title, tab));
            ui.set_settings_tab(1);
            settled(&ui);
            assert_eq!(at("Setting 3"), row);
        }
    }

    /// Settings stand as one block in the pills' column, centered in the window: on a window wide enough for
    /// a rail and the column (1280 px), the categories one under another at the pill's left edge with the
    /// column ending at its right edge; on a narrower one, chips in a line under the title, over the column in
    /// the pill's middle. The title's words and the categories' start on one line; either chooses the one
    /// pressed.
    #[test]
    fn settings_stand_in_the_pills_column_with_their_words_on_one_line() {
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.set_settings_tabs(ModelRc::new(VecModel::from(["Profiles", "Playback", "Sound"].map(SharedString::from).to_vec())));
        ui.set_settings(ModelRc::new(VecModel::from(vec![
            crate::SettingRow { kind: 0, title: "SEASON".into(), ..Default::default() },
            crate::SettingRow { kind: 1, name: "x".into(), title: "Follow the seasons".into(), first: true, last: true, enabled: true, ..Default::default() },
        ])));
        ui.set_view(View::Settings);
        let chosen = Rc::new(std::cell::Cell::new(-1));
        let seen = chosen.clone();
        ui.on_settings_tab_chosen(move |t| seen.set(t));
        ui.show().unwrap();
        for (width, rail) in [(1280.0, true), (1100.0, false), (502.0, false)] {
            // The pills as the compositor places them.
            let top_w = f32::clamp(width - 168.0, 200.0, 1040.0);
            let top_x = (width - top_w) / 2.0;
            ui.global::<crate::Chrome>().set_top_x(top_x);
            ui.global::<crate::Chrome>().set_top_w(top_w);
            ui.window().set_size(slint::LogicalSize::new(width, 820.0));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            // The words, not the rail row's pill that carries them as its label.
            let place = |label: &str| {
                let e = ElementHandle::find_by_accessible_label(&ui, label).find(|e| e.accessible_role() != Some(i_slint_backend_testing::AccessibleRole::Tab)).expect(label);
                (e.absolute_position(), e.size())
            };
            let at = |label: &str| {
                let (p, size) = place(label);
                (p.x + size.width / 2.0, p.y + size.height / 2.0)
            };
            let (first, third) = (at("Profiles"), at("Sound"));
            let (title, words) = (place("Settings").0.x, place("Profiles").0.x);
            assert!((title - words).abs() < 1.0, "the title and the categories start on one line at {width}: {title} {words}");
            let line = line_named(ui.get_settings(), ElementHandle::find_by_element_type_name(&ui, "SettingLine").collect(), "x");
            let center = line.absolute_position().y + line.size().height / 2.0;
            assert!((at("Follow the seasons").1 - center).abs() < 1.0, "label centered in the row");
            let toggle = line.query_descendants().match_inherits("Toggle").find_first().unwrap();
            assert!((toggle.absolute_position().y + toggle.size().height / 2.0 - center).abs() < 1.0, "switch centered in the row");
            let plate = line.absolute_position().x;
            if rail {
                assert!(third.1 > first.1 + 60.0, "one under another at {width}: {first:?} {third:?}");
                assert!((words - (top_x + 14.0)).abs() < 1.0, "the rail at the pill's left edge: {words}");
                assert!((plate + 720.0 - (top_x + top_w)).abs() < 1.0, "the column ends at the pill's right edge: {plate}");
                let header = at("SEASON");
                assert!((header.1 - first.1).abs() < 2.0, "the rail's first row level with the first header: {header:?} {first:?}");
            } else {
                assert!((third.1 - first.1).abs() < 1.0 && third.0 > first.0, "in a line at {width}: {first:?} {third:?}");
                let column = line.size().width;
                assert!((plate + column / 2. - width / 2.).abs() < 1., "the category is centered: {plate}, {column}");
                assert!(at("SEASON").1 - first.1 < 56., "the section follows its category pills");
                let field = ElementHandle::find_by_element_type_name(&ui, "Field").find(|e| e.size().width > 0.).unwrap();
                assert!((at("Settings").1 - field.absolute_position().y - field.size().height / 2.).abs() < 1., "search and title share a center");
            }
            chosen.set(-1);
            press(ui.window(), third.0, third.1, slint::platform::PointerEventButton::Left);
            assert_eq!(chosen.get(), 2, "Sound chosen at {width}");
        }
    }

    /// A narrow window leaves the album's title column too narrow for Shuffle, a 180 px Play and the seal. Play
    /// gives up width until all three fit, and grows back when the window does. Beside the sidebar the cover
    /// shrinks too. `NORI_DESKTOP_SHOTS` keeps the head at each width.
    #[test]
    fn a_thin_album_head_squeezes_play_to_keep_the_seal() {
        let ui = shown_window(528.0, 900.0);
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::Album);
        ui.set_page_title("69 Bootlegs Pack".into());
        ui.set_page_sub("Various Artists (Compiled by Chico Sonido)".into());
        ui.set_page_caption("2021 · 69 songs · 3:26:47 · FLAC 780 kbps".into());
        ui.set_page_can_star(true);
        ui.set_page_songs(song_rows(&["Glass Harbour"]));
        ui.set_page_acts(ModelRc::new(VecModel::from(vec![0, 4, 8])));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_play_page(move |shuffle| seen.borrow_mut().push(format!("play {shuffle}")));
        let seen = did.clone();
        ui.on_page_star(move || seen.borrow_mut().push("star".to_string()));
        ui.show().unwrap();
        let measure = |ui: &AppWindow| {
            settled(ui);
            let rect = |e: &i_slint_backend_testing::ElementHandle| {
                let (p, s) = (e.absolute_position(), e.size());
                (p.x, p.x + s.width)
            };
            let seal = i_slint_backend_testing::ElementHandle::find_by_element_type_name(ui, "Seal").next().expect("the seal shows");
            let play = i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Play").next().expect("Play shows");
            let edge = ui.window().size().width as f32 / ui.window().scale_factor() - ui.get_dock_w() - ui.get_gutter_to();
            (rect(&play), rect(&seal), edge)
        };
        // The last: the narrowest window that docks the sidebar, whose page is narrower still.
        for (i, (width, panel)) in [(528.0, Panel::None), (1280.0, Panel::None), (528.0, Panel::None), (760.0, Panel::Queue)].into_iter().enumerate() {
            ui.window().set_size(slint::LogicalSize::new(width, 900.0));
            ui.set_inspector(panel);
            let (play, seal, edge) = measure(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("thin-album-head-{i}-{width}"));
            assert!(seal.1 <= edge, "the seal stays on the page at {width}: {seal:?} past {edge}");
            assert!(play.1 <= seal.0, "Play's words stay clear of the seal at {width}: {play:?} {seal:?}");
        }
        ui.set_inspector(Panel::None);
        ui.window().set_size(slint::LogicalSize::new(528.0, 900.0));
        settled(&ui);
        click(&ui, "Play");
        let (_, seal, _) = measure(&ui);
        let y = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Seal").next().map(|e| e.absolute_position().y + e.size().height / 2.0).unwrap();
        press(ui.window(), (seal.0 + seal.1) / 2.0, y, slint::platform::PointerEventButton::Left);
        assert_eq!(*did.borrow(), ["play false", "star"]);
    }

    /// Below 760 px the panel covers the whole window instead of squeezing the page beside it: its
    /// tabs under the top pill, its rows the window's width, and the page keeps its width under it. From there
    /// it docks at the right again. `NORI_DESKTOP_SHOTS` keeps the queue at each width.
    #[test]
    fn a_thin_window_opens_the_panel_over_the_page() {
        let ui = shown_window(528.0, 900.0);
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::Album);
        ui.set_page_title("69 Bootlegs Pack".into());
        ui.set_page_songs(song_rows(&["Glass Harbour"]));
        let queue = (0..20).map(|i| SongRow { title: format!("Queued {i}").into(), artist: "file under uk metaplasm".into(), index: i, playing: i == 0, ..Default::default() });
        ui.set_queue(ModelRc::new(VecModel::from(queue.collect::<Vec<_>>())));
        ui.set_queue_playing(0);
        ui.show().unwrap();
        let rect = |label: &str| {
            let e = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().unwrap_or_else(|| panic!("{label} shows"));
            let (p, s) = (e.absolute_position(), e.size());
            (p.x, p.y, p.x + s.width, p.y + s.height)
        };
        let panel_w = ui.global::<crate::Theme>().get_panel_w();
        let top_room = ui.global::<crate::Chrome>().get_top_room();
        for (i, (width, covers)) in [(528.0, true), (1280.0, false), (759.0, true), (760.0, false), (528.0, true)].into_iter().enumerate() {
            ui.window().set_size(slint::LogicalSize::new(width, 900.0));
            settled(&ui);
            let gutter = ui.get_gutter_to();
            ui.set_inspector(Panel::Queue);
            settled(&ui);
            keep_shot(&ui.window().take_snapshot().unwrap(), &format!("thin-queue-{i}-{width}"));
            let (song, tab) = (rect("Queued 1"), rect("Queue"));
            if covers {
                assert_eq!((ui.get_panel_covers(), ui.get_dock_w(), ui.get_sheet_w()), (true, 0.0, width), "the panel covers {width}");
                assert_eq!(ui.get_gutter_to(), gutter, "the page under it keeps its width at {width}");
                assert!(song.0 < width - panel_w && song.2 > width - 40.0, "a row runs across the window at {width}: {song:?}");
                assert!(tab.1 >= top_room, "the tabs clear the top pill at {width}: {tab:?}");
            } else {
                assert_eq!((ui.get_panel_covers(), ui.get_dock_w(), ui.get_sheet_w()), (false, panel_w, panel_w), "docked at {width}");
                assert!(song.0 >= width - panel_w, "the rows in the sidebar at {width}: {song:?}");
                assert!(tab.1 < top_room, "the tabs level with the top pill at {width}: {tab:?}");
            }
            ui.set_inspector(Panel::None);
            settled(&ui);
        }
    }

    #[test]
    fn editing_a_home_playlist_opens_its_named_dialog() {
        let ui = shown_window(960.0, 720.0);
        ui.set_view(View::Home);
        ui.set_menu_editable(true);
        ui.show().unwrap();
        settled(&ui);
        let card = Card { kind: 2, id: "p1".into(), title: "Road trip".into(), writable: true, ..Default::default() };
        ui.invoke_card_menu_at(card, slint::Image::default(), 120., 150.);
        settled(&ui);
        // Edit is the penultimate row, above Delete, inside the menu's 6 px inset.
        let (x, y) = {
            let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
            let popups = inner.active_popups();
            let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = popups[0].location else { panic!("inline menu") };
            let size = i_slint_core::item_tree::ItemRc::new_root(popups[0].component.clone()).geometry().size;
            (at.x + 70., at.y + size.height - 54.)
        };
        press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert!(ui.get_rename_open());
        assert_eq!(ui.get_rename_name(), "Road trip");
        click(&ui, "Cancel");
        assert!(!ui.get_rename_open());
    }

    #[test]
    fn playlist_actions_stay_reachable_beside_the_queue() {
        let ui = shown_window(1000.0, 720.0);
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_id("road".into());
        ui.set_page_title("Road trip".into());
        ui.set_page_editable(true);
        ui.set_page_can_star(true);
        ui.set_page_seals(true);
        ui.set_page_songs(song_rows(&["Glass Harbour"]));
        ui.set_page_acts(ModelRc::new(VecModel::from(vec![0, 4, 8])));
        ui.show().unwrap();
        for panel in [Panel::Queue, Panel::None, Panel::Queue] {
            ui.set_inspector(panel);
            settled(&ui);
            let edge = ui.window().size().width as f32 - ui.get_dock_w() - ui.get_gutter_to();
            let delete = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Delete playlist").next().unwrap();
            assert!(delete.absolute_position().x + delete.size().width <= edge, "the last action fits beside {panel:?}");
            click(&ui, "Edit playlist");
            assert!(ui.get_rename_open());
            ui.set_rename_open(false);
            settled(&ui);
            click(&ui, "Delete playlist");
            assert!(ui.get_delete_open());
            ui.set_delete_open(false);
            settled(&ui);
        }
    }

    /// A playlist page the profile may change: its list head renames it with its name filled in, and
    /// deletes it only once the sheet that asks is answered; each dialog acts on the playlist it was
    /// opened for, whatever page is shown by then, and Escape closes it.
    #[test]
    fn a_playlist_is_renamed_and_deleted_only_once_asked() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_id("road".into());
        ui.set_page_title("Road trip".into());
        ui.set_page_editable(true);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_save_playlist(move |card, name| seen.borrow_mut().push(format!("rename {} {name}", card.id)));
        let seen = did.clone();
        ui.on_delete_playlist(move |card| seen.borrow_mut().push(format!("delete {} {}", card.id, card.title)));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let tap = |x: f32, y: f32| {
            press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
            settle();
        };
        let escape = || {
            let key: SharedString = slint::platform::Key::Escape.into();
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.clone() });
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key });
            settle();
        };
        let titled = |title: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, title).next().is_some();
        tap(0.0, 0.0);
        // The head's pencil and trash, at its right end level with Play; the sheets' buttons at their foot,
        // placed from the sheet's top (it stands in the middle of the window).
        let (rename, delete) = ((1174.0, 303.0), (1218.0, 303.0));
        let below = || i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Dialog").next().map(|d| d.query_descendants().match_inherits("MenuSheet").find_first().unwrap().absolute_position().y).expect("a sheet") - 80.0;
        let (cancel, confirm) = ((675.0, 170.0), (765.0, 170.0));
        tap(rename.0, rename.1);
        assert_eq!(ui.get_rename_name(), "Road trip", "the field starts with the playlist's name");
        ui.set_rename_open(false);
        ui.set_cover_allowed(true);
        tap(rename.0, rename.1);
        assert!(titled("Choose picture"));
        shot(&ui, "playlist-editor");
        ui.set_rename_open(false);
        ui.set_cover_allowed(false);
        tap(rename.0, rename.1);
        ui.set_rename_name("Rain".into());
        tap(confirm.0, 189.0 + below());
        assert_eq!(*did.borrow(), ["rename road Rain"]);
        // The app closes it once the name is sent.
        ui.set_rename_open(false);
        tap(rename.0, rename.1);
        escape();
        assert!(!ui.get_rename_open(), "Escape closes the rename dialog, its field holding the keys");
        tap(delete.0, delete.1);
        assert!(ui.get_delete_open());
        tap(cancel.0, cancel.1 + below());
        assert!(!ui.get_delete_open(), "Cancel closes the sheet");
        tap(delete.0, delete.1);
        tap(100.0, 600.0);
        assert!(!ui.get_delete_open(), "a press beside the sheet closes it");
        tap(delete.0, delete.1);
        escape();
        assert!(!ui.get_delete_open(), "Escape closes it");
        assert_eq!(*did.borrow(), ["rename road Rain"], "nothing is deleted before the sheet is answered");
        tap(delete.0, delete.1);
        // Another page under it: the dialog still names and deletes the playlist it was opened for.
        ui.set_page_id("goblins".into());
        ui.set_page_title("The Rainbow Goblins".into());
        settle();
        assert!(titled("Delete “Road trip”?") && !titled("Delete “The Rainbow Goblins”?"));
        tap(confirm.0, confirm.1 + below());
        assert_eq!(*did.borrow(), ["rename road Rain", "delete road Road trip"]);
    }

    /// The Artists tab's pane shows the artist chosen, never the page opened last (an album's title and
    /// counts, which the page keeps).
    #[test]
    fn the_artists_pane_shows_the_artist_not_the_last_page() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        ui.set_page_title("The Rainbow Goblins".into());
        ui.set_page_caption("1981 · 14 songs".into());
        ui.set_view(View::Artists);
        ui.set_artists(ModelRc::new(VecModel::from(vec![Card { id: "alpha".into(), title: "Alpha".into(), kind: 1, ..Default::default() }])));
        ui.set_artist_chosen("alpha".into());
        ui.set_artist_name("Alpha Waves".into());
        ui.set_artist_caption("2 albums · 20 songs".into());
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        ui.window().take_snapshot().unwrap();
        let shown = |text: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, text).next().is_some();
        assert!(shown("Alpha Waves") && shown("2 albums · 20 songs"));
        assert!(!shown("The Rainbow Goblins") && !shown("1981 · 14 songs"));
    }

    /// A page left closes every dialog the window draws but the two app.rs closes itself.
    #[test]
    fn closing_the_dialogs_leaves_none_open() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = window();
        ui.set_ask_open(true);
        ui.set_analysis_open(true);
        ui.set_download_location_open(true);
        ui.set_key_open(true);
        ui.set_lyrics_sheet_open(true);
        ui.set_details_open(true);
        ui.set_picker_open(true);
        ui.set_rename_open(true);
        ui.set_profile_renaming("p".into());
        ui.set_scrobbler_step(1);
        ui.set_delete_open(true);
        ui.set_join_open(true);
        ui.set_pairing_open(true);
        ui.set_forget_open(true);
        ui.invoke_close_dialogs();
        assert!(!ui.get_dialog_open());
    }

    /// Add to playlist: a playlist picked takes the song, one that has it already takes nothing, and New
    /// playlist turns into its name's field in place, made with Create.
    #[test]
    fn the_playlist_picker_adds_to_one_or_names_a_new_one() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::PhysicalSize::new(1280, 820));
        let choice = |title: &str, full: bool| PlaylistChoice { title: title.into(), full, ..Default::default() };
        ui.set_picker_loading(true);
        ui.set_picker_open(true);
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_add_to_playlist(move |i| seen.borrow_mut().push(format!("add {i}")));
        let seen = did.clone();
        ui.on_add_to_new_playlist(move |name| seen.borrow_mut().push(format!("new {name}")));
        ui.show().unwrap();
        let settle = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
        };
        let tap = |x: f32, y: f32| {
            press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
            settle();
        };
        settle();
        assert!(middle(&ui, "Loading playlists…").is_some());
        assert!(middle(&ui, "New playlist").is_none());

        ui.set_picker_choices(ModelRc::new(VecModel::from(vec![choice("Road trip", true), choice("Rain", false)])));
        ui.set_picker_loading(false);
        settle();
        let tap_label = |label| {
            let (x, y) = middle(&ui, label).expect("picker row");
            tap(x, y);
        };
        tap_label("Road trip");
        ui.set_picker_query("AI".into());
        settle();
        assert!(middle(&ui, "Road trip").is_none());
        tap_label("Rain");
        ui.set_picker_query("  Summer  ".into());
        settle();
        tap_label("New playlist");
        assert_eq!(ui.get_picker_query().as_str(), "Summer");
        tap_label("Create");
        ui.set_picker_naming(false);
        ui.set_picker_query("".into());
        settle();
        tap_label("New playlist");
        assert!(ui.get_picker_naming(), "New playlist turns into its name's field");
        for key in ["R", "a", "i", "n"] {
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });
            ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key.into() });
        }
        settle();
        tap_label("Create");
        assert_eq!(*did.borrow(), ["add 1", "new Summer", "new Rain"]);
    }


    /// A testing-backend window `w` by `h` px, as the app paints it, on a mocked clock.
    fn shown_window(w: f32, h: f32) -> AppWindow {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let ui = window();
        ui.window().set_size(slint::LogicalSize::new(w, h));
        ui
    }

    /// The middle of the element labelled `label`, if one shows.
    fn middle(ui: &AppWindow, label: &str) -> Option<(f32, f32)> {
        let found = i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, label).next()?;
        let (p, s) = (found.absolute_position(), found.size());
        Some((p.x + s.width / 2.0, p.y + s.height / 2.0))
    }

    fn click(ui: &AppWindow, label: &str) {
        let (x, y) = middle(ui, label).unwrap_or_else(|| panic!("{label} shows"));
        press(ui.window(), x, y, slint::platform::PointerEventButton::Left);
        settled(ui);
    }

    fn choose_option(ui: &AppWindow, label: &str, index: usize) {
        click(ui, label);
        // The menu has a 6 px inset and 32 px lines.
        let (left, top) = {
            let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
            let popups = inner.active_popups();
            let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = popups[0].location else { panic!("the menu is in the window") };
            (at.x, at.y)
        };
        press(ui.window(), left + 40.0, top + 6.0 + index as f32 * 32.0 + 16.0, slint::platform::PointerEventButton::Left);
        settled(ui);
    }

    fn strings(list: &[&str]) -> ModelRc<SharedString> {
        ModelRc::new(VecModel::from(list.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()))
    }

    fn song_rows(titles: &[&str]) -> ModelRc<SongRow> {
        ModelRc::new(VecModel::from(titles.iter().enumerate().map(|(i, t)| SongRow { title: (*t).into(), index: i as i32, ..Default::default() }).collect::<Vec<_>>()))
    }

    #[test]
    fn album_order_menu_works_in_the_grid_and_artist_shelves() {
        use nori_core::browse::album_sorts;
        let ui = shown_window(1280.0, 820.0);
        ui.set_view(View::Albums);
        let picked = Rc::new(std::cell::Cell::new(None));
        let seen = picked.clone();
        ui.on_album_sort_chosen(move |i| seen.set(Some(i)));
        ui.show().unwrap();
        let sorts = album_sorts();
        let mut current = AlbumOrder { sort: AlbumSort::ByName, reversed: false };
        for (next, expected) in [(1, (AlbumSort::ArtistRows, false)), (1, (AlbumSort::ArtistRows, true)), (2, (AlbumSort::ByYear, false))] {
            show_album_order(&ui, current);
            assert_eq!(ui.get_album_sort_ways().row_data(ui.get_album_sort() as usize), Some(if current.reversed { -1 } else { 1 }));
            ui.set_albums_in_rows(current.sort == AlbumSort::ArtistRows);
            let shot = settled(&ui);
            if current.sort == AlbumSort::ArtistRows {
                keep_shot(&shot, if current.reversed { "artist-desc" } else { "artist-asc" });
            }
            choose_option(&ui, words::album_sort(current.sort), next);
            let index = picked.take().expect("the album menu sent the selection");
            current = current.picked(sorts[index as usize], true);
            assert_eq!((current.sort, current.reversed), expected);
        }
    }

    /// A playlist page shows its songs in the order picked and puts each back in the playlist's own order
    /// by its place, so an edit of a song listed twice names the entry shown.
    #[test]
    fn a_sorted_playlist_keeps_its_own_places() {
        use nori_core::browse::{playlist_songs_in_order, PlaylistSongOrder, PlaylistSongSort};
        let song = |id: &str, title: &str| Song { id: id.into(), title: title.into(), ..Default::default() };
        let own = vec![song("c", "Cedar"), song("a", "Alder"), song("b", "Birch"), song("a", "Alder")];
        let order = PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: false };
        let places = playlist_songs_in_order(&own, order).places;
        assert_eq!(places, [1, 3, 2, 0]);
        let shown = in_places(own.clone(), &places);
        assert_eq!(shown.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Alder", "Alder", "Birch", "Cedar"]);
        assert_eq!(in_own_order(shown.iter().cloned(), &places), own, "back in the playlist's order");
        assert_eq!(places[1], 3, "the second Alder shown is the playlist's last entry, not its first");
        assert_eq!(in_places(own.clone(), &playlist_songs_in_order(&own, PlaylistSongOrder::OWN).places), own, "its own order is as it stands");
    }

    /// The playlist page's order pill opens its orders, and picking one says which.
    #[test]
    fn a_playlist_page_offers_its_orders() {
        let ui = shown_window(1280.0, 820.0);
        let picked = Rc::new(std::cell::Cell::new(None));
        let seen = picked.clone();
        ui.on_page_sort_chosen(move |i| seen.set(Some(i)));
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_title("Road trip".into());
        ui.set_page_caption("4 songs, 15 min".into());
        let row = |i: usize, t: &str, a: &str, al: &str, time: &str| SongRow { title: t.into(), artist: a.into(), album: al.into(), time: time.into(), index: i as i32, ..Default::default() };
        let rows = vec![row(0, "Alder", "Paper Moon", "Woods", "3:12"), row(1, "Birch", "Glass Harbour", "Rings", "4:01"), row(2, "Cedar", "Paper Moon", "Woods", "2:58"), row(3, "Dogwood", "Lanterns", "Bloom", "5:20")];
        ui.set_page_songs(ModelRc::new(VecModel::from(rows)));
        let sorts = nori_core::browse::playlist_songs_in_order(&[Song::default(), Song::default()], nori_core::browse::PlaylistSongOrder::OWN).sorts;
        let (labels, ways, at) = sort_menu(&sorts, nori_core::browse::PlaylistSongSort::Title, false, words::playlist_song_sort, nori_core::browse::playlist_song_sort_direction);
        ui.set_page_sorts(labels);
        ui.set_page_sort_ways(ways);
        ui.set_page_sort(at);
        ui.show().unwrap();
        keep_shot(&settled(&ui), "playlist-sort");
        click(&ui, "Title");
        keep_shot(&settled(&ui), "playlist-sort-menu");
        let menu: Vec<&str> = sorts.iter().map(|&s| words::playlist_song_sort(s)).collect();
        assert_eq!(menu, ["Custom order", "Title", "Artist", "Album", "Added", "Length"], "Favorites only where songs say when they were starred");
        // The menu has a 6 px inset and 32 px lines (as `choose_option`).
        let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
        let i_slint_core::window::PopupWindowLocation::ChildWindow(menu_at) = inner.active_popups()[0].location else { panic!("the menu is in the window") };
        press(ui.window(), menu_at.x + 40.0, menu_at.y + 6.0 + 2.0 * 32.0 + 16.0, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert_eq!(picked.take(), Some(2), "Artist picked");
        // A long playlist's filter stands beside it.
        ui.set_page_filter_offered(true);
        keep_shot(&settled(&ui), "playlist-sort-filter");
        assert!(middle(&ui, "Title").is_some() && middle(&ui, "Filter").is_some());
        // Without orders (another page, or a playlist of one song), the page reads as before.
        ui.set_page_filter_offered(false);
        ui.set_page_sorts(ModelRc::default());
        keep_shot(&settled(&ui), "playlist-no-sorts");
        assert!(middle(&ui, "Title").is_none());
    }

    #[test]
    fn songs_are_ordered_as_picked() {
        assert_eq!(song_order_picked("TITLE", false, 1), Some(("ARTIST".into(), false)), "another order runs its own way");
        assert_eq!(song_order_picked("ARTIST", false, 1), Some(("ARTIST".into(), true)), "the same order turns around");
        assert_eq!(song_order_picked("ARTIST", true, 1), Some(("ARTIST".into(), false)), "and back");
        assert_eq!(song_order_picked("ARTIST", true, 4), Some(("ADDED".into(), false)), "the newest first, as its name says");
        assert_eq!(song_order_picked("TITLE", false, 99), None);
    }

    /// The Songs tab's bar, as the Albums page's: the order menu sends the order chosen, the Filter opens its
    /// sheet, the favorites' chip takes them off, Shuffle random songs; the Albums page's Shuffle random albums.
    /// Without an account's library there is no Shuffle.
    #[test]
    fn the_songs_bar_orders_filters_and_shuffles() {
        let ui = shown_window(1280.0, 820.0);
        ui.set_view(View::Songs);
        ui.set_favorites_offered(true);
        ui.set_can_shuffle(true);
        ui.set_song_sorts(strings(&["Title", "Artist", "Album", "Year", "Added", "Most played", "Longest"]));
        ui.set_song_sort_ways(ModelRc::new(VecModel::from(vec![1, 1, 1, -1, -1, -1, -1])));
        ui.set_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        let did = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = did.clone();
        ui.on_song_sort_chosen(move |i| seen.borrow_mut().push(format!("order {i}")));
        let seen = did.clone();
        ui.on_songs_filter_opened(move || seen.borrow_mut().push("filter".into()));
        let seen = did.clone();
        ui.on_songs_filter_removed(move |field| seen.borrow_mut().push(format!("off {field}")));
        ui.set_songs_filter_offered(true);
        ui.set_songs_filter_chips(ModelRc::new(VecModel::from(vec![FilterChip { field: "favorites".into(), label: "Favorites".into() }])));
        let seen = did.clone();
        ui.on_shuffle_library(move |albums| seen.borrow_mut().push(format!("shuffle albums={albums}")));
        ui.show().unwrap();
        settled(&ui);
        assert!(middle(&ui, "Glass Harbour").unwrap().1 > middle(&ui, "Title").unwrap().1, "the bar stands over the songs");
        choose_option(&ui, "Title", 2);
        click(&ui, "Filter");
        click(&ui, "Favorites");
        click(&ui, "Shuffle");
        assert_eq!(*did.borrow(), ["order 2", "filter", "off favorites", "shuffle albums=false"]);

        // A long run of chips scrolls without pushing Shuffle under the queue.
        ui.window().set_size(slint::LogicalSize::new(1000.0, 720.0));
        ui.set_inspector(Panel::Queue);
        ui.set_songs_filter_chips(ModelRc::new(VecModel::from(vec![
            FilterChip { field: "favorites".into(), label: "Favorites".into() },
            FilterChip { field: "genre".into(), label: "Alternative Rock".into() },
            FilterChip { field: "year".into(), label: "1990–1999".into() },
            FilterChip { field: "mood".into(), label: "Melancholy".into() },
        ])));
        settled(&ui);
        did.borrow_mut().clear();
        click(&ui, "Shuffle");
        click(&ui, "Next");
        click(&ui, "Melancholy");
        click(&ui, "Previous");
        click(&ui, "Favorites");
        assert_eq!(*did.borrow(), ["shuffle albums=false", "off mood", "off favorites"]);
        ui.set_inspector(Panel::None);
        settled(&ui);

        did.borrow_mut().clear();
        ui.set_view(View::Albums);
        ui.set_album_sorts(strings(&["Title"]));
        ui.set_album_sort_ways(ModelRc::new(VecModel::from(vec![1])));
        settled(&ui);
        click(&ui, "Shuffle");
        assert_eq!(*did.borrow(), ["shuffle albums=true"]);
        ui.set_can_shuffle(false);
        settled(&ui);
        assert_eq!(middle(&ui, "Shuffle"), None, "no Shuffle without the account's library");
    }

    /// The library's Shuffle plays what the server picks at random, songs or whole albums, as a queue that
    /// refills the same way. The engine writes to a file: nothing is heard.
    #[test]
    fn shuffle_plays_random_songs_or_albums() {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let target = request_target(&mut stream);
                let songs = |ids: &[&str]| ids.iter().map(|i| format!(r#"{{"id":"{i}","title":"{i}","isDir":false}}"#)).collect::<Vec<_>>().join(",");
                let body = if target.contains("/rest/getRandomSongs") {
                    format!(r#"{{"subsonic-response":{{"status":"ok","randomSongs":{{"song":[{}]}}}}}}"#, songs(&["r1", "r2", "r3"]))
                } else if target.contains("/rest/getAlbumList2") {
                    r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al","name":"Al"}]}}}"#.to_string()
                } else if target.contains("/rest/getAlbum") {
                    format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"al","name":"Al","song":[{}]}}}}}}"#, songs(&["a1", "a2"]))
                } else {
                    r#"{"subsonic-response":{"status":"ok"}}"#.to_string()
                };
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let dir = nori_testdir::TempDir::new("desktop-shuffle");
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&nori_host::db_path(dir.path())).unwrap();
        let profile = SavedServer { id: "p1".into(), url: format!("http://{addr}"), user: "admin".into(), password: "pw".into(), ..Default::default() };
        settings.put(nori_core::settings::StoredPrefs { servers: vec![profile.clone()], active_server_id: "p1".into(), remote_control: false, ..settings.current().unwrap() });
        let session = nori_host::session::Session::open(nori_host::session::Open {
            queue: Arc::new(nori_core::queue::Session::new(settings.clone())),
            data: dir.path(),
            http: nori_http::Http::new(),
            member_net: Arc::new(|_: &str| None),
            retake: Arc::new(|_: &SavedServer, _: &[SavedServer]| {}),
            profile,
            kinds: nori_core::providers::Kinds::builtin(),
            output: Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0)),
            volume: nori_host::Level::new(0.0, None),
            memory_mb: 8,
            covers: None,
            offline: false,
            mpris: None,
            device: nori_core::remote::RemoteMe { name: "Test".into(), kind: nori_core::remote::wire::DeviceKind::Desktop },
            discovery: None,
            tasks: nori_host::tasks(),
            keeps_music: false,
            decoders: nori_engine::Platform::default(),
            out: Arc::new(|_| {}),
        })
        .unwrap();
        let queued = || session.queue_shown(None).songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        for (albums, songs, kind) in [(false, ["r1", "r2", "r3"].as_slice(), nori_core::OriginKind::ShuffleSongs), (true, ["a1", "a2"].as_slice(), nori_core::OriginKind::ShuffleAlbums)] {
            play_shuffled(&session, albums).unwrap();
            assert_eq!(queued(), songs, "albums={albums}");
            assert_eq!(session.core.session.origin().map(|o| o.kind), Some(kind));
        }
        session.close();
    }

    /// Genres, History and Downloads each say they are empty, then show what they hold; a genre opens its
    /// page and a downloaded album its own.
    #[test]
    fn genres_history_and_downloads_show_what_they_hold() {
        let ui = shown_window(1280.0, 820.0);
        let did = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = did.clone();
        ui.on_open_genre(move |g| seen.borrow_mut().push(format!("genre {g}")));
        let seen = did.clone();
        ui.on_open_downloaded_album(move |id, _| seen.borrow_mut().push(format!("album {id}")));
        let seen = did.clone();
        ui.on_clear_history(move || seen.borrow_mut().push("clear".into()));
        ui.show().unwrap();
        for (view, empty) in [(View::Genres, "No genres"), (View::History, "Nothing played yet"), (View::Downloads, "Nothing downloaded yet")] {
            ui.set_view(view);
            settled(&ui);
            assert!(middle(&ui, empty).is_some(), "{view:?} says {empty}");
        }

        ui.set_view(View::Genres);
        let genre = |name: &str, n| genre_card(&nori_core::browse::GenreTile { name: name.into(), song_count: n, cover_art: None });
        ui.set_genres(cards([genre("Jazz Fusion", 22), genre("Rock", 4)].into_iter()));
        settled(&ui);
        assert!(middle(&ui, "No genres").is_none());
        let (jazz, count) = (middle(&ui, "Jazz Fusion").unwrap(), middle(&ui, "22").unwrap());
        assert!((jazz.1 - count.1).abs() < 1.0 && count.0 > jazz.0, "each genre counts its songs at its row's end");
        click(&ui, "Rock");

        ui.set_view(View::History);
        ui.set_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        settled(&ui);
        assert!(middle(&ui, "Glass Harbour").unwrap().1 < middle(&ui, "Paper Moon").unwrap().1, "the newest first");
        click(&ui, "Clear history");

        ui.set_view(View::Downloads);
        ui.set_downloads_line("4 to go · 1 failed".into());
        ui.set_downloaded_albums(cards([Card { id: "al".into(), title: "Blue Hour".into(), ..Default::default() }].into_iter()));
        settled(&ui);
        let (album, song, line) = (middle(&ui, "Blue Hour").unwrap(), middle(&ui, "Glass Harbour").unwrap(), middle(&ui, "4 to go · 1 failed").unwrap());
        assert!(line.1 < album.1 && album.1 < song.1, "what is on its way, the albums, then the songs");
        press(ui.window(), album.0, album.1 - 60.0, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert_eq!(*did.borrow(), ["genre Rock", "clear", "album al"]);

        // An active downloads card stays visible above the kind chips when filtered to Albums.
        ui.set_downloads_unfinished(true);
        ui.set_downloads_waiting(true);
        ui.set_downloads_done_of("3 of 12".into());
        ui.set_downloads_pace("2.1 MB/s · 2m left".into());
        ui.set_downloads_permille(380);
        ui.set_downloads_chips(ModelRc::new(VecModel::from(vec![SharedString::from("All"), SharedString::from("Albums"), SharedString::from("Artists"), SharedString::from("Songs")])));
        ui.set_downloads_chip(1);
        ui.set_downloads_picked(0);
        settled(&ui);
        let card = middle(&ui, "3 of 12").expect("active downloads card stays visible on Albums chip");
        let albums_chip = middle(&ui, "Albums").expect("Albums chip visible");
        assert!(card.1 < albums_chip.1, "downloads card stands above the kind chips");
    }

    /// A year of listening, as the core counts it.
    fn stats_sample(source: nori_core::browse::StatsSource) -> nori_core::browse::StatsPage {
        use nori_core::{ListeningStats, TopEntry, TopSong};
        let song = |title: &str, artist: &str, plays| TopSong { song: Song { title: title.into(), artist: artist.into(), cover_art: Some(format!("c-{title}")), ..Default::default() }, plays, listened_ms: plays as i64 * 210_000 };
        let entry = |name: &str, plays, ms| TopEntry { name: name.into(), cover_art: Some(format!("c-{name}")), plays, listened_ms: ms, ..Default::default() };
        let mut hours = vec![0u32; 24];
        for (h, n) in [(7, 18), (8, 42), (9, 30), (12, 25), (13, 20), (17, 36), (18, 51), (19, 64), (20, 88), (21, 97), (22, 70), (23, 31), (0, 9)] {
            hours[h] = n;
        }
        let stats = ListeningStats {
            plays: 1284,
            skips: 211,
            listened_ms: 279_480_000,
            distinct_songs: 642,
            distinct_artists: 118,
            distinct_albums: 203,
            top_songs: vec![song("Glass Harbour", "Alpha Waves", 41), song("Paper Moon", "Lumen", 33), song("Second Wind", "Alpha Waves", 29), song("Low Tide", "Marrow", 24), song("Northern Lights", "Kestrel", 21)],
            top_artists: vec![entry("Alpha Waves", 188, 39_480_000), entry("Lumen", 121, 25_410_000), entry("Marrow", 96, 20_160_000), entry("Kestrel", 74, 15_540_000), entry("Fen", 52, 10_920_000)],
            top_albums: vec![entry("Second Wind", 97, 0), entry("Night Swim", 81, 0), entry("Blue Hour", 66, 0), entry("Copper", 43, 0), entry("Salt", 38, 0)],
            top_genres: vec![entry("Electronic", 402, 0), entry("Indie", 311, 0), entry("Jazz", 164, 0), entry("Ambient", 120, 0), entry("Folk", 71, 0)],
            plays_per_hour: hours,
            plays_per_weekday: vec![160, 150, 171, 188, 240, 220, 155],
            active_days: 214,
            longest_streak_days: 19,
            first_play: None,
        };
        nori_core::browse::StatsPage::new(source, stats)
    }

    /// A cover for `id`: a soft two-tone square of its own hue.
    fn sample_cover(id: &str) -> Image {
        let hue = id.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
        let c = slint::Color::from_hsva(hue as f32, 0.45, 0.75, 1.0).to_argb_u8();
        let (r, g, b) = (c.red, c.green, c.blue);
        let mut px = SharedPixelBuffer::<Rgba8Pixel>::new(64, 64);
        for (i, p) in px.make_mut_slice().iter_mut().enumerate() {
            let t = ((i % 64) + i / 64) as f32 / 126.0;
            let mix = |c: u8| (c as f32 * (1.0 - 0.35 * t)) as u8;
            *p = Rgba8Pixel { r: mix(r), g: mix(g), b: mix(b), a: 255 };
        }
        Image::from_rgba8(px)
    }

    /// Listening opens from History. Wide windows pair the summary and day, narrow ones lead with songs.
    #[test]
    fn listening_stats_lay_out_for_the_window() {
        use nori_core::browse::{StatsPeriod, StatsSource};
        use nori_core::settings::{StoredPrefs, ThemeMode};
        let ui = shown_window(1600.0, 1000.0);
        let did = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = did.clone();
        ui.on_open_stats(move || seen.borrow_mut().push("stats".into()));
        let seen = did.clone();
        ui.on_stats_source_chosen(move |i| seen.borrow_mut().push(format!("source {i}")));
        let seen = did.clone();
        ui.on_stats_period_chosen(move |i| seen.borrow_mut().push(format!("period {i}")));
        ui.on_art(|id, _, _| if id.is_empty() { Image::default() } else { sample_cover(&id) });
        ui.show().unwrap();
        ui.set_view(View::History);
        settled(&ui);
        click(&ui, "Listening stats");

        ui.set_view(View::Stats);
        ui.set_stats_sources(words_model(StatsSource::ALL.map(words::stats_source)));
        ui.set_stats_periods(words_model(StatsPeriod::ALL.map(words::stats_period)));
        ui.set_stats_period(2);
        show_stats(&ui, &stats_sample(StatsSource::Device), None);
        let today = crate::look::Today { month: 11, day: 26, southern: false };
        let paint = |theme| crate::look::plain(&Default::default(), &StoredPrefs { theme, ..Default::default() }, false, today).paint(&ui);
        let scrolled = |at: f32| {
            let scroll = ui.global::<crate::Scroll>();
            scroll.set_want(at);
            scroll.set_asked(scroll.get_asked() + 1);
        };
        for (w, h) in [(1600.0, 1000.0), (1280.0, 800.0)] {
            ui.window().set_size(slint::LogicalSize::new(w, h));
            for (theme, name) in [(ThemeMode::Light, "day"), (ThemeMode::Dark, "night")] {
                paint(theme);
                scrolled(0.0);
                keep_shot(&settled(&ui), &format!("stats-{w}x{h}-{name}"));
                let controls = || ["Listening", "This device", "Year"].map(|label| middle(&ui, label).unwrap());
                let top = controls();
                scrolled(420.0);
                keep_shot(&settled(&ui), &format!("stats-{w}x{h}-{name}-lower"));
                assert_eq!(controls(), top);
            }
            scrolled(0.0);
            settled(&ui);
            let (plays, peak) = (middle(&ui, "1,284 plays").unwrap(), middle(&ui, "Most around 21:00").unwrap());
            assert!(peak.0 > plays.0 + 300.0 && (peak.1 - plays.1).abs() < 120.0, "{w}: the chart beside the plays");
        }
        let mut mixed = stats_sample(StatsSource::Device);
        mixed.stats.top_songs[1].song.cover_art = None;
        mixed.stats.top_albums[1].cover_art = None;
        show_stats(&ui, &mixed, None);
        keep_shot(&settled(&ui), "stats-mixed");
        ui.window().set_size(slint::LogicalSize::new(1280.0, 2400.0));
        settled(&ui);
        let (songs, artists, albums) = (middle(&ui, "Top songs").unwrap(), middle(&ui, "Top artists").unwrap(), middle(&ui, "Top albums").unwrap());
        assert!(artists.0 > songs.0 && artists.1 == songs.1 && albums.1 > songs.1, "the top lists two across");
        let left = |label| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().unwrap().absolute_position().x;
        assert_eq!(left("Glass Harbour"), left("Paper Moon"));
        assert_eq!(left("Night Swim"), left("Blue Hour"));
        assert_eq!(ui.get_stats_tops().iter().map(|top| top.artwork).collect::<Vec<_>>(), [true, false, true, false]);
        assert!(middle(&ui, "21:00").is_none() && middle(&ui, "06").is_none());
        assert!(middle(&ui, "211 skips  ·  214 active days  ·  19-day streak").is_some());
        assert!(middle(&ui, "Most plays on Fridays").is_some());
        choose_option(&ui, "This device", 1);
        click(&ui, "Week");

        ui.window().set_size(slint::LogicalSize::new(900.0, 2400.0));
        show_stats(&ui, &stats_sample(StatsSource::ServerAccount), Some(nori_core::browse::ServerHistory::Current));
        ui.set_stats_source(1);
        ui.set_stats_period(0);
        keep_shot(&settled(&ui), "stats-server");
        let (songs, day, artists) = (middle(&ui, "Top songs").unwrap(), middle(&ui, "When you listen").unwrap(), middle(&ui, "Top artists").unwrap());
        assert!(songs.1 < day.1 && day.1 < artists.1, "narrow: songs, day, then the remaining lists");
        assert!(middle(&ui, "214 active days  ·  19-day streak").is_some());
        assert!(ui.get_stats_summary().time.is_empty());
        choose_option(&ui, "All devices", 0);
        click(&ui, "Year");
        assert_eq!(*did.borrow(), ["stats", "source 1", "period 0", "source 0", "period 2"]);

        ui.set_stats_source(0);
        ui.set_stats_period(2);
        for (width, peak) in [(720.0, 0), (1600.0, 23)] {
            ui.window().set_size(slint::LogicalSize::new(width, 1200.0));
            let mut stats = stats_sample(StatsSource::Device).stats;
            stats.plays = 1_234_567;
            stats.plays_per_hour.fill(0);
            stats.plays_per_hour[peak] = 1;
            for t in &mut stats.top_songs {
                t.song.cover_art = None;
            }
            show_stats(&ui, &nori_core::browse::StatsPage::new(StatsSource::Device, stats), None);
            keep_shot(&settled(&ui), &format!("stats-peak-{peak}"));
            assert!(middle(&ui, &format!("Most around {peak}:00")).is_some());
            assert!(!ui.get_stats_tops().row_data(0).unwrap().artwork);
        }
        ui.set_stats_source(1);
        let empty = nori_core::browse::StatsPage::new(StatsSource::ServerAccount, Default::default());
        show_stats(&ui, &empty, Some(nori_core::browse::ServerHistory::Unavailable));
        settled(&ui);
        assert!(middle(&ui, "0 plays").is_some() && middle(&ui, "When you listen").is_none());
        assert!(ui.get_stats_summary().warning && ui.get_stats_summary().covers.row_count() == 0);
    }

    #[test]
    fn library_places_are_siblings() {
        let ui = shown_window(1280.0, 820.0);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        ui.on_open_place(move |v| seen.borrow_mut().push(v));
        let jumped = Rc::new(RefCell::new(Vec::new()));
        let seen_go = jumped.clone();
        ui.on_go(move |v| seen_go.borrow_mut().push(v));
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        ui.show().unwrap();
        for view in [View::All, View::Albums, View::Artists, View::Songs, View::Playlists, View::Genres, View::Decades] {
            ui.set_view(view);
            settled(&ui);
            assert!(middle(&ui, "Favorites").is_none(), "Favorites is in the top pill, not repeated in Library places");
            for label in ["Downloads", "History"] {
                click(&ui, label);
            }
            assert_eq!(opened.take(), [View::Downloads, View::History]);
        }
        ui.set_view(View::Albums);
        settled(&ui);
        for label in ["All", "Artists", "Songs", "Playlists", "Genres", "Decades"] {
            click(&ui, label);
        }
        assert_eq!(jumped.take(), [View::All, View::Artists, View::Songs, View::Playlists, View::Genres, View::Decades]);
        ui.set_view(View::Favorites);
        settled(&ui);
        assert!(middle(&ui, "Downloads").is_none() && middle(&ui, "History").is_none());
        ui.set_library_tabs(LibraryTabs { albums: true, ..Default::default() });
        ui.set_view(View::Albums);
        settled(&ui);
        for label in ["Downloads", "History"] {
            assert!(middle(&ui, label).is_none());
        }
    }

    /// An empty search offers what Android's does: the recent searches, the biggest genres as tiles in as many
    /// columns as fit, and the decades; each opens its page, and the arrows open the whole lists.
    #[test]
    fn an_empty_search_browses_genres_and_decades() {
        let ui = shown_window(1600.0, 1000.0);
        ui.global::<crate::Chrome>().set_top_x(280.0);
        ui.global::<crate::Chrome>().set_top_w(1040.0);
        ui.set_view(View::Search);
        ui.set_search_blank(true);
        let genre = |name: &str| Card { id: name.into(), title: name.into(), sub: "4 songs".into(), kind: 6, ..Default::default() };
        ui.set_search_genres(cards(["Jazz", "Rock", "Pop", "Folk", "Ambient"].map(genre).into_iter()));
        ui.set_decades(decade_lines(&[nori_core::browse::Decade { start: 2020, song_count: 3 }, nori_core::browse::Decade { start: 1990, song_count: 12 }]));
        let did = Rc::new(RefCell::new(Vec::new()));
        let seen = did.clone();
        ui.on_open_genre(move |g| seen.borrow_mut().push(format!("genre {g}")));
        let seen = did.clone();
        ui.on_open_decade(move |d| seen.borrow_mut().push(format!("decade {d}")));
        let seen = did.clone();
        ui.on_go(move |v| seen.borrow_mut().push(format!("{v:?}")));
        ui.show().unwrap();
        settled(&ui);
        assert!(middle(&ui, "Search").is_none(), "no empty note while there is something to browse");
        let (jazz, folk, ambient) = (middle(&ui, "Jazz").unwrap(), middle(&ui, "Folk").unwrap(), middle(&ui, "Ambient").unwrap());
        assert!(folk.1 == jazz.1 && ambient.1 > jazz.1 && (ambient.0 - jazz.0).abs() < 1.0, "four tiles to a row in the pill's 1040 px: {jazz:?} {folk:?} {ambient:?}");
        click(&ui, "Rock");
        click(&ui, "1990s");
        click(&ui, "Genres");
        click(&ui, "Decades");
        assert_eq!(*did.borrow(), ["genre Rock", "decade 1990", "Genres", "Decades"]);
    }

    /// A long list's page offers a field that narrows its songs; a short one has none.
    #[test]
    fn a_long_playlist_offers_a_filter() {
        let ui = shown_window(1280.0, 820.0);
        ui.set_view(View::Page);
        ui.set_page_kind(PageLayout::List);
        ui.set_page_title("Nori Bench 1000".into());
        ui.set_page_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        let typed = Rc::new(RefCell::new(Vec::new()));
        let seen = typed.clone();
        ui.on_find_edited(move |t| seen.borrow_mut().push(t.to_string()));
        ui.show().unwrap();
        settled(&ui);
        assert_eq!(middle(&ui, "Filter"), None, "a short list has none");
        ui.set_page_filter_offered(true);
        settled(&ui);
        let field = middle(&ui, "Filter").expect("a long list's field");
        assert!(field.1 < middle(&ui, "Glass Harbour").unwrap().1, "over the songs");
        press(ui.window(), field.0, field.1, slint::platform::PointerEventButton::Left);
        settled(&ui);
        ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "m".into() });
        ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "m".into() });
        settled(&ui);
        assert_eq!(*typed.borrow(), ["m"]);
    }

    /// The Profiles list shows a group beside the profiles, its line its members; its Edit lists the
    /// members, each movable and taken out, then Add profile, whose dialog offers the profiles it lacks; a
    /// profile's Edit has no members.
    /// Settings -> Profiles draws a group as a folder: its members under it, stepped in, until its chevron
    /// shuts it, which names them under the group instead.
    #[test]
    fn a_group_shows_as_a_folder_of_its_members() {
        use nori_core::settings::StoredPrefs;
        let ui = shown_window(1280.0, 900.0);
        let kinds = nori_core::providers::Kinds::builtin();
        let plugged = crate::settings::Plugged::default();
        let group = SavedServer { id: "home".into(), name: "Everything".into(), kind: nori_core::settings::ServerKind::Group, members: vec!["nd".into(), "local".into()], ..Default::default() };
        let nd = SavedServer { id: "nd".into(), name: "Navidrome".into(), url: "https://music.example".into(), user: "ann".into(), ..Default::default() };
        let local = SavedServer { id: "local".into(), name: "Local Music".into(), kind: nori_core::settings::ServerKind::Local, ..Default::default() };
        let extra = SavedServer { id: "extra".into(), name: "Archive".into(), url: "https://archive.example".into(), user: "carol".into(), ..Default::default() };
        let prefs = StoredPrefs { servers: vec![group, nd, local, extra], active_server_id: "home".into(), ..StoredPrefs::default() };
        let today = crate::look::Today { month: 10, day: 15, southern: false };
        ui.set_view(View::Settings);
        ui.set_settings_tab(0);
        ui.set_settings_tabs(ModelRc::new(VecModel::from(vec![SharedString::from("Profiles"), SharedString::from("Sound"), SharedString::from("Appearance")])));
        let shown = |folded: Vec<String>| {
            let facts = crate::settings::Facts { rules: nori_core::browse::profile_rules(false), folded, ..Default::default() };
            ui.set_settings(crate::settings::rows(&prefs, &facts, &kinds, &plugged, 0, today));
            settled(&ui)
        };
        ui.show().unwrap();
        let open = shown(Vec::new());
        let (group_at, member_at, archive_at) = (middle(&ui, "Everything").unwrap(), middle(&ui, "Navidrome").unwrap(), middle(&ui, "Archive").unwrap());
        assert!(group_at.1 < member_at.1 && member_at.1 < archive_at.1, "the members under the group, before the profiles after it");
        let left = |label: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label).next().map(|e| e.absolute_position().x);
        assert!(left("Local Music").zip(left("Archive")).is_some_and(|(member, profile)| member > profile), "stepped in");
        keep_shot(&open, "profiles-folder-open");
        let shut = shown(vec!["home".into()]);
        assert!(middle(&ui, "Local Music").is_none() && middle(&ui, "Navidrome, Local Music").is_some(), "shut: named under the group");
        keep_shot(&shut, "profiles-folder-shut");
    }

    #[test]
    fn artist_header_clears_the_band_and_playlists_split_when_shared() {
        let ui = shown_window(1280.0, 820.0);
        let all = LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true };
        ui.set_library_tabs(all);
        ui.set_now_title("Light Which Shakes Quietly".into());
        ui.set_now_artist("Yutaka Hirose".into());
        ui.set_now_album("Nova + 4".into());
        ui.set_duration_ms(645_000);
        ui.set_position_ms(146_000);
        ui.show().unwrap();

        // Artists view: Play/Shuffle and artist title sit below the Downloads / History / Find band.
        ui.set_view(View::Artists);
        let artists: Vec<Card> = (0..30)
            .map(|i| Card { id: format!("ar-{i}").into(), title: if i == 2 { "Yutaka Hirose".into() } else { format!("Artist {i:02}").into() }, sub: "3 albums".into(), kind: 1, ..Default::default() })
            .collect();
        ui.set_artists(ModelRc::new(VecModel::from(artists)));
        ui.set_artist_chosen("ar-2".into());
        ui.set_artist_name("Yutaka Hirose".into());
        ui.set_artist_caption("3 releases · 3 songs".into());
        ui.set_artist_shelves(ModelRc::new(VecModel::from(vec![
            Shelf {
                title: "Albums".into(),
                loaded: true,
                cards: ModelRc::new(VecModel::from(vec![Card { id: "al-1".into(), title: "Nova + 4".into(), sub: "1986".into(), ..Default::default() }])),
                ..Default::default()
            },
            Shelf {
                title: "Compilations".into(),
                loaded: true,
                cards: ModelRc::new(VecModel::from(vec![
                    Card { id: "al-2".into(), title: "TRACE: Sound Design".into(), sub: "2022".into(), ..Default::default() },
                    Card { id: "al-3".into(), title: "Nova + 4 (Extended)".into(), sub: "2019".into(), ..Default::default() },
                ])),
                ..Default::default()
            },
        ])));
        settled(&ui);
        let history_mid = middle(&ui, "History").expect("History pill visible");
        let right_artist = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Yutaka Hirose")
            .find(|e| e.absolute_position().x > 300.0)
            .expect("right-pane artist title");
        assert!(
            right_artist.absolute_position().y > history_mid.1 + 16.0,
            "artist header ({:.1}) must sit below Downloads/History bar ({:.1})",
            right_artist.absolute_position().y,
            history_mid.1,
        );
        keep_shot(&ui.window().take_snapshot().unwrap(), "issue204-artists-idle");

        // Playlists view: flat when no shared playlists; split into My playlists + Shared playlists when shared exist.
        ui.set_view(View::Playlists);
        let p = |id: &str, name: &str, owner: Option<&str>, songs: u32| nori_core::Playlist {
            id: id.into(),
            name: name.into(),
            owner: owner.map(String::from),
            song_count: Some(songs),
            ..Default::default()
        };
        let own = vec![playlist_card(&p("p1", "Late Night", Some("alice"), 18)), playlist_card(&p("p2", "Ambient Study", Some("alice"), 24))];
        let shared = vec![
            shared_playlist_card(&p("p3", "Sunday Jazz", Some("bob"), 32)),
            shared_playlist_card(&p("p4", "Road Trip", Some("carol"), 14)),
        ];
        ui.set_playlists(ModelRc::new(VecModel::from(own)));
        ui.set_shared_playlists(ModelRc::default());
        settled(&ui);
        assert!(middle(&ui, "My playlists").is_none() && middle(&ui, "Shared playlists").is_none(), "single-user setup stays flat");

        ui.set_shared_playlists(ModelRc::new(VecModel::from(shared)));
        settled(&ui);
        let my_y = middle(&ui, "My playlists").expect("My playlists heading").1;
        let shared_y = middle(&ui, "Shared playlists").expect("Shared playlists heading").1;
        assert!(my_y < shared_y, "My playlists precedes Shared playlists");
        assert!(middle(&ui, "bob · 32 songs").is_some(), "shared card names owner");
        keep_shot(&ui.window().take_snapshot().unwrap(), "issue204-playlists-split");
    }

    #[test]
    fn the_all_page_offers_its_orders_over_a_shelf_per_section_and_the_album_filter_holds_favorites() {
        use i_slint_backend_testing::ElementHandle;
        use nori_core::browse::{library_sort_direction, library_sorts};
        let card = |id: &str, title: &str, sub: &str, kind: i32| Card { id: id.into(), title: title.into(), sub: sub.into(), kind, ..Default::default() };
        let shelf = |title: &str, cards: Vec<Card>| Shelf { title: title.into(), cards: ModelRc::new(VecModel::from(cards)), loaded: true, shape: ShelfShape::Cards };
        let ui = shown_window(1280.0, 860.0);
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        let sorts = library_sorts();
        let picked = Rc::new(std::cell::Cell::new((LibrarySort::Favorite, false)));
        let seen = picked.clone();
        let (labels, ways, order) = sort_menu(&sorts, LibrarySort::Favorite, false, words::library_sort, library_sort_direction);
        ui.set_library_sorts(labels);
        ui.set_library_sort_ways(ways);
        ui.set_library_sort(order);
        ui.on_library_sort_chosen(move |at| {
            let (sort, reversed) = seen.get();
            seen.set(order_picked(&sorts, sort, reversed, at as usize, library_sort_direction).unwrap());
        });
        let opened = Rc::new(std::cell::Cell::new(-1));
        let open = opened.clone();
        ui.on_library_shelf_opened(move |at| open.set(at));
        ui.set_library_shelves(ModelRc::new(VecModel::from(vec![
            shelf("Playlists", vec![card("pl-1", "Road trip", "18 songs", 2), card("pl-2", "Late night", "9 songs", 2)]),
            shelf("Albums", vec![card("al-1", "Blue Hour", "Nori Sessions", 0)]),
            shelf("Artists", vec![card("ar-1", "Alpha Waves", "", 1)]),
            Shelf { shape: ShelfShape::Tiles, ..shelf("Genres", vec![Card { covers: ModelRc::new(VecModel::from(vec![SharedString::from("a"), "b".into()])), ..card("Rock", "Rock", "12 songs", 6) }, card("Jazz", "Jazz", "3 songs", 6), card("Pop", "Pop", "1 song", 6)]) },
            Shelf { shape: ShelfShape::Tiles, ..shelf("Decades", vec![Card { year: 1990, ..card("1990", "1990s", "4 songs", 8) }]) },
        ])));
        let mosaics = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = mosaics.clone();
        ui.on_pick_art(move |ids, _| {
            seen.borrow_mut().push(ids.iter().map(|id| id.to_string()).collect::<Vec<_>>());
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(16, 16))
        });
        ui.show().unwrap();
        ui.set_view(View::All);
        keep_shot(&settled(&ui), "all");
        let bar_pills = || ElementHandle::find_by_element_type_name(&ui, "BarAction").filter(|e| e.absolute_position().y > 130.0).count();
        assert_eq!(bar_pills(), 1, "only the order above the shelves");
        let (_, playlists_y) = middle(&ui, "Playlists").expect("the playlists' shelf");
        let (_, albums_y) = middle(&ui, "Albums").filter(|(_, y)| *y > playlists_y).expect("the albums' shelf under it");
        assert!(albums_y > playlists_y);
        // Under the section chips of the same name.
        let title = ElementHandle::find_by_accessible_label(&ui, "Albums").max_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y)).expect("the albums' shelf");
        let (p, size) = (title.absolute_position(), title.size());
        press(ui.window(), p.x + size.width / 2.0, p.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
        settled(&ui);
        assert_eq!(opened.get(), 1, "a shelf's title opens its section");
        ui.window().set_size(slint::LogicalSize::new(1280.0, 1600.0));
        keep_shot(&settled(&ui), "all-tiles");
        assert!(mosaics.borrow().iter().any(|ids| ids == &["a", "b"]), "the genre's mosaic: {:?}", mosaics.borrow());
        assert!(middle(&ui, "1990s").is_some(), "a decade's tile");
        ui.window().set_size(slint::LogicalSize::new(1280.0, 860.0));
        settled(&ui);
        choose_option(&ui, "Favorites", 3);
        assert_eq!(picked.get(), (LibrarySort::ByName, false));
        ui.set_library_sort(3);
        settled(&ui);
        choose_option(&ui, "Name", 3);
        assert_eq!(picked.get(), (LibrarySort::ByName, true));
        ui.set_album_sorts(strings(&["Title"]));
        ui.set_album_sort_ways(ModelRc::new(VecModel::from(vec![1])));
        ui.set_albums_filter_offered(true);
        ui.set_albums(ModelRc::new(VecModel::from(vec![card("al-1", "Blue Hour", "Nori Sessions · 2026", 0)])));
        ui.set_view(View::Albums);
        let bar = settled(&ui);
        keep_shot(&bar, "albums-bar");
        assert_eq!(bar_pills(), 2, "the order and the Filter, no Favorites beside them");
        ui.set_meta_filter_title("Filter albums".into());
        ui.set_meta_filter_favorites_offered(true);
        ui.set_meta_filter_favorites(true);
        ui.set_meta_filter_any(true);
        ui.set_meta_filter_rows(ModelRc::new(VecModel::from(vec![crate::FilterRow { field: "genre".into(), label: "Genre".into(), value: "Any".into(), active: false }])));
        ui.set_meta_filter_open(true);
        keep_shot(&settled(&ui), "albums-filter");
        assert!(ElementHandle::find_by_element_type_name(&ui, "Toggle").count() >= 1, "the favorites' switch in the Filter");
    }

    /// Every library section's first thing (its bar, or its list where it has none) starts as far under the
    /// title's line (the find field's foot) as on the others.
    #[test]
    fn every_library_section_starts_as_far_under_the_title_line() {
        use i_slint_backend_testing::ElementHandle;
        let card = |id: &str, kind: i32| Card { id: id.into(), title: format!("Title {id}").into(), sub: "2024".into(), kind, ..Default::default() };
        let cards = |kind: i32| ModelRc::new(VecModel::from(vec![card("a", kind), card("b", kind)]));
        let ui = shown_window(1280.0, 860.0);
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        ui.set_can_shuffle(true);
        for set in [AppWindow::set_library_sorts, AppWindow::set_album_sorts, AppWindow::set_song_sorts, AppWindow::set_artist_sorts, AppWindow::set_playlist_sorts, AppWindow::set_genre_sorts] {
            set(&ui, strings(&["Name"]));
        }
        for set in [AppWindow::set_library_sort_ways, AppWindow::set_album_sort_ways, AppWindow::set_song_sort_ways, AppWindow::set_artist_sort_ways, AppWindow::set_playlist_sort_ways, AppWindow::set_genre_sort_ways] {
            set(&ui, ModelRc::new(VecModel::from(vec![1])));
        }
        ui.set_library_shelves(ModelRc::new(VecModel::from(vec![Shelf { title: "Albums".into(), cards: cards(0), loaded: true, shape: ShelfShape::Cards }])));
        ui.set_albums(cards(0));
        ui.set_artists(cards(1));
        ui.set_playlists(cards(2));
        ui.set_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        ui.set_favorite_albums(cards(0));
        ui.set_genres(cards(6));
        ui.set_decades(ModelRc::new(VecModel::from(vec![crate::DecadeLine { start: 1990, name: "1990s".into(), count: 4 }])));
        ui.set_folder_tree(ModelRc::new(VecModel::from(vec![
            FolderNode { id: "f-1".into(), source: "".into(), name: "Vinyl Rips".into(), depth: 0, expanded: false, has_children: true, selected: true },
        ])));
        ui.show().unwrap();
        let top = |e: &ElementHandle| e.absolute_position().y;
        let mut gaps = Vec::new();
        for (view, name, shared) in [
            (View::All, "all", false),
            (View::Albums, "albums", false),
            (View::Artists, "artists", false),
            (View::Songs, "songs", false),
            (View::Playlists, "playlists", false),
            (View::Playlists, "playlists-shared", true),
            (View::Genres, "genres", false),
            (View::Decades, "decades", false),
            (View::Folders, "folders", false),
        ] {
            ui.set_shared_playlists(if shared { cards(2) } else { ModelRc::default() });
            ui.set_view(view);
            keep_shot(&settled(&ui), &format!("gap-{name}"));
            if matches!(view, View::Genres | View::Decades | View::Folders) {
                let bar = ElementHandle::find_by_element_type_name(&ui, "ListBar").next().unwrap();
                let kind = if view == View::Folders { "FolderTreeLine" } else { "PlainLine" };
                let row = ElementHandle::find_by_element_type_name(&ui, kind).next().unwrap();
                assert!((top(&row) - top(&bar) - 56.).abs() <= 1., "{name} keeps the first row under the order");
            }
            // Every Library hub section starts at the same gap below the section chips row.
            let chips_end = ElementHandle::find_by_element_type_name(&ui, "Chip").map(|e| top(&e) + e.size().height).next().unwrap();
            let first = ["ListBar", "CardView", "ShelfView", "PlainLine", "FolderTreeLine"]
                .iter()
                .flat_map(|t| ElementHandle::find_by_element_type_name(&ui, t).map(|e| top(&e)).collect::<Vec<_>>())
                .filter(|&y| y >= chips_end)
                .fold(f32::MAX, f32::min);
            gaps.push((name, chips_end, first - chips_end));
        }
        eprintln!("chips foot and gap under it: {gaps:?}");
        let (_, _, want) = gaps[0];
        for (name, _, gap) in &gaps {
            assert!((gap - want).abs() < 0.5, "{name}: {gap} under the section chips, the All list {want} ({gaps:?})");
        }
    }

    /// Library shortcuts and the find field on its title's line, in the narrowest window and a wide one.
    #[test]
    fn library_actions_stay_clear_of_the_title_line() {
        use i_slint_backend_testing::ElementHandle;
        let rect = |e: &ElementHandle| {
            let (at, size) = (e.absolute_position(), e.size());
            (at.x, at.y, at.x + size.width, at.y + size.height)
        };
        let meet = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
        let card = |id: &str, kind: i32| Card { id: id.into(), title: format!("Title {id}").into(), sub: "2024".into(), kind, ..Default::default() };
        // The least pages: the narrowest window that docks the sidebar, the window's least width (AppWindow's
        // min-width) with nothing beside the page; then a wide one.
        let ui = shown_window(760.0, 820.0);
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        ui.set_can_shuffle(true);
        ui.set_album_sorts(strings(&["Recently added", "Name"]));
        ui.set_album_sort_ways(ModelRc::new(VecModel::from(vec![-1, 1])));
        ui.set_song_sorts(strings(&["Name"]));
        ui.set_song_sort_ways(ModelRc::new(VecModel::from(vec![1])));
        ui.set_albums(ModelRc::new(VecModel::from(vec![card("al-1", 0), card("al-2", 0)])));
        ui.set_playlists(ModelRc::new(VecModel::from(vec![card("pl-1", 2)])));
        ui.set_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        ui.set_artists(ModelRc::new(VecModel::from(vec![card("ar-1", 1), card("ar-2", 1)])));
        ui.set_artist_chosen("ar-1".into());
        ui.set_artist_name("A Long Artist Name That Runs Across The Pane".into());
        ui.set_artist_caption("2 releases · 18 songs".into());
        ui.set_folder_tree(ModelRc::new(VecModel::from(vec![
            FolderNode { id: "f-1".into(), source: "".into(), name: "Vinyl Rips".into(), depth: 0, expanded: true, has_children: true, selected: true },
            FolderNode { id: "f-1-a".into(), source: "".into(), name: "1970s".into(), depth: 1, expanded: false, has_children: false, selected: false },
        ])));
        ui.set_folder_chosen("f-1".into());
        ui.set_folder_crumbs(ModelRc::new(VecModel::from(vec![FolderCrumb { id: "f-1".into(), source: "".into(), name: "Vinyl Rips".into() }])));
        ui.set_folder_caption(words::folder_caption(1, 2, 430).into());
        ui.set_folder_songs(song_rows(&["Glass Harbour", "Paper Moon"]));
        ui.show().unwrap();
        for (width, sidebar) in [(760.0, Panel::Queue), (500.0, Panel::None), (2400.0, Panel::None)] {
            ui.window().set_size(slint::LogicalSize::new(width, 820.0));
            ui.set_inspector(sidebar);
            for view in [View::All, View::Albums, View::Artists, View::Songs, View::Playlists, View::Genres, View::Decades, View::Folders] {
                ui.set_view(view);
                settled(&ui);
                let pills = ["Downloads", "History"].map(|l| {
                    let pill = ElementHandle::find_by_accessible_label(&ui, l).next().unwrap_or_else(|| panic!("{l} on {view:?}"));
                    let bounds = rect(&pill);
                    let icon = pill.query_descendants().match_inherits("Icon").find_first().unwrap();
                    let label = pill.query_descendants().match_inherits("Text").find_first();
                    let left = rect(&icon).0 - bounds.0;
                    let right = bounds.2 - rect(label.as_ref().unwrap_or(&icon)).2;
                    assert!((left - right).abs() < 0.5, "{l} at {width}: insets {left} and {right}");
                    bounds
                });
                let line: Vec<_> = pills.into_iter().chain(ElementHandle::find_by_element_type_name(&ui, "Field").map(|e| rect(&e))).collect();
                assert!(line.windows(2).all(|pair| pair[0].2 <= pair[1].0), "{view:?} at {width}: {line:?}");
                let chips = || ElementHandle::find_by_element_type_name(&ui, "Chip").map(|e| rect(&e)).collect::<Vec<_>>();
                let edge = width - ui.get_dock_w() - ui.get_gutter_to();
                let shown = chips();
                // Following a late section can move the first tabs out of the visible tree.
                let label = format!("{view:?}");
                let active = ElementHandle::find_by_accessible_label(&ui, &label)
                    .map(|e| rect(&e))
                    .find(|r| shown.iter().any(|c| meet(*c, *r)))
                    .unwrap_or_else(|| panic!("{view:?} at {width}: selected tab in {shown:?}"));
                // Section tabs reach 8px into the gutter, where their labels line up with the page.
                assert!(active.0 >= 0.0 && active.2 <= edge + 8.5, "{view:?} at {width}: {active:?} past {edge}");
                if view == View::All {
                    assert!(shown.len() >= 7, "{view:?} at {width}: section chips");
                    assert!(shown[0].0 >= 0.0, "{view:?} at {width}: first section chip: {shown:?}");
                }
                // Where they run past the page they scroll: a turn of the wheel over them brings the last into view.
                if shown.last().unwrap().2 > edge {
                    let at = slint::LogicalPosition::new(shown[0].0 + 10.0, (shown[0].1 + shown[0].3) / 2.0);
                    ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: at, delta_x: 0.0, delta_y: -400.0 });
                    settled(&ui);
                    // The tabs reach 8px into the gutter so their labels line up with the page; the label ends at it.
                    let tab = ElementHandle::find_by_element_type_name(&ui, "Chip").last().unwrap();
                    let (last, label) = (rect(&tab), rect(&tab.query_descendants().match_inherits("Text").find_first().unwrap()));
                    assert!(label.2 <= edge + 0.5 && last.2 <= edge + 8.5, "{view:?} at {width}: the wheel brings the last section tab clear of the sidebar: {label:?} in {last:?} past {edge}");
                    ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: at, delta_x: 0.0, delta_y: 400.0 });
                    settled(&ui);
                }
                let chips = chips();
                let buttons: Vec<_> = ElementHandle::find_by_element_type_name(&ui, "IconButton").map(|e| rect(&e)).collect();
                let bars: Vec<_> = ElementHandle::find_by_element_type_name(&ui, "ListBar").map(|e| rect(&e)).collect();
                match view {
                    View::Artists => assert!(buttons.iter().filter(|b| b.0 > 300.0).count() >= 2, "the artist's Play and Shuffle at {width}"),
                    View::Albums | View::Songs => assert_eq!(bars.len(), 1, "{view:?}'s bar at {width}"),
                    _ => {}
                }
                for action in buttons.iter().chain(&bars) {
                    assert!(!line.iter().any(|l| meet(*action, *l)), "{view:?} at {width}: {action:?} under the title's line {line:?}");
                    assert!(!chips.iter().any(|c| meet(*action, *c)), "{view:?} at {width}: {action:?} under the section chips {chips:?}");
                }
                if view == View::Artists {
                    keep_shot(&ui.window().take_snapshot().unwrap(), &format!("artists-{width}"));
                }
            }
        }
    }

    /// Folders sits right after Decades in Library's section strip and renders as a two-pane file explorer
    /// with collapsible tree nodes, clickable breadcrumbs, subfolder rows, and a right-click folder menu
    /// (with no Play/Shuffle buttons cluttering the folder header).
    #[test]
    fn folders_chip_sits_after_decades_and_opens_nested_folders() {
        use i_slint_backend_testing::ElementHandle;
        let ui = shown_window(1280.0, 820.0);
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        let folder = |id: &str, name: &str, source: &str| Card { id: id.into(), title: name.into(), source: source.into(), ..Default::default() };
        ui.set_folder_tree(ModelRc::new(VecModel::from(vec![
            FolderNode { id: "f-1".into(), source: "".into(), name: "Ambient".into(), depth: 0, expanded: false, has_children: true, selected: false },
            FolderNode { id: "f-2".into(), source: "local".into(), name: "Vinyl Rips".into(), depth: 0, expanded: true, has_children: true, selected: false },
            FolderNode { id: "f-2-a".into(), source: "local".into(), name: "1970s".into(), depth: 1, expanded: false, has_children: false, selected: true },
        ])));
        ui.set_folder_chosen("f-2-a".into());
        ui.set_folder_crumbs(ModelRc::new(VecModel::from(vec![
            FolderCrumb { id: "f-2".into(), source: "local".into(), name: "Vinyl Rips".into() },
            FolderCrumb { id: "f-2-a".into(), source: "local".into(), name: "1970s".into() },
        ])));
        ui.set_folder_caption(words::folder_caption(1, 2, 430).into());
        ui.set_folder_children(ModelRc::new(VecModel::from(vec![folder("f-2-a-1", "Disc 1", "local")])));
        ui.set_folder_songs(song_rows(&["Side A", "Side B"]));
        let chosen: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let opened: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let toggled: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let menued: Rc<RefCell<Vec<(i32, String, String)>>> = Rc::default();
        let (c, o, t, m) = (chosen.clone(), opened.clone(), toggled.clone(), menued.clone());
        ui.on_choose_folder(move |id, source| c.borrow_mut().push((id.into(), source.into())));
        ui.on_open_subfolder(move |id, source| o.borrow_mut().push((id.into(), source.into())));
        ui.on_toggle_folder(move |id, source| t.borrow_mut().push((id.into(), source.into())));
        ui.global::<crate::Go>().on_card_menu(move |card, _, _, _| m.borrow_mut().push((card.kind, card.id.into(), card.source.into())));
        ui.set_view(View::Folders);
        ui.show().unwrap();
        settled(&ui);

        let decades_x = middle(&ui, "Decades").expect("Decades chip").0;
        let folders_x = middle(&ui, "Folders").expect("Folders chip").0;
        assert!(folders_x > decades_x, "Folders chip ({folders_x}) sits after Decades ({decades_x})");

        // Folder header stays clean: no Play/Shuffle buttons in the header.
        assert!(ElementHandle::find_by_accessible_label(&ui, "Play").next().is_none(), "folder header has no Play button");
        assert!(ElementHandle::find_by_accessible_label(&ui, "Shuffle").next().is_none(), "folder header has no Shuffle button");

        // Clicking a tree node selects it, clicking a subfolder opens it, and clicking the chevron toggles expansion.
        click(&ui, "Ambient");
        assert_eq!(*chosen.borrow(), [("f-1".to_string(), "".to_string())]);
        click(&ui, "Disc 1");
        assert_eq!(*opened.borrow(), [("f-2-a-1".to_string(), "local".to_string())]);
        click(&ui, "Open Ambient");
        assert_eq!(*toggled.borrow(), [("f-1".to_string(), "".to_string())]);

        // Right-clicking a tree folder or subfolder opens the folder context menu (kind 7).
        let (ax, ay) = middle(&ui, "Ambient").expect("Ambient row");
        press(ui.window(), ax, ay, slint::platform::PointerEventButton::Right);
        let (dx, dy) = middle(&ui, "Disc 1").expect("Disc 1 subfolder");
        press(ui.window(), dx, dy, slint::platform::PointerEventButton::Right);
        assert_eq!(*menued.borrow(), [(7, "f-1".to_string(), "".to_string()), (7, "f-2-a-1".to_string(), "local".to_string())]);
    }

    /// Opening a folder's arrow down a scrolled tree opens it in place: the tree stays where it was scrolled.
    #[test]
    fn opening_a_folder_down_the_tree_keeps_the_tree_scrolled() {
        // The tree with folder `open` opened, its three folders shown once `read`.
        fn tree(open: Option<usize>, read: bool) -> Vec<FolderNode> {
            let node = |i: usize| FolderNode { id: format!("f-{i}").into(), name: format!("Folder {i}").into(), has_children: true, expanded: open == Some(i), selected: i == 0, ..Default::default() };
            let sub = |i: usize, c: usize| FolderNode { id: format!("f-{i}-{c}").into(), name: format!("Sub {i}.{c}").into(), depth: 1, ..Default::default() };
            (0..60).flat_map(|i| std::iter::once(node(i)).chain((0..3).filter(move |_| read && open == Some(i)).map(move |c| sub(i, c)))).collect()
        }
        let ui = shown_window(1280.0, 820.0);
        ui.set_library_tabs(LibraryTabs { all: true, albums: true, artists: true, songs: true, playlists: true, genres: true, decades: true, folders: true, favorites: true, downloads: true, history: true });
        ui.set_folder_tree(ModelRc::new(VecModel::from(tree(None, false))));
        ui.set_folder_chosen("f-0".into());
        // As the app answers an arrow: it turns at once, and the folder's folders come in once read.
        let opened = Rc::new(std::cell::Cell::new(None));
        let (weak, asked) = (ui.as_weak(), opened.clone());
        ui.on_toggle_folder(move |id, _| {
            let ui = weak.unwrap();
            asked.set(id.trim_start_matches("f-").parse().ok());
            show_tree(&ui, tree(asked.get(), false));
        });
        ui.set_view(View::Folders);
        ui.show().unwrap();
        settled(&ui);
        let (x, y) = middle(&ui, "Folder 2").expect("the tree shows");
        for _ in 0..8 {
            let at = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: at, delta_x: 0.0, delta_y: -120.0 });
        }
        settled(&ui);
        let shown = (0..60).find(|i| middle(&ui, &format!("Folder {i}")).is_some_and(|(_, y)| (400.0..700.0).contains(&y))).expect("a folder down the tree");
        let name = format!("Folder {shown}");
        let before = middle(&ui, &name);
        assert!(shown > 15, "the tree scrolled down to {name}");
        keep_shot(&settled(&ui), "folder-tree-scrolled");
        click(&ui, &format!("Open {name}"));
        assert_eq!(opened.get(), Some(shown));
        assert_eq!(middle(&ui, &name), before, "{name} stays where it was while it is read");
        // Its folders are read after the click, in a turn of the event loop of their own.
        show_tree(&ui, tree(Some(shown), true));
        keep_shot(&settled(&ui), "folder-tree-opened");
        assert_eq!(middle(&ui, &format!("Sub {shown}.0")).map(|(_, y)| y > before.unwrap().1), Some(true), "{name} opened under it");
        assert_eq!(middle(&ui, &name), before, "{name} stays where it was once read");
        // Closed again from the event loop too, as the folders a read ahead found go.
        show_tree(&ui, tree(None, false));
        settled(&ui);
        assert_eq!(middle(&ui, &name), before, "{name} stays where it was once closed");
    }

    /// The tree's rows change between the ends they share: rows come and go in the middle, at either end,
    /// or all at once, and what is left is the new list.
    #[test]
    fn splice_changes_only_the_rows_between_the_shared_ends() {
        let cases: [(&[i32], &[i32]); 9] = [
            (&[1, 2, 3], &[1, 2, 7, 8, 3]),
            (&[1, 2, 7, 8, 3], &[1, 2, 3]),
            (&[1, 2, 3], &[0, 1, 2, 3, 4]),
            (&[1, 2, 3], &[9, 8]),
            (&[], &[1, 2]),
            (&[1, 2], &[]),
            (&[1, 2, 3], &[1, 5, 3]),
            (&[1, 1, 1], &[1, 1]),
            (&[1, 2, 3, 4], &[1, 9, 9, 9, 9, 9, 4]),
        ];
        for (from, to) in cases {
            let m = VecModel::from(from.to_vec());
            splice(&m, to.to_vec());
            assert_eq!(m.iter().collect::<Vec<_>>(), to, "{from:?} to {to:?}");
        }
    }

    fn texts(m: ModelRc<CountedTab>) -> Vec<String> {
        m.iter().map(|t| format!("{} {}", t.label, t.count)).collect()
    }

    /// A genre's or a decade's page offers its albums, its artists and its songs where it has albums and
    /// artists, each tab saying how many; it shows its albums until left on another view, which every such
    /// page then shows where it offers it, its songs where not.
    #[test]
    fn a_genres_page_offers_its_views_and_shows_the_one_left_on() {
        use nori_core::browse::{songs_view_kept, ScopeSummary, SongsView};
        let summary = ScopeSummary { albums: 11, artists: 8, songs: 42, covers: Vec::new() };
        let genre = Scope::of(PageAsk::Genre("Test".into()), Some(summary.clone())).expect("a page with views");
        let mut prefs = HashMap::new();
        assert_eq!(genre.view(prefs.clone()), SongsView::Albums, "its albums the first time");
        let kept = songs_view_kept(SongsView::Artists);
        prefs.insert(kept.key, kept.value);
        assert_eq!(genre.view(prefs.clone()), SongsView::Artists, "the view left on");
        let loose = Scope::of(PageAsk::Decade(2000), Some(ScopeSummary { artists: 1, songs: 3, ..Default::default() })).expect("artists without albums");
        assert_eq!(loose.view(prefs.clone()), SongsView::Artists, "one choice for decades too");
        let kept = songs_view_kept(SongsView::Albums);
        prefs.insert(kept.key, kept.value);
        assert_eq!(loose.view(prefs), SongsView::Songs, "a page without albums shows its songs");

        let ui = shown_window(1280.0, 820.0);
        ui.set_view(View::Artists);
        show_scope_tabs(&ui, &summary);
        assert_eq!(texts(ui.get_scope_views()), ["Albums 11", "Artists 8", "Songs 42"]);
        assert_eq!(ui.get_scope_view(), 1, "the Artists list shown");
        ui.set_view(View::Songs);
        show_scope_tabs(&ui, &loose.summary);
        assert_eq!((texts(ui.get_scope_views()), ui.get_scope_view()), (vec!["Artists 1".to_string(), "Songs 3".to_string()], 1));
    }

    /// Without an offline index (no summary), or with neither albums nor artists, a page offers no views: it
    /// lists its songs alone, as it did before it had any.
    #[test]
    fn a_page_without_an_index_has_no_views() {
        use nori_core::browse::ScopeSummary;
        assert!(Scope::of(PageAsk::Genre("Test".into()), None).is_none(), "no index");
        assert!(Scope::of(PageAsk::Decade(2000), None).is_none());
        assert!(Scope::of(PageAsk::Genre("Test".into()), Some(ScopeSummary { songs: 3, ..Default::default() })).is_none(), "songs on no album and by no artist");
        let summary = ScopeSummary { albums: 1, artists: 1, songs: 3, covers: Vec::new() };
        assert!(Scope::of(PageAsk::Mix("m".into()), Some(summary)).is_none(), "only a genre or a decade");
    }

    /// Each view reads what the Library's reads, with the page's genre or years locked in its filter: the
    /// albums and the songs with the Filter's choice besides (a decade's year picked in place of its ten), the
    /// artists of the page, and the Filter's choices of the page's items. The Library reads its own.
    #[test]
    fn each_view_reads_the_librarys_list_locked_to_the_page() {
        use nori_core::browse::{decade_scope, genre_scope, ScopeSummary};
        let summary = ScopeSummary { albums: 2, artists: 1, songs: 3, covers: Vec::new() };
        let genre = Scope::of(PageAsk::Genre("Test".into()), Some(summary.clone())).unwrap();
        let decade = Scope::of(PageAsk::Decade(2000), Some(summary)).unwrap();
        let calm = LibraryFilter { mood: Some("Calm".into()), ..Default::default() };
        assert_eq!(Scope::locked(Some(&genre), &calm), LibraryFilter { genre: Some("Test".into()), mood: Some("Calm".into()), ..Default::default() });
        assert_eq!(Scope::locked(None, &calm), calm, "the Library's own");
        let years = |f: LibraryFilter| (f.year_from, f.year_to);
        assert_eq!(years(Scope::locked(Some(&decade), &calm)), (2000, 2009), "the decade's years");
        let picked = LibraryFilter { year_from: 2003, year_to: 2003, ..Default::default() };
        assert_eq!(years(Scope::locked(Some(&decade), &picked)), (2003, 2003), "a year of it picked");
        let opening = Scope::opening(PageAsk::Decade(2000)).expect("a decade opens before its answer");
        assert!(opening.reading && nori_core::browse::songs_views(&opening.summary).is_empty(), "its views to come");
        assert_eq!(Scope::locked(Some(&opening), &picked), Scope::locked(Some(&decade), &picked), "its lists locked as once answered");
        assert!(Scope::opening(PageAsk::Mix("m".into())).is_none(), "only a genre or a decade");
        assert_eq!(Scope::artists(Some(&genre)), PageAsk::ScopeArtists(genre_scope("Test".into())));
        assert_eq!(Scope::artists(Some(&decade)), PageAsk::ScopeArtists(decade_scope(2000)));
        assert_eq!(Scope::artists(None), PageAsk::Artists);
        assert_eq!(Scope::facets(Some(&genre), true), PageAsk::ScopeFacets { albums: true, scope: genre_scope("Test".into()) });
        assert_eq!(Scope::facets(Some(&decade), false), PageAsk::ScopeFacets { albums: false, scope: decade_scope(2000) });
        assert_eq!(Scope::facets(None, false), PageAsk::LibraryFacets { albums: false });
    }

    /// A genre's or a decade's page heads the Library's list it shows: its picture, its name, Play and its
    /// glyphs where the Library's title and places stand, its views as tabs in the sections' place, and under
    /// them the Library's list lower by what the head takes, without the Shuffle of its bar (the head has one).
    /// The tabs, and `[` and `]`, pick a view. Left, the Library's head and list stand as before. With
    /// `NORI_DESKTOP_SHOTS` set, each view is saved there.
    #[test]
    fn a_genres_page_heads_the_librarys_lists() {
        use nori_core::browse::ScopeSummary;
        let rig = super::search_tests::rig(1280.0, 900.0, false);
        let ui = &rig.ui;
        words::bind(ui.global::<crate::L10n>());
        page_shortcuts(ui);
        let heard: Rc<RefCell<Vec<String>>> = Rc::default();
        let seen = heard.clone();
        ui.on_scope_view_picked(move |at| seen.borrow_mut().push(format!("view {at}")));
        let seen = heard.clone();
        ui.on_play_page(move |shuffle| seen.borrow_mut().push(format!("play {shuffle}")));
        // Four covers two by two, as the app's mosaic draws them.
        ui.on_pick_art(|ids, _| {
            let mut px = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
            for (i, id) in ids.iter().take(4).enumerate() {
                let colour = super::search_tests::fixture_art(&id).to_rgba8().map(|b| b.as_slice()[0]).unwrap_or_default();
                for y in 0..8 {
                    for x in 0..8 {
                        px.make_mut_slice()[(y + 8 * (i / 2)) * 16 + x + 8 * (i % 2)] = colour;
                    }
                }
            }
            Image::from_rgba8(px)
        });
        ui.set_library_tabs(LibraryTabs { albums: true, artists: true, songs: true, playlists: true, ..Default::default() });
        ui.set_can_shuffle(true);
        ui.set_albums(cards((1..=11).map(|n| Card { id: format!("al{n}").into(), title: format!("Album {n}").into(), sub: "Beta Band".into(), art: format!("al{n}").into(), ..Default::default() })));
        show_album_order(ui, AlbumOrder { sort: AlbumSort::ByName, reversed: false });
        ui.set_albums_filter_offered(true);
        ui.set_view(View::Albums);
        rig.settle();
        let filter_y = |ui: &AppWindow| middle(ui, "Filter").expect("the list's Filter").1;
        let shuffles = |ui: &AppWindow| i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Shuffle").count();
        let library = filter_y(ui);
        assert!(middle(ui, "Playlists").is_some(), "the Library's sections");
        assert_eq!(shuffles(ui), 1, "the Library's Shuffle");

        ui.set_page_title("Test".into());
        ui.set_page_covers(strings(&["alpha-1", "beta-1", "gamma-1", "long"]));
        ui.set_page_acts(ModelRc::new(VecModel::from(vec![0, 4])));
        // Opened before its answer: its head and list stand where they will, its Play waiting for its songs.
        ui.set_scope_reading(true);
        rig.settle();
        rig.shot("scope-reading");
        let (reading, lead) = (filter_y(ui), ui.global::<crate::Frame>().get_lead());
        assert!(middle(ui, "Playlists").is_none() && middle(ui, "Test").is_some(), "the page's head, before its answer");
        click(ui, "Play");
        assert!(heard.borrow().is_empty(), "nothing to play yet");
        ui.set_scope_reading(false);
        let summary = ScopeSummary { albums: 11, artists: 8, songs: 42, covers: Vec::new() };
        show_scope_tabs(ui, &summary);
        rig.settle();
        assert_eq!((filter_y(ui), ui.global::<crate::Frame>().get_lead()), (reading, lead), "nothing moves as the answer comes");
        rig.shot("scope-albums");
        assert!(middle(ui, "Playlists").is_none(), "the page's head in the Library's");
        assert_eq!(ui.get_scope_view(), 0);
        let lead = ui.global::<crate::Frame>().get_lead();
        assert!(lead > 0.0);
        assert_eq!(filter_y(ui), library + lead, "the list under the page's head");
        assert_eq!(shuffles(ui), 1, "only the page header offers Shuffle");
        click(ui, "Artists 8");
        click(ui, "Songs 42");
        click(ui, "Play");
        chord(ui, &[], "]");
        assert_eq!(*heard.borrow(), ["view 1", "view 2", "play false", "view 1"]);

        ui.set_artists(cards(["Alpha Waves", "Beta Band"].iter().map(|n| Card { id: n.to_lowercase().into(), title: (*n).into(), kind: 1, ..Default::default() })));
        ui.set_view(View::Artists);
        show_scope_tabs(ui, &summary);
        rig.shot("scope-artists");
        assert_eq!(ui.get_scope_view(), 1);
        ui.set_songs(song_rows(&["Long Track 01", "Long Track 02"]));
        ui.set_view(View::Songs);
        show_scope_tabs(ui, &summary);
        rig.shot("scope-songs");
        assert_eq!(ui.get_scope_view(), 2);

        // Left for the Library's own Albums.
        ui.set_scope_views(ModelRc::default());
        ui.set_view(View::Albums);
        rig.settle();
        assert_eq!((filter_y(ui), shuffles(ui)), (library, 1));
        assert!(middle(ui, "Playlists").is_some());
    }
}
