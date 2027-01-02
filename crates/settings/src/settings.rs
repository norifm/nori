//! The settings record, its stored format (one value per key, plus the band list, sound profile and
//! server profile formats), defaults, ranges and edits. No database access (see settings_store.rs).

use std::collections::HashMap;

use nori_model::{EqBand, EqKind, EqPreset, NamedPreset, TransitionPrefs};
pub use nori_model::CompressorPreset;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::codec::{clamped, on, stored, within, Choice, Custom, Flags, Preamp, Quality, Raw, Record, Row, FLAG, FLOAT, K, PICK, PICK_NEAREST, TEXT};
use crate::lyrics_sources::{self, LyricsService};
use crate::proxy::{ProxyLogin, SavedProxy};
use crate::settings_store::{APPLY_AUDIO, APPLY_GAIN, CACHE_LIMIT, PLAYER, PREVIOUS_OFFER, REPLAN, SOUND};

/// One stored value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PrefValue {
    Flag { v: bool },
    Number { v: i32 },
    Big { v: i64 },
    Decimal { v: f32 },
    Text { v: String },
    Record { v: Box<PrefRecord> },
}

/// The structured settings use named fields on disk. Keep the variant and field names stable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PrefRecord {
    Servers(Vec<SavedServer>),
    Support(Supporter),
    DownloadFolders(DownloadFolders),
    ListPrefs(HashMap<String, String>),
    AutoDownloadLibraries(Vec<String>),
}

impl PrefRecord {
    /// Apply the same restrictions as the text reader before using paths or connection details.
    pub(crate) fn checked(self) -> Self {
        match self {
            Self::DownloadFolders(f) => Self::DownloadFolders(f.checked()),
            Self::Servers(mut servers) => {
                servers.iter_mut().for_each(SavedServer::check);
                Self::Servers(servers)
            }
            other => other,
        }
    }
}

/// One equalizer filter. Kind and channel are stored as ordinals, so their order must not change.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundBand {
    #[serde(with = "sound_choice")]
    pub kind: EqKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
    #[serde(with = "sound_choice")]
    pub channel: BandChannel,
}

impl From<&SoundBand> for nori_audio::dsp::Band {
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
        if self == HeadphoneSound::Natural { nori_audio::dsp::CROSSFEED_NATURAL_DB as f32 } else { 0.0 }
    }

    /// The virtualizer's strength, 0 to 1.
    pub fn virtualizer(self) -> f32 {
        if self == HeadphoneSound::Wide { nori_audio::spatial::WIDE as f32 } else { 0.0 }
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
    ChineseSimplified,
    ChineseTraditional,
}

impl Language {
    /// Explicit BCP-47 language tag when overridden, or `None` for `System`.
    pub const fn tag(self) -> Option<&'static str> {
        match self {
            Language::System => None,
            Language::English => Some("en"),
            Language::Spanish => Some("es"),
            Language::Polish => Some("pl"),
            Language::ChineseSimplified => Some("zh-Hans"),
            Language::ChineseTraditional => Some("zh-Hant"),
        }
    }

    /// Resolves this setting against an OS or browser locale tag (`en-US`, `es_ES.UTF-8`, `zh-Hant-TW`, ...).
    pub fn resolve(self, system_locale: &str) -> &'static str {
        if let Some(tag) = self.tag() {
            return tag;
        }
        // The encoding (`.UTF-8`) and modifier (`@euro`) are not part of the language.
        let locale = system_locale.split(['.', '@']).next().unwrap_or("");
        let mut subtags = locale.split(['-', '_']);
        let primary = subtags.next().unwrap_or("");
        if primary.eq_ignore_ascii_case("es") {
            "es"
        } else if primary.eq_ignore_ascii_case("pl") {
            "pl"
        } else if primary.eq_ignore_ascii_case("zh") {
            // The script decides when it is given; otherwise Taiwan, Hong Kong and Macau write Traditional.
            let rest: Vec<&str> = subtags.collect();
            let has = |tags: &[&str]| rest.iter().any(|s| tags.iter().any(|t| s.eq_ignore_ascii_case(t)));
            if has(&["Hant"]) || (!has(&["Hans"]) && has(&["TW", "HK", "MO"])) { "zh-Hant" } else { "zh-Hans" }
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

/// CLDR cardinal plural category for `count` in language `lang` (a tag such as `"en"`, `"pl"`, `"zh-Hans"`).
pub fn plural_category(lang: &str, count: u64) -> PluralCategory {
    let primary = lang.split(['-', '_', '.', '@']).next().unwrap_or("en");
    if primary.eq_ignore_ascii_case("zh") {
        // Chinese counts with a measure word and never inflects for number.
        PluralCategory::Other
    } else if primary.eq_ignore_ascii_case("pl") {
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

/// Counts in a [`plural_table`]'s cycle: every language here picks a count's category by its last two
/// digits once it is past the first hundred.
pub const PLURAL_CYCLE: u64 = 100;

/// [`plural_category`] of `lang` for the counts below twice [`PLURAL_CYCLE`], by count: a larger count `n`
/// takes the category at `PLURAL_CYCLE + n % PLURAL_CYCLE`. For a client that can't ask the core for each
/// count (the web's page, whose core is in a worker), read once per language.
pub fn plural_table(lang: &str) -> Vec<PluralCategory> {
    (0..2 * PLURAL_CYCLE).map(|n| plural_category(lang, n)).collect()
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

/// The palette these settings wear on a date, and whether it is a dark one: `system_dark` is the
/// system's scheme, followed while the theme is System.
pub fn theme_palette(p: &StoredPrefs, system_dark: bool, month: u32, day: u32, southern: bool) -> (nori_look::theme::Palette, bool) {
    let dark = p.theme.is_dark(system_dark);
    (season_palette(p.season, p.theme, dark, month, day, southern), dark)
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

/// AutoMix uses the DJ planner whenever it is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AutoMixMode {
    Off,
    Dj,
}

impl AutoMixMode {
    pub fn on(self) -> bool {
        self != AutoMixMode::Off
    }

    /// Plain crossfades keep their own beat-matching limits.
    pub fn style(self) -> nori_audio::types::MixStyle {
        match self {
            AutoMixMode::Off => nori_audio::types::MixStyle::ShortBlend,
            AutoMixMode::Dj => nori_audio::types::MixStyle::Dj,
        }
    }
}

// DJ has always been 2 on disk. Keep that value for backups and older clients,
// independently of the two remaining positions in the picker.
struct AutoMixPick;

impl crate::codec::Codec<AutoMixMode> for AutoMixPick {
    fn load(&self, raw: &Raw, key: &str, default: AutoMixMode) -> AutoMixMode {
        match raw.get::<i32>(key) {
            Some(0) => AutoMixMode::Off,
            Some(1 | 2) => AutoMixMode::Dj,
            _ => default,
        }
    }

    fn save(&self, mode: &AutoMixMode, key: &str, out: &mut crate::codec::Put) {
        out.insert(key.into(), PrefValue::Number { v: if mode.on() { 2 } else { 0 } });
    }

    fn set(&self, value: &str, old: &AutoMixMode) -> Option<AutoMixMode> {
        if value.eq_ignore_ascii_case("smooth") || value.trim() == "2" {
            return Some(AutoMixMode::Dj);
        }
        crate::codec::Codec::set(&PICK, value, old)
    }

    fn show(&self, mode: &AutoMixMode) -> String {
        mode.name().to_owned()
    }
}

/// What autofill adds when the last song starts: songs, or one whole album.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AutoFillKind {
    Songs,
    Albums,
}

/// The highest output rate; above it songs are resampled down (`nori_audio::policy::capped_rate`).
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

/// The home page's rows, stored by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, nori_settings_derive::Choice)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HomeRow {
    Playlists,
    Recent,
    Newest,
    Frequent,
    TopSongs,
    Random,
    Starred,
    NewReleases,
}

impl HomeRow {
    /// What a new install shows, in order.
    pub const FRESH: &'static [HomeRow] = &[
        HomeRow::Recent,
        HomeRow::Newest,
        HomeRow::TopSongs,
        HomeRow::NewReleases,
        HomeRow::Playlists,
        HomeRow::Random,
        HomeRow::Starred,
        HomeRow::Frequent,
    ];

    /// Every row a stored list may name.
    pub fn every() -> &'static [HomeRow] {
        <HomeRow as Choice>::ALL
    }

    /// Its stored name, which `homeRow:<name>` and `homeMove` take.
    pub fn name(self) -> &'static str {
        <HomeRow as Choice>::name(self)
    }
}

/// The home rows with the one at `from` moved to `to`; unchanged when either is not a row.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_rows_moved(mut rows: Vec<HomeRow>, from: u32, to: u32) -> Vec<HomeRow> {
    let (from, to) = (from as usize, to as usize);
    if from < rows.len() && to < rows.len() {
        let row = rows.remove(from);
        rows.insert(to, row);
    }
    rows
}

/// The home rows with `row` switched on (at the end) or off.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_rows_toggled(mut rows: Vec<HomeRow>, row: HomeRow, on: bool) -> Vec<HomeRow> {
    rows.retain(|r| *r != row);
    if on {
        rows.push(row);
    }
    rows
}

/// The rows offered that are not shown, in the order a new install shows them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn home_rows_hidden(shown: Vec<HomeRow>) -> Vec<HomeRow> {
    HomeRow::FRESH.iter().copied().filter(|r| !shown.contains(r)).collect()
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
    Smart,
    History,
    Genres,
    Decades,
    Folders,
    Radio,
    Downloads,
    /// A shelf of each other section, the head of it in one order (`nori_library::overview`).
    All,
}

impl LibrarySection {
    /// The sections the Library page lists, in the order a new install lists them: smart playlists are
    /// found under Playlists, and History and Downloads are the page's own buttons.
    pub const LISTED: [LibrarySection; 9] = {
        use LibrarySection::*;
        [Albums, Favourites, Artists, Songs, Playlists, Genres, Decades, Folders, Radio]
    };
}

/// The kind YouTube Music profiles were stored under while it was built in, before it became a plugin.
const BUILT_IN_YOUTUBE_MUSIC: &str = "youtubeMusic";
const YOUTUBE_MUSIC_PLUGIN: &str = "fm.nori.youtube-music";

/// What a saved profile plays from: the provider it opens with (nori-core's providers/).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ServerKind {
    /// A Subsonic server (Navidrome, octo-fiesta).
    #[default]
    Subsonic,
    /// A music library on a Jellyfin server.
    Jellyfin,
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
            ServerKind::Jellyfin => "jellyfin",
            ServerKind::Plugin { id } => id,
            ServerKind::Local => "local",
            ServerKind::Group => "group",
        }
    }

    /// The kind stored as `id`; None for a kind nori no longer has.
    pub fn from_id(id: &str) -> Option<ServerKind> {
        match id {
            "subsonic" => Some(ServerKind::Subsonic),
            "jellyfin" => Some(ServerKind::Jellyfin),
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
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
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

/// What the plugin `profile` plays from is called where it isn't installed: as the device that has it says,
/// else after its id. None for nori's own kinds.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn plugin_called(profile: SavedServer) -> Option<String> {
    plugin_called_ref(&profile)
}

/// [`plugin_called`] for a profile already held by the client.
pub fn plugin_called_ref(profile: &SavedServer) -> Option<String> {
    let ServerKind::Plugin { id } = &profile.kind else { return None };
    let capital = |w: &str| w.chars().next().map(|c| c.to_uppercase().collect::<String>() + &w[c.len_utf8()..]).unwrap_or_default();
    let from_id = || {
        let words = id.rsplit('.').next().unwrap_or(id).split(['-', '_']).filter(|w| !w.is_empty());
        words.map(capital).collect::<Vec<_>>().join(" ")
    };
    Some(profile.provider_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(from_id))
}

/// The letter a profile's circle shows: the first of who signs in, else of what it is called (`label`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_letter(profile: SavedServer, label: String) -> String {
    profile_letter_for(&profile, &label)
}

/// [`profile_letter`] for a profile already held by the client.
pub fn profile_letter_for(server: &SavedServer, label: &str) -> String {
    let from = if server.user.trim().is_empty() { label } else { &server.user };
    from.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// The app as a supporter of nori: the login the support service knows it by (empty before the first
/// payment), when each payment was made (Unix seconds, oldest first), whether a monthly one runs, and
/// when one set to stop ends (Unix seconds; it can still be kept going until then).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Supporter {
    pub login: String,
    pub paid: Vec<i64>,
    pub monthly: bool,
    pub ends: Option<i64>,
}

/// One saved server profile. Each has its own rows in the index database.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SavedServer {
    pub id: String,
    pub kind: ServerKind,
    pub name: String,
    pub url: String,
    pub alt_url: String,
    /// Optional, dedicated listener account. Kept on the hosting device.
    #[cfg_attr(feature = "ffi", uniffi(default = ""))]
    pub jam_user: String,
    #[cfg_attr(feature = "ffi", uniffi(default = ""))]
    pub jam_password: String,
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
    /// The folders a local profile reads music from, where the user picks them (`nori_local::MusicPlace`).
    pub folders: Vec<String>,
    /// A group's members: the saved profiles it plays from, browsed as one library, in order
    /// ([`group_members`]). Empty for a profile of its own.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub members: Vec<String>,
    /// Members that can supply matching recordings without contributing to the library.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub playback_only: Vec<String>,
    /// A group's items show no mark of the member each comes from ([`source_marks_shown`]).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub hides_sources: bool,
    /// Kept on this device only, out of profile sync ("Sync this profile" off).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub sync_off: bool,
    /// This device reaches the server at addresses of its own: `url` and `alt_url` stay here, and the
    /// rest of the profile syncs.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub own_address: bool,
    /// What a plugin profile's plugin calls itself, as the synced device that has it installed says: what
    /// the profile is called where the plugin isn't ([`plugin_called`]).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub provider_name: Option<String>,
    /// A playback provider has no library of its own, even outside a group.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub playback_provider: bool,
}

impl SavedServer {
    /// The icon ID shared by profile sync and backups. An unnamed local profile may
    /// explicitly choose a letter instead of the default folder.
    pub fn stored_icon(&self) -> &'static str {
        if self.kind == ServerKind::Local && self.name.trim().is_empty() && self.icon == ProfileIcon::Letter {
            CHOSEN_LETTER
        } else {
            self.icon.id()
        }
    }

    /// Apply the legacy profile rules before using a stored or synced server.
    pub fn check_stored(&mut self, kind: Option<&str>, icon: Option<&str>) {
        self.icon = match icon {
            Some("letter") | None if kind == Some("local") && self.name.trim().is_empty() => ProfileIcon::Provider,
            Some(CHOSEN_LETTER) => ProfileIcon::Letter,
            icon => icon.and_then(ProfileIcon::from_id).unwrap_or_default(),
        };
        // The built-in YouTube Music's account stayed with it: the plugin signs in again.
        if kind == Some(BUILT_IN_YOUTUBE_MUSIC) {
            self.user.clear();
        }
        self.check();
    }

    pub(crate) fn check(&mut self) {
        self.proxy = self.proxy.take().and_then(checked_proxy);
        // Only a plain file name can refer to a picture in the profile directory.
        self.own_picture = self.own_picture.take().filter(|n| self.icon == ProfileIcon::Picture && crate::pictures::plain_picture_name(n));
        if self.icon == ProfileIcon::Picture && self.own_picture.is_none() {
            self.icon = ProfileIcon::Letter;
        }
        if !self.is_group() {
            self.members.clear();
            self.playback_only.clear();
            self.hides_sources = false;
        }
    }

    /// Whether it is a group of other profiles ([`ServerKind::Group`]).
    pub fn is_group(&self) -> bool {
        self.kind == ServerKind::Group
    }

    /// The icons in picker order, including this profile's own picture when present.
    pub fn picker_icons(&self) -> impl Iterator<Item = ProfileIcon> {
        ProfileIcon::ALL.into_iter().chain(self.own_picture.is_some().then_some(ProfileIcon::Picture))
    }

    fn shows_sources(&self) -> bool {
        self.is_group() && !self.hides_sources
    }
}

