//! The page's lists the keys move in and act on (keys.rs's `Group::List`). A page says what it holds: its
//! regions, each a shape (a list, a grid, a shelf, a tree) of rows of some kind. One step moves among them
//! and one table says what Enter, x, X, a, A, f and m do to what is chosen, so every page answers the same
//! keys the same way. `KeyPick` holds what is chosen: region `section`, row `at`.

use slint::{ComponentHandle, Model, ModelRc, SharedString};

use crate::app::{over_pill, GROUP_LISTS};
use crate::keys::Action;
use crate::{AppWindow, Card, View};

/// Where the keys stand: a region of the page and a row of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub region: usize,
    pub at: usize,
}

const fn place(region: usize, at: usize) -> Place {
    Place { region, at }
}

/// How a region's rows stand, for the arrows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shape {
    /// Rows down the page; ← and → seek.
    List,
    /// Cards across this many columns, a row at a time.
    Grid(usize),
    /// A shelf this many rows high that scrolls sideways, filled a column at a time.
    Shelf(usize),
    /// Folders by depth: → opens one and then steps in, ← closes it and then steps out, as file managers'
    /// trees do.
    Tree(Vec<Fold>),
}

/// A folder of a [`Shape::Tree`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Fold {
    pub depth: i32,
    /// It has folders in it, and they show.
    pub opens: bool,
    pub open: bool,
}

/// How a page's regions stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Layout {
    /// One under the other: ↓ past a region's end goes on to the next.
    Stacked,
    /// The first beside the rest, showing its row `shown` there (the folders' tree beside the folder, the
    /// artists beside one's albums): the keys stay in it, and ← from the rest returns to that row.
    Beside { shown: usize },
}

/// A region as the step sees it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Area {
    pub len: usize,
    pub shape: Shape,
}

impl Area {
    pub(crate) fn new(len: usize, shape: Shape) -> Self {
        Area { len, shape }
    }

    /// The column row `at` stands in: what ↑ and ↓ keep as they cross to another region.
    fn column(&self, at: usize) -> usize {
        match self.shape {
            Shape::Grid(columns) => at % columns.max(1),
            Shape::Shelf(rows) => at / rows.max(1),
            Shape::List | Shape::Tree(_) => 0,
        }
    }

    /// The row at `column` (as near as it has), at the region's top or its foot.
    fn at_column(&self, column: usize, foot: bool) -> usize {
        let last = self.len - 1;
        match self.shape {
            Shape::Grid(columns) => {
                let columns = columns.max(1);
                let column = column.min(columns - 1);
                if foot {
                    let row = last / columns * columns;
                    (row + column).min(last)
                } else {
                    column.min(last)
                }
            }
            Shape::Shelf(rows) => {
                let rows = rows.max(1);
                let column = column.min(last / rows);
                let height = (self.len - column * rows).min(rows);
                column * rows + if foot { height - 1 } else { 0 }
            }
            Shape::List | Shape::Tree(_) => {
                if foot {
                    last
                } else {
                    0
                }
            }
        }
    }
}

/// What a key does to what the keys chose.
#[derive(Debug, PartialEq)]
pub(crate) enum Move {
    /// Chooses that row.
    To(Place),
    /// Opens or closes the tree's folder at the row.
    Fold(usize),
    /// Nothing, but the key is taken: → on a folder with nothing to open is not a seek.
    Stay,
}

/// How many rows a page key moves in `shape`, for a window `seen` high and `wide` across: the rows it shows,
/// less one to keep the place.
pub(crate) fn page_rows(shape: &Shape, seen: f32, wide: f32) -> usize {
    let row = match shape {
        Shape::Grid(columns) => wide / (*columns).max(1) as f32 + 70.0,
        Shape::Tree(_) => 36.0,
        Shape::List | Shape::Shelf(_) => 56.0,
    };
    ((seen / row) as usize).saturating_sub(1).max(1)
}

