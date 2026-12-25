//! The window's keyboard shortcuts: one table read by the keys, the macOS menu bar and the shortcuts sheet,
//! so the three cannot drift apart. The terminal's table (`crates/cli/src/keys.rs`) has the same actions
//! where they fit; a desktop app adds the chords its platform expects.

use slint::platform::Key;
use slint::SharedString;

use crate::i18n_gen::tr;

const MAC: bool = cfg!(target_os = "macos");

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    TogglePlay,
    Next,
    Previous,
    SeekBack,
    SeekForward,
    SeekBackLong,
    SeekForwardLong,
    VolumeUp,
    VolumeDown,
    Shuffle,
    Repeat,
    Search,
    /// Index into [`GO`].
    Go(u8),
    /// The page's chip before or after the one chosen (Search's kinds, the downloads' kinds, the stats' periods,
    /// Settings' categories), else the one of [`STEPS`] before or after the one shown, as the terminal's `[` and
    /// `]` step.
    SectionBack,
    SectionOn,
    Settings,
    /// A step out of what is shown, as the mouse's back button.
    Back,
    Forward,
    /// The side panel on Playing Next, the lyrics or the other devices; the same again closes it.
    Queue,
    Lyrics,
    Devices,
    /// Now Playing over the window, or back from it.
    NowPlaying,
    /// The shortcuts sheet, or closed again.
    Shortcuts,
    Quit,
    // The page's list (app.rs's `Keyed`): the row or card chosen with the keys, and what is done to it.
    Up,
    Down,
    /// In a grid, once a card is chosen; otherwise the arrows seek.
    Left,
    Right,
    PageUp,
    PageDown,
    Top,
    Bottom,
    /// Plays the song from there, or opens the card.
    Open,
    /// The menu of what is chosen, or of the song playing.
    Menu,
    Enqueue,
    PlayNext,
    /// What is chosen plays (a song from there), or shuffled; with nothing chosen, the page's songs.
    PlayAll,
    ShuffleAll,
    /// Favorites what is chosen, or the song playing.
    Star,
    /// Lets go of what is chosen; with nothing chosen, Escape goes back.
    Unpick,
}

/// The sections [`Action::Go`] reaches: Home, the Library's sections in the order its chips stand, then
/// Favorites, as the top pill has them. Each keeps its number whether or not a profile offers the others.
pub const GO: [crate::View; 10] = {
    use crate::View::*;
    [Home, All, Albums, Artists, Songs, Playlists, Genres, Decades, Folders, Favorites]
};

/// The sections `[` and `]` step through: [`GO`]'s and Radio, which has no digit left for it.
pub const STEPS: [crate::View; 11] = {
    use crate::View::*;
    [Home, All, Albums, Artists, Songs, Playlists, Genres, Decades, Folders, Radio, Favorites]
};

