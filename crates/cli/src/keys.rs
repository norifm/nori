//! The key binding table, used by both dispatch and the help overlay (`?`).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{Panel, View};
use Step::{Back, Forward};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    Back,
    Forward,
}

impl Step {
    pub fn index(self, at: usize, last: usize) -> usize {
        match self {
            Back => at.saturating_sub(1),
            Forward => (at + 1).min(last),
        }
    }

    pub fn delta(self) -> i32 {
        match self {
            Back => -1,
            Forward => 1,
        }
    }
}

/// What a key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Quit,
    Help,
    TogglePlay,
    Next,
    Previous,
    SeekBy(i64),
    Volume(Step),
    Search,
    /// Step through the full player's panels.
    Pane(Step),
    Mouse,
    Images,
    /// Answers the AutoEQ note: apply the curve offered, or undo the one applied.
    Curve,
    /// Answers the sync note: the side a conflict or a removal set aside.
    UseOther,
    /// Opens the report of the crash nori was started again after.
    ReportCrash,
    /// Yes or no to who or what waits in the jam, asked over the page.
    JamAnswer(bool),
    Noise,
    Shuffle,
    Repeat,
    Go(View),
    /// The full player on that panel; the same again closes it.
    Panel(Panel),
    /// Full-window player.
    Full,
    Mix,
    /// Radio from the playing song.
    Radio,
    Back,
    Refresh,
    // Lists
    Select(Step),
    Top,
    Bottom,
    Page(Step),
    Open,
    Enqueue,
    PlayNext,
    Download,
    Star,
    PlayAll,
    ShuffleAll,
    /// The next order of the list.
    Sort,
    ReverseSort,
    /// The list's favorites only, or everything.
    Favorites,
    /// Metadata filters on the albums or songs list.
    Filter,
    /// The menu of what is selected, or of the song playing in the full player.
    Menu,
    DownloadsMenu,
    /// Starts a jam around the selected item.
    Jam,
    /// History's listening stats.
    Stats,
    /// Forgets what History lists.
    ClearHistory,
    /// In Playlists: imports a playlist file, or a Spotify playlist or album from its link.
    Import,
    /// Joins someone's jam with its invite link.
    Join,
    // Queue, downloads and equalizer band editing
    Remove,
    Undo,
    /// Takes the songs after the one playing out of the queue.
    Clear,
    /// The whole queue into a playlist picked next.
    Keep,
    /// The queue played before this one, back.
    RestoreQueue,
    /// That offer let go of.
    DismissQueue,
    /// The choice of the queue's setting at this place (the core's `queue_settings`): AutoMix, autofill.
    QueueSetting(usize),
    Move(Step),
    // Lyrics
    /// None restores the lyrics’ own timing.
    Nudge(Option<Step>),
    // Settings and equalizer values
    Adjust(Step),
    // A parametric band: its frequency down or up, narrower or wider, its next kind or side
    FreqDown,
    FreqUp,
    Narrower,
    Wider,
    BandKind,
    BandSide,
    // Previous or next settings group
    Group(Step),
    /// Adds or changes the selected lyrics service's key.
    Key,
}

/// Where a binding applies. Lookup goes from the focused part's scope to List to Global.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    List,
    Edit,
    Lyrics,
    Eq,
    Values,
}

impl Scope {
    /// Help overlay order.
    pub const ALL: [Scope; 6] = [Scope::Global, Scope::List, Scope::Edit, Scope::Lyrics, Scope::Eq, Scope::Values];

    pub fn title(self) -> &'static str {
        match self {
            Scope::Global => "Everywhere",
            Scope::List => "Lists and pages",
            Scope::Edit => "The queue (and downloads, paired devices)",
            Scope::Lyrics => "Lyrics",
            Scope::Eq => "Equalizer",
            Scope::Values => "Settings",
        }
    }
}

pub struct Binding {
    pub scope: Scope,
    pub keys: &'static [(KeyCode, KeyModifiers)],
    /// Help text for the keys; empty continues the row above.
    pub label: &'static str,
    pub action: Action,
    pub help: &'static str,
}