/// Where `action` leads among `areas` from row `at` of region `from` (None: nothing chosen there yet), a page
/// being `page(shape)` rows. Up and down go along a column and on to the next region with anything in it, at
/// the column they left; left and right go along a grid's row or a shelf, and in a list leave the arrows to
/// seek. With the first region beside the rest ([`Layout::Beside`]), the keys stay in it, and ← from the rest
/// returns to the row it shows. None where the key has nothing to do here.
pub(crate) fn step(areas: &[Area], layout: Layout, from: usize, at: Option<usize>, page: impl Fn(&Shape) -> usize, action: Action) -> Option<Move> {
    use Action::*;
    let sidebar = matches!(layout, Layout::Beside { .. });
    let group = |region: usize| if !sidebar { 0..areas.len() } else if region == 0 { 0..1 } else { 1..areas.len() };
    let filled = |r: &usize| areas[*r].len > 0;
    let in_group = group(from.min(areas.len().saturating_sub(1)));
    let first = in_group.clone().find(filled);
    let last = in_group.clone().rfind(filled);
    let to = |region: usize, at: usize| Some(Move::To(place(region, at)));
    let sidebar_back = || match layout {
        Layout::Beside { shown } => to(0, shown.min(areas[0].len.saturating_sub(1))),
        Layout::Stacked => None,
    };
    let Some(at) = at else {
        return match action {
            Left if sidebar && from > 0 && areas[0].len > 0 => sidebar_back(),
            // Led beside the sidebar (Enter on an artist, a folder), → goes on into what it shows.
            Right if sidebar && from > 0 => in_group.clone().filter(|r| *r >= from).find(filled).and_then(|r| to(r, 0)),
            // From the region the keys were led to, where that has rows.
            Up | Down | PageUp | PageDown | Top => in_group.clone().filter(|r| *r >= from).find(filled).or(first).and_then(|r| to(r, 0)),
            Bottom => last.and_then(|r| to(r, areas[r].len - 1)),
            _ => None,
        };
    };
    let here = &areas[from];
    let end = here.len - 1;
    let column = here.column(at);
    let next = (from + 1..in_group.end).find(filled);
    let before = (in_group.start..from).rfind(filled);
    let on_down = |r: Option<usize>| r.map_or(to(from, at), |r| to(r, areas[r].at_column(column, false)));
    let on_up = |r: Option<usize>| r.map_or(to(from, at), |r| to(r, areas[r].at_column(column, true)));
    match (action, &here.shape) {
        (Top, _) => first.and_then(|r| to(r, 0)),
        (Bottom, _) => last.and_then(|r| to(r, areas[r].len - 1)),
        (Left, Shape::List) if sidebar && from > 0 => sidebar_back(),
        (Left | Right, Shape::List) => None,
        (Down, Shape::List | Shape::Tree(_)) if at < end => to(from, at + 1),
        (Up, Shape::List | Shape::Tree(_)) if at > 0 => to(from, at - 1),
        (PageDown, Shape::List | Shape::Tree(_)) if at < end => to(from, (at + page(&here.shape)).min(end)),
        (PageUp, Shape::List | Shape::Tree(_)) if at > 0 => to(from, at.saturating_sub(page(&here.shape))),
        (Right, Shape::Tree(folds)) => match (folds[at].opens, folds[at].open) {
            (true, false) => Some(Move::Fold(at)),
            (true, true) if at < end && folds[at + 1].depth > folds[at].depth => to(from, at + 1),
            _ => Some(Move::Stay),
        },
        (Left, Shape::Tree(folds)) if folds[at].open => Some(Move::Fold(at)),
        (Left, Shape::Tree(folds)) => folds[..at].iter().rposition(|f| f.depth < folds[at].depth).map_or(Some(Move::Stay), |up| to(from, up)),
        (Down, Shape::Grid(columns)) => {
            let columns = (*columns).max(1);
            match () {
                _ if at + columns <= end => to(from, at + columns),
                // Down from the row before a shorter last one goes to its last card.
                _ if at / columns < end / columns => to(from, end),
                _ => on_down(next),
            }
        }
        (Up, Shape::Grid(columns)) if at >= (*columns).max(1) => to(from, at - (*columns).max(1)),
        (PageDown, Shape::Grid(columns)) if at < end => to(from, (at + (*columns).max(1) * page(&here.shape)).min(end)),
        (PageUp, Shape::Grid(columns)) if at > 0 => to(from, at.saturating_sub((*columns).max(1) * page(&here.shape))),
        // From a grid's first column beside a sidebar, back to it.
        (Left, Shape::Grid(columns)) if sidebar && from > 0 && at % (*columns).max(1) == 0 => sidebar_back(),
        (Left, Shape::Grid(_)) => to(from, at.saturating_sub(1)),
        (Right, Shape::Grid(_)) => to(from, (at + 1).min(end)),
        (Down, Shape::Shelf(rows)) if at % (*rows).max(1) + 1 < (*rows).max(1) && at < end => to(from, at + 1),
        (Up, Shape::Shelf(rows)) if at % (*rows).max(1) > 0 => to(from, at - 1),
        (Left | Right, Shape::Shelf(rows)) => {
            let rows = (*rows).max(1);
            let columns = here.len.div_ceil(rows);
            match action {
                _ if columns < 2 => None,
                Left if column > 0 => to(from, at - rows),
                Right if column + 1 < columns => to(from, (at + rows).min(end)),
                _ => to(from, at),
            }
        }
        // A shelf's page is the next shelf; past a list's or a grid's end, the next region.
        (Down | PageDown, _) => on_down(next),
        (Up, _) => on_up(before),
        (PageUp, Shape::Shelf(_)) => before.map_or(to(from, 0), |r| to(r, areas[r].at_column(column, false))),
        (PageUp, _) => on_up(before),
        _ => None,
    }
}