/// The modifiers a shortcut is pressed with. `primary` is Ctrl, or ⌘ on macOS (Slint's `control` there).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Press {
    /// The text a key types: shift is part of it (`?`, `F`) unless the chord also holds Ctrl, ⌘ or Alt.
    Char(&'static str),
    Named(Key),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chord {
    pub key: Press,
    pub mods: Mods,
}

const NONE: Mods = Mods { primary: false, shift: false, alt: false };
const PRIMARY: Mods = Mods { primary: true, shift: false, alt: false };
const PRIMARY_SHIFT: Mods = Mods { primary: true, shift: true, alt: false };
const SHIFT: Mods = Mods { primary: false, shift: true, alt: false };
const ALT: Mods = Mods { primary: false, shift: false, alt: true };

const fn bare(c: &'static str) -> Chord {
    Chord { key: Press::Char(c), mods: NONE }
}
const fn primary(c: &'static str) -> Chord {
    Chord { key: Press::Char(c), mods: PRIMARY }
}
const fn named(k: Key, mods: Mods) -> Chord {
    Chord { key: Press::Named(k), mods }
}

impl Chord {
    /// Whether `text` pressed with `mods` is this chord.
    pub fn matches(&self, text: &str, mods: Mods) -> bool {
        match self.key {
            Press::Named(k) => mods == self.mods && text == SharedString::from(k).as_str(),
            // With a modifier held, shift is told apart and a letter may come in either case.
            Press::Char(c) if self.mods.primary || self.mods.alt => mods == self.mods && text.eq_ignore_ascii_case(c),
            // Typed alone, shift is part of the character.
            Press::Char(c) => !mods.primary && !mods.alt && text == c,
        }
    }

    /// Whether it also works while a text field has the keys: a chord that edits no text there. Arrows with a
    /// modifier move the caret by words or lines, so they stay with the field.
    pub fn works_in_fields(&self) -> bool {
        match self.key {
            Press::Named(k) => matches!(k, Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12),
            Press::Char(_) => self.mods.primary,
        }
    }

    /// How the shortcuts sheet writes it: ⌘⇧F on macOS, Ctrl+Shift+F elsewhere.
    pub fn label(&self) -> String {
        let key = match self.key {
            Press::Char(" ") => "Space".to_string(),
            Press::Char(c) if self.mods.primary || self.mods.alt => c.to_uppercase(),
            Press::Char(c) => c.to_string(),
            Press::Named(k) => key_name(k).to_string(),
        };
        let Mods { primary, shift, alt } = self.mods;
        if MAC {
            let mut s = String::new();
            if alt { s.push('⌥'); }
            if shift { s.push('⇧'); }
            if primary { s.push('⌘'); }
            s + &key
        } else {
            let mut s = String::new();
            if primary { s.push_str("Ctrl+"); }
            if alt { s.push_str("Alt+"); }
            if shift { s.push_str("Shift+"); }
            s + &key
        }
    }

    /// The chord in muda's accelerator syntax, for a macOS menu item; `None` for a key muda has no name for.
    pub fn accelerator(&self) -> Option<String> {
        let key = match self.key {
            Press::Char(c) if c.len() == 1 && c.chars().all(|c| c.is_ascii_alphanumeric()) => c.to_uppercase(),
            Press::Char(",") => "Comma".into(),
            Press::Char("/") => "Slash".into(),
            Press::Char("[") => "BracketLeft".into(),
            Press::Char("]") => "BracketRight".into(),
            Press::Named(Key::LeftArrow) => "Left".into(),
            Press::Named(Key::RightArrow) => "Right".into(),
            Press::Named(Key::UpArrow) => "Up".into(),
            Press::Named(Key::DownArrow) => "Down".into(),
            _ => return None,
        };
        let mut s = String::new();
        if self.mods.primary { s.push_str("CmdOrCtrl+"); }
        if self.mods.alt { s.push_str("Alt+"); }
        if self.mods.shift { s.push_str("Shift+"); }
        Some(s + &key)
    }
}

fn key_name(k: Key) -> &'static str {
    match k {
        Key::LeftArrow => "←",
        Key::RightArrow => "→",
        Key::UpArrow => "↑",
        Key::DownArrow => "↓",
        Key::Escape => "Esc",
        Key::Backspace => if MAC { "⌫" } else { "Backspace" },
        Key::Return => if MAC { "↩" } else { "Enter" },
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PgUp",
        Key::PageDown => "PgDn",
        Key::Menu => "Menu",
        Key::F1 => "F1",
        Key::F10 => "F10",
        _ => "?",
    }
}

/// Where the shortcuts sheet lists a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Controls,
    View,
    List,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Controls, Group::View, Group::List];

    pub fn title(self) -> &'static str {
        match self {
            Group::Controls => tr("Controls"),
            Group::View => tr("View"),
            Group::List => tr("Lists and pages"),
        }
    }
}

pub struct Binding {
    pub group: Group,
    pub action: Action,
    pub chords: &'static [Chord],
    /// Whether the sheet starts a row with it; a binding that does not shares the row above.
    pub row: bool,
}