/// A scrobbling account a profile's plays go to, whatever the profile plays from.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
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
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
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
const QUALITIES: &[&str] = &["0:", "320:mp3", "320:opus", "256:opus", "192:opus", "128:opus", "96:opus", "64:opus"];

/// New downloads go to the selected folder. Previous folders stay readable across launches.
/// None selects the app's original folder, which is always searched.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadFolders {
    pub selected: Option<String>,
    pub previous: Vec<String>,
}

impl DownloadFolders {
    // Only Android can resolve a system storage tree. Its storage adapter also checks
    // the mounted volume and allowed media directories before writing.
    fn storage_tree(path: &str) -> bool {
        cfg!(target_os = "android") && path.strip_prefix("content://com.android.externalstorage.documents/tree/").is_some_and(|id| !id.is_empty() && !id.contains('/'))
    }

    fn checked(mut self) -> Self {
        let valid = |path: &String| std::path::Path::new(path).has_root() || Self::storage_tree(path);
        self.selected = self.selected.filter(valid);
        self.previous.retain(valid);
        self
    }

    fn select(&mut self, path: &str) -> Option<()> {
        if !path.is_empty() && !std::path::Path::new(path).is_absolute() && !Self::storage_tree(path) {
            return None;
        }
        let selected = (!path.is_empty()).then(|| path.to_string());
        self.previous.extend(self.selected.take());
        self.previous.retain(|p| Some(p) != selected.as_ref());
        self.selected = selected;
        Some(())
    }
}

/// A JSON list in older databases and backups.
const AUTO_DOWNLOAD_LIBRARIES: Record<Vec<String>> = Record {
    load: |text| serde_json::from_str(text).ok(),
    read: |r| if let PrefRecord::AutoDownloadLibraries(v) = r { Some(v) } else { None },
    save: PrefRecord::AutoDownloadLibraries,
};

const DOWNLOAD_FOLDERS: Record<DownloadFolders> = Record {
    load: |text| {
        let (selected, previous) = serde_json::from_str(text).ok()?;
        Some(DownloadFolders { selected, previous }.checked())
    },
    read: |r| if let PrefRecord::DownloadFolders(v) = r { Some(v) } else { None },
    save: PrefRecord::DownloadFolders,
};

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
    /// Beat-matched DJ transitions ([`StoredPrefs::transition_prefs`]).
    /// The old on/off switch and both enabled choices load as DJ.
    #[setting("autoMix", AutoMixPick, default = AutoMixMode::Off, show = K::Choice(AutoMixMode::NAMES), effect = APPLY_AUDIO | REPLAN)]
    pub auto_mix: AutoMixMode,
    /// Songs of one album that follow each other in order play gapless, with AutoMix or a crossfade.
    #[setting("crossfadeKeepAlbums", FLAG, default = true, show = switch, effect = REPLAN)]
    pub crossfade_keep_albums: bool,
    // The queue.
    #[setting("skipExplicit", FLAG, default = false, show = switch)]
    pub skip_explicit: bool,
    /// A queue with songs added by hand can be taken back after something else replaced it here.
    #[setting("offerPreviousQueue", FLAG, default = true, show = switch, effect = PREVIOUS_OFFER)]
    pub offer_previous_queue: bool,
    /// Stored as a switch and a kind before ([`load`]).
    #[setting("autoFill", PICK, default = Some(AutoFillKind::Songs), show = K::Choice(<Option<AutoFillKind> as Choice>::NAMES))]
    pub auto_fill: Option<AutoFillKind>,
    #[setting("autoFillBasis", PICK, default = AutoFillBasis::Similar, show = K::Choice(AutoFillBasis::NAMES))]
    pub auto_fill_basis: AutoFillBasis,
    /// Autofill may queue provider songs (octo-fiesta downloads each one played into the library).
    #[setting("autoFillRemote", FLAG, default = false, show = switch)]
    pub auto_fill_remote: bool,
    /// Autofill may queue live songs and albums, known by their release types and names (nori-model live.rs).
    #[setting("autoFillLive", FLAG, default = true, show = switch)]
    pub auto_fill_live: bool,
    /// Radios and autofill also ask ListenBrainz what is like a seed, sending its artist and title (nori-core
    /// similar.rs). Under the lookups switch.
    #[setting("similarListenBrainz", FLAG, default = true, show = switch, lookups)]
    pub similar_listenbrainz: bool,
    #[setting("bridgeOffline", FLAG, default = false, show = switch)]
    pub bridge_offline: bool,
    /// Home shows only what this device downloaded and asks the server nothing (nori-core home.rs). A
    /// device's own choice, for a phone on little data or none.
    #[setting("offlineMode", FLAG, default = false, show = switch)]
    pub offline_mode: bool,
    /// A Bluetooth audio device connecting plays the queue left here (Android's receiver, the desktop's
    /// Bluetooth watch; off, neither listens).
    #[setting("playOnBluetooth", FLAG, default = false, show = switch)]
    pub play_on_bluetooth: bool,
    // Sound.
    #[setting("eqEnabled", FLAG, default = false, name = "eq", show = switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub eq_enabled: bool,
    #[setting("eqBands", BANDS, default = Vec::new(), hidden, effect = SOUND, sound)]
    pub eq_bands: Vec<SoundBand>,
    /// Graphic on a new install; older installs with a parametric setup keep it ([`load`]).
    #[setting("eqMode", PICK, default = EqMode::Graphic, show = K::Choice(EqMode::NAMES), effect = SOUND, sound)]
    pub eq_mode: EqMode,
    /// Graphic sliders, dB, low to high: 5, 10, 15 or 31 (`nori_audio::graphic`).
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
    #[setting("mono", FLAG, default = false, show = switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub mono: bool,
    #[setting("limiter", FLAG, default = false, show = switch, effect = APPLY_AUDIO | SOUND, sound)]
    pub limiter: bool,
    #[setting("eqPreampDb", Preamp(EQ_RANGES.preamp), default = None, show = K::Level(EQ_RANGES.preamp.min, EQ_RANGES.preamp.max, crate::dsp::effective_preamp_db), effect = SOUND, sound)]
    pub eq_preamp_db: Option<f32>,
    #[setting("balance", FLOAT, default = 0.0, hidden, effect = SOUND, sound)]
    pub balance: f32,
    #[setting("limiterThresholdDb", within(EQ_RANGES.limiter.min, EQ_RANGES.limiter.max), default = -1.0, show = level, effect = SOUND, sound)]
    pub limiter_threshold_db: f32,
    /// Keep automatic application for listeners who chose it before the single AutoEQ switch. It follows
    /// outputs, so it reads off while profiles don't.
    #[setting("autoEqAuto", FLAG, default = false, show = switch, read = p.auto_eq_auto && p.profile_per_output)]
    pub auto_eq_auto: bool,
    /// Use the stored download choice so an upgrade keeps both opt-outs and existing suggestions. Turning
    /// it on leaves the lookups switch alone.
    #[setting("autoEqDownload", FLAG, default = false, name = "autoEqEnabled", show = switch, read = p.autoeq_on())]
    pub auto_eq_enabled: bool,
    /// "No processing on this output": the sound chain is left out. Volume leveling and transitions
    /// still apply. Part of a sound profile.
    #[setting("soundBypass", FLAG, default = false, show = switch, effect = APPLY_AUDIO | SOUND, sound = bypass)]
    pub sound_bypass: bool,
    #[setting("profilePerOutput", FLAG, default = true, show = switch)]
    pub profile_per_output: bool,
    /// Volume leveling. Also decides whether songs may be turned up, hence the SOUND bit.
    #[setting("replayGain", PICK_NEAREST, default = GainMode::Auto, show = K::Choice(GainMode::NAMES), effect = APPLY_GAIN | REPLAN | SOUND)]
    pub replay_gain: GainMode,
    /// The loudness songs are leveled to.
    #[setting("loudnessLevel", PICK, default = Level::Normal, show = K::Choice(Level::NAMES), effect = APPLY_GAIN)]
    pub level: Level,
    #[setting("hiRes", FLAG, default = false, show = switch, effect = PLAYER, sound)]
    pub hi_res: bool,
    #[setting("maxRate", PICK, default = MaxRate::Auto, show = K::Choice(MaxRate::NAMES), effect = PLAYER, sound)]
    pub max_rate: MaxRate,
    #[setting("bitPerfect", FLAG, default = false, show = switch, effect = APPLY_AUDIO, sound)]
    pub bit_perfect: bool,
    #[setting("offload", FLAG, default = true, show = switch, effect = APPLY_AUDIO)]
    pub offload: bool,
    // Appearance.
    #[setting("season", PICK, default = ThemeSeason::Follow, show = K::Choice(ThemeSeason::NAMES))]
    pub season: ThemeSeason,
    #[setting("theme", PICK, default = ThemeMode::System, show = K::Choice(ThemeMode::NAMES))]
    pub theme: ThemeMode,
    #[setting("language", PICK, default = Language::System, show = K::Choice(Language::NAMES))]
    pub language: Language,
    /// The desktop's window takes the system's title bar instead of nori's caption buttons (Windows, Linux).
    #[setting("systemTitleBar", FLAG, default = false, show = switch)]
    pub system_title_bar: bool,
    #[setting("hideStatusBarWhen", Flags, default = vec![HideBarWhen::Sideways], name = "hideStatusBar", show = K::Flags(HideBarWhen::NAMES))]
    pub hide_status_bar: Vec<HideBarWhen>,
    #[setting("keepAwakeWhen", Flags, default = Vec::new(), name = "keepAwake", show = K::Flags(AwakeWhen::NAMES))]
    pub keep_awake: Vec<AwakeWhen>,
    /// While nori keeps the screen on, everything drawn drifts a few dp ([`nori_look::burn_in`]).
    #[setting("burnInShift", FLAG, default = false, name = "burnInProtection", show = switch)]
    pub burn_in_protection: bool,
    #[setting("dimIdle", PICK, default = DimIdle::Never, name = "dimWhenIdle", show = K::Choice(DimIdle::NAMES))]
    pub dim_when_idle: DimIdle,
    #[setting("dimLevel", PICK, default = DimLevel::Medium, show = K::Choice(DimLevel::NAMES))]
    pub dim_level: DimLevel,
    #[setting("controlsSide", PICK, default = ControlsSide::Driver, show = K::Choice(ControlsSide::NAMES))]
    pub controls_side: ControlsSide,
    #[setting("motion", PICK, default = Motion::Full, show = K::Choice(Motion::NAMES))]
    pub motion: Motion,
    /// The desktop app: closing its window hides it, and playing goes on until it is quit.
    #[setting("closeKeepsPlaying", FLAG, default = false, show = switch)]
    pub close_keeps_playing: bool,
    /// The desktop app's icon in the system tray (the menu bar on macOS).
    #[setting("trayIcon", FLAG, default = false, show = switch)]
    pub tray_icon: bool,
    /// The iPhone app: the song on the Lock Screen and in the Dynamic Island as a Live Activity.
    #[setting("liveActivity", FLAG, default = false, show = switch)]
    pub live_activity: bool,
    // Lyrics.
    /// Use the recording for both missing timestamps and corrections to the source.
    #[setting("lyricsAutoSync", FLAG, default = true, show = switch)]
    pub lyrics_auto_sync: bool,
    /// Prefer supplied word timing and follow individual words when available.
    #[setting("lyricsSweep", FLAG, default = true, show = K::Choice(&["false", "true", "syllables"]), read = p.lyric_highlighting())]
    pub lyrics_sweep: bool,
    /// Keep the original sweep flag compatible with older clients and backups.
    #[setting("lyricsSyllables", FLAG, default = true, hidden)]
    pub lyrics_syllables: bool,
    #[setting("lyricsSize", within(0, 2), default = 1, show = K::Choice(&["0", "1", "2"]))]
    pub lyrics_size: i32,
    #[setting("lyricsTranslation", FLAG, default = true, show = switch)]
    pub lyrics_translation: bool,
    #[setting("lyricsKeepScreenOn", FLAG, default = true, show = switch)]
    pub lyrics_keep_screen_on: bool,
    /// Look lyrics up online when the server has no timed ones. Stored under its old key "lyricsLrclib".
    #[setting("lyricsLrclib", FLAG, default = true, name = "lyricsOnline", show = switch, lookups)]
    pub lyrics_online: bool,
    /// Every lyrics service, in rank order; stored by name (`lyrics_sources`).
    #[setting("lyricsOrder", LYRICS_ORDER, default = lyrics_sources::default_order())]
    pub lyrics_order: Vec<LyricsService>,
    /// The lyrics services switched on (changed by `lyricsService:<name>`).
    #[setting("lyricsOn", LYRICS_ON, default = lyrics_sources::default_on(), hidden)]
    pub lyrics_on: Vec<LyricsService>,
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
    #[setting("playlistNotes", FLAG, default = true, show = switch)]
    pub playlist_notes: bool,
    /// Playlists imported from a link follow it, read again at most daily as the app comes to the
    /// front (nori-core imported.rs).
    #[setting("updateImports", FLAG, default = true, show = switch)]
    pub update_imports: bool,
    #[setting("tasteModel", FLAG, default = true, show = switch)]
    pub taste_model: bool,
    /// Offers the queue another device or app left on the server when nothing plays here.
    #[setting("queueOffer", FLAG, default = true, show = switch)]
    pub queue_offer: bool,
    /// Master switch over third-party lookups (lyrics, AutoEQ, similar music), each with its own switch.
    #[setting("thirdPartyLookups", FLAG, default = true, show = switch)]
    pub third_party_lookups: bool,
    /// Check GitHub for a new release at most daily (nori-core update.rs). Not under the lookups switch.
    #[setting("updateCheck", FLAG, default = true, show = switch)]
    pub update_check: bool,
    /// Beta releases (GitHub prereleases) are offered too, as well as the stable ones.
    #[setting("updateBeta", FLAG, default = false, show = switch)]
    pub update_beta: bool,
    /// Remote playback control and hosting jams, through the relay or the local network.
    #[setting("remoteControl", FLAG, default = true, show = switch)]
    pub remote_control: bool,
    /// Let local applications access the open desktop session over a Unix socket.
    #[setting("localApi", FLAG, default = false, show = switch)]
    pub local_api: bool,
    /// The devices list offers DLNA renderers and Chromecasts on the network, looked for only while it
    /// is open (nori_plugins' casters).
    #[setting("castDevices", FLAG, default = true, show = switch)]
    pub cast_devices: bool,
    /// What a volume key changes a cast's volume by, of 100 (nori_plugins' `cast_volume_step`).
    #[setting("castVolumeStep", within(1, 10), default = 5, show = K::Choice(&["1", "2", "3", "5", "10"]))]
    pub cast_volume_step: i32,
    /// A cast sends the songs' own files, which the device fetches from the server, instead of nori's
    /// sound: the phone does almost no work, without the equalizer and AutoMix. On by default: the device
    /// then shows the song, its cover and its timeline, and pauses and seeks at once.
    #[setting("castOriginal", FLAG, default = true, show = switch)]
    pub cast_original: bool,
    /// Pairing and profile sync through a sync server; off, nothing connects to one.
    #[setting("sync", FLAG, default = true, hidden)]
    pub sync: bool,
    /// The sync server's address; None for nori's own.
    #[setting("syncServer", SYNC_SERVER, default = None, hidden)]
    pub sync_server: Option<String>,
    /// A group this device starts keeps an encrypted copy of its profiles on the sync server. In a group,
    /// the group's own choice counts (`nori_sync::Syncing::keeps_copy`).
    #[setting("syncKeepCopy", FLAG, default = true, hidden)]
    pub sync_keep_copy: bool,
    /// The share sheet's "Open in nori": the link it makes opens the item in nori (`nori_core::share`).
    /// Set in the sheet, so it has no row in Settings.
    #[setting("shareInNori", FLAG, default = true, hidden)]
    pub share_in_nori: bool,
    /// Every plugin off, each one's own switch kept: nothing is laid over the settings and no plugin is
    /// called, to tell a nori bug from a plugin's. Any value a plugin overrides may change.
    #[setting("pluginsOff", FLAG, default = false, show = switch, effect = APPLY_AUDIO | APPLY_GAIN | REPLAN | SOUND | PLAYER | CACHE_LIMIT | PREVIOUS_OFFER)]
    pub plugins_off: bool,
    /// The home page's rows, in order; unlisted rows are hidden.
    #[setting("homeRows", HOME_ROWS, default = HomeRow::FRESH.to_vec(), hidden)]
    pub home_rows: Vec<HomeRow>,
    #[setting("listPrefs", LIST_PREFS, default = HashMap::new(), hidden)]
    pub list_prefs: HashMap<String, String>,
    /// What the support service knows this app as, and what it was paid (`nori_core::support`).
    #[setting("support", SUPPORT, default = Supporter::default())]
    pub support: Supporter,
    // Downloads and storage.
    /// Profiles whose new library songs this device downloads on unmetered connections.
    #[setting("autoDownloadLibraries", AUTO_DOWNLOAD_LIBRARIES, default = Vec::new(), hidden)]
    pub auto_download_libraries: Vec<String>,
    #[setting("downloadFolders", DOWNLOAD_FOLDERS, default = DownloadFolders::default(), hidden)]
    pub download_folders: DownloadFolders,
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