/// What the keys chose, for Enter, x, X, a, A, f and m to act on.
#[derive(Clone, Debug)]
enum Item {
    Song { at: SongAt, whole: Option<Whole> },
    /// An album, an artist, a playlist, a mix, a genre or a folder, opened as its kind is.
    Card(Card),
    /// An artist of the artists' column: Enter shows its albums beside the column and leads the keys to them;
    /// on the artist shown, it opens the artist's page (a click and a double click).
    Artist(Card),
    /// A folder of the folders' tree: Enter shows it beside the tree and leads the keys there.
    Folder(Card),
    Decade(i32),
    /// The search's top result.
    Top,
}

/// A song, as the list it is in plays it.
#[derive(Clone, Debug)]
enum SongAt {
    /// Row `index` of list `list` (`SongGo`'s lists: 0 a page's, 1 the songs' views, 2 the search's, 6 a
    /// folder's, 7 and on what each plugin found).
    Listed { list: i32, index: i32, id: SharedString },
    /// Row `at` of Home's shelf `shelf`.
    Home { shelf: i32, at: i32 },
    /// Row `at` of the All page's shelf `shelf`.
    Library { shelf: i32, at: i32 },
}

/// What X shuffles from one of its songs.
#[derive(Clone, Debug)]
enum Whole {
    Page,
    Folder(Card),
}

/// A region's rows, and what each is.
enum Rows {
    /// `own_index`: the list knows each row by the index it carries (a page's or a folder's, which a filter or
    /// an order rearranges), not by its place.
    Songs { list: i32, rows: ModelRc<crate::SongRow>, own_index: bool, whole: Option<Whole> },
    /// One of Home's shelves; `songs`: a shelf of songs.
    HomeShelf { shelf: i32, cards: ModelRc<Card>, songs: bool },
    /// One of the All page's shelves; `songs`: its songs' shelf.
    LibraryShelf { shelf: i32, cards: ModelRc<Card>, songs: bool },
    /// Home's mixes.
    Picks(ModelRc<crate::Pick>),
    Cards(ModelRc<Card>),
    Artists(ModelRc<Card>),
    Tree(ModelRc<crate::FolderNode>),
    /// The folder shown's subfolders.
    Subfolders(ModelRc<Card>),
    Decades(ModelRc<crate::DecadeLine>),
    /// The search's top result, where it has one.
    Top(bool),
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Rows::Songs { rows, .. } => rows.row_count(),
            Rows::HomeShelf { cards, .. } | Rows::LibraryShelf { cards, .. } | Rows::Cards(cards) | Rows::Artists(cards) | Rows::Subfolders(cards) => cards.row_count(),
            Rows::Picks(picks) => picks.row_count(),
            Rows::Tree(nodes) => nodes.row_count(),
            Rows::Decades(decades) => decades.row_count(),
            Rows::Top(has) => *has as usize,
        }
    }

    fn item(&self, at: usize) -> Option<Item> {
        let folder = |id: SharedString, source: SharedString, title: SharedString| Card { kind: 7, id, source, title, ..Default::default() };
        Some(match self {
            Rows::Songs { list, rows, own_index, whole } => {
                let row = rows.row_data(at)?;
                Item::Song { at: SongAt::Listed { list: *list, index: if *own_index { row.index } else { at as i32 }, id: row.id }, whole: whole.clone() }
            }
            Rows::HomeShelf { shelf, cards, songs } => {
                let card = cards.row_data(at)?;
                if *songs || card.kind == 3 {
                    Item::Song { at: SongAt::Home { shelf: *shelf, at: at as i32 }, whole: None }
                } else {
                    Item::Card(card)
                }
            }
            Rows::LibraryShelf { shelf, cards, songs } => {
                let card = cards.row_data(at)?;
                match card.kind {
                    _ if *songs => Item::Song { at: SongAt::Library { shelf: *shelf, at: at as i32 }, whole: None },
                    // A decade's card stands for its first year.
                    8 => Item::Decade(card.year),
                    _ => Item::Card(card),
                }
            }
            Rows::Picks(picks) => {
                let mix = picks.row_data(at)?;
                Item::Card(Card { kind: 4, id: mix.id, title: mix.title, ..Default::default() })
            }
            Rows::Cards(cards) => Item::Card(cards.row_data(at)?),
            Rows::Artists(cards) => Item::Artist(cards.row_data(at)?),
            Rows::Tree(nodes) => {
                let node = nodes.row_data(at)?;
                Item::Folder(folder(node.id, node.source, node.name))
            }
            Rows::Subfolders(cards) => {
                let card = cards.row_data(at)?;
                Item::Card(folder(card.id, card.source, card.title))
            }
            Rows::Decades(decades) => Item::Decade(decades.row_data(at)?.start),
            Rows::Top(_) => Item::Top,
        })
    }
}

