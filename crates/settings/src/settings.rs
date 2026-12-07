//! The settings record, its stored format (one value per key, plus the band list, sound profile and
//! server profile formats), defaults, ranges and edits. No database access (see settings_store.rs).

use std::collections::HashMap;

use nori_model::{EqBand, EqKind, EqPreset, NamedPreset, TransitionPrefs};
pub use nori_model::CompressorPreset;
use serde_json::{Map, Value};

use crate::codec::{clamped, on, within, Choice, Custom, Flags, Picks, Preamp, Quality, Raw, Row, FLAG, FLOAT, K, PICK, PICK_NEAREST, TEXT};
use crate::lyrics_sources::{self, LyricsService};
use crate::proxy::{ProxyLogin, SavedProxy};
use crate::settings_store::{APPLY_AUDIO, APPLY_GAIN, CACHE_LIMIT, PLAYER, REPLAN, SOUND};

/// One stored value.
#[derive(Debug, Clone, PartialEq)]
pub enum PrefValue {
    Flag { v: bool },
    Number { v: i32 },
    Big { v: i64 },
    Decimal { v: f32 },
    Text { v: String },
}

/// One equalizer filter. Kind and channel are stored as ordinals, so their order must not change.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundBand {
    pub kind: EqKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
    pub channel: BandChannel,
}

impl From<&SoundBand> for nori_player::dsp::Band {
    fn from(b: &SoundBand) -> Self {
        Self { kind: b.kind, freq: b.freq as f64, gain_db: b.gain_db as f64, q: b.q as f64, channel: b.channel as i32 }
    }
}

/// Which channel a band applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum BandChannel {
    Both,
    Left,
    Right,
}

/// The kind with ordinal `code`, as a platform passes it.
pub fn eq_kind(code: i32) -> Option<EqKind> {
    EqKind::nth(code)
}

/// A band from kind and channel ordinals; out-of-range ordinals become the first variant.
pub fn band_from(kind: i32, freq: f32, gain_db: f32, q: f32, channel: i32) -> SoundBand {
    SoundBand { kind: EqKind::nth(kind).unwrap_or(EqKind::Peaking), freq, gain_db, q, channel: BandChannel::nth(channel).unwrap_or(BandChannel::Both) }
}

pub use nori_model::GainMode;

// Player enums as settings, stored by ordinal in declaration order.
impl Choice for GainMode {
    const ALL: &'static [Self] = &[GainMode::Off, GainMode::Track, GainMode::Album, GainMode::Auto];
    const NAMES: &'static [&'static str] = &["OFF", "TRACK", "ALBUM", "AUTO"];
}

impl Choice for CompressorPreset {
    const ALL: &'static [Self] = &CompressorPreset::ALL;
    const NAMES: &'static [&'static str] = &["LIGHT", "CAR", "NIGHT"];
}

/// The compressor: off, or one of its presets.
impl Choice for Option<CompressorPreset> {
    const ALL: &'static [Self] = &[None, Some(CompressorPreset::Light), Some(CompressorPreset::Car), Some(CompressorPreset::Night)];
    const NAMES: &'static [&'static str] = &["OFF", "LIGHT", "CAR", "NIGHT"];
}

/// Autofill: off, or what it adds.
impl Choice for Option<AutoFillKind> {
    const ALL: &'static [Self] = &[None, Some(AutoFillKind::Songs), Some(AutoFillKind::Albums)];
    const NAMES: &'static [&'static str] = &["OFF", "SONGS", "ALBUMS"];
}

/// The order of a playlist list: the playlist order (the core's own), or a column.
impl Choice for Option<PlaylistColumn> {
    const ALL: &'static [Self] = &[
        None,
        Some(PlaylistColumn::Title),
        Some(PlaylistColumn::Owner),
        Some(PlaylistColumn::Songs),
        Some(PlaylistColumn::Time),
        Some(PlaylistColumn::Public),
        Some(PlaylistColumn::Comment),
    ];
    const NAMES: &'static [&'static str] = &["PLAYLIST", "TITLE", "OWNER", "SONGS", "TIME", "PUBLIC", "COMMENT"];
}

impl Choice for EqKind {
    const ALL: &'static [Self] = &[
        EqKind::Peaking,
        EqKind::LowShelf,
        EqKind::HighShelf,
        EqKind::LowPass,
        EqKind::HighPass,
        EqKind::BandPass,
        EqKind::Notch,
        EqKind::AllPass,
        EqKind::LowShelfSlope,
        EqKind::HighShelfSlope,
    ];
    const NAMES: &'static [&'static str] =
        &["PEAKING", "LOW_SHELF", "HIGH_SHELF", "LOW_PASS", "HIGH_PASS", "BAND_PASS", "NOTCH", "ALL_PASS", "LOW_SHELF_SLOPE", "HIGH_SHELF_SLOPE"];
}

/// Which equalizer plays: parametric (free filters) or graphic (fixed ISO bands). Each keeps its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum EqMode {
    Parametric,
    Graphic,
}

/// What the sound does for headphones: crossfeed (bs2b's default) or the virtualizer at its "wide"
/// strength. Part of a sound profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HeadphoneSound {
    Off,
    Natural,
    Wide,
}

impl HeadphoneSound {
    /// The crossfeed level, dB; 0 is none.
    pub fn crossfeed_db(self) -> f32 {
        if self == HeadphoneSound::Natural { nori_player::dsp::CROSSFEED_NATURAL_DB as f32 } else { 0.0 }
    }

    /// The virtualizer's strength, 0 to 1.
    pub fn virtualizer(self) -> f32 {
        if self == HeadphoneSound::Wide { nori_player::spatial::WIDE as f32 } else { 0.0 }
    }
}

/// The loudness volume leveling aims for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Level {
    /// -23 LUFS, broadcast loudness.
    Quiet,
    /// -18 LUFS, ReplayGain's own.
    Normal,
    /// -14 LUFS, as streaming services play.
    Loud,
}

impl Level {
    pub fn lufs(self) -> f32 {
        match self {
            Level::Quiet => -23.0,
            Level::Normal => -18.0,
            Level::Loud => -14.0,
        }
    }

    /// The level nearest `lufs`; halfway, the louder one.
    fn nearest(lufs: f32) -> Level {
        [Level::Loud, Level::Normal, Level::Quiet].into_iter().min_by(|a, b| (a.lufs() - lufs).abs().total_cmp(&(b.lufs() - lufs).abs())).expect("levels")
    }
}

/// How much the interface moves. nori's choice holds whatever Android's animation setting says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Motion {
    Full,
    /// Short fades instead of slides and zooms; the seek bar steps whole pixels.
    Reduced,
    /// Nothing moves: the player redraws only when something changes, its seek bar fills in blocks of
    /// at least 30 s and counts whole minutes rather than ticking, and the lyrics do not step.
    Eink,
}

/// How the interface is lit. Midnight is a dark theme on true black and turns cover colors off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ThemeMode {
    /// Follows the system's scheme.
    System,
    Light,
    Dark,
    Midnight,
}

/// UI language (`System` follows the OS or browser locale and falls back to English).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Language {
    #[default]
    System,
    English,
    Spanish,
    Polish,
}

impl Language {
    /// Explicit BCP-47 language tag when overridden, or `None` for `System`.
    pub const fn tag(self) -> Option<&'static str> {
        match self {
            Language::System => None,
            Language::English => Some("en"),
            Language::Spanish => Some("es"),
            Language::Polish => Some("pl"),
        }
    }

    /// Resolves this setting against an OS or browser locale tag (`en-US`, `es_ES.UTF-8`, `pl`, ...).
    pub fn resolve(self, system_locale: &str) -> &'static str {
        if let Some(tag) = self.tag() {
            return tag;
        }
        let primary = system_locale
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or("");
        if primary.eq_ignore_ascii_case("es") {
            "es"
        } else if primary.eq_ignore_ascii_case("pl") {
            "pl"
        } else {
            "en"
        }
    }
}

/// Resolves `language` against the host's `system_locale` into one of the supported language tags.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn resolve_language(language: Language, system_locale: String) -> String {
    language.resolve(&system_locale).to_string()
}

/// CLDR cardinal plural category for integer counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluralCategory {
    One,
    Few,
    Many,
    Other,
}

/// CLDR cardinal plural category for `count` in language `lang` (primary tag such as `"en"`, `"es"`, `"pl"`).
pub fn plural_category(lang: &str, count: u64) -> PluralCategory {
    let primary = lang.split(['-', '_', '.', '@']).next().unwrap_or("en");
    if primary.eq_ignore_ascii_case("pl") {
        let mod10 = count % 10;
        let mod100 = count % 100;
        if count == 1 {
            PluralCategory::One
        } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
            PluralCategory::Few
        } else {
            PluralCategory::Many
        }
    } else if count == 1 {
        PluralCategory::One
    } else {
        PluralCategory::Other
    }
}

/// Best-effort OS locale tag from POSIX environment variables (`LC_ALL`, `LC_MESSAGES`, `LANG`).
pub fn system_locale_from_env() -> String {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("C") && !trimmed.eq_ignore_ascii_case("POSIX") {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

impl ThemeMode {
    /// Whether the interface is dark, `system_dark` being the system's scheme.
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            ThemeMode::System => system_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark | ThemeMode::Midnight => true,
        }
    }

    /// Whether album, artist, playlist and mix pages and the player take their colors from the cover.
    pub fn covers_tint_pages(self) -> bool {
        self != ThemeMode::Midnight
    }
}

/// Which season's theme the app wears ([`nori_look::theme::palette`]); `Follow` turns with the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ThemeSeason {
    Follow,
    Spring,
    Summer,
    Autumn,
    Winter,
}

/// The season a pick names, none for the calendar's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn season_of(pick: ThemeSeason) -> Option<nori_look::theme::Season> {
    use nori_look::theme::Season;
    match pick {
        ThemeSeason::Follow => None,
        ThemeSeason::Spring => Some(Season::Spring),
        ThemeSeason::Summer => Some(Season::Summer),
        ThemeSeason::Autumn => Some(Season::Autumn),
        ThemeSeason::Winter => Some(Season::Winter),
    }
}

/// The `season` value the "follow the seasons" switch sets: following, or, turned off, the season the
/// calendar is in on that date, so the colors stay as they are.
pub fn season_follow_value(follow: bool, month: u32, day: u32, southern: bool) -> &'static str {
    use crate::codec::Choice;
    use nori_look::theme::Season;
    let pick = match (follow, nori_look::theme::season_now(month, day, southern).season) {
        (true, _) => ThemeSeason::Follow,
        (false, Season::Spring) => ThemeSeason::Spring,
        (false, Season::Summer) => ThemeSeason::Summer,
        (false, Season::Autumn) => ThemeSeason::Autumn,
        (false, Season::Winter) => ThemeSeason::Winter,
    };
    ThemeSeason::NAMES[pick.ordinal() as usize]
}

/// The palette the `season` and `theme` settings wear on a date in the light or the `dark` appearance:
/// Midnight's dark one is on black. A cover's page is dyed between the light and the dark one.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn season_palette(season: ThemeSeason, theme: ThemeMode, dark: bool, month: u32, day: u32, southern: bool) -> nori_look::theme::Palette {
    nori_look::theme::palette(season_of(season), month, day, southern, dark, theme == ThemeMode::Midnight)
}

/// A condition that hides a system bar (status or gesture); the bar is hidden while any chosen one holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HideBarWhen {
    Sideways,
    Upright,
    /// Burn-in protection is at work.
    Protected,
}

/// Which side a car screen puts the controls and tabs on; the cover goes on the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ControlsSide {
    Driver,
    Left,
    Right,
}

/// A condition that keeps the screen on while the app is in front; it is kept on while any chosen one
/// holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AwakeWhen {
    Sideways,
    Upright,
    Charging,
}

/// How long burn-in protection waits for a touch before it dims the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DimIdle {
    Never,
    HalfMinute,
    Minute,
    FiveMinutes,
}

/// How far burn-in protection dims an untouched screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DimLevel {
    Light,
    Medium,
    Strong,
}

/// What a tap on a song in a list does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TapAction {
    PlayList,
    PlayOne,
    Queue,
    PlayNext,
}

/// What dragging a song row sideways does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SwipeAction {
    None,
    Queue,
    PlayNext,
    Favourite,
    Download,
}

/// AutoMix: off, short blends, or phrase-long DJ mixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AutoMixMode {
    Off,
    Smooth,
    Dj,
}

impl AutoMixMode {
    pub fn on(self) -> bool {
        self != AutoMixMode::Off
    }

    /// How it mixes; Smooth's limits while off, for a crossfade's beat matching.
    pub fn style(self) -> nori_player::types::MixStyle {
        match self {
            AutoMixMode::Off | AutoMixMode::Smooth => nori_player::types::MixStyle::Smooth,
            AutoMixMode::Dj => nori_player::types::MixStyle::Dj,
        }
    }
}

/// What autofill adds when the last song starts: songs, or one whole album.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AutoFillKind {
    Songs,
    Albums,
}

/// The highest output rate; above it songs are resampled down (`nori_player::policy::capped_rate`).
/// Part of a sound profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MaxRate {
    Auto,
    Khz48,
    Khz96,
    Khz192,
}

impl MaxRate {
    /// Hz; 0 for no cap.
    pub fn hz(self) -> u32 {
        match self {
            MaxRate::Auto => 0,
            MaxRate::Khz48 => 48_000,
            MaxRate::Khz96 => 96_000,
            MaxRate::Khz192 => 192_000,
        }
    }
}

/// What autofill picks songs by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AutoFillBasis {
    Similar,
    Artist,
    Genre,
    Era,
}

/// The page the app opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum StartPage {
    Home,
    Library,
    /// The top page left last ([`crate::settings_store::Settings::opening_page`]).
    LastPage,
}

/// A page the navigation goes straight to, kept by name for a start on the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TopPage {
    Home,
    Library,
    Search,
    Settings,
}

/// How tall rows are and how far apart cards stand; each client has its own sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Density {
    Comfortable,
    Compact,
}

/// The narrowest card a grid lays out; each client has its own widths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum GridSize {
    Small,
    Medium,
    Large,
}

/// One of the full player's controls beside the transport, stored by name, in the order the phone's player
/// has them: by the title, beside the transport, then below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlayerControl {
    /// The headphones' noise control, while there are headphones to switch.
    Noise,
    /// The seal.
    Favorite,
    /// The song's menu.
    More,
    Lyrics,
    Queue,
    /// Where the music plays.
    Output,
}

impl PlayerControl {
    /// Every control, as a new install shows them.
    pub fn every() -> &'static [PlayerControl] {
        <PlayerControl as Choice>::ALL
    }

    /// Its stored name, which `playerControl:<name>` and `playerControlMove` take.
    pub fn name(self) -> &'static str {
        <PlayerControl as Choice>::name(self)
    }
}

/// The player's controls with the one at `from` moved to `to`; unchanged when either is not a control.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn player_controls_moved(controls: Vec<PlayerControl>, from: u32, to: u32) -> Vec<PlayerControl> {
    moved(controls, from, to)
}

/// The player's controls with `control` switched on (at the end) or off.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn player_controls_toggled(controls: Vec<PlayerControl>, control: PlayerControl, on: bool) -> Vec<PlayerControl> {
    toggled(controls, control, on)
}

/// The controls not shown, in the order a new install shows them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn player_controls_hidden(shown: Vec<PlayerControl>) -> Vec<PlayerControl> {
    PlayerControl::every().iter().copied().filter(|c| !shown.contains(c)).collect()
}

/// The home page's rows, stored by name, as the app kept them before each profile kept its own Home
/// ([`HomeSection`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
enum HomeRow {
    Pinned,
    Playlists,
    Recent,
    Newest,
    Frequent,
    TopSongs,
    Random,
    Starred,
}

impl HomeRow {
    /// What a new install showed, in order.
    const FRESH: &'static [HomeRow] = &[
        HomeRow::Random,
        HomeRow::Recent,
        HomeRow::Newest,
        HomeRow::Playlists,
        HomeRow::Starred,
        HomeRow::Frequent,
        HomeRow::TopSongs,
    ];

    /// Every row a stored list may name.
    fn every() -> &'static [HomeRow] {
        <HomeRow as Choice>::ALL
    }
}

/// `list` with the item at `from` moved to `to`; unchanged when either is out of range.
fn moved<T>(mut list: Vec<T>, from: u32, to: u32) -> Vec<T> {
    let (from, to) = (from as usize, to as usize);
    if from < list.len() && to < list.len() {
        let item = list.remove(from);
        list.insert(to, item);
    }
    list
}

/// `list` with the entry `value` names moved by places, as far as the ends: `NEWEST:-1`. None when it names
/// none of them.
fn moved_by<T: Choice>(list: &[T], value: &str) -> Option<Vec<T>> {
    let (name, by) = value.split_once(':')?;
    let at = list.iter().position(|x| Some(*x) == T::named(name.trim()))?;
    let to = (at as i64 + by.trim().parse::<i64>().ok()?).clamp(0, list.len() as i64 - 1);
    Some(moved(list.to_vec(), at as u32, to as u32))
}

/// `list` with `item` at the end when `on`, else without it; never twice.
fn toggled<T: PartialEq>(mut list: Vec<T>, item: T, on: bool) -> Vec<T> {
    list.retain(|i| *i != item);
    if on {
        list.push(item);
    }
    list
}

/// What one section of a profile's Home shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeKind {
    /// The favourites' tile and the mixes.
    ForYou,
    Playlists,
    Recent,
    Newest,
    Frequent,
    TopSongs,
    Random,
    Starred,
    /// One playlist's songs.
    Playlist { key: nori_model::ItemKey },
    /// The albums of a genre.
    Genre { name: String },
    /// The albums of the decade that starts in year `start`.
    Decade { start: u32 },
}

impl HomeKind {
    /// Whether the section holds songs, which it can then show as rows.
    pub fn holds_songs(&self) -> bool {
        matches!(self, HomeKind::TopSongs | HomeKind::Playlist { .. })
    }

    /// The layouts the section can have.
    pub fn layouts(&self) -> &'static [HomeLayout] {
        if self.holds_songs() { &[HomeLayout::Shelf, HomeLayout::Grid, HomeLayout::Rows] } else { &[HomeLayout::Shelf, HomeLayout::Grid] }
    }

    /// The layout a new section of the kind has: the albums played lately in a grid of small tiles, the
    /// most played songs as rows.
    fn usual_layout(&self) -> HomeLayout {
        match self {
            HomeKind::Recent => HomeLayout::Grid,
            HomeKind::TopSongs => HomeLayout::Rows,
            _ => HomeLayout::Shelf,
        }
    }

    /// The section a Home row stood for; None for the pinned playlists, which are a section each.
    fn of_row(row: HomeRow) -> Option<HomeKind> {
        Some(match row {
            HomeRow::Pinned => return None,
            HomeRow::Playlists => HomeKind::Playlists,
            HomeRow::Recent => HomeKind::Recent,
            HomeRow::Newest => HomeKind::Newest,
            HomeRow::Frequent => HomeKind::Frequent,
            HomeRow::TopSongs => HomeKind::TopSongs,
            HomeRow::Random => HomeKind::Random,
            HomeRow::Starred => HomeKind::Starred,
        })
    }

    /// The name it is stored under.
    fn id(&self) -> &'static str {
        match self {
            HomeKind::ForYou => "forYou",
            HomeKind::Playlists => "playlists",
            HomeKind::Recent => "recent",
            HomeKind::Newest => "newest",
            HomeKind::Frequent => "frequent",
            HomeKind::TopSongs => "topSongs",
            HomeKind::Random => "random",
            HomeKind::Starred => "starred",
            HomeKind::Playlist { .. } => "playlist",
            HomeKind::Genre { .. } => "genre",
            HomeKind::Decade { .. } => "decade",
        }
    }
}

/// How a Home section lays out what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeLayout {
    /// Scrolls sideways.
    Shelf,
    /// Wraps, two rows.
    Grid,
    /// Songs as rows ([`HomeKind::holds_songs`]).
    Rows,
}

/// How many items a Home section asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeSize {
    Ten,
    Twenty,
    Forty,
}

impl HomeSize {
    /// Every size, smallest first.
    pub const ALL: [HomeSize; 3] = [HomeSize::Ten, HomeSize::Twenty, HomeSize::Forty];

    pub fn count(self) -> u32 {
        match self {
            HomeSize::Ten => 10,
            HomeSize::Twenty => 20,
            HomeSize::Forty => 40,
        }
    }

    fn of_count(count: u64) -> Option<HomeSize> {
        [HomeSize::Ten, HomeSize::Twenty, HomeSize::Forty].into_iter().find(|s| u64::from(s.count()) == count)
    }
}

/// One section of a profile's Home.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HomeSection {
    pub kind: HomeKind,
    pub layout: HomeLayout,
    pub size: HomeSize,
}

impl HomeSection {
    /// A section of `kind` as a new one has it: its usual layout and 20 items.
    pub fn new(kind: HomeKind) -> HomeSection {
        HomeSection { layout: kind.usual_layout(), kind, size: HomeSize::Twenty }
    }
}

/// How many sections a Home holds, so a refresh of it stays a bounded number of reads.
pub const HOME_SECTIONS_MAX: usize = 16;

/// A new profile's Home: "For you", then what a new install shows.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_sections_fresh() -> Vec<HomeSection> {
    std::iter::once(HomeKind::ForYou).chain(HomeRow::FRESH.iter().copied().filter_map(HomeKind::of_row)).map(HomeSection::new).collect()
}

fn home_section_json(s: &HomeSection) -> Value {
    let mut v = serde_json::json!({ "kind": s.kind.id(), "layout": s.layout.name(), "size": s.size.count() });
    match &s.kind {
        HomeKind::Playlist { key } => v["playlist"] = key.text().into_owned().into(),
        HomeKind::Genre { name } => v["genre"] = name.as_str().into(),
        HomeKind::Decade { start } => v["start"] = (*start).into(),
        _ => {}
    }
    v
}

/// One section from the stored list; None for a kind nori doesn't have. A layout the kind can't have is
/// its usual one, a size that isn't one of the three 20.
fn home_section_from(v: &Value) -> Option<HomeSection> {
    let o = v.as_object()?;
    let text = |key: &str| o.get(key).and_then(Value::as_str);
    let kind = match text("kind")? {
        "forYou" => HomeKind::ForYou,
        "playlists" => HomeKind::Playlists,
        "recent" => HomeKind::Recent,
        "newest" => HomeKind::Newest,
        "frequent" => HomeKind::Frequent,
        "topSongs" => HomeKind::TopSongs,
        "random" => HomeKind::Random,
        "starred" => HomeKind::Starred,
        "playlist" => HomeKind::Playlist { key: nori_model::ItemKey::from_text(text("playlist")?) },
        "genre" => HomeKind::Genre { name: text("genre").filter(|n| !n.is_empty())?.to_string() },
        "decade" => HomeKind::Decade { start: u32::try_from(o.get("start")?.as_u64()?).ok()? },
        _ => return None,
    };
    let layout = text("layout").and_then(HomeLayout::named).filter(|l| kind.layouts().contains(l)).unwrap_or_else(|| kind.usual_layout());
    let size = o.get("size").and_then(Value::as_u64).and_then(HomeSize::of_count).unwrap_or(HomeSize::Twenty);
    Some(HomeSection { kind, layout, size })
}

/// The first [`HOME_SECTIONS_MAX`] of the sections stored.
fn home_sections_from(stored: &[Value]) -> Vec<HomeSection> {
    stored.iter().filter_map(home_section_from).take(HOME_SECTIONS_MAX).collect()
}

/// Each saved profile in the stored settings, and whether it is stored with a Home of its own: one that
/// isn't was saved before profiles kept theirs ([`home_sectioned`]).
fn home_stored(raw: &HashMap<String, PrefValue>) -> Vec<(String, bool)> {
    let Some(PrefValue::Text { v }) = raw.get("servers") else { return Vec::new() };
    let Ok(Value::Array(servers)) = serde_json::from_str::<Value>(v) else { return Vec::new() };
    servers.iter().filter_map(|s| Some((text(s.get("id")?), s.get("homeSections").is_some()))).collect()
}

/// Whether stored settings hold the Home as it was before profiles kept their own: a profile saved
/// without one, or the app's rows and pinned playlists, which are dropped when the settings are written.
pub(crate) fn home_unsectioned(raw: &HashMap<String, PrefValue>) -> bool {
    home_stored(raw).iter().any(|(_, has)| !has) || raw.contains_key("homeRows") || raw.contains_key("pinnedPlaylists")
}

/// The Home profile `id` had when Home's rows and the pinned playlists were the app's: "For you", then the
/// rows `rows` shows, each as a new section of its kind, a pinned playlist of the profile a section each
/// (where the pinned row stood, or at the end), its dense shelves never side by side. The rows keep their
/// places before the pins fill what room is left.
fn home_sections_before(rows: &[HomeRow], pins: &[nori_model::ItemKey], id: &str) -> Vec<HomeSection> {
    let room = HOME_SECTIONS_MAX - 1 - rows.iter().filter(|r| **r != HomeRow::Pinned).count();
    let mut pinned: Vec<HomeSection> = pins.iter().filter(|k| k.source.as_deref() == Some(id)).take(room).map(|k| HomeSection::new(HomeKind::Playlist { key: k.clone() })).collect();
    let mut out = vec![HomeSection::new(HomeKind::ForYou)];
    for row in rows {
        match HomeKind::of_row(*row) {
            Some(kind) => out.push(HomeSection::new(kind)),
            None => out.append(&mut pinned),
        }
    }
    out.append(&mut pinned);
    let mut dense = false;
    for section in &mut out {
        if dense {
            section.layout = HomeLayout::Shelf;
        }
        dense = section.layout != HomeLayout::Shelf;
    }
    out.truncate(HOME_SECTIONS_MAX);
    out
}

/// A change to a profile's Home sections.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeEdit {
    /// The section of `kind` moved to where the one of kind `over` stands.
    Place { kind: HomeKind, over: HomeKind },
    Layout { kind: HomeKind, layout: HomeLayout },
    Size { kind: HomeKind, size: HomeSize },
    /// Hidden: left out of the list, as is a playlist's section when it is unpinned.
    Remove { kind: HomeKind },
    /// Shown, at the end.
    Add { kind: HomeKind },
}

/// `sections` after `edit`; None when it can't be made: a section it names isn't there, a layout the kind
/// can't have, a kind shown already, or a Home that holds [`HOME_SECTIONS_MAX`] already.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_edited(sections: Vec<HomeSection>, edit: HomeEdit) -> Option<Vec<HomeSection>> {
    let at = |kind: &HomeKind| sections.iter().position(|s| s.kind == *kind);
    let mut sections = match &edit {
        HomeEdit::Place { kind, over } => return Some(moved(sections.clone(), at(kind)? as u32, at(over)? as u32)),
        HomeEdit::Add { kind } => {
            if at(kind).is_some() || sections.len() >= HOME_SECTIONS_MAX {
                return None;
            }
            let mut sections = sections;
            sections.push(HomeSection::new(kind.clone()));
            return Some(sections);
        }
        HomeEdit::Remove { kind } => {
            let n = at(kind)?;
            let mut sections = sections;
            sections.remove(n);
            return Some(sections);
        }
        _ => sections.clone(),
    };
    match edit {
        HomeEdit::Layout { kind, layout } => {
            let n = at(&kind).filter(|_| kind.layouts().contains(&layout))?;
            sections[n].layout = layout;
        }
        HomeEdit::Size { kind, size } => sections[at(&kind)?].size = size,
        HomeEdit::Place { .. } | HomeEdit::Add { .. } | HomeEdit::Remove { .. } => unreachable!("returned above"),
    }
    Some(sections)
}

/// A profile's Home sections: the ones it keeps, or [`home_sections_fresh`].
pub fn home_sections_of(server: &SavedServer) -> Vec<HomeSection> {
    server.home_sections.clone().unwrap_or_else(home_sections_fresh)
}

/// Profile `profile`'s Home sections in `p`; a profile not saved has the usual.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_sections_in(p: &StoredPrefs, profile: &str) -> Vec<HomeSection> {
    p.servers.iter().find(|s| s.id == profile).map(home_sections_of).unwrap_or_else(home_sections_fresh)
}

/// The layouts a section of `kind` can have, for the choice a client offers.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_layouts(kind: HomeKind) -> Vec<HomeLayout> {
    kind.layouts().to_vec()
}

/// Whether a Home of `sections` has room for another.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_has_room(sections: Vec<HomeSection>) -> bool {
    sections.len() < HOME_SECTIONS_MAX
}

/// How many items a section of `size` asks for.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_size_count(size: HomeSize) -> u32 {
    size.count()
}

/// The kinds a Home doesn't show that need no choice, in the order a new Home shows them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_sections_hidden(shown: Vec<HomeSection>) -> Vec<HomeKind> {
    home_sections_fresh().into_iter().map(|s| s.kind).filter(|k| !shown.iter().any(|s| s.kind == *k)).collect()
}

/// `p` with profile `profile`'s Home after `edit` ([`home_edited`]); None when the profile isn't saved or
/// the edit can't be made.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_changed(p: &StoredPrefs, profile: &str, edit: HomeEdit) -> Option<StoredPrefs> {
    let mut n = p.clone();
    let server = n.servers.iter_mut().find(|s| s.id == profile)?;
    server.home_sections = Some(home_edited(home_sections_of(server), edit)?);
    Some(n)
}

/// Gives each profile of `p` stored without a Home of its own ([`home_stored`]) the one it had before: the
/// app's rows and the playlists pinned in it.
fn home_sectioned(p: &mut StoredPrefs, raw: &HashMap<String, PrefValue>) {
    let stored = home_stored(raw);
    let (rows, pins) = (stored_home_rows(raw), pins_of_every_profile(stored_pins(raw), &p.servers));
    for server in p.servers.iter_mut().filter(|s| !stored.iter().any(|(id, has)| *id == s.id && *has)) {
        server.home_sections = Some(home_sections_before(&rows, &pins, &server.id));
    }
}

/// One column a song table can show, stored by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongColumn {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Year,
    Genre,
    Time,
    Plays,
    Rating,
    Format,
    Added,
    LastPlayed,
    Bpm,
    Favorite,
}

impl SongColumn {
    /// What a new install shows, in order. A row's leading slot (the track number on an album, the cover
    /// elsewhere) is each client's, not a column.
    pub const FRESH: &'static [SongColumn] = &[
        SongColumn::Title,
        SongColumn::Artist,
        SongColumn::Album,
        SongColumn::Time,
        SongColumn::Favorite,
    ];

    /// Every column a stored list may name.
    pub fn every() -> &'static [SongColumn] {
        <SongColumn as Choice>::ALL
    }

    /// Its stored name, which `column:<name>` and `columnMove` take.
    pub fn name(self) -> &'static str {
        <SongColumn as Choice>::name(self)
    }
}

/// The columns with the one at `from` moved to `to`; unchanged when either is not a column.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_columns_moved(columns: Vec<SongColumn>, from: u32, to: u32) -> Vec<SongColumn> {
    moved(columns, from, to)
}

/// The columns with `column` switched on (at the end) or off. Title is never hidden.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_columns_toggled(columns: Vec<SongColumn>, column: SongColumn, on: bool) -> Vec<SongColumn> {
    columns_toggled(columns, SongColumn::Title, column, on)
}

/// The columns offered that are not shown, in their order. Title is always shown.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_columns_hidden(shown: Vec<SongColumn>) -> Vec<SongColumn> {
    columns_hidden(&shown, SongColumn::Title)
}

/// `columns` with `column` switched on (at the end) or off; `title` stays.
fn columns_toggled<T: Choice>(columns: Vec<T>, title: T, column: T, on: bool) -> Vec<T> {
    if column == title && !on {
        return columns;
    }
    toggled(columns, column, on)
}

/// Every column but `title` that `shown` lacks, in their order.
fn columns_hidden<T: Choice>(shown: &[T], title: T) -> Vec<T> {
    T::ALL.iter().copied().filter(|c| *c != title && !shown.contains(c)).collect()
}