/// Name, options and value of a setting offered to clients.
pub(crate) type Offered = (&'static str, K, fn(&StoredPrefs) -> String);

/// Offered settings without a field of their own, changed in [`set_named`].
pub(crate) const SPECIAL_SPECS: &[Offered] = &[
    ("altMaxBitRate", K::Choice(&["0", "320", "192", "128", "96"]), |p| p.active_server().map_or(0, |s| s.alt_max_bit_rate).to_string()),
    ("eqLayout", K::Choice(&["5", "10", "15", "31"]), |p| p.eq_graphic.len().to_string()),
];

// A server without an id makes the whole list unreadable.
const SERVERS: Record<Vec<SavedServer>> = Record {
    load: |text| serde_json::from_str::<Vec<Value>>(text).ok()?.iter().map(server_from).collect(),
    read: |r| if let PrefRecord::Servers(v) = r { Some(v) } else { None },
    save: PrefRecord::Servers,
};

/// An address, stored empty for none.
const SYNC_SERVER: Custom<Option<String>> = stored(
    |text| Some(Some(text.trim()).filter(|t| !t.is_empty()).map(|t| nori_model::current_relay(t).to_string())),
    |address| address.clone().unwrap_or_default(),
);

/// Only the test bridge sets this by name, in the stored form.
const SUPPORT: Record<Supporter> = Record {
    load: supporter_from,
    read: |r| if let PrefRecord::Support(v) = r { Some(v) } else { None },
    save: PrefRecord::Support,
};

fn supporter_from(text: &str) -> Option<Supporter> {
    let v: Value = serde_json::from_str(text).ok()?;
    Some(Supporter {
        login: v.get("login")?.as_str()?.to_string(),
        paid: v.get("paid")?.as_array()?.iter().map(Value::as_i64).collect::<Option<_>>()?,
        monthly: v.get("monthly")?.as_bool()?,
        // Missing in what builds before it stored.
        ends: v.get("ends").and_then(Value::as_i64),
    })
}

/// "kind:freq:gain:q:channel" per band, bands joined by ';'.
const BANDS: Custom<Vec<SoundBand>> = stored(decode_bands, |b| encode_bands(b));

/// The graphic sliders, comma-separated; anything but a valid layout loads as the default.
const GRAPHIC: Custom<Vec<f32>> = stored(decode_graphic, |g| encode_floats(g));

/// A headphone correction's target, comma-separated, one value per grid point, or empty.
const TARGET: Custom<Vec<f32>> = stored(|text| Some(decode_target(text)), |g| encode_floats(g));

fn encode_floats(g: &[f32]) -> String {
    g.iter().map(|v| kotlin_float(*v)).collect::<Vec<_>>().join(",")
}

/// A target from its text; empty when invalid.
pub(crate) fn decode_target(s: &str) -> Vec<f32> {
    let g: Option<Vec<f32>> = s.split(',').map(float).collect();
    g.filter(|g| g.len() == nori_audio::graphic::TARGET_POINTS && g.iter().all(|v| v.is_finite())).unwrap_or_default()
}

/// Graphic sliders from their text: one number per band of a valid layout, held to the gain range.
pub(crate) fn decode_graphic(s: &str) -> Option<Vec<f32>> {
    let g: Vec<f32> = s.split(',').map(|v| float(v).map(|v| EQ_RANGES.gain.hold(v))).collect::<Option<_>>()?;
    nori_audio::graphic::LAYOUTS.contains(&g.len()).then_some(g)
}

/// Volume boost limit, dB.
const VOLUME_BOOST_MAX: f32 = nori_audio::dsp::VOLUME_BOOST_MAX_DB as f32;

/// The stored ranking, completed with any service it does not name.
const LYRICS_ORDER: Custom<Vec<LyricsService>> = Custom {
    load: |text| Some(lyrics_sources::complete_order(&lyrics_sources::stored(text)?)),
    save: |o| lyrics_sources::to_names(o),
    set: Some(|v| Some(lyrics_sources::complete_order(&lyrics_sources::parse(v)))),
    show: Some(|o| lyrics_sources::to_names(o)),
};

const LYRICS_ON: Custom<Vec<LyricsService>> = stored(lyrics_sources::stored, |o| lyrics_sources::to_names(o));

/// Unknown rows are dropped. The old pinned playlists row becomes Playlists unless already shown.
const HOME_ROWS: Custom<Vec<HomeRow>> = stored(
    |text| {
        let mut rows = Vec::new();
        let mut pinned = None;
        for name in text.split(',') {
            if name == "PINNED" {
                pinned.get_or_insert(rows.len());
            } else {
                rows.extend(HomeRow::named(name));
            }
        }
        if let Some(at) = pinned.filter(|_| !rows.contains(&HomeRow::Playlists)) {
            rows.insert(at, HomeRow::Playlists);
        }
        Some(rows)
    },
    |rows| rows.iter().map(|r| r.name()).collect::<Vec<_>>().join(","),
);

/// Where pins were stored, one per line as each key's text: Home's pinned playlists (to 1.3.5), then the
/// All list's own (1.3.3 to 1.3.5) of playlists, albums and artists. A playlist's seal is a favorite kept
/// on this device now (`nori_db::favorites`), and the albums and artists their stars lead.
const PIN_KEYS: [&str; 4] = ["pinnedPlaylists", "libraryPinnedPlaylists", "libraryPinnedAlbums", "libraryPinnedArtists"];

/// Whether the settings still hold pins, to be written again without them.
pub(crate) fn pinned(raw: &HashMap<String, PrefValue>) -> bool {
    PIN_KEYS.iter().any(|k| raw.contains_key(*k))
}

/// The playlists the stored settings `raw` pinned, Home's first, each once, by the profile that keeps
/// it among `servers` (the profiles as `raw` loads them): what is sealed on this device now.
pub fn pinned_playlists(raw: &HashMap<String, PrefValue>, servers: &[SavedServer]) -> Vec<nori_model::ItemKey> {
    let mut pins: Vec<nori_model::ItemKey> = Vec::new();
    for key in &PIN_KEYS[..2] {
        let Some(PrefValue::Text { v }) = raw.get(*key) else { continue };
        for pin in v.split('\n').filter(|p| !p.is_empty()).map(nori_model::ItemKey::from_text) {
            if !pins.contains(&pin) {
                pins.push(pin);
            }
        }
    }
    pins_of_every_profile(pins, servers)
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

const LIST_PREFS: Record<HashMap<String, String>> = Record {
    load: |text| string_map(&serde_json::from_str(text).ok()?),
    read: |r| if let PrefRecord::ListPrefs(v) = r { Some(v) } else { None },
    save: PrefRecord::ListPrefs,
};

/// A named sound and the output devices that load it automatically.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundProfile {
    pub name: String,
    pub sound: SoundSettings,
    pub outputs: Vec<String>,
}

/// Profile choices use the same ordinals as the settings, including the player's enums.
mod sound_choice {
    use super::Choice;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<T: Choice, S: Serializer>(value: &T, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_i32(value.ordinal())
    }

    pub fn deserialize<'de, T: Choice, D: Deserializer<'de>>(input: D) -> Result<T, D::Error> {
        T::nth(i32::deserialize(input)?).ok_or_else(|| serde::de::Error::custom("unknown sound setting"))
    }
}

/// The part of the settings a sound profile remembers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundSettings {
    pub eq_enabled: bool,
    pub eq_bands: Vec<SoundBand>,
    #[serde(with = "sound_choice")]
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
    #[serde(with = "sound_choice")]
    pub max_rate: MaxRate,
    pub bit_perfect: bool,
}

/// The effects besides the equalizer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundEffects {
    #[serde(with = "sound_choice")]
    pub headphone: HeadphoneSound,
    pub volume_boost_db: f32,
    #[serde(with = "sound_choice")]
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
    pub fn player(&self) -> nori_audio::dsp::Effects {
        nori_audio::dsp::Effects {
            compressor: self.compressor.map(CompressorPreset::settings),
            virtualizer: self.headphone.virtualizer() as f64,
            boost_db: self.volume_boost_db as f64,
        }
    }
}

impl StoredPrefs {
    /// Background list updates and preset suggestions share the same permission.
    pub fn autoeq_on(&self) -> bool {
        self.auto_eq_enabled && self.third_party_lookups
    }

    fn lyric_highlighting(&self) -> &'static str {
        if !self.lyrics_sweep { "false" } else if self.lyrics_syllables { "syllables" } else { "true" }
    }

    pub(crate) fn online_lyrics(&self) -> bool {
        self.third_party_lookups && self.lyrics_online
    }

    /// Whether the sound chain is needed (anything that alters samples is on and the output is not
    /// bypassed). Audio offload is off while it is.
    pub fn sound_chain_on(&self) -> bool {
        !self.sound_bypass && nori_audio::policy::sound_on(self.eq_enabled, self.headphone.crossfeed_db(), self.balance, self.mono, self.limiter, self.effects().on())
    }

    /// How songs are leveled (`nori_audio::gain`).
    pub fn gain_prefs(&self) -> nori_audio::gain::GainPrefs {
        nori_audio::gain::GainPrefs { mode: self.replay_gain, target_lufs: self.level.lufs() }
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
        self.source_profile(None)
    }

    /// The saved profile an item comes from, or the active profile for its own items.
    pub fn source_profile(&self, source: Option<&str>) -> Option<&SavedServer> {
        let id = source.unwrap_or(&self.active_server_id);
        self.servers.iter().find(|s| s.id == id)
    }

    /// Whether items show their source's mark in the active profile.
    pub fn source_marks_shown(&self) -> bool {
        self.active_server().is_some_and(SavedServer::shows_sources)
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
            let mut fields = b.split(':');
            Some(SoundBand {
                kind: EqKind::nth(fields.next()?.parse().ok()?)?,
                freq: float(fields.next()?)?,
                gain_db: float(fields.next()?)?,
                q: float(fields.next()?)?,
                channel: match fields.next() {
                    Some(c) => BandChannel::nth(c.parse().ok()?)?,
                    None => BandChannel::Both,
                },
            })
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

/// The sound in JSON backups and older databases, including profiles saved before 0.6.3.
pub fn legacy_sound(json: &str) -> Option<SoundSettings> {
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
        migrate_sound(&mut s, |key| o.get(key)?.as_f64().map(|v| v as f32));
    }
    Some(s)
}

/// Reproduce the sound strings in older backups and databases for migration tests.
#[cfg(test)]
pub(crate) fn backup_sound(s: &SoundSettings) -> String {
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
    o.insert("eqGraphic".into(), encode_floats(&s.eq_graphic).into());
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

/// Settings stored before 0.6.3 in their new form ([`migrate_sound`] for the sound part): the loudness
/// target as the nearest level, any leveling as automatic, the crossfade as the longer of its fades, the
/// cover color switches as the choice that colors the same places, reduced motion or e-ink as the motion,
/// and playlist descriptions as playlist notes.
fn migrate(raw: &Raw, mut p: StoredPrefs) -> StoredPrefs {
    let number = |key: &str| match raw.0.get(key)? {
        PrefValue::Number { v } => Some(*v as f32),
        PrefValue::Decimal { v } => Some(*v),
        _ => None,
    };
    if let Some(lufs) = number("loudnessTarget") {
        p.level = Level::nearest(lufs);
    }
    if p.crossfade_sec > 0 {
        let side = |k: &str| number(k).map_or(0, |s| s as i32).clamp(0, 12);
        let part = |s: i32| if s > 0 { s.min(p.crossfade_sec) } else { p.crossfade_sec };
        p.crossfade_sec = part(side("crossfadeInSec")).max(part(side("crossfadeOutSec")));
    }
    let on = |k: &str, d: bool| raw.get(k).unwrap_or(d);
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
    migrate_sound(&mut sound, number);
    p.with_sound(sound)
}

/// The sound part of settings or a profile stored before 0.6.3 in its new form: crossfeed as the natural
/// headphone sound and the virtualizer as the wide one, the compressor's controls as the nearest preset,
/// and bass boost as the equalizer's bass shelf at the same strength.
fn migrate_sound(s: &mut SoundSettings, number: impl Fn(&str) -> Option<f32>) {
    s.effects.headphone = if number("virtualizer").is_some_and(|v| v > 0.0) {
        HeadphoneSound::Wide
    } else if number("crossfeedDb").is_some_and(|v| v > 0.0) {
        HeadphoneSound::Natural
    } else {
        HeadphoneSound::Off
    };
    if s.effects.compressor.is_some() {
        // Unset controls had the defaults of the time.
        let knob = |k: &str, d: f64| number(k).map_or(d, f64::from);
        s.effects.compressor = Some(CompressorPreset::nearest(nori_audio::compressor::CompressorSettings {
            threshold_db: knob("compThresholdDb", -20.0),
            ratio: knob("compRatio", 3.0),
            attack_ms: knob("compAttackMs", 10.0),
            release_ms: knob("compReleaseMs", 180.0),
            makeup_db: knob("compMakeupDb", 4.5),
            knee_db: knob("compKneeDb", 6.0),
        }));
    }
    if let Some(db) = number("bassBoostDb").filter(|db| *db >= 0.25) {
        add_bass_boost(s, db.min(12.0));
    }
}

/// Add the old bass shelf to the equalizer in use, starting from flat if it was off.
fn add_bass_boost(s: &mut SoundSettings, db: f32) {
    let shelf = nori_audio::dsp::bass_shelf(db);
    s.eq_preamp_db = if s.eq_enabled { s.eq_preamp_db.map(|p| EQ_RANGES.preamp.hold(p - db)) } else { None };
    match s.eq_mode {
        EqMode::Graphic => {
            let count = layout_of(s);
            let r = EQ_RANGES.gain;
            let boost = nori_audio::graphic::sliders_for(&[nori_audio::dsp::Band::from(&shelf)], count, r.max as f64);
            let base = if s.eq_enabled { std::mem::take(&mut s.eq_graphic) } else { vec![0.0; count] };
            s.eq_graphic = base.into_iter().zip(boost).map(|(g, b)| r.hold(g + b as f32)).collect();
            s.eq_graphic_target.clear();
        }
        EqMode::Parametric => {
            if !s.eq_enabled {
                s.eq_bands.clear();
            }
            s.eq_bands.push(band_of(&shelf));
        }
    }
    s.eq_enabled = true;
}

/// One server from the stored list; None without an id.
pub fn server_from(v: &Value) -> Option<SavedServer> {
    let o = v.as_object()?;
    // Absent in profiles saved before there were kinds.
    let kind = o.get("kind").and_then(Value::as_str);
    let mut profile = SavedServer {
        id: text(o.get("id")?),
        kind: kind.and_then(ServerKind::from_id).unwrap_or_default(),
        name: opt_string(o, "name"),
        url: opt_string(o, "url"),
        alt_url: opt_string(o, "altUrl"),
        jam_user: opt_string(o, "jamUser"),
        jam_password: opt_string(o, "jamPassword"),
        user: opt_string(o, "user"),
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
        icon: ProfileIcon::default(),
        picture: o.get("picture").and_then(Value::as_str).map(String::from),
        own_picture: o.get("ownPicture").and_then(Value::as_str).map(String::from),
        scrobble_off: opt_bool(o, "scrobbleOff"),
        scrobblers: o.get("scrobblers").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(scrobbler_from).collect()),
        folders: o.get("folders").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(String::from).collect()),
        members: o.get("members").and_then(Value::as_array).filter(|_| kind == Some("group")).map_or_else(Vec::new, |a| a.iter().map(text).collect()),
        playback_only: o.get("playbackOnly").and_then(Value::as_array).filter(|_| kind == Some("group")).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(String::from).collect()),
        hides_sources: kind == Some("group") && opt_bool(o, "hidesSources"),
        sync_off: opt_bool(o, "syncOff"),
        own_address: opt_bool(o, "ownAddress"),
        playback_provider: opt_bool(o, "playbackProvider"),
        provider_name: o.get("providerName").and_then(Value::as_str).filter(|n| !n.is_empty()).map(String::from),
    };
    profile.check_stored(kind, o.get("icon").and_then(Value::as_str));
    Some(profile)
}