/// A region of the page: its rows and how they stand.
struct Region {
    shape: Shape,
    rows: Rows,
}

fn region(shape: Shape, rows: Rows) -> Region {
    Region { shape, rows }
}

/// The page's lists the keys move in, and how they stand.
pub(crate) struct Keyed {
    regions: Vec<Region>,
    layout: Layout,
}

impl Keyed {
    fn stacked(regions: Vec<Region>) -> Option<Self> {
        Some(Keyed { regions, layout: Layout::Stacked })
    }

    /// What the page shown holds for the keys; None where they have nothing to move in. Every view is named:
    /// a new one decides whether it has lists for the keys.
    pub(crate) fn of(m: &AppWindow) -> Option<Keyed> {
        use Shape::*;
        if m.get_full_player() || !m.get_pages_shown() {
            return None;
        }
        let songs = |list, rows, own_index, whole| region(List, Rows::Songs { list, rows, own_index, whole });
        let grid = |cards| region(Grid(m.global::<crate::KeyPick>().get_columns().max(1) as usize), Rows::Cards(cards));
        let shelf = |cards| region(Shelf(1), Rows::Cards(cards));
        // The search's own results, then what each plugin found: its songs and its cards.
        let found = |mut own: Vec<Region>| {
            if m.get_search_groups_shown() {
                for (i, g) in m.get_search_groups().iter().enumerate() {
                    own.push(region(Shelf(3), Rows::Songs { list: GROUP_LISTS + i as i32, rows: g.songs, own_index: false, whole: None }));
                    own.push(shelf(g.cards));
                }
            }
            Self::stacked(own)
        };
        match m.get_view() {
            View::Songs | View::Favorites | View::History => Self::stacked(vec![songs(1, m.get_songs(), false, None)]),
            View::Downloads if m.get_downloads_picked() < 0 || m.get_downloads_picked() == 2 => Self::stacked(vec![songs(1, m.get_songs(), false, None)]),
            View::Page => Self::stacked(vec![songs(0, m.get_page_songs(), true, Some(Whole::Page))]),
            View::Search if m.get_search_picked() == 0 => found(vec![songs(2, m.get_search_songs(), false, None)]),
            // A shelf per section, each moved along as Home's.
            View::All => {
                let shelves = m.get_library_shelves();
                let shelves = shelves.iter().enumerate().map(|(i, row)| {
                    let songs = row.shape == crate::ShelfShape::Songs;
                    let rows = match row.shape {
                        crate::ShelfShape::Songs => 3,
                        crate::ShelfShape::Tiles => 2,
                        crate::ShelfShape::Cards | crate::ShelfShape::Timeline => 1,
                    };
                    region(Shelf(rows), Rows::LibraryShelf { shelf: i as i32, cards: row.cards, songs })
                });
                Self::stacked(shelves.collect())
            }
            View::Shelf => Self::stacked(vec![grid(m.get_shelf_cards())]),
            View::Albums if !m.get_albums_in_rows() => Self::stacked(vec![grid(m.get_albums())]),
            // The artists beside the one chosen's releases, a grid of each kind.
            View::Artists => {
                let artists = m.get_artists();
                let chosen = m.get_artist_chosen();
                let shown = artists.iter().position(|a| a.id == chosen).unwrap_or(0);
                let shelves = if chosen.is_empty() { ModelRc::default() } else { m.get_artist_shelves() };
                let releases = shelves.iter().map(|shelf| grid(shelf.cards));
                Some(Keyed { regions: std::iter::once(region(List, Rows::Artists(artists))).chain(releases).collect(), layout: Layout::Beside { shown } })
            }
            View::Home if m.get_waiting_home() => None,
            View::Home => {
                let picks = if m.get_picks_loaded() && m.get_home_filter() == 0 { m.get_picks() } else { ModelRc::default() };
                let shelves = m.get_shelves();
                let shelves = shelves.iter().enumerate().map(|(i, row)| {
                    let rows = match row.shape {
                        crate::ShelfShape::Tiles => 2,
                        crate::ShelfShape::Songs => 3,
                        crate::ShelfShape::Cards | crate::ShelfShape::Timeline => 1,
                    };
                    let cards = if row.loaded { row.cards } else { ModelRc::default() };
                    region(Shelf(rows), Rows::HomeShelf { shelf: i as i32, cards, songs: row.shape == crate::ShelfShape::Songs })
                });
                Self::stacked(std::iter::once(region(Shelf(1), Rows::Picks(picks))).chain(shelves).collect())
            }
            View::Search if m.get_search_picked() < 0 => found(vec![
                region(Shelf(1), Rows::Top(m.get_search_has_top())),
                songs(2, m.get_search_songs(), false, None),
                shelf(m.get_search_albums()),
                shelf(m.get_search_artists()),
                shelf(m.get_search_playlists()),
            ]),
            View::Search if m.get_search_picked() == 1 => found(vec![grid(m.get_search_albums())]),
            View::Search if m.get_search_picked() == 2 => found(vec![grid(m.get_search_artists())]),
            View::Search if m.get_search_picked() == 3 => found(vec![grid(m.get_search_playlists())]),
            View::Playlists if m.get_shared_playlists().row_count() == 0 => Self::stacked(vec![grid(m.get_playlists())]),
            View::Genres => Self::stacked(vec![region(List, Rows::Cards(m.get_genres()))]),
            View::Radio => Self::stacked(vec![region(List, Rows::Cards(m.get_stations()))]),
            View::Decades => Self::stacked(vec![region(List, Rows::Decades(m.get_decade_list()))]),
            View::Folders => {
                let tree = m.get_folder_tree();
                let folds = tree.iter().map(|n| Fold { depth: n.depth, opens: n.has_children, open: n.expanded }).collect();
                let shown_row = tree.iter().position(|n| n.selected).unwrap_or(0);
                let shown = !m.get_folder_chosen().is_empty();
                let here = m.get_folder_crumbs().iter().last().map(|c| Whole::Folder(Card { kind: 7, id: c.id, source: c.source, title: c.name, ..Default::default() }));
                let (children, folder_songs) = if shown { (m.get_folder_children(), m.get_folder_songs()) } else { Default::default() };
                Some(Keyed { regions: vec![region(Tree(folds), Rows::Tree(tree)), region(List, Rows::Subfolders(children)), songs(6, folder_songs, true, here)], layout: Layout::Beside { shown: shown_row } })
            }
            // Lists the keys do not move in yet: albums in rows and shared playlists (cards in shelves of their
            // own), the downloads' albums and artists, the import's review, and pages of settings and forms.
            View::Albums | View::Playlists | View::Downloads | View::Search | View::Import | View::Stats | View::HomeRows => None,
            View::Settings | View::Equalizer | View::Support | View::Licences | View::Login => None,
        }
    }