/// `columns` with `title` first when it was left out.
fn title_kept<T: PartialEq>(columns: &mut Vec<T>, title: T) {
    if !columns.contains(&title) {
        columns.insert(0, title);
    }
}

/// How a page of albums or of playlists is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum CollectionView {
    /// Cards.
    Grid,
    /// A row each: a small cover, the title over a line of details.
    List,
    /// A line each, the chosen columns under their heads.
    Table,
}

/// One column an album table can show, stored by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AlbumColumn {
    Title,
    Artist,
    Year,
    Genre,
    Songs,
    Time,
    Added,
    Plays,
    Rating,
    Favorite,
}

impl AlbumColumn {
    /// What a new install shows, in order. A row's cover is each client's, not a column.
    pub const FRESH: &'static [AlbumColumn] = &[
        AlbumColumn::Title,
        AlbumColumn::Artist,
        AlbumColumn::Year,
        AlbumColumn::Songs,
        AlbumColumn::Time,
        AlbumColumn::Favorite,
    ];

    /// Every column a stored list may name.
    pub fn every() -> &'static [AlbumColumn] {
        <AlbumColumn as Choice>::ALL
    }

    /// Its stored name, which `albumColumn:<name>` and `albumColumnMove` take.
    pub fn name(self) -> &'static str {
        <AlbumColumn as Choice>::name(self)
    }
}

/// The album columns with the one at `from` moved to `to`; unchanged when either is not a column.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_columns_moved(columns: Vec<AlbumColumn>, from: u32, to: u32) -> Vec<AlbumColumn> {
    moved(columns, from, to)
}

/// The album columns with `column` switched on (at the end) or off. Title is never hidden.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_columns_toggled(columns: Vec<AlbumColumn>, column: AlbumColumn, on: bool) -> Vec<AlbumColumn> {
    columns_toggled(columns, AlbumColumn::Title, column, on)
}

/// The album columns offered that are not shown, in their order. Title is always shown.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_columns_hidden(shown: Vec<AlbumColumn>) -> Vec<AlbumColumn> {
    columns_hidden(&shown, AlbumColumn::Title)
}

/// One column a playlist table can show, stored by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistColumn {
    Title,
    Owner,
    Songs,
    Time,
    Public,
    Comment,
}

impl PlaylistColumn {
    /// What a new install shows, in order. A row's cover is each client's, not a column.
    pub const FRESH: &'static [PlaylistColumn] = &[PlaylistColumn::Title, PlaylistColumn::Owner, PlaylistColumn::Songs, PlaylistColumn::Time];

    /// Every column a stored list may name.
    pub fn every() -> &'static [PlaylistColumn] {
        <PlaylistColumn as Choice>::ALL
    }

    /// Its stored name, which `playlistColumn:<name>` and `playlistColumnMove` take.
    pub fn name(self) -> &'static str {
        <PlaylistColumn as Choice>::name(self)
    }
}

/// The playlist columns with the one at `from` moved to `to`; unchanged when either is not a column.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_columns_moved(columns: Vec<PlaylistColumn>, from: u32, to: u32) -> Vec<PlaylistColumn> {
    moved(columns, from, to)
}

/// The playlist columns with `column` switched on (at the end) or off. Title is never hidden.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_columns_toggled(columns: Vec<PlaylistColumn>, column: PlaylistColumn, on: bool) -> Vec<PlaylistColumn> {
    columns_toggled(columns, PlaylistColumn::Title, column, on)
}

/// The playlist columns offered that are not shown, in their order. Title is always shown.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_columns_hidden(shown: Vec<PlaylistColumn>) -> Vec<PlaylistColumn> {
    columns_hidden(&shown, PlaylistColumn::Title)
}

/// One of the library's sections; the client names it. Stored by name, in the order the Library page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum LibrarySection {
    Albums,
    Favourites,
    Artists,
    Songs,
    Playlists,
    History,
    Genres,
    Decades,
    Folders,
    Radio,
    Downloads,
}

impl LibrarySection {
    /// The sections the Library page lists, in the order a new install lists them: smart playlists are
    /// found under Playlists, and History and Downloads are the page's own buttons.
    pub const LISTED: [LibrarySection; 8] = {
        use LibrarySection::*;
        [Albums, Favourites, Artists, Songs, Playlists, Genres, Decades, Radio]
    };

    /// Its stored name, which `librarySection:<name>` and `librarySectionPlace` take.
    pub fn name(self) -> &'static str {
        <LibrarySection as Choice>::name(self)
    }
}

/// A profile's Library list: the one it keeps, [`LibrarySection::LISTED`] while it keeps none.
fn library_list(chosen: Option<&[LibrarySection]>) -> &[LibrarySection] {
    chosen.unwrap_or(&LibrarySection::LISTED)
}

/// The Library page's sections: the profile's list (`chosen`, [`SavedServer::library_sections`]) in its
/// order, of those the page lists and the profile `offered`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sections_shown(offered: Vec<LibrarySection>, chosen: Option<Vec<LibrarySection>>) -> Vec<LibrarySection> {
    library_list(chosen.as_deref()).iter().copied().filter(|s| LibrarySection::LISTED.contains(s) && offered.contains(s)).collect()
}

/// The sections the page lists and the profile `offered` that its list leaves out, in their usual order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_sections_hidden(offered: Vec<LibrarySection>, chosen: Option<Vec<LibrarySection>>) -> Vec<LibrarySection> {
    let list = library_list(chosen.as_deref());
    LibrarySection::LISTED.into_iter().filter(|s| offered.contains(s) && !list.contains(s)).collect()
}

/// `list` with the section `value` names first moved to where its second stands: `RADIO:ALBUMS`. None when
/// either isn't in it. Sections the profile doesn't offer keep their places among the others.
fn library_placed(list: Vec<LibrarySection>, value: &str) -> Option<Vec<LibrarySection>> {
    let (section, over) = value.split_once(':')?;
    let at = |name: &str| list.iter().position(|s| Some(*s) == LibrarySection::named(name.trim()));
    let (from, to) = (at(section)?, at(over)?);
    Some(moved(list, from as u32, to as u32))
}

/// The open profile's Library list made `edit` of what it is; None without one open, or when `edit`
/// refuses.
fn library_edited(p: &mut StoredPrefs, edit: impl FnOnce(Vec<LibrarySection>) -> Option<Vec<LibrarySection>>) -> Option<()> {
    let server = p.servers.iter_mut().find(|s| s.id == p.active_server_id)?;
    server.library_sections = Some(edit(library_list(server.library_sections.as_deref()).to_vec())?);
    Some(())
}

/// The kind YouTube Music profiles were stored under while it was built in, before it became a plugin.
const BUILT_IN_YOUTUBE_MUSIC: &str = "youtubeMusic";
const YOUTUBE_MUSIC_PLUGIN: &str = "fm.nori.youtube-music";

/// What a saved profile plays from: the provider it opens with (nori-core's providers/).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ServerKind {
    /// A Subsonic server (Navidrome, octo-fiesta).
    #[default]
    Subsonic,
    /// A plugin's provider, by the plugin's id (reverse DNS).
    Plugin { id: String },
    /// Music files on this device.
    Local,
    /// A group of saved profiles, listened to as one ([`SavedServer::members`]): it holds no music of its
    /// own, and every item it shows is a member's.
    Group,
}

impl ServerKind {
    /// The name a profile's kind is stored under: a plugin's is its id.
    pub fn id(&self) -> &str {
        match self {
            ServerKind::Subsonic => "subsonic",
            ServerKind::Plugin { id } => id,
            ServerKind::Local => "local",
            ServerKind::Group => "group",
        }
    }

    /// The kind stored as `id`; None for a kind nori no longer has.
    pub fn from_id(id: &str) -> Option<ServerKind> {
        match id {
            "subsonic" => Some(ServerKind::Subsonic),
            "local" => Some(ServerKind::Local),
            "group" => Some(ServerKind::Group),
            BUILT_IN_YOUTUBE_MUSIC => Some(ServerKind::Plugin { id: YOUTUBE_MUSIC_PLUGIN.into() }),
            // Only a plugin's id has a dot.
            p if p.contains('.') => Some(ServerKind::Plugin { id: p.to_string() }),
            _ => None,
        }
    }
}

/// What a profile's circle shows: a letter of its name, its provider's mark, one of a few faces, or a
/// picture the user picked ([`SavedServer::own_picture`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ProfileIcon {
    #[default]
    Letter,
    Provider,
    Sing,
    Surprise,
    Talking,
    LookUp,
    Satisfied,
    Think,
    Picture,
}

impl ProfileIcon {
    /// The icons offered, in the order a picker shows them; a picture is picked from the user's files.
    pub const ALL: [ProfileIcon; 8] = [Self::Letter, Self::Provider, Self::Sing, Self::Surprise, Self::Talking, Self::LookUp, Self::Satisfied, Self::Think];

    /// How the settings store it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Letter => "letter",
            Self::Provider => "provider",
            Self::Sing => "sing",
            Self::Surprise => "surprise",
            Self::Talking => "talking",
            Self::LookUp => "look-up",
            Self::Satisfied => "satisfied",
            Self::Think => "think",
            Self::Picture => "picture",
        }
    }

    pub fn from_id(id: &str) -> Option<ProfileIcon> {
        Self::ALL.into_iter().chain([Self::Picture]).find(|i| i.id() == id)
    }
}

/// The icons a profile's circle can show, in the order a picker shows them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_icons() -> Vec<ProfileIcon> {
    ProfileIcon::ALL.to_vec()
}

/// `profile` showing `icon` on its circle: a glyph or its letter lets its own picture go.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_with_icon(profile: SavedServer, icon: ProfileIcon) -> SavedServer {
    match icon {
        ProfileIcon::Picture => SavedServer { icon: if profile.own_picture.is_some() { icon } else { profile.icon }, ..profile },
        _ => SavedServer { icon, own_picture: None, ..profile },
    }
}

/// `profile` showing picture `name` on its circle, kept under the data directory's pictures
/// ([`crate::pictures`], nori-covers' `profile_picture_kept`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_with_picture(profile: SavedServer, name: String) -> SavedServer {
    SavedServer { icon: ProfileIcon::Picture, own_picture: Some(name), ..profile }
}

/// The letter a profile's circle shows: the first of who signs in, else of what it is called (`label`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_letter(profile: SavedServer, label: String) -> String {
    let from = if profile.user.trim().is_empty() { &label } else { &profile.user };
    from.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// The app as a supporter of nori: the login the support service knows it by (empty before the first
/// payment), when each payment was made (Unix seconds, oldest first), whether a monthly one runs, and
/// when one set to stop ends (Unix seconds; it can still be kept going until then).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Supporter {
    pub login: String,
    pub paid: Vec<i64>,
    pub monthly: bool,
    pub ends: Option<i64>,
}

/// One saved server profile. Each has its own rows in the index database.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SavedServer {
    pub id: String,
    pub kind: ServerKind,
    pub name: String,
    pub url: String,
    pub alt_url: String,
    pub user: String,
    pub password: String,
    pub api_key: String,
    pub legacy_auth: bool,
    pub headers: HashMap<String, String>,
    pub allow_self_signed: bool,
    pub client_cert: String,
    pub client_cert_password: String,
    /// The SOCKS5 proxy every connection of the profile goes through.
    pub proxy: Option<SavedProxy>,
    pub wifi_only: bool,
    /// The music folders the library shows; empty for all of them.
    pub music_folder_ids: Vec<String>,
    pub alt_max_bit_rate: i32,
    pub icon: ProfileIcon,
    /// The signed-in account's picture as its provider says (a channel's), a cover address with its
    /// size to fill in; the letter's circle shows it.
    pub picture: Option<String>,
    /// The picture the user picked for its circle, shown while its icon is [`ProfileIcon::Picture`]: the
    /// file's name under the data directory's pictures ([`crate::pictures`]).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub own_picture: Option<String>,
    /// The server or provider isn't told what plays: no scrobbles, now playing or saved queue.
    pub scrobble_off: bool,
    /// Where its plays go besides its server or provider.
    pub scrobblers: Vec<SavedScrobbler>,
    /// Its Library page's sections in order, the ones left out hidden ([`library_sections_shown`]); None
    /// until the user changes them.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub library_sections: Option<Vec<LibrarySection>>,
    /// Its Home's sections in order, at most [`HOME_SECTIONS_MAX`]; None until the user changes them:
    /// [`home_sections_fresh`].
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub home_sections: Option<Vec<HomeSection>>,
    /// The folders a local profile reads music from, where the user picks them (`nori_local::MusicPlace`).
    pub folders: Vec<String>,
    /// A group's members: the saved profiles it plays from, browsed as one library, in order
    /// ([`group_members`]). Empty for a profile of its own.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub members: Vec<String>,
    /// A group's items show no mark of the member each comes from ([`source_marks_shown`]).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub hides_sources: bool,
}

impl SavedServer {
    /// Whether it is a group of other profiles ([`ServerKind::Group`]).
    pub fn is_group(&self) -> bool {
        self.kind == ServerKind::Group
    }
}

/// A scrobbling account a profile's plays go to, whatever the profile plays from.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SavedScrobbler {
    /// What its plays waiting to be sent are kept under.
    pub id: String,
    pub kind: ScrobblerKind,
    pub on: bool,
    /// The service's API address; empty for the kind's own service.
    pub url: String,
    /// Last.fm's or Libre.fm's API key, or ListenBrainz's user token.
    pub key: String,
    /// Last.fm's shared secret; empty for the others.
    pub secret: String,
    /// Last.fm's or Libre.fm's session key, from signing in; empty for ListenBrainz.
    pub session: String,
    /// The account's name, as the service gave it when it was added.
    pub user: String,
}

/// The service a scrobbling account is on; another speaking the same API is reached at its address
/// (Maloja and Koito ListenBrainz's, another GNU FM server Libre.fm's).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ScrobblerKind {
    ListenBrainz,
    /// Last.fm's API without its keys.
    LibreFm,
    #[default]
    LastFm,
}

impl ScrobblerKind {
    /// Every kind, in the order a profile offers to add them: Last.fm last, as its API keys need Last.fm Pro.
    pub const ALL: [ScrobblerKind; 3] = [Self::ListenBrainz, Self::LibreFm, Self::LastFm];

    /// How the settings store it.
    pub fn id(self) -> &'static str {
        match self {
            Self::ListenBrainz => "listenbrainz",
            Self::LibreFm => "librefm",
            Self::LastFm => "lastfm",
        }
    }

    pub fn from_id(id: &str) -> Option<ScrobblerKind> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }
}

/// One stream quality: `bit_rate` 0 and an empty `format` mean the original file.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SavedQuality {
    pub bit_rate: i32,
    pub format: String,
}

/// The stream qualities offered, the original file first.
const QUALITIES: &[&str] = &["0:", "320:mp3", "192:opus", "128:opus", "96:opus", "64:opus"];

/// Every setting. Each field's `#[setting(...)]` line declares its key, codec, default, name, client
/// spec and effect bits (see nori-settings-derive).
#[derive(Debug, Clone, PartialEq, nori_settings_derive::Settings)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct StoredPrefs {
    // The servers.
    #[setting("servers", SERVERS, default = Vec::new(), hidden)]
    pub servers: Vec<SavedServer>,
    #[setting("activeServerId", TEXT, default = String::new(), hidden)]
    pub active_server_id: String,
    // Between songs.
    /// Seconds; 0 is off. Equal power.
    #[setting("crossfadeSec", clamped(0, 12), default = 0, show = K::Choice(&["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"]), effect = APPLY_AUDIO | REPLAN)]
    pub crossfade_sec: i32,
    /// Beat-matched transitions with every part of them on, in a style ([`StoredPrefs::transition_prefs`]).
    /// Stored as a switch before the styles: on reads as Smooth ([`load`]).
    #[setting("autoMix", PICK, default = AutoMixMode::Off, show = K::Choice(AutoMixMode::NAMES), effect = APPLY_AUDIO | REPLAN)]
    pub auto_mix: AutoMixMode,
    /// Songs of one album that follow each other in order play gapless, with AutoMix or a crossfade.
    #[setting("crossfadeKeepAlbums", FLAG, default = true, show = K::Switch, effect = REPLAN)]
    pub crossfade_keep_albums: bool,
    // The queue.
    #[setting("skipExplicit", FLAG, default = false, show = K::Switch)]
    pub skip_explicit: bool,
    /// Stored as a switch and a kind before ([`load`]).
    #[setting("autoFill", PICK, default = Some(AutoFillKind::Songs), show = K::Choice(<Option<AutoFillKind> as Choice>::NAMES))]
    pub auto_fill: Option<AutoFillKind>,
    #[setting("autoFillBasis", PICK, default = AutoFillBasis::Similar, show = K::Choice(AutoFillBasis::NAMES))]
    pub auto_fill_basis: AutoFillBasis,
    /// Autofill may queue provider songs (octo-fiesta downloads each one played into the library).
    #[setting("autoFillRemote", FLAG, default = false, show = K::Switch)]
    pub auto_fill_remote: bool,
    #[setting("bridgeOffline", FLAG, default = false, show = K::Switch)]
    pub bridge_offline: bool,
    /// A Bluetooth audio device connecting plays the queue left here (Android's receiver, the desktop's
    /// Bluetooth watch; off, neither listens).
    #[setting("playOnBluetooth", FLAG, default = false, show = K::Switch)]
    pub play_on_bluetooth: bool,
    // Sound.
    #[setting("eqEnabled", FLAG, default = false, name = "eq", show = K::Switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub eq_enabled: bool,
    #[setting("eqBands", BANDS, default = Vec::new(), hidden, effect = SOUND, sound)]
    pub eq_bands: Vec<SoundBand>,
    /// Graphic on a new install; older installs with a parametric setup keep it ([`load`]).
    #[setting("eqMode", PICK, default = EqMode::Graphic, show = K::Choice(EqMode::NAMES), effect = SOUND, sound)]
    pub eq_mode: EqMode,
    /// Graphic sliders, dB, low to high: 5, 10, 15 or 31 (`nori_player::graphic`).
    #[setting("eqGraphic", GRAPHIC, default = vec![0.0; 10], hidden, effect = SOUND, sound)]
    pub eq_graphic: Vec<f32>,
    /// The headphone correction the sliders were fitted to (dB on `graphic::target_grid`), refitted on a
    /// layout change; empty once a slider is moved by hand.
    #[setting("eqGraphicTarget", TARGET, default = Vec::new(), hidden, effect = SOUND, sound)]
    pub eq_graphic_target: Vec<f32>,
    #[setting("headphoneSound", PICK, default = HeadphoneSound::Off, show = K::Choice(HeadphoneSound::NAMES), effect = SOUND, effects)]
    pub headphone: HeadphoneSound,
    /// Extra gain, dB, with the limiter behind it; 0 is off.
    #[setting("volumeBoostDb", clamped(0.0, VOLUME_BOOST_MAX), default = 0.0, show = level, effect = SOUND, effects)]
    pub volume_boost_db: f32,
    /// Stored as a switch and a preset before ([`load`]).
    #[setting("compressor", PICK, default = None, show = K::Choice(<Option<CompressorPreset> as Choice>::NAMES), effect = SOUND, effects)]
    pub compressor: Option<CompressorPreset>,
    #[setting("mono", FLAG, default = false, show = K::Switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub mono: bool,
    #[setting("limiter", FLAG, default = false, show = K::Switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub limiter: bool,
    #[setting("eqPreampDb", Preamp(EQ_RANGES.preamp), default = None, show = K::Level(EQ_RANGES.preamp.min, EQ_RANGES.preamp.max), effect = SOUND, sound)]
    pub eq_preamp_db: Option<f32>,
    #[setting("balance", FLOAT, default = 0.0, hidden, effect = SOUND, sound)]
    pub balance: f32,
    #[setting("limiterThresholdDb", within(EQ_RANGES.limiter.min, EQ_RANGES.limiter.max), default = -1.0, show = level, effect = SOUND, sound)]
    pub limiter_threshold_db: f32,
    #[setting("autoEqAuto", FLAG, default = false, show = K::Switch)]
    pub auto_eq_auto: bool,
    /// Keep the AutoEQ index on the device (`nori_devices::autoeq::index_due`).
    #[setting("autoEqDownload", FLAG, default = true, show = K::Switch, lookups)]
    pub auto_eq_download: bool,
    /// "No processing on this output": the sound chain is left out. Volume leveling and transitions
    /// still apply. Part of a sound profile.
    #[setting("soundBypass", FLAG, default = false, show = K::Switch, effect = APPLY_AUDIO | SOUND, sound = bypass)]
    pub sound_bypass: bool,
    #[setting("profilePerOutput", FLAG, default = true, show = K::Switch)]
    pub profile_per_output: bool,
    /// Volume leveling. Also decides whether songs may be turned up, hence the SOUND bit.
    #[setting("replayGain", PICK_NEAREST, default = GainMode::Auto, show = K::Choice(GainMode::NAMES), effect = APPLY_GAIN | REPLAN | SOUND)]
    pub replay_gain: GainMode,
    /// The loudness songs are leveled to.
    #[setting("loudnessLevel", PICK, default = Level::Normal, show = K::Choice(Level::NAMES), effect = APPLY_GAIN)]
    pub level: Level,
    #[setting("hiRes", FLAG, default = false, show = K::Switch, effect = PLAYER, sound)]
    pub hi_res: bool,
    #[setting("maxRate", PICK, default = MaxRate::Auto, show = K::Choice(MaxRate::NAMES), effect = PLAYER, sound)]
    pub max_rate: MaxRate,
    #[setting("bitPerfect", FLAG, default = false, show = K::Switch, effect = APPLY_AUDIO, sound)]
    pub bit_perfect: bool,
    #[setting("offload", FLAG, default = true, show = K::Switch, effect = APPLY_AUDIO)]
    pub offload: bool,
    // Appearance.
    #[setting("season", PICK, default = ThemeSeason::Follow, show = K::Choice(ThemeSeason::NAMES))]
    pub season: ThemeSeason,
    #[setting("theme", PICK, default = ThemeMode::System, show = K::Choice(ThemeMode::NAMES))]
    pub theme: ThemeMode,
    #[setting("language", PICK, default = Language::System, show = K::Choice(Language::NAMES))]
    pub language: Language,
    #[setting("hideStatusBarWhen", Flags, default = vec![HideBarWhen::Sideways], name = "hideStatusBar", show = K::Flags(HideBarWhen::NAMES))]
    pub hide_status_bar: Vec<HideBarWhen>,
    #[setting("keepAwakeWhen", Flags, default = Vec::new(), name = "keepAwake", show = K::Flags(AwakeWhen::NAMES))]
    pub keep_awake: Vec<AwakeWhen>,
    /// While nori keeps the screen on, everything drawn drifts a few dp ([`nori_look::burn_in`]).
    #[setting("burnInShift", FLAG, default = false, name = "burnInProtection", show = K::Switch)]
    pub burn_in_protection: bool,
    #[setting("dimIdle", PICK, default = DimIdle::Never, name = "dimWhenIdle", show = K::Choice(DimIdle::NAMES))]
    pub dim_when_idle: DimIdle,
    #[setting("dimLevel", PICK, default = DimLevel::Medium, show = K::Choice(DimLevel::NAMES))]
    pub dim_level: DimLevel,
    #[setting("controlsSide", PICK, default = ControlsSide::Driver, show = K::Choice(ControlsSide::NAMES))]
    pub controls_side: ControlsSide,
    #[setting("motion", PICK, default = Motion::Full, show = K::Choice(Motion::NAMES))]
    pub motion: Motion,
    #[setting("startPage", PICK, default = StartPage::Home, show = K::Choice(StartPage::NAMES))]
    pub start_page: StartPage,
    #[setting("density", PICK, default = Density::Comfortable, show = K::Choice(Density::NAMES))]
    pub density: Density,
    #[setting("gridSize", PICK, default = GridSize::Medium, show = K::Choice(GridSize::NAMES))]
    pub grid_size: GridSize,
    /// The full player's controls beside the transport, in order; unlisted ones are hidden.
    #[setting("playerControls", Picks, default = PlayerControl::every().to_vec(), hidden)]
    pub player_controls: Vec<PlayerControl>,
    /// A line under the full player's title: codec, bit rate and sample rate.
    #[setting("formatLine", FLAG, default = false, show = K::Switch)]
    pub format_line: bool,
    // Lyrics.
    #[setting("lyricsSweep", FLAG, default = true, show = K::Switch)]
    pub lyrics_sweep: bool,
    #[setting("lyricsSize", within(0, 2), default = 1, show = K::Choice(&["0", "1", "2"]))]
    pub lyrics_size: i32,
    #[setting("lyricsTranslation", FLAG, default = true, show = K::Switch)]
    pub lyrics_translation: bool,
    #[setting("lyricsKeepScreenOn", FLAG, default = true, show = K::Switch)]
    pub lyrics_keep_screen_on: bool,
    /// Look lyrics up online when the server has no timed ones. Stored under its old key "lyricsLrclib".
    #[setting("lyricsLrclib", FLAG, default = true, name = "lyricsOnline", show = K::Switch, lookups)]
    pub lyrics_online: bool,
    /// Every lyrics service, in rank order; stored by name (`lyrics_sources`).
    #[setting("lyricsOrder", LYRICS_ORDER, default = lyrics_sources::default_order())]
    pub lyrics_order: Vec<LyricsService>,
    /// The lyrics services switched on (changed by `lyricsService:<name>`).
    #[setting("lyricsOn", LYRICS_ON, default = lyrics_sources::default_on(), hidden)]
    pub lyrics_on: Vec<LyricsService>,
    /// Keep asking lower-ranked services for word timing after a line-timed answer.
    #[setting("lyricsPreferWords", FLAG, default = true, show = K::Switch)]
    pub lyrics_prefer_words: bool,
    /// PaxSenix key, for its Spotify and Musixmatch lyrics; empty for none. Given where those are switched
    /// on (`lyricsKey:<name>`).
    #[setting("paxSenixKey", TEXT, default = String::new(), hidden)]
    pub paxsenix_key: String,
    /// BetterLyrics key, for songs it has not cached; empty for none. Given on its row (`lyricsKey:<name>`).
    #[setting("betterLyricsKey", TEXT, default = String::new(), hidden)]
    pub better_lyrics_key: String,
    // The library.
    #[setting("tapAction", PICK, default = TapAction::PlayList, show = K::Choice(TapAction::NAMES))]
    pub tap_action: TapAction,
    #[setting("swipeRight", PICK, default = SwipeAction::Queue, show = K::Choice(SwipeAction::NAMES))]
    pub swipe_right: SwipeAction,
    #[setting("swipeLeft", PICK, default = SwipeAction::Favourite, show = K::Choice(SwipeAction::NAMES))]
    pub swipe_left: SwipeAction,
    /// Show playlists' notes ([`nori_library::pages::playlist_description`]).
    #[setting("playlistNotes", FLAG, default = true, show = K::Switch)]
    pub playlist_notes: bool,
    #[setting("tasteModel", FLAG, default = true, show = K::Switch)]
    pub taste_model: bool,
    /// Offers the queue another device or app left on the server when nothing plays here.
    #[setting("queueOffer", FLAG, default = true, show = K::Switch)]
    pub queue_offer: bool,
    /// Master switch over third-party lookups (lyrics, AutoEQ), each with its own switch.
    #[setting("thirdPartyLookups", FLAG, default = true, show = K::Switch)]
    pub third_party_lookups: bool,
    /// Check GitHub for a new release at most daily (nori-core update.rs). Not under the lookups switch.
    #[setting("updateCheck", FLAG, default = true, show = K::Switch)]
    pub update_check: bool,
    /// Beta releases (GitHub prereleases) are offered too, as well as the stable ones.
    #[setting("updateBeta", FLAG, default = false, show = K::Switch)]
    pub update_beta: bool,
    /// Remote playback control, through the relay or the local network.
    #[setting("remoteControl", FLAG, default = true, show = K::Switch)]
    pub remote_control: bool,
    /// Every plugin off, each one's own switch kept: nothing is laid over the settings and no plugin is
    /// called, to tell a nori bug from a plugin's. Any value a plugin overrides may change.
    #[setting("pluginsOff", FLAG, default = false, show = K::Switch, effect = APPLY_AUDIO | APPLY_GAIN | REPLAN | SOUND | PLAYER | CACHE_LIMIT)]
    pub plugins_off: bool,
    /// The song tables' columns, in order; unlisted columns are hidden. Title is always shown.
    #[setting("songColumns", Picks, default = SongColumn::FRESH.to_vec(), hidden)]
    pub song_columns: Vec<SongColumn>,
    /// How every page of albums is drawn (the desktop's).
    #[setting("albumView", PICK, default = CollectionView::Grid, show = K::Choice(CollectionView::NAMES))]
    pub album_view: CollectionView,
    /// How every page of playlists is drawn (the desktop's).
    #[setting("playlistView", PICK, default = CollectionView::Grid, show = K::Choice(CollectionView::NAMES))]
    pub playlist_view: CollectionView,
    /// The album tables' columns, in order; unlisted columns are hidden. Title is always shown.
    #[setting("albumColumns", Picks, default = AlbumColumn::FRESH.to_vec(), hidden)]
    pub album_columns: Vec<AlbumColumn>,
    /// The playlist tables' columns, in order; unlisted columns are hidden. Title is always shown.
    #[setting("playlistColumns", Picks, default = PlaylistColumn::FRESH.to_vec(), hidden)]
    pub playlist_columns: Vec<PlaylistColumn>,
    /// The column every playlist list is ordered by (none: the playlist order, as the core hands them over),
    /// and whether it runs from the end.
    #[setting("playlistOrder", PICK, default = None)]
    pub playlist_order: Option<PlaylistColumn>,
    #[setting("playlistOrderDescending", FLAG, default = false)]
    pub playlist_order_descending: bool,
    #[setting("listPrefs", LIST_PREFS, default = HashMap::new(), hidden)]
    pub list_prefs: HashMap<String, String>,
    /// What the support service knows this app as, and what it was paid (`nori_core::support`).
    #[setting("support", SUPPORT, default = Supporter::default())]
    pub support: Supporter,
    // Downloads and storage.
    #[setting("wifi", Quality, default = SavedQuality::default(), show = K::Choice(QUALITIES))]
    pub wifi: SavedQuality,
    #[setting("mobile", Quality, default = SavedQuality::default(), show = K::Choice(QUALITIES))]
    pub mobile: SavedQuality,
    #[setting("download", Quality, default = SavedQuality::default(), show = K::Choice(QUALITIES))]
    pub download: SavedQuality,
    /// Upcoming songs prepared ahead (audio and lyrics) on Wi-Fi and on mobile data; the next song
    /// always is, so the player can go on without a gap.
    #[setting("songsAheadWifi", within(1, 10), default = 3, show = K::Choice(&["1", "2", "3", "5", "10"]))]
    pub songs_ahead_wifi: i32,
    #[setting("songsAheadMobile", within(1, 10), default = 1, show = K::Choice(&["1", "2", "3", "5", "10"]))]
    pub songs_ahead_mobile: i32,
    #[setting("cacheMb", within(256, 16384), default = 1024, show = K::Choice(&["256", "1024", "4096", "16384"]), effect = CACHE_LIMIT)]
    pub cache_mb: i32,
}

/// Offered settings that are not a field of their own; read and changed in [`value_of_special`] and
/// [`set_special`].
pub(crate) const SPECIAL_SPECS: &[(&str, K)] = &[
    ("altMaxBitRate", K::Choice(&["0", "320", "192", "128", "96"])),
    ("eqLayout", K::Choice(&["5", "10", "15", "31"])),
];

const SERVERS: Custom<Vec<SavedServer>> = Custom {
    // An unreadable list, or a server without an id, loses the whole list.
    load: |t, _| {
        t.and_then(|json| serde_json::from_str::<Value>(json).ok())
            .and_then(|v| v.as_array().map(|a| a.iter().map(server_from).collect::<Option<Vec<_>>>()))
            .flatten()
            .unwrap_or_default()
    },
    save: |s| Value::Array(s.iter().map(server_json).collect()).to_string(),
    set: None,
    show: None,
};