/// A profile's proxy, `{host, port, user, password}`, the last two only with a login.
fn proxy_from(v: &Value) -> Option<SavedProxy> {
    let o = v.as_object()?;
    let login = o.get("user").map(|user| ProxyLogin { user: text(user), password: opt_string(o, "password") });
    Some(SavedProxy { host: o.get("host")?.as_str()?.to_string(), port: u16::try_from(o.get("port")?.as_u64()?).ok()?, login })
}

fn checked_proxy(stored: SavedProxy) -> Option<SavedProxy> {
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

/// Every key [`server_from`] reads.
pub const SERVER_KEYS: [&str; 33] = [
    "id", "kind", "name", "url", "altUrl", "jamUser", "jamPassword", "user", "password", "apiKey", "legacyAuth", "headers", "allowSelfSigned", "clientCert", "clientCertPassword",
    "wifiOnly", "musicFolderIds", "musicFolderId", "altMaxBitRate", "icon", "picture", "ownPicture", "scrobbleOff", "scrobblers", "proxy", "folders",
    "members", "playbackOnly", "hidesSources", "syncOff", "ownAddress", "providerName", "playbackProvider",
];

/// How the letter is stored for local files without a name, chosen over their folder.
const CHOSEN_LETTER: &str = "chosen-letter";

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

/// One server as the list stores it.
pub fn server_json(s: &SavedServer) -> Value {
    let mut v = serde_json::json!({
        "id": s.id, "kind": s.kind.id(), "name": s.name, "url": s.url, "altUrl": s.alt_url, "user": s.user, "password": s.password,
        "apiKey": s.api_key, "legacyAuth": s.legacy_auth, "headers": s.headers, "allowSelfSigned": s.allow_self_signed,
        "clientCert": s.client_cert, "clientCertPassword": s.client_cert_password, "wifiOnly": s.wifi_only,
        "musicFolderIds": s.music_folder_ids, "altMaxBitRate": s.alt_max_bit_rate, "icon": s.stored_icon(),
    });
    let given = |text| Some(text).filter(|t: &&String| !t.is_empty());
    let texts = [
        ("jamUser", given(&s.jam_user)),
        ("jamPassword", given(&s.jam_password)),
        ("providerName", s.provider_name.as_ref()),
        ("picture", s.picture.as_ref()),
        ("ownPicture", s.own_picture.as_ref()),
    ];
    for (key, text) in texts {
        if let Some(text) = text {
            v[key] = text.as_str().into();
        }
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
    if s.is_group() {
        v["members"] = s.members.clone().into();
        if !s.playback_only.is_empty() {
            v["playbackOnly"] = s.playback_only.clone().into();
        }
    }
    for (key, set) in [("hidesSources", s.is_group() && s.hides_sources), ("syncOff", s.sync_off), ("ownAddress", s.own_address), ("playbackProvider", s.playback_provider)] {
        if set {
            v[key] = true.into();
        }
    }
    v
}

/// The profiles that merged other profiles in as their sources, before groups were (1.2.1): each with its
/// sources' ids, in order.
pub(crate) fn merged_profiles(raw: &HashMap<String, PrefValue>) -> Vec<(String, Vec<String>)> {
    let Some(PrefValue::Text { v }) = raw.get("servers") else { return Vec::new() };
    let Ok(Value::Array(servers)) = serde_json::from_str::<Value>(v) else { return Vec::new() };
    merged_sources(&servers)
}

fn merged_sources(servers: &[Value]) -> Vec<(String, Vec<String>)> {
    servers
        .iter()
        .filter_map(|s| {
            let sources = s.get("sources")?.as_array()?;
            let id = text(s.get("id")?);
            let sources: Vec<String> = sources.iter().map(text).filter(|x| *x != id).collect();
            (!sources.is_empty()).then_some((id, sources))
        })
        .collect()
}

/// Convert the old record strings once, before applying defaults. An unreadable record must
/// not be replaced by an empty one. The old server list also names the rows to move into groups.
pub(crate) fn upgrade_value(key: &str, value: PrefValue, merges: &mut Vec<(String, Vec<String>)>) -> Option<PrefValue> {
    let text = || match &value {
        PrefValue::Text { v } => Some(v.as_str()),
        _ => None,
    };
    let record = match key {
        "servers" => {
            let servers: Vec<Value> = serde_json::from_str(text()?).ok()?;
            let profiles = servers.iter().map(server_from).collect::<Option<_>>()?;
            *merges = merged_sources(&servers);
            PrefRecord::Servers(profiles)
        }
        "listPrefs" => PrefRecord::ListPrefs((LIST_PREFS.load)(text()?)?),
        "downloadFolders" => PrefRecord::DownloadFolders((DOWNLOAD_FOLDERS.load)(text()?)?),
        "autoDownloadLibraries" => PrefRecord::AutoDownloadLibraries((AUTO_DOWNLOAD_LIBRARIES.load)(text()?)?),
        "support" => PrefRecord::Support((SUPPORT.load)(text()?)?),
        _ => return Some(value),
    };
    Some(PrefValue::Record { v: Box::new(record) })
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
                let saved: Vec<_> = members.iter().filter_map(|m| p.servers.iter().find(|s| s.id == *m)).collect();
                saved.iter().map(|s| member_label_in(saved.iter().copied(), s)).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ")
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
    load_with_groups(raw, &merged_profiles(raw))
}

/// The database also needs the old profile ids to move their rows into the new groups.
pub(crate) fn load_with_groups(raw: &HashMap<String, PrefValue>, merges: &[(String, Vec<String>)]) -> StoredPrefs {
    let r = Raw(raw);
    let mut p = StoredPrefs::loaded(&r);
    // AutoMix, the compressor and autofill were each a switch, the last two with a pick of their own.
    if let Some(v) = r.get("autoMix") {
        p.auto_mix = if v { AutoMixMode::Dj } else { AutoMixMode::Off };
    }
    if let Some(v) = r.get::<bool>("compressor") {
        p.compressor = v.then(|| r.get::<i32>("compressorPreset").and_then(CompressorPreset::nth).unwrap_or(CompressorPreset::Light));
    }
    if let Some(v) = r.get::<bool>("autoFill") {
        p.auto_fill = v.then(|| r.get::<i32>("autoFillKind").and_then(AutoFillKind::nth).unwrap_or(AutoFillKind::Songs));
    }
    if let Some(jam) = r.get::<bool>("jam") {
        p.remote_control = jam || r.get("remoteControl").unwrap_or(false);
    }
    if !raw.contains_key(EQ_MODE_KEY) && parametric_set_up(&p) {
        p.eq_mode = EqMode::Parametric;
    }
    if legacy(raw) {
        p = migrate(&r, p);
    }
    migrate_picks(&r, &mut p);
    // Pure black with the dark theme is Midnight. System stays System.
    if r.get("amoled") == Some(true) && p.theme == ThemeMode::Dark {
        p.theme = ThemeMode::Midnight;
    }
    grouped(&mut p, merges);
    // Before each profile had its own: one switch telling every profile's server.
    if let Some(PrefValue::Flag { v: false }) = raw.get(SCROBBLE_KEY) {
        p.servers.iter_mut().for_each(|s| s.scrobble_off = true);
    }
    // Settings stored before Home's rows were: the rows as that install has always shown them.
    if !raw.is_empty() && !raw.contains_key("homeRows") {
        p.home_rows = HomeRow::every().iter().copied().filter(|r| *r != HomeRow::NewReleases).collect();
    }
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

/// Old switches and the retired AutoMix choice need rewriting on open.
pub(crate) fn switched(raw: &HashMap<String, PrefValue>) -> bool {
    matches!(raw.get("autoMix"), Some(PrefValue::Number { v: 1 }))
        || ["autoMix", "compressor", "autoFill"].iter().any(|k| matches!(raw.get(*k), Some(PrefValue::Flag { .. })))
}

/// Old keys that must be dropped when the settings are written again, even if mistyped.
pub(crate) const PICK_KEYS: &[&str] = &["keepAwake", "hideStatusBar", "hideGestureBar"];

pub(crate) fn retired_keys(raw: &HashMap<String, PrefValue>) -> bool {
    const OTHER: &[&str] = &["burnInProtection", "dimWhenIdle", "amoled", "coverColorsOn", "coverColorsWhere", "jam", "jamAlong", SCROBBLE_KEY];
    PICK_KEYS.iter().chain(OTHER).any(|k| raw.contains_key(*k)) || pinned(raw) || switched(raw)
}

/// The picks of [`PICK_KEYS`] as the sets that hold where they held: "always" as both orientations, and
/// "sideways and charging" as each of them (either now keeps the screen on).
fn migrate_picks(raw: &Raw, p: &mut StoredPrefs) {
    use AwakeWhen as A;
    use HideBarWhen as H;
    if let Some(v) = raw.get::<i32>("keepAwake") {
        p.keep_awake = match v {
            1 => vec![A::Sideways],
            2 => vec![A::Charging],
            3 => vec![A::Sideways, A::Charging],
            4 => vec![A::Sideways, A::Upright],
            _ => Vec::new(),
        };
    }
    p.hide_status_bar = match raw.get::<i32>("hideStatusBar") {
        Some(0) => Vec::new(),
        Some(1) => vec![H::Sideways],
        Some(2) => vec![H::Upright],
        Some(3) => vec![H::Sideways, H::Upright],
        Some(4) => vec![H::Protected],
        _ => return,
    };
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

/// Whether a saved sound profile has a parametric equalizer set up.
pub(crate) fn profile_parametric(s: &SoundSettings) -> bool {
    s.eq_enabled && (!(s.eq_bands.is_empty() || s.eq_bands == ten_flat_bands()) || s.eq_preamp_db.is_some())
}

/// Everything to write for these settings.
pub fn save(p: &StoredPrefs) -> HashMap<String, PrefValue> {
    let mut put = HashMap::with_capacity(ROWS.len() + 3);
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
    let mut prefs = p.clone();
    let server = set_named(&mut prefs, name, value)?;
    Some(SettingChange { prefs, server, effect: 0 })
}

/// Apply one edit in place. A refusal leaves the settings untouched so a list of plugin
/// overrides can share one copy. Only a change to the active server returns `Some(true)`.
pub(crate) fn set_named(p: &mut StoredPrefs, name: &str, value: &str) -> Option<bool> {
    match name {
        "lyricsSweep" => {
            p.lyrics_syllables = value.eq_ignore_ascii_case("syllables");
            p.lyrics_sweep = p.lyrics_syllables || on(value);
        }
        "downloadFolder" => p.download_folders.select(value)?,
        // Test bridge: "raw" or "<format>:<kbps>" (e.g. "opus:128").
        "wifiQuality" => {
            p.wifi = if value == "raw" {
                SavedQuality::default()
            } else {
                let (format, kbps) = value.split_once(':')?;
                SavedQuality { bit_rate: kbps.parse().ok()?, format: format.into() }
            };
        }
        // Also switches online lyrics, both ways.
        "thirdPartyLookups" => {
            p.third_party_lookups = on(value);
            p.lyrics_online = p.third_party_lookups;
        }
        // Test bridge: only these services, in this order, or back to the defaults.
        "lyricsSources" if value.trim().eq_ignore_ascii_case("default") => {
            p.lyrics_order = lyrics_sources::default_order();
            p.lyrics_on = lyrics_sources::default_on();
        }
        "lyricsSources" => {
            p.lyrics_on = lyrics_sources::parse(value);
            let rest = p.lyrics_order.iter().filter(|s| !p.lyrics_on.contains(s));
            p.lyrics_order = p.lyrics_on.iter().chain(rest).copied().collect();
        }
        // A home row moved by places, as far as the ends: `NEWEST:-1`.
        "homeMove" => {
            let (row, by) = value.split_once(':')?;
            let row = HomeRow::named(row.trim())?;
            let at = p.home_rows.iter().position(|r| *r == row)?;
            let to = (at as i64 + by.trim().parse::<i64>().ok()?).clamp(0, p.home_rows.len() as i64 - 1);
            p.home_rows = home_rows_moved(std::mem::take(&mut p.home_rows), at as u32, to as u32);
        }
        // One service moved to a rank (drag and drop) or by places: `NETEASE:-1`.
        "lyricsPlace" | "lyricsMove" => {
            let (service, at) = value.split_once(':')?;
            let service = LyricsService::named(service)?;
            p.lyrics_order = if name == "lyricsPlace" {
                lyrics_sources::placed(p, service, at.trim().parse().ok()?)
            } else {
                lyrics_sources::moved(p, service, at.trim().parse().ok()?)
            };
        }
        // Graphic band count: redraw the curve or refit the correction.
        "eqLayout" => {
            let count = value.trim().parse().ok().filter(|c| nori_audio::graphic::LAYOUTS.contains(c))?;
            match fit_target(&p.eq_graphic_target, count) {
                Some((sliders, preamp)) => (p.eq_graphic, p.eq_preamp_db) = (sliders, Some(preamp)),
                None => p.eq_graphic = relayout_graphic(&p.eq_graphic, count),
            }
        }
        // The active server's own settings. `musicFolders` is a value of [`folder_switches`].
        "musicFolders" | "altMaxBitRate" => {
            let s = p.servers.iter_mut().find(|s| s.id == p.active_server_id)?;
            if name == "musicFolders" {
                s.music_folder_ids = value.split(',').filter(|id| !id.is_empty()).map(str::to_string).collect();
            } else if let Ok(rate) = value.trim().parse::<i32>() {
                s.alt_max_bit_rate = rate.max(0);
            }
            return Some(true);
        }
        _ => match name.split_once(':') {
            Some(("homeRow", row)) => {
                let row = HomeRow::named(row)?;
                p.home_rows = home_rows_toggled(std::mem::take(&mut p.home_rows), row, on(value));
            }
            Some(("lyricsService", service)) => {
                let enabled = on(value);
                let service = LyricsService::named(service).filter(|s| !enabled || lyrics_sources::can_be_on(p, *s))?;
                p.lyrics_on.retain(|s| *s != service);
                if enabled {
                    p.lyrics_on.push(service);
                }
            }
            Some(("lyricsKey", service)) => {
                let service = LyricsService::named(service).filter(|s| s.takes_key())?;
                let key = value.trim();
                let kept = if service == LyricsService::BetterLyrics { &mut p.better_lyrics_key } else { &mut p.paxsenix_key };
                *kept = key.into();
                // Adding a key switches the service on. Removing an optional one leaves its switch alone;
                // the PaxSenix key takes every service that needs it along.
                if key.is_empty() && service.needs_key() {
                    p.lyrics_on.retain(|s| !s.needs_key());
                } else if !key.is_empty() && !p.lyrics_on.contains(&service) {
                    p.lyrics_on.push(service);
                }
            }
            _ => {
                // The stored keys, kept as aliases.
                let name = match name {
                    "lyricsLrclib" => "lyricsOnline",
                    "autoEqDownload" => "autoEqEnabled",
                    _ => name,
                };
                (row(name)?.set)(p, value)?;
            }
        },
    }
    Some(false)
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

fn band_of(b: &nori_model::EqBand) -> SoundBand {
    SoundBand { kind: b.kind, freq: b.freq, gain_db: b.gain_db, q: b.q, channel: BandChannel::Both }
}

/// The graphic layout in use; 10 when the sliders are not a valid layout.
fn layout_of(s: &SoundSettings) -> usize {
    if nori_audio::graphic::LAYOUTS.contains(&s.eq_graphic.len()) { s.eq_graphic.len() } else { 10 }
}

/// Graphic sliders for another layout that draw the same curve; unchanged for an invalid `count`.
pub(crate) fn relayout_graphic(sliders: &[f32], count: usize) -> Vec<f32> {
    if !nori_audio::graphic::LAYOUTS.contains(&count) {
        return sliders.to_vec();
    }
    let g: Vec<f64> = sliders.iter().map(|v| *v as f64).collect();
    nori_audio::graphic::relayout(&g, count).into_iter().map(|v| EQ_RANGES.gain.hold(((v * 10.0).round() / 10.0) as f32)).collect()
}

/// One graphic slider moved, held to the gain range; an index past the end changes nothing. Clears the
/// correction target.
pub fn set_graphic(mut s: SoundSettings, index: u32, gain_db: f32) -> SoundSettings {
    if let Some(v) = s.eq_graphic.get_mut(index as usize) {
        *v = EQ_RANGES.gain.hold(gain_db);
        s.eq_graphic_target.clear();
    }
    s
}

/// Sliders of a `count`-band layout fitted to a correction `target`, and the pre-amp that prevents
/// boosting; None without a target.
fn fit_target(target: &[f32], count: usize) -> Option<(Vec<f32>, f32)> {
    let t: Vec<f64> = target.iter().map(|v| *v as f64).collect();
    let fit = nori_audio::graphic::fit_target(&t, count, EQ_RANGES.gain.max as f64)?;
    Some((fit.sliders.iter().map(|v| *v as f32).collect(), EQ_RANGES.preamp.hold(fit.preamp_db as f32)))
}

/// A headphone correction (AutoEQ text: a `GraphicEQ:` curve or filters) as a graphic fitting target;
/// None when the text has neither.
pub(crate) fn correction_target(text: &str) -> Option<Vec<f32>> {
    let target = match nori_audio::eqfit::parse_graphic(text) {
        Some(points) => nori_audio::graphic::target_from_points(&points),
        None => {
            let preset = parametric_preset(text);
            if preset.bands.is_empty() {
                return None;
            }
            let bands: Vec<nori_audio::dsp::Band> = preset.bands.iter().map(nori_audio::dsp::Band::from).collect();
            nori_audio::graphic::target_from_bands(&bands)
        }
    };
    Some(target.iter().map(|v| *v as f32).collect())
}

fn preset_sliders(p: &NamedPreset, count: usize) -> Vec<f32> {
    let bands: Vec<nori_audio::dsp::Band> = p.bands.iter().map(nori_audio::dsp::Band::from).collect();
    let r = EQ_RANGES.gain;
    nori_audio::graphic::sliders_for(&bands, count, r.max as f64).into_iter().map(|v| r.hold(v as f32)).collect()
}

/// Identify the curve itself, including after a profile is restored or a band edit is undone.
/// Cache the fitted sliders per supported layout so a drag never refits the presets.
pub fn preset_index(mode: EqMode, graphic: &[f32], bands: &[SoundBand]) -> Option<usize> {
    use std::sync::OnceLock;
    use nori_audio::graphic::LAYOUTS;
    static GRAPHIC: [OnceLock<Vec<Vec<f32>>>; LAYOUTS.len()] = [const { OnceLock::new() }; LAYOUTS.len()];
    static PARAMETRIC: OnceLock<Vec<Vec<SoundBand>>> = OnceLock::new();
    match mode {
        EqMode::Graphic => {
            let layout = LAYOUTS.iter().position(|&n| n == graphic.len())?;
            let curves = GRAPHIC[layout].get_or_init(|| nori_audio::dsp::eq_presets().iter().map(|p| preset_sliders(p, graphic.len())).collect());
            curves.iter().position(|curve| curve == graphic)
        }
        EqMode::Parametric => {
            let curves = PARAMETRIC.get_or_init(|| nori_audio::dsp::eq_presets().iter().map(|p| p.bands.iter().map(band_of).collect()).collect());
            curves.iter().position(|curve| curve == bands)
        }
    }
}

#[cfg(feature = "ffi")]
#[uniffi::export]
pub fn eq_preset_index(mode: EqMode, graphic: Vec<f32>, bands: Vec<SoundBand>) -> Option<u32> {
    preset_index(mode, &graphic, &bands).map(|i| i as u32)
}

/// A built-in curve applied to the equalizer in use, which is switched on. A pre-amp of 0 means
/// automatic; "Flat" (no bands) restores the defaults. On the graphic equalizer the sliders take the
/// curve's response and the pre-amp is automatic.
pub fn apply_preset(s: SoundSettings, p: &NamedPreset) -> SoundSettings {
    if s.eq_mode == EqMode::Graphic {
        let eq_graphic = preset_sliders(p, layout_of(&s));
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
    let preset = fitted_preset(text);
    if preset.bands.is_empty() {
        return Err(SoundError::NoFilters);
    }
    Ok(SoundSettings { eq_enabled: true, eq_mode: EqMode::Parametric, eq_preamp_db: Some(preset.preamp_db), eq_bands: preset.bands.iter().map(band_of).collect(), ..s })
}

/// Appends a flat 1 kHz peak.
pub fn add_band(mut s: SoundSettings, freq: f32, gain_db: f32) -> SoundSettings {
    s.eq_bands.push(SoundBand { kind: EqKind::Peaking, freq, gain_db, q: 1.0, channel: BandChannel::Both });
    s
}

/// Removes a band.
pub fn remove_band(mut s: SoundSettings, index: u32) -> SoundSettings {
    if (index as usize) < s.eq_bands.len() {
        s.eq_bands.remove(index as usize);
    }
    s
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

/// Band kinds in the ordinal order stored in a sound profile.
pub const BAND_KINDS: &[EqKind] = EqKind::ALL;

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn eq_model_get() -> EqModel {
    EqModel {
        band_kinds: BAND_KINDS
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
pub fn set_band(mut s: SoundSettings, index: u32, band: SoundBand) -> SoundSettings {
    if let Some(b) = s.eq_bands.get_mut(index as usize) {
        *b = held(band);
    }
    s
}

impl SoundSettings {
    pub fn effective_preamp_db(&self) -> f32 {
        mode_preamp_db(self.eq_enabled, self.eq_preamp_db, self.eq_mode, &self.eq_graphic, &self.eq_bands)
    }
}

/// The pre-amp in effect for the equalizer in use: the manual one, or else automatic; 0 when it is off.
pub fn mode_preamp_db(eq_enabled: bool, eq_preamp_db: Option<f32>, mode: EqMode, graphic: &[f32], bands: &[SoundBand]) -> f32 {
    if !eq_enabled {
        return 0.0;
    }
    eq_preamp_db.unwrap_or_else(|| match mode {
        EqMode::Graphic => nori_audio::dsp::auto_preamp_db(graphic.iter().map(|g| (EqKind::Peaking, *g))),
        EqMode::Parametric => nori_audio::dsp::auto_preamp_db(bands.iter().map(|b| (b.kind, b.gain_db))),
    })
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
    profile_kept(list, profile, true)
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

/// Removing a profile can also leave the active group without a library.
/// Preserve its settings and queue, but switch to the first available library.
fn with_library(mut list: ServerList) -> ServerList {
    if !list.active().is_some_and(|s| has_library(s, &list.servers)) {
        list.active_server_id = libraries(&list.servers).next().map(|s| s.id.clone()).unwrap_or_default();
    }
    list
}

/// A profile or group removed, and from every group's members.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_removed(mut list: ServerList, id: String) -> ServerList {
    list.servers.retain_mut(|s| {
        s.members.retain(|m| *m != id);
        s.playback_only.retain(|m| *m != id);
        s.id != id
    });
    if list.active_server_id.is_empty() { list } else { with_library(list) }
}

/// Whether the profile in use plays from other profiles once the saved ones are `after`, not `before`:
/// another profile is in use, or it is a group whose members ([`group_members`]) are others, or in
/// another order. A client opens the profile in use again then.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn in_use_remade(before: ServerList, after: ServerList) -> bool {
    before.remade(&after)
}

impl ServerList {
    fn active(&self) -> Option<&SavedServer> {
        self.servers.iter().find(|s| s.id == self.active_server_id)
    }

    fn active_sources(&self) -> impl Iterator<Item = &SavedServer> {
        self.active().into_iter().flat_map(move |s| std::iter::once(s).chain(members(&self.servers, s)))
    }

    /// What the profile in use plays from: each member, and whether it only supplies recordings.
    fn active_members(&self) -> Option<Vec<(&str, bool)>> {
        let group = self.active()?;
        let members = group_members_in(&self.servers, group);
        let playback = playback_ids(&members, group);
        Some(members.iter().map(|m| (m.id.as_str(), playback.contains(&m.id.as_str()))).collect())
    }

    fn remade(&self, after: &Self) -> bool {
        self.active_server_id != after.active_server_id || self.active_members() != after.active_members()
    }
}

/// The saved profiles group `group` plays from, in its order: each found once, never a group
/// ([`SavedServer::members`]). Empty for a profile that is no group.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_members(servers: Vec<SavedServer>, group: SavedServer) -> Vec<SavedServer> {
    members(&servers, &group).cloned().collect()
}

/// [`group_members`] for clients that already hold the saved profiles.
pub fn group_members_in<'a>(servers: &'a [SavedServer], group: &'a SavedServer) -> Vec<&'a SavedServer> {
    members(servers, group).collect()
}

fn members<'a>(servers: &'a [SavedServer], group: &'a SavedServer) -> impl Iterator<Item = &'a SavedServer> {
    let ids = if group.is_group() { group.members.as_slice() } else { &[] };
    ids.iter().enumerate()
        .filter(move |(i, id)| !ids[..*i].contains(id))
        .filter_map(move |(_, id)| servers.iter().find(|s| s.id == *id && !s.is_group()))
}

/// The members of `group` that only supply recordings.
pub fn playback_members(members: &[SavedServer], group: &SavedServer) -> Vec<String> {
    playback_ids(&members.iter().collect::<Vec<_>>(), group).into_iter().map(String::from).collect()
}

/// A group must always have a library, even when a member was deleted or has not synced here yet.
fn playback_ids<'a>(members: &[&'a SavedServer], group: &SavedServer) -> Vec<&'a str> {
    let hidden = |m: &SavedServer| !m.is_group() && (m.playback_provider || group.playback_only.contains(&m.id));
    let mut ids: Vec<&str> = members.iter().filter(|m| hidden(m)).map(|m| m.id.as_str()).collect();
    if ids.len() == members.len() {
        if let Some(library) = members.iter().find(|m| !m.playback_provider) {
            ids.retain(|id| *id != library.id);
        }
    }
    ids
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaybackChoice {
    pub id: String,
    /// Empty for unnamed local files. The client supplies the translated name.
    pub label: String,
    pub kind: ServerKind,
    pub on: bool,
    pub enabled: bool,
}

/// A music provider can supply a recording using its song search and stream calls.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_playback_choices(servers: Vec<SavedServer>, group: SavedServer) -> Vec<PlaybackChoice> {
    playback_choices(&servers, &group)
}

fn playback_choices(servers: &[SavedServer], group: &SavedServer) -> Vec<PlaybackChoice> {
    let members = group_members_in(servers, group);
    let ids = playback_ids(&members, group);
    members.iter().map(|m| {
        let on = ids.contains(&m.id.as_str());
        let label = member_label_in(members.iter().copied(), m);
        let label = if label.is_empty() { plugin_called_ref(m).unwrap_or_default() } else { label };
        PlaybackChoice {
            id: m.id.clone(), label, kind: m.kind.clone(), on,
            enabled: !m.playback_provider && (on || members.len() > ids.len() + 1),
        }
    }).collect()
}

/// Apply to the latest profiles so a stale switch cannot hide the last library.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_playback_only(mut list: ServerList, group: String, member: String, on: bool) -> Option<ServerList> {
    let saved = list.servers.iter().find(|p| p.id == group && p.is_group())?;
    let choices = playback_choices(&list.servers, saved);
    let choice = choices.iter().find(|c| c.id == member && c.enabled && c.on != on)?;
    let mut hidden = saved.playback_only.clone();
    // Normalize any recovered last library, but retain not-yet-synced members.
    hidden.retain(|id| !choices.iter().any(|c| c.id == *id && !c.on) && id != &choice.id);
    if on { hidden.push(member); }
    list.servers.iter_mut().find(|p| p.id == group)?.playback_only = hidden;
    Some(list)
}

/// The addresses profile `open` reaches its servers at, a group's members' among them (each's own and its
/// other address): what `server` among a plugin's hosts stands for.
pub fn server_urls(servers: &[SavedServer], open: &str) -> Vec<String> {
    let Some(p) = servers.iter().find(|s| s.id == open) else { return Vec::new() };
    std::iter::once(p)
        .chain(members(servers, p))
        .flat_map(|s| [&s.url, &s.alt_url])
        .filter(|u| !u.is_empty())
        .cloned()
        .collect()
}

/// The members the line under group `group` names, each as [`member_label`] calls it: its members
/// ([`group_members`]); None when they are what the group is called (a 1.2.1 group without a name of its
/// own, named by its members), so the line would only repeat its name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_line(servers: Vec<SavedServer>, group: SavedServer) -> Option<Vec<SavedServer>> {
    group_line_in(&servers, &group).map(|line| line.into_iter().cloned().collect())
}

/// [`group_line`] for a group in the client's saved profiles.
pub fn group_line_in<'a>(servers: &'a [SavedServer], group: &'a SavedServer) -> Option<Vec<&'a SavedServer>> {
    let members = group_members_in(servers, group);
    let called: Vec<_> = members.iter().map(|m| member_label_in(members.iter().copied(), m)).collect();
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
pub fn servers_signed_in(list: ServerList, mut profile: SavedServer, how: SignIn) -> ServerList {
    // Local files start out with the folder: no one signs in to them for a letter to stand for.
    if profile.kind == ServerKind::Local && profile.icon == ProfileIcon::Letter && !list.servers.iter().any(|s| s.id == profile.id) {
        profile.icon = ProfileIcon::Provider;
    }
    profile_kept(list, profile, how == SignIn::Added)
}

/// `profile` in place of the saved one with its id, else last. `open` makes it the one in use, unless it
/// only supplies recordings.
fn profile_kept(mut list: ServerList, profile: SavedServer, open: bool) -> ServerList {
    if open && !profile.playback_provider {
        list.active_server_id.clone_from(&profile.id);
    }
    match list.servers.iter_mut().find(|s| s.id == profile.id) {
        Some(saved) => *saved = profile,
        None => list.servers.push(profile),
    }
    list
}

/// Whether a change to saved profile `id` reaches the profile in use: it is that profile or one of its
/// members, so the profile in use opens again with it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn in_use_holds(list: ServerList, id: String) -> bool {
    list.active_sources().any(|s| s.id == id)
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
    if before.active_server_id != after.active_server_id || gone.contains(&before.active_server_id) {
        return InUseAfter::Went;
    }
    let old = before.active_members();
    let new = after.active_members();
    if old == new {
        return InUseAfter::Same;
    }
    // Opening one source in place appends it. Adding a library can also return
    // the previous fallback library to playback only, which needs a full reopen.
    match (old.as_deref(), new.as_deref()) {
        (Some(previous), Some([rest @ .., (last, _)])) if *last == id && rest == previous => InUseAfter::Joined,
        _ => InUseAfter::Reopens,
    }
}

/// The saved profiles a profile list or a switcher shows, in their order: the groups and the profiles in
/// no group. A group's members are listed inside it ([`group_members`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profiles_listed(servers: Vec<SavedServer>) -> Vec<SavedServer> {
    listed(&servers).cloned().collect()
}

/// The profiles and groups at the top level, in their saved order.
pub fn listed(servers: &[SavedServer]) -> impl Iterator<Item = &SavedServer> {
    servers.iter().filter(move |s| s.is_group() || groups_of(servers, &s.id).next().is_none())
}

/// The picker lists only profiles with a library. Settings keeps every row,
/// including unattached playback providers and groups still being assembled.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn library_profiles(servers: Vec<SavedServer>) -> Vec<SavedServer> {
    libraries(&servers).cloned().collect()
}