const fn b(group: Group, action: Action, row: bool, chords: &'static [Chord]) -> Binding {
    Binding { group, action, chords, row }
}

/// A binding's chords, made constant so the table can hold them.
macro_rules! keys {
    ($($c:expr),* $(,)?) => {{
        const CHORDS: &[Chord] = &[$($c),*];
        CHORDS
    }};
}

use Action::*;
use Group::*;

/// Every binding, in the sheet's order. On macOS ⌘ takes Ctrl's place, and page history uses ⌘[ and ⌘] as
/// Safari and Finder do. The keys typed alone are the terminal's where it has them (n, p, s, r, /, ?, [, ],
/// Q, L, F); the numbers follow the top pill and the Library's chips instead. They answer only while no text
/// field has the keys.
pub const BINDINGS: &[Binding] = &[
    b(Controls, TogglePlay, true, keys![bare(" ")]),
    b(Controls, Next, true, keys![named(Key::RightArrow, PRIMARY), bare("n")]),
    b(Controls, Previous, false, keys![named(Key::LeftArrow, PRIMARY), bare("p")]),
    b(Controls, SeekBack, true, keys![named(Key::LeftArrow, NONE)]),
    b(Controls, SeekForward, false, keys![named(Key::RightArrow, NONE)]),
    b(Controls, SeekBackLong, true, keys![named(Key::LeftArrow, SHIFT)]),
    b(Controls, SeekForwardLong, false, keys![named(Key::RightArrow, SHIFT)]),
    b(Controls, VolumeUp, true, keys![named(Key::UpArrow, PRIMARY), bare("+"), bare("=")]),
    b(Controls, VolumeDown, false, keys![named(Key::DownArrow, PRIMARY), bare("-")]),
    b(Controls, Shuffle, true, keys![bare("s")]),
    b(Controls, Repeat, true, keys![bare("r")]),
    b(View, Search, true, keys![primary("f"), bare("/")]),
    b(View, Go(0), true, keys![primary("1"), bare("1")]),
    b(View, Go(1), false, keys![primary("2"), bare("2")]),
    b(View, Go(2), false, keys![primary("3"), bare("3")]),
    b(View, Go(3), false, keys![primary("4"), bare("4")]),
    b(View, Go(4), false, keys![primary("5"), bare("5")]),
    b(View, Go(5), false, keys![primary("6"), bare("6")]),
    b(View, Go(6), false, keys![primary("7"), bare("7")]),
    b(View, Go(7), false, keys![primary("8"), bare("8")]),
    b(View, Go(8), false, keys![primary("9"), bare("9")]),
    b(View, Go(9), false, keys![primary("0"), bare("0")]),
    b(View, SectionBack, true, keys![bare("[")]),
    b(View, SectionOn, false, keys![bare("]")]),
    b(View, Settings, true, keys![primary(",")]),
    b(View, Back, true, if MAC { keys![primary("["), named(Key::Backspace, NONE), named(Key::Escape, NONE)] } else { keys![named(Key::LeftArrow, ALT), named(Key::Backspace, NONE), named(Key::Escape, NONE)] }),
    b(View, Forward, false, if MAC { keys![primary("]")] } else { keys![named(Key::RightArrow, ALT)] }),
    // The terminal has only the capitals (its q quits); here the lowercase keys are free too.
    b(View, Queue, true, keys![primary("u"), bare("q"), bare("Q")]),
    b(View, Lyrics, true, keys![primary("l"), bare("l"), bare("L")]),
    // The terminal's key for its devices panel is C too.
    b(View, Devices, true, keys![primary("d"), bare("c"), bare("C")]),
    b(View, NowPlaying, true, keys![Chord { key: Press::Char("f"), mods: PRIMARY_SHIFT }, bare("F")]),
    b(View, Shortcuts, true, keys![named(Key::F1, NONE), primary("/"), bare("?")]),
    b(View, Quit, true, keys![primary("q")]),
    b(List, Up, true, keys![named(Key::UpArrow, NONE), bare("k")]),
    b(List, Down, false, keys![named(Key::DownArrow, NONE), bare("j")]),
    b(List, Left, true, keys![named(Key::LeftArrow, NONE)]),
    b(List, Right, false, keys![named(Key::RightArrow, NONE)]),
    b(List, Top, true, keys![named(Key::Home, NONE), bare("g")]),
    b(List, Bottom, false, keys![named(Key::End, NONE), bare("G")]),
    b(List, PageUp, true, keys![named(Key::PageUp, NONE)]),
    b(List, PageDown, false, keys![named(Key::PageDown, NONE)]),
    b(List, Open, true, keys![named(Key::Return, NONE)]),
    b(List, Enqueue, true, keys![bare("a")]),
    b(List, PlayNext, false, keys![bare("A")]),
    // The terminal's keys for Play and Shuffle.
    b(List, PlayAll, true, keys![bare("x")]),
    b(List, ShuffleAll, false, keys![bare("X")]),
    b(List, Star, true, keys![bare("f")]),
    b(List, Menu, true, keys![named(Key::Menu, NONE), named(Key::F10, SHIFT), bare("m")]),
    b(List, Unpick, true, keys![named(Key::Escape, NONE)]),
];