    fn areas(&self) -> Vec<Area> {
        self.regions.iter().map(|r| Area::new(r.rows.len(), r.shape.clone())).collect()
    }
}

/// A key of the page's lists (keys.rs's `Group::List`): moves what is chosen ([`step`]), or acts on it
/// ([`act`]). False where it has nothing to do, so the key does what it does elsewhere: an arrow seeks,
/// Escape goes back.
pub(crate) fn list_key(m: &AppWindow, action: Action) -> bool {
    use Action::*;
    let pick = m.global::<crate::KeyPick>();
    let keyed = Keyed::of(m);
    let areas = keyed.as_ref().map(Keyed::areas).unwrap_or_default();
    let from = usize::try_from(pick.get_section()).ok().filter(|&r| r < areas.len()).unwrap_or(0);
    // A list that changed under it (a filter, a new order) may have fewer rows than the one chosen.
    let at = usize::try_from(pick.get_at()).ok().filter(|&at| areas.get(from).is_some_and(|a| at < a.len));
    match (action, keyed, at) {
        (Star | Menu, _, None) => playing_song_key(m, action),
        // Play and Shuffle with nothing chosen: the page's own buttons.
        (PlayAll | ShuffleAll, _, None) if m.get_view() == View::Page => {
            m.invoke_play_page(action == ShuffleAll);
            true
        }
        (Unpick, _, Some(_)) => {
            unchoose(m);
            true
        }
        (Open | Enqueue | PlayNext | PlayAll | ShuffleAll | Star | Menu, Some(keyed), Some(at)) => keyed.regions[from].rows.item(at).is_some_and(|item| act(m, item, action)),
        (Open | Enqueue | PlayNext | PlayAll | ShuffleAll | Star | Menu | Unpick, _, _) | (_, None, _) => false,
        (_, Some(keyed), _) => {
            let chrome = m.global::<crate::Chrome>();
            let seen = chrome.get_window_height() - chrome.get_top_room() - chrome.get_bottom_room();
            let page = |shape: &Shape| page_rows(shape, seen, chrome.get_window_width());
            match step(&areas, keyed.layout, from, at, page, action) {
                Some(Move::To(to)) => choose(m, to),
                Some(Move::Fold(at)) => {
                    let Some(node) = (match &keyed.regions[from].rows {
                        Rows::Tree(nodes) => nodes.row_data(at),
                        _ => None,
                    }) else {
                        return false;
                    };
                    m.invoke_toggle_folder(node.id, node.source);
                }
                Some(Move::Stay) => {}
                None => return false,
            }
            true
        }
    }
}