fn libraries(servers: &[SavedServer]) -> impl Iterator<Item = &SavedServer> {
    listed(servers).filter(move |s| has_library(s, servers))
}

fn has_library(profile: &SavedServer, servers: &[SavedServer]) -> bool {
    // A guest browses the host's library without local group members.
    !profile.playback_provider && (!profile.is_group() || profile.api_key == nori_model::VISITOR_KEY
        || servers.iter().any(|m| !m.is_group() && !m.playback_provider && profile.members.contains(&m.id)))
}

/// The group saved profile `id` is listed inside; None for a profile in no group, and for a group.
pub fn profile_group(servers: Vec<SavedServer>, id: String) -> Option<SavedServer> {
    groups_of(&servers, &id).next().cloned()
}

/// The groups holding saved profile `id`; a group is never in one.
pub fn groups_of<'a>(servers: &'a [SavedServer], id: &'a str) -> impl Iterator<Item = &'a SavedServer> {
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
    for s in listed(servers) {
        rows.push(ProfileRow { id: s.id.clone(), group: None });
        if !folded.contains(&s.id) {
            rows.extend(members(servers, s).map(|m| ProfileRow { id: m.id.clone(), group: Some(s.id.clone()) }));
        }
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

/// Translate a final row index in Library or Playback only into a move in the
/// group's single saved order. Move just past the target when moving down, so
/// unrelated members after the target keep their place.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_member_place(servers: Vec<SavedServer>, group: String, member: String, index: u32) -> Option<ProfilePlace> {
    let saved = servers.iter().find(|s| s.id == group && s.is_group())?;
    let members = group_members_in(&servers, saved);
    let playback = playback_ids(&members, saved);
    let from = members.iter().position(|m| m.id == member)?;
    let role = playback.contains(&member.as_str());
    let (to, target) = members.iter().enumerate().filter(|(_, m)| playback.contains(&m.id.as_str()) == role).nth(index as usize)?;
    let before = match from.cmp(&to) {
        std::cmp::Ordering::Equal => return None,
        std::cmp::Ordering::Less => saved.members.iter().skip_while(|id| **id != target.id).nth(1).cloned(),
        std::cmp::Ordering::Greater => Some(target.id.clone()),
    };
    Some(ProfilePlace::Group { group, before })
}

/// The profiles after the move and the groups it would empty, as they were before it.
/// A stale or unchanged destination moves nothing. A group cannot go into another.
fn profile_moved<'a>(before: &'a [SavedServer], id: &'a str, to: &ProfilePlace) -> Option<(Vec<SavedServer>, Vec<&'a SavedServer>)> {
    let from = before.iter().position(|s| s.id == id)?;
    let mut servers = before.to_vec();
    for s in &mut servers {
        let stays = matches!(to, ProfilePlace::Group { group, .. } if *group == s.id) && s.members.iter().any(|m| m == id);
        s.members.retain(|m| m != id);
        // Moving inside its group keeps the member's role there.
        if !stays {
            s.playback_only.retain(|m| m != id);
        }
    }
    match to {
        ProfilePlace::Group { group, before } => {
            if servers[from].is_group() {
                return None;
            }
            let into = servers.iter_mut().find(|g| g.id == *group && g.is_group())?;
            let at = before.as_ref().and_then(|b| into.members.iter().position(|m| m == b)).unwrap_or(into.members.len());
            into.members.insert(at, id.to_string());
        }
        ProfilePlace::Alone { before } => {
            let moved = servers.remove(from);
            let at = before.as_ref().and_then(|b| servers.iter().position(|s| s.id == *b)).unwrap_or(servers.len());
            servers.insert(at, moved);
        }
    }
    if servers == before {
        return None;
    }
    let empty = groups_of(before, id).filter(|g| servers.iter().any(|a| a.id == g.id && members(&servers, a).next().is_none())).collect();
    Some((servers, empty))
}