/// `{"login":…,"paid":[…],"monthly":…}`; the default when unreadable.
const SUPPORT: Custom<Supporter> = Custom {
    load: |t, d| t.and_then(|j| serde_json::from_str::<Value>(j).ok()).and_then(|v| supporter_from(&v)).unwrap_or(d),
    save: |s| serde_json::json!({ "login": s.login, "paid": s.paid, "monthly": s.monthly, "ends": s.ends }).to_string(),
    // Set by name only by the test bridge, in the stored form.
    set: Some(|t| serde_json::from_str::<Value>(t).ok().and_then(|v| supporter_from(&v))),
    show: None,
};

fn supporter_from(v: &Value) -> Option<Supporter> {
    Some(Supporter {
        login: v.get("login")?.as_str()?.to_string(),
        paid: v.get("paid")?.as_array()?.iter().map(Value::as_i64).collect::<Option<_>>()?,
        monthly: v.get("monthly")?.as_bool()?,
        // Missing in what builds before it stored.
        ends: v.get("ends").and_then(Value::as_i64),
    })
}

/// "kind:freq:gain:q:channel" per band, bands joined by ';'.
const BANDS: Custom<Vec<SoundBand>> = Custom { load: |t, d| t.and_then(decode_bands).unwrap_or(d), save: |b| encode_bands(b), set: None, show: None };

/// The graphic sliders, comma-separated; anything but a valid layout loads as the default.
const GRAPHIC: Custom<Vec<f32>> = Custom { load: |t, d| t.and_then(decode_graphic).unwrap_or(d), save: |g| encode_floats(g), set: Some(decode_graphic), show: Some(|g| encode_floats(g)) };

/// A headphone correction's target, comma-separated, one value per grid point, or empty.
const TARGET: Custom<Vec<f32>> = Custom { load: |t, d| t.map_or(d, decode_target), save: |g| encode_floats(g), set: None, show: None };

fn encode_floats(g: &[f32]) -> String {
    g.iter().map(|v| kotlin_float(*v)).collect::<Vec<_>>().join(",")
}

/// A target from its text; empty when invalid.
pub(crate) fn decode_target(s: &str) -> Vec<f32> {
    let g: Option<Vec<f32>> = s.split(',').map(float).collect();
    g.filter(|g| g.len() == nori_player::graphic::TARGET_POINTS && g.iter().all(|v| v.is_finite())).unwrap_or_default()
}

/// Graphic sliders from their text: one number per band of a valid layout, held to the gain range.
pub(crate) fn decode_graphic(s: &str) -> Option<Vec<f32>> {
    let g: Vec<f32> = s.split(',').map(|v| float(v).map(|v| EQ_RANGES.gain.hold(v))).collect::<Option<_>>()?;
    nori_player::graphic::LAYOUTS.contains(&g.len()).then_some(g)
}

/// Volume boost limit, dB.
const VOLUME_BOOST_MAX: f32 = nori_player::dsp::VOLUME_BOOST_MAX_DB as f32;

/// The stored ranking, completed with any service it does not name.
const LYRICS_ORDER: Custom<Vec<LyricsService>> = Custom {
    load: |t, _| lyrics_sources::complete_order(&lyrics_sources::stored_or(t.unwrap_or_default(), lyrics_sources::default_order())),
    save: |o| lyrics_sources::to_names(o),
    set: Some(|v| Some(lyrics_sources::complete_order(&lyrics_sources::parse(v)))),
    show: Some(|o| lyrics_sources::to_names(o)),
};

const LYRICS_ON: Custom<Vec<LyricsService>> = Custom { load: |t, d| match t {
        Some(t) => lyrics_sources::stored_or(t, d),
        None => d,
    }, save: |o| lyrics_sources::to_names(o), set: None, show: None };

/// The playlists pinned in stored settings, as they were before pins were Home sections: one per line as
/// each key's text, empty lines dropped. A line without a profile is one pinned before pins named their
/// profile ([`pins_of_every_profile`]).
fn stored_pins(raw: &HashMap<String, PrefValue>) -> Vec<nori_model::ItemKey> {
    let Some(PrefValue::Text { v }) = raw.get("pinnedPlaylists") else { return Vec::new() };
    v.split('\n').filter(|p| !p.is_empty()).map(nori_model::ItemKey::from_text).collect()
}

/// The app's Home rows in stored settings, as they were before each profile kept its own Home: those
/// stored, or every row for settings stored before Home's rows were, as that install has always shown them.
fn stored_home_rows(raw: &HashMap<String, PrefValue>) -> Vec<HomeRow> {
    match raw.get("homeRows") {
        Some(PrefValue::Text { v }) => v.split(',').filter_map(|name| HomeRow::named(name.trim())).collect(),
        _ if raw.is_empty() => HomeRow::FRESH.to_vec(),
        _ => HomeRow::every().to_vec(),
    }
}

/// `pins` with each pinned before pins named their profile (by its id alone, so it pinned the playlist of
/// that id in every profile) pinned in each saved profile: what it pinned before. A group among them is
/// one a merged profile just became ([`grouped`]), which keeps the playlists of nori's own it had.
fn pins_of_every_profile(pins: Vec<nori_model::ItemKey>, servers: &[SavedServer]) -> Vec<nori_model::ItemKey> {
    let mut kept: Vec<nori_model::ItemKey> = Vec::new();
    for pin in pins {
        let each: Vec<nori_model::ItemKey> = match pin.source {
            Some(_) => vec![pin],
            None => servers.iter().map(|s| nori_model::ItemKey { source: Some(s.id.clone()), id: pin.id.clone() }).collect(),
        };
        kept.extend(each.into_iter().filter(|k| !kept.contains(k)).collect::<Vec<_>>());
    }
    kept
}

/// A JSON object of strings; empty when unreadable.
const LIST_PREFS: Custom<HashMap<String, String>> = Custom {
    load: |t, _| t.and_then(|j| serde_json::from_str::<Value>(j).ok()).and_then(|v| string_map(&v)).unwrap_or_default(),
    save: |m| serde_json::to_string(m).unwrap_or_else(|_| "{}".to_string()),
    set: None,
    show: None,
};

/// The part of the settings a sound profile remembers.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundSettings {
    pub eq_enabled: bool,
    pub eq_bands: Vec<SoundBand>,
    pub eq_mode: EqMode,
    pub eq_graphic: Vec<f32>,
    pub eq_graphic_target: Vec<f32>,
    pub eq_preamp_db: Option<f32>,
    pub balance: f32,
    pub mono: bool,
    /// No processing on this output.
    pub bypass: bool,
    pub limiter: bool,
    pub limiter_threshold_db: f32,
    pub effects: SoundEffects,
    pub hi_res: bool,
    pub max_rate: MaxRate,
    pub bit_perfect: bool,
}

/// The effects besides the equalizer.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundEffects {
    pub headphone: HeadphoneSound,
    pub volume_boost_db: f32,
    pub compressor: Option<CompressorPreset>,
}

impl Default for SoundEffects {
    fn default() -> Self {
        StoredPrefs::default().effects()
    }
}

impl SoundEffects {
    /// Whether any effect alters the samples.
    pub fn on(&self) -> bool {
        self.player().on() || self.headphone.crossfeed_db() > 0.0
    }

    /// The chain's effects (crossfeed is the equalizer's, [`HeadphoneSound::crossfeed_db`]).
    pub fn player(&self) -> nori_player::dsp::Effects {
        nori_player::dsp::Effects {
            compressor: self.compressor.map(CompressorPreset::settings),
            virtualizer: self.headphone.virtualizer() as f64,
            boost_db: self.volume_boost_db as f64,
        }
    }
}

impl StoredPrefs {
    /// Whether the sound chain is needed (anything that alters samples is on and the output is not
    /// bypassed). Audio offload is off while it is.
    pub fn sound_chain_on(&self) -> bool {
        !self.sound_bypass && nori_player::policy::sound_on(self.eq_enabled, self.headphone.crossfeed_db(), self.balance, self.mono, self.limiter, self.effects().on())
    }

    /// How songs are leveled (`nori_player::gain`).
    pub fn gain_prefs(&self) -> nori_player::gain::GainPrefs {
        nori_player::gain::GainPrefs { mode: self.replay_gain, target_lufs: self.level.lufs() }
    }

    /// What the transition planner reads from the settings (`nori_automix::planner::Planner`): AutoMix
    /// with every part of it on, and mixes up to [`AUTO_MIX_MAX_S`].
    pub fn transition_prefs(&self) -> TransitionPrefs {
        TransitionPrefs {
            auto_mix: self.auto_mix.on(),
            crossfade_s: self.crossfade_sec,
            auto_mix_max_s: self.auto_mix.style().longest_s(),
            beat_match: true,
            max_tempo_change_pct: self.auto_mix.style().tempo_pct(),
            bass_swap: true,
            filter_effects: true,
            keep_pitch: true,
            keep_albums: self.crossfade_keep_albums,
            // AutoMix skips its loudness matching under volume leveling.
            replay_gain: self.replay_gain != GainMode::Off,
            style: self.auto_mix.style(),
        }
    }

    /// The profile in use; None before a login.
    pub fn active_server(&self) -> Option<&SavedServer> {
        self.servers.iter().find(|s| s.id == self.active_server_id)
    }
}

/// A failed sound edit. Messages are for the log.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
#[cfg_attr(feature = "ffi", uniffi(flat_error))]
pub enum SoundError {
    #[error("no filters in the preset")]
    NoFilters,
    #[error("database: {0}")]
    Db(String),
}

impl From<rusqlite::Error> for SoundError {
    fn from(e: rusqlite::Error) -> Self {
        SoundError::Db(nori_model::sqlite_reason(&e))
    }
}

impl From<nori_model::CoreError> for SoundError {
    fn from(e: nori_model::CoreError) -> Self {
        match e {
            nori_model::CoreError::Db { reason } => SoundError::Db(reason),
            _ => SoundError::Db(e.to_string()),
        }
    }
}

/// The parametric equalizer's bands before it started with none: flat peaking filters an octave apart.
/// Settings stored then hold them while untouched.
fn ten_flat_bands() -> Vec<SoundBand> {
    [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0]
        .into_iter()
        .map(|freq| SoundBand { kind: EqKind::Peaking, freq, gain_db: 0.0, q: 1.41, channel: BandChannel::Both })
        .collect()
}

/// Reads a band list ("kind:freq:gain:q[:channel]" joined by ';'). Unreadable bands are dropped; None
/// when none is left.
pub(crate) fn decode_bands(s: &str) -> Option<Vec<SoundBand>> {
    let bands: Vec<SoundBand> = s
        .split(';')
        .filter_map(|b| {
            let p: Vec<&str> = b.split(':').collect();
            if p.len() < 4 {
                return None;
            }
            let kind = EqKind::nth(p[0].parse().ok()?)?;
            let channel = match p.get(4) {
                Some(c) => BandChannel::nth(c.parse().ok()?)?,
                None => BandChannel::Both,
            };
            Some(SoundBand { kind, freq: float(p[1])?, gain_db: float(p[2])?, q: float(p[3])?, channel })
        })
        .collect();
    (!bands.is_empty()).then_some(bands)
}

pub fn encode_bands(bands: &[SoundBand]) -> String {
    let each: Vec<String> =
        bands.iter().map(|b| format!("{}:{}:{}:{}:{}", b.kind as i32, kotlin_float(b.freq), kotlin_float(b.gain_db), kotlin_float(b.q), b.channel as i32)).collect();
    each.join(";")
}

fn float(s: &str) -> Option<f32> {
    s.trim().parse().ok()
}

/// A float formatted as Kotlin's `toString` ("1000.0", "1.41", "1.0E-5"), the stored format.
pub(crate) fn kotlin_float(v: f32) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let a = v.abs();
    if a == 0.0 || (1e-3..1e7).contains(&a) {
        let s = v.to_string();
        if s.contains('.') { s } else { format!("{s}.0") }
    } else {
        let s = format!("{v:e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        if m.contains('.') { format!("{m}E{e}") } else { format!("{m}.0E{e}") }
    }
}

fn opt_bool(o: &Map<String, Value>, k: &str) -> bool {
    o.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_f64(o: &Map<String, Value>, k: &str, fallback: f64) -> f64 {
    o.get(k).and_then(Value::as_f64).unwrap_or(fallback)
}

/// A sound profile's compressor: its choice, or the switch and preset stored before.
fn compressor_in(o: &Map<String, Value>) -> Option<CompressorPreset> {
    match o.get("compressor") {
        Some(Value::Bool(on)) => on.then(|| CompressorPreset::nth(opt_i32(o, "compressorPreset")).unwrap_or(CompressorPreset::Light)),
        v => v.and_then(Value::as_i64).and_then(|i| <Option<CompressorPreset>>::nth(i as i32)).flatten(),
    }
}

fn opt_i32(o: &Map<String, Value>, k: &str) -> i32 {
    o.get(k).and_then(Value::as_i64).map_or(0, |i| i as i32)
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn opt_string(o: &Map<String, Value>, k: &str) -> String {
    o.get(k).map(text).unwrap_or_default()
}

fn string_map(v: &Value) -> Option<HashMap<String, String>> {
    Some(v.as_object()?.iter().map(|(k, v)| (k.clone(), text(v))).collect())
}

/// Reads a sound profile's JSON; None when it is not one. Missing fields take their defaults; a profile
/// saved before 0.6.3 is read in the new form ([`migrate_sound`]).
pub fn sound_from(json: &str) -> Option<SoundSettings> {
    let v: Value = serde_json::from_str(json).ok()?;
    let o = v.as_object()?;
    // A present pre-amp must be a number.
    let eq_preamp_db = match o.get("eqPreampDb") {
        Some(v) => Some(v.as_f64()? as f32),
        None => None,
    };
    let d = SoundEffects::default();
    let mut s = SoundSettings {
        eq_enabled: opt_bool(o, "eqEnabled"),
        eq_bands: decode_bands(&opt_string(o, "eqBands")).unwrap_or_default(),
        eq_mode: EqMode::nth(opt_i32(o, "eqMode")).unwrap_or(EqMode::Parametric),
        eq_graphic: decode_graphic(&opt_string(o, "eqGraphic")).unwrap_or_else(|| vec![0.0; 10]),
        eq_graphic_target: decode_target(&opt_string(o, "eqGraphicTarget")),
        eq_preamp_db,
        balance: opt_f64(o, "balance", 0.0) as f32,
        bypass: opt_bool(o, "bypass"),
        mono: opt_bool(o, "mono"),
        limiter: opt_bool(o, "limiter"),
        limiter_threshold_db: opt_f64(o, "limiterThresholdDb", -1.0) as f32,
        effects: SoundEffects {
            headphone: HeadphoneSound::nth(opt_i32(o, "headphoneSound")).unwrap_or(d.headphone),
            volume_boost_db: opt_f64(o, "volumeBoostDb", d.volume_boost_db as f64) as f32,
            compressor: compressor_in(o),
        }
        .held(),
        hi_res: opt_bool(o, "hiRes"),
        max_rate: MaxRate::nth(opt_i32(o, "maxRate")).unwrap_or(MaxRate::Auto),
        bit_perfect: opt_bool(o, "bitPerfect"),
    };
    if LEGACY_KEYS.iter().any(|k| o.contains_key(*k)) {
        migrate_sound(o, &mut s);
    }
    Some(s)
}

pub fn sound_json(s: &SoundSettings) -> String {
    let mut o = Map::new();
    o.insert("eqEnabled".into(), s.eq_enabled.into());
    o.insert("eqBands".into(), encode_bands(&s.eq_bands).into());
    if let Some(p) = s.eq_preamp_db {
        o.insert("eqPreampDb".into(), (p as f64).into());
    }
    o.insert("balance".into(), (s.balance as f64).into());
    if s.bypass {
        o.insert("bypass".into(), true.into());
    }
    o.insert("mono".into(), s.mono.into());
    o.insert("limiter".into(), s.limiter.into());
    o.insert("limiterThresholdDb".into(), (s.limiter_threshold_db as f64).into());
    o.insert("eqMode".into(), s.eq_mode.ordinal().into());
    o.insert("eqGraphic".into(), s.eq_graphic.iter().map(|v| kotlin_float(*v)).collect::<Vec<_>>().join(",").into());
    if !s.eq_graphic_target.is_empty() {
        o.insert("eqGraphicTarget".into(), encode_floats(&s.eq_graphic_target).into());
    }
    let e = &s.effects;
    o.insert("headphoneSound".into(), e.headphone.ordinal().into());
    o.insert("volumeBoostDb".into(), (e.volume_boost_db as f64).into());
    o.insert("compressor".into(), e.compressor.ordinal().into());
    o.insert("hiRes".into(), s.hi_res.into());
    o.insert("maxRate".into(), s.max_rate.ordinal().into());
    o.insert("bitPerfect".into(), s.bit_perfect.into());
    Value::Object(o).to_string()
}

/// Keys of the settings 0.6.3 removed or merged. Settings or a sound profile holding any is from before
/// it: read once in the new form ([`migrate`]), then stored without them.
pub(crate) const LEGACY_KEYS: &[&str] = &[
    "preampDb", "gainBoostDb", "untaggedGainDb", "gainMeasured", "loudnessTarget", "loudness", "loudnessRefPhon", "bassBoostDb", "virtualizer",
    "crossfeedDb", "crossfeedHz", "compThresholdDb", "compRatio", "compAttackMs", "compReleaseMs", "compMakeupDb", "compKneeDb", "expander",
    "expThresholdDb", "expRatio", "expAttackMs", "expReleaseMs", "crossfadeCurve", "crossfadeInSec", "crossfadeOutSec",
    "autoMixMaxS", "autoMixBeatMatch", "autoMixMaxTempoPct", "autoMixKeepPitch", "autoMixBassSwap", "autoMixFilters", "autoMixEchoOut",
    "autoMixBeatsMobileData", "downloadBeats", "coverColors", "playerColours", "albumColours", "artistColours", "softSleeve", "favouriteNotice",
    "uiScale", "reduceMotion", "einkScreen", "animateAnyway", "lyricsPrefetch", "skipOnError", "playlistDescriptions", "hideImportNotes",
    "liveSearchDelayMs", "scrobblePercent", "parallelDownloads", "precacheWifi", "precacheMobile", "coversAhead",
];

/// Whether stored settings are from before 0.6.3 ([`LEGACY_KEYS`]).
pub(crate) fn legacy(raw: &HashMap<String, PrefValue>) -> bool {
    LEGACY_KEYS.iter().any(|k| raw.contains_key(*k))
}

/// Whether a sound profile's JSON is from before 0.6.3.
pub(crate) fn legacy_profile(json: &str) -> bool {
    serde_json::from_str::<Value>(json).ok().and_then(|v| v.as_object().map(|o| LEGACY_KEYS.iter().any(|k| o.contains_key(*k)))).unwrap_or(false)
}

/// Old values, from stored settings or a sound profile's JSON; a value of another kind reads as missing.
trait Old {
    fn flag(&self, key: &str) -> Option<bool>;
    fn number(&self, key: &str) -> Option<f32>;
}

impl Old for HashMap<String, PrefValue> {
    fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            PrefValue::Flag { v } => Some(*v),
            _ => None,
        }
    }

    fn number(&self, key: &str) -> Option<f32> {
        match self.get(key)? {
            PrefValue::Number { v } => Some(*v as f32),
            PrefValue::Decimal { v } => Some(*v),
            _ => None,
        }
    }
}

impl Old for Map<String, Value> {
    fn flag(&self, key: &str) -> Option<bool> {
        self.get(key)?.as_bool()
    }

    fn number(&self, key: &str) -> Option<f32> {
        self.get(key)?.as_f64().map(|v| v as f32)
    }
}

/// Settings stored before 0.6.3 in their new form ([`migrate_sound`] for the sound part): the loudness
/// target as the nearest level, any leveling as automatic, the crossfade as the longer of its fades, the
/// cover color switches as the choice that colors the same places, reduced motion or e-ink as the motion,
/// and playlist descriptions as playlist notes.
fn migrate(raw: &HashMap<String, PrefValue>, p: &mut StoredPrefs) {
    if let Some(lufs) = raw.number("loudnessTarget") {
        p.level = Level::nearest(lufs);
    }
    if p.crossfade_sec > 0 {
        let side = |k: &str| raw.number(k).map_or(0, |s| s as i32).clamp(0, 12);
        let part = |s: i32| if s > 0 { s.min(p.crossfade_sec) } else { p.crossfade_sec };
        p.crossfade_sec = part(side("crossfadeInSec")).max(part(side("crossfadeOutSec")));
    }
    let on = |k: &str, d: bool| raw.flag(k).unwrap_or(d);
    p.motion = if on("einkScreen", false) {
        Motion::Eink
    } else if on("reduceMotion", false) {
        Motion::Reduced
    } else {
        Motion::Full
    };
    p.playlist_notes = on("playlistDescriptions", true);
    if p.replay_gain != GainMode::Off {
        p.replay_gain = GainMode::Auto;
    }
    let mut sound = p.sound();
    migrate_sound(raw, &mut sound);
    *p = p.clone().with_sound(sound);
}

/// The sound part of settings or a profile stored before 0.6.3 in its new form: crossfeed as the natural
/// headphone sound and the virtualizer as the wide one, the compressor's controls as the nearest preset,
/// and bass boost as the equalizer's bass shelf at the same strength.
fn migrate_sound(old: &impl Old, s: &mut SoundSettings) {
    s.effects.headphone = if old.number("virtualizer").is_some_and(|v| v > 0.0) {
        HeadphoneSound::Wide
    } else if old.number("crossfeedDb").is_some_and(|v| v > 0.0) {
        HeadphoneSound::Natural
    } else {
        HeadphoneSound::Off
    };
    // Unset controls had the defaults of the time.
    let knob = |k: &str, d: f64| old.number(k).map_or(d, |v| v as f64);
    let knobs = nori_player::compressor::CompressorSettings {
        threshold_db: knob("compThresholdDb", -20.0),
        ratio: knob("compRatio", 3.0),
        attack_ms: knob("compAttackMs", 10.0),
        release_ms: knob("compReleaseMs", 180.0),
        makeup_db: knob("compMakeupDb", 4.5),
        knee_db: knob("compKneeDb", 6.0),
    };
    if s.effects.compressor.is_some() {
        s.effects.compressor = Some(CompressorPreset::nearest(knobs));
    }
    if let Some(db) = old.number("bassBoostDb").filter(|db| *db >= 0.25) {
        *s = with_bass_boost(s.clone(), db.min(12.0));
    }
}

/// `s` with the bass boost preset's shelf (`nori_player::dsp::bass_shelf`) at `db` added to the
/// equalizer in use and the equalizer on; one that was off starts from flat.
fn with_bass_boost(s: SoundSettings, db: f32) -> SoundSettings {
    let shelf = nori_player::dsp::bass_shelf(db);
    // A pre-amp of the user's own makes room for the boost.
    let eq_preamp_db = if s.eq_enabled { s.eq_preamp_db.map(|p| EQ_RANGES.preamp.hold(p - db)) } else { None };
    match s.eq_mode {
        EqMode::Graphic => {
            let count = layout_of(&s);
            let r = EQ_RANGES.gain;
            let boost = nori_player::graphic::sliders_for(&[nori_player::dsp::Band::from(&shelf)], count, r.max as f64);
            let base = if s.eq_enabled { s.eq_graphic.clone() } else { vec![0.0; count] };
            let eq_graphic = base.iter().zip(boost).map(|(g, b)| r.hold(*g + b as f32)).collect();
            SoundSettings { eq_enabled: true, eq_graphic, eq_graphic_target: Vec::new(), eq_preamp_db, ..s }
        }
        EqMode::Parametric => {
            let mut eq_bands = if s.eq_enabled { s.eq_bands.clone() } else { Vec::new() };
            eq_bands.push(band_of(&shelf));
            SoundSettings { eq_enabled: true, eq_bands, eq_preamp_db, ..s }
        }
    }
}

/// One server from the stored list; None without an id.
fn server_from(v: &Value) -> Option<SavedServer> {
    let o = v.as_object()?;
    // Absent in profiles saved before there were kinds.
    let kind = o.get("kind").and_then(Value::as_str);
    let icon = o.get("icon").and_then(Value::as_str).and_then(ProfileIcon::from_id).unwrap_or_default();
    // A picture shows only while its file is named, by a plain file name: without one, the letter.
    let own_picture = o.get("ownPicture").and_then(Value::as_str).filter(|n| icon == ProfileIcon::Picture && crate::pictures::plain_picture_name(n)).map(String::from);
    Some(SavedServer {
        id: text(o.get("id")?),
        kind: kind.and_then(ServerKind::from_id).unwrap_or_default(),
        name: opt_string(o, "name"),
        url: opt_string(o, "url"),
        alt_url: opt_string(o, "altUrl"),
        // The built-in YouTube Music's account stayed with it: the plugin signs in again.
        user: if kind == Some(BUILT_IN_YOUTUBE_MUSIC) { String::new() } else { opt_string(o, "user") },
        password: opt_string(o, "password"),
        api_key: opt_string(o, "apiKey"),
        legacy_auth: opt_bool(o, "legacyAuth"),
        headers: o.get("headers").and_then(string_map).unwrap_or_default(),
        allow_self_signed: opt_bool(o, "allowSelfSigned"),
        client_cert: opt_string(o, "clientCert"),
        client_cert_password: opt_string(o, "clientCertPassword"),
        proxy: o.get("proxy").and_then(proxy_from),
        wifi_only: opt_bool(o, "wifiOnly"),
        music_folder_ids: folder_ids(o),
        alt_max_bit_rate: opt_i32(o, "altMaxBitRate"),
        icon: if icon == ProfileIcon::Picture && own_picture.is_none() { ProfileIcon::Letter } else { icon },
        picture: o.get("picture").and_then(Value::as_str).map(String::from),
        own_picture,
        scrobble_off: opt_bool(o, "scrobbleOff"),
        scrobblers: o.get("scrobblers").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(scrobbler_from).collect()),
        library_sections: o.get("librarySections").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter_map(LibrarySection::named).collect()),
        home_sections: o.get("homeSections").and_then(Value::as_array).map(|a| home_sections_from(a)),
        folders: o.get("folders").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(String::from).collect()),
        members: o.get("members").and_then(Value::as_array).filter(|_| kind == Some("group")).map_or_else(Vec::new, |a| a.iter().map(text).collect()),
        hides_sources: kind == Some("group") && opt_bool(o, "hidesSources"),
    })
}

/// A profile's proxy, `{host, port, user, password}`, the last two only with a login; None without a host
/// or a port, or with one its form would refuse (a connection could not be made through it).
fn proxy_from(v: &Value) -> Option<SavedProxy> {
    let o = v.as_object()?;
    let login = o.get("user").map(|user| ProxyLogin { user: text(user), password: opt_string(o, "password") });
    let stored = SavedProxy { host: o.get("host")?.as_str()?.to_string(), port: u16::try_from(o.get("port")?.as_u64()?).ok()?, login };
    let (user, password) = stored.login.clone().map(|l| (l.user, l.password)).unwrap_or_default();
    crate::proxy::proxy_from_form(crate::proxy::proxy_address(Some(stored)), user, password).ok().flatten()
}

fn proxy_json(p: &SavedProxy) -> Value {
    let mut v = serde_json::json!({ "host": p.host, "port": p.port });
    if let Some(l) = &p.login {
        v["user"] = l.user.as_str().into();
        v["password"] = l.password.as_str().into();
    }
    v
}

/// An account of a kind nori no longer has is left out.
fn scrobbler_from(v: &Value) -> Option<SavedScrobbler> {
    let o = v.as_object()?;
    Some(SavedScrobbler {
        id: text(o.get("id")?),
        kind: ScrobblerKind::from_id(o.get("kind")?.as_str()?)?,
        on: opt_bool(o, "on"),
        url: opt_string(o, "url"),
        key: opt_string(o, "key"),
        secret: opt_string(o, "secret"),
        session: opt_string(o, "session"),
        user: opt_string(o, "user"),
    })
}

fn scrobbler_json(s: &SavedScrobbler) -> Value {
    serde_json::json!({ "id": s.id, "kind": s.kind.id(), "on": s.on, "url": s.url, "key": s.key, "secret": s.secret, "session": s.session, "user": s.user })
}

/// `musicFolderIds`, or the one `musicFolderId` stored before a server could show several.
fn folder_ids(o: &Map<String, Value>) -> Vec<String> {
    match o.get("musicFolderIds").and_then(Value::as_array) {
        Some(ids) => ids.iter().map(text).collect(),
        None => Some(opt_string(o, "musicFolderId")).filter(|id| !id.is_empty()).into_iter().collect(),
    }
}

fn server_json(s: &SavedServer) -> Value {
    let mut v = serde_json::json!({
        "id": s.id, "kind": s.kind.id(), "name": s.name, "url": s.url, "altUrl": s.alt_url, "user": s.user, "password": s.password,
        "apiKey": s.api_key, "legacyAuth": s.legacy_auth, "headers": s.headers, "allowSelfSigned": s.allow_self_signed,
        "clientCert": s.client_cert, "clientCertPassword": s.client_cert_password, "wifiOnly": s.wifi_only,
        "musicFolderIds": s.music_folder_ids, "altMaxBitRate": s.alt_max_bit_rate, "icon": s.icon.id(),
    });
    if let Some(p) = &s.picture {
        v["picture"] = p.as_str().into();
    }
    if let Some(p) = &s.own_picture {
        v["ownPicture"] = p.as_str().into();
    }
    if let Some(p) = &s.proxy {
        v["proxy"] = proxy_json(p);
    }
    if s.scrobble_off {
        v["scrobbleOff"] = true.into();
    }
    if !s.scrobblers.is_empty() {
        v["scrobblers"] = s.scrobblers.iter().map(scrobbler_json).collect();
    }
    if !s.folders.is_empty() {
        v["folders"] = s.folders.clone().into();
    }
    if let Some(list) = &s.library_sections {
        v["librarySections"] = list.iter().map(|x| x.name()).collect::<Vec<_>>().into();
    }
    // Always stored, null for the usual Home: a profile without it was saved before profiles kept one.
    v["homeSections"] = s.home_sections.as_ref().map_or(Value::Null, |list| list.iter().map(home_section_json).collect());
    if s.is_group() {
        v["members"] = s.members.clone().into();
    }
    if s.is_group() && s.hides_sources {
        v["hidesSources"] = true.into();
    }
    v
}

/// The profiles that merged other profiles in as their sources, before groups were (1.2.1): each with its
/// sources' ids, in order.
fn merged_profiles(raw: &HashMap<String, PrefValue>) -> Vec<(String, Vec<String>)> {
    let Some(PrefValue::Text { v }) = raw.get("servers") else { return Vec::new() };
    let Ok(Value::Array(servers)) = serde_json::from_str::<Value>(v) else { return Vec::new() };
    servers
        .iter()
        .filter_map(|s| {
            let id = text(s.get("id")?);
            let sources: Vec<String> = s.get("sources")?.as_array()?.iter().map(text).filter(|x| *x != id).collect();
            (!sources.is_empty()).then_some((id, sources))
        })
        .collect()
}

/// Whether stored settings hold a profile that merged others in as its sources (1.2.1), which loads as a
/// group ([`grouped`]).
pub(crate) fn merged(raw: &HashMap<String, PrefValue>) -> bool {
    !merged_profiles(raw).is_empty()
}

/// The ids of the profiles that merged others in as their sources (1.2.1).
pub(crate) fn merged_ids(raw: &HashMap<String, PrefValue>) -> Vec<String> {
    merged_profiles(raw).into_iter().map(|(id, _)| id).collect()
}

/// What a jam guest's profile signed in with. Jams are gone: a profile a version that had them saved for
/// one is dropped as the settings open.
const JAM_GUEST_KEY: &str = "nori-jam-";

/// The app value that kept the profile open before a jam was joined.
pub(crate) const BEFORE_JAM: &str = "host.beforeJam";