/// The actions whose chord a macOS menu bar item has (menu.rs): there the menu answers them, not the window.
/// Settings and Quit are the app menu's own.
pub fn in_mac_menu(a: Action) -> bool {
    matches!(a, Next | Previous | VolumeUp | VolumeDown | Search | Go(_) | Settings | Back | Forward | Queue | Lyrics | Devices | NowPlaying | Shortcuts | Quit)
}

/// The actions `text` pressed with `mods` may have, to be tried in turn until one does something: a key of
/// the page's list (an arrow in a grid, Escape) comes before what it does elsewhere. From a text field
/// (`in_field`), only chords that edit no text answer. On macOS the menu bar answers its items' chords
/// itself, so they are left to it.
pub fn actions(text: &str, mods: Mods, in_field: bool) -> impl Iterator<Item = Action> + '_ {
    let list = BINDINGS.iter().filter(|b| b.group == List);
    let rest = BINDINGS.iter().filter(|b| b.group != List);
    list.chain(rest).filter_map(move |b| {
        let chord = b.chords.iter().find(|c| c.matches(text, mods))?;
        if in_field && !chord.works_in_fields() {
            return None;
        }
        if MAC && in_mac_menu(b.action) && accelerator(b.action).is_some_and(|a| chord.accelerator().as_deref() == Some(a.as_str())) {
            return None;
        }
        Some(b.action)
    })
}

/// The menu item's accelerator: the action's first chord with ⌘.
pub fn accelerator(a: Action) -> Option<String> {
    BINDINGS.iter().find(|b| b.action == a)?.chords.iter().find(|c| c.mods.primary)?.accelerator()
}

/// The words the sheet shows for the row `a` starts.
pub fn words(a: Action) -> &'static str {
    match a {
        TogglePlay => tr("Play or pause"),
        Next | Previous => tr("Next song, previous (or the start of this one)"),
        SeekBack | SeekForward => tr("Back or forward 5 seconds"),
        SeekBackLong | SeekForwardLong => tr("Back or forward 30 seconds"),
        VolumeUp | VolumeDown => tr("Volume up or down"),
        Shuffle => tr("Shuffle the queue on or off"),
        Repeat => tr("Repeat: off, all, one"),
        Search => tr("Find in this list, or search"),
        Go(_) => tr("Home, All, Albums, Artists, Songs, Playlists, Genres, Decades, Folders, Favorites"),
        SectionBack | SectionOn => tr("The page's kind, tab or period before or after, or the section"),
        Settings => tr("Settings"),
        Back | Forward => tr("Back or forward"),
        Queue => tr("Playing Next"),
        Lyrics => tr("Lyrics"),
        Devices => tr("Devices"),
        NowPlaying => tr("Now Playing"),
        Shortcuts => tr("Keyboard shortcuts"),
        Quit => tr("Quit"),
        Up | Down => tr("Move"),
        Left | Right => tr("Move in a grid once a card is chosen, or open and close a folder"),
        Top | Bottom => tr("First or last"),
        PageUp | PageDown => tr("A page up or down"),
        Open => tr("Open, or play from here"),
        Enqueue | PlayNext => tr("Add to the queue, or play next"),
        PlayAll | ShuffleAll => tr("Play what is chosen, or shuffle it; with nothing chosen, the page"),
        Star => tr("Favorite or not"),
        Menu => tr("The menu of what is selected, or of the song playing in the player"),
        Unpick => tr("Let go of what is chosen"),
    }
}