/// The groups that moving saved profile `id` to `to` leaves without members: it is the last of each. The
/// user agrees first to their being removed with what they keep (their name, picture, queue, Home and
/// mixes); empty when every group keeps a member.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_place_empties(servers: Vec<SavedServer>, id: String, to: ProfilePlace) -> Vec<SavedServer> {
    let Some((_, empty)) = profile_moved(&servers, &id, &to) else { return Vec::new() };
    empty.into_iter().cloned().collect()
}

/// `list` with saved profile `id` moved to `to` ([`profile_moved`]), and without the groups it leaves
/// without members ([`profile_place_empties`]), once they are the ones the user agreed to remove,
/// `agreed`, by id. A group in use among them gives its place to the first profile listed, as
/// [`servers_removed`]. None when nothing moves, or when the move would now empty other groups than those
/// agreed to: the profiles changed since the user was asked, who is asked again. The client forgets what
/// the removed groups kept.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_profile_placed(list: ServerList, id: String, to: ProfilePlace, agreed: Vec<String>) -> Option<ServerList> {
    let (servers, empty) = profile_moved(&list.servers, &id, &to)?;
    let ids: std::collections::HashSet<_> = empty.iter().map(|g| &g.id).collect();
    if ids != agreed.iter().collect() {
        return None;
    }
    let after = agreed.into_iter().fold(ServerList { servers, ..list }, servers_removed);
    Some(if after.active_server_id.is_empty() { after } else { with_library(after) })
}

/// `list` with a new group called `name` in saved profile `onto`'s place, holding `onto` and then `id`.
/// Both must be saved profiles in no group, and two: otherwise (one went, or joined a group, while the
/// name was asked) the list stays as it is. What is in use stays in use.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn servers_grouped(mut list: ServerList, onto: String, id: String, name: String) -> ServerList {
    let lone = |p: &str| list.servers.iter().any(|s| s.id == p && !s.is_group()) && groups_of(&list.servers, p).next().is_none();
    let Some(at) = list.servers.iter().position(|s| s.id == onto) else { return list };
    if onto == id || !lone(&onto) || !lone(&id) {
        return list;
    }
    list.servers.insert(at, group_new(name, vec![onto, id]));
    list
}

/// The profiles once a backup's are restored: the backup's first, then those here, which stay as they
/// are when the backup has one with the same id, or the same address and user, but for the backup's
/// picture where one here has none. A group of the backup's holds its members as they are here
/// ([`restored_profile`]), those in no group of their own here. The profile in use stays in use; with
/// none, or a visitor's ([`nori_model::VISITOR_KEY`]), which goes, the backup's is.
pub fn servers_restored(mut here: ServerList, mut backed: ServerList) -> ServerList {
    let visitor = |s: &SavedServer| s.api_key == nori_model::VISITOR_KEY;
    backed.servers.retain(|s| !visitor(s));
    if !backed.servers.is_empty() {
        if here.servers.iter().any(|s| s.id == here.active_server_id && visitor(s)) {
            here.active_server_id.clear();
        }
        here.servers.retain(|s| !visitor(s));
    }
    let in_use = backed.servers.iter().any(|s| s.id == backed.active_server_id).then(|| restored_profile(&here.servers, &backed.servers, &backed.active_server_id));
    let active_server_id = if here.active_server_id.is_empty() { in_use.unwrap_or_default() } else { here.active_server_id };
    let mut servers: Vec<SavedServer> = backed
        .servers
        .iter()
        .filter(|b| !here.servers.iter().any(|h| same_profile(h, b)))
        .map(|b| {
            let remap = |m: &String| restored_profile(&here.servers, &backed.servers, m);
            SavedServer { members: b.members.iter().map(remap).collect(), playback_only: b.playback_only.iter().map(remap).collect(), ..b.clone() }
        })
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
        servers[at].playback_only.retain(|m| kept.contains(m));
        servers[at].members = kept;
    }
    // Restore the selected group's session even if its members have yet to sync.
    if servers.iter().any(|s| s.id == active_server_id && s.is_group() && s.members.is_empty()) {
        return ServerList { servers, active_server_id };
    }
    with_library(ServerList { servers, active_server_id })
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

/// Android keeps the add/edit form in saved state while its screen is made anew.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_form_kept(profile: SavedServer) -> Option<Vec<u8>> {
    nori_pack::to_vec_named(&profile).ok()
}

/// Older screens saved the profile as a JSON string.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_form_restored(kept: Vec<u8>) -> Option<SavedServer> {
    if kept.first() == Some(&b'{') {
        return server_from(&serde_json::from_slice(&kept).ok()?);
    }
    let mut profile: SavedServer = nori_pack::from_slice(&kept).ok()?;
    profile.check();
    Some(profile)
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
    list.active().is_some_and(SavedServer::shows_sources)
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

/// What `profile`'s server is called where the server itself is meant ("… signed you out"): its name, or its address
/// when it has none or is only named after who signs in. Empty when it has neither.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn server_called(profile: SavedServer) -> String {
    server_called_ref(&profile)
}

/// [`server_called`] for a profile already held by the client.
pub fn server_called_ref(profile: &SavedServer) -> String {
    let own = profile.name.trim() != profile.user.trim() || profile.url.trim().is_empty();
    label(if own { &profile.name } else { "" }, &profile.url)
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
    member_under_in(&members, &member)
}

/// [`member_under`] for a member of a group already held by the client.
pub fn member_under_in<'a>(members: impl IntoIterator<Item = &'a SavedServer>, member: &SavedServer) -> MemberUnder {
    let user = member.user.trim();
    let text = |text: String| if text.is_empty() { MemberUnder::Nothing } else { MemberUnder::Text { text } };
    if user.is_empty() {
        MemberUnder::NoUser
    } else if !member.name.trim().is_empty() {
        text(user.to_string())
    } else if member_label_in(members, member) == user {
        text(label("", &member.url))
    } else {
        MemberUnder::Nothing
    }
}

/// [`member_label`] for an item's source without making a list of the group's members.
pub fn member_label_in_group(servers: &[SavedServer], group: Option<&SavedServer>, member: &SavedServer) -> String {
    member_label_in(group.into_iter().flat_map(|g| members(servers, g)), member)
}