const N: KeyModifiers = KeyModifiers::NONE;
const S: KeyModifiers = KeyModifiers::SHIFT;
const C: KeyModifiers = KeyModifiers::CONTROL;

macro_rules! b {
    ($scope:ident, $label:expr, $action:expr, $help:expr, [$($k:expr),*]) => {
        Binding { scope: Scope::$scope, keys: &[$($k),*], label: $label, action: $action, help: $help }
    };
}

use KeyCode::*;

pub const BINDINGS: &[Binding] = &[
    b!(Global, "space", Action::TogglePlay, "Play or pause", [(Char(' '), N)]),
    b!(Global, "n / p", Action::Next, "Next song, previous (or the start of this one)", [(Char('n'), N)]),
    b!(Global, "", Action::Previous, "", [(Char('p'), N)]),
    b!(Global, "← → / , .", Action::SeekBy(-5_000), "Back or forward 5 seconds", [(Left, N), (Char(','), N)]),
    b!(Global, "", Action::SeekBy(5_000), "", [(Right, N), (Char('.'), N)]),
    b!(Global, "shift ← → / < >", Action::SeekBy(-30_000), "Back or forward 30 seconds", [(Left, S), (Char('<'), N), (Char('<'), S)]),
    b!(Global, "", Action::SeekBy(30_000), "", [(Right, S), (Char('>'), N), (Char('>'), S)]),
    b!(Global, "+ / -", Action::Volume(Forward), "Volume up or down", [(Char('+'), N), (Char('+'), S), (Char('='), N)]),
    b!(Global, "", Action::Volume(Back), "", [(Char('-'), N)]),
    b!(Global, "s", Action::Shuffle, "Shuffle the queue on or off", [(Char('s'), N)]),
    b!(Global, "r", Action::Repeat, "Repeat: off, all, one", [(Char('r'), N)]),
    b!(Global, "/", Action::Search, "Search; on the artists or a long playlist, filter it (/ again: search)", [(Char('/'), N)]),
    b!(Global, "H", Action::Go(View::History), "History", [(Char('H'), S), (Char('H'), N)]),
    b!(Global, "1 … 9", Action::Go(View::Home), "Home, Albums, Artists, Songs, Playlists, Favorites, Downloads, Equalizer, Settings", [(Char('1'), N)]),
    b!(Global, "", Action::Go(View::Albums), "", [(Char('2'), N)]),
    b!(Global, "", Action::Go(View::Artists), "", [(Char('3'), N)]),
    b!(Global, "", Action::Go(View::Songs), "", [(Char('4'), N)]),
    b!(Global, "", Action::Go(View::Playlists), "", [(Char('5'), N)]),
    b!(Global, "", Action::Go(View::Favorites), "", [(Char('6'), N)]),
    b!(Global, "", Action::Go(View::Downloads), "", [(Char('7'), N)]),
    b!(Global, "", Action::Go(View::Equalizer), "", [(Char('8'), N)]),
    b!(Global, "", Action::Go(View::Settings), "", [(Char('9'), N)]),
    b!(Global, "tab / shift tab", Action::Pane(Forward), "In the full player: the next panel, playing, queue, lyrics, devices", [(Tab, N)]),
    b!(Global, "", Action::Pane(Back), "", [(BackTab, S), (BackTab, N)]),
    b!(Global, "P / Q / L", Action::Panel(Panel::Playing), "The full player on the song alone, its queue or its lyrics (again: back)", [(Char('P'), S), (Char('P'), N)]),
    b!(Global, "", Action::Panel(Panel::Lyrics), "", [(Char('L'), S), (Char('L'), N)]),
    b!(Global, "", Action::Panel(Panel::Queue), "", [(Char('Q'), S), (Char('Q'), N)]),
    b!(Global, "C", Action::Panel(Panel::Devices), "Devices, audio output and Jams", [(Char('C'), S), (Char('C'), N)]),
    b!(Global, "b", Action::Noise, "The headphones playing: on to their next noise control mode", [(Char('b'), N)]),
    b!(Global, "o", Action::Join, "Join a Jam: paste the invite link (pasting it anywhere does too)", [(Char('o'), N)]),
    b!(Global, "W", Action::Mix, "See mix", [(Char('W'), S), (Char('W'), N)]),
    b!(Global, "F / N", Action::Full, "The player over the whole window", [(Char('F'), S), (Char('F'), N), (Char('N'), S), (Char('N'), N)]),
    b!(Global, "esc / h / ⌫", Action::Back, "Back: out of the full player, out of a page", [(Esc, N), (Char('h'), N), (Backspace, N)]),
    b!(Global, "t", Action::Radio, "Instant mix from the playing song, where the server has it", [(Char('t'), N)]),
    b!(Global, "R", Action::Refresh, "Ask the server again", [(Char('R'), S), (Char('R'), N)]),
    b!(Global, "O", Action::UseOther, "Sync just kept one device’s change: take the other, or restore the profile removed", [(Char('O'), S), (Char('O'), N)]),
    b!(Global, "E", Action::Curve, "AutoEQ for the headphones just connected: apply it, or undo it", [(Char('E'), S), (Char('E'), N)]),
    b!(Global, "Y / Z", Action::JamAnswer(true), "Jam request: accept, decline", [(Char('Y'), S), (Char('Y'), N)]),
    b!(Global, "", Action::JamAnswer(false), "", [(Char('Z'), S), (Char('Z'), N)]),
    b!(Global, "B", Action::ReportCrash, "Report the crash nori just started again after, on GitHub", [(Char('B'), S), (Char('B'), N)]),
    b!(Global, "m", Action::Menu, "The menu of what is selected, or of the song playing in the player", [(Char('m'), N)]),
    b!(Global, "M", Action::Mouse, "Mouse on or off (off: the terminal selects text)", [(Char('M'), S), (Char('M'), N)]),
    b!(Global, "I", Action::Images, "Covers on or off", [(Char('I'), S), (Char('I'), N)]),
    b!(Global, "?", Action::Help, "This help", [(Char('?'), N), (Char('?'), S), (F(1), N)]),
    b!(Global, "q / ctrl c", Action::Quit, "Quit", [(Char('q'), N), (Char('c'), C)]),
    b!(List, "↑ ↓ / k j", Action::Select(Back), "Move", [(Up, N), (Char('k'), N)]),
    b!(List, "", Action::Select(Forward), "", [(Down, N), (Char('j'), N)]),
    b!(List, "g / G", Action::Top, "First or last", [(Home, N), (Char('g'), N)]),
    b!(List, "", Action::Bottom, "", [(End, N), (Char('G'), S), (Char('G'), N)]),
    b!(List, "pgup pgdn / ctrl u d", Action::Page(Back), "A page up or down", [(PageUp, N), (Char('u'), C)]),
    b!(List, "", Action::Page(Forward), "", [(PageDown, N), (Char('d'), C)]),
    b!(List, "enter / l", Action::Open, "Open, or play from here", [(Enter, N), (Char('l'), N)]),
    b!(List, "a / A", Action::Enqueue, "Add to the queue, or play next", [(Char('a'), N)]),
    b!(List, "", Action::PlayNext, "", [(Char('A'), S), (Char('A'), N)]),
    b!(List, "x / X", Action::PlayAll, "Play the whole page, or shuffle it; on an import, create its playlist", [(Char('x'), N)]),
    b!(List, "", Action::ShuffleAll, "", [(Char('X'), S), (Char('X'), N)]),
    b!(List, "F2", Action::DownloadsMenu, "Downloads and storage", [(F(2), N)]),
    b!(List, "D", Action::Download, "Download", [(Char('D'), S), (Char('D'), N)]),
    b!(List, "f", Action::Star, "Favorite or not", [(Char('f'), N)]),
    b!(List, "i", Action::Jam, "Start a Jam with it: it plays, and friends with the link ask for songs", [(Char('i'), N)]),
    b!(List, "S", Action::Sort, "Sort", [(Char('S'), S), (Char('S'), N)]),
    b!(List, "V  ↑↓", Action::ReverseSort, "Sort", [(Char('V'), S), (Char('V'), N)]),
    b!(List, "*", Action::Favorites, "The albums or songs: only the favorites, or all; the stats: this device or all devices", [(Char('*'), S), (Char('*'), N)]),
    b!(List, "T", Action::Filter, "Filter albums or songs: favorites, genre, year, grouping, mood or type", [(Char('T'), S), (Char('T'), N)]),
    b!(List, "#", Action::Stats, "In History: the listening stats", [(Char('#'), N), (Char('#'), S)]),
    b!(List, "c c", Action::ClearHistory, "In History: clear it (pressed twice)", [(Char('c'), N)]),
    b!(List, "O", Action::Import, "In Playlists: import a playlist file, or a Spotify playlist or album from its link", [(Char('O'), S), (Char('O'), N)]),
    b!(List, "[ ]", Action::Group(Back), "The library's section, the settings' group, the search's kind, the stats' period, or a genre's or a decade's albums, artists or songs, before or after", [(Char('['), N)]),
    b!(List, "", Action::Group(Forward), "", [(Char(']'), N)]),
    b!(Edit, "d / delete", Action::Remove, "Take it out (of the queue, or off this computer); stop a download; forget a paired device; refuse a Jam request (enter accepts)", [(Char('d'), N), (Delete, N)]),
    b!(Edit, "u", Action::Undo, "Put back what was just taken out of the queue", [(Char('u'), N)]),
    b!(Edit, "c", Action::Clear, "Clear the queue: the songs after the one playing go; in Downloads, stop them all", [(Char('c'), N)]),
    b!(Edit, "w", Action::Keep, "Add the whole queue to a playlist, or make a new one of it", [(Char('w'), N)]),
    b!(Edit, "z", Action::RestoreQueue, "Restore the previous queue", [(Char('z'), N)]),
    b!(Edit, "v", Action::DismissQueue, "Dismiss the previous queue", [(Char('v'), N)]),
    b!(Edit, "e / y", Action::QueueSetting(0), "AutoMix, or what plays when the queue ends", [(Char('e'), N)]),
    b!(Edit, "", Action::QueueSetting(1), "", [(Char('y'), N)]),
    b!(Edit, "K / J", Action::Move(Back), "Move it up or down", [(Char('K'), S), (Char('K'), N)]),
    b!(Edit, "", Action::Move(Forward), "", [(Char('J'), S), (Char('J'), N)]),
    b!(Lyrics, "[ ]", Action::Nudge(Some(Back)), "Words later or sooner, for lyrics timed wrong", [(Char('['), N)]),
    b!(Lyrics, "", Action::Nudge(Some(Forward)), "", [(Char(']'), N)]),
    b!(Lyrics, "0", Action::Nudge(None), "Back to their own timing", [(Char('0'), N)]),
    b!(Lyrics, "enter", Action::Open, "Play from that line", [(Enter, N)]),
    b!(Eq, "← → / h l", Action::Select(Back), "Choose a control or a band (seek with , and . here)", [(Left, N), (Char('h'), N)]),
    b!(Eq, "", Action::Select(Forward), "", [(Right, N), (Char('l'), N)]),
    b!(Eq, "↑ ↓ / k j", Action::Adjust(Forward), "Change it: a band by ½ dB, a switch on or off, the next choice", [(Up, N), (Char('k'), N)]),
    b!(Eq, "", Action::Adjust(Back), "", [(Down, N), (Char('j'), N)]),
    b!(Eq, "enter", Action::Open, "Switch, add a band, reset, open presets or profiles, save as", [(Enter, N)]),
    b!(Eq, "d / delete", Action::Remove, "Remove the band (parametric)", [(Char('d'), N), (Delete, N)]),
    b!(Eq, "[ ]", Action::FreqDown, "Move the band lower or higher (parametric)", [(Char('['), N)]),
    b!(Eq, "", Action::FreqUp, "", [(Char(']'), N)]),
    b!(Eq, "{ }", Action::Wider, "Make the band wider or narrower (parametric)", [(Char('{'), N), (Char('{'), S)]),
    b!(Eq, "", Action::Narrower, "", [(Char('}'), N), (Char('}'), S)]),
    b!(Eq, "t", Action::BandKind, "The band's next kind: peak, shelf, pass… (parametric)", [(Char('t'), N)]),
    b!(Eq, "c", Action::BandSide, "The band on both sides, the left or the right (parametric)", [(Char('c'), N)]),
    b!(Values, "e", Action::Key, "Add or change a lyrics service's key, or rename a profile or a repo", [(Char('e'), N)]),
    b!(Values, "K / J", Action::Move(Back), "Move a profile or a plugin up or down the order", [(Char('K'), S), (Char('K'), N)]),
    b!(Values, "", Action::Move(Forward), "", [(Char('J'), S), (Char('J'), N)]),
    b!(Values, "d / delete", Action::Remove, "Remove a plugin, a repo, a profile or a group", [(Char('d'), N), (Delete, N)]),
    b!(Values, "i", Action::Jam, "A profile's or a group's icon", [(Char('i'), N)]),
    b!(Values, "a", Action::Enqueue, "The group a profile goes into", [(Char('a'), N)]),
    b!(Values, "m", Action::Menu, "A plugin's menu: move it, remove it; a profile's scrobbling accounts", [(Char('m'), N)]),
    b!(Values, "/", Action::Search, "In the plugin browser, search the plugins", [(Char('/'), N)]),
    b!(Values, "← → / h l", Action::Adjust(Back), "Change the value (seek with , and . here)", [(Left, N), (Char('h'), N)]),
    b!(Values, "", Action::Adjust(Forward), "", [(Right, N), (Char('l'), N)]),
    b!(Values, "enter", Action::Open, "Switch, choose or open", [(Enter, N)]),
];