/// Chooses row `at` of region `region`.
pub(crate) fn choose(m: &AppWindow, Place { region, at }: Place) {
    let pick = m.global::<crate::KeyPick>();
    pick.set_section(region as i32);
    pick.set_at(at as i32);
}

/// Lets go of what is chosen; the next key starts again from the page's first list.
pub(crate) fn unchoose(m: &AppWindow) {
    let pick = m.global::<crate::KeyPick>();
    pick.set_section(0);
    pick.set_at(-1);
}

/// Nothing chosen yet in region `region`: the next arrow chooses its first row (Enter on the folders' tree or
/// on an artist leads the keys to what it shows beside, which arrives after).
fn lead_to(m: &AppWindow, region: usize) {
    let pick = m.global::<crate::KeyPick>();
    pick.set_section(region as i32);
    pick.set_at(-1);
}

/// What Enter, x, X, a, A, f or m does to `item`: what a click on it does (a song plays from it), or what its
/// menu's line does. False where it has no such thing (an album has no favorite here, a decade no menu).
fn act(m: &AppWindow, item: Item, action: Action) -> bool {
    use Action::*;
    match (item, action) {
        (Item::Decade(_), Menu) => return false,
        (_, Menu) => ask_menu(m),
        (Item::Song { whole, .. }, ShuffleAll) => match whole {
            Some(Whole::Page) => m.invoke_play_page(true),
            Some(Whole::Folder(folder)) => return card_key(m, &folder, action),
            None => return false,
        },
        (Item::Song { at, .. }, _) => {
            let Some(how) = song_how(action) else { return false };
            match at {
                SongAt::Listed { list, index, id } => m.invoke_song(list, index, id, how),
                SongAt::Home { shelf, at } => m.invoke_home_song(shelf, at, how),
                SongAt::Library { shelf, at } => m.invoke_library_song(shelf, at, how),
            }
        }
        (Item::Card(card), Open) => open_card(m, card),
        (Item::Artist(card), Open) if m.get_artist_chosen() == card.id => m.invoke_open_artist(card),
        (Item::Artist(card), Open) => {
            m.invoke_choose_artist(card.id, card.source);
            lead_to(m, 1);
        }
        (Item::Folder(folder), Open) => {
            m.invoke_choose_folder(folder.id, folder.source);
            lead_to(m, 1);
        }
        (Item::Card(card) | Item::Artist(card) | Item::Folder(card), _) => return card_key(m, &card, action),
        (Item::Decade(start), Open) => m.invoke_open_decade(start),
        (Item::Top, Open) => m.invoke_search_top_open(),
        (Item::Top, PlayAll) => m.invoke_search_top_play(),
        (Item::Decade(_) | Item::Top, _) => return false,
    }
    true
}

/// A card opens as what it is: an album, an artist, a playlist, a song of a source's shelf (it plays), a mix,
/// a genre or a folder.
fn open_card(m: &AppWindow, card: Card) {
    match card.kind {
        1 => m.invoke_open_artist(card),
        2 => m.invoke_open_playlist(card),
        3 => m.invoke_shelf_song(m.get_shown_shelf(), card.id),
        9 => m.invoke_play_station(card),
        4 => m.invoke_open_mix(card.id),
        6 => m.invoke_open_genre(card.id),
        7 => {
            m.invoke_open_subfolder(card.id, card.source);
            // Its rows arrive after; the next arrow chooses the first.
            m.global::<crate::KeyPick>().set_at(-1);
        }
        _ => m.invoke_open_album(card),
    }
}

/// What `action` does to a song, as a line of its menu (`SongGo::kind`, `menu_lines`); -1 plays from it.
fn song_how(action: Action) -> Option<i32> {
    match action {
        Action::Open | Action::PlayAll => Some(-1),
        Action::PlayNext => Some(5),
        Action::Enqueue => Some(6),
        Action::Star => Some(0),
        _ => None,
    }
}