/// [`member_label`] with the group's profiles borrowed for the lookup.
pub fn member_label_in<'a>(members: impl IntoIterator<Item = &'a SavedServer>, m: &SavedServer) -> String {
    let user = m.user.trim();
    if !m.name.trim().is_empty() || user.is_empty() {
        return label(&m.name, &m.url);
    }
    if members.into_iter().any(|o| o.id != m.id && o.name.trim().is_empty() && o.user.trim() == user) {
        let host = label("", &m.url);
        if !host.is_empty() {
            return format!("{user}@{host}");
        }
    }
    user.to_string()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn prefs_sound(prefs: StoredPrefs) -> SoundSettings {
    prefs.sound()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn prefs_with_sound(prefs: StoredPrefs, sound: SoundSettings) -> StoredPrefs {
    prefs.with_sound(sound)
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
/// `Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70`). The filter number is optional (`Filter: ON PK …`).
/// A file with no filters but a `GraphicEQ:` curve is fitted with parametric filters (`nori_audio::eqfit`).
/// Other lines are ignored.
pub fn parse_eq_preset(text: String) -> EqPreset {
    fitted_preset(&text)
}

/// A valid graphic curve always fits to filters. A download check only needs to parse it.
pub fn has_eq_curve(text: &str) -> bool {
    !parametric_preset(text).bands.is_empty() || nori_audio::eqfit::parse_graphic(text).is_some()
}

fn fitted_preset(text: &str) -> EqPreset {
    let preset = parametric_preset(text);
    if !preset.bands.is_empty() {
        return preset;
    }
    let Some(points) = nori_audio::eqfit::parse_graphic(text) else { return preset };
    let fit = nori_audio::eqfit::fit_graphic(&points);
    EqPreset { preamp_db: fit.preamp_db, bands: fit.bands }
}

fn parametric_preset(text: &str) -> EqPreset {
    let mut preset = EqPreset::default();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        if first.eq_ignore_ascii_case("preamp:") {
            preset.preamp_db = words.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        } else if first.trim_end_matches(':').eq_ignore_ascii_case("filter") {
            let fields: Vec<_> = words.collect();
            let after = |key: &str| fields.iter().position(|w| w.eq_ignore_ascii_case(key)).and_then(|i| fields.get(i + 1));
            let Some(token) = after("ON") else { continue };
            let kind = match token.to_ascii_uppercase().as_str() {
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
            let number = |key| after(key).and_then(|v| v.parse().ok());
            let Some(freq) = number("Fc") else { continue };
            let gain = number("Gain");
            if kind.uses_gain() && gain.is_none() {
                continue;
            }
            preset.bands.push(EqBand { kind, freq, gain_db: gain.unwrap_or(0.0), q: number("Q").unwrap_or(0.71) });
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
        let mut names: Vec<&str> = ROWS.iter().filter_map(|r| r.name).chain(SPECIAL_SPECS.iter().map(|(n, ..)| *n)).collect();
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
    fn a_profile_is_stored_with_every_key_it_is_read_from() {
        let full = SavedServer {
            id: "a".into(), kind: ServerKind::Plugin { id: "fm.nori.example".into() }, name: "n".into(), url: "u".into(), alt_url: "v".into(), user: "w".into(),
            jam_user: "guest".into(), jam_password: "guest-password".into(), password: "x".into(), api_key: "y".into(), legacy_auth: true, headers: [("h".to_string(), "1".to_string())].into(), allow_self_signed: true,
            client_cert: "c".into(), client_cert_password: "d".into(), wifi_only: true, music_folder_ids: vec!["1".into()], alt_max_bit_rate: 96,
            proxy: Some(crate::proxy::SavedProxy { host: "proxy.lan".into(), port: 1081, login: Some(crate::proxy::ProxyLogin { user: "me".into(), password: "pw".into() }) }),
            icon: ProfileIcon::Think, picture: Some("p".into()), own_picture: None, scrobble_off: true, scrobblers: vec![SavedScrobbler { id: "s".into(), ..Default::default() }],
            folders: vec!["/music".into()], members: Vec::new(), playback_only: Vec::new(), hides_sources: false, sync_off: true, own_address: true, provider_name: Some("Example".into()), playback_provider: true,
        };
        let group = SavedServer { id: "g".into(), kind: ServerKind::Group, icon: ProfileIcon::Picture, own_picture: Some("g-1.png".into()), members: vec!["a".into(), "b".into()], playback_only: vec!["b".into()], hides_sources: true, ..SavedServer::default() };
        let mut written: Vec<String> = Vec::new();
        for profile in [full, group] {
            let json = server_json(&profile);
            written.extend(json.as_object().unwrap().keys().cloned());
            assert_eq!(server_from(&json), Some(profile));
        }
        written.sort_unstable();
        written.dedup();
        let mut read: Vec<&str> = SERVER_KEYS.into_iter().filter(|k| *k != "musicFolderId").collect();
        read.sort_unstable();
        assert_eq!(written, read);
    }

    /// Local files without a name show a folder, also in lists saved when they had an empty letter.
    #[test]
    fn local_files_without_a_name_show_a_folder_unless_a_letter_was_chosen() {
        let icon = |json: &str| server_from(&serde_json::from_str(json).unwrap()).unwrap().icon;
        assert_eq!(icon(r#"{"id":"l","kind":"local"}"#), ProfileIcon::Provider);
        assert_eq!(icon(r#"{"id":"l","kind":"local","icon":"letter"}"#), ProfileIcon::Provider);
        assert_eq!(icon(r#"{"id":"l","kind":"local","icon":"letter","name":"Records"}"#), ProfileIcon::Letter);
        assert_eq!(icon(r#"{"id":"s","icon":"letter"}"#), ProfileIcon::Letter);
        let chosen = SavedServer { id: "l".into(), kind: ServerKind::Local, ..Default::default() };
        assert_eq!(server_from(&server_json(&chosen)), Some(chosen));
    }

    #[test]
    fn a_plugin_that_is_not_installed_is_called_as_synced_else_after_its_id() {
        let plugin = SavedServer { kind: ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, ..Default::default() };
        assert_eq!(plugin_called(plugin.clone()).as_deref(), Some("Youtube Music"));
        assert_eq!(plugin_called(SavedServer { provider_name: Some("YouTube Music".into()), ..plugin }).as_deref(), Some("YouTube Music"));
        assert_eq!(plugin_called(SavedServer::default()), None);
    }

    #[test]
    fn an_empty_sync_server_is_nori_s_own() {
        assert_eq!(load(&raw(&[("syncServer", t(" "))])).sync_server, None);
        assert_eq!(load(&raw(&[("syncServer", t(" https://sync.example "))])).sync_server.as_deref(), Some("https://sync.example"));
        assert_eq!(save(&StoredPrefs::default()).get("syncServer"), Some(&t("")));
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

        // Load home rows pins list prefs.
        let p = load(&raw(&[("homeRows", t("RANDOM,NOPE,NEWEST")), ("pinnedPlaylists", t("a\u{1f}p1\n\nb\u{1f}p2")), ("listPrefs", t(r#"{"x":"1","y":2}"#))]));
        assert_eq!(p.home_rows, [HomeRow::Random, HomeRow::Newest]);
        // Home's favorite playlists: the playlists row in its place, or as it was where it shows already.
        assert_eq!(load(&raw(&[("homeRows", t("RANDOM,NOPE,PINNED,NEWEST"))])).home_rows, [HomeRow::Random, HomeRow::Playlists, HomeRow::Newest]);
        assert_eq!(load(&raw(&[("homeRows", t("PINNED,RANDOM,PLAYLISTS"))])).home_rows, [HomeRow::Random, HomeRow::Playlists]);
        let pin = |id: &str, source: &str| nori_model::ItemKey { source: Some(source.into()), id: id.into() };
        let stored = raw(&[("servers", t(r#"[{"id":"p1"},{"id":"p2"}]"#)), ("pinnedPlaylists", t("a\u{1f}p1\n\nb\u{1f}p2"))]);
        assert_eq!(pinned_playlists(&stored, &load(&stored).servers), [pin("a", "p1"), pin("b", "p2")]);
        assert_eq!(p.list_prefs.get("y").map(String::as_str), Some("2"));
        assert!(load(&raw(&[("homeRows", t(""))])).home_rows.is_empty(), "every row hidden");
        // Pinned by id alone, before pins named their profile: the playlist of that id in every profile, as
        // they were.
        let servers = t(r#"[{"id":"p1"},{"id":"p2"}]"#);
        let old = raw(&[("servers", servers), ("pinnedPlaylists", t("a\nb\u{1f}p2\nb")), ("libraryPinnedPlaylists", t("c\u{1f}p1\nb\u{1f}p2")), ("libraryPinnedAlbums", t("l\u{1f}p1"))]);
        assert!(pinned(&old));
        assert_eq!(pinned_playlists(&old, &load(&old).servers), [pin("a", "p1"), pin("a", "p2"), pin("b", "p2"), pin("b", "p1"), pin("c", "p1")], "Home's first, the All list's after, each once");
        assert!(!pinned(&save(&load(&old))), "written again without them");
        let older = load(&raw(&[("crossfadeSec", PrefValue::Number { v: 0 })])).home_rows;
        assert_eq!(older, HomeRow::every()[..7], "an older install's rows stay");
        assert_eq!(home_rows_hidden(older), [HomeRow::NewReleases], "one added since is offered");
        assert_eq!(load(&raw(&[])).home_rows, HomeRow::FRESH, "a new install's");

        // Home rows edit.
        use HomeRow::{Frequent as C, Newest as B, Recent as A};
        let rows = vec![A, B, C];
        assert_eq!(home_rows_toggled(rows.clone(), B, false), [A, C]);
        assert_eq!(home_rows_toggled(vec![A, C], B, true), [A, C, B]);
        assert_eq!(home_rows_toggled(rows.clone(), A, true), [B, C, A], "never twice");
        let shown = [HomeRow::Playlists, HomeRow::Recent, HomeRow::Frequent, HomeRow::TopSongs, HomeRow::Random];
        assert_eq!(home_rows_hidden(shown.to_vec()), [HomeRow::Newest, HomeRow::NewReleases, HomeRow::Starred]);
        assert_eq!(home_rows_moved(rows.clone(), 0, 2), [B, C, A]);
        assert_eq!(home_rows_moved(rows.clone(), 2, 0), [C, A, B]);
        assert_eq!(home_rows_moved(rows.clone(), 1, 3), rows, "out of range: unchanged");
        assert!(load(&raw(&[("listPrefs", t("{"))])).list_prefs.is_empty());
    }

    #[test]
    fn sound_profile_and_backup_format() {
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
        assert_eq!(nori_pack::from_slice::<SoundSettings>(&nori_db::pack(&s).unwrap()).unwrap(), s);
        assert_eq!(legacy_sound(&backup_sound(&s)).unwrap(), s);
        assert_eq!(legacy_sound(&backup_sound(&SoundSettings { eq_preamp_db: None, ..s.clone() })).unwrap().eq_preamp_db, None);

        // Defaults in older profiles.
        let s = legacy_sound("{}").unwrap();
        assert_eq!(s.eq_bands, [], "the parametric equalizer starts with no bands");
        assert_eq!(s.limiter_threshold_db, -1.0);
        assert_eq!(s.eq_preamp_db, None);
        assert_eq!(s.max_rate, MaxRate::Auto, "a profile saved before the maximum rate: the device's own");
        assert_eq!(legacy_sound(r#"{"maxRate":9}"#).unwrap().max_rate, MaxRate::Auto);
        assert_eq!(legacy_sound(r#"{"eqPreampDb":"x"}"#), None, "a pre-amp that is not a number");
        assert_eq!(legacy_sound(r#"{"eqPreampDb":null}"#), None);
        assert_eq!(legacy_sound("not json"), None);
        assert_eq!(legacy_sound("[]"), None);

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

        // Home rows by name.
        let p = StoredPrefs { home_rows: vec![HomeRow::Recent, HomeRow::Newest, HomeRow::TopSongs], ..StoredPrefs::default() };
        assert_eq!(set_by_name(&p, "homeRow:NEWEST", "false").unwrap().prefs.home_rows, [HomeRow::Recent, HomeRow::TopSongs]);
        assert_eq!(set_by_name(&p, "homeRow:RANDOM", "true").unwrap().prefs.home_rows, [HomeRow::Recent, HomeRow::Newest, HomeRow::TopSongs, HomeRow::Random]);
        assert_eq!(set_by_name(&p, "homeMove", "TOP_SONGS:-2").unwrap().prefs.home_rows, [HomeRow::TopSongs, HomeRow::Recent, HomeRow::Newest]);
        assert_eq!(set_by_name(&p, "homeMove", "RECENT:5").unwrap().prefs.home_rows, [HomeRow::Newest, HomeRow::TopSongs, HomeRow::Recent], "as far as the end");
        assert!(set_by_name(&p, "homeMove", "RANDOM:-1").is_none(), "only a row shown moves");
        assert!(set_by_name(&p, "homeRow:NOPE", "true").is_none());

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
        assert_eq!(legacy_sound(&backup_sound(&s)).unwrap().effects, s.effects, "a profile keeps it");
        let l = set_by_name(&p, "eqLayout", "31").unwrap().prefs;
        assert_eq!(l.eq_graphic.len(), 31);
        assert_eq!(crate::settings_model::value_of(&l, "eqLayout").as_deref(), Some("31"));
        assert!(set_by_name(&p, "eqLayout", "12").is_none());
        // Five bands are every other one of the ten: moved there, those sliders stay as they were.
        let ten = StoredPrefs { eq_graphic: (1..=10).map(|v| v as f32).collect(), ..p.clone() };
        let five = set_by_name(&ten, "eqLayout", "5").unwrap().prefs;
        assert_eq!(five.eq_graphic, [2.0, 4.0, 6.0, 8.0, 10.0]);
        assert_eq!(decode_graphic("1,2,3,4,5"), Some(vec![1.0, 2.0, 3.0, 4.0, 5.0]), "five sliders is a layout");
    }

    #[test]
    fn lookups_switch() {
        let d = StoredPrefs::default();
        assert!(!d.autoeq_on());
        for enabled in [false, true] {
            for automatic in [false, true] {
                let mut raw = save(&d);
                raw.insert("autoEqDownload".into(), PrefValue::Flag { v: enabled });
                raw.insert("autoEqAuto".into(), PrefValue::Flag { v: automatic });
                let p = load(&raw);
                assert_eq!((p.autoeq_on(), p.auto_eq_auto), (enabled, automatic));
                let off = set_by_name(&p, "autoEqEnabled", "false").unwrap().prefs;
                assert!(!off.autoeq_on());
                assert_eq!(off.auto_eq_auto, automatic);
            }
        }
        let p = StoredPrefs { third_party_lookups: false, ..d };
        let on = set_by_name(&p, "autoEqEnabled", "true").unwrap().prefs;
        assert!(on.auto_eq_enabled && !on.autoeq_on(), "AutoEQ cannot enable third-party lookups");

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
        assert!(legacy_sound(&backup_sound(&s)).unwrap().bypass, "a profile keeps it");
        assert!(!legacy_sound("{}").unwrap().bypass, "an old profile has it off");
        assert!(StoredPrefs::default().with_sound(s).sound_bypass);
        assert!(!backup_sound(&busy.sound()).contains("bypass"), "left out when off, as before");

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
        let visitor = |id: &str| SavedServer { id: id.into(), kind: ServerKind::Group, api_key: nori_model::VISITOR_KEY.into(), ..SavedServer::default() };
        let visiting = ServerList { servers: vec![visitor("v")], active_server_id: "v".into() };
        let kept = |l: ServerList| (l.servers.into_iter().map(|s| s.id).collect::<Vec<_>>().join(" "), l.active_server_id);
        assert_eq!(kept(servers_restored(visiting.clone(), ServerList { servers: [backed.servers.clone(), vec![visitor("w")]].concat(), ..backed.clone() })), ("b1 b2".into(), "b1".into()), "a visitor's gives way");
        assert_eq!(kept(servers_restored(visiting, ServerList { servers: vec![], active_server_id: String::new() })), ("v".into(), "v".into()), "to a saved one only");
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
        // The server itself is never called by who signs in.
        let called = |name: &str, url: &str| server_called(SavedServer { name: name.into(), url: url.into(), user: "ann".into(), ..Default::default() });
        assert_eq!(called("Home", "https://x"), "Home");
        assert_eq!(called("ann", "https://music.example.com/x"), "music.example.com");
        assert_eq!(called("", "https://music.example.com/x"), "music.example.com");
        assert_eq!(called("ann", ""), "ann");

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
        for kind in [ServerKind::Subsonic, ServerKind::Jellyfin, ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, ServerKind::Local] {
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
            let bytes = server_form_kept(p.clone()).unwrap();
            assert_eq!(server_form_restored(bytes[..bytes.len() - 1].to_vec()), None);
            assert_eq!(server_form_restored(server_json(&p).to_string().into_bytes()), Some(p.clone()));
            assert_eq!(server_form_restored(bytes), Some(p));
        }
        assert_eq!(server_form_restored("not a form".into()), None);
        for kind in [ServerKind::Subsonic, ServerKind::Jellyfin, ServerKind::Local, ServerKind::Group, ServerKind::Plugin { id: "fm.nori.x".into() }] {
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

    #[test]
    fn a_playback_provider_can_be_managed_but_never_becomes_a_library() {
        let music = profile("music");
        let audio = SavedServer { playback_provider: true, ..profile("audio") };
        let list = servers_signed_in(ServerList { servers: vec![music.clone()], active_server_id: "music".into() }, audio.clone(), SignIn::Added);
        assert_eq!(list.active_server_id, "music");
        assert_eq!(library_profiles(list.servers.clone()), std::slice::from_ref(&music));
        assert_eq!(profile_rows(&list.servers, &[]).len(), 2);
        let mut g = group("g", &["audio", "music"]);
        g.playback_only.push(music.id.clone());
        let all = vec![audio.clone(), music, g.clone()];
        assert_eq!(library_profiles(all.clone()), std::slice::from_ref(&g));
        let choices = group_playback_choices(all, g.clone());
        assert_eq!(choices.iter().map(|c| (c.on, c.enabled)).collect::<Vec<_>>(), [(true, false), (false, false)]);
        assert!(library_profiles(vec![g, audio]).is_empty());
    }

    #[test]
    fn a_group_left_with_only_a_playback_provider_stays_editable_but_leaves_the_picker() {
        let audio = SavedServer { playback_provider: true, ..profile("audio") };
        let list = ServerList { active_server_id: "g".into(), servers: vec![group("g", &["audio", "music"]), audio, profile("music")] };
        let placed = servers_profile_placed(list.clone(), "music".into(), ProfilePlace::Alone { before: None }, vec![]).unwrap();
        assert_eq!(placed.active_server_id, "music");
        assert_eq!(in_use_after(list.clone(), placed, "music".into(), vec![]), InUseAfter::Went);
        let removed = servers_removed(list, "music".into());
        assert_eq!(removed.active_server_id, "");
        assert_eq!(removed.servers[0].members, ["audio"]);
        assert!(library_profiles(removed.servers).is_empty());
    }

    #[test]
    fn adding_a_library_reopens_when_the_fallback_returns_to_playback_only() {
        let list = ServerList {
            active_server_id: "g".into(),
            servers: vec![group("g", &["library", "files"]), profile("library"), profile("files"), profile("new")],
        };
        let list = servers_playback_only(list, "g".into(), "files".into(), true).unwrap();
        let fallback = servers_removed(list, "library".into());
        let restored = servers_profile_placed(fallback.clone(), "new".into(), into("g", None), vec![]).unwrap();
        let choices = |list: &ServerList| group_playback_choices(list.servers.clone(), list.servers[0].clone());
        assert!(!choices(&fallback)[0].on);
        assert!(choices(&restored)[0].on);
        assert_eq!(in_use_after(fallback, restored, "new".into(), vec![]), InUseAfter::Reopens);
    }

    #[test]
    fn reorder_in_one_role_preserves_the_other_role_and_the_active_group() {
        let mut g = group("g", &["a", "provider", "b", "hidden"]);
        g.playback_only = vec!["hidden".into()];
        let provider = SavedServer { playback_provider: true, ..profile("provider") };
        let list = ServerList { active_server_id: "g".into(), servers: vec![g, profile("a"), provider, profile("b"), profile("hidden")] };
        let place = |id: &str, at| group_member_place(list.servers.clone(), "g".into(), id.into(), at);
        assert_eq!(place("a", 0), None);
        assert_eq!(place("a", 2), None);
        assert_eq!(place("gone", 0), None);
        for (id, index, expected) in [
            ("a", 1, ["provider", "b", "a", "hidden"]),
            ("hidden", 0, ["a", "hidden", "provider", "b"]),
        ] {
            let moved = servers_profile_placed(list.clone(), id.into(), place(id, index).unwrap(), vec![]).unwrap();
            assert_eq!(moved.active_server_id, "g");
            assert_eq!(moved.servers[0].members, expected);
            assert_eq!(moved.servers[0].playback_only, ["hidden"]);
        }
    }

    #[test]
    fn playback_only_is_scoped_to_the_group_and_always_leaves_a_library() {
        let local = SavedServer { kind: ServerKind::Local, ..profile("files") };
        let list = ServerList { active_server_id: "g".into(), servers: vec![group("g", &["n", "files"]), profile("n"), local] };
        let changed = servers_playback_only(list.clone(), "g".into(), "files".into(), true).unwrap();
        assert!(in_use_remade(list.clone(), changed.clone()));
        let g = changed.servers[0].clone();
        assert_eq!(server_from(&server_json(&g)).unwrap().playback_only, ["files"]);
        let choices = group_playback_choices(changed.servers.clone(), g);
        assert!(choices[1].on && choices[1].enabled && !choices[0].enabled);
        assert!(servers_playback_only(changed.clone(), "g".into(), "n".into(), true).is_none());
        let reorder = ProfilePlace::Group { group: "g".into(), before: Some("n".into()) };
        let moved = servers_profile_placed(changed.clone(), "files".into(), reorder, vec![]).unwrap();
        assert_eq!(moved.servers[0].playback_only, ["files"]);
        let moved = servers_profile_placed(moved, "files".into(), ProfilePlace::Alone { before: None }, vec![]).unwrap();
        assert!(moved.servers[0].playback_only.is_empty());
        assert_eq!(servers_playback_only(changed.clone(), "g".into(), "files".into(), false), Some(list));
        let one = servers_removed(changed, "n".into());
        assert!(playback_members(&one.servers[1..], &one.servers[0]).is_empty());
        let choices = group_playback_choices(one.servers.clone(), one.servers[0].clone());
        assert_eq!(choices.len(), 1);
        assert!(!choices[0].on && !choices[0].enabled);
    }

    /// `server` reaches the open profile's addresses, and for a group its members', none left empty.
    #[test]
    fn a_plugins_server_is_the_open_profiles_addresses() {
        let at = |id: &str, url: &str, alt: &str| SavedServer { url: url.into(), alt_url: alt.into(), ..profile(id) };
        let servers = vec![group("g", &["a", "b"]), at("a", "https://a.example", "http://192.168.1.2:4533"), at("b", "https://b.example", ""), at("c", "https://c.example", "")];
        assert_eq!(server_urls(&servers, "g"), ["https://a.example", "http://192.168.1.2:4533", "https://b.example"]);
        assert_eq!(server_urls(&servers, "c"), ["https://c.example"]);
        assert!(server_urls(&servers, "gone").is_empty());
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
        assert_eq!(moved("h", "d", into("h", Some("b")), &[]), InUseAfter::Reopens, "a new first source");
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
        assert!(!merged_profiles(&old).is_empty());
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
        assert_eq!(pinned_playlists(&old, &p.servers), [pin("a1-group"), pin("a1"), pin("b2"), pin("c3")]);
        assert_eq!(load(&save(&p)), p, "kept as a group from then on");
        assert!(merged_profiles(&save(&p)).is_empty());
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
        let group = SavedServer { kind: ServerKind::Group, members: members.iter().map(|m| m.id.clone()).collect(), ..Default::default() };
        assert_eq!(called, members.iter().map(|m| member_label_in_group(&members, Some(&group), m)).collect::<Vec<_>>());
        assert_eq!(member_label_in_group(&members, None, &members[0]), "admin");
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
        let kept = (SERVERS.load)(&stored).unwrap();
        let plugin = ServerKind::Plugin { id: "fm.nori.youtube-music".into() };
        let read: Vec<_> = kept.iter().map(|s| (s.id.as_str(), &s.kind, s.name.as_str(), s.user.as_str())).collect();
        assert_eq!(read, vec![("a", &plugin, "Mine", ""), ("b", &ServerKind::Subsonic, "", "u")]);
    }

    fn sound() -> SoundSettings {
        legacy_sound("{}").unwrap()
    }

    #[test]
    fn preset_follows_the_curve_after_edits() {
        let index = |s: &SoundSettings| preset_index(s.eq_mode, &s.eq_graphic, &s.eq_bands);
        for (i, preset) in nori_audio::dsp::eq_presets().iter().enumerate() {
            for n in nori_audio::graphic::LAYOUTS {
                let mut s = apply_preset(SoundSettings { eq_mode: EqMode::Graphic, eq_graphic: vec![0.; n], ..sound() }, preset);
                assert_eq!(index(&s), Some(i));
                let gain = s.eq_graphic[0];
                s.eq_graphic[0] += 0.5;
                assert_eq!(index(&s), None);
                s.eq_graphic[0] = gain;
                assert_eq!(index(&s), Some(i));
            }
            let mut s = apply_preset(SoundSettings { eq_mode: EqMode::Parametric, ..sound() }, preset);
            assert_eq!(index(&s), Some(i));
            if let Some(band) = s.eq_bands.first_mut() {
                band.gain_db += 0.5;
                assert_eq!(index(&s), None);
            }
        }
    }

    #[test]
    fn imports_unnumbered_equalizer_apo_filters() {
        let unnumbered = "Filter: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\nFilter: OFF PK Fc 500 Hz Gain 2 dB Q 1";
        let numbered = "Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70";
        for eq_mode in [EqMode::Parametric, EqMode::Graphic] {
            let s = SoundSettings { eq_mode, ..sound() };
            assert_eq!(import(s.clone(), unnumbered).unwrap(), import(s, numbered).unwrap());
        }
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
        assert!(profile_parametric(&SoundSettings { eq_enabled: true, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..sound() }));
        assert!(!profile_parametric(&SoundSettings { eq_enabled: false, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..sound() }));
        assert!(!profile_parametric(&SoundSettings { eq_enabled: true, ..sound() }));

        // Import parametric preset.
        let s = import(sound(), "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n").unwrap();
        assert!(s.eq_enabled);
        assert_eq!(s.eq_preamp_db, Some(-6.2));
        assert_eq!(s.eq_bands.len(), 1);
        assert!(matches!(import(sound(), "Preamp: 0 dB\n"), Err(SoundError::NoFilters)));
        let zero = import(sound(), "Filter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n").unwrap();
        assert_eq!(zero.eq_preamp_db, Some(0.0), "an imported pre-amp is kept even at 0");

        // Correction fits graphic sliders.
        let graphic = include_str!("../../audio/testdata/graphiceq/sennheiser-hd-600.txt");
        let parametric = include_str!("../../audio/testdata/graphiceq/sennheiser-hd-600.parametric.txt");
        let g = SoundSettings { eq_mode: EqMode::Graphic, eq_enabled: false, ..sound() };
        let s = import(g.clone(), graphic).unwrap();
        assert!(s.eq_enabled && s.eq_mode == EqMode::Graphic, "it stays on the graphic equalizer");
        assert_eq!(s.eq_graphic.len(), 10);
        assert_eq!(s.eq_bands, g.eq_bands, "the parametric bands are left as they were");
        assert_eq!(s.eq_graphic_target.len(), nori_audio::graphic::TARGET_POINTS);
        let preamp = s.eq_preamp_db.unwrap();
        assert!(preamp < -3.0, "the pre-amp pays back the boost: {preamp}");
        // The filters, where there is no curve, are a target too.
        assert!(import(g.clone(), parametric).unwrap().eq_graphic.iter().any(|v| *v != 0.0));
        assert!(matches!(import(g, "Preamp: 0 dB\n"), Err(SoundError::NoFilters)));
        // Another layout is fitted to the correction again, not stretched from the ten sliders.
        let p = StoredPrefs::default().with_sound(s.clone());
        let l = set_by_name(&p, "eqLayout", "31").unwrap().prefs;
        assert_eq!(l.eq_graphic.len(), 31);
        assert_eq!(l.eq_graphic_target, s.eq_graphic_target);
        let fitted = crate::dsp::graphic_follow(l.eq_graphic, l.eq_graphic_target).unwrap();
        let stretched = crate::dsp::graphic_follow(relayout_graphic(&s.eq_graphic, 31), s.eq_graphic_target.clone()).unwrap();
        assert!(fitted.rms_db < stretched.rms_db, "refitted {fitted:?}, stretched {stretched:?}");
        // Moved by hand, a preset or a reset: the correction is gone.
        assert!(set_graphic(s.clone(), 0, 1.0).eq_graphic_target.is_empty());
        assert!(eq_reset_bands(s.clone()).eq_graphic_target.is_empty());
        // And it travels in a sound profile.
        assert_eq!(legacy_sound(&backup_sound(&s)).unwrap(), s);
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
    fn the_theme_follows_the_settings() {
        use nori_look::theme::{palette, Season};
        // (settings, system dark) -> the palette and whether it is dark; 10 July is Summer's.
        let p = StoredPrefs::default();
        let wear = |p: &StoredPrefs, system_dark| theme_palette(p, system_dark, 7, 10, false);
        assert_eq!(wear(&p, false), (palette(None, 7, 10, false, false, false), false), "Follow and System: the calendar's, the system's scheme");
        assert!(wear(&p, true).1);
        let fixed = StoredPrefs { season: ThemeSeason::Winter, theme: ThemeMode::Dark, ..p.clone() };
        assert_eq!(wear(&fixed, false), (palette(Some(Season::Winter), 7, 10, false, true, false), true), "a fixed season and theme ignore the system");
        let midnight = StoredPrefs { theme: ThemeMode::Midnight, ..fixed };
        assert_eq!(wear(&midnight, false), (palette(Some(Season::Winter), 7, 10, false, true, true), true), "Midnight is dark on black");
        assert!(!wear(&StoredPrefs { theme: ThemeMode::Light, ..p }, true).1);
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
    fn plural_table_gives_every_count_its_category() {
        for lang in <Language as crate::codec::Choice>::ALL.iter().filter_map(|l| l.tag()) {
            let table = plural_table(lang);
            for n in (0..100_000).chain([u64::MAX - 1, u64::MAX]) {
                let at = if n < 2 * PLURAL_CYCLE { n } else { PLURAL_CYCLE + n % PLURAL_CYCLE };
                assert_eq!(table[at as usize], plural_category(lang, n), "{lang} {n}");
            }
        }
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
        for (locale, tag) in [
            ("zh", "zh-Hans"),
            ("zh-CN", "zh-Hans"),
            ("zh_SG.UTF-8", "zh-Hans"),
            ("zh-Hans-HK", "zh-Hans"),
            ("zh-TW", "zh-Hant"),
            ("zh_HK.UTF-8", "zh-Hant"),
            ("zh-MO", "zh-Hant"),
            ("zh-Hant", "zh-Hant"),
            ("zh-Hant-CN", "zh-Hant"),
        ] {
            assert_eq!(Language::System.resolve(locale), tag, "{locale}");
        }
        assert_eq!(Language::ChineseTraditional.resolve("zh-CN"), "zh-Hant");
        assert_eq!(set_by_name(&StoredPrefs::default(), "language", "CHINESE_SIMPLIFIED").map(|c| c.prefs.language), Some(Language::ChineseSimplified));
        assert_eq!(set_by_name(&StoredPrefs::default(), "language", "SPANISH").map(|c| c.prefs.language), Some(Language::Spanish));

        use PluralCategory::*;
        assert_eq!([0, 1, 2, 5].map(|n| plural_category("en", n)), [Other, One, Other, Other]);
        assert_eq!([0, 1, 2, 5].map(|n| plural_category("es", n)), [Other, One, Other, Other]);
        assert_eq!([0, 1, 2, 3, 4, 5, 11, 12, 14, 21, 22, 24, 25, 112, 122].map(|n| plural_category("pl", n)), [Many, One, Few, Few, Few, Many, Many, Many, Many, Many, Few, Few, Many, Many, Few]);
        assert_eq!([0, 1, 2, 5].map(|n| plural_category("zh-Hant", n)), [Other, Other, Other, Other]);
    }

    /// An item shows its source's mark only in a group in use that doesn't hide them; a group keeps hiding
    /// them once saved, a profile never does.
    #[test]
    fn source_marks_show_in_a_group_unless_it_hides_them() {
        let group = |hides: bool| SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into()], hides_sources: hides, ..Default::default() };
        let a = SavedServer { id: "a".into(), hides_sources: true, ..Default::default() };
        for (servers, active, shown) in [(vec![group(false), a.clone()], "g", true), (vec![group(true), a.clone()], "g", false), (vec![group(false), a.clone()], "a", false)] {
            let prefs = StoredPrefs { servers: servers.clone(), active_server_id: active.into(), ..Default::default() };
            assert_eq!(prefs.source_profile(None).unwrap().id, active);
            assert_eq!(prefs.source_profile(Some("a")), Some(&a));
            assert_eq!(prefs.source_profile(Some("gone")), None);
            assert_eq!(prefs.source_marks_shown(), shown, "{active}");
            assert_eq!(source_marks_shown(ServerList { servers, active_server_id: active.into() }), shown, "{active}");
        }
        assert!(server_from(&server_json(&group(true))).unwrap().hides_sources);
        assert!(!server_from(&server_json(&a)).unwrap().hides_sources, "a profile's isn't kept");
        assert!(profile_sources_shown(group(false), false).hides_sources && !profile_sources_shown(group(true), true).hides_sources);
    }
}