/// Drops the jam guests' profiles from `prefs`; the profile open before the jam (`before`) opens in place
/// of one that was open, else the first saved. The dropped profiles' ids.
pub(crate) fn jam_guests_dropped(prefs: &mut StoredPrefs, before: Option<&str>) -> Vec<String> {
    let (guests, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut prefs.servers).into_iter().partition(|s| s.api_key.starts_with(JAM_GUEST_KEY));
    prefs.servers = kept;
    if guests.iter().any(|g| g.id == prefs.active_server_id) {
        let opens = before.filter(|id| prefs.servers.iter().any(|s| s.id == *id)).or_else(|| prefs.servers.first().map(|s| s.id.as_str()));
        prefs.active_server_id = opens.unwrap_or_default().to_string();
    }
    guests.into_iter().map(|g| g.id).collect()
}

/// The id of the group made of profile `id` and the sources it merged in (1.2.1).
pub fn group_of_merged(id: &str) -> String {
    format!("{id}-group")
}

/// Each profile that merged others in as its sources (1.2.1, `merges`) as a group marked as it was,
/// before it in the list, holding it and then its sources; the profile stands alone again. The name is
/// the group's now, and the profile is called by its account (a profile without a name gives the group
/// its members' names, [`member_label`]). Every play in the merged profile went to its scrobbling
/// accounts, so each source takes those it lacks. The group is in use where the profile was.
fn grouped(p: &mut StoredPrefs, merges: &[(String, Vec<String>)]) {
    for (id, sources) in merges {
        let Some(at) = p.servers.iter().position(|s| s.id == *id) else { continue };
        let group_id = group_of_merged(id);
        if p.servers.iter().any(|s| s.id == group_id) {
            continue;
        }
        let members: Vec<String> = std::iter::once(id.clone()).chain(sources.iter().filter(|s| p.servers.iter().any(|x| x.id == **s)).cloned()).collect();
        let name = match p.servers[at].name.trim().is_empty() {
            true => {
                let saved: Vec<SavedServer> = members.iter().filter_map(|m| p.servers.iter().find(|s| s.id == *m).cloned()).collect();
                saved.iter().map(|s| member_label_in(&saved, s)).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ")
            }
            false => std::mem::take(&mut p.servers[at].name),
        };
        let accounts = p.servers[at].scrobblers.clone();
        for source in p.servers.iter_mut().filter(|s| s.id != *id && members.contains(&s.id)) {
            let lacking: Vec<SavedScrobbler> = accounts.iter().filter(|a| !source.scrobblers.iter().any(|own| own.id == a.id)).cloned().collect();
            source.scrobblers.extend(lacking);
        }
        let group = SavedServer { id: group_id.clone(), kind: ServerKind::Group, name, icon: p.servers[at].icon, members, ..SavedServer::default() };
        p.servers.insert(at, group);
        if p.active_server_id == *id {
            p.active_server_id = group_id;
        }
    }
}

/// The settings from what is stored: defaults for missing or mistyped values, ranges enforced.
pub fn load(raw: &HashMap<String, PrefValue>) -> StoredPrefs {
    let r = Raw(raw);
    let mut p = StoredPrefs::default();
    for row in ROWS {
        (row.load)(&mut p, &r);
    }
    // Title cannot be hidden: a stored list without it gets it back first.
    title_kept(&mut p.song_columns, SongColumn::Title);
    title_kept(&mut p.album_columns, AlbumColumn::Title);
    title_kept(&mut p.playlist_columns, PlaylistColumn::Title);
    // AutoMix, the compressor and autofill were each a switch, the last two with a pick of their own.
    if let Some(PrefValue::Flag { v }) = raw.get("autoMix") {
        p.auto_mix = if *v { AutoMixMode::Smooth } else { AutoMixMode::Off };
    }
    if let Some(PrefValue::Flag { v }) = raw.get("compressor") {
        p.compressor = v.then(|| r.get::<i32>("compressorPreset").and_then(CompressorPreset::nth).unwrap_or(CompressorPreset::Light));
    }
    if let Some(PrefValue::Flag { v }) = raw.get("autoFill") {
        p.auto_fill = v.then(|| r.get::<i32>("autoFillKind").and_then(AutoFillKind::nth).unwrap_or(AutoFillKind::Songs));
    }
    if let Some(PrefValue::Flag { v: jam }) = raw.get("jam") {
        let remote = matches!(raw.get("remoteControl"), Some(PrefValue::Flag { v: true }));
        p.remote_control = remote || *jam;
    }
    if !raw.contains_key(EQ_MODE_KEY) && parametric_set_up(&p) {
        p.eq_mode = EqMode::Parametric;
    }
    if legacy(raw) {
        migrate(raw, &mut p);
    }
    migrate_picks(raw, &mut p);
    migrate_pure_black(raw, &mut p);
    grouped(&mut p, &merged_profiles(raw));
    // Before each profile had its own: one switch telling every profile's server.
    if let Some(PrefValue::Flag { v: false }) = raw.get(SCROBBLE_KEY) {
        p.servers.iter_mut().for_each(|s| s.scrobble_off = true);
    }
    home_sectioned(&mut p, raw);
    // Old builds saved the automatic screen defaults without recording a listener's choice.
    if !raw.contains_key("dimIdle") {
        if let Some(PrefValue::Number { v }) = raw.get("dimWhenIdle") {
            p.dim_when_idle = match v {
                1 => DimIdle::HalfMinute,
                3 => DimIdle::FiveMinutes,
                _ => DimIdle::Never,
            };
        }
    }
    p
}

/// Whether AutoMix, the compressor or autofill is stored as the switch it was before its choice.
pub(crate) fn switched(raw: &HashMap<String, PrefValue>) -> bool {
    ["autoMix", "compressor", "autoFill"].iter().any(|k| matches!(raw.get(*k), Some(PrefValue::Flag { .. })))
}

pub(crate) fn old_screen_defaults(raw: &HashMap<String, PrefValue>) -> bool {
    raw.contains_key("burnInProtection") || raw.contains_key("dimWhenIdle")
}

/// Keys of the settings that were one pick of combined conditions before each became a set of them.
pub(crate) const PICK_KEYS: &[&str] = &["keepAwake", "hideStatusBar", "hideGestureBar"];

/// Whether stored settings hold any of [`PICK_KEYS`]: read once as sets ([`migrate_picks`]), then stored
/// without them.
pub(crate) fn picked(raw: &HashMap<String, PrefValue>) -> bool {
    PICK_KEYS.iter().any(|k| raw.contains_key(*k))
}

/// The picks of [`PICK_KEYS`] as the sets that hold where they held: "always" as both orientations, and
/// "sideways and charging" as each of them (either now keeps the screen on).
fn migrate_picks(raw: &HashMap<String, PrefValue>, p: &mut StoredPrefs) {
    let old = |k: &str| match raw.get(k) {
        Some(PrefValue::Number { v }) => Some(*v),
        _ => None,
    };
    use AwakeWhen as A;
    use HideBarWhen as H;
    if let Some(v) = old("keepAwake") {
        p.keep_awake = match v {
            1 => vec![A::Sideways],
            2 => vec![A::Charging],
            3 => vec![A::Sideways, A::Charging],
            4 => vec![A::Sideways, A::Upright],
            _ => Vec::new(),
        };
    }
    let bar = |v: i32, d: Vec<H>| match v {
        0 => Vec::new(),
        1 => vec![H::Sideways],
        2 => vec![H::Upright],
        3 => vec![H::Sideways, H::Upright],
        4 => vec![H::Protected],
        _ => d,
    };
    if let Some(v) = old("hideStatusBar") {
        p.hide_status_bar = bar(v, p.hide_status_bar.clone());
    }
}

/// Keys of the settings dropped when Midnight became a theme: pure black (`amoled`) and where covers' colors
/// are worn (`coverColorsOn`, `coverColorsWhere`).
pub(crate) const PURE_BLACK_KEYS: &[&str] = &["amoled", "coverColorsOn", "coverColorsWhere"];

/// Whether stored settings hold any of [`PURE_BLACK_KEYS`]; they are stored without them.
pub(crate) fn pure_black(raw: &HashMap<String, PrefValue>) -> bool {
    PURE_BLACK_KEYS.iter().any(|k| raw.contains_key(*k))
}

/// Pure black with the dark theme is Midnight; with the system's, it stays the system's.
fn migrate_pure_black(raw: &HashMap<String, PrefValue>, p: &mut StoredPrefs) {
    if raw.flag("amoled") == Some(true) && p.theme == ThemeMode::Dark {
        p.theme = ThemeMode::Midnight;
    }
}

/// The equalizer mode's key; absent in settings stored before the graphic equalizer existed.
pub(crate) const EQ_MODE_KEY: &str = "eqMode";

/// The one switch telling every profile's server what plays, before each profile had its own
/// ([`SavedServer::scrobble_off`]): read once, then stored without it.
pub(crate) const SCROBBLE_KEY: &str = "scrobble";

/// Whether settings stored before the graphic equalizer have the parametric one set up (on, a pre-amp,
/// or bands other than the flat defaults); such installs keep it.
pub(crate) fn parametric_set_up(p: &StoredPrefs) -> bool {
    p.eq_enabled || p.eq_preamp_db.is_some() || !(p.eq_bands.is_empty() || p.eq_bands == ten_flat_bands())
}

/// Whether a saved sound profile's JSON has a parametric equalizer set up.
pub(crate) fn profile_parametric(json: &str) -> bool {
    sound_from(json).is_some_and(|s| s.eq_enabled && (!(s.eq_bands.is_empty() || s.eq_bands == ten_flat_bands()) || s.eq_preamp_db.is_some()))
}

/// Everything to write for these settings.
pub fn save(p: &StoredPrefs) -> HashMap<String, PrefValue> {
    let mut put = HashMap::with_capacity(96);
    for row in ROWS {
        (row.save)(p, &mut put);
    }
    put
}

/// The result of a change by name. `server`: the active server's profile changed (the platform
/// reconnects). `effect`: `settings_store`'s effect bits, set once the change is kept.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SettingChange {
    pub prefs: StoredPrefs,
    pub server: bool,
    pub effect: u32,
}

pub(crate) fn row(name: &str) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.name == Some(name))
}

/// Changes one setting by name (settings rows and the test bridge's `tools/app.sh set`). A switch reads
/// "true"/"1" as on; an enum its name or ordinal; an unreadable number keeps the value. None for an
/// unknown name or a refused value, so script typos fail loudly.
pub fn set_by_name(p: &StoredPrefs, name: &str, value: &str) -> Option<SettingChange> {
    let mut n = p.clone();
    let mut server = false;
    // The stored key, kept as an alias.
    let name = if name == "lyricsLrclib" { "lyricsOnline" } else { name };
    match set_special(p, &mut n, &mut server, name, value) {
        Some(done) => done?,
        None => {
            let row = row(name)?;
            (row.set)(&mut n, value)?;
            // Switching on an online lookup switches the master lookups switch on too.
            if row.lookups && on(value) {
                n.third_party_lookups = true;
            }
        }
    }
    Some(SettingChange { prefs: n, server, effect: 0 })
}

/// Changes by name that are not a single table row: None for a table name, else whether the value was
/// taken.
fn set_special(p: &StoredPrefs, n: &mut StoredPrefs, server: &mut bool, name: &str, value: &str) -> Option<Option<()>> {
    let service = |v: &str| {
        let (service, at) = v.split_once(':')?;
        Some((LyricsService::named(service)?, at.trim().to_string()))
    };
    Some(match name {
        // Test bridge: "raw" or "<format>:<kbps>" (e.g. "opus:128").
        "wifiQuality" => match value.split_once(':') {
            Some((format, kbps)) => kbps.parse().ok().map(|bit_rate| n.wifi = SavedQuality { bit_rate, format: format.to_string() }),
            None if value == "raw" => {
                n.wifi = SavedQuality::default();
                Some(())
            }
            None => None,
        },
        // Also switches online lyrics, both ways.
        "thirdPartyLookups" => Some((n.third_party_lookups, n.lyrics_online) = (on(value), on(value))),
        // Test bridge: back to the defaults.
        "lyricsSources" if value.trim().eq_ignore_ascii_case("default") => {
            n.lyrics_order = lyrics_sources::default_order();
            n.lyrics_on = lyrics_sources::default_on();
            Some(())
        }
        // Test bridge: only these services, in this order (`lrclib,unison`).
        "lyricsSources" => {
            let on = lyrics_sources::parse(value);
            let rest = p.lyrics_order.iter().filter(|s| !on.contains(s)).copied();
            n.lyrics_order = on.iter().copied().chain(rest).collect();
            n.lyrics_on = on;
            Some(())
        }
        // A song column shown moved by places, as far as the ends: `TITLE:-1`.
        "columnMove" => moved_by(&p.song_columns, value).map(|columns| n.song_columns = columns),
        // `column:TITLE`: one song column shown (at the end) or not. Title stays.
        _ if name.starts_with("column:") => SongColumn::named(&name["column:".len()..]).map(|c| n.song_columns = song_columns_toggled(p.song_columns.clone(), c, on(value))),
        "albumColumnMove" => moved_by(&p.album_columns, value).map(|columns| n.album_columns = columns),
        _ if name.starts_with("albumColumn:") => AlbumColumn::named(&name["albumColumn:".len()..]).map(|c| n.album_columns = album_columns_toggled(p.album_columns.clone(), c, on(value))),
        "playlistColumnMove" => moved_by(&p.playlist_columns, value).map(|columns| n.playlist_columns = columns),
        _ if name.starts_with("playlistColumn:") => PlaylistColumn::named(&name["playlistColumn:".len()..]).map(|c| n.playlist_columns = playlist_columns_toggled(p.playlist_columns.clone(), c, on(value))),
        // The song, album or playlist columns back to what a new install shows.
        "columnReset" => {
            n.song_columns = SongColumn::FRESH.to_vec();
            Some(())
        }
        "albumColumnReset" => {
            n.album_columns = AlbumColumn::FRESH.to_vec();
            Some(())
        }
        "playlistColumnReset" => {
            n.playlist_columns = PlaylistColumn::FRESH.to_vec();
            Some(())
        }
        // A player control shown moved by places, as far as the ends: `QUEUE:-1`.
        "playerControlMove" => moved_by(&p.player_controls, value).map(|controls| n.player_controls = controls),
        // `playerControl:QUEUE`: one player control shown (at the end) or not.
        _ if name.starts_with("playerControl:") => PlayerControl::named(&name["playerControl:".len()..]).map(|c| n.player_controls = player_controls_toggled(p.player_controls.clone(), c, on(value))),
        // A section of the open profile's Library moved to where another stands: `RADIO:ALBUMS`.
        "librarySectionPlace" => library_edited(n, |list| library_placed(list, value)),
        // `librarySection:RADIO`: one section of the open profile's Library shown (at the end) or not.
        _ if name.starts_with("librarySection:") => LibrarySection::named(&name["librarySection:".len()..]).and_then(|s| library_edited(n, |list| Some(toggled(list, s, on(value))))),
        // One service moved to a rank (drag and drop): `NETEASE:3`.
        "lyricsPlace" => service(value).and_then(|(s, to)| to.parse().ok().map(|to| n.lyrics_order = lyrics_sources::placed(p, s, to))),
        // One service moved by places: `NETEASE:-1`.
        "lyricsMove" => service(value).and_then(|(s, by)| by.parse().ok().map(|by| n.lyrics_order = lyrics_sources::moved(p, s, by))),
        // `lyricsService:NETEASE`: one service on or off. One that needs a key is not switched on without
        // it: the key is given with `lyricsKey:<name>`.
        _ if name.starts_with("lyricsService:") => LyricsService::named(&name["lyricsService:".len()..]).filter(|s| !on(value) || lyrics_sources::can_be_on(p, *s)).map(|s| {
            n.lyrics_on.retain(|x| *x != s);
            if on(value) {
                n.lyrics_on.push(s);
            }
        }),
        // `lyricsKey:PAXSENIX_SPOTIFY`: a service's key, kept and the service switched on; an empty
        // PaxSenix key switches off every service that needs it.
        _ if name.starts_with("lyricsKey:") => LyricsService::named(&name["lyricsKey:".len()..]).filter(|s| s.takes_key()).map(|s| {
            let key = value.trim().to_string();
            if s == LyricsService::BetterLyrics {
                n.better_lyrics_key = key;
            } else if key.is_empty() {
                n.paxsenix_key = key;
                n.lyrics_on.retain(|x| !x.needs_key());
                return;
            } else {
                n.paxsenix_key = key;
            }
            if !n.lyrics_on.contains(&s) {
                n.lyrics_on.push(s);
            }
        }),
        // Graphic band count: the curve redrawn on the new layout, or refitted to the correction.
        "eqLayout" => value.trim().parse::<usize>().ok().filter(|c| nori_player::graphic::LAYOUTS.contains(c)).map(|c| match fit_target(&p.eq_graphic_target, c) {
            Some((sliders, preamp)) => (n.eq_graphic, n.eq_preamp_db) = (sliders, Some(preamp)),
            None => n.eq_graphic = relayout_graphic(&p.eq_graphic, c),
        }),
        // The active server profile's own settings.
        // The active server profile's own settings; `musicFolders` is a value of [`folder_switches`].
        "musicFolders" | "altMaxBitRate" => n.servers.iter_mut().find(|s| s.id == p.active_server_id).map(|s| {
            if name == "musicFolders" {
                s.music_folder_ids = value.split(',').filter(|id| !id.is_empty()).map(str::to_string).collect();
            } else {
                s.alt_max_bit_rate = value.trim().parse::<i32>().map_or(s.alt_max_bit_rate, |v| v.max(0));
            }
            *server = true;
        }),
        _ => return None,
    })
}

/// Values of the [`SPECIAL_SPECS`] settings.
pub(crate) fn value_of_special(p: &StoredPrefs, name: &str) -> Option<String> {
    let server = || p.active_server();
    Some(match name {
        "eqLayout" => p.eq_graphic.len().to_string(),
        "altMaxBitRate" => server().map_or(0, |s| s.alt_max_bit_rate).to_string(),
        _ => return None,
    })
}

/// One music folder's switch: whether the library shows it, and the `musicFolders` value a tap sets.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct FolderSwitch {
    pub on: bool,
    pub tapped: String,
}

/// The switches of a server's `folders` (ids, in its order) for a profile that shows `shown`. Every
/// folder on is stored as none picked, so folders added later show too; the last one on stays on.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn folder_switches(shown: Vec<String>, folders: Vec<String>) -> Vec<FolderSwitch> {
    let on = |id: &String| shown.is_empty() || shown.contains(id);
    let value = |ids: Vec<&String>| if ids.len() == folders.len() { String::new() } else { ids.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(",") };
    let now: Vec<&String> = folders.iter().filter(|id| on(id)).collect();
    folders
        .iter()
        .map(|id| {
            let after: Vec<&String> = folders.iter().filter(|x| on(x) != (*x == id)).collect();
            FolderSwitch { on: on(id), tapped: value(if after.is_empty() { now.clone() } else { after }) }
        })
        .collect()
}

/// A server's display name: its name, or else its address's host.
pub fn label(name: &str, url: &str) -> String {
    if !name.trim().is_empty() {
        return name.to_string();
    }
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or_default().to_string()
}

fn with_bands(s: SoundSettings, eq_bands: Vec<SoundBand>) -> SoundSettings {
    SoundSettings { eq_bands, ..s }
}

fn band_of(b: &nori_model::EqBand) -> SoundBand {
    SoundBand { kind: b.kind, freq: b.freq, gain_db: b.gain_db, q: b.q, channel: BandChannel::Both }
}

/// The graphic layout in use; 10 when the sliders are not a valid layout.
fn layout_of(s: &SoundSettings) -> usize {
    if nori_player::graphic::LAYOUTS.contains(&s.eq_graphic.len()) { s.eq_graphic.len() } else { 10 }
}

/// Graphic sliders for another layout that draw the same curve; unchanged for an invalid `count`.
pub(crate) fn relayout_graphic(sliders: &[f32], count: usize) -> Vec<f32> {
    if !nori_player::graphic::LAYOUTS.contains(&count) {
        return sliders.to_vec();
    }
    let g: Vec<f64> = sliders.iter().map(|v| *v as f64).collect();
    nori_player::graphic::relayout(&g, count).into_iter().map(|v| EQ_RANGES.gain.hold(((v * 10.0).round() / 10.0) as f32)).collect()
}

/// One graphic slider moved, held to the gain range; an index past the end changes nothing. Clears the
/// correction target.
pub fn set_graphic(s: SoundSettings, index: u32, gain_db: f32) -> SoundSettings {
    let mut g = s.eq_graphic.clone();
    match g.get_mut(index as usize) {
        Some(v) => *v = EQ_RANGES.gain.hold(gain_db),
        None => return s,
    }
    SoundSettings { eq_graphic: g, eq_graphic_target: Vec::new(), ..s }
}

/// Sliders of a `count`-band layout fitted to a correction `target`, and the pre-amp that prevents
/// boosting; None without a target.
fn fit_target(target: &[f32], count: usize) -> Option<(Vec<f32>, f32)> {
    let t: Vec<f64> = target.iter().map(|v| *v as f64).collect();
    let fit = nori_player::graphic::fit_target(&t, count, EQ_RANGES.gain.max as f64)?;
    Some((fit.sliders.iter().map(|v| *v as f32).collect(), EQ_RANGES.preamp.hold(fit.preamp_db as f32)))
}

/// A headphone correction (AutoEQ text: a `GraphicEQ:` curve or filters) as a graphic fitting target;
/// None when the text has neither.
pub(crate) fn correction_target(text: &str) -> Option<Vec<f32>> {
    let target = match nori_player::eqfit::parse_graphic(text) {
        Some(points) => nori_player::graphic::target_from_points(&points),
        None => {
            let preset = parse_eq_preset(text.to_string());
            if preset.bands.is_empty() {
                return None;
            }
            let bands: Vec<nori_player::dsp::Band> = preset.bands.iter().map(nori_player::dsp::Band::from).collect();
            nori_player::graphic::target_from_bands(&bands)
        }
    };
    Some(target.iter().map(|v| *v as f32).collect())
}

/// A built-in curve applied to the equalizer in use, which is switched on. A pre-amp of 0 means
/// automatic; "Flat" (no bands) restores the defaults. On the graphic equalizer the sliders take the
/// curve's response and the pre-amp is automatic.
pub fn apply_preset(s: SoundSettings, p: &NamedPreset) -> SoundSettings {
    if s.eq_mode == EqMode::Graphic {
        let bands: Vec<nori_player::dsp::Band> = p.bands.iter().map(nori_player::dsp::Band::from).collect();
        let count = layout_of(&s);
        let r = EQ_RANGES.gain;
        let eq_graphic = nori_player::graphic::sliders_for(&bands, count, r.max as f64).into_iter().map(|v| r.hold(v as f32)).collect();
        return SoundSettings { eq_enabled: true, eq_preamp_db: None, eq_graphic, eq_graphic_target: Vec::new(), ..s };
    }
    let bands: Vec<SoundBand> = p.bands.iter().map(band_of).collect();
    SoundSettings {
        eq_enabled: true,
        eq_preamp_db: (p.preamp_db != 0.0).then_some(p.preamp_db),
        eq_bands: bands,
        ..s
    }
}

/// Imports an AutoEQ / Equalizer APO preset and switches the equalizer on. On the graphic equalizer the
/// sliders are fitted to it; otherwise its filters replace the parametric bands. No filters is
/// [`SoundError::NoFilters`].
pub fn import(s: SoundSettings, text: &str) -> Result<SoundSettings, SoundError> {
    if s.eq_mode == EqMode::Graphic {
        let target = correction_target(text).ok_or(SoundError::NoFilters)?;
        let count = layout_of(&s);
        let (eq_graphic, preamp) = fit_target(&target, count).ok_or(SoundError::NoFilters)?;
        return Ok(SoundSettings { eq_enabled: true, eq_graphic, eq_graphic_target: target, eq_preamp_db: Some(preamp), ..s });
    }
    let preset = parse_eq_preset(text.to_string());
    if preset.bands.is_empty() {
        return Err(SoundError::NoFilters);
    }
    Ok(SoundSettings { eq_enabled: true, eq_mode: EqMode::Parametric, eq_preamp_db: Some(preset.preamp_db), eq_bands: preset.bands.iter().map(band_of).collect(), ..s })
}

/// Appends a flat 1 kHz peak.
pub fn add_band(s: SoundSettings, freq: f32, gain_db: f32) -> SoundSettings {
    let mut bands = s.eq_bands.clone();
    bands.push(SoundBand { kind: EqKind::Peaking, freq, gain_db, q: 1.0, channel: BandChannel::Both });
    with_bands(s, bands)
}

/// Removes a band.
pub fn remove_band(s: SoundSettings, index: u32) -> SoundSettings {
    let bands: Vec<SoundBand> = s.eq_bands.iter().enumerate().filter(|(i, _)| *i != index as usize).map(|(_, b)| *b).collect();
    with_bands(s, bands)
}

/// A control's range; every edit through the core is held inside it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Span {
    pub min: f32,
    pub max: f32,
}

impl Span {
    pub(crate) fn hold(self, v: f32) -> f32 {
        if v.is_nan() { self.min.max(0.0).min(self.max) } else { v.clamp(self.min, self.max) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct EqRanges {
    /// A band's boost or cut, dB.
    pub gain: Span,
    /// The manual equalizer pre-amp, dB.
    pub preamp: Span,
    /// -1 hard left, +1 hard right.
    pub balance: Span,
    /// Limiter ceiling, dB.
    pub limiter: Span,
    /// A band's width (or a shelf's slope).
    pub q: Span,
    /// A band's frequency, Hz.
    pub freq: Span,
}

pub const EQ_RANGES: EqRanges = EqRanges {
    gain: Span { min: -12.0, max: 12.0 },
    preamp: Span { min: -20.0, max: 6.0 },
    balance: Span { min: -1.0, max: 1.0 },
    limiter: Span { min: -12.0, max: 0.0 },
    q: Span { min: 0.2, max: 8.0 },
    freq: Span { min: 20.0, max: 20_000.0 },
};

/// A band's value that can be typed in its editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum BandField {
    Frequency,
    Gain,
    /// The width, or a shelf's slope.
    Q,
}

/// What was typed for a band's `field` ("1.2k", "1200 Hz", "1,2 kHz", "-3", "+3 dB", "0.7"), held in its
/// range and rounded as it is shown: whole hertz (four digits from 1 kHz), tenths of a decibel, hundredths
/// of Q. None when it reads as no number, or carries another field's unit.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn band_typed(field: BandField, text: String) -> Option<f32> {
    let t: String = text
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            ',' => '.',
            '−' => '-',
            c => c,
        })
        .collect();
    let (number, scale) = match field {
        BandField::Frequency => {
            let t = t.strip_suffix("hz").unwrap_or(&t);
            t.strip_suffix('k').map_or((t, 1.0), |n| (n, 1000.0))
        }
        BandField::Gain => (t.strip_suffix("db").unwrap_or(&t), 1.0),
        BandField::Q => (t.as_str(), 1.0),
    };
    // Rust also reads "inf", "nan" and exponents; only a plain decimal number is a value here.
    if !number.chars().any(|c| c.is_ascii_digit()) || !number.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-')) {
        return None;
    }
    let v = number.parse::<f64>().ok()? * scale;
    let r = EQ_RANGES;
    Some(match field {
        BandField::Frequency => {
            let f = r.freq.hold(v as f32) as f64;
            let step = if f < 1000.0 { 1.0 } else { 10f64.powi(f.log10().floor() as i32 - 3) };
            r.freq.hold(((f / step).round() * step) as f32)
        }
        BandField::Gain => r.gain.hold(((v * 10.0).round() / 10.0) as f32),
        BandField::Q => r.q.hold(((v * 100.0).round() / 100.0) as f32),
    })
}

/// Band `b` with `field` set to `value`.
pub fn band_with(b: SoundBand, field: BandField, value: f32) -> SoundBand {
    match field {
        BandField::Frequency => SoundBand { freq: value, ..b },
        BandField::Gain => SoundBand { gain_db: value, ..b },
        BandField::Q => SoundBand { q: value, ..b },
    }
}

/// Editor facts about one `EqKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct BandKindInfo {
    pub uses_gain: bool,
    /// A shelf given by its slope rather than a Q.
    pub slope: bool,
}

/// The equalizer editor's static facts: band kinds in `EqKind` order, and the ranges.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct EqModel {
    pub band_kinds: Vec<BandKindInfo>,
    pub eq_ranges: EqRanges,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn eq_model_get() -> EqModel {
    EqModel {
        band_kinds: EqKind::ALL
            .iter()
            .map(|k| BandKindInfo { uses_gain: k.uses_gain(), slope: matches!(k, EqKind::LowShelfSlope | EqKind::HighShelfSlope) })
            .collect(),
        eq_ranges: EQ_RANGES,
    }
}

/// A band with gain, width and frequency held inside [`EQ_RANGES`].
fn held(b: SoundBand) -> SoundBand {
    let r = EQ_RANGES;
    SoundBand {
        kind: b.kind,
        freq: r.freq.hold(b.freq),
        gain_db: r.gain.hold(b.gain_db),
        q: r.q.hold(b.q),
        channel: b.channel,
    }
}

/// One band changed, held in range; an index past the end changes nothing.
pub fn set_band(s: SoundSettings, index: u32, band: SoundBand) -> SoundSettings {
    let mut bands = s.eq_bands.clone();
    match bands.get_mut(index as usize) {
        Some(b) => *b = held(band),
        None => return s,
    }
    with_bands(s, bands)
}

impl SoundSettings {
    pub fn effective_preamp_db(&self) -> f32 {
        mode_preamp_db(self.eq_enabled, self.eq_preamp_db, self.eq_mode, &self.eq_graphic, &self.eq_bands)
    }
}

/// The pre-amp in effect for the equalizer in use: the manual one, or else automatic; 0 when it is off.
pub fn mode_preamp_db(eq_enabled: bool, eq_preamp_db: Option<f32>, mode: EqMode, graphic: &[f32], bands: &[SoundBand]) -> f32 {
    match mode {
        EqMode::Graphic => effective_preamp_db(eq_enabled, eq_preamp_db, graphic.iter().map(|g| (EqKind::Peaking, *g))),
        EqMode::Parametric => effective_preamp_db(eq_enabled, eq_preamp_db, bands.iter().map(|b| (b.kind, b.gain_db))),
    }
}

/// The pre-amp in effect from the equalizer's parts: on or off, the manual pre-amp (None for
/// automatic) and each band's kind and gain.
fn effective_preamp_db(eq_enabled: bool, eq_preamp_db: Option<f32>, bands: impl IntoIterator<Item = (EqKind, f32)>) -> f32 {
    if !eq_enabled {
        return 0.0;
    }
    eq_preamp_db.unwrap_or_else(|| nori_player::dsp::auto_preamp_db(bands))
}

/// The automatic pre-amp on or off; switched off, the manual pre-amp starts at the current level.
pub fn set_auto_preamp(s: SoundSettings, automatic: bool) -> SoundSettings {
    let eq_preamp_db = if automatic { None } else { Some(EQ_RANGES.preamp.hold(s.effective_preamp_db())) };
    SoundSettings { eq_preamp_db, ..s }
}

/// A level slider on the sound screens (`settings_store::edit_level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum EqLevel {
    Preamp,
    Balance,
    Limiter,
    VolumeBoost,
}

impl EqLevel {
    /// Every level in declaration order; JNI passes the index.
    pub const ALL: [EqLevel; 4] = [EqLevel::Preamp, EqLevel::Balance, EqLevel::Limiter, EqLevel::VolumeBoost];

    pub fn of(self, s: &SoundSettings) -> f32 {
        match self {
            EqLevel::Preamp => s.effective_preamp_db(),
            EqLevel::Balance => s.balance,
            EqLevel::Limiter => s.limiter_threshold_db,
            EqLevel::VolumeBoost => s.effects.volume_boost_db,
        }
    }
}

/// Balance within 0.04 of the centre snaps to 0.
pub(crate) fn balance_snap(v: f32) -> f32 {
    if v.abs() < 0.04 { 0.0 } else { v }
}