/// The action `key` has in the first of `scopes` that binds it.
pub fn action(key: &KeyEvent, scopes: &[Scope]) -> Option<Action> {
    // Terminals differ on reporting shift with shifted characters, so both forms are bound.
    let mods = key.modifiers & (KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
    for scope in scopes {
        for b in BINDINGS.iter().filter(|b| b.scope == *scope) {
            if b.keys.iter().any(|(code, m)| *code == key.code && *m == mods) {
                return Some(b.action);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn key_scopes() {
        let right = key(Right, N);
        assert_eq!(action(&right, &[Scope::Global]), Some(Action::SeekBy(5_000)));
        assert_eq!(action(&right, &[Scope::Values, Scope::List, Scope::Global]), Some(Action::Adjust(Forward)));
        assert_eq!(action(&key(Char('h'), N), &[Scope::List, Scope::Global]), Some(Action::Back));
        assert_eq!(action(&key(Char('d'), N), &[Scope::Edit, Scope::List, Scope::Global]), Some(Action::Remove));
        assert_eq!(action(&key(Char('G'), S), &[Scope::List, Scope::Global]), Some(Action::Bottom));

        // Each scope starts labelled.
        // An unlabelled binding continues the row above, so the first of each scope needs a label.
        for scope in Scope::ALL {
            let first = BINDINGS.iter().find(|b| b.scope == scope).expect("scope has bindings");
            assert!(!first.label.is_empty(), "{scope:?}");
        }

        // No duplicate keys per scope.
        for (i, a) in BINDINGS.iter().enumerate() {
            for b in &BINDINGS[i + 1..] {
                if a.scope == b.scope {
                    for k in a.keys {
                        assert!(!b.keys.contains(k), "{k:?} twice in {:?}", a.scope);
                    }
                }
            }
        }
    }

}