/// The sheet's rows, by group: each row's keys and words.
pub fn sheet() -> Vec<(&'static str, Vec<(String, &'static str)>)> {
    Group::ALL
        .iter()
        .map(|&g| {
            let mut rows: Vec<(Vec<&Binding>, &'static str)> = Vec::new();
            for b in BINDINGS.iter().filter(|b| b.group == g) {
                match rows.last_mut() {
                    Some((row, _)) if !b.row => row.push(b),
                    _ => rows.push((vec![b], words(b.action))),
                }
            }
            (g.title(), rows.into_iter().map(|(row, w)| (row_keys(&row), w)).collect())
        })
        .collect()
}

/// A row's keys: the actions' first chords side by side, as the terminal's help writes them, then their
/// second ones after a dot (a slash would read as the / key). A long run of chords (the sections) shows its
/// ends.
fn row_keys(row: &[&Binding]) -> String {
    let most = row.iter().map(|b| b.chords.len()).max().unwrap_or(0);
    (0..most)
        .map(|j| {
            let chords: Vec<String> = row.iter().filter_map(|b| b.chords.get(j)).map(Chord::label).collect();
            match chords.as_slice() {
                [first, .., last] if chords.len() > 3 => format!("{first} … {last}"),
                _ => chords.join(" "),
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(text: &str, mods: Mods, in_field: bool) -> Option<Action> {
        actions(text, mods, in_field).find(|a| !matches!(a, Up | Down | Left | Right | Top | Bottom | PageUp | PageDown | Open | Menu | Enqueue | PlayNext | PlayAll | ShuffleAll | Star | Unpick))
    }

    fn text(k: Key) -> SharedString {
        k.into()
    }

    #[test]
    fn chords_find_their_actions() {
        assert_eq!(action("f", PRIMARY, false), (!MAC).then_some(Search));
        assert_eq!(action("F", PRIMARY, false), (!MAC).then_some(Search), "caps lock on");
        assert_eq!(action("F", PRIMARY_SHIFT, false), (!MAC).then_some(NowPlaying));
        assert_eq!(action("3", PRIMARY, true), (!MAC).then_some(Go(2)), "from the search field too");
        assert_eq!(action("0", NONE, false), Some(Go(9)), "0 after 9");
        assert_eq!(action("]", NONE, false), Some(SectionOn));
        assert_eq!(action("[", NONE, true), None, "typed into a field");
        assert_eq!(action(&text(Key::LeftArrow), NONE, false), Some(SeekBack));
        assert_eq!(action(&text(Key::LeftArrow), SHIFT, false), Some(SeekBackLong));
        assert_eq!(action(&text(Key::RightArrow), PRIMARY, true), None, "a field's caret moves by words");
        assert_eq!(action(" ", NONE, false), Some(TogglePlay));
        assert_eq!(action(" ", SHIFT, false), Some(TogglePlay));
        assert_eq!(action("x", NONE, false), None);
        assert_eq!(action("n", NONE, false), Some(Next));
        assert_eq!(action("n", NONE, true), None, "typed into a field");
        assert_eq!(action("?", SHIFT, false), Some(Shortcuts));
        assert_eq!(action("F", SHIFT, false), Some(NowPlaying));
        assert_eq!(action("C", SHIFT, false), Some(Devices));
        assert_eq!(action("c", NONE, false), Some(Devices), "lowercase too");
        assert_eq!(action("q", NONE, true), None, "typed into a field");
        assert_eq!(action("d", PRIMARY, true), (!MAC).then_some(Devices));
        assert_eq!(action("f", NONE, false), None);
        assert_eq!(action("+", SHIFT, false), Some(VolumeUp));
        assert_eq!(action(&text(Key::Escape), NONE, false), Some(Back));
        assert_eq!(action(&text(Key::Backspace), NONE, true), None, "a field's backspace");
        assert_eq!(action("f", ALT, false), None);
        assert_eq!(action(&text(Key::F1), NONE, true), Some(Shortcuts), "F1 has no ⌘ for the menu to take");
    }

    #[test]
    fn the_table_leaves_text_editing_alone() {
        for b in BINDINGS {
            for c in b.chords {
                for edit in ["a", "c", "v", "x", "z", "y"] {
                    assert!(!c.matches(edit, PRIMARY) && !c.matches(edit, PRIMARY_SHIFT), "{:?} takes Ctrl+{edit}", b.action);
                }
            }
        }
        // No two bindings share a chord, but for a list's key (tried first) and what it does elsewhere.
        for (i, a) in BINDINGS.iter().enumerate() {
            for b in BINDINGS[i + 1..].iter().filter(|b| (a.group == List) == (b.group == List)) {
                for c in a.chords {
                    assert!(!b.chords.contains(c), "{c:?} for {:?} and {:?}", a.action, b.action);
                }
            }
        }
        let left: Vec<Action> = actions(&text(Key::LeftArrow), NONE, false).collect();
        assert_eq!(left, [Left, SeekBack], "a grid's card first");
        let escape: Vec<Action> = actions(&text(Key::Escape), NONE, false).collect();
        assert_eq!(escape, [Unpick, Back]);
    }

    #[test]
    fn every_menu_item_has_an_accelerator() {
        // Page history's chords are ⌘[ and ⌘] on macOS alone.
        for b in BINDINGS.iter().filter(|b| in_mac_menu(b.action) && (MAC || !matches!(b.action, Back | Forward))) {
            assert!(accelerator(b.action).is_some(), "{:?}", b.action);
        }
        assert_eq!(accelerator(Search).as_deref(), Some("CmdOrCtrl+F"));
        assert_eq!(accelerator(NowPlaying).as_deref(), Some("CmdOrCtrl+Shift+F"));
        assert_eq!(accelerator(Settings).as_deref(), Some("CmdOrCtrl+Comma"));
        assert_eq!(accelerator(Next).as_deref(), Some("CmdOrCtrl+Right"));
    }

    #[test]
    fn the_sheet_writes_each_row_once() {
        let sheet = sheet();
        assert_eq!(sheet.len(), Group::ALL.len());
        let view = &sheet[1].1;
        let go = view.iter().find(|(_, w)| w.starts_with("Home,")).expect("the sections' row");
        assert_eq!(go.0, if MAC { "⌘1 … ⌘0 · 1 … 0" } else { "Ctrl+1 … Ctrl+0 · 1 … 0" });
        let step = view.iter().find(|(_, w)| *w == "The page's kind, tab or period before or after, or the section").unwrap();
        assert_eq!(step.0, "[ ]");
        let seek = sheet[0].1.iter().find(|(_, w)| *w == "Back or forward 5 seconds").unwrap();
        assert_eq!(seek.0, "← →");
        let help = view.iter().find(|(_, w)| *w == "Keyboard shortcuts").unwrap();
        assert_eq!(help.0, if MAC { "F1 · ⌘/ · ?" } else { "F1 · Ctrl+/ · ?" });
    }
}