/// A level set, held in range and snapped ([`balance_snap`]; a volume boost under 0.25 dB is off).
pub fn set_level(s: SoundSettings, level: EqLevel, value: f32) -> SoundSettings {
    let r = EQ_RANGES;
    match level {
        EqLevel::Preamp => SoundSettings { eq_preamp_db: Some(r.preamp.hold(value)), ..s },
        EqLevel::Balance => SoundSettings { balance: balance_snap(r.balance.hold(value)), ..s },
        EqLevel::Limiter => SoundSettings { limiter_threshold_db: r.limiter.hold(value), ..s },
        EqLevel::VolumeBoost => {
            let v = Span { min: 0.0, max: VOLUME_BOOST_MAX }.hold(value);
            SoundSettings { effects: SoundEffects { volume_boost_db: if v < 0.25 { 0.0 } else { v }, ..s.effects }, ..s }
        }
    }
}

/// Why the sound chain is out of the path, so the equalizer screen can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum EqBypass {
    /// Bit-perfect USB output.
    BitPerfect,
    /// This output is set to no processing (`soundBypass`).
    Output,
}
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn eq_bypass(bit_perfect: bool, output: bool) -> Option<EqBypass> {
    if bit_perfect {
        Some(EqBypass::BitPerfect)
    } else if output {
        Some(EqBypass::Output)
    } else {
        None
    }
}

/// The mark a band's label shows after its frequency ("1k L", "63 ↙").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum BandMark {
    None,
    /// One channel only.
    Left,
    Right,
    LowShelf,
    HighShelf,
    /// A notch or pass filter.
    NoGain,
}

/// Channel first, then shelf, then no gain.
pub fn band_mark(kind: i32, channel: i32) -> BandMark {
    let low = kind == EqKind::LowShelf as i32 || kind == EqKind::LowShelfSlope as i32;
    let high = kind == EqKind::HighShelf as i32 || kind == EqKind::HighShelfSlope as i32;
    match channel {
        1 => BandMark::Left,
        2 => BandMark::Right,
        _ if low => BandMark::LowShelf,
        _ if high => BandMark::HighShelf,
        _ if !eq_kind(kind).is_some_and(EqKind::uses_gain) => BandMark::NoGain,
        _ => BandMark::None,
    }
}

/// The saved servers and which one is in use.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ServerList {
    pub servers: Vec<SavedServer>,
    pub active_server_id: String,
}

/// `profile` made active: it replaces the saved one with its id where that one stands, or is appended.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_activated(list: ServerList, profile: SavedServer) -> ServerList {
    let active_server_id = profile.id.clone();
    let mut servers = list.servers;
    match servers.iter_mut().find(|s| s.id == profile.id) {
        Some(saved) => *saved = profile,
        None => servers.push(profile),
    }
    ServerList { servers, active_server_id }
}

/// `checked`, a profile its provider checked, with the icon and picture saved for it now: the user may
/// have changed them while it was checked.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn checked_profile_looks(servers: Vec<SavedServer>, checked: SavedServer) -> SavedServer {
    match servers.into_iter().find(|s| s.id == checked.id) {
        Some(now) => SavedServer { icon: now.icon, own_picture: now.own_picture, ..checked },
        None => checked,
    }
}

/// A saved profile changed in place; an unknown one is not added.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_updated(list: ServerList, profile: SavedServer) -> ServerList {
    let servers = list.servers.into_iter().map(|s| if s.id == profile.id { profile.clone() } else { s }).collect();
    ServerList { servers, ..list }
}

/// A profile or group removed, and from every group's members. Removing the active one activates the
/// first one listed ([`profiles_listed`]), or none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_removed(list: ServerList, id: String) -> ServerList {
    let was_active = list.active_server_id == id;
    let servers: Vec<SavedServer> = list.servers.into_iter().filter(|s| s.id != id).map(|s| group_member_removed(s, id.clone())).collect();
    let active_server_id = if was_active { profiles_listed(servers.clone()).first().map(|s| s.id.clone()).unwrap_or_default() } else { list.active_server_id };
    ServerList { servers, active_server_id }
}

/// Whether the profile in use plays from other profiles once the saved ones are `after`, not `before`:
/// another profile is in use, or it is a group whose members ([`group_members`]) are others, or in
/// another order. A client opens the profile in use again then.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn in_use_remade(before: ServerList, after: ServerList) -> bool {
    let members = |list: &ServerList| {
        let in_use = list.servers.iter().find(|s| s.id == list.active_server_id)?;
        Some(group_members(list.servers.clone(), in_use.clone()).into_iter().map(|m| m.id).collect::<Vec<_>>())
    };
    before.active_server_id != after.active_server_id || members(&before) != members(&after)
}

/// The saved profiles group `group` plays from, in its order: each found once, never a group
/// ([`SavedServer::members`]). Empty for a profile that is no group.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_members(servers: Vec<SavedServer>, group: SavedServer) -> Vec<SavedServer> {
    let mut found: Vec<SavedServer> = Vec::new();
    for id in group.members.iter().filter(|_| group.is_group()) {
        if !found.iter().any(|f| f.id == *id) {
            found.extend(servers.iter().find(|s| s.id == *id && !s.is_group()).cloned());
        }
    }
    found
}

/// The members the line under group `group` names, each as [`member_label`] calls it: its members
/// ([`group_members`]); None when they are what the group is called (a 1.2.1 group without a name of its
/// own, named by its members), so the line would only repeat its name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_line(servers: Vec<SavedServer>, group: SavedServer) -> Option<Vec<SavedServer>> {
    let members = group_members(servers, group.clone());
    let called: Vec<String> = members.iter().map(|m| member_label_in(&members, m)).collect();
    let named = !called.is_empty() && called.iter().all(|c| !c.is_empty()) && called.join(", ") == group.name.trim();
    (!named).then_some(members)
}

/// A new group named `name`, holding the saved profiles `members` in that order, its icon its name's
/// letter.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_new(name: String, members: Vec<String>) -> SavedServer {
    SavedServer { id: new_server_id(), kind: ServerKind::Group, name, members, icon: ProfileIcon::Letter, ..SavedServer::default() }
}

/// The saved profile an item of `source` comes from: the profile in use, `active`, for its own (None),
/// else the saved profile of that id (a member, in a group).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn source_profile(servers: Vec<SavedServer>, active: String, source: Option<String>) -> Option<SavedServer> {
    let id = source.unwrap_or(active);
    servers.into_iter().find(|s| s.id == id)
}

/// What a sign-in is for, which says what is in use after it ([`servers_signed_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SignIn {
    /// From the add form: the profile, or the saved one of the same account, is in use.
    Added,
    /// A saved profile's form saved: it changes in place, and what is in use stays in use.
    Edited,
}

/// `list` once `profile`, just signed in to for `how`, is kept in place of its namesake by id (else
/// last), with what is in use as `how` says. Only a profile added is a switch: saving a profile leaves the
/// one in use in use, playing on.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_signed_in(list: ServerList, profile: SavedServer, how: SignIn) -> ServerList {
    match how {
        SignIn::Added => servers_activated(list, profile),
        SignIn::Edited => {
            let active_server_id = list.active_server_id.clone();
            ServerList { active_server_id, ..servers_activated(list, profile) }
        }
    }
}

/// Whether a change to saved profile `id` reaches the profile in use: it is that profile or one of its
/// members, so the profile in use opens again with it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn in_use_holds(list: ServerList, id: String) -> bool {
    let Some(in_use) = list.servers.iter().find(|s| s.id == list.active_server_id) else { return false };
    in_use.id == id || group_members(list.servers.clone(), in_use.clone()).iter().any(|m| m.id == id)
}

/// What a saved profile's move does to the profile open ([`servers_profile_placed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum InUseAfter {
    /// It stays as it was.
    Same,
    /// The profile moved joined the group open: the session takes it in place, playing on.
    Joined,
    /// It plays from other profiles now ([`in_use_remade`]): it opens again.
    Reopens,
    /// It was a group the move removed: its session closes, then the profile in use now opens.
    Went,
}

/// What saved profile `id` moved, the profiles `before` the move and `after` it, with the groups `gone`
/// removed, does to the profile open.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn in_use_after(before: ServerList, after: ServerList, id: String, gone: Vec<String>) -> InUseAfter {
    if gone.contains(&before.active_server_id) {
        InUseAfter::Went
    } else if !in_use_remade(before.clone(), after) {
        InUseAfter::Same
    } else if in_use_holds(before, id) {
        InUseAfter::Reopens
    } else {
        InUseAfter::Joined
    }
}

/// `group` without member `id`; anything else as it is.
pub fn group_member_removed(mut group: SavedServer, id: String) -> SavedServer {
    group.members.retain(|s| *s != id);
    group
}

/// The saved profiles a profile list or a switcher shows, in their order: the groups and the profiles in
/// no group. A group's members are listed inside it ([`group_members`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profiles_listed(servers: Vec<SavedServer>) -> Vec<SavedServer> {
    servers.iter().filter(|s| s.is_group() || groups_of(&servers, &s.id).next().is_none()).cloned().collect()
}

/// The group saved profile `id` is listed inside; None for a profile in no group, and for a group.
pub fn profile_group(servers: Vec<SavedServer>, id: String) -> Option<SavedServer> {
    groups_of(&servers, &id).next().cloned()
}

/// The groups holding saved profile `id`; a group is never in one.
fn groups_of<'a>(servers: &'a [SavedServer], id: &'a str) -> impl Iterator<Item = &'a SavedServer> {
    let profile = servers.iter().any(|s| s.id == id && !s.is_group());
    servers.iter().filter(move |g| profile && g.is_group() && g.members.iter().any(|m| m == id))
}

/// A row of a profiles page: a saved profile or group, and the group it is listed inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRow {
    pub id: String,
    pub group: Option<String>,
}

/// The rows a profiles page shows, top to bottom: the groups and the profiles in no group
/// ([`profiles_listed`]), and under each group its members ([`group_members`]), a folder's, unless the
/// viewer folded it (`folded`, by id).
pub fn profile_rows(servers: &[SavedServer], folded: &[String]) -> Vec<ProfileRow> {
    let mut rows = Vec::new();
    for s in profiles_listed(servers.to_vec()) {
        let members = if folded.contains(&s.id) { Vec::new() } else { group_members(servers.to_vec(), s.clone()) };
        rows.push(ProfileRow { id: s.id.clone(), group: None });
        rows.extend(members.into_iter().map(|m| ProfileRow { id: m.id, group: Some(s.id.clone()) }));
    }
    rows
}

/// Where a saved profile is put: among a group's members, or among the profiles listed on their own
/// (a group is always one of those).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ProfilePlace {
    /// Into group `group`, before its member `before`; after its members without one.
    Group { group: String, before: Option<String> },
    /// In no group, listed before the listed profile or group `before`; last without one.
    Alone { before: Option<String> },
}

/// `list` with saved profile `id` put at `to`: out of every group it is in, then among the members of the
/// group `to` names, or among the profiles listed. None when nothing moves: it is there already, it isn't
/// saved, the group to go into isn't, or it is a group told to go into one. What is in use stays in use.
fn profile_moved(list: &ServerList, id: &str, to: &ProfilePlace) -> Option<ServerList> {
    let held = list.servers.iter().find(|s| s.id == id)?;
    let mut servers: Vec<SavedServer> = list.servers.iter().map(|s| group_member_removed(s.clone(), id.to_string())).collect();
    match to {
        ProfilePlace::Group { group, before } => {
            let into = servers.iter_mut().find(|g| g.id == *group && g.is_group()).filter(|_| !held.is_group())?;
            let at = before.as_ref().and_then(|b| into.members.iter().position(|m| m == b)).unwrap_or(into.members.len());
            into.members.insert(at, id.to_string());
        }
        ProfilePlace::Alone { before } => {
            let moved = servers.remove(servers.iter().position(|s| s.id == id)?);
            let at = before.as_ref().and_then(|b| servers.iter().position(|s| s.id == *b)).unwrap_or(servers.len());
            servers.insert(at, moved);
        }
    }
    (servers != list.servers).then(|| ServerList { servers, active_server_id: list.active_server_id.clone() })
}

/// The groups that moving saved profile `id` to `to` leaves without members: it is the last of each. The
/// user agrees first to their being removed with what they keep (their name, picture, queue, Home and
/// mixes); empty when every group keeps a member.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_place_empties(servers: Vec<SavedServer>, id: String, to: ProfilePlace) -> Vec<SavedServer> {
    let list = ServerList { servers: servers.clone(), active_server_id: String::new() };
    let Some(after) = profile_moved(&list, &id, &to) else { return Vec::new() };
    let emptied = |g: &&SavedServer| after.servers.iter().any(|a| a.id == g.id && group_members(after.servers.clone(), a.clone()).is_empty());
    groups_of(&servers, &id).filter(emptied).cloned().collect()
}

/// `list` with saved profile `id` moved to `to` ([`profile_moved`]), and without the groups it leaves
/// without members ([`profile_place_empties`]), once they are the ones the user agreed to remove,
/// `agreed`, by id. A group in use among them gives its place to the first profile listed, as
/// [`servers_removed`]. None when nothing moves, or when the move would now empty other groups than those
/// agreed to: the profiles changed since the user was asked, who is asked again. The client forgets what
/// the removed groups kept.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_profile_placed(list: ServerList, id: String, to: ProfilePlace, agreed: Vec<String>) -> Option<ServerList> {
    let set = |mut ids: Vec<String>| {
        ids.sort();
        ids.dedup();
        ids
    };
    let empties = profile_place_empties(list.servers.clone(), id.clone(), to.clone()).into_iter().map(|g| g.id).collect();
    if set(empties) != set(agreed.clone()) {
        return None;
    }
    Some(agreed.into_iter().fold(profile_moved(&list, &id, &to)?, servers_removed))
}

/// `list` with a new group called `name` in saved profile `onto`'s place, holding `onto` and then `id`.
/// Both must be saved profiles in no group, and two: otherwise (one went, or joined a group, while the
/// name was asked) the list stays as it is. What is in use stays in use.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_grouped(list: ServerList, onto: String, id: String, name: String) -> ServerList {
    let lone = |p: &str| list.servers.iter().any(|s| s.id == p && !s.is_group()) && groups_of(&list.servers, p).next().is_none();
    let Some(at) = list.servers.iter().position(|s| s.id == onto) else { return list };
    if onto == id || !lone(&onto) || !lone(&id) {
        return list;
    }
    let group = group_new(name, vec![onto.clone(), id.clone()]);
    let mut servers = list.servers;
    servers.insert(at, group);
    ServerList { servers, active_server_id: list.active_server_id }
}

/// The profiles once a backup's are restored: the backup's first, then those here, which stay as they
/// are when the backup has one with the same id, or the same address and user, but for the backup's
/// picture where one here has none. A group of the backup's holds its members as they are here
/// ([`restored_profile`]), those in no group of their own here. The profile in use stays in use; with
/// none, the backup's is.
pub fn servers_restored(here: ServerList, backed: ServerList) -> ServerList {
    let in_use = backed.servers.iter().any(|s| s.id == backed.active_server_id).then(|| restored_profile(&here.servers, &backed.servers, &backed.active_server_id));
    let active_server_id = if here.active_server_id.is_empty() { in_use.unwrap_or_default() } else { here.active_server_id };
    let mut servers: Vec<SavedServer> = backed
        .servers
        .iter()
        .filter(|b| !here.servers.iter().any(|h| same_profile(h, b)))
        .map(|b| SavedServer { members: b.members.iter().map(|m| restored_profile(&here.servers, &backed.servers, m)).collect(), ..b.clone() })
        .collect();
    let restored = servers.len();
    // One here without a picture of its own takes the backup's.
    servers.extend(here.servers.into_iter().map(|h| match backed.servers.iter().find(|b| same_profile(&h, b) && b.own_picture.is_some()) {
        Some(b) if h.own_picture.is_none() => SavedServer { icon: b.icon, own_picture: b.own_picture.clone(), ..h },
        _ => h,
    }));
    // A restored group keeps the members that are saved profiles in no group yet: one here keeps its group,
    // and a profile is in one group. A restored group left without members is still restored, with its
    // name and picture: the user may give it members again.
    let mut taken: Vec<String> = servers[restored..].iter().filter(|s| s.is_group()).flat_map(|g| g.members.clone()).collect();
    for at in 0..restored {
        if !servers[at].is_group() {
            continue;
        }
        let members: Vec<String> = servers[at].members.clone();
        let mut kept = Vec::new();
        for m in members {
            if !taken.contains(&m) && servers.iter().any(|s| s.id == m && !s.is_group()) {
                taken.push(m.clone());
                kept.push(m);
            }
        }
        servers[at].members = kept;
    }
    let active_server_id = if servers.iter().any(|s| s.id == active_server_id) { active_server_id } else { profiles_listed(servers.clone()).first().map(|s| s.id.clone()).unwrap_or_default() };
    ServerList { servers, active_server_id }
}

/// The id a backup's profile `id` has once restored beside the profiles `here`: that of the one here
/// that is it ([`same_profile`]), else its own.
pub fn restored_profile(here: &[SavedServer], backed: &[SavedServer], id: &str) -> String {
    backed.iter().find(|b| b.id == id).and_then(|b| here.iter().find(|h| same_profile(h, b))).map_or_else(|| id.to_string(), |h| h.id.clone())
}

/// Whether profiles `a` and `b` are one: the same id, or the same kind, address and user. Profiles
/// without an address (a service's accounts) are told apart by their id alone.
pub fn same_profile(a: &SavedServer, b: &SavedServer) -> bool {
    a.id == b.id || (a.kind == b.kind && !a.url.is_empty() && a.url == b.url && a.user == b.user)
}

/// The server id rows in the app database are kept under: the active profile's, or "default".
pub fn server_db_id(active_server_id: &str) -> String {
    if active_server_id.is_empty() { "default".into() } else { active_server_id.to_string() }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_db(active_server_id: String) -> String {
    server_db_id(&active_server_id)
}

/// A fresh profile id: eight hex digits.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn new_server_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    // A counter so two ids made in the same instant differ.
    static N: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(N.fetch_add(1, Ordering::Relaxed));
    h.write_u128(nori_time::since_epoch().as_nanos());
    format!("{:08x}", h.finish() as u32)
}

/// Extra HTTP headers as typed, one "Name: value" per line. Lines without a colon or name are skipped;
/// a repeated name keeps its last value.
pub(crate) fn parse_headers(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            (!k.trim().is_empty()).then(|| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

/// Headers as the form shows them, sorted by name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_headers_text(headers: HashMap<String, String>) -> String {
    let mut h: Vec<(&String, &String)> = headers.iter().collect();
    h.sort();
    h.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n")
}

/// The schemes to offer for an address typed without one, https first.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_url_schemes(url: String) -> Vec<String> {
    if url.is_empty() || url.contains("://") { Vec::new() } else { vec!["https://".into(), "http://".into()] }
}

/// A kind as a client keeps it while its screen is made anew: its stored name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_kind_kept(kind: ServerKind) -> String {
    kind.id().to_string()
}

/// The kind [`server_kind_kept`] kept; None for one nori no longer has.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_kind_restored(kept: String) -> Option<ServerKind> {
    ServerKind::from_id(&kept)
}

/// The add/edit form's profile as text a client keeps while its screen is made anew (Android's saved state).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_form_kept(profile: SavedServer) -> String {
    server_json(&profile).to_string()
}

/// The form's profile from [`server_form_kept`]'s text; None when it does not read.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_form_restored(kept: String) -> Option<SavedServer> {
    server_from(&serde_json::from_str(&kept).ok()?)
}

/// The profile as the form sends it: addresses trimmed, headers parsed.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_from_form(profile: SavedServer, headers: String) -> SavedServer {
    SavedServer { url: profile.url.trim().to_string(), alt_url: profile.alt_url.trim().to_string(), headers: parse_headers(&headers), ..profile }
}

/// `profile` with `account` in place of its namesake by id, or after the others.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_scrobbler_put(mut profile: SavedServer, account: SavedScrobbler) -> SavedServer {
    match profile.scrobblers.iter_mut().find(|a| a.id == account.id) {
        Some(kept) => *kept = account,
        None => profile.scrobblers.push(account),
    }
    profile
}

/// Group `profile` with its items showing the member each comes from, or not.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_sources_shown(mut profile: SavedServer, on: bool) -> SavedServer {
    profile.hides_sources = !on;
    profile
}

/// Whether an item of the profile in use shows the mark of the source it comes from: in a group, unless
/// the group hides them, every item that names its source does.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn source_marks_shown(list: ServerList) -> bool {
    list.servers.iter().find(|s| s.id == list.active_server_id).is_some_and(|s| s.is_group() && !s.hides_sources)
}

/// `profile` with its server or provider told what plays, or not.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_scrobble_switched(mut profile: SavedServer, on: bool) -> SavedServer {
    profile.scrobble_off = !on;
    profile
}

/// `profile` without its scrobbling account `id`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_scrobbler_removed(mut profile: SavedServer, id: String) -> SavedServer {
    profile.scrobblers.retain(|a| a.id != id);
    profile
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_label(name: String, url: String) -> String {
    label(&name, &url)
}

/// What saved profile `member` is called among `members`, its group's ([`group_members`]; the profile an
/// item comes from among those of the group in use): its name; else who signs in, with its server's
/// address where another of them has that account too; else its server's address. Empty when it has
/// none of them: its provider names it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn member_label(members: Vec<SavedServer>, member: SavedServer) -> String {
    member_label_in(&members, &member)
}

/// What a group's row of a member says under what it is called ([`member_label`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MemberUnder {
    /// Who signs in, under its name; its server's address, under its account.
    Text { text: String },
    /// No one signs in: its provider's words for that.
    NoUser,
    /// What it is called says it all.
    Nothing,
}

/// What the row of `member` among `members`, its group's, says under its [`member_label`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn member_under(members: Vec<SavedServer>, member: SavedServer) -> MemberUnder {
    let user = member.user.trim();
    let text = |text: String| if text.is_empty() { MemberUnder::Nothing } else { MemberUnder::Text { text } };
    if user.is_empty() {
        MemberUnder::NoUser
    } else if !member.name.trim().is_empty() {
        text(user.to_string())
    } else if member_label_in(&members, &member) == user {
        text(label("", &member.url))
    } else {
        MemberUnder::Nothing
    }
}