/// x, X, a or A on a card (an album, an artist, a playlist, a mix, a genre, a folder): it plays, shuffled, or
/// goes in the queue, as its menu's lines do.
fn card_key(m: &AppWindow, card: &Card, action: Action) -> bool {
    let (kind, id, source, mixed) = (card.kind, card.id.clone(), card.source.clone(), card.mixed);
    match action {
        Action::PlayAll if kind == 9 => m.invoke_play_station(card.clone()),
        _ if kind == 9 => return false,
        Action::PlayAll | Action::ShuffleAll => m.invoke_play_card(kind, id, source, mixed, action == Action::ShuffleAll),
        Action::Enqueue | Action::PlayNext => m.invoke_queue_card(kind, id, source, mixed, action == Action::PlayNext),
        _ => return false,
    }
    true
}

/// The menu of what the keys chose opens, its first line lit for the keys to move on from.
fn ask_menu(m: &AppWindow) {
    m.global::<crate::MenuKeys>().set_start(0);
    let pick = m.global::<crate::KeyPick>();
    pick.set_menu_asked(pick.get_menu_asked().wrapping_add(1));
}

/// With nothing chosen, f favorites the song playing and m opens its menu, as the player's buttons do.
fn playing_song_key(m: &AppWindow, action: Action) -> bool {
    match action {
        Action::Star if m.get_has_song() => m.invoke_star(),
        Action::Menu if m.get_has_song() => {
            let (x, y) = over_pill(m, 60.0);
            m.global::<crate::MenuKeys>().set_start(0);
            m.invoke_song_menu_at(x, y);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    fn moved(areas: &[Area], beside: Option<usize>, from: usize, at: Option<usize>, action: Action) -> Option<Move> {
        step(areas, beside.map_or(Layout::Stacked, |shown| Layout::Beside { shown }), from, at, |_| 2, action)
    }

    fn to(region: usize, at: usize) -> Option<Move> {
        Some(Move::To(place(region, at)))
    }

    /// Up and down go along a column and on to the next region with anything in it, at the column they left;
    /// left and right go along a shelf, and in a list leave the arrows to seek.
    #[test]
    fn the_keys_step_through_regions() {
        // A top result, three songs down the page, a shelf of five, an empty one, five tiles two high.
        let areas = [Area::new(1, Shape::Shelf(1)), Area::new(3, Shape::List), Area::new(5, Shape::Shelf(1)), Area::new(0, Shape::Shelf(1)), Area::new(5, Shape::Shelf(2))];
        let step = |on: Option<(usize, usize)>, action| moved(&areas, None, on.map_or(0, |o| o.0), on.map(|o| o.1), action);
        assert_eq!(step(None, Down), to(0, 0), "the first key chooses the first");
        assert_eq!(step(None, Bottom), to(4, 4));
        assert_eq!(step(None, Left), None, "with nothing chosen the arrows seek");
        assert_eq!(step(Some((0, 0)), Down), to(1, 0));
        assert_eq!(step(Some((1, 0)), Down), to(1, 1), "down the songs");
        assert_eq!(step(Some((1, 2)), Down), to(2, 0));
        assert_eq!(step(Some((1, 1)), Left), None, "a list's arrows seek");
        assert_eq!(step(Some((2, 0)), Right), to(2, 1));
        assert_eq!(step(Some((2, 0)), Left), to(2, 0), "the shelf's first stays");
        assert_eq!(step(Some((2, 4)), Right), to(2, 4));
        assert_eq!(step(Some((2, 3)), Down), to(4, 4), "past the empty shelf, to the tiles' third column");
        assert_eq!(step(Some((4, 0)), Down), to(4, 1), "down a column of tiles");
        assert_eq!(step(Some((4, 1)), Right), to(4, 3));
        assert_eq!(step(Some((4, 3)), Right), to(4, 4), "to the last column, shorter");
        assert_eq!(step(Some((4, 1)), Down), to(4, 1), "the last region's foot stays");
        assert_eq!(step(Some((4, 4)), Up), to(2, 2), "up to the shelf's column");
        assert_eq!(step(Some((2, 0)), Up), to(1, 2), "up into the songs from their foot");
        assert_eq!(step(Some((4, 1)), Top), to(0, 0));
        assert_eq!(step(Some((2, 1)), PageDown), to(4, 2), "a shelf's page is the next shelf, at its column");
        assert_eq!(step(Some((1, 0)), PageDown), to(1, 2), "a list's, its rows");
    }

    /// A grid: up and down by its columns, down from the row before a shorter last one to its last card;
    /// left and right along it, and a page a few rows.
    #[test]
    fn the_keys_move_in_a_grid() {
        // Ten cards four across: rows of 4, 4 and 2.
        let areas = [Area::new(10, Shape::Grid(4))];
        let step = |at, action| moved(&areas, None, 0, at, action);
        assert_eq!(step(None, Down), to(0, 0));
        assert_eq!(step(Some(1), Down), to(0, 5));
        assert_eq!(step(Some(6), Down), to(0, 9), "to a shorter last row");
        assert_eq!(step(Some(9), Down), to(0, 9));
        assert_eq!(step(Some(2), Up), to(0, 2), "the top row stays");
        assert_eq!(step(Some(4), Left), to(0, 3), "on along the rows");
        assert_eq!(step(Some(9), Right), to(0, 9));
        assert_eq!(step(Some(1), PageDown), to(0, 9), "two rows down, no further than the last");
        assert_eq!(step(None, Bottom), to(0, 9));
    }

    /// The artists beside the releases of the one shown: down and up among those grids, ← back to the artist.
    #[test]
    fn the_keys_move_from_an_artist_to_its_albums() {
        // Forty artists, the seventh shown: five albums four across, then two singles.
        let areas = [Area::new(40, Shape::List), Area::new(5, Shape::Grid(4)), Area::new(2, Shape::Grid(4))];
        let step = |from, at, action| moved(&areas, Some(6), from, at, action);
        assert_eq!(step(1, None, Down), to(1, 0), "Enter on the artist led the keys to its albums");
        assert_eq!(step(1, None, Right), to(1, 0), "→ goes on into them too");
        assert_eq!(step(1, Some(1), Down), to(1, 4), "to the shorter last row");
        assert_eq!(step(1, Some(4), Down), to(2, 0), "on to the singles");
        assert_eq!(step(1, Some(0), Up), to(1, 0), "not up into the artists");
        assert_eq!(step(1, Some(2), Left), to(1, 1), "along the albums");
        assert_eq!(step(1, Some(4), Left), to(0, 6), "from the first column back to the artist shown");
        assert_eq!(step(0, Some(39), Down), to(0, 39), "the artists' last stays");
        assert_eq!(step(0, Some(3), Right), None, "beside the artists → seeks");
    }

    /// The folders' tree: → opens a folder and then steps into it, ← closes it and then steps out; the folder
    /// shown beside it lists its subfolders and then its songs, ← leading back to the tree.
    #[test]
    fn the_keys_move_in_a_tree_beside_its_folder() {
        let fold = |depth, opens, open| Fold { depth, opens, open };
        // A (open) holding A1 (closed, with subfolders, shown) and A2; then B. Beside: a subfolder, two songs.
        let tree = vec![fold(0, true, true), fold(1, true, false), fold(1, false, false), fold(0, false, false)];
        let areas = [Area::new(4, Shape::Tree(tree)), Area::new(1, Shape::List), Area::new(2, Shape::List)];
        let step = |from, at, action| moved(&areas, Some(1), from, at, action);
        assert_eq!(step(0, None, Down), to(0, 0));
        assert_eq!(step(0, Some(0), Right), to(0, 1), "into the open folder");
        assert_eq!(step(0, Some(1), Right), Some(Move::Fold(1)), "a closed one opens");
        assert_eq!(step(0, Some(2), Right), Some(Move::Stay), "nothing to open, and no seek");
        assert_eq!(step(0, Some(2), Left), to(0, 0), "out to the one holding it");
        assert_eq!(step(0, Some(0), Left), Some(Move::Fold(0)), "an open one closes");
        assert_eq!(step(0, Some(3), Left), Some(Move::Stay), "a top folder, closed");
        assert_eq!(step(0, Some(3), Down), to(0, 3), "the tree's last stays: the folder shown is beside it");
        assert_eq!(step(0, Some(0), PageDown), to(0, 2));
        assert_eq!(step(1, None, Down), to(1, 0), "Enter on the tree led the keys beside it");
        assert_eq!(step(1, Some(0), Down), to(2, 0), "from the subfolders to the songs");
        assert_eq!(step(2, Some(0), Up), to(1, 0));
        assert_eq!(step(1, Some(0), Up), to(1, 0), "not up into the tree");
        assert_eq!(step(2, Some(1), Bottom), to(2, 1));
        assert_eq!(step(2, Some(0), Top), to(1, 0));
        assert_eq!(step(2, Some(1), Left), to(0, 1), "back to the folder shown");
        assert_eq!(step(1, None, Left), to(0, 1));
        assert_eq!(step(2, Some(1), Right), None, "a seek, as beside songs");
        let empty = [Area::new(4, Shape::Tree(vec![Fold::default(); 4])), Area::new(0, Shape::List), Area::new(0, Shape::List)];
        assert_eq!(moved(&empty, Some(0), 1, None, Down), None, "the folder shown has nothing yet");
    }
}