fn member_label_in(members: &[SavedServer], m: &SavedServer) -> String {
    let user = m.user.trim();
    if !m.name.trim().is_empty() || user.is_empty() {
        return label(&m.name, &m.url);
    }
    let host = label("", &m.url);
    let shared = members.iter().any(|o| o.id != m.id && o.name.trim().is_empty() && o.user.trim() == user);
    if shared && !host.is_empty() { format!("{user}@{host}") } else { user.to_string() }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn prefs_sound(prefs: StoredPrefs) -> SoundSettings {
    prefs.sound()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn prefs_with_sound(prefs: StoredPrefs, sound: SoundSettings) -> StoredPrefs {
    prefs.with_sound(sound)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sound_from_json(json: String) -> Option<SoundSettings> {
    sound_from(&json)
}

/// The equalizer in use reset to flat with the automatic pre-amp: no bands (parametric) or every slider
/// at 0 in the same layout (graphic).
pub(crate) fn eq_reset_bands(sound: SoundSettings) -> SoundSettings {
    match sound.eq_mode {
        EqMode::Graphic => SoundSettings { eq_graphic: vec![0.0; sound.eq_graphic.len().max(1)], eq_graphic_target: Vec::new(), eq_preamp_db: None, ..sound },
        EqMode::Parametric => SoundSettings { eq_bands: Vec::new(), eq_preamp_db: None, ..sound },
    }
}

/// Indices into `names` of the app database's files (`nori.db` and its WAL and shared memory).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn storage_index_files(names: Vec<String>) -> Vec<u32> {
    names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.strip_prefix(nori_db::DB_FILE).is_some_and(|rest| ["", "-wal", "-shm"].contains(&rest)))
        .map(|(i, _)| i as u32)
        .collect()
}

/// Reads an AutoEQ "ParametricEQ.txt" / Equalizer APO preset (`Preamp: -6.2 dB`,
/// `Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70`); other lines are ignored. A file with no filters but
/// a `GraphicEQ:` curve is fitted with parametric filters (`nori_player::eqfit`).
pub fn parse_eq_preset(text: String) -> EqPreset {
    let mut preset = EqPreset::default();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        let after = |key: &str| t.iter().position(|w| w.eq_ignore_ascii_case(key)).and_then(|i| t.get(i + 1)).and_then(|v| v.parse::<f32>().ok());
        if t.first().is_some_and(|w| w.eq_ignore_ascii_case("preamp:")) {
            preset.preamp_db = t.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        } else if t.first().is_some_and(|w| w.eq_ignore_ascii_case("filter")) {
            let Some(on) = t.iter().position(|w| w.eq_ignore_ascii_case("ON")) else { continue };
            let token = t.get(on + 1).map(|k| k.to_ascii_uppercase()).unwrap_or_default();
            let kind = match token.as_str() {
                "PK" | "PEQ" | "MODAL" => EqKind::Peaking,
                "LS" | "LSC" | "LSQ" => EqKind::LowShelf,
                "HS" | "HSC" | "HSQ" => EqKind::HighShelf,
                "LS6" => EqKind::LowShelfSlope,
                "HS6" => EqKind::HighShelfSlope,
                "LP" | "LPQ" => EqKind::LowPass,
                "HP" | "HPQ" => EqKind::HighPass,
                "BP" => EqKind::BandPass,
                "NO" | "NOTCH" => EqKind::Notch,
                "AP" => EqKind::AllPass,
                _ => continue,
            };
            let Some(freq) = after("Fc") else { continue };
            let gain_db = after("Gain").unwrap_or(0.0);
            // Shelves and peaks need a gain; pass filters have none.
            if kind.uses_gain() && after("Gain").is_none() {
                continue;
            }
            preset.bands.push(EqBand { kind, freq, gain_db, q: after("Q").unwrap_or(0.71) });
        }
    }
    if preset.bands.is_empty() {
        if let Some(points) = nori_player::eqfit::parse_graphic(&text) {
            let fit = nori_player::eqfit::fit_graphic(&points);
            return EqPreset { preamp_db: fit.preamp_db, bands: fit.bands };
        }
    }
    preset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_band_values_read_and_held() {
        use BandField::*;
        for (field, text, want) in [
            (Frequency, "1200", Some(1200.0)),
            (Frequency, "1.2k", Some(1200.0)),
            (Frequency, " 1,2 kHz ", Some(1200.0)),
            (Frequency, "1200 Hz", Some(1200.0)),
            (Frequency, "632.5", Some(633.0)),
            (Frequency, "12345", Some(12350.0)),
            (Frequency, "5", Some(20.0)),
            (Frequency, "40k", Some(20_000.0)),
            (Frequency, "3 dB", None),
            (Gain, "-3", Some(-3.0)),
            (Gain, "+3 dB", Some(3.0)),
            (Gain, "−2,25dB", Some(-2.3)),
            (Gain, "30", Some(12.0)),
            (Gain, "1k", None),
            (Q, "0.7", Some(0.7)),
            (Q, "0,707", Some(0.71)),
            (Q, "100", Some(8.0)),
            (Q, "", None),
            (Q, "-", None),
            (Q, "inf", None),
            (Q, "1e3", None),
            (Gain, "abc", None),
        ] {
            assert_eq!(band_typed(field, text.into()), want, "{field:?} {text:?}");
        }
    }

    fn raw(entries: &[(&str, PrefValue)]) -> HashMap<String, PrefValue> {
        entries.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }
    fn t(v: &str) -> PrefValue {
        PrefValue::Text { v: v.to_string() }
    }
    fn n(v: i32) -> PrefValue {
        PrefValue::Number { v }
    }

    #[test]
    fn keys_and_names_unique() {
        let saved = save(&StoredPrefs { eq_preamp_db: Some(0.0), ..StoredPrefs::default() });
        let mut keys: Vec<&str> = ROWS.iter().map(|r| r.key).collect();
        let mut names: Vec<&str> = ROWS.iter().filter_map(|r| r.name).chain(SPECIAL_SPECS.iter().map(|(n, _)| *n)).collect();
        for k in &keys {
            assert!(saved.contains_key(*k) || saved.contains_key(&format!("{k}BitRate")), "{k} is not stored under its key");
        }
        keys.sort_unstable();
        names.sort_unstable();
        let (k, n) = (keys.len(), names.len());
        keys.dedup();
        names.dedup();
        assert_eq!((keys.len(), names.len()), (k, n), "each key and name once");
    }

    #[test]
    fn legacy_remote_switches_merge() {
        for (remote, jam) in [(false, false), (false, true), (true, false), (true, true)] {
            let prefs = load(&raw(&[("remoteControl", PrefValue::Flag { v: remote }), ("jam", PrefValue::Flag { v: jam })]));
            assert_eq!(prefs.remote_control, remote || jam, "remote={remote}, jam={jam}");
            let mut saved = save(&prefs);
            saved.insert("remoteControl".into(), PrefValue::Flag { v: false });
            assert!(!load(&saved).remote_control, "the merged switch can be turned off after migration");
        }
    }

    #[test]
    fn loading() {
        assert_eq!(load(&HashMap::new()), StoredPrefs::default());

        // Load clamps out of range.
        let p = load(&raw(&[("crossfadeSec", n(40)), ("replayGain", n(9)), ("theme", n(7)), ("tapAction", n(-2)), ("swipeLeft", n(5))]));
        assert_eq!(p.crossfade_sec, 12);
        assert_eq!(p.replay_gain, GainMode::Auto, "volume leveling takes the nearest");
        assert_eq!(p.theme, ThemeMode::System);
        assert_eq!(p.tap_action, TapAction::PlayList);
        assert_eq!(p.swipe_left, SwipeAction::Favourite);
        assert_eq!(load(&raw(&[("crossfadeSec", n(-1))])).crossfade_sec, 0);
        // A value of the wrong type is as good as missing.
        assert_eq!(load(&raw(&[("cacheMb", t("big"))])).cache_mb, 1024);

        // Server list loads whole or empty.
        let p = load(&raw(&[("servers", t(r#"[{"id":"a","legacyAuth":true,"altMaxBitRate":128}]"#)), ("activeServerId", t("a"))]));
        assert_eq!((p.servers.len(), p.active_server_id.as_str()), (1, "a"));
        assert!(p.servers[0].legacy_auth);
        assert_eq!(p.servers[0].alt_max_bit_rate, 128);
        // A list that does not read, or a server without an id, loses the whole list.
        assert!(load(&raw(&[("servers", t(r#"[{"id":"a"},{"name":"x"}]"#))])).servers.is_empty());
        assert!(load(&raw(&[("servers", t("nope"))])).servers.is_empty());

        // Load list prefs.
        let p = load(&raw(&[("listPrefs", t(r#"{"x":"1","y":2}"#))]));
        assert_eq!(p.list_prefs.get("y").map(String::as_str), Some("2"));
        // Pinned by id alone, before pins named their profile: the playlist of that id in every profile, as
        // they were, where the pinned row stood.
        let pin = |id: &str, source: &str| nori_model::ItemKey { source: Some(source.into()), id: id.into() };
        let old = raw(&[("servers", t(r#"[{"id":"p1"},{"id":"p2"}]"#)), ("pinnedPlaylists", t("a\nb\u{1f}p2\nb"))]);
        let pinned = |p: &StoredPrefs, id: &str| home_of(p, id).into_iter().filter_map(|s| match s.kind { HomeKind::Playlist { key } => Some(key), _ => None }).collect::<Vec<_>>();
        let p = load(&old);
        assert_eq!((pinned(&p, "p1"), pinned(&p, "p2")), (vec![pin("a", "p1"), pin("b", "p1")], vec![pin("a", "p2"), pin("b", "p2")]));
        assert!(load(&raw(&[("listPrefs", t("{"))])).list_prefs.is_empty());
    }

    #[test]
    fn song_columns() {
        use SongColumn::{Album, Artist, Genre, Time, Title};
        // A stored list without Title reads with Title back first.
        assert_eq!(load(&raw(&[("songColumns", t("ARTIST,ALBUM"))])).song_columns, [Title, Artist, Album]);
        assert_eq!(load(&raw(&[("songColumns", t("GENRE,TITLE,ARTIST"))])).song_columns, [Genre, Title, Artist]);
        assert_eq!(load(&raw(&[("songColumns", t(""))])).song_columns, [Title], "an empty list keeps Title");
        assert_eq!(load(&raw(&[("songColumns", t("TITLE,NOPE"))])).song_columns, [Title], "unknown names are dropped");
        // A stored list naming the leading slot (NUMBER, COVER) as columns keeps its others.
        assert_eq!(load(&raw(&[("songColumns", t("COVER,NUMBER,TITLE,ARTIST,ALBUM,TIME,FAVORITE"))])).song_columns, SongColumn::FRESH);
        assert_eq!(load(&raw(&[("songColumns", t("COVER,NUMBER,GENRE"))])).song_columns, [Title, Genre]);
        assert_eq!(load(&raw(&[])).song_columns, SongColumn::FRESH, "a new install's");
        let p = StoredPrefs { song_columns: vec![Genre, Title, Artist, Album, SongColumn::Favorite], ..StoredPrefs::default() };
        assert_eq!(load(&save(&p)).song_columns, p.song_columns, "round-trips through the store");

        // Moving, showing and hiding, one table.
        let rows = vec![Title, Artist, Album];
        let cases = [
            (song_columns_moved(rows.clone(), 0, 2), vec![Artist, Album, Title]),
            (song_columns_moved(rows.clone(), 2, 0), vec![Album, Title, Artist]),
            (song_columns_moved(rows.clone(), 1, 3), rows.clone()),
            (song_columns_toggled(rows.clone(), Title, false), rows.clone()),
            (song_columns_toggled(vec![Title, Artist], Album, true), vec![Title, Artist, Album]),
            (song_columns_toggled(rows.clone(), Artist, false), vec![Title, Album]),
            (song_columns_toggled(vec![Title, Artist], Artist, true), vec![Title, Artist]),
        ];
        for (got, want) in cases {
            assert_eq!(got, want);
        }
        assert_eq!(song_columns_hidden(vec![Genre, Title, Time]), SongColumn::every().iter().copied().filter(|c| !matches!(c, Genre | Title | Time)).collect::<Vec<_>>());
        assert!(!song_columns_hidden(vec![]).contains(&Title), "Title is never hidden");

        // The test bridge moves, shows, hides and resets by name.
        let p = StoredPrefs { song_columns: vec![Genre, Title, Artist, Album], ..StoredPrefs::default() };
        let changed = |name: &str, value: &str| set_by_name(&p, name, value).map(|c| c.prefs.song_columns);
        assert_eq!(changed("columnMove", "TITLE:-1"), Some(vec![Title, Genre, Artist, Album]));
        assert_eq!(changed("column:TIME", "true"), Some(vec![Genre, Title, Artist, Album, Time]));
        assert_eq!(changed("column:GENRE", "false"), Some(vec![Title, Artist, Album]));
        assert_eq!(changed("column:TITLE", "false"), Some(vec![Genre, Title, Artist, Album]), "Title stays");
        assert_eq!(changed("columnReset", ""), Some(SongColumn::FRESH.to_vec()));
        assert_eq!(changed("columnMove", "NOPE:1"), None);
    }

    #[test]
    fn album_and_playlist_columns_and_views() {
        use AlbumColumn::{Added, Genre, Plays};
        use PlaylistColumn::{Comment, Owner, Public};
        let (album, playlist) = (AlbumColumn::Title, PlaylistColumn::Title);
        // Stored like the song columns: unknown names dropped, Title kept, a missing key the fresh list.
        assert_eq!(load(&raw(&[("albumColumns", t("GENRE,NOPE,ADDED"))])).album_columns, [album, Genre, Added]);
        assert_eq!(load(&raw(&[("playlistColumns", t(""))])).playlist_columns, [playlist], "an empty list keeps Title");
        let fresh = load(&raw(&[]));
        assert_eq!((fresh.album_columns, fresh.playlist_columns), (AlbumColumn::FRESH.to_vec(), PlaylistColumn::FRESH.to_vec()));
        assert_eq!((fresh.album_view, fresh.playlist_view), (CollectionView::Grid, CollectionView::Grid));
        let p = StoredPrefs {
            album_columns: vec![Genre, album, Plays],
            playlist_columns: vec![Public, playlist],
            album_view: CollectionView::Table,
            playlist_view: CollectionView::List,
            playlist_order: Some(PlaylistColumn::Time),
            playlist_order_descending: true,
            ..StoredPrefs::default()
        };
        assert_eq!(load(&save(&p)), p, "round-trips through the store");
        assert_eq!((fresh.playlist_order, fresh.playlist_order_descending), (None, false), "the playlist order");
        let by_name = |value| set_by_name(&StoredPrefs::default(), "playlistOrder", value).map(|c| c.prefs.playlist_order);
        assert_eq!((by_name("title"), by_name("TIME"), by_name("playlist"), by_name("nope")), (Some(Some(PlaylistColumn::Title)), Some(Some(PlaylistColumn::Time)), Some(None), None));

        // Moving, showing and hiding, one table each.
        let albums = vec![album, Genre, Plays];
        assert_eq!(album_columns_moved(albums.clone(), 0, 2), [Genre, Plays, album]);
        assert_eq!(album_columns_moved(albums.clone(), 1, 3), albums, "unchanged past the end");
        assert_eq!(album_columns_toggled(albums.clone(), album, false), albums, "Title stays");
        assert_eq!(album_columns_toggled(albums.clone(), Genre, false), [album, Plays]);
        assert_eq!(album_columns_toggled(albums.clone(), Added, true), [album, Genre, Plays, Added]);
        assert_eq!(album_columns_toggled(albums.clone(), Genre, true), [album, Plays, Genre], "never twice: a shown one moves to the end");
        assert_eq!(album_columns_hidden(albums), AlbumColumn::every().iter().copied().filter(|c| !matches!(c, AlbumColumn::Title | Genre | Plays)).collect::<Vec<_>>());
        assert!(!album_columns_hidden(vec![]).contains(&album) && !playlist_columns_hidden(vec![]).contains(&playlist), "Title is never hidden");
        let playlists = vec![playlist, Owner];
        assert_eq!(playlist_columns_moved(playlists.clone(), 1, 0), [Owner, playlist]);
        assert_eq!(playlist_columns_toggled(playlists.clone(), playlist, false), playlists, "Title stays");
        assert_eq!(playlist_columns_toggled(playlists.clone(), Comment, true), [playlist, Owner, Comment]);
        assert_eq!(playlist_columns_toggled(playlists.clone(), Owner, false), [playlist]);
        assert_eq!(playlist_columns_hidden(playlists), PlaylistColumn::every().iter().copied().filter(|c| !matches!(c, PlaylistColumn::Title | Owner)).collect::<Vec<_>>());

        // The test bridge moves, shows and hides by name.
        let albums_by = |name: &str, value: &str| set_by_name(&p, name, value).map(|c| c.prefs.album_columns);
        assert_eq!(albums_by("albumColumnMove", "TITLE:-1"), Some(vec![album, Genre, Plays]));
        assert_eq!(albums_by("albumColumn:ADDED", "true"), Some(vec![Genre, album, Plays, Added]));
        assert_eq!(albums_by("albumColumn:GENRE", "false"), Some(vec![album, Plays]));
        assert_eq!(albums_by("albumColumn:TITLE", "false"), Some(vec![Genre, album, Plays]), "Title stays");
        assert_eq!(albums_by("albumColumnMove", "NOPE:1"), None);
        let playlists_by = |name: &str, value: &str| set_by_name(&p, name, value).map(|c| c.prefs.playlist_columns);
        assert_eq!(playlists_by("playlistColumnMove", "PUBLIC:1"), Some(vec![playlist, Public]));
        assert_eq!(playlists_by("playlistColumn:OWNER", "true"), Some(vec![Public, playlist, Owner]));
        assert_eq!(playlists_by("playlistColumn:PUBLIC", "false"), Some(vec![playlist]));
        assert_eq!(albums_by("albumColumnReset", ""), Some(AlbumColumn::FRESH.to_vec()));
        assert_eq!(playlists_by("playlistColumnReset", ""), Some(PlaylistColumn::FRESH.to_vec()));
        let all = StoredPrefs { song_columns: vec![SongColumn::Year, SongColumn::Title], ..p.clone() };
        let reset = set_by_name(&all, "albumColumnReset", "").map(|c| c.prefs);
        assert_eq!(reset.map(|r| (r.song_columns, r.playlist_columns)), Some((all.song_columns.clone(), all.playlist_columns.clone())), "each group goes back on its own");
        assert_eq!(set_by_name(&p, "albumView", "list").map(|c| c.prefs.album_view), Some(CollectionView::List));
        assert_eq!(set_by_name(&p, "playlistView", "TABLE").map(|c| c.prefs.playlist_view), Some(CollectionView::Table));
    }

    #[test]
    fn player_controls() {
        use PlayerControl::{Favorite, Lyrics, More, Queue};
        assert_eq!(load(&raw(&[("playerControls", t("QUEUE,NOPE,MORE"))])).player_controls, [Queue, More], "unknown names are dropped");
        assert!(load(&raw(&[("playerControls", t(""))])).player_controls.is_empty(), "every one hidden");
        let rows = vec![Favorite, Lyrics, Queue];
        let cases = [
            (player_controls_moved(rows.clone(), 0, 2), vec![Lyrics, Queue, Favorite]),
            (player_controls_moved(rows.clone(), 1, 3), rows.clone()),
            (player_controls_toggled(rows.clone(), Lyrics, false), vec![Favorite, Queue]),
            (player_controls_toggled(rows.clone(), More, true), vec![Favorite, Lyrics, Queue, More]),
            (player_controls_toggled(rows.clone(), Favorite, true), vec![Lyrics, Queue, Favorite]),
            (player_controls_hidden(rows.clone()), vec![PlayerControl::Noise, More, PlayerControl::Output]),
        ];
        for (got, want) in cases {
            assert_eq!(got, want);
        }
        let p = StoredPrefs { player_controls: rows.clone(), ..StoredPrefs::default() };
        let changed = |name: &str, value: &str| set_by_name(&p, name, value).map(|c| c.prefs.player_controls);
        assert_eq!(changed("playerControlMove", "QUEUE:-1"), Some(vec![Favorite, Queue, Lyrics]));
        assert_eq!(changed("playerControlMove", "FAVORITE:9"), Some(vec![Lyrics, Queue, Favorite]), "as far as the end");
        assert_eq!(changed("playerControlMove", "MORE:1"), None, "only a control shown moves");
        assert_eq!(changed("playerControl:MORE", "true"), Some(vec![Favorite, Lyrics, Queue, More]));
        assert_eq!(changed("playerControl:LYRICS", "false"), Some(vec![Favorite, Queue]));
        assert_eq!(changed("playerControl:NOPE", "true"), None);
    }

    #[test]
    fn each_profile_keeps_its_own_library_sections() {
        use LibrarySection::{Albums, Decades, Favourites, Genres, Playlists, Radio, Songs};
        let stored = r#"[{"id":"a","librarySections":["RADIO","NOPE","SMART","ALBUMS","SONGS"]},{"id":"b"},{"id":"c","librarySections":[]}]"#;
        let mut p = load(&raw(&[("servers", t(stored))]));
        let lists: Vec<_> = p.servers.iter().map(|s| s.library_sections.clone()).collect();
        assert_eq!(lists, [Some(vec![Radio, Albums, Songs]), None, Some(Vec::new())], "an unknown name is skipped, the removed Smart among them");
        p.active_server_id = "a".into();
        let changed = |p: &StoredPrefs, name: &str, value: &str| set_by_name(p, name, value).map(|c| c.prefs.servers.into_iter().map(|s| s.library_sections).collect::<Vec<_>>());
        for (name, value, want) in [
            ("librarySectionPlace", "SONGS:RADIO", vec![Songs, Radio, Albums]),
            ("librarySectionPlace", "RADIO:SONGS", vec![Albums, Songs, Radio]),
            ("librarySection:RADIO", "false", vec![Albums, Songs]),
            ("librarySection:GENRES", "true", vec![Radio, Albums, Songs, Genres]),
        ] {
            assert_eq!(changed(&p, name, value), Some(vec![Some(want), None, Some(Vec::new())]), "{name} {value}: the open profile's alone");
        }
        assert_eq!(changed(&p, "librarySectionPlace", "GENRES:RADIO"), None, "only a section listed moves");
        assert_eq!(changed(&p, "librarySection:NOPE", "true"), None);
        p.active_server_id = "b".into();
        let b = changed(&p, "librarySection:ARTISTS", "false").map(|v| v[1].clone());
        assert_eq!(b, Some(Some(vec![Albums, Favourites, Songs, Playlists, Genres, Decades, Radio])), "from the usual list");
        p.active_server_id = String::new();
        assert_eq!(changed(&p, "librarySection:ARTISTS", "false"), None, "no profile open");
    }

    fn home_of(p: &StoredPrefs, id: &str) -> Vec<HomeSection> {
        p.servers.iter().find(|s| s.id == id).unwrap().home_sections.clone().unwrap()
    }

    fn playlist(profile: &str, id: &str) -> HomeKind {
        HomeKind::Playlist { key: nori_model::ItemKey { source: Some(profile.into()), id: id.into() } }
    }

    /// Home's rows were the app's, and the pinned playlists with them: each profile starts from them.
    #[test]
    fn a_profile_starts_from_the_home_the_app_had() {
        use HomeKind::{ForYou, Newest, Playlists, Recent, TopSongs};
        use HomeLayout::{Grid, Rows, Shelf};
        let servers = t(r#"[{"id":"a"},{"id":"b"}]"#);
        let sections = |p: &StoredPrefs, id: &str| home_of(p, id).into_iter().map(|s| (s.kind, s.layout, s.size)).collect::<Vec<_>>();
        let twenty = HomeSize::Twenty;

        let rows = raw(&[("servers", servers.clone()), ("homeRows", t("NEWEST,PINNED,RECENT,PLAYLISTS,TOP_SONGS")), ("pinnedPlaylists", t("p1\u{1f}a\np2\u{1f}b\np3\u{1f}a"))]);
        let p = load(&rows);
        assert_eq!(
            sections(&p, "a"),
            [(ForYou, Shelf, twenty), (Newest, Shelf, twenty), (playlist("a", "p1"), Shelf, twenty), (playlist("a", "p3"), Shelf, twenty), (Recent, Grid, twenty), (Playlists, Shelf, twenty), (TopSongs, Rows, twenty)],
            "the pinned row's place, the profile's own pins in their order, the rest as they were",
        );
        assert_eq!(sections(&p, "b")[1..], [(Newest, Shelf, twenty), (playlist("b", "p2"), Shelf, twenty), (Recent, Grid, twenty), (Playlists, Shelf, twenty), (TopSongs, Rows, twenty)]);

        let dense = load(&raw(&[("servers", servers.clone()), ("homeRows", t("RECENT,TOP_SONGS,RANDOM"))]));
        assert_eq!(sections(&dense, "a").iter().map(|s| s.1).collect::<Vec<_>>(), [Shelf, Grid, Shelf, Shelf], "two dense shelves never stand together");

        let unplaced = load(&raw(&[("servers", servers.clone()), ("homeRows", t("RECENT")), ("pinnedPlaylists", t("p1\u{1f}a"))]));
        assert_eq!(home_of(&unplaced, "a").iter().map(|s| s.kind.clone()).collect::<Vec<_>>(), [ForYou, Recent, playlist("a", "p1")], "a pin with no row to stand in goes last");
        assert_eq!(home_of(&unplaced, "b").len(), 2, "and only in the profile it names");

        let old = load(&raw(&[("servers", servers.clone()), ("crossfadeSec", PrefValue::Number { v: 0 })]));
        assert_eq!(home_of(&old, "a").len(), 1 + HomeRow::every().len() - 1, "stored before Home's rows were: every row it had, For you first");

        let many: Vec<String> = (0..20).map(|i| format!("p{i}\u{1f}a")).collect();
        let crowded = load(&raw(&[("servers", servers), ("homeRows", t("RANDOM,PINNED,NEWEST")), ("pinnedPlaylists", t(&many.join("\n")))]));
        let kinds = home_of(&crowded, "a").into_iter().map(|s| s.kind).collect::<Vec<_>>();
        assert_eq!((kinds.len(), kinds[1].clone(), kinds[14].clone(), kinds[15].clone()), (HOME_SECTIONS_MAX, HomeKind::Random, playlist("a", "p12"), HomeKind::Newest), "the rows keep their places, the pins fill the rest");
    }

    /// A Home stored is read as it is, whatever the app's old rows say, and only once.
    #[test]
    fn a_home_stored_is_not_started_again() {
        let stored = r#"[{"id":"a","homeSections":[{"kind":"genre","genre":"Jazz","layout":"GRID","size":40},{"kind":"decade","start":1990},{"kind":"nope"},{"kind":"genre","genre":""},{"kind":"newest","layout":"ROWS","size":7},{"kind":"playlist","playlist":"p9\u001fb","layout":"ROWS"}]},{"id":"b","homeSections":null},{"id":"c"}]"#;
        let old = raw(&[("servers", t(stored)), ("homeRows", t("RECENT")), ("pinnedPlaylists", t("p1\u{1f}c"))]);
        assert!(home_unsectioned(&old));
        let p = load(&old);
        let genre = HomeSection { kind: HomeKind::Genre { name: "Jazz".into() }, layout: HomeLayout::Grid, size: HomeSize::Forty };
        let decade = HomeSection::new(HomeKind::Decade { start: 1990 });
        let newest = HomeSection::new(HomeKind::Newest);
        let rows = HomeSection { layout: HomeLayout::Rows, ..HomeSection::new(playlist("b", "p9")) };
        assert_eq!(home_of(&p, "a"), [genre, decade, newest, rows], "an unknown kind is skipped; Rows only where there are songs; a size is one of three");
        assert_eq!(p.servers[1].home_sections, None, "a profile that never changed its Home has the usual one");
        assert_eq!(home_of(&p, "c").iter().map(|s| s.kind.clone()).collect::<Vec<_>>(), [HomeKind::ForYou, HomeKind::Recent, playlist("c", "p1")], "the one saved before profiles kept a Home");
        let saved = save(&p);
        assert!(!home_unsectioned(&saved));
        assert_eq!(load(&saved).servers, p.servers, "kept as it is from then on, whatever the app's old rows say");
        assert!(!saved.contains_key("homeRows") && !saved.contains_key("pinnedPlaylists"), "the app's rows and pins are no longer stored");

        let many = format!(r#"[{{"id":"a","homeSections":[{}]}}]"#, vec![r#"{"kind":"genre","genre":"Rock"}"#; 20].join(","));
        assert_eq!(home_of(&load(&raw(&[("servers", t(&many))])), "a").len(), HOME_SECTIONS_MAX, "at most sixteen");
    }

    #[test]
    fn a_home_is_edited_section_by_section() {
        use HomeKind::{Decade, ForYou, Genre, Newest, Random, Recent, TopSongs};
        use HomeLayout::{Grid, Rows};
        let section = |kind| HomeSection::new(kind);
        let home = vec![section(ForYou), section(Newest), section(Recent), section(TopSongs)];
        let kinds = |h: Option<Vec<HomeSection>>| h.map(|h| h.into_iter().map(|s| s.kind).collect::<Vec<_>>());
        let edit = |e| kinds(home_edited(home.clone(), e));
        assert_eq!(edit(HomeEdit::Place { kind: TopSongs, over: ForYou }), Some(vec![TopSongs, ForYou, Newest, Recent]), "moved up past the rest");
        assert_eq!(edit(HomeEdit::Place { kind: ForYou, over: Recent }), Some(vec![Newest, Recent, ForYou, TopSongs]), "and down");
        assert_eq!(edit(HomeEdit::Place { kind: Random, over: Recent }), None, "only a section shown moves");
        assert_eq!(edit(HomeEdit::Remove { kind: Newest }), Some(vec![ForYou, Recent, TopSongs]));
        assert_eq!(edit(HomeEdit::Remove { kind: Random }), None);
        assert_eq!(edit(HomeEdit::Add { kind: Random }), Some(vec![ForYou, Newest, Recent, TopSongs, Random]), "at the end");
        assert_eq!(edit(HomeEdit::Add { kind: Genre { name: "Jazz".into() } }).map(|h| h.len()), Some(5));
        assert_eq!(edit(HomeEdit::Add { kind: Newest }), None, "shown already");
        let layout = |kind, layout| home_edited(home.clone(), HomeEdit::Layout { kind, layout }).map(|h| h.into_iter().map(|s| s.layout).collect::<Vec<_>>());
        assert_eq!(layout(Newest, Grid).map(|l| l[1]), Some(Grid));
        assert_eq!(layout(Newest, Rows), None, "rows only for songs");
        assert_eq!(layout(Random, Grid), None);
        assert_eq!(home_edited(home.clone(), HomeEdit::Size { kind: Recent, size: HomeSize::Forty }).map(|h| h[2].size), Some(HomeSize::Forty));
        let full: Vec<HomeSection> = (0..HOME_SECTIONS_MAX as u32).map(|start| section(Decade { start })).collect();
        assert_eq!(home_edited(full.clone(), HomeEdit::Add { kind: Random }), None, "no more than sixteen");
        assert!(home_edited(full, HomeEdit::Remove { kind: Decade { start: 0 } }).is_some_and(|h| h.len() == HOME_SECTIONS_MAX - 1));
        assert_eq!(home_sections_hidden(home.clone()), [Random, HomeKind::Playlists, HomeKind::Starred, HomeKind::Frequent], "what is left of a new Home");

        let (a, b) = (SavedServer { id: "a".into(), ..SavedServer::default() }, SavedServer { id: "b".into(), ..SavedServer::default() });
        let p = StoredPrefs { servers: vec![a, b], ..StoredPrefs::default() };
        let after = home_changed(&p, "b", HomeEdit::Remove { kind: Recent }).unwrap();
        assert_eq!((after.servers[0].home_sections.clone(), kinds(after.servers[1].home_sections.clone()).map(|k| k.len())), (None, Some(home_sections_fresh().len() - 1)), "the profile's own, from the usual Home");
        assert!(home_changed(&p, "c", HomeEdit::Remove { kind: Recent }).is_none(), "a profile saved");
    }

    #[test]
    fn sound_json_shape() {
        let s = SoundSettings {
            eq_enabled: true,
            eq_bands: vec![band_from(1, 105.0, -3.5, 0.7, 0)],
            eq_mode: EqMode::Graphic,
            eq_graphic: (0..15).map(|i| i as f32 - 7.5).collect(),
            eq_graphic_target: (0..96).map(|i| (i as f32 * 0.37).sin() * 4.0).collect(),
            eq_preamp_db: Some(-6.2),
            bypass: true,
            balance: -0.25,
            mono: true,
            limiter: true,
            limiter_threshold_db: -2.0,
            effects: SoundEffects { headphone: HeadphoneSound::Wide, volume_boost_db: 3.0, compressor: Some(CompressorPreset::Night) },
            hi_res: true,
            max_rate: MaxRate::Khz96,
            bit_perfect: false,
        };
        assert_eq!(sound_from(&sound_json(&s)).unwrap(), s);
        assert_eq!(sound_from(&sound_json(&SoundSettings { eq_preamp_db: None, ..s.clone() })).unwrap().eq_preamp_db, None);

        // Sound json defaults.
        let s = sound_from("{}").unwrap();
        assert_eq!(s.eq_bands, [], "the parametric equalizer starts with no bands");
        assert_eq!(s.limiter_threshold_db, -1.0);
        assert_eq!(s.eq_preamp_db, None);
        assert_eq!(s.max_rate, MaxRate::Auto, "a profile saved before the maximum rate: the device's own");
        assert_eq!(sound_from(r#"{"maxRate":9}"#).unwrap().max_rate, MaxRate::Auto);
        assert_eq!(sound_from(r#"{"eqPreampDb":"x"}"#), None, "a pre-amp that is not a number");
        assert_eq!(sound_from(r#"{"eqPreampDb":null}"#), None);
        assert_eq!(sound_from("not json"), None);
        assert_eq!(sound_from("[]"), None);

        // Band wire format.
        let b = [band_from(0, 1000.0, -2.5, 1.41, 0), band_from(9, 31.0, 0.0, 0.00001, 2)];
        assert_eq!(encode_bands(&b), "0:1000.0:-2.5:1.41:0;9:31.0:0.0:1.0E-5:2");
        assert_eq!(decode_bands(&encode_bands(&b)).unwrap(), b);
        // Four fields is a band on both channels; anything that does not read is dropped.
        assert_eq!(decode_bands("1:100:3:0.7").unwrap(), [band_from(1, 100.0, 3.0, 0.7, 0)]);
        assert_eq!(decode_bands("1:100:3:0.7;12:1:1:1;x:1:1:1;1:1:1;2:1:1:1:3").unwrap().len(), 1);
        assert_eq!(decode_bands(""), None);
        assert_eq!(decode_bands("1:1:1"), None);
        assert_eq!(kotlin_float(12_345_678.0), "1.2345678E7");
        assert_eq!(kotlin_float(-0.5), "-0.5");
    }

    #[test]
    fn settings_by_name() {
        let p = StoredPrefs::default();
        assert!(set_by_name(&p, "limiter", "TRUE").unwrap().prefs.limiter);
        assert_eq!(set_by_name(&p, "eqPreampDb", "12").unwrap().prefs.eq_preamp_db, Some(6.0), "held to the equalizer's range");
        assert_eq!(set_by_name(&StoredPrefs { eq_preamp_db: Some(2.0), ..p.clone() }, "eqPreampDb", "auto").unwrap().prefs.eq_preamp_db, None);
        assert!(set_by_name(&p, "mono", "1").unwrap().prefs.mono);
        assert!(!set_by_name(&StoredPrefs { mono: true, ..p.clone() }, "mono", "yes").unwrap().prefs.mono);
        assert_eq!(set_by_name(&p, "crossfadeSec", "99").unwrap().prefs.crossfade_sec, 12);
        assert_eq!(set_by_name(&p, "crossfadeSec", "x").unwrap().prefs.crossfade_sec, 0, "unreadable keeps the value");
        for not_a_number in ["NaN", "inf", "-infinity"] {
            assert_eq!(set_by_name(&p, "volumeBoostDb", not_a_number).unwrap().prefs.volume_boost_db, p.volume_boost_db, "{not_a_number}");
        }
        assert_eq!(set_by_name(&p, "cacheMb", "10").unwrap().prefs.cache_mb, 256);
        assert_eq!(set_by_name(&p, "limiterThresholdDb", "9").unwrap().prefs.limiter_threshold_db, 0.0);
        assert_eq!(set_by_name(&p, "autoFill", "albums").unwrap().prefs.auto_fill, Some(AutoFillKind::Albums));
        assert_eq!(set_by_name(&p, "autoFill", "off").unwrap().prefs.auto_fill, None);
        assert_eq!(set_by_name(&p, "autoFillBasis", "era").unwrap().prefs.auto_fill_basis, AutoFillBasis::Era);
        assert_eq!(set_by_name(&p, "autoFillBasis", "mood"), None);
        assert_eq!(set_by_name(&p, "nope", "1"), None);

        // Set by name parses each kind.
        let p = StoredPrefs::default();
        let set = |name: &str, v: &str| set_by_name(&p, name, v).unwrap().prefs;
        assert_eq!(set("replayGain", "ALBUM").replay_gain, GainMode::Album);
        assert_eq!(set("replayGain", "3").replay_gain, GainMode::Auto);
        assert_eq!(set_by_name(&p, "replayGain", "9"), None, "an ordinal out of range is not a value");
        assert_eq!(set("theme", "dark").theme, ThemeMode::Dark);
        assert_eq!(set("tapAction", "PLAY_NEXT").tap_action, TapAction::PlayNext);
        assert_eq!(set("swipeLeft", "DOWNLOAD").swipe_left, SwipeAction::Download);
        assert_eq!(set("wifi", "320:mp3").wifi, SavedQuality { bit_rate: 320, format: "mp3".into() });
        assert_eq!(set("mobile", "0:").mobile, SavedQuality::default());
        assert_eq!(set_by_name(&p, "download", "flac"), None);
        assert_eq!(set("season", "WINTER").season, ThemeSeason::Winter);
        assert_eq!(set("lyricsSize", "7").lyrics_size, 2);
        assert_eq!(set("loudnessLevel", "loud").level, Level::Loud);
        assert_eq!(set("motion", "EINK").motion, Motion::Eink);
        // A set by its names, each once, in their order; unknown ones dropped, none for "".
        assert_eq!(set("keepAwake", "").keep_awake, vec![]);
        assert_eq!(crate::settings_model::value_of(&set("hideStatusBar", "protected,sideways"), "hideStatusBar").as_deref(), Some("SIDEWAYS,PROTECTED"));

        // Active server settings by name.
        let a = SavedServer { id: "a".into(), ..SavedServer::default() };
        let b = SavedServer { id: "b".into(), ..SavedServer::default() };
        let p = StoredPrefs { servers: vec![a, b], active_server_id: "b".into(), ..StoredPrefs::default() };
        let c = set_by_name(&p, "musicFolders", "7,9").unwrap();
        assert!(c.server);
        assert_eq!((c.prefs.servers[0].music_folder_ids.clone(), c.prefs.servers[1].music_folder_ids.clone()), (vec![], vec!["7".to_string(), "9".to_string()]));
        assert!(set_by_name(&c.prefs, "musicFolders", "").unwrap().prefs.servers[1].music_folder_ids.is_empty(), "all");
        assert_eq!(set_by_name(&p, "altMaxBitRate", "128").unwrap().prefs.servers[1].alt_max_bit_rate, 128);
        assert_eq!(set_by_name(&StoredPrefs::default(), "musicFolders", "7"), None, "no server in use");
        assert!(!set_by_name(&p, "mono", "1").unwrap().server);

        // Lyrics services by name.
        let p = StoredPrefs::default();
        let all = p.lyrics_on.len();
        let off = set_by_name(&p, "lyricsService:kugou", "false").unwrap().prefs;
        assert!(!off.lyrics_on.contains(&LyricsService::Kugou) && off.lyrics_on.len() == all - 1);
        let on = set_by_name(&off, "lyricsService:kugou", "true").unwrap().prefs;
        assert!(on.lyrics_on.contains(&LyricsService::Kugou) && on.lyrics_on.len() == all);
        assert_eq!(on.lyrics_order, p.lyrics_order, "a switch never moves a service");
        let off = set_by_name(&on, "lyricsService:paxsenix", "false").unwrap().prefs;
        assert_eq!((off.lyrics_order.clone(), off.lyrics_on.len()), (p.lyrics_order.clone(), all - 1));
        assert!(set_by_name(&p, "lyricsService:nobody", "true").is_none(), "no such service");
        let at = |o: &[LyricsService]| o.iter().position(|x| *x == LyricsService::Lrclib).unwrap();
        let moved = set_by_name(&on, "lyricsMove", "LRCLIB:-1").unwrap().prefs;
        assert_eq!(at(&moved.lyrics_order), at(&on.lyrics_order) - 1, "one place, whoever is above it");
        let placed = set_by_name(&on, "lyricsPlace", "LRCLIB:0").unwrap().prefs;
        assert_eq!(crate::lyrics_sources::switched_on(&placed)[0].name(), "LRCLIB", "dropped first, asked first");
        assert_eq!(placed.lyrics_on, on.lyrics_on);
        assert!(set_by_name(&on, "lyricsPlace", "LRCLIB:x").is_none());
        let only = set_by_name(&p, "lyricsSources", "lrclib, kugou").unwrap().prefs;
        assert_eq!(only.lyrics_on, [LyricsService::Lrclib, LyricsService::Kugou]);
        assert_eq!(only.lyrics_order[..2], [LyricsService::Lrclib, LyricsService::Kugou]);
        let back = set_by_name(&only, "lyricsSources", "default").unwrap().prefs;
        assert_eq!((back.lyrics_on, back.lyrics_order), (p.lyrics_on.clone(), p.lyrics_order.clone()));
        let keyed = set_by_name(&placed, "lyricsKey:PAXSENIX_SPOTIFY", "  k  ").unwrap().prefs;
        let back = load(&save(&keyed));
        assert_eq!((back.lyrics_on, back.lyrics_order, back.paxsenix_key), (keyed.lyrics_on.clone(), keyed.lyrics_order.clone(), "k".to_string()));
        assert_eq!(load(&HashMap::new()).lyrics_on, crate::lyrics_sources::default_on(), "nothing stored: the default services");
        assert_eq!(load(&HashMap::new()).lyrics_order, crate::lyrics_sources::default_order());

        // Effects by name.
        let p = StoredPrefs::default();
        let c = set_by_name(&p, "compressor", "car").unwrap().prefs;
        assert!(c.effects().player().compressor == Some(CompressorPreset::Car.settings()) && c.sound_chain_on());
        assert!(!set_by_name(&c, "compressor", "off").unwrap().prefs.sound_chain_on());
        assert!(set_by_name(&p, "compressor", "loud").is_none());
        assert_eq!(set_by_name(&p, "volumeBoostDb", "40").unwrap().prefs.volume_boost_db, 12.0);
        let wide = set_by_name(&p, "headphoneSound", "WIDE").unwrap().prefs;
        assert!(wide.sound_chain_on() && wide.effects().player().virtualizer > 0.0);
        let s = wide.sound();
        assert_eq!(sound_from(&sound_json(&s)).unwrap().effects, s.effects, "a profile keeps it");
        let l = set_by_name(&p, "eqLayout", "31").unwrap().prefs;
        assert_eq!(l.eq_graphic.len(), 31);
        assert_eq!(value_of_special(&l, "eqLayout").as_deref(), Some("31"));
        assert!(set_by_name(&p, "eqLayout", "12").is_none());
        // Five bands are every other one of the ten: moved there, those sliders stay as they were.
        let ten = StoredPrefs { eq_graphic: (1..=10).map(|v| v as f32).collect(), ..p.clone() };
        let five = set_by_name(&ten, "eqLayout", "5").unwrap().prefs;
        assert_eq!(five.eq_graphic, [2.0, 4.0, 6.0, 8.0, 10.0]);
        assert_eq!(decode_graphic("1,2,3,4,5"), Some(vec![1.0, 2.0, 3.0, 4.0, 5.0]), "five sliders is a layout");
    }

    #[test]
    fn lookups_switch() {
        // Stored off stays off.
        let kept = load(&save(&StoredPrefs { third_party_lookups: false, auto_eq_download: false, ..StoredPrefs::default() }));
        assert!(!kept.third_party_lookups && !kept.auto_eq_download);
        let p = StoredPrefs { third_party_lookups: false, auto_eq_download: false, ..StoredPrefs::default() };
        let on = set_by_name(&p, "autoEqDownload", "true").unwrap().prefs;
        assert!(on.auto_eq_download && on.third_party_lookups, "the AutoEQ list switches lookups on");
        assert!(!set_by_name(&on, "autoEqDownload", "false").unwrap().prefs.auto_eq_download);

        // Lyrics online and lookups switch.
        let p = StoredPrefs::default();
        let on = set_by_name(&p, "lyricsOnline", "true").unwrap().prefs;
        assert!(on.lyrics_online && on.third_party_lookups, "lyrics online switches lookups on");
        let off = set_by_name(&on, "lyricsLrclib", "false").unwrap().prefs;
        assert!(!off.lyrics_online && off.third_party_lookups, "and off leaves the lookups alone");
        let all_off = set_by_name(&on, "thirdPartyLookups", "false").unwrap().prefs;
        assert!(!all_off.lyrics_online && !all_off.third_party_lookups);
        let all_on = set_by_name(&all_off, "thirdPartyLookups", "true").unwrap().prefs;
        assert!(all_on.lyrics_online && all_on.third_party_lookups);
    }

    #[test]
    fn band_levels() {
        let s = SoundSettings { eq_bands: ten_flat_bands(), ..sound() };
        let b = set_band(s.clone(), 3, band_from(42, 5.0, 30.0, 0.0, 7));
        assert_eq!(b.eq_bands[3], band_from(0, 20.0, 12.0, 0.2, 0));
        let ok = band_from(1, 120.0, -3.5, 0.7, 2);
        assert_eq!(set_band(s.clone(), 0, ok).eq_bands[0], ok);
        assert_eq!(set_band(s.clone(), 99, ok), s, "no such band");

        // Set level snaps and holds.
        let s = sound();
        assert_eq!(set_level(s.clone(), EqLevel::Balance, 0.03).balance, 0.0);
        assert_eq!(set_level(s.clone(), EqLevel::Balance, -3.0).balance, -1.0);
        assert_eq!(set_level(s.clone(), EqLevel::Limiter, 2.0).limiter_threshold_db, 0.0);
        assert_eq!(set_level(s, EqLevel::Preamp, -30.0).eq_preamp_db, Some(-20.0));

        // Band marks.
        assert_eq!(band_mark(0, 0), BandMark::None);
        assert_eq!(band_mark(1, 1), BandMark::Left);
        assert_eq!(band_mark(8, 0), BandMark::LowShelf);
        assert_eq!(band_mark(2, 0), BandMark::HighShelf);
        assert_eq!(band_mark(9, 2), BandMark::Right);
        assert_eq!(band_mark(6, 0), BandMark::NoGain);

        // Effect levels hold and snap off.
        for (i, l) in EqLevel::ALL.iter().enumerate() {
            assert_eq!(*l as usize, i, "the door's ordinal is the declaration's");
        }
        let s = sound();
        assert_eq!(set_level(s.clone(), EqLevel::VolumeBoost, 30.0).effects.volume_boost_db, 12.0);
        assert_eq!(set_level(s.clone(), EqLevel::VolumeBoost, 0.1).effects.volume_boost_db, 0.0, "the bottom is off");
        assert_eq!(set_level(s, EqLevel::VolumeBoost, f32::NAN).effects.volume_boost_db, 0.0);
    }

    #[test]
    fn bypasses() {
        assert_eq!(eq_bypass(false, false), None);
        assert_eq!(eq_bypass(true, true), Some(EqBypass::BitPerfect));
        assert_eq!(eq_bypass(false, true), Some(EqBypass::Output));

        // Sound bypass.
        let busy = StoredPrefs { eq_enabled: true, headphone: HeadphoneSound::Natural, limiter: true, compressor: Some(CompressorPreset::Light), ..StoredPrefs::default() };
        assert!(busy.sound_chain_on());
        let bypassed = set_by_name(&busy, "soundBypass", "true").unwrap().prefs;
        assert!(!bypassed.sound_chain_on(), "nothing in the chain, so offload may play it");
        assert!(bypassed.eq_enabled && bypassed.compressor.is_some(), "the settings are kept for when it is off again");
        let s = bypassed.sound();
        assert!(s.bypass);
        assert!(sound_from(&sound_json(&s)).unwrap().bypass, "a profile keeps it");
        assert!(!sound_from("{}").unwrap().bypass, "an old profile has it off");
        assert!(StoredPrefs::default().with_sound(s).sound_bypass);
        assert!(!sound_json(&busy.sound()).contains("bypass"), "left out when off, as before");

        // Auto preamp off keeps level.
        let mut s = SoundSettings { eq_bands: ten_flat_bands(), ..sound() };
        s.eq_enabled = true;
        s.eq_bands[2].gain_db = 4.5;
        assert_eq!(s.effective_preamp_db(), -4.5);
        let manual = set_auto_preamp(s.clone(), false);
        assert_eq!(manual.eq_preamp_db, Some(-4.5));
        assert_eq!(set_auto_preamp(manual, true).eq_preamp_db, None);
        assert_eq!(SoundSettings { eq_enabled: false, ..s.clone() }.effective_preamp_db(), 0.0);
        assert_eq!(set_auto_preamp(SoundSettings { eq_enabled: false, ..s }, false).eq_preamp_db, Some(0.0));
    }

    #[test]
    fn folder_switches_start_from_all() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let switches = |shown: &[&str]| folder_switches(ids(shown), ids(&["1", "2", "3"])).into_iter().map(|f| (f.on, f.tapped)).collect::<Vec<_>>();
        let sw = |on, tapped: &str| (on, tapped.to_string());
        // All shown: each tap hides that one.
        assert_eq!(switches(&[]), [sw(true, "2,3"), sw(true, "1,3"), sw(true, "1,2")]);
        // Two shown: the third's tap is all again, the others' leave one.
        assert_eq!(switches(&["1", "2"]), [sw(true, "2"), sw(true, "1"), sw(false, "")]);
        // The last one on stays on.
        assert_eq!(switches(&["2"]), [sw(false, "1,2"), sw(true, "2"), sw(false, "2,3")]);
        // A folder the server no longer has is dropped by the next tap.
        assert_eq!(switches(&["2", "9"])[0], sw(false, "1,2"));
    }

    #[test]
    fn restored_profiles_join_those_here() {
        let s = |id: &str, url: &str, password: &str| SavedServer { id: id.into(), url: url.into(), user: "u".into(), password: password.into(), ..SavedServer::default() };
        let here = ServerList { servers: vec![s("h1", "https://a", "new")], active_server_id: "h1".into() };
        let backed = ServerList { servers: vec![s("b1", "https://a", "old"), s("b2", "https://b", "x")], active_server_id: "b1".into() };
        let l = servers_restored(here.clone(), backed.clone());
        let got: Vec<(&str, &str)> = l.servers.iter().map(|x| (x.id.as_str(), x.password.as_str())).collect();
        assert_eq!(got, [("b2", "x"), ("h1", "new")], "the same address and user stays as it is here");
        assert_eq!(l.active_server_id, "h1", "the profile in use stays");
        let none_here = servers_restored(ServerList { servers: vec![], active_server_id: String::new() }, backed.clone());
        assert_eq!((none_here.servers.len(), none_here.active_server_id.as_str()), (2, "b1"), "with none in use, the backup's is");
        let group = SavedServer { id: "g1".into(), kind: ServerKind::Group, members: vec!["b1".into(), "b2".into()], ..SavedServer::default() };
        let grouped = servers_restored(here.clone(), ServerList { servers: [backed.servers.clone(), vec![group]].concat(), active_server_id: "g1".into() });
        assert_eq!(grouped.servers.iter().find(|x| x.id == "g1").unwrap().members, ["h1", "b2"], "a group holds the profile here that is its member");
        let logged_out = servers_restored(ServerList { active_server_id: String::new(), ..here }, backed);
        assert_eq!(logged_out.active_server_id, "h1", "the backup's one in use, as it is here");
        let account = |id: &str| SavedServer { id: id.into(), kind: ServerKind::Plugin { id: "x".into() }, ..SavedServer::default() };
        let accounts = servers_restored(ServerList { servers: vec![account("a1")], active_server_id: "a1".into() }, ServerList { servers: vec![account("a1"), account("a2")], active_server_id: "a2".into() });
        assert_eq!(accounts.servers.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["a2", "a1"], "a service's second account is a profile of its own");
    }

    /// A restored group keeps only members that are saved profiles in no other group: one here stays in its
    /// group, the first group of the backup's takes one two of them held, and a group or a profile not saved
    /// is no member. A group left with none is still restored, and stays in use.
    #[test]
    fn restored_groups_hold_profiles_in_no_other_group() {
        let here = ServerList { servers: vec![group("g", &["a"]), profile("a")], active_server_id: "a".into() };
        let backed = ServerList { servers: vec![group("h", &["a", "b", "g", "gone", "b"]), group("k", &["a", "b"]), profile("b")], active_server_id: "k".into() };
        let l = servers_restored(ServerList { active_server_id: String::new(), ..here }, backed);
        let members = |g: &str| l.servers.iter().find(|s| s.id == g).map(|s| s.members.clone());
        assert_eq!((members("g"), members("h"), members("k")), (Some(vec!["a".to_string()]), Some(vec!["b".to_string()]), Some(vec![])));
        assert_eq!(l.active_server_id, "k", "the backup's group in use, though it holds none");
    }

    /// A profile checked while its picture changed keeps the new picture; one not saved keeps its own.
    #[test]
    fn a_checked_profile_keeps_the_picture_saved_meanwhile() {
        let saved = vec![profile_with_picture(profile("a"), "new.png".into())];
        let checked = |id: &str| SavedServer { name: "checked".into(), ..profile_with_picture(profile(id), "old.png".into()) };
        let kept = checked_profile_looks(saved.clone(), checked("a"));
        assert_eq!((kept.own_picture.as_deref(), kept.name.as_str()), (Some("new.png"), "checked"));
        assert_eq!(checked_profile_looks(saved, checked("b")).own_picture.as_deref(), Some("old.png"));
    }

    /// A profile here takes the backup's picture when it has none of its own, and keeps its own.
    #[test]
    fn a_restore_brings_back_a_picture_none_here_has() {
        let pictured = |id: &str, name: &str| profile_with_picture(profile(id), name.into());
        let here = ServerList { servers: vec![profile("a"), pictured("b", "b-here.png")], active_server_id: "a".into() };
        let backed = ServerList { servers: vec![pictured("a", "a-backed.png"), pictured("b", "b-backed.png")], active_server_id: "a".into() };
        let shown = |id: &str, l: &ServerList| l.servers.iter().find(|s| s.id == id).map(|s| (s.icon, s.own_picture.clone()));
        let l = servers_restored(here, backed);
        assert_eq!(shown("a", &l), Some((ProfileIcon::Picture, Some("a-backed.png".into()))));
        assert_eq!(shown("b", &l), Some((ProfileIcon::Picture, Some("b-here.png".into()))));
    }

    #[test]
    fn servers() {
        let s = |id: &str, name: &str| SavedServer { id: id.into(), name: name.into(), ..SavedServer::default() };
        let list = ServerList { servers: vec![s("a", "A"), s("b", "B")], active_server_id: "b".into() };
        let names = |l: &[SavedServer]| l.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
        let l = servers_activated(list.clone(), s("a", "A2"));
        assert_eq!(names(&l.servers), ["A2", "B"], "replaced where it stands");
        assert_eq!(l.active_server_id, "a");
        assert_eq!(names(&servers_activated(l, s("c", "C")).servers), ["A2", "B", "C"], "a new one goes last");
        let l = servers_updated(list.clone(), s("a", "A3"));
        assert_eq!((l.servers[0].name.as_str(), l.active_server_id.as_str()), ("A3", "b"));
        assert_eq!(servers_updated(list.clone(), s("z", "Z")).servers.len(), 2, "an unknown profile is not added");
        let l = servers_removed(list.clone(), "b".into());
        assert_eq!((l.servers.len(), l.active_server_id.as_str()), (1, "a"), "the one left takes over");
        assert_eq!(servers_removed(list.clone(), "a".into()).active_server_id, "b");
        let three = servers_activated(list.clone(), s("c", "C"));
        assert_eq!(servers_removed(three, "c".into()).active_server_id, "a", "the first one left takes over");
        assert_eq!(servers_removed(ServerList { servers: vec![s("a", "")], active_server_id: "a".into() }, "a".into()).active_server_id, "");
        assert_eq!((server_db_id(""), server_db_id("x1")), ("default".into(), "x1".into()));
        let id = new_server_id();
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(new_server_id(), new_server_id());

        // Server labels.
        assert_eq!(label("Home", "https://x"), "Home");
        assert_eq!(label(" ", "https://music.example.com:4533/navidrome"), "music.example.com:4533");
        assert_eq!(label("", "music.example.com/x"), "music.example.com");
        assert_eq!(label("", ""), "");

        // A folder stored alone, before a server could show several.
        let folders = |json: Value| server_from(&json).unwrap().music_folder_ids;
        assert_eq!(folders(serde_json::json!({"id": "a", "musicFolderId": "3"})), ["3"]);
        assert_eq!(folders(serde_json::json!({"id": "a", "musicFolderId": ""})), Vec::<String>::new());
        assert_eq!(folders(serde_json::json!({"id": "a", "musicFolderIds": ["3", "5"], "musicFolderId": "3"})), ["3", "5"]);

        // A profile's icon is kept; one stored before icons, or unknown here, is its letter.
        let icon = |json: Value| server_from(&json).unwrap().icon;
        assert_eq!(icon(serde_json::json!({"id": "a"})), ProfileIcon::Letter);
        assert_eq!(icon(serde_json::json!({"id": "a", "icon": "a-face-from-later"})), ProfileIcon::Letter);
        let pictured = SavedServer { id: "a".into(), picture: Some("https://p.example/{size}.jpg".into()), ..SavedServer::default() };
        assert_eq!(server_from(&server_json(&pictured)).unwrap().picture, pictured.picture, "the account's picture is kept");
        let own = |name: &str| server_from(&serde_json::json!({"id": "a", "icon": ProfileIcon::Picture.id(), "ownPicture": name})).map(|s| (s.icon, s.own_picture)).unwrap();
        assert_eq!(own("a-1.png"), (ProfileIcon::Picture, Some("a-1.png".into())));
        assert_eq!(own("../../secret"), (ProfileIcon::Letter, None), "a name leaving the pictures is none");
        for kept in ProfileIcon::ALL {
            assert_eq!(server_from(&server_json(&SavedServer { id: "a".into(), icon: kept, ..SavedServer::default() })).unwrap().icon, kept);
        }
        let letter = |user: &str, label: &str| profile_letter(SavedServer { user: user.into(), ..SavedServer::default() }, label.into());
        assert_eq!((letter("zoe", "Home"), letter(" ", "home"), letter("", " ")), ("Z".into(), "H".into(), String::new()));

        // A saved profile activated again is moved, not copied.
        let saved = SavedServer { id: "a1".into(), password: "old".into(), ..SavedServer::default() };
        let other = SavedServer { id: "b2".into(), ..SavedServer::default() };
        let list = ServerList { servers: vec![saved.clone(), other], active_server_id: "b2".into() };
        let l = servers_activated(list, SavedServer { password: "new".into(), ..saved });
        assert_eq!((l.servers.len(), l.active_server_id.as_str(), l.servers[0].password.as_str()), (2, "a1", "new"), "activated, not copied");

        // Login form.
        let h = parse_headers("X-Auth: a:b\n: nope\nno colon\n  CF-Id :  x  \nX-Auth: c");
        assert_eq!(h.len(), 2);
        assert_eq!(h["X-Auth"], "c", "the last one wins");
        assert_eq!(h["CF-Id"], "x");
        assert_eq!(server_headers_text(parse_headers("b: 2\na: 1")), "a: 1\nb: 2");
        assert_eq!(server_url_schemes("music.local".into()), ["https://", "http://"]);
        assert!(server_url_schemes("".into()).is_empty() && server_url_schemes("http://x".into()).is_empty());
        let p = SavedServer { url: " https://x ".into(), alt_url: " y ".into(), ..SavedServer::default() };
        let f = server_from_form(p, "A: 1".into());
        assert_eq!((f.url.as_str(), f.alt_url.as_str(), f.headers["A"].as_str()), ("https://x", "y", "1"));
    }

    /// Every kind is stored under its own name and read back; a profile saved before there were kinds
    /// is a server's.
    #[test]
    fn kinds_are_stored_by_name() {
        for kind in [ServerKind::Subsonic, ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, ServerKind::Local] {
            let p = SavedServer { id: "p".into(), kind, user: "u".into(), folders: vec!["/m/a".into(), "/m/b".into()], ..SavedServer::default() };
            assert_eq!(server_from(&server_json(&p)), Some(p));
        }
        assert_eq!(server_from(&serde_json::json!({"id": "a", "url": "https://x"})).unwrap().kind, ServerKind::Subsonic, "saved before kinds");
    }

    /// What the form holds comes back whole after its screen is made anew, whatever its kind.
    #[test]
    fn a_form_kept_comes_back_whole() {
        let typed = SavedServer {
            id: "new".into(),
            name: "Home".into(),
            url: "https://music.lan".into(),
            alt_url: "http://10.0.0.2:4533".into(),
            user: "me".into(),
            password: "secret".into(),
            headers: HashMap::from([("X-Key".into(), "1".into())]),
            allow_self_signed: true,
            client_cert: "certs/new.p12".into(),
            client_cert_password: "p12".into(),
            proxy: Some(SavedProxy { host: "proxy.lan".into(), port: 1080, login: None }),
            ..SavedServer::default()
        };
        let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into(), "b".into()], ..SavedServer::default() };
        for p in [typed, group, SavedServer { id: "p".into(), kind: ServerKind::Plugin { id: "fm.nori.x".into() }, ..SavedServer::default() }] {
            assert_eq!(server_form_restored(server_form_kept(p.clone())), Some(p));
        }
        assert_eq!(server_form_restored("not a form".into()), None);
        for kind in [ServerKind::Subsonic, ServerKind::Local, ServerKind::Group, ServerKind::Plugin { id: "fm.nori.x".into() }] {
            assert_eq!(server_kind_restored(server_kind_kept(kind.clone())), Some(kind));
        }
    }

    /// A profile's proxy is kept, with its login or without; a profile without one stores none.
    #[test]
    fn a_proxy_is_kept() {
        for login in [Some(ProxyLogin { user: "me".into(), password: "p@ss".into() }), Some(ProxyLogin { user: "me".into(), password: String::new() }), None] {
            let p = SavedServer { id: "p".into(), proxy: Some(SavedProxy { host: "::1".into(), port: 9050, login }), ..SavedServer::default() };
            assert_eq!(server_from(&server_json(&p)), Some(p));
        }
        assert!(server_json(&SavedServer::default()).get("proxy").is_none());
        let stored = serde_json::json!({"id": "p", "url": "https://x", "proxy": {"host": "proxy lan", "port": 1080}});
        assert_eq!(server_from(&stored).unwrap().proxy, None, "a stored proxy the form would refuse is none");
    }

    fn group(id: &str, members: &[&str]) -> SavedServer {
        SavedServer { id: id.into(), kind: ServerKind::Group, members: members.iter().map(|s| s.to_string()).collect(), ..SavedServer::default() }
    }

    fn profile(id: &str) -> SavedServer {
        SavedServer { id: id.into(), ..SavedServer::default() }
    }

    fn ids(servers: &[SavedServer]) -> Vec<&str> {
        servers.iter().map(|s| s.id.as_str()).collect()
    }

    /// A group's members come in its order, each once; one not saved and a group are not among them, and
    /// a profile has none.
    #[test]
    fn a_group_plays_from_its_members_in_order() {
        let servers = vec![group("g", &["yt", "g", "gone", "nd", "yt", "h"]), profile("yt"), profile("nd"), group("h", &["nd"])];
        assert_eq!(ids(&group_members(servers.clone(), servers[0].clone())), ["yt", "nd"]);
        assert!(group_members(servers.clone(), SavedServer { members: vec!["yt".into()], ..profile("p") }).is_empty(), "a profile is no group");
        let stored = server_json(&servers[0]);
        assert_eq!(server_from(&stored).unwrap(), servers[0], "kept");
        assert!(server_json(&servers[1]).get("members").is_none(), "a profile is stored as before");
        let made = group_new("Both".into(), vec!["yt".into()]);
        assert!(made.is_group() && made.name == "Both" && made.members == ["yt"] && !made.id.is_empty());
    }

    /// Taking a member out leaves it a profile; removing a profile takes it out of every group, and a
    /// group removed leaves its members profiles.
    #[test]
    fn members_and_groups_are_removed() {
        let list = ServerList { servers: vec![group("g", &["a", "b"]), profile("a"), profile("b")], active_server_id: "g".into() };
        assert_eq!(group_member_removed(list.servers[0].clone(), "a".into()).members, ["b"]);
        let removed = servers_removed(list.clone(), "a".into());
        assert_eq!((ids(&removed.servers), removed.servers[0].members.clone()), (vec!["g", "b"], vec!["b".to_string()]));
        let removed = servers_removed(list, "g".into());
        assert_eq!((ids(&removed.servers), removed.active_server_id.as_str()), (vec!["a", "b"], "a"), "its members stay profiles");
    }

    /// A profile list shows the groups and the profiles in no group; a member is listed only inside its
    /// group, and removing the group puts its members back on their own.
    #[test]
    fn members_are_listed_inside_their_group() {
        let servers = vec![profile("a"), group("g", &["b", "c"]), profile("b"), profile("c"), group("h", &[]), profile("d")];
        assert_eq!(ids(&profiles_listed(servers.clone())), ["a", "g", "h", "d"]);
        assert_eq!(profile_group(servers.clone(), "b".into()).map(|g| g.id), Some("g".into()));
        assert_eq!((profile_group(servers.clone(), "a".into()), profile_group(servers.clone(), "g".into())), (None, None), "on its own; a group");
        let removed = servers_removed(ServerList { servers, active_server_id: "a".into() }, "g".into());
        assert_eq!(ids(&profiles_listed(removed.servers)), ["a", "b", "c", "h", "d"], "its members on their own again");
    }

    fn into(g: &str, before: Option<&str>) -> ProfilePlace {
        ProfilePlace::Group { group: g.into(), before: before.map(String::from) }
    }

    fn alone(before: Option<&str>) -> ProfilePlace {
        ProfilePlace::Alone { before: before.map(String::from) }
    }

    /// A page lists each group as a folder, its members under it in its order, unless the viewer folded it.
    #[test]
    fn a_group_is_a_folder_of_its_members() {
        let servers = vec![profile("a"), group("g", &["c", "b"]), profile("b"), profile("c"), group("h", &["d"]), profile("d"), group("k", &[])];
        let rows = |folded: &[&str]| profile_rows(&servers, &folded.iter().map(|f| f.to_string()).collect::<Vec<_>>()).into_iter().map(|r| (r.id, r.group)).collect::<Vec<_>>();
        let row = |id: &str, g: Option<&str>| (id.to_string(), g.map(String::from));
        assert_eq!(rows(&[]), [row("a", None), row("g", None), row("c", Some("g")), row("b", Some("g")), row("h", None), row("d", Some("h")), row("k", None)]);
        assert_eq!(rows(&["g", "k"]), [row("a", None), row("g", None), row("h", None), row("d", Some("h")), row("k", None)]);
    }

    /// A profile is put at a place among a group's members, leaving any other group, or among the profiles
    /// listed; a group only among those. Put where it is, not saved, or into a group that isn't, nothing
    /// moves; what is in use stays in use.
    #[test]
    fn a_profile_is_put_at_a_place_in_a_group_or_the_list() {
        let list = ServerList { servers: vec![profile("a"), group("g", &["b", "c"]), profile("b"), group("h", &["d"]), profile("c"), profile("d")], active_server_id: "b".into() };
        let placed = |id: &str, to: ProfilePlace, agreed: &[&str]| servers_profile_placed(list.clone(), id.into(), to, agreed.iter().map(|g| g.to_string()).collect());
        let members = |l: &ServerList, g: &str| l.servers.iter().find(|s| s.id == g).unwrap().members.clone();
        let listed = |l: &ServerList| profiles_listed(l.servers.clone()).into_iter().map(|s| s.id).collect::<Vec<_>>();
        let joined = placed("a", into("g", None), &[]).unwrap();
        assert_eq!((members(&joined, "g"), listed(&joined), joined.active_server_id.as_str()), (vec!["b".to_string(), "c".into(), "a".into()], vec!["g".to_string(), "h".into()], "b"));
        assert_eq!(members(&placed("a", into("g", Some("c")), &[]).unwrap(), "g"), ["b", "a", "c"], "before a member");
        let moved = placed("b", into("h", Some("d")), &[]).unwrap();
        assert_eq!((members(&moved, "g"), members(&moved, "h")), (vec!["c".to_string()], vec!["b".to_string(), "d".into()]), "from one group to another");
        assert_eq!(members(&placed("b", into("g", None), &[]).unwrap(), "g"), ["c", "b"], "among its own group's members");
        let out = placed("c", alone(Some("h")), &[]).unwrap();
        assert_eq!((members(&out, "g"), listed(&out)), (vec!["b".to_string()], vec!["a".to_string(), "g".into(), "c".into(), "h".into()]), "out, before a listed one");
        assert_eq!(listed(&placed("c", alone(None), &[]).unwrap()), ["a", "g", "h", "c"], "out, last");
        assert_eq!(listed(&placed("d", alone(Some("a")), &["h"]).unwrap()), ["d", "a", "g"], "its group, left empty, goes");
        assert_eq!(listed(&placed("h", alone(Some("a")), &[]).unwrap()), ["h", "a", "g"], "a group among the listed");
        assert_eq!(listed(&placed("a", alone(None), &[]).unwrap()), ["g", "h", "a"], "a profile among the listed");
        for (what, after) in [
            ("a group into a group", placed("h", into("g", None), &[])),
            ("into a group not saved", placed("a", into("gone", None), &[])),
            ("into a profile", placed("a", into("b", None), &[])),
            ("a profile not saved", placed("gone", into("g", None), &[])),
            ("listed where it is", placed("a", alone(Some("g")), &[])),
            ("a member where it is", placed("b", into("g", Some("c")), &[])),
            ("the last member, last", placed("c", into("g", None), &[])),
        ] {
            assert_eq!(after, None, "{what}");
        }
    }

    /// Moving a group's last member asks to remove the group first; a group that keeps a member, or a
    /// profile in no group, asks nothing.
    #[test]
    fn moving_a_last_member_empties_its_group() {
        let servers = vec![group("g", &["a", "b"]), group("h", &["c"]), profile("a"), profile("b"), profile("c"), profile("d")];
        let empties = |id: &str, to: ProfilePlace| profile_place_empties(servers.clone(), id.into(), to).into_iter().map(|g| g.id).collect::<Vec<_>>();
        assert_eq!(empties("c", alone(None)), ["h"]);
        assert_eq!(empties("c", into("g", None)), ["h"], "into another group");
        assert!(empties("a", alone(None)).is_empty(), "b stays");
        assert!(empties("d", into("g", None)).is_empty(), "in no group");
        assert!(empties("a", into("g", Some("b"))).is_empty(), "where it is");
    }

    /// A move happens only once the user agreed to remove every group it empties, as the profiles are when
    /// it happens: a profile still in two groups from 1.3.0 empties both, and a group that gained a
    /// member, or one that went, since the user was asked moves nothing.
    #[test]
    fn a_move_needs_every_emptied_group_agreed_to() {
        let list = |servers: Vec<SavedServer>| ServerList { servers, active_server_id: "a".into() };
        let agreed = |ids: &[&str]| ids.iter().map(|g| g.to_string()).collect::<Vec<_>>();
        let twice = list(vec![group("g", &["a"]), group("h", &["a"]), profile("a")]);
        assert_eq!(profile_place_empties(twice.servers.clone(), "a".into(), alone(None)).into_iter().map(|g| g.id).collect::<Vec<_>>(), ["g", "h"], "both groups");
        assert_eq!(servers_profile_placed(twice.clone(), "a".into(), alone(None), agreed(&["g"])), None, "one of the two agreed to");
        let moved = servers_profile_placed(twice.clone(), "a".into(), alone(None), agreed(&["h", "g"])).unwrap();
        assert_eq!((ids(&moved.servers), moved.active_server_id.as_str()), (vec!["a"], "a"), "out of both, which go");
        let in_use = ServerList { servers: vec![group("g", &["a"]), profile("a"), profile("b")], active_server_id: "g".into() };
        let moved = servers_profile_placed(in_use, "a".into(), alone(Some("b")), agreed(&["g"])).unwrap();
        assert_eq!((ids(&moved.servers), moved.active_server_id.as_str()), (vec!["a", "b"], "a"), "the group in use goes, the first profile listed in use");
        let asked = list(vec![group("g", &["a"]), group("h", &["c"]), profile("a"), profile("b"), profile("c")]);
        let gained = list(vec![group("g", &["a", "b"]), group("h", &["c"]), profile("a"), profile("b"), profile("c")]);
        assert_eq!(servers_profile_placed(gained, "a".into(), into("h", None), agreed(&["g"])), None, "g gained b since");
        let went = list(vec![group("g", &["a"]), profile("a"), profile("b"), profile("c")]);
        assert_eq!(servers_profile_placed(went, "a".into(), into("h", None), agreed(&["g"])), None, "h went since");
        assert_eq!(servers_profile_placed(asked.clone(), "a".into(), into("h", None), Vec::new()), None, "g empties, nothing agreed");
        assert!(servers_profile_placed(asked, "a".into(), into("h", None), agreed(&["g"])).is_some());
    }

    /// Two profiles in no group make a new group in the first one's place, it and then the other.
    #[test]
    fn two_profiles_make_a_group() {
        let list = ServerList { servers: vec![profile("a"), profile("b"), profile("c")], active_server_id: "c".into() };
        let made = servers_grouped(list.clone(), "b".into(), "c".into(), "Both".into());
        let g = &made.servers[1];
        assert_eq!((g.is_group(), g.name.as_str(), g.members.clone(), made.active_server_id.as_str()), (true, "Both", vec!["b".to_string(), "c".into()], "c"));
        assert_eq!(ids(&profiles_listed(made.servers.clone())), ["a", g.id.as_str()]);
        assert_eq!(servers_grouped(list.clone(), "gone".into(), "a".into(), "X".into()), list, "onto a profile not saved");
        // Each must still be a profile in no group, and two, when the name is given.
        let grouped = ServerList { servers: vec![group("g", &["a"]), profile("a"), profile("b")], active_server_id: "b".into() };
        for (what, onto, id) in [("onto a member", "a", "b"), ("a member dropped", "b", "a"), ("on itself", "b", "b"), ("one gone", "b", "gone"), ("onto a group", "g", "b")] {
            assert_eq!(servers_grouped(grouped.clone(), onto.into(), id.into(), "X".into()), grouped, "{what}");
        }
    }

    /// Removing the profile in use activates the first one listed, never a member hidden in a group.
    #[test]
    fn removing_the_one_in_use_activates_one_listed() {
        let list = ServerList { servers: vec![profile("b"), group("h", &["b"]), group("g", &[]), profile("c")], active_server_id: "g".into() };
        assert_eq!(servers_removed(list, "g".into()).active_server_id, "h");
    }

    /// A picture shows while its file is named; any other icon lets it go, and one stored without its file
    /// is the letter.
    #[test]
    fn a_picture_is_an_icon_of_its_own() {
        let pictured = profile_with_picture(profile("a"), "a-1.png".into());
        assert_eq!((pictured.icon, pictured.own_picture.as_deref()), (ProfileIcon::Picture, Some("a-1.png")));
        assert_eq!(server_from(&server_json(&pictured)), Some(pictured.clone()), "kept");
        let faced = profile_with_icon(pictured.clone(), ProfileIcon::Sing);
        assert_eq!((faced.icon, faced.own_picture), (ProfileIcon::Sing, None));
        assert_eq!(profile_with_icon(profile("a"), ProfileIcon::Picture).icon, ProfileIcon::Letter, "no picture to show");
        let stored = serde_json::json!({"id": "a", "icon": "picture"});
        assert_eq!(server_from(&stored).map(|s| (s.icon, s.own_picture)), Some((ProfileIcon::Letter, None)));
        let stored = serde_json::json!({"id": "a", "icon": "sing", "ownPicture": "a-1.png"});
        assert_eq!(server_from(&stored).map(|s| (s.icon, s.own_picture)), Some((ProfileIcon::Sing, None)));
    }

    /// What is in use after a sign-in: an added profile; after a saved one's form, whatever was, whichever
    /// profile or group that is. A change to the profile in use or one of its
    /// members reaches it; to any other, nothing.
    #[test]
    fn a_sign_in_switches_only_for_a_profile_added() {
        let list = ServerList { servers: vec![group("g", &["a"]), group("h", &["b"]), profile("a"), profile("b"), profile("c")], active_server_id: String::new() };
        let edited = |id: &str| SavedServer { url: "https://moved.example".into(), ..profile(id) };
        // (in use, saved, how) -> in use after, and whether the change reaches it
        let cases = [
            ("a", edited("a"), SignIn::Edited, "a", true),
            ("g", edited("a"), SignIn::Edited, "g", true),
            ("b", edited("a"), SignIn::Edited, "b", false),
            ("h", edited("a"), SignIn::Edited, "h", false),
            ("g", profile("d"), SignIn::Added, "d", true),
            ("g", edited("b"), SignIn::Added, "b", true),
        ];
        for (in_use, saved, how, after_in_use, reaches) in cases {
            let id = saved.id.clone();
            let label = format!("{in_use} in use, {id} for {how:?}");
            let after = servers_signed_in(ServerList { active_server_id: in_use.into(), ..list.clone() }, saved.clone(), how.clone());
            assert_eq!(after.active_server_id, after_in_use, "{label}");
            assert_eq!(after.servers.iter().find(|s| s.id == id), Some(&saved), "{label}: kept");
            assert_eq!(in_use_holds(after.clone(), id.clone()), reaches, "{label}");
        }
    }

    /// The group in use opens again when a saved profile's removal, or a change of its members, leaves it
    /// playing from other profiles; a profile it does not hold, or a member renamed, leaves it open.
    #[test]
    fn the_group_in_use_is_remade_when_its_members_change() {
        let list = ServerList { servers: vec![group("g", &["a", "b"]), profile("a"), profile("b"), profile("c")], active_server_id: "g".into() };
        let renamed = servers_updated(list.clone(), SavedServer { name: "B".into(), ..profile("b") });
        let moved = servers_profile_placed(list.clone(), "b".into(), into("g", Some("a")), Vec::new()).unwrap();
        let alone = ServerList { active_server_id: "a".into(), ..list.clone() };
        for (what, before, after, remade) in [
            ("a member removed", &list, servers_removed(list.clone(), "b".into()), true),
            ("another profile removed", &list, servers_removed(list.clone(), "c".into()), false),
            ("the group removed", &list, servers_removed(list.clone(), "g".into()), true),
            ("a member renamed", &list, renamed, false),
            ("a member moved", &list, moved, true),
            ("a profile in use, another removed", &alone, servers_removed(alone.clone(), "b".into()), false),
        ] {
            assert_eq!(in_use_remade(before.clone(), after), remade, "{what}");
        }
    }

    /// A move leaves the profile open as it was, has the group open take a profile joining it in place,
    /// opens it again once it lost one or is another, and gives way once the group open went with it.
    #[test]
    fn a_move_tells_what_the_profile_open_does() {
        let list = |active: &str| ServerList { servers: vec![group("g", &["a"]), group("h", &["b", "c"]), profile("a"), profile("b"), profile("c"), profile("d")], active_server_id: active.into() };
        let moved = |active: &str, id: &str, to: ProfilePlace, gone: &[&str]| {
            let gone: Vec<String> = gone.iter().map(|g| g.to_string()).collect();
            let after = servers_profile_placed(list(active), id.into(), to, gone.clone()).unwrap();
            in_use_after(list(active), after, id.into(), gone)
        };
        assert_eq!(moved("h", "d", into("h", None), &[]), InUseAfter::Joined);
        assert_eq!(moved("h", "b", alone(None), &[]), InUseAfter::Reopens, "a member out");
        assert_eq!(moved("h", "c", into("h", Some("b")), &[]), InUseAfter::Reopens, "its members reordered");
        assert_eq!(moved("g", "a", into("h", None), &["g"]), InUseAfter::Went);
        assert_eq!(moved("d", "a", into("h", None), &["g"]), InUseAfter::Same);
        assert_eq!(moved("b", "b", alone(None), &[]), InUseAfter::Same, "a profile in use, moved");
    }

    /// A profile that merged others in as its sources (1.2.1) loads as a group of it and them, named and
    /// marked as it was, before it in the list and in use where it was. The profile stands alone again,
    /// without the name: one row is called "Home", not two. A playlist pinned by id alone stays pinned in
    /// each profile and in the group, which keeps the playlists of nori's own. The merged profile's
    /// scrobbling account, which every play in it went to, is each source's too.
    #[test]
    fn a_merged_profile_becomes_a_group() {
        let account = serde_json::json!({"id": "s1", "kind": "listenbrainz", "on": true, "key": "token", "user": "listener"});
        let stored = serde_json::json!([
            {"id": "a1", "kind": "subsonic", "name": "Home", "url": "https://nd", "user": "me", "icon": "satisfied", "sources": ["b2", "gone", "a1"], "scrobblers": [account]},
            {"id": "b2", "kind": "local", "name": "Records"},
            {"id": "c3", "kind": "subsonic", "url": "https://other", "user": "you"},
        ]).to_string();
        let old = raw(&[("servers", t(&stored)), ("activeServerId", t("a1")), ("pinnedPlaylists", t("p1"))]);
        assert!(merged(&old));
        let p = load(&old);
        let g = &p.servers[0];
        assert_eq!((g.id.as_str(), &g.kind, g.name.as_str(), g.icon, g.members.clone()), ("a1-group", &ServerKind::Group, "Home", ProfileIcon::Satisfied, vec!["a1".to_string(), "b2".to_string()]));
        assert_eq!(ids(&p.servers), ["a1-group", "a1", "b2", "c3"]);
        assert_eq!(p.active_server_id, "a1-group");
        assert!(server_json(&p.servers[1]).get("sources").is_none() && server_json(&p.servers[1]).get("members").is_none(), "the profile stands alone");
        assert_eq!(p.servers.iter().map(|s| label(&s.name, &s.url)).collect::<Vec<_>>(), ["Home", "nd", "Records", "other"]);
        let accounts = |at: usize| p.servers[at].scrobblers.iter().map(|a| a.id.as_str()).collect::<Vec<_>>();
        assert_eq!((accounts(1), accounts(2), accounts(3)), (vec!["s1"], vec!["s1"], vec![]), "the source scrobbles where the merged profile did");
        let pin = |source: &str| nori_model::ItemKey { source: Some(source.into()), id: "p1".into() };
        for profile in ["a1-group", "a1", "b2", "c3"] {
            assert!(home_of(&p, profile).iter().any(|s| s.kind == HomeKind::Playlist { key: pin(profile) }), "{profile}: the playlist pinned in each profile");
        }
        assert_eq!(load(&save(&p)), p, "kept as a group from then on");
        assert!(!merged(&save(&p)));
        let elsewhere = load(&raw(&[("servers", t(&stored)), ("activeServerId", t("c3"))]));
        assert_eq!(elsewhere.active_server_id, "c3", "another profile in use stays in use");
    }

    /// A merged profile without a name of its own (1.2.1) loads as a group named by its members.
    #[test]
    fn a_merged_profile_without_a_name_is_named_by_its_members() {
        let stored = serde_json::json!([
            {"id": "a1", "kind": "subsonic", "url": "http://10.0.2.2:4533", "user": "admin", "sources": ["b2", "c3"]},
            {"id": "b2", "kind": "subsonic", "url": "http://10.0.2.2:4533", "user": "bob"},
            {"id": "c3", "kind": "local"},
        ]).to_string();
        let p = load(&raw(&[("servers", t(&stored)), ("activeServerId", t("a1"))]));
        assert_eq!(p.servers[0].name, "admin, bob", "a member its provider names is left out");
    }

    /// A group's member is called by its name, else by who signs in (with its server where another
    /// member has that account too), else by its server; nothing when it has none of them, for its
    /// provider to name it.
    #[test]
    fn a_member_is_called_by_its_account() {
        let profile = |id: &str, name: &str, url: &str, user: &str| SavedServer { id: id.into(), name: name.into(), url: url.into(), user: user.into(), ..SavedServer::default() };
        let members = vec![
            profile("a", "", "http://10.0.2.2:4533", "admin"),
            profile("b", "", "http://10.0.2.2:4533", "bob"),
            profile("c", "", "https://music.example/rest", "admin"),
            profile("d", "Home", "http://10.0.2.2:4533", "admin"),
            profile("e", "", "https://other.example", ""),
            SavedServer { id: "f".into(), kind: ServerKind::Local, ..SavedServer::default() },
        ];
        let called: Vec<String> = members.iter().map(|s| member_label(members.clone(), s.clone())).collect();
        assert_eq!(called, ["admin@10.0.2.2:4533", "bob", "admin@music.example", "Home", "other.example", ""]);
        assert_eq!(member_label(members[..2].to_vec(), members[0].clone()), "admin", "no other member has that account");
        // Under what it is called, a group's row says the rest: the server of an account, the account of a name.
        let under: Vec<MemberUnder> = members.iter().map(|s| member_under(members.clone(), s.clone())).collect();
        let text = |t: &str| MemberUnder::Text { text: t.into() };
        assert_eq!(under, [MemberUnder::Nothing, text("10.0.2.2:4533"), MemberUnder::Nothing, text("admin"), MemberUnder::NoUser, MemberUnder::NoUser]);
    }

    /// A group's line names its members, unless they are what it is called: a 1.2.1 group named by them.
    #[test]
    fn a_group_named_by_its_members_has_no_line() {
        let account = |id: &str, user: &str| SavedServer { id: id.into(), url: "http://10.0.2.2:4533".into(), user: user.into(), ..SavedServer::default() };
        let local = SavedServer { id: "l".into(), kind: ServerKind::Local, ..SavedServer::default() };
        let servers = vec![account("a", "admin"), account("b", "bob"), local];
        let group = |name: &str, members: &[&str]| SavedServer { id: "g".into(), kind: ServerKind::Group, name: name.into(), members: members.iter().map(|m| m.to_string()).collect(), ..SavedServer::default() };
        let line = |g: SavedServer| group_line(servers.clone(), g).map(|ms| ms.iter().map(|m| m.id.clone()).collect::<Vec<_>>());
        assert_eq!(line(group("admin, bob", &["a", "b"])), None);
        assert_eq!(line(group("Home", &["a", "b"])), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(line(group("admin, bob", &["a", "b", "l"])), Some(vec!["a".to_string(), "b".to_string(), "l".to_string()]), "its provider names a member the name leaves out");
        assert_eq!(line(group("", &[])), Some(vec![]), "an empty group says so");
    }

    /// A profile's scrobbling accounts are kept; one of a kind nori doesn't have is left out.
    #[test]
    fn scrobbling_accounts_are_kept() {
        let lb = SavedScrobbler { id: "c".into(), kind: ScrobblerKind::ListenBrainz, on: true, key: "t".into(), user: "me".into(), ..Default::default() };
        let fm = SavedScrobbler { id: "d".into(), key: "k".into(), secret: "s".into(), session: "sk".into(), ..Default::default() };
        let p = SavedServer { id: "p".into(), scrobblers: vec![lb.clone(), fm.clone()], ..SavedServer::default() };
        assert_eq!(server_from(&server_json(&p)), Some(p.clone()));
        let stored = serde_json::json!({"id": "p", "scrobblers": [{"id": "x", "kind": "a-service-from-later"}, scrobbler_json(&lb)]});
        assert_eq!(server_from(&stored).unwrap().scrobblers, std::slice::from_ref(&lb));

        let off = SavedScrobbler { on: false, ..lb.clone() };
        let e = SavedScrobbler { id: "e".into(), ..fm.clone() };
        let edited = profile_scrobbler_put(profile_scrobbler_put(p, off.clone()), e.clone());
        assert_eq!(edited.scrobblers, [off.clone(), fm.clone(), e.clone()], "in place, then after");
        assert_eq!(profile_scrobbler_removed(edited, "d".into()).scrobblers, [off, e]);
    }

    /// A profile of the built-in YouTube Music is the plugin's, keeping its id and name; its account
    /// stayed behind, so it opens signed out.
    #[test]
    fn built_in_youtube_music_becomes_the_plugin() {
        let stored = serde_json::json!([{"id": "a", "kind": "youtubeMusic", "name": "Mine", "user": "me"}, {"id": "b", "kind": "subsonic", "user": "u"}]).to_string();
        let kept = (SERVERS.load)(Some(&stored), Vec::new());
        let plugin = ServerKind::Plugin { id: "fm.nori.youtube-music".into() };
        let read: Vec<_> = kept.iter().map(|s| (s.id.as_str(), &s.kind, s.name.as_str(), s.user.as_str())).collect();
        assert_eq!(read, vec![("a", &plugin, "Mine", ""), ("b", &ServerKind::Subsonic, "", "u")]);
    }

    fn sound() -> SoundSettings {
        sound_from("{}").unwrap()
    }

    #[test]
    fn eq_edits() {
        let flat = NamedPreset { kind: nori_model::PresetKind::Flat, preamp_db: 0.0, bands: vec![] };
        let s = apply_preset(SoundSettings { eq_preamp_db: Some(-4.0), ..sound() }, &flat);
        assert!(s.eq_enabled);
        assert_eq!(s.eq_preamp_db, None, "a pre-amp of 0 is automatic");
        assert_eq!(s.eq_bands, []);
        let bass = NamedPreset { kind: nori_model::PresetKind::BassBoost, preamp_db: -6.0, bands: vec![nori_model::EqBand { kind: EqKind::LowShelf, freq: 100.0, gain_db: 6.0, q: 0.7 }] };
        let s = apply_preset(sound(), &bass);
        assert_eq!(s.eq_preamp_db, Some(-6.0));
        assert_eq!(s.eq_bands, [band_from(1, 100.0, 6.0, 0.7, 0)]);

        let added = add_band(add_band(sound(), 200.0, 3.0), 4000.0, -2.0);
        assert_eq!(added.eq_bands, [band_from(0, 200.0, 3.0, 1.0, 0), band_from(0, 4000.0, -2.0, 1.0, 0)], "where it was put, after the others");
        assert_eq!(remove_band(added.clone(), 0).eq_bands, [band_from(0, 4000.0, -2.0, 1.0, 0)]);
        assert_eq!(remove_band(added.clone(), 99).eq_bands, added.eq_bands);
        assert_eq!(remove_band(remove_band(added, 1), 0).eq_bands, [], "the last band goes too");

        // Graphic edits.
        let g = SoundSettings { eq_mode: EqMode::Graphic, ..sound() };
        let moved = set_graphic(g.clone(), 3, 20.0);
        assert_eq!(moved.eq_graphic[3], 12.0, "held to the range");
        assert_eq!(moved.eq_bands, g.eq_bands, "the parametric bands are left alone");
        assert_eq!(set_graphic(g.clone(), 10, 3.0), g, "past the end: nothing");
        // Automatic pre-amp: the largest slider paid back.
        let loud = set_graphic(set_graphic(g.clone(), 0, 6.0), 5, -9.0);
        assert_eq!(SoundSettings { eq_enabled: true, ..loud.clone() }.effective_preamp_db(), -6.0);
        // A preset lands on the sliders; the bands are kept for when parametric comes back.
        let bass = NamedPreset { kind: nori_model::PresetKind::BassBoost, preamp_db: -6.0, bands: vec![nori_model::EqBand { kind: EqKind::LowShelf, freq: 100.0, gain_db: 6.0, q: 0.7 }] };
        let p = apply_preset(loud.clone(), &bass);
        assert!(p.eq_enabled && p.eq_preamp_db.is_none());
        assert!(p.eq_graphic[0] > 5.0 && p.eq_graphic[9].abs() < 0.1, "{:?}", p.eq_graphic);
        assert_eq!(p.eq_bands, loud.eq_bands);
        assert_eq!(eq_reset_bands(p.clone()).eq_graphic, vec![0.0; 10]);
        assert_eq!(eq_reset_bands(p.clone()).eq_bands, p.eq_bands, "reset is the one in use");
        // Filters imported on the parametric equalizer stay filters there; the graphic one fits them (below).
        let imported = import(SoundSettings { eq_mode: EqMode::Parametric, ..p }, "Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n").unwrap();
        assert_eq!(imported.eq_mode, EqMode::Parametric);
        // Another layout draws the same curve.
        assert_eq!(relayout_graphic(&[0.0, 2.0, 4.0, 6.0, 4.0, 2.0, 0.0, -2.0, -4.0, -6.0], 31).len(), 31);
        assert_eq!(decode_graphic("1,2,3"), None, "not a layout");
        assert_eq!(decode_graphic(&["99"; 10].join(",")), Some(vec![12.0; 10]));

        // Eq mode migration.
        assert_eq!(load(&HashMap::new()).eq_mode, EqMode::Graphic, "a new install");
        // From before this version, with only the defaults: nothing was set up, so graphic.
        assert_eq!(load(&stored_before(StoredPrefs::default())).eq_mode, EqMode::Graphic);
        assert_eq!(load(&stored_before(StoredPrefs { eq_bands: ten_flat_bands(), ..StoredPrefs::default() })).eq_mode, EqMode::Graphic, "the old flat bands");
        // From before, with a parametric equalizer in any form: it stays.
        let d = StoredPrefs::default();
        let mut moved = ten_flat_bands();
        moved[3].gain_db = 2.5;
        let bass = vec![band_from(1, 100.0, 6.0, 0.7, 0)];
        for (what, p) in [
            ("a band moved", StoredPrefs { eq_bands: moved, ..d.clone() }),
            ("a preset or an AutoEQ curve", StoredPrefs { eq_bands: bass, eq_preamp_db: Some(-6.0), ..d.clone() }),
            ("a band added", StoredPrefs { eq_bands: add_band(StoredPrefs { eq_bands: ten_flat_bands(), ..d.clone() }.sound(), 1000.0, 0.0).eq_bands, ..d.clone() }),
            ("the equalizer on, flat", StoredPrefs { eq_enabled: true, ..d.clone() }),
            ("a pre-amp of its own", StoredPrefs { eq_preamp_db: Some(-3.0), ..d.clone() }),
        ] {
            assert_eq!(load(&stored_before(p)).eq_mode, EqMode::Parametric, "{what}");
        }
        // Once chosen, the choice is what is read, whatever else is stored.
        let chosen = StoredPrefs { eq_mode: EqMode::Graphic, eq_enabled: true, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..d.clone() };
        assert_eq!(load(&save(&chosen)).eq_mode, EqMode::Graphic);
        assert_eq!(load(&save(&StoredPrefs { eq_mode: EqMode::Parametric, ..d.clone() })).eq_mode, EqMode::Parametric);
        // A sound profile with a curve in it counts; a flat or switched-off one does not.
        assert!(profile_parametric(&sound_json(&SoundSettings { eq_enabled: true, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..sound() })));
        assert!(!profile_parametric(&sound_json(&SoundSettings { eq_enabled: false, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..sound() })));
        assert!(!profile_parametric(&sound_json(&SoundSettings { eq_enabled: true, ..sound() })));
        assert!(!profile_parametric("not json"));

        // Import parametric preset.
        let s = import(sound(), "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n").unwrap();
        assert!(s.eq_enabled);
        assert_eq!(s.eq_preamp_db, Some(-6.2));
        assert_eq!(s.eq_bands.len(), 1);
        assert!(matches!(import(sound(), "Preamp: 0 dB\n"), Err(SoundError::NoFilters)));
        let zero = import(sound(), "Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n").unwrap();
        assert_eq!(zero.eq_preamp_db, Some(0.0), "an imported pre-amp is kept even at 0");

        // Correction fits graphic sliders.
        let graphic = include_str!("../../player/testdata/graphiceq/sennheiser-hd-600.txt");
        let parametric = include_str!("../../player/testdata/graphiceq/sennheiser-hd-600.parametric.txt");
        let g = SoundSettings { eq_mode: EqMode::Graphic, eq_enabled: false, ..sound() };
        let s = import(g.clone(), graphic).unwrap();
        assert!(s.eq_enabled && s.eq_mode == EqMode::Graphic, "it stays on the graphic equalizer");
        assert_eq!(s.eq_graphic.len(), 10);
        assert_eq!(s.eq_bands, g.eq_bands, "the parametric bands are left as they were");
        assert_eq!(s.eq_graphic_target.len(), nori_player::graphic::TARGET_POINTS);
        let preamp = s.eq_preamp_db.unwrap();
        assert!(preamp < -3.0, "the pre-amp pays back the boost: {preamp}");
        // The filters, where there is no curve, are a target too.
        assert!(import(g.clone(), parametric).unwrap().eq_graphic.iter().any(|v| *v != 0.0));
        assert!(matches!(import(g, "Preamp: 0 dB\n"), Err(SoundError::NoFilters)));
        // Another layout is fitted to the correction again, not stretched from the ten sliders.
        let p = StoredPrefs::default().with_sound(s.clone());
        let l = set_by_name(&p, "eqLayout", "31").unwrap().prefs;
        let t: Vec<f64> = s.eq_graphic_target.iter().map(|v| *v as f64).collect();
        let fitted = nori_player::graphic::fit_target(&t, 31, 12.0).unwrap();
        assert_eq!(l.eq_graphic, fitted.sliders.iter().map(|v| *v as f32).collect::<Vec<_>>());
        assert_eq!(l.eq_graphic_target, s.eq_graphic_target);
        // Moved by hand, a preset or a reset: the correction is gone.
        assert!(set_graphic(s.clone(), 0, 1.0).eq_graphic_target.is_empty());
        assert!(eq_reset_bands(s.clone()).eq_graphic_target.is_empty());
        // And it travels in a sound profile.
        assert_eq!(sound_from(&sound_json(&s)).unwrap(), s);
        // How closely it is followed, for the screen.
        let f = crate::dsp::graphic_follow(s.eq_graphic.clone(), s.eq_graphic_target.clone()).unwrap();
        assert!(f.rms_db > 0.0 && f.rms_db < 2.0 && f.max_db >= f.rms_db);
        assert!(crate::dsp::graphic_follow(s.eq_graphic, Vec::new()).is_none());
    }

    /// Settings as an install from before the graphic equalizer stored them: everything but the choice.
    fn stored_before(p: StoredPrefs) -> HashMap<String, PrefValue> {
        let mut raw = save(&p);
        raw.remove(EQ_MODE_KEY);
        raw
    }

    #[test]
    fn headphone_sound() {
        let p = StoredPrefs::default();
        assert!(!p.sound_chain_on());
        let natural = StoredPrefs { headphone: HeadphoneSound::Natural, ..p.clone() };
        assert!(natural.sound_chain_on() && natural.headphone.crossfeed_db() > 0.0 && natural.effects().player().virtualizer == 0.0, "crossfeed alone");
        let wide = StoredPrefs { headphone: HeadphoneSound::Wide, ..p };
        assert!(wide.sound_chain_on() && wide.headphone.crossfeed_db() == 0.0 && wide.effects().player().virtualizer > 0.0, "the virtualizer alone");
    }

    #[test]
    fn a_cover_is_dyed_between_the_seasons_light_and_dark_paper() {
        use nori_look::theme::{palette, Season};
        // (theme, dark) -> the paper; 10 July is Summer's. Midnight's dark paper is black, its light one the season's.
        for (theme, dark, want) in [
            (ThemeMode::Light, false, palette(Some(Season::Summer), 7, 10, false, false, false)),
            (ThemeMode::Light, true, palette(Some(Season::Summer), 7, 10, false, true, false)),
            (ThemeMode::Midnight, false, palette(Some(Season::Summer), 7, 10, false, false, false)),
            (ThemeMode::Midnight, true, palette(Some(Season::Summer), 7, 10, false, true, true)),
        ] {
            assert_eq!(season_palette(ThemeSeason::Follow, theme, dark, 7, 10, false), want, "{theme:?} dark {dark}");
        }
        assert_eq!(season_palette(ThemeSeason::Winter, ThemeMode::Midnight, true, 7, 10, false).page, 0xFF00_0000);
    }

    #[test]
    fn following_off_keeps_the_calendars_season() {
        for (follow, month, day, southern, value) in [(true, 10, 19, false, "FOLLOW"), (false, 10, 19, false, "AUTUMN"), (false, 10, 19, true, "SPRING"), (false, 1, 5, false, "WINTER")] {
            let v = season_follow_value(follow, month, day, southern);
            assert_eq!(v, value, "{follow} {day}/{month} south {southern}");
            assert_eq!(set_by_name(&StoredPrefs::default(), "season", v).map(|c| season_of(c.prefs.season)), Some(if follow { None } else { Some(nori_look::theme::season_now(month, day, southern).season) }));
        }
    }

    #[test]
    fn midnight_is_dark_and_wears_no_cover_colors() {
        use ThemeMode::*;
        let modes = [System, Light, Dark, Midnight];
        assert_eq!(modes.map(|m| m.is_dark(false)), [false, false, true, true]);
        assert_eq!(modes.map(|m| m.is_dark(true)), [true, false, true, true]);
        assert_eq!(modes.map(ThemeMode::covers_tint_pages), [true, true, true, false]);
    }

    #[test]
    fn nearest_level() {
        assert_eq!([-30.0, -23.0, -20.0, -18.0, -16.0, -14.0, -9.0].map(Level::nearest), [Level::Quiet, Level::Quiet, Level::Normal, Level::Normal, Level::Loud, Level::Loud, Level::Loud], "halfway is the louder one");
    }

    #[test]
    fn storage_index_files_match_db() {
        let names = ["nori.db", "nori.db-wal", "nori.db-shm", "nori.db-journal", "certs", "other.db", "nori.db.bak"].map(String::from).to_vec();
        assert_eq!(storage_index_files(names), [0, 1, 2]);
    }

    #[test]
    fn a_member_opens_on_its_own() {
        let home = SavedServer { id: "home".into(), name: "Home".into(), kind: ServerKind::Group, members: vec!["work".into()], ..Default::default() };
        let work = SavedServer { id: "work".into(), name: "Work".into(), url: "https://old.example".into(), ..Default::default() };
        let list = ServerList { servers: vec![home, work.clone()], active_server_id: "home".into() };
        let updated = servers_activated(list, SavedServer { url: "https://new.example".into(), ..work });
        assert_eq!(updated.active_server_id, "work", "a group's member stays a profile of its own");
        assert_eq!(updated.servers[1].url, "https://new.example", "updated in place");
    }

    #[test]
    fn language_resolution_and_cldr_plurals() {
        assert_eq!(Language::System.resolve("es-ES"), "es");
        assert_eq!(Language::System.resolve("es_419.UTF-8"), "es");
        assert_eq!(Language::System.resolve("pl_PL.UTF-8"), "pl");
        assert_eq!(Language::System.resolve("de-DE"), "en");
        assert_eq!(Language::System.resolve(""), "en");
        assert_eq!(Language::English.resolve("pl_PL.UTF-8"), "en");
        assert_eq!(Language::Spanish.resolve("en-US"), "es");
        assert_eq!(Language::Polish.resolve("en-US"), "pl");
        assert_eq!(set_by_name(&StoredPrefs::default(), "language", "SPANISH").map(|c| c.prefs.language), Some(Language::Spanish));

        use PluralCategory::*;
        assert_eq!([0, 1, 2, 5].map(|n| plural_category("en", n)), [Other, One, Other, Other]);
        assert_eq!([0, 1, 2, 5].map(|n| plural_category("es", n)), [Other, One, Other, Other]);
        assert_eq!([0, 1, 2, 3, 4, 5, 11, 12, 14, 21, 22, 24, 25, 112, 122].map(|n| plural_category("pl", n)), [Many, One, Few, Few, Few, Many, Many, Many, Many, Many, Few, Few, Many, Many, Few]);
    }

    /// An item shows its source's mark only in a group in use that doesn't hide them; a group keeps hiding
    /// them once saved, a profile never does.
    #[test]
    fn source_marks_show_in_a_group_unless_it_hides_them() {
        let group = |hides: bool| SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into()], hides_sources: hides, ..Default::default() };
        let a = SavedServer { id: "a".into(), hides_sources: true, ..Default::default() };
        for (servers, active, shown) in [(vec![group(false), a.clone()], "g", true), (vec![group(true), a.clone()], "g", false), (vec![group(false), a.clone()], "a", false)] {
            assert_eq!(source_marks_shown(ServerList { servers, active_server_id: active.into() }), shown, "{active}");
        }
        assert!(server_from(&server_json(&group(true))).unwrap().hides_sources);
        assert!(!server_from(&server_json(&a)).unwrap().hides_sources, "a profile's isn't kept");
        assert!(profile_sources_shown(group(false), false).hides_sources && !profile_sources_shown(group(true), true).hides_sources);
    }
}
